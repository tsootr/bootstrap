//! Whether a type implements a trait, and the associated types of an
//! implementation (`https://github.com/tsootr/reference/blob/main/types.md`, traits and generics;
//! `https://github.com/tsootr/reference/blob/main/builtin-types.md`, implementations of the built-in
//! types).

use super::Checker;
use crate::infer::VarKind;
use crate::lower::subst;
use crate::signature::{ItemSignature, SigKind};
use crate::traits::{TraitImpls, impl_at, impl_trait};
use crate::ty::{ItemRef, Scalar, Ty, TyKind, display};
use base::diag::{Diagnostic, codes};
use base::source::Span;
use resolve::Pkg;
use std::rc::Rc;

/// The answer to "does this type have this associated type?".
pub(crate) enum HasAssoc {
    Yes,
    No,
    /// It isn't known which one: this says why.
    Often(String),
}

/// The answer to "does this type implement this trait?".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    Yes,
    No,
    /// Not known yet: the type holds variables still to be inferred, or an
    /// error was reported about it.
    Maybe,
}

impl Answer {
    fn and(self, other: Answer) -> Answer {
        match (self, other) {
            (Answer::No, _) | (_, Answer::No) => Answer::No,
            (Answer::Maybe, _) | (_, Answer::Maybe) => Answer::Maybe,
            _ => Answer::Yes,
        }
    }
}

/// A requirement left to check once more types are known.
#[derive(Clone, Debug)]
pub(crate) struct Obligation {
    pub ty: Ty,
    pub trait_: Ty,
    pub span: Span,
    pub note: Option<String>,
    /// For a call or a conversion: see [`has_behind`](Checker::has_behind).
    pub behind: bool,
}

/// A member of a trait with type arguments, found on `recv`.
#[derive(Clone, Debug)]
pub(crate) struct Chosen {
    pub recv: Ty,
    pub trait_: Ty,
    pub name: Rc<str>,
    pub member: Member,
    pub span: Span,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Member {
    Method,
    /// A function without `self`.
    Function,
    Constant,
}

/// `base.name`, whose value is the variable `var` until `base` is known.
#[derive(Clone, Debug)]
pub(crate) struct Projection {
    pub base: Ty,
    /// The trait, with its arguments, when `base` may implement it more than
    /// once.
    pub trait_: Option<Ty>,
    pub name: Rc<str>,
    pub var: Ty,
    pub span: Span,
}

/// The core traits the compiler implements for the scalar and structural
/// types.
const COMMON: &[&str] = &[
    "Eq", "Ord", "Hash", "Show", "Debug", "Copy", "Plain", "Default",
];
const ARITH: &[&str] = &["Add", "Sub", "Mul", "Div", "Rem"];

/// How deep implementations may depend on others before the search stops.
const MAX_DEPTH: u32 = 16;

impl Checker<'_> {
    /// The trait `name` of the prelude with arguments `args`.
    pub(crate) fn lang_trait(&self, name: &str, args: &[Ty]) -> Option<Ty> {
        let item = self.lang(name)?;
        Some(self.intern(TyKind::Trait(item, args.into())))
    }

    /// `trait_` with the arguments it leaves out set to their defaults, in
    /// which `Self` is `self_ty`.
    pub(crate) fn full_trait(&self, trait_: Ty, self_ty: Ty) -> Ty {
        crate::bounds::full_trait(self.db, trait_, self_ty)
    }

    /// `ty` with `Self` replaced by `self_ty`.
    pub(crate) fn replace_self(&self, ty: Ty, self_ty: Ty) -> Ty {
        crate::lower::subst_self(&self.infer.pool, ty, self_ty)
    }

    /// The traits a trait requires, with its own arguments put in.
    pub(crate) fn supertraits(&self, trait_: Ty, self_ty: Ty) -> Vec<Ty> {
        crate::bounds::supertraits(self.db, trait_, self_ty)
    }

    /// `trait_` and every trait it requires, transitively.
    pub(crate) fn with_supertraits(&self, trait_: Ty, self_ty: Ty) -> Vec<Ty> {
        crate::bounds::with_supertraits(self.db, trait_, self_ty)
    }

    /// The traits that the bounds in scope give `ty`, a type parameter or an
    /// associated type of one.
    pub(crate) fn known_traits(&self, ty: Ty) -> Vec<Ty> {
        let ty = self.infer.resolve(ty);
        let known = crate::bounds::known(self.db, &self.bounds, ty).into_iter();
        let equal = &self.lower.equal;
        known.map(|t| equal.put(&self.infer.pool, t)).collect()
    }

    /// Whether `ty` implements `trait_`. A yes may bind variables of `ty` or
    /// of the trait's arguments, when only one implementation fits.
    pub(crate) fn implements(&mut self, ty: Ty, trait_: Ty) -> Answer {
        let trait_ = self.full_trait(trait_, ty);
        self.implements_at(ty, trait_, 0)
    }

