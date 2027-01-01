//! Implementations of traits: the index of every `impl Trait for Type` and
//! `@derive` of the program, and the rules an implementation follows
//! (`https://github.com/tsootr/reference/blob/main/types.md`, traits and coherence).

use crate::check::{Answer, Checker};
use crate::derives::{Piece, field_at};
use crate::infer::{Infer, VarKind};
use crate::lower::{
    Found, ItemGenerics, Lower, is_type_node, prelude_module, subst, subst_self, type_child,
    with_item_node,
};
use crate::signature::{
    Field, FnSig, Impl, ItemSignature, ModuleImpls, Receiver, SigKind, Signature,
};
use crate::ty::{Convention, ItemRef, Ty, TyKind, display, pool};
use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::{Db, Query, stable_hash_fields};
use resolve::{ItemKind, ModuleItems, Modules, ParseFile, Pkg, WorkspaceInput};
use std::rc::Rc;
use syntax::{Element, Node, SyntaxKind};

/// An `impl` block: the module whose [`ModuleImpls`] holds it, and its
/// position there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImplRef {
    pub pkg: Pkg,
    pub module: u32,
    pub index: u32,
}

stable_hash_fields!(ImplRef { pkg, module, index });

/// A trait implemented by `@derive` on a struct or an enum.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Derived {
    pub trait_: ItemRef,
    pub ty: ItemRef,
    /// The name in `@derive(…)`.
    pub span: Span,
}

stable_hash_fields!(Derived { trait_, ty, span });

/// A conversion `From<from>` for `ty` that `@derive(Error)` writes for a
/// field marked `source`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DerivedFrom {
    pub ty: ItemRef,
    pub from: Ty,
}

stable_hash_fields!(DerivedFrom { ty, from });

/// Every implementation of a trait in the program.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct TraitIndex {
    /// For each trait, its `impl` blocks, in the order of packages and
    /// modules.
    pub impls: Vec<(ItemRef, Vec<ImplRef>)>,
    /// The `impl` blocks whose trait has an error, such as an unknown name.
    pub broken: Vec<ImplRef>,
    pub derived: Vec<Derived>,
    pub from: Vec<DerivedFrom>,
}

stable_hash_fields!(TraitIndex {
    impls,
    broken,
    derived,
    from
});

impl TraitIndex {
    /// The `impl` blocks of `trait_`.
    pub fn of(&self, trait_: &ItemRef) -> &[ImplRef] {
        self.impls
            .iter()
            .find(|(t, _)| t == trait_)
            .map_or(&[], |(_, v)| v.as_slice())
    }

    /// Whether `@derive` implements `trait_` for the type `ty`.
    pub fn derives(&self, trait_: &ItemRef, ty: &ItemRef) -> bool {
        let key = (item_key(ty), item_key(trait_));
        self.derived
            .binary_search_by(|d| (item_key(&d.ty), item_key(&d.trait_)).cmp(&key))
            .is_ok()
    }
}

/// Query: the traits whose methods the code of a file can call: those in
/// its scope, those of the modules it imports and those of the prelude.
#[derive(Debug)]
pub struct ScopeTraits;
impl Query for ScopeTraits {
    type Key = FileId;
    type Value = Rc<Vec<ItemRef>>;
    const NAME: &'static str = "scope_traits";

    fn execute(db: &Db, file: &FileId) -> Self::Value {
        let l = Lower::new(db, *file);
        let mut out = Vec::new();
        for b in &l.scope.names {
            match l.find(&b.name) {
                Some(Found::Item(item, ItemKind::Trait)) if !out.contains(&item) => {
                    out.push(item);
                }
                // The traits of an imported module that the file can see.
                Some(Found::Module(Some((pkg, module)))) => {
                    let from = l.scope.owner.map(|o| (o.pkg, o.module));
                    for i in &db.get::<ModuleItems>(&(pkg, module)).items {
                        let seen = crate::check::visible(db, i.decl.vis, pkg, module, from);
                        let item = || ItemRef {
                            pkg,
                            module,
                            name: i.decl.name.clone(),
                        };
                        if i.decl.kind == ItemKind::Trait && seen && !out.contains(&item()) {
                            out.push(item());
                        }
                    }
                }
                _ => {}
            }
        }
        // The prelude's traits, unless a name of the file hides them.
        for item in db.get::<PreludeTraits>(&()).iter() {
            if l.scope.names.iter().all(|b| b.name != item.name) && !out.contains(item) {
                out.push(item.clone());
            }
        }
        Rc::new(out)
    }
}

/// Query: the traits of the prelude.
#[derive(Debug)]
pub struct PreludeTraits;
impl Query for PreludeTraits {
    type Key = ();
    type Value = Rc<Vec<ItemRef>>;
    const NAME: &'static str = "prelude_traits";

    fn execute(db: &Db, _: &()) -> Self::Value {
        let mut out = Vec::new();
        for name in resolve::prelude::NAMES {
            if let Some(module) = prelude_module(db, name)
                && let Some((item, ItemKind::Trait)) =
                    crate::lower::item_in(db, Pkg::Std, module, name)
            {
                out.push(item);
            }
        }
        Rc::new(out)
    }
}

/// Whether an implementation for `self_ty` may apply to `ty`: their heads
/// agree, or one of them is still open.
pub fn same_head(db: &Db, self_ty: Ty, ty: Ty) -> bool {
    let p = pool(db);
    match (p.kind(self_ty), p.kind(ty)) {
        (TyKind::Adt(a, _), TyKind::Adt(b, _)) => a == b,
        (TyKind::Scalar(a), TyKind::Scalar(b)) => a == b,
        (TyKind::Tuple(a), TyKind::Tuple(b)) => a.len() == b.len(),
        (TyKind::Adt(..) | TyKind::Scalar(_), TyKind::Adt(..) | TyKind::Scalar(_)) => false,
        _ => true,
    }
}

/// A key that orders items: package, module, name.
fn item_key(item: &ItemRef) -> (u32, u32, &str) {
    let pkg = match item.pkg {
        Pkg::Std => 0,
        Pkg::Local(i) => i + 1,
    };
    (pkg, item.module, &item.name)
}

/// The packages of the build: the standard library first.
pub fn packages(db: &Db) -> Vec<Pkg> {
    let ws = db.try_input::<WorkspaceInput>(&()).unwrap_or_default();
    let mut out = vec![Pkg::Std];
    out.extend((0..ws.packages.len() as u32).map(Pkg::Local));
    out
}

/// An `impl` block, borrowed from the [`ModuleImpls`] of its module.
#[derive(Debug)]
pub struct ImplHandle {
    impls: Rc<crate::signature::Impls>,
    index: usize,
}

impl std::ops::Deref for ImplHandle {
    type Target = Impl;
    fn deref(&self) -> &Impl {
        &self.impls.impls[self.index]
    }
}

