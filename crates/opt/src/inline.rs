//! Small functions become part of their callers.
//!
//! The functions are optimised from the innermost ones outwards, so a small
//! function already has the code of those that it called. A call is replaced
//! by a copy of the blocks, with values and slots of its own. A parameter is
//! the argument, and `return` goes to the rest of the block, which gets the
//! result as a parameter.
//!
//! A panic behaves as before. A call in the copy gets the cleanup block of the
//! call that was replaced, unless it has one of its own, and the end of a
//! copied cleanup block jumps to that block. In a backtrace, a call in the
//! copy stands for both calls.

use base::hash::FastMap;
use base::idx::{Idx, IndexVec};
use lir::{
    Addr, Block, BlockId, Callee, Data, DataId, Func, FuncId, Inst, Origin, Program, SlotId,
    Symbol, Term, Val,
};

/// The most instructions, blocks and bytes of memory of a function that is
/// copied. What only a panic reaches counts for `RARE`.
const INSTS: usize = 40;
const RARE: usize = 80;
const BLOCKS: usize = 24;
/// The same for a function that only one call leads to. Its own code isn't
/// needed afterwards.
const INSTS_ONCE: usize = 100;
const BLOCKS_ONCE: usize = 60;
const MEMORY: u32 = 256;
/// A function with more instructions than this gets no more copies.
const LARGE: usize = 5000;

/// What matters about a function that can be copied.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Small {
    has_loop: bool,
    /// It has a cleanup block.
    cleans: bool,
}

/// The functions of the runtime that matter here.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Known {
    go_on: Option<FuncId>,
    broken_contract: Option<FuncId>,
    clause_panicked: Option<FuncId>,
    bare: bool,
}

impl Known {
    pub(crate) fn of(p: &Program) -> Known {
        Known {
            go_on: p.go_on,
            broken_contract: p.broken_contract,
            clause_panicked: p.clause_panicked,
            bare: p.bare.is_some(),
        }
    }
}

/// The lines of the calls in a backtrace.
#[derive(Debug)]
pub(crate) struct Lines<'a> {
    pub(crate) data: &'a mut IndexVec<DataId, Data>,
    /// The lines that were put together.
    pub(crate) known: FastMap<(DataId, DataId), DataId>,
}

impl Lines<'_> {
    /// Whether only the reports of contracts show it.
    fn is_hidden(&self, line: DataId) -> bool {
        self.data[line].bytes[7] & 0x80 != 0
    }

    /// First the lines of `inner`, then those of `outer`.
    fn both(&mut self, inner: DataId, outer: DataId) -> DataId {
        if let Some(id) = self.known.get(&(inner, outer)) {
            return *id;
        }
        let mut bytes = self.data[inner].bytes.clone();
        let mut at = 0;
        loop {
            let mut size = [0; 8];
            size.copy_from_slice(&bytes[at..at + 8]);
            let size = u64::from_le_bytes(size);
            if size & lir::MORE == 0 {
                bytes[at..at + 8].copy_from_slice(&(size | lir::MORE).to_le_bytes());
                break;
            }
            let len = (size & (lir::MORE - 1)) as usize;
            at = (at + 8 + len).next_multiple_of(8);
        }
        bytes.resize(bytes.len().next_multiple_of(8), 0);
        bytes.extend_from_slice(&self.data[outer].bytes);
        let id = self.data.push(Data::from(bytes));
        self.known.insert((inner, outer), id);
        id
    }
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

/// Which functions only one call leads to, and nothing else.
pub(crate) fn once(p: &Program) -> Vec<bool> {
    let mut uses = vec![0u32; p.funcs.len()];
    let mut more = |s: Symbol, n| {
        if let Symbol::Func(f) | Symbol::Interrupt(f, _) = s {
            uses[f.index()] += n;
        }
    };
    let roots = [
        p.entry,
        p.at_limit,
        p.go_on,
        p.broken_contract,
        p.clause_panicked,
    ];
    roots
        .iter()
        .flatten()
        .for_each(|f| more(Symbol::Func(*f), 2));
    let blocks = p.funcs.iter().flat_map(|f| f.blocks.iter());
    for i in blocks.flat_map(|b| &b.insts) {
        match i {
            Inst::Symbol(_, s) => more(*s, 2),
            Inst::Call(c) => {
                if let Callee::Func(f) = c.callee {
                    more(Symbol::Func(f), 1);
                }
            }
            _ => {}
        }
    }
    let refs = p.data.iter().flat_map(|d| &d.refs);
    refs.for_each(|r| more(r.1, 2));
    uses.into_iter().map(|n| n == 1).collect()
}

