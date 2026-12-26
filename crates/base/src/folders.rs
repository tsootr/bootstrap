//! Where the sources are that tests and tools read. The `tsootr` program
//! doesn't use this: it carries the standard library.

use std::path::{Path, PathBuf};

/// The folder that has `crates/`, `std/`, `docs/`, `examples/` and `tests/`.
pub fn repo() -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    dir.canonicalize().expect("the folder of the sources")
}
