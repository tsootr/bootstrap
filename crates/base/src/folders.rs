//! Where the sources are that tests and tools read. The `tsootr` program
//! doesn't use this: it carries the standard library.

use std::path::{Path, PathBuf};

/// The folder that has `crates/`, `lang/`, `docs/`, `examples/` and `tests/`.
pub fn repo() -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    dir.canonicalize().expect("the folder of the sources")
}

/// The sources of the standard library: those that `TSOOTR_STD` names, for
/// testing changes of them, or those of the submodule `lang`.
pub fn std() -> PathBuf {
    match std::env::var_os("TSOOTR_STD") {
        Some(dir) => PathBuf::from(dir),
        None => repo().join("lang/std"),
    }
}