/// The `impl` block `r`.
pub fn impl_at(db: &Db, r: &ImplRef) -> Option<ImplHandle> {
    let impls = db.get::<ModuleImpls>(&(r.pkg, r.module));
    let index = r.index as usize;
    (index < impls.impls.len()).then_some(ImplHandle { impls, index })
}

/// The trait of an `impl Trait for Type` block.
pub fn impl_trait(db: &Db, imp: &Impl) -> Option<(ItemRef, Rc<[Ty]>)> {
    match pool(db).kind(imp.trait_?) {
        TyKind::Trait(item, args) => Some((item, args)),
        _ => None,
    }
}

/// Query: every implementation of a trait in the program.
#[derive(Debug)]
pub struct TraitImpls;
impl Query for TraitImpls {
    type Key = ();
    type Value = Rc<TraitIndex>;
    const NAME: &'static str = "trait_impls";

    fn execute(db: &Db, _: &()) -> Self::Value {
        let mut index = TraitIndex::default();
        for pkg in packages(db) {
            let tree = db.get::<Modules>(&pkg);
            for (m, module) in tree.modules.iter().enumerate() {
                let m = m as u32;
                for (i, imp) in db.get::<ModuleImpls>(&(pkg, m)).impls.iter().enumerate() {
                    let r = ImplRef {
                        pkg,
                        module: m,
                        index: i as u32,
                    };
                    let Some((trait_, _)) = impl_trait(db, imp) else {
                        if imp.trait_.is_some() {
                            index.broken.push(r);
                        }
                        continue;
                    };
                    match index.impls.iter_mut().find(|(t, _)| *t == trait_) {
                        Some((_, v)) => v.push(r),
                        None => index.impls.push((trait_, vec![r])),
                    }
                }
                for &file in module.files.iter().chain(&module.test_files) {
                    derives_of(db, file, pkg, m, &mut index);
                }
            }
        }
        // Sorted by type, then trait, for [`TraitIndex::derives`].
        index.derived.sort_by(|a, b| {
            (item_key(&a.ty), item_key(&a.trait_)).cmp(&(item_key(&b.ty), item_key(&b.trait_)))
        });
        Rc::new(index)
    }
}

/// The trait that a derive of the compiler with this name implements. Derives
/// have names of their own: an enum `Error` doesn't hide the derive `Error`.
pub(crate) fn derived_trait(l: &Lower, name: &str) -> Option<ItemRef> {
    match l.find(name) {
        Some(Found::Item(trait_, ItemKind::Trait)) => Some(trait_),
        Some(_) if crate::derives::BUILT_IN.contains(&name) => Some(ItemRef {
            pkg: Pkg::Std,
            module: crate::lower::prelude_module(l.db, name)?,
            name: name.into(),
        }),
        _ => None,
    }
}

/// The traits that the `@derive` attributes of a file implement.
fn derives_of(db: &Db, file: FileId, pkg: Pkg, module: u32, index: &mut TraitIndex) {
    let out = &mut index.derived;
    let parsed = db.get::<ParseFile>(&file);
    let mut lower: Option<Lower> = None;
    for node in parsed.parse.root().child_nodes() {
        if !matches!(node.kind(), SyntaxKind::STRUCT_DECL | SyntaxKind::ENUM_DECL) {
            continue;
        }
        let Some(name) = crate::builtins::item_name(node) else {
            continue;
        };
        let ty = ItemRef {
            pkg,
            module,
            name: name.text().into(),
        };
        for (trait_name, span) in derive_names(file, node) {
            // One written in Tsootr gives `impl` blocks.
            if crate::attrs::find_derive(db, file, &trait_name).is_some() {
                continue;
            }
            let l = lower.get_or_insert_with(|| Lower::new(db, file));
            if let Some(trait_) = derived_trait(l, &trait_name) {
                // `@derive(Error)` writes the message too, `Show`, and a
                // `From` for each `source` field.
                if trait_.pkg == Pkg::Std && &*trait_.name == "Error" {
                    if let Some(show) = derived_trait(l, "Show") {
                        out.push(Derived {
                            trait_: show,
                            ty: ty.clone(),
                            span,
                        });
                    }
                    // A value that keeps a capability isn't made without saying so.
                    let keeps = !db.get::<CapturedCaps>(&ty).is_empty();
                    let sources = source_fields(node).into_iter().filter(|_| !keeps);
                    let sources: Vec<Ty> = sources
                        .map(|t| l.lower(t, crate::lower::Expect::Type))
                        .collect();
                    // With the same type twice, nothing says which variant it is.
                    // A type that isn't known was reported.
                    let is_only = |t: &&Ty| {
                        **t == Ty::ERROR || sources.iter().filter(|o| o == t).count() == 1
                    };
                    index
                        .from
                        .extend(sources.iter().filter(is_only).map(|t| DerivedFrom {
                            ty: ty.clone(),
                            from: *t,
                        }));
                }
                out.push(Derived {
                    trait_,
                    ty: ty.clone(),
                    span,
                });
            }
        }
    }
}

/// The types that an error is made from by itself: those of the fields named by
/// `source`, above a struct or on a variant that has no other field.
fn source_fields<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    let lists = node
        .child_nodes()
        .filter(|n| n.kind() == SyntaxKind::VARIANT_LIST);
    let variants = lists
        .flat_map(|l| l.child_nodes())
        .filter(|v| v.kind() == SyntaxKind::VARIANT);
    let mut out = Vec::new();
    for owner in std::iter::once(node).chain(variants) {
        let has_source = crate::derives::attribute(owner, "source").is_some();
        if has_source && let [only] = field_types(owner)[..] {
            out.push(only);
        }
    }
    out
}

/// The names in the `@derive(…)` attributes of a declaration.
pub fn derive_names(file: FileId, node: Node) -> Vec<(String, Span)> {
    let names = derive_args(node)
        .into_iter()
        .filter_map(|arg| arg.child_nodes().find(|n| n.kind() == SyntaxKind::NAME_REF));
    names.map(|n| written(file, n)).collect()
}

/// What stands in the `@derive(…)` attributes of a declaration and isn't a
/// name, such as `List<Int>`.
pub(crate) fn no_derive_names(file: FileId, node: Node) -> Vec<(String, Span)> {
    let is_name = |arg: &Node| arg.child_nodes().any(|n| n.kind() == SyntaxKind::NAME_REF);
    let others = derive_args(node).into_iter().filter(|arg| !is_name(arg));
    others.map(|arg| written(file, arg)).collect()
}

