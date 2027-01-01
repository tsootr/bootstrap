//! `tsootr test --docs`: compiles and runs the code blocks of documentation
//! (`docs/internals/specs/doc-tests.md`).
//!
//! A page becomes a package. Each block is a file of its module, with empty
//! lines before it, so that a line has the same number as on the page. The
//! blocks that need a module of their own (complete programs and
//! `compile_fail` blocks) get a package each, with the rest of the page.

use crate::native::{self, End, Given, Native};
use crate::{Options, Runner, Status, in_file, report};
use base::diag::{DiagId, Diagnostic};
use base::source::{FileId, SourceMap};
use comptime::ending::{fault_text, panic_text};
use comptime::run::Contracts;
use comptime::tasks::Clock;
use comptime::{Ending, Fault, Machine, Output};
use corpus::{Block, Corpus, Kind, Origin, Page, without_clashes};
use db::Db;
use resolve::loader::{self, StdSource};
use resolve::{DocBlock, Modules, PackageDiagnostics, Pkg};
use sir::FnRef;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use syntax::{Element, Node, SyntaxKind as K};
use types::CheckDiagnostics;

/// The package of a page.
const MANIFEST: &str = "[package]\nname = \"myapp\"\nversion = \"0.1.0\"\nedition = \"2026\"\n";

/// 2026-01-01T00:00:00Z, in nanoseconds since 1970.
pub(crate) const START: i128 = 1_767_225_600_000_000_000;

/// The steps that a block may take.
const BUDGET: u64 = 200_000_000;

/// What to check, and how.
#[derive(Clone, Debug)]
pub struct DocOptions<'a> {
    /// What the paths are relative to.
    pub root: &'a Path,
    pub std: StdSource<'a>,
    pub contracts: Contracts,
    /// How many pages are checked at the same time.
    pub threads: usize,
    /// Whether the blocks that run also run as machine code.
    pub native: bool,
}

/// What happened to a block, or to the project of a page.
#[derive(Clone, Debug)]
pub struct Checked {
    pub path: String,
    /// The line of the block.
    pub line: u32,
    /// The number of the block among those of its page that are checked; 0
    /// for a project, a fixture and what belongs to no block.
    pub number: usize,
    /// Whether it ran, and whether what it wrote was compared.
    pub ran: bool,
    pub compared: bool,
    /// How it runs as machine code, if that was asked for.
    pub native: Option<Native>,
    pub time: Duration,
    /// Why it fails: each reason can have several lines.
    pub failures: Vec<String>,
}

/// Checks the pages of `corpus` and gives what happened to each block, in
/// the order of the pages. `done` is called for each page that is done.
pub fn check(
    corpus: &Corpus,
    options: &DocOptions,
    done: &(dyn Fn(&[Checked]) + Sync),
) -> Vec<Checked> {
    let next = AtomicUsize::new(0);
    let all = Mutex::new((0, BTreeMap::new()));
    let work = || {
        let stores = Stores::default();
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some(page) = corpus.pages.get(i) else {
                break;
            };
            let found = Checker::new(corpus, page, options, &stores).page();
            // The pages are shown in their order.
            let mut all = all.lock().unwrap();
            all.1.insert(i, found);
            while let Some(found) = all.1.get(&all.0) {
                done(found);
                all.0 += 1;
            }
        }
    };
    std::thread::scope(|s| {
        for _ in 0..options.threads.max(1) {
            // As much room as the main thread has.
            let thread = std::thread::Builder::new().stack_size(8 << 20);
            thread.spawn_scoped(s, work).expect("a thread");
        }
    });
    let all = all.into_inner().unwrap().1;
    all.into_values().flatten().collect()
}

/// A file of a package made from a page.
#[derive(Clone)]
struct PageFile {
    /// Below `src/`.
    name: String,
    text: String,
    /// Whether it has statements, as a block does.
    block: bool,
    /// The file that errors name.
    shown: String,
}

/// A package on disk, removed at the end.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Scratch {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        Scratch(std::env::temp_dir().join(format!("tsootr-docs-{}-{n}", std::process::id())))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What a worker has loaded before. The next package replaces the last one
/// and leaves the standard library, which isn't checked again. Two packages
/// that are needed at the same time get a database each.
#[derive(Default)]
struct Stores(RefCell<Vec<Store>>);

