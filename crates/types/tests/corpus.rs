//! Every compiled block of the documentation and every source file of the
//! examples, checked.
//!
//! Pages are put together roughly as `tsootr test --docs` will put them
//! together (`docs/internals/specs/doc-tests.md`, how a page is compiled; step
//! 3.8): a package per page holds the page's fixture and each block as a file
//! of one module. A block with `fn main`, and a `compile_fail` block, gets a
//! package of its own with the page's other blocks. When a `compile_fail` block
//! imports `~/users`, the page's other blocks are the module `~/users` and the
//! block is in the root module.

use base::assert_snapshot;
use base::diag::{DiagId, Diagnostic};
use base::folders::repo;
use base::source::SourceMap;
use corpus::{Corpus, Kind, without_clashes};
use db::Db;
use resolve::{DocBlock, Modules, PackageDiagnostics, Pkg, loader};
use std::collections::BTreeMap;
use std::path::Path;
use types::{CheckDiagnostics, PackageCheck};

const MANIFEST: &str = "[package]\nname = \"myapp\"\nversion = \"0.1.0\"\nedition = \"2026\"\n";

/// Checks a package made of `files` (name, text, whether it is a block of
/// the documentation). Returns the errors, without unused imports, which a
/// doc test doesn't report.
fn check_files(scratch: &Path, files: &[(String, String, bool)]) -> (Vec<Diagnostic>, SourceMap) {
    let _ = std::fs::remove_dir_all(scratch);
    std::fs::create_dir_all(scratch.join("src")).unwrap();
    std::fs::write(scratch.join("tsootr.toml"), MANIFEST).unwrap();
    for (name, text, _) in files {
        let path = scratch.join("src").join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let mut db = Db::new();
    let mut sources = SourceMap::new();
    loader::load(
        &mut db,
        &mut sources,
        scratch,
        Some(&repo().join("std")),
        scratch,
    )
    .unwrap();
    let tree = db.get::<Modules>(&Pkg::Local(0));
    let module_files = tree.modules.iter().flat_map(|m| m.files.clone());
    for f in module_files {
        let path = sources.file(f).path.clone();
        let doc = files
            .iter()
            .any(|(n, _, d)| *d && path.ends_with(&format!("/{n}")));
        if doc {
            db.set::<DocBlock>(f, true);
        }
    }
    let mut out: Vec<Diagnostic> = db.get::<PackageDiagnostics>(&0).to_vec();
    out.extend(db.get::<CheckDiagnostics>(&Pkg::Local(0)).iter().cloned());
    // The blocks with `bench` and `fuzz` are right, although nothing runs them.
    out.retain(|d| !matches!(code(d), "E1208" | "unchecked-block"));
    // Derives run in the interpreter, which this crate doesn't have, so the
    // methods that they generate are missing.
    let derives = files
        .iter()
        .any(|(_, text, _)| text.contains("\npub derive "));
    out.retain(|d| !derives || code(d) != "E0204");
    (out, sources)
}

fn code(d: &Diagnostic) -> &'static str {
    match d.id {
        Some(DiagId::Code(c)) => c.as_str(),
        Some(DiagId::Lint(l)) => l,
        None => "",
    }
}

