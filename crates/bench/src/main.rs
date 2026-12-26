//! `tsootr-bench`: measures the speed of each stage of the compiler.
//!
//! ```text
//! tsootr-bench gen [DIR] [--lines N]   write a generated package (default 100000 lines)
//! tsootr-bench run [DIR] [--json]      time every stage on DIR and on the documentation corpus
//! tsootr-bench build [DIR] [--seconds S] [--megabytes M]
//!                                     build DIR once, run it, and print the time and the memory;
//!                                     fail when it takes more than that
//! tsootr-bench io COMPILER... [--both] [--only files|GET]
//!                                     time requests and file calls of programs that these
//!                                     compilers build; over epoll and io_uring with --both
//! tsootr-bench db                      time the query engine on a synthetic graph
//! ```
//!
//! DIR defaults to `target/bench-tree` in the workspace. Each stage runs
//! several times and the fastest time is reported, which is the least
//! disturbed by other work on the machine. Later phases add their stages to
//! [`STAGES`]; the speed budgets of `docs/internals/specs/development-plan.md`
//! are checked against this output.

mod build;
mod dbbench;
mod io;
mod tree;

use base::source::SourceMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

/// The input every stage receives: all source files of the benchmark.
struct Input {
    sources: SourceMap,
    lines: usize,
}

/// A stage of the compiler, as measured here.
struct Stage {
    name: &'static str,
    /// Runs the stage and returns a number that depends on its work, so the
    /// optimiser can't remove it.
    run: fn(&Input) -> usize,
}

const STAGES: &[Stage] = &[
    Stage {
        name: "scan bytes",
        run: scan_bytes,
    },
    Stage {
        name: "lex",
        run: lex,
    },
    Stage {
        name: "lex + parse",
        run: parse,
    },
    Stage {
        name: "format",
        run: format,
    },
];

/// Formats every file; returns the length of the output.
fn format(input: &Input) -> usize {
    input
        .sources
        .files()
        .map(|(_, f)| fmt::format(&f.text).map_or(0, |o| o.len()))
        .sum()
}

/// Lexes and parses every file; returns the number of tree elements.
fn parse(input: &Input) -> usize {
    input
        .sources
        .files()
        .map(|(_, f)| syntax::parse(&f.text).elem_count())
        .sum()
}

/// Lexes every file; returns the number of tokens.
fn lex(input: &Input) -> usize {
    input
        .sources
        .files()
        .map(|(_, f)| syntax::lex(&f.text).len())
        .sum()
}

/// The floor every later stage is compared with: touching every byte once.
fn scan_bytes(input: &Input) -> usize {
    input
        .sources
        .files()
        .map(|(_, f)| f.text.bytes().filter(|&b| b == b'\n').count())
        .sum()
}

const RUNS: usize = 5;

/// The options that a number follows.
const VALUES: [&str; 4] = ["--lines", "--seconds", "--megabytes", "--only"];

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| args.iter().any(|a| a == name);
    let value = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
    };
    let positional: Vec<&String> = args
        .iter()
        .enumerate()
        .filter(|(i, a)| !a.starts_with("--") && (*i == 0 || !VALUES.contains(&&*args[i - 1])))
        .map(|(_, a)| a)
        .collect();
    let dir = positional
        .get(1)
        .map(PathBuf::from)
        .unwrap_or_else(default_dir);

    match positional.first().map(|s| s.as_str()) {
        Some("gen") => {
            let lines = match value("--lines").map(|v| v.parse::<usize>()) {
                None => 100_000,
                Some(Ok(n)) => n,
                Some(Err(_)) => return usage("--lines takes a number"),
            };
            match tree::generate(&dir, lines) {
                Ok(n) => {
                    println!("wrote {n} lines to {}", dir.display());
                    ExitCode::SUCCESS
                }
                Err(e) => fail(&format!("cannot write {}: {e}", dir.display())),
            }
        }
        Some("io") if positional.len() < 2 => usage("which compiler?"),
        Some("io") => match io::run(
            &default_dir().with_file_name("bench-io"),
            &positional[1..],
            flag("--both"),
            value("--only").map_or("", |s| s),
        ) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => fail(&e),
        },
        Some("run") => run(&dir, flag("--json")),
        Some("build") => {
            let limit = |name: &str| match value(name).map(|v| v.parse::<f64>()) {
                None => Ok(f64::INFINITY),
                Some(v) => v.map_err(|_| format!("{name} takes a number")),
            };
            let (seconds, megabytes) = match (limit("--seconds"), limit("--megabytes")) {
                (Ok(s), Ok(m)) => (s, m),
                (Err(e), _) | (_, Err(e)) => return usage(&e),
            };
            match build::once(&dir) {
                Ok(b) => {
                    println!("{b}");
                    match b.seconds > seconds || b.megabytes as f64 > megabytes {
                        true => fail("that is more than the limit"),
                        false => ExitCode::SUCCESS,
                    }
                }
                Err(e) => fail(&e),
            }
        }
        Some("db") => {
            dbbench::run();
            ExitCode::SUCCESS
        }
        _ => usage("expected `gen`, `run`, `build` or `db`"),
    }
}

