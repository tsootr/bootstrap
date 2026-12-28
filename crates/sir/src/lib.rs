//! SIR, the intermediate form that most of the compiler works on
//! (`docs/internals/specs/sir.md`).
//!
//! - [`ir`]: functions, blocks, instructions, places.
//! - [`declare`](mod@declare): the headers of the functions a module declares, and of
//!   the functions a call refers to.
//! - [`builder`]: makes a function, one instruction at a time.
//! - [`lower`](mod@lower): from the checked syntax tree to raw SIR.
//! - [`lints`]: the lints about variables.
//! - [`tailrec`]: turns the calls of `@tailrec` functions into jumps.
//! - [`verify`](mod@verify): checks that a function follows the rules of SIR.
//! - `required`: the capabilities that a closure requires.
//! - [`print`]: the text form, shown by `tsootr dump sir`.

pub mod builder;
pub mod declare;
pub mod glue;
pub mod ir;
pub mod lints;
pub mod lower;
pub mod print;
mod required;
pub use required::{By, Required, required_at};
pub mod tailrec;
pub mod verify;

pub use builder::Builder;
pub use declare::{declare, header};
pub use ir::*;
pub use lower::{LowerFile, Lowered, Unsupported, lower_bodies, lower_file};
pub use print::print;
pub use verify::verify;