/// The arguments of the `@derive(…)` attributes of a declaration.
fn derive_args(node: Node) -> Vec<Node> {
    let is_derive = |a: &Node| {
        a.kind() == SyntaxKind::ATTRIBUTE
            && a.children()
                .any(|c| matches!(c, Element::Token(t) if t.text() == "derive"))
    };
    let attrs = node.child_nodes().filter(is_derive);
    attrs
        .flat_map(|a| a.child_nodes().filter(|a| a.kind() == SyntaxKind::ATTR_ARG))
        .collect()
}

/// A node as it is written, and its place.
fn written(file: FileId, n: Node) -> (String, Span) {
    let (lo, hi) = n.range();
    (n.text().trim().to_string(), Span::new(file, lo, hi))
}

/// Whether `trait_` is declared with `capability trait`.
pub fn is_capability(db: &Db, trait_: &ItemRef) -> bool {
    crate::lower::with_item_node(db, trait_, |_, node| {
        node.children()
            .any(|c| matches!(c, Element::Token(t) if t.kind() == SyntaxKind::CAPABILITY_KW))
    })
    .unwrap_or(false)
}

/// The module that declares the type `ty`, for the orphan rule.
fn type_home(db: &Db, ty: Ty) -> Option<(Pkg, u32)> {
    match pool(db).kind(ty) {
        TyKind::Adt(item, _) => Some((item.pkg, item.module)),
        TyKind::Scalar(s) => prelude_module(db, s.name()).map(|m| (Pkg::Std, m)),
        TyKind::Never => prelude_module(db, "Never").map(|m| (Pkg::Std, m)),
        _ => None,
    }
}

/// The trait's methods and associated types, from its signature.
pub(crate) fn trait_items(
    db: &Db,
    trait_: &ItemRef,
) -> Option<(Vec<FnSig>, Vec<crate::signature::AssocType>)> {
    match db.get::<ItemSignature>(trait_).kind.clone() {
        SigKind::Trait { methods, assoc, .. } => Some((methods, assoc)),
        _ => None,
    }
}

/// The constant `name` that `trait_` declares.
pub fn trait_const(db: &Db, trait_: &ItemRef, name: &str) -> Option<FnSig> {
    match &db.get::<ItemSignature>(trait_).kind {
        SigKind::Trait { consts, .. } => consts.iter().find(|c| &*c.name == name).cloned(),
        _ => None,
    }
}

/// Query: the capabilities that a value of a struct or an enum keeps from
/// its creation on: those of the `with` clauses of its `impl` blocks, which
/// are all in the module of the type (`E1002`).
#[derive(Debug)]
pub struct CapturedCaps;
impl Query for CapturedCaps {
    type Key = ItemRef;
    type Value = Rc<Vec<ItemRef>>;
    const NAME: &'static str = "captured_caps";

    fn execute(db: &Db, ty: &ItemRef) -> Self::Value {
        let mut out: Vec<ItemRef> = Vec::new();
        let impls = db.get::<ModuleImpls>(&(ty.pkg, ty.module));
        for imp in capturing(db, &impls.impls, ty) {
            for cap in &imp.caps {
                if !out.contains(cap) {
                    out.push(cap.clone());
                }
            }
        }
        Rc::new(out)
    }
}

/// The trait `impl` blocks for `ty` that have a `with` clause.
fn capturing<'a>(db: &'a Db, impls: &'a [Impl], ty: &'a ItemRef) -> impl Iterator<Item = &'a Impl> {
    impls.iter().filter(move |i| {
        !i.caps.is_empty()
            && i.trait_.is_some()
            && matches!(pool(db).kind(i.self_ty), TyKind::Adt(ref item, _) if item == ty)
    })
}

/// The `with` clause that makes the values of `ty` keep `cap`.
pub(crate) fn captured_at(db: &Db, ty: &ItemRef, cap: &ItemRef) -> Option<Span> {
    let impls = db.get::<ModuleImpls>(&(ty.pkg, ty.module));
    capturing(db, &impls.impls, ty)
        .find(|i| i.caps.contains(cap))
        .map(|i| i.caps_span)
}

/// `impl Trait for Type`, as messages show it.
pub(crate) fn impl_head(db: &Db, trait_: Option<Ty>, self_ty: Ty) -> String {
    let ty = display(db, self_ty);
    match trait_ {
        Some(t) => format!("impl {} for {ty}", display(db, t)),
        None => format!("impl {ty}"),
    }
}

/// Query: the errors of the `impl` blocks and derives of a package:
/// `E0124`, `E0602`, `E0603`, `E0605`, `E0606`, `E0607`, `E0609`, `E1002`, `E1210`.
#[derive(Debug)]
pub struct ImplChecks;
impl Query for ImplChecks {
    type Key = Pkg;
    type Value = Rc<Vec<Diagnostic>>;
    const NAME: &'static str = "impl_checks";

    fn execute(db: &Db, pkg: &Pkg) -> Self::Value {
        let mut out = Vec::new();
        let tree = db.get::<Modules>(pkg);
        let index = db.get::<TraitImpls>(&());
        for m in 0..tree.modules.len() as u32 {
            let impls = db.get::<ModuleImpls>(&(*pkg, m));
            for (i, imp) in impls.impls.iter().enumerate() {
                let here = ImplRef {
                    pkg: *pkg,
                    module: m,
                    index: i as u32,
                };
                check_impl(db, &index, &here, imp, &mut out);
            }
            reserved_in_traits(db, *pkg, m, &mut out);
        }
        // A derive and a hand-written implementation of the same trait.
        for d in index.derived.iter().filter(|d| d.ty.pkg == *pkg) {
            for r in index.of(&d.trait_) {
                let Some(imp) = impl_at(db, r) else { continue };
                if matches!(pool(db).kind(imp.self_ty), TyKind::Adt(ref item, _) if *item == d.ty) {
                    let msg = format!(
                        "`{}` is implemented twice for `{}`",
                        d.trait_.name, d.ty.name
                    );
                    out.push(
                        Diagnostic::error(codes::E0606, imp.span, msg)
                            .secondary(d.span, "also derived here"),
                    );
                }
            }
        }
        for d in index.derived.iter().filter(|d| d.ty.pkg == *pkg) {
            if d.trait_.pkg == Pkg::Std {
                check_derive(db, &index, d, &mut out);
            }
        }
        out.sort_by_key(|d| d.primary.as_ref().map(|l| (l.span.file, l.span.lo)));
        Rc::new(out)
    }
}

