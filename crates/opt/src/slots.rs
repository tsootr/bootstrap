//! Variables in memory become values.
//!
//! A slot is *simple* when it is only read and written, always at the same
//! offset and with the same kind. Each read becomes the value that was
//! written last. Where ways with different values meet, and the variable is
//! read later, the block gets a parameter.
//!
//! An instruction in the middle of a block can go to another one, and
//! takes the values from that point.

use crate::retain;
use base::hash::FastMap;
use base::idx::Idx;
use lir::{Addr, Block, BlockId, Find, Func, Inst, Kind, Slot, SlotId, Term, Val};
use std::collections::hash_map::Entry;

/// What a slot holds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Held {
    /// No way that leads here is known yet, or nothing reads it later.
    Unknown,
    /// Nothing was written.
    Nothing,
    Val(Val),
    /// The parameter of this block for it.
    Param(BlockId),
}

/// What an instruction does with the simple slots, which have numbers of
/// their own.
#[derive(Clone, Copy)]
enum Event {
    Load(usize),
    Store(usize, Val),
    /// It can go to this block.
    Exit(BlockId),
}

/// A way from one block to another.
struct Way {
    from: BlockId,
    /// The number of the instruction, or `None` for the end of the block.
    inst: Option<usize>,
    to: BlockId,
    /// The values for the new parameters of `to`.
    args: Vec<Val>,
}

/// For each kind, the value that stands for memory where nothing was written.
#[derive(Default)]
struct Nothing(Vec<(Kind, Val)>);

impl Nothing {
    /// `v`, or a value of this kind when there is none.
    fn or(&mut self, f: &mut Func, v: Option<Val>, kind: Kind) -> Val {
        let known = || self.0.iter().find(|z| z.0 == kind).map(|z| z.1);
        v.or_else(known).unwrap_or_else(|| {
            let zero = f.vals.push(kind);
            self.0.push((kind, zero));
            zero
        })
    }
}

/// The simple slots, each with its kind.
fn simple(f: &Func) -> Vec<(SlotId, Kind)> {
    // The offset and the kind of every access, or `None` for another use.
    type Access = Option<(i32, Kind)>;
    let mut found: Vec<Option<Access>> = vec![None; f.slots.len()];
    let mut see = |s: SlotId, a: Access| {
        let old = &mut found[s.index()];
        *old = match old {
            Some(o) if *o != a => Some(None),
            _ => Some(a),
        };
    };
    for i in f.blocks.iter().flat_map(|b| &b.insts) {
        match i {
            Inst::Load(v, Addr::Slot(s, n)) | Inst::Store(Addr::Slot(s, n), v) => {
                see(*s, Some((*n, f.vals[*v])));
            }
            _ => i.each_addr(&mut |a| {
                if let Addr::Slot(s, _) = a {
                    see(*s, None);
                }
            }),
        }
    }
    let all = f.slots.indices().zip(found);
    all.filter_map(|(s, a)| Some((s, a??.1))).collect()
}

/// The slots that are read later, for the start of each block.
fn read_later(f: &Func, events: &[Vec<Event>], count: usize) -> Vec<Vec<bool>> {
    let mut before: Vec<Vec<BlockId>> = vec![Vec::new(); f.blocks.len()];
    for (id, b) in f.blocks.iter_enumerated() {
        for to in b.insts.iter().filter_map(Inst::exit) {
            before[to.index()].push(id);
        }
        if let Some(t) = &b.term {
            t.each_target(&mut |to| before[to.index()].push(id));
        }
    }
    let mut live = vec![vec![false; count]; f.blocks.len()];
    let mut waits = vec![true; f.blocks.len()];
    let mut work: Vec<BlockId> = f.blocks.indices().collect();
    while let Some(id) = work.pop() {
        waits[id.index()] = false;
        let mut now = vec![false; count];
        let add = |now: &mut Vec<bool>, to: BlockId| {
            for (n, l) in now.iter_mut().zip(&live[to.index()]) {
                *n |= l;
            }
        };
        if let Some(t) = &f.blocks[id].term {
            t.each_target(&mut |to| add(&mut now, to));
        }
        for e in events[id.index()].iter().rev() {
            match *e {
                Event::Load(s) => now[s] = true,
                Event::Store(s, _) => now[s] = false,
                Event::Exit(to) => add(&mut now, to),
            }
        }
        if now != live[id.index()] {
            live[id.index()] = now;
            for b in &before[id.index()] {
                if !std::mem::replace(&mut waits[b.index()], true) {
                    work.push(*b);
                }
            }
        }
    }
    live
}

