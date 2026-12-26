//! The code that derives written in Tsootr generate, as files.
//!
//! Each use of a derive, `@derive(Columns)` on a type, gives one file with
//! `impl` blocks. It belongs to the module of the type. Such a file has a
//! [`FileId`] like any other, but no path: messages about it are placed in
//! the code of the derive and at its use ([`place`]).
//!
//! Derives run in the interpreter, which is above this crate, so it hands in
//! the function that runs them ([`install`]).

use crate::imports::{Binding, Bound, FileOwners, FileScope, FileScopeQuery};
use crate::package::{ModuleRef, Modules, Pkg};
use crate::prelude;
use base::diag::{Diagnostic, Label};
use base::idx::Idx;
use base::source::{FileId, Span};
use db::{Db, stable_hash_fields};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// The view of the program without the code that derives generate. Derives
/// run in it, so that none waits for the result of another.
pub const WITHOUT: u8 = 1;

/// The code that one use of a derive generated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    /// The name of the derive, and of the type it is used on.
    pub derive: Rc<str>,
    pub on: Rc<str>,
    /// The file that declares the derive.
    pub home: FileId,
    /// Where the derive is named in `@derive(…)`.
    pub used: Span,
    pub text: Rc<str>,
    /// Where each piece of the text comes from, in order: its start and end,
    /// and the code of the derive that gave it.
    pub origins: Vec<(u32, u32, Span)>,
    /// The types that were inserted: start, end and the number of the type.
    pub types: Vec<(u32, u32, u32)>,
}

stable_hash_fields!(Part {
    derive,
    on,
    home,
    used,
    text,
    origins,
    types
});

impl Part {
    /// The code of the derive that gave the text at `span`.
    pub fn origin(&self, span: Span) -> Option<Span> {
        let i = self.origins.partition_point(|o| o.1 <= span.lo);
        let &(lo, hi, from) = self.origins.get(i)?;
        if hi - lo != from.len() {
            // The value of an insertion.
            return Some(from);
        }
        let at = |x: u32| from.lo + x.clamp(lo, hi) - lo;
        Some(Span::new(from.file, at(span.lo), at(span.hi)))
    }
}

/// What the derives used in a file gave.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Generated {
    pub parts: Vec<Part>,
    pub errors: Vec<Diagnostic>,
    /// Code that can't be used, for `tsootr expand`.
    pub rejected: Vec<Part>,
    /// Derives that couldn't run because of an error that is reported where
    /// it is, for the case that it isn't.
    pub unexplained: Vec<Diagnostic>,
}

stable_hash_fields!(Generated {
    parts,
    errors,
    rejected,
    unexplained
});

/// Runs the derives used in a file.
pub type Run = fn(&Db, FileId) -> Rc<Generated>;

#[derive(Debug, Default)]
struct Hook(Cell<Option<Run>>);

/// Says how derives are run. Called once, before the first query.
pub fn install(db: &Db, run: Run) {
    db.shared::<Hook>().0.set(Some(run));
}

/// The function of the prelude that only generated code can name.
pub const FIELD_DEFAULT: &str = "__field_default";

/// The name that stands for a derive in the code of `@repr(Int)`.
pub const REPR: &str = "repr";

/// The first number of a generated file.
const FIRST: u32 = 1 << 31;

/// Which file, and which use of a derive in it, each number stands for.
#[derive(Debug, Default)]
struct Numbers(RefCell<Vec<(FileId, u32)>>);

/// Whether `file` was generated.
pub fn is(file: FileId) -> bool {
    file.as_u32() >= FIRST
}

/// The file that uses the derive whose code `file` holds.
pub fn source(db: &Db, file: FileId) -> Option<FileId> {
    is(file).then(|| db.shared::<Numbers>().0.borrow()[(file.as_u32() - FIRST) as usize].0)
}

fn run(db: &Db, file: FileId) -> Rc<Generated> {
    let run = db.shared::<Hook>().0.get();
    run.map_or_else(Rc::default, |run| run(db, file))
}

/// What the derives used in `file` gave. Nothing in the view without them.
pub fn of(db: &Db, file: FileId) -> Rc<Generated> {
    match db.view() {
        WITHOUT => Rc::default(),
        _ => run(db, file),
    }
}

/// What the generated file `file` holds; `None` when its derive isn't used
/// any more, or for another file.
pub fn part(db: &Db, file: FileId) -> Option<Part> {
    if !is(file) {
        return None;
    }
    let all = db.shared::<Numbers>();
    let (from, n) = all.0.borrow()[(file.as_u32() - FIRST) as usize];
    run(db, from).parts.get(n as usize).cloned()
}

