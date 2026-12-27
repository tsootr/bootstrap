//! The ownership pass (`https://github.com/tsootr/reference/blob/main/memory.md`,
//! `docs/internals/specs/sir.md#the-ownership-pass`).
//!
//! It reads the raw SIR of a function, reports values that are used after
//! they were given away, variables used before they have a value, and
//! overlapping borrows, and writes the owned SIR, in which every copy, move
//! and drop is an instruction.
//!
//! - [`kinds`]: which types are copied, and which run code when destroyed.
//! - [`paths`]: the variables, and the parts of them moved on their own.
//! - [`body`] and [`flow`]: what the instructions do to those paths, and
//!   what holds at the start of each block.
//! - [`last_use`]: moves (`E0301`, `E0302`).
//! - [`init`]: variables without a value (`E0304`).
//! - [`access`]: exclusivity (`E0310`, `E0311`).
//! - [`tasks`]: what tasks borrow and what crosses into them (`E0901`,
//!   `E0902`, `E0903`).
//! - [`yields`]: a `subscript` lends one part of a parameter on every path
//!   (`E0212`).
//! - [`cycles`]: contracts that call themselves (`E1703`).
//! - [`drops`]: writes the owned form.
//! - [`report`]: the messages.

pub mod access;
pub mod body;
pub mod carried;
pub mod cycles;
pub mod drops;
pub mod flow;
pub mod functions;
pub mod init;
pub mod kinds;
pub mod last_use;
pub mod paths;
pub mod report;
pub mod tasks;
pub mod yields;

use base::diag::Diagnostic;
use base::source::FileId;
use body::Body;
use db::{Db, Query, StableHash, StableHasher};
use functions::Doubt;
use kinds::Kinds;
use report::Report;
use resolve::{Modules, Pkg};
use sir::{FnRef, Function, Lowered, Stage, Unsupported};
use std::rc::Rc;

/// The SIR of a body, or why there is none.
pub type Shared = Result<Rc<Function>, Unsupported>;

/// The owned bodies of a file, in the order of the source, and the
/// ownership errors in them. A body with an error stays raw. Whatever runs or
/// compiles the bodies shares them.
#[derive(Clone, Debug)]
pub struct Owned {
    pub bodies: Vec<(FnRef, Shared)>,
    pub diagnostics: Vec<Diagnostic>,
}

impl PartialEq for Owned {
    fn eq(&self, other: &Owned) -> bool {
        db::fingerprint(self) == db::fingerprint(other)
    }
}

impl StableHash for Owned {
    fn stable_hash(&self, h: &mut StableHasher) {
        db::write_hash(&self.bodies, h);
        self.diagnostics.stable_hash(h);
    }
}

/// Query: the ownership pass over a file. Only for programs that the type
/// checker accepts.
#[derive(Debug)]
pub struct OwnFile;
impl Query for OwnFile {
    type Key = FileId;
    type Value = Rc<Owned>;
    const NAME: &'static str = "own_file";

    fn execute(db: &Db, file: &FileId) -> Self::Value {
        let raw = sir::lower_file(db, *file);
        let mut found = Vec::new();
        cycles::check(db, &raw, &mut found);
        // Tests check the bodies of the standard library; doing it here again
        // would only take time.
        let owner = types::Lower::new(db, *file).scope.owner;
        let right = cfg!(debug_assertions)
            && !matches!(owner, Some(o) if o.pkg == Pkg::Std)
            && db.get::<types::BodiesHold>(file);
        let mut owned = own_all(db, *file, raw, right);
        owned.diagnostics.append(&mut found);
        Rc::new(owned)
    }
}

/// The ownership pass over raw bodies of a file. The type checker found no
/// error in them.
pub fn own_bodies(db: &Db, file: FileId, raw: Vec<(FnRef, Lowered)>) -> Owned {
    own_all(db, file, raw, true)
}

