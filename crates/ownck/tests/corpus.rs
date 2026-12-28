//! Every body of the standard library, of the examples and of the compiled
//! blocks of the documentation, through the ownership pass and verified.
//!
//! A file is looked at when the type checker finds no error in it. The
//! snapshot counts the bodies and lists the ownership errors.

#[path = "../../bench/src/tree.rs"]
mod tree;

use base::assert_snapshot;
use base::folders::repo;
use base::source::{FileId, SourceMap};
use corpus::{Corpus, Kind, PageFile, without_clashes};
use db::Db;
use ownck::OwnFile;
use resolve::{DocBlock, Modules, PackageDiagnostics, Pkg, loader};
use sir::{Stage, print, verify};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;
use types::CheckDiagnostics;

const MANIFEST: &str = "[package]\nname = \"myapp\"\nversion = \"0.1.0\"\nedition = \"2026\"\n";

#[derive(Default)]
struct Tally {
    /// The page the files come from.
    page: String,
    files: usize,
    with_errors: usize,
    lowered: usize,
    refused: usize,
    errors: Vec<String>,
    rendered: Vec<String>,
    unsupported: BTreeMap<String, Vec<String>>,
    /// What the verifier reports, with the function.
    wrong: Vec<String>,
}

impl Tally {
    fn file(&mut self, db: &Db, sources: &SourceMap, file: FileId, name: &str) {
        self.files += 1;
        let owned = db.get::<OwnFile>(&file);
        for d in owned.diagnostics.iter().filter(|d| d.is_error()) {
            let text = d.render(sources);
            let line = text.lines().next().unwrap_or_default();
            self.errors.push(format!("{}{name}: {line}", self.page));
            self.rendered.push(text);
        }
        for (id, body) in &owned.bodies {
            match body {
                // It has an error.
                Ok(f) if f.stage == Stage::Raw => self.refused += 1,
                Ok(f) => {
                    self.lowered += 1;
                    let errors = verify(db, f);
                    if !errors.is_empty() {
                        let errors = errors.join("\n  ");
                        let text = print(db, f);
                        self.wrong
                            .push(format!("{name}: {id:?}\n  {errors}\n{text}"));
                    }
                }
                Err(u) => {
                    let file = sources.file(file);
                    let line = file.line_col(u.span.lo).line;
                    let code = &file.text[u.span.lo as usize..u.span.hi as usize];
                    let code = code.lines().next().unwrap_or_default();
                    let list = self.unsupported.entry(u.what.clone()).or_default();
                    list.push(format!("{}{name}:{line}: {code}", self.page));
                }
            }
        }
    }

    /// The files of `pkg` without errors that `wanted` accepts.
    fn package(&mut self, db: &Db, sources: &SourceMap, pkg: Pkg, wanted: impl Fn(&str) -> bool) {
        let mut bad: Vec<FileId> = Vec::new();
        if let Pkg::Local(i) = pkg {
            let found = db.get::<PackageDiagnostics>(&i);
            let checked = db.get::<CheckDiagnostics>(&pkg);
            for d in found.iter().chain(checked.iter()) {
                // Warnings and unused imports don't matter here.
                let unused = !d.is_error() || d.render(sources).contains("[E1208]");
                bad.extend(d.primary.iter().filter(|_| !unused).map(|l| l.span.file));
            }
        }
        for m in &db.get::<Modules>(&pkg).modules {
            for f in &m.files {
                let path = sources.file(*f).path.clone();
                let name = path.rsplit('/').next().unwrap_or_default();
                if !wanted(name) {
                } else if bad.contains(f) {
                    self.with_errors += 1;
                } else {
                    self.file(db, sources, *f, &path);
                }
            }
        }
    }

    fn row(&self, what: &str) -> String {
        let unsupported: usize = self.unsupported.values().map(Vec::len).sum();
        format!(
            "{what}: {} files lowered, {} with errors; {} bodies, {} refused, {unsupported} unsupported\n",
            self.files, self.with_errors, self.lowered, self.refused
        )
    }
}

