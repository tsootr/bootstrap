//! Code that never runs, and values that nothing uses.

use crate::retain;
use base::idx::Idx;
use lir::{Addr, Bin, BlockId, Func, Inst, Term, Val};

/// Empties the blocks that no way leads to. Their numbers stay.
pub(crate) fn blocks(f: &mut Func) {
    let mut reached = vec![false; f.blocks.len()];
    let mut work = vec![BlockId::from_usize(0)];
    while let Some(id) = work.pop() {
        if std::mem::replace(&mut reached[id.index()], true) {
            continue;
        }
        let b = &f.blocks[id];
        work.extend(b.insts.iter().filter_map(Inst::exit));
        if let Some(t) = &b.term {
            t.each_target(&mut |to| work.push(to));
        }
    }
    for (b, _) in f.blocks.iter_mut().zip(reached).filter(|b| !b.1) {
        b.params.clear();
        b.insts.clear();
        b.places.clear();
        b.term = Some(Term::Unreachable);
    }
}

/// Whether an instruction only computes its result.
fn only_computes(i: &Inst, bare: bool) -> bool {
    match i {
        // Dividing by 0 would stop the program. The check comes before.
        Inst::Bin(Bin::DivS | Bin::DivU | Bin::RemS | Bin::RemU, ..) => false,
        Inst::Const(..)
        | Inst::AddrOf(..)
        | Inst::Symbol(..)
        | Inst::Bin(..)
        | Inst::Cmp { .. }
        | Inst::Conv(..)
        | Inst::Vector(..)
        | Inst::ToVector(..)
        | Inst::Load(_, Addr::Slot(..)) => true,
        // In a kernel, a read can matter to a device, or cause a page fault.
        Inst::Load(..) => !bare,
        _ => false,
    }
}

/// Removes the instructions whose results nothing uses.
pub(crate) fn values(f: &mut Func, bare: bool) {
    let mut uses = vec![0u32; f.vals.len()];
    let mut from: Vec<Option<(BlockId, usize)>> = vec![None; f.vals.len()];
    for (id, b) in f.blocks.iter_enumerated() {
        for (n, i) in b.insts.iter().enumerate() {
            i.each_use(&mut |v| uses[v.index()] += 1);
            if let Some(r) = i.result().filter(|_| only_computes(i, bare)) {
                from[r.index()] = Some((id, n));
            }
        }
        if let Some(t) = &b.term {
            t.each_use(&mut |v| uses[v.index()] += 1);
        }
    }
    let unused = |v: &Val| uses[v.index()] == 0 && from[v.index()].is_some();
    let mut work: Vec<Val> = f.vals.indices().filter(unused).collect();
    if work.is_empty() {
        return;
    }
    let mut dead = vec![false; f.vals.len()];
    while let Some(v) = work.pop() {
        dead[v.index()] = true;
        let Some((b, n)) = from[v.index()] else {
            continue;
        };
        f.blocks[b].insts[n].each_use(&mut |v| {
            uses[v.index()] -= 1;
            if uses[v.index()] == 0 && from[v.index()].is_some() {
                work.push(v);
            }
        });
    }
    for b in f.blocks.iter_mut() {
        retain(b, |_, i| {
            !(only_computes(i, bare) && i.result().is_some_and(|r| dead[r.index()]))
        });
    }
}
