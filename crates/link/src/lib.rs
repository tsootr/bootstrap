//! Writes a program as an ELF file for Linux on x86-64: an executable, or an
//! object file for another linker.

pub mod bare;
mod dwarf;
mod elf;
mod executable;
mod no_alloc;
mod object;
pub mod rights;

use base::diag::{DiagId, Diagnostic, Severity, codes};
use comptime::Machine;
use comptime::run::Fault;
use db::Db;
pub use dwarf::{Debug, sections as debug_sections};
pub use executable::{executable, with_debug};
use lir::Refused;
pub use object::object;
use resolve::manifest::Image;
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
    /// The program doesn't fit the target.
    Errors(Vec<Diagnostic>),
    /// The compilation of its constants, or of the whole program, stopped.
    Fault(Fault),
}

/// The LIR of the program that starts with `main`.
pub fn lir_of(m: &mut Machine<'_>, main: &FnRef) -> Result<lir::Program, Failed> {
    let p = mono::collect(m, main).map_err(Failed::Fault)?;
    lower(m, &p)
}

fn lower(m: &mut Machine<'_>, p: &mono::Program) -> Result<lir::Program, Failed> {
    let lir = lir::lower(m, p).map_err(Failed::Refused)?;
    must_be_right(&lir);
    let mut errors = match m.bare {
        Some(_) => bare::check(m, p, &lir),
        None => {
            let mut all = bare::start_value(m.db, p);
            all.extend(bare::instructions(p, &lir));
            all
        }
    };
    errors.extend(no_alloc::check(m.db, p, &lir));
    match errors.is_empty() {
        true => Ok(lir),
        false => Err(Failed::Errors(errors)),
    }
}

/// Stops a debug build of the compiler when the stage before made wrong LIR.
fn must_be_right(lir: &lir::Program) {
    if cfg!(debug_assertions)
        && let Some(e) = lir::verify(lir).first()
    {
        panic!("a mistake in the compiler: wrong LIR: {e}");
    }
}

/// Whether a package may declare C functions.
pub fn uses_c(db: &Db) -> bool {
    let packages = db.input::<WorkspaceInput>(&()).packages.len() as u32;
    (0..packages).any(|n| db.get::<PackageManifest>(&n).manifest.interop_c)
}

/// Whether a package may contain system code.
pub fn uses_system(db: &Db) -> bool {
    let packages = db.input::<WorkspaceInput>(&()).packages.len() as u32;
    (0..packages).any(|n| db.get::<PackageManifest>(&n).manifest.system_code)
}

/// Whether the program has a value whose fields share their place.
fn has_overlay(db: &Db, p: &mono::Program) -> bool {
    p.funcs.iter().any(|f| {
        let f = &f.code.f;
        let locals = f.locals.iter().map(|l| l.ty);
        let mut all = locals.chain(f.values.iter().map(|v| v.ty));
        all.any(|t| types::layout::is_overlay(db, t))
    })
}

/// Whether a function outside the standard library calls one of `std/sys`.
fn calls_system(db: &Db, p: &mono::Program) -> bool {
    let in_sys = |f: &FnRef| match f {
        FnRef::Item(i) => types::system::is_sys(db, i.pkg, i.module),
        FnRef::Method { imp, .. } => types::system::is_sys(db, imp.pkg, imp.module),
        _ => false,
    };
    let own = p.funcs.iter().filter(|f| !f.code.std);
    own.flat_map(|f| f.calls.values()).any(|c| match c {
        mono::Called::Builtin(b) => types::builtins::SYSTEM.contains(&&*b.name),
        mono::Called::Func(id) => in_sys(&p.funcs[*id].code.f.id),
        _ => false,
    })
}

/// The LIR of the program that starts with `main`, if it can call a C function
/// or contains system code: only a compiled program can do that. Also if it
/// has a function that can't allocate, which only this looks at.
pub fn lir_if_needed(m: &mut Machine<'_>, main: &FnRef) -> Option<Result<lir::Program, Failed>> {
    let marks = no_alloc::may_have_marks(m.db, main);
    if !marks && !uses_c(m.db) && !uses_system(m.db) {
        return None;
    }
    match mono::collect(m, main) {
        Ok(p) if marks && no_alloc::has_marks(m.db, &p) => Some(lower(m, &p)),
        Ok(p) if p.c_fns.is_empty() && !calls_system(m.db, &p) && !has_overlay(m.db, &p) => None,
        Ok(p) => Some(lower(m, &p)),
        Err(f) => Some(Err(Failed::Fault(f))),
    }
}

