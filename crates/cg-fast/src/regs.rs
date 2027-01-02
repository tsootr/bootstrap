//! Registers for a whole function, in a release build.
//!
//! A value that is used in several blocks, or that a block gets as a
//! parameter, can have a register of its own. It is chosen here, before any
//! code is written. All other values get theirs while the code is written, as
//! in a debug build, from the registers that are left in the block.
//!
//! No register survives a call. So a value that is needed after one is also
//! written to its home, once, when it is defined. It is read again after the
//! call, but only when it is used before the next call. The same is done at
//! the start of a cleanup block, where a panic arrives with other registers.
//!
//! A constant has no register of its own and no home. It is made where an
//! instruction needs it, or is a part of the instruction.
//!
//! A register belongs to a value in whole blocks: in those where it is defined
//! and in those where the register has to hold it. The values that save the
//! most reads and writes choose first, and each loop around one counts ten
//! times.

use crate::asm::{RAX, Reg, Xmm};
use base::hash::FastMap;
use base::idx::Idx;
use lir::{BlockId, Func, Inst, Val};

/// The positions in the lists of registers that a value can have for longer
/// than a block. None of these registers passes an argument of a function. At
/// least four others are left for the work in a block, because an instruction
/// needs up to four at once.
const LONG_INTS: std::ops::Range<u8> = 4..10;
const LONG_FLOATS: std::ops::Range<u8> = 6..14;

/// The values that have a register of their own.
#[derive(Debug, Default)]
pub struct Plan {
    /// The position of its register.
    pub fixed: Vec<Option<u8>>,
    /// It is written to its home when it is defined.
    pub stored: Vec<bool>,
    /// For each block, a bit for each register that belongs to a value there:
    /// whole numbers, and floats.
    pub taken: Vec<[u16; 2]>,
    /// The values to read again after an instruction.
    pub again: FastMap<(BlockId, u32), Vec<Val>>,
    /// The values to read at the start of a cleanup block.
    pub landing: Vec<Vec<Val>>,
    /// The values that are in their registers at the start of a block.
    pub inside: Vec<Vec<Val>>,
}

/// No register keeps its value here.
pub fn crosses(i: &Inst) -> bool {
    matches!(i, Inst::Call(_) | Inst::Syscall(..))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Def {
    /// A parameter of the function or of the block.
    Param,
    Inst(u32),
}

/// Where one value has to be in a register.
#[derive(Default)]
struct Way {
    val: usize,
    /// What it saves.
    gain: i64,
    blocks: Vec<u32>,
    /// The blocks where it is in its register from the start.
    inside: Vec<u32>,
    again: Vec<(u32, u32)>,
    landing: Vec<u32>,
}

struct Look<'f> {
    f: &'f Func,
    lands: &'f [bool],
    /// The ways into each block: a block, and how many of its instructions
    /// have run.
    from: Vec<Vec<(u32, u32)>>,
    /// The instructions of each block where no register keeps its value.
    calls: Vec<Vec<u32>>,
    /// How often a block runs, roughly.
    weight: Vec<i64>,
    defs: Vec<Option<(u32, Def)>>,
    uses: Vec<Vec<(u32, u32)>>,
    /// The last value that was seen in a block, and at its start.
    seen: Vec<u32>,
    seen_start: Vec<u32>,
    /// The steps that are left. A huge function gets registers only for the
    /// values that matter most.
    steps: usize,
}

