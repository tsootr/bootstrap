//! Random programs for type checking, the ownership pass and what follows.
//!
//! The inputs are the programs of the documentation, of the rule tests and of
//! the back end, with a few small changes: a part replaced by another one of
//! the same kind, a statement removed or repeated, a `mut` added. Most of
//! them have an error, and many are accepted. For each one:
//!
//! - no stage panics or hangs, and every error points inside the text;
//! - what the checks accept, the later stages accept too: the interpreter
//!   finds no mistake of the compiler and no value is left alive;
//! - the compiled program ends like the interpreted one.
//!
//! A normal test run looks at a few hundred programs. Set `TSOOTR_FUZZ_SECS=3600`
//! for a long run, `TSOOTR_FUZZ_SEED` for other cases, and
//! `TSOOTR_FUZZ_FILE` to look at one file only. A failing case is written to
//! `target/fuzz/`.

use base::diag::Diagnostic;
use base::folders::{self, repo};
use base::source::SourceMap;
use comptime::ending::panic_text;
use comptime::run::Contracts;
use comptime::tasks::Clock;
use comptime::{Ending, Fault, Machine, Output};
use corpus::{Corpus, Kind, rules};
use db::Db;
use resolve::loader::{self, StdSource};
use resolve::{DocBlock, Modules, Pkg};
use sir::{FnRef, Stage};
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use syntax::{Node, SyntaxKind as K};
use testrun::native::{self, Given, Native};

/// The steps a program may take on the interpreter.
const BUDGET: u64 = 1_000_000;

/// How often a case changes its program. A change that is refused is undone,
/// so the others add up.
const STEPS: usize = 8;

/// A program that takes longer hangs.
const PATIENCE: Duration = Duration::from_secs(60);

/// After so many programs, a worker starts with a new database, because the
/// answers about the old ones are never removed.
const REUSED: u32 = 200;

/// A small deterministic random number generator (xorshift64*).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        ((self.next() >> 11) % n.max(1) as u64) as usize
    }

    fn pick<'a, T>(&mut self, all: &'a [T]) -> Option<&'a T> {
        all.get(self.below(all.len()))
    }
}

/// A program to change. A block has statements outside functions.
#[derive(Clone, Default)]
struct Seed {
    text: String,
    block: bool,
}

fn seeds() -> Vec<Seed> {
    let root = repo();
    let corpus = Corpus::load(&root).unwrap();
    let rules = rules::load(&root).unwrap();
    let pages = corpus.pages.iter().flat_map(|p| &p.blocks);
    let entries = rules.iter().flat_map(|r| &r.entries);
    let blocks = pages.chain(entries.flat_map(|e| &e.blocks));
    let wanted = |k: &Kind| matches!(k, Kind::Run | Kind::NoRun | Kind::CompileFail(_));
    let mut out: Vec<Seed> = blocks
        .filter(|b| wanted(&b.kind) && b.lang == "tsootr")
        .map(|b| Seed {
            text: b.source.clone(),
            block: !b.is_program(),
        })
        .collect();
    let programs = base::folders::repo().join("crates/link/tests/programs");
    let mut files: Vec<PathBuf> = std::fs::read_dir(programs)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    out.extend(files.iter().map(|f| Seed {
        text: std::fs::read_to_string(f).unwrap(),
        block: false,
    }));
    out
}

/// What can stand in the same places.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Class {
    Expr,
    Type,
    Pattern,
    Statement,
    /// Something in a list: an argument, a field, an arm, a parameter.
    Entry(u16),
    Item,
}

