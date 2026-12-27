//! Finds the tests of a package, runs them and reports what happened
//! (`https://github.com/tsootr/reference/blob/main/testing.md`).
//!
//! - [`find`] lists the tests of a package, and a [`Runner`] runs them.
//! - [`docs`] checks the code blocks of documentation.
//! - [`report`]: the results as text and as JSON.

mod compiled;
pub mod docs;
pub mod native;
pub mod report;
mod snapshots;

use base::source::{FileId, SourceMap, Span};
use comptime::ending::fault_text;
use comptime::run::{Contracts, Fault};
use comptime::tasks::Clock;
use comptime::testing::{End, Failure, Input, Property, Row, Select};
use comptime::{Ending, Machine, Output};
use db::Db;
use resolve::{Modules, ParseFile, Pkg};
use sir::FnRef;
use snapshots::Snapshots;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use syntax::{Element, SyntaxKind as K};
use types::tests::{TestAttrs, each_test, test_attrs};

/// A test of a package.
#[derive(Clone, Debug)]
pub struct Test {
    /// With the groups around it: `cart / total`.
    pub name: String,
    pub file: FileId,
    pub node: u32,
    /// Its name in the source.
    pub at: Span,
    /// Whether each row of its table is a test.
    pub table: bool,
    pub attrs: TestAttrs,
    /// Whether it runs for generated inputs.
    pub property: bool,
    /// Whether it holds the capability `Clock`.
    real_clock: bool,
}

/// What to run, and how.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// A part of the names of the tests to run.
    pub filter: Option<String>,
    pub contracts: Contracts,
    /// `--sys-check` or `--no-sys-check`. Otherwise the package decides.
    pub sys_check: Option<bool>,
    /// Runs the tests that need the outside world, too.
    pub integration: bool,
    /// For how many inputs each property test runs.
    pub cases: Option<u32>,
    /// Chooses the inputs of the property tests.
    pub seed: i64,
    /// Stores the snapshots that changed.
    pub update_snapshots: bool,
    /// Whether the run is on a server that checks a change: a snapshot
    /// without a file and an `@only` are failures.
    pub ci: bool,
    /// What the paths of the source files are relative to.
    pub root: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Passed,
    Failed,
    /// It failed, and passed when it ran again.
    Flaky,
    /// It didn't run, for this reason.
    Skipped(String),
}

/// What happened to a test, or to a row of one.
#[derive(Clone, Debug)]
pub struct Outcome {
    /// With the row: `parse_port [input="8x"]`.
    pub name: String,
    pub at: Span,
    pub status: Status,
    pub time: Duration,
    pub failures: Vec<Failure>,
    /// The error, the panic or the fault that ended it.
    pub ended_by: Option<String>,
    /// The fault itself, if one ended it on the interpreter.
    pub fault: Option<Fault>,
    /// What it wrote to the standard streams.
    pub output: String,
    /// For a property test that failed: the smallest input.
    pub input: Option<Input>,
    /// For how many inputs a property test runs, and the seed it was given.
    pub cases: (u32, i64),
    /// Whether the number of inputs comes from `--cases`.
    pub cases_flag: bool,
}

/// The tests of a package, module by module in the order of the source.
pub fn find(db: &Db, pkg: Pkg) -> Vec<Test> {
    let mut out = Vec::new();
    for module in &db.get::<Modules>(&pkg).modules {
        for &file in module.files.iter().chain(&module.test_files) {
            out.extend(in_file(db, file));
        }
    }
    out
}

/// The tests of a file.
pub fn in_file(db: &Db, file: FileId) -> Vec<Test> {
    let parsed = db.get::<ParseFile>(&file);
    let checked = db.get::<types::CheckFile>(&file);
    let mut out = Vec::new();
    each_test(parsed.parse.root(), &mut |name, t| {
        // From the word `test`, after the attributes.
        let (lo, hi) = t.node.range();
        let word = t.node.children().find_map(|c| match c {
            Element::Token(t) if t.kind() == K::TEST_KW => Some(t.range().0),
            _ => None,
        });
        let lo = word.unwrap_or(lo);
        let with = t.node.child_nodes().find(|n| n.kind() == K::WITH_CLAUSE);
        let source = t.node.child_nodes().filter(|n| n.kind() != K::BLOCK);
        let property = source
            .into_iter()
            .any(|n| types::tests::is_property(db, &checked.facts, n));
        let held = with.into_iter().flat_map(|w| w.child_nodes());
        out.push(Test {
            name,
            file,
            node: t.node.id(),
            at: Span::new(file, lo, hi),
            table: t.table && !property,
            property,
            attrs: test_attrs(file, t.node, &mut Vec::new()),
            real_clock: held
                .into_iter()
                .any(|c| matches!(c.text().trim(), "Clock" | "Std")),
        });
    });
    out
}

