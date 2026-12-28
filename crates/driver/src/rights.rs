//! `tsootr audit --caps [path] [--bin name] [--target name]
//! [--format text|json]`: the capabilities of a program, and the packages
//! that can reach the system without one.

use crate::audit::json_text;
use crate::native::{self, Names, with_programs};
use crate::programs::{self, Program};
use base::diag::Diagnostic;
use base::source::SourceMap;
use db::Db;
use link::Failed;
use link::rights::{Use, body, declared, used};
use resolve::manifest::Manifest;
use resolve::{PackageManifest, WorkspaceInput, loader};
use std::cell::Cell;
use std::path::Path;
use std::process::ExitCode;
use std::rc::Rc;
use types::builtins::STD_CAPABILITIES;

pub fn run(args: &[String]) -> ExitCode {
    let mut args = args.to_vec();
    args.retain(|a| a != "--caps");
    let mut options = || {
        let bin = programs::take_bin(&mut args)?;
        let target = programs::take_option(&mut args, "--target", "a target")?;
        let target = target.map(|t| native::is_bare(&t)).transpose()?;
        let format = programs::take_option(&mut args, "--format", "`text` or `json`")?;
        let json = match format.as_deref() {
            Some("json") => true,
            Some("text") | None => false,
            _ => return Err("`--format` takes `text` or `json`".to_string()),
        };
        if let Some(flag) = args.iter().find(|a| a.starts_with('-')) {
            return Err(match flag.as_str() {
                "--system" => "`tsootr audit` lists either `--system` or `--caps`".into(),
                _ => format!("unknown flag `{flag}` for `tsootr audit --caps`"),
            });
        }
        if args.len() > 1 {
            return Err("`tsootr audit` takes one path".into());
        }
        let path = args.first().map_or(".", String::as_str).to_string();
        Ok((bin, target, json, path))
    };
    let (bin, target, json, path) = match options() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let left = Cell::new(0);
    let find = |db: &Db| {
        let all = programs::find(db, Path::new(&path), bin.as_deref())?;
        left.set(all.len());
        Ok(all)
    };
    with_programs(&path, Names::FromHere, find, |m, sources, p| {
        let bare = target.unwrap_or_else(|| native::only_bare(m.db));
        let main = body(m.db, &p.main)?;
        if bare {
            link::bare::program(m.db, &p.main).map_err(Failed::Errors)?;
            let errors: Vec<Diagnostic> = link::bare::capabilities(m.db, &main);
            if !errors.is_empty() {
                return Err(Failed::Errors(errors));
            }
        }
        let full = Path::new(&path).canonicalize().ok();
        let listed = Listed {
            in_package: full.is_some_and(|p| loader::find_package_root(&p).is_some()),
            target: match bare {
                true => link::bare::NONE_X64,
                false => native::LINUX_X64,
            },
            declared: declared(m.db, &p.main)
                .map(|all| all.iter().map(|c| c.name.clone()).collect()),
            used: used(m.db, &main),
        };
        match json {
            true => listed.print_json(m.db, sources, p),
            false => listed.print_text(m.db, sources, p),
        }
        left.set(left.get() - 1);
        if left.get() == 0 {
            print_packages(m.db, json);
        }
        Ok(ExitCode::SUCCESS)
    })
}

/// The capabilities of a program.
struct Listed {
    /// The program isn't a single file.
    in_package: bool,
    target: &'static str,
    /// Those that the clause of `main` names, if it has one.
    declared: Option<Vec<Rc<str>>>,
    used: Vec<Use>,
}

fn manifest(db: &Db, n: u32) -> Rc<resolve::LoadedManifest> {
    db.get::<PackageManifest>(&n)
}

/// The path and the version of a package.
fn named(m: &Manifest) -> Option<(&str, &str)> {
    let p = m.package.as_ref().filter(|p| !p.name.is_empty())?;
    Some((&p.name, &p.version))
}

