//! Methods of traits, associated types, and the bounds a call must meet
//! (`https://github.com/tsootr/reference/blob/main/types.md`, method resolution and generics).

use super::Checker;
use super::expr::FnFrom;
use super::solve::Answer;
use super::solve::{Chosen, HasAssoc, Member};
use crate::fnref::FnRef;
use crate::infer::VarKind;
use crate::lower::{Expect, subst};
use crate::signature::{FnSig, ItemSignature, Param, Receiver, SigKind};
use crate::traits::TraitImpls;
use crate::ty::{ItemRef, Ty, TyKind, display};
use base::diag::{Diagnostic, codes};
use base::source::Span;
use std::rc::Rc;
use syntax::Node;

/// A method found for a type.
#[derive(Clone, Debug)]
pub(crate) struct Method {
    pub sig: Rc<FnSig>,
    /// The substitution of the type parameters of its `impl` or trait, and
    /// of its own.
    pub map: Vec<(Rc<str>, Ty)>,
    /// Bounds the call must meet besides those of the method: those of its
    /// `impl`, or the receiver's implementation of the trait.
    pub extra: Vec<(Ty, Ty)>,
    pub from: FnFrom,
}

/// What a lookup of a trait method found.
pub(crate) enum Lookup {
    Found(Method),
    /// Reported: several traits provide the method.
    Ambiguous,
    NotFound,
}