/// With `right`, the bodies have no type error, so their SIR must be right.
fn own_all(db: &Db, file: FileId, raw: Vec<(FnRef, Lowered)>, right: bool) -> Owned {
    let mut report = Report::new(file);
    // Most functions have no bounds, and share what is found out.
    let shared = Kinds::new(db, Vec::new());
    // The lints look at what a program wrote.
    let written = !resolve::generated::is(file)
        && matches!(types::Lower::new(db, file).scope.owner, Some(o) if o.pkg != Pkg::Std);
    let parsed = written.then(|| db.get::<resolve::ParseFile>(&file));
    let bodies = raw.into_iter().map(|(id, body)| {
        if let (Some(p), Ok(f)) = (&parsed, &body)
            && f.id == id
            && f.stage == Stage::Raw
        {
            sir::lints::check(db, f, p.parse.root(), &mut report.found);
        }
        let body = body.map(|mut f| {
            if right {
                must_be_right(db, &f, "before the ownership pass");
            }
            // What checks a contract around a function isn't the function.
            if let Some(at) = f.tailrec.filter(|_| f.id == id && f.stage == Stage::Raw)
                && !matches!(
                    id,
                    FnRef::Checked(_) | FnRef::Why(_) | FnRef::Default { .. }
                )
            {
                let name = types::uses::fn_name(&id);
                let wrong = sir::tailrec::write(db, &mut f, &name, at);
                report.found.extend(wrong);
            }
            f
        });
        let body = body.and_then(|f| match f.bounds.is_empty() {
            true => own(&shared, f, &[], &mut report),
            false => own(&Kinds::new(db, f.bounds.clone()), f, &[], &mut report),
        });
        if let Ok(f) = &body
            && right
            && f.stage == Stage::Owned
        {
            must_be_right(db, f, "after the ownership pass");
        }
        (id, body.map(Rc::new))
    });
    let bodies = bodies.collect();
    Owned {
        bodies,
        diagnostics: report.found,
    }
}

/// Stops a debug build of the compiler when the stage before made wrong SIR.
/// Without this, the program would go wrong later, or only look right.
fn must_be_right(db: &Db, f: &Function, when: &str) {
    if cfg!(debug_assertions)
        && let Some(e) = sir::verify(db, f).first()
    {
        let name = sir::print::fn_name(db, &f.id, Pkg::Local(0));
        panic!("a mistake in the compiler: wrong SIR of `{name}` {when}: {e}");
    }
}

/// The owned form of a body that the compiler wrote. It has no errors that
/// a program could cause.
pub fn own_generated(db: &Db, f: Function) -> Result<Function, String> {
    // The tests see every kind of body that is generated.
    if cfg!(debug_assertions)
        && let Some(e) = sir::verify(db, &f).first()
    {
        return Err(e.clone());
    }
    let mut report = Report::new(f.span.file);
    let out = own(&Kinds::new(db, Vec::new()), f, &[], &mut report);
    match (out, report.found.first()) {
        (_, Some(d)) => Err(d.message.clone()),
        (Err(u), _) => Err(u.what),
        (Ok(f), None) => {
            must_be_right(db, &f, "after the ownership pass");
            Ok(f)
        }
    }
}

/// The owned form of `f` and its closures. When `report` gets an error, `f`
/// comes back raw. `given` is what is known of the functions it captured.
fn own(
    kinds: &Kinds,
    mut f: Function,
    given: &[Option<Doubt>],
    report: &mut Report,
) -> Result<Function, Unsupported> {
    if f.stage == Stage::Declared {
        return Ok(f);
    }
    let before = report.count;
    yields::check(kinds.db, &f, report);
    let doubts = functions::check(kinds, &f, given, report);
    let mut closures = Vec::with_capacity(f.closures.len());
    for (c, given) in std::mem::take(&mut f.closures).into_iter().zip(doubts) {
        let c = Rc::unwrap_or_clone(c);
        closures.push(Rc::new(own(kinds, c, &given, report)?));
    }
    let mut b = Body::new(kinds, f)?;
    b.check_owners(report);
    last_use::check(&mut b, report);
    let loans = access::check(&b, &closures, report);
    tasks::check(&b, &loans, &closures, report);
    let held = (report.count == before).then(|| init::check(&b, report));
    let mut out = match held {
        Some(held) if report.count == before => drops::write(&b, &held),
        _ => b.f,
    };
    out.closures = closures;
    Ok(out)
}

