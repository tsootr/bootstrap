//! The optimiser of `tsootr build --release` (`docs/internals/plans/optimiser.md`).
//!
//! It changes LIR and leaves LIR. A program does the same afterwards: it
//! writes the same, and panics at the same places with the same backtrace.

use lir::Program;

/// Makes the program faster. It has no pass yet.
pub fn optimise(_: &mut Program) {}
