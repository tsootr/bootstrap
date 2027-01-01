//! The bodies of a file, checked: functions, methods, the default methods
//! of traits, tests, the values of constants, and the top-level statements
//! of a documentation block.

use crate::check::facts::{Body, Facts};
use crate::check::{BodyResult, Checker};
use crate::fnref::{FnRef, ImplKey};
use crate::lengths::LengthChecks;
use crate::lower::{Expect, Lower, generic_names, is_type_node, type_child};
use crate::signature::{FnSig, ItemSignature, SigKind, TypeDiagnostics, fn_sig};
use crate::ty::{Convention, ItemRef, Ty, TyKind};
use base::diag::{DiagId, Diagnostic, codes};
use base::source::{FileId, Span};
use db::{Db, Query};
use resolve::{
    Modules, PackageDiagnostics, PackageManifest, ParseFile, Pkg, SyntaxErrors, generated,
};
use std::rc::Rc;
use syntax::{Element, Node, SyntaxKind};

/// Query: the result of checking every body of a file.
#[derive(Debug)]
pub struct CheckFile;
impl Query for CheckFile {
    type Key = FileId;
    type Value = Rc<BodyResult>;
    const NAME: &'static str = "check_file";

    fn execute(db: &Db, file: &FileId) -> Self::Value {
        let mut out = check_bodies(&Ctx::new(db, *file));
        Rc::make_mut(&mut out.facts).sort();
        out.diagnostics
            .sort_by_key(|d| d.primary.as_ref().map(|l| (l.span.file, l.span.lo)));
        out.diagnostics.dedup();
        Rc::new(out)
    }
}

/// Query: what [`CheckFile`] found out about every body of a file, for
/// lowering. A change that only moves an error doesn't reach what reads it.
#[derive(Debug)]
pub struct BodyFacts;
impl Query for BodyFacts {
    type Key = FileId;
    type Value = Rc<Facts>;
    const NAME: &'static str = "body_facts";

    fn execute(db: &Db, file: &FileId) -> Self::Value {
        db.get::<CheckFile>(file).facts.clone()
    }
}

/// Query: whether the bodies of a file have no error. A body with one is
/// lowered as well, for what can still be reported, but not always right.
#[derive(Debug)]
pub struct BodiesHold;
impl Query for BodiesHold {
    type Key = FileId;
    type Value = bool;
    const NAME: &'static str = "bodies_hold";

    fn execute(db: &Db, file: &FileId) -> Self::Value {
        let found = db.get::<CheckFile>(file);
        !found.diagnostics.iter().any(Diagnostic::is_error)
    }
}

/// The file whose bodies are checked.
pub(crate) struct Ctx<'a> {
    pub(crate) db: &'a Db,
    pub(crate) file: FileId,
    owner: Option<resolve::imports::Owner>,
    /// The only member of an `impl` or a trait to check.
    only: Option<u32>,
}

impl<'a> Ctx<'a> {
    fn new(db: &'a Db, file: FileId) -> Ctx<'a> {
        let owner = Lower::new(db, file).scope.owner;
        Ctx {
            db,
            file,
            owner,
            only: None,
        }
    }

    /// A checker for the body `node` of `func`. `ty` is the type of a value.
    pub(crate) fn checker(
        &self,
        func: &FnRef,
        node: Node,
        sig: Option<&FnSig>,
        ty: Ty,
    ) -> Checker<'a> {
        let body = Body {
            func: func.clone(),
            node: node.id(),
            sig: sig.map(|s| Rc::new(s.clone())),
            ty,
        };
        Checker::new(self.db, self.file).record(Some(body))
    }

    fn wants(&self, member: Node) -> bool {
        self.only.is_none_or(|n| n == member.id())
    }

    fn at(&self, node: Node) -> FnRef {
        FnRef::At {
            file: self.file,
            node: node.id(),
        }
    }

    /// The item that `node` declares.
    pub(crate) fn item(&self, node: Node) -> Option<ItemRef> {
        let owner = self.owner?;
        Some(ItemRef {
            pkg: owner.pkg,
            module: owner.module,
            name: crate::builtins::item_name(node)?.text().into(),
        })
    }

    /// The default values of the parameters of `func`, declared by `node`.
    fn defaults(
        &self,
        func: &FnRef,
        sig: &FnSig,
        node: Node,
        generics: &[Rc<str>],
        self_ty: Option<Ty>,
        out: &mut BodyResult,
    ) {
        if !sig.params.iter().any(|p| p.has_default) {
            return;
        }
        let mut names = generics.to_vec();
        names.extend(sig.generics.iter().map(|g| g.name.clone()));
        let params = node
            .child_nodes()
            .filter(|n| n.kind() == SyntaxKind::PARAM_LIST)
            .flat_map(|l| l.child_nodes())
            .filter(|n| n.kind() == SyntaxKind::PARAM);
        for ((p, param), index) in params.zip(&sig.params).zip(0..) {
            let value = p.child_nodes().find(|n| crate::check::is_expr_node(*n));
            if let Some(v) = value.filter(|_| param.has_default) {
                let of = Rc::new(func.clone());
                let c = self.checker(&FnRef::Default { of, index }, v, None, param.ty);
                let c = c.with_caps_of(sig);
                merge(
                    out,
                    c.as_default()
                        .check_value(v, Some(param.ty), &names, self_ty),
                );
            }
        }
    }

