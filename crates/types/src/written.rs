//! The bounds of a generic item where its name is only written, as in
//! `fn f(x: Shown<Money>)`: each type argument implements the traits that the
//! item requires (`https://github.com/tsootr/reference/blob/main/types.md`, generics). Where a value is
//! made or a function is called, the check of the body does this.
//!
//! In the same way, `A.Item` names an associated type that `A` has.

use crate::check::{Answer, Checker, HasAssoc};
use crate::lower::{Expect, Lower, generic_names, is_type_node, subst, subst_self};
use crate::signature::{ItemSignature, own_types, scope_bounds};
use crate::ty::{ItemRef, Ty, TyKind, display, pool};
use base::diag::{Diagnostic, codes};
use base::source::Span;
use db::{Db, Query};
use resolve::{Modules, ParseFile, Pkg};
use std::rc::Rc;
use syntax::{Element, Node, SyntaxKind as K};

/// Query: the written types of a package whose arguments don't have the
/// traits they need (`E0604`), and the associated types that a type doesn't
/// have (`E0124`).
#[derive(Debug)]
pub struct WrittenChecks;
impl Query for WrittenChecks {
    type Key = Pkg;
    type Value = Rc<Vec<Diagnostic>>;
    const NAME: &'static str = "written_checks";

    fn execute(db: &Db, pkg: &Pkg) -> Self::Value {
        let mut out = Vec::new();
        for m in &db.get::<Modules>(pkg).modules {
            for &file in m.files.iter().chain(&m.test_files) {
                let parsed = db.get::<ParseFile>(&file);
                let mut walk = Walk {
                    lower: Lower::new(db, file),
                    bounds: Vec::new(),
                    own: Vec::new(),
                    in_alias: false,
                    out: Vec::new(),
                };
                walk.inside(parsed.parse.root());
                out.append(&mut walk.out);
            }
        }
        Rc::new(out)
    }
}

struct Walk<'a> {
    lower: Lower<'a>,
    /// What is known of the type parameters in scope.
    bounds: Vec<(Ty, Ty)>,
    /// The associated types that the `impl` block around this gives.
    own: Vec<Ty>,
    /// Inside the declaration of a type alias.
    in_alias: bool,
    out: Vec<Diagnostic>,
}

