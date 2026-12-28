//! Jumps that know their way.
//!
//! `a || b` puts its answer in a parameter of a block that only branches on it.
//! The way there often knows the answer already, so it can go directly to the
//! right side.

use crate::checks::answer;
use base::idx::Idx;
use lir::{BlockId, Find, Func, Inst, Term, Val};

/// More instructions than a condition has.
const INSTS: usize = 6;
/// How many blocks one jump leaves out at most. Some go round in a circle.
const STEPS: usize = 8;

/// Whether a block can be left out: it only computes, and nothing outside of it
/// uses its values.
fn small(f: &Func) -> Vec<bool> {
    let mut home: Vec<Option<BlockId>> = vec![None; f.vals.len()];
    let mut small = vec![false; f.blocks.len()];
    for (id, b) in f.blocks.iter_enumerated().skip(1) {
        let computes = |i: &Inst| matches!(i, Inst::Const(..) | Inst::Cmp { .. } | Inst::Bin(..));
        small[id.index()] = b.insts.len() <= INSTS
            && b.insts.iter().all(computes)
            && matches!(b.term, Some(Term::Goto(..) | Term::Branch(..)));
        if small[id.index()] {
            let made = b.insts.iter().filter_map(Inst::result);
            for v in b.params.iter().copied().chain(made) {
                home[v.index()] = Some(id);
            }
        }
    }
    let mut used = |at: Option<BlockId>, v: Val| {
        if let Some(h) = home[v.index()].filter(|h| Some(*h) != at) {
            small[h.index()] = false;
        }
    };
    for (id, b) in f.blocks.iter_enumerated() {
        for i in &b.insts {
            i.each_use(&mut |v| used(Some(id), v));
        }
        if let Some(t) = &b.term {
            t.each_use(&mut |v| used(Some(id), v));
        }
    }
    for step in f.vars.iter().filter_map(|v| v.at.as_ref()).flatten() {
        if let Find::Val(v) | Find::Item(v, _) = step {
            used(None, *v);
        }
    }
    small
}

/// Where a `goto` to `to` really goes, if the block there can be left out.
fn beyond(f: &Func, to: BlockId, args: &[Val], consts: &[Option<u64>]) -> Option<Term> {
    let b = &f.blocks[to];
    // What the values of the block are on this way: the value before it, if it
    // has one, and its number, if it is known.
    let mut now: Vec<(Val, Option<Val>, Option<u64>)> = Vec::new();
    for (p, a) in b.params.iter().zip(args) {
        now.push((*p, Some(*a), consts[a.index()]));
    }
    for i in &b.insts {
        let of = |v: Val| match now.iter().find(|n| n.0 == v) {
            Some(n) => n.2,
            None => consts[v.index()],
        };
        let n = match i {
            Inst::Const(_, n) => Some(*n),
            i => answer(i, &f.vals, of).map(|a| a.1),
        };
        now.push((i.result()?, None, n));
    }
    let find = |v: Val| match now.iter().find(|n| n.0 == v) {
        Some(n) => (n.1, n.2),
        None => (Some(v), consts[v.index()]),
    };
    match b.term.as_ref()? {
        Term::Goto(next, args) => {
            let args = args.iter().map(|a| find(*a).0).collect::<Option<_>>()?;
            Some(Term::Goto(*next, args))
        }
        Term::Branch(v, yes, no) => match find(*v) {
            (_, Some(n)) => {
                let to = if n & 1 == 1 { yes } else { no };
                Some(Term::Goto(*to, Vec::new()))
            }
            // The question moves to the end of this way.
            (Some(v), None) => Some(Term::Branch(v, *yes, *no)),
            (None, None) => None,
        },
        _ => None,
    }
}

/// Leaves out blocks. Whether it changed something.
pub(crate) fn shorter(f: &mut Func) -> bool {
    let small = small(f);
    if !small.contains(&true) {
        return false;
    }
    let mut consts = vec![None; f.vals.len()];
    for i in f.blocks.iter().flat_map(|b| &b.insts) {
        if let Inst::Const(v, n) = i {
            consts[v.index()] = Some(*n);
        }
    }
    let mut changed = false;
    for id in f.blocks.indices().collect::<Vec<_>>() {
        for _ in 0..STEPS {
            let Some(Term::Goto(to, args)) = &f.blocks[id].term else {
                break;
            };
            if *to == id || !small[to.index()] {
                break;
            }
            let Some(term) = beyond(f, *to, args, &consts) else {
                break;
            };
            f.blocks[id].term = Some(term);
            changed = true;
        }
    }
    changed
}
