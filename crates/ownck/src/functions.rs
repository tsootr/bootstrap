//! Closures that become function values (`https://github.com/tsootr/reference/blob/main/concurrency.md`,
//! `Send`). A function type is `Send`, so a closure that captured something
//! that isn't can't be kept as one (`E0902`).
//!
//! A closure in a local variable isn't kept yet: this follows it, and what
//! it captured stays known. So does a borrowed parameter of a function type,
//! to which a caller may give any closure.

use crate::kinds::Kinds;
use crate::paths::ty_of;
use crate::report::Report;
use base::idx::Idx;
use base::source::Span;
use sir::{Arg, Base, Callee, Convention, FnRef, Function, LocalId, Op, Place, TaskKind, Term};
use sir::{ValueId, declare};
use std::rc::Rc;
use types::shape::{NotSend, not_send};
use types::{Ty, TyKind, pool};

/// Why a value of a function type may hold something that isn't `Send`.
#[derive(Clone, Debug)]
pub enum Doubt {
    /// The closure made at `at` captured `name`.
    Captured {
        name: Rc<str>,
        ty: Ty,
        why: NotSend,
        at: Span,
    },
    /// It was lent to the parameter `name`.
    Lent(Rc<str>),
}

struct Flow<'a> {
    kinds: &'a Kinds<'a>,
    f: &'a Function,
    locals: Vec<Option<Doubt>>,
    values: Vec<Option<Doubt>>,
    changed: bool,
}

/// Reports the closures in `f` that can't be kept where they are. `given`
/// is about what `f` captured; the result is the same for its closures.
pub fn check(
    kinds: &Kinds,
    f: &Function,
    given: &[Option<Doubt>],
    report: &mut Report,
) -> Vec<Vec<Option<Doubt>>> {
    let mut inside = vec![Vec::new(); f.closures.len()];
    let is_fn = |ty: Ty| matches!(pool(kinds.db).kind(ty), TyKind::Fn(..));
    let locals = f.locals.iter().enumerate().map(|(i, l)| {
        if i < f.captures as usize {
            return given.get(i).cloned().flatten();
        }
        let lent = l.param.is_some_and(|c| c != Convention::Own) && is_fn(l.ty);
        lent.then(|| Doubt::Lent(l.name.clone().unwrap_or_else(|| "_".into())))
    });
    let mut flow = Flow {
        kinds,
        f,
        locals: locals.collect(),
        values: vec![None; f.values.len()],
        changed: true,
    };
    while std::mem::take(&mut flow.changed) {
        flow.pass();
    }
    if flow.locals.iter().chain(&flow.values).all(Option::is_none) {
        return inside;
    }
    let is_param = |l: LocalId| f.locals[l].param.is_some_and(|c| c != Convention::Own);
    for b in f.blocks.iter() {
        for i in &b.insts {
            let mut refuse = |d: Option<Doubt>| {
                if let Some(d) = d {
                    report.keeps(kinds.db, &d, i.span);
                }
            };
            // A borrowed value that is moved is an error already.
            let moved = |v: &ValueId| {
                let d = flow.values[v.index()].clone();
                d.filter(|d| matches!(d, Doubt::Captured { .. }))
            };
            match i.op.inner() {
                Op::Store(_, p, v) => match (&p.base, p.proj.is_empty()) {
                    (Base::Local(l), true) if !is_param(*l) => {}
                    _ => refuse(moved(v)),
                },
                Op::Make(vs) | Op::MakeVariant(_, vs) => vs.iter().for_each(|v| refuse(moved(v))),
                Op::Widen(v) | Op::MakeDyn(v) | Op::Repeat(v) => refuse(moved(v)),
                Op::Call(callee, args) | Op::Project { callee, args, .. } => {
                    let params = declared(kinds, callee);
                    for (n, a) in args.iter().enumerate() {
                        // A parameter of a function type that borrows keeps
                        // nothing.
                        let fits = params
                            .as_ref()
                            .is_none_or(|p| p.get(n).is_some_and(|t| is_fn(*t)));
                        match a {
                            Arg::Own(v) => refuse(moved(v)),
                            a if !fits => refuse(flow.arg(a)),
                            _ => {}
                        }
                    }
                }
                Op::Spawn {
                    how, body, args, ..
                } => {
                    let doubts: Vec<_> = args.iter().map(|a| flow.arg(a)).collect();
                    if *how == TaskKind::Inside {
                        inside[*body as usize] = doubts;
                        continue;
                    }
                    let names = f.closures[*body as usize].param_locals();
                    for (d, param) in doubts.iter().zip(names) {
                        if let Some(d) = d {
                            let name = param.name.as_deref().unwrap_or("_");
                            report.sends_function(kinds.db, name, param.ty, d, i.span);
                        }
                    }
                }
                Op::MakeClosure(n, args) => {
                    inside[*n as usize] = args.iter().map(|a| flow.arg(a)).collect();
                }
                _ => {}
            }
        }
        let kept = match &b.term {
            Some(Term::Return(v)) => flow.values[v.index()].clone(),
            Some(Term::Yield { place, .. }) => flow.place(place),
            _ => None,
        };
        if let Some(d @ Doubt::Captured { at, .. }) = &kept {
            report.keeps(kinds.db, d, *at);
        }
    }
    inside
}

