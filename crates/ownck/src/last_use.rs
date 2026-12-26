//! Moves: a value is given away at the last use of its variable (`E0301`,
//! `E0302`).

use crate::body::{At, Body};
use crate::flow::{self, Effect};
use crate::kinds::Kind;
use crate::report::Report;
use base::idx::Idx;
use base::source::Span;
use sir::{BlockId, Op, Place};
use std::ops::Range;

/// Decides for each use that needs ownership whether it moves or copies the
/// value, and reports those that can do neither.
pub fn check(b: &mut Body, report: &mut Report) {
    if b.paths.nodes.is_empty() {
        return;
    }
    let rows = flow::used_later(b, false);
    let mut now = vec![0; b.paths.nodes.len().div_ceil(64)];
    // A value that is copied implicitly is copied while something borrows
    // it. For any other value, moving it then is an error (`E0310`).
    let kept = b.steps.list.iter().any(|s| s.effect == Effect::Keep);
    let kept_rows = kept.then(|| flow::used_later(b, true));
    let mut kept_now = now.clone();
    let mut wrong = Vec::new();
    for i in 0..b.f.blocks.len() {
        let id = BlockId::from_usize(i);
        flow::after(b, &rows, id, &mut now);
        if let Some(rows) = &kept_rows {
            flow::after(b, rows, id, &mut kept_now);
        }
        for n in b.steps.blocks[i].clone().rev() {
            let s = b.steps.list[n];
            if s.effect == Effect::Take {
                let counted = b.kinds.kind(b.paths.nodes[s.lo as usize].ty) == Kind::Counted;
                let later = flow::any(&now, &s.range());
                if counted {
                    b.steps.copied[n] = later || (kept && flow::any(&kept_now, &s.range()));
                } else if later {
                    wrong.push((id, n));
                }
            }
            flow::before(&rows, &s, false, &mut now);
            if let Some(rows) = &kept_rows {
                flow::before(rows, &s, true, &mut kept_now);
            }
        }
    }
    for (id, n) in wrong {
        let s = b.steps.list[n];
        let inst = &b.f.blocks[id].insts[s.inst as usize];
        let Op::Load(_, p) = &inst.op else {
            unreachable!("only a load gives a value away")
        };
        if b.looked_at(&b.resolve(p), inst.span) {
            // Reported already: a clause can't give it away.
            continue;
        }
        let later = next_use(b, id, n + 1, &s.range());
        match (&b.f.id, later) {
            (sir::FnRef::Checked(_), Some(later)) => report.given_to_function(b, p, later.span),
            _ => report.used_after(b, p, inst.span, later),
        }
    }
}

/// An instruction that uses a path again.
#[derive(Clone, Copy, Debug)]
pub struct Later {
    pub span: Span,
    pub call: bool,
}

/// Where the paths in `r` are used next after step `from` of `id`, before
/// they get a new value. The ways without a panic are searched first.
fn next_use(b: &Body, id: BlockId, from: usize, r: &Range<u32>) -> Option<Later> {
    let mut seen = vec![false; b.f.blocks.len()];
    let mut queue = std::collections::VecDeque::from([(id, from)]);
    let mut panics = Vec::new();
    loop {
        let Some((id, from)) = queue.pop_front() else {
            queue.push_back(panics.pop()?);
            continue;
        };
        let block = &b.f.blocks[id];
        let mut left: Vec<u32> = r.clone().collect();
        for n in from..b.steps.blocks[id.index()].end {
            let s = &b.steps.list[n];
            match s.effect {
                Effect::Read | Effect::Take if left.iter().any(|p| s.range().contains(p)) => {
                    let inst = block.insts.get(s.inst as usize).or(block.insts.last());
                    return inst.map(|i| Later {
                        span: i.span,
                        call: matches!(i.op.inner(), Op::Call(..) | Op::Project { .. }),
                    });
                }
                Effect::Assign | Effect::Start | Effect::End => {
                    left.retain(|p| !s.range().contains(p));
                }
                Effect::Panic => {
                    let to = BlockId::from_usize(s.lo as usize);
                    if !std::mem::replace(&mut seen[to.index()], true) {
                        panics.push((to, b.steps.blocks[to.index()].start));
                    }
                }
                _ => {}
            }
        }
        if !left.is_empty()
            && let Some(t) = &block.term
        {
            flow::successors(t, &mut |to| {
                if !std::mem::replace(&mut seen[to.index()], true) {
                    queue.push_back((to, b.steps.blocks[to.index()].start));
                }
            });
        }
    }
}

/// Whether the name `l` of a pattern or a loop is used after instruction
/// `at`, before its scope ends.
pub fn name_used_later(b: &Body, l: sir::LocalId, at: At) -> bool {
    let mut seen = vec![false; b.f.blocks.len()];
    let mut work = vec![(at.0, at.1 as usize + 1)];
    let is = |p: &Place| {
        let mut p = p;
        while let sir::Base::Local(x) = p.base {
            if x == l {
                return true;
            }
            match &b.paths.names[x.index()] {
                Some(whole) => p = whole,
                None => return false,
            }
        }
        false
    };
    while let Some((id, from)) = work.pop() {
        let block = &b.f.blocks[id];
        let mut ended = false;
        for inst in block.insts.iter().skip(from) {
            if matches!(&inst.op, Op::Dead(x) if *x == l) {
                ended = true;
                break;
            }
            let mut found = false;
            if !matches!(inst.op, Op::Bind { .. }) {
                inst.op.each_place(&mut |p| found |= is(p));
            }
            if found {
                return true;
            }
        }
        if !ended && let Some(t) = &block.term {
            flow::successors(t, &mut |to| {
                if !std::mem::replace(&mut seen[to.index()], true) {
                    work.push((to, 0));
                }
            });
        }
    }
    false
}
