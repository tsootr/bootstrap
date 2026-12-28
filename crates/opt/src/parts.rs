//! Structs in memory become their fields.
//!
//! A slot can be split when it is small and only read, written and copied, so
//! that nobody has its address. Its parts are what the program reads and
//! writes on its own. A copy between two slots gives both the same parts, and
//! what no access names is split into the largest pieces that fit. When an
//! access or a copy names only a piece of a part, the slot stays as it is.
//!
//! Each part becomes a slot, and a copy becomes one read and one write for
//! each. Then [`slots`](crate::slots) turns the parts into values.

use base::idx::Idx;
use lir::{Addr, Find, Func, Inst, Kind, Slot, SlotId, Val};
use std::collections::BTreeMap;

/// The largest slot that is split.
const MOST: u32 = 64;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Part {
    kind: Kind,
    /// Something is written there, and something reads it. A copy leaves out
    /// the other parts, such as the space between two fields.
    written: bool,
    read: bool,
}

/// The parts of a slot by their offsets, or `None` if it isn't split.
type Parts = Option<BTreeMap<u32, Part>>;

/// A copy: to, from, and how many bytes.
type Copy = (Addr, Addr, u32);

/// A slot that can still be split, and an offset in it.
fn place(all: &[Parts], a: Addr) -> Option<(usize, u32)> {
    match a {
        Addr::Slot(s, n) if all[s.index()].is_some() => Some((s.index(), n as u32)),
        _ => None,
    }
}

/// The parts in this range, or `None` when it cuts one into pieces.
fn within(parts: &BTreeMap<u32, Part>, at: u32, n: u32) -> Option<Vec<(u32, Part)>> {
    let end = at + n;
    let mut out = Vec::new();
    for (o, p) in parts.range(..end) {
        let last = o + p.kind.size();
        if last <= at {
            continue;
        }
        if *o < at || last > end {
            return None;
        }
        out.push((*o, *p));
    }
    Some(out)
}

/// Adds a part. Says whether that changed something. The slot isn't split when
/// another part is in the way.
fn add(all: &mut [Parts], s: usize, at: u32, new: Part) -> bool {
    let Some(parts) = &mut all[s] else {
        return false;
    };
    match within(parts, at, new.kind.size()).as_deref() {
        Some([]) => {
            parts.insert(at, new);
            true
        }
        Some([(o, old)]) if *o == at && old.kind == new.kind => {
            let both = Part {
                written: old.written || new.written,
                read: old.read || new.read,
                ..new
            };
            let more = both != *old;
            if more {
                parts.insert(at, both);
            }
            more
        }
        _ => {
            all[s] = None;
            true
        }
    }
}

/// The slots that are only read, written and copied, with the parts that the
/// reads and writes name.
fn named(f: &Func) -> (Vec<Parts>, Vec<Copy>) {
    let small = |s: &Slot| (1..=MOST).contains(&s.size);
    let mut all: Vec<Parts> = f
        .slots
        .iter()
        .map(|s| small(s).then(BTreeMap::new))
        .collect();
    let mut copies = Vec::new();
    for i in f.blocks.iter().flat_map(|b| &b.insts) {
        // Never outside the slot.
        i.each_addr(&mut |a| {
            let size = match i {
                Inst::Load(v, _) | Inst::Store(_, v) => f.vals[*v].size(),
                Inst::Copy(_, _, n) => *n,
                _ => u32::MAX,
            };
            if let Addr::Slot(s, n) = a {
                let fits = u32::try_from(*n).is_ok_and(|n| {
                    let end = n.checked_add(size);
                    end.is_some_and(|e| e <= f.slots[*s].size)
                });
                if !fits {
                    all[s.index()] = None;
                }
            }
        });
        match i {
            Inst::Load(v, a) | Inst::Store(a, v) => {
                if let Some((s, n)) = place(&all, *a) {
                    let part = Part {
                        kind: f.vals[*v],
                        written: matches!(i, Inst::Store(..)),
                        read: matches!(i, Inst::Load(..)),
                    };
                    add(&mut all, s, n, part);
                }
            }
            Inst::Copy(to, from, n) if *n > 0 => copies.push((*to, *from, *n)),
            _ => {}
        }
    }
    (all, copies)
}

/// Gives both sides of each copy the same parts.
fn spread(all: &mut [Parts], copies: &[Copy]) {
    let mut changed = true;
    while changed {
        changed = false;
        for (to, from, n) in copies {
            for (a, b, forward) in [(*from, *to, true), (*to, *from, false)] {
                let Some((s, at)) = place(all, a) else {
                    continue;
                };
                let found = all[s].as_ref().and_then(|p| within(p, at, *n));
                let Some(found) = found else {
                    all[s] = None;
                    changed = true;
                    continue;
                };
                for (o, p) in found {
                    if let Some((other, start)) = place(all, b) {
                        // What is written goes on to the target, and what is
                        // read there is read here.
                        let part = Part {
                            written: forward && p.written,
                            read: !forward && p.read,
                            ..p
                        };
                        changed |= add(all, other, o - at + start, part);
                    }
                }
                // Nobody knows who writes and reads other memory.
                if place(all, b).is_none() {
                    let parts = all[s].iter_mut().flatten();
                    for (_, p) in parts.filter(|p| (at..at + n).contains(p.0)) {
                        let known = if forward { &mut p.read } else { &mut p.written };
                        changed |= !std::mem::replace(known, true);
                    }
                }
            }
        }
    }
}