fn load_package(scratch: &Path, files: &[PageFile]) -> (Db, SourceMap) {
    let _ = std::fs::remove_dir_all(scratch);
    std::fs::create_dir_all(scratch.join("src")).unwrap();
    std::fs::write(scratch.join("tsootr.toml"), MANIFEST).unwrap();
    for (name, text, _) in files {
        std::fs::write(scratch.join("src").join(name), text).unwrap();
    }
    let (mut db, mut sources) = (Db::new(), SourceMap::new());
    let std = repo().join("std");
    loader::load(&mut db, &mut sources, scratch, Some(&std), scratch).unwrap();
    let modules = db.get::<Modules>(&Pkg::Local(0));
    for f in modules.modules.iter().flat_map(|m| m.files.clone()) {
        let path = sources.file(f).path.clone();
        let name = path.rsplit('/').next().unwrap_or_default();
        if files.iter().any(|(n, _, doc)| *doc && n == name) {
            db.set::<DocBlock>(f, true);
        }
    }
    (db, sources)
}

/// The counts as text, after checking that no body is wrong.
fn summary(rows: &[(&str, &Tally)]) -> String {
    let mut out = String::new();
    let mut reasons: BTreeMap<&str, Vec<&String>> = BTreeMap::new();
    let mut wrong = Vec::new();
    for (what, t) in rows {
        out.push_str(&t.row(what));
        for (reason, places) in &t.unsupported {
            reasons.entry(reason).or_default().extend(places);
        }
        wrong.extend(t.wrong.iter().cloned());
    }
    out.push_str("\nunsupported:\n");
    for (reason, places) in &reasons {
        writeln!(out, "{:5} {reason}", places.len()).unwrap();
    }
    out.push_str("\nownership errors:\n");
    for e in rows.iter().flat_map(|(_, t)| &t.errors) {
        let root = repo().canonicalize().unwrap();
        out.push_str(&e.replace(&format!("{}/", root.display()), ""));
        out.push('\n');
    }
    if let Some(file) = std::env::var_os("OWN_ERRORS") {
        let all: Vec<&str> = rows
            .iter()
            .flat_map(|(_, t)| &t.rendered)
            .map(|s| &**s)
            .collect();
        std::fs::write(file, all.join("\n")).unwrap();
    }
    // Where they are, for whoever looks into the counts.
    if std::env::var_os("LOWER_PLACES").is_some() {
        for (reason, places) in &reasons {
            println!("{reason}: {places:#?}");
        }
    }
    let n = wrong.len();
    let shown: Vec<String> = wrong.into_iter().take(12).collect();
    assert!(n == 0, "{n} bodies are wrong:\n{}", shown.join("\n"));
    out
}

#[test]
fn std_and_examples() {
    let corpus = Corpus::load(&corpus::default_root()).unwrap();
    let std_dir = repo().join("std");
    let mut std = Tally::default();
    let mut examples = Tally::default();
    for p in &corpus.projects {
        let root = repo().join(p);
        let (mut db, mut sources) = (Db::new(), SourceMap::new());
        loader::load(&mut db, &mut sources, &root, Some(&std_dir), &root).unwrap();
        if std.files == 0 {
            std.package(&db, &sources, Pkg::Std, |_| true);
        }
        examples.package(&db, &sources, Pkg::Local(0), |_| true);
    }
    let in_project = |f: &Path| corpus.projects.iter().any(|p| f.starts_with(p));
    let files = corpus.sources.iter().filter(|f| f.starts_with("examples"));
    for f in files.filter(|f| !in_project(f)) {
        let (mut db, mut sources) = (Db::new(), SourceMap::new());
        let source = loader::StdSource::Dir(&std_dir);
        let path = repo().join(f);
        loader::load_file(&mut db, &mut sources, &path, source, &repo()).unwrap();
        let _ = db.get::<types::PackageCheck>(&0);
        examples.package(&db, &sources, Pkg::Local(0), |_| true);
    }
    let out = summary(&[("std", &std), ("examples", &examples)]);
    assert_snapshot!("owned_std_and_examples", out);
}