fn class(k: K) -> Option<Class> {
    Some(match k {
        K::LITERAL
        | K::STRING_EXPR
        | K::NAME_REF
        | K::PATH_EXPR
        | K::VARIANT_EXPR
        | K::PAREN_EXPR
        | K::TUPLE_EXPR
        | K::LIST_EXPR
        | K::MAP_EXPR
        | K::STRUCT_LIT
        | K::CLOSURE
        | K::IF_EXPR
        | K::MATCH_EXPR
        | K::LOOP_EXPR
        | K::FOR_EXPR
        | K::WHILE_EXPR
        | K::SCOPE_EXPR
        | K::SELECT_EXPR
        | K::USING_EXPR
        | K::SYSTEM_EXPR
        | K::COMPTIME_EXPR
        | K::TRY_EXPR
        | K::FAIL_EXPR
        | K::RETURN_EXPR
        | K::BREAK_EXPR
        | K::CONTINUE_EXPR
        | K::SPAWN_EXPR
        | K::CATCH_EXPR
        | K::BIN_EXPR
        | K::PREFIX_EXPR
        | K::RANGE_EXPR
        | K::IS_EXPR
        | K::FIELD_EXPR
        | K::OPT_FIELD_EXPR
        | K::CALL_EXPR
        | K::INDEX_EXPR
        | K::GENERIC_EXPR => Class::Expr,
        K::PATH_TYPE
        | K::TUPLE_TYPE
        | K::ARRAY_TYPE
        | K::FN_TYPE
        | K::TRAIT_SUM_TYPE
        | K::SELF_TYPE => Class::Type,
        K::OR_PAT
        | K::BIND_PAT
        | K::IDENT_PAT
        | K::WILDCARD_PAT
        | K::LITERAL_PAT
        | K::RANGE_PAT
        | K::VARIANT_PAT
        | K::STRUCT_PAT
        | K::TUPLE_PAT
        | K::LIST_PAT
        | K::NONE_PAT
        | K::MUT_PAT => Class::Pattern,
        K::LET_STMT | K::ASSIGN_STMT | K::EXPR_STMT | K::DEFER_STMT | K::GUARD_STMT => {
            Class::Statement
        }
        K::ARG
        | K::PARAM
        | K::FIELD
        | K::VARIANT
        | K::VARIANT_FIELD
        | K::GENERIC_PARAM
        | K::STRUCT_LIT_FIELD
        | K::FIELD_PAT
        | K::MATCH_ARM
        | K::MAP_ENTRY
        | K::CLOSURE_PARAM
        | K::CAPTURE
        | K::USING_BINDING
        | K::SELECT_ARM => Class::Entry(k as u16),
        K::FN_DECL
        | K::STRUCT_DECL
        | K::ENUM_DECL
        | K::TRAIT_DECL
        | K::IMPL_DECL
        | K::ATTRIBUTE
        | K::WITH_CLAUSE
        | K::FAILS_CLAUSE
        | K::RET_TYPE
        | K::WHERE_CLAUSE => Class::Item,
        _ => return None,
    })
}

/// Words that change what the code after them means.
const MARKS: &[&str] = &[
    "mut ",
    "&",
    "own ",
    "val ",
    "mut x = ",
    "try ",
    "defer ",
    "spawn ",
    "comptime ",
    "export ",
    "return ",
    "not ",
    "-",
    "break ",
    "fail ",
    "*",
    "dyn ",
];

/// Code around an expression, a statement or a type, `$` in each.
const EXPRS: &[&str] = &[
    "($)",
    "{ $ }",
    "some($)",
    "ok($)",
    "&$",
    "[$]",
    "[$, $]",
    "($, $)",
    "($, 1).0",
    "[$][0]",
    "fn() => $",
    "(fn() => $)()",
    "if true { $ } else { $ }",
    "match $ { x => x }",
    "match some($) { some(x) => x, none => panic(\"\") }",
    "loop { break $ }",
    "SinglePtr($)",
    "Shared($)",
    "$.clone()",
    "$.len()",
    "$.to_str()",
    "\"{$}\"",
    "\"{$:?}\"",
    "$ == $",
    "$ + $",
    "$ ?? $",
    "try $",
    "$ catch { _ => $ }",
    "drop($)",
    "comptime $",
    "$ is some(y)",
    "{ val v = $; v }",
    "{ mut v = $; v = $; v }",
    "scope s { s.spawn(fn() => $).join() }",
    "isolate(fn() => $)",
];
const STATEMENTS: &[&str] = &[
    "{ $ }",
    "$ $",
    "loop { $ break; }",
    "for _ in 0..2 { $ }",
    "if 1 < 2 { $ }",
    "if 1 < 2 { $ } else { $ }",
    "while true { $ break; }",
    "defer { $ };",
    "(fn() => { $ })();",
    "_ = isolate(fn() => { $ });",
    "scope { $ }",
    "scope { spawn { $ }; }",
];
const TYPES: &[&str] = &[
    "Option<$>",
    "List<$>",
    "SinglePtr<$>",
    "Shared<$>",
    "($, $)",
    "[$; 2]",
    "fn($) -> $",
    "Result<$, Str>",
    "Map<Str, $>",
    "&$",
    "dyn $",
    "own $",
];

