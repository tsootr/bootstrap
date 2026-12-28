//! Small functions become part of their callers.
//!
//! The functions are optimised from the innermost ones outwards, so a small
//! function already has the code of those that it called. A call is replaced
//! by a copy of the blocks, with values and slots of its own. A parameter is
//! the argument, and `return` goes to the rest of the block, which gets the
//! result as a parameter.
//!
//! Until now only functions without calls are copied. So they can't panic
//! either.

use base::idx::{Idx, IndexVec};
use lir::{Addr, Block, BlockId, Callee, Func, FuncId, Inst, Origin, Program, SlotId, Term, Val};

/// The most instructions, blocks and bytes of memory of a function that is
/// copied.
const INSTS: usize = 40;
const BLOCKS: usize = 24;
const MEMORY: u32 = 256;
/// A function with more instructions than this gets no more copies.
const LARGE: usize = 5000;

/// What matters about a function that can be copied.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Small {
    has_loop: bool,
}

/// Every function that isn't empty, after those that it calls. Of functions
/// that call each other, one comes first.
pub(crate) fn order(p: &Program) -> Vec<FuncId> {
    let mut out = Vec::new();
    let mut seen = vec![false; p.funcs.len()];
    let mut work: Vec<(FuncId, bool)> = Vec::new();
    for id in p.funcs.indices() {
        work.push((id, false));
        while let Some((id, done)) = work.pop() {
            if done {
                out.push(id);
                continue;
            }
            if p.funcs[id].blocks.is_empty() || std::mem::replace(&mut seen[id.index()], true) {
                continue;
            }
            work.push((id, true));
            for i in p.funcs[id].blocks.iter().flat_map(|b| &b.insts) {
                if let Inst::Call(c) = i
                    && let Callee::Func(to) = c.callee
                    && !seen[to.index()]
                {
                    work.push((to, false));
                }
            }
        }
    }
    out
}

/// Whether a function can be copied, after it was optimised itself. In a `bare`
/// program, an access through an address can cause a page fault, whose report
/// names the calls that lead there. So such a function stays a call.
pub(crate) fn small(f: &Func, bare: bool) -> Option<Small> {
    let insts = || f.blocks.iter().flat_map(|b| &b.insts);
    let used = f
        .blocks
        .iter()
        .filter(|b| b.term != Some(Term::Unreachable));
    let memory: u32 = f.slots.iter().map(|s| s.size).sum();
    // What asks for its own frame needs one.
    let stays = |i: &Inst| {
        let mut faults = matches!(i, Inst::Move(..));
        if !matches!(i, Inst::AddrOf(..)) {
            i.each_addr(&mut |a| faults |= matches!(a, Addr::Val(..)));
        }
        bare && faults
            || matches!(
                i,
                Inst::Call(_) | Inst::Frame(_) | Inst::Syscall(..) | Inst::Special(..)
            )
    };
    let lands = f
        .blocks
        .iter()
        .any(|b| matches!(b.term, Some(Term::Land(..))));
    let fits = insts().take(INSTS + 1).count() <= INSTS && used.count() <= BLOCKS;
    (fits && memory <= MEMORY && !lands && !insts().any(stays)).then(|| Small {
        has_loop: has_loop(f),
    })
}

/// Whether a block can come again.
fn has_loop(f: &Func) -> bool {
    // On the way to a block now, or done with it.
    let mut open = vec![false; f.blocks.len()];
    let mut seen = vec![false; f.blocks.len()];
    let mut work = vec![(BlockId::from_usize(0), false)];
    while let Some((id, done)) = work.pop() {
        if done {
            open[id.index()] = false;
            continue;
        }
        if open[id.index()] {
            return true;
        }
        if std::mem::replace(&mut seen[id.index()], true) {
            continue;
        }
        open[id.index()] = true;
        work.push((id, true));
        let b = &f.blocks[id];
        if let Some(t) = &b.term {
            t.each_target(&mut |to| work.push((to, false)));
        }
        work.extend(b.insts.iter().filter_map(Inst::exit).map(|b| (b, false)));
    }
    false
}

/// Whether a copy of `f` in `caller` does the same.
fn fits(caller: &Func, f: &Func, small: Small) -> bool {
    match (caller.checked, f.checked) {
        // It has only the room below the limit of the stack.
        (false, true) => false,
        // A loop of the runtime never gives way to another task, because it
        // can have the lock. In the caller it would.
        (true, false) => !small.has_loop,
        _ => true,
    }
}