    /// The default values of the fields of a struct.
    fn field_defaults(&self, node: Node, out: &mut BodyResult) {
        let is_default = |c: Element| matches!(c, Element::Token(t) if t.kind() == SyntaxKind::EQ);
        let mut fields = node
            .child_nodes()
            .filter(|n| n.kind() == SyntaxKind::FIELD_LIST)
            .flat_map(|l| l.child_nodes());
        if !fields.any(|f| f.children().any(is_default)) {
            return;
        }
        let Some(item) = self.item(node) else { return };
        let sig = self.db.get::<ItemSignature>(&item);
        let SigKind::Struct(fields) = &sig.kind else {
            return;
        };
        let names: Vec<Rc<str>> = sig.generics.iter().map(|g| g.name.clone()).collect();
        let nodes = node
            .child_nodes()
            .filter(|n| n.kind() == SyntaxKind::FIELD_LIST)
            .flat_map(|l| l.child_nodes())
            .filter(|n| n.kind() == SyntaxKind::FIELD);
        for ((n, field), index) in nodes.zip(fields).zip(0..) {
            let value = n.child_nodes().find(|n| crate::check::is_expr_node(*n));
            if let Some(v) = value.filter(|_| field.has_default) {
                let item = item.clone();
                let c = self.checker(&FnRef::FieldDefault { item, index }, v, None, field.ty);
                merge(
                    out,
                    c.as_default().check_value(v, Some(field.ty), &names, None),
                );
            }
        }
    }
}

fn check_bodies(cx: &Ctx) -> BodyResult {
    let (db, file) = (cx.db, cx.file);
    let parsed = db.get::<ParseFile>(&file);
    let root = parsed.parse.root();
    let mut out = BodyResult::default();
    for node in root.child_nodes() {
        check_item(cx, node, &mut out);
    }
    if db.try_input::<resolve::DocBlock>(&file).unwrap_or(false) {
        let c = cx.checker(&cx.at(root), root, None, Ty::UNIT);
        merge(&mut out, c.check_script(root));
    }
    out
}

/// What checking the item number `index` of a file alone finds, or only its
/// member at the node `only`. The value of a constant is computed this way
/// while the file is still being checked.
pub fn check_one(db: &Db, file: FileId, index: u32, only: Option<u32>) -> BodyResult {
    let mut out = BodyResult::default();
    let parsed = db.get::<ParseFile>(&file);
    if let Some(node) = parsed.parse.root().child_nodes().nth(index as usize) {
        let cx = Ctx {
            only,
            ..Ctx::new(db, file)
        };
        check_item(&cx, node, &mut out);
        Rc::make_mut(&mut out.facts).sort();
    }
    out
}

/// Checks the length that a `comptime` expression at `node`, or an argument
/// computed like one, gives, on its own: the body around it is still being
/// checked. `None` when it uses more than the names of the module.
pub fn check_length(db: &Db, file: FileId, node: u32) -> Option<BodyResult> {
    let parsed = db.get::<ParseFile>(&file);
    let node = parsed.parse.node(node);
    let value = match node.kind() {
        SyntaxKind::COMPTIME_EXPR => node
            .child_nodes()
            .find(|n| crate::check::is_expr_node(*n))?,
        _ => node,
    };
    let names: Vec<&str> = value
        .tokens()
        .filter(|t| t.kind() == SyntaxKind::IDENT)
        .map(|t| t.text())
        .collect();
    let uses_self = value.tokens().any(|t| t.kind() == SyntaxKind::SELF_TYPE_KW);
    let cx = Ctx::new(db, file);
    let mut self_ty = None;
    // The declarations around the expression, the outermost first.
    let (lo, hi) = node.range();
    let around = |n: &Node| {
        let (from, to) = n.range();
        from <= lo && hi <= to
    };
    let mut at = Some(parsed.parse.root());
    let mut inside = false;
    while let Some(n) = at.filter(|n| n.id() != node.id()) {
        let lists = n.child_nodes().filter(|c| {
            matches!(
                c.kind(),
                SyntaxKind::GENERIC_PARAMS | SyntaxKind::PARAM_LIST
            )
        });
        let params = lists.flat_map(|l| l.child_nodes());
        // Functions of a body or of a test group.
        let inner = n.child_nodes().filter(|c| {
            inside && matches!(c.kind(), SyntaxKind::FN_DECL | SyntaxKind::CONTRACT_DECL)
        });
        let mut declared = params
            .filter_map(crate::lower::first_name)
            .chain(inner.filter_map(crate::builtins::item_name));
        if declared.any(|t| names.contains(&t.text())) {
            return None;
        }
        match n.kind() {
            SyntaxKind::TRAIT_DECL if uses_self => return None,
            SyntaxKind::IMPL_DECL if uses_self => {
                if !generic_names(n).is_empty() {
                    return None;
                }
                let ty = self_node(n)?;
                self_ty = Some(Lower::in_body(db, file).lower(ty, Expect::Type));
            }
            _ => {}
        }
        inside = n.id() != parsed.parse.root().id();
        at = n.child_nodes().find(around);
    }
    let (lo, hi) = value.range();
    let sig = FnSig::of_value("".into(), Ty::INT, Span::new(file, lo, hi));
    // Nothing is checked around it: that would take the facts of the file.
    let func = FnRef::Direct(Rc::new(cx.at(node)));
    let c = cx.checker(&func, value, Some(&sig), Ty::INT);
    let mut out = c
        .as_constant()
        .check_value(value, Some(Ty::INT), &[], self_ty);
    Rc::make_mut(&mut out.facts).sort();
    Some(out)
}

