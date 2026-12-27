//! `tsootr build [path]`: checks a package and writes its executable, or with
//! `--emit=obj` an object file for another linker, and
//! `tsootr dump lir [path]`: its low-level code.

use crate::check;
use crate::programs::{self, Program};
use base::source::SourceMap;
use comptime::Machine;
use comptime::ending::fault_text;
use comptime::run::Contracts;
use comptime::tasks::Clock;
use db::Db;
use link::{Emit, Failed};
use resolve::{Pkg, generated, loader};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

struct Nowhere;

impl comptime::Output for Nowhere {
    fn out(&mut self, _: &[u8]) -> std::io::Result<()> {
        Ok(())
    }

    fn err(&mut self, _: &[u8]) -> std::io::Result<()> {
        Ok(())
    }
}

/// `tsootr build [--bin name] [--emit=exe|obj] [--strip]
/// [--contracts=all|pub|none] [path]`.
pub fn run(args: &[String]) -> ExitCode {
    let mut args = args.to_vec();
    let bin = programs::take_bin(&mut args);
    let parsed = bin.and_then(|bin| parse(&args).map(|o| (bin, o)));
    let (bin, options) = match parsed {
        Ok(parsed) => parsed,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let Options {
        path,
        emit,
        strip,
        contracts,
    } = options;
    let find = |db: &Db| programs::find(db, Path::new(path), bin.as_deref());
    with_programs(path, Names::OfPackage, find, |m, Program { name, main }| {
        m.contracts = contracts;
        let file = link::build(m, main, emit, strip)?;
        let mut to = output(Path::new(path), name);
        if emit == Emit::Object {
            to.as_mut_os_string().push(".o");
        }
        Ok(match write(&to, &file, emit) {
            Ok(()) => {
                eprintln!("built {}", to.display());
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: cannot write `{}`: {e}", to.display());
                ExitCode::FAILURE
            }
        })
    })
}

struct Options<'a> {
    path: &'a str,
    emit: Emit,
    strip: bool,
    contracts: Contracts,
}

fn parse(args: &[String]) -> Result<Options<'_>, String> {
    let (mut path, mut emit, mut strip) = (None, Emit::Executable, false);
    let mut contracts = Contracts::default();
    for a in args {
        if a == "--strip" {
            strip = true;
            continue;
        }
        if a.starts_with("--contracts=") {
            contracts = crate::run::contracts(a)?;
            continue;
        }
        match a.strip_prefix("--emit=") {
            Some("exe") => emit = Emit::Executable,
            Some("obj") => emit = Emit::Object,
            Some(other) => return Err(format!("`--emit` is `exe` or `obj`, not `{other}`")),
            None if a.starts_with('-') => {
                return Err(format!("`tsootr build` has no option `{a}` yet"));
            }
            None if path.is_some() => return Err("`tsootr build` takes one path".into()),
            None => path = Some(a.as_str()),
        }
    }
    Ok(Options {
        path: path.unwrap_or("."),
        emit,
        strip,
        contracts,
    })
}

/// `tsootr dump lir [--bin name] [path]`.
pub fn dump(path: &str, bin: Option<&str>) -> ExitCode {
    let find = |db: &Db| programs::one(db, Path::new(path), bin).map(|p| vec![p]);
    with_programs(path, Names::FromHere, find, |m, p| {
        print!("{}", lir::print(&link::lir_of(m, &p.main)?));
        Ok(ExitCode::SUCCESS)
    })
}

/// How a program names the files of its source.
#[derive(PartialEq)]
enum Names {
    /// From the current directory, as messages do.
    FromHere,
    /// From the directory of the package. So a build gives the same program
    /// wherever the package is, and wherever `tsootr` runs.
    OfPackage,
}