fn run(dir: &Path, json: bool) -> ExitCode {
    if !dir.join("src").is_dir() {
        return fail(&format!(
            "{} has no package; run `tsootr-bench gen` first",
            dir.display()
        ));
    }
    let mut inputs = Vec::new();
    match load_tree(dir) {
        Ok(i) => inputs.push(("generated", i)),
        Err(e) => return fail(&format!("cannot read {}: {e}", dir.display())),
    }
    match load_corpus() {
        Ok(i) => inputs.push(("corpus", i)),
        Err(e) => return fail(&format!("cannot read the corpus: {e}")),
    }

    let mut rows = Vec::new();
    for (input_name, input) in &inputs {
        for stage in STAGES {
            let mut best = Duration::MAX;
            for _ in 0..RUNS {
                let start = Instant::now();
                std::hint::black_box((stage.run)(std::hint::black_box(input)));
                best = best.min(start.elapsed());
            }
            let per_sec = input.lines as f64 / best.as_secs_f64().max(1e-9);
            rows.push((*input_name, stage.name, input.lines, best, per_sec));
        }
    }

    // Reading the package from disk into the database and finding its
    // modules: file reading included, so the number depends on the disk cache.
    let lines = inputs[0].1.lines;
    let mut best = Duration::MAX;
    for _ in 0..RUNS {
        let start = Instant::now();
        let mut db = db::Db::new();
        let mut sources = SourceMap::new();
        if let Err(e) = resolve::loader::load(&mut db, &mut sources, dir, None, dir) {
            return fail(&format!("cannot load {}: {e}", dir.display()));
        }
        let tree = db.get::<resolve::Modules>(&resolve::Pkg::Local(0));
        std::hint::black_box(tree.modules.len());
        best = best.min(start.elapsed());
    }
    rows.push((
        "generated",
        "load + modules",
        lines,
        best,
        lines as f64 / best.as_secs_f64().max(1e-9),
    ));

    // Parsing every file and checking the items and imports of every module,
    // from a loaded database.
    let mut best = Duration::MAX;
    for _ in 0..RUNS {
        let mut db = db::Db::new();
        let mut sources = SourceMap::new();
        if let Err(e) = resolve::loader::load(&mut db, &mut sources, dir, None, dir) {
            return fail(&format!("cannot load {}: {e}", dir.display()));
        }
        let start = Instant::now();
        let diags = db.get::<resolve::PackageDiagnostics>(&0);
        std::hint::black_box(diags.len());
        best = best.min(start.elapsed());
    }
    rows.push((
        "generated",
        "parse + scopes",
        lines,
        best,
        lines as f64 / best.as_secs_f64().max(1e-9),
    ));

    // The signatures of every item and `impl` block, with the standard
    // library, after parsing and scopes.
    let std_dir = std_dir();
    let mut best = Duration::MAX;
    for _ in 0..RUNS {
        let mut db = db::Db::new();
        let mut sources = SourceMap::new();
        if let Err(e) = resolve::loader::load(&mut db, &mut sources, dir, Some(&std_dir), dir) {
            return fail(&format!("cannot load {}: {e}", dir.display()));
        }
        std::hint::black_box(db.get::<resolve::PackageDiagnostics>(&0).len());
        let start = Instant::now();
        let diags = db.get::<types::TypeDiagnostics>(&resolve::Pkg::Local(0));
        std::hint::black_box(diags.len());
        best = best.min(start.elapsed());
    }
    rows.push((
        "generated",
        "signatures",
        lines,
        best,
        lines as f64 / best.as_secs_f64().max(1e-9),
    ));

    // The bodies of every function, after signatures: the types of
    // expressions, local names and `match`.
    let mut best = Duration::MAX;
    for _ in 0..RUNS {
        let mut db = db::Db::new();
        let mut sources = SourceMap::new();
        if let Err(e) = resolve::loader::load(&mut db, &mut sources, dir, Some(&std_dir), dir) {
            return fail(&format!("cannot load {}: {e}", dir.display()));
        }
        std::hint::black_box(db.get::<resolve::PackageDiagnostics>(&0).len());
        std::hint::black_box(
            db.get::<types::TypeDiagnostics>(&resolve::Pkg::Local(0))
                .len(),
        );
        let start = Instant::now();
        let diags = db.get::<types::CheckDiagnostics>(&resolve::Pkg::Local(0));
        std::hint::black_box(diags.len());
        best = best.min(start.elapsed());
    }
    rows.push((
        "generated",
        "bodies",
        lines,
        best,
        lines as f64 / best.as_secs_f64().max(1e-9),
    ));

    // From checked bodies to SIR: first reading what the checker recorded,
    // then lowering with the query that keeps the raw SIR, then the
    // ownership pass, which lowers once more without keeping it.
    let (mut facts, mut lower, mut own) = (Duration::MAX, Duration::MAX, Duration::MAX);
    for _ in 0..RUNS {
        let mut db = db::Db::new();
        let mut sources = SourceMap::new();
        if let Err(e) = resolve::loader::load(&mut db, &mut sources, dir, Some(&std_dir), dir) {
            return fail(&format!("cannot load {}: {e}", dir.display()));
        }
        std::hint::black_box(db.get::<types::PackageCheck>(&0).len());
        let modules = db.get::<resolve::Modules>(&resolve::Pkg::Local(0));
        let files: Vec<_> = modules.modules.iter().flat_map(|m| &m.files).collect();
        let start = Instant::now();
        for f in &files {
            std::hint::black_box(db.get::<types::BodyFacts>(f).bodies.len());
        }
        facts = facts.min(start.elapsed());
        let start = Instant::now();
        for f in &files {
            std::hint::black_box(db.get::<sir::LowerFile>(f).0.len());
        }
        lower = lower.min(start.elapsed());
        let start = Instant::now();
        for f in &files {
            std::hint::black_box(db.get::<ownck::OwnFile>(f).diagnostics.len());
        }
        own = own.min(start.elapsed());
    }
    for (stage, best) in [("facts", facts), ("lower", lower), ("lower + ownck", own)] {
        let rate = lines as f64 / best.as_secs_f64().max(1e-9);
        rows.push(("generated", stage, lines, best, rate));
    }

    // `tsootr check` after reading the files, in one query: every stage above
    // from parsing on. The plan's targets are 300,000 lines/s for the type
    // checker and 150,000 with the ownership pass.
    for (stage, all) in [("check (types)", false), ("check (total)", true)] {
        let mut best = Duration::MAX;
        for _ in 0..RUNS {
            let mut db = db::Db::new();
            let mut sources = SourceMap::new();
            if let Err(e) = resolve::loader::load(&mut db, &mut sources, dir, Some(&std_dir), dir) {
                return fail(&format!("cannot load {}: {e}", dir.display()));
            }
            let start = Instant::now();
            let found = db.get::<types::PackageCheck>(&0);
            // The bodies with errors skip the ownership pass, so the times
            // would be too good.
            if found.iter().any(|d| d.is_error()) {
                return fail("the package has errors: write it again with `tsootr-bench gen`");
            }
            if all {
                let modules = db.get::<resolve::Modules>(&resolve::Pkg::Local(0));
                for f in modules.modules.iter().flat_map(|m| &m.files) {
                    std::hint::black_box(db.get::<ownck::OwnFile>(f).diagnostics.len());
                    std::hint::black_box(db.get::<comptime::RunsInFile>(f).len());
                }
            }
            best = best.min(start.elapsed());
        }
        let rate = lines as f64 / best.as_secs_f64().max(1e-9);
        rows.push(("generated", stage, lines, best, rate));
    }

    // From the checked package to its program, and `tsootr build` as a whole.
    match build::stages(dir) {
        Ok(all) => {
            for (stage, best) in all {
                let rate = lines as f64 / best.as_secs_f64().max(1e-9);
                rows.push(("generated", stage, lines, best, rate));
            }
        }
        Err(e) => return fail(&e),
    }

    // The interpreter, in instructions instead of lines: a loop, calls and
    // work on lists and maps.
    match interpret() {
        Ok((steps, best)) => {
            let rate = steps as f64 / best.as_secs_f64().max(1e-9);
            rows.push(("program", "interpret", steps, best, rate));
        }
        Err(e) => return fail(&e),
    }

    if json {
        let items: Vec<String> = rows
            .iter()
            .map(|(i, s, l, t, r)| {
                format!(
                    "{{\"input\":\"{i}\",\"stage\":\"{s}\",\"lines\":{l},\"micros\":{},\"lines_per_sec\":{:.0}}}",
                    t.as_micros(),
                    r
                )
            })
            .collect();
        println!("[{}]", items.join(","));
    } else {
        println!(
            "{:<10} {:<15} {:>9} {:>11} {:>14}",
            "input", "stage", "lines", "time", "lines/s"
        );
        for (i, s, l, t, r) in &rows {
            println!(
                "{i:<10} {s:<15} {l:>9} {:>9.2}ms {r:>14.0}",
                t.as_secs_f64() * 1e3
            );
        }
    }
    ExitCode::SUCCESS
}

