//! Checks a small package and gives what the ownership pass finds.

use base::diag::Diagnostic;
use base::source::SourceMap;
use db::Db;
use ownck::OwnFile;
use resolve::{Modules, Pkg, loader};
use sir::{print, verify};
use std::sync::atomic::{AtomicU32, Ordering};

/// Declarations that the sources share.
const SHARED: &str = r#"
@derive(Error, Debug, Copy)
enum Low { @{ msg: "gone" } Gone }

/// A type without `Copy`.
struct File { name: Str }
struct Pair { left: File, right: File, n: Int }

/// Destroying it runs code.
struct Guard { name: Str }
impl Drop for Guard { fn drop(mut self) -> () { log(self.name); } }

fn log(s: Str) -> () {}
fn low() -> Int fails Low { 1 }
fn file(name: Str) -> File => File { name: name.copy() };
fn open(name: Str) -> File fails Low => file(name);
fn keep(own f: File) -> () {}
fn save(own s: Str) -> () {}
fn look(f: File) -> Bool => f.name == "";
fn fill(mut f: File) -> () { f.name = "x"; }
fn both(mut a: File, mut b: File) -> () {}
fn mixed(mut a: File, b: File) -> () {}
fn guarded() -> Guard => Guard { name: "g" };
"#;

/// The messages about `source`, and the owned form of its functions, each
/// verified.
pub fn own(source: &str) -> (Vec<String>, String) {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("tsootr-ownck-{}-{n}", std::process::id()));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let manifest = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n";
    std::fs::write(dir.join("tsootr.toml"), manifest).unwrap();
    std::fs::write(dir.join("src/shared.tsr"), SHARED).unwrap();
    std::fs::write(dir.join("src/test.tsr"), source).unwrap();
    let (mut db, mut sources) = (Db::new(), SourceMap::new());
    let std = base::folders::repo().join("std");
    loader::load(&mut db, &mut sources, &dir, Some(&std), &dir).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let checked = db.get::<types::PackageCheck>(&0);
    let render = |d: &Diagnostic| d.render(&sources);
    let checked: Vec<String> = checked
        .iter()
        .filter(|d| d.is_error())
        .map(render)
        .collect();
    assert!(checked.is_empty(), "{}", checked.join("\n"));
    let (mut found, mut text) = (Vec::new(), String::new());
    for f in db
        .get::<Modules>(&Pkg::Local(0))
        .modules
        .iter()
        .flat_map(|m| &m.files)
    {
        let owned = db.get::<OwnFile>(f);
        // The lints have tests of their own.
        let errors = owned.diagnostics.iter().filter(|d| d.is_error());
        found.extend(errors.map(render));
        for (_, body) in &owned.bodies {
            let f = body
                .as_ref()
                .unwrap_or_else(|u| panic!("unsupported: {}", u.what));
            if f.stage != sir::Stage::Owned {
                continue;
            }
            let shown = print(&db, f);
            let wrong = verify(&db, f);
            assert!(wrong.is_empty(), "{}\n{shown}", wrong.join("\n"));
            if sources.file(f.span.file).path.ends_with("test.tsr") {
                text.push_str(&shown);
                text.push('\n');
            }
        }
    }
    (found, text)
}