/// The blocks that are reached, each before those after it where that is
/// possible.
fn in_order(f: &Func) -> Vec<BlockId> {
    let mut seen = vec![false; f.blocks.len()];
    let mut out = Vec::new();
    let mut work = vec![(BlockId::from_usize(0), false)];
    while let Some((id, done)) = work.pop() {
        if done {
            out.push(id);
            continue;
        }
        if std::mem::replace(&mut seen[id.index()], true) {
            continue;
        }
        work.push((id, true));
        let b = &f.blocks[id];
        if let Some(t) = &b.term {
            t.each_target(&mut |to| work.push((to, false)));
        }
        work.extend(b.insts.iter().filter_map(Inst::exit).map(|b| (b, false)));
    }
    out.reverse();
    out
}

/// What each slot holds at the start of each block. Where two ways disagree,
/// that is a parameter, and stays one.
fn at_starts(
    f: &Func,
    order: &[BlockId],
    events: &[Vec<Event>],
    live: &[Vec<bool>],
    count: usize,
) -> Vec<Vec<Held>> {
    let mut starts = vec![vec![Held::Unknown; count]; f.blocks.len()];
    for (s, h) in starts[0].iter_mut().enumerate() {
        if live[0][s] {
            *h = Held::Nothing;
        }
    }
    // Every block has a turn, also one that nothing new leads to: it can write.
    let mut waits = vec![false; f.blocks.len()];
    order.iter().for_each(|b| waits[b.index()] = true);
    // Rounds in this order: most ways to a block are known before it.
    while waits.contains(&true) {
        for id in order {
            if !std::mem::replace(&mut waits[id.index()], false) {
                continue;
            }
            let mut now = starts[id.index()].clone();
            let mut meet = |to: BlockId, now: &[Held]| {
                for (s, new) in now.iter().enumerate() {
                    let old = &mut starts[to.index()][s];
                    if !live[to.index()][s] || *old == *new || *new == Held::Unknown {
                        continue;
                    }
                    let next = match old {
                        Held::Unknown => *new,
                        _ => Held::Param(to),
                    };
                    if *old != next {
                        *old = next;
                        waits[to.index()] = true;
                    }
                }
            };
            for e in &events[id.index()] {
                match *e {
                    Event::Load(_) => {}
                    Event::Store(s, v) => now[s] = Held::Val(v),
                    Event::Exit(to) => meet(to, &now),
                }
            }
            if let Some(t) = &f.blocks[*id].term {
                t.each_target(&mut |to| meet(to, &now));
            }
        }
    }
    starts
}