/// Whether a function can be copied, after it was optimised itself.
///
/// In a kernel, an access through an address can cause a page fault, whose
/// report names the calls that lead there. So such a function stays a call.
pub(crate) fn small(f: &Func, once: bool, known: Known, lines: &Lines<'_>) -> Option<Small> {
    let insts = || f.blocks.iter().flat_map(|b| &b.insts);
    let count = |rare: bool| {
        let blocks = f.blocks.iter().filter(move |b| b.rare == rare);
        blocks.map(|b| b.insts.len()).sum::<usize>()
    };
    let used = f
        .blocks
        .iter()
        .filter(|b| b.term != Some(Term::Unreachable) && !b.rare);
    let memory: u32 = f.slots.iter().map(|s| s.size).sum();
    let stays = |i: &Inst| match i {
        // What asks for its own frame needs one.
        Inst::Frame(_) | Inst::Syscall(..) | Inst::Special(..) => true,
        // The runtime looks for the frame with such a call.
        Inst::Call(c) if c.guarded || c.catches => true,
        // The report counts the frames.
        Inst::Call(c) => {
            let counts = [known.broken_contract, known.clause_panicked];
            matches!(c.callee, Callee::Func(f) if counts.contains(&Some(f)))
                || c.line.is_some_and(|l| lines.is_hidden(l))
        }
        Inst::Move(..) => known.bare,
        Inst::AddrOf(..) => false,
        _ => {
            let mut faults = false;
            i.each_addr(&mut |a| faults |= matches!(a, Addr::Val(..)));
            known.bare && faults
        }
    };
    let lands = f
        .blocks
        .iter()
        .any(|b| matches!(b.term, Some(Term::Land(..))));
    let (insts_most, blocks_most) = match once {
        true => (INSTS_ONCE, BLOCKS_ONCE),
        false => (INSTS, BLOCKS),
    };
    let fits = count(false) <= insts_most && count(true) <= RARE && used.count() <= blocks_most;
    (fits && memory <= MEMORY && !lands && !insts().any(stays)).then(|| Small {
        has_loop: has_loop(f),
        cleans: insts().any(|i| matches!(i, Inst::Call(c) if c.unwind.is_some())),
    })
}

/// Marks the blocks that always end in a panic. The panic can be in a function
/// that never returns, so the blocks before it don't say so themselves.
pub(crate) fn mark_rare(f: &mut Func) {
    let mut changed = true;
    while changed {
        changed = false;
        for id in f.blocks.indices().skip(1).collect::<Vec<_>>() {
            let b = &f.blocks[id];
            let ends = match &b.term {
                Some(Term::Unreachable) => true,
                Some(Term::Goto(to, _)) => f.blocks[*to].rare,
                Some(Term::Branch(_, a, b)) => f.blocks[*a].rare && f.blocks[*b].rare,
                _ => false,
            };
            if ends && !b.rare {
                f.blocks[id].rare = true;
                changed = true;
            }
        }
    }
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

/// Whether a copy of `f` in `caller` does the same. `scopes` says that the
/// caller asks for its own frame, as one with a scope does.
fn fits(caller: &Func, scopes: bool, f: &Func, small: Small) -> bool {
    // When a scope is stopped, the runtime looks for its frame before it runs
    // a cleanup block there. That of the function comes before the scope.
    if scopes && small.cleans {
        return false;
    }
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
pub(crate) fn calls(
    f: &mut Func,
    all: &IndexVec<FuncId, Func>,
    small: &[Option<Small>],
    known: Known,
    lines: &mut Lines<'_>,
) {
    let mut insts = f.blocks.iter().flat_map(|b| &b.insts);
    let scopes = insts.any(|i| matches!(i, Inst::Frame(_)));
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
            let can = small[to.index()].filter(|s| fits(f, scopes, &all[to], *s));
            if can.is_none() || c.guarded || c.catches || size > LARGE {
                continue;
            }
            size += all[to].blocks.iter().map(|b| b.insts.len()).sum::<usize>();
            copy(f, id, n, &all[to], known, lines);
        }
    }
}

/// Puts a copy of `from` in the place of the call with the number `n`.
fn copy(f: &mut Func, id: BlockId, n: usize, from: &Func, known: Known, lines: &mut Lines<'_>) {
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
            if let Inst::Call(c) = i {
                c.unwind = c.unwind.or(call.unwind);
                c.line = match (c.line, call.line) {
                    (Some(inner), Some(outer)) => Some(lines.both(inner, outer)),
                    (inner, outer) => inner.or(outer),
                };
            }
        }
        if let Some(t) = &mut b.term {
            t.each_use_mut(&mut |v| *v = vals[v.index()]);
            t.each_target_mut(&mut |to| *to = block(*to));
        }
        if let Some(Term::Return(v)) = b.term {
            b.term = Some(Term::Goto(rest, v.into_iter().collect()));
        }
        // The runtime would go on in the next frame, and step over the cleanup
        // block of the caller.
        let ends = |i: &Inst| matches!(i, Inst::Call(c) if matches!(c.callee, Callee::Func(f) if known.go_on == Some(f)));
        if let Some(to) = call.unwind
            && let Some(n) = b.insts.iter().position(ends)
        {
            b.insts.truncate(n);
            b.places.retain(|p| p.0 as usize <= n);
            b.term = Some(Term::Goto(to, Vec::new()));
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
