//! Exclusivity: while a value is borrowed, it isn't changed, and while it
//! is borrowed `mut`, nothing else uses it (`E0310`, `E0311`).
//!
//! A borrow lasts as long as its access is open (a `for` loop, a
//! `subscript`, `using`), until the call a closure is given to, until the
//! chain of iterators that has the closure is used up, or, for a name that
//! a pattern binds, until the last use of that name.

use crate::body::{Body, overlap, places_at_once};
use crate::flow;
use crate::kinds::Kind;
use crate::last_use::name_used_later;
use crate::report::{Borrower, Report, Use};
use base::idx::Idx;
use sir::{Arg, Base, BlockId, Function, LocalId, Op, Place, Term, ValueId};
use std::rc::Rc;

/// Who has a borrow.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Holder {
    Access(ValueId),
    Closure(ValueId),
    Name(LocalId),
}

/// A borrow that lasts longer than one instruction.
#[derive(Clone, Debug)]
struct Loan {
    holder: Holder,
    /// What is borrowed, as the program names it.
    place: Place,
    borrower: Borrower,
}

/// The borrows of a function.
#[derive(Debug)]
pub struct Loans {
    all: Vec<Loan>,
    /// The loan of each access.
    of: Vec<Option<u32>>,
}

/// The places that an instruction uses, and how.
pub fn uses(b: &Body, inst: &sir::Inst, f: &mut impl FnMut(&Place, Use)) {
    match &inst.op {
        Op::Load(_, p) => {
            let gives = inst
                .result
                .is_some_and(|v| b.used[v] && b.kinds.kind(b.f.values[v].ty) == Kind::Unique);
            f(p, if gives { Use::Move } else { Use::Look });
        }
        Op::Store(_, p, _) => f(p, Use::Change),
        Op::Tag(p) | Op::Provide { place: p, .. } => f(p, Use::Look),
        Op::BeginAccess { mutable, place } => {
            f(place, if *mutable { Use::Change } else { Use::Look });
        }
        op => {
            let mut all = Vec::new();
            places_at_once(op, &mut all);
            for (p, changes) in all {
                f(p, if changes { Use::Change } else { Use::Look });
            }
        }
    }
}

/// `bodies` are the closures of `b`.
pub fn check(b: &Body, bodies: &[Rc<Function>], report: &mut Report) -> Loans {
    let insts = || {
        b.f.blocks
            .iter()
            .filter(|x| !x.cleanup)
            .flat_map(|x| &x.insts)
    };
    let lasts = |op: &Op| match op {
        Op::Bind { .. } | Op::BeginAccess { .. } | Op::Provide { .. } | Op::Project { .. } => true,
        Op::MakeClosure(_, args) | Op::Spawn { args, .. } => {
            args.iter().any(|a| a.place().is_some())
        }
        _ => false,
    };
    if !insts().any(|i| lasts(&i.op)) {
        let none = Loans {
            all: Vec::new(),
            of: Vec::new(),
        };
        for i in insts() {
            at_once(b, &none, &i.op, i.span, report);
        }
        return none;
    }
    let mut loans = Loans {
        all: Vec::new(),
        of: vec![None; b.f.values.len()],
    };
    let mut seen = vec![false; b.f.blocks.len()];
    seen[flow::first().index()] = true;
    let mut work: Vec<(BlockId, Vec<u32>)> = vec![(flow::first(), Vec::new())];
    while let Some((id, mut open)) = work.pop() {
        let block = &b.f.blocks[id];
        for (i, inst) in block.insts.iter().enumerate() {
            let at = (id, i as u32);
            uses(b, inst, &mut |p, how| {
                loans.check(b, &open, p, how, at, inst.span, report);
            });
            at_once(b, &loans, &inst.op, inst.span, report);
            loans.close(b, &mut open, &inst.op);
            loans.open(b, bodies, &mut open, inst);
        }
        let Some(term) = &block.term else { continue };
        if let Term::Yield { place, mutable, .. } = term {
            let how = if *mutable { Use::Change } else { Use::Look };
            let at = (id, block.insts.len() as u32);
            let span = block.insts.last().map_or(b.f.span, |i| i.span);
            loans.check(b, &open, place, how, at, span, report);
        }
        flow::successors(term, &mut |to| {
            if !std::mem::replace(&mut seen[to.index()], true) {
                let mut open = open.clone();
                open.retain(|n| match loans.all[*n as usize].holder {
                    Holder::Closure(v) => !b.carried.ends_before(&b.f, term, to, v),
                    _ => true,
                });
                work.push((to, open));
            }
        });
    }
    loans
}

/// Reports a call that is given overlapping places, one of them to change.
fn at_once(b: &Body, loans: &Loans, op: &Op, span: base::source::Span, report: &mut Report) {
    let takes = |op: &Op| {
        matches!(
            op,
            Op::Call(..) | Op::Project { .. } | Op::MakeClosure(..) | Op::Spawn { .. }
        )
    };
    if !takes(op.inner()) {
        return;
    }
    let mut all = Vec::new();
    places_at_once(op, &mut all);
    if all.len() < 2 || !all.iter().any(|p| p.1) {
        return;
    }
    let real: Vec<(Option<Place>, Vec<Holder>)> = all.iter().map(|p| loans.real(b, p.0)).collect();
    for (i, x) in all.iter().enumerate() {
        for (j, y) in all.iter().enumerate().skip(i + 1) {
            if (x.1 || y.1)
                && let ((Some(p), of_x), (Some(q), of_y)) = (&real[i], &real[j])
                && overlap(p, q)
                && !are_apart(b, of_x, of_y)
            {
                let changed = if x.1 { x.0 } else { y.0 };
                report.at_once(b, changed, x.1 && y.1, span);
            }
        }
    }
}

