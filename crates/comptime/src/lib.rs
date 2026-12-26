//! The interpreter: runs the owned SIR of a program
//! (`docs/internals/specs/sir.md`, running SIR).
//!
//! - [`value`] and [`memory`]: values, paths to storage, and the heap.
//! - [`instance`]: which body a call runs, for concrete types.
//! - [`run`]: the loop over the instructions.
//! - [`tasks`]: tasks that take turns, and the scopes they belong to.
//! - [`unwind`]: destroying values, and panics.
//! - [`constant`]: code that runs during compilation.
//! - [`ending`]: how a run ended, as text.
//! - [`testing`]: what a test found out.
//! - [`expand`]: runs the derives.
//! - [`shown`]: the generated code as text.
//! - [`builtin`]: the functions the compiler implements.

pub mod builtin;
pub mod constant;
pub mod ending;
pub mod expand;
pub mod instance;
pub mod memory;
pub mod run;
pub mod shown;
pub mod tasks;
pub mod testing;
pub mod unwind;
pub mod value;

use db::Db;
use resolve::{ItemKind, ModuleItems, Modules, Pkg};
use sir::FnRef;
use types::ItemRef;

pub use constant::{PackageCheck, RunsInFile, install, running_errors};
pub use run::{Ending, Fault, Line, Machine, Output, Panic, Why};

/// The function `main` of a package.
pub fn find_main(db: &Db, pkg: Pkg) -> Option<FnRef> {
    let n = db.get::<Modules>(&pkg).modules.len() as u32;
    let has = |module: &u32| {
        let items = db.get::<ModuleItems>(&(pkg, *module));
        let mut all = items.items.iter();
        all.any(|i| &*i.decl.name == "main" && i.decl.kind == ItemKind::Fn)
    };
    Some(FnRef::Item(ItemRef {
        pkg,
        module: (0..n).find(has)?,
        name: "main".into(),
    }))
}