/// The type that an `impl` block is for, as it is written.
pub(crate) fn self_node(node: Node) -> Option<Node> {
    let has_for = node
        .children()
        .any(|c| matches!(c, Element::Token(t) if t.kind() == SyntaxKind::FOR_KW));
    let mut tys = node.child_nodes().filter(|n| is_type_node(n.kind()));
    tys.nth(usize::from(has_for))
}

pub(crate) fn merge(out: &mut BodyResult, mut r: BodyResult) {
    out.diagnostics.append(&mut r.diagnostics);
    out.bindings.append(&mut r.bindings);
    Rc::make_mut(&mut out.facts).append(Rc::unwrap_or_clone(r.facts));
}

/// The signature of a function, lowered again: its errors were reported
/// with the declarations ([`TypeDiagnostics`]).
fn quiet_sig(
    db: &Db,
    file: FileId,
    node: Node,
    generics: &[Rc<str>],
    self_ty: Option<Ty>,
) -> crate::FnSig {
    let mut l = Lower::in_body(db, file);
    l.generics.extend(generics.iter().cloned());
    l.self_ty = self_ty;
    fn_sig(&mut l, node)
}

/// The signature of a contract, lowered again.
fn quiet_contract(
    db: &Db,
    file: FileId,
    node: Node,
    generics: &[Rc<str>],
    self_ty: Option<Ty>,
) -> crate::FnSig {
    let mut l = Lower::in_body(db, file);
    l.generics.extend(generics.iter().cloned());
    l.self_ty = self_ty;
    crate::signature::contract_sig(&mut l, node)
}

/// `E1704`: a method of `impl Trait for T` adds `requires` clauses.
fn added_requires(file: FileId, imp: Node, m: Node, out: &mut BodyResult) {
    let requires = m.child_nodes().find(|n| {
        n.kind() == SyntaxKind::CONTRACT_CLAUSES
            && n.children()
                .any(|c| matches!(c, Element::Token(t) if t.text() == "requires"))
    });
    let Some(requires) = requires else { return };
    let mut parts = requires.child_nodes();
    let Some(r) = parts.find(|n| n.kind() == SyntaxKind::CLAUSE) else {
        return;
    };
    let tys: Vec<String> = imp
        .child_nodes()
        .filter(|n| is_type_node(n.kind()))
        .map(|n| n.text().trim().to_string())
        .collect();
    let name = crate::builtins::item_name(m).map_or(String::new(), |t| t.text().to_string());
    let head = match tys.as_slice() {
        [t, s, ..] => format!("impl {t} for {s}"),
        _ => "this `impl`".to_string(),
    };
    let (lo, hi) = r.range();
    out.diagnostics.push(
        base::diag::Diagnostic::error(
            base::diag::codes::E1704,
            base::source::Span::new(file, lo, hi),
            format!("`{head}` adds `requires` to `{name}`"),
        )
        .help("put the requirement on the trait's method, or check it in the body"),
    );
}

