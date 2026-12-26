//! Inference variables and unification, for checking one body.
//!
//! A variable stands for a type not known yet: the type argument of a call
//! to a generic function, the element type of `[]`, the type of a number
//! literal. Unifying two types binds variables so that the types become
//! equal. An integer variable only accepts integer types and becomes `Int`
//! when nothing else decides it; a float variable likewise becomes `Float`
//! (`https://github.com/tsootr/reference/blob/main/names-and-bindings.md`, literals and numbers).

use crate::fnref::FnRef;
use crate::ty::{Convention, Scalar, Ty, TyKind, TyPool};
use db::Db;
use std::collections::HashMap;
use std::rc::Rc;

/// What a variable may become.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VarKind {
    Any,
    /// The type of an integer literal.
    Int,
    /// The type of a float literal.
    Float,
}

#[derive(Clone, Copy, Debug)]
pub enum Var {
    Unbound(VarKind),
    Bound(Ty),
}

/// The variables of one body.
#[derive(Debug)]
pub struct Infer<'a> {
    db: &'a Db,
    pub pool: Rc<TyPool>,
    vars: Vec<Var>,
    /// The values of the `comptime` expressions that were compared with
    /// another length (see [`computed`](crate::later::computed)).
    computed: HashMap<Ty, Ty>,
}

impl<'a> Infer<'a> {
    pub fn new(db: &'a Db) -> Self {
        Infer {
            db,
            pool: crate::ty::pool(db),
            vars: Vec::new(),
            computed: HashMap::new(),
        }
    }

    /// A point to come back to when an attempt to unify fails.
    pub fn snapshot(&self) -> Vec<Var> {
        self.vars.clone()
    }

    /// Undoes every binding made since `snap`.
    pub fn rollback(&mut self, snap: Vec<Var>) {
        self.vars = snap;
    }

    /// A new variable.
    pub fn fresh(&mut self, kind: VarKind) -> Ty {
        let n = self.vars.len() as u32;
        self.vars.push(Var::Unbound(kind));
        self.pool.intern(TyKind::Infer(n))
    }

    /// `ty` with its outer variable replaced by what it is bound to.
    pub fn shallow(&self, mut ty: Ty) -> Ty {
        if self.pool.is_settled(ty) {
            return ty;
        }
        while let TyKind::Infer(n) = self.pool.kind(ty) {
            match self.vars[n as usize] {
                Var::Bound(t) => ty = t,
                Var::Unbound(_) => break,
            }
        }
        ty
    }

    /// The kind of an unbound variable, if `ty` is one.
    pub fn var_kind(&self, ty: Ty) -> Option<VarKind> {
        match self.pool.kind(self.shallow(ty)) {
            TyKind::Infer(n) => match self.vars[n as usize] {
                Var::Unbound(k) => Some(k),
                Var::Bound(_) => None,
            },
            _ => None,
        }
    }

    /// Makes the open type of a number literal `Int` or `Float`. `false` for
    /// any other type.
    pub fn default_number(&mut self, ty: Ty) -> bool {
        let number = match self.var_kind(ty) {
            Some(VarKind::Int) => Ty::INT,
            Some(VarKind::Float) => Ty::scalar(crate::ty::Scalar::Float64),
            _ => return false,
        };
        self.unify(ty, number)
    }

    /// What `ty` is, after its outer variable.
    pub fn kind(&self, ty: Ty) -> TyKind {
        self.pool.kind(self.shallow(ty))
    }

    /// `ty` with every bound variable replaced, deeply.
    pub fn resolve(&self, ty: Ty) -> Ty {
        let ty = self.shallow(ty);
        if self.pool.is_settled(ty) {
            return ty;
        }
        let list = |tys: &[Ty]| -> Rc<[Ty]> { tys.iter().map(|t| self.resolve(*t)).collect() };
        let kind = match self.pool.kind(ty) {
            TyKind::Tuple(items) => TyKind::Tuple(list(&items)),
            TyKind::Array(t, len) => TyKind::Array(self.resolve(t), self.resolve(len)),
            TyKind::Is(t) => TyKind::Is(self.resolve(t)),
            TyKind::Given(n, t) => TyKind::Given(n, self.resolve(t)),
            TyKind::Adt(item, args) => TyKind::Adt(item, list(&args)),
            TyKind::Trait(item, args) => TyKind::Trait(item, list(&args)),
            TyKind::Dyn(traits) => TyKind::Dyn(list(&traits)),
            TyKind::Fn(params, ret, fails) => {
                let params = params.iter().map(|(c, t)| (*c, self.resolve(*t)));
                TyKind::Fn(params.collect(), self.resolve(ret), self.resolve(fails))
            }
            TyKind::Assoc(base, name) => TyKind::Assoc(self.resolve(base), name),
            TyKind::ErrorSet(tys) => return self.pool.error_set(list(&tys).iter().copied()),
            TyKind::Later(_) => {
                let value = self.computed.get(&ty).copied();
                return value.filter(|v| *v != Ty::ERROR).unwrap_or(ty);
            }
            _ => return ty,
        };
        self.pool.intern(kind)
    }

