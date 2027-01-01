//! What the ownership pass needs to know about types.

use base::hash::FastMap;
use db::Db;
use std::cell::RefCell;
use types::shape::{has_drop, is_counted, is_plain, parts};
use types::{Scalar, Ty, TyKind, pool};

/// How a value of a type is given away.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Copied implicitly, and nothing to destroy.
    Plain,
    /// `Str`, `SharedPtr`, `SyncSharedPtr` and what is made of them: moved at the last use and
    /// copied at any other.
    Counted,
    /// Moved. A copy has to be written.
    Unique,
}

/// The kinds of types, each worked out once.
#[derive(Debug)]
pub struct Kinds<'a> {
    pub db: &'a Db,
    /// The traits that the type parameters in scope implement.
    bounds: Vec<(Ty, Ty)>,
    kinds: RefCell<FastMap<Ty, Kind>>,
    quiet: RefCell<FastMap<Ty, bool>>,
}

impl<'a> Kinds<'a> {
    pub fn new(db: &'a Db, bounds: Vec<(Ty, Ty)>) -> Kinds<'a> {
        Kinds {
            db,
            bounds,
            kinds: RefCell::default(),
            quiet: RefCell::default(),
        }
    }

    pub fn bounds(&self) -> &[(Ty, Ty)] {
        &self.bounds
    }

    pub fn kind(&self, ty: Ty) -> Kind {
        if let Some(k) = self.kinds.borrow().get(&ty) {
            return *k;
        }
        let k = if is_plain(self.db, ty, &self.bounds) {
            Kind::Plain
        } else if is_counted(self.db, ty, &self.bounds) {
            Kind::Counted
        } else {
            Kind::Unique
        };
        self.kinds.borrow_mut().insert(ty, k);
        k
    }

    /// Whether destroying a value of `ty` runs no code of the program, and
    /// so can't panic.
    pub fn drops_quietly(&self, ty: Ty) -> bool {
        if let Some(q) = self.quiet.borrow().get(&ty) {
            return *q;
        }
        // A type inside itself adds nothing new.
        self.quiet.borrow_mut().insert(ty, true);
        let all = |ts: &[Ty]| ts.iter().all(|t| self.drops_quietly(*t));
        let quiet = match pool(self.db).kind(ty) {
            TyKind::Error | TyKind::Never | TyKind::Scalar(_) => true,
            TyKind::Tuple(ts) | TyKind::ErrorSet(ts) => all(&ts),
            TyKind::Array(t, _) => self.drops_quietly(t),
            TyKind::Adt(_, args) => {
                // The implementations that it keeps may end with it.
                !has_drop(self.db, ty)
                    && sir::declare::kept_caps(self.db, ty).is_empty()
                    && all(&args)
                    && all(&parts(self.db, ty))
            }
            _ => false,
        };
        self.quiet.borrow_mut().insert(ty, quiet);
        quiet
    }

    pub fn is_bool(ty: Ty) -> bool {
        ty == Ty::scalar(Scalar::Bool)
    }
}
