use std::process::Command;

mod compiler;

fn tsootr(args: &[&str]) -> (i32, String, String) {
    let out = compiler::tsootr().args(args).output().unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

#[test]
fn explain_known_code() {
    let (code, out, _) = tsootr(&["explain", "e0301"]);
    assert_eq!(code, 0);
    assert!(
        out.starts_with("E0301 (Memory)\n\nA variable is used after its value was moved, and"),
        "{out}"
    );
}

#[test]
fn explain_unknown_code() {
    let (code, _, err) = tsootr(&["explain", "E0399"]);
    assert_eq!(code, 1);
    assert!(
        err.contains("codes starting with E03: E0301, E0302, E0303, E0304, E0305, E0310, E0311"),
        "{err}"
    );
}

#[test]
fn unknown_command() {
    let (code, _, err) = tsootr(&["frobnicate"]);
    assert_eq!(code, 2);
    assert!(err.contains("unknown command `frobnicate`"));
}

#[test]
fn version() {
    let (code, out, _) = tsootr(&["--version"]);
    assert_eq!(code, 0);
    // Both compilers have the same version.
    let manifest = base::folders::repo().join("lang/tsootr.toml");
    let manifest = std::fs::read_to_string(manifest).unwrap();
    let mut versions = manifest
        .lines()
        .filter_map(|l| l.strip_prefix("version = "));
    let version = versions.next().unwrap().trim_matches('"');
    assert_eq!(out, format!("tsootr {version}\n"));
}

#[test]
fn parse_reports_syntax_errors() {
    let dir = std::env::temp_dir().join(format!("tsootr-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let good = dir.join("good.tsr");
    let bad = dir.join("bad.tsr");
    std::fs::write(&good, "fn main() -> () { println(\"hi\"); }\n").unwrap();
    std::fs::write(&bad, "fn main() -> () {\n    val x = ;\n}\n").unwrap();

    let (code, out, err) = tsootr(&["parse", good.to_str().unwrap(), "--tree"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.starts_with("(FN_DECL fn main"), "{out}");

    let (code, _, err) = tsootr(&["parse", bad.to_str().unwrap()]);
    assert_eq!(code, 1);
    assert!(
        err.contains("error[E0002]: expected an expression, found `;`"),
        "{err}"
    );
    assert!(err.contains("bad.tsr:2:13"), "{err}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Only files that end with `.tsr` are read, and they are UTF-8.
#[test]
fn source_files() {
    let dir = temp_files(
        "source",
        &[
            ("tsootr.toml", MANIFEST),
            ("src/main.tsr", "fn main() -> () { println(\"ž\"); }\n"),
            ("src/notes.txt", "not a program"),
        ],
    );
    let (code, _, err) = check_in(&dir, &[]);
    assert_eq!(code, 0, "{err}");
    std::fs::write(dir.join("src/main.tsr"), b"fn main() -> () {} // \xff\n").unwrap();
    let (code, _, err) = check_in(&dir, &[]);
    assert_eq!(code, 2);
    assert!(err.contains("valid UTF-8"), "{err}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn fmt_formats_and_checks() {
    let dir = std::env::temp_dir().join(format!("tsootr-fmt-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let file = dir.join("src/main.tsr");
    std::fs::write(&file, "fn main()->(){println( \"hi\" ) ;}\n").unwrap();
    let d = dir.to_str().unwrap();

    let (code, out, _) = tsootr(&["fmt", "--check", d]);
    assert_eq!(code, 1);
    assert!(out.contains("main.tsr"), "{out}");

    let (code, _, err) = tsootr(&["fmt", d]);
    assert_eq!(code, 0, "{err}");
    let text = std::fs::read_to_string(&file).unwrap();
    assert_eq!(text, "fn main() -> () {\n    println(\"hi\");\n}\n");

    let (code, _, _) = tsootr(&["fmt", "--check", d]);
    assert_eq!(code, 0);

    // A link to a directory isn't followed, not even in a circle.
    #[cfg(unix)]
    std::os::unix::fs::symlink(&dir, dir.join("src/circle")).unwrap();
    let (code, out, err) = tsootr(&["fmt", "--check", d]);
    assert_eq!((code, out.as_str()), (0, ""), "{err}");

    // The same code and help as from `check`.
    std::fs::write(&file, "fn main() -> () { let x = 1; }\n").unwrap();
    let (code, _, err) = tsootr(&["fmt", d]);
    assert_eq!(code, 1);
    assert!(err.contains("error[E0001]: Tsootr has no `let`"), "{err}");
    assert!(err.contains("= help: write `val x"), "{err}");
    let text = std::fs::read_to_string(&file).unwrap();
    assert_eq!(text, "fn main() -> () { let x = 1; }\n");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Files written to a fresh temporary directory, from `(path, text)`.
fn temp_files(name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("tsootr-check-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (path, text) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    dir
}

/// `tsootr check` with `args`, run in `dir`, with the embedded standard library.
fn check_in(dir: &std::path::Path, args: &[&str]) -> (i32, String, String) {
    tsootr_in(dir, &[&["check"], args].concat())
}

fn tsootr_in(dir: &std::path::Path, args: &[&str]) -> (i32, String, String) {
    let out = compiler::tsootr()
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

const MANIFEST: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n";

#[test]
fn check_reports_errors_as_text_and_json() {
    let dir = temp_files(
        "errors",
        &[
            ("tsootr.toml", MANIFEST),
            (
                "src/main.tsr",
                "import ~/users;\n\nfn main() -> () {\n    val n: Int = users.name();\n    println(\"{n}\");\n}\n",
            ),
            (
                "src/users/users.tsr",
                "export fn name() -> Str => \"Ada\";\n",
            ),
        ],
    );
    let (code, out, err) = check_in(&dir, &[]);
    assert_eq!((code, out.as_str()), (1, ""), "{err}");
    assert!(
        err.starts_with("error[E0201]: expected `Int`, found `Str`\n  --> src/main.tsr:4:18\n"),
        "{err}"
    );
    assert!(err.ends_with("\n1 error\n"), "{err}");

    // From a directory below the package, one JSON object per line.
    let (code, out, err) = check_in(&dir.join("src/users"), &["--format", "json"]);
    assert_eq!((code, err.as_str()), (1, ""));
    assert_eq!(out.lines().count(), 1, "{out}");
    assert!(
        out.starts_with("{\"code\":\"E0201\",\"severity\":\"error\","),
        "{out}"
    );

    std::fs::write(
        dir.join("src/users/users.tsr"),
        "export fn name() -> Int => 3;\n",
    )
    .unwrap();
    let (code, out, err) = check_in(&dir, &[]);
    assert_eq!((code, out.as_str(), err.as_str()), (0, "", "no errors\n"));
    let (code, out, err) = check_in(&dir, &["--format", "json"]);
    assert_eq!((code, out.as_str(), err.as_str()), (0, "", ""));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A syntax error hides the errors it may cause, also in other files.
#[test]
fn check_reports_syntax_errors_alone() {
    let dir = temp_files(
        "syntax",
        &[
            ("tsootr.toml", MANIFEST),
            (
                "src/a.tsr",
                "fn main() -> () {\n    helper();\n    nowhere();\n}\n",
            ),
            ("src/b.tsr", "fn helper( -> () {}\n"),
        ],
    );
    let (code, _, err) = check_in(&dir, &[]);
    assert_eq!(code, 1);
    assert!(err.contains("error[E0002]"), "{err}");
    assert!(!err.contains("E0124"), "{err}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn check_takes_files_and_workspaces() {
    let bad = "fn f() -> Int => \"x\";\n";
    let dir = temp_files(
        "paths",
        &[
            ("alone.tsr", "fn main() -> () { println(\"hi\"); }\n"),
            ("other.tsr", bad),
            ("ws/tsootr.toml", "[workspace]\nmembers = [\"p/*\"]\n"),
            ("ws/p/a/tsootr.toml", MANIFEST),
            ("ws/p/a/src/a.tsr", bad),
            ("ws/p/a/tests/t_test.tsr", ""),
            ("ws/p/a/more/m.tsr", ""),
            ("ws/p/b/tsootr.toml", MANIFEST),
            ("ws/p/b/src/b.tsr", bad),
        ],
    );
    // A file outside any package is a program of its own.
    let (code, _, err) = check_in(&dir, &["alone.tsr"]);
    assert_eq!((code, err.as_str()), (0, "no errors\n"));
    let (code, _, err) = check_in(&dir, &["other.tsr"]);
    assert_eq!(code, 1);
    assert!(err.contains("--> other.tsr:1:18"), "{err}");
    // A workspace checks each member; a file checks its package.
    let (_, _, err) = check_in(&dir, &["ws"]);
    assert!(err.ends_with("\n2 errors\n"), "{err}");
    let (_, _, err) = check_in(&dir, &["ws/p/a/src/a.tsr"]);
    assert!(err.ends_with("\n1 error\n"), "{err}");
    let (_, _, err) = check_in(&dir, &["ws/p/a/tests/t_test.tsr"]);
    assert!(err.ends_with("\n1 error\n"), "{err}");

    for (args, message) in [
        (&["ws/p/a/more/m.tsr"][..], "in none of its modules"),
        (&["missing.tsr"], "cannot read `missing.tsr`"),
        (&["ws/tsootr.toml"], "isn't a `.tsr` file"),
        (&["."], "no `tsootr.toml` in"),
        (&["--fast"], "unknown flag `--fast`"),
        (&["--format", "xml"], "`--format` takes `text` or `json`"),
        (&["ws", "alone.tsr"], "takes one path"),
    ] {
        let (code, _, err) = check_in(&dir, args);
        assert_eq!(code, 2, "{args:?}: {err}");
        assert!(err.contains(message), "{args:?}: {err}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The `tsootr.toml` of a workspace that is no package is checked too.
#[test]
fn workspace_without_a_package() {
    let files = [
        ("tsootr.toml", "[workspace]\nmembers = []\n"),
        ("p/tsootr.toml", MANIFEST),
        ("p/src/main.tsr", "fn main() -> () {}\n"),
    ];
    let dir = temp_files("workspace", &files);
    for command in ["check", "run", "build", "test"] {
        let (code, _, err) = tsootr_in(&dir, &[command]);
        let expected = (2, "error: the workspace has no packages\n");
        assert_eq!((code, &*err), expected, "{command}");
    }
    let wrong = "[workspace]\nmember = 1\nmembers = [\"p\"]\n";
    std::fs::write(dir.join("tsootr.toml"), wrong).unwrap();
    for command in ["check", "run", "build", "test"] {
        let (code, _, err) = tsootr_in(&dir, &[command]);
        let expected = "error[E1204]: unknown field `member` in `[workspace]`\n";
        assert!(code == 1 && err.starts_with(expected), "{command}: {err}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `tsootr check` reads the modules of the package: the directories under
/// `src/`, whatever their name, and the one of a binary.
#[test]
fn check_reads_the_modules() {
    let manifest = format!("{MANIFEST}\n[[bin]]\nname = \"t\"\nmain = \"cmd/t/main.tsr\"\n");
    let bad = "fn wrong() -> Int => \"x\";\n";
    let dir = temp_files(
        "modules",
        &[
            ("tsootr.toml", &*manifest),
            (
                "src/a.tsr",
                "import ~/target;\n\nfn f() -> Int => target.one();\n",
            ),
            ("src/a_test.tsr", bad),
            ("src/target/one.tsr", "export fn one()  -> Int => 1;\n"),
            ("src/.hidden/no.tsr", bad),
            ("target/no.tsr", bad),
            ("cmd/t/main.tsr", "fn main() -> () {}\n"),
            ("cmd/t/more_test.tsr", bad),
            ("cmd/no/no.tsr", bad),
        ],
    );
    for args in [&[][..], &["cmd/t/main.tsr"], &["src/target/one.tsr"]] {
        let (code, _, err) = check_in(&dir, args);
        assert_eq!(code, 1, "{err}");
        let at = err.lines().filter_map(|l| l.trim().strip_prefix("--> "));
        let mut at: Vec<_> = at.collect();
        at.sort();
        assert_eq!(at, ["cmd/t/more_test.tsr:1:22", "src/a_test.tsr:1:22"]);
    }
    for other in ["cmd/no/no.tsr", "target/no.tsr", "src/.hidden/no.tsr"] {
        let (code, _, err) = check_in(&dir, &[other]);
        assert!(code == 2 && err.contains("in none of its modules"), "{err}");
    }
    // `tsootr fmt` formats the module `target`, and not the build output.
    let (code, out, _) = tsootr_in(&dir, &["fmt", "--check"]);
    assert_eq!((code, &*out), (1, "./src/target/one.tsr\n"));

    // No import names the module of a binary.
    for (path, id) in [("~/cmd/t", "E1206"), ("cmd/t", "E1205")] {
        std::fs::write(dir.join("src/a.tsr"), format!("import {path};\n")).unwrap();
        let (_, _, err) = check_in(&dir, &[]);
        assert!(err.contains(&format!("error[{id}]")), "{err}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Errors of `tsootr.toml` are reported next to syntax errors, and warnings
/// don't change the exit code.
#[test]
fn check_reports_the_manifest_and_warnings() {
    let manifest = format!("{MANIFEST}colour = \"red\"\n");
    let files = [
        ("tsootr.toml", &*manifest),
        ("src/a.tsr", "fn a( -> () {}\n"),
        ("src/b.tsr", "fn b() -> Int => \"x\";\n"),
    ];
    let dir = temp_files("manifest", &files);
    let (code, _, err) = check_in(&dir, &[]);
    assert_eq!(code, 1);
    let ids = err.lines().filter_map(|l| l.strip_prefix("error["));
    let ids: Vec<_> = ids.map(|l| &l[..5]).collect();
    assert_eq!(ids, ["E1204", "E0002"], "{err}");

    std::fs::write(dir.join("tsootr.toml"), MANIFEST).unwrap();
    std::fs::write(dir.join("src/a.tsr"), "fn a() -> () { val x = 1; }\n").unwrap();
    std::fs::write(dir.join("src/b.tsr"), "").unwrap();
    let (code, _, err) = check_in(&dir, &[]);
    assert_eq!(code, 0);
    assert!(err.ends_with("\n1 warning\n"), "{err}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn run_checks_the_contracts_that_the_mode_says() {
    let source = "export fn half(n: Int) -> Int requires n > 0 ensures result < 9 => n / 2;\n\nfn main() -> () { println(\"{half(40)}\"); println(\"{half(-4)}\"); }\n";
    let dir = temp_files("contracts", &[("a.tsr", source)]);
    let a = dir.join("a.tsr");
    let a = a.to_str().unwrap();
    let ensures =
        "panic: contract violated: ensures `result < 9` of `half`\n  values:   result = 20\n";
    let requires = "panic: contract violated: requires `n > 0` of `half`\n  values:   n = -4\n";
    for (args, code, out, message) in [
        (vec!["run", a], 101, "", ensures),
        (vec!["run", "--contracts=all", a], 101, "", ensures),
        (vec!["run", "--contracts=export", a], 101, "20\n", requires),
        (vec!["run", "--contracts=none", a], 0, "20\n-2\n", ""),
        (
            vec!["run", "--contracts=some", a],
            2,
            "",
            "unknown mode `some`",
        ),
    ] {
        let (c, o, err) = tsootr(&args);
        assert_eq!((c, o.as_str()), (code, out), "{args:?}: {err}");
        assert!(err.contains(message), "{args:?}: {err}");
    }
    // A program checks what `tsootr build` was told.
    for (mode, code, out, message) in [
        (None, 101, "", ensures),
        (Some("--contracts=all"), 101, "", ensures),
        (Some("--contracts=export"), 101, "20\n", requires),
        (Some("--contracts=none"), 0, "20\n-2\n", ""),
    ] {
        let args: Vec<&str> = ["build"].into_iter().chain(mode).chain(["a.tsr"]).collect();
        let built = compiler::tsootr()
            .args(&args)
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(built.status.success(), "{args:?}: {built:?}");
        let ran = Command::new(dir.join("target/debug/a")).output().unwrap();
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        let err = text(&ran.stderr);
        let found = (ran.status.code(), text(&ran.stdout));
        assert_eq!(found, (Some(code), out.to_string()), "{args:?}: {err}");
        assert!(err.contains(message), "{args:?}: {err}");
    }
    assert_eq!(tsootr(&["build", "--contracts=some", a]).0, 2);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn dump_sir_prints_bodies() {
    let dir = temp_files(
        "dump",
        &[
            (
                "a.tsr",
                "fn half(n: Int) -> Int => n / 2;\n\nfn main() -> () { println(\"{half(4)}\"); }\n",
            ),
            ("bad.tsr", "fn f() -> Int => \"x\";\n"),
        ],
    );
    let a = dir.join("a.tsr");
    let (code, out, err) = tsootr(&["dump", "sir", a.to_str().unwrap()]);
    assert_eq!(code, 0, "{err}");
    assert!(
        out.starts_with("fn ~.half(n: Int) -> Int [owned] {\n"),
        "{out}"
    );
    let (code, raw, err) = tsootr(&["dump", "sir", "--raw", a.to_str().unwrap()]);
    assert_eq!(code, 0, "{err}");
    assert!(
        raw.starts_with("fn ~.half(n: Int) -> Int [raw] {\n"),
        "{raw}"
    );
    assert!(out.contains("call ~.half(v0) : Int"), "{out}");
    let bad = dir.join("bad.tsr");
    let (code, out, err) = tsootr(&["dump", "sir", bad.to_str().unwrap()]);
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(err.contains("error[E0201]"), "{err}");
    let (code, _, err) = tsootr(&["dump", "tree"]);
    assert_eq!(code, 2);
    assert!(err.contains("tsootr dump sir [--raw] [path]"), "{err}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `tsootr test` in the package `dir`.
fn tsootr_test(dir: &std::path::Path, args: &[&str]) -> (i32, String, String) {
    let out = compiler::tsootr()
        .arg("test")
        .args(args)
        .current_dir(dir)
        .env_remove("CI")
        .output()
        .unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

/// What `tsootr check` finds in a package with the section `[lints]` that
/// is given: `error unused-label 12`, by line.
fn lints(levels: &str, source: &str, ci: bool) -> Vec<String> {
    static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let head = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n";
    let manifest = format!("{head}\n[lints]\n{levels}");
    let dir = temp_files(&format!("lints{n}"), &[("tsootr.toml", &manifest)]);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/main.tsr"), source).unwrap();
    let mut c = compiler::tsootr();
    c.args(["check"]).current_dir(&dir).env_remove("CI");
    if ci {
        c.env("CI", "true");
    }
    let out = c.output().unwrap();
    let text = String::from_utf8(out.stderr).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let mut found = Vec::new();
    let mut lines = text.lines();
    while let Some(l) = lines.next() {
        let Some((kind, rest)) = l.split_once('[') else {
            continue;
        };
        if kind == "error" || kind == "warning" {
            let id = rest.split(']').next().unwrap();
            let line = lines.next().unwrap().rsplit(':').nth(1).unwrap();
            found.push(format!("{kind} {id} {line}"));
        }
    }
    let failed = found.iter().any(|f| f.starts_with("error"));
    assert_eq!(out.status.code(), Some(failed.into()), "{text}");
    found
}

/// A line of the program that a lint is about ends with `// name`.
const LINTED: &str = r#"@derive(Plain) // large-plain
struct Big { a: [Int; 8], b: Bool }
@derive(Plain)
struct Fits { a: [Int; 7], b: Int32, c: Bool }
@derive(Plain) // large-plain
variant E { A([Int; 8]), B }
struct Q { n: Int }
struct Guard { n: Int }
impl Drop for Guard { fn drop(mut self) -> () {} }

fn main() -> () {
    mut a = 1; // prefer-val
    val b = a; // unread-variable
    val (c, d) = (1, 2); // unread-variable
    mut p = Q { n: 1 }; // unread-variable
    p.n = 2;
    mut z = if d > 0 { 1 } else { 2 }; // prefer-val
    outer: loop { break; } // unused-label
    val g = fn() => {
        val unused = 2; // unread-variable
        1
    };
    val _kept = 3;
    val held = Guard { n: 1 };
    mut n = 0;
    each: for i in 0..3 { for j in 0..3 { if j == i { continue each; } n += j; } }
    val got = find: loop { break find 4; };
    mut xs = [1];
    xs.push(2);
    mut stored = [[1]]; // unread-variable
    stored[0] = [2];
    val looked_at = [Q { n: 1 }];
    looked_at[0].n;
    mut m = 0;
    [1, 2].iter().for_each(fn(x) => { m += x; });
    mut q = Q { n: 1 };
    q.n = 5;
    mut later: Int;
    if n > 0 { later = 1; } else { later = 2; }
    mut (e, f) = (1, 2);
    e += 1;
    println("{z} {n} {got} {xs} {m} {q.n} {later} {e} {f} {g()}");
    println(price(9.5, "USD", 0, false)); // unnamed-literal-arg
    println(price(9.5, "USD", decimals: 0, symbol: false));
    println(price(-1.0, "USD", n));
    println(price(9.5, "USD", -1, symbol: true)); // unnamed-literal-arg
    println("{shown(true, 1, 2)} {shown(on: true, from: 1, to: 2)}"); // unnamed-literal-arg
    println(point(1, 2, 3) + few(true, 2) + Three(1, 2, 3).0);
    println(g3(1, 2, 3));
    println(moved(1, 2, 0.5) + moved(n, 2, 0.5)); // unnamed-literal-arg
    println(moved(1, 2, by: 0.5));
    println(folded([1], 5, fn(v) => v + 1));
    val five = 5 catch { _ => 6 }; // needless-catch
    val more = g3(1, 2, 3) catch 6; // needless-catch
    val may = may_fail(five) catch why { why.n };
    val tried = try g3(1, 2, 3); // needless-try
    val twice = applied(fn(x) => (try may_fail(x)) + try 1) catch 6; // needless-try
    val passed = applied(fn(x) => x + 1) catch 6; // needless-catch
    val other = applied(fn(x) => try may_fail(x)) catch 6;
    println("{more} {may} {passed} {other} {tried} {twice}");
}
@derive(Error, Debug) @{ msg: "small" } struct Small { n: Int }
fn may_fail(n: Int) -> Int fails Small { if n == 0 { fail Small { n }; } n }
fn applied<E>(f: fn(Int) -> Int fails E) -> Int fails E => (try f(1)) catch 2; // needless-catch
fn undone(n: Int) -> Int fails Small {
    errdefer { _ = n; }
    defer { errdefer { _ = n; } } // needless-errdefer
    val run = fn() => try may_fail(n);
    val other = fn() { errdefer { _ = n; } }; // needless-errdefer
    other();
    fn alone(n: Int) -> () { errdefer { _ = n; } } // needless-errdefer
    alone(1);
    try run()
}
fn all_well(n: Int) -> () fails Small {
    errdefer { _ = n; } // needless-errdefer
    _ = undone(1) catch 1;
}
struct Three(Int, Int, Int);
bench "b" { nowhere(); } // unchecked-block
fuzz "f" (b: Bytes) { nowhere(); } // unchecked-block
fn folded(all: List<Int>, start: Int, f: fn(Int) -> Int) -> Int => f(start) + all.len();
fn g3(x: Int, y: Int, z: Int) -> Int => [x, y, z].len();
fn point(x: Int, y: Int, z: Int) -> Int => x + y + z;
fn few(on: Bool, count: Int) -> Int => if on { count } else { 0 };
fn shown(on: Bool, from: Int, to: Int) -> Int => if on { from } else { to };
fn moved(from: Int, to: Int, by: Float) -> Float => Float(from + to) * by;
fn price(amount: Float, currency: Str = "EUR", decimals: Int = 2, symbol: Bool = true) -> Str {
    "{amount} {currency} {decimals} {symbol}"
}
"#;

#[test]
fn lints_find_mistakes() {
    let level = |id: &str| match id {
        "large-plain" => "error",
        _ => "warning",
    };
    let marked = LINTED.lines().enumerate().filter_map(|(i, l)| {
        let (_, id) = l.split_once("// ")?;
        Some(format!("{} {id} {}", level(id), i + 1))
    });
    assert_eq!(lints("", LINTED, false), marked.collect::<Vec<_>>());
}

/// Streams that are finished, passed on or returned, and others (R3153).
const STREAMS: &str = r#"import std/fs;
import std/fs.{File};
import std/io;
import std/io.{BytesWriter, IoError, Write, Writer};

struct Mine { n: Int }
impl Write for Mine {
    fn write(mut self, data: Bytes) -> () fails IoError { self.n += data.len(); }
    fn flush(mut self) -> () fails IoError {}
}
impl Mine { fn finish(own self) -> Int fails IoError => self.n; }

struct Calm;
impl Write for Calm {
    fn write(mut self, data: Bytes) -> () fails IoError {}
    fn flush(mut self) -> () fails IoError {}
}
impl Calm { fn finish(own self) -> () {} }

fn says(mut w: Writer<BytesWriter>) -> () fails IoError { try w.write_str("x"); }
fn takes(own w: Writer<BytesWriter>) -> () fails IoError { _ = try w.finish(); }
fn given(own w: Writer<BytesWriter>) -> () fails IoError { mut v = w; try v.write_str("x"); } // unflushed-writer
fn made() -> Writer<BytesWriter> { mut r = Writer.new(io.to_bytes()); r.write_str("x") catch {}; r }

fn main() -> () fails Error {
    mut a = Writer.new(io.to_bytes()); // unflushed-writer
    try a.write_str("x");
    mut b = Writer.new(io.to_bytes()); // unflushed-writer
    try says(&b);
    mut c = Writer.new(io.to_bytes());
    try says(&c);
    try takes(c);
    mut d = Mine { n: 1 }; // unflushed-writer
    try d.writeln("x");
    println(d.n);
    mut e = Mine { n: 1 };
    try e.writeln("x");
    println(try e.finish());
    mut f = Calm;
    try f.writeln("x");
    mut g = Writer.new(io.to_bytes());
    if env.args().len() > 5 { _ = try g.finish(); } else { try g.write_str("y"); }
    mut h = Writer.new(io.to_bytes()); // unflushed-writer
    try scope { spawn { try h.write_str("x"); }; };
    val i = Writer.new(io.to_bytes());
    try scope { spawn { _ = try i.finish(); }; };
    mut j = (try File.create("j.txt")).writer();
    try j.write_str("x");
    try j.flush();
    mut q = (try File.create("j.txt")).writer(); // unflushed-writer
    try q.write_str("x");
    mut _k = made();
    try _k.write_str("x");
    val l = Writer.new(io.to_bytes());
    val all = [l];
    println(all.len());
    val m = some(made());
    println(m.is_some());
    val (n, o) = (made(), 1); // unflushed-writer
    println(o);
    try fs.remove("j.txt");
    try given(made());
}
"#;

#[test]
fn unfinished_streams() {
    let marked = STREAMS
        .lines()
        .enumerate()
        .filter(|(_, l)| l.contains("// unflushed-writer"));
    let marked = marked.map(|(i, _)| format!("warning unflushed-writer {}", i + 1));
    assert_eq!(lints("", STREAMS, false), marked.collect::<Vec<_>>());
}

/// Every command that checks a program shows what the lints found, and goes on
/// (R2942).
#[test]
fn lints_in_every_command() {
    let text = "fn main() -> () {\n    val a = 1;\n    println(\"done\");\n}\n\n\
                test \"one\" { expect(1 == 1); }\n";
    let files = [("tsootr.toml", MANIFEST), ("src/main.tsr", text)];
    let dir = temp_files("lints-everywhere", &files);
    for command in ["check", "build", "run", "test"] {
        let (code, out, err) = tsootr_in(&dir, &[command]);
        assert_eq!(code, 0, "{command}: {err}");
        assert_eq!(
            err.matches("warning[unread-variable]").count(),
            1,
            "{command}: {err}"
        );
        assert!(err.contains("1 warning\n"), "{command}: {err}");
        assert_eq!(out.contains("done"), command == "run", "{out}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The code that a help shows can be used as it is.
#[test]
fn helps_that_name_arguments_and_programs() {
    let source = "fn add(a: Int, value: Int, carry: Int, half: Bool) -> Int => \
                  if half { a + value } else { a + value + carry };\n\
                  fn main() -> () {\n    val value = 1;\n    val carry = 2;\n    \
                  println(add(3, value, carry, true));\n    \
                  println(add(value, 4, carry, half: true));\n}\n";
    let dir = temp_files(
        "helps",
        &[("tsootr.toml", MANIFEST), ("src/main.tsr", source)],
    );
    let (code, _, err) = check_in(&dir, &[]);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("`value: 4, carry`"), "{err}");
    std::fs::write(dir.join("src/other.tsr"), "fn main() -> () {}\n").unwrap();
    let (code, _, err) = check_in(&dir, &[]);
    assert_eq!(code, 1, "{err}");
    assert!(
        err.contains("a second program needs a folder of its own"),
        "{err}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The lints say nothing about the code that a derive generates.
#[test]
fn lints_leave_out_derived_code() {
    let body = "{ val a = 1; mut b = 2; l: loop { break; } b }";
    let source = format!(
        "trait Noted {{ fn noted(self) -> Int; }}\n\
         derive Noted(ty: Type) -> Impl {{\n    \
         quote {{ impl Noted for {{ty}} {{ fn noted(self) -> Int {body} }} }}\n}}\n\
         @derive(Noted)\nstruct P {{ n: Int }}\n\
         fn main() -> () {{ println(P {{ n: 1 }}.noted()); }}\n"
    );
    assert_eq!(lints("", &source, false), [""; 0]);
    // Written by hand, the same code has three findings.
    let source = format!("fn noted() -> Int {body}\nfn main() -> () {{ println(noted()); }}\n");
    assert_eq!(lints("", &source, false).len(), 3);
}

/// A public function of a library names its errors. In a program, nobody
/// else calls it.
#[test]
fn a_library_names_its_errors() {
    let library = "@derive(Error, Debug) @{ msg: \"a\" } export struct A;\n\
         export fn any() -> () fails Error { fail A; }\n\
         export fn one() -> () fails A { fail A; }\n\
         fn inside() -> () fails Error { fail A; }\n\
         export(package) fn near() -> () fails Error { try inside(); }\n\
         export struct S;\n\
         struct T;\n\
         impl S { fn any(self) -> () fails Error { try near(); } }\n\
         impl T { fn any(self) -> () fails Error { try near(); } }\n\
         export trait Runs { fn run(self) -> () fails Error; }\n\
         impl Runs for S { fn run(self) -> () fails Error { try T.any(); } }\n";
    let found = [2, 8, 10].map(|l| format!("warning export-error-type {l}"));
    assert_eq!(lints("", library, false), found);
    let program = format!("{library}fn main() -> () {{}}\n");
    assert_eq!(lints("", &program, false), [""; 0]);
}

#[test]
fn lints_have_levels() {
    let source = "fn main() -> () { l: loop { break; } mut a = 1; println(a); }\n";
    let all = "unused-label = \"allow\"\nprefer-val = \"deny\"\n";
    assert_eq!(lints(all, source, false), ["error prefer-val 1"]);
    let wrong = "prefer-vall = \"deny\"\nfloat-money = \"warn\"\n";
    assert_eq!(
        lints(wrong, "fn main() -> () {}\n", false),
        ["error E1204 7", "error E0003 8"]
    );
    let only = "@only\ntest \"one\" {}\n";
    assert!(lints("", only, false).is_empty());
    assert_eq!(lints("", only, true), ["error committed-only 1"]);
    let allowed = "committed-only = \"allow\"\n";
    assert!(lints(allowed, only, true).is_empty());
}

#[test]
fn test_runs_the_package() {
    let manifest = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n";
    let source = "fn main() -> () {}\n\ntest \"good\" {}\n\ntest \"bad\" { assert(1 == 2); }\n";
    let dir = temp_files("test", &[("tsootr.toml", manifest)]);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/main.tsr"), source).unwrap();

    let (code, out, err) = tsootr_test(&dir, &[]);
    assert_eq!((code, err.as_str()), (1, ""), "{out}");
    assert!(out.starts_with("  ✓ good  "), "{out}");
    assert!(out.contains("\n── bad ── src/main.tsr:5\n"), "{out}");
    assert!(out.contains("\n1 passed, 1 failed ("), "{out}");
    let (code, out, _) = tsootr_test(&dir, &["good"]);
    assert_eq!(code, 0, "{out}");
    let (_, lir, _) = tsootr_in(&dir, &["dump", "lir"]);
    assert!(
        lir.contains("fn main(") && !lir.contains("test \""),
        "{lir}"
    );
    let (code, out, _) = tsootr_test(&dir, &["none of them"]);
    assert_eq!(
        (code, out.as_str()),
        (0, "no tests to run: no name contains `none of them`\n")
    );
    let (code, out, err) = tsootr_test(&dir, &["--json", "bad"]);
    assert_eq!((code, err.as_str()), (1, ""), "{out}");
    assert!(
        out.starts_with(r#"{"name":"bad","file":"src/main.tsr","line":5,"status":"failed""#),
        "{out}"
    );
    assert_eq!(out.lines().count(), 1);
    let (code, out, _) = tsootr_test(&dir, &["bad", "--contracts=some"]);
    assert_eq!((code, out.as_str()), (2, ""));
    let (code, _, err) = tsootr_test(&dir, &["--coverage"]);
    assert_eq!(code, 2);
    assert!(err.contains("doesn't support `--coverage` yet"), "{err}");

    let source = "@skip(\"why\")\ntest \"skipped\" { expect(false); }\n";
    std::fs::write(dir.join("src/main.tsr"), source).unwrap();
    let (code, out, _) = tsootr_test(&dir, &[]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("skipped: why"), "{out}");

    let source = "test \"text\" { expect_snapshot(\"a\"); }\n@only\ntest \"one\" {}\n";
    std::fs::write(dir.join("src/main.tsr"), source).unwrap();
    let (code, _, err) = tsootr_test(&dir, &[]);
    assert_eq!(
        (code, err.as_str()),
        (0, "only the tests with `@only` ran\n")
    );
    std::fs::write(dir.join("src/main.tsr"), source.replace("@only\n", "")).unwrap();
    let (code, _, err) = tsootr_test(&dir, &[]);
    assert_eq!((code, err.as_str()), (0, "stored 1 snapshot\n"));
    let stored = dir.join("src/__snapshots__/text.snap");
    assert_eq!(std::fs::read_to_string(&stored).unwrap(), "a\n");
    std::fs::write(&stored, "b\n").unwrap();
    assert_eq!(tsootr_test(&dir, &[]).0, 1);
    assert_eq!(tsootr_test(&dir, &["--update-snapshots"]).0, 0);
    assert_eq!(tsootr_test(&dir, &[]).0, 0);
    // From another directory of the package, the same file is found.
    let (code, _, err) = tsootr_test(&dir.join("src"), &[]);
    assert_eq!((code, err.as_str()), (0, ""));

    // The report of a property test gives the flags that repeat it.
    let source = "test \"small\" for (n: Int) in any { expect(n < 1000); }\n";
    std::fs::write(dir.join("src/main.tsr"), source).unwrap();
    let last = |args: &[&str]| {
        let (code, out, _) = tsootr_test(&dir, args);
        assert_eq!(code, 1, "{out}");
        let line = out.lines().find(|l| l.starts_with("  input ")).unwrap();
        line.to_string()
    };
    assert!(!last(&[]).contains("to repeat it"));
    assert!(last(&["--seed", "5"]).ends_with("; to repeat it, use --seed 5"));
    assert!(
        last(&["--cases", "300"])
            .ends_with(" of 300, made smaller in 45 steps; to repeat it, use --cases 300")
    );
    let random = last(&["--seed", "random", "--cases=300"]);
    let (_, flags) = random.split_once("use ").unwrap();
    let flags: Vec<&str> = flags.split(' ').collect();
    assert_eq!((flags[0], flags[2]), ("--seed", "--cases"), "{random}");
    assert_eq!(last(&flags), random);

    std::fs::write(dir.join("src/main.tsr"), "test \"x\" { 1 + true; }\n").unwrap();
    let (code, out, err) = tsootr_test(&dir, &[]);
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(err.contains("error[E"), "{err}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn test_docs_checks_pages() {
    let right = "```tsootr\nprintln(1 + 1);\n// Output: 2\n```\n";
    let wrong = "```tsootr\nprintln(1 + 1);\n// Output: 3\n```\n";
    let dir = temp_files("docs", &[("notes.txt", "")]);
    std::fs::create_dir_all(dir.join("docs")).unwrap();
    std::fs::write(dir.join("docs/right.md"), right).unwrap();

    let (code, out, err) = tsootr_test(&dir, &["--docs"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(
        out.starts_with("  ✓ docs/right.md  1 block\n\n1 block passed ("),
        "{out}"
    );
    std::fs::write(dir.join("docs/wrong.md"), wrong).unwrap();
    let (code, out, _) = tsootr_test(&dir, &["--docs"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("\n── docs/wrong.md:1\n"), "{out}");
    assert!(out.contains("\n  - 3\n  + 2\n"), "{out}");
    assert!(out.contains("\n1 block passed, 1 failed ("), "{out}");
    assert_eq!(tsootr_test(&dir, &["--docs", "docs/right.md"]).0, 0);
    assert_eq!(tsootr_test(&dir, &["docs/right.md", "--docs"]).0, 0);

    let (code, out, err) = tsootr_test(&dir, &["--docs", "--json", "docs/wrong.md"]);
    assert_eq!((code, err.as_str()), (1, ""), "{out}");
    assert!(
        out.starts_with(r#"{"file":"docs/wrong.md","line":1,"status":"failed","time_ms":"#),
        "{out}"
    );
    assert_eq!(out.lines().count(), 1);
    for path in ["nowhere", "notes.txt"] {
        let (code, out, err) = tsootr_test(&dir, &["--docs", path]);
        assert_eq!((code, out.as_str()), (2, ""));
        assert!(err.contains(path), "{err}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// One program about files does the same on the disk and on a `MemFs`.
#[test]
fn files_on_the_disk_and_in_memory() {
    let real = include_str!("files/fs.tsr");
    let mem = real
        .replace(
            "\nimport std/fs;",
            "\nimport std/fs;\nimport std/testing.{MemFs};",
        )
        .replace(
            "\n    try work();\n",
            "\n    using Fs = MemFs.new() { try work(); }\n",
        );
    assert_ne!(real, mem);
    let dir = temp_files("files", &[("real.tsr", real), ("mem.tsr", &mem)]);
    for name in ["real.tsr", "mem.tsr"] {
        let out = compiler::tsootr()
            .args(["run", name])
            .current_dir(&dir)
            .output()
            .unwrap();
        let err = String::from_utf8(out.stderr).unwrap();
        assert_eq!((out.status.code(), err.as_str()), (Some(0), ""), "{name}");
        let out = String::from_utf8(out.stdout).unwrap();
        assert_eq!(out, include_str!("files/fs.out"), "{name}");
        // The `MemFs` left the disk alone, and the other cleaned up.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "{name}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The property tests of `Path`, `std/math/stats`, `std/json` and `std/toml`.
#[test]
fn library_properties() {
    let files = [
        ("tsootr.toml", MANIFEST),
        ("src/main.tsr", "fn main() -> () {}\n"),
        ("src/path_test.tsr", include_str!("files/path.tsr")),
        ("src/stats_test.tsr", include_str!("files/stats.tsr")),
        ("src/json_test.tsr", include_str!("files/json.tsr")),
        ("src/term_test.tsr", include_str!("files/term.tsr")),
        ("src/toml_test.tsr", include_str!("files/toml.tsr")),
    ];
    let dir = temp_files("properties", &files);
    let (code, out, err) = tsootr_test(&dir, &[]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    // A test with a table has a line for each row.
    for text in files.iter().map(|f| f.1) {
        for name in text.split("\ntest \"").skip(1) {
            let name = name.split('"').next().unwrap();
            assert!(
                out.contains(&format!("✓ {name}")),
                "{name} didn't run: {out}"
            );
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// What a program is started with, and the end that `exit` makes.
#[test]
fn arguments_environment_and_exit() {
    let main = r#"import std/os.{exit};
import std/testing.{MapEnv};

struct Loud {}

impl Drop for Loud with Stdio {
    fn drop(mut self) -> () { println("dropped"); }
}

fn main(args: List<Str>) -> () fails Error {
    println("{args:?} {env.args() == args} {env.program()} {env.var("TSOOTR_NO=")}");
    println(fs.exists(env.cwd()));
    using Env = MapEnv.new(vars: ["HOME": "/h"], args: ["x"]) {
        println("{env.args()} {env.home()} {env.cwd()} {env.program()} {env.var("P")}");
    }
    val l = Loud {};
    defer println("deferred");
    if args.len() == 2 { exit(3); }
    discard(l);
}
"#;
    let manifest = "[package]\nname = \"tool\"\nversion = \"0.1.0\"\nedition = \"2026\"\n";
    let files = [("tsootr.toml", manifest), ("src/main.tsr", main)];
    let dir = temp_files("arguments", &files);
    let dir_text = dir.to_str().unwrap();
    let both = "true\n[x] some(/h) / app none\n";
    let (code, out, err) = tsootr(&["run", dir_text, "--", "a", "--b c"]);
    let first = "[\"a\", \"--b c\"] true tool none\n";
    assert_eq!((code, &*out, &*err), (3, &*format!("{first}{both}"), ""));
    let (code, out, _) = tsootr(&["run", dir_text]);
    let first = "[] true tool none\n";
    let last = "dropped\ndeferred\n";
    assert_eq!((code, out), (0, format!("{first}{both}{last}")));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Each `[[bin]]` is a program. The files next to a `main` outside `src/` are
/// a module too.
#[test]
fn several_binaries() {
    let bins = "\n[[bin]]\nname = \"server\"\nmain = \"src/main.tsr\"\n\
        \n[[bin]]\nname = \"tool\"\nmain = \"cmd/tool/main.tsr\"\n";
    let manifest = format!("{MANIFEST}{bins}");
    let files = [
        ("tsootr.toml", &*manifest),
        (
            "src/main.tsr",
            "import ~/db;\nfn main() -> () { println(\"server {db.name()}\"); }\n",
        ),
        ("src/db/db.tsr", "export fn name() -> Str => \"db\";\n"),
        (
            "cmd/tool/main.tsr",
            "import ~/db;\nfn main() -> () { println(\"tool {db.name()} {five()}\"); }\n",
        ),
        ("cmd/tool/five.tsr", "fn five() -> Int => 5;\n"),
        (
            "cmd/tool/five_test.tsr",
            "test \"five\" { expect_eq(five(), 5); }\n",
        ),
        ("cmd/other/no.tsr", "not a module\n"),
    ];
    let dir = temp_files("bins", &files);
    let (code, _, err) = tsootr_in(&dir, &["build"]);
    assert_eq!(code, 0, "{err}");
    for (name, says) in [("server", "server db\n"), ("tool", "tool db 5\n")] {
        let built = Command::new(dir.join("target/debug").join(name));
        let out = { built }.output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), says);
        let (code, out, _) = tsootr_in(&dir, &["run", "--bin", name]);
        assert_eq!((code, &*out), (0, says));
    }
    let (code, out, err) = tsootr_in(&dir, &["run"]);
    assert_eq!((code, &*out), (2, ""));
    let several = "error: the package has several binaries\n  \
                   help: choose one with `--bin`: `server`, `tool`\n";
    assert_eq!(err, several);
    let (code, _, err) = tsootr_in(&dir, &["build", "--bin=x"]);
    assert_eq!(
        (code, &*err),
        (
            2,
            "error: no binary `x`\n  help: there is `server`, `tool`\n"
        )
    );
    let (code, out, _) = tsootr_in(&dir, &["test"]);
    assert_eq!((code, out.contains("1 passed")), (0, true), "{out}");

    // Wrong binaries.
    let wrong = bins.replace("cmd/tool/main.tsr", "cmd/tool/five.tsr");
    let more = "\n[[bin]]\nname = \"server\"\nmain = \"src/main.tsr\"\n\
        \n[[bin]]\nname = \"a/b\"\nmain = \"src/main.tsr\"\n";
    std::fs::write(dir.join("tsootr.toml"), format!("{MANIFEST}{wrong}{more}")).unwrap();
    let (code, _, err) = tsootr_in(&dir, &["check"]);
    assert_eq!(code, 1);
    for says in [
        "`cmd/tool/five.tsr` declares no function `main`",
        "two binaries have the name `server`",
        "`a/b` can't be the name of a binary",
    ] {
        assert!(err.contains(&format!("error[E1204]: {says}\n")), "{err}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn build_writes_a_program() {
    let text = "struct P { a: Bool, b: Int }\n\
        variant E { A, B(Int32, P) }\n\
        fn get(e: E) -> Int { match e { .A => 0, .B(n, p) => Int(n) + p.b } }\n\
        fn main() -> () {\n    \
        if get(.B(2, P { a: true, b: 40 })) != 42 { panic(\"wrong\"); }\n    \
        val xs: [Int; 2] = [1, 2];\n    \
        panic(if xs[1] == 2 { \"right\" } else { \"wrong\" });\n}\n";
    let files = [("tsootr.toml", MANIFEST), ("src/main.tsr", text)];
    let dir = temp_files("build", &files);
    let (code, lir, err) = tsootr_in(&dir, &["dump", "lir"]);
    assert_eq!((code, &*err), (0, ""));
    // Without the functions of the standard library.
    let own = ["fn main(", "fn get("];
    let shown = lir
        .split("\n\n")
        .filter(|f| own.iter().any(|o| f.starts_with(o)));
    let shown = shown.collect::<Vec<_>>().join("\n\n") + "\n";
    // The number of a place depends on how many places the library has.
    let without_places: String = shown
        .split_inclusive('\n')
        .map(|l| match l.rsplit_once(" line ") {
            Some((call, n)) if n.trim_end().parse::<u32>().is_ok() => format!("{call} line _\n"),
            _ => l.to_owned(),
        })
        .collect();
    base::assert_snapshot!("dump_lir", without_places);
    // Twice: the second one replaces the first.
    for _ in 0..2 {
        let (code, out, err) = tsootr_in(&dir, &["build"]);
        assert_eq!((code, &*out), (0, ""), "{err}");
    }
    let done = Command::new(dir.join("target/debug/app")).output().unwrap();
    assert_eq!(done.status.code(), Some(101));
    let err = String::from_utf8_lossy(&done.stderr);
    assert_eq!(err, "panic: right\n  at src/main.tsr:7:5 in `main`\n");
    let (code, _, _) = tsootr_in(&dir, &["build", "--fast"]);
    assert_eq!(code, 2);
    let (code, _, err) = tsootr_in(&dir, &["build", "--emit=obj"]);
    assert_eq!(code, 0, "{err}");
    // For another linker: a file that can be moved, for x86-64.
    let object = std::fs::read(dir.join("target/debug/app.o")).unwrap();
    assert_eq!(object[..4], *b"\x7fELF");
    assert_eq!(object[16..20], [1, 0, 62, 0]);
    // Without the names and lines for a debugger, but with those of a backtrace.
    let size = || {
        std::fs::metadata(dir.join("target/debug/app"))
            .unwrap()
            .len()
    };
    let whole = size();
    let (code, _, err) = tsootr_in(&dir, &["build", "--strip"]);
    assert_eq!(code, 0, "{err}");
    assert!(size() < whole * 3 / 4, "{} of {whole}", size());
    let done = Command::new(dir.join("target/debug/app")).output().unwrap();
    let err = String::from_utf8_lossy(&done.stderr);
    assert_eq!(err, "panic: right\n  at src/main.tsr:7:5 in `main`\n");
    let (code, _, err) = tsootr_in(&dir, &["build", "--emit=asm"]);
    assert_eq!(code, 2);
    assert_eq!(err, "error: `--emit` is `exe` or `obj`, not `asm`\n");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_mode_leaves_out_invariants() {
    let source = "struct Even { n: Int, invariant n % 2 == 0 }\nimpl Even { fn odd(mut self) -> () { self.n = 3; } }\nfn main() -> () { mut e = Even { n: 5 }; e.odd(); println(e.n); }\n";
    let dir = temp_files("invariants", &[("a.tsr", source)]);
    for (mode, code, out) in [
        ("--contracts=all", 101, ""),
        ("--contracts=export", 0, "3\n"),
        ("--contracts=none", 0, "3\n"),
    ] {
        let (c, o, err) = tsootr_in(&dir, &["run", mode, "a.tsr"]);
        assert_eq!((c, o.as_str()), (code, out), "{mode}: {err}");
        let (c, _, err) = tsootr_in(&dir, &["build", mode, "a.tsr"]);
        assert_eq!(c, 0, "{mode}: {err}");
        let ran = Command::new(dir.join("target/debug/a")).output().unwrap();
        let found = String::from_utf8_lossy(&ran.stdout).into_owned();
        assert_eq!(
            (ran.status.code(), found.as_str()),
            (Some(code), out),
            "{mode}"
        );
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// What `--release` changes: the place of the program, its contracts, and the
/// warnings about unfinished code that it can reach.
#[test]
fn release_builds() {
    let text = "fn half(n: Int) -> Int requires n > 0 { n / 2 }\n\
        fn first<T>(xs: List<T>) -> Int { if xs.is_empty() { todo(\"no items\") } else { 1 } }\n\
        fn unused() -> Int { todo() }\n\
        fn main() -> () {\n    \
        println(half(-4));\n    \
        println(first([1]) + first([\"a\"]));\n    \
        val xs: List<Int> = [];\n    \
        println(first(xs));\n}\n";
    let files = [("tsootr.toml", MANIFEST), ("src/main.tsr", text)];
    let dir = temp_files("release", &files);
    let (code, out, err) = tsootr_in(&dir, &["build", "--release"]);
    assert_eq!((code, &*out), (0, ""), "{err}");
    let program = dir.join("target/release/app");
    let err = err.replace(&*dir.canonicalize().unwrap().to_string_lossy(), "");
    let err = err.replace(&*dir.to_string_lossy(), "");
    let done = Command::new(&program).output().unwrap();
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let code = done.status.code();
    let ended = format!("{}{}{code:?}\n", text(&done.stdout), text(&done.stderr));
    base::assert_snapshot!("release_build", format!("{err}\n{ended}"));
    assert!(!dir.join("target/debug").exists());
    // A build without the flag has the contracts, and says nothing.
    let (_, _, err) = tsootr_in(&dir, &["build"]);
    assert_eq!(err.lines().count(), 1, "{err}");
    let done = Command::new(dir.join("target/debug/app")).output().unwrap();
    assert!(text(&done.stderr).contains("contract violated"));
    // With the other flags.
    let file = |name: &str| std::fs::read(dir.join("target/release").join(name)).unwrap();
    let whole = file("app");
    assert_eq!(tsootr_in(&dir, &["build", "--release"]).0, 0);
    assert!(
        file("app") == whole,
        "the same source gives another program"
    );
    assert_eq!(tsootr_in(&dir, &["build", "--release", "--strip"]).0, 0);
    assert!(file("app").len() < whole.len());
    assert_eq!(tsootr_in(&dir, &["build", "--release", "--emit=obj"]).0, 0);
    assert_eq!(file("app.o")[..4], *b"\x7fELF");
    assert_eq!(tsootr_in(&dir, &["dump", "lir", "--release"]).0, 0);
    for contracts in ["--contracts=none", "--contracts=all"] {
        let (code, _, err) = tsootr_in(&dir, &["build", contracts, "--release"]);
        assert_eq!(code, 2);
        assert!(err.contains("a release build checks no contract"), "{err}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The errors of a standard library that is being changed are reported, also a
/// name that two files of a module declare.
#[test]
fn errors_of_the_standard_library() {
    fn copy(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap().map(Result::unwrap) {
            let to = to.join(e.file_name());
            match e.path().is_dir() {
                true => copy(&e.path(), &to),
                false => drop(std::fs::copy(e.path(), to).unwrap()),
            }
        }
    }
    let text = "fn main() -> () { println(1); }\n";
    let files = [("tsootr.toml", MANIFEST), ("src/main.tsr", text)];
    let dir = temp_files("std_errors", &files);
    let std = dir.join("std");
    copy(&base::folders::std(), &std);
    let build = || {
        let mut c = compiler::tsootr();
        c.arg("build").current_dir(&dir).env("TSOOTR_STD", &std);
        let out = c.output().unwrap();
        let err = String::from_utf8(out.stderr).unwrap();
        (out.status.code().unwrap(), err)
    };
    let (code, err) = build();
    assert_eq!(code, 0, "{err}");
    let file = std.join("runtime/angles.tsr");
    let right = std::fs::read_to_string(&file).unwrap();
    let wrong = "\nfn cut(x: Int) -> Int => \"a\";\n";
    std::fs::write(&file, right + wrong).unwrap();
    let (code, err) = build();
    assert_eq!(code, 1);
    assert!(err.contains("`cut` is declared twice"), "{err}");
    assert!(err.contains("E0201"), "{err}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// What `tsootr new` creates is formatted, runs and passes its test, and
/// nothing that exists is replaced.
#[test]
fn new_packages() {
    let dir = std::env::temp_dir().join(format!("tsootr-new-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let run = |at: &str, args: &[&str]| {
        let mut c = compiler::tsootr();
        let out = c.args(args).current_dir(dir.join(at)).output().unwrap();
        let text = String::from_utf8([out.stdout, out.stderr].concat()).unwrap();
        (out.status.code().unwrap(), text)
    };
    let (code, text) = run("", &["new", "scores"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("cd scores, and then tsootr run"), "{text}");
    assert_eq!(run("scores", &["run"]), (0, "Hello, world!\n".into()));
    assert_eq!(run("scores", &["fmt", "--check"]), (0, String::new()));

    assert_eq!(run("", &["new", "--lib", "github.com/acme/billing"]).0, 0);
    let (code, text) = run("billing", &["test"]);
    assert!(code == 0 && text.contains("1 passed"), "{text}");
    assert_eq!(run("billing", &["fmt", "--check"]), (0, String::new()));

    std::fs::write(dir.join("scores/src/main.tsr"), "mine").unwrap();
    let (code, text) = run("", &["new", "scores"]);
    assert_eq!((code, &*text), (1, "error: `scores` exists already\n"));
    let kept = std::fs::read_to_string(dir.join("scores/src/main.tsr")).unwrap();
    assert_eq!(kept, "mine");

    for (args, message) in [
        (&["new"][..], "needs one name"),
        (&["new", "a", "b"], "needs one name"),
        (&["new", "Scores"], "`Scores` isn't a valid package name"),
        (&["new", "../up"], "`../up` isn't a valid package name"),
        (&["new", "web", "--service"], "isn't built yet"),
        (&["new", "web", "--fast"], "unknown flag `--fast`"),
    ] {
        let (code, text) = run("", args);
        assert!(code == 2 && text.contains(message), "{text}");
    }
    assert!(!dir.join("web").exists());
    std::fs::remove_dir_all(&dir).unwrap();
}