/// What the derives of the standard library require of a type: `E0603` for
/// `Show`, `E0609` for `Plain`, `E0604` for the others.
fn check_derive(db: &Db, index: &TraitIndex, d: &Derived, out: &mut Vec<Diagnostic>) {
    let sig = db.get::<ItemSignature>(&d.ty);
    // Every field, with the variant it is in.
    let fields: Vec<(Option<&str>, &Field)> = match &sig.kind {
        SigKind::Struct(fields) => fields.iter().map(|f| (None, f)).collect(),
        SigKind::Enum(variants) => variants
            .iter()
            .flat_map(|v| v.fields.iter().map(|f| (Some(&*v.name), f)))
            .collect(),
        _ => return,
    };
    match &*d.trait_.name {
        "Show" => {
            // `@derive(Error)` writes a `Show` from its messages.
            let from_error = index.derived.iter().any(|e| {
                e.ty == d.ty
                    && e.span == d.span
                    && e.trait_.pkg == Pkg::Std
                    && &*e.trait_.name == "Error"
            });
            if from_error || matches!(sig.kind, SigKind::Enum(_)) && fields.is_empty() {
                return;
            }
            let msg = "`Show` can only be derived for an enum whose variants have no data";
            out.push(Diagnostic::error(codes::E0603, d.span, msg).help(format!(
                "write `impl Show for {} {{ fn show(self) -> Str => … }}`, or derive `Debug` for developer output",
                d.ty.name
            )));
        }
        "Plain" => {
            if let Some(cap) = db.get::<CapturedCaps>(&d.ty).first() {
                let msg = format!(
                    "`@derive(Plain)` on `{}`, whose values keep an implementation of `{}`",
                    d.ty.name, cap.name
                );
                let mut e = Diagnostic::error(codes::E0609, d.span, msg)
                    .help("use `@derive(Copy)` and call `.copy()` where you need a duplicate");
                if let Some(span) = captured_at(db, &d.ty, cap) {
                    e = e.secondary(span, "kept because of this");
                }
                out.push(e);
                return;
            }
            // Whether the type's own parameters are plain is decided where
            // the type is used.
            let p = pool(db);
            let plain = p.intern(TyKind::Trait(d.trait_.clone(), Rc::new([])));
            let params = db.get::<ItemGenerics>(&d.ty);
            let mut bounds: Vec<(Ty, Ty)> = params
                .iter()
                .map(|(n, _)| (p.intern(TyKind::Param(n.clone())), plain))
                .collect();
            bounds.extend(Checker::bounds_of(&sig.generics, &sig.wheres, &p));
            let bad = fields
                .iter()
                .position(|(_, f)| !crate::shape::is_plain(db, f.ty, &bounds));
            let Some(n) = bad else { return };
            let (variant, field) = &fields[n];
            let ty = display(db, field.ty);
            let mut what = match field.name.as_deref() {
                Some(name) if !name.starts_with(|c: char| c.is_ascii_digit()) => {
                    format!("`{name}: {ty}`")
                }
                _ => format!("`{ty}`"),
            };
            if let Some(v) = variant {
                what.push_str(&format!(" in `.{v}`"));
            }
            let msg = format!("`@derive(Plain)` requires every field to be plain; {what} is not");
            let mut e = Diagnostic::error(codes::E0609, d.span, msg)
                .help("use `@derive(Copy)` and call `.copy()` where you need a duplicate");
            if let Some(Some(span)) = with_item_node(db, &d.ty, |file, node| {
                field_types(node).get(n).map(|t| {
                    let (lo, hi) = t.range();
                    Span::new(file, lo, hi)
                })
            }) {
                e = e.secondary(span, "not plain");
            }
            out.push(e);
        }
        _ => derive_needs(db, d, &sig, &fields, out),
    }
}

/// `E0604`: a derive uses the implementations of the fields, and those of
/// the traits that its own trait requires.
fn derive_needs(
    db: &Db,
    d: &Derived,
    sig: &Signature,
    fields: &[(Option<&str>, &Field)],
    out: &mut Vec<Diagnostic>,
) {
    let p = pool(db);
    let (derive, name) = (&*d.trait_.name, &d.ty.name);
    let trait_ = p.intern(TyKind::Trait(d.trait_.clone(), Rc::new([])));
    let mut c = Checker::new(db, d.span.file);
    c.learn(Checker::bounds_of(&sig.generics, &sig.wheres, &p));
    let of_param = match derive {
        "Error" => c.error_parts(),
        _ => vec![trait_],
    };
    for g in sig.generics.iter().filter(|g| !g.length) {
        let param = p.intern(TyKind::Param(g.name.clone()));
        c.bounds.extend(of_param.iter().map(|t| (param, *t)));
    }
    let kept = db.get::<CapturedCaps>(&d.ty);
    if let (true, Some(cap)) = (derive == "Default", kept.first()) {
        let msg = format!("creating `{name}` requires capability `{}`", cap.name);
        let e = Diagnostic::error(codes::E1001, d.span, msg);
        out.push(e.help("write a function with a `with` clause that makes the value"));
    }
    let of = crate::derives::subject(db, &d.ty);
    for t in c.supertraits(trait_, of) {
        if c.implements(of, t) == Answer::No {
            let e = lacks_required(db, of, derive, t, d.span);
            out.push(e.help(format!("add `{}` to the derive", display(db, t))));
        }
    }
    // The fields, by number, with the trait that each needs.
    let mut needs: Vec<(usize, &str)> = Vec::new();
    match (derive, &sig.kind) {
        ("Error", _) => {
            for (first, fields, attrs) in error_attrs(db, d, sig) {
                let mut need = |at: usize, t| {
                    if at < fields && !needs.contains(&(first + at, t)) {
                        needs.push((first + at, t));
                    }
                };
                for (at, spec) in attrs.shown {
                    need(at, if spec.ends_with('?') { "Debug" } else { "Show" });
                }
                if let Some(at) = attrs.source {
                    need(at, "Error");
                }
            }
        }
        ("Default", SigKind::Enum(variants)) => {
            if variants.iter().all(|v| !v.fields.is_empty()) {
                let msg = format!("`Default` can't be derived for `{name}`");
                out.push(
                    Diagnostic::error(codes::E0604, d.span, msg)
                        .note("the default of an enum is its first variant without fields")
                        .help(format!("write `impl Default for {name} {{ … }}`")),
                );
            }
        }
        ("Default", _) => {
            let open = fields.iter().enumerate().filter(|(_, f)| !f.1.has_default);
            needs.extend(open.map(|(n, _)| (n, derive)));
        }
        _ => needs.extend((0..fields.len()).map(|n| (n, derive))),
    }
    let spans = with_item_node(db, &d.ty, |file, node| {
        let all = field_types(node).into_iter();
        let spans = all.map(|t| Span::new(file, t.range().0, t.range().1));
        spans.collect::<Vec<_>>()
    });
    let spans = spans.unwrap_or_default();
    for (n, needed) in needs {
        let Some(t) = c.lang_trait(needed, &[]) else {
            continue;
        };
        let note = match derive {
            "Error" if needed == "Error" => "`source` names a field that is an error".to_string(),
            "Error" => format!("the message of `{name}` shows this field with `{needed}`"),
            _ => format!("`@derive({derive})` on `{name}` requires it of every field"),
        };
        let span = spans.get(n).copied().unwrap_or(d.span);
        c.require(fields[n].1.ty, t, span, Some(note));
    }
    // What is still open depends on types that have errors of their own.
    let found = std::mem::take(&mut c.diags).into_iter();
    out.extend(found.map(|e| e.secondary(d.span, "derived here")));
}