struct Store {
    db: Db,
    sources: SourceMap,
    /// How many packages it has had. Their answers are never removed.
    used: u32,
}

/// After so many packages, a worker starts with a new database.
const REUSED: u32 = 64;

/// A page's package, loaded.
struct Loaded<'a> {
    db: Db,
    sources: SourceMap,
    used: u32,
    stores: &'a Stores,
    /// The files, by their names.
    files: BTreeMap<String, FileId>,
    /// Those of blocks.
    blocks: BTreeSet<FileId>,
    /// The errors of the whole package.
    errors: Vec<Diagnostic>,
}

impl Drop for Loaded<'_> {
    fn drop(&mut self) {
        // What a panic has interrupted isn't used again.
        if self.used < REUSED && !std::thread::panicking() {
            self.stores.0.borrow_mut().push(Store {
                db: std::mem::take(&mut self.db),
                sources: std::mem::take(&mut self.sources),
                used: self.used,
            });
        }
    }
}

impl Loaded<'_> {
    /// The errors in the files of the block `name`.
    fn errors_in(&self, name: &str) -> Vec<&Diagnostic> {
        let of_block = |n: &str| is_part(n, name);
        let files: Vec<FileId> = self
            .files
            .iter()
            .filter(|f| of_block(f.0))
            .map(|f| *f.1)
            .collect();
        // The first line has the imports of other blocks.
        let here = |d: &&Diagnostic| {
            let at = d.primary.as_ref().map(|l| l.span);
            at.is_some_and(|at| {
                let added = self.blocks.contains(&at.file) && self.sources.start(at).line == 1;
                files.contains(&at.file) && !added
            })
        };
        self.errors.iter().filter(here).collect()
    }

    /// Why the block `name` can't run although it has no errors itself: with
    /// the error of an import that it needs, or else the first of the page.
    fn why_not(&self, name: &str) -> String {
        let own = |d: &&Diagnostic| {
            let at = d.primary.as_ref().map(|l| l.span.file);
            self.files
                .iter()
                .any(|f| Some(*f.1) == at && is_part(f.0, name))
        };
        let first = self.errors.iter().find(own).or(self.errors.first());
        let first = first.map_or(String::new(), |d| {
            let text = d.render(&self.sources);
            format!("\n  {}", text.lines().next().unwrap_or_default())
        });
        format!("error: it uses code of this page that has errors{first}")
    }
}

/// The end of the name of a file with the `val`s of a block that are items.
const VALS: &str = ".vals.tsr";

/// Whether the file `name` has code of the block, or of the file, `of`.
fn is_part(name: &str, of: &str) -> bool {
    name == of || name.strip_suffix(VALS) == Some(of)
}

struct Checker<'a> {
    corpus: &'a Corpus,
    page: &'a Page,
    options: &'a DocOptions<'a>,
    stores: &'a Stores,
    manifest: String,
    /// The directory of the page's module, below `src/`.
    module: String,
    imports: Imports,
}