/// How to build a program.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Options {
    pub emit: Emit,
    /// Nothing in the file is for a debugger.
    pub strip: bool,
    /// The optimiser runs.
    pub release: bool,
}

/// The file for the program that starts with `main`, and warnings about what a
/// release shouldn't have.
pub fn build(
    m: &mut Machine<'_>,
    main: &FnRef,
    options: Options,
) -> Result<(Vec<u8>, Vec<Diagnostic>), Failed> {
    let p = mono::collect(m, main).map_err(Failed::Fault)?;
    let lir = lower(m, &p)?;
    let warnings = match options.release {
        true => unfinished(m.db, &p),
        false => Vec::new(),
    };
    drop(p);
    Ok((file_of(m, lir, options)?, warnings))
}

/// A warning for each `todo()` that the program can reach.
fn unfinished(db: &Db, p: &mono::Program) -> Vec<Diagnostic> {
    let todo = types::lower::prelude_item(db, "todo").map(|t| FnRef::Item(t.0));
    let mut places = Vec::new();
    for f in p.funcs.iter().filter(|f| !f.code.std) {
        let blocks = f.code.f.blocks.iter().zip(&f.live);
        for i in blocks.filter(|b| *b.1).flat_map(|b| &b.0.insts) {
            if let Some(mono::Called::Func(id)) = i.result.and_then(|r| f.calls.get(&r))
                && Some(&p.funcs[*id].code.f.id) == todo.as_ref()
            {
                places.push(i.span);
            }
        }
    }
    places.sort_by_key(|s| (s.file, s.lo));
    // Each list of types has a copy of its function.
    places.dedup();
    let msg = "the program can reach this unfinished code";
    let warning = |at| Diagnostic::new(Severity::Warning, None, Some(at), msg);
    places.into_iter().map(warning).collect()
}

/// What a release build does with a program that was checked.
pub fn optimise(lir: &mut lir::Program) {
    opt::optimise(lir);
    must_be_right(lir);
}

/// The machine code of a program. With `release`, the optimiser runs first.
pub fn compile(mut lir: lir::Program, release: bool) -> cg_fast::Code {
    if release {
        optimise(&mut lir);
    }
    cg_fast::compile(&lir, release)
}

/// The file for a program.
pub fn file_of(
    m: &mut Machine<'_>,
    lir: lir::Program,
    options: Options,
) -> Result<Vec<u8>, Failed> {
    let Options {
        emit,
        strip,
        release,
    } = options;
    m.forget_bodies();
    let mut code = compile(lir, release);
    if let Some(b) = &m.bare {
        let start = b.image.address - b.code_start();
        if start + executable::size_in_memory(&code) > Image::LOW_END {
            let msg = "the program doesn't fit between its address and the end of the 2 GiB";
            let help = "choose a lower `address` in the section `[image]` of `tsootr.toml`";
            let id = Some(DiagId::Code(codes::E1204));
            let d = Diagnostic::new(Severity::Error, id, None, msg).help(help);
            return Err(Failed::Errors(vec![d]));
        }
    }
    let debug = match strip {
        true => {
            // Another linker needs this one.
            code.symbols.retain(|f| f.name == "_start");
            Vec::new()
        }
        false => debug_sections(m, &code),
    };
    Ok(match emit {
        Emit::Executable => match &m.bare {
            Some(b) => executable::at_image(&code, &debug, &b.image),
            None => with_debug(&code, &debug),
        },
        Emit::Object => object(&code, &debug),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg_attr(not(debug_assertions), ignore = "only debug builds check")]
    #[should_panic(expected = "a mistake in the compiler: wrong LIR: ")]
    fn wrong_lir() {
        let mut p = lir::Program::default();
        let mut f = lir::Func::default();
        let v = f.vals.push(lir::Kind::I64);
        f.blocks.push(lir::Block {
            term: Some(lir::Term::Return(Some(v))),
            ..Default::default()
        });
        f.result = Some(lir::Kind::I64);
        p.funcs.push(f);
        must_be_right(&p);
    }
}