/// `E0604`: `trait_` requires `needed`, which `ty` doesn't implement.
fn lacks_required(db: &Db, ty: Ty, trait_: &str, needed: Ty, span: Span) -> Diagnostic {
    let needed = display(db, needed);
    let msg = format!("`{}` doesn't implement `{needed}`", display(db, ty));
    Diagnostic::error(codes::E0604, span, msg).note(format!("`{trait_}` requires `{needed}`"))
}

/// The traits that the compiler derives for a type with any fields.
const DERIVES: &[&str] = &["Eq", "Ord", "Hash", "Debug", "Copy", "Default", "Error"];

/// `E0604`: an `impl` needs the traits that its trait requires, and gives
/// associated types that have the bounds the trait declares.
fn impl_needs(db: &Db, index: &TraitIndex, imp: &Impl, c: &mut Checker, out: &mut Vec<Diagnostic>) {
    let (p, of) = (pool(db), imp.self_ty);
    let Some(trait_) = imp.trait_ else { return };
    let trait_ = c.full_trait(trait_, of);
    let TyKind::Trait(item, args) = p.kind(trait_) else {
        return;
    };
    let same_head = |r: &ImplRef| impl_at(db, r).is_some_and(|i| same_head(db, i.self_ty, of));
    // An `impl` whose trait is an error may be the one that is missing.
    let broken = index.broken.iter().any(same_head);
    for t in c.supertraits(trait_, of) {
        if broken || c.implements(of, t) != Answer::No {
            continue;
        }
        let e = lacks_required(db, of, &display(db, trait_), t, imp.span);
        let TyKind::Trait(needed, _) = p.kind(t) else {
            continue;
        };
        let derived = match p.kind(of) {
            TyKind::Adt(ty, _) => index.derives(&needed, &ty),
            _ => false,
        };
        out.push(match derived || index.of(&needed).iter().any(same_head) {
            true => e.help("add the bounds that it needs to this `impl`"),
            false if needed.pkg == Pkg::Std && &*needed.name == "Send" => e.help(
                "a type is `Send` if all its fields are, such as `SyncSharedPtr`, `Atomic` and `Mutex`",
            ),
            false => {
                let (t, of) = (display(db, t), display(db, of));
                let derive = match needed.pkg == Pkg::Std && DERIVES.contains(&&*needed.name) {
                    true => ", or derive it",
                    false => "",
                };
                e.help(format!("write `impl {t} for {of} {{ … }}`{derive}"))
            }
        });
    }
    let sig = db.get::<ItemSignature>(&item);
    let SigKind::Trait { assoc, .. } = &sig.kind else {
        return;
    };
    for a in assoc {
        let ty = assoc_given(db, imp, a, &sig, &args);
        let Some(ty) = ty else { continue };
        let ty = c.normalize(ty);
        let bounds = crate::bounds::declared(db, trait_, &a.name, of, ty);
        for b in bounds.unwrap_or_default() {
            let b = c.normalize(b);
            let note = format!(
                "`{}` declares `type {}: {}`",
                item.name,
                a.name,
                display(db, b)
            );
            c.require(ty, b, imp.span, Some(note));
        }
    }
    out.append(&mut c.diags);
}

/// The type that `imp` gives for the associated type `a` of its trait: the
/// one it writes, or the default. `args` are the arguments of the trait.
fn assoc_given(
    db: &Db,
    imp: &Impl,
    a: &crate::signature::AssocType,
    sig: &Signature,
    args: &[Ty],
) -> Option<Ty> {
    if let Some(x) = imp.assoc.iter().find(|x| x.name == a.name) {
        return x.ty;
    }
    let names = sig.generics.iter().map(|g| g.name.clone());
    let map: Vec<_> = names.zip(args.iter().copied()).collect();
    let p = pool(db);
    a.ty.map(|t| subst_self(&p, subst(&p, t, &map), imp.self_ty))
}

/// The first difference between the method `have` of `imp` and the method
/// `want` that its trait declares, apart from the number of parameters. A
/// caller goes by the trait: it passes the arguments and reads the result as
/// `want` says. With `constant`, the two are constants.
fn differs(
    db: &Db,
    imp: &Impl,
    have: &FnSig,
    want: &FnSig,
    constant: bool,
    c: &mut Checker,
) -> Option<String> {
    let p = pool(db);
    if have.receiver != want.receiver {
        let word = |r| match r {
            Some(Receiver::Mut) => "mut self",
            Some(Receiver::Own) => "own self",
            _ => "self",
        };
        let (have, want) = (word(have.receiver), word(want.receiver));
        return Some(format!(
            "it takes `{have}`, and the trait's method takes `{want}`"
        ));
    }
    let kinds = |s: &FnSig| -> Vec<_> { s.generics.iter().map(|g| (g.length, g.param)).collect() };
    let (has, wants) = (kinds(have), kinds(want));
    if has != wants {
        // A `comptime` parameter isn't written between `<` and `>`.
        let count = |k: &[(bool, bool)]| k.iter().filter(|k| !k.1).count();
        let (n, m) = (count(&has), count(&wants));
        return Some(match n == m {
            true => "the two differ in what is `comptime`".to_string(),
            false => {
                let s = if n == 1 { "" } else { "s" };
                format!("it has {n} type parameter{s}, and the trait's method has {m}")
            }
        });
    }
    // The trait's signature in the terms of the `impl`. All is put in at the
    // same time: `T` may be a parameter of both sides.
    let of = imp.self_ty;
    let TyKind::Trait(item, args) = p.kind(c.full_trait(imp.trait_?, of)) else {
        return None;
    };
    let sig = db.get::<ItemSignature>(&item);
    let of_trait = sig.generics.iter().map(|g| g.name.clone());
    let mut map: Vec<(Rc<str>, Ty)> = of_trait.zip(args.iter().copied()).collect();
    // The method's own parameters come first: they hide those of the trait.
    let own = want.generics.iter().zip(&have.generics);
    let own = own.map(|(w, h)| (w.name.clone(), p.intern(TyKind::Param(h.name.clone()))));
    map.splice(0..0, own);
    map.push(("Self".into(), of));
    let marker = p.intern(TyKind::Param("Self".into()));
    // `Self.Output` is the one of this `impl`: a type can implement both
    // `Sub` and `Sub<Duration>`.
    let mut given: Vec<(Rc<str>, Ty)> = Vec::new();
    if let SigKind::Trait { assoc, .. } = &sig.kind {
        for a in assoc {
            let ty = assoc_given(db, imp, a, &sig, &args).unwrap_or(Ty::ERROR);
            map.push((format!("Self.{}", a.name).into(), ty));
            given.push((a.name.clone(), ty));
        }
    }
    let put = |t: Ty| {
        let t = p.map_assoc(t, &mut |t| match p.kind(t) {
            TyKind::Assoc(base, name)
                if base == p.intern(TyKind::SelfTy) && given.iter().any(|(n, _)| *n == name) =>
            {
                p.intern(TyKind::Param(format!("Self.{name}").into()))
            }
            _ => t,
        });
        subst(&p, subst_self(&p, t, marker), &map)
    };
    let own = |t: Ty| {
        p.map_assoc(subst_self(&p, t, of), &mut |t| match p.kind(t) {
            TyKind::Assoc(base, name) if base == of => {
                let found = given.iter().find(|(n, _)| *n == name);
                found.map_or(t, |(_, ty)| *ty)
            }
            _ => t,
        })
    };

    // The bounds of the trait's method hold in the method of the `impl`.
    let before = (c.bounds.clone(), c.lower.equal.clone());
    let bounds = Checker::bounds_of(&want.generics, &want.wheres, &p).into_iter();
    let bounds = bounds.map(|(t, b)| (c.normalize(put(t)), put(b))).collect();
    c.learn(bounds);
    let found = differs_in_types(db, have, want, constant, c, &own, &put);
    (c.bounds, c.lower.equal) = before;
    found
}

