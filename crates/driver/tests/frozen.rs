//! The programs in `tests/frozen` keep working: copies of the examples as they
//! were at each version (`https://github.com/tsootr/reference/blob/main/versions.md`).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

/// The entries of a folder, in order.
fn entries(dir: &Path) -> Vec<PathBuf> {
    let all = std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    let mut all: Vec<PathBuf> = all.map(|e| e.unwrap().path()).collect();
    all.sort();
    all
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in entries(from) {
        let to = to.join(e.file_name().unwrap());
        match e.is_dir() {
            true if e.ends_with("target") => {}
            true => copy(&e, &to),
            false => drop(std::fs::copy(e, to).unwrap()),
        }
    }
}

/// Runs `tsootr`, which has to succeed, and gives its standard output.
fn tsootr(dir: &Path, args: &[&str]) -> String {
    let mut c = Command::new(env!("CARGO_BIN_EXE_tsootr"));
    // With `CI`, a snapshot without a file is a failure.
    c.args(args).current_dir(dir).env("CI", "1");
    let out = c.output().unwrap();
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let (said, err) = (text(&out.stdout), text(&out.stderr));
    let at = dir.display();
    assert!(out.status.success(), "{at}: tsootr {args:?}\n{said}{err}");
    said
}

/// `5 passed`, from the last line of `tsootr test`.
fn passed(said: &str) -> String {
    let last = said.lines().last().unwrap_or("");
    last.split(" (").next().unwrap().to_string()
}

fn project(from: &Path, dir: &Path) -> String {
    copy(from, dir);
    tsootr(dir, &["check"]);
    // A library has no program.
    if dir.join("src/main.tsr").exists() {
        tsootr(dir, &["build", "--release"]);
    }
    passed(&tsootr(dir, &["test", "--integration"]))
}

/// The lines that a file shows after `// Output:`. Those in the comments of
/// its functions belong to examples of their own.
fn shown(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut inside = false;
    for l in text.lines().map(str::trim) {
        if l.starts_with("///") {
            continue;
        }
        if let Some((_, rest)) = l.split_once("// Output:") {
            inside = true;
            lines.extend((!rest.trim().is_empty()).then(|| rest.trim().to_string()));
        } else if let Some(rest) = l.strip_prefix("//").filter(|_| inside) {
            lines.push(rest.strip_prefix(' ').unwrap_or(rest).to_string());
        } else {
            inside = false;
        }
    }
    lines
}

fn single(file: &Path, dir: &Path) -> String {
    // Only a package has tests.
    let manifest = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n";
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("tsootr.toml"), manifest).unwrap();
    std::fs::copy(file, dir.join("src/main.tsr")).unwrap();
    let said = tsootr(dir, &["run"]);
    let said: Vec<&str> = said.lines().map(str::trim_end).collect();
    let text = std::fs::read_to_string(file).unwrap();
    assert_eq!(said, shown(&text), "{}", file.display());
    // The same as a release build. It is a program of its own, so the system
    // gives it a time and a seed.
    tsootr(dir, &["build", "--release"]);
    let out = Command::new(dir.join("target/release/app"))
        .output()
        .unwrap();
    let said = String::from_utf8(out.stdout).unwrap();
    let said: Vec<&str> = said.lines().map(str::trim_end).collect();
    assert_eq!(said, shown(&text), "release build of {}", file.display());
    passed(&tsootr(dir, &["test", "--integration"]))
}

#[test]
fn frozen_programs() {
    let root = base::folders::repo().join("tests/frozen");
    let mut all = Vec::new();
    for version in entries(&root).into_iter().filter(|p| p.is_dir()) {
        for group in entries(&version) {
            all.extend(entries(&group));
        }
    }
    let tmp = std::env::temp_dir().join(format!("tsootr-frozen-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let lines = Mutex::new(vec![String::new(); all.len()]);
    let next = Mutex::new(0..all.len());
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                loop {
                    let Some(n) = next.lock().unwrap().next() else {
                        return;
                    };
                    let name = all[n].strip_prefix(&root).unwrap();
                    let dir = tmp.join(name);
                    let result = match all[n].is_dir() {
                        true => project(&all[n], &dir),
                        false => single(&all[n], &dir),
                    };
                    lines.lock().unwrap()[n] = format!("{}: {result}\n", name.display());
                }
            });
        }
    });
    let _ = std::fs::remove_dir_all(&tmp);
    base::assert_snapshot!("frozen_programs", lines.into_inner().unwrap().concat());
}