/// The types of the parameters as the function declares them: `T` stays a
/// parameter. `None` for a function value, which has only its type.
fn declared(kinds: &Kinds, callee: &Callee) -> Option<Vec<Ty>> {
    let (func, given) = match callee {
        Callee::Fn { func, .. } => (func.clone(), 0),
        Callee::Cap { cap, name } => {
            let func = FnRef::TraitMethod {
                trait_: cap.clone(),
                name: name.clone(),
            };
            // The implementation isn't an argument.
            (func, 1)
        }
        Callee::Value(_) | Callee::Place(_) => return None,
    };
    let h = declare::header(kinds.db, &func, None, &[]);
    let params = h.map_or(Vec::new(), |h| h.params);
    Some(params.into_iter().skip(given).map(|(_, t)| t).collect())
}

impl Flow<'_> {
    fn place(&self, p: &Place) -> Option<Doubt> {
        match (&p.base, p.proj.is_empty()) {
            (Base::Local(l), true) => self.locals[l.index()].clone(),
            (Base::Access(v), true) => self.values[v.index()].clone(),
            _ => None,
        }
    }

    fn arg(&self, a: &Arg) -> Option<Doubt> {
        match a {
            Arg::Own(v) | Arg::Lend(v) => self.values[v.index()].clone(),
            Arg::Read(p) | Arg::ReadAs(p, _) | Arg::Mut(p) => self.place(p),
        }
    }

    fn value(&mut self, v: Option<ValueId>, d: Option<Doubt>) {
        if let (Some(v), Some(d)) = (v, d)
            && self.values[v.index()].is_none()
        {
            self.values[v.index()] = Some(d);
            self.changed = true;
        }
    }

    fn local(&mut self, l: LocalId, d: Option<Doubt>) {
        if d.is_some() && self.locals[l.index()].is_none() {
            self.locals[l.index()] = d;
            self.changed = true;
        }
    }

    /// What the closure number `n` captured that isn't `Send`.
    fn captured(&self, n: u32, args: &[Arg], at: Span) -> Option<Doubt> {
        let names = self.f.closures[n as usize].param_locals();
        args.iter().zip(names).find_map(|(a, param)| {
            if let Some(d) = self.arg(a) {
                return Some(d);
            }
            let ty = match a.place() {
                Some(p) => ty_of(self.kinds, self.f, p),
                None => param.ty,
            };
            Some(Doubt::Captured {
                name: param.name.clone().unwrap_or_else(|| "_".into()),
                ty,
                why: not_send(self.kinds.db, ty, self.kinds.bounds())?,
                at,
            })
        })
    }

    fn pass(&mut self) {
        for b in self.f.blocks.iter() {
            for i in &b.insts {
                match i.op.inner() {
                    Op::Store(_, p, v) if p.proj.is_empty() => {
                        if let Base::Local(l) = p.base {
                            self.local(l, self.values[v.index()].clone());
                        }
                    }
                    Op::Bind { local, place, .. } => self.local(*local, self.place(place)),
                    Op::Load(_, place) | Op::BeginAccess { place, .. } => {
                        self.value(i.result, self.place(place));
                    }
                    // Nothing keeps a closure of a chain.
                    Op::MakeClosure(n, _) if self.f.closures[*n as usize].chained => {}
                    Op::MakeClosure(n, args) => {
                        self.value(i.result, self.captured(*n, args, i.span));
                    }
                    _ => {}
                }
            }
            let mut jumps = Vec::new();
            if let Some(t) = &b.term {
                t.each_target(&mut |to, args| {
                    let params = &self.f.blocks[to].params;
                    jumps.extend(params.iter().copied().zip(args.iter().copied()));
                });
            }
            for (param, v) in jumps {
                self.value(Some(param), self.values[v.index()].clone());
            }
        }
    }
}
