//! Which compiler the tests start. It is the one of this repository, unless
//! `TSOOTR_COMPILER` names another one. That is how the compiler written in
//! Tsootr goes through the same tests.

use std::process::Command;

/// The path of another compiler.
fn other() -> Option<String> {
    std::env::var("TSOOTR_COMPILER").ok()
}

/// Starts the compiler. The one of this repository has the standard library
/// inside, and any other finds it with `TSOOTR_STD`.
pub fn tsootr() -> Command {
    match other() {
        Some(path) => Command::new(path),
        None => {
            let mut c = Command::new(env!("CARGO_BIN_EXE_tsootr"));
            c.env_remove("TSOOTR_STD");
            c
        }
    }
}