#[test]
fn documentation() {
    let corpus = Corpus::load(&corpus::default_root()).unwrap();
    let scratch = std::env::temp_dir().join(format!("tsootr-ownck-corpus-{}", std::process::id()));
    let mut docs = Tally::default();
    let mut marked = String::new();
    for page in &corpus.pages {
        let base = page.module_files(&repo()).unwrap();
        docs.page = format!("{} ", page.path.display());
        if base.len() > 1 {
            let (db, sources) = load_package(&scratch, &base);
            docs.package(&db, &sources, Pkg::Local(0), |n| n.starts_with("block_"));
        }
        for b in &page.blocks {
            if let Kind::CompileFail(codes) = &b.kind
                && codes
                    .iter()
                    .any(|c| c.starts_with("E03") || matches!(c.as_str(), "E0901" | "E0902"))
            {
                let mut files = without_clashes(&base, &b.source);
                files.push(("fail.tsr".into(), b.source.clone(), true));
                let (db, sources) = load_package(&scratch, &files);
                let mut own = Tally::default();
                own.package(&db, &sources, Pkg::Local(0), |n| n == "fail.tsr");
                let place = format!("{}:{}", page.path.display(), b.line);
                let found = own
                    .errors
                    .iter()
                    .map(|e| &e[e.find("error[").unwrap_or(0)..]);
                let found: Vec<&str> = found.collect();
                let all = codes.iter().all(|c| found.iter().any(|e| e.contains(&**c)));
                assert!(all, "{place} expects {codes:?}, got {found:?}");
                writeln!(marked, "{place} {}", found.join("; ")).unwrap();
                continue;
            }
            let runs = matches!(b.kind, Kind::Run | Kind::NoRun) && b.lang == "tsootr";
            if !runs || !b.is_program() {
                continue;
            }
            let mut files = without_clashes(&base, &b.source);
            files.push(("main.tsr".into(), b.source.clone(), true));
            let (db, sources) = load_package(&scratch, &files);
            docs.package(&db, &sources, Pkg::Local(0), |n| n == "main.tsr");
        }
    }
    let _ = std::fs::remove_dir_all(&scratch);
    let mut out = summary(&[("documentation", &docs)]);
    out.push_str("\ncompile_fail:\n");
    out.push_str(&marked);
    assert_snapshot!("owned_documentation", out);
}

/// The package that the benchmark generates has no ownership errors.
/// `GENERATED_LINES` makes it larger than the default.
#[test]
fn generated() {
    let lines = std::env::var("GENERATED_LINES").ok();
    let lines = lines.map_or(2_000, |n| n.parse().unwrap());
    let dir = std::env::temp_dir().join(format!("tsootr-ownck-tree-{}", std::process::id()));
    tree::generate(&dir, lines).unwrap();
    let (mut db, mut sources) = (Db::new(), SourceMap::new());
    loader::load(&mut db, &mut sources, &dir, Some(&repo().join("std")), &dir).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let mut all = Tally::default();
    for f in db
        .get::<Modules>(&Pkg::Local(0))
        .modules
        .iter()
        .flat_map(|m| &m.files)
    {
        all.file(&db, &sources, *f, &sources.file(*f).path);
    }
    assert!(
        all.lowered > 0 && all.refused == 0,
        "{}",
        all.row("generated")
    );
    // Its tests call functions that the standard library doesn't have yet.
    let other: Vec<&String> = all.unsupported.keys().collect();
    let allowed = |r: &&&String| r.contains("isn't known");
    assert!(other.iter().all(|r| allowed(&r)), "{other:?}");
    let text = summary(&[("generated", &all)]);
    assert!(text.ends_with("ownership errors:\n"), "{text}");
}