const PROGRAM: &str = "
fn fib(n: Int) -> Int => if n < 2 { n } else { fib(n - 1) + fib(n - 2) };

fn main() -> () {
    mut sum = 0;
    for i in 0..300_000 { sum = (sum * 31 + i) % 1_000_003; }
    mut xs: List<Int> = [];
    for i in 0..20_000 { xs.push((i * 7919) % 10_007); }
    xs.sort();
    mut seen: Map<Int, Int> = [:];
    for x in xs { seen[x % 100] = x; }
    val evens = xs.iter().filter(fn(x) => x % 2 == 0).map(fn(x) => x + 1).sum();
    println(sum + fib(22) + evens + seen.len());
}
";

/// What the program writes isn't shown.
struct Nowhere;

impl comptime::Output for Nowhere {
    fn out(&mut self, _: &[u8]) -> std::io::Result<()> {
        Ok(())
    }

    fn err(&mut self, _: &[u8]) -> std::io::Result<()> {
        Ok(())
    }
}

/// Runs [`PROGRAM`]: the instructions it takes, and the best time.
fn interpret() -> Result<(usize, Duration), String> {
    let dir = std::env::temp_dir().join(format!("tsootr-bench-{}", std::process::id()));
    let path = dir.join("program.tsr");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(&path, PROGRAM).map_err(|e| e.to_string())?;
    let (mut db, mut sources) = (db::Db::new(), SourceMap::new());
    let std = std_dir();
    let from = resolve::loader::StdSource::Dir(&std);
    let loaded = resolve::loader::load_file(&mut db, &mut sources, &path, from, &dir);
    let _ = std::fs::remove_dir_all(&dir);
    loaded.map_err(|e| e.to_string())?;
    let main = comptime::find_main(&db, resolve::Pkg::Local(0)).ok_or("no `main`")?;
    let (mut steps, mut best) = (0, Duration::MAX);
    for _ in 0..RUNS {
        let mut out = Nowhere;
        let mut m = comptime::Machine::new(&db, Some(&sources), &mut out);
        let start = Instant::now();
        let end = m.main(&main);
        best = best.min(start.elapsed());
        steps = m.steps as usize;
        if !matches!(end, comptime::Ending::Value(_)) {
            return Err(format!("the program didn't end well: {end:?}"));
        }
    }
    Ok((steps, best))
}

