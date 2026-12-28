//! `tsootr audit --system [path] [--std] [--format text|json]`: the system
//! code of a package and of those it depends on, for a review.

use crate::check;
use base::diag::{Code, DiagId, Diagnostic, codes};
use base::source::{FileId, SourceMap};
use db::Db;
use resolve::{Modules, PackageManifest, ParseFile, Pkg, WorkspaceInput, loader};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use types::audit::{Entry, EntryKind, FileAudit, audit};

#[derive(Default)]
struct Options {
    path: Option<PathBuf>,
    std: bool,
    json: bool,
}

pub fn run(args: &[String]) -> ExitCode {
    if args.iter().any(|a| a == "--caps") {
        return crate::rights::run(args);
    }
    match parse_args(args).and_then(|o| list(&o)) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::from(2)
        }
    }
}

fn parse_args(args: &[String]) -> Result<Options, String> {
    let (mut out, mut system) = (Options::default(), false);
    let mut args = args.iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--system" => system = true,
            "--std" => out.std = true,
            "--format" => {
                out.json = match args.next().map(String::as_str) {
                    Some("json") => true,
                    Some("text") => false,
                    _ => return Err("`--format` takes `text` or `json`".into()),
                }
            }
            _ if a.starts_with('-') => {
                return Err(format!("unknown flag `{a}` for `tsootr audit`"));
            }
            _ if out.path.is_some() => return Err("`tsootr audit` takes one path".into()),
            _ => out.path = Some(PathBuf::from(a)),
        }
    }
    if !system {
        return Err("write `tsootr audit --system` or `tsootr audit --caps`".into());
    }
    if out.std && out.path.is_some() {
        return Err("`--std` lists the standard library, so it takes no path".into());
    }
    Ok(out)
}

/// A package, and what its files contain.
struct Audited {
    name: String,
    version: String,
    allowed: bool,
    files: Vec<(FileId, FileAudit)>,
}

/// Prints the list; returns whether there is one. `Err` is a problem that
/// kept the command from running.
fn list(o: &Options) -> Result<bool, String> {
    let mut db = Db::new();
    let mut sources = SourceMap::new();
    let mut errors = Vec::new();
    let mut packages = Vec::new();
    if o.std {
        let dir = check::std_dir();
        let here = std::env::current_dir().map_err(|e| e.to_string())?;
        let std = check::std_source(dir.as_deref());
        loader::load_std(&mut db, &mut sources, std, &here).map_err(|e| e.to_string())?;
        packages.push(Pkg::Std);
    } else {
        let path = o.path.as_deref().unwrap_or(Path::new("."));
        let full = path.canonicalize();
        if full.is_ok_and(|f| f.is_file() && loader::find_package_root(&f).is_none()) {
            return Err(format!(
                "`{}` is in no package, so it can't contain system code",
                path.display()
            ));
        }
        let loaded = check::load(&mut db, &mut sources, path)?;
        errors.extend(loaded.diagnostics.iter().cloned());
        let built = loaded.packages.len() as u32;
        let ws = db.input::<WorkspaceInput>(&());
        let all = 0..built + loaded.used.len() as u32;
        let needed = |n: &u32| *n < built || (0..built).any(|b| ws.way(b, *n).is_some());
        packages.extend(all.filter(needed).map(Pkg::Local));
    }
    errors.extend(packages.iter().flat_map(|p| unreadable(&db, *p)));
    if !errors.is_empty() {
        for d in &errors {
            match o.json {
                true => println!("{}", d.to_json(&sources)),
                false => eprintln!("{}", d.render(&sources)),
            }
        }
        return Ok(false);
    }
    let mut with = 0;
    for p in &packages {
        let a = look_at(&db, &sources, *p);
        let entries = a.files.iter().any(|(_, f)| !f.entries.is_empty());
        let has = entries || matches!(p, Pkg::Local(n) if asks(&db, *n));
        with += usize::from(has);
        match o.json {
            true => print_json(&sources, &a),
            false if has => print_text(&sources, &a),
            false => {}
        }
    }
    if !o.json && !o.std {
        let verb = if with == 1 || packages.len() == 1 {
            "has"
        } else {
            "have"
        };
        let s = if packages.len() == 1 { "" } else { "s" };
        println!("{with} of {} package{s} {verb} system code", packages.len());
    }
    Ok(true)
}

/// Whether a package has `[system] code = true`.
fn asks(db: &Db, n: u32) -> bool {
    db.get::<PackageManifest>(&n).manifest.system_code
}

/// The files of a package that aren't only for tests.
fn files(db: &Db, pkg: Pkg) -> Vec<FileId> {
    let tree = db.get::<Modules>(&pkg);
    let all = tree.modules.iter().flat_map(|m| m.files.iter().copied());
    all.collect()
}

