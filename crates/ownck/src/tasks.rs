//! Tasks (`https://github.com/tsootr/reference/blob/main/concurrency.md`): what they borrow until their
//! scope ends (`E0901`, `E0310`), what may cross into them (`E0902`), and
//! handles that would outlive their scope (`E0903`).
//!
//! A loop can start a task several times, so unlike the other borrows,
//! those of tasks are followed around loops until nothing changes.

use crate::access::{Holder, Loans, are_apart, uses};
use crate::body::{Body, overlap};
use crate::flow;
use crate::kinds::Kind;
use crate::paths::ty_of;
use crate::report::{Borrower, Report, Use};
use base::idx::Idx;
use base::source::Span;
use sir::{Arg, Base, BlockId, Function, Load, LocalId, Op, Place, Proj, TaskKind, Term, ValueId};
use std::collections::BTreeMap;
use std::rc::Rc;
use types::shape::not_send;
use types::{Ty, TyKind, pool};

/// A variable that a task borrows.
#[derive(Debug)]
struct Lent {
    /// The `spawn`: its block and position.
    at: (BlockId, usize),
    scope: ValueId,
    /// The storage behind it.
    real: Place,
    /// The borrows that it is reached through.
    via: Vec<Holder>,
    /// The `for` loops that it is an item of.
    items: Vec<ValueId>,
    /// A list whose items the passes of a `parallel for` share out: each
    /// uses only the one with its own number.
    shared_out: Option<Place>,
    /// The task is a pass of a `parallel for`.
    in_loop: bool,
    borrower: Borrower,
}

/// The borrows of the tasks that may be running. The bits are for the loops
/// in `Tasks::loops`: a set one says that the loop has gone on since, so
/// that its item is another one now.
type Open = BTreeMap<usize, u64>;

struct Tasks<'b> {
    b: &'b Body<'b>,
    loans: &'b Loans,
    bodies: &'b [Rc<Function>],
    lent: Vec<Lent>,
    /// The accesses of `for` loops with items that tasks borrow.
    loops: Vec<ValueId>,
    /// The values that give the position in a loop: its item changes when
    /// they do.
    steps: Vec<(ValueId, u64)>,
}

pub fn check(b: &Body, loans: &Loans, bodies: &[Rc<Function>], report: &mut Report) {
    let insts = || b.f.blocks.iter().flat_map(|x| &x.insts);
    if !insts().any(|i| {
        matches!(
            i.op,
            Op::Spawn { .. } | Op::MakeClosure(..) | Op::MakeDyn(_)
        ) || lent_as(&i.op).next().is_some()
    }) {
        return;
    }
    crossing(b, bodies, report);
    let mut t = Tasks {
        b,
        loans,
        bodies,
        lent: Vec::new(),
        loops: Vec::new(),
        steps: Vec::new(),
    };
    t.collect();
    if !t.lent.is_empty() {
        t.follow(report);
    }
}