/// Names the files as seen from the package at `path`, if there is one.
fn name_from_package(db: &Db, sources: &mut SourceMap, path: &Path) {
    let root = path.canonicalize().ok();
    let root = root.and_then(|p| loader::find_package_root(&p));
    let here = std::env::current_dir().and_then(|d| d.canonicalize());
    let (Some(root), Ok(here)) = (root, here) else {
        return;
    };
    if root == here {
        return;
    }
    let owners = db.get::<resolve::FileOwners>(&());
    let mut names = Vec::new();
    for (id, file) in sources.files() {
        // The files of the library have the same names everywhere.
        let of_std = owners.get(id).is_some_and(|o| o.pkg == Pkg::Std);
        if !of_std && let Ok(full) = here.join(&file.path).canonicalize() {
            names.push((id, loader::beside(&root, &full)));
        }
    }
    for (id, name) in names {
        sources.rename(id, name.to_string_lossy());
    }
}

/// Loads and checks the package at `path`, and gives `f` each program that
/// `find` finds in it. Says why `f` can't build one.
fn with_programs(
    path: &str,
    names: Names,
    find: impl FnOnce(&Db) -> Result<Vec<Program>, String>,
    f: impl Fn(&mut Machine<'_>, &Program) -> Result<ExitCode, Failed>,
) -> ExitCode {
    let mut db = Db::new();
    comptime::install(&db);
    let mut sources = SourceMap::new();
    let loaded = match check::load(&mut db, &mut sources, Path::new(path)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    if !check::quiet(&db, &sources, &loaded, false) {
        return ExitCode::FAILURE;
    }
    if names == Names::OfPackage {
        name_from_package(&db, &mut sources, Path::new(path));
    }
    let all = match find(&db) {
        Ok(all) => all,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    for p in &all {
        let mut out = Nowhere;
        let mut m = Machine::new(&db, Some(&sources), &mut out);
        m.real = true;
        m.clock = Clock::Real(std::time::Instant::now());
        match f(&mut m, p) {
            // The process ends soon, which frees everything at once.
            Ok(code) if code == ExitCode::SUCCESS => std::mem::forget(m),
            Ok(code) => return code,
            Err(e) => {
                explain(&db, &sources, &m, e);
                return ExitCode::FAILURE;
            }
        }
    }
    std::mem::forget(db);
    ExitCode::SUCCESS
}

/// Says why a program can't be built.
pub fn explain(db: &Db, sources: &SourceMap, m: &Machine<'_>, why: Failed) {
    match why {
        Failed::Fault(f) => eprint!("{}", fault_text(m, f).0),
        Failed::Refused(all) => {
            for r in all {
                let at = generated::origin(db, r.span);
                let file = sources.file(at.file);
                let line = file.line_col(at.lo).line;
                eprintln!("error: compiled code doesn't support this yet: {}", r.what);
                eprintln!("  at {}:{line} in `{}`", file.path, r.within);
            }
            if !link::uses_c(db) && !link::uses_system(db) {
                eprintln!("  help: `tsootr run` runs the program with the interpreter");
            }
        }
    }
}

/// Builds the program and becomes it.
pub fn run_now(
    m: &mut Machine<'_>,
    lir: lir::Program,
    path: &str,
    name: &str,
    args: Vec<String>,
) -> ExitCode {
    let file = link::file_of(m, lir, Emit::Executable, false);
    let to = output(Path::new(path), name);
    let failed = match write(&to, &file, Emit::Executable) {
        Ok(()) => std::process::Command::new(&to).args(args).exec(),
        Err(e) => e,
    };
    eprintln!("error: cannot run `{}`: {failed}", to.display());
    ExitCode::FAILURE
}

/// `target/debug/<name>` in the package, or in the current directory for a
/// single file.
fn output(path: &Path, name: &str) -> PathBuf {
    let full = path.canonicalize().unwrap_or_else(|_| path.into());
    let root = loader::find_package_root(&full).unwrap_or_default();
    root.join("target/debug").join(name)
}

fn write(to: &Path, file: &[u8], emit: Emit) -> std::io::Result<()> {
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // The old file may be running, and a running program can't be written.
    match std::fs::remove_file(to) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    std::fs::write(to, file)?;
    match emit {
        Emit::Executable => std::fs::set_permissions(to, std::fs::Permissions::from_mode(0o755)),
        Emit::Object => Ok(()),
    }
}