/// The start of a program gives nothing back or never ends, and takes nothing or the
/// arguments of the command line.
fn check_main(cx: &Ctx, sig: &FnSig, out: &mut BodyResult) {
    if sig.no_alloc {
        let msg = "`@no_alloc` doesn't apply to `main`: a program needs memory to start";
        let d = base::diag::Diagnostic::error(base::diag::codes::E0312, sig.name_span, msg);
        out.diagnostics.push(d);
    }
    let is_text = |ty: &Ty| crate::derives::prelude_args(cx.db, *ty, "Str").is_some();
    let is_args = |ty: Ty| {
        let of = crate::derives::prelude_args(cx.db, ty, "List");
        ty == Ty::ERROR || of.is_some_and(|of| of.iter().all(is_text))
    };
    let fits = match &sig.params[..] {
        [] => true,
        [p] => p.passing() == Convention::Read && is_args(p.ty),
        _ => false,
    };
    let what = if sig.comptime {
        "`main` can't be a `comptime fn`"
    } else if !sig.generics.is_empty() {
        "`main` can't have type parameters"
    } else if !fits {
        "`main` takes nothing, or one `List<Str>`"
    } else if ![Ty::UNIT, Ty::NEVER, Ty::ERROR].contains(&sig.ret) {
        "`main` can't return a value"
    } else {
        // The system provides the standard ones.
        let known = crate::lower::std_capabilities(cx.db);
        for cap in sig.caps.iter().filter(|c| !known.contains(c)) {
            let msg = format!("the system has no `{}` that `main` could hold", cap.name);
            let help = format!("provide it in `main` with `using {} = … {{ … }}`", cap.name);
            out.diagnostics.push(
                base::diag::Diagnostic::error(base::diag::codes::E0125, sig.name_span, msg)
                    .help(help),
            );
        }
        return;
    };
    out.diagnostics.push(
        base::diag::Diagnostic::error(base::diag::codes::E0125, sig.name_span, what.to_string())
            .help("write `fn main() -> ()`, `fn main(args: List<Str>) -> ()`, or one of them with `fails`"),
    );
}

fn check_item(cx: &Ctx, node: Node, out: &mut BodyResult) {
    let (db, file) = (cx.db, cx.file);
    if matches!(
        node.kind(),
        SyntaxKind::STRUCT_DECL | SyntaxKind::ENUM_DECL | SyntaxKind::TRAIT_DECL
    ) {
        crate::derives::check_attributes(cx, node, out);
    }
    if matches!(node.kind(), SyntaxKind::STRUCT_DECL | SyntaxKind::ENUM_DECL)
        && let Some(item) = cx.item(node)
        && let Some(name) = crate::builtins::item_name(node)
        && crate::shape::contains_itself(db, &item)
    {
        let (lo, hi) = name.range();
        let msg = format!("`{}` contains itself, so its size has no end", item.name);
        let d = base::diag::Diagnostic::error(
            base::diag::codes::E0216,
            base::source::Span::new(file, lo, hi),
            msg,
        );
        out.diagnostics.push(d.help(format!(
            "store the part elsewhere: `SinglePtr<{0}>` or `List<{0}>`",
            item.name
        )));
    }
    match node.kind() {
        SyntaxKind::FN_DECL => {
            let sig = quiet_sig(db, file, node, &[], None);
            let func = cx.item(node).map_or(cx.at(node), FnRef::Item);
            let mut c = cx.checker(&func, node, Some(&sig), sig.ret);
            if &*sig.name == "main" {
                c = c.as_main();
                check_main(cx, &sig, out);
            }
            merge(out, c.check_fn(&sig, node, &[], None));
            cx.defaults(&func, &sig, node, &[], None, out);
        }
        SyntaxKind::CONTRACT_DECL => {
            let sig = quiet_contract(db, file, node, &[], None);
            let func = cx.item(node).map_or(cx.at(node), FnRef::Item);
            let c = cx.checker(&func, node, Some(&sig), sig.ret);
            merge(out, c.check_contract(&sig, node, &[], None));
            cx.defaults(&func, &sig, node, &[], None, out);
        }
        SyntaxKind::STRUCT_DECL => {
            let has_invariant = node
                .child_nodes()
                .filter(|n| n.kind() == SyntaxKind::FIELD_LIST)
                .flat_map(|l| l.child_nodes())
                .any(|n| n.kind() == SyntaxKind::INVARIANT);
            if has_invariant && let Some(item) = cx.item(node) {
                let func = FnRef::Invariant(item.clone());
                let c = cx.checker(&func, node, None, Ty::UNIT);
                merge(out, c.check_invariant(&item, node));
            }
            cx.field_defaults(node, out);
            if let Some(item) = cx.item(node) {
                crate::layout::check(db, file, node, &item, &mut out.diagnostics);
            }
        }
        SyntaxKind::IMPL_DECL => check_impl(cx, node, out),
        SyntaxKind::DERIVE_DECL => crate::derives::check_derive_decl(cx, node, out),
        SyntaxKind::TRAIT_DECL => {
            let generics: Vec<Rc<str>> = generic_names(node).into_iter().map(|(n, _)| n).collect();
            let self_ty = crate::ty::intern(db, TyKind::SelfTy);
            let bounds = trait_bounds(db, file, node, self_ty);
            let trait_ = cx.item(node);
            for m in members(node).filter(|m| cx.wants(*m)) {
                if m.kind() == SyntaxKind::CONST_DECL {
                    let name = crate::builtins::item_name(m);
                    let func = match (&trait_, name) {
                        (Some(trait_), Some(n)) => FnRef::TraitMethod {
                            trait_: trait_.clone(),
                            name: n.text().into(),
                        },
                        _ => cx.at(m),
                    };
                    check_const(cx, &func, m, &generics, Some(self_ty), &bounds, out);
                    continue;
                }
                let contract = m.kind() == SyntaxKind::CONTRACT_DECL;
                if !contract && m.kind() != SyntaxKind::FN_DECL {
                    continue;
                }
                let sig = if contract {
                    quiet_contract(db, file, m, &generics, Some(self_ty))
                } else {
                    quiet_sig(db, file, m, &generics, Some(self_ty))
                };
                let func = trait_
                    .clone()
                    .map_or(cx.at(m), |trait_| FnRef::TraitMethod {
                        trait_,
                        name: sig.name.clone(),
                    });
                if contract || crate::builtins::has_body(m) || sig.requires || sig.ensures {
                    let c = cx.checker(&func, m, Some(&sig), sig.ret);
                    let c = c.with_bounds(bounds.clone());
                    merge(
                        out,
                        if contract {
                            c.check_contract(&sig, m, &generics, Some(self_ty))
                        } else {
                            c.check_fn(&sig, m, &generics, Some(self_ty))
                        },
                    );
                }
                cx.defaults(&func, &sig, m, &generics, Some(self_ty), out);
            }
        }
        SyntaxKind::TEST_DECL => {
            let c = cx.checker(&cx.at(node), node, None, Ty::UNIT);
            merge(out, c.check_test(node));
        }
        SyntaxKind::TEST_GROUP => check_group(cx, node, &[], out),
        SyntaxKind::CONST_DECL => {
            let func = cx.item(node).map_or(cx.at(node), FnRef::Const);
            check_const(cx, &func, node, &[], None, &[], out);
        }
        _ => {}
    }
}