impl<'a> Checker<'a> {
    fn new(
        corpus: &'a Corpus,
        page: &'a Page,
        options: &'a DocOptions<'a>,
        stores: &'a Stores,
    ) -> Checker<'a> {
        Checker {
            corpus,
            stores,
            page,
            options,
            manifest: MANIFEST.into(),
            module: String::new(),
            imports: Imports::default(),
        }
    }

    fn shown(&self) -> String {
        self.page.path.display().to_string()
    }

    /// What happened to each block of the page that is checked.
    fn page(mut self) -> Vec<Checked> {
        let mut problems = self.corpus.page_problems(self.page);
        let mut out = Vec::new();
        let checks = |b: &&Block| !matches!(b.kind, Kind::Other | Kind::Fragment);
        for (i, b) in self.page.blocks.iter().filter(checks).enumerate() {
            let here = problems.extract_if(.., |p| p.line == b.line);
            out.push(Checked {
                path: self.shown(),
                line: b.line,
                number: i + 1,
                ran: false,
                compared: false,
                native: None,
                time: Duration::ZERO,
                failures: here.map(|p| p.message).collect(),
            });
        }
        let has_code = |b: &Block| b.kind.is_compiled() && b.lang == "tsootr";
        let blocks: Vec<&Block> = self.page.blocks.iter().filter(checks).collect();
        let mut shared = Vec::new();
        if blocks.iter().any(|b| has_code(b)) {
            match self.files() {
                Err(e) => out[0].failures.push(e),
                Ok(base) => {
                    let mut base = with_item_vals(base);
                    self.imports = Imports::of(&base, &self.module, self.options.std);
                    for f in &mut base {
                        if f.block || f.name.ends_with(VALS) {
                            self.imports.add_to(f);
                        }
                    }
                    shared = self.blocks(&base, &blocks, &mut out);
                }
            }
        }
        // What belongs to no block that is checked.
        let mut rest: Vec<(u32, Vec<String>)> = Vec::new();
        rest.extend(problems.into_iter().map(|p| (p.line, vec![p.message])));
        let start = Instant::now();
        let project = self.page.project.as_ref();
        if let Some(project) = project.filter(|_| rest.iter().all(|r| r.0 != 1)) {
            rest.push((1, self.project(project)));
        }
        out.extend(rest.into_iter().map(|(line, failures)| Checked {
            path: self.shown(),
            line,
            number: 0,
            ran: false,
            compared: false,
            native: None,
            time: start.elapsed(),
            failures,
        }));
        out.sort_by_key(|b| b.line);
        out.extend(shared);
        out
    }

    /// The files that the blocks of the page share.
    fn files(&mut self) -> Result<Vec<PageFile>, String> {
        let read = |p: &Path| {
            let text = std::fs::read_to_string(self.corpus.root.join(p));
            text.map_err(|e| format!("cannot read `{}`: {e}", p.display()))
        };
        let plain = |name: String, text: String, shown: String| PageFile {
            name,
            text,
            block: false,
            shown,
        };
        // A module needs a file.
        let mut out = vec![plain("page.tsr".into(), String::new(), self.shown())];
        if self.page.origin == Origin::DocComment {
            // The page is the item: the module that declares it.
            let path = self.corpus.root.join(&self.page.path);
            let root = loader::find_package_root(&path);
            let own = root.filter(|r| path.starts_with(r.join("src")));
            let Some(root) = own else {
                out.push(plain(
                    "fixture.tsr".into(),
                    read(&self.page.path)?,
                    self.shown(),
                ));
                return Ok(self.with_blocks(out));
            };
            let src = root.join("src");
            let below = |p: &Path| {
                p.strip_prefix(&src)
                    .unwrap_or(p)
                    .to_string_lossy()
                    .replace('\\', "/")
            };
            let dir = path.parent().map(below).unwrap_or_default();
            self.module = if dir.is_empty() { dir } else { dir + "/" };
            self.manifest = read(&root.join("tsootr.toml"))?;
            let of_package = Corpus::load_paths(&src, &[PathBuf::new()]);
            let of_package = of_package.map_err(|e| e.to_string())?;
            out.clear();
            for f in of_package.sources {
                let full = src.join(&f);
                let shown = full.strip_prefix(&self.corpus.root).unwrap_or(&full);
                out.push(plain(
                    below(&full),
                    read(&full)?,
                    shown.display().to_string(),
                ));
            }
        } else if let Some(f) = &self.page.fixture {
            out.push(plain(
                "fixture.tsr".into(),
                read(f)?,
                f.display().to_string(),
            ));
        }
        Ok(self.with_blocks(out))
    }

    fn with_blocks(&self, mut out: Vec<PageFile>) -> Vec<PageFile> {
        for b in &self.page.blocks {
            let shared = matches!(b.kind, Kind::Run | Kind::NoRun) && b.lang == "tsootr";
            if shared && !b.is_program() {
                out.push(self.file_of(b));
            }
        }
        out
    }

    fn name_of(&self, b: &Block) -> String {
        format!("{}block_{}.tsr", self.module, b.line)
    }

    fn file_of(&self, b: &Block) -> PageFile {
        PageFile {
            name: self.name_of(b),
            text: "\n".repeat(b.line as usize) + &b.source,
            block: true,
            shown: self.shown(),
        }
    }

    fn load(&self, files: &[PageFile]) -> Result<Loaded<'a>, String> {
        let scratch = Scratch::new();
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(scratch.0.join("src"))?;
            std::fs::write(scratch.0.join("tsootr.toml"), &self.manifest)?;
            for f in files {
                let path = scratch.0.join("src").join(&f.name);
                std::fs::create_dir_all(path.parent().unwrap_or(&scratch.0))?;
                std::fs::write(path, &f.text)?;
            }
            Ok(())
        };
        write().map_err(|e| format!("cannot write `{}`: {e}", scratch.0.display()))?;
        let before = self.stores.0.borrow_mut().pop();
        let (mut db, mut sources, used) = match before {
            Some(s) => (s.db, s.sources, s.used),
            None => {
                let db = Db::new();
                comptime::install(&db);
                (db, SourceMap::new(), 0)
            }
        };
        let std = match used {
            0 => self.options.std,
            _ => StdSource::Loaded,
        };
        loader::load_with(&mut db, &mut sources, &scratch.0, std, &scratch.0)
            .map_err(|e| e.to_string())?;
        let mut ids = BTreeMap::new();
        for m in &db.get::<Modules>(&Pkg::Local(0)).modules {
            for &f in m.files.iter().chain(&m.test_files) {
                let path = sources.file(f).path.replace('\\', "/");
                let name = path.strip_prefix("src/").unwrap_or(&path);
                ids.insert(name.to_string(), f);
            }
        }
        let mut blocks = BTreeSet::new();
        for f in files {
            if let Some(&id) = ids.get(&f.name) {
                sources.rename(id, &*f.shown);
                if f.block || f.name.ends_with(VALS) {
                    blocks.insert(id);
                }
                if f.block {
                    db.set::<DocBlock>(id, true);
                }
            }
        }
        let mut errors: Vec<Diagnostic> = db.get::<PackageDiagnostics>(&0).to_vec();
        errors.extend(db.get::<CheckDiagnostics>(&Pkg::Local(0)).iter().cloned());
        for f in ids.values() {
            // Nothing lowers a file with syntax errors: parts of its tree are
            // missing.
            let parsed = db.get::<resolve::ParseFile>(f);
            if parsed.parse.errors.is_empty() {
                errors.extend(db.get::<ownck::OwnFile>(f).diagnostics.iter().cloned());
            }
        }
        for d in db.get::<comptime::PackageCheck>(&0).iter() {
            if !errors.contains(d) {
                errors.push(d.clone());
            }
        }
        // A page may import more than its examples use.
        errors.retain(|d| d.is_error() && code(d) != "E1208");
        if errors.is_empty() {
            errors = comptime::running_errors(&db, 0);
            errors.retain(Diagnostic::is_error);
        }
        Ok(Loaded {
            db,
            sources,
            used: used + 1,
            stores: self.stores,
            files: ids,
            blocks,
            errors,
        })
    }

    /// Checks the blocks one by one. Gives the files with errors among those
    /// that the blocks share, such as the fixture.
    fn blocks(&self, base: &[PageFile], blocks: &[&Block], out: &mut [Checked]) -> Vec<Checked> {
        let shared = match self.load(base) {
            Ok(l) => l,
            Err(e) => {
                out[0].failures.push(e);
                return Vec::new();
            }
        };
        let mut wrong_files = Vec::new();
        // What the page adds to itself has to be right, too.
        for f in base.iter().filter(|f| !f.block && !f.name.ends_with(VALS)) {
            let wrong = shared.errors_in(&f.name);
            let first = wrong.first().and_then(|d| d.primary.as_ref());
            if let Some(first) = first {
                wrong_files.push(Checked {
                    path: f.shown.clone(),
                    line: shared.sources.start(first.span).line,
                    number: 0,
                    ran: false,
                    compared: false,
                    native: None,
                    time: Duration::ZERO,
                    failures: wrong.iter().map(|d| d.render(&shared.sources)).collect(),
                });
            }
        }
        for (b, o) in blocks.iter().zip(out) {
            if b.lang != "tsootr" || !b.kind.is_compiled() || !o.failures.is_empty() {
                continue;
            }
            let start = Instant::now();
            let alone;
            let page = if b.is_program() || matches!(b.kind, Kind::CompileFail(_)) {
                match self.alone(base, b) {
                    Ok(l) => {
                        alone = l;
                        &alone
                    }
                    Err(e) => {
                        o.failures.push(e);
                        continue;
                    }
                }
            } else {
                &shared
            };
            self.block(page, b, o);
            o.time = start.elapsed();
        }
        wrong_files
    }

    /// The package of a block that is a module of its own: with the items of
    /// the page, except for those that it declares itself.
    fn alone(&self, base: &[PageFile], b: &Block) -> Result<Loaded<'a>, String> {
        let names: Vec<corpus::PageFile> = base
            .iter()
            .map(|f| (f.name.clone(), f.text.clone(), f.block))
            .collect();
        let kept = without_clashes(&names, &b.source);
        let kept: BTreeSet<&str> = kept.iter().map(|f| f.0.as_str()).collect();
        let mut files: Vec<PageFile> = base.to_vec();
        files.retain(|f| kept.contains(f.name.as_str()));
        let elsewhere = b.source.lines().find_map(|l| l.strip_prefix("import ~/"));
        if matches!(b.kind, Kind::CompileFail(_))
            && let Some(module) = elsewhere.and_then(|r| r.split(['.', ';', ' ']).next())
            && self.module.is_empty()
        {
            // The page is the module that the block imports.
            for f in &mut files {
                f.name = format!("{module}/{}", f.name);
            }
        }
        for mut own in with_item_vals(vec![self.file_of(b)]) {
            self.imports.add_to(&mut own);
            files.push(own);
        }
        self.load(&files)
    }

    fn block(&self, page: &Loaded<'_>, b: &Block, out: &mut Checked) {
        let name = self.name_of(b);
        let errors = page.errors_in(&name);
        if let Kind::CompileFail(codes) = &b.kind {
            let found: BTreeSet<&str> = errors.iter().map(|d| code(d)).collect();
            if !codes.iter().any(|c| found.contains(c.as_str())) {
                let found: Vec<&str> = found.into_iter().collect();
                let found = match found.is_empty() {
                    true => "it compiles".to_string(),
                    false => format!("it fails with {}", found.join(", ")),
                };
                out.failures
                    .push(format!("expected {}, but {found}", codes.join(" or ")));
            }
            return;
        }
        out.failures
            .extend(errors.iter().map(|d| d.render(&page.sources)));
        let file = page.files.get(&name).copied();
        let (Kind::Run, [], Some(file)) = (&b.kind, &out.failures[..], file) else {
            return;
        };
        self.run_block(page, b, file, out);
        self.run_tests(page, b, file, out);
    }

    /// Runs the statements of a block, or its `main`.
    fn run_block(&self, page: &Loaded<'_>, b: &Block, file: FileId, out: &mut Checked) {
        let db = &page.db;
        let start = match b.is_program() {
            true => comptime::find_main(db, Pkg::Local(0)),
            false => {
                let at = FnRef::At { file, node: 0 };
                let bodies = &db.get::<ownck::OwnFile>(&file).bodies;
                bodies.iter().any(|b| b.0 == at).then_some(at)
            }
        };
        // It may have declarations only.
        let Some(start) = start else { return };
        let mut wrote = Wrote::default();
        let mut m = Machine::new(db, Some(&page.sources), &mut wrote);
        m.budget = BUDGET;
        m.contracts = self.options.contracts;
        m.clock = Clock::Virtual(START);
        m.start_with("Env", "example_env");
        m.start_with("Fs", "example_fs");
        m.start_with("Rand", "example_rand");
        let setup = self.page.fixture.is_some().then(|| setup(db)).flatten();
        let mut end = match &setup {
            Some(f) => m.main(f),
            None => Ending::Value(Default::default()),
        };
        if matches!(end, Ending::Value(_)) {
            end = m.main(&start);
        }
        out.ran = true;
        // How a compiled program ends.
        let mut native = (0, String::new());
        let last = match end {
            Ending::Value(_) => String::new(),
            Ending::Error(text) => {
                native = (1, text.clone());
                text
            }
            Ending::Panic(p) => {
                let text = panic_text(&m, &p);
                native = (101, text.clone());
                text
            }
            Ending::Fault(f) if of_the_page(&f, !page.errors.is_empty()) => {
                out.failures.push(page.why_not(&self.name_of(b)));
                return;
            }
            Ending::Fault(f) => {
                out.failures
                    .push(fault_text(&m, f).0.trim_end().to_string());
                return;
            }
        };
        m.take_given();
        // Some values stay on purpose: what still keeps a borrowed
        // implementation after a panic may use it.
        if m.heap.len() > m.heap.left_behind {
            let n = m.heap.len() - m.heap.left_behind;
            out.failures.push(format!(
                "{n} values are still alive: a mistake in the compiler"
            ));
        }
        if self.options.native {
            let (code, last) = native;
            let wrote = wrote.0.clone() + &last;
            let contracts = self.options.contracts;
            out.native = Some(match setup {
                Some(_) => Native::Refused(["the `setup` of a page".into()].into()),
                None => {
                    let given = Given {
                        example: true,
                        ..Given::default()
                    };
                    let end = End { wrote, code };
                    native::compare(db, &page.sources, contracts, &start, given, &end)
                }
            });
        }
        // A program that ends with an error can show it.
        let expected = b.output.as_deref();
        let all = wrote.0 + &last;
        let shown: Vec<&str> = all.lines().map(str::trim_end).collect();
        match expected {
            Some(lines) => {
                out.compared = true;
                if shown != *lines {
                    let expected = lines.join("\n");
                    let text = report::compared(&expected, &shown.join("\n"));
                    out.failures
                        .push(format!("the output isn't the one shown\n{text}"));
                }
            }
            None if !last.is_empty() => out.failures.push(last.trim_end().to_string()),
            None if !all.is_empty() => {
                let text = shown.join("\n  ");
                let msg = "it prints, but has no `// Output:`:";
                out.failures.push(format!("{msg}\n  {text}"));
            }
            None => {}
        }
    }

    /// Runs the tests that a block declares.
    fn run_tests(&self, page: &Loaded<'_>, b: &Block, file: FileId, out: &mut Checked) {
        let tests = in_file(&page.db, file);
        if tests.is_empty() {
            return;
        }
        let options = Options {
            contracts: self.options.contracts,
            ..Options::default()
        };
        let mut runner = Runner::new(&page.db, &page.sources, options);
        runner.no_files();
        for t in tests {
            for o in runner.run(&t) {
                out.ran |= !matches!(o.status, Status::Skipped(_));
                let has_errors = !page.errors.is_empty();
                if o.fault.as_ref().is_some_and(|f| of_the_page(f, has_errors)) {
                    out.failures.push(page.why_not(&self.name_of(b)));
                    return;
                }
                if o.status == Status::Failed {
                    let text = report::details(&o, &page.sources);
                    out.failures.push(text.trim_end().to_string());
                }
            }
        }
    }

    /// Runs the tests of the project that the page is about.
    fn project(&self, project: &Path) -> Vec<String> {
        let root = self.corpus.root.join(project);
        let (mut db, mut sources) = (Db::new(), SourceMap::new());
        comptime::install(&db);
        let std = self.options.std;
        if let Err(e) = loader::load_with(&mut db, &mut sources, &root, std, &self.corpus.root) {
            return vec![format!("cannot read `{}`: {e}", project.display())];
        }
        let found = db.get::<comptime::PackageCheck>(&0);
        let errors = found.iter().filter(|d| d.is_error());
        let errors: Vec<String> = errors.map(|d| d.render(&sources)).collect();
        if !errors.is_empty() {
            return errors;
        }
        let options = Options {
            contracts: self.options.contracts,
            root: self.corpus.root.clone(),
            ci: true,
            ..Options::default()
        };
        let mut runner = Runner::new(&db, &sources, options);
        let mut out = Vec::new();
        for t in runner.tests(Pkg::Local(0)) {
            let failed = runner.run(&t).into_iter();
            let failed = failed.filter(|o| o.status == Status::Failed);
            out.extend(failed.map(|o| report::details(&o, &sources).trim_end().to_string()));
        }
        out
    }
}

