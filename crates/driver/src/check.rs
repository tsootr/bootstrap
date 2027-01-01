//! `tsootr check [path] [--format text|json]`: every error of a package,
//! without building it.

use base::diag::{DiagId, Diagnostic};
use base::source::SourceMap;
use db::Db;
use resolve::loader::{self, Loaded, StdSource};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// The standard library, compiled into the binary by `build.rs`.
const STD_FILES: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/std_files.rs"));

pub fn run(args: &[String]) -> ExitCode {
    match parse_args(args).and_then(|(path, json)| check(path.as_deref(), json)) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::from(2)
        }
    }
}

/// The path, and whether the output is JSON.
fn parse_args(args: &[String]) -> Result<(Option<PathBuf>, bool), String> {
    let (mut path, mut json) = (None, false);
    let mut args = args.iter();
    while let Some(a) = args.next() {
        if a == "--format" {
            json = match args.next().map(String::as_str) {
                Some("json") => true,
                Some("text") => false,
                _ => return Err("`--format` takes `text` or `json`".into()),
            };
        } else if a.starts_with('-') {
            return Err(format!("unknown flag `{a}` for `tsootr check`"));
        } else if path.is_some() {
            return Err("`tsootr check` takes one path".into());
        } else {
            path = Some(PathBuf::from(a));
        }
    }
    Ok((path, json))
}

/// Checks and prints; returns whether there is no error. `Err` is a problem
/// that kept the check from running.
fn check(path: Option<&Path>, json: bool) -> Result<bool, String> {
    let mut db = Db::new();
    comptime::install(&db);
    let mut sources = SourceMap::new();
    let loaded = load(&mut db, &mut sources, path.unwrap_or(Path::new(".")))?;
    let fine = report(&db, &sources, &loaded, json);
    // The process ends now, which frees everything at once.
    std::mem::forget(db);
    Ok(fine)
}

/// Prints the errors and warnings of the loaded packages, if there are any
/// (R2942); returns whether there is no error.
pub fn quiet(db: &Db, sources: &SourceMap, loaded: &Loaded, json: bool) -> bool {
    let packages = 0..(loaded.packages.len() + loaded.used.len()) as u32;
    let clean = loaded.diagnostics.is_empty()
        && std_errors(db).is_empty()
        && packages.into_iter().all(|n| {
            let found = db.get::<comptime::PackageCheck>(&n);
            let own = (n as usize) < loaded.packages.len();
            !found.iter().any(|d| own || d.is_error())
        });
    clean || report(db, sources, loaded, json)
}

/// Prints the errors of the loaded packages, and their number; returns
/// whether there is none.
pub fn report(db: &Db, sources: &SourceMap, loaded: &Loaded, json: bool) -> bool {
    let mut found = std_errors(db);
    found.extend(loaded.diagnostics.iter().cloned());
    for n in 0..loaded.packages.len() {
        found.extend(
            db.get::<comptime::PackageCheck>(&(n as u32))
                .iter()
                .cloned(),
        );
    }
    // The lints of a package are for those who write it.
    for n in loaded.packages.len()..loaded.packages.len() + loaded.used.len() {
        let all = db.get::<comptime::PackageCheck>(&(n as u32));
        let is_lint = |d: &Diagnostic| matches!(d.id, Some(DiagId::Lint(..)));
        found.extend(all.iter().filter(|d| d.is_error() && !is_lint(d)).cloned());
    }
    let errors = found.iter().filter(|d| d.is_error()).count();
    if json {
        for d in &found {
            println!("{}", d.to_json(sources));
        }
    } else {
        for d in &found {
            eprintln!("{}", d.render(sources));
        }
        eprintln!("{}", summary(errors, found.len() - errors));
    }
    errors == 0
}

/// The errors of a standard library that isn't the one in the binary.
fn std_errors(db: &Db) -> Vec<Diagnostic> {
    match std_dir() {
        Some(_) => ownck::std_errors(db),
        None => Vec::new(),
    }
}

/// The directory of the standard library to use instead of the one in the
/// binary.
pub fn std_dir() -> Option<PathBuf> {
    std::env::var_os("TSOOTR_STD").map(PathBuf::from)
}

pub fn std_source(dir: Option<&Path>) -> StdSource<'_> {
    match dir {
        Some(dir) => StdSource::Dir(dir),
        None => StdSource::Files(STD_FILES),
    }
}

/// Loads the package, workspace or file at `path`.
pub fn load(db: &mut Db, sources: &mut SourceMap, path: &Path) -> Result<Loaded, String> {
    let on_ci = std::env::var_os("CI").is_some();
    db.set::<resolve::lints::OnCi>((), on_ci);
    let std_dir = std_dir();
    let std = std_source(std_dir.as_deref());
    // Without `.` and `..`, so that a file can be compared with its package.
    let full = path
        .canonicalize()
        .map_err(|e| format!("cannot read `{}`: {e}", path.display()))?;
    let here = std::env::current_dir()
        .and_then(|d| d.canonicalize())
        .map_err(|e| format!("cannot read the current directory: {e}"))?;
    let is_file = full.is_file();
    if is_file && full.extension().is_none_or(|e| e != "tsr") {
        return Err(format!("`{}` isn't a `.tsr` file", path.display()));
    }
    let root = loader::find_package_root(&full);
    let result = match &root {
        Some(root) => loader::load_with(db, sources, root, std, &here),
        None if is_file => loader::load_file(db, sources, &full, std, &here),
        None => {
            return Err(format!(
                "no `tsootr.toml` in `{}` or a directory above it",
                full.display()
            ));
        }
    };
    let loaded = result.map_err(|e| e.to_string())?;
    if loaded.packages.is_empty() && loaded.diagnostics.is_empty() {
        return Err("the workspace has no packages".into());
    }
    if let Some(root) = root.filter(|_| is_file)
        && !in_module(db, &loaded, &full)
    {
        return Err(format!(
            "`{}` is in the directory of the package `{}` but in none of its modules, so it isn't checked",
            path.display(),
            root.display()
        ));
    }
    Ok(loaded)
}

/// Whether the directory of `file` is a module of a loaded package.
fn in_module(db: &Db, loaded: &Loaded, file: &Path) -> bool {
    let mut packages = 0..loaded.packages.len() as u32;
    let dir = file.parent().unwrap_or(file).to_string_lossy();
    let dir = resolve::VPath::new(&dir);
    packages.any(|n| {
        let tree = db.get::<resolve::Modules>(&resolve::Pkg::Local(n));
        tree.modules.iter().any(|m| m.dir == dir)
    })
}

/// `no errors`, `1 error`, `3 errors, 1 warning`.
pub fn summary(errors: usize, warnings: usize) -> String {
    let count = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
    match (errors, warnings) {
        (0, 0) => "no errors".to_string(),
        (0, w) => count(w, "warning"),
        (e, 0) => count(e, "error"),
        (e, w) => format!("{}, {}", count(e, "error"), count(w, "warning")),
    }
}