    /// Like [`implements`](Self::implements), but true of a `dyn` that has
    /// the trait at all. Generic code may call every method of a trait; a
    /// call through the `dyn` is checked by itself, and a conversion to
    /// another `dyn` keeps the value behind it.
    pub(crate) fn has_behind(&mut self, ty: Ty, trait_: Ty) -> Answer {
        let ty = self.infer.shallow(ty);
        let TyKind::Dyn(traits) = self.kind(ty) else {
            return self.implements(ty, trait_);
        };
        if let TyKind::Is(_) = self.kind(trait_) {
            return self.implements(ty, trait_);
        }
        let trait_ = self.full_trait(trait_, ty);
        let has = self.behind(ty, &traits);
        match self.by_traits(&has, trait_) {
            Answer::No => self.implements_at(ty, trait_, 0),
            answer => answer,
        }
    }

    /// Whether the trait `item` is one of `has`, with any type arguments.
    fn has_trait_of(&self, has: &[Ty], item: &ItemRef) -> bool {
        let mut has = has.iter();
        has.any(|t| matches!(self.kind(*t), TyKind::Trait(i, _) if i == *item))
    }

    /// Whether the value behind the `dyn` type `ty` has the trait `item`: it
    /// is one of the traits that the type names, or of their supertraits.
    pub(crate) fn is_behind(&mut self, ty: Ty, item: &ItemRef) -> bool {
        let TyKind::Dyn(traits) = self.kind(self.infer.shallow(ty)) else {
            return false;
        };
        let has = self.behind(ty, &traits);
        self.has_trait_of(&has, item)
    }

    /// The traits of the `dyn` type `ty`, with their supertraits.
    fn behind(&mut self, ty: Ty, traits: &[Ty]) -> Vec<Ty> {
        traits
            .iter()
            .flat_map(|t| self.with_supertraits(self.full_trait(*t, ty), ty))
            .collect()
    }

    /// Whether every method of `trait_`, with those of its supertraits, can be
    /// passed on to the one type of an error set that the value has.
    fn works_for_sets(&self, trait_: Ty, ty: Ty) -> bool {
        let self_ty = self.intern(TyKind::SelfTy);
        self.with_supertraits(trait_, ty).into_iter().all(|t| {
            let TyKind::Trait(item, _) = self.kind(t) else {
                return false;
            };
            let sig = self.db.get::<ItemSignature>(&item);
            let SigKind::Trait {
                methods,
                consts,
                assoc,
                ..
            } = &sig.kind
            else {
                return false;
            };
            let fits = |m: &crate::signature::FnSig| {
                self.why_not_dyn(m).is_none() && !self.mentions(m.ret, self_ty)
            };
            !methods.is_empty() && assoc.is_empty() && consts.is_empty() && methods.iter().all(fits)
        })
    }

    /// Why the `dyn` type `ty` can't stand for a type with `trait_`: a
    /// constant without a value, or a method, of the trait or of its
    /// supertraits, that generic code couldn't call. A method with a default body isn't:
    /// the body can run for the `dyn` itself.
    fn not_through_dyn(&self, ty: Ty, trait_: Ty) -> Option<String> {
        let shown = display(self.db, self.infer.resolve(ty));
        self.with_supertraits(trait_, ty).into_iter().find_map(|t| {
            let TyKind::Trait(item, _) = self.kind(t) else {
                return None;
            };
            let SigKind::Trait {
                methods, consts, ..
            } = &self.db.get::<ItemSignature>(&item).kind
            else {
                return None;
            };
            if let Some(c) = consts.iter().find(|c| !c.has_body) {
                return Some(format!(
                    "the type `{shown}` has no value for the constant `{}`",
                    c.name
                ));
            }
            methods.iter().filter(|m| !m.has_body).find_map(|m| {
                let why = self.why_not_dyn(m)?;
                Some(format!("`{}` can't be called on `{shown}`: {why}", m.name))
            })
        })
    }