/// Turns the simple slots of a function into values.
pub(crate) fn to_values(f: &mut Func) {
    let simple = simple(f);
    let is_start = |to: BlockId| to.index() == 0;
    let goes_to_start = f.blocks.iter().any(|b| {
        let mut any = b.insts.iter().filter_map(Inst::exit).any(is_start);
        if let Some(t) = &b.term {
            t.each_target(&mut |to| any |= is_start(to));
        }
        any
    });
    // Nothing can give the first block a parameter.
    if simple.is_empty() || goes_to_start {
        return;
    }
    let mut number: Vec<Option<usize>> = vec![None; f.slots.len()];
    for (n, (s, _)) in simple.iter().enumerate() {
        number[s.index()] = Some(n);
    }
    let events: Vec<Vec<Event>> = f
        .blocks
        .iter()
        .map(|b| {
            let event = |i: &Inst| match i {
                Inst::Load(_, Addr::Slot(s, _)) => Some(Event::Load(number[s.index()]?)),
                Inst::Store(Addr::Slot(s, _), v) => Some(Event::Store(number[s.index()]?, *v)),
                _ => i.exit().map(Event::Exit),
            };
            b.insts.iter().filter_map(event).collect()
        })
        .collect();
    let order = in_order(f);
    let live = read_later(f, &events, simple.len());
    let starts = at_starts(f, &order, &events, &live, simple.len());

    // The new parameters.
    let mut params: Vec<Vec<(usize, Val)>> = vec![Vec::new(); f.blocks.len()];
    for (b, start) in starts.iter().enumerate() {
        for (s, h) in start.iter().enumerate() {
            if *h == Held::Param(BlockId::from_usize(b)) {
                params[b].push((s, f.vals.push(simple[s].1)));
            }
        }
    }
    // For each kind, the value that stands for memory without one.
    let mut nothing = Nothing::default();
    // What takes the place of a value.
    let mut now_is: Vec<Option<Val>> = vec![None; f.vals.len()];
    let mut ways: Vec<Way> = Vec::new();
    for id in &order {
        let mut now: Vec<Option<Val>> = Vec::with_capacity(simple.len());
        for (s, h) in starts[id.index()].iter().enumerate() {
            now.push(match *h {
                Held::Unknown | Held::Nothing => None,
                Held::Val(v) => Some(v),
                Held::Param(b) => {
                    let mut of = params[b.index()].iter();
                    of.find(|p| p.0 == s).map(|p| p.1)
                }
            });
        }
        let mut way = |f: &mut Func, now: &[Option<Val>], inst, to: BlockId| {
            let params = &params[to.index()];
            if !params.is_empty() {
                let value = |p: &(usize, Val)| nothing.or(f, now[p.0], simple[p.0].1);
                let args = params.iter().map(value).collect();
                let from = *id;
                ways.push(Way {
                    from,
                    inst,
                    to,
                    args,
                });
            }
        };
        let mut reads: Vec<(Val, usize, Option<Val>)> = Vec::new();
        for n in 0..f.blocks[*id].insts.len() {
            let i = &f.blocks[*id].insts[n];
            let of = |s: &SlotId| number[s.index()];
            match *i {
                Inst::Load(v, Addr::Slot(s, _)) if let Some(s) = of(&s) => {
                    reads.push((v, s, now[s]))
                }
                Inst::Store(Addr::Slot(s, _), v) if let Some(s) = of(&s) => now[s] = Some(v),
                _ => {
                    if let Some(to) = i.exit() {
                        way(f, &now, Some(n), to);
                    }
                }
            }
        }
        let mut targets = Vec::new();
        if let Some(t) = &f.blocks[*id].term {
            t.each_target(&mut |to| targets.push(to));
        }
        // A branch with one target twice is one way.
        targets.dedup();
        for to in targets {
            way(f, &now, None, to);
        }
        for (v, s, is) in reads {
            now_is[v.index()] = Some(nothing.or(f, is, simple[s].1));
        }
    }
    now_is.resize(f.vals.len(), None);
    drop_equal(&mut params, &mut ways, &mut now_is);
    // `ways` counts the instructions, so none is removed before.
    connect(f, &params, ways, &now_is);
    remove(f, &simple, &number, nothing);
    for b in f.blocks.iter_mut() {
        b.insts
            .iter_mut()
            .for_each(|i| i.each_use_mut(&mut |v| *v = last(&now_is, *v)));
        if let Some(t) = &mut b.term {
            t.each_use_mut(&mut |v| *v = last(&now_is, *v));
        }
    }
    for step in f.vars.iter_mut().filter_map(|v| v.at.as_mut()).flatten() {
        if let Find::Val(v) | Find::Item(v, _) = step {
            *v = last(&now_is, *v);
        }
    }
}

/// What `v` is in the end.
fn last(now_is: &[Option<Val>], mut v: Val) -> Val {
    while let Some(next) = now_is[v.index()] {
        v = next;
    }
    v
}