fn check_impl(cx: &Ctx, node: Node, out: &mut BodyResult) {
    let (db, file) = (cx.db, cx.file);
    let generics: Vec<Rc<str>> = generic_names(node).into_iter().map(|(n, _)| n).collect();
    let has_for = node
        .children()
        .any(|c| matches!(c, Element::Token(t) if t.kind() == SyntaxKind::FOR_KW));
    let mut l = Lower::in_body(db, file);
    l.generics.extend(generics.iter().cloned());
    let self_ty = self_node(node).map_or(Ty::ERROR, |n| l.lower(n, Expect::Type));
    let (key, mut bounds) = impl_bounds(db, &l, node);
    let trait_ = node.child_nodes().find(|n| is_type_node(n.kind()));
    let trait_ = trait_.filter(|_| has_for);
    l.self_ty = Some(self_ty);
    let trait_ = trait_.map(|n| l.lower(n, Expect::Bound));
    let own = crate::signature::own_types(db, &l, node, trait_, self_ty).into_iter();
    bounds.extend(own.map(|(a, t)| (a, crate::ty::intern(db, TyKind::Is(t)))));
    let mut subscripts = 0..;
    let in_impl = key.filter(|_| has_for).and_then(|k| {
        let impls = db.get::<crate::signature::ModuleImpls>(&(k.pkg, k.module));
        let imp = impls.impls.get(k.index as usize)?;
        Some(crate::check::InImpl {
            caps: imp.caps.clone(),
            of: (imp.trait_?, imp.self_ty),
        })
    });
    for m in members(node).filter(|m| cx.wants(*m)) {
        let method = |name: &Rc<str>| {
            let name = name.clone();
            key.map_or(cx.at(m), |imp| FnRef::Method { imp, name })
        };
        match m.kind() {
            SyntaxKind::FN_DECL => {
                if has_for {
                    added_requires(file, node, m, out);
                }
                let sig = quiet_sig(db, file, m, &generics, Some(self_ty));
                let func = method(&sig.name);
                let c = cx.checker(&func, m, Some(&sig), sig.ret);
                let c = c.with_bounds(bounds.clone()).in_impl(in_impl.clone());
                merge(out, c.check_fn(&sig, m, &generics, Some(self_ty)));
                cx.defaults(&func, &sig, m, &generics, Some(self_ty), out);
            }
            SyntaxKind::SUBSCRIPT_DECL => {
                let sig = subscript_sig(db, file, m, &generics, self_ty);
                let index = subscripts.next().expect("the numbers don't end");
                let func = key.map_or(cx.at(m), |imp| FnRef::Subscript {
                    imp,
                    index,
                    mutable: false,
                });
                let c = cx.checker(&func, m, Some(&sig), sig.ret);
                let c = c.with_bounds(bounds.clone());
                merge(out, c.check_subscript(&sig, m, &generics, Some(self_ty)));
                cx.defaults(&func, &sig, m, &generics, Some(self_ty), out);
            }
            SyntaxKind::ASSOC_TYPE if has_for => {
                let Some(n) = type_child(m) else { continue };
                let ty = l.lower(n, Expect::Type);
                if crate::check::Checker::new(db, file).is_endless(ty) {
                    let name = crate::builtins::item_name(m).map_or("", |t| t.text());
                    let (lo, hi) = n.range();
                    out.diagnostics.push(Diagnostic::error(
                        base::diag::codes::E0216,
                        Span::new(file, lo, hi),
                        format!("the associated type `{name}` needs itself"),
                    ));
                }
            }
            SyntaxKind::CONTRACT_DECL => {
                let sig = quiet_contract(db, file, m, &generics, Some(self_ty));
                let func = method(&sig.name);
                let c = cx.checker(&func, m, Some(&sig), sig.ret);
                let c = c.with_bounds(bounds.clone());
                merge(out, c.check_contract(&sig, m, &generics, Some(self_ty)));
                cx.defaults(&func, &sig, m, &generics, Some(self_ty), out);
            }
            SyntaxKind::CONST_DECL => {
                let func = match (key, crate::builtins::item_name(m)) {
                    (Some(imp), Some(n)) => FnRef::AssocConst {
                        imp,
                        name: n.text().into(),
                    },
                    _ => cx.at(m),
                };
                check_const(cx, &func, m, &generics, Some(self_ty), &bounds, out);
            }
            _ => {}
        }
    }
}