impl Listed {
    /// Every capability that is declared or used, in the order of `Std`.
    fn all(&self) -> impl Iterator<Item = (&'static str, bool, Option<&Use>)> {
        STD_CAPABILITIES.iter().filter_map(|name| {
            let named = self.declared.iter().flatten().any(|c| **c == **name);
            let used = self.used.iter().find(|u| *u.cap.name == **name);
            (named || used.is_some()).then_some((*name, named, used))
        })
    }

    fn print_text(&self, db: &Db, sources: &SourceMap, p: &Program) {
        let own = manifest(db, 0);
        let package = named(&own.manifest).filter(|_| self.in_package);
        let package = package.map(|(name, version)| format!("{name} {version}, "));
        println!(
            "{}program {} for {}",
            package.unwrap_or_default(),
            p.name,
            self.target
        );
        let width = self.all().map(|c| c.0.len()).max().unwrap_or(0);
        for (name, _, used) in self.all() {
            let how = match used {
                None => "declared, not used".to_string(),
                Some(u) => {
                    let (file, line) = place(db, sources, u);
                    let through = u.through.map(|n| manifest(db, n));
                    let through = through.as_ref().and_then(|m| named(&m.manifest));
                    let through = through.map_or(String::new(), |t| format!(", through {}", t.0));
                    format!("{file}:{line}{through}")
                }
            };
            println!("  {name:width$}  {how}");
        }
        if self.used.is_empty() && self.declared.is_none() {
            println!("  uses no capability");
        }
        if self.declared.is_none() && !self.used.is_empty() {
            let names: Vec<&str> = self.all().map(|c| c.0).collect();
            println!(
                "  `main` has no `with` clause; this one is enough: `with {}`",
                names.join(", ")
            );
        }
        println!();
    }

    fn print_json(&self, db: &Db, sources: &SourceMap, p: &Program) {
        for (name, declared, used) in self.all() {
            let place = used.map(|u| place(db, sources, u));
            let through = used.and_then(|u| u.through).map(|n| manifest(db, n));
            let through = through.as_ref().and_then(|m| named(&m.manifest));
            println!(
                "{{\"kind\":\"capability\",\"program\":{},\"target\":\"{}\",\"name\":\"{name}\",\"declared\":{declared},\"used\":{},\"file\":{},\"line\":{},\"through\":{}}}",
                json_text(&p.name),
                self.target,
                used.is_some(),
                place.as_ref().map_or("null".into(), |p| json_text(&p.0)),
                place.as_ref().map_or("null".into(), |p| p.1.to_string()),
                through.map_or("null".into(), |t| json_text(t.0)),
            );
        }
    }
}

/// The file and the line of the first use.
fn place(db: &Db, sources: &SourceMap, u: &Use) -> (String, u32) {
    let at = resolve::generated::origin(db, u.span);
    let file = sources.file(at.file);
    (file.path.to_string(), file.line_col(at.lo).line)
}

/// The packages of the program whose code the compiler can't check.
fn print_packages(db: &Db, json: bool) {
    let ws = db.input::<WorkspaceInput>(&());
    let mut lines = Vec::new();
    for n in (0..ws.packages.len() as u32).filter(|n| ws.way(0, *n).is_some()) {
        let m = manifest(db, n);
        let (system, c) = (m.manifest.system_code, m.manifest.interop_c);
        let Some((name, version)) = named(&m.manifest).filter(|_| system || c) else {
            continue;
        };
        if json {
            println!(
                "{{\"kind\":\"package\",\"package\":{},\"version\":{},\"system_code\":{system},\"c\":{c}}}",
                json_text(name),
                json_text(version),
            );
            continue;
        }
        let has = match (system, c) {
            (true, true) => "system code, functions of C",
            (true, false) => "system code",
            _ => "functions of C",
        };
        lines.push((format!("{name} {version}"), has));
    }
    if json {
        return;
    }
    if lines.is_empty() {
        println!("no package can reach the system without a capability");
        return;
    }
    println!("packages that can reach the system without a capability:");
    let width = lines.iter().map(|l| l.0.len()).max().unwrap_or(0);
    for (name, has) in lines {
        println!("  {name:width$}  {has}");
    }
}