/// Changes a random part of `text`.
fn mutate(text: &str, block: bool, other: &Seed, rng: &mut Rng) -> String {
    let parsed = match block {
        true => syntax::parse_doc_block(text),
        false => syntax::parse(text),
    };
    let all: Vec<(Node<'_>, Class)> = parsed
        .root()
        .all_nodes()
        .filter_map(|n| Some((n, class(n.kind())?)))
        .collect();
    let replace = |(lo, hi): (u32, u32), new: &str| {
        let (lo, hi) = (lo as usize, hi as usize);
        format!("{}{new}{}", &text[..lo], &text[hi..])
    };
    let Some(&(node, class_of)) = rng.pick(&all) else {
        return text.into();
    };
    let old = node.text();
    match rng.below(12) {
        // Another part of the same kind, mostly from the same program.
        0..=3 => {
            let theirs;
            let list: Vec<&str> = if rng.below(6) > 0 {
                let same = all.iter().filter(|n| n.1 == class_of);
                same.map(|n| n.0.text()).collect()
            } else {
                theirs = match other.block {
                    true => syntax::parse_doc_block(&other.text),
                    false => syntax::parse(&other.text),
                };
                let nodes = theirs.root().all_nodes();
                nodes
                    .filter(|n| class(n.kind()) == Some(class_of))
                    .map(|n| n.text())
                    .collect()
            };
            match rng.pick(&list) {
                Some(new) => replace(node.range(), new),
                None => text.into(),
            }
        }
        // Another name of the program.
        4 | 5 => {
            let tokens = parsed.root().tokens();
            let names: Vec<_> = tokens.filter(|t| t.kind() == K::IDENT).collect();
            match (rng.pick(&names), rng.pick(&names)) {
                (Some(a), Some(b)) => replace(a.range(), b.text()),
                _ => text.into(),
            }
        }
        // Without it, or twice.
        6 => {
            let few = all
                .iter()
                .filter(|n| !matches!(n.1, Class::Expr | Class::Type | Class::Pattern));
            let few: Vec<_> = few.collect();
            match rng.pick(&few) {
                Some((n, _)) => replace(n.range(), ""),
                None => replace(node.range(), ""),
            }
        }
        7 => {
            let few: Vec<_> = all.iter().filter(|n| n.1 == Class::Statement).collect();
            match rng.pick(&few) {
                Some((n, _)) => replace(n.range(), &format!("{0}\n{0}", n.text())),
                None => text.into(),
            }
        }
        // A mark more or less.
        8 => {
            let at = node.range().0;
            replace((at, at), rng.pick(MARKS).unwrap())
        }
        9 => {
            let words = [
                K::MUT_KW,
                K::AMP,
                K::OWN_KW,
                K::TRY_KW,
                K::EXPORT_KW,
                K::DEFER_KW,
            ];
            let tokens = parsed.root().tokens();
            let found: Vec<_> = tokens.filter(|t| words.contains(&t.kind())).collect();
            match rng.pick(&found) {
                Some(t) => replace(t.range(), ""),
                None => text.into(),
            }
        }
        // Code around it.
        _ => {
            let around = match class_of {
                Class::Expr => EXPRS,
                Class::Statement => STATEMENTS,
                Class::Type => TYPES,
                _ => return replace(node.range(), &format!("{old}, {old}")),
            };
            replace(node.range(), &rng.pick(around).unwrap().replace('$', old))
        }
    }
}

/// What a program wrote, up to a limit.
#[derive(Default)]
struct Wrote(String);

impl Output for Wrote {
    fn out(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.0.push_str(&String::from_utf8_lossy(data));
        Ok(())
    }

    fn err(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.out(data)
    }
}

/// How far a program came.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Reached {
    /// It has errors of syntax, names or types.
    Refused,
    /// Only the ownership pass, or a later check, refuses it.
    Typed,
    Accepted,
    /// What it writes is another text each time, or depends on the time.
    Ran,
    /// The compiled program did the same.
    Compared,
}