/// Whether a block can't run because of an error elsewhere on its page.
fn of_the_page(f: &Fault, has_errors: bool) -> bool {
    match f {
        Fault::Internal(e) => e.ends_with("has ownership errors"),
        Fault::Unsupported(what, _) => has_errors && what.ends_with("isn't known"),
        Fault::Constant | Fault::Comptime(None) => has_errors,
        _ => false,
    }
}

/// What a block writes.
#[derive(Default)]
struct Wrote(String);

impl Output for Wrote {
    fn out(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.0.push_str(&String::from_utf8_lossy(data));
        Ok(())
    }

    fn err(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.0.push_str(&String::from_utf8_lossy(data));
        Ok(())
    }
}

fn code(d: &Diagnostic) -> &'static str {
    match d.id {
        Some(DiagId::Code(c)) => c.as_str(),
        _ => "",
    }
}

/// The function `setup` of the fixture.
fn setup(db: &Db) -> Option<FnRef> {
    let items = db.get::<resolve::ModuleItems>(&(Pkg::Local(0), 0));
    let item = items.items.iter().find(|i| &*i.decl.name == "setup")?;
    Some(FnRef::Item(types::ItemRef {
        pkg: Pkg::Local(0),
        module: 0,
        name: item.decl.name.clone(),
    }))
}

