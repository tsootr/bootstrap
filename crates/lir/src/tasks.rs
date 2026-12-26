//! Scopes and tasks (`docs/internals/specs/lir.md`, tasks).

use crate::ir::*;
use crate::layout::Layout;
use crate::lower::{Loc, Lower, Stop, func_id, inner};
use mono::Called;
use sir::{Arg, Op, TaskKind, ValueId};
use std::rc::Rc;
use types::{Ty, TyKind, pool};

/// What `end_scope` gives, besides 0; an error adds the number of its type.
const GOES_ON: u64 = 1;
const FIRST_ERROR: u64 = 2;

impl Lower<'_, '_, '_> {
    pub(crate) fn open_scope(&mut self) -> Result<Loc, Stop> {
        let frame = self.frame();
        let v = self.val(Kind::I64);
        self.helper("open_scope", Some(v), vec![frame])?;
        Ok(Loc::Val(v))
    }

    fn frame(&mut self) -> Val {
        let v = self.val(Kind::I64);
        self.emit(Inst::Frame(v));
        v
    }

    /// The type arguments of a task or another type of the library.
    fn type_args(&self, ty: Ty) -> Vec<Ty> {
        match pool(self.cx.m.db).kind(ty) {
            TyKind::Adt(_, args) => args.to_vec(),
            _ => Vec::new(),
        }
    }

    /// The types of the errors that the scopes of this function can fail
    /// with. Their positions are the numbers that the runtime knows.
    fn failures(&self, sir: &sir::Function) -> Vec<Ty> {
        let mut all = Vec::new();
        for i in sir.blocks.iter().flat_map(|b| &b.insts) {
            if let (Op::Spawn { .. }, Some(r)) = (&i.op, i.result)
                && let Some(e) = self.type_args(sir.values[r].ty).get(1)
                && *e != Ty::NEVER
                && !all.contains(e)
            {
                all.push(*e);
            }
        }
        all
    }

    pub(crate) fn spawn(
        &mut self,
        sir: &sir::Function,
        scope: ValueId,
        how: TaskKind,
        args: &[Arg],
        r: ValueId,
    ) -> Result<Loc, Stop> {
        let Some(Called::Spawn { body, run }) = self.src.calls.get(&r) else {
            return self.refuse("a task without a body");
        };
        let scope = self.scalar(scope)?;
        let f = self.slot(&Layout::of(16, 8));
        self.make_closure(sir, *body, args, f)?;
        let joined = matches!(how, TaskKind::Joined | TaskKind::Inside);
        let joined = self.num(Kind::I8, joined as u64);
        let error = self.type_args(sir.values[r].ty).get(1).copied();
        let n = self.failures(sir).iter().position(|t| Some(*t) == error);
        let n = self.num(Kind::I64, n.unwrap_or(0) as u64);
        let (f, run) = (self.address(f), self.symbol(Symbol::Func(func_id(*run))));
        let v = self.val(Kind::I64);
        self.helper("start_task", Some(v), vec![scope, joined, f, run, n])?;
        Ok(Loc::Val(v))
    }

    /// The end of a scope. Its result is `()`, or a `Result` with an error of
    /// a task, and an `Option` around it when the scope is in the block of
    /// another one.
    pub(crate) fn end_scope(
        &mut self,
        sir: &sir::Function,
        scope: ValueId,
        cancel: bool,
        i: &sir::Inst,
    ) -> Result<Loc, Stop> {
        let Some(r) = i.result else {
            return self.refuse("the end of a scope without a result");
        };
        let scope = self.scalar(scope)?;
        let yes = self.num(Kind::I8, cancel as u64);
        let out = self.slot(&Layout::of(8, 8));
        let at = self.address(out);
        let how = self.val(Kind::I64);
        self.helper("end_scope", Some(how), vec![scope, yes, at])?;
        let ty = sir.values[r].ty;
        let to = self.place_for(sir, r)?;
        if inner(self.cx.m.db, ty) == Ty::UNIT {
            return Ok(to);
        }
        let Loc::Mem(to) = to else {
            return self.refuse("the result of a scope");
        };
        let guarded = matches!(i.op, Op::Guarded(_));
        let done = self.pad();
        // Where the `Result` is, and its type.
        let (mut at, mut result) = (to, ty);
        if guarded {
            let layout = self.layout(ty)?;
            let Some((k, all)) = &layout.variants else {
                return self.refuse("the result of a guarded scope");
            };
            // `some` is variant 0, and `none` variant 1.
            result = self.type_args(ty).first().copied().unwrap_or(Ty::ERROR);
            at = to.plus(all[0][0]);
            let none = self.num(*k, 1);
            self.emit(Inst::Store(to, none));
            self.choose(Kind::I64, how, GOES_ON, done);
            let some = self.num(*k, 0);
            self.emit(Inst::Store(to, some));
        }
        if inner(self.cx.m.db, result) != Ty::UNIT {
            let layout = self.layout(result)?;
            let Some((k, all)) = &layout.variants else {
                return self.refuse("the result of a scope");
            };
            let want = self.type_args(result)[1];
            for (n, from) in self.failures(sir).into_iter().enumerate() {
                if !self.fits(from, want) {
                    continue;
                }
                let failed = self.pad();
                self.choose(Kind::I64, how, FIRST_ERROR + n as u64, failed);
                let next = std::mem::replace(&mut self.cur, failed);
                let tag = self.num(*k, 1);
                self.emit(Inst::Store(at, tag));
                let boxed = self.val(Kind::I64);
                self.emit(Inst::Load(boxed, out));
                let of = self.layout(from)?;
                let error = match of.is_empty() {
                    true => Loc::None,
                    false => self.load(from, Addr::Val(boxed, 0))?,
                };
                let error = self.widen_error(from, want, error)?;
                self.store(want, at.plus(all[1][0]), error)?;
                let size = self.num(Kind::I64, of.size as u64);
                self.helper("free", None, vec![boxed, size])?;
                self.end(Term::Goto(done, Vec::new()));
                self.cur = next;
            }
            let tag = self.num(*k, 0);
            self.emit(Inst::Store(at, tag));
        }
        self.end(Term::Goto(done, Vec::new()));
        self.cur = done;
        Ok(Loc::Mem(to))
    }

    /// Whether an error of the type `from` can be one of `to`.
    fn fits(&self, from: Ty, to: Ty) -> bool {
        let db = self.cx.m.db;
        match (pool(db).kind(from), pool(db).kind(to)) {
            _ if from == to => true,
            (_, TyKind::Dyn(_)) => true,
            (TyKind::ErrorSet(some), TyKind::ErrorSet(all)) => some.iter().all(|t| all.contains(t)),
            (_, TyKind::ErrorSet(all)) => all.contains(&from),
            _ => false,
        }
    }

    /// An instruction in the block of a scope. Its result is `none` when the
    /// block stopped.
    pub(crate) fn guarded(&mut self, sir: &sir::Function, i: &sir::Inst) -> Result<Loc, Stop> {
        let Some(r) = i.result else {
            return self.refuse("a guard without a result");
        };
        let clean = self.unwind;
        let pad = self.pad();
        (self.unwind, self.guarding) = (Some(pad), true);
        let (to, none) = match i.op.inner() {
            Op::EndScope { scope, cancel } => {
                let Loc::Mem(to) = self.end_scope(sir, *scope, *cancel, i)? else {
                    return self.refuse("the result of a guarded scope");
                };
                (to, self.layout(sir.values[r].ty)?)
            }
            Op::Call(_, args) => {
                let bare = self.bare(sir);
                let v = self.call_of(&bare, i, args)?;
                let layout = self.layout(sir.values[r].ty)?;
                let (Loc::Mem(to), Some((k, all))) = (self.place_for(sir, r)?, &layout.variants)
                else {
                    return self.refuse("the result of a guarded call");
                };
                self.store(bare.values[r].ty, to.plus(all[0][0]), v)?;
                let some = self.num(*k, 0);
                self.emit(Inst::Store(to, some));
                (to, layout)
            }
            _ => return self.refuse("a guard around another instruction"),
        };
        (self.unwind, self.guarding) = (None, false);
        let done = self.pad();
        self.end(Term::Goto(done, Vec::new()));
        self.cur = pad;
        let frame = self.frame();
        let stopped = self.val(Kind::I8);
        self.helper("stopped_here", Some(stopped), vec![frame])?;
        let (goes_on, cleans_up) = (self.pad(), self.pad());
        self.end(Term::Branch(stopped, goes_on, cleans_up));
        self.cur = cleans_up;
        match clean {
            Some(b) => self.end(Term::Goto(b, Vec::new())),
            None => self.resume()?,
        }
        self.cur = goes_on;
        if let Some((k, _)) = &none.variants {
            let none = self.num(*k, 1);
            self.emit(Inst::Store(to, none));
        }
        self.end(Term::Goto(done, Vec::new()));
        self.cur = done;
        self.unwind = clean;
        Ok(Loc::Mem(to))
    }

    /// The function, where the result of a guarded call isn't an `Option`.
    fn bare(&mut self, sir: &sir::Function) -> Rc<sir::Function> {
        if let Some(f) = &self.bare {
            return f.clone();
        }
        let mut f = sir.clone();
        for i in sir.blocks.iter().flat_map(|b| &b.insts) {
            if let (Op::Guarded(_), Some(r)) = (&i.op, i.result)
                && let Some(ty) = self.type_args(sir.values[r].ty).first()
            {
                f.values[r].ty = *ty;
            }
        }
        let f = Rc::new(f);
        self.bare = Some(f.clone());
        f
    }
}
