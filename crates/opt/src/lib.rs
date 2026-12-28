//! The optimiser of `tsootr build --release` (`docs/internals/plans/optimiser.md`).
//!
//! It changes LIR and leaves LIR. A program does the same afterwards: it
//! writes the same, and panics at the same places with the same backtrace.
//!
//! - `inline`: small functions become part of their callers.
//! - `join`: joins blocks, and finds addresses that are known.
//! - `jumps`: leaves out blocks whose way is known.
//! - `dead`: removes what nothing uses.
//! - `limits`: removes checks that can't fail.
//! - `parts`: splits structs in memory into their fields.
//! - `slots`: turns variables in memory into values.
//! - `checks`: removes checks whose answer is known.

mod checks;
mod dead;
mod inline;
mod join;
mod jumps;
mod limits;
mod parts;
mod slots;
#[cfg(test)]
mod tests;

use base::idx::Idx;
use lir::{Block, Func, Inst, Program};

/// Makes the program faster.
pub fn optimise(p: &mut Program) {
    let mut small = vec![None; p.funcs.len()];
    let (order, known) = (inline::order(p), inline::Known::of(p));
    let once = inline::once(p);
    let mut lines = inline::Lines {
        data: &mut p.data,
        known: Default::default(),
    };
    for id in order {
        let mut f = std::mem::take(&mut p.funcs[id]);
        inline::mark_rare(&mut f);
        inline::calls(&mut f, &p.funcs, &small, known, &mut lines);
        function(&mut f, p.bare.is_some());
        small[id.index()] = inline::small(&f, once[id.index()], known, &lines);
        p.funcs[id] = f;
    }
    lir::leave_out(p);
}

fn function(f: &mut Func, bare: bool) {
    dead::blocks(f);
    join::blocks(f);
    join::addresses(f);
    // An address that nothing uses would keep its slot in memory.
    dead::values(f, bare);
    parts::split(f);
    slots::to_values(f);
    let mut changed = checks::known(f);
    dead::values(f, bare);
    changed |= jumps::shorter(f);
    if changed {
        dead::blocks(f);
        join::blocks(f);
        dead::values(f, bare);
    }
    if limits::unneeded(f) {
        checks::known(f);
        dead::values(f, bare);
        jumps::shorter(f);
        dead::blocks(f);
        join::blocks(f);
        dead::values(f, bare);
    }
}

/// Keeps the instructions of a block that `keep` accepts, by their number.
/// Those that are left still have their places in the source.
fn retain(b: &mut Block, mut keep: impl FnMut(usize, &Inst) -> bool) {
    let mut kept = 0;
    let mut n = 0;
    let mut places = std::mem::take(&mut b.places).into_iter().peekable();
    let mut moved: Vec<(u32, lir::Origin)> = Vec::with_capacity(places.len());
    let mut place = |at: usize, now: u32| {
        while let Some((_, from)) = places.next_if(|p| p.0 as usize <= at) {
            // Nothing is left of the place before.
            if moved.last().is_some_and(|p| p.0 == now) {
                moved.pop();
            }
            moved.push((now, from));
        }
    };
    b.insts.retain(|i| {
        place(n, kept);
        let k = keep(n, i);
        kept += u32::from(k);
        n += 1;
        k
    });
    place(usize::MAX, kept);
    b.places = moved;
}

/// Puts what `change` adds to the list in the place of each instruction of a
/// block. It comes from the same place in the source.
fn replace(b: &mut Block, mut change: impl FnMut(Inst, &mut Vec<Inst>)) {
    let old = std::mem::take(&mut b.insts);
    let mut starts = Vec::with_capacity(old.len() + 1);
    for i in old {
        starts.push(b.insts.len() as u32);
        change(i, &mut b.insts);
    }
    starts.push(b.insts.len() as u32);
    for p in &mut b.places {
        p.0 = starts[p.0 as usize];
    }
    // Of several places for one instruction, only the last one counts.
    let mut next = b.places.iter().skip(1).map(|p| p.0).collect::<Vec<_>>();
    next.push(u32::MAX);
    let mut next = next.into_iter();
    b.places.retain(|p| next.next() != Some(p.0));
}