    fn implements_at(&mut self, ty: Ty, trait_: Ty, depth: u32) -> Answer {
        if depth > MAX_DEPTH {
            return Answer::Maybe;
        }
        if let TyKind::Is(want) = self.kind(trait_) {
            return self.is_same(ty, want);
        }
        let ty = self.infer.shallow(ty);
        let TyKind::Trait(item, args) = self.kind(trait_) else {
            return Answer::Maybe;
        };
        let std_name = (item.pkg == Pkg::Std).then(|| item.name.clone());
        if std_name.as_deref() == Some("Send") {
            let ty = self.infer.resolve(ty);
            return match crate::shape::not_send(self.db, ty, &self.bounds) {
                None => Answer::Yes,
                Some(why) if self.infer.var_kind(why.ty).is_some() => Answer::Maybe,
                Some(_) => Answer::No,
            };
        }
        // A number literal whose type is open: true of every integer type, or
        // of every float type.
        if args.is_empty()
            && let Some(name) = std_name.as_deref()
            && match self.infer.var_kind(ty) {
                Some(VarKind::Int) => COMMON.contains(&name) || name == "Step",
                Some(VarKind::Float) => COMMON.contains(&name) && name != "Hash",
                _ => false,
            }
        {
            return Answer::Yes;
        }
        match self.kind(ty) {
            _ if self.is_param(ty) => {
                let known = self.known_traits(ty);
                return self.by_traits(&known, trait_);
            }
            TyKind::Error | TyKind::Assoc(..) | TyKind::Infer(_) => return Answer::Maybe,
            TyKind::Never => return Answer::Yes,
            TyKind::Dyn(traits) => {
                let has = self.behind(ty, &traits);
                let snap = self.infer.snapshot();
                let answer = self.by_traits(&has, trait_);
                if answer == Answer::Yes && self.not_through_dyn(ty, trait_).is_some() {
                    self.infer.rollback(snap);
                    return Answer::No;
                }
                if answer != Answer::No || self.has_trait_of(&has, &item) {
                    return answer;
                }
                // `impl<T: Shape> Named for T` covers `Shape` itself.
            }
            TyKind::Scalar(s) => {
                if let Some(name) = &std_name
                    && let Some(answer) = self.scalar_impl(s, name, ty, &args)
                {
                    return answer;
                }
            }
            TyKind::Tuple(items) => {
                if let Some(name) = &std_name
                    && COMMON.contains(&&**name)
                {
                    return items.iter().fold(Answer::Yes, |a, t| {
                        a.and(self.implements_at(*t, trait_, depth + 1))
                    });
                }
            }
            // The value is one of the members.
            TyKind::ErrorSet(members) => {
                if std_name.as_deref() == Some("Eq") || self.works_for_sets(trait_, ty) {
                    return members.iter().fold(Answer::Yes, |a, t| {
                        a.and(self.implements_at(*t, trait_, depth + 1))
                    });
                }
            }
            TyKind::Array(elem, _) => {
                if let Some(name) = &std_name
                    && COMMON.contains(&&**name)
                {
                    return self.implements_at(elem, trait_, depth + 1);
                }
            }
            TyKind::Adt(ty_item, ty_args) => {
                let index = self.db.get::<TraitImpls>(&());
                if index.derives(&item, &ty_item) {
                    if std_name.as_deref() != Some("Plain") {
                        // `impl<T: Eq> Eq for Pair<T>`. An error shows its
                        // parts, and is itself `Debug`:
                        // `impl<T: Show + Debug> Error for Failed<T>`.
                        let of_param = match std_name.as_deref() {
                            Some("Error") => self.error_parts(),
                            _ => vec![trait_],
                        };
                        let sig = self.db.get::<ItemSignature>(&ty_item);
                        let params = sig.generics.iter().zip(ty_args.iter());
                        return params
                            .filter(|(g, _)| !g.length)
                            .flat_map(|(_, t)| of_param.iter().map(move |tr| (*t, *tr)))
                            .fold(Answer::Yes, |a, (t, tr)| {
                                a.and(self.implements_at(t, tr, depth + 1))
                            });
                    }
                    // `Option<T>` is plain only when `T` is.
                    let parts = crate::shape::parts(self.db, ty);
                    return parts.iter().fold(Answer::Yes, |a, t| {
                        a.and(self.implements_at(*t, trait_, depth + 1))
                    });
                }
                // A plain type is copied implicitly, so it is `Copy` too.
                if std_name.as_deref() == Some("Copy")
                    && let Some(plain) = crate::shape::plain_trait(self.db)
                    && index.derives(&plain, &ty_item)
                {
                    let plain = self.intern(TyKind::Trait(plain, [].into()));
                    if self.implements_at(ty, plain, depth + 1) == Answer::Yes {
                        return Answer::Yes;
                    }
                }
                if std_name.as_deref() == Some("From") && args.len() == 1 {
                    for f in index.from.iter().filter(|f| f.ty == ty_item) {
                        let snap = self.infer.snapshot();
                        if self.infer.unify(f.from, args[0]) {
                            return Answer::Yes;
                        }
                        self.infer.rollback(snap);
                    }
                }
            }
            _ => {}
        }
        self.by_impls(ty, trait_, depth)
    }

    /// What a derived `Error` requires of the type arguments.
    pub(crate) fn error_parts(&self) -> Vec<Ty> {
        let parts = ["Show", "Debug"].iter();
        parts.filter_map(|t| self.lang_trait(t, &[])).collect()
    }

    /// Whether `ty`, an associated type, is `want`, as `Item = Int` in a
    /// bound requires. A yes binds variables of both.
    fn is_same(&mut self, ty: Ty, want: Ty) -> Answer {
        let (ty, want) = (self.normalize(ty), self.normalize(want));
        if self.waits(ty) || self.waits(want) {
            return Answer::Maybe;
        }
        let snap = self.infer.snapshot();
        if self.infer.unify(ty, want) {
            return Answer::Yes;
        }
        self.infer.rollback(snap);
        Answer::No
    }

    /// Whether `ty` holds an associated type of a type still to be inferred.
    fn waits(&self, ty: Ty) -> bool {
        let pool = self.infer.pool.clone();
        let mut waits = false;
        pool.map_assoc(self.infer.resolve(ty), &mut |t| {
            waits |= !self.is_rigid(t);
            t
        });
        waits
    }

