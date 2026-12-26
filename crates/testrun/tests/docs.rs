//! `tsootr test --docs` on small pages, and on the documentation of Tsootr.
//!
//! The snapshot `documentation` lists the blocks that fail, with the first
//! line of the reason. Most of them need a part of the standard library that
//! doesn't exist yet: the list gets shorter as it grows.

use base::assert_snapshot;
use base::folders::repo;
use base::source::SourceMap;
use comptime::run::Contracts;
use comptime::{Ending, Fault, Machine, Output};
use corpus::Corpus;
use db::Db;
use resolve::{Modules, Pkg, loader};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use testrun::docs::{self, Checked, DocOptions};
use testrun::native::{self, End, Given, Native};
use testrun::{Options, Runner, Status, report};

fn check(root: &Path, corpus: &Corpus, native: bool) -> Vec<Checked> {
    let std = repo().join("std");
    let options = DocOptions {
        root,
        std: loader::StdSource::Dir(&std),
        contracts: Contracts::All,
        threads: 4,
        native,
    };
    docs::check(corpus, &options, &|_| {})
}

/// The report about a directory with these files, without times.
fn pages(files: &[(&str, &str)]) -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("tsootr-pages-{}-{n}", std::process::id()));
    for (path, text) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    let corpus = Corpus::load_paths(&dir, &[PathBuf::new()]).unwrap();
    let mut all = check(&dir, &corpus, false);
    std::fs::remove_dir_all(&dir).unwrap();
    all.iter_mut().for_each(|b| b.time = Duration::ZERO);
    let details: String = all.iter().map(report::block_details).collect();
    details + &report::docs_summary(&all, Duration::ZERO) + "\n"
}

/// The reason in one line.
fn first_line(b: &Checked) -> String {
    let first = b.failures.first().map_or("", String::as_str);
    let mut lines = first.lines().map(str::trim);
    let line = lines.next().unwrap_or_default();
    // A test that fails says why on the next lines.
    match line.starts_with("── ") {
        true => format!("a test: {}", lines.next().unwrap_or_default()),
        false => line.to_string(),
    }
}

/// The blocks of the documentation and the examples.
fn all_blocks() -> &'static [Checked] {
    static ALL: OnceLock<Vec<Checked>> = OnceLock::new();
    ALL.get_or_init(|| {
        let root = repo();
        check(&root, &Corpus::load(&root).unwrap(), true)
    })
}