/// Whether a name in `x` and one in `y` stand for different parts of what one
/// pattern matched.
pub fn are_apart(b: &Body, x: &[Holder], y: &[Holder]) -> bool {
    let apart = |a: &Holder, c: &Holder| match (a, c) {
        (Holder::Name(a), Holder::Name(c)) => {
            b.paths.apart[a.index()].contains(c) || b.paths.apart[c.index()].contains(a)
        }
        _ => false,
    };
    x.iter().any(|a| y.iter().any(|c| apart(a, c)))
}

impl Loans {
    /// The place that the access `v` is to.
    pub fn place_of(&self, v: ValueId) -> Option<&Place> {
        let n = self.of.get(v.index()).copied().flatten()?;
        Some(&self.all[n as usize].place)
    }

    /// The storage behind `p`, and the borrows it is reached through.
    /// `None` when it isn't a variable: a temporary value.
    pub fn real(&self, b: &Body, p: &Place) -> (Option<Place>, Vec<Holder>) {
        let (mut p, mut via) = (p.clone(), Vec::new());
        loop {
            let whole = match p.base {
                Base::Local(l) => match &b.paths.names[l.index()] {
                    Some(whole) => {
                        via.push(Holder::Name(l));
                        whole
                    }
                    None => return (Some(p), via),
                },
                Base::Access(v) => {
                    via.push(Holder::Access(v));
                    match self.place_of(v) {
                        Some(p) => p,
                        None => return (None, via),
                    }
                }
                Base::Item(_) => return (Some(p), via),
            };
            let rest = std::mem::take(&mut p.proj);
            p = whole.clone();
            p.proj.extend(rest);
        }
    }

    /// Reports the use of `p` if an open borrow forbids it.
    #[allow(clippy::too_many_arguments)]
    fn check(
        &self,
        b: &Body,
        open: &[u32],
        p: &Place,
        how: Use,
        at: crate::body::At,
        span: base::source::Span,
        report: &mut Report,
    ) {
        let matters = |n: &&u32| how != Use::Look || self.all[**n as usize].borrower.mutable;
        if !open.iter().any(|n| matters(&n)) {
            return;
        }
        let (Some(real), via) = self.real(b, p) else {
            return;
        };
        for n in open.iter().filter(matters) {
            let loan = &self.all[*n as usize];
            if via.contains(&loan.holder) {
                continue;
            }
            let (Some(lent), mut names) = self.real(b, &loan.place) else {
                continue;
            };
            names.push(loan.holder);
            if !overlap(&lent, &real) || are_apart(b, &names, &via) {
                continue;
            }
            if let Holder::Name(l) = loan.holder {
                // What is moved and used again is reported as a move.
                if how == Use::Move || !name_used_later(b, l, at) {
                    continue;
                }
            }
            return report.borrowed(b, p, how, &loan.borrower, span);
        }
    }

    /// Ends the borrows that `op` ends.
    fn close(&self, b: &Body, open: &mut Vec<u32>, op: &Op) {
        if open.is_empty() {
            return;
        }
        let ended = |h: Holder| match (h, op) {
            (Holder::Access(v), Op::EndAccess(e)) => v == *e,
            (Holder::Name(l), Op::Dead(d)) => l == *d,
            (Holder::Closure(v), op) => b.carried.ends(op, v),
            _ => false,
        };
        open.retain(|n| !ended(self.all[*n as usize].holder));
    }

    /// Adds the borrows that `inst` starts.
    fn open(&mut self, b: &Body, bodies: &[Rc<Function>], open: &mut Vec<u32>, inst: &sir::Inst) {
        let mut add = |holder: Holder, place: &Place, mutable: bool, what: String| {
            let n = self.all.len() as u32;
            if let Holder::Access(v) = holder {
                self.of[v.index()] = Some(n);
            }
            open.push(n);
            self.all.push(Loan {
                holder,
                place: place.clone(),
                borrower: Borrower {
                    what,
                    mutable,
                    span: inst.span,
                },
            });
        };
        match (&inst.op, inst.result) {
            (Op::BeginAccess { mutable, place }, Some(v)) => {
                add(Holder::Access(v), place, *mutable, "the `for` loop".into());
            }
            (Op::Provide { place, .. }, Some(v)) => {
                add(Holder::Access(v), place, false, "`using`".into());
            }
            (Op::Project { mutable, args, .. }, Some(v)) => {
                if let Some(place) = args.first().and_then(Arg::place) {
                    add(Holder::Access(v), place, *mutable, "this index".into());
                }
            }
            (Op::MakeClosure(i, args), Some(v)) => {
                // A function given where another type of function is expected
                // is wrapped in a closure that the program doesn't have: what
                // that one captures has no name.
                let mut captured = bodies[*i as usize].param_locals().zip(args);
                let what = match captured.all(|(l, _)| l.name.is_some()) {
                    true => "the closure",
                    false => "the same call",
                };
                for a in args {
                    if let Some(place) = a.place() {
                        let mutable = matches!(a, Arg::Mut(_));
                        add(Holder::Closure(v), place, mutable, what.into());
                    }
                }
            }
            (
                Op::Bind {
                    local,
                    mutable,
                    place,
                    ..
                },
                _,
            ) => {
                let name = b.f.locals[*local].name.as_deref().unwrap_or("_");
                add(Holder::Name(*local), place, *mutable, format!("`{name}`"));
            }
            _ => {}
        }
    }
}