/// Replaces the calls in `f` that can be. `all` has the other functions.
pub(crate) fn calls(f: &mut Func, all: &IndexVec<FuncId, Func>, small: &[Option<Small>]) {
    let mut size: usize = f.blocks.iter().map(|b| b.insts.len()).sum();
    for id in f.blocks.indices().collect::<Vec<_>>() {
        // A call for a panic runs at most once.
        if f.blocks[id].rare {
            continue;
        }
        // From the last one on, so each instruction moves once.
        for n in (0..f.blocks[id].insts.len()).rev() {
            let Inst::Call(c) = &f.blocks[id].insts[n] else {
                continue;
            };
            let Callee::Func(to) = c.callee else {
                continue;
            };
            let known = small[to.index()].filter(|s| fits(f, &all[to], *s));
            if known.is_none() || c.guarded || c.catches || size > LARGE {
                continue;
            }
            size += all[to].blocks.iter().map(|b| b.insts.len()).sum::<usize>();
            copy(f, id, n, &all[to]);
        }
    }
}

/// Puts a copy of `from` in the place of the call with the number `n`.
fn copy(f: &mut Func, id: BlockId, n: usize, from: &Func) {
    let b = &mut f.blocks[id];
    let rest = b.insts.split_off(n + 1);
    let Some(Inst::Call(call)) = b.insts.pop() else {
        unreachable!("only calls are replaced");
    };
    // The place of the call, and those after it.
    let after = n as u32 + 1;
    let at = |p: &[(u32, Origin)], n: u32| p.iter().rfind(|p| p.0 <= n).map(|p| p.1.clone());
    let (here, next) = (at(&b.places, n as u32), at(&b.places, after));
    let later = b.places.iter().filter(|p| p.0 > after);
    let places = next.into_iter().map(|p| (0, p));
    let places = places
        .chain(later.map(|p| (p.0 - after, p.1.clone())))
        .collect();
    b.places.retain(|p| p.0 < after);
    let rest = Block {
        params: call.result.into_iter().collect(),
        insts: rest,
        places,
        term: b.term.take(),
        rare: b.rare,
    };
    let rest = f.blocks.push(rest);

    let mut vals: Vec<Option<Val>> = vec![None; from.vals.len()];
    for (p, a) in from.params.iter().zip(&call.args) {
        vals[p.index()] = Some(*a);
    }
    let vals: Vec<Val> = vals
        .into_iter()
        .zip(from.vals.iter())
        .map(|(v, kind)| v.unwrap_or_else(|| f.vals.push(*kind)))
        .collect();
    let slots: Vec<SlotId> = from.slots.iter().map(|s| f.slots.push(*s)).collect();
    let first = f.blocks.len();
    let block = |b: BlockId| BlockId::from_usize(first + b.index());
    // A debugger shows the lines of a function that a program can call.
    let shown = lir::shown(from).is_some();
    for old in from.blocks.iter() {
        let mut b = old.clone();
        for p in &mut b.params {
            *p = vals[p.index()];
        }
        for i in &mut b.insts {
            i.each_use_mut(&mut |v| *v = vals[v.index()]);
            i.each_addr_mut(&mut |a| {
                if let Addr::Slot(s, _) = a {
                    *s = slots[s.index()];
                }
            });
            if let Some(v) = i.result_mut() {
                *v = vals[v.index()];
            }
            if let Some(to) = i.exit_mut() {
                *to = block(*to);
            }
        }
        if let Some(t) = &mut b.term {
            t.each_use_mut(&mut |v| *v = vals[v.index()]);
            t.each_target_mut(&mut |to| *to = block(*to));
        }
        if let Some(Term::Return(v)) = b.term {
            b.term = Some(Term::Goto(rest, v.into_iter().collect()));
        }
        match shown {
            // The variables of the function aren't those of the caller.
            true => b
                .places
                .iter_mut()
                .for_each(|p| p.1.vars = Default::default()),
            false => b.places = here.iter().map(|p| (0, p.clone())).collect(),
        }
        f.blocks.push(b);
    }
    f.blocks[id].term = Some(Term::Goto(BlockId::from_usize(first), Vec::new()));
}