impl Tasks<'_> {
    fn collect(&mut self) {
        for (id, block) in self.b.f.blocks.iter_enumerated() {
            for (n, i) in block.insts.iter().enumerate() {
                let Op::Spawn {
                    scope,
                    how,
                    body,
                    args,
                } = &i.op
                else {
                    continue;
                };
                for (k, a) in args.iter().enumerate() {
                    let Some(place) = a.place() else { continue };
                    let (Some(real), via) = self.loans.real(self.b, place) else {
                        continue;
                    };
                    let mut items = Vec::new();
                    for h in via.iter().copied() {
                        if let Holder::Access(v) = h
                            && let Some(step) = self.step_of(place, v)
                        {
                            let bit = self.bit(v);
                            self.steps.push((step, bit));
                            items.push(v);
                        }
                    }
                    let shared_out = match how {
                        TaskKind::Each(Some(index)) => {
                            let body = &self.bodies[*body as usize];
                            own_items(body, k, *index as usize).then(|| place.clone())
                        }
                        _ => None,
                    };
                    self.lent.push(Lent {
                        at: (id, n),
                        scope: *scope,
                        real,
                        via,
                        items,
                        shared_out,
                        in_loop: matches!(how, TaskKind::Each(_)),
                        borrower: Borrower {
                            what: match how {
                                TaskKind::Each(_) => "the loop".into(),
                                _ => "a task".into(),
                            },
                            mutable: matches!(a, Arg::Mut(_)),
                            span: i.span,
                        },
                    });
                }
            }
        }
    }

    /// The bit of the loop with the access `v`. There is none after 64: its
    /// items count as the same one then.
    fn bit(&mut self, v: ValueId) -> u64 {
        let n = self.loops.iter().position(|l| *l == v);
        let n = n.unwrap_or_else(|| {
            self.loops.push(v);
            self.loops.len() - 1
        });
        1u64.checked_shl(n as u32).unwrap_or(0)
    }

    /// The position in the loop with the access `v` that `place` is part of.
    fn step_of(&self, place: &Place, v: ValueId) -> Option<ValueId> {
        let mut insts = self.b.f.blocks.iter().flat_map(|b| &b.insts);
        insts.find(|i| i.result == Some(v) && matches!(i.op, Op::BeginAccess { .. }))?;
        let mut p = place;
        loop {
            match &p.base {
                Base::Access(a) if *a == v => {
                    return match p.proj.first() {
                        Some(Proj::Index(i)) => Some(*i),
                        _ => None,
                    };
                }
                Base::Access(a) => p = self.loans.place_of(*a)?,
                Base::Local(l) => p = self.b.paths.names[l.index()].as_ref()?,
                Base::Item(_) => return None,
            }
        }
    }

    fn follow(&self, report: &mut Report) {
        let mut at: Vec<Option<Open>> = vec![None; self.b.f.blocks.len()];
        at[flow::first().index()] = Some(Open::new());
        let mut work = vec![flow::first()];
        while let Some(id) = work.pop() {
            let mut open = at[id.index()].clone().expect("it was reached");
            self.block(id, &mut open, None);
            let Some(term) = &self.b.f.blocks[id].term else {
                continue;
            };
            flow::successors(term, &mut |to| {
                let known = &mut at[to.index()];
                let new = match known {
                    None => open.clone(),
                    Some(k) => joined(k, &open),
                };
                if known.as_ref() != Some(&new) {
                    *known = Some(new);
                    work.push(to);
                }
            });
        }
        for (i, open) in at.into_iter().enumerate() {
            if let Some(mut open) = open {
                self.block(BlockId::from_usize(i), &mut open, Some(report));
            }
        }
    }

    /// What the block `id` does to the open borrows. With a report, its uses
    /// are checked.
    fn block(&self, id: BlockId, open: &mut Open, mut report: Option<&mut Report>) {
        let block = &self.b.f.blocks[id];
        for (n, i) in block.insts.iter().enumerate() {
            if let Some(report) = &mut report
                && !open.is_empty()
            {
                let task = matches!(i.op, Op::Spawn { .. }).then_some((id, n));
                uses(self.b, i, &mut |p, how| {
                    self.check(open, p, how, task, i.span, report);
                });
            }
            if let Op::EndScope { scope, .. } = i.op.inner() {
                open.retain(|l, _| self.lent[*l].scope != *scope);
            }
            if let Some(v) = i.result {
                // A loop starts again: the items may be the same ones.
                if let Some(n) = self.loops.iter().position(|l| *l == v) {
                    let bit = 1u64.checked_shl(n as u32).unwrap_or(0);
                    open.values_mut().for_each(|b| *b &= !bit);
                }
                for (step, bit) in &self.steps {
                    if *step == v {
                        open.values_mut().for_each(|b| *b |= bit);
                    }
                }
            }
            if matches!(i.op, Op::Spawn { .. }) {
                for (l, lent) in self.lent.iter().enumerate() {
                    if lent.at == (id, n) {
                        open.insert(l, 0);
                    }
                }
            }
        }
        if let (Some(report), Some(Term::Yield { place, mutable, .. })) = (report, &block.term) {
            let how = if *mutable { Use::Change } else { Use::Look };
            let span = block.insts.last().map_or(self.b.f.span, |i| i.span);
            self.check(open, place, how, None, span, report);
        }
    }

    /// Reports the use of `p`, by the new task `task` or by the code of the
    /// scope, when a running task forbids it.
    fn check(
        &self,
        open: &Open,
        p: &Place,
        how: Use,
        task: Option<(BlockId, usize)>,
        span: Span,
        report: &mut Report,
    ) {
        let (Some(real), via) = self.loans.real(self.b, p) else {
            return;
        };
        for (l, past) in open {
            let lent = &self.lent[*l];
            if (how == Use::Look && !lent.borrower.mutable) || !overlap(&lent.real, &real) {
                continue;
            }
            if are_apart(self.b, &lent.via, &via) {
                continue;
            }
            // Another item of the same run of a loop.
            let other = lent.items.iter().any(|v| {
                let n = self.loops.iter().position(|l| l == v);
                let bit = n.and_then(|n| 1u64.checked_shl(n as u32)).unwrap_or(0);
                past & bit != 0 && via.contains(&Holder::Access(*v))
            });
            let same_loop = task == Some(lent.at) && lent.shared_out.as_ref() == Some(p);
            if other || same_loop {
                continue;
            }
            return match task {
                Some(at) if how != Use::Move => {
                    let both = lent.borrower.mutable && how == Use::Change;
                    report.two_tasks(
                        self.b,
                        p,
                        both,
                        (at == lent.at, lent.in_loop),
                        lent.borrower.span,
                        span,
                    );
                }
                _ => report.borrowed(self.b, p, how, &lent.borrower, span),
            };
        }
    }
}

