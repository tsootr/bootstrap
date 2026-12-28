//! LIR, the low-level form of a program (`docs/internals/specs/lir.md`).
//!
//! - [`ir`]: the definition.
//! - `debug`: the variables, for a debugger.
//! - [`layout`]: sizes, alignments and offsets.
//! - [`lower`]: from the SIR of concrete types.
//! - [`print`] and [`verify`]: text, and the checker.

mod builtin;
mod closures;
mod context;
mod debug;
mod drops;
mod dynamic;
pub mod interop;
pub mod ir;
mod layout;
pub mod lower;
mod numbers;
pub mod print;
mod projection;
mod tasks;
pub mod verify;
mod wide;

pub use ir::*;
pub use lower::{Refused, leave_out, lower};
pub use print::print;
pub use verify::verify;
