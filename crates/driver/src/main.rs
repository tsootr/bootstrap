//! The `tsootr` command.
//!
//! Only the commands that exist so far are listed; the full set is in
//! `https://github.com/tsootr/reference/blob/main/cli.md`. Arguments are parsed by hand, which keeps the
//! tool free of dependencies.

mod audit;
mod check;
mod dump;
mod expand;
mod native;
mod new;
mod programs;
mod rights;
mod run;
mod test;

use base::diag::{Code, Diagnostic};
use base::source::{SourceMap, Span};
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

const HELP: &str = "\
tsootr: the Tsootr toolchain (in development)

usage: tsootr <command> [arguments]

commands:
  audit --system [path]
                   list the system code of a package and of those it depends
                   on, with its `Safety:` texts; --std lists that of the
                   standard library, and --format json prints one JSON
                   object per line
  audit --caps [path]
                   list the capabilities that a program uses, and the
                   packages that can reach the system without one;
                   --bin, --target and --format json as for the others
  build [path]     check a package or a file, and write its executable to
                   target/debug (Linux on x86-64); --target none-x64
                   makes a program that runs without an operating
                   system, in target/none-x64/debug; --emit=obj writes an
                   object file for another linker, and --strip leaves out
                   what only a debugger needs; --bin NAME builds only
                   this binary of the package, and
                   --contracts=all|pub|none says which contract clauses
                   the program checks (default: all); --release makes a
                   program that checks no contract, in target/release
  check [path]     report every error of a package without building it (default:
                   the package of the current directory); --format json
                   prints one JSON object per error
  dump lir [path]  print the low-level code of a program, for working on
                   the compiler; --release prints what the optimiser
                   makes of it
  dump sir [path]  print the intermediate code of a package, for working on
                   the compiler
  expand <file>    print the code that derives generate for the types of a
                   file
  explain <code>   explain an error code, such as E0302
  fmt [paths]      format .tsr files (default: the current directory);
                   --check lists unformatted files and changes nothing
  new <name>       create a package in a new directory; --lib makes a
                   library instead of a program
  parse <file>     report syntax errors; --tree prints the syntax tree,
                   --doc parses a documentation example
  run [path] [-- args]
                   check a package or a file, and run its main function;
                   --contracts=all|pub|none says which contract clauses
                   are checked (default: all), and --bin NAME which
                   binary of the package runs
  test [filter]    run the tests of the package whose names contain the filter;
                   --integration includes those that need the outside world,
                   --cases N runs property tests for N inputs, and
                   --seed N or --seed random gives them other inputs,
                   --update-snapshots stores the snapshots that changed,
                   --json prints one JSON object per test
  test --docs [paths]
                   compile and run the code blocks of documentation (default:
                   the directories docs and examples)
  help             show this message
  version          show the version

The other commands of docs/reference/cli.md are added by later phases of
docs/internals/specs/development-plan.md.
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("help" | "--help" | "-h") => {
            print!("{HELP}");
            ExitCode::SUCCESS
        }
        Some("version" | "--version" | "-V") => {
            println!("tsootr {VERSION}");
            ExitCode::SUCCESS
        }
        Some("audit") => audit::run(&args[1..]),
        Some("build") => native::run(&args[1..]),
        Some("check") => check::run(&args[1..]),
        Some("dump") => dump::run(&args[1..]),
        Some("expand") => expand::run(&args[1..]),
        Some("new") => new::run(&args[1..]),
        Some("run") => run::run(&args[1..]),
        Some("test") => test::run(&args[1..]),
        Some("explain") => explain(args.get(1).map(String::as_str)),
        Some("parse") => parse(&args[1..]),
        Some("fmt") => format(&args[1..]),
        Some(other) => {
            eprintln!("error: unknown command `{other}`\n");
            eprint!("{HELP}");
            ExitCode::from(2)
        }
    }
}