/// Removes the parameters that get the same value on every way, or
/// themselves.
fn drop_equal(params: &mut [Vec<(usize, Val)>], ways: &mut [Way], now_is: &mut [Option<Val>]) {
    let mut to: Vec<Vec<usize>> = vec![Vec::new(); params.len()];
    for (n, w) in ways.iter().enumerate() {
        to[w.to.index()].push(n);
    }
    let mut changed = true;
    while changed {
        changed = false;
        for (b, params) in params.iter_mut().enumerate() {
            let mut n = 0;
            while n < params.len() {
                let p = params[n].1;
                let mut only = None;
                let same = to[b].iter().all(|w| {
                    let v = last(now_is, ways[*w].args[n]);
                    v == p || *only.get_or_insert(v) == v
                });
                match only.filter(|_| same) {
                    Some(v) => {
                        now_is[p.index()] = Some(v);
                        params.remove(n);
                        for w in &to[b] {
                            ways[*w].args.remove(n);
                        }
                        changed = true;
                    }
                    None => n += 1,
                }
            }
        }
    }
}

/// Removes the reads and writes of the simple slots, and their memory.
fn remove(f: &mut Func, simple: &[(SlotId, Kind)], number: &[Option<usize>], nothing: Nothing) {
    let of_simple = |a: &Addr| matches!(a, Addr::Slot(s, _) if number[s.index()].is_some());
    for b in f.blocks.iter_mut() {
        retain(b, |_, i| match i {
            Inst::Load(_, a) | Inst::Store(a, _) => !of_simple(a),
            _ => true,
        });
    }
    for (s, _) in simple {
        f.slots[*s] = Slot { size: 0, align: 1 };
    }
    // A debugger can't find these variables.
    for v in &mut f.vars {
        let gone = |step: &Find| matches!(step, Find::Slot(s) if number[s.index()].is_some());
        if v.at.as_ref().is_some_and(|at| at.iter().any(gone)) {
            v.at = None;
        }
    }
    let zeros = nothing.0;
    let first = &mut f.blocks[BlockId::from_usize(0)];
    for p in first.places.iter_mut().filter(|p| p.0 > 0) {
        p.0 += zeros.len() as u32;
    }
    let zeros = zeros.into_iter().map(|z| Inst::Const(z.1, 0));
    first.insts.splice(0..0, zeros);
}

/// Adds the new parameters, and gives each a value on every way. Only a `goto`
/// can do that. On another way, a block of its own does it.
fn connect(f: &mut Func, params: &[Vec<(usize, Val)>], ways: Vec<Way>, now_is: &[Option<Val>]) {
    for (b, params) in f.blocks.iter_mut().zip(params) {
        b.params.extend(params.iter().map(|p| p.1));
    }
    // Ways with the same values share a block.
    let mut between: FastMap<(BlockId, Vec<Val>), BlockId> = FastMap::default();
    for w in ways {
        if params[w.to.index()].is_empty() {
            continue;
        }
        let args: Vec<Val> = w.args.iter().map(|v| last(now_is, *v)).collect();
        if w.inst.is_none()
            && let Some(Term::Goto(_, old)) = &mut f.blocks[w.from].term
        {
            old.extend(args);
            continue;
        }
        let through = match between.entry((w.to, args)) {
            Entry::Occupied(e) => *e.get(),
            Entry::Vacant(e) => {
                let old = &f.blocks[w.to];
                let new = Block {
                    places: old.places.first().cloned().into_iter().collect(),
                    term: Some(Term::Goto(w.to, e.key().1.clone())),
                    rare: old.rare,
                    ..Block::default()
                };
                *e.insert(f.blocks.push(new))
            }
        };
        let from = &mut f.blocks[w.from];
        match (w.inst, &mut from.term) {
            (Some(n), _) => {
                if let Some(to) = from.insts[n].exit_mut() {
                    *to = through;
                }
            }
            (None, Some(Term::Branch(_, a, b))) => {
                for t in [a, b].into_iter().filter(|t| **t == w.to) {
                    *t = through;
                }
            }
            _ => {}
        }
    }
}
