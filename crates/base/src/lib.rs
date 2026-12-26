//! Foundations shared by every crate of the compiler.
//!
//! - [`idx`]: arrays addressed by typed 32-bit indices, used as arenas.
//! - [`hash`]: a fast non-cryptographic hasher for the compiler's tables.
//! - [`intern`]: the string interner.
//! - [`source`]: source files, byte spans and line/column positions.
//! - [`diag`]: diagnostics, their codes, and their text and JSON forms.
//! - [`folders`]: where the sources are that tests and tools read.
//! - [`snapshot`]: snapshot assertions for tests.
//!
//! The design is described in `docs/internals/specs/compiler-architecture.md`.

pub mod diag;
pub mod folders;
pub mod hash;
pub mod idx;
pub mod intern;
pub mod snapshot;
pub mod source;
