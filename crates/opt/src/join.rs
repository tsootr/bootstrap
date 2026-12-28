//! Smaller changes that other passes need.

use base::idx::Idx;
use lir::{Addr, BlockId, Find, Func, Inst, SlotId, Term, Val};

/// Puts a block at the end of the only one that leads to it. The first block
/// stays as it is: it has the parameters, and a debugger stops after it.
pub(crate) fn blocks(f: &mut Func) {
    let mut ways = vec![0u32; f.blocks.len()];
    ways[0] = 1;
    for b in f.blocks.iter() {
        // Such a way isn't at the end of a block.
        for to in b.insts.iter().filter_map(Inst::exit) {
            ways[to.index()] += 2;
        }
        if let Some(t) = &b.term {
            t.each_target(&mut |to| ways[to.index()] += 1);
        }
    }
    let mut now_is: Vec<Option<Val>> = vec![None; f.vals.len()];
    for id in f.blocks.indices().skip(1).collect::<Vec<_>>() {
        while let Some(Term::Goto(to, args)) = &f.blocks[id].term {
            let to = *to;
            let rare = f.blocks[to].rare;
            if to == id || ways[to.index()] != 1 || rare != f.blocks[id].rare {
                break;
            }
            for (p, a) in f.blocks[to].params.iter().zip(args) {
                now_is[p.index()] = Some(*a);
            }
            let next = std::mem::take(&mut f.blocks[to]);
            f.blocks[to].term = Some(Term::Unreachable);
            f.blocks[to].rare = rare;
            let b = &mut f.blocks[id];
            let start = b.insts.len() as u32;
            // Of two places for one instruction, only the last one counts.
            if next.places.first().is_some_and(|p| p.0 == 0) {
                b.places.retain(|p| p.0 < start);
            }
            let places = next.places.into_iter().map(|p| (p.0 + start, p.1));
            b.places.extend(places);
            b.insts.extend(next.insts);
            b.term = next.term;
        }
    }
    if now_is.iter().all(Option::is_none) {
        return;
    }
    let last = |v: &mut Val| {
        while let Some(next) = now_is[v.index()] {
            *v = next;
        }
    };
    for b in f.blocks.iter_mut() {
        b.insts
            .iter_mut()
            .for_each(|i| i.each_use_mut(&mut |v| last(v)));
        if let Some(t) = &mut b.term {
            t.each_use_mut(&mut |v| last(v));
        }
    }
    for step in f.vars.iter_mut().filter_map(|v| v.at.as_mut()).flatten() {
        if let Find::Val(v) | Find::Item(v, _) = step {
            last(v);
        }
    }
}

/// An access through an address that is known to be in a slot names the slot.
pub(crate) fn addresses(f: &mut Func) {
    let mut known: Vec<Option<(SlotId, i32)>> = vec![None; f.vals.len()];
    let mut changed = true;
    while changed {
        changed = false;
        for id in f.blocks.indices().collect::<Vec<BlockId>>() {
            for i in &mut f.blocks[id].insts {
                i.each_addr_mut(&mut |a| {
                    if let Addr::Val(v, more) = *a
                        && let Some((s, n)) = known[v.index()]
                        && let Some(n) = n.checked_add(more)
                    {
                        *a = Addr::Slot(s, n);
                    }
                });
                if let Inst::AddrOf(v, Addr::Slot(s, n)) = i
                    && known[v.index()].is_none()
                {
                    known[v.index()] = Some((*s, *n));
                    changed = true;
                }
            }
        }
    }
}