/// Lowers the prelude now, so that its time isn't that of the first test.
pub fn prepare(db: &Db) {
    for module in &db.get::<Modules>(&Pkg::Std).modules {
        if module.path.starts_with("prelude") {
            for file in &module.files {
                db.get::<ownck::OwnFile>(file);
            }
        }
    }
}

/// Keeps what a test writes, for the report.
#[derive(Default)]
struct Kept(String);

impl Output for Kept {
    fn out(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.0.push_str(&String::from_utf8_lossy(data));
        Ok(())
    }

    fn err(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.0.push_str(&String::from_utf8_lossy(data));
        Ok(())
    }

    fn forget(&mut self) {
        self.0.clear();
    }
}

/// Whether the filter leaves the test out. A filter with a `[` can also
/// choose rows of a table.
fn left_out(test: &Test, filter: &str) -> bool {
    let rows = filter.split_once('[').is_some_and(|(head, _)| {
        let head = head.trim_end();
        test.table && test.name.ends_with(head)
    });
    !test.name.contains(filter) && !rows
}

/// The name of a row: that of the test, and the values of its variables.
fn row_name(test: &str, row: &str) -> String {
    match row {
        "" => test.to_string(),
        _ => format!("{test} [{row}]"),
    }
}

/// The lines of a backtrace, without the functions that the compiler makes
/// around the body of a test that runs for several values.
fn own_lines(trace: &str, test: &Test) -> Vec<String> {
    let around = match (test.property, test.table) {
        (true, _) => ".{closure 0}.{closure 0}",
        (_, true) => ".{closure 0}",
        _ => return trace.lines().map(str::to_string).collect(),
    };
    let mut out = Vec::new();
    for line in trace.lines() {
        let Some((at, inside)) = line.split_once(" in `test ") else {
            out.push(line.to_string());
            continue;
        };
        out.push(format!("{at} in `test {}", inside.replacen(around, "", 1)));
        if inside.ends_with(&format!("\"{around}`")) {
            break;
        }
    }
    out
}

/// Runs a test on the interpreter. A fault that ended it goes to `fault`.
fn interpret(m: &mut Machine<'_>, main: &FnRef, fault: &mut Option<Fault>) -> End {
    match m.main(main) {
        Ending::Value(_) => End::Done,
        Ending::Error(text) => End::Error(text),
        Ending::Panic(p) => End::Panic {
            trace: p.trace.iter().map(|l| m.line(l) + "\n").collect(),
            message: p.message,
        },
        Ending::Fault(f) => {
            *fault = Some(f.clone());
            End::Error(fault_text(m, f).0)
        }
    }
}

/// Runs the tests of a package.
#[derive(Debug)]
pub struct Runner<'a> {
    db: &'a Db,
    sources: &'a SourceMap,
    options: Options,
    snapshots: Snapshots,
    /// Whether a test has `@only`, so that the others don't run.
    pub only: bool,
}