/// The signature of a `subscript`, lowered again.
fn subscript_sig(db: &Db, file: FileId, node: Node, generics: &[Rc<str>], self_ty: Ty) -> FnSig {
    let mut l = Lower::in_body(db, file);
    l.generics.extend(generics.iter().cloned());
    l.self_ty = Some(self_ty);
    crate::signature::subscript_sig(&mut l, node)
}

/// A `test group`: its functions are visible to its tests and to nested
/// groups.
fn check_group(cx: &Ctx, node: Node, outer: &[(Rc<FnSig>, u32)], out: &mut BodyResult) {
    let mut fns = outer.to_vec();
    for f in node
        .child_nodes()
        .filter(|n| n.kind() == SyntaxKind::FN_DECL)
    {
        // Nothing else looks at these signatures.
        let mut l = Lower::in_body(cx.db, cx.file);
        let sig = fn_sig(&mut l, f);
        out.diagnostics.append(&mut l.diagnostics);
        let of_group = &fns[outer.len()..];
        if let Some((other, _)) = of_group.iter().find(|(o, _)| o.name == sig.name) {
            let msg = format!("`{}` is declared twice in this test group", sig.name);
            let d = Diagnostic::error(codes::E1210, sig.name_span, msg);
            out.diagnostics
                .push(d.secondary(other.name_span, "the other declaration"));
        }
        fns.push((Rc::new(sig), f.id()));
    }
    for n in node.child_nodes() {
        match n.kind() {
            SyntaxKind::FN_DECL => {
                let sig = quiet_sig(cx.db, cx.file, n, &[], None);
                let c = cx.checker(&cx.at(n), n, Some(&sig), sig.ret);
                let c = c.with_group_fns(&fns);
                merge(out, c.check_fn(&sig, n, &[], None));
                cx.defaults(&cx.at(n), &sig, n, &[], None, out);
            }
            SyntaxKind::TEST_DECL => {
                let c = cx.checker(&cx.at(n), n, None, Ty::UNIT);
                merge(out, c.with_group_fns(&fns).check_test(n));
            }
            SyntaxKind::TEST_GROUP => check_group(cx, n, &fns, out),
            _ => {}
        }
    }
}

/// The position of an `impl` block, and the bounds of its type parameters
/// and `where` clauses.
fn impl_bounds(db: &Db, l: &Lower, node: Node) -> (Option<ImplKey>, Vec<(Ty, Ty)>) {
    let Some(owner) = l.scope.owner else {
        return (None, Vec::new());
    };
    let lo = node.range().0;
    let impls = db.get::<crate::signature::ModuleImpls>(&(owner.pkg, owner.module));
    let mut all = impls.impls.iter().zip(0..);
    let Some((i, index)) = all.find(|(i, _)| i.file == l.file && i.span.lo == lo) else {
        return (None, Vec::new());
    };
    let key = ImplKey {
        pkg: owner.pkg,
        module: owner.module,
        index,
    };
    (
        Some(key),
        Checker::bounds_of(&i.generics, &i.wheres, &l.pool),
    )
}

/// In a trait's default methods, `Self` implements the trait, and its type
/// parameters have their bounds.
fn trait_bounds(db: &Db, file: FileId, node: Node, self_ty: Ty) -> Vec<(Ty, Ty)> {
    let l = Lower::new(db, file);
    let (Some(owner), Some(name)) = (l.scope.owner, crate::builtins::item_name(node)) else {
        return Vec::new();
    };
    let item = crate::ty::ItemRef {
        pkg: owner.pkg,
        module: owner.module,
        name: name.text().into(),
    };
    let sig = db.get::<crate::signature::ItemSignature>(&item);
    let args: Vec<Ty> = sig
        .generics
        .iter()
        .map(|g| l.pool.intern(TyKind::Param(g.name.clone())))
        .collect();
    let mut out = vec![(self_ty, l.pool.intern(TyKind::Trait(item, args.into())))];
    out.extend(Checker::bounds_of(&sig.generics, &sig.wheres, &l.pool));
    out
}