/// The imports of a page. Each one is visible in all of its blocks.
#[derive(Default)]
struct Imports {
    /// The name that each one declares, and the import of only that name.
    all: BTreeMap<String, String>,
    /// The names that the page declares.
    declared: BTreeSet<String>,
    /// The names in `all` of traits, whose methods a block can call without
    /// their name.
    traits: BTreeSet<String>,
}

impl Imports {
    /// Those of the files of the module in the directory `module`.
    fn of(files: &[PageFile], module: &str, std: StdSource<'_>) -> Imports {
        let mut out = Imports::default();
        let in_module = |f: &&PageFile| {
            let name = f.name.strip_prefix(module);
            name.is_some_and(|n| !n.contains('/'))
        };
        for f in files.iter().filter(in_module) {
            let root = parsed(f);
            for n in root.root().child_nodes() {
                imported(n, &mut |name, text| {
                    out.all.entry(name).or_insert(text);
                });
                out.declared.extend(item_name(n));
            }
        }
        let is_trait = |(name, text): &(&String, &String)| {
            let path = text.trim_start_matches("import ").split('.').next();
            path.and_then(|p| p.strip_prefix("std/"))
                .is_some_and(|m| std_trait(std, m, name))
        };
        let traits = out.all.iter().filter(is_trait).map(|(n, _)| n.clone());
        out.traits = traits.collect();
        out
    }

