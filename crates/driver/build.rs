//! Puts the files of the standard library (`lang/std`, or the folder that
//! `TSOOTR_STD` names) into the `tsootr`
//! binary, as a list of `(path, bytes)` in `$OUT_DIR/std_files.rs`.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo::rerun-if-env-changed=TSOOTR_STD");
    let root = env::var_os("TSOOTR_STD").map_or_else(
        || PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../lang/std"),
        PathBuf::from,
    );
    // Cargo watches everything below a directory it is given.
    println!("cargo::rerun-if-changed={}", root.display());
    let mut files = Vec::new();
    collect(&root, &mut files);
    files.sort();
    let mut out = String::from("&[\n");
    for f in &files {
        let rel = f.strip_prefix(&root).unwrap().to_string_lossy();
        let full = f.canonicalize().unwrap();
        let _ = writeln!(
            out,
            "    ({:?}, include_bytes!({:?}).as_slice()),",
            rel.replace('\\', "/"),
            full
        );
    }
    out.push_str("]\n");
    let dest = PathBuf::from(env::var("OUT_DIR").unwrap()).join("std_files.rs");
    fs::write(dest, out).unwrap();
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries =
        fs::read_dir(dir).unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display()));
    for entry in entries {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect(&path, out);
        // Sources, and the data that they embed.
        } else if path.extension().is_some_and(|e| e == "tsr" || e == "bin") {
            out.push(path);
        }
    }
}
