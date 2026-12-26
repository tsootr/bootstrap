//! The associated types that bounds fix: `I: Iterator<Item = Int>` says that
//! `I.Item` is `Int` (`https://github.com/tsootr/reference/blob/main/types.md`, generics).
//!
//! Such a bound is lowered to two requirements: `I: Iterator`, and `I.Item`
//! with the bound [`TyKind::Is`]. A caller must meet both. Inside the item,
//! `I.Item` is replaced by `Int` everywhere.

use crate::ty::{Ty, TyKind, TyPool};
use std::rc::Rc;

/// The equalities in scope. No left side occurs in a right side, so replacing
/// always ends.
#[derive(Clone, Debug, Default)]
pub struct Equal(Vec<(Ty, Ty)>);

impl Equal {
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Forgets the equalities added since there were `n`.
    pub fn truncate(&mut self, n: usize) {
        self.0.truncate(n);
    }

    /// Adds that `a` is `b`. One that says nothing new, contradicts another
    /// or makes a type part of itself is left out: no caller can meet the
    /// last two.
    pub fn add(&mut self, pool: &TyPool, a: Ty, b: Ty) {
        let (a, b) = (self.put(pool, a), self.put(pool, b));
        let is_assoc = |t: Ty| matches!(pool.kind(t), TyKind::Assoc(..));
        let (a, b) = if is_assoc(a) { (a, b) } else { (b, a) };
        if a == b || !is_assoc(a) {
            return;
        }
        let mut occurs = false;
        pool.map_assoc(b, &mut |t| {
            occurs |= t == a;
            t
        });
        if !occurs {
            self.0.push((a, b));
        }
    }

    /// `ty` with each associated type that a bound fixes replaced.
    pub fn put(&self, pool: &TyPool, ty: Ty) -> Ty {
        if self.0.is_empty() {
            return ty;
        }
        pool.map_assoc(ty, &mut |t| match self.of(t) {
            Some(b) => self.put(pool, b),
            None => t,
        })
    }

    /// What the associated type `ty` is, if a bound says so.
    pub fn of(&self, ty: Ty) -> Option<Ty> {
        self.0.iter().find(|(a, _)| *a == ty).map(|(_, b)| *b)
    }

    /// Takes the equalities out of `bounds`, and replaces what they fix in
    /// the others.
    pub fn learn(&mut self, pool: &TyPool, bounds: &mut Vec<(Ty, Ty)>) {
        bounds.retain(|(t, b)| match pool.kind(*b) {
            TyKind::Is(x) => {
                self.add(pool, *t, x);
                false
            }
            _ => true,
        });
        if !self.is_empty() {
            for (t, b) in bounds {
                *t = self.put(pool, *t);
                *b = self.put(pool, *b);
            }
        }
    }
}

impl TyPool {
    /// `ty` with `f` applied to each [`TyKind::Later`] in it.
    pub fn map_later(&self, ty: Ty, f: &mut dyn FnMut(Ty) -> Ty) -> Ty {
        if self.is_settled(ty) {
            return ty;
        }
        let list = |tys: &[Ty], f: &mut dyn FnMut(Ty) -> Ty| -> Rc<[Ty]> {
            tys.iter().map(|t| self.map_later(*t, f)).collect()
        };
        let kind = match self.kind(ty) {
            TyKind::Later(_) => return f(ty),
            TyKind::Assoc(base, name) => TyKind::Assoc(self.map_later(base, f), name),
            TyKind::Is(t) => TyKind::Is(self.map_later(t, f)),
            TyKind::Given(n, t) => TyKind::Given(n, self.map_later(t, f)),
            TyKind::Tuple(ts) => TyKind::Tuple(list(&ts, f)),
            TyKind::Array(t, len) => TyKind::Array(self.map_later(t, f), self.map_later(len, f)),
            TyKind::Adt(item, ts) => TyKind::Adt(item, list(&ts, f)),
            TyKind::Trait(item, ts) => TyKind::Trait(item, list(&ts, f)),
            TyKind::Dyn(ts) => TyKind::Dyn(list(&ts, f)),
            TyKind::ErrorSet(ts) => return self.error_set(list(&ts, f).iter().copied()),
            TyKind::Fn(ps, r, e) => {
                let ps = ps
                    .iter()
                    .map(|(c, t)| (*c, self.map_later(*t, f)))
                    .collect();
                TyKind::Fn(ps, self.map_later(r, f), self.map_later(e, f))
            }
            _ => return ty,
        };
        self.intern(kind)
    }

    /// `ty` with `f` applied to each associated type in it, from the inside
    /// out.
    pub fn map_assoc(&self, ty: Ty, f: &mut dyn FnMut(Ty) -> Ty) -> Ty {
        if self.is_settled(ty) {
            return ty;
        }
        let list = |tys: &[Ty], f: &mut dyn FnMut(Ty) -> Ty| -> Rc<[Ty]> {
            tys.iter().map(|t| self.map_assoc(*t, f)).collect()
        };
        let kind = match self.kind(ty) {
            TyKind::Assoc(base, name) => {
                let base = self.map_assoc(base, f);
                return f(self.intern(TyKind::Assoc(base, name)));
            }
            TyKind::Is(t) => TyKind::Is(self.map_assoc(t, f)),
            TyKind::Given(n, t) => TyKind::Given(n, self.map_assoc(t, f)),
            TyKind::Tuple(ts) => TyKind::Tuple(list(&ts, f)),
            TyKind::Array(t, len) => TyKind::Array(self.map_assoc(t, f), self.map_assoc(len, f)),
            TyKind::Adt(item, ts) => TyKind::Adt(item, list(&ts, f)),
            TyKind::Trait(item, ts) => TyKind::Trait(item, list(&ts, f)),
            TyKind::Dyn(ts) => TyKind::Dyn(list(&ts, f)),
            TyKind::ErrorSet(ts) => return self.error_set(list(&ts, f).iter().copied()),
            TyKind::Fn(ps, r, e) => {
                let ps = ps.iter().map(|(c, t)| (*c, self.map_assoc(*t, f)));
                let ps = ps.collect();
                TyKind::Fn(ps, self.map_assoc(r, f), self.map_assoc(e, f))
            }
            TyKind::Error
            | TyKind::Never
            | TyKind::Scalar(_)
            | TyKind::Value(_)
            | TyKind::Later(_)
            | TyKind::Param(_)
            | TyKind::SelfTy
            | TyKind::Infer(_) => return ty,
        };
        self.intern(kind)
    }
}
