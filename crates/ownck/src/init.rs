//! Initialisation: a variable has a value wherever it is used, a `val` gets
//! one once, and a `mut` parameter is given back with one (`E0304`,
//! `E0303`).

use crate::body::Body;
use crate::flow::{self, Effect, Held, Holds, State};
use crate::paths::{Owner, owner};
use crate::report::Report;
use base::idx::Idx;
use base::source::Span;
use sir::{BlockId, Op, Term};
use std::ops::Range;

/// Works out what the variables hold at each block, and reports the uses
/// that find nothing.
pub fn check(b: &Body, report: &mut Report) -> Held {
    let held = flow::held(b, flow::first(), &flow::start(b));
    if b.paths.nodes.is_empty() {
        return held;
    }
    let lent: Vec<u32> =
        b.f.locals
            .indices()
            .filter(|l| owner(&b.f, *l) == Owner::Lent)
            .filter_map(|l| b.paths.root(l))
            .collect();
    let mut panics = Vec::new();
    for (id, block) in b.f.blocks.iter_enumerated() {
        if !held.reached[id.index()] || b.steps.of(id).is_empty() && lent.is_empty() {
            continue;
        }
        let mut s = held.at(id);
        let mut steps = b.steps.blocks[id.index()].clone().peekable();
        for (i, inst) in block.insts.iter().enumerate() {
            while let Some(n) = steps.next_if(|n| b.steps.list[*n].inst as usize == i) {
                step(b, &s, n, inst.span, report);
                s.step(&b.steps.list[n], b.steps.copied[n]);
            }
            if !lent.is_empty() && can_panic(b, &inst.op) {
                for root in &lent {
                    if s.holds(&b.paths.range(*root)) != Holds::Full {
                        panics.push((*root, (id, i)));
                    }
                }
            }
        }
        let end = block.insts.last().map_or(b.f.span, |i| i.span);
        for n in steps {
            step(b, &s, n, end, report);
        }
        if matches!(block.term, Some(Term::Return(_) | Term::Yield { .. })) {
            for root in &lent {
                if s.holds(&b.paths.range(*root)) != Holds::Full {
                    given_back(b, *root, None, report);
                }
            }
        }
    }
    // A parameter that never gets a value back was reported above.
    for (root, at) in panics {
        given_back(b, root, Some(at), report);
    }
    held
}

/// Reports what step `n` finds missing, or finds there already.
fn step(b: &Body, s: &State, n: usize, span: Span, report: &mut Report) {
    let step = b.steps.list[n];
    if step.effect == Effect::Panic {
        return;
    }
    let l = b.paths.local(step.lo);
    let holds = s.holds(&step.range());
    let owned = owner(&b.f, l) == Owner::Here;
    match step.effect {
        Effect::Read | Effect::Take if owned && holds != Holds::Full => {
            report.not_assigned(b, l, span);
        }
        Effect::Assign if owned && holds != Holds::Empty => {
            let local = &b.f.locals[l];
            let whole = b.paths.nodes[step.lo as usize].parent.is_none();
            if whole && local.param.is_none() && local.name.is_some() && !local.mutable {
                report.assigned_twice(b, l, span);
            }
        }
        _ => {}
    }
}

/// An instruction: its block, and its position there.
type Position = (BlockId, usize);

/// Reports the first move out of the `mut` parameter whose path is `root`
/// that is still without a new value at `panics`, or where the function ends.
fn given_back(b: &Body, root: u32, panics: Option<Position>, report: &mut Report) {
    let r = b.paths.range(root);
    let mut taken = Vec::new();
    for (id, block) in b.f.blocks.iter_enumerated() {
        for n in b.steps.blocks[id.index()].clone() {
            let s = &b.steps.list[n];
            if s.effect == Effect::Take
                && s.overlaps(&r)
                && let Some(inst) = block.insts.get(s.inst as usize)
                && let Op::Load(_, p) = &inst.op
                && stays_empty(b, (id, n + 1), &s.range(), panics)
            {
                taken.push((p, inst.span));
            }
        }
    }
    if let Some((p, span)) = taken.into_iter().min_by_key(|(_, span)| span.lo) {
        let panics = panics.map(|(id, i)| b.f.blocks[id].insts[i].span);
        report.not_given_back(b, p, span, panics);
    }
}

/// Whether a way leads from a step to `to`, or to the end of the function,
/// on which one of the paths in `r` gets no new value.
fn stays_empty(b: &Body, from: Position, r: &Range<u32>, to: Option<Position>) -> bool {
    let mut seen = vec![false; b.f.blocks.len()];
    let mut waiting = vec![from];
    while let Some((id, first)) = waiting.pop() {
        let block = &b.f.blocks[id];
        let mut left: Vec<u32> = r.clone().collect();
        // The instruction that `first` belongs to is over.
        let after = match first.checked_sub(1) {
            Some(n) if b.steps.blocks[id.index()].contains(&n) && (id, first) == from => {
                b.steps.list[n].inst as usize + 1
            }
            _ => 0,
        };
        let stop = to.filter(|t| t.0 == id && t.1 >= after).map(|t| t.1);
        for s in &b.steps.list[first..b.steps.blocks[id.index()].end] {
            if stop.is_some_and(|i| s.inst as usize > i) {
                break;
            }
            if s.effect == Effect::Assign {
                left.retain(|p| !s.range().contains(p));
            }
        }
        if left.is_empty() {
            continue;
        }
        if stop.is_some() {
            return true;
        }
        let Some(term) = &block.term else { continue };
        if to.is_none() && matches!(term, Term::Return(_) | Term::Yield { .. }) {
            return true;
        }
        flow::successors(term, &mut |next| {
            if !std::mem::replace(&mut seen[next.index()], true) {
                waiting.push((next, b.steps.blocks[next.index()].start));
            }
        });
    }
    false
}

/// Whether the instruction may still panic once the pass has decided what
/// it does.
fn can_panic(b: &Body, op: &Op) -> bool {
    match op {
        Op::Dead(l) => !b.is_name(*l) && !b.kinds.drops_quietly(b.f.locals[*l].ty),
        Op::Bind { .. } => false,
        Op::Store(_, p, _) => {
            // Whether an old value is destroyed: not where there is none.
            let exact = b.paths.find(&b.resolve(p)).is_some_and(|f| f.exact);
            !exact && op.can_panic()
        }
        op => op.can_panic(),
    }
}