    fn compute(&mut self, ty: Ty) -> Ty {
        if !matches!(self.pool.kind(ty), TyKind::Later(FnRef::At { .. })) {
            return ty;
        }
        let db = self.db;
        *self
            .computed
            .entry(ty)
            .or_insert_with(|| crate::later::computed(db, ty))
    }

    /// Gives every unbound number variable its default type: `Int` or
    /// `Float`.
    pub fn default_numbers(&mut self) {
        for i in 0..self.vars.len() {
            if let Var::Unbound(k) = self.vars[i] {
                let s = match k {
                    VarKind::Int => Scalar::Int64,
                    VarKind::Float => Scalar::Float64,
                    VarKind::Any => continue,
                };
                self.vars[i] = Var::Bound(Ty::scalar(s));
            }
        }
    }

    fn occurs(&self, n: u32, ty: Ty) -> bool {
        match self.kind(ty) {
            TyKind::Infer(m) => m == n,
            TyKind::Tuple(items) | TyKind::Dyn(items) | TyKind::ErrorSet(items) => {
                items.iter().any(|t| self.occurs(n, *t))
            }
            TyKind::Adt(_, args) | TyKind::Trait(_, args) => {
                args.iter().any(|t| self.occurs(n, *t))
            }
            TyKind::Array(t, len) => self.occurs(n, t) || self.occurs(n, len),
            TyKind::Is(t) | TyKind::Given(_, t) => self.occurs(n, t),
            TyKind::Fn(params, ret, fails) => {
                params.iter().any(|(_, t)| self.occurs(n, *t))
                    || self.occurs(n, ret)
                    || self.occurs(n, fails)
            }
            TyKind::Assoc(base, _) => self.occurs(n, base),
            _ => false,
        }
    }

    fn bind(&mut self, n: u32, kind: VarKind, ty: Ty) -> bool {
        // A number variable takes only a type of its kind, or another
        // variable, whose kind narrows.
        match (kind, self.pool.kind(ty)) {
            (VarKind::Any, _) => {}
            (_, TyKind::Error) => {}
            (_, TyKind::Infer(m)) => {
                if let Var::Unbound(other) = self.vars[m as usize] {
                    let merged = match (kind, other) {
                        (k, VarKind::Any) => k,
                        (a, b) if a == b => a,
                        _ => return false,
                    };
                    self.vars[m as usize] = Var::Unbound(merged);
                }
            }
            (VarKind::Int, TyKind::Scalar(s)) if s.is_integer() => {}
            (VarKind::Float, TyKind::Scalar(s)) if s.is_float() => {}
            _ => return false,
        }
        if self.occurs(n, ty) {
            return false;
        }
        self.vars[n as usize] = Var::Bound(ty);
        true
    }

    fn is_dyn(&self, ty: Ty) -> bool {
        matches!(self.kind(ty), TyKind::Dyn(_))
    }

    fn of_param(&self, ty: Ty) -> bool {
        self.pool.of_param(self.shallow(ty))
    }

    /// What the `dyn` type `ty` says its associated type `name` is.
    pub(crate) fn given(&self, ty: Ty, name: &str) -> Option<Ty> {
        let TyKind::Dyn(parts) = self.kind(ty) else {
            return None;
        };
        parts.iter().find_map(|t| match self.kind(*t) {
            TyKind::Given(n, t) if &*n == name => Some(t),
            _ => None,
        })
    }

