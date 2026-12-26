//! Initialisation: a variable has a value wherever it is used, a `val` gets
//! one once, and a `mut` parameter is given back with one (`E0304`,
//! `E0303`).

use crate::body::Body;
use crate::flow::{self, Effect, Held, Holds, State};
use crate::paths::{Owner, owner};
use crate::report::Report;
use base::idx::Idx;
use base::source::Span;
use sir::{Op, Term};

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
                        panics.push((*root, inst.span));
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
    for (root, span) in panics {
        given_back(b, root, Some(span), report);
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

/// Reports the first move out of the `mut` parameter whose path is `root`.
fn given_back(b: &Body, root: u32, panics: Option<Span>, report: &mut Report) {
    let r = b.paths.range(root);
    for (id, block) in b.f.blocks.iter_enumerated() {
        let mut steps = b.steps.of(id).iter();
        let taken = steps.find(|s| s.effect == Effect::Take && s.overlaps(&r));
        if let Some(s) = taken
            && let Some(inst) = block.insts.get(s.inst as usize)
            && let Op::Load(_, p) = &inst.op
        {
            return report.not_given_back(b, p, inst.span, panics);
        }
    }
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