/// The files generated for `file`, in this view of the program.
pub fn files(db: &Db, file: FileId) -> Vec<FileId> {
    if db.view() == WITHOUT || is(file) {
        return Vec::new();
    }
    let n = run(db, file).parts.len() as u32;
    let all = db.shared::<Numbers>();
    let mut all = all.0.borrow_mut();
    let id = |k: u32| {
        let at = all.iter().position(|x| *x == (file, k)).unwrap_or_else(|| {
            all.push((file, k));
            all.len() - 1
        });
        FileId::from_usize(FIRST as usize + at)
    };
    (0..n).map(id).collect()
}

/// `files`, each followed by those generated for it.
pub fn with_generated<'a>(db: &Db, files: impl IntoIterator<Item = &'a FileId>) -> Vec<FileId> {
    let mut out: Vec<FileId> = files.into_iter().copied().collect();
    for i in 0..out.len() {
        out.extend(self::files(db, out[i]));
    }
    out
}

/// The names of a generated file: those of the module of the derive, then
/// those of the module of the type.
pub(crate) fn scope(db: &Db, file: FileId) -> FileScope {
    let Some((part, from)) = part(db, file).zip(source(db, file)) else {
        return FileScope::default();
    };
    let of_type = db.get::<FileScopeQuery>(&from);
    let of_derive = db.get::<FileScopeQuery>(&part.home);
    let mut names: Vec<Bound> = of_derive.names.clone();
    if let (Some(there), Some(here)) = (of_derive.owner, of_type.owner)
        && (there.pkg, there.module) != (here.pkg, here.module)
    {
        for b in &mut names {
            if let Binding::Item { module, name } = &b.binding {
                let module = ModuleRef::Module {
                    pkg: there.pkg,
                    module: *module,
                };
                b.binding = Binding::Imported {
                    module,
                    name: name.clone(),
                };
            }
        }
    }
    let known = |n: &str| prelude::contains(n) || of_derive.names.iter().any(|b| *b.name == *n);
    names.extend(of_type.names.iter().filter(|b| !known(&b.name)).cloned());
    // What `Field.default` writes.
    if let Some(module) = db.get::<Modules>(&Pkg::Std).find("prelude") {
        let name: Rc<str> = FIELD_DEFAULT.into();
        names.retain(|b| b.name != name);
        let module = ModuleRef::Module {
            pkg: Pkg::Std,
            module,
        };
        names.push(Bound {
            name: name.clone(),
            binding: Binding::Imported { module, name },
            span: part.used,
        });
    }
    names.sort_by(|a, b| a.name.cmp(&b.name));
    FileScope {
        owner: of_type.owner,
        names,
        diagnostics: Vec::new(),
    }
}

/// Where to show `span`: the code of the derive when it is in a generated
/// file, and `span` itself otherwise.
pub fn origin(db: &Db, span: Span) -> Span {
    match part(db, span.file) {
        Some(p) => p.origin(span).unwrap_or(p.used),
        None => span,
    }
}

/// Whether `file` was generated by a derive of the standard library, whose
/// code says nothing to those who use it.
pub fn by_std(db: &Db, file: FileId) -> bool {
    let home = part(db, file).and_then(|p| db.get::<FileOwners>(&()).get(p.home));
    home.is_some_and(|o| o.pkg == Pkg::Std)
}

/// `d` at places that a reader can open: an error in generated code is shown
/// at the use of the derive, and points at the code of the derive.
pub fn place(db: &Db, mut d: Diagnostic) -> Diagnostic {
    let first = d.primary.as_ref().map(|l| l.span);
    let found = first.and_then(|s| Some((s, part(db, s.file)?)));
    for l in &mut d.secondary {
        if is(l.span.file) {
            l.span = origin(db, l.span);
        }
    }
    let edits = d.fixes.iter().flat_map(|f| &f.edits);
    if edits.into_iter().any(|e| is(e.span.file)) {
        d.fixes.clear();
    }
    let Some((span, part)) = found else {
        return d;
    };
    let message = d.primary.take().map_or(String::new(), |l| l.message);
    d.primary = Some(Label {
        span: part.used,
        message: String::new(),
    });
    let from = part.origin(span).unwrap_or(part.used);
    let label = match message.is_empty() {
        true => "in the code generated here".to_string(),
        false => format!("in the code generated here: {message}"),
    };
    if !by_std(db, span.file) {
        d.secondary.insert(
            0,
            Label {
                span: from,
                message: label,
            },
        );
    }
    let by = match &*part.derive {
        REPR => "`@repr(Int)`".to_string(),
        name => format!("the derive `{name}`"),
    };
    d.note(format!(
        "{by} generated this code for `{}`; `tsootr expand` prints it",
        part.on
    ))
}
