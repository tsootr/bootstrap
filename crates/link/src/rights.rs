//! The rights of a program: the capabilities that `main` declares, and those
//! that it uses (`https://github.com/tsootr/reference/blob/main/capabilities.md`, the
//! rights of a program).

use crate::Failed;
use base::source::Span;
use db::Db;
use resolve::{Modules, Pkg, generated};
use sir::{By, FnRef, Function, required_at};
use std::rc::Rc;
use types::{ItemRef, ItemSignature, SigKind};

/// A capability that a program uses.
#[derive(Clone, Debug)]
pub struct Use {
    pub cap: ItemRef,
    /// The first place in `main` that requires it.
    pub span: Span,
    /// The package of the function that is called there, if it is another one
    /// than that of the program.
    pub through: Option<u32>,
}

/// The capabilities in the `with` clause of `main`, if it has one.
pub fn declared(db: &Db, main: &FnRef) -> Option<Vec<ItemRef>> {
    let FnRef::Item(item) = main else {
        return None;
    };
    match &db.get::<ItemSignature>(item).kind {
        SigKind::Fn(f) if f.has_caps => Some(f.caps.clone()),
        _ => None,
    }
}

/// The code of `main`, which has no errors.
pub fn body(db: &Db, main: &FnRef) -> Result<Rc<Function>, Failed> {
    let FnRef::Item(item) = main else {
        return Err(Failed::Errors(Vec::new()));
    };
    let modules = db.get::<Modules>(&item.pkg);
    let files = generated::with_generated(db, &modules.modules[item.module as usize].files);
    for file in files {
        for (id, body) in &db.get::<ownck::OwnFile>(&file).bodies {
            if id == main {
                return body.clone().map_err(|u| {
                    Failed::Refused(vec![lir::Refused {
                        what: u.what.to_string(),
                        span: u.span,
                        within: "main".into(),
                    }])
                });
            }
        }
    }
    Err(Failed::Errors(Vec::new()))
}

/// The capabilities that `main` uses, in the order of its code.
pub fn used(db: &Db, main: &Function) -> Vec<Use> {
    let own = match &main.id {
        FnRef::Item(i) => i.pkg,
        _ => Pkg::Local(0),
    };
    let all = required_at(db, main).into_iter();
    all.map(|mut r| {
        // The place in the closure says more than the closure.
        let mut f = main;
        while let By::Closure(n) = r.by {
            f = &f.closures[n];
            match required_at(db, f).into_iter().find(|x| x.cap == r.cap) {
                Some(inner) => r = inner,
                None => break,
            }
        }
        let through = match &r.by {
            By::Call(func) => package(func),
            _ => None,
        };
        Use {
            through: through.filter(|p| Pkg::Local(*p) != own),
            cap: r.cap,
            span: r.span,
        }
    })
    .collect()
}

/// The package that declares `func`, unless it is the standard library.
fn package(func: &FnRef) -> Option<u32> {
    let pkg = match func {
        FnRef::Item(i) => i.pkg,
        FnRef::Method { imp, .. } | FnRef::Subscript { imp, .. } => imp.pkg,
        FnRef::TraitMethod { trait_, .. } => trait_.pkg,
        FnRef::Checked(of) | FnRef::Direct(of) => return package(of),
        _ => return None,
    };
    match pkg {
        Pkg::Local(n) => Some(n),
        Pkg::Std => None,
    }
}
