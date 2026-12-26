//! The standard library: it has no errors, every body has SIR, and every
//! built-in function has code.

mod common;

use base::source::SourceMap;
use comptime::builtin;
use db::Db;
use resolve::{Modules, Pkg, loader};
use types::CheckFile;

#[test]
fn std_is_complete() {
    let dir = std::env::temp_dir().join(format!("tsootr-std-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("empty.tsr");
    std::fs::write(&path, "fn main() -> () {}\n").unwrap();
    let (mut db, mut sources) = (Db::new(), SourceMap::new());
    comptime::install(&db);
    let std = common::std_dir();
    let from = loader::StdSource::Dir(&std);
    loader::load_file(&mut db, &mut sources, &path, from, &dir).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let mut wrong: Vec<String> = Vec::new();
    let types = db.get::<types::CheckDiagnostics>(&Pkg::Std);
    wrong.extend(types.iter().map(|d| d.render(&sources)));
    for (n, m) in db.get::<Modules>(&Pkg::Std).modules.iter().enumerate() {
        for f in &m.files {
            wrong.extend(
                db.get::<CheckFile>(f)
                    .diagnostics
                    .iter()
                    .map(|d| d.render(&sources)),
            );
            if !wrong.is_empty() {
                continue;
            }
            let owned = db.get::<ownck::OwnFile>(f);
            wrong.extend(owned.diagnostics.iter().map(|d| d.render(&sources)));
            for (_, body) in &owned.bodies {
                match body {
                    Err(u) => {
                        let file = sources.file(*f);
                        let at = &file.text[u.span.lo as usize..u.span.hi as usize];
                        wrong.push(format!("{}: {}: {at}", file.path, u.what));
                    }
                    Ok(b) => wrong.extend(sir::verify(&db, b)),
                }
            }
        }
        for func in sir::declare::module_functions(&db, Pkg::Std, n as u32) {
            if builtin::is_builtin(&db, &func) && !builtin::has_code(&db, &func) {
                wrong.push(format!("no code for `{}`", builtin::key(&db, &func)));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
