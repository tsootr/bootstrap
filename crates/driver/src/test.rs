//! `tsootr test [filter]`: checks the package of the current directory and
//! runs its tests with the interpreter.

use crate::check;
use base::source::SourceMap;
use corpus::Corpus;
use db::Db;
use resolve::Pkg;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;
use testrun::docs::{self, DocOptions};
use testrun::{Options, Runner, Status, report};

/// Flags of the reference that a later step of the compiler adds.
const LATER: &[&str] = &[
    "--explore",
    "--coverage",
    "--mutate",
    "--leaks",
    "--gpu",
    "-j",
];

/// What the command line asks for.
#[derive(Default)]
struct Args {
    options: Options,
    json: bool,
    /// The pages to check, for `--docs`.
    docs: Option<Vec<PathBuf>>,
}

pub fn run(args: &[String]) -> ExitCode {
    match parse(args).and_then(test) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::from(2)
        }
    }
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut out = Args::default();
    let o = &mut out.options;
    o.ci = std::env::var_os("CI").is_some();
    let mut args = args.iter();
    while let Some(a) = args.next() {
        let name = a.split('=').next().unwrap_or(a);
        match a.as_str() {
            "--docs" => out.docs = Some(out.docs.unwrap_or_default()),
            "--json" => out.json = true,
            "--integration" => o.integration = true,
            "--update-snapshots" => o.update_snapshots = true,
            "--sys-check" => o.sys_check = Some(true),
            "--no-sys-check" => o.sys_check = Some(false),
            // The interpreter always runs tasks in a fixed order.
            "--deterministic" => {}
            _ if name == "--cases" || name == "--seed" => {
                let value = match a.split_once('=') {
                    Some((_, v)) => Some(v),
                    None => args.next().map(String::as_str),
                };
                let n = value.and_then(|v| v.parse::<u32>().ok());
                match (name, value, n) {
                    ("--cases", _, Some(n)) if n > 0 => o.cases = Some(n),
                    ("--seed", _, Some(n)) => o.seed = n.into(),
                    ("--seed", Some("random"), _) => o.seed = random(),
                    ("--cases", ..) => {
                        return Err("write `--cases` with a number, like `--cases 1000`".into());
                    }
                    _ => return Err("write `--seed` with a number, or `--seed random`".into()),
                }
            }
            _ if name == "--contracts" => o.contracts = crate::run::contracts(a)?,
            _ if LATER.contains(&name) => {
                return Err(format!("`tsootr test` doesn't support `{name}` yet"));
            }
            _ if a.starts_with('-') => {
                return Err(format!("unknown flag `{a}` for `tsootr test`"));
            }
            _ if let Some(paths) = &mut out.docs => paths.push(a.into()),
            _ if o.filter.is_some() => {
                return Err("`tsootr test` takes one filter".into());
            }
            _ => o.filter = Some(a.clone()),
        }
    }
    if let Some(paths) = &mut out.docs {
        // A path may come before the flag.
        paths.extend(out.options.filter.take().map(PathBuf::from));
    }
    Ok(out)
}

/// A seed that is another one on each run.
fn random() -> i64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let nanos = now.map_or(0, |d| d.subsec_nanos() ^ d.as_secs() as u32);
    i64::from(nanos.max(1))
}

/// Checks the code blocks of the pages in `paths`; returns whether all of
/// them passed.
fn check_docs(mut paths: Vec<PathBuf>, options: &Options, json: bool) -> Result<bool, String> {
    if paths.is_empty() {
        paths = vec!["docs".into(), "examples".into()];
        paths.retain(|p| p.is_dir());
    }
    if paths.is_empty() {
        return Err("there is no directory `docs` or `examples` here".into());
    }
    let root = std::env::current_dir().map_err(|e| e.to_string())?;
    for p in &paths {
        let known = p.extension().is_some_and(|e| e == "md" || e == "tsr");
        match std::fs::metadata(p) {
            Err(e) => return Err(format!("cannot read `{}`: {e}", p.display())),
            Ok(m) if m.is_file() && !known => {
                return Err(format!("`{}` isn't a `.md` or `.tsr` file", p.display()));
            }
            Ok(_) => {}
        }
    }
    let corpus = Corpus::load_paths(&root, &paths).map_err(|e| e.to_string())?;
    let std_dir = check::std_dir();
    let checks = DocOptions {
        root: &root,
        std: check::std_source(std_dir.as_deref()),
        contracts: options.contracts,
        threads: std::thread::available_parallelism().map_or(1, |n| n.get().min(8)),
        native: false,
    };
    let start = Instant::now();
    let all = docs::check(&corpus, &checks, &|blocks| match json {
        true => blocks
            .iter()
            .for_each(|b| println!("{}", report::block_json(b))),
        false => print!("{}", report::page(blocks)),
    });
    if !json {
        for b in &all {
            let text = report::block_details(b);
            if !text.is_empty() {
                println!("\n{}", text.trim_end());
            }
        }
        match all.is_empty() {
            true => println!("no blocks to check"),
            false => println!("\n{}", report::docs_summary(&all, start.elapsed())),
        }
    }
    Ok(all.iter().all(|b| b.failures.is_empty()))
}

/// Whether every test passed.
fn test(args: Args) -> Result<bool, String> {
    let Args {
        mut options,
        json,
        docs,
    } = args;
    if let Some(paths) = docs {
        return check_docs(paths, &options, json);
    }
    let mut db = Db::new();
    comptime::install(&db);
    let mut sources = SourceMap::new();
    let loaded = check::load(&mut db, &mut sources, Path::new("."))?;
    if !check::quiet(&db, &sources, &loaded, json) {
        return Ok(false);
    }
    testrun::prepare(&db);
    // Tests run in the directory of the package. The paths of the sources
    // stay relative to this one.
    let here = std::env::current_dir().map_err(|e| e.to_string())?;
    if let Some(dir) = loaded.packages.first().filter(|d| **d != here) {
        std::env::set_current_dir(dir)
            .map_err(|e| format!("cannot enter `{}`: {e}", dir.display()))?;
        options.root = here;
    }
    let start = Instant::now();
    let filter = options.filter.clone();
    let mut runner = Runner::new(&db, &sources, options);
    let tests = runner.tests(Pkg::Local(0));
    let width = tests.iter().map(|t| t.name.chars().count()).max();
    let width = width.unwrap_or(0).min(60);
    let mut all = Vec::new();
    for t in &tests {
        for o in runner.run(t) {
            match json {
                true => println!("{}", report::json(&o, &sources)),
                false => println!("{}", report::line(&o, width)),
            }
            all.push(o);
        }
    }
    let time = start.elapsed();
    if !json {
        for o in &all {
            let text = report::details(o, &sources);
            if !text.is_empty() {
                println!("\n{}", text.trim_end());
            }
        }
        match all.is_empty() {
            true => match &filter {
                Some(f) => println!("no tests to run: no name contains `{f}`"),
                None => println!("no tests to run"),
            },
            false => println!("\n{}", report::summary(&all, time)),
        }
    }
    match runner.stored() {
        0 => {}
        1 => eprintln!("stored 1 snapshot"),
        n => eprintln!("stored {n} snapshots"),
    }
    if runner.only {
        eprintln!("only the tests with `@only` ran");
    }
    Ok(all.iter().all(|o| o.status != Status::Failed))
}