    /// Writes those that `f` uses and doesn't have itself to its first line,
    /// which is empty.
    fn add_to(&self, f: &mut PageFile) {
        let root = parsed(f);
        let mut own = BTreeSet::new();
        for n in root.root().child_nodes() {
            imported(n, &mut |name, _| {
                own.insert(name);
            });
            own.extend(item_name(n));
        }
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        let words: BTreeSet<&str> = f.text.split(|c| !is_word(c)).collect();
        let new = self.all.iter().filter(|(n, _)| {
            let used = words.contains(n.as_str()) || self.traits.contains(*n);
            used && !own.contains(*n) && !self.declared.contains(*n)
        });
        let line: String = new.map(|(_, text)| text.as_str()).collect();
        f.text.insert_str(0, &line);
    }
}

/// Whether the module `std/{module}` declares a trait `name`.
fn std_trait(std: StdSource<'_>, module: &str, name: &str) -> bool {
    let declares = |text: &str| {
        let parsed = syntax::parse(text);
        let mut items = parsed.root().child_nodes();
        items.any(|n| n.kind() == K::TRAIT_DECL && item_name(n).is_some_and(|i| i == name))
    };
    match std {
        StdSource::Missing | StdSource::Loaded => false,
        StdSource::Files(files) => files.iter().any(|(path, text)| {
            let dir = path.rsplit_once('/').map_or("", |p| p.0);
            dir == module && std::str::from_utf8(text).is_ok_and(declares)
        }),
        StdSource::Dir(root) => {
            let files = std::fs::read_dir(root.join(module)).into_iter().flatten();
            let mut texts = files.flatten().map(|f| std::fs::read_to_string(f.path()));
            texts.any(|t| t.is_ok_and(|t| declares(&t)))
        }
    }
}

