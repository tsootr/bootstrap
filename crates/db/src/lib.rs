//! The incremental database of the compiler.
//!
//! Every result the compiler computes, from "the syntax tree of this file" to
//! "the type of this expression", is the answer to a [`Query`]. The [`Db`]
//! memoises the answers, records which inputs and other queries each one
//! read, and after an [`Input`] changes recomputes only what may depend on it,
//! stopping as soon as an answer comes out unchanged.
//!
//! - [`engine`]: the query engine.
//! - [`stable_hash`]: the content hashes that answers are compared by, which
//!   phase 7 stores on disk.
//!
//! The design is described in `docs/internals/specs/compiler-architecture.md`,
//! under "The incremental database".

pub mod engine;
pub mod stable_hash;

pub use engine::{Db, Input, Key, NodeId, Query, Revision, Stats, Value};
pub use stable_hash::{Fingerprint, StableHash, StableHasher, fingerprint, write_hash};