/// The code of an error, with `E0204 (std)` for a method that a type of the
/// standard library doesn't declare yet.
fn category(d: &Diagnostic) -> String {
    let c = code(d);
    // The standard capabilities are declared without their methods.
    let std_types = [
        "List",
        "Map",
        "Str",
        "Range",
        "Option",
        "Result",
        "Char",
        "Bool",
        "Float",
        "Int",
        "UInt",
        "Duration",
        "Byte",
        "Clock",
        "Net",
        "Fs",
        "Env",
        "Rand",
        "Log",
        "Stdio",
        "Process",
        "Metrics",
        "Time",
        "Instant",
        "Request",
        "Response",
        "Router",
        "TestClient",
    ];
    // The adapters of `Iterator`, the constructors of `Error`, and the method
    // of `@derive(Validate)`.
    let std_methods = [
        "map", "filter", "zip", "chain", "step_by", "take", "skip", "collect", "msg", "validate",
    ];
    // The texts of `Time` come with `std/time`.
    if d.message == "`Time` doesn't implement `Show`" {
        return "E0604 (std)".to_string();
    }
    // A block doesn't get the imports of its page here, so its own format
    // implements a trait that isn't in scope.
    if d.message.ends_with("doesn't implement `TemplateFormat`") {
        return "E0604 (std)".to_string();
    }
    // The same with the traits of `std/io`.
    if d.message == "no method `write_str` on `Writer<TcpWriter>`" {
        return "E0204 (std)".to_string();
    }
    // `channel.broadcast` comes with the rest of `std/sync`.
    if d.message
        .starts_with("no method `broadcast` on `fn(Int) -> (Sender<")
    {
        return "E0204 (std)".to_string();
    }
    // `Server.bind` for HTTPS comes with `std/tls`.
    if d.message == "`bind` has no parameter `tls`" {
        return "E0203 (std)".to_string();
    }
    // Derives don't run here. `testrun` checks the same blocks with them.
    let derived = ["Arbitrary", "Cli", "Data"].map(|t| format!("doesn't implement `{t}`"));
    // A handler needs those of its error types and its result.
    let handler = d.message.contains("doesn't implement `Handler<");
    if handler || derived.iter().any(|t| d.message.ends_with(t)) {
        return "E0604 (std)".to_string();
    }
    if c == "E0204"
        && let Some(rest) = d.message.strip_prefix("no method `")
        && let Some((name, ty)) = rest.split_once("` ")
    {
        let ty = ty.trim_start_matches("on ").trim_start_matches("in trait ");
        let std_ty = ty.contains(" literal")
            || std_types.iter().any(|t| {
                ty.strip_prefix('`')
                    .and_then(|ty| ty.strip_prefix(t))
                    .is_some_and(|r| {
                        r.starts_with(['<', '`']) || r.starts_with(|c: char| c.is_ascii_digit())
                    })
            });
        if std_ty || std_methods.contains(&name) {
            return "E0204 (std)".to_string();
        }
    }
    c.to_string()
}

fn file_of(d: &Diagnostic, sources: &SourceMap) -> String {
    d.primary
        .as_ref()
        .map(|l| {
            sources
                .file(l.span.file)
                .path
                .rsplit('/')
                .next()
                .unwrap_or("")
                .to_string()
        })
        .unwrap_or_default()
}

/// The module `m` of the block's first `import ~/m`.
fn imported_module(source: &str) -> Option<&str> {
    let rest = source.lines().find_map(|l| l.strip_prefix("import ~/"))?;
    rest.split(['.', ';', ' ']).next()
}

fn render_all(ds: &[Diagnostic], sources: &SourceMap) -> String {
    ds.iter()
        .map(|d| d.render(sources))
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Default)]
struct Tally {
    clean: usize,
    failing: Vec<String>,
    by_code: BTreeMap<String, usize>,
}