/// The part of [`differs`] about types. `own` and `put` give a type of the
/// signature `have` and `want` in the terms of the `impl`.
fn differs_in_types(
    db: &Db,
    have: &FnSig,
    want: &FnSig,
    constant: bool,
    c: &mut Checker,
    own: &dyn Fn(Ty) -> Ty,
    put: &dyn Fn(Ty) -> Ty,
) -> Option<String> {
    let p = pool(db);
    for (x, w) in have.params.iter().zip(&want.params) {
        let (t, u) = (c.normalize(own(x.ty)), c.normalize(put(w.ty)));
        if x.passing() != w.passing() || !c.infer.unify(t, u) {
            let written = |by: Convention, t| format!("`{}{}`", by.prefix(), display(db, t));
            let (t, u) = (written(x.passing(), t), written(w.passing(), u));
            return Some(format!(
                "its parameter `{}` is {t}, and the trait's method takes {u}",
                x.name
            ));
        }
    }
    let (t, u) = (c.normalize(own(have.ret)), c.normalize(put(want.ret)));
    if !c.infer.unify(t, u) {
        let (t, u) = (display(db, t), display(db, u));
        return Some(match constant {
            false => format!("it returns `{t}`, and the trait's method returns `{u}`"),
            true => format!("it has the type `{t}`, and the trait's constant has the type `{u}`"),
        });
    }
    let (t, u) = (c.normalize(own(have.fails)), c.normalize(put(want.fails)));
    let (a, b) = (p.members(t), p.members(u));
    let error = a.iter().chain(&b).any(|t| *t == Ty::ERROR);
    if !error && (a.len() != b.len() || !a.iter().all(|t| b.contains(t))) {
        let clause = |t: &[Ty]| match t {
            [] => "can't fail".to_string(),
            _ => {
                let names: Vec<String> = t.iter().map(|t| display(db, *t)).collect();
                format!("`fails {}`", names.join(", "))
            }
        };
        return Some(format!(
            "it {}, and the trait's method {}",
            clause(&a),
            clause(&b)
        ));
    }
    let needs = Checker::bounds_of(have.generics.iter().filter(|g| !g.length), &have.wheres, &p);
    for (t, b) in needs {
        let (t, b) = (own(t), own(b));
        // `I.Item = Int` names `I.Item` in the note.
        let is = matches!(p.kind(b), TyKind::Is(_));
        let ty = if is { t } else { c.normalize(t) };
        if c.implements(ty, b) == Answer::No {
            let sep = if is { " " } else { ": " };
            return Some(format!(
                "it requires `{}{sep}{}`, and the trait's method doesn't",
                display(db, t),
                display(db, b)
            ));
        }
    }
    None
}

/// What `@derive(Error)` reads of a field: its number and the format.
struct ErrorFields {
    shown: Vec<(usize, String)>,
    source: Option<usize>,
}

/// For a struct, or for each variant of an enum: the number of its first
/// field, how many it has, and those that its error attributes name.
fn error_attrs(db: &Db, d: &Derived, sig: &Signature) -> Vec<(usize, usize, ErrorFields)> {
    let owners: Vec<&[Field]> = match &sig.kind {
        SigKind::Struct(fields) => vec![&fields[..]],
        SigKind::Enum(variants) => variants.iter().map(|v| &v.fields[..]).collect(),
        _ => return Vec::new(),
    };
    let found = with_item_node(db, &d.ty, |_, node| {
        let list = |n: &Node| n.kind() == SyntaxKind::VARIANT_LIST;
        let nodes: Vec<Node> = match node.child_nodes().find(list) {
            Some(l) => l
                .child_nodes()
                .filter(|v| v.kind() == SyntaxKind::VARIANT)
                .collect(),
            None => vec![node],
        };
        let mut first = 0;
        let mut out = Vec::new();
        for (node, fields) in nodes.into_iter().zip(owners) {
            let names: Vec<Rc<str>> = crate::derives::names_of(fields);
            let read = crate::derives::read_attrs(node, &names);
            let mut shown = Vec::new();
            for piece in read.msg.into_iter().flatten() {
                if let Piece::Field(name, spec) = piece
                    && let Some(at) = field_at(&names, &name)
                {
                    shown.push((at, spec));
                }
            }
            let of = ErrorFields {
                shown,
                source: read.source,
            };
            out.push((first, fields.len(), of));
            first += fields.len();
        }
        out
    });
    found.unwrap_or_default()
}

/// The types written for the fields of a struct or an enum, in the order of
/// its signature.
fn field_types<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    let mut out = Vec::new();
    for n in node.child_nodes() {
        match n.kind() {
            SyntaxKind::FIELD_LIST
            | SyntaxKind::VARIANT_LIST
            | SyntaxKind::VARIANT
            | SyntaxKind::VARIANT_FIELDS => out.extend(field_types(n)),
            SyntaxKind::FIELD | SyntaxKind::VARIANT_FIELD => out.extend(type_child(n)),
            SyntaxKind::TUPLE_FIELDS => {
                out.extend(n.child_nodes().filter(|t| is_type_node(t.kind())));
            }
            _ => {}
        }
    }
    out
}

