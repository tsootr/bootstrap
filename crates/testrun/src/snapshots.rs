//! The files of `expect_snapshot` (`https://github.com/tsootr/reference/blob/main/testing.md`, snapshots).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The longest name of a file before `.snap`.
const LONGEST: usize = 120;

/// The snapshots of a run.
#[derive(Debug, Default)]
pub struct Snapshots {
    /// Stores a text that changed.
    pub update: bool,
    /// Whether a missing file is a failure.
    pub ci: bool,
    /// Reads and writes nothing, and accepts every text.
    pub off: bool,
    /// The files used so far, and the test that each belongs to.
    used: HashMap<PathBuf, String>,
    /// How many files the run has written.
    pub written: usize,
}

impl Snapshots {
    /// Compares `text`, the `nth` snapshot of the test `name`, with the
    /// stored one. `dir` is that of the source file. Gives what the report
    /// says when it doesn't hold.
    pub fn check(
        &mut self,
        dir: &Path,
        name: &str,
        nth: usize,
        text: &str,
    ) -> Option<Vec<(String, String)>> {
        if self.off {
            return None;
        }
        let says = |label: &str, text: String| (label.to_string(), text);
        let file = format!("{}.snap", file_name(name, nth));
        let path = dir.join("__snapshots__").join(&file);
        let owner = self.used.entry(path.clone()).or_insert(name.to_string());
        if owner != name {
            let other = format!("the test \"{owner}\" uses the same file: {file}");
            return Some(vec![says("error", other)]);
        }
        let stored = match std::fs::read_to_string(&path) {
            Ok(s) => Some(s.replace("\r\n", "\n")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Some(vec![says("error", format!("{}: {e}", path.display()))]),
        };
        let stored = stored.map(|s| s.strip_suffix('\n').unwrap_or(&s).to_string());
        match stored {
            Some(s) if s == text => return None,
            Some(s) if !self.update => {
                return Some(vec![says("actual", text.into()), says("expected", s)]);
            }
            None if self.ci && !self.update => {
                let missing = format!("{} doesn't exist", path.display());
                return Some(vec![says("actual", text.into()), says("error", missing)]);
            }
            _ => {}
        }
        let parent = path.parent().unwrap_or(dir);
        let done = std::fs::create_dir_all(parent)
            .and_then(|()| std::fs::write(&path, format!("{text}\n")));
        match done {
            Ok(()) => {
                self.written += 1;
                None
            }
            Err(e) => Some(vec![says("error", format!("{}: {e}", path.display()))]),
        }
    }
}

/// The name of the file for the `nth` snapshot of a test, without `.snap`.
fn file_name(test: &str, nth: usize) -> String {
    let mut out = String::new();
    for c in test.chars() {
        if c.is_alphanumeric() || matches!(c, '-' | '.') {
            out.push(c);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    let mut out = out.trim_matches(|c| matches!(c, '_' | '.')).to_string();
    if out.is_empty() {
        out.push_str("test");
    }
    if out.len() > LONGEST {
        // The start of the name, and a number that depends on all of it.
        let hash = test.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
        });
        let cut = (0..=LONGEST - 17).rev().find(|i| out.is_char_boundary(*i));
        out.truncate(cut.unwrap_or(0));
        out.push_str(&format!("_{hash:016x}"));
    }
    if nth > 1 {
        out.push_str(&format!("_{nth}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::file_name;

    #[test]
    fn names_of_files() {
        assert_eq!(file_name("invoice renders", 1), "invoice_renders");
        assert_eq!(
            file_name("cart / total [n=1, s=\"a/b\"]", 2),
            "cart_total_n_1_s_a_b_2"
        );
        assert_eq!(file_name("../..", 1), "test");
        assert_eq!(file_name("été 2.5", 1), "été_2.5");
        let long = "é".repeat(100);
        let (a, b) = (file_name(&long, 1), file_name(&(long.clone() + "x"), 1));
        assert!(a.len() <= 120 && b.len() <= 120 && a != b);
    }
}
