//! Snapshot assertions for tests.
//!
//! The expected output of a test is stored in a file next to the test, under
//! `tests/snapshots/`. A test compares what it produces with that file.
//!
//! - When the file doesn't exist, it is written, unless the `CI` variable is
//!   set: on CI a missing snapshot fails the test.
//! - With `UPDATE_SNAPSHOTS=1`, every snapshot that differs is rewritten, so
//!   the change shows up as a difference in review.

use std::path::Path;

/// Compares `actual` with the snapshot `name` of the calling crate.
#[macro_export]
macro_rules! assert_snapshot {
    ($name:expr, $actual:expr $(,)?) => {
        $crate::snapshot::check(
            &::std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/snapshots")
                .join(concat!($name, ".snap")),
            &$actual,
        )
    };
}

/// Compares `actual` with the file at `path`. See the module documentation.
pub fn check(path: &Path, actual: &str) {
    let update = std::env::var_os("UPDATE_SNAPSHOTS").is_some_and(|v| v == "1");
    let on_ci = std::env::var_os("CI").is_some();
    match std::fs::read_to_string(path) {
        Ok(expected) if expected == actual => {}
        Ok(_) | Err(_) if update => write(path, actual),
        Err(_) if !on_ci => {
            write(path, actual);
            eprintln!("snapshot written: {}", path.display());
        }
        Err(_) => panic!(
            "missing snapshot {} (run with UPDATE_SNAPSHOTS=1)",
            path.display()
        ),
        Ok(expected) => panic!(
            "snapshot {} differs (run with UPDATE_SNAPSHOTS=1 to accept)\n{}",
            path.display(),
            diff(&expected, actual)
        ),
    }
}

fn write(path: &Path, actual: &str) {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(path, actual).unwrap();
}

/// A line-by-line comparison: every line that differs, with its number.
fn diff(expected: &str, actual: &str) -> String {
    let e: Vec<&str> = expected.lines().collect();
    let a: Vec<&str> = actual.lines().collect();
    let mut out = String::new();
    for i in 0..e.len().max(a.len()) {
        let (x, y) = (e.get(i), a.get(i));
        if x != y {
            if let Some(x) = x {
                out.push_str(&format!("{:>4} - {x}\n", i + 1));
            }
            if let Some(y) = y {
                out.push_str(&format!("{:>4} + {y}\n", i + 1));
            }
        }
    }
    out
}