fn load_tree(dir: &Path) -> std::io::Result<Input> {
    let mut files = Vec::new();
    collect_tsr(&dir.join("src"), &mut files)?;
    files.sort();
    let mut sources = SourceMap::new();
    let mut lines = 0;
    for f in files {
        let text = std::fs::read_to_string(&f)?;
        lines += text.lines().count();
        sources.add(f.strip_prefix(dir).unwrap().display().to_string(), text);
    }
    Ok(Input { sources, lines })
}

/// The compiled blocks of the documentation, one source file per block.
fn load_corpus() -> std::io::Result<Input> {
    let corpus = corpus::Corpus::load(&corpus::default_root())?;
    let mut sources = SourceMap::new();
    let mut lines = 0;
    for page in &corpus.pages {
        for b in page.blocks.iter().filter(|b| b.kind.is_compiled()) {
            lines += b.source.lines().count();
            sources.add(
                format!("{}:{}", page.path.display(), b.line),
                b.source.clone(),
            );
        }
    }
    Ok(Input { sources, lines })
}

fn collect_tsr(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_tsr(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "tsr") {
            out.push(path);
        }
    }
    Ok(())
}

/// The standard library's sources.
fn std_dir() -> PathBuf {
    base::folders::repo().join("std")
}

fn default_dir() -> PathBuf {
    base::folders::repo().join("target/bench-tree")
}

fn usage(problem: &str) -> ExitCode {
    eprintln!("error: {problem}");
    eprintln!("usage: tsootr-bench gen [DIR] [--lines N]");
    eprintln!("       tsootr-bench run [DIR] [--json]");
    eprintln!("       tsootr-bench build [DIR] [--seconds S] [--megabytes M]");
    eprintln!("       tsootr-bench io COMPILER... [--both] [--only files|GET]");
    eprintln!("       tsootr-bench db");
    ExitCode::from(2)
}

fn fail(message: &str) -> ExitCode {
    eprintln!("error: {message}");
    ExitCode::FAILURE
}