    /// The implementations of the core traits for a scalar type.
    fn scalar_impl(&mut self, s: Scalar, name: &str, ty: Ty, args: &[Ty]) -> Option<Answer> {
        let has = if s.is_integer() {
            COMMON.contains(&name)
                || ARITH.contains(&name)
                || (name == "Neg" && !s.name().starts_with('U'))
        } else if s.is_float() {
            (COMMON.contains(&name) && name != "Hash") || ARITH.contains(&name) || name == "Neg"
        } else if s == Scalar::Duration {
            COMMON.contains(&name) || matches!(name, "Add" | "Sub" | "Neg")
        } else {
            COMMON.contains(&name)
        };
        if !has {
            // A hand-written implementation in the standard library, such as
            // `From`, may still exist.
            return None;
        }
        // `Add<R = Self>`: the operand is the same type.
        if ARITH.contains(&name) {
            for a in args {
                let snap = self.infer.snapshot();
                if !self.infer.unify(*a, ty) {
                    self.infer.rollback(snap);
                    return Some(Answer::No);
                }
            }
        }
        Some(Answer::Yes)
    }

    /// Whether `trait_` is one of `has`, the traits that a type is known to
    /// implement. A yes binds the variables of its arguments.
    fn by_traits(&mut self, has: &[Ty], trait_: Ty) -> Answer {
        let TyKind::Trait(item, args) = self.kind(trait_) else {
            return Answer::Maybe;
        };
        // `T: Mul<Int> + Mul<Float>` has two bounds that may fit.
        let mut fits: Vec<Ty> = Vec::new();
        for b in has {
            if let TyKind::Trait(bi, bargs) = self.kind(*b)
                && bi == item
                && !fits.contains(b)
            {
                let snap = self.infer.snapshot();
                if self.same_args(&bargs, &args) {
                    fits.push(*b);
                }
                self.infer.rollback(snap);
            }
        }
        match fits.as_slice() {
            [] => Answer::No,
            [one] => {
                if let TyKind::Trait(_, bargs) = self.kind(*one) {
                    self.same_args(&bargs, &args);
                }
                Answer::Yes
            }
            _ => Answer::Maybe,
        }
    }

    fn same_args(&mut self, a: &[Ty], b: &[Ty]) -> bool {
        a.len() != b.len() || a.iter().zip(b).all(|(x, y)| self.infer.unify(*x, *y))
    }

    /// The traits `trait_` that `ty` implements, when its type arguments are
    /// still open and more than one fits.
    fn several(&mut self, ty: Ty, trait_: Ty) -> Vec<Ty> {
        let trait_ = self.infer.resolve(trait_);
        let ty = self.infer.resolve(ty);
        let TyKind::Trait(item, args) = self.kind(trait_) else {
            return Vec::new();
        };
        if self.unknown(ty) || !args.iter().any(|a| self.infer.pool.is_open(*a)) {
            return Vec::new();
        }
        let mut all: Vec<Ty> = Vec::new();
        if self.is_param(ty) {
            let known = self.known_traits(ty).into_iter();
            all.extend(known.filter(|t| matches!(self.kind(*t), TyKind::Trait(i, _) if i == item)));
        } else {
            for r in self.db.get::<TraitImpls>(&()).of(&item) {
                let Some(imp) = impl_at(self.db, r) else {
                    continue;
                };
                let snap = self.infer.snapshot();
                let fits = self.bind_impl(ty, trait_, r).is_some();
                self.infer.rollback(snap);
                if let Some((item, args)) = impl_trait(self.db, &imp).filter(|_| fits) {
                    all.push(self.intern(TyKind::Trait(item, args)));
                }
            }
        }
        all.sort_unstable();
        all.dedup();
        match all.len() {
            0 | 1 => Vec::new(),
            _ => all,
        }
    }

    /// `E0601`: a member of a trait that a type implements several times is
    /// used, and nothing says which one is meant.
    pub(crate) fn check_chosen(&mut self) {
        let chosen = std::mem::take(&mut self.chosen);
        if chosen.is_empty() || self.after_error() {
            return;
        }
        for c in chosen {
            let all = self.several(c.recv, c.trait_);
            let Some(first) = all.first() else { continue };
            let name = &c.name;
            let shown = |t: &Ty| display(self.db, *t);
            let mut names: Vec<String> = all
                .iter()
                .map(|t| format!("`{}.{name}`", shown(t)))
                .collect();
            names.sort();
            let last = names.pop().expect("there are several");
            let both = if names.len() == 1 { "both" } else { "all" };
            let msg = format!(
                "`{name}` is ambiguous: {} and {last} {both} apply",
                names.join(", ")
            );
            let first = shown(first);
            let help = match c.member {
                Member::Method => format!("call it through the trait: `{first}.{name}(…)`"),
                Member::Function => format!(
                    "call it in a function `fn f<T: {first}>`, where `T` has only this trait: `T.{name}(…)`"
                ),
                Member::Constant => format!(
                    "read it in a function `fn f<T: {first}>`, where `T` has only this trait: `T.{name}`"
                ),
            };
            let d = Diagnostic::error(codes::E0601, c.span, msg).help(help);
            self.push(d);
        }
    }