#[test]
fn corpus_checks() {
    let corpus = Corpus::load(&corpus::default_root()).unwrap();
    let scratch = std::env::temp_dir().join(format!("tsootr-types-corpus-{}", std::process::id()));
    let mut blocks = Tally::default();
    let mut fails_ok = Vec::new();
    let mut fails_bad = Vec::new();
    for page in &corpus.pages {
        let compiled: Vec<(usize, &corpus::Block)> = page
            .blocks
            .iter()
            .enumerate()
            .filter(|(_, b)| b.kind.is_compiled() && b.lang == "tsootr")
            .collect();
        if compiled.is_empty() {
            continue;
        }
        let base = page.module_files(&repo()).unwrap();
        let is_main = |b: &corpus::Block| b.is_program();
        let where_ = |b: &corpus::Block| format!("{}:{}", page.path.display(), b.line);
        let render = |ds: &[Diagnostic], sources: &SourceMap| -> String {
            ds.iter()
                .map(|d| d.render(sources))
                .collect::<Vec<_>>()
                .join("\n")
        };
        // The page module: every block without `fn main`.
        let (ds, sources) = check_files(&scratch, &base);
        let mut bad_files: BTreeMap<String, Vec<&Diagnostic>> = BTreeMap::new();
        for d in &ds {
            let file = file_of(d, &sources);
            bad_files.entry(file).or_default().push(d);
            *blocks.by_code.entry(category(d)).or_default() += 1;
        }
        if let Some(fx) = bad_files.get("fixture.tsr") {
            let ds: Vec<Diagnostic> = fx.iter().map(|d| (*d).clone()).collect();
            blocks.failing.push(format!(
                "{} (fixture)\n{}",
                page.path.display(),
                render(&ds, &sources)
            ));
        }
        for (i, b) in &compiled {
            match &b.kind {
                Kind::Run | Kind::NoRun if !is_main(b) => match bad_files
                    .get(&format!("block_{i}.tsr"))
                {
                    None => blocks.clean += 1,
                    Some(ds) => {
                        let ds: Vec<Diagnostic> = ds.iter().map(|d| (*d).clone()).collect();
                        blocks
                            .failing
                            .push(format!("{}\n{}", where_(b), render(&ds, &sources)));
                    }
                },
                Kind::Run | Kind::NoRun => {
                    let mut files = without_clashes(&base, &b.source);
                    files.push(("main.tsr".into(), b.source.clone(), true));
                    let (ds, sources) = check_files(&scratch, &files);
                    let own: Vec<Diagnostic> = ds
                        .into_iter()
                        .filter(|d| file_of(d, &sources) == "main.tsr" && code(d) != "E1210")
                        .collect();
                    for d in &own {
                        *blocks.by_code.entry(category(d)).or_default() += 1;
                    }
                    if own.is_empty() {
                        blocks.clean += 1;
                    } else {
                        blocks
                            .failing
                            .push(format!("{}\n{}", where_(b), render(&own, &sources)));
                    }
                }
                // `ownck/tests/corpus.rs` has the ownership errors, and
                // `testrun/tests/docs.rs` those of code that runs during
                // compilation, or that needs a `val` of its block as a constant.
                Kind::CompileFail(codes)
                    if codes.iter().all(|c| {
                        c.starts_with("E03")
                            || matches!(c.as_str(), "E0221" | "E0901" | "E0902" | "E1308")
                    }) => {}
                Kind::CompileFail(codes) => {
                    let mut files = without_clashes(&base, &b.source);
                    if let Some(module) = imported_module(&b.source) {
                        for (name, _, _) in &mut files {
                            *name = format!("{module}/{name}");
                        }
                    }
                    files.push(("fail.tsr".into(), b.source.clone(), true));
                    let (ds, sources) = check_files(&scratch, &files);
                    let own: Vec<&Diagnostic> = ds
                        .iter()
                        .filter(|d| {
                            file_of(d, &sources) == "fail.tsr"
                                && (code(d) != "E1210" || codes.iter().any(|c| c == "E1210"))
                        })
                        .collect();
                    if own.iter().any(|d| codes.iter().any(|c| c == code(d))) {
                        fails_ok.push(format!("{} {codes:?}", where_(b)));
                    } else {
                        let got: Vec<&str> = own.iter().map(|d| code(d)).collect();
                        fails_bad.push(format!("{} expects {codes:?}, got {got:?}", where_(b)));
                    }
                }
                _ => {}
            }
        }
    }
    let _ = std::fs::remove_dir_all(&scratch);
    // The example projects, as they are.
    let mut projects = Vec::new();
    for p in &corpus.projects {
        let root = repo().join(p);
        let mut db = Db::new();
        let mut sources = SourceMap::new();
        loader::load(
            &mut db,
            &mut sources,
            &root,
            Some(&repo().join("std")),
            &root,
        )
        .unwrap();
        let ds = db.get::<PackageCheck>(&0);
        for d in &ds[..] {
            *blocks.by_code.entry(category(d)).or_default() += 1;
        }
        projects.push(format!(
            "{}: {} errors\n{}",
            p.display(),
            ds.len(),
            render_all(&ds, &sources)
        ));
    }
    // The other example files, each a program of its own.
    let std_dir = repo().join("std");
    let mut example_files = 0;
    let mut examples_clean = Vec::new();
    for f in &corpus.sources {
        if !f.starts_with("examples") || corpus.projects.iter().any(|p| f.starts_with(p)) {
            continue;
        }
        example_files += 1;
        let mut db = Db::new();
        let mut sources = SourceMap::new();
        let std = loader::StdSource::Dir(&std_dir);
        loader::load_file(&mut db, &mut sources, &repo().join(f), std, &repo()).unwrap();
        let mut ds = db.get::<PackageCheck>(&0).to_vec();
        ds.retain(|d| code(d) != "unchecked-block");
        for d in &ds[..] {
            *blocks.by_code.entry(category(d)).or_default() += 1;
        }
        if ds.is_empty() {
            examples_clean.push(f.display().to_string());
        }
        projects.push(format!(
            "{}: {} errors\n{}",
            f.display(),
            ds.len(),
            render_all(&ds, &sources)
        ));
    }
    let report = format!(
        "blocks clean: {}\nblocks with errors: {}\nexample files clean: {} of {example_files}\nerrors by code: {:?}\ncompile_fail with the code: {}\ncompile_fail without it: {}\n\n{}\n\n{}\n\n{}\n\n{}\n",
        blocks.clean,
        blocks.failing.len(),
        examples_clean.len(),
        blocks.by_code,
        fails_ok.len(),
        fails_bad.len(),
        fails_ok.join("\n"),
        fails_bad.join("\n"),
        blocks.failing.join("\n\n"),
        projects.join("\n\n"),
    );
    // The whole report, for reading: every error with its source.
    std::fs::write(
        std::env::temp_dir().join("tsootr-corpus-check.txt"),
        &report,
    )
    .unwrap();
    let summary: String = report
        .split("\n\n")
        .take(3)
        .collect::<Vec<_>>()
        .join("\n\n");
    assert_snapshot!("corpus_check", summary + "\n");
    // Until the standard library is complete, the errors left are names and
    // methods it doesn't declare yet.
    let allowed = [
        "E0124",
        "E0203 (std)",
        "E0204 (std)",
        "E0604 (std)",
        "E1206",
        "E1207",
        // Attributes that aren't built yet: the GPU, `@multiversion`.
        "E0003",
    ];
    let unexpected: Vec<&String> = blocks
        .by_code
        .keys()
        .filter(|c| !allowed.contains(&c.as_str()))
        .collect();
    assert!(
        unexpected.is_empty(),
        "unexpected errors {unexpected:?}: see {}",
        std::env::temp_dir()
            .join("tsootr-corpus-check.txt")
            .display()
    );
    // The `compile_fail` blocks of the errors this step reports.
    let checked = [
        "E0120", "E0121", "E0122", "E0123", "E0124", "E0201", "E0202", "E0203", "E0204", "E0205",
        "E0206", "E0207", "E0208", "E0209", "E0210", "E0211", "E0601", "E0602", "E0604", "E0605",
        "E0606", "E0607", "E0608", "E0603", "E0609", "E0701", "E0702", "E0703", "E1001", "E0410",
        "E0411", "E0215", "E1201", "E1202", "E1203", "E1301", "E1701", "E1702", "E1703", "E1704",
    ];
    let missed: Vec<&String> = fails_bad
        .iter()
        .filter(|f| {
            checked
                .iter()
                .any(|c| f.contains(&format!("expects [\"{c}\"]")))
        })
        .collect();
    assert!(missed.is_empty(), "{missed:?}");
}