    /// Makes `a` and `b` the same type, binding variables. False when they
    /// can't be. The error type agrees with everything, and so does an
    /// associated type of a type that isn't known yet.
    pub fn unify(&mut self, a: Ty, b: Ty) -> bool {
        let (a, b) = (self.shallow(a), self.shallow(b));
        if a == b {
            return true;
        }
        match (self.pool.kind(a), self.pool.kind(b)) {
            (TyKind::Error, _) | (_, TyKind::Error) => true,
            (TyKind::Infer(n), _) => match self.vars[n as usize] {
                Var::Unbound(k) => self.bind(n, k, b),
                Var::Bound(_) => unreachable!(),
            },
            (_, TyKind::Infer(n)) => match self.vars[n as usize] {
                Var::Unbound(k) => self.bind(n, k, a),
                Var::Bound(_) => unreachable!(),
            },
            // What a `dyn` doesn't say about its associated types stays
            // unknown: such a type is only equal to itself.
            (TyKind::Assoc(x, n), TyKind::Assoc(y, m)) if self.is_dyn(x) && self.is_dyn(y) => {
                n == m && self.unify(x, y)
            }
            (TyKind::Assoc(x, n), k) if self.is_dyn(x) && !matches!(k, TyKind::Assoc(..)) => {
                self.given(x, &n).is_some_and(|t| self.unify(t, b))
            }
            (k, TyKind::Assoc(x, n)) if self.is_dyn(x) && !matches!(k, TyKind::Assoc(..)) => {
                self.given(x, &n).is_some_and(|t| self.unify(a, t))
            }
            // An associated type of a type parameter is a type of its own.
            // What a bound says it is was put in before.
            (TyKind::Assoc(x, n), TyKind::Assoc(y, m)) if self.of_param(x) && self.of_param(y) => {
                n == m && self.unify(x, y)
            }
            (TyKind::Assoc(x, _), k) if self.of_param(x) && !matches!(k, TyKind::Assoc(..)) => {
                false
            }
            (k, TyKind::Assoc(x, _)) if self.of_param(x) && !matches!(k, TyKind::Assoc(..)) => {
                false
            }
            // One of a type still to be inferred: known later.
            (TyKind::Assoc(..), _) | (_, TyKind::Assoc(..)) => true,
            (TyKind::Later(FnRef::At { .. }), _) | (_, TyKind::Later(FnRef::At { .. })) => {
                // `comptime 1 + 2` is computed now, to compare it with `3`.
                let (x, y) = (self.compute(a), self.compute(b));
                (x, y) != (a, b) && self.unify(x, y)
            }
            (TyKind::Later(_), _) | (_, TyKind::Later(_)) => true,
            (TyKind::Tuple(x), TyKind::Tuple(y)) | (TyKind::Dyn(x), TyKind::Dyn(y)) => {
                self.unify_all(&x, &y)
            }
            (TyKind::Adt(i, x), TyKind::Adt(j, y)) | (TyKind::Trait(i, x), TyKind::Trait(j, y)) => {
                i == j && self.unify_all(&x, &y)
            }
            (TyKind::Array(x, lx), TyKind::Array(y, ly)) => self.unify(lx, ly) && self.unify(x, y),
            (TyKind::Fn(px, rx, fx), TyKind::Fn(py, ry, fy)) => {
                self.unify_params(&px, &py) && self.unify(rx, ry) && self.unify(fx, fy)
            }
            (TyKind::ErrorSet(x), TyKind::ErrorSet(y)) => self.unify_all(&x, &y),
            (TyKind::Given(n, x), TyKind::Given(m, y)) => n == m && self.unify(x, y),
            _ => false,
        }
    }

    /// The parameters of two function types: the same conventions, and types
    /// that unify.
    pub(crate) fn unify_params(&mut self, x: &[(Convention, Ty)], y: &[(Convention, Ty)]) -> bool {
        x.len() == y.len()
            && x.iter()
                .zip(y)
                .all(|((c, a), (d, b))| c == d && self.unify(*a, *b))
    }

    /// Whether a function with the parameters `given` can be used as one with
    /// the parameters `wanted`. A function that only borrows a parameter is
    /// accepted where the value is given away or may be changed.
    pub(crate) fn accepts_params(
        &mut self,
        wanted: &[(Convention, Ty)],
        given: &[(Convention, Ty)],
    ) -> bool {
        wanted.len() == given.len()
            && wanted.iter().zip(given).all(|((w, a), (g, b))| {
                let fits = w == g || *g == Convention::Read;
                fits && self.unify(*b, *a)
            })
    }

    fn unify_all(&mut self, x: &[Ty], y: &[Ty]) -> bool {
        x.len() == y.len() && x.iter().zip(y).all(|(a, b)| self.unify(*a, *b))
    }
}