/// Whether `body` uses its parameter number `list` only through the item
/// with the number `index`, which is another parameter: `list[index]`, or
/// `list.field[index]`.
fn own_items(body: &Function, list: usize, index: usize) -> bool {
    let param = |n: usize| LocalId::from_usize(n);
    let is_index = |v: ValueId| match made_by(body, v) {
        Some(Op::Load(_, p)) => p.proj.is_empty() && p.base == Base::Local(param(index)),
        _ => false,
    };
    let mut fine = true;
    let mut see = |p: &Place| {
        if p.base == Base::Local(param(list)) {
            let mut parts = p.proj.iter();
            let first = parts.find(|p| !matches!(p, Proj::Field(_)));
            fine &= matches!(first, Some(Proj::Index(v)) if is_index(*v));
        }
    };
    for b in body.blocks.iter() {
        for i in &b.insts {
            i.op.each_place(&mut see);
        }
        if let Some(Term::Yield { place, .. }) = &b.term {
            see(place);
        }
    }
    fine
}

/// What may be open when either of two ways was taken.
fn joined(a: &Open, b: &Open) -> Open {
    let mut out = a.clone();
    for (l, past) in b {
        out.entry(*l).and_modify(|p| *p &= past).or_insert(*past);
    }
    out
}

// ---- What crosses into a task -----------------------------------------------

/// The scope that a task or a `Spawner` belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Of {
    /// A scope of this function.
    Here(ValueId),
    /// The one of a variable that the function was given.
    Given(LocalId),
}

fn crossing(b: &Body, bodies: &[Rc<Function>], report: &mut Report) {
    let f = &b.f;
    for i in f.blocks.iter().flat_map(|x| &x.insts) {
        for (p, to) in lent_as(&i.op) {
            becomes_dyn(b, ty_of(b.kinds, f, p), to, i.span, report);
        }
        match &i.op {
            Op::Spawn {
                scope,
                how,
                body,
                args,
            } => {
                let inside = *how == TaskKind::Inside;
                let body = &bodies[*body as usize];
                let scope = scope_of(b, *scope);
                for (a, param) in args.iter().zip(body.param_locals()) {
                    let name = param.name.as_deref().unwrap_or("_");
                    if !inside && let Some(why) = not_send(b.kinds.db, param.ty, b.kinds.bounds()) {
                        report.not_send(b, name, param.ty, &why, i.span);
                    }
                    let Arg::Own(v) = a else { continue };
                    if param.mutable && b.kinds.kind(param.ty) != Kind::Unique {
                        report.changes_copy(b, name, i.span);
                    }
                    if let Some(what) = handle(b, param.ty) {
                        let of = scope_of(b, *v);
                        let lives = match (scope, of) {
                            // Values are numbered in the order of the source.
                            (Of::Here(s), Of::Here(o)) => o <= s,
                            (Of::Here(_), Of::Given(_)) => true,
                            (s, o) => s == o,
                        };
                        if !lives {
                            report.outlives_scope(b, name, what, "a task of another scope", i.span);
                        }
                    }
                }
                if !inside
                    && let Some(TyKind::Adt(_, of)) =
                        i.result.map(|v| pool(b.kinds.db).kind(f.values[v].ty))
                {
                    for ty in of.iter() {
                        if let Some(why) = not_send(b.kinds.db, *ty, b.kinds.bounds()) {
                            report.result_not_send(b, *ty, &why, i.span);
                        }
                    }
                }
            }
            Op::MakeClosure(body, args) => {
                let body = &bodies[*body as usize];
                for (a, param) in args.iter().zip(body.param_locals()) {
                    if let Arg::Own(_) = a
                        && let Some(what) = handle(b, param.ty)
                    {
                        let name = param.name.as_deref().unwrap_or("_");
                        report.outlives_scope(
                            b,
                            name,
                            what,
                            "a closure that outlives the call",
                            i.span,
                        );
                    }
                }
            }
            Op::MakeDyn(v) => {
                let to = i.result.map_or(Ty::ERROR, |v| f.values[v].ty);
                becomes_dyn(b, f.values[*v].ty, to, i.span, report);
            }
            _ => {}
        }
    }
}