fn members(node: Node) -> impl Iterator<Item = Node> {
    node.child_nodes()
        .filter(|n| n.kind() == SyntaxKind::ITEM_LIST)
        .flat_map(|l| l.child_nodes())
}

/// `val NAME: T = e`: the value is checked against the written type.
fn check_const(
    cx: &Ctx,
    func: &FnRef,
    node: Node,
    generics: &[Rc<str>],
    self_ty: Option<Ty>,
    bounds: &[(Ty, Ty)],
    out: &mut BodyResult,
) {
    let Some(value) = node.child_nodes().find(|n| crate::check::is_expr_node(*n)) else {
        return;
    };
    let mut l = Lower::in_body(cx.db, cx.file);
    l.generics.extend(generics.iter().cloned());
    l.self_ty = self_ty;
    let ty = type_child(node).map(|n| l.lower(n, Expect::Type));
    let c = cx.checker(func, value, None, ty.unwrap_or(Ty::ERROR));
    merge(
        out,
        c.with_bounds(bounds.to_vec())
            .as_constant()
            .check_value(value, ty, generics, self_ty),
    );
}

/// Query: the type of a module-level `val`, written or found from its
/// initialiser. [`Ty::ERROR`] for one whose value depends on itself.
#[derive(Debug)]
pub struct ConstTy;
impl Query for ConstTy {
    type Key = ItemRef;
    type Value = Ty;
    const NAME: &'static str = "const_ty";

    fn execute(db: &Db, item: &ItemRef) -> Ty {
        let SigKind::Const(written) = db.get::<ItemSignature>(item).kind else {
            return Ty::ERROR;
        };
        let _typing = crate::later::Typing::start(db, item);
        if let Some(t) = written {
            return crate::later::settle(db, t);
        }
        // Following the names first keeps the query from needing itself.
        let mut seen = Vec::new();
        let mut work = vec![item.clone()];
        while let Some(next) = work.pop() {
            for used in untyped_consts(db, &next) {
                if used == *item {
                    return Ty::ERROR;
                }
                if !seen.contains(&used) {
                    seen.push(used.clone());
                    work.push(used);
                }
            }
        }
        let found = crate::lower::with_item_node(db, item, |file, node| {
            let value = node
                .child_nodes()
                .find(|n| crate::check::is_expr_node(*n))?;
            let cx = Ctx::new(db, file);
            let c = cx.checker(&FnRef::Const(item.clone()), value, None, Ty::ERROR);
            let facts = c.check_value(value, None, &[], None).facts;
            let mut types = facts.types.iter().rev();
            let ty = types.find(|t| t.0 == value.id()).map(|t| t.1)?;
            // A part that nothing decides is an error where the value is
            // written, and means nothing in another body.
            let (pool, mut open) = (crate::ty::pool(db), Vec::new());
            pool.variables(ty, &mut open);
            open.is_empty().then_some(ty)
        });
        // Nothing here depends on type parameters, so every length has a value.
        let found = crate::later::settle(db, found.flatten().unwrap_or(Ty::ERROR));
        crate::ty::pool(db).map_later(found, &mut |t| crate::later::computed(db, t))
    }
}

/// The module-level `val`s without a written type that the initialiser of
/// `item` names.
fn untyped_consts(db: &Db, item: &ItemRef) -> Vec<ItemRef> {
    use crate::lower::{Found, item_in};
    let used = crate::lower::with_item_node(db, item, |file, node| {
        let l = Lower::new(db, file);
        let mut out = Vec::new();
        let mut work: Vec<Node> = node.child_nodes().collect();
        while let Some(n) = work.pop() {
            work.extend(n.child_nodes());
            let found = match n.kind() {
                SyntaxKind::NAME_REF => match l.find(n.text().trim()) {
                    Some(Found::Item(i, k)) => Some((i, k)),
                    _ => None,
                },
                // `colors.RED`
                SyntaxKind::FIELD_EXPR => {
                    let text = n.text();
                    let parts = text.trim().rsplit_once('.');
                    parts.and_then(|(m, name)| match l.find(m) {
                        Some(Found::Module(Some((pkg, m)))) => item_in(db, pkg, m, name),
                        _ => None,
                    })
                }
                _ => None,
            };
            if let Some((i, resolve::ItemKind::Const)) = found
                && matches!(db.get::<ItemSignature>(&i).kind, SigKind::Const(None))
            {
                out.push(i);
            }
        }
        out
    });
    used.unwrap_or_default()
}

/// Query: every error of the types of a package, in its declarations and
/// its bodies, sorted by position. Errors of names come from
/// [`resolve::PackageDiagnostics`].
#[derive(Debug)]
pub struct CheckDiagnostics;
impl Query for CheckDiagnostics {
    type Key = Pkg;
    type Value = Rc<Vec<Diagnostic>>;
    const NAME: &'static str = "check_diagnostics";