impl<'a> Runner<'a> {
    pub fn new(db: &'a Db, sources: &'a SourceMap, options: Options) -> Runner<'a> {
        let mut snapshots = Snapshots::default();
        (snapshots.update, snapshots.ci) = (options.update_snapshots, options.ci);
        Runner {
            db,
            sources,
            options,
            snapshots,
            only: false,
        }
    }

    /// The tests of a package that this run is about, in the order in which
    /// they run.
    pub fn tests(&mut self, pkg: Pkg) -> Vec<Test> {
        let mut all = find(self.db, pkg);
        self.only = all.iter().any(|t| t.attrs.only);
        let filter = self.options.filter.as_deref().unwrap_or_default();
        all.retain(|t| t.attrs.only == self.only && !left_out(t, filter));
        all.sort_by_key(|t| t.attrs.slow);
        all
    }

    /// Leaves the files of snapshots alone: every `expect_snapshot` holds.
    pub fn no_files(&mut self) {
        self.snapshots.off = true;
    }

    /// How many snapshots the run has stored.
    pub fn stored(&self) -> usize {
        self.snapshots.written
    }

    /// Runs a test. It gives one outcome, or one for each row of a table,
    /// and none when the filter leaves every row out.
    pub fn run(&mut self, test: &Test) -> Vec<Outcome> {
        let why = match &test.attrs.skip {
            Some(reason) => Some(reason.as_str()),
            None if test.attrs.integration && !self.options.integration => {
                Some("runs with --integration")
            }
            None => None,
        };
        if let Some(why) = why {
            return vec![Outcome {
                name: test.name.clone(),
                at: test.at,
                status: Status::Skipped(why.into()),
                time: Duration::ZERO,
                failures: Vec::new(),
                ended_by: None,
                fault: None,
                output: String::new(),
                input: None,
                cases: (0, 0),
                cases_flag: false,
            }];
        }
        let filter = self.options.filter.clone().unwrap_or_default();
        let name = test.name.clone();
        let select = (!name.contains(&filter)).then(|| {
            let wanted = move |row: &str| row_name(&name, row).contains(&filter);
            Box::new(wanted) as Select
        });
        let mut out = self.once(test, select);
        for o in &mut out {
            for _ in 0..test.attrs.retries {
                if o.status != Status::Failed {
                    break;
                }
                let (name, wanted) = (test.name.clone(), o.name.clone());
                let select = test
                    .table
                    .then(|| Box::new(move |row: &str| row_name(&name, row) == wanted) as Select);
                let again = self.once(test, select);
                if !again.is_empty() && again.iter().all(|a| a.status == Status::Passed) {
                    o.status = Status::Flaky;
                }
            }
        }
        out
    }

    /// Runs a test, or the rows of it that `select` chooses, in a machine of
    /// its own.
    fn once(&mut self, test: &Test, select: Option<Select>) -> Vec<Outcome> {
        let mut kept = Kept::default();
        let mut m = Machine::new(self.db, Some(self.sources), &mut kept);
        m.contracts = self.options.contracts;
        m.sys_check = self
            .options
            .sys_check
            .unwrap_or_else(|| has_system(self.db, test.file));
        // What the others get is fake.
        m.real = test.attrs.integration;
        if test.real_clock {
            m.clock = Clock::Real(Instant::now());
        }
        m.testing.select = select;
        m.testing.timeout = test.attrs.timeout;
        if test.property {
            let cases = self.cases(test);
            m.testing.property = Some(Property::new(test.at, self.seed(test), cases));
        }
        let main = FnRef::At {
            file: test.file,
            node: test.node,
        };
        let always = self.options.sys_check == Some(true);
        let compiled = compiled::compile(self.db, self.sources, &m, &main, always);
        m.start_timeout();
        let start = Instant::now();
        let mut fault = None;
        let (end, wrote) = match compiled {
            Some(Ok(file)) => compiled::run(&mut m, &file),
            Some(Err(why)) => (End::Error(why), String::new()),
            None => (interpret(&mut m, &main, &mut fault), String::new()),
        };
        let mut testing = std::mem::take(&mut m.testing);
        testing.property = None;
        // What ended the machine belongs to the row that ran.
        let empty = testing.rows.is_empty() && testing.select.is_none();
        let reported = test.property && !testing.rows.is_empty();
        if !reported && (!test.table || end != End::Done || empty) {
            testing.row.get_or_insert((String::new(), start));
            testing.row_ends(end);
        }
        let rows = testing.rows.into_iter();
        let mut out: Vec<Outcome> = rows.map(|r| self.outcome(test, r)).collect();
        if let Some(last) = out.last_mut() {
            last.output = kept.0 + &wrote;
            last.fault = fault;
            if test.property {
                last.time = start.elapsed();
            }
        }
        out
    }

    /// For how many inputs a property test runs.
    fn cases(&self, test: &Test) -> u32 {
        self.options.cases.or(test.attrs.cases).unwrap_or(100)
    }

    /// The seed of the inputs of a property test, which depends on its name.
    fn seed(&self, test: &Test) -> i64 {
        // FNV-1a.
        let hash = test.name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        });
        let seed = (self.options.seed as u64).wrapping_mul(0x2545_f491_4f6c_dd1d);
        hash.wrapping_add(seed) as i64
    }

    fn outcome(&mut self, test: &Test, row: Row) -> Outcome {
        let ended_by = match row.end {
            End::Done => None,
            End::Error(text) => Some(text.trim_end().to_string()),
            End::Panic { message, trace } => {
                let trace = own_lines(&trace, test).into_iter();
                let trace = trace.map(|l| format!("\n  {l}"));
                Some(format!("panic: {message}{}", trace.collect::<String>()))
            }
        };
        let name = row_name(&test.name, &row.name);
        let source = self.options.root.join(&*self.sources.file(test.file).path);
        let dir = source.parent().unwrap_or(Path::new(""));
        let mut nth = 0;
        let mut failures = row.failures;
        failures.retain_mut(|f| {
            let Some(text) = f.snapshot.take() else {
                return true;
            };
            nth += 1;
            let text = report::string(&text).unwrap_or(text);
            let differs = self.snapshots.check(dir, &name, nth, &text);
            differs.map(|about| f.about = about).is_some()
        });
        let failed = ended_by.is_some() || !failures.is_empty();
        Outcome {
            name,
            at: test.at,
            status: match failed {
                true => Status::Failed,
                false => Status::Passed,
            },
            time: row.time,
            failures,
            ended_by,
            fault: None,
            output: String::new(),
            input: row.input,
            cases: (self.cases(test), self.options.seed),
            cases_flag: self.options.cases.is_some(),
        }
    }
}

/// Whether the package of the file may contain system code.
fn has_system(db: &Db, file: FileId) -> bool {
    match db.get::<resolve::FileOwners>(&()).get(file).map(|o| o.pkg) {
        Some(Pkg::Local(n)) => db.get::<resolve::PackageManifest>(&n).manifest.system_code,
        _ => false,
    }
}