    /// For a struct, a variant or a scalar: the `impl` blocks of the trait.
    /// One implementation that fits binds the variables; several leave the
    /// answer open.
    fn by_impls(&mut self, ty: Ty, trait_: Ty, depth: u32) -> Answer {
        let TyKind::Trait(item, args) = self.kind(trait_) else {
            return Answer::Maybe;
        };
        let index = self.db.get::<TraitImpls>(&());
        let mut fits = Vec::new();
        let mut open = false;
        let ty_now = self.infer.shallow(ty);
        for r in index.of(&item) {
            let Some(imp) = impl_at(self.db, r) else {
                continue;
            };
            if !crate::traits::same_head(self.db, imp.self_ty, ty_now) {
                continue;
            }
            let Some((_, iargs)) = impl_trait(self.db, &imp) else {
                continue;
            };
            let snap = self.infer.snapshot();
            let map: Vec<(Rc<str>, Ty)> = imp
                .generics
                .iter()
                .map(|g| (g.name.clone(), self.infer.fresh(VarKind::Any)))
                .collect();
            let self_ty = subst(&self.infer.pool, imp.self_ty, &map);
            let itrait = self.intern(TyKind::Trait(item.clone(), iargs));
            let itrait = self.full_trait(subst(&self.infer.pool, itrait, &map), self_ty);
            let TyKind::Trait(_, iargs) = self.kind(itrait) else {
                continue;
            };
            let mut ok = self.infer.unify(self_ty, ty);
            for (x, y) in iargs.iter().zip(args.iter()) {
                ok = ok && self.infer.unify(*x, *y);
            }
            if !ok {
                self.infer.rollback(snap);
                continue;
            }
            // The conditions of the implementation.
            let answer = self.meets_bounds(&imp, &map, depth + 1);
            self.infer.rollback(snap.clone());
            match answer {
                Answer::Yes => fits.push(r.clone()),
                Answer::Maybe => open = true,
                Answer::No => {}
            }
        }
        match (fits.len(), open) {
            (1, false) => {
                // Do it again, keeping what it binds.
                self.bind_impl(ty, trait_, &fits[0]);
                Answer::Yes
            }
            (0, false) => Answer::No,
            _ => Answer::Maybe,
        }
    }

    /// Whether the types `map` for the type parameters of `imp` meet its
    /// bounds.
    pub(crate) fn meets_bounds(
        &mut self,
        imp: &crate::Impl,
        map: &[(Rc<str>, Ty)],
        depth: u32,
    ) -> Answer {
        let mut answer = Answer::Yes;
        for g in &imp.generics {
            let p = map.iter().find(|(n, _)| *n == g.name).map(|(_, t)| *t);
            for b in &g.bounds {
                if let Some(p) = p {
                    let b = subst(&self.infer.pool, *b, map);
                    answer = answer.and(self.implements_at(p, self.full_trait(b, p), depth));
                }
            }
        }
        for (t, bs) in &imp.wheres {
            let t = subst(&self.infer.pool, *t, map);
            for b in bs {
                let b = subst(&self.infer.pool, *b, map);
                answer = answer.and(self.implements_at(t, self.full_trait(b, t), depth));
            }
        }
        answer
    }

    /// Unifies `ty` and the trait's arguments with those of the
    /// implementation `r`; returns the substitution of its parameters.
    pub(crate) fn bind_impl(
        &mut self,
        ty: Ty,
        trait_: Ty,
        r: &crate::traits::ImplRef,
    ) -> Option<Vec<(Rc<str>, Ty)>> {
        let imp = impl_at(self.db, r)?;
        let (item, iargs) = impl_trait(self.db, &imp)?;
        let map: Vec<(Rc<str>, Ty)> = imp
            .generics
            .iter()
            .map(|g| (g.name.clone(), self.infer.fresh(VarKind::Any)))
            .collect();
        let self_ty = subst(&self.infer.pool, imp.self_ty, &map);
        let itrait = self.intern(TyKind::Trait(item, iargs));
        let itrait = self.full_trait(subst(&self.infer.pool, itrait, &map), self_ty);
        let mut ok = self.infer.unify(self_ty, ty);
        if let (TyKind::Trait(_, a), TyKind::Trait(_, b)) = (self.kind(itrait), self.kind(trait_)) {
            for (x, y) in a.iter().zip(b.iter()) {
                ok = ok && self.infer.unify(*x, *y);
            }
        }
        // A parameter may be known only from `Item = T` in a bound.
        for (t, bs) in &imp.wheres {
            for b in bs {
                if let TyKind::Is(want) = self.kind(*b) {
                    let pool = self.infer.pool.clone();
                    let (t, want) = (subst(&pool, *t, &map), subst(&pool, want, &map));
                    ok = ok && self.is_same(t, want) != Answer::No;
                }
            }
        }
        ok.then_some(map)
    }