/// Calls `see` with each name that the import `n` declares.
fn imported(n: Node, see: &mut dyn FnMut(String, String)) {
    let Some(path) = n.child_nodes().find(|p| p.kind() == K::IMPORT_PATH) else {
        return;
    };
    let path = path.text().trim().to_string();
    let last = |t: &str| {
        let mut words = t.split(|c: char| !c.is_alphanumeric() && c != '_');
        words
            .rfind(|w| !w.is_empty())
            .unwrap_or_default()
            .to_string()
    };
    match n.child_nodes().find(|l| l.kind() == K::IMPORT_LIST) {
        Some(list) => {
            for i in list.child_nodes().filter(|i| i.kind() == K::IMPORT_ITEM) {
                let item = i.text().trim().to_string();
                see(last(&item), format!("import {path}.{{{item}}}; "));
            }
        }
        None => {
            let text = n.text().trim().to_string();
            see(last(&text), text + " ");
        }
    }
}

/// The name of the item `n`.
fn item_name(n: Node) -> Option<String> {
    if !is_item(n) {
        return None;
    }
    n.children().find_map(|c| match c {
        Element::Token(t) if t.kind() == K::IDENT => Some(t.text().to_string()),
        _ => None,
    })
}

fn parsed(f: &PageFile) -> syntax::Parse {
    match f.block {
        true => syntax::parse_doc_block(&f.text),
        false => syntax::parse(&f.text),
    }
}