/// Chooses the registers. `order` is that of the text, and its first `usual`
/// blocks aren't only for a panic.
pub fn plan(f: &Func, order: &[BlockId], usual: usize, lands: &[bool]) -> Plan {
    let mut l = Look::new(f, order, usual, lands);
    let mut wanted: Vec<(i64, usize)> = Vec::new();
    for v in 0..f.vals.len() {
        let Some((home, def)) = l.defs[v] else {
            continue;
        };
        let made = |n: u32| &f.blocks[BlockId::from_usize(home as usize)].insts[n as usize];
        if let Def::Inst(n) = def
            && matches!(made(n), Inst::Const(..))
            && !f.vals[Val::from_usize(v)].is_float()
        {
            continue;
        }
        let uses = &l.uses[v];
        if uses.is_empty() || def != Def::Param && uses.iter().all(|u| u.0 == home) {
            continue;
        }
        let weight = uses.iter().map(|u| l.weight[u.0 as usize]).sum();
        if weight > 0 {
            wanted.push((weight, v));
        }
    }
    wanted.sort_by_key(|w| (-w.0, w.1));
    let mut ways = Vec::new();
    for (_, v) in wanted {
        let Some(way) = l.way(v) else { break };
        if way.gain > 0 {
            ways.push(way);
        }
    }
    ways.sort_by_key(|w| (-w.gain, w.val));
    let mut p = Plan {
        fixed: vec![None; f.vals.len()],
        stored: vec![false; f.vals.len()],
        taken: vec![[0; 2]; f.blocks.len()],
        again: FastMap::default(),
        landing: vec![Vec::new(); f.blocks.len()],
        inside: vec![Vec::new(); f.blocks.len()],
    };
    for w in ways {
        let v = Val::from_usize(w.val);
        let float = f.vals[v].is_float();
        let all = |taken: &[[u16; 2]]| {
            let bits = w.blocks.iter().map(|b| taken[*b as usize][float as usize]);
            bits.fold(0, |a, b| a | b)
        };
        let taken = all(&p.taken);
        let mut range = if float { LONG_FLOATS } else { LONG_INTS };
        let Some(r) = range.find(|r| taken & 1 << r == 0) else {
            continue;
        };
        p.fixed[w.val] = Some(r);
        p.stored[w.val] = !w.again.is_empty() || !w.landing.is_empty();
        for b in &w.blocks {
            p.taken[*b as usize][float as usize] |= 1 << r;
        }
        for (b, n) in w.again {
            let at = (BlockId::from_usize(b as usize), n);
            p.again.entry(at).or_default().push(v);
        }
        for b in w.landing {
            p.landing[b as usize].push(v);
        }
        for b in w.inside {
            p.inside[b as usize].push(v);
        }
    }
    p
}

impl<'f> Look<'f> {
    fn new(f: &'f Func, order: &[BlockId], usual: usize, lands: &'f [bool]) -> Look<'f> {
        let blocks = f.blocks.len();
        let mut l = Look {
            f,
            lands,
            from: vec![Vec::new(); blocks],
            calls: vec![Vec::new(); blocks],
            weight: weights(f, order, usual),
            defs: vec![None; f.vals.len()],
            uses: vec![Vec::new(); f.vals.len()],
            seen: vec![u32::MAX; blocks],
            seen_start: vec![u32::MAX; blocks],
            steps: 10_000,
        };
        for v in &f.params {
            l.defs[v.index()] = Some((0, Def::Param));
        }
        for id in order {
            let (b, at) = (&f.blocks[*id], id.index() as u32);
            l.steps += 40 * (b.insts.len() + 1);
            for v in &b.params {
                l.defs[v.index()] = Some((at, Def::Param));
            }
            for (n, i) in b.insts.iter().enumerate() {
                let n = n as u32;
                i.each_use(&mut |v| l.uses[v.index()].push((at, n)));
                if let Some(v) = i.result() {
                    l.defs[v.index()] = Some((at, Def::Inst(n)));
                }
                if let Some(to) = i.exit() {
                    l.from[to.index()].push((at, n));
                }
                if crosses(i) {
                    l.calls[id.index()].push(n);
                }
            }
            if let Some(t) = &b.term {
                let n = b.insts.len() as u32;
                t.each_use(&mut |v| l.uses[v.index()].push((at, n)));
                t.each_target(&mut |to| l.from[to.index()].push((at, n)));
            }
        }
        l
    }

    /// Goes back from each use to where the register gets the value. `None`
    /// when that takes too long.
    fn way(&mut self, val: usize) -> Option<Way> {
        let mut way = Way {
            val,
            ..Way::default()
        };
        let (home, def) = self.defs[val]?;
        let of_function = self.f.params.iter().any(|p| p.index() == val);
        let mut work = std::mem::take(&mut self.uses[val]);
        way.gain = self.reads_without(home, def, &work);
        while let Some((b, before)) = work.pop() {
            self.steps = self.steps.checked_sub(1)?;
            let at = b as usize;
            if self.seen[at] != val as u32 {
                self.seen[at] = val as u32;
                way.blocks.push(b);
            }
            let calls = &self.calls[at];
            let call = calls[..calls.partition_point(|c| *c < before)].last();
            if let (true, Def::Inst(n)) = (b == home, def)
                && n < before
                && call.is_none_or(|c| *c <= n)
            {
                continue;
            }
            if let Some(c) = call {
                way.again.push((b, *c));
                continue;
            }
            if self.seen_start[at] == val as u32 {
                continue;
            }
            self.seen_start[at] = val as u32;
            way.inside.push(b);
            if self.lands[at] {
                way.landing.push(b);
            } else if b != home || def != Def::Param || of_function {
                self.steps = self.steps.checked_sub(self.from[at].len())?;
                work.extend(&self.from[at]);
            }
        }
        if self.seen[home as usize] != val as u32 {
            way.blocks.push(home);
        }
        way.again.sort_unstable();
        way.again.dedup();
        let weight = |b: &u32| self.weight[*b as usize];
        way.gain -= way.again.iter().map(|a| weight(&a.0)).sum::<i64>();
        way.gain -= way.landing.iter().map(weight).sum::<i64>();
        if way.again.is_empty() && way.landing.is_empty() {
            // Nor does it have to be written.
            way.gain += match def {
                Def::Param if !of_function => {
                    self.from[home as usize].iter().map(|f| weight(&f.0)).sum()
                }
                _ => weight(&home),
            };
        }
        Some(way)
    }

    /// How often it is read from memory if it has no register of its own: once
    /// in each block that uses it, and once more after each call.
    fn reads_without(&self, home: u32, def: Def, uses: &[(u32, u32)]) -> i64 {
        let part = |b: u32, n: u32| self.calls[b as usize].partition_point(|c| *c < n);
        let mut parts: Vec<_> = uses.iter().map(|(b, n)| (*b, part(*b, *n))).collect();
        parts.sort_unstable();
        parts.dedup();
        if let Def::Inst(n) = def {
            // It is still in the register where it was made.
            let own = (home, part(home, n + 1));
            parts.retain(|p| *p != own);
        }
        parts.iter().map(|p| self.weight[p.0 as usize]).sum()
    }
}