/// The first bytes that a copy names, but no part: the slot, the offset and the
/// largest kind that fits there.
fn gap(all: &[Parts], copies: &[Copy]) -> Option<(usize, u32, Kind)> {
    for (to, from, n) in copies {
        for a in [to, from] {
            let Some((s, start)) = place(all, *a) else {
                continue;
            };
            let parts = all[s].as_ref()?;
            let mut at = start;
            while at < start + n {
                if let Some(p) = parts.get(&at) {
                    at += p.kind.size();
                    continue;
                }
                // Up to the next part, or to where any copy starts or ends.
                let mut end = parts.range(at..).next().map_or(start + n, |p| *p.0);
                for (to, from, n) in copies {
                    for a in [to, from] {
                        if let Some((other, o)) = place(all, *a)
                            && other == s
                        {
                            for edge in [o, o + n] {
                                if edge > at {
                                    end = end.min(edge);
                                }
                            }
                        }
                    }
                }
                let fits = |k: &Kind| at.is_multiple_of(k.size()) && at + k.size() <= end;
                let kinds = [Kind::I64, Kind::I32, Kind::I16, Kind::I8];
                return kinds.into_iter().find(fits).map(|k| (s, at, k));
            }
        }
    }
    None
}

/// Splits the slots of a function.
pub(crate) fn split(f: &mut Func) {
    let (mut all, copies) = named(f);
    if all.iter().all(Option::is_none) {
        return;
    }
    spread(&mut all, &copies);
    while let Some((s, at, kind)) = gap(&all, &copies) {
        let part = Part {
            kind,
            written: false,
            read: false,
        };
        add(&mut all, s, at, part);
        spread(&mut all, &copies);
    }
    // One part that nobody copies is a simple slot already.
    let mut copied = vec![false; all.len()];
    for a in copies.iter().flat_map(|c| [c.0, c.1]) {
        if let Addr::Slot(s, _) = a {
            copied[s.index()] = true;
        }
    }
    for (p, copied) in all.iter_mut().zip(copied) {
        if !copied && p.as_ref().is_some_and(|p| p.len() < 2) {
            *p = None;
        }
    }
    // The slot of each part.
    let mut own: Vec<BTreeMap<u32, SlotId>> = vec![BTreeMap::new(); all.len()];
    for (s, parts) in all.iter().enumerate() {
        for (at, p) in parts.iter().flatten() {
            let (size, align) = (p.kind.size(), p.kind.size());
            own[s].insert(*at, f.slots.push(Slot { size, align }));
        }
    }
    let part_of = |a: Addr| match a {
        Addr::Slot(s, n) => match own.get(s.index()).and_then(|o| o.get(&(n as u32))) {
            Some(new) => Addr::Slot(*new, 0),
            None => a,
        },
        _ => a,
    };
    for b in f.blocks.iter_mut() {
        let vals = &mut f.vals;
        crate::replace(b, |i, out| match i {
            Inst::Load(v, a) => out.push(Inst::Load(v, part_of(a))),
            Inst::Store(a, v) => out.push(Inst::Store(part_of(a), v)),
            Inst::Copy(to, from, n) => {
                let sides = [from, to].map(|a| place(&all, a));
                // Both have the same parts, if both are split.
                let Some((s, start)) = sides[0].or(sides[1]) else {
                    out.push(Inst::Copy(to, from, n));
                    return;
                };
                let parts = all[s].iter().flat_map(|p| p.range(start..start + n));
                for (o, p) in parts {
                    let more = o - start;
                    let in_target = |(s, at): (usize, u32)| all[s].as_ref()?.get(&(at + more));
                    let read = sides[1].is_none_or(|t| in_target(t).is_some_and(|p| p.read));
                    if !p.written || !read {
                        continue;
                    }
                    let v: Val = vals.push(p.kind);
                    out.push(Inst::Load(v, part_of(from.plus(more))));
                    out.push(Inst::Store(part_of(to.plus(more)), v));
                }
            }
            i => out.push(i),
        });
    }
    // Neither the old slots nor the parts that nothing names need memory.
    let mut named = vec![false; f.slots.len()];
    for i in f.blocks.iter().flat_map(|b| &b.insts) {
        i.each_addr(&mut |a| {
            if let Addr::Slot(s, _) = a {
                named[s.index()] = true;
            }
        });
    }
    let new = own.iter().flat_map(BTreeMap::values).copied();
    let old = all.iter().enumerate().filter(|p| p.1.is_some());
    for s in new.chain(old.map(|p| SlotId::from_usize(p.0))) {
        if !named[s.index()] {
            f.slots[s] = Slot { size: 0, align: 1 };
        }
    }
    // A debugger can't find these variables.
    for v in &mut f.vars {
        let gone = |step: &Find| matches!(step, Find::Slot(s) if all[s.index()].is_some());
        if v.at.as_ref().is_some_and(|at| at.iter().any(gone)) {
            v.at = None;
        }
    }
}