    /// The associated type `name` of the implementation of `trait_` for
    /// `ty`: written in the `impl`, or the trait's default. `None` when it
    /// can't be known.
    pub(crate) fn assoc_of(&mut self, ty: Ty, trait_: Ty, name: &str) -> Option<Ty> {
        let trait_ = self.full_trait(trait_, ty);
        let TyKind::Trait(item, args) = self.kind(trait_) else {
            return None;
        };
        let ty = self.infer.shallow(ty);
        match self.kind(ty) {
            TyKind::Dyn(_) if let Some(t) = self.infer.given(ty, name) => return Some(t),
            TyKind::Dyn(_) if !self.is_behind(ty, &item) => {}
            TyKind::Param(_) | TyKind::SelfTy | TyKind::Dyn(_) | TyKind::Assoc(..) => {
                return Some(self.intern(TyKind::Assoc(ty, name.into())));
            }
            TyKind::Error | TyKind::Infer(_) => return None,
            _ => {}
        }
        // The scalar implementations: `Output = Self`.
        if matches!(self.kind(ty), TyKind::Scalar(_)) && name == "Output" {
            return Some(ty);
        }
        let index = self.db.get::<TraitImpls>(&());
        let refs: Vec<_> = index.of(&item).to_vec();
        for r in refs {
            if let Some(imp) = impl_at(self.db, &r)
                && !crate::traits::same_head(self.db, imp.self_ty, ty)
            {
                continue;
            }
            let snap = self.infer.snapshot();
            let Some(map) = self.bind_impl(ty, trait_, &r) else {
                self.infer.rollback(snap);
                continue;
            };
            let imp = impl_at(self.db, &r)?;
            if let Some(a) = imp.assoc.iter().find(|a| &*a.name == name) {
                return a.ty.map(|t| subst(&self.infer.pool, t, &map));
            }
            self.infer.rollback(snap);
        }
        // The trait's default.
        let sig = self.db.get::<ItemSignature>(&item);
        if let SigKind::Trait { assoc, .. } = &sig.kind
            && let Some(a) = assoc.iter().find(|a| &*a.name == name)
            && let Some(d) = a.ty
        {
            let map: Vec<(Rc<str>, Ty)> = sig
                .generics
                .iter()
                .map(|g| g.name.clone())
                .zip(args.iter().copied())
                .collect();
            return Some(self.replace_self(subst(&self.infer.pool, d, &map), ty));
        }
        None
    }

    /// Requires `ty` to implement `trait_` (`E0604`); an open answer is
    /// checked again at the end of the body.
    pub(crate) fn require(&mut self, ty: Ty, trait_: Ty, span: Span, note: Option<String>) {
        self.oblige(Obligation {
            ty,
            trait_,
            span,
            note,
            behind: false,
        });
    }

    /// Like [`require`](Self::require), for a call or a conversion.
    pub(crate) fn require_behind(&mut self, ty: Ty, trait_: Ty, span: Span, note: Option<String>) {
        self.oblige(Obligation {
            ty,
            trait_,
            span,
            note,
            behind: true,
        });
    }

    fn oblige(&mut self, o: Obligation) {
        let answer = match o.behind {
            true => self.has_behind(o.ty, o.trait_),
            false => self.implements(o.ty, o.trait_),
        };
        match answer {
            Answer::Yes => {}
            Answer::No => self.not_implemented(o.ty, o.trait_, o.span, o.note),
            Answer::Maybe => self.pending.push(o),
        }
    }

    fn not_implemented(&mut self, ty: Ty, trait_: Ty, span: Span, note: Option<String>) {
        if let TyKind::Is(want) = self.kind(trait_) {
            let base = display(self.db, self.infer.resolve(ty));
            let found = self.normalize(ty);
            let want = self.normalize(want);
            let (found_s, want_s) = (self.show(found), self.show(want));
            let msg = if matches!(self.kind(found), TyKind::Assoc(..)) {
                format!("`{base}` isn't known to be {want_s}")
            } else {
                format!("`{base}` is {found_s}, expected {want_s}")
            };
            let mut d = Diagnostic::error(codes::E0604, span, msg);
            if let Some(n) = note {
                d = d.note(n);
            }
            self.push(d);
            return;
        }
        let ty_s = self.show(ty);
        let tr = crate::ty::display(self.db, self.infer.resolve(trait_));
        let mut d = Diagnostic::error(
            codes::E0604,
            span,
            match self.kind(self.infer.shallow(ty)) {
                TyKind::Dyn(_) => format!("the type {ty_s} doesn't implement the trait `{tr}`"),
                _ => format!("{ty_s} doesn't implement `{tr}`"),
            },
        );
        if let Some(n) = note {
            d = d.note(n);
        }
        let ty = self.infer.shallow(ty);
        if matches!(self.kind(ty), TyKind::Assoc(..)) && self.is_param(ty) {
            let ty = display(self.db, self.infer.resolve(ty));
            d = d.help(format!("add `where {ty}: {tr}`"));
        }
        if matches!(self.kind(ty), TyKind::Dyn(_))
            && self.has_behind(ty, trait_) == Answer::Yes
            && let Some(why) = self.not_through_dyn(ty, trait_)
        {
            let shown = display(self.db, self.infer.resolve(ty));
            d = d.note(why).help(format!(
                "values of the type `{shown}` can have different types; \
                 for values of one type, use a type parameter: `<T: {shown}>`"
            ));
        }
        self.push(d);
    }

    /// Checks the requirements left open, now that more types are known.
    pub(crate) fn settle(&mut self) {
        for _ in 0..4 {
            self.settle_projections();
            let pending = std::mem::take(&mut self.pending);
            if pending.is_empty() {
                return;
            }
            let before = pending.len();
            for o in pending {
                self.oblige(o);
            }
            if self.pending.len() == before {
                return;
            }
        }
    }

