//! `tsootr build [path]`: checks a package and writes its executable, or with
//! `--emit=obj` an object file for another linker, and
//! `tsootr dump lir [path]`: its low-level code.

use crate::check;
use crate::programs::{self, Program};
use base::source::SourceMap;
use comptime::Machine;
use comptime::ending::fault_text;
use comptime::run::{Bare, Contracts};
use comptime::tasks::Clock;
use db::Db;
use link::{Emit, Failed, Options};
use resolve::{Pkg, generated, loader};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;

struct Nowhere;

impl comptime::Output for Nowhere {
    fn out(&mut self, _: &[u8]) -> std::io::Result<()> {
        Ok(())
    }

    fn err(&mut self, _: &[u8]) -> std::io::Result<()> {
        Ok(())
    }
}

/// The target with an operating system.
pub const LINUX_X64: &str = "linux-x64";

/// `tsootr build [--bin name] [--target name] [--emit=exe|obj] [--strip]
/// [--contracts=all|export|none] [--release] [path]`.
pub fn run(args: &[String]) -> ExitCode {
    let mut args = args.to_vec();
    let taken = programs::take_bin(&mut args)
        .and_then(|bin| programs::take_option(&mut args, "--target", "a target").map(|t| (bin, t)));
    let parsed = taken.and_then(|(bin, target)| {
        let target = target.map(|t| is_bare(&t)).transpose()?;
        parse(&args).map(|o| (bin, target, o))
    });
    let (bin, target, options) = match parsed {
        Ok(parsed) => parsed,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let Asked {
        path,
        contracts,
        options,
    } = options;
    let emit = options.emit;
    let find = |db: &Db| programs::find(db, Path::new(path), bin.as_deref());
    with_programs(
        path,
        Names::OfPackage,
        find,
        |m, sources, Program { name, main }| {
            m.contracts = contracts;
            let bare = target.unwrap_or_else(|| only_bare(m.db));
            if bare {
                if emit == Emit::Object {
                    eprintln!(
                        "error: `--emit=obj` can't be used with `{}`",
                        link::bare::NONE_X64
                    );
                    return Ok(ExitCode::from(2));
                }
                let (image, supplied) = link::bare::program(m.db, main).map_err(Failed::Errors)?;
                m.bare = Some(Rc::new(Bare { image, supplied }));
            }
            let (file, warnings) = link::build(m, main, options)?;
            if !warnings.is_empty() {
                let number = check::summary(0, warnings.len());
                for d in warnings {
                    eprintln!("{}", generated::place(m.db, d).render(sources));
                }
                eprintln!("{number}");
            }
            let dir = match (bare, options.release) {
                (false, false) => "target/debug",
                (false, true) => "target/release",
                (true, false) => "target/none-x64/debug",
                (true, true) => "target/none-x64/release",
            };
            let mut to = output(Path::new(path), dir, name);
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
        },
    )
}

/// Whether the target with this name has no operating system.
pub fn is_bare(target: &str) -> Result<bool, String> {
    let names = [LINUX_X64, link::bare::NONE_X64];
    match names.iter().position(|n| *n == target) {
        Some(n) => Ok(n == 1),
        None => Err(format!(
            "`tsootr build` can't build for `{target}`\n  help: it knows `{}` and `{}`",
            names[0], names[1]
        )),
    }
}

/// Whether the package names only the target without an operating system.
pub fn only_bare(db: &Db) -> bool {
    let manifest = db.get::<resolve::PackageManifest>(&0);
    let targets = &manifest.manifest.build.targets;
    !targets.is_empty() && targets.iter().all(|t| t == link::bare::NONE_X64)
}

/// What the arguments say.
struct Asked<'a> {
    path: &'a str,
    contracts: Contracts,
    options: Options,
}

fn parse(args: &[String]) -> Result<Asked<'_>, String> {
    let (mut path, mut emit, mut strip) = (None, Emit::Executable, false);
    let (mut contracts, mut release) = (None, false);
    for a in args {
        if a == "--strip" {
            strip = true;
            continue;
        }
        if a == "--release" {
            release = true;
            continue;
        }
        if a.starts_with("--contracts=") {
            contracts = Some(crate::run::contracts(a)?);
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
    if release && contracts.is_some() {
        return Err("`--release` can't be used with `--contracts`: \
                    a release build checks no contract"
            .into());
    }
    let usual = match release {
        true => Contracts::None,
        false => Contracts::default(),
    };
    Ok(Asked {
        path: path.unwrap_or("."),
        contracts: contracts.unwrap_or(usual),
        options: Options {
            emit,
            strip,
            release,
        },
    })
}

/// `tsootr dump lir [--release] [--bin name] [path]`.
pub fn dump(path: &str, bin: Option<&str>, release: bool) -> ExitCode {
    let find = |db: &Db| programs::one(db, Path::new(path), bin).map(|p| vec![p]);
    with_programs(path, Names::FromHere, find, |m, _, p| {
        if release {
            m.contracts = Contracts::None;
        }
        let mut lir = link::lir_of(m, &p.main)?;
        if release {
            link::optimise(&mut lir);
        }
        print!("{}", lir::print(&lir));
        Ok(ExitCode::SUCCESS)
    })
}

/// How a program names the files of its source.
#[derive(PartialEq)]
pub enum Names {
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
pub fn with_programs(
    path: &str,
    names: Names,
    find: impl FnOnce(&Db) -> Result<Vec<Program>, String>,
    f: impl Fn(&mut Machine<'_>, &SourceMap, &Program) -> Result<ExitCode, Failed>,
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
            return ExitCode::from(2);
        }
    };
    for p in &all {
        let mut out = Nowhere;
        let mut m = Machine::new(&db, Some(&sources), &mut out);
        m.real = true;
        m.clock = Clock::Real(std::time::Instant::now());
        match f(&mut m, &sources, p) {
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
        Failed::Errors(all) => {
            let number = check::summary(all.len(), 0);
            for d in all {
                eprintln!("{}", generated::place(db, d).render(sources));
            }
            eprintln!("{number}");
        }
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
    let to = output(Path::new(path), "target/debug", name);
    let options = Options {
        emit: Emit::Executable,
        strip: false,
        release: false,
    };
    let file = link::file_of(m, lir, options);
    let written = match file {
        Ok(file) => write(&to, &file, Emit::Executable),
        Err(e) => Err(std::io::Error::other(format!("{e:?}"))),
    };
    let failed = match written {
        Ok(()) => std::process::Command::new(&to).args(args).exec(),
        Err(e) => e,
    };
    eprintln!("error: cannot run `{}`: {failed}", to.display());
    ExitCode::FAILURE
}

/// `<dir>/<name>` in the package, or in the current directory for a single
/// file.
fn output(path: &Path, dir: &str, name: &str) -> PathBuf {
    let full = path.canonicalize().unwrap_or_else(|_| path.into());
    let root = loader::find_package_root(&full).unwrap_or_default();
    root.join(dir).join(name)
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