    fn execute(db: &Db, pkg: &Pkg) -> Self::Value {
        let mut out: Vec<Diagnostic> = db.get::<TypeDiagnostics>(pkg).to_vec();
        out.extend(db.get::<crate::traits::ImplChecks>(pkg).iter().cloned());
        out.extend(db.get::<crate::attrs::AttrChecks>(pkg).iter().cloned());
        out.extend(db.get::<crate::interop::InteropChecks>(pkg).iter().cloned());
        out.extend(db.get::<crate::system::SystemChecks>(pkg).iter().cloned());
        out.extend(db.get::<crate::fails::FailsChecks>(pkg).iter().cloned());
        out.extend(db.get::<crate::written::WrittenChecks>(pkg).iter().cloned());
        out.extend(db.get::<crate::tests::TestChecks>(pkg).iter().cloned());
        out.extend(db.get::<crate::uses::UseChecks>(pkg).iter().cloned());
        if matches!(pkg, Pkg::Local(_)) {
            out.extend(db.get::<crate::lints::LintChecks>(pkg).iter().cloned());
        }
        out.extend(crate::names::package(db, *pkg));
        let tree = db.get::<Modules>(pkg);
        for (i, m) in tree.modules.iter().enumerate() {
            out.extend(crate::exposed::check(db, *pkg, i as u32));
            let written = m.files.iter().chain(&m.test_files);
            for file in generated::with_generated(db, written) {
                out.extend(db.get::<CheckFile>(&file).diagnostics.iter().cloned());
                out.extend(db.get::<LengthChecks>(&file).iter().cloned());
            }
        }
        let placed = out.into_iter().map(|d| generated::place(db, d));
        let mut out: Vec<Diagnostic> = placed.collect();
        out.sort_by_key(|d| d.primary.as_ref().map(|l| (l.span.file, l.span.lo)));
        out.dedup();
        Rc::new(out)
    }
}

/// Query: every error of local package `n`, sorted by position: what
/// `tsootr check` reports.
///
/// One mistake should give one error, so errors that another error may have
/// caused are left out:
///
/// - with a syntax error in any file, names and types aren't checked, because
///   the declarations that the broken code hides would be missing everywhere;
/// - with an error in `tsootr.toml`, unknown packages (`E1205`) aren't
///   reported, because the list of dependencies may be incomplete;
/// - with an error in the run of a derive, only names, attributes and derives
///   are reported, because the code that it generates is missing.
#[derive(Debug)]
pub struct PackageCheck;
impl Query for PackageCheck {
    type Key = u32;
    type Value = Rc<Vec<Diagnostic>>;
    const NAME: &'static str = "package_check";

    fn execute(db: &Db, n: &u32) -> Self::Value {
        let pkg = Pkg::Local(*n);
        let manifest = db.get::<PackageManifest>(n);
        let tree = db.get::<Modules>(&pkg);
        let mut out: Vec<Diagnostic> = Vec::new();
        for m in &tree.modules {
            for file in m.files.iter().chain(&m.test_files) {
                out.extend(db.get::<SyntaxErrors>(file).iter().cloned());
            }
        }
        // A derive that fails leaves `impl` blocks out, which other code
        // would then miss.
        let mut derives = Vec::new();
        if out.is_empty() {
            for m in &tree.modules {
                for file in m.files.iter().chain(&m.test_files) {
                    derives.extend(generated::of(db, *file).errors.iter().cloned());
                }
            }
        }
        for d in &mut derives {
            // An error that the program doesn't have comes from the view
            // that derives run in.
            let Some(at) = d.primary.as_ref().map(|l| l.span) else {
                continue;
            };
            let missing = [codes::E0204, codes::E0601].map(|c| Some(DiagId::Code(c)));
            if missing.contains(&d.id) && !db.get::<CheckFile>(&at.file).diagnostics.contains(d) {
                *d = d
                    .clone()
                    .help("a derive doesn't see the code that other derives generate");
            }
        }
        if !derives.is_empty() {
            out.extend(db.get::<PackageDiagnostics>(n).iter().cloned());
            out.extend(db.get::<crate::attrs::AttrChecks>(&pkg).iter().cloned());
            out.append(&mut derives);
        } else if out.is_empty() {
            out.extend(db.get::<PackageDiagnostics>(n).iter().cloned());
            out.extend(db.get::<CheckDiagnostics>(&pkg).iter().cloned());
            if !manifest.diagnostics.is_empty() {
                out.retain(|d| d.id != Some(DiagId::Code(codes::E1205)));
            }
            if !out.iter().any(Diagnostic::is_error) {
                out.extend(crate::imports::without_use(db, pkg));
            }
        } else {
            out.extend(manifest.diagnostics.iter().cloned());
        }
        out.sort_by_key(|d| d.primary.as_ref().map(|l| (l.span.file, l.span.lo)));
        out.dedup();
        Rc::new(out)
    }
}