fn check_impl(db: &Db, index: &TraitIndex, here: &ImplRef, imp: &Impl, out: &mut Vec<Diagnostic>) {
    let head = |imp: &Impl| impl_head(db, imp.trait_, imp.self_ty);
    // A trait used as a type has only the methods of the trait.
    if let TyKind::Dyn(_) = pool(db).kind(imp.self_ty) {
        let ty = display(db, imp.self_ty);
        let msg = format!(
            "`{}`: `{ty}` is a trait, not a struct or an enum",
            head(imp)
        );
        let help = match imp.trait_ {
            Some(t) => format!(
                "for every type that implements `{ty}`, write `impl<T: {ty}> {} for T`",
                display(db, t)
            ),
            None => format!("declare the methods in `{ty}`, with a default body"),
        };
        out.push(Diagnostic::error(codes::E0124, imp.span, msg).help(help));
        return;
    }
    // Only the module of a type can say what creating its values needs.
    if !imp.caps.is_empty() {
        let own = matches!(pool(db).kind(imp.self_ty), TyKind::Adt(..))
            && type_home(db, imp.self_ty) == Some((here.pkg, here.module));
        let ty = display(db, imp.self_ty);
        let e = if imp.trait_.is_none() {
            let msg = "`with` is written on an `impl` of a trait only";
            Some((msg.to_string(), "write it on the functions that need it"))
        } else if !own && imp.self_ty != Ty::ERROR {
            let msg = format!(
                "`with` on an `impl` for `{ty}`, which isn't a struct or an enum of this module"
            );
            Some((msg, "wrap the type in a struct of this module"))
        } else {
            None
        };
        if let Some((msg, help)) = e {
            out.push(Diagnostic::error(codes::E1002, imp.caps_span, msg).help(help));
        }
    }
    let Some((trait_, _)) = impl_trait(db, imp) else {
        // Nothing finds the methods of a block in another module.
        if imp.trait_.is_none()
            && imp.self_ty != Ty::ERROR
            && type_home(db, imp.self_ty) != Some((here.pkg, here.module))
        {
            let ty = display(db, imp.self_ty);
            let msg = format!("`{}` must be in the module that declares `{ty}`", head(imp));
            let help = format!("write a function, or a trait of this module and `impl … for {ty}`");
            out.push(Diagnostic::error(codes::E0607, imp.span, msg).help(help));
            return;
        }
        // An inherent `impl`: `copy` and `drop` are reserved.
        for m in &imp.methods {
            reserved(&m.name, None, m.name_span, out);
        }
        crate::members::in_other_blocks(db, here, imp, out);
        return;
    };
    for m in &imp.methods {
        reserved(&m.name, Some(&trait_.name), m.name_span, out);
    }
    let by_compiler = match &*trait_.name {
        "Plain" => Some("write `@derive(Plain)` above the type"),
        "Send" => Some("the compiler finds out from the fields whether a type is `Send`"),
        _ => None,
    };
    if imp.system && trait_.pkg == Pkg::Std && &*trait_.name == "Send" {
        crate::system::check_promise(db, imp, out);
    } else if let Some(help) = by_compiler.filter(|_| trait_.pkg == Pkg::Std) {
        let has_address = &*trait_.name == "Send"
            && crate::shape::not_send(db, imp.self_ty, &[])
                .is_some_and(|w| crate::system::has_address(db, w.ty));
        let help = match has_address {
            true => "write `@system` before it, below a comment that begins with `Safety:`",
            false => help,
        };
        let msg = format!("`{}` can't be implemented by hand", trait_.name);
        out.push(Diagnostic::error(codes::E0609, imp.span, msg).help(help));
    }
    // The orphan rule.
    let trait_home = (trait_.pkg, trait_.module);
    let here_home = (here.pkg, here.module);
    if trait_home != here_home && type_home(db, imp.self_ty) != Some(here_home) {
        let ty = display(db, imp.self_ty);
        let msg = format!(
            "`{}` must be in the module of `{}` or of `{ty}`",
            head(imp),
            trait_.name
        );
        out.push(
            Diagnostic::error(codes::E0607, imp.span, msg)
                .help("wrap the type in a struct of this module".to_string()),
        );
    }
    // With the bounds of the `impl` in scope.
    let mut c = Checker::new(db, imp.file);
    c.learn(Checker::bounds_of(&imp.generics, &imp.wheres, &pool(db)));
    // What the trait declares.
    if let Some((methods, assoc)) = trait_items(db, &trait_) {
        for m in &methods {
            let required = !m.has_body && !m.builtin;
            match imp.methods.iter().find(|x| x.name == m.name) {
                None if required => {
                    let msg = format!("`{}` doesn't define `{}`", head(imp), m.name);
                    out.push(Diagnostic::error(codes::E0605, imp.span, msg).help(format!(
                        "add `{} {{ … }}`",
                        crate::signature::render_fn(db, m)
                    )));
                }
                // A chain of iterators borrows, because each of its calls is
                // known to keep nothing.
                Some(x) if !required && trait_.pkg == Pkg::Std && &*trait_.name == "Iterator" => {
                    let msg = format!("`{}` can't replace `{}`", head(imp), x.name);
                    out.push(
                        Diagnostic::error(codes::E0605, x.name_span, msg)
                            .note("an `impl` of `Iterator` defines only `Item` and `next`")
                            .help("give the method another name, in an `impl` of the type"),
                    );
                }
                Some(x)
                    if x.params.len() != m.params.len()
                        || x.receiver.is_some() != m.receiver.is_some() =>
                {
                    let msg = format!(
                        "`{}` of `{}` doesn't match the trait: `{}`",
                        x.name,
                        head(imp),
                        crate::signature::render_fn(db, m)
                    );
                    out.push(Diagnostic::error(codes::E0605, x.name_span, msg));
                }
                // A caller sees only what the trait declares.
                Some(x) if x.system && !m.system => {
                    let msg = format!("`{}` of `{}` is `@system`", x.name, head(imp));
                    let note = format!("`{}` declares it without the mark", trait_.name);
                    out.push(Diagnostic::error(codes::E0605, x.name_span, msg).note(note));
                }
                Some(x) => {
                    if let Some(note) = differs(db, imp, x, m, false, &mut c) {
                        let msg = format!(
                            "`{}` of `{}` doesn't match the trait: `{}`",
                            x.name,
                            head(imp),
                            crate::signature::render_fn(db, m)
                        );
                        out.push(Diagnostic::error(codes::E0605, x.name_span, msg).note(note));
                        continue;
                    }
                    // A caller sees only what the trait declares.
                    let more = x.caps.iter().filter(|c| !m.caps.contains(c));
                    let more: Vec<&str> = more.map(|c| &*c.name).collect();
                    if !more.is_empty() {
                        let more = more.join(", ");
                        let msg = format!(
                            "`{}` of `{}` has `with {more}`, which `{}` doesn't declare",
                            x.name,
                            head(imp),
                            trait_.name
                        );
                        out.push(
                            Diagnostic::error(codes::E0605, x.name_span, msg)
                                .help(format!("write `{} with {more} {{ … }}`", head(imp))),
                        );
                    }
                }
                _ => {}
            }
        }
        for x in &imp.methods {
            if !methods.iter().any(|m| m.name == x.name) {
                let msg = format!("`{}` isn't a method of `{}`", x.name, trait_.name);
                out.push(Diagnostic::error(codes::E0605, x.name_span, msg));
            }
        }
        check_consts(db, imp, &trait_, &mut c, out);
        for a in &assoc {
            if a.ty.is_none() && !imp.assoc.iter().any(|x| x.name == a.name) {
                let msg = format!("`{}` doesn't define the type `{}`", head(imp), a.name);
                out.push(
                    Diagnostic::error(codes::E0605, imp.span, msg)
                        .help(format!("add `type {} = …;`", a.name)),
                );
            }
        }
        for x in &imp.assoc {
            if !assoc.iter().any(|a| a.name == x.name) {
                let msg = format!("`{}` isn't an associated type of `{}`", x.name, trait_.name);
                out.push(Diagnostic::error(codes::E0605, imp.span, msg));
            }
        }
    }
    impl_needs(db, index, imp, &mut c, out);
    // Two implementations for one type: reported at the later one.
    for other in index.of(&trait_) {
        if other == here {
            break;
        }
        let Some(o) = impl_at(db, other) else {
            continue;
        };
        if overlap(db, imp, &o) {
            let msg = format!(
                "`{}` is implemented twice for `{}`",
                trait_.name,
                display(db, imp.self_ty)
            );
            out.push(
                Diagnostic::error(codes::E0606, imp.span, msg)
                    .secondary(o.span, "the other implementation"),
            );
        }
    }
}

