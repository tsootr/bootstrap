//! The optimiser of `tsootr build --release` (`docs/internals/plans/optimiser.md`).
//!
//! It changes LIR and leaves LIR. A program does the same afterwards: it
//! writes the same, and panics at the same places with the same backtrace.
//!
//! - `dead`: removes what nothing uses.
//! - `slots`: turns variables in memory into values.

mod dead;
mod slots;
#[cfg(test)]
mod tests;

use lir::{Block, Func, Inst, Program};

/// Makes the program faster.
pub fn optimise(p: &mut Program) {
    for f in p.funcs.iter_mut().filter(|f| !f.blocks.is_empty()) {
        function(f);
    }
}

fn function(f: &mut Func) {
    dead::blocks(f);
    // An address that nothing uses would keep its slot in memory.
    dead::values(f);
    slots::to_values(f);
    dead::values(f);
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