#[test]
fn both_ways_are_compared() {
    let mut db = Db::new();
    let mut sources = SourceMap::new();
    comptime::install(&db);
    let dir = std::env::temp_dir().join(format!("tsootr-both-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("main.tsr");
    let text = "fn half(n: Int) -> Int => n / 2;\nfn main() -> () { if half(7) == 3 { panic(\"three\"); } }\n";
    std::fs::write(&file, text).unwrap();
    let std = repo().join("std");
    let std = loader::StdSource::Dir(&std);
    loader::load_file(&mut db, &mut sources, &file, std, &dir).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let main = comptime::find_main(&db, Pkg::Local(0)).unwrap();
    let run = |wrote: &str, code| {
        let wrote = wrote.to_string();
        let (given, end) = (Given::default(), End { wrote, code });
        native::compare(&db, &sources, Contracts::All, &main, given, &end)
    };
    let three = "panic: three\n  at main.tsr:2:37 in `main`\n";
    assert_eq!(run(three, 101), Native::Same);
    assert!(matches!(run(three, 0), Native::Differs(_)));
    assert!(matches!(
        run(&three.replace("three", "four"), 101),
        Native::Differs(_)
    ));
}

/// Every block that runs also runs as machine code, or uses something that
/// compiled code doesn't support yet. The snapshot `native` counts these
/// reasons: how many blocks have each, and how many have no other.
#[test]
fn machine_code() {
    let mut reasons: BTreeMap<&str, (u32, u32)> = BTreeMap::new();
    let (mut same, mut refused, mut wrong) = (Vec::new(), 0, Vec::new());
    for b in all_blocks() {
        let at = format!("{}, block {}", b.path, b.number);
        match &b.native {
            None => {}
            Some(Native::Same) => same.push(at),
            Some(Native::Differs(how)) => wrong.push(format!("{at}: {how}")),
            Some(Native::Refused(all)) => {
                refused += 1;
                for r in all {
                    let n = reasons.entry(r).or_default();
                    n.0 += 1;
                    n.1 += (all.len() == 1) as u32;
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let mut out = format!("{} the same, {refused} not supported\n\n", same.len());
    same.iter().for_each(|s| out.push_str(&format!("{s}\n")));
    out.push_str("\nblocks, alone, reason\n");
    let mut reasons: Vec<_> = reasons.into_iter().collect();
    reasons.sort_by_key(|(r, n)| (std::cmp::Reverse(*n), *r));
    for (r, (n, alone)) in reasons {
        out.push_str(&format!("{n:6} {alone:6}  {r}\n"));
    }
    assert_snapshot!("native", out);
}

#[test]
fn documentation() {
    let all = all_blocks();
    let count = |is: fn(&&Checked) -> bool| all.iter().filter(is).count();
    let mut out = format!(
        "{} passed, {} failed; {} ran, {} compared\n",
        count(|b| b.failures.is_empty()),
        count(|b| !b.failures.is_empty()),
        count(|b| b.ran),
        count(|b| b.compared),
    );
    for b in all.iter().filter(|b| !b.failures.is_empty()) {
        // Not the line, which changes with the text around the block.
        let block = match b.number {
            0 => String::new(),
            n => format!(", block {n}"),
        };
        out.push_str(&format!("\n{}{block}\n  {}", b.path, first_line(b)));
    }
    if let Some(dir) = std::env::var_os("RUN_ERRORS") {
        let text: String = all.iter().map(report::block_details).collect();
        std::fs::write(Path::new(&dir).join("documentation.txt"), text).unwrap();
    }
    assert_snapshot!("documentation", out + "\n");
}

#[test]
fn blocks() {
    let page = r##"
Blocks share what they declare, and a wrong output fails.

```tsootr
import std/sync.{Mutex};
struct Point { x: Int }
val p = Point { x: 1 };
println(p.x);
// Output: 1
```

```tsootr
val p = Point { x: 2 };
val m = Mutex.new(p.x);
println(m.lock(fn(mut x) => x.copy()));
println("two");
// Output:
// 2
// three
```

```tsootr
println("not shown");
```

```tsootr
val SCALE: Int = BASE * 2;
val BASE = 10;
fn scaled(n: Int) -> Int => n * SCALE;
println(scaled(2));
// Output: 40
```

```tsootr
val s: Str = 1;
```

```tsootr no_run
panic("compiled only");
```

```tsootr
panic("runs");
```

```tsootr
assert(false, "shown");
// Output:
// panic: assertion failed: shown
//   at docs/page.md:47:1 in `{statements}`
```

```tsootr
test "holds" { expect(scaled(1) == 20); }
test "doesn't" { expect_eq(scaled(1), 1); }
test "a snapshot" { expect_snapshot(1); }
```

```tsootr
# val hidden = 3;
println(hidden);
// Output: 3
```

```tsootr
fn main() -> () { println(scaled(1)); }
// Output: 20
```

```tsootr
fn main() -> () { println("another program"); }
// Output: another program
```

```tsootr compile_fail E0201
val s: Str = 1;
```

```tsootr compile_fail E0302
val s: Str = 1;
```

```tsootr compile_fail E0303
val fine = 1;
```

```tsootr compile_fail E9999
val s: Str = 1;
```

```tsootr fragment
val … = nothing;
```

```tsootr
val start = Time.now();
println(start == Time.from_unix(1767225600));
sleep(2h);
println("{Time.now() - start}");
println("{assumed()} {FIXED}");
// Output:
// true
// 2h
// 7 8
```

```tsootr wrong
```
"##;
    let fixture = "fn assumed() -> Int => 7;\nval FIXED: Int = 8;\n";
    let out = pages(&[("docs/page.md", page), ("docs/fixtures/page.tsr", fixture)]);
    assert_snapshot!("doc_blocks", out);
}

#[test]
fn clashes_and_fixtures() {
    let clash = "```tsootr\nstruct A {}\n```\n\n```tsootr\nstruct A { x: Int }\n```\n";
    let ok = "```tsootr\nval x = 1;\n```\n";
    let out = pages(&[
        ("clash.md", clash),
        ("bad-fixture.md", ok),
        ("fixtures/bad-fixture.tsr", "fn f() -> Int => \"a\";\n"),
        ("setup.md", ok),
        (
            "fixtures/setup.tsr",
            "fn setup() -> () fails Error { panic(\"from setup\"); }\n",
        ),
        ("empty.md", "Only text.\n"),
        // An import that the block doesn't use hides no other error.
        (
            "unused.md",
            "```tsootr\nimport std/json;\n```\n\n```tsootr compile_fail E1302\nval x = comptime [1][3];\n```\n",
        ),
        // Neither the statement nor the test is wrong itself.
        (
            "uses.md",
            "```tsootr\nimport std/nothing.{Thing};\n```\n\n```tsootr\nThing.new();\n```\n\n\
             ```tsootr\ntest \"t\" { assert(Thing.new().x == 1); }\n```\n",
        ),
    ]);
    assert_snapshot!("doc_clashes", out);
}

#[test]
fn doc_comments() {
    let lib = r#"
import ~/shapes.{area};

/// Twice the number.
///
/// ```tsootr
/// println(twice(area(2)));
/// // Output: 9
/// ```
pub fn twice(n: Int) -> Int => n * 2;
"#;
    let manifest = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n";
    let shapes = "/// ```tsootr\n/// println(area(3));\n/// // Output: 9\n/// ```\n\
                  pub fn area(n: Int) -> Int => n * n;\n";
    let alone = "/// ```tsootr\n/// println(one());\n/// // Output: 1\n/// ```\n\
                 fn one() -> Int => 1;\n\nfn main() -> () {}\n";
    let out = pages(&[
        ("app/tsootr.toml", manifest),
        ("app/src/main.tsr", lib),
        ("app/src/shapes/area.tsr", shapes),
        ("alone.tsr", alone),
    ]);
    assert_snapshot!("doc_comments", out);
}

#[test]
fn projects() {
    let manifest = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n";
    let source = "fn one() -> Int => 1;\n\nfn two() -> Int => 2;\n\n\
                  test \"adds\" { expect_eq(one() + two(), 4); }\n";
    let page = "<!-- project: app -->\n\n```tsootr file=src/main.tsr\nfn one() -> Int => 1;\n// …\n\
                fn two() -> Int => 2;\n```\n\n```tsootr file=src/main.tsr\nfn two() -> Int => 3;\n```\n\n\
                ```toml file=tsootr.toml\nname = \"app\"\n```\n";
    let good = "<!-- project: app -->\n\n```toml file=tsootr.toml\nname = \"app\"\n```\n";
    let out = pages(&[
        ("app/tsootr.toml", manifest),
        ("app/src/main.tsr", source),
        ("page.md", page),
        ("good.md", good),
        ("gone.md", "<!-- project: nowhere -->\n"),
    ]);
    assert_snapshot!("doc_projects", out);
}

/// Runs `main` and the tests of the examples that aren't projects.
#[test]
fn examples() {
    let corpus = Corpus::load(&repo()).unwrap();
    let in_project = |f: &Path| corpus.projects.iter().any(|p| f.starts_with(p));
    let files = corpus.sources.iter().filter(|f| f.starts_with("examples"));
    let files: Vec<&PathBuf> = files.filter(|f| !in_project(f)).collect();
    let mut lines = vec![String::new(); files.len()];
    let part = files.len().div_ceil(4);
    std::thread::scope(|s| {
        for (files, lines) in files.chunks(part).zip(lines.chunks_mut(part)) {
            s.spawn(move || {
                for (f, line) in files.iter().zip(lines) {
                    *line = format!("{}: {}\n", f.display(), example(f));
                }
            });
        }
    });
    assert_snapshot!("examples", lines.concat());
}

/// What a program writes, and what it can still read.
struct Wrote(String, Vec<u8>);

impl Output for Wrote {
    fn read(&mut self, max: usize) -> std::io::Result<Vec<u8>> {
        let rest = self.1.split_off(max.min(self.1.len()));
        Ok(std::mem::replace(&mut self.1, rest))
    }

    fn out(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.0.push_str(&String::from_utf8_lossy(data));
        Ok(())
    }

    fn err(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.0.push_str(&String::from_utf8_lossy(data));
        Ok(())
    }
}

/// The example projects that use only what the library has, with the
/// arguments of a run.
const PROGRAMS: &[(&str, &[&str])] = &[
    ("ledger", &[]),
    ("tasks", &[]),
    ("crawler", &[]),
    (
        "chip8",
        &["run", "programs/catch.hex", "--frames", "300", "--last"],
    ),
    ("logstat", &["summary"]),
    (
        "logstat",
        &["top", "--prefix=/a", "-n", "2", "--format", "json"],
    ),
];

/// The standard input of the programs: an access log, with a line that isn't
/// a request.
fn access_log() -> Vec<u8> {
    let line = |i: usize| {
        let path = ["/", "/api/links", "/api/users", "/about"][i % 7 % 4];
        let status = [200, 201, 302, 404, 500][i % 11 % 5];
        let ms = i % 13;
        format!(
            r#"{{"level":"info","msg":"request","path":"{path}","method":"GET","status":{status},"duration_ms":{ms}.5}}"#
        ) + "\n"
    };
    let requests: String = (0..60).map(line).collect();
    format!("starting\n{requests}").into_bytes()
}

/// Runs `main` and the tests of these projects.
#[test]
fn programs() {
    let std = repo().join("std");
    let mut out = String::new();
    for (name, shown) in PROGRAMS {
        let root = repo().join("examples/projects").join(name);
        // The compiled program runs in a folder of its own.
        let args = shown.iter().map(|a| match a.starts_with("programs/") {
            true => root.join(a).display().to_string(),
            false => a.to_string(),
        });
        let args: Vec<String> = args.collect();
        let args: &[&str] = &args.iter().map(|a| a.as_str()).collect::<Vec<_>>();
        let (mut db, mut sources) = (Db::new(), SourceMap::new());
        comptime::install(&db);
        let std = loader::StdSource::Dir(&std);
        loader::load_with(&mut db, &mut sources, &root, std, &root).unwrap();
        let found = db.get::<comptime::PackageCheck>(&0);
        let errors: String = found.iter().map(|d| d.render(&sources)).collect();
        assert_eq!(errors, "", "{name}");
        let main = comptime::find_main(&db, Pkg::Local(0)).unwrap();
        let mut wrote = Wrote(String::new(), access_log());
        let mut m = Machine::new(&db, Some(&sources), &mut wrote);
        m.real = !args.is_empty();
        m.started.args = args.iter().map(|a| a.to_string()).collect();
        let end = m.main(&main);
        let left = m.heap.len();
        assert!(
            matches!(end, Ending::Value(_)) && left == 0,
            "{name}: {end:?}, {left} left"
        );
        let input = access_log();
        let given = Given {
            args,
            input: &input,
            real: !args.is_empty(),
            example: false,
            gives_way: false,
            workers: false,
            any_order: false,
        };
        let end = End {
            wrote: wrote.0.clone(),
            code: 0,
        };
        let found = native::compare(&db, &sources, Contracts::All, &main, given, &end);
        assert_eq!(found, Native::Same, "{name} {args:?}");
        // With `ci`, a snapshot without a file is a failure.
        let options = Options {
            root: root.clone(),
            ci: true,
            ..Options::default()
        };
        let mut runner = Runner::new(&db, &sources, options);
        let tests = runner.tests(Pkg::Local(0));
        let all: Vec<_> = tests.iter().flat_map(|t| runner.run(t)).collect();
        let why: String = all
            .iter()
            .filter(|o| o.status != Status::Passed)
            .map(|o| report::details(o, &sources))
            .collect();
        assert_eq!(why, "", "{name}");
        out.push_str(&format!(
            "== {}: {} tests pass\n{}\n",
            [&[*name], *shown].concat().join(" "),
            all.len(),
            wrote.0
        ));
    }
    assert_snapshot!("programs", out);
}

fn example(file: &Path) -> String {
    let (mut db, mut sources) = (Db::new(), SourceMap::new());
    comptime::install(&db);
    let std = repo().join("std");
    let std = loader::StdSource::Dir(&std);
    let path = repo().join(file);
    loader::load_file(&mut db, &mut sources, &path, std, &repo()).unwrap();
    let found = db.get::<comptime::PackageCheck>(&0);
    let errors: Vec<_> = found.iter().filter(|d| d.is_error()).collect();
    if let Some(first) = errors.first() {
        return format!("{} errors, such as: {}", errors.len(), first.message);
    }
    let mut out = String::new();
    if let Some(main) = comptime::find_main(&db, Pkg::Local(0)) {
        let mut wrote = Wrote(String::new(), Vec::new());
        let mut m = Machine::new(&db, Some(&sources), &mut wrote);
        let end = m.main(&main);
        if let Ending::Fault(Fault::Unsupported(what, _)) = &end {
            return format!("doesn't run yet: {what}");
        }
        let (ended, left) = (matches!(end, Ending::Value(_)), m.heap.len());
        assert!(
            ended && left == 0,
            "{}: {end:?}, {left} left",
            file.display()
        );
        let text = std::fs::read_to_string(&path).unwrap();
        let expected = outputs(&text);
        let wrote: Vec<&str> = wrote.0.lines().map(str::trim_end).collect();
        assert!(
            expected.is_empty() || wrote == expected,
            "{}: {wrote:#?}",
            file.display()
        );
        out.push_str(if expected.is_empty() {
            "runs"
        } else {
            "writes what it shows"
        });
    }
    assert_eq!(db.get::<Modules>(&Pkg::Local(0)).modules.len(), 1);
    let mut runner = Runner::new(&db, &sources, Options::default());
    let tests = runner.tests(Pkg::Local(0));
    let all: Vec<_> = tests.iter().flat_map(|t| runner.run(t)).collect();
    if !all.is_empty() {
        let failed = all.iter().filter(|o| o.status == Status::Failed);
        let why: Vec<_> = failed.map(|o| report::details(o, &sources)).collect();
        out.push_str(&format!(
            "; tests: {} of {} pass",
            all.len() - why.len(),
            all.len()
        ));
        why.iter()
            .for_each(|w| out.push_str(&format!("\n{}", w.trim_end())));
    }
    out.trim_start_matches("; ").to_string()
}

/// The `// Output:` lines of a source file, in order.
fn outputs(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut inside = false;
    // A doc comment shows the output of its own example.
    let lines = text.lines().map(str::trim);
    for l in lines.filter(|l| !l.starts_with("///")) {
        if let Some((_, first)) = l.split_once("// Output:") {
            inside = first.trim().is_empty();
            if !inside {
                out.push(first.trim().to_string());
            }
        } else if inside && l == "//" {
            out.push(String::new());
        } else if inside && let Some(t) = l.strip_prefix("// ") {
            out.push(t.to_string());
        } else {
            inside = false;
        }
    }
    out
}