/// The errors that would make the list incomplete: those of the syntax, and
/// those of `tsootr.toml` that aren't about the permission.
fn unreadable(db: &Db, pkg: Pkg) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    if let Pkg::Local(n) = pkg {
        let m = db.get::<PackageManifest>(&n);
        let permission = |d: &&Diagnostic| {
            let at = d.primary.as_ref().map(|l| l.span);
            matches!(d.id, Some(DiagId::Code(c)) if c == codes::E1901)
                || m.manifest.system_allow.iter().any(|a| Some(a.1) == at)
        };
        let errors = m.diagnostics.iter().filter(|d| d.is_error());
        out.extend(errors.filter(|d| !permission(d)).cloned());
    }
    for file in files(db, pkg) {
        for e in &db.get::<ParseFile>(&file).parse.errors {
            let at = base::source::Span::new(file, e.lo, e.hi);
            let code: Code = codes::E0002;
            out.push(Diagnostic::error(code, at, e.message.clone()));
        }
    }
    out
}

fn look_at(db: &Db, sources: &SourceMap, pkg: Pkg) -> Audited {
    let mut all: Vec<(FileId, FileAudit)> = Vec::new();
    for file in files(db, pkg) {
        all.push((file, audit(db, file)));
    }
    all.sort_by(|a, b| sources.file(a.0).path.cmp(&sources.file(b.0).path));
    let Pkg::Local(n) = pkg else {
        return Audited {
            name: "std".into(),
            version: crate::VERSION.into(),
            allowed: true,
            files: all,
        };
    };
    let info = db.get::<PackageManifest>(&n).manifest.package.clone();
    let info = info.unwrap_or_default();
    Audited {
        allowed: is_allowed(db, n, &info.name),
        name: info.name,
        version: info.version,
        files: all,
    }
}

/// Whether a package that is built has `code = true`, or every one that needs
/// the package names it in `allow`.
fn is_allowed(db: &Db, n: u32, name: &str) -> bool {
    let ws = db.input::<WorkspaceInput>(&());
    let mut built = (0..ws.packages.len() as u32).filter(|b| !ws.is_used(*b));
    built.all(|b| {
        if b == n {
            return asks(db, n);
        }
        let allow = &db.get::<PackageManifest>(&b).manifest.system_allow;
        ws.way(b, n).is_none() || allow.iter().any(|a| a.0 == name)
    })
}

impl Audited {
    fn count(&self, kind: EntryKind) -> usize {
        let all = self.files.iter().flat_map(|(_, f)| &f.entries);
        all.filter(|e| e.kind == kind).count()
    }

    /// The lines of code, and those that are system code.
    fn lines(&self) -> (usize, usize) {
        let add = |(a, b), (_, f): &(FileId, FileAudit)| (a + f.lines, b + f.system_lines);
        self.files.iter().fold((0, 0), add)
    }
}

fn print_text(sources: &SourceMap, a: &Audited) {
    let note = if a.allowed { "" } else { ", not allowed" };
    println!("{} {}{note}", a.name, a.version);
    for (file, f) in &a.files {
        for e in &f.entries {
            println!("  {}:{}  {}", sources.file(*file).path, e.line, what(e));
            match &e.safety {
                Some(text) => println!("      {text}"),
                None => println!("      no `Safety:` text"),
            }
        }
    }
    let count = |kind, name: &str| {
        let n = a.count(kind);
        format!("{n} {name}{}", if n == 1 { "" } else { "s" })
    };
    let (lines, system) = a.lines();
    // Rounded, but only 0 lines are 0%.
    let share = match system {
        0 => 0,
        _ => ((system * 100 + lines / 2) / lines).max(1),
    };
    println!(
        "  {}, {}, {}; {system} of {lines} lines are system code ({share}%)\n",
        count(EntryKind::Function, "function"),
        count(EntryKind::Block, "block"),
        count(EntryKind::Impl, "impl"),
    );
}

fn what(e: &Entry) -> String {
    let name = e.name.as_deref();
    match e.kind {
        EntryKind::Function => format!("@system fn {}", name.unwrap_or("?")),
        EntryKind::Impl => format!("@system {}", name.unwrap_or("impl")),
        EntryKind::Block => name.map_or("block".into(), |n| format!("block in {n}")),
    }
}

/// A text in JSON.
pub fn json_text(s: &str) -> String {
    let mut out = String::new();
    base::diag::json::string(&mut out, s);
    out
}

fn print_json(sources: &SourceMap, a: &Audited) {
    let text = json_text;
    let or_null = |s: &Option<String>| s.as_deref().map_or("null".to_string(), text);
    let package = text(&a.name);
    for (file, f) in &a.files {
        let path = text(&sources.file(*file).path);
        for e in &f.entries {
            let kind = match e.kind {
                EntryKind::Function => "function",
                EntryKind::Block => "block",
                EntryKind::Impl => "impl",
            };
            println!(
                "{{\"kind\":\"{kind}\",\"package\":{package},\"file\":{path},\"line\":{},\"name\":{},\"safety\":{}}}",
                e.line,
                or_null(&e.name),
                or_null(&e.safety),
            );
        }
    }
    let (lines, system) = a.lines();
    println!(
        "{{\"kind\":\"package\",\"package\":{package},\"version\":{},\"allowed\":{},\"functions\":{},\"blocks\":{},\"impls\":{},\"lines\":{lines},\"system_lines\":{system}}}",
        text(&a.version),
        a.allowed,
        a.count(EntryKind::Function),
        a.count(EntryKind::Block),
        a.count(EntryKind::Impl),
    );
}
