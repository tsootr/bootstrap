//! Packages with several modules (`https://github.com/tsootr/reference/blob/main/modules.md`): what each
//! prints, or its errors.
//!
//! The files of `tests/modules/` hold the packages. `== name [command]`
//! starts a package, and `-- path` a file of it. The command is `run` when
//! none is written.

use std::path::Path;
use std::process::Command;

const MANIFEST: &str = "[package]\nname = \"myapp\"\nversion = \"0.1.0\"\nedition = \"2026\"\n";

/// Writes the files of a package, and gives what the command prints.
fn result(dir: &Path, command: &str, files: &str) -> String {
    let mut all = vec![("tsootr.toml", MANIFEST)];
    all.extend(
        files
            .split("-- ")
            .skip(1)
            .map(|f| f.split_once('\n').unwrap()),
    );
    for (path, text) in all {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    let out = Command::new(env!("CARGO_BIN_EXE_tsootr"))
        .arg(command)
        .current_dir(dir)
        .env_remove("TSOOTR_STD")
        .env_remove("CI")
        .output()
        .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    let text = [out.stdout, out.stderr].concat();
    let text = String::from_utf8(text).unwrap();
    // The times of tests.
    let lines = text.lines().map(|l| match l.strip_suffix(" ms") {
        Some(l) => l.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.'),
        None => l.split_once(" passed (").map_or(l, |(l, _)| l),
    });
    lines.map(|l| format!("{}\n", l.trim_end())).collect()
}

fn results(group: &str, packages: &str) -> String {
    let packages: Vec<&str> = packages.split("== ").skip(1).collect();
    let one = |(i, package): (usize, &&str)| {
        let (title, files) = package.split_once('\n').unwrap();
        let command = title
            .split_once('[')
            .map_or("run", |(_, c)| &c[..c.len() - 1]);
        let id = std::process::id();
        let dir = std::env::temp_dir().join(format!("tsootr-modules-{group}-{i}-{id}"));
        format!("== {title}\n{}", result(&dir, command, files))
    };
    let mut out = String::new();
    // A few at a time.
    for (n, some) in packages.chunks(4).enumerate() {
        out += &std::thread::scope(|s| {
            let all = some.iter().enumerate();
            let all = all.map(|(i, p)| s.spawn(move || one((n * 4 + i, p))));
            let all: Vec<_> = all.collect();
            let all = all.into_iter().map(|t| t.join().unwrap());
            all.collect::<String>()
        });
    }
    out
}

#[test]
fn modules() {
    let out = results("modules", include_str!("modules/modules.txt"));
    base::assert_snapshot!("modules_modules", out);
}

#[test]
fn imports() {
    let out = results("imports", include_str!("modules/imports.txt"));
    base::assert_snapshot!("modules_imports", out);
}

#[test]
fn visibility() {
    let out = results("visibility", include_str!("modules/visibility.txt"));
    base::assert_snapshot!("modules_visibility", out);
}

/// `https://github.com/tsootr/reference/blob/main/names-and-bindings.md`.
#[test]
fn names() {
    let out = results("names", include_str!("modules/names.txt"));
    base::assert_snapshot!("modules_names", out);
}

#[test]
fn packages() {
    let out = results("packages", include_str!("modules/packages.txt"));
    base::assert_snapshot!("modules_packages", out);
}

/// `comptime.embed_file`, `https://github.com/tsootr/reference/blob/main/attributes.md`.
#[test]
fn embed() {
    let out = results("embed", include_str!("modules/embed.txt"));
    base::assert_snapshot!("modules_embed", out);
}
