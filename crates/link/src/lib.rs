//! Writes a program as an ELF file for Linux on x86-64: an executable, or an
//! object file for another linker.

mod dwarf;
mod elf;
mod executable;
mod object;

use comptime::Machine;
use comptime::run::Fault;
use db::Db;
pub use dwarf::{Debug, sections as debug_sections};
pub use executable::{executable, with_debug};
use lir::Refused;
pub use object::object;
use resolve::{PackageManifest, WorkspaceInput};
use sir::FnRef;

/// What to write.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Emit {
    Executable,
    Object,
}

/// Why a program can't be built.
#[derive(Debug)]
pub enum Failed {
    /// Compiled code doesn't support these parts of the program yet.
    Refused(Vec<Refused>),
    /// The compilation of its constants, or of the whole program, stopped.
    Fault(Fault),
}

/// The LIR of the program that starts with `main`.
pub fn lir_of(m: &mut Machine<'_>, main: &FnRef) -> Result<lir::Program, Failed> {
    let p = mono::collect(m, main).map_err(Failed::Fault)?;
    lir::lower(m, &p).map_err(Failed::Refused)
}

/// Whether a package may declare C functions.
pub fn uses_c(db: &Db) -> bool {
    let packages = db.input::<WorkspaceInput>(&()).packages.len() as u32;
    (0..packages).any(|n| db.get::<PackageManifest>(&n).manifest.interop_c)
}

/// The LIR of the program that starts with `main`, if it can call a C function:
/// only a compiled program can do that.
pub fn lir_with_c(m: &mut Machine<'_>, main: &FnRef) -> Option<Result<lir::Program, Failed>> {
    if !uses_c(m.db) {
        return None;
    }
    match mono::collect(m, main) {
        Ok(p) if p.c_fns.is_empty() => None,
        Ok(p) => Some(lir::lower(m, &p).map_err(Failed::Refused)),
        Err(f) => Some(Err(Failed::Fault(f))),
    }
}

/// The file for the program that starts with `main`. With `strip`, nothing in
/// it is for a debugger.
pub fn build(
    m: &mut Machine<'_>,
    main: &FnRef,
    emit: Emit,
    strip: bool,
) -> Result<Vec<u8>, Failed> {
    let lir = lir_of(m, main)?;
    Ok(file_of(m, lir, emit, strip))
}

/// The file for a program.
pub fn file_of(m: &mut Machine<'_>, lir: lir::Program, emit: Emit, strip: bool) -> Vec<u8> {
    m.forget_bodies();
    let mut code = cg_fast::compile(&lir);
    drop(lir);
    let debug = match strip {
        true => {
            // Another linker needs this one.
            code.symbols.retain(|f| f.name == "_start");
            Vec::new()
        }
        false => debug_sections(m, &code),
    };
    match emit {
        Emit::Executable => with_debug(&code, &debug),
        Emit::Object => object(&code, &debug),
    }
}