/// The places that a call lends as another type.
fn lent_as(op: &Op) -> impl Iterator<Item = (&Place, Ty)> {
    let args = match op.inner() {
        Op::Call(_, args) | Op::Project { args, .. } => args.as_slice(),
        _ => &[],
    };
    args.iter().filter_map(|a| match a {
        Arg::ReadAs(p, to) => Some((p, *to)),
        _ => None,
    })
}

/// A `from` is used as a `to`: a `dyn`, or an `Option` of one. Only an error
/// that is `Send` can be a `dyn Error`.
fn becomes_dyn(b: &Body, from: Ty, to: Ty, span: Span, report: &mut Report) {
    let pool = pool(b.kinds.db);
    let mut to = to;
    while let TyKind::Adt(_, args) = pool.kind(to) {
        let Some(t) = args.first() else { return };
        to = *t;
    }
    if matches!(pool.kind(to), TyKind::Dyn(_))
        && not_send(b.kinds.db, to, &[]).is_none()
        && let Some(why) = not_send(b.kinds.db, from, b.kinds.bounds())
    {
        report.not_send_error(b, from, &why, span);
    }
}

/// `Task` or `Spawner`, when `ty` is one.
fn handle(b: &Body, ty: Ty) -> Option<&'static str> {
    types::check::holds_task(&pool(b.kinds.db), ty)
}

fn made_by(f: &Function, v: ValueId) -> Option<&Op> {
    let mut insts = f.blocks.iter().flat_map(|b| &b.insts);
    insts.find(|i| i.result == Some(v)).map(|i| i.op.inner())
}

/// The values that the variable `l` gets.
fn given(f: &Function, l: LocalId) -> impl Iterator<Item = ValueId> {
    let insts = f.blocks.iter().flat_map(|b| &b.insts);
    insts.filter_map(move |i| match &i.op {
        Op::Store(_, p, v) if p.proj.is_empty() && p.base == Base::Local(l) => Some(*v),
        _ => None,
    })
}

/// The scope of the handle `v`. Of several, the innermost.
fn scope_of(b: &Body, v: ValueId) -> Of {
    let mut v = v;
    for _ in 0..64 {
        match made_by(&b.f, v) {
            Some(Op::BeginScope) => return Of::Here(v),
            Some(Op::Spawn { scope, .. }) => v = *scope,
            Some(Op::Load(Load::Use, p)) => match b.resolve(p).base {
                Base::Local(l) => match given(&b.f, l).max() {
                    Some(from) => v = from,
                    None => return Of::Given(l),
                },
                _ => break,
            },
            _ => break,
        }
    }
    // Something else made it, such as a call: it can belong to every scope
    // that is open there.
    let insts: Vec<_> = b.f.blocks.iter().flat_map(|x| &x.insts).collect();
    let here = insts.iter().position(|i| i.result == Some(v));
    let open = |s: &ValueId| {
        let last = insts.iter().rposition(
            |i| matches!(i.op.inner(), Op::EndScope { scope, cancel: false } if scope == s),
        );
        last.is_none() || last > here
    };
    let begun = insts.iter().filter(|i| matches!(i.op, Op::BeginScope));
    let around = begun
        .filter_map(|i| i.result)
        .filter(|s| *s <= v && open(s));
    around
        .max()
        .map_or(Of::Given(LocalId::from_usize(0)), Of::Here)
}