    /// Gives the associated types left open the type they stand for, where
    /// it is known by now (`E0201` when another one was used).
    pub(crate) fn settle_projections(&mut self) {
        for p in std::mem::take(&mut self.projections) {
            let base = self.infer.resolve(p.base);
            let ty = self.intern(TyKind::Assoc(base, p.name.clone()));
            let ty = match p.trait_ {
                Some(t) if crate::concrete::implements_often(self.db, t, base) => {
                    match self.implements_once(base, t) {
                        true => self.assoc_of(base, t, &p.name).unwrap_or(ty),
                        false => ty,
                    }
                }
                _ => ty,
            };
            let ty = match (self.kind(ty), p.trait_) {
                // Which implementation it is depends on what is still open.
                (TyKind::Assoc(b, _), Some(t))
                    if b == base && crate::concrete::implements_often(self.db, t, base) =>
                {
                    ty
                }
                _ => self.normalize(ty),
            };
            if matches!(self.kind(ty), TyKind::Assoc(..)) && !self.is_rigid(base) {
                self.projections.push(p);
            } else if !self.infer.unify(p.var, ty) {
                let msg = format!("expected {}, found {}", self.show(ty), self.show(p.var));
                self.err(codes::E0201, p.span, msg);
            }
        }
    }

    /// Whether `ty` is an associated type that waits for the arguments of its
    /// trait.
    pub(crate) fn is_projected(&self, ty: Ty) -> bool {
        let ty = self.infer.shallow(ty);
        let mut waiting = self.projections.iter().filter(|p| p.trait_.is_some());
        self.infer.var_kind(ty).is_some() && waiting.any(|p| self.infer.shallow(p.var) == ty)
    }

    /// Whether an associated type of `ty` stays as it is: `ty` is a type
    /// parameter, or an associated type of one.
    fn is_rigid(&self, ty: Ty) -> bool {
        match self.kind(self.infer.shallow(ty)) {
            TyKind::Param(_) | TyKind::SelfTy | TyKind::Dyn(_) | TyKind::Error => true,
            TyKind::Assoc(base, _) => self.is_rigid(base),
            _ => false,
        }
    }

    /// `sig` for one use of it, with each `T.Out` that a bound `T: Join<Int>`
    /// declares looked up through that bound: a type can implement both `Join`
    /// and `Join<Int>`. `map` has the arguments of the use, and `extra` the
    /// bounds that `sig` doesn't have.
    pub(crate) fn through_bounds(
        &mut self,
        sig: Rc<crate::FnSig>,
        map: &[(Rc<str>, Ty)],
        extra: &[(Ty, Ty)],
        span: Span,
    ) -> Rc<crate::FnSig> {
        let pool = self.infer.pool.clone();
        let tys = sig.params.iter().map(|p| p.ty).chain([sig.ret, sig.fails]);
        let wheres = sig.wheres.iter().map(|w| w.0);
        if !tys.chain(wheres).any(|t| self.has_assoc(t)) {
            return sig;
        }
        let mut bounds = extra.to_vec();
        bounds.extend(Checker::bounds_of(&sig.generics, &sig.wheres, &pool));
        let mut found: Vec<(Ty, Ty)> = Vec::new();
        for (of, trait_) in bounds {
            let names = crate::concrete::assoc_names(self.db, trait_);
            if names.is_empty() {
                continue;
            }
            let base = self.infer.resolve(subst(&pool, of, map));
            let base = self.normalize(base);
            let trait_ = self.full_trait(subst(&pool, trait_, map), base);
            let open = matches!(self.kind(base), TyKind::Infer(_));
            // What a call fails with has a way of its own to be decided
            // later, by the name of the associated type.
            let one_way = matches!(self.kind(trait_), TyKind::Trait(_, a) if a.is_empty());
            if open && one_way && self.has_assoc(sig.fails) {
                continue;
            }
            if self.is_param(base) {
                self.one_bound(&sig, of, base, &names, span);
            }
            if !open && !crate::concrete::implements_often(self.db, trait_, base) {
                continue;
            }
            for name in names {
                let assoc = self.intern(TyKind::Assoc(of, name.clone()));
                if found.iter().any(|f| f.0 == assoc) {
                    continue;
                }
                let var = self.infer.fresh(VarKind::Any);
                self.projections.push(Projection {
                    base,
                    trait_: Some(trait_),
                    name: name.clone(),
                    var,
                    span,
                });
                // `subst` leaves a variable alone.
                found.push((assoc, var));
            }
        }
        if found.is_empty() {
            return sig;
        }
        self.settle_projections();
        let put = |t: Ty| {
            pool.map_assoc(t, &mut |t| {
                found.iter().find(|f| f.0 == t).map_or(t, |f| f.1)
            })
        };
        let mut sig = (*sig).clone();
        for p in &mut sig.params {
            p.ty = put(p.ty);
        }
        sig.ret = put(sig.ret);
        sig.fails = put(sig.fails);
        for (t, bs) in &mut sig.wheres {
            *t = put(*t);
            bs.iter_mut().for_each(|b| *b = put(*b));
        }
        for g in &mut sig.generics {
            g.bounds.iter_mut().for_each(|b| *b = put(*b));
        }
        Rc::new(sig)
    }

