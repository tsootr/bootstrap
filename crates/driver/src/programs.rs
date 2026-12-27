//! The programs of a package: one for each `[[bin]]` of `tsootr.toml`, or the
//! one that `main` starts.

use db::Db;
use resolve::{Modules, PackageManifest, Pkg, WorkspaceInput};
use sir::FnRef;
use std::path::Path;
use types::ItemRef;

pub struct Program {
    /// That of the executable.
    pub name: String,
    pub main: FnRef,
}

/// The programs of the package at `path`, or only the one named `wanted`.
pub fn find(db: &Db, path: &Path, wanted: Option<&str>) -> Result<Vec<Program>, String> {
    let mut all = declared(db);
    if all.is_empty()
        && let Some(main) = comptime::find_main(db, Pkg::Local(0))
    {
        let name = name(db, path);
        // The last segment of a package's path.
        let name = name.rsplit('/').next().unwrap_or(&name).to_string();
        all.push(Program { name, main });
    }
    if all.is_empty() {
        return Err("the package has no `main` function\n  \
                    help: add `fn main() -> () { … }` to `src/main.tsr`"
            .into());
    }
    if let Some(wanted) = wanted {
        let names = names(&all);
        all.retain(|p| p.name == wanted);
        if all.is_empty() {
            return Err(format!("no binary `{wanted}`\n  help: there is {names}"));
        }
    }
    Ok(all)
}

/// The program to run or to print: there has to be one.
pub fn one(db: &Db, path: &Path, wanted: Option<&str>) -> Result<Program, String> {
    let mut all = find(db, path, wanted)?;
    match all.pop() {
        Some(p) if all.is_empty() => Ok(p),
        last => {
            all.extend(last);
            let msg = "the package has several binaries\n  help: choose one with `--bin`";
            Err(format!("{msg}: {}", names(&all)))
        }
    }
}

fn names(all: &[Program]) -> String {
    let names: Vec<String> = all.iter().map(|p| format!("`{}`", p.name)).collect();
    names.join(", ")
}

fn declared(db: &Db) -> Vec<Program> {
    let package = db.input::<WorkspaceInput>(&()).packages[0].clone();
    let modules = db.get::<Modules>(&Pkg::Local(0));
    let manifest = db.get::<PackageManifest>(&0);
    let program = |bin: &resolve::manifest::Bin| {
        let parent = bin.main.rsplit_once('/').map_or("", |(p, _)| p);
        let dir = package.join(parent);
        let module = modules.modules.iter().position(|m| m.dir == dir)?;
        Some(Program {
            name: bin.name.clone(),
            main: FnRef::Item(ItemRef {
                pkg: Pkg::Local(0),
                module: module as u32,
                name: "main".into(),
            }),
        })
    };
    manifest.manifest.bins.iter().filter_map(program).collect()
}

/// The name of the package, or of a file without one.
fn name(db: &Db, path: &Path) -> String {
    let manifest = db.get::<PackageManifest>(&0);
    let name = manifest.manifest.package.as_ref().map(|p| p.name.clone());
    let file = path.file_stem().map(|n| n.to_string_lossy().into_owned());
    let of_file = path.extension().is_some_and(|e| e == "tsr");
    match name.filter(|n| !n.is_empty()) {
        Some(n) if n != "main" || !of_file => n,
        _ => file.unwrap_or_default(),
    }
}

/// Takes `--bin name` or `--bin=name` out of the arguments before `--`.
pub fn take_bin(args: &mut Vec<String>) -> Result<Option<String>, String> {
    take_option(args, "--bin", "the name of a binary")
}

/// Takes an option with a value, such as `--target name` or `--target=name`,
/// out of the arguments before `--`. `what` is what the value has to be.
pub fn take_option(
    args: &mut Vec<String>,
    option: &str,
    what: &str,
) -> Result<Option<String>, String> {
    let end = args.iter().position(|a| a == "--").unwrap_or(args.len());
    let is_flag = |a: &String| {
        a.strip_prefix(option)
            .is_some_and(|r| r.is_empty() || r.starts_with('='))
    };
    let Some(at) = args[..end].iter().position(is_flag) else {
        return Ok(None);
    };
    let flag = args.remove(at);
    if let Some((_, name)) = flag.split_once('=') {
        return Ok(Some(name.to_string()));
    }
    match args.get(at) {
        Some(_) if at + 1 < end => Ok(Some(args.remove(at))),
        _ => Err(format!("write `{option}` with {what}")),
    }
}