impl Checker<'_> {
    /// The trait's method `name`, if the trait declares it.
    pub(crate) fn trait_fn(&self, trait_: &ItemRef, name: &str) -> Option<FnSig> {
        match &self.db.get::<ItemSignature>(trait_).kind {
            SigKind::Trait { methods, .. } => methods.iter().find(|m| &*m.name == name).cloned(),
            _ => None,
        }
    }

    /// The trait's constant or method `name`, if the trait declares it.
    fn trait_member(&self, trait_: &ItemRef, name: &str, constant: bool) -> Option<FnSig> {
        match constant {
            true => crate::traits::trait_const(self.db, trait_, name),
            false => self.trait_fn(trait_, name),
        }
    }

    /// The traits whose methods `recv` may use: its bounds for a type
    /// parameter, its traits for `dyn`, and the traits in scope otherwise,
    /// each with variables for its arguments.
    fn candidate_traits(&mut self, recv: Ty, name: &str, constant: bool) -> Vec<Ty> {
        match self.kind(recv) {
            _ if self.is_param(recv) => {
                // Of two bounds with the same trait, the use decides.
                let known = self.known_traits(recv);
                let item = |c: &Self, t: Ty| match c.kind(t) {
                    TyKind::Trait(item, args) => Some((item, args.len())),
                    _ => None,
                };
                let mut out = Vec::new();
                for t in &known {
                    let of = item(self, *t);
                    let twice = known.iter().any(|o| o != t && item(self, *o) == of);
                    out.push(match of.filter(|_| twice) {
                        Some((item, n)) => {
                            let args = (0..n).map(|_| self.infer.fresh(VarKind::Any)).collect();
                            self.intern(TyKind::Trait(item, args))
                        }
                        None => *t,
                    });
                }
                out
            }
            TyKind::Dyn(_) if let Some(own) = self.own_traits(recv, name, constant) => own,
            _ => {
                let scope = self.traits_in_scope();
                let named: Vec<&ItemRef> = scope
                    .iter()
                    .filter(|item| self.trait_member(item, name, constant).is_some())
                    .collect();
                named
                    .into_iter()
                    .map(|item| {
                        let n = self.db.get::<ItemSignature>(item).generics.len();
                        let args: Rc<[Ty]> =
                            (0..n).map(|_| self.infer.fresh(VarKind::Any)).collect();
                        self.intern(TyKind::Trait(item.clone(), args))
                    })
                    .collect()
            }
        }
    }

    /// The traits behind the `dyn` type `recv`, if one of them declares
    /// `name`. Otherwise an `impl` for every type with a bound may have it.
    fn own_traits(&self, recv: Ty, name: &str, constant: bool) -> Option<Vec<Ty>> {
        let TyKind::Dyn(traits) = self.kind(recv) else {
            return None;
        };
        let all = traits.iter();
        let all = all.flat_map(|t| self.with_supertraits(self.full_trait(*t, recv), recv));
        let all: Vec<Ty> = all.collect();
        let declares = |t: &Ty| {
            matches!(self.kind(*t), TyKind::Trait(item, _)
                if self.trait_member(&item, name, constant).is_some())
        };
        all.iter().any(declares).then_some(all)
    }

    /// The method `name` of a trait that `recv` implements (`E0601` when
    /// several do). With `static_only`, only functions without `self`.
    pub(crate) fn trait_method(&mut self, recv: Ty, name: &str, span: Span) -> Lookup {
        let found = self.of_trait(recv, name, false, span);
        if let Lookup::Found(m) = &found {
            let member = match m.sig.receiver {
                Some(_) => Member::Method,
                None => Member::Function,
            };
            self.note_chosen(m, name, member, span);
        }
        found
    }

    /// Remembers a member of a trait with type arguments (see
    /// [`check_chosen`](Self::check_chosen)).
    fn note_chosen(&mut self, m: &Method, name: &str, member: Member, span: Span) {
        if let Some((recv, trait_)) = m.extra.first().copied()
            && matches!(self.kind(trait_), TyKind::Trait(_, args) if !args.is_empty())
        {
            self.chosen.push(Chosen {
                recv,
                trait_,
                name: name.into(),
                member,
                span,
            });
        }
    }

    /// The type of the constant `name` of a trait that `ty` implements, and
    /// how it is computed. `None` for a type that has no such constant.
    pub(crate) fn trait_const(
        &mut self,
        ty: Ty,
        name: &str,
        span: Span,
    ) -> Option<(Ty, crate::FnUse)> {
        match self.of_trait(ty, name, true, span) {
            Lookup::Found(m) => {
                self.note_chosen(&m, name, Member::Constant, span);
                for (t, b) in &m.extra {
                    let note = format!("`{name}` requires `{}`", self.show_bound(*b));
                    self.require(*t, *b, span, Some(note));
                }
                let of = subst(&self.infer.pool, m.sig.ret, &m.map);
                Some((self.normalize_open(of, span), m.from.used(&m.map)))
            }
            Lookup::Ambiguous | Lookup::NotFound => None,
        }
    }

    /// Whether a trait that `ty` implements declares the constant `name`.
    pub(crate) fn has_trait_const(&mut self, ty: Ty, name: &str) -> bool {
        let snap = self.infer.snapshot();
        let found = self.of_trait(ty, name, true, Span::new(self.lower.file, 0, 0));
        self.infer.rollback(snap);
        !matches!(found, Lookup::NotFound)
    }

    fn show_bound(&mut self, b: Ty) -> String {
        display(self.db, self.infer.resolve(b))
    }

    /// The constant or the method `name` of a trait that `recv` implements.
    fn of_trait(&mut self, recv: Ty, name: &str, constant: bool, span: Span) -> Lookup {
        let recv = self.infer.shallow(recv);
        if self.unknown(recv) {
            return Lookup::NotFound;
        }
        let mut yes = Vec::new();
        let mut maybe = Vec::new();
        for t in self.candidate_traits(recv, name, constant) {
            let TyKind::Trait(item, _) = self.kind(t) else {
                continue;
            };
            if self.trait_member(&item, name, constant).is_none() {
                continue;
            }
            if yes
                .iter()
                .chain(&maybe)
                .any(|(i, _): &(ItemRef, Ty)| *i == item)
            {
                continue;
            }
            let snap = self.infer.snapshot();
            let answer = match self.kind(recv) {
                // A bound or a `dyn` trait is implemented by definition.
                TyKind::Dyn(_) if self.is_behind(recv, &item) => Answer::Yes,
                _ if self.is_param(recv) => Answer::Yes,
                _ => self.implements(recv, t),
            };
            self.infer.rollback(snap);
            match answer {
                Answer::Yes => yes.push((item, t)),
                Answer::Maybe => maybe.push((item, t)),
                Answer::No => {}
            }
        }
        let chosen = match (yes.len(), maybe.len()) {
            (1, _) => yes.remove(0),
            (0, 1) => maybe.remove(0),
            (0, 0) => return Lookup::NotFound,
            // A literal is an `Int` or a `Float` when nothing else says so.
            (0, _) if self.infer.default_number(recv) => {
                return self.of_trait(recv, name, constant, span);
            }
            _ => {
                let could = yes.is_empty();
                let yes = if could { maybe } else { yes };
                let names: Vec<String> = yes
                    .iter()
                    .map(|(i, _)| format!("`{}.{name}`", i.name))
                    .collect();
                let msg = format!(
                    "`{name}` is ambiguous: {} both {}",
                    names.join(" and "),
                    if could { "could apply" } else { "apply" }
                );
                let first = &yes[0].0.name;
                let help = match constant {
                    false => format!("call it through the trait: `{first}.{name}(…)`"),
                    true => format!(
                        "read it in a function `fn f<T: {first}>`, where `T` has only this trait: `T.{name}`"
                    ),
                };
                let d = Diagnostic::error(codes::E0601, span, msg).help(help);
                self.push(d);
                return Lookup::Ambiguous;
            }
        };
        let (item, trait_) = chosen;
        let behind = self.is_behind(recv, &item);
        if !self.is_param(recv) && !behind {
            // Bind what the one implementation fixes.
            self.implements(recv, trait_);
        }
        let m = self.trait_member(&item, name, constant);
        let m = m.expect("the trait declares it");
        if behind {
            self.check_dyn_call(&m, recv, span);
            if let Some(assoc) = self.not_given(&m, recv) {
                let why = format!("`{name}` can't be called on");
                self.err_not_given(&why, recv, &item, &assoc, span);
                return Lookup::Ambiguous;
            }
        }
        Lookup::Found(self.trait_method_sig(&item, trait_, &m, recv))
    }

    /// A trait's method as called on `recv`: `Self` is `recv`, the trait's
    /// parameters are its arguments, and the receiver implements the trait.
    fn trait_method_sig(&mut self, item: &ItemRef, trait_: Ty, m: &FnSig, recv: Ty) -> Method {
        let generics = self.db.get::<ItemSignature>(item).generics.clone();
        let args = match self.kind(trait_) {
            TyKind::Trait(_, a) => a,
            _ => Rc::new([]),
        };
        let mut map: Vec<(Rc<str>, Ty)> = generics
            .iter()
            .map(|g| g.name.clone())
            .zip(args.iter().copied())
            .collect();
        map.extend(self.fresh_names(m.generics.iter().map(|g| g.name.clone())));
        let this = self.shielded(recv, &map);
        let args = args.iter().map(|a| self.shielded(*a, &map)).collect();
        let trait_ = self.intern(TyKind::Trait(item.clone(), args));
        let sig = self.sig_with_self(m, this);
        Method {
            sig: Rc::new(sig),
            map,
            extra: vec![(this, trait_)],
            from: FnFrom {
                func: FnRef::TraitMethod {
                    trait_: item.clone(),
                    name: m.name.clone(),
                },
                self_ty: Some(recv),
                cap: false,
            },
        }
    }

    /// `ty`, a type of the caller, for use in a signature in which `map` is
    /// still to be put in. A type parameter of the caller may have the name
    /// of one in `map`, so such a type is put behind a variable, which
    /// `subst` leaves alone.
    fn shielded(&mut self, ty: Ty, map: &[(Rc<str>, Ty)]) -> Ty {
        let ty = self.infer.resolve(ty);
        if subst(&self.infer.pool, ty, map) == ty {
            return ty;
        }
        let var = self.infer.fresh(VarKind::Any);
        self.infer.unify(var, ty);
        var
    }

    pub(crate) fn fresh_names(
        &mut self,
        names: impl Iterator<Item = Rc<str>>,
    ) -> Vec<(Rc<str>, Ty)> {
        names.map(|n| (n, self.infer.fresh(VarKind::Any))).collect()
    }

    /// `m` with `Self` replaced by `self_ty`.
    pub(crate) fn sig_with_self(&self, m: &FnSig, self_ty: Ty) -> FnSig {
        let mut sig = m.clone();
        for p in &mut sig.params {
            p.ty = self.replace_self(p.ty, self_ty);
        }
        sig.ret = self.replace_self(sig.ret, self_ty);
        sig.fails = self.replace_self(sig.fails, self_ty);
        for g in &mut sig.generics {
            for b in &mut g.bounds {
                *b = self.replace_self(*b, self_ty);
            }
        }
        for (t, bs) in &mut sig.wheres {
            *t = self.replace_self(*t, self_ty);
            for b in bs {
                *b = self.replace_self(*b, self_ty);
            }
        }
        sig
    }

    /// `Trait.name`: the trait's function, with the receiver, if it has
    /// one, as its first parameter. For a capability, `C.name` calls the
    /// implementation currently provided, which is the receiver.
    pub(crate) fn trait_path_fn(
        &mut self,
        item: &ItemRef,
        given: Option<&[Ty]>,
        name: &str,
        span: Span,
    ) -> Option<Method> {
        let m = self.trait_fn(item, name)?;
        if crate::traits::is_capability(self.db, item) {
            let trait_ = self.intern(TyKind::Trait(item.clone(), Rc::new([])));
            let recv = self.intern(TyKind::Dyn(Rc::new([trait_])));
            let mut method = self.trait_method_sig(item, trait_, &m, recv);
            method.extra.clear();
            method.from.cap = true;
            // The implementation is there, also for a function without `self`.
            if let Some(why) = self.needs_the_type(&m) {
                self.refuse_call(&m, recv, span, why);
            }
            return Some(method);
        }
        let n = self.db.get::<ItemSignature>(item).generics.len();
        // An argument that is left out is open, like all of them in
        // `Conv.to(x)`.
        let given = given.unwrap_or_default().iter().copied();
        let open = (given.len()..n).map(|_| self.infer.fresh(VarKind::Any));
        let args: Rc<[Ty]> = given.chain(open).collect();
        let trait_ = self.intern(TyKind::Trait(item.clone(), args));
        let recv = self.infer.fresh(VarKind::Any);
        let mut method = self.trait_method_sig(item, trait_, &m, recv);
        self.by_trait.push((item.clone(), m.clone(), recv, span));
        if m.receiver.is_some() {
            self.note_chosen(&method, name, Member::Method, span);
        }
        if let Some(r) = m.receiver {
            let mut sig = (*method.sig).clone();
            sig.receiver = None;
            sig.params.insert(
                0,
                Param {
                    name: "self".into(),
                    convention: match r {
                        Receiver::Read => None,
                        Receiver::Mut => Some("mut".into()),
                        Receiver::Own => Some("own".into()),
                    },
                    ty: recv,
                    has_default: false,
                },
            );
            method.sig = Rc::new(sig);
        }
        Some(method)
    }

    /// Checks the functions named through their trait, `Shape.area`, that
    /// turned out to be called on a `dyn`.
    pub(crate) fn check_by_trait(&mut self) {
        for (item, m, recv, span) in std::mem::take(&mut self.by_trait) {
            let recv = self.infer.resolve(recv);
            if self.is_behind(recv, &item) {
                self.check_dyn_call(&m, recv, span);
            }
            if m.receiver.is_none() && self.infer.var_kind(recv) == Some(VarKind::Any) {
                let name = &m.name;
                let msg = format!("nothing says for which type `{name}` is called");
                let d = Diagnostic::error(codes::E0204, span, msg);
                self.push(d.help(format!(
                    "write a type that implements the trait before `.{name}`"
                )));
            }
        }
    }

    /// Whether the result `ret` holds a `Self` that can't become a `dyn`:
    /// one that is neither the result nor the value of an `Option`.
    fn returns_inside(&self, ret: Ty, self_ty: Ty) -> bool {
        let inside = self.as_lang(ret, "Option").map_or(ret, |args| args[0]);
        inside != self_ty && self.mentions(inside, self_ty)
    }

    /// Why the method `m` of a trait can't be called through `dyn`: there is
    /// no one function to call, or its result has a `Self` that can't
    /// become a `dyn`.
    pub(crate) fn why_not_dyn(&self, m: &FnSig) -> Option<&'static str> {
        match m.receiver {
            None => Some("it has no `self` parameter"),
            Some(_) => self.needs_the_type(m),
        }
    }

    /// Why the function `m` of a trait can't be called without knowing the type that
    /// implements it.
    fn needs_the_type(&self, m: &FnSig) -> Option<&'static str> {
        let self_ty = self.intern(TyKind::SelfTy);
        if !m.generics.is_empty() {
            Some("it has type parameters")
        } else if m.params.iter().any(|p| self.mentions(p.ty, self_ty)) {
            Some("it takes `Self` as a parameter")
        } else if self.mentions(m.fails, self_ty) {
            Some("it fails with `Self`")
        } else if self.returns_inside(m.ret, self_ty) {
            Some("it returns `Self` inside another type")
        } else {
            None
        }
    }

    /// `E0608`: a method that can't be called through `dyn` is.
    fn check_dyn_call(&mut self, m: &FnSig, recv: Ty, span: Span) {
        if let Some(why) = self.why_not_dyn(m) {
            self.refuse_call(m, recv, span, why);
        }
    }

    fn refuse_call(&mut self, m: &FnSig, recv: Ty, span: Span, why: &str) {
        let shown = display(self.db, recv);
        let msg = format!("`{}` can't be called on `{shown}`: {why}", m.name);
        self.err(codes::E0608, span, msg);
    }

    /// An associated type in the signature of `m` that the `dyn` type `recv`
    /// doesn't give.
    fn not_given(&self, m: &FnSig, recv: Ty) -> Option<Rc<str>> {
        let pool = self.infer.pool.clone();
        let mut missing = None;
        let tys = m.params.iter().map(|p| p.ty).chain([m.ret, m.fails]);
        for ty in tys {
            pool.map_assoc(ty, &mut |t| {
                if let TyKind::Assoc(base, name) = pool.kind(t)
                    && base == pool.intern(TyKind::SelfTy)
                    && self.infer.given(recv, &name).is_none()
                {
                    missing.get_or_insert(name);
                }
                t
            });
        }
        missing
    }

    /// `E0608`: what `what` says needs the associated type `name` of `recv`,
    /// a `dyn` of the trait `item` that doesn't give it.
    pub(crate) fn err_not_given(
        &mut self,
        what: &str,
        recv: Ty,
        item: &ItemRef,
        name: &str,
        span: Span,
    ) {
        let shown = display(self.db, self.infer.resolve(recv));
        let msg = format!("{what} `{shown}`: the type doesn't say what `{name}` is");
        let mut d = Diagnostic::error(codes::E0608, span, msg);
        let direct = match self.kind(recv) {
            TyKind::Dyn(ts) => ts
                .iter()
                .any(|t| matches!(self.kind(*t), TyKind::Trait(i, _) if i == *item)),
            _ => false,
        };
        if direct {
            d = d.help(format!("give it in the type: `{}<{name} = …>`", item.name));
        }
        self.push(d);
    }

    /// The type written at `node`: `A.Item` is the type that it stands for.
    pub(crate) fn written(&mut self, node: Node) -> Ty {
        let ty = self.lower.lower(node, Expect::Type);
        self.normalize(ty)
    }

    /// Whether `ty` contains an associated type.
    pub(crate) fn has_assoc(&self, ty: Ty) -> bool {
        if self.infer.pool.is_settled(ty) {
            return false;
        }
        match self.kind(ty) {
            TyKind::Assoc(..) | TyKind::Later(_) => true,
            TyKind::Tuple(items) | TyKind::ErrorSet(items) | TyKind::Dyn(items) => {
                items.iter().any(|t| self.has_assoc(*t))
            }
            TyKind::Adt(_, args) | TyKind::Trait(_, args) => {
                args.iter().any(|t| self.has_assoc(*t))
            }
            TyKind::Array(t, len) => self.has_assoc(t) || self.has_assoc(len),
            TyKind::Is(t) | TyKind::Given(_, t) => self.has_assoc(t),
            TyKind::Fn(ps, r, f) => {
                ps.iter().any(|(_, t)| self.has_assoc(*t)) || self.has_assoc(r) || self.has_assoc(f)
            }
            _ => false,
        }
    }

    /// Whether `ty` contains `part`, other than to name one of its associated
    /// types.
    pub(crate) fn mentions(&self, ty: Ty, part: Ty) -> bool {
        if ty == part {
            return true;
        }
        match self.kind(ty) {
            TyKind::Tuple(items) | TyKind::Dyn(items) | TyKind::ErrorSet(items) => {
                items.iter().any(|t| self.mentions(*t, part))
            }
            TyKind::Adt(_, args) | TyKind::Trait(_, args) => {
                args.iter().any(|t| self.mentions(*t, part))
            }
            TyKind::Array(t, _) | TyKind::Is(t) | TyKind::Given(_, t) => self.mentions(t, part),
            TyKind::Fn(ps, r, f) => {
                ps.iter().any(|(_, t)| self.mentions(*t, part))
                    || self.mentions(r, part)
                    || self.mentions(f, part)
            }
            _ => false,
        }
    }

    /// `ty` with each associated type of a known type replaced by the type
    /// its implementation gives: `Self.Output` of `Money` is `Money`.
    pub(crate) fn normalize(&mut self, ty: Ty) -> Ty {
        let ty = self.infer.shallow(ty);
        if !self.has_assoc(ty) {
            return ty;
        }
        let pool = self.infer.pool.clone();
        let list = |c: &mut Self, tys: &[Ty]| -> Rc<[Ty]> {
            tys.iter().map(|t| c.normalize(*t)).collect()
        };
        let kind = match pool.kind(ty) {
            TyKind::Assoc(base, name) => {
                let base = self.normalize(base);
                let ty = pool.intern(TyKind::Assoc(base, name.clone()));
                return self.needs(ty, |c| match c.lower.equal.of(ty) {
                    Some(t) => c.normalize(t),
                    None => c.project(base, &name).unwrap_or(ty),
                });
            }
            TyKind::Tuple(items) => TyKind::Tuple(list(self, &items)),
            TyKind::Array(t, len) => match self.normalize(len) {
                // Why it has no value is an error of its own.
                Ty::ERROR => return Ty::ERROR,
                len => TyKind::Array(self.normalize(t), len),
            },
            TyKind::Later(FnRef::At { .. }) => return ty,
            TyKind::Later(body) => return crate::later::value(self.db, &body),
            TyKind::Adt(item, args) => TyKind::Adt(item, list(self, &args)),
            TyKind::Trait(item, args) => TyKind::Trait(item, list(self, &args)),
            TyKind::Dyn(parts) => TyKind::Dyn(list(self, &parts)),
            TyKind::Given(name, t) => TyKind::Given(name, self.normalize(t)),
            TyKind::Fn(ps, r, f) => {
                let ps = ps.iter().map(|(c, t)| (*c, self.normalize(*t))).collect();
                TyKind::Fn(ps, self.normalize(r), self.normalize(f))
            }
            TyKind::ErrorSet(tys) => return pool.error_set(list(self, &tys).iter().copied()),
            _ => return ty,
        };
        pool.intern(kind)
    }

    /// What `find` says the associated type `ty` is. `Ty::ERROR` when it
    /// needs itself, or ever larger types.
    fn needs(&mut self, ty: Ty, find: impl FnOnce(&mut Self) -> Ty) -> Ty {
        if self.finding.contains(&ty) || self.finding.len() == 100 {
            self.endless = true;
        }
        if self.endless {
            return Ty::ERROR;
        }
        self.finding.push(ty);
        let found = find(self);
        self.finding.pop();
        found
    }

    /// Whether the type `ty` needs itself: `type Out = List<Self.Out>`.
    pub(crate) fn is_endless(&mut self, ty: Ty) -> bool {
        self.normalize(ty);
        self.endless
    }

    /// The associated type `name` of a known type: from the implementation
    /// of a trait that declares it.
    fn project(&mut self, base: Ty, name: &str) -> Option<Ty> {
        if self.is_param(base) || matches!(self.kind(base), TyKind::Infer(_) | TyKind::Error) {
            return None;
        }
        if let TyKind::Dyn(_) = self.kind(base) {
            return self.infer.given(base, name).map(|t| self.normalize(t));
        }
        let index = self.db.get::<TraitImpls>(&());
        let traits: Vec<ItemRef> = index.impls.iter().map(|(t, _)| t.clone()).collect();
        for item in traits {
            let declares = matches!(
                &self.db.get::<ItemSignature>(&item).kind,
                SigKind::Trait { assoc, .. } if assoc.iter().any(|a| &*a.name == name)
            );
            if !declares {
                continue;
            }
            let n = self.db.get::<ItemSignature>(&item).generics.len();
            let args: Rc<[Ty]> = (0..n).map(|_| self.infer.fresh(VarKind::Any)).collect();
            let trait_ = self.intern(TyKind::Trait(item, args));
            let snap = self.infer.snapshot();
            if self.implements_once(base, trait_)
                && let Some(t) = self.assoc_of(base, trait_, name)
            {
                return Some(self.normalize(t));
            }
            self.infer.rollback(snap);
        }
        None
    }

    /// Whether `base` has the associated type `name`. What is wrong about
    /// `base` itself has its own error.
    pub(crate) fn has_assoc_type(&mut self, base: Ty, name: &str) -> HasAssoc {
        if self.is_param(base) {
            return match self.bounds_with(base, name)[..] {
                [] => HasAssoc::No,
                [_] => HasAssoc::Yes,
                [a, b, ..] => {
                    let (a, b) = (self.show(a), self.show(b));
                    HasAssoc::Often(format!("the bounds {a} and {b} both declare it"))
                }
            };
        }
        match self.kind(base) {
            TyKind::Assoc(..) | TyKind::Error => return HasAssoc::Yes,
            TyKind::Dyn(_) if self.infer.given(base, name).is_some() => return HasAssoc::Yes,
            _ => {}
        }
        // Several traits may give the same type.
        let mut found: Option<(ItemRef, Ty)> = None;
        for item in crate::concrete::declaring(self.db, name) {
            let n = self.db.get::<ItemSignature>(&item).generics.len();
            let args = (0..n).map(|_| self.infer.fresh(VarKind::Any)).collect();
            let trait_ = self.intern(TyKind::Trait(item.clone(), args));
            let snap = self.infer.snapshot();
            let shown = display(self.db, base);
            let ty = match self.implements_once(base, trait_) {
                true => self.assoc_of(base, trait_, name),
                false if self.implements(base, trait_) == Answer::No => {
                    self.infer.rollback(snap);
                    continue;
                }
                // One that says nothing about its type has its own error.
                false if self.broken_impl(&item) => return HasAssoc::Yes,
                false => {
                    let why = format!("`{shown}` implements `{}` more than once", item.name);
                    return HasAssoc::Often(why);
                }
            };
            let ty = ty.map(|t| self.normalize(t));
            let ty = ty.map_or(Ty::ERROR, |t| self.infer.resolve(t));
            match &found {
                None => found = Some((item, ty)),
                Some((first, t)) if *t != ty && ![*t, ty].contains(&Ty::ERROR) => {
                    let (a, b) = (&first.name, &item.name);
                    return HasAssoc::Often(format!("the traits `{a}` and `{b}` both declare it"));
                }
                _ => {}
            }
        }
        match found {
            Some(_) => HasAssoc::Yes,
            None => HasAssoc::No,
        }
    }

    /// Whether an `impl` block of `trait_` is for a type that has an error.
    fn broken_impl(&self, trait_: &ItemRef) -> bool {
        let impls = self.db.get::<crate::traits::TraitImpls>(&());
        let mut all = impls.of(trait_).iter();
        all.any(|r| crate::traits::impl_at(self.db, r).is_some_and(|i| i.self_ty == Ty::ERROR))
    }

    /// Checks the bounds of a called function once its type arguments are
    /// known: those of its type parameters, its `where` clauses and
    /// `extra` (`E0604`).
    pub(crate) fn call_bounds(
        &mut self,
        sig: &FnSig,
        map: &[(Rc<str>, Ty)],
        extra: &[(Ty, Ty)],
        from: &FnFrom,
        name: &str,
        span: Span,
    ) {
        let pool = self.infer.pool.clone();
        // The trait of a trait's method is all that `extra` holds for it.
        let of_trait = matches!(from.func, FnRef::TraitMethod { .. });
        let mut reqs: Vec<(Ty, Ty, String, bool)> = Vec::new();
        for g in sig.generics.iter().filter(|g| !g.length) {
            let p = pool.intern(TyKind::Param(g.name.clone()));
            for b in &g.bounds {
                reqs.push((
                    p,
                    *b,
                    format!(
                        "`{name}` requires `{}: {}`",
                        g.name,
                        display(self.db, self.infer.resolve(*b))
                    ),
                    false,
                ));
            }
        }
        for (t, bs) in &sig.wheres {
            for b in bs {
                let sep = match self.kind(*b) {
                    TyKind::Is(_) => " ",
                    _ => ": ",
                };
                let (ty, bound) = (
                    display(self.db, self.infer.resolve(*t)),
                    display(self.db, self.infer.resolve(*b)),
                );
                let note = format!("`{name}` requires `{ty}{sep}{bound}`");
                reqs.push((*t, *b, note, false));
            }
        }
        let is_bound = |b: Ty| matches!(pool.kind(b), TyKind::Trait(..) | TyKind::Is(_));
        for (t, b) in extra.iter().filter(|(_, b)| is_bound(*b)) {
            reqs.push((
                *t,
                *b,
                format!(
                    "`{name}` requires `{}`",
                    display(self.db, self.infer.resolve(*b))
                ),
                of_trait,
            ));
        }
        for (t, b, note, behind) in reqs {
            let t = subst(&pool, t, map);
            let b = subst(&pool, b, map);
            // `T.Item = Int` names `T.Item` in its error.
            let t = match self.kind(b) {
                TyKind::Is(_) => t,
                _ => self.normalize(t),
            };
            match behind {
                true => self.require_behind(t, b, span, Some(note)),
                false => self.require(t, b, span, Some(note)),
            }
        }
    }
}