/// Query: every error of the package number `n`: those of
/// [`types::PackageCheck`], and, when it finds none, the ownership errors.
#[derive(Debug)]
pub struct PackageCheck;
impl Query for PackageCheck {
    type Key = u32;
    type Value = Rc<Vec<Diagnostic>>;
    const NAME: &'static str = "package_ownership";

    fn execute(db: &Db, n: &u32) -> Self::Value {
        let checked = db.get::<types::PackageCheck>(n);
        if checked.iter().any(Diagnostic::is_error) {
            return checked;
        }
        let mut out = checked.to_vec();
        out.extend(own_errors(db, Pkg::Local(*n)));
        out.sort_by_key(|d| d.primary.as_ref().map(|l| (l.span.file, l.span.lo)));
        Rc::new(out)
    }
}

fn own_errors(db: &Db, pkg: Pkg) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for m in &db.get::<Modules>(&pkg).modules {
        let written = m.files.iter().chain(&m.test_files);
        for file in resolve::generated::with_generated(db, written) {
            let found = db.get::<OwnFile>(&file);
            let found = found.diagnostics.iter().cloned();
            out.extend(found.map(|d| resolve::generated::place(db, d)));
        }
    }
    out
}

/// Every error of the standard library. The one inside the compiler has none;
/// this is for one that is being changed.
pub fn std_errors(db: &Db) -> Vec<Diagnostic> {
    let mut out = resolve::module_errors(db, Pkg::Std);
    out.extend(db.get::<types::CheckDiagnostics>(&Pkg::Std).iter().cloned());
    out.retain(Diagnostic::is_error);
    if out.is_empty() {
        out = own_errors(db, Pkg::Std);
        out.retain(Diagnostic::is_error);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use base::source::SourceMap;

    /// A function in both stages, and the package it is in.
    fn sample() -> (Db, FileId, FnRef, Function, Function) {
        let name = format!("tsootr-wrong-{}", std::process::id());
        let dir = std::env::temp_dir().join(format!("{name}-{:?}", std::thread::current().id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("m.tsr");
        std::fs::write(&path, "fn next(n: Int) -> Int => n + 1;\n").unwrap();
        let std = base::folders::repo().join("std");
        let std = resolve::loader::StdSource::Dir(&std);
        let (mut db, mut sources) = (Db::new(), SourceMap::new());
        resolve::loader::load_file(&mut db, &mut sources, &path, std, &dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let file = db.get::<Modules>(&Pkg::Local(0)).modules[0].files[0];
        let (id, raw) = sir::lower_file(&db, file).remove(0);
        let owned = db.get::<OwnFile>(&file).bodies[0].1.clone().unwrap();
        (db, file, id, raw.unwrap(), Rc::unwrap_or_clone(owned))
    }

    /// Leaves out what the first block computes, but not its end.
    fn broken(mut f: Function) -> Function {
        f.blocks.iter_mut().next().unwrap().insts.clear();
        f
    }

    #[test]
    #[cfg_attr(not(debug_assertions), ignore = "only debug builds check")]
    #[should_panic(expected = "wrong SIR of `~.next` before the ownership pass")]
    fn wrong_before() {
        let (db, file, id, raw, _) = sample();
        own_bodies(&db, file, vec![(id, Ok(broken(raw)))]);
    }

    #[test]
    #[cfg_attr(not(debug_assertions), ignore = "only debug builds check")]
    #[should_panic(expected = "wrong SIR of `~.next` after the ownership pass")]
    fn wrong_after() {
        let (db, _, _, _, owned) = sample();
        must_be_right(&db, &broken(owned), "after the ownership pass");
    }
}
