//! `tsootr expand <file>`: the code that derives generate for the types of a
//! file.

use crate::check;
use base::source::{FileId, SourceMap};
use comptime::shown::shown;
use db::Db;
use resolve::{Modules, ParseFile, Pkg};
use std::path::Path;
use std::process::ExitCode;

pub fn run(args: &[String]) -> ExitCode {
    let [path] = args else {
        eprintln!("error: expected `tsootr expand <file>`");
        return ExitCode::from(2);
    };
    let path = Path::new(path);
    if !path.is_file() {
        eprintln!("error: `{}` isn't a file", path.display());
        return ExitCode::from(2);
    }
    let mut db = Db::new();
    comptime::install(&db);
    let mut sources = SourceMap::new();
    let loaded = match check::load(&mut db, &mut sources, path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let Some(file) = find(&db, &sources, loaded.packages.len() as u32, path) else {
        eprintln!("error: `{}` isn't part of its package", path.display());
        return ExitCode::from(2);
    };
    if db.get::<ParseFile>(&file).parse.errors.is_empty() {
        print(&db, file);
    }
    // The code is most useful when something is wrong with it.
    match check::quiet(&db, &sources, &loaded, false) {
        true => ExitCode::SUCCESS,
        false => ExitCode::FAILURE,
    }
}

fn print(db: &Db, file: FileId) {
    let mut first = true;
    for s in shown(db, file) {
        if !std::mem::take(&mut first) {
            println!();
        }
        let how = if s.built_in {
            ", built into the compiler, does the same as this code"
        } else {
            ""
        };
        let what = match &*s.derive {
            resolve::generated::REPR => "@repr(Int)".to_string(),
            name => format!("@derive({name})"),
        };
        println!("// {what} on `{}`{how}", s.on);
        match fmt::format(&s.code) {
            Ok(text) => print!("{text}"),
            Err(_) => println!("{}", s.code.trim()),
        }
    }
}

/// The file at `path` among those of the loaded packages.
fn find(db: &Db, sources: &SourceMap, packages: u32, path: &Path) -> Option<FileId> {
    let full = path.canonicalize().ok()?;
    let mut files = (0..packages).flat_map(|n| {
        let tree = db.get::<Modules>(&Pkg::Local(n));
        let all = tree.modules.iter();
        let all = all.flat_map(|m| m.files.iter().chain(&m.test_files).copied());
        all.collect::<Vec<_>>()
    });
    files.find(|f| {
        let shown = Path::new(&sources.file(*f).path);
        shown.canonicalize().is_ok_and(|p| p == full)
    })
}