/// Moves each `val` at the top of a block that an item of the page uses to
/// a file of its own, where it is an item too.
fn with_item_vals(files: Vec<PageFile>) -> Vec<PageFile> {
    // The names that items use, and the names in the value of each `val`.
    let mut used = BTreeSet::new();
    let mut vals = Vec::new();
    for (i, f) in files.iter().enumerate() {
        for n in parsed(f).root().child_nodes() {
            if let Some(name) = val_name(n) {
                let mut names = BTreeSet::new();
                free_names(n, &mut names);
                vals.push((i, name, n.range(), names));
            } else if is_item(n) {
                free_names(n, &mut used);
            }
        }
    }
    let mut is_item = vec![false; vals.len()];
    while let Some(v) = (0..vals.len()).find(|v| !is_item[*v] && used.contains(&vals[*v].1)) {
        is_item[v] = true;
        used.extend(vals[v].3.iter().cloned());
    }
    let mut out = files.clone();
    for (i, f) in files.iter().enumerate() {
        // Everything else becomes empty space, so that each stays in place.
        let blank = |s: &str| -> String {
            s.chars()
                .map(|c| {
                    if c == '\n' {
                        "\n".into()
                    } else {
                        " ".repeat(c.len_utf8())
                    }
                })
                .collect()
        };
        let mut items = blank(&f.text);
        for (v, _) in vals.iter().zip(&is_item).filter(|(v, is)| v.0 == i && **is) {
            let at = v.2.0 as usize..v.2.1 as usize;
            items.replace_range(at.clone(), &f.text[at.clone()]);
            out[i].text.replace_range(at.clone(), &blank(&f.text[at]));
        }
        if !items.trim().is_empty() {
            out.push(PageFile {
                name: f.name.clone() + VALS,
                text: items,
                block: false,
                shown: f.shown.clone(),
            });
        }
    }
    out
}

/// The name that `val name = …` at the top of a block declares.
fn val_name(n: Node) -> Option<String> {
    let is_val = |c| matches!(c, Element::Token(t) if t.kind() == K::VAL_KW);
    if n.kind() != K::LET_STMT || !n.children().any(is_val) {
        return None;
    }
    let p = n.child_nodes().find(|p| p.kind() == K::IDENT_PAT)?;
    Some(p.text().trim().to_string())
}

fn is_item(n: Node) -> bool {
    matches!(
        n.kind(),
        K::FN_DECL
            | K::STRUCT_DECL
            | K::ENUM_DECL
            | K::TRAIT_DECL
            | K::IMPL_DECL
            | K::CONST_DECL
            | K::TYPE_ALIAS
            | K::CONTRACT_DECL
            | K::DERIVE_DECL
            | K::TEST_DECL
            | K::TEST_GROUP
    )
}

/// Adds the names that `n` uses and doesn't declare itself.
fn free_names(n: Node, out: &mut BTreeSet<String>) {
    fn see(n: Node, used: &mut BTreeSet<String>, own: &mut BTreeSet<String>) {
        match n.kind() {
            K::NAME_REF | K::PATH => {
                used.insert(n.text().trim().to_string());
            }
            K::IDENT_PAT | K::PARAM => {
                let name = n.children().find_map(|c| match c {
                    Element::Token(t) if t.kind() == K::IDENT => Some(t.text().to_string()),
                    _ => None,
                });
                own.extend(name);
            }
            _ => {}
        }
        n.child_nodes().for_each(|c| see(c, used, own));
    }
    let (mut used, mut own) = (BTreeSet::new(), BTreeSet::new());
    see(n, &mut used, &mut own);
    out.extend(used.difference(&own).cloned());
}