impl Walk<'_> {
    fn inside(&mut self, n: Node) {
        n.child_nodes().for_each(|c| self.node(c));
    }

    fn node(&mut self, n: Node) {
        match n.kind() {
            K::FN_DECL | K::STRUCT_DECL | K::ENUM_DECL | K::IMPL_DECL | K::TYPE_ALIAS => {
                self.item(n, None)
            }
            K::TRAIT_DECL => {
                let owner = self.lower.scope.owner;
                let name = crate::builtins::item_name(n);
                let this = owner.zip(name).map(|(o, name)| ItemRef {
                    pkg: o.pkg,
                    module: o.module,
                    name: name.text().into(),
                });
                self.item(n, this)
            }
            // The check of the body looks at the value.
            K::STRUCT_LIT | K::STRUCT_PAT | K::VARIANT_PAT => {
                let parts = n.child_nodes().filter(|c| !is_type_node(c.kind()));
                parts.for_each(|c| self.node(c));
            }
            k if is_type_node(k) => {
                self.check(n);
                self.inside(n);
            }
            _ => self.inside(n),
        }
    }

    /// An item, whose type parameters are in scope inside it. `this` is the
    /// trait that `Self` implements.
    fn item(&mut self, n: Node, this: Option<ItemRef>) {
        let outer = (self.lower.generics.len(), self.bounds.len());
        let outer_self = self.lower.self_ty;
        let outer_own = self.own.clone();
        match n.kind() {
            K::TRAIT_DECL => self.lower.self_ty = Some(self.lower.pool.intern(TyKind::SelfTy)),
            K::IMPL_DECL => {
                // Its own parameters are in scope for it, and its bounds may
                // name `Self`.
                let names = generic_names(n).into_iter().map(|(name, _)| name);
                self.lower.generics.extend(names);
                let ty = crate::body::self_node(n).map(|t| self.lower.lower(t, Expect::Type));
                self.lower.self_ty = ty;
                self.lower.generics.truncate(outer.0);
            }
            _ => {}
        }
        let mine = scope_bounds(&mut self.lower, n);
        self.bounds.extend(mine);
        if let Some(item) = this {
            let p = &self.lower.pool;
            let sig = self.lower.db.get::<ItemSignature>(&item);
            let params = sig.generics.iter();
            let args = params.map(|g| p.intern(TyKind::Param(g.name.clone())));
            let args = args.collect();
            let of = p.intern(TyKind::Trait(item, args));
            self.bounds.push((p.intern(TyKind::SelfTy), of));
        }
        let is_for = |c| matches!(c, Element::Token(t) if t.kind() == K::FOR_KW);
        if let (K::IMPL_DECL, true, Some(this)) =
            (n.kind(), n.children().any(is_for), self.lower.self_ty)
        {
            let of = n.child_nodes().find(|c| is_type_node(c.kind()));
            let of = of.map(|t| self.lower.lower(t, Expect::Bound));
            let own = own_types(self.lower.db, &self.lower, n, of, this);
            self.own = own.into_iter().map(|(a, _)| a).collect();
            if of == Some(Ty::ERROR) {
                // That the trait doesn't exist is the only error.
                let lists = n.child_nodes().filter(|c| c.kind() == K::ITEM_LIST);
                let types = lists.flat_map(|l| l.child_nodes());
                let types = types.filter(|m| m.kind() == K::ASSOC_TYPE);
                let names = types.filter_map(crate::lower::first_name);
                let p = &self.lower.pool;
                self.own
                    .extend(names.map(|t| p.intern(TyKind::Assoc(this, t.text().into()))));
            }
        }
        self.in_alias = n.kind() == K::TYPE_ALIAS;
        self.inside(n);
        self.in_alias = false;
        self.lower.generics.truncate(outer.0);
        self.bounds.truncate(outer.1);
        self.lower.self_ty = outer_self;
        self.own = outer_own;
    }

    fn check(&mut self, n: Node) {
        // Its own errors are reported with the declaration.
        self.lower.expanded = None;
        let ty = self.lower.lower(n, Expect::Type);
        self.lower.diagnostics.clear();
        // One that stands further inside is checked at its own place.
        let start = self.lower.span(n).lo;
        let alias = self.lower.expanded.take();
        if let Some((_, alias, args)) = alias.filter(|(at, ..)| at.lo == start) {
            if !self.args(n, &alias, &args, ty) {
                self.behind_alias(n, ty);
            }
            return;
        }
        match self.lower.pool.kind(ty) {
            TyKind::Adt(item, args) => {
                self.args(n, &item, &args, ty);
            }
            TyKind::Dyn(traits) => {
                for t in traits.iter() {
                    if let TyKind::Trait(item, args) = self.lower.pool.kind(*t) {
                        self.args(n, &item, &args, ty);
                    }
                }
            }
            TyKind::Assoc(base, name) => self.assoc(n, ty, base, &name),
            _ => {}
        }
    }

    /// Checks the type that an alias stands for, and all types in it: none of
    /// them is written at `n`.
    fn behind_alias(&mut self, n: Node, ty: Ty) {
        let mut inside = Vec::new();
        match self.lower.pool.kind(ty) {
            TyKind::Adt(item, args) => {
                if self.args(n, &item, &args, ty) {
                    return;
                }
                inside.extend(args.iter().copied());
            }
            TyKind::Dyn(traits) => {
                for t in traits.iter() {
                    if let TyKind::Trait(item, args) = self.lower.pool.kind(*t) {
                        self.args(n, &item, &args, ty);
                    }
                }
            }
            TyKind::Tuple(all) => inside.extend(all.iter().copied()),
            TyKind::Array(t, _) => inside.push(t),
            TyKind::Assoc(base, name) => self.assoc(n, ty, base, &name),
            _ => {}
        }
        for t in inside {
            self.behind_alias(n, t);
        }
    }

    /// Checks that `base` has the associated type `name`; `ty` is both.
    fn assoc(&mut self, n: Node, ty: Ty, base: Ty, name: &str) {
        // With an alias, it is checked where the alias is used.
        if self.in_alias && self.depends(ty) {
            return;
        }
        let db = self.lower.db;
        let mut c = Checker::new(db, self.lower.file);
        c.learn(self.bounds.clone());
        // In `A.Item.Part`, `A` may have no `Item`.
        let mut wrong = None;
        let (mut base, mut name): (Ty, Rc<str>) = (base, name.into());
        loop {
            let of = c.normalize(base);
            let ty = self.lower.pool.intern(TyKind::Assoc(base, name.clone()));
            // What an `impl` gives is known inside it.
            if !self.own.contains(&ty) {
                match c.has_assoc_type(of, &name) {
                    HasAssoc::Yes => {}
                    HasAssoc::No => wrong = Some((of, name, None)),
                    HasAssoc::Often(t) => wrong = Some((of, name, Some(t))),
                }
            }
            match self.lower.pool.kind(base) {
                TyKind::Assoc(b, n) => (base, name) = (b, n),
                _ => break,
            }
        }
        let Some((of, name, often)) = wrong else {
            return;
        };
        let (lo, hi) = n.range();
        let span = Span::new(self.lower.file, lo, hi);
        let shown = display(db, of);
        self.out.push(match often {
            Some(why) => {
                let msg = format!("`{shown}.{name}` is ambiguous: {why}");
                Diagnostic::error(codes::E0601, span, msg).help(match c.is_param(of) {
                    true => "use two type parameters, each with one of the bounds",
                    false => "write the type itself",
                })
            }
            None => {
                let msg = format!("`{shown}` has no associated type `{name}`");
                let d = Diagnostic::error(codes::E0124, span, msg);
                match c.is_param(of) {
                    true => d.help(format!("require a trait that declares `{name}`")),
                    false => d.note("a type has the associated types of the traits it implements"),
                }
            }
        });
    }

    /// Whether part of `ty` is a type parameter in scope.
    fn depends(&self, ty: Ty) -> bool {
        let names = self.lower.generics.iter();
        let known: Vec<_> = names.map(|g| (g.clone(), Ty::UNIT)).collect();
        subst(&self.lower.pool, ty, &known) != ty
    }

    /// Checks `args`, the type arguments of `item`; returns whether there is
    /// an error. In the bounds of a trait, `Self` is `this`.
    fn args(&mut self, n: Node, item: &ItemRef, args: &[Ty], this: Ty) -> bool {
        let before = self.out.len();
        let db = self.lower.db;
        let sig = db.get::<ItemSignature>(item);
        // A length has its type in place of a bound.
        let generics = sig.generics.iter().filter(|g| !g.length);
        let p = pool(db);
        let needed = Checker::bounds_of(generics, &sig.wheres, &p);
        if needed.is_empty() || args.len() != sig.generics.len() {
            return false;
        }
        let names = sig.generics.iter().map(|g| g.name.clone());
        let map: Vec<(Rc<str>, Ty)> = names.zip(args.iter().copied()).collect();
        let put = |t: Ty| subst(&p, subst_self(&p, t, this), &map);
        for (ty, bound) in needed {
            let mut c = Checker::new(db, self.lower.file);
            c.learn(self.bounds.clone());
            let ty = c.normalize(put(ty));
            let bound = put(bound);
            // `type Twice<T> = Pair<T, T>;` is checked where it is used, with
            // the bounds of `Pair` and its own.
            if self.in_alias && self.depends(ty) {
                continue;
            }
            if c.has_behind(ty, bound) != Answer::No {
                continue;
            }
            let (lo, hi) = n.range();
            let (shown, needs) = (display(db, ty), display(db, bound));
            let msg = match p.kind(bound) {
                TyKind::Is(want) => format!("`{shown}` isn't `{}`", display(db, want)),
                _ => format!("`{shown}` doesn't implement `{needs}`"),
            };
            let d = Diagnostic::error(codes::E0604, Span::new(self.lower.file, lo, hi), msg);
            self.out
                .push(d.note(format!("`{}` requires it of its type argument", item.name)));
        }
        self.out.len() > before
    }
}