/// `tsootr parse <file> [--tree] [--doc] [--format json]`
fn parse(args: &[String]) -> ExitCode {
    let flag = |name: &str| args.iter().any(|a| a == name);
    let json = args
        .windows(2)
        .any(|w| w[0] == "--format" && w[1] == "json");
    let files: Vec<&String> = args
        .iter()
        .enumerate()
        .filter(|(i, a)| !a.starts_with("--") && !(*i > 0 && args[i - 1] == "--format"))
        .map(|(_, a)| a)
        .collect();
    if files.is_empty() {
        eprintln!("error: `tsootr parse` needs a file");
        return ExitCode::from(2);
    }
    let mut map = SourceMap::new();
    let mut failed = false;
    for path in files {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("error: cannot read `{path}`: {e}");
                return ExitCode::from(2);
            }
        };
        let parse = if flag("--doc") {
            syntax::parse_doc_block(&text)
        } else {
            syntax::parse(&text)
        };
        if flag("--tree") {
            print!("{}", parse.sexp());
        }
        let file = map.add(path.as_str(), text);
        for e in &parse.errors {
            failed = true;
            let d = Diagnostic::error(
                base::diag::codes::E0002,
                Span::new(file, e.lo, e.hi),
                e.message.clone(),
            );
            if json {
                println!("{}", d.to_json(&map));
            } else {
                eprintln!("{}", d.render(&map));
            }
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// `tsootr fmt [--check] [paths]`
fn format(args: &[String]) -> ExitCode {
    let check = args.iter().any(|a| a == "--check");
    if let Some(bad) = args.iter().find(|a| a.starts_with("--") && *a != "--check") {
        eprintln!("error: unknown flag `{bad}` for `tsootr fmt`");
        return ExitCode::from(2);
    }
    let mut roots: Vec<std::path::PathBuf> = args
        .iter()
        .filter(|a| !a.starts_with("--"))
        .map(Into::into)
        .collect();
    if roots.is_empty() {
        roots.push(".".into());
    }
    let mut files = Vec::new();
    for root in &roots {
        if let Err(e) = collect_sources(root, &mut files) {
            eprintln!("error: cannot read `{}`: {e}", root.display());
            return ExitCode::from(2);
        }
    }
    files.sort();
    let mut map = SourceMap::new();
    let (mut failed, mut changed) = (false, 0);
    for path in &files {
        let name = path.display().to_string();
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("error: cannot read `{name}`: {e}");
                failed = true;
                continue;
            }
        };
        match fmt::format(&text) {
            Ok(out) if out == text => {}
            Ok(_) if check => {
                println!("{name}");
                changed += 1;
                failed = true;
            }
            Ok(out) => {
                if let Err(e) = std::fs::write(path, out) {
                    eprintln!("error: cannot write `{name}`: {e}");
                    failed = true;
                }
                changed += 1;
            }
            Err(errors) => {
                failed = true;
                let file = map.add(name.as_str(), text);
                for e in errors {
                    let span = Span::new(file, e.lo, e.hi);
                    eprintln!(
                        "{}",
                        Diagnostic::error(base::diag::codes::E0002, span, e.message).render(&map)
                    );
                }
            }
        }
    }
    if check && changed > 0 {
        eprintln!("{changed} file(s) aren't formatted; run `tsootr fmt`");
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// The `.tsr` files under `path`, skipping hidden directories and `target`,
/// which holds build output, except under `src`, where it is a module.
fn collect_sources(
    path: &std::path::Path,
    out: &mut Vec<std::path::PathBuf>,
) -> std::io::Result<()> {
    if path.is_file() {
        out.push(path.to_path_buf());
        return Ok(());
    }
    for entry in std::fs::read_dir(path)? {
        let p = entry?.path();
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if p.is_dir() {
            let is_module = || {
                let full = std::path::absolute(&p).unwrap_or_default();
                resolve::loader::find_package_root(&full)
                    .is_some_and(|root| full.starts_with(root.join("src")))
            };
            if !name.starts_with('.') && (name != "target" || is_module()) {
                collect_sources(&p, out)?;
            }
        } else if name.ends_with(".tsr") {
            out.push(p);
        }
    }
    Ok(())
}

fn explain(code: Option<&str>) -> ExitCode {
    let Some(text) = code else {
        eprintln!("error: `tsootr explain` needs an error code, such as E0302");
        return ExitCode::from(2);
    };
    match Code::parse(text) {
        Some(c) => {
            let info = c.info();
            println!("{} ({})\n\n{}", info.code, info.area, info.explanation);
            ExitCode::SUCCESS
        }
        None => {
            eprintln!("error: `{text}` is not a known error code");
            let prefix: String = text.trim().to_ascii_uppercase().chars().take(3).collect();
            let near: Vec<&str> = Code::all()
                .map(|c| c.as_str())
                .filter(|c| c.starts_with(&prefix))
                .collect();
            if !near.is_empty() {
                eprintln!("  help: codes starting with {prefix}: {}", near.join(", "));
            }
            ExitCode::FAILURE
        }
    }
}
