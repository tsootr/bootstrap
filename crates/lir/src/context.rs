//! The implementations that `using` provides (`docs/internals/specs/lir.md`,
//! capabilities).

use crate::drops::Step;
use crate::ir::*;
use crate::layout::Layout;
use crate::lower::{Glue, Loc, Lower, Stop, func_id, inner};
use base::hash::FastMap;
use base::idx::Idx;
use mono::Called;
use sir::{Arg, Base, LocalId, Op, Place, ValueId};
use types::{Convention, ItemRef, Ty};

/// The parts of a link in `std/runtime/context.tsr`.
const LINK_BY: u32 = 8;
const LINK_NEXT: u32 = 16;

/// Where the table is in an implementation; the value comes first, so that
/// it starts like a `dyn` value.
const TABLE: u32 = 8;

/// Who has the value of a `using` block.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Owner {
    /// A variable of the function, which ends after the block.
    Variable,
    /// Something that the function borrowed.
    Borrowed,
    /// The implementation is a copy, made for the block.
    Copy,
}

/// How a function finds the implementations.
#[derive(Default, Debug)]
pub(crate) struct Context {
    /// The context it was given.
    given: Option<Val>,
    /// Where the current one is, in a function that changes it.
    slot: Option<Addr>,
    /// The variables that a `using` block names.
    variables: FastMap<LocalId, Variable>,
    /// The open `using` blocks: the slot of the link.
    open: FastMap<ValueId, (Addr, Owner)>,
    /// Its own links whose implementations the call keeps.
    holds: Vec<Addr>,
}

/// A variable that can become an implementation. Its value moves to the heap
/// then, because a task can use it longer than the function runs.
#[derive(Clone, Copy, Debug)]
struct Variable {
    /// Two numbers: the address of the implementation, or 0, and the address
    /// of the value.
    state: Addr,
    /// Where the value is as long as it isn't an implementation.
    home: Addr,
    size: u32,
}

