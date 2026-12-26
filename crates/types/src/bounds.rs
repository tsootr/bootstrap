//! What the bounds in scope say about a type: the traits that a trait
//! requires, and those known for a type parameter or for an associated type
//! of one (`https://github.com/tsootr/reference/blob/main/types.md`, traits and generics).

use crate::lower::{subst, subst_self};
use crate::signature::{ItemSignature, SigKind, Signature};
use crate::ty::{Ty, TyKind, pool};
use db::Db;
use std::rc::Rc;

/// `trait_` with the arguments it leaves out set to their defaults, in
/// which `Self` is `self_ty`.
pub(crate) fn full_trait(db: &Db, trait_: Ty, self_ty: Ty) -> Ty {
    let pool = pool(db);
    let TyKind::Trait(item, args) = pool.kind(trait_) else {
        return trait_;
    };
    let sig = db.get::<ItemSignature>(&item);
    if args.len() >= sig.generics.len() {
        return trait_;
    }
    let mut full: Vec<Ty> = args.to_vec();
    for g in &sig.generics[args.len()..] {
        let d = g.default.unwrap_or(Ty::ERROR);
        full.push(subst_self(&pool, d, self_ty));
    }
    pool.intern(TyKind::Trait(item, full.into()))
}

/// The type parameters of a trait with the arguments `args`.
fn args_of(sig: &Signature, args: &[Ty]) -> Vec<(Rc<str>, Ty)> {
    let names = sig.generics.iter().map(|g| g.name.clone());
    names.zip(args.iter().copied()).collect()
}

/// The traits a trait requires, with its own arguments put in.
pub(crate) fn supertraits(db: &Db, trait_: Ty, self_ty: Ty) -> Vec<Ty> {
    let pool = pool(db);
    let TyKind::Trait(item, args) = pool.kind(trait_) else {
        return Vec::new();
    };
    let sig = db.get::<ItemSignature>(&item);
    let SigKind::Trait { supertraits, .. } = &sig.kind else {
        return Vec::new();
    };
    let map = args_of(&sig, &args);
    let put = |s: &Ty| {
        let s = subst_self(&pool, subst(&pool, *s, &map), self_ty);
        full_trait(db, s, self_ty)
    };
    supertraits.iter().map(put).collect()
}

/// `trait_` and every trait it requires, transitively.
pub(crate) fn with_supertraits(db: &Db, trait_: Ty, self_ty: Ty) -> Vec<Ty> {
    let mut out = vec![trait_];
    let mut i = 0;
    while i < out.len() && out.len() < 64 {
        for s in supertraits(db, out[i], self_ty) {
            if !out.contains(&s) {
                out.push(s);
            }
        }
        i += 1;
    }
    out
}

/// The bounds that `trait_` declares for its associated type `name`, whose
/// type is `ty` in the implementation for `self_ty`. `None` when the trait
/// itself has no such type.
pub(crate) fn declared(db: &Db, trait_: Ty, name: &str, self_ty: Ty, ty: Ty) -> Option<Vec<Ty>> {
    let pool = pool(db);
    let TyKind::Trait(item, args) = pool.kind(trait_) else {
        return None;
    };
    let sig = db.get::<ItemSignature>(&item);
    let SigKind::Trait { assoc, .. } = &sig.kind else {
        return None;
    };
    let a = assoc.iter().find(|a| &*a.name == name)?;
    let map = args_of(&sig, &args);
    let put = |b: &Ty| {
        let b = subst_self(&pool, subst(&pool, *b, &map), self_ty);
        full_trait(db, b, ty)
    };
    Some(a.bounds.iter().map(put).collect())
}

/// The traits that a type parameter, `Self` or an associated type of one is
/// known to implement: those of its bounds, and for an associated type those
/// that the trait declares, as in `type Iter: Iterator`. A trait can declare
/// associated types without end (`trait Node { type Next: Node; }`), so this
/// is found for one type at a time.
pub(crate) fn known(db: &Db, bounds: &[(Ty, Ty)], ty: Ty) -> Vec<Ty> {
    let written = bounds.iter().filter(|(t, _)| *t == ty);
    let mut of: Vec<Ty> = written.map(|(_, b)| full_trait(db, *b, ty)).collect();
    if let TyKind::Assoc(base, name) = pool(db).kind(ty) {
        let traits = known(db, bounds, base).into_iter();
        of.extend(
            traits
                .filter_map(|t| declared(db, t, &name, base, ty))
                .flatten(),
        );
    }
    let mut out = Vec::new();
    for t in of.into_iter().flat_map(|t| with_supertraits(db, t, ty)) {
        if !out.contains(&t) {
            out.push(t);
        }
    }
    out
}