/// The database of a worker, with the standard library.
struct Store {
    db: Db,
    sources: SourceMap,
    used: u32,
    dir: PathBuf,
}

impl Drop for Store {
    fn drop(&mut self) {
        _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Store {
    fn new() -> Store {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("tsootr-fuzz-{}-{n}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::new();
        comptime::install(&db);
        Store {
            db,
            sources: SourceMap::new(),
            used: 0,
            dir,
        }
    }

    /// Looks at one program. An error says what the compiler did wrong.
    fn check(&mut self, text: &str, block: bool) -> Result<Reached, String> {
        let path = self.dir.join("main.tsr");
        std::fs::write(&path, text).unwrap();
        let std = folders::std();
        let std = match self.used {
            0 => StdSource::Dir(&std),
            _ => StdSource::Loaded,
        };
        self.used += 1;
        let (db, sources) = (&mut self.db, &mut self.sources);
        loader::load_file(db, sources, &path, std, &self.dir).unwrap();
        let file = db.get::<Modules>(&Pkg::Local(0)).modules[0].files[0];
        db.set::<DocBlock>(file, block);
        let (db, sources) = (&self.db, &self.sources);
        let found = db.get::<comptime::PackageCheck>(&0);
        for d in found.iter() {
            points_inside(d, sources)?;
        }
        if found.iter().any(Diagnostic::is_error) {
            let typed = db.get::<types::CheckDiagnostics>(&Pkg::Local(0));
            let named = db.get::<resolve::PackageDiagnostics>(&0);
            let early = typed.iter().chain(named.iter()).any(Diagnostic::is_error);
            return Ok(if early {
                Reached::Refused
            } else {
                Reached::Typed
            });
        }
        let owned = db.get::<ownck::OwnFile>(&file);
        for (id, body) in &owned.bodies {
            match body {
                Ok(f) if f.stage == Stage::Raw => {
                    return Err(format!("{id:?} has no error, and wasn't finished"));
                }
                Ok(f) => {
                    if let Some(e) = sir::verify(db, f).first() {
                        return Err(format!("wrong SIR of {id:?}: {e}"));
                    }
                }
                // Reported where the function is used.
                Err(_) => {}
            }
        }
        let start = match block {
            true => FnRef::At { file, node: 0 },
            false => match comptime::find_main(db, Pkg::Local(0)) {
                Some(main) => main,
                None => return Ok(Reached::Accepted),
            },
        };
        if !owned.bodies.iter().any(|b| b.0 == start) {
            return Ok(Reached::Accepted);
        }
        run(db, sources, &start)
    }
}

fn points_inside(d: &Diagnostic, sources: &SourceMap) -> Result<(), String> {
    if let Some(l) = &d.primary {
        let text = &sources.file(l.span.file).text;
        let (lo, hi) = (l.span.lo as usize, l.span.hi as usize);
        if lo > hi || !text.is_char_boundary(lo) || !text.is_char_boundary(hi) {
            return Err(format!("an error outside the text: {d:?}"));
        }
    }
    d.render(sources);
    Ok(())
}

/// Runs an accepted program both ways.
fn run(db: &Db, sources: &SourceMap, start: &FnRef) -> Result<Reached, String> {
    let Some(end) = interpret(db, sources, start)? else {
        return Ok(Reached::Accepted);
    };
    let given = Given {
        example: true,
        ..Given::default()
    };
    let compare =
        |given: Given<'_>| native::compare(db, sources, Contracts::All, start, given, &end);
    let first = compare(given);
    if let Native::Differs(how) = &first {
        // What comes next can take longer than the patience for a case.
        eprintln!("looks again: {how}");
    }
    match first {
        Native::Same => Ok(Reached::Compared),
        // The compiled examples have no `exit`, unlike real programs.
        Native::Refused(why) if why.iter().all(|w| w == "the capability `Process`") => {
            Ok(Reached::Ran)
        }
        Native::Refused(why) => Err(format!("it runs, but it can't be compiled: {why:?}")),
        // It writes something random, such as the id of a request.
        Native::Differs(_) if interpret(db, sources, start)?.as_ref() != Some(&end) => {
            Ok(Reached::Ran)
        }
        Native::Differs(how) if how.starts_with(native::STILL_RUNS) => {
            // With a clock that stands still, a loop that never waits lets no
            // other task run. What the program writes can depend on the time.
            match compare(Given {
                gives_way: true,
                ..given
            }) {
                Native::Differs(how) if how.starts_with(native::STILL_RUNS) => {
                    Err(format!("compiled: {how}"))
                }
                _ => Ok(Reached::Ran),
            }
        }
        Native::Differs(how) => {
            // Tasks that print at the same time do it in any order. The note
            // says so, because a mistake of the scheduler looks the same.
            if is_any_order(&compare, given) {
                println!("not always the same: {how}");
                return Ok(Reached::Ran);
            }
            Err(format!("compiled: {how}"))
        }
    }
}

/// Whether a program that wrote something else than expected only has no fixed
/// order: it is right at times, or it always writes the right lines, and their
/// order changes with several workers. A fixed wrong order is a mistake.
fn is_any_order(compare: &dyn Fn(Given<'_>) -> Native, given: Given<'_>) -> bool {
    if (0..REPEATS).any(|_| matches!(compare(given), Native::Same)) {
        return true;
    }
    let any = Given {
        any_order: true,
        ..given
    };
    // With one worker, a task that never waits runs alone to its end.
    let shared = Given {
        gives_way: true,
        workers: true,
        ..given
    };
    let first = compare(shared);
    (0..REPEATS).all(|_| matches!(compare(any), Native::Same))
        && (0..REPEATS).any(|_| compare(shared) != first)
}

/// How often a program runs again that wrote something else than expected.
const REPEATS: usize = 20;

/// How the program ends on the interpreter. `None` when it takes too long, is
/// too deep or needs the system.
fn interpret(db: &Db, sources: &SourceMap, start: &FnRef) -> Result<Option<native::End>, String> {
    let mut wrote = Wrote::default();
    let mut m = Machine::new(db, Some(sources), &mut wrote);
    m.budget = BUDGET;
    m.contracts = Contracts::All;
    m.clock = Clock::Virtual(1_767_225_600_000_000_000);
    m.start_with("Env", "example_env");
    m.start_with("Fs", "example_fs");
    m.start_with("Rand", "example_rand");
    let (code, last) = match m.main(start) {
        Ending::Value(_) => (0, String::new()),
        Ending::Error(text) => (1, text),
        Ending::Panic(p) => (101, panic_text(&m, &p)),
        Ending::Fault(Fault::Internal(e)) => return Err(format!("internal error: {e}")),
        // Only a program of its own gets what the system provides.
        Ending::Fault(Fault::Unsupported(e, _)) if !e.starts_with("the system's") => {
            return Err(format!("accepted, but it can't run: {e}"));
        }
        // Too long, too deep, or without an end.
        Ending::Fault(_) => return Ok(None),
    };
    m.take_given();
    if m.heap.len() > m.heap.left_behind {
        return Err(format!("{} values are still alive", m.heap.len()));
    }
    Ok(Some(native::End {
        wrote: wrote.0 + &last,
        code,
    }))
}

/// A failure without its numbers and names, to count each kind once.
fn kind_of(message: &str) -> String {
    let line = message.lines().next().unwrap_or_default();
    let line: String = line.chars().take(160).collect();
    line.split_whitespace()
        .map(|w| {
            if w.contains(|c: char| c.is_ascii_digit()) {
                "N"
            } else {
                w
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A kind of failure, with its shortest example.
struct Failure {
    kind: String,
    times: u64,
    message: String,
    example: Seed,
    path: PathBuf,
}

#[derive(Default)]
struct Found {
    reached: BTreeMap<Reached, u64>,
    failures: Vec<Failure>,
}

impl Found {
    /// The example is written at once: a later case can end the process.
    fn failed(&mut self, message: String, s: Seed) {
        let kind = kind_of(&message);
        let n = self.failures.len();
        if let Some(f) = self.failures.iter_mut().find(|f| f.kind == kind) {
            f.times += 1;
            if s.text.len() < f.example.text.len() {
                _ = std::fs::remove_file(&f.path);
                f.path = write(&f.name(), &s);
                (f.message, f.example) = (message, s);
            }
            return;
        }
        let mut f = Failure {
            kind,
            times: 1,
            message,
            example: s,
            path: PathBuf::new(),
        };
        f.path = write(&f.name(), &f.example);
        eprintln!("failure {}: {}\n  {}", n + 1, f.path.display(), f.message);
        self.failures.push(f);
    }
}

impl Failure {
    /// The name of its file, the same in every run.
    fn name(&self) -> String {
        let mark = db::fingerprint(&self.kind).0 as u32;
        format!("failure-{mark:08x}")
    }
}

thread_local! {
    /// Where the last panic of this thread was.
    static PANIC: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Looks at one program, on a thread with as much stack as the compiler has.
fn look(store: &mut Option<Store>, s: &Seed) -> Result<Reached, String> {
    let mut mine = match store.take() {
        Some(s) if s.used < REUSED => s,
        _ => Store::new(),
    };
    match catch_unwind(AssertUnwindSafe(|| mine.check(&s.text, s.block))) {
        Ok(r) => {
            *store = Some(mine);
            r
        }
        // What a panic has interrupted isn't used again.
        Err(_) => Err(PANIC.with(|p| p.borrow().clone())),
    }
}

fn target() -> PathBuf {
    let dir = base::folders::repo().join("target/fuzz");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A failing program on disk. The first line says how to read it.
fn write(name: &str, s: &Seed) -> PathBuf {
    let path = target().join(match s.block {
        true => format!("{name}.block.tsr"),
        false => format!("{name}.tsr"),
    });
    std::fs::write(&path, &s.text).unwrap();
    path
}

fn number(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.parse().ok()
}

fn catch_places() {
    std::panic::set_hook(Box::new(|info| {
        PANIC.with(|p| *p.borrow_mut() = format!("panic: {info}").replace('\n', " "));
    }));
}

fn on_a_thread<'s, T: Send + 's>(
    s: &'s std::thread::Scope<'s, '_>,
    f: impl FnOnce() -> T + Send + 's,
) -> std::thread::ScopedJoinHandle<'s, T> {
    let thread = std::thread::Builder::new().stack_size(8 << 20);
    thread.spawn_scoped(s, f).expect("a thread")
}

#[test]
fn random_programs() {
    catch_places();
    if let Ok(path) = std::env::var("TSOOTR_FUZZ_FILE") {
        let s = Seed {
            text: std::fs::read_to_string(&path).unwrap(),
            block: path.ends_with(".block.tsr"),
        };
        let r = std::thread::scope(|t| on_a_thread(t, || look(&mut None, &s)).join());
        _ = std::panic::take_hook();
        println!("{:?}", r.unwrap());
        return;
    }
    let secs = number("TSOOTR_FUZZ_SECS").unwrap_or(0);
    let start = number("TSOOTR_FUZZ_SEED").unwrap_or(1);
    let cases = if secs == 0 { 80 } else { u64::MAX };
    let deadline = Instant::now() + Duration::from_secs(secs);
    let seeds = seeds();
    let next = AtomicU64::new(0);
    let found = Mutex::new(Found::default());
    let threads = number("TSOOTR_FUZZ_THREADS").unwrap_or(4) as usize;
    // What each worker looks at, for a hang.
    let current: Vec<_> = (0..threads)
        .map(|_| Arc::new(Mutex::new((Instant::now(), Seed::default()))))
        .collect();
    let work = |worker: usize| {
        let mut store = None;
        loop {
            let n = next.fetch_add(1, Ordering::Relaxed);
            if n >= cases || secs > 0 && Instant::now() >= deadline {
                current[worker].lock().unwrap().1.text.clear();
                return;
            }
            // Each case has its own numbers, so that it doesn't depend on
            // which worker takes it.
            let mut rng = Rng((start << 40 | (n + 1)).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
            for _ in 0..4 {
                rng.next();
            }
            let mut s = rng.pick(&seeds).unwrap().clone();
            for _ in 0..STEPS {
                let mut new = s.clone();
                for _ in 0..1 + rng.below(3) / 2 {
                    let other = rng.pick(&seeds).unwrap();
                    new.text = mutate(&new.text, new.block, other, &mut rng);
                }
                if new.text.len() > 30_000 || new.text == s.text {
                    continue;
                }
                *current[worker].lock().unwrap() = (Instant::now(), new.clone());
                // An overflow of the stack ends the process: the file stays.
                let now = write(&format!("current-{worker}"), &new);
                let r = look(&mut store, &new);
                _ = std::fs::remove_file(now);
                let mut found = found.lock().unwrap();
                match r {
                    Ok(r) => {
                        *found.reached.entry(r).or_default() += 1;
                        // The next change goes on from it.
                        if r >= Reached::Accepted {
                            s = new;
                        }
                    }
                    Err(e) => {
                        found.failed(e, new);
                        break;
                    }
                }
            }
        }
    };
    std::thread::scope(|t| {
        let work = &work;
        let workers: Vec<_> = (0..threads)
            .map(|w| on_a_thread(t, move || work(w)))
            .collect();
        while workers.iter().any(|w| !w.is_finished()) {
            std::thread::sleep(Duration::from_millis(100));
            for c in &current {
                let c = c.lock().unwrap();
                if !c.1.text.is_empty() && c.0.elapsed() > PATIENCE {
                    eprintln!("a case hangs: {}", write("hang", &c.1).display());
                    std::process::exit(1);
                }
            }
        }
    });
    _ = std::panic::take_hook();
    let found = found.into_inner().unwrap();
    eprintln!("random programs: {:?}", found.reached);
    let mut text = String::new();
    for f in &found.failures {
        text += &format!(
            "{} times, {}:\n  {}\n",
            f.times,
            f.path.display(),
            f.message
        );
    }
    assert!(text.is_empty(), "\n{text}");
}

/// A changing order is no mistake; a wrong line or a fixed wrong order is.
#[test]
fn orders() {
    use std::cell::Cell;
    let other = |n: u32| Native::Differs(format!("order {n}"));
    let runs = Cell::new(0);
    let next = || {
        runs.set(runs.get() + 1);
        runs.get()
    };
    let found = |compare: &dyn Fn(Given<'_>) -> Native| is_any_order(compare, Given::default());
    // Right at times.
    assert!(found(&|_| match next() % 5 {
        0 => Native::Same,
        n => other(n),
    }));
    // The right lines, in another order each time.
    assert!(found(&|g| match (g.any_order, g.workers) {
        (true, _) => Native::Same,
        (_, true) => other(next()),
        _ => other(0),
    }));
    // Always the same wrong order.
    assert!(!found(&|g| match g.any_order {
        true => Native::Same,
        false => other(0),
    }));
    // A line is wrong.
    assert!(!found(&|_| other(next())));
}