impl Lower<'_, '_, '_> {
    /// Whether the function `id` gets the context.
    pub(crate) fn has_context(&self, id: mono::FuncId) -> bool {
        self.cx.p.funcs[id].context
    }

    /// The address of the innermost link, or 0.
    pub(crate) fn context(&mut self) -> Val {
        if let Some(at) = self.context.slot {
            let v = self.val(Kind::I64);
            self.emit(Inst::Load(v, at));
            return v;
        }
        match self.context.given {
            Some(v) => v,
            None => self.num(Kind::I64, 0),
        }
    }

    /// The arguments for a function, with the context if it gets one.
    pub(crate) fn with_context(&mut self, id: mono::FuncId, args: Vec<Val>) -> Vec<Val> {
        if !self.has_context(id) {
            return args;
        }
        let mut all = vec![self.context()];
        all.extend(args);
        all
    }

    /// Takes the context from the caller, or from the closure at `env`.
    pub(crate) fn start_context(&mut self, env: Option<Val>) {
        let v = self.val(Kind::I64);
        match env {
            Some(env) => self.emit(Inst::Load(v, Addr::Val(env, 8))),
            None => self.f.params.push(v),
        }
        self.context.given = Some(v);
    }

    /// The numbers of the capabilities that a `ty` keeps, of those that the
    /// program provides.
    pub(crate) fn kept(&mut self, ty: Ty) -> Vec<u32> {
        let kept = self.cx.m.info(ty).kept.clone();
        let number = |c: &ItemRef| self.cx.p.provided.iter().position(|p| p == c);
        kept.iter().filter_map(number).map(|n| n as u32).collect()
    }

    /// Prepares what `using` blocks and the capabilities of `self` need.
    /// The parameters have their places.
    pub(crate) fn open_context(&mut self, sir: &sir::Function) -> Result<(), Stop> {
        if self.cx.p.provided.is_empty() {
            return Ok(());
        }
        let live = |b: &(sir::BlockId, &sir::Block)| self.src.live[b.0.index()];
        let blocks = sir.blocks.iter_enumerated().filter(live);
        let places: Vec<Place> = blocks
            .flat_map(|b| &b.1.insts)
            .filter_map(|i| match i.op.inner() {
                Op::Provide { place, .. } => Some(place.clone()),
                _ => None,
            })
            .collect();
        for p in &places {
            if let Some(l) = self.variable(sir, p)?
                && !self.context.variables.contains_key(&l)
            {
                let size = self.layout(sir.locals[l].ty)?.size;
                let (state, home) = (self.slot(&Layout::of(16, 8)), self.local(l));
                let none = self.num(Kind::I64, 0);
                self.emit(Inst::Store(state, none));
                let at = self.address(home);
                self.emit(Inst::Store(state.plus(8), at));
                let v = Variable { state, home, size };
                self.context.variables.insert(l, v);
            }
        }
        let this = sir.locals.iter().next().filter(|l| l.param.is_some());
        let mut own = Vec::new();
        if let (Some(this), false) = (this, sir.self_caps.is_empty()) {
            let kept = self.kept(this.ty);
            for (n, cap) in kept.iter().enumerate() {
                let item = &self.cx.p.provided[*cap as usize];
                if sir.self_caps.contains(item) {
                    own.push((n as u32, *cap));
                }
            }
        }
        if places.is_empty() && own.is_empty() {
            return Ok(());
        }
        let now = self.context();
        let slot = self.slot(&Layout::of(8, 8));
        self.emit(Inst::Store(slot, now));
        self.context.slot = Some(slot);
        let Some(this) = this else { return Ok(()) };
        let from = self.local(LocalId::from_usize(0));
        for (n, cap) in own {
            let at = self.layout(this.ty)?.kept + 8 * n;
            let by = self.val(Kind::I64);
            self.emit(Inst::Load(by, from.plus(at)));
            let link = self.link(cap, by);
            if this.param != Some(Convention::Read) {
                self.helper("keep_provided", None, vec![by])?;
                self.context.holds.push(link);
            }
        }
        Ok(())
    }

    /// Makes a link, which becomes the innermost one.
    fn link(&mut self, cap: u32, by: Val) -> Addr {
        let link = self.slot(&Layout::of(24, 8));
        let next = self.context();
        let cap = self.num(Kind::I64, cap as u64);
        self.emit(Inst::Store(link, cap));
        self.emit(Inst::Store(link.plus(LINK_BY), by));
        self.emit(Inst::Store(link.plus(LINK_NEXT), next));
        let at = self.address(link);
        if let Some(slot) = self.context.slot {
            self.emit(Inst::Store(slot, at));
        }
        link
    }

    /// Whether the call keeps implementations of its own `self`.
    pub(crate) fn has_holds(&self) -> bool {
        !self.context.holds.is_empty()
    }

    /// Ends what [`has_holds`](Self::has_holds) is about.
    pub(crate) fn end_holds(&mut self) -> Result<(), Stop> {
        for link in self.context.holds.clone().into_iter().rev() {
            self.end_provided(link.plus(LINK_BY))?;
        }
        Ok(())
    }

    /// The same where the function returns. If one of them panics at its end,
    /// the others still end (R2011).
    pub(crate) fn return_holds(&mut self) -> Result<(), Stop> {
        let mut holds = self.context.holds.clone();
        while let Some(link) = holds.pop() {
            if !holds.is_empty() || self.rest.is_some() {
                let pad = self.pad();
                let back = std::mem::replace(&mut self.cur, pad);
                self.unwind = None;
                for other in holds.iter().rev() {
                    self.end_provided(other.plus(LINK_BY))?;
                }
                self.end_rest()?;
                self.resume()?;
                self.cur = back;
                self.unwind = Some(pad);
            }
            self.end_provided(link.plus(LINK_BY))?;
            self.unwind = None;
        }
        Ok(())
    }

    /// The variable of the function that has the value at `p`.
    fn variable(&mut self, sir: &sir::Function, p: &Place) -> Result<Option<LocalId>, Stop> {
        let Base::Local(l) = p.base else {
            return Ok(None);
        };
        let of = &sir.locals[l];
        let captured = l.index() < self.src.captured.unwrap_or(0) as usize;
        let own = !captured && matches!(of.param, None | Some(Convention::Own));
        let whole = p.proj.is_empty();
        Ok((own && whole && self.drop_id(of.ty)?.is_some()).then_some(l))
    }

    /// `provide`: starts a `using` block.
    pub(crate) fn provide(
        &mut self,
        sir: &sir::Function,
        cap: &ItemRef,
        p: &Place,
        r: ValueId,
    ) -> Result<Loc, Stop> {
        let ty = {
            let ty = self.place_ty(sir, p)?;
            inner(self.cx.m.db, ty)
        };
        let Some(n) = self.cx.p.provided.iter().position(|c| c == cap) else {
            return self.refuse("`using` in a part that isn't used");
        };
        let table = self.table(ty)?;
        let by = self.val(Kind::I64);
        let owner = if let Some(l) = self.variable(sir, p)? {
            // The variable can be the implementation of something else too.
            let Variable { state, home, size } = self.context.variables[&l];
            let known = self.val(Kind::I64);
            self.emit(Inst::Load(known, state));
            let zero = self.num(Kind::I64, 0);
            let is = self.cmp(Cmp::Eq, false, known, zero);
            let (new, done) = (self.pad(), self.pad());
            self.end(Term::Branch(is, new, done));
            self.cur = new;
            let value = self.allocate(size)?;
            self.emit(Inst::Copy(Addr::Val(value, 0), home, size));
            let made = self.implementation(value, table)?;
            self.emit(Inst::Store(state, made));
            self.emit(Inst::Store(state.plus(8), value));
            self.end(Term::Goto(done, Vec::new()));
            self.cur = done;
            self.emit(Inst::Load(by, state));
            Owner::Variable
        } else {
            let from = self.place(sir, p)?;
            let borrowed = self.drop_id(ty)?.is_some();
            let value = match borrowed {
                true => self.address(from),
                false => {
                    let size = self.layout(ty)?.size;
                    let to = self.allocate(size)?;
                    self.emit(Inst::Copy(Addr::Val(to, 0), from, size));
                    to
                }
            };
            let made = self.implementation(value, table)?;
            let at = self.slot(&Layout::of(8, 8));
            self.emit(Inst::Store(at, made));
            self.emit(Inst::Load(by, at));
            match borrowed {
                true => Owner::Borrowed,
                false => Owner::Copy,
            }
        };
        let link = self.link(n as u32, by);
        self.context.open.insert(r, (link, owner));
        Ok(Loc::Val(by))
    }

    fn implementation(&mut self, value: Val, table: Val) -> Result<Val, Stop> {
        let made = self.val(Kind::I64);
        self.helper("new_provided", Some(made), vec![value, table])?;
        Ok(made)
    }

    /// The end of the `using` block that `access` started.
    pub(crate) fn end_using(&mut self, access: ValueId) -> Result<(), Stop> {
        let Some((link, owner)) = self.context.open.get(&access).copied() else {
            return Ok(());
        };
        let next = self.val(Kind::I64);
        self.emit(Inst::Load(next, link.plus(LINK_NEXT)));
        if let Some(slot) = self.context.slot {
            self.emit(Inst::Store(slot, next));
        }
        match owner {
            Owner::Variable => Ok(()),
            Owner::Copy => self.end_provided(link.plus(LINK_BY)),
            Owner::Borrowed => {
                let by = self.val(Kind::I64);
                self.emit(Inst::Load(by, link.plus(LINK_BY)));
                self.helper("end_borrowed", None, vec![by])
            }
        }
    }

    /// Before the value at `p` is moved.
    pub(crate) fn before_move(&mut self, p: &Place) -> Result<(), Stop> {
        if let Base::Local(l) = p.base
            && let Some(v) = self.context.variables.get(&l).copied()
        {
            let args = self.state_of(v);
            self.helper("check_moved", None, args)?;
        }
        Ok(())
    }

    /// Where the variable `l` is now.
    pub(crate) fn place_of(&mut self, l: LocalId) -> Addr {
        let Some(v) = self.context.variables.get(&l).copied() else {
            return self.local(l);
        };
        let at = self.val(Kind::I64);
        self.emit(Inst::Load(at, v.state.plus(8)));
        Addr::Val(at, 0)
    }

    /// What the runtime needs to end an implementation.
    fn state_of(&mut self, v: Variable) -> Vec<Val> {
        let size = self.num(Kind::I64, v.size as u64);
        vec![self.address(v.state), self.address(v.home), size]
    }

    /// Destroys the value at `p`, whose address is `at`, unless something
    /// keeps it as an implementation.
    pub(crate) fn drop_variable(&mut self, p: &Place, ty: Ty, at: Addr) -> Result<(), Stop> {
        let variable = match p.base {
            Base::Local(l) if p.proj.is_empty() => self.context.variables.get(&l).copied(),
            _ => None,
        };
        let Some(v) = variable else {
            return self.drop_at(ty, at);
        };
        let args = self.state_of(v);
        let there = self.val(Kind::I8);
        self.helper("leave_provided", Some(there), args)?;
        let (yes, no) = (self.pad(), self.pad());
        self.end(Term::Branch(there, yes, no));
        self.cur = yes;
        self.drop_at(ty, v.home)?;
        self.end(Term::Goto(no, Vec::new()));
        self.cur = no;
        Ok(())
    }

    /// Stores the implementations that a new `ty` at `to` keeps.
    pub(crate) fn keep_current(&mut self, ty: Ty, to: Addr) -> Result<(), Stop> {
        let kept = self.kept(ty);
        if kept.is_empty() {
            return Ok(());
        }
        let at = self.layout(ty)?.kept;
        for (n, cap) in kept.into_iter().enumerate() {
            let by = self.find(cap)?;
            self.helper("keep_provided", None, vec![by])?;
            self.emit(Inst::Store(to.plus(at + 8 * n as u32), by));
        }
        Ok(())
    }

    /// Where the implementations are that the `ty` at `at` keeps.
    pub(crate) fn kept_at(&mut self, ty: Ty, at: Addr) -> Result<Vec<Addr>, Stop> {
        let count = self.kept(ty).len() as u32;
        let start = self.layout(ty)?.kept;
        Ok((0..count).map(|n| at.plus(start + 8 * n)).collect())
    }

    fn find(&mut self, cap: u32) -> Result<Val, Stop> {
        let link = self.context();
        let cap = self.num(Kind::I64, cap as u64);
        let by = self.val(Kind::I64);
        self.helper("find_provided", Some(by), vec![link, cap])?;
        Ok(by)
    }

    /// Calls a method of the current implementation of a capability.
    pub(crate) fn call_current(
        &mut self,
        sir: &sir::Function,
        (cap, method, system): (u32, u32, &Called),
        args: &[Arg],
        r: ValueId,
    ) -> Result<Loc, Stop> {
        let ty = sir.values[r].ty;
        let result = self.place_for(sir, r)?;
        // A scalar goes through memory, because each way has its own.
        let layout = self.layout(ty)?;
        let between = match result {
            Loc::Val(_) => Some(self.slot(&layout)),
            _ => None,
        };
        let of_std = self.cx.p.provided[cap as usize].pkg == resolve::Pkg::Std;
        let by = self.find(cap)?;
        let zero = self.num(Kind::I64, 0);
        let is = self.cmp(Cmp::Ne, false, by, zero);
        let (provided, of_system, done) = (self.pad(), self.pad(), self.pad());
        self.end(Term::Branch(is, provided, of_system));

        self.cur = provided;
        let mut given = Vec::new();
        for a in args {
            given.extend(self.arg(sir, a)?);
        }
        let own = match between {
            Some(_) => self.place_for(sir, r)?,
            None => result,
        };
        self.call_method(Addr::Val(by, 0), method, given, own)?;
        if let Some(at) = between {
            self.store(ty, at, own)?;
        }
        self.end(Term::Goto(done, Vec::new()));

        self.cur = of_system;
        let own = match system {
            Called::Func(id) => {
                let mut given = Vec::new();
                for a in args {
                    given.extend(self.arg(sir, a)?);
                }
                let given = self.with_context(*id, given);
                let own = match between {
                    Some(_) => self.place_for(sir, r)?,
                    None => result,
                };
                self.call_into(own, Callee::Func(func_id(*id)), given);
                own
            }
            Called::Builtin(b) => self.builtin(sir, b, args, r)?,
            // Only the standard capabilities have an implementation of the
            // system: `main` holds no others. An example that comes here stops
            // on the interpreter too.
            Called::Unsupported(what) if !self.cx.m.real || !of_std => {
                let to = self.trap(format!("compiled code doesn't have {what}"));
                self.end(Term::Goto(to, Vec::new()));
                self.cur = self.pad();
                Loc::None
            }
            Called::Unsupported(what) => return self.refuse(&**what),
            _ => return self.refuse("a capability of the system"),
        };
        match (between, own, result) {
            (_, Loc::None, _) => {}
            (Some(at), own, _) => self.store(ty, at, own)?,
            (None, own, Loc::Mem(to)) if own != result => self.store(ty, to, own)?,
            _ => {}
        }
        self.end(Term::Goto(done, Vec::new()));

        self.cur = done;
        if let (Some(at), Loc::Val(v)) = (between, result) {
            self.emit(Inst::Load(v, at));
        }
        Ok(result)
    }

    /// Counts one keeper less for the implementation whose address is at
    /// `at`, and destroys it after the last one.
    pub(crate) fn end_provided(&mut self, at: Addr) -> Result<(), Stop> {
        let by = self.val(Kind::I64);
        self.emit(Inst::Load(by, at));
        let end = self.cx.glue(Glue::Provided(false));
        self.if_not_null(by, |l| {
            l.call(None, Callee::Func(end), vec![by]);
            Ok(())
        })
    }

    /// The body of the function that does it, by itself or, with `listed`,
    /// for a list of steps.
    pub(crate) fn drop_provided(&mut self, listed: bool) -> Result<(), Stop> {
        self.cur = self.pad();
        let (by, list) = (self.val(Kind::I64), self.val(Kind::I64));
        self.f.params.push(by);
        self.f.name = "{drop implementation}".into();
        let last = self.val(Kind::I8);
        self.helper("let_go", Some(last), vec![by])?;
        let (yes, no) = (self.pad(), self.pad());
        self.end(Term::Branch(last, yes, no));
        self.cur = yes;
        if listed {
            self.f.params.push(list);
            self.spread_dyn(Addr::Val(by, 0), list)?;
            self.helper("free_provided", None, vec![by])?;
        } else {
            self.when_low(|l| l.destroy_from(Glue::LastProvided, by))?;
            let copy = self.slot(&Layout::of(16, 8));
            self.emit(Inst::Copy(copy, Addr::Val(by, 0), TABLE + 8));
            self.helper("free_provided", None, vec![by])?;
            self.drop_dyn(copy)?;
        }
        self.end(Term::Goto(no, Vec::new()));
        self.cur = no;
        self.end(Term::Return(None));
        Ok(())
    }

    /// The step for an implementation that nothing keeps any more.
    pub(crate) fn spread_provided(&mut self) -> Result<(), Stop> {
        self.cur = self.pad();
        let (by, list) = (self.val(Kind::I64), self.val(Kind::I64));
        self.f.params.extend([by, list]);
        self.f.name = "{drop implementation}".into();
        self.spread_dyn(Addr::Val(by, 0), list)?;
        self.helper("free_provided", None, vec![by])?;
        self.end(Term::Return(None));
        Ok(())
    }

    /// The body of the function that ends the links of a closure.
    pub(crate) fn drop_links(&mut self, listed: bool) -> Result<(), Stop> {
        self.cur = self.pad();
        let link = self.val(Kind::I64);
        self.f.params.push(link);
        self.f.name = "{drop links}".into();
        let at = Addr::Val(link, 0);
        let all = vec![
            Step::Provided(at.plus(LINK_BY)),
            Step::Links(at.plus(LINK_NEXT)),
            Step::FreeLink(link),
        ];
        if listed {
            let list = self.val(Kind::I64);
            self.f.params.push(list);
            self.push_steps(list, all)?;
        } else {
            self.when_low(|l| l.destroy_from(Glue::Links(true), link))?;
            self.steps(all)?;
        }
        self.end(Term::Return(None));
        Ok(())
    }

    /// Ends the links whose first one has its address at `at`.
    pub(crate) fn end_links(&mut self, at: Addr) -> Result<(), Stop> {
        let link = self.val(Kind::I64);
        self.emit(Inst::Load(link, at));
        let end = self.cx.glue(Glue::Links(false));
        self.if_not_null(link, |l| {
            l.call(None, Callee::Func(end), vec![link]);
            Ok(())
        })
    }

    /// The implementations that `main` starts with.
    pub(crate) fn start_given(&mut self) -> Result<(), Stop> {
        let given = self.cx.p.given.clone();
        if given.is_empty() {
            return Ok(());
        }
        let slot = self.slot(&Layout::of(8, 8));
        let none = self.num(Kind::I64, 0);
        self.emit(Inst::Store(slot, none));
        self.context.slot = Some(slot);
        for (cap, ty, make) in given {
            let layout = self.layout(ty)?;
            let at = self.slot(&layout);
            let args = self.with_context(make, Vec::new());
            let to = match layout.is_empty() {
                true => Loc::None,
                false => Loc::Mem(at),
            };
            self.call_into(to, Callee::Func(func_id(make)), args);
            let (value, table) = (self.address(at), self.table(ty)?);
            let by = self.implementation(value, table)?;
            self.link(cap, by);
        }
        Ok(())
    }
}