    /// The bounds known for the type parameter `base` that declare the
    /// associated type `name`.
    pub(crate) fn bounds_with(&self, base: Ty, name: &str) -> Vec<Ty> {
        let mut out = self.known_traits(base);
        out.retain(|t| {
            matches!(self.kind(*t), TyKind::Trait(i, _)
                if crate::lower::declares_assoc(self.db, &i, name))
        });
        out
    }

    /// `E0601`: `sig` uses an associated type of the type parameter `base`,
    /// written `of` in it, and two bounds of `base` declare it, as in
    /// `T: Join + Join<Int>`. Nothing can say which of them `T.Out` is.
    fn one_bound(&mut self, sig: &crate::FnSig, of: Ty, base: Ty, names: &[Rc<str>], span: Span) {
        let pool = self.infer.pool.clone();
        let tys = sig.params.iter().map(|p| p.ty).chain([sig.ret, sig.fails]);
        let mut used = None;
        for ty in tys {
            pool.map_assoc(ty, &mut |t| {
                if let TyKind::Assoc(b, n) = pool.kind(t)
                    && b == of
                    && names.contains(&n)
                {
                    used.get_or_insert(n);
                }
                t
            });
        }
        if let Some(name) = used
            && let [first, second, ..] = self.bounds_with(base, &name)[..]
        {
            let (first, second) = (self.show(first), self.show(second));
            let msg = format!(
                "`{}.{name}` is ambiguous: the bounds {first} and {second} both declare it",
                display(self.db, base)
            );
            let help = "use two type parameters, each with one of the bounds";
            self.push(Diagnostic::error(codes::E0601, span, msg).help(help));
        }
    }

    /// Like `normalize`, for the types of a call: an associated type that
    /// can't be known yet becomes a variable, settled later. The variable
    /// must not be undone, so this isn't for use before a `rollback`.
    pub(crate) fn normalize_open(&mut self, ty: Ty, span: Span) -> Ty {
        if !self.has_assoc(ty) {
            return self.infer.shallow(ty);
        }
        let ty = self.normalize(ty);
        self.open_assoc(ty, span)
    }

    fn open_assoc(&mut self, ty: Ty, span: Span) -> Ty {
        if !self.has_assoc(ty) {
            return ty;
        }
        let pool = self.infer.pool.clone();
        let list = |c: &mut Self, tys: &[Ty]| -> Rc<[Ty]> {
            tys.iter().map(|t| c.open_assoc(*t, span)).collect()
        };
        let kind = match pool.kind(ty) {
            TyKind::Assoc(base, _) if self.is_rigid(base) => return ty,
            TyKind::Assoc(base, name) => {
                let var = self.infer.fresh(VarKind::Any);
                self.projections.push(Projection {
                    base,
                    trait_: None,
                    name,
                    var,
                    span,
                });
                return var;
            }
            TyKind::Tuple(items) => TyKind::Tuple(list(self, &items)),
            TyKind::Array(t, len) => {
                TyKind::Array(self.open_assoc(t, span), self.open_assoc(len, span))
            }
            TyKind::Adt(item, args) => TyKind::Adt(item, list(self, &args)),
            TyKind::Trait(item, args) => TyKind::Trait(item, list(self, &args)),
            TyKind::Dyn(parts) => TyKind::Dyn(list(self, &parts)),
            TyKind::Given(name, t) => TyKind::Given(name, self.open_assoc(t, span)),
            TyKind::Fn(ps, r, f) => {
                let ps = ps
                    .iter()
                    .map(|(c, t)| (*c, self.open_assoc(*t, span)))
                    .collect();
                TyKind::Fn(ps, self.open_assoc(r, span), self.open_assoc(f, span))
            }
            _ => return ty,
        };
        pool.intern(kind)
    }

    /// Whether `ty` implements `trait_`, or will if it does at all through
    /// the only implementation there is for types like it.
    pub(crate) fn implements_once(&mut self, ty: Ty, trait_: Ty) -> bool {
        match self.implements(ty, trait_) {
            Answer::Yes => true,
            Answer::No => false,
            Answer::Maybe => {
                let ty = self.infer.shallow(ty);
                let TyKind::Trait(item, _) = self.kind(trait_) else {
                    return false;
                };
                if !matches!(self.kind(ty), TyKind::Adt(..)) {
                    return false;
                }
                let index = self.db.get::<TraitImpls>(&());
                let same = index.of(&item).iter().filter(|r| {
                    impl_at(self.db, r)
                        .is_some_and(|i| crate::traits::same_head(self.db, i.self_ty, ty))
                });
                same.count() == 1
            }
        }
    }

    /// The traits whose methods a call can use: those in the scope of the
    /// file and those of the prelude.
    pub(crate) fn traits_in_scope(&mut self) -> Rc<Vec<ItemRef>> {
        if let Some(t) = &self.scope_traits {
            return t.clone();
        }
        let out = self.db.get::<crate::traits::ScopeTraits>(&self.lower.file);
        self.scope_traits = Some(out.clone());
        out
    }
}
