//! `tsootr dump sir [--raw] [path]`: the intermediate code of a package, for
//! working on the compiler. `--raw` shows it before the ownership pass.

use crate::{check, programs};
use base::source::SourceMap;
use db::Db;
use resolve::{Modules, Pkg, generated};
use std::path::Path;
use std::process::ExitCode;
use std::rc::Rc;

pub fn run(args: &[String]) -> ExitCode {
    if let [what, rest @ ..] = args
        && what == "lir"
    {
        let mut rest = rest.to_vec();
        let release = rest.iter().position(|a| a == "--release");
        let release = release.map(|n| rest.remove(n)).is_some();
        match (programs::take_bin(&mut rest), &rest[..]) {
            (Err(e), _) => {
                eprintln!("error: {e}");
                return ExitCode::from(2);
            }
            (Ok(bin), []) => return crate::native::dump(".", bin.as_deref(), release),
            (Ok(bin), [path]) if !path.starts_with('-') => {
                return crate::native::dump(path, bin.as_deref(), release);
            }
            _ => {}
        }
    }
    let raw = args.get(1).is_some_and(|a| a == "--raw");
    let rest = args.get(1 + raw as usize..).unwrap_or_default();
    let path = match (args.first().map(String::as_str), rest) {
        (Some("sir"), []) => ".",
        (Some("sir"), [path]) if !path.starts_with('-') => path,
        _ => {
            eprintln!(
                "error: expected `tsootr dump sir [--raw] [path]` or \
                       `tsootr dump lir [--release] [--bin name] [path]`"
            );
            return ExitCode::from(2);
        }
    };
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
    // Only a program without errors has SIR.
    let clean = loaded.diagnostics.is_empty()
        && (0..loaded.packages.len() as u32).all(|n| {
            !db.get::<ownck::PackageCheck>(&n)
                .iter()
                .any(|d| d.is_error())
        });
    if !clean {
        check::report(&db, &sources, &loaded, false);
        return ExitCode::FAILURE;
    }
    for n in 0..loaded.packages.len() as u32 {
        let pkg = Pkg::Local(n);
        for (m, module) in db.get::<Modules>(&pkg).modules.iter().enumerate() {
            let mut with_body = Vec::new();
            for file in &generated::with_generated(&db, &module.files) {
                let bodies = match raw {
                    true => {
                        let all = db.get::<sir::LowerFile>(file);
                        let all = all.0.iter().cloned();
                        all.map(|(id, body)| (id, body.map(Rc::new))).collect()
                    }
                    false => db.get::<ownck::OwnFile>(file).bodies.clone(),
                };
                for (id, body) in &bodies {
                    with_body.push(id.clone());
                    match body {
                        Ok(f) => println!("{}", sir::print(&db, f)),
                        Err(u) => {
                            let at = generated::origin(&db, u.span);
                            let file = sources.file(at.file);
                            let line = file.line_col(at.lo).line;
                            println!("// {}:{line}: not supported yet: {}", file.path, u.what);
                            if let Some(f) = sir::declare(&db, id) {
                                println!("{}", sir::print(&db, &f));
                            }
                        }
                    }
                }
            }
            // Methods of traits without a body.
            for id in sir::declare::module_functions(&db, pkg, m as u32) {
                if !with_body.contains(&id)
                    && let Some(f) = sir::declare(&db, &id)
                {
                    println!("{}", sir::print(&db, &f));
                }
            }
        }
    }
    ExitCode::SUCCESS
}