/// The constants of an `impl` are those that its trait declares, with the
/// same types (`E0605`).
fn check_consts(db: &Db, imp: &Impl, trait_: &ItemRef, c: &mut Checker, out: &mut Vec<Diagnostic>) {
    let head = || impl_head(db, imp.trait_, imp.self_ty);
    let sig = db.get::<ItemSignature>(trait_);
    let SigKind::Trait { consts, .. } = &sig.kind else {
        return;
    };
    for want in consts {
        let ty = display(db, want.ret);
        match imp.consts.iter().find(|x| x.name == want.name) {
            None if !want.has_body => {
                let msg = format!("`{}` doesn't define the constant `{}`", head(), want.name);
                out.push(
                    Diagnostic::error(codes::E0605, imp.span, msg)
                        .help(format!("add `val {}: {ty} = …;`", want.name)),
                );
            }
            Some(x) => {
                if let Some(note) = differs(db, imp, x, want, true, c) {
                    let msg = format!(
                        "`{}` of `{}` doesn't match the trait: `val {}: {ty}`",
                        x.name,
                        head(),
                        x.name
                    );
                    out.push(Diagnostic::error(codes::E0605, x.name_span, msg).note(note));
                }
            }
            None => {}
        }
    }
    for x in &imp.consts {
        if !consts.iter().any(|w| w.name == x.name) {
            let msg = format!("`{}` isn't a constant of `{}`", x.name, trait_.name);
            out.push(Diagnostic::error(codes::E0605, x.name_span, msg));
        }
    }
}

/// Whether some type matches both implementations: their types and trait
/// arguments unify once their type parameters are replaced by variables, and
/// no bound of one of them is certain to fail for what they have in common.
pub(crate) fn overlap(db: &Db, a: &Impl, b: &Impl) -> bool {
    // A type that is wrong has its own error.
    if a.self_ty == Ty::ERROR || b.self_ty == Ty::ERROR {
        return false;
    }
    let p = pool(db);
    let mut infer = Infer::new(db);
    let fresh = |infer: &mut Infer, imp: &Impl| -> Vec<(Rc<str>, Ty)> {
        imp.generics
            .iter()
            .map(|g| (g.name.clone(), infer.fresh(VarKind::Any)))
            .collect()
    };
    let (ma, mb) = (fresh(&mut infer, a), fresh(&mut infer, b));
    let (sa, sb) = (subst(&p, a.self_ty, &ma), subst(&p, b.self_ty, &mb));
    let (ta, tb) = match (a.trait_, b.trait_) {
        (Some(x), Some(y)) => (subst(&p, x, &ma), subst(&p, y, &mb)),
        (None, None) => return infer.unify(sa, sb),
        _ => return false,
    };
    // An argument that is left out stands for its default.
    let args = |t: Ty, self_ty: Ty| -> Vec<Ty> {
        let TyKind::Trait(item, args) = p.kind(t) else {
            return Vec::new();
        };
        let mut all = args.to_vec();
        for g in db
            .get::<ItemSignature>(&item)
            .generics
            .iter()
            .skip(args.len())
        {
            let default = g.default.unwrap_or(Ty::ERROR);
            all.push(crate::lower::subst_self(&p, default, self_ty));
        }
        all
    };
    let (aa, ab) = (args(ta, sa), args(tb, sb));
    if !infer.unify(sa, sb) || !aa.iter().zip(&ab).all(|(x, y)| infer.unify(*x, *y)) {
        return false;
    }
    // An implementation is in the module of its trait or of its type, so one
    // that is missing now can't come from elsewhere.
    let mut c = Checker::new(db, a.file);
    c.infer = infer;
    c.meets_bounds(a, &ma, 0) != Answer::No && c.meets_bounds(b, &mb, 0) != Answer::No
}

/// `E0602`: `copy` and `drop` are methods of `Copy` and `Drop` only.
fn reserved(name: &str, trait_name: Option<&str>, span: Span, out: &mut Vec<Diagnostic>) {
    let owner = match name {
        "copy" => "Copy",
        "drop" => "Drop",
        _ => return,
    };
    if trait_name != Some(owner) {
        let msg = format!("`{name}` is reserved for the `{owner}` trait");
        out.push(
            Diagnostic::error(codes::E0602, span, msg)
                .help(format!("choose another name (`{name}_to`)")),
        );
    }
}

/// `E0602` in trait declarations: only `Copy` and `Drop` declare `copy` and
/// `drop`.
fn reserved_in_traits(db: &Db, pkg: Pkg, module: u32, out: &mut Vec<Diagnostic>) {
    for item in &db.get::<resolve::ModuleItems>(&(pkg, module)).items {
        if item.decl.kind != ItemKind::Trait {
            continue;
        }
        let r = ItemRef {
            pkg,
            module,
            name: item.decl.name.clone(),
        };
        if let Some((methods, _)) = trait_items(db, &r) {
            for m in &methods {
                reserved(&m.name, Some(&r.name), m.name_span, out);
            }
        }
    }
}