/// How often each block runs, roughly: ten times more for each loop around it,
/// and never when only a panic gets there.
fn weights(f: &Func, order: &[BlockId], usual: usize) -> Vec<i64> {
    let mut at = vec![usize::MAX; f.blocks.len()];
    for (n, b) in order.iter().enumerate() {
        at[b.index()] = n;
    }
    // Where the last jump back to each block is.
    let mut end = vec![None; usual];
    for (n, b) in order[..usual].iter().enumerate() {
        if let Some(t) = &f.blocks[*b].term {
            t.each_target(&mut |to| {
                let to = at[to.index()];
                if to <= n {
                    end[to] = Some(n);
                }
            });
        }
    }
    let mut out = vec![0; f.blocks.len()];
    let mut open: Vec<usize> = Vec::new();
    for (n, b) in order[..usual].iter().enumerate() {
        open.retain(|e| *e >= n);
        open.extend(end[n]);
        if !f.blocks[*b].rare {
            out[b.index()] = 10_i64.pow(open.len().min(6) as u32);
        }
    }
    out
}

// ---- Several moves at once ------------------------------------------------------

/// Where a value is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Spot {
    Int(Reg),
    Float(Xmm),
    /// Its offset from `rbp`.
    Frame(i32),
    /// The same for a vector.
    WideFrame(i32),
    /// It is this constant. Nothing goes there.
    Const(u64),
}

/// Puts moves that happen at the same time in a row: `emit` gets where a value
/// goes and where it is. When they go round in a circle, one value waits in
/// `rax` or `xmm0`, which none of them uses.
pub fn in_a_row(mut moves: Vec<(Spot, Spot)>, emit: &mut impl FnMut(Spot, Spot)) {
    moves.retain(|m| m.0 != m.1);
    while !moves.is_empty() {
        // Nobody needs what is there now.
        let ready = |m: &(Spot, Spot)| !moves.iter().any(|o| o.1 == m.0);
        if let Some(n) = moves.iter().position(ready) {
            let (to, from) = moves.remove(n);
            emit(to, from);
        } else {
            let from = moves[0].1;
            let free = match from {
                Spot::Float(_) => Spot::Float(Xmm(0)),
                _ => Spot::Int(RAX),
            };
            emit(free, from);
            for m in moves.iter_mut().filter(|m| m.1 == from) {
                m.1 = free;
            }
        }
    }
}

#[cfg(test)]
mod tests;
