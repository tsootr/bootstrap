//! Values that a type needs and that only running code can give: the length
//! in `[Int; SIZE]` where `val SIZE = comptime size();`.
//!
//! The interpreter depends on this crate, so it hands in the function that
//! runs a body when the database is created ([`install`]).

use crate::fnref::FnRef;
use crate::ty::{ConstVal, ItemRef, Ty, TyKind, pool};
use db::Db;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Runs a body: a constant, or a `comptime` expression ([`FnRef::At`]).
pub type Run = fn(&Db, &FnRef) -> Ran;

/// What running a body gives.
#[derive(Clone, Debug)]
pub enum Ran {
    Value(ConstVal),
    /// It panics each time, which is reported where the body is written.
    Panics,
    /// It has no value yet: it depends on type parameters, or something it
    /// needs is being checked or has an error.
    Unknown,
}

#[derive(Debug, Default)]
struct Hook(Cell<Option<Run>>);

/// Says how bodies are run. Called once, before the first query.
pub fn install(db: &Db, run: Run) {
    db.shared::<Hook>().0.set(Some(run));
}

/// The constants whose type is being found.
#[derive(Debug, Default)]
struct InProgress {
    items: RefCell<Vec<ItemRef>>,
    /// One of them was needed to find itself.
    circle: Cell<bool>,
}

/// Marks a constant as one whose type is being found, until it is dropped.
#[derive(Debug)]
pub(crate) struct Typing(Rc<InProgress>);

impl Typing {
    pub(crate) fn start(db: &Db, item: &ItemRef) -> Typing {
        let all = db.shared_here::<InProgress>();
        all.items.borrow_mut().push(item.clone());
        Typing(all)
    }
}

impl Drop for Typing {
    fn drop(&mut self) {
        self.0.items.borrow_mut().pop();
    }
}

/// The type of a module-level `val`; [`Ty::ERROR`] when it is needed to find
/// itself.
pub fn const_ty(db: &Db, item: &ItemRef) -> Ty {
    let all = db.shared_here::<InProgress>();
    if all.items.borrow().contains(item) {
        all.circle.set(true);
        return Ty::ERROR;
    }
    db.get::<crate::ConstTy>(item)
}

/// Whether finding a type needed the type itself since the last call.
pub fn take_circle(db: &Db) -> bool {
    db.shared_here::<InProgress>().circle.take()
}

/// `ty` with the values of the constants in it.
pub fn settle(db: &Db, ty: Ty) -> Ty {
    let pool = pool(db);
    if pool.is_settled(ty) {
        return ty;
    }
    pool.map_later(ty, &mut |t| match pool.kind(t) {
        TyKind::Later(body @ (FnRef::Const(_) | FnRef::Layout { .. })) => value(db, &body),
        _ => t,
    })
}

/// The value of `body` as a type argument.
pub(crate) fn value(db: &Db, body: &FnRef) -> Ty {
    if let FnRef::Layout { what, of } = body {
        return crate::layout::as_value(db, what, *of).unwrap_or(Ty::ERROR);
    }
    let run = db.shared::<Hook>().0.get();
    match run.map(|run| run(db, body)) {
        Some(Ran::Value(v)) => pool(db).intern(TyKind::Value(v)),
        _ => Ty::ERROR,
    }
}

/// The value of the `comptime` expression that `ty`, a [`TyKind::Later`],
/// stands for: `ty` itself while it is unknown, and [`Ty::ERROR`] when it has
/// none.
pub(crate) fn computed(db: &Db, ty: Ty) -> Ty {
    let TyKind::Later(body @ FnRef::At { .. }) = pool(db).kind(ty) else {
        return ty;
    };
    let run = db.shared::<Hook>().0.get();
    match run.map(|run| run(db, &body)) {
        Some(Ran::Value(v)) => pool(db).intern(TyKind::Value(v)),
        Some(Ran::Panics) => Ty::ERROR,
        Some(Ran::Unknown) | None => ty,
    }
}
