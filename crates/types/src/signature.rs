//! The signatures of items and `impl` blocks: every written type of a
//! declaration, lowered to [`Ty`]. Bodies are checked later, against these.

use crate::builtins::{builtin_attr, has_body, item_name};
use crate::fnref::FnRef;
use crate::lower::{Expect, Lower, generic_names, is_type_node, type_child, with_item_node};
use crate::ty::{Convention, ItemRef, Ty, TyKind, TyPool, display};
use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::{Db, Query, StableHash, StableHasher, stable_hash_fields};
use resolve::{ItemKind, ModuleItems, Modules, ParseFile, Pkg, Vis};
use std::rc::Rc;
use syntax::{Element, Node, SyntaxKind};

/// A type parameter.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Generic {
    pub name: Rc<str>,
    /// The traits it must implement; for a length parameter, its type.
    pub bounds: Vec<Ty>,
    /// The default, for a parameter of a trait or a function.
    pub default: Option<Ty>,
    /// A length parameter, `comptime N: Int`, or a `comptime` parameter.
    pub length: bool,
    /// A `comptime` parameter of the function: a call gives its value as an
    /// argument, never between `<` and `>`.
    pub param: bool,
}

stable_hash_fields!(Generic {
    name,
    bounds,
    default,
    length,
    param
});

/// How a method takes `self` (`https://github.com/tsootr/reference/blob/main/memory.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Receiver {
    Read,
    Mut,
    Own,
}

impl StableHash for Receiver {
    fn stable_hash(&self, h: &mut StableHasher) {
        h.write_u64(*self as u64);
    }
}

/// A parameter: its name, its convention word (`mut`, `own`) and its type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Param {
    pub name: Rc<str>,
    pub convention: Option<Rc<str>>,
    pub ty: Ty,
    pub has_default: bool,
}

impl Param {
    /// How an argument is passed to it.
    pub fn passing(&self) -> Convention {
        Convention::from_word(self.convention.as_deref())
    }
}

stable_hash_fields!(Param {
    name,
    convention,
    ty,
    has_default
});

/// The signature of a function or a method.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FnSig {
    pub name: Rc<str>,
    pub generics: Vec<Generic>,
    pub receiver: Option<Receiver>,
    pub params: Vec<Param>,
    pub ret: Ty,
    /// The error set: `Never` for a function that can't fail.
    pub fails: Ty,
    /// `where` clauses: a type and the traits it must implement.
    pub wheres: Vec<(Ty, Vec<Ty>)>,
    pub builtin: bool,
    pub has_body: bool,
    /// `comptime fn`: only compile-time code calls it.
    pub comptime: bool,
    pub name_span: Span,
    /// The capabilities of the `with` clause, with `Std` expanded. A `main`
    /// without a clause has every standard one.
    pub caps: Vec<ItemRef>,
    /// It has a `with` clause.
    pub has_caps: bool,
    /// It has `requires` clauses.
    pub requires: bool,
    /// It has `ensures` clauses.
    pub ensures: bool,
    /// The visibility that is written. A method of a trait has that of the
    /// trait.
    pub vis: Vis,
    /// It is a contract.
    pub contract: bool,
    /// `@must_use`: ignoring the result is an error.
    pub must_use: bool,
    /// `@no_alloc`: it can't reach an allocation.
    pub no_alloc: bool,
    /// `@tailrec`: its calls to itself are jumps.
    pub tailrec: bool,
    /// The text of `@deprecated("text")`.
    pub deprecated: Option<Rc<str>>,
    /// `@system`: only a `@system` block can use it.
    pub system: bool,
}

impl FnSig {
    /// The signature of a function without parameters that computes a value.
    pub fn of_value(name: Rc<str>, ty: Ty, span: Span) -> FnSig {
        FnSig {
            name,
            name_span: span,
            generics: Vec::new(),
            receiver: None,
            params: Vec::new(),
            ret: ty,
            fails: Ty::NEVER,
            caps: Vec::new(),
            has_caps: false,
            wheres: Vec::new(),
            builtin: false,
            has_body: true,
            comptime: false,
            requires: false,
            ensures: false,
            vis: Vis::Module,
            contract: false,
            must_use: false,
            no_alloc: false,
            tailrec: false,
            deprecated: None,
            system: false,
        }
    }

    /// The type of the function as a value, with `put` applied to each type
    /// of the signature. The receiver isn't part of it.
    pub fn value_ty(&self, pool: &TyPool, put: impl Fn(Ty) -> Ty) -> Ty {
        let params = self.params.iter().map(|p| (p.passing(), put(p.ty)));
        pool.intern(TyKind::Fn(params.collect(), put(self.ret), put(self.fails)))
    }
}

stable_hash_fields!(FnSig {
    name,
    generics,
    receiver,
    params,
    ret,
    fails,
    wheres,
    builtin,
    has_body,
    comptime,
    name_span,
    caps,
    requires,
    ensures,
    vis,
    contract,
    must_use,
    no_alloc,
    tailrec,
    deprecated,
    system
});

/// A field of a struct or of a variant. Positional fields are named `0`,
/// `1`, … for structs and have no name in variants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub name: Option<Rc<str>>,
    pub ty: Ty,
    /// Who can read the field: who sees the struct, but only its package
    /// if it is `opaque`. Fields of variants have the enum's visibility.
    pub vis: Vis,
    /// Who can change the field and give it in a literal.
    pub change: Vis,
    /// Whether a struct literal may leave the field out.
    pub has_default: bool,
}

impl StableHash for Field {
    fn stable_hash(&self, h: &mut StableHasher) {
        self.name.stable_hash(h);
        self.ty.stable_hash(h);
        h.write_u64(self.vis as u64);
        h.write_u64(self.change as u64);
        self.has_default.stable_hash(h);
    }
}

/// A variant of an enum.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variant {
    pub name: Rc<str>,
    pub fields: Vec<Field>,
}

stable_hash_fields!(Variant { name, fields });

/// An associated type of a trait or an `impl`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssocType {
    pub name: Rc<str>,
    pub bounds: Vec<Ty>,
    /// The default in a trait; the type in an `impl`.
    pub ty: Option<Ty>,
}

stable_hash_fields!(AssocType { name, bounds, ty });

/// What an item declares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SigKind {
    Struct(Vec<Field>),
    Enum(Vec<Variant>),
    Fn(FnSig),
    Alias(Ty),
    Trait {
        supertraits: Vec<Ty>,
        assoc: Vec<AssocType>,
        /// The associated constants: `has_body` says whether the trait
        /// gives a value.
        consts: Vec<FnSig>,
        methods: Vec<FnSig>,
    },
    /// A constant, with its written type.
    Const(Option<Ty>),
    /// Contracts and derives.
    Other,
}

impl StableHash for SigKind {
    fn stable_hash(&self, h: &mut StableHasher) {
        match self {
            SigKind::Struct(f) => {
                h.write_u64(0);
                f.stable_hash(h);
            }
            SigKind::Enum(v) => {
                h.write_u64(1);
                v.stable_hash(h);
            }
            SigKind::Fn(f) => {
                h.write_u64(2);
                f.stable_hash(h);
            }
            SigKind::Alias(t) => {
                h.write_u64(3);
                t.stable_hash(h);
            }
            SigKind::Trait {
                supertraits,
                assoc,
                consts,
                methods,
            } => {
                h.write_u64(4);
                supertraits.stable_hash(h);
                assoc.stable_hash(h);
                consts.stable_hash(h);
                methods.stable_hash(h);
            }
            SigKind::Const(t) => {
                h.write_u64(6);
                t.stable_hash(h);
            }
            SigKind::Other => h.write_u64(5),
        }
    }
}

/// The signature of an item, with the errors found in its written types.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
    pub generics: Vec<Generic>,
    pub wheres: Vec<(Ty, Vec<Ty>)>,
    pub kind: SigKind,
    pub diagnostics: Vec<Diagnostic>,
}

stable_hash_fields!(Signature {
    generics,
    wheres,
    kind,
    diagnostics
});

/// Lowers the type parameters of `node` and adds them to the scope of `l`.
/// What their bounds say about associated types goes to `wheres`.
fn generics(l: &mut Lower, node: Node, wheres: &mut Vec<(Ty, Vec<Ty>)>) -> Vec<Generic> {
    let names = generic_names(node);
    l.generics.extend(names.iter().map(|(n, _)| n.clone()));
    let Some(list) = node
        .child_nodes()
        .find(|n| n.kind() == SyntaxKind::GENERIC_PARAMS)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for p in list
        .child_nodes()
        .filter(|n| n.kind() == SyntaxKind::GENERIC_PARAM)
    {
        let Some(name) = p.children().find_map(|c| match c {
            Element::Token(t) if t.kind() == SyntaxKind::IDENT => Some(Rc::<str>::from(t.text())),
            _ => None,
        }) else {
            continue;
        };
        let length = p
            .children()
            .any(|c| matches!(c, Element::Token(t) if t.kind() == SyntaxKind::COMPTIME_KW));
        let bounds = if length {
            p.child_nodes()
                .filter(|n| n.kind() == SyntaxKind::BOUNDS)
                .flat_map(|b| b.child_nodes())
                .filter(|n| is_type_node(n.kind()))
                .collect::<Vec<_>>()
                .into_iter()
                .map(|n| {
                    let ty = l.lower(n, Expect::Type);
                    check_length_param(l, n, ty);
                    ty
                })
                .collect()
        } else {
            let param = l.pool.intern(TyKind::Param(name.clone()));
            l.bounds_on(p, param, wheres)
        };
        let default = type_child(p).map(|n| l.lower(n, Expect::Type));
        out.push(Generic {
            name,
            bounds,
            default,
            length,
            param: false,
        });
    }
    out
}

/// Adds the type parameters of the item or method `node` to the scope of `l`.
/// Returns what their bounds and its `where` clause say.
pub(crate) fn scope_bounds(l: &mut Lower, node: Node) -> Vec<(Ty, Ty)> {
    let mut out = Vec::new();
    let params = generics(l, node, &mut out);
    wheres(l, node, &mut out);
    crate::check::Checker::bounds_of(&params, &out, &l.pool)
}

/// `E0411`: a `comptime` parameter among type parameters is a length.
fn check_length_param(l: &mut Lower, node: Node, ty: Ty) {
    if matches!(ty, Ty::INT | Ty::ERROR) {
        return;
    }
    let (lo, hi) = node.range();
    let shown = crate::ty::display(l.db, ty);
    let msg = format!("a length parameter has the type `Int`, not `{shown}`");
    let d = Diagnostic::error(codes::E0411, Span::new(l.file, lo, hi), msg);
    l.diagnostics.push(
        d.help("a `comptime` parameter of a function, `f(comptime x: Bool)`, can have other types"),
    );
}

/// Lowers the `where` clause of `node` into `out`.
fn wheres(l: &mut Lower, node: Node, out: &mut Vec<(Ty, Vec<Ty>)>) {
    let preds: Vec<Node> = node
        .child_nodes()
        .filter(|n| n.kind() == SyntaxKind::WHERE_CLAUSE)
        .flat_map(|w| w.child_nodes())
        .filter(|n| n.kind() == SyntaxKind::WHERE_PRED)
        .collect();
    for pred in preds {
        let ty = type_child(pred).map_or(Ty::ERROR, |n| l.lower(n, Expect::Type));
        let bounds = l.bounds_on(pred, ty, out);
        out.push((ty, bounds));
    }
}

/// `E0411`: a `comptime` parameter has the type `Int`, `Bool`, an enum
/// without data or a fixed-size array of those. The grammar keeps it from
/// also being `mut` or `own`.
fn check_comptime_param(l: &mut Lower, node: Node, ty: Ty) {
    let (lo, hi) = node.range();
    let span = Span::new(l.file, lo, hi);
    if !comptime_type(l.db, ty) {
        let shown = crate::ty::display(l.db, ty);
        l.diagnostics.push(
            Diagnostic::error(
                codes::E0411,
                span,
                format!("a `comptime` parameter can't have type `{shown}`"),
            )
            .help("use `Int`, `Bool`, an enum without data, or a fixed-size array of those"),
        );
    }
}

/// The default of a `comptime` parameter, as a type argument.
fn default_const(l: &mut Lower, param: Node, ty: Ty) -> Ty {
    let Some(value) = crate::check::exprs(param).into_iter().next() else {
        return Ty::ERROR;
    };
    let pool = crate::ty::pool(l.db);
    let (lo, hi) = value.range();
    match l.const_value(value, ty) {
        // The value can't name another parameter, which is an error there.
        Some(t) if pool.has_param(t) => Ty::ERROR,
        Some(t) => t,
        // `Int.MAX`, which is computed like `comptime Int.MAX`.
        None if value.kind() == SyntaxKind::FIELD_EXPR => pool.intern(TyKind::Later(FnRef::At {
            file: l.file,
            node: value.id(),
        })),
        None => {
            let text = value.text().trim();
            let msg = format!("`{text}` is not known at compile time");
            let d = Diagnostic::error(codes::E0410, Span::new(l.file, lo, hi), msg);
            l.diagnostics.push(d.help(
                "the default of a `comptime` parameter is a literal, a constant, or an \
                 expression of those after `comptime`",
            ));
            Ty::ERROR
        }
    }
}

fn comptime_type(db: &Db, ty: Ty) -> bool {
    match crate::ty::pool(db).kind(ty) {
        TyKind::Error => true,
        TyKind::Scalar(s) => matches!(s, crate::ty::Scalar::Int64 | crate::ty::Scalar::Bool),
        TyKind::Array(t, _) => comptime_type(db, t),
        TyKind::Adt(item, _) => match &db.get::<ItemSignature>(&item).kind {
            SigKind::Enum(variants) => variants.iter().all(|v| v.fields.is_empty()),
            _ => false,
        },
        _ => false,
    }
}

/// A contract, as a function returning `Bool` (`https://github.com/tsootr/reference/blob/main/contracts.md`,
/// contracts as functions).
pub fn contract_sig(l: &mut Lower, node: Node) -> FnSig {
    let mut sig = fn_sig(l, node);
    // `E1702`: the parameters of a contract are read only.
    let bad = sig
        .params
        .iter()
        .any(|p| matches!(p.convention.as_deref(), Some("mut" | "own")))
        || matches!(sig.receiver, Some(Receiver::Mut | Receiver::Own));
    if bad {
        l.diagnostics.push(Diagnostic::error(
            codes::E1702,
            sig.name_span,
            "a contract's parameters can't be `mut` or `own`",
        ));
    }
    sig.ret = Ty::scalar(crate::ty::Scalar::Bool);
    sig.has_body = true;
    sig.contract = true;
    sig
}

/// Whether a function has clauses that start with `word`.
pub(crate) fn has_clauses(node: Node, word: &str) -> bool {
    let mut lists = node.child_nodes();
    lists.any(|n| {
        n.kind() == SyntaxKind::CONTRACT_CLAUSES
            && n.children()
                .any(|c| matches!(c, Element::Token(t) if t.text() == word))
    })
}

/// Whether `kind` is among the node's own words.
fn has_word(node: Node, kind: SyntaxKind) -> bool {
    let mut parts = node.children();
    parts.any(|c| matches!(c, Element::Token(t) if t.kind() == kind))
}

/// The names of the `comptime` parameters of a function.
fn comptime_params(node: Node) -> Vec<Rc<str>> {
    let list = node
        .child_nodes()
        .find(|n| n.kind() == SyntaxKind::PARAM_LIST);
    let params = list.into_iter().flat_map(|l| l.child_nodes());
    params
        .filter_map(|p| {
            let mut toks = p.children().filter_map(|c| match c {
                Element::Token(t) if !t.kind().is_trivia() => Some(t),
                _ => None,
            });
            (toks.next()?.kind() == SyntaxKind::COMPTIME_KW).then_some(())?;
            Some(toks.next()?.text().into())
        })
        .collect()
}

/// `self` at `at` is the first parameter of a method: of the function `node`
/// in an `impl` block or a trait (`E0124`).
fn check_self(l: &mut Lower, node: Node, at: Node, first: bool) {
    let list = node.around().last().map(|n| n.kind());
    let (msg, help) = if list != Some(SyntaxKind::ITEM_LIST) {
        let help =
            "write the function in an `impl` block, or give the parameter another name and a type";
        (
            "only a method in an `impl` block or a trait has a `self`",
            help,
        )
    } else if !first {
        let help = "write it before the other parameters";
        ("`self` is the first parameter of a method", help)
    } else {
        return;
    };
    let (lo, hi) = at.range();
    let d = Diagnostic::error(codes::E0124, Span::new(l.file, lo, hi), msg);
    l.diagnostics.push(d.help(help));
}

/// The signature of the function at `node`.
pub fn fn_sig(l: &mut Lower, node: Node) -> FnSig {
    let outer = (l.generics.len(), l.equal.len());
    let name_tok = item_name(node);
    let name: Rc<str> = name_tok.map_or("".into(), |t| t.text().into());
    // A `subscript` has no name.
    let named = name_tok.or_else(|| {
        let word = |t: &syntax::Token| t.kind() == SyntaxKind::SUBSCRIPT_KW;
        node.tokens().find(word)
    });
    let name_span = named.map_or(Span::new(l.file, 0, 0), |t| {
        let (lo, hi) = t.range();
        Span::new(l.file, lo, hi)
    });
    let mut preds = Vec::new();
    let mut generics = generics(l, node, &mut preds);
    let values = comptime_params(node);
    l.generics.extend(values.iter().cloned());
    let mut receiver = None;
    let mut params = Vec::new();
    if let Some(list) = node
        .child_nodes()
        .find(|n| n.kind() == SyntaxKind::PARAM_LIST)
    {
        for (n, p) in list.child_nodes().enumerate() {
            let words: Vec<&str> = p
                .children()
                .filter_map(|c| match c {
                    Element::Token(t) if !t.kind().is_trivia() => Some(t.text()),
                    _ => None,
                })
                .collect();
            match p.kind() {
                SyntaxKind::SELF_PARAM => {
                    check_self(l, node, p, n == 0);
                    receiver = Some(match words.first() {
                        Some(&"mut") => Receiver::Mut,
                        Some(&"own") => Receiver::Own,
                        _ => Receiver::Read,
                    });
                }
                SyntaxKind::PARAM => {
                    let (convention, pname) = match words.as_slice() {
                        [c @ ("mut" | "own" | "comptime"), n, ..] => (Some((*c).into()), *n),
                        [n, ..] => (None, *n),
                        [] => continue,
                    };
                    let ty = type_child(p).map_or(Ty::ERROR, |n| {
                        let ty = l.lower(n, Expect::Type);
                        // It can be a task, but not something with a task in it.
                        if !crate::check::is_one_task(&l.pool, ty) {
                            crate::check::second_class(l, ty, n, "a part of another type");
                        }
                        ty
                    });
                    if words.contains(&"comptime") {
                        check_comptime_param(l, p, ty);
                        let default = words.contains(&"=").then(|| default_const(l, p, ty));
                        generics.push(Generic {
                            name: pname.into(),
                            bounds: vec![ty],
                            default,
                            length: true,
                            param: true,
                        });
                    }
                    params.push(Param {
                        name: pname.into(),
                        convention,
                        ty,
                        has_default: words.contains(&"="),
                    });
                }
                _ => {}
            }
        }
    }
    let ret = node
        .child_nodes()
        .find(|n| n.kind() == SyntaxKind::RET_TYPE)
        .and_then(type_child)
        .map_or(Ty::UNIT, |n| {
            let ty = l.lower(n, Expect::Type);
            crate::check::second_class(l, ty, n, "returned");
            ty
        });
    let fails = node
        .child_nodes()
        .find(|n| n.kind() == SyntaxKind::FAILS_CLAUSE)
        .map_or(Ty::NEVER, |n| l.error_set(n));
    wheres(l, node, &mut preds);
    // A bound may fix an associated type that was lowered before it.
    for p in &mut params {
        p.ty = l.equal.put(&l.pool, p.ty);
    }
    let (ret, fails) = (l.equal.put(&l.pool, ret), l.equal.put(&l.pool, fails));
    let clause = node
        .child_nodes()
        .find(|n| n.kind() == SyntaxKind::WITH_CLAUSE);
    let is_main = &*name == "main"
        && node.around().len() == 1
        && l.scope.owner.is_none_or(|o| o.pkg != Pkg::Std);
    let caps = match clause {
        Some(n) => l.capabilities(n),
        None if is_main => crate::lower::std_capabilities(l.db),
        None => Vec::new(),
    };
    let comptime = has_word(node, SyntaxKind::COMPTIME_KW);
    if let Some(w) = clause.filter(|_| comptime) {
        let d = Diagnostic::error(
            codes::E1001,
            l.span(w),
            "a `comptime fn` can't have a `with` clause",
        )
        .help("code that runs during compilation has no capabilities");
        l.diagnostics.push(d);
    }
    l.generics.truncate(outer.0);
    l.equal.truncate(outer.1);
    FnSig {
        name,
        generics,
        receiver,
        params,
        ret,
        fails,
        wheres: preds,
        builtin: builtin_attr(node).is_some(),
        has_body: has_body(node),
        comptime,
        requires: has_clauses(node, "requires"),
        ensures: has_clauses(node, "ensures"),
        vis: written_vis(node),
        contract: false,
        must_use: has_attr(node, "must_use"),
        no_alloc: has_attr(node, "no_alloc"),
        tailrec: has_attr(node, "tailrec"),
        deprecated: crate::uses::deprecation(l.file, node),
        system: has_attr(node, "system"),
        name_span,
        caps,
        has_caps: clause.is_some(),
    }
}

/// Reports what a capability can't have, because the code that uses it doesn't say which
/// implementation it is: type parameters and associated types; and a method that changes the
/// implementation, because tasks share it (`E1002`).
fn one_type_for_all(l: &mut Lower, node: Node) {
    let inside = |list: SyntaxKind, part: SyntaxKind| {
        let lists = node.child_nodes().filter(move |n| n.kind() == list);
        let parts = lists.flat_map(|n| n.child_nodes());
        let parts = parts.filter(move |n| n.kind() == part);
        parts.filter_map(item_name)
    };
    let generics = inside(SyntaxKind::GENERIC_PARAMS, SyntaxKind::GENERIC_PARAM);
    let generics = generics.take(1).map(|t| (t, "type parameters"));
    let types = inside(SyntaxKind::ITEM_LIST, SyntaxKind::ASSOC_TYPE);
    for (name, what) in generics.chain(types.map(|t| (t, "associated types"))) {
        let (lo, hi) = name.range();
        let msg = format!("a capability has no {what}");
        let d = Diagnostic::error(codes::E1002, Span::new(l.file, lo, hi), msg);
        l.diagnostics
            .push(d.help("code that uses a capability can't say which type it means"));
    }
    let methods = node
        .child_nodes()
        .filter(|n| n.kind() == SyntaxKind::ITEM_LIST)
        .flat_map(|n| n.child_nodes())
        .filter(|n| n.kind() == SyntaxKind::FN_DECL);
    let lists = methods.flat_map(|n| n.child_nodes());
    let params = lists.flat_map(|n| n.child_nodes());
    for receiver in params.filter(|n| n.kind() == SyntaxKind::SELF_PARAM) {
        if has_word(receiver, SyntaxKind::MUT_KW) {
            let msg = "a method of a capability can't have `mut self`";
            let d = Diagnostic::error(codes::E1002, l.span(receiver), msg);
            l.diagnostics.push(d.help(
                "tasks share the implementation: keep what changes in an `Atomic` or a `Mutex`",
            ));
        }
    }
}

/// The name of a field, a variant, an associated type or a constant: its
/// first token that is a name, after the keyword that introduces it. A
/// field may be named by a keyword (`https://github.com/tsootr/reference/blob/main/keywords.md`).
fn member_name(node: Node) -> Option<Rc<str>> {
    let introduced = matches!(node.kind(), SyntaxKind::ASSOC_TYPE | SyntaxKind::CONST_DECL);
    node.children().find_map(|c| match c {
        Element::Token(t)
            if t.kind() == SyntaxKind::IDENT
                || (t.kind().is_keyword()
                    && !(introduced
                        && matches!(t.kind(), SyntaxKind::TYPE_KW | SyntaxKind::VAL_KW))) =>
        {
            Some(t.text().into())
        }
        _ => None,
    })
}

/// The visibility of a member of an `impl` block: `helper` stands for the
/// package, and [`member_visibility`] puts that of the type.
fn member_vis(node: Node) -> Vis {
    match written_word(node) {
        Some("helper") => Vis::Pkg,
        _ => Vis::Module,
    }
}

fn of_member(mut sig: FnSig, node: Node) -> FnSig {
    sig.vis = member_vis(node);
    sig
}

/// The visibility written on a declaration node.
pub fn written_vis(node: Node) -> Vis {
    match node
        .child_nodes()
        .find(|n| n.kind() == SyntaxKind::VISIBILITY)
    {
        None => Vis::Module,
        Some(v) => Vis::written(v),
    }
}

/// Whether a declaration carries the attribute `@name`.
pub fn has_attr(node: Node, name: &str) -> bool {
    crate::builtins::attr_named(node, name).is_some()
}

/// The word after `export` on a declaration: `readonly`, `opaque` or
/// `helper`.
pub fn written_word(node: Node) -> Option<&'static str> {
    let vis = node
        .child_nodes()
        .find(|n| n.kind() == SyntaxKind::VISIBILITY)?;
    let words = ["readonly", "opaque", "helper"];
    let found = vis.tokens().find_map(|t| {
        let mut all = words.into_iter();
        all.find(|w| *w == t.text())
    });
    found
}

/// `E1203`: `readonly` and `opaque` on a struct that other packages don't
/// see, and an invariant in a struct whose fields they can change.
fn check_access(l: &mut Lower, node: Node) {
    let name = crate::builtins::item_name(node).map_or(String::new(), |t| t.text().to_string());
    let whole = written_vis(node);
    if let Some(word) = written_word(node) {
        if whole != Vis::Pub {
            let span = match crate::builtins::item_name(node) {
                Some(t) => Span::new(l.file, t.range().0, t.range().1),
                None => l.span(node),
            };
            let msg = format!("`{word}` struct `{name}` isn't visible in other packages");
            let help = format!("write `export {word} struct {name}`, or remove `{word}`");
            l.diagnostics
                .push(Diagnostic::error(codes::E1203, span, msg).help(help));
        }
        return;
    }
    let fields = node
        .child_nodes()
        .filter(|n| n.kind() == SyntaxKind::FIELD_LIST)
        .flat_map(|f| f.child_nodes());
    for f in fields.filter(|f| f.kind() == SyntaxKind::INVARIANT && whole == Vis::Pub) {
        let msg = format!(
            "other packages can change the fields of `{name}`, so its invariant can't be kept"
        );
        let help =
            format!("write `export readonly struct {name}` or `export opaque struct {name}`");
        l.diagnostics
            .push(Diagnostic::error(codes::E1203, l.span(f), msg).help(help));
    }
}

/// Who sees the members of an `impl` block of `self_ty` without a trait
/// (R1224): who sees the type, but only its package after `helper`.
fn member_visibility(l: &mut Lower, list: Node, self_ty: Ty, members: &mut [&mut FnSig]) {
    let owner = match l.pool.kind(self_ty) {
        TyKind::Adt(item, _) => {
            crate::exposed::declared(l.db, &item).map_or(Vis::Module, |d| d.vis)
        }
        _ => Vis::Pub,
    };
    for m in list.child_nodes() {
        if written_word(m) != Some("helper") {
            continue;
        }
        if owner != Vis::Pub {
            let vis = m.child_nodes().find(|n| n.kind() == SyntaxKind::VISIBILITY);
            let shown = display(l.db, self_ty);
            let msg = format!("`helper` in an `impl` of `{shown}`, which other packages don't see");
            let d = Diagnostic::error(codes::E1203, l.span(vis.unwrap_or(m)), msg);
            l.diagnostics
                .push(d.help("remove `helper`: the members are only visible inside the package"));
        }
    }
    for sig in members {
        sig.vis = match sig.vis {
            Vis::Pkg => crate::exposed::less(owner, Vis::Pkg),
            _ => owner,
        };
    }
}

/// The type of a field, written as `node`.
fn stored(l: &mut Lower, node: Node) -> Ty {
    let ty = l.lower(node, Expect::Type);
    crate::check::second_class(l, ty, node, "stored in a field");
    ty
}

fn struct_fields(l: &mut Lower, node: Node) -> Vec<Field> {
    check_access(l, node);
    let whole = written_vis(node);
    let inside = crate::exposed::less(whole, Vis::Pkg);
    let (vis, change) = match written_word(node) {
        Some("opaque") => (inside, inside),
        Some("readonly") => (whole, inside),
        _ => (whole, whole),
    };
    let mut out = Vec::new();
    for list in node.child_nodes() {
        match list.kind() {
            SyntaxKind::FIELD_LIST => {
                for f in list.child_nodes().filter(|n| n.kind() == SyntaxKind::FIELD) {
                    let ty = type_child(f).map_or(Ty::ERROR, |n| stored(l, n));
                    let has_default = f
                        .children()
                        .any(|c| matches!(c, Element::Token(t) if t.kind() == SyntaxKind::EQ));
                    out.push(Field {
                        name: member_name(f),
                        ty,
                        vis,
                        change,
                        has_default,
                    });
                }
            }
            SyntaxKind::TUPLE_FIELDS => {
                let tys: Vec<Node> = list
                    .child_nodes()
                    .filter(|n| is_type_node(n.kind()))
                    .collect();
                for (i, n) in tys.into_iter().enumerate() {
                    let ty = stored(l, n);
                    out.push(Field {
                        name: Some(i.to_string().into()),
                        ty,
                        vis,
                        change,
                        has_default: false,
                    });
                }
            }
            _ => {}
        }
    }
    out
}

fn enum_variants(l: &mut Lower, node: Node) -> Vec<Variant> {
    let vis = written_vis(node);
    let Some(list) = node
        .child_nodes()
        .find(|n| n.kind() == SyntaxKind::VARIANT_LIST)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for v in list
        .child_nodes()
        .filter(|n| n.kind() == SyntaxKind::VARIANT)
    {
        let mut fields = Vec::new();
        for f in v
            .child_nodes()
            .filter(|n| n.kind() == SyntaxKind::VARIANT_FIELDS)
            .flat_map(|fs| fs.child_nodes())
            .filter(|n| n.kind() == SyntaxKind::VARIANT_FIELD)
        {
            let named = f
                .children()
                .any(|c| matches!(c, Element::Token(t) if t.kind() == SyntaxKind::COLON));
            let ty = type_child(f).map_or(Ty::ERROR, |n| stored(l, n));
            fields.push(Field {
                name: if named { member_name(f) } else { None },
                ty,
                vis,
                change: vis,
                has_default: false,
            });
        }
        out.push(Variant {
            name: member_name(v).unwrap_or_else(|| "".into()),
            fields,
        });
    }
    out
}

/// The associated constant `node` of a trait or an `impl`.
fn assoc_const(l: &mut Lower, node: Node) -> FnSig {
    let ty = type_child(node).map_or(Ty::ERROR, |n| l.lower(n, Expect::Type));
    let span = match item_name(node) {
        Some(t) => Span::new(l.file, t.range().0, t.range().1),
        None => l.span(node),
    };
    let mut sig = FnSig::of_value(member_name(node).unwrap_or_else(|| "".into()), ty, span);
    sig.vis = written_vis(node);
    sig.has_body = node.child_nodes().any(crate::check::is_expr_node);
    sig.deprecated = crate::uses::deprecation(l.file, node);
    sig
}

fn assoc_type(l: &mut Lower, node: Node) -> AssocType {
    AssocType {
        name: member_name(node).unwrap_or_else(|| "".into()),
        bounds: l.bounds(node),
        ty: type_child(node).map(|n| l.lower(n, Expect::Type)),
    }
}

/// Query: the signature of an item.
#[derive(Debug)]
pub struct ItemSignature;
impl Query for ItemSignature {
    type Key = ItemRef;
    type Value = Rc<Signature>;
    const NAME: &'static str = "item_signature";

    fn execute(db: &Db, item: &ItemRef) -> Self::Value {
        let sig = with_item_node(db, item, |file, node| {
            let mut l = Lower::for_alias(db, file, item.clone());
            if node.kind() == SyntaxKind::TRAIT_DECL {
                l.self_ty = Some(l.pool.intern(TyKind::SelfTy));
            }
            let mut preds = Vec::new();
            let generics = generics(&mut l, node, &mut preds);
            wheres(&mut l, node, &mut preds);
            let kind = match node.kind() {
                SyntaxKind::STRUCT_DECL => SigKind::Struct(struct_fields(&mut l, node)),
                SyntaxKind::ENUM_DECL => SigKind::Enum(enum_variants(&mut l, node)),
                SyntaxKind::FN_DECL => {
                    l.generics.clear();
                    l.equal.truncate(0);
                    preds.clear();
                    SigKind::Fn(fn_sig(&mut l, node))
                }
                SyntaxKind::CONTRACT_DECL => {
                    l.generics.clear();
                    l.equal.truncate(0);
                    preds.clear();
                    SigKind::Fn(contract_sig(&mut l, node))
                }
                SyntaxKind::TYPE_ALIAS => {
                    let ty = type_child(node).map_or(Ty::ERROR, |n| l.lower(n, Expect::Type));
                    if l.alias_cycle {
                        let name = item_name(node);
                        let span = name.map_or(Span::new(file, 0, 0), |t| {
                            let (lo, hi) = t.range();
                            Span::new(file, lo, hi)
                        });
                        l.diagnostics.push(Diagnostic::error(
                            codes::E0216,
                            span,
                            format!("type alias `{}` refers to itself", item.name),
                        ));
                    }
                    SigKind::Alias(ty)
                }
                SyntaxKind::TRAIT_DECL => {
                    let mut supertraits = l.bounds(node);
                    // A task gets the implementations of the code that starts it.
                    if has_word(node, SyntaxKind::CAPABILITY_KW)
                        && let Some((send, _)) = crate::lower::prelude_item(db, "Send")
                    {
                        let send = l.pool.intern(TyKind::Trait(send, Rc::new([])));
                        if !supertraits.contains(&send) {
                            supertraits.push(send);
                        }
                    }
                    let mut assoc = Vec::new();
                    let mut consts = Vec::new();
                    let mut methods = Vec::new();
                    if let Some(list) = node
                        .child_nodes()
                        .find(|n| n.kind() == SyntaxKind::ITEM_LIST)
                    {
                        for m in list.child_nodes() {
                            match m.kind() {
                                SyntaxKind::FN_DECL => methods.push(fn_sig(&mut l, m)),
                                SyntaxKind::CONTRACT_DECL => methods.push(contract_sig(&mut l, m)),
                                SyntaxKind::ASSOC_TYPE => assoc.push(assoc_type(&mut l, m)),
                                SyntaxKind::CONST_DECL => consts.push(assoc_const(&mut l, m)),
                                _ => {}
                            }
                        }
                    }
                    if has_word(node, SyntaxKind::CAPABILITY_KW) {
                        one_type_for_all(&mut l, node);
                    }
                    SigKind::Trait {
                        supertraits,
                        assoc,
                        consts,
                        methods,
                    }
                }
                SyntaxKind::CONST_DECL => {
                    SigKind::Const(type_child(node).map(|n| l.lower(n, Expect::Type)))
                }
                _ => SigKind::Other,
            };
            let generics = if matches!(kind, SigKind::Fn(_)) {
                Vec::new()
            } else {
                generics
            };
            Signature {
                generics,
                wheres: preds,
                kind,
                diagnostics: l.diagnostics,
            }
        });
        Rc::new(sig.unwrap_or(Signature {
            generics: Vec::new(),
            wheres: Vec::new(),
            kind: SigKind::Other,
            diagnostics: Vec::new(),
        }))
    }
}

/// An `impl` block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Impl {
    pub file: FileId,
    pub generics: Vec<Generic>,
    pub wheres: Vec<(Ty, Vec<Ty>)>,
    /// The trait, for `impl Trait for Type`.
    pub trait_: Option<Ty>,
    pub self_ty: Ty,
    /// The capabilities of its `with` clause: a value of the type keeps
    /// their implementations from its creation on.
    pub caps: Vec<ItemRef>,
    /// The `with` clause, or the whole block without one.
    pub caps_span: Span,
    pub assoc: Vec<AssocType>,
    /// The associated constants.
    pub consts: Vec<FnSig>,
    pub methods: Vec<FnSig>,
    /// The `subscript` declarations: projections `x[i, j]`.
    pub subscripts: Vec<FnSig>,
    /// `@system impl`: the author promises what the compiler can't check.
    pub system: bool,
    pub span: Span,
}

stable_hash_fields!(Impl {
    file,
    generics,
    wheres,
    trait_,
    self_ty,
    caps,
    caps_span,
    assoc,
    consts,
    methods,
    subscripts,
    system,
    span
});

/// The `impl` blocks of a module, with the errors found in their types.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Impls {
    pub impls: Vec<Impl>,
    pub diagnostics: Vec<Diagnostic>,
}

stable_hash_fields!(Impls { impls, diagnostics });

/// The signature of a `subscript`: `ret` is the type it yields.
pub(crate) fn subscript_sig(l: &mut Lower, node: Node) -> FnSig {
    let mut sig = fn_sig(l, node);
    sig.name = "subscript".into();
    if sig.params.is_empty() {
        let msg =
            "a `subscript` needs a parameter besides `self`, for what is between the brackets";
        let d = Diagnostic::error(codes::E0212, sig.name_span, msg);
        l.diagnostics
            .push(d.help("use a method when there is nothing to choose"));
    }
    // The yielded type follows `->` directly.
    if let Some(t) = type_child(node) {
        sig.ret = l.lower(t, Expect::Type);
    }
    sig
}

fn lower_impl(db: &Db, file: FileId, node: Node, out: &mut Impls) {
    let mut l = Lower::new(db, file);
    let mut preds = Vec::new();
    let generics = generics(&mut l, node, &mut preds);
    let has_for = node
        .children()
        .any(|c| matches!(c, Element::Token(t) if t.kind() == SyntaxKind::FOR_KW));
    let tys: Vec<Node> = node
        .child_nodes()
        .filter(|n| is_type_node(n.kind()))
        .collect();
    let (trait_, self_ty) = match (has_for, tys.as_slice()) {
        (true, [t, s, ..]) => (Some(l.lower(*t, Expect::Bound)), l.lower(*s, Expect::Type)),
        (false, [s, ..]) => (None, l.lower(*s, Expect::Type)),
        _ => (None, Ty::ERROR),
    };
    l.self_ty = Some(self_ty);
    wheres(&mut l, node, &mut preds);
    let clause = node
        .child_nodes()
        .find(|n| n.kind() == SyntaxKind::WITH_CLAUSE);
    let caps = clause.map_or_else(Vec::new, |n| l.capabilities(n));
    let (lo, hi) = clause.unwrap_or(node).range();
    let caps_span = Span::new(file, lo, hi);
    for (a, ty) in own_types(db, &l, node, trait_, self_ty) {
        l.equal.add(&l.pool, a, ty);
    }
    let mut assoc = Vec::new();
    let mut consts = Vec::new();
    let mut methods = Vec::new();
    let mut subscripts = Vec::new();
    if let Some(list) = node
        .child_nodes()
        .find(|n| n.kind() == SyntaxKind::ITEM_LIST)
    {
        for m in list.child_nodes() {
            match m.kind() {
                SyntaxKind::FN_DECL => methods.push(of_member(fn_sig(&mut l, m), m)),
                SyntaxKind::CONTRACT_DECL => methods.push(of_member(contract_sig(&mut l, m), m)),
                SyntaxKind::SUBSCRIPT_DECL => {
                    subscripts.push(of_member(subscript_sig(&mut l, m), m));
                }
                SyntaxKind::ASSOC_TYPE => assoc.push(assoc_type(&mut l, m)),
                SyntaxKind::CONST_DECL => consts.push(of_member(assoc_const(&mut l, m), m)),
                _ => {}
            }
        }
    }
    if trait_.is_none() {
        let members = methods.iter_mut().chain(&mut consts).chain(&mut subscripts);
        let mut members: Vec<&mut FnSig> = members.collect();
        if let Some(list) = node
            .child_nodes()
            .find(|n| n.kind() == SyntaxKind::ITEM_LIST)
        {
            member_visibility(&mut l, list, self_ty, &mut members);
        }
    } else {
        no_helpers(&mut l, node);
    }
    let (lo, hi) = node.range();
    // Which type it is depends on the `impl` blocks, and so on this one.
    let mut assoc_in = None;
    l.pool.map_assoc(self_ty, &mut |t| {
        assoc_in = assoc_in.or(Some(t));
        t
    });
    let self_ty = match (assoc_in, tys.get(usize::from(has_for))) {
        (Some(assoc), Some(of)) => {
            let (lo, hi) = of.range();
            let msg = format!(
                "the type of an `impl` can't contain the associated type `{}`",
                display(db, assoc)
            );
            let d = Diagnostic::error(codes::E0124, Span::new(file, lo, hi), msg);
            out.diagnostics.push(d.help("write the type itself"));
            Ty::ERROR
        }
        _ => self_ty,
    };
    out.impls.push(Impl {
        file,
        generics,
        wheres: preds,
        trait_,
        self_ty,
        caps,
        caps_span,
        assoc,
        consts,
        methods,
        subscripts,
        system: has_attr(node, "system"),
        span: Span::new(file, lo, hi),
    });
    out.diagnostics.append(&mut l.diagnostics);
}

/// `E1203`: `helper` in an `impl` of a trait, which says who sees its members.
fn no_helpers(l: &mut Lower, node: Node) {
    let lists = node.child_nodes();
    for m in lists
        .filter(|n| n.kind() == SyntaxKind::ITEM_LIST)
        .flat_map(|n| n.child_nodes())
    {
        if written_word(m) == Some("helper") {
            let vis = m.child_nodes().find(|n| n.kind() == SyntaxKind::VISIBILITY);
            let msg = "`helper` in an `impl` of a trait, whose members are as visible as the trait";
            let d = Diagnostic::error(codes::E1203, l.span(vis.unwrap_or(m)), msg);
            l.diagnostics.push(d.help("remove `helper`"));
        }
    }
}

/// What `Self.Out` is in the block `node`, which implements `trait_` for
/// `self_ty`. The type can implement the trait more than once, or another
/// trait that declares `Out` too.
pub(crate) fn own_types(
    db: &Db,
    l: &Lower,
    node: Node,
    trait_: Option<Ty>,
    self_ty: Ty,
) -> Vec<(Ty, Ty)> {
    // Few blocks use it, and the declaration of the trait isn't needed for
    // the others.
    let Some(trait_) = trait_.filter(|_| node.text().contains("Self.")) else {
        return Vec::new();
    };
    let trait_ = crate::bounds::full_trait(db, trait_, self_ty);
    let TyKind::Trait(item, args) = l.pool.kind(trait_) else {
        return Vec::new();
    };
    let sig = db.get::<ItemSignature>(&item);
    let SigKind::Trait { assoc, .. } = &sig.kind else {
        return Vec::new();
    };
    let mut types_of = Lower::in_body(db, l.file);
    types_of.generics.extend(l.generics.iter().cloned());
    types_of.self_ty = Some(self_ty);
    let lists = node
        .child_nodes()
        .filter(|n| n.kind() == SyntaxKind::ITEM_LIST);
    let types = lists.flat_map(|n| n.child_nodes());
    let types = types.filter(|n| n.kind() == SyntaxKind::ASSOC_TYPE);
    let mut written = Vec::new();
    for n in types {
        written.push(assoc_type(&mut types_of, n));
    }
    let mut out = Vec::new();
    for a in assoc {
        let own = written.iter().find(|w| w.name == a.name);
        let ty = match own {
            Some(w) => w.ty,
            None => a.ty.map(|t| {
                let names = sig.generics.iter().map(|g| g.name.clone());
                let map: Vec<_> = names.zip(args.iter().copied()).collect();
                crate::lower::subst_self(&l.pool, crate::lower::subst(&l.pool, t, &map), self_ty)
            }),
        };
        if let Some(ty) = ty {
            let name = a.name.clone();
            out.push((l.pool.intern(TyKind::Assoc(self_ty, name)), ty));
        }
    }
    out
}

/// Query: the `impl` blocks of module `module` of a package.
#[derive(Debug)]
pub struct ModuleImpls;
impl Query for ModuleImpls {
    type Key = (Pkg, u32);
    type Value = Rc<Impls>;
    const NAME: &'static str = "module_impls";

    fn execute(db: &Db, (pkg, module): &(Pkg, u32)) -> Self::Value {
        let tree = db.get::<Modules>(pkg);
        let m = &tree.modules[*module as usize];
        let mut out = Impls::default();
        // The generated blocks come last: the others have the same numbers
        // in every view.
        let written = m.files.iter().chain(&m.test_files);
        for file in resolve::generated::with_generated(db, written) {
            let parsed = db.get::<ParseFile>(&file);
            for node in parsed.parse.root().child_nodes() {
                if node.kind() == SyntaxKind::IMPL_DECL {
                    lower_impl(db, file, node, &mut out);
                }
            }
        }
        Rc::new(out)
    }
}

/// Query: every error of the types written in the declarations of a
/// package, of `@builtin` and of members declared twice, sorted by position.
#[derive(Debug)]
pub struct TypeDiagnostics;
impl Query for TypeDiagnostics {
    type Key = Pkg;
    type Value = Rc<Vec<Diagnostic>>;
    const NAME: &'static str = "type_diagnostics";

    fn execute(db: &Db, pkg: &Pkg) -> Self::Value {
        let tree = db.get::<Modules>(pkg);
        let mut out = Vec::new();
        for (i, m) in tree.modules.iter().enumerate() {
            let module = i as u32;
            for item in &db.get::<ModuleItems>(&(*pkg, module)).items {
                if matches!(
                    item.decl.kind,
                    ItemKind::Struct
                        | ItemKind::Enum
                        | ItemKind::Fn
                        | ItemKind::Contract
                        | ItemKind::TypeAlias
                        | ItemKind::Trait
                        | ItemKind::Const
                ) {
                    let r = ItemRef {
                        pkg: *pkg,
                        module,
                        name: item.decl.name.clone(),
                    };
                    let sig = db.get::<ItemSignature>(&r);
                    // A name declared twice: only the first declaration has
                    // a signature (`E1210` reports the other).
                    if is_first(db, &r, item.decl.name_span) {
                        out.extend(sig.diagnostics.iter().cloned());
                    }
                }
            }
            out.extend(
                db.get::<ModuleImpls>(&(*pkg, module))
                    .diagnostics
                    .iter()
                    .cloned(),
            );
            for file in m.files.iter().chain(&m.test_files) {
                out.extend(
                    db.get::<crate::builtins::BuiltinChecks>(file)
                        .iter()
                        .cloned(),
                );
            }
            let written = m.files.iter().chain(&m.test_files);
            for file in resolve::generated::with_generated(db, written) {
                out.extend(
                    db.get::<crate::members::MemberChecks>(&file)
                        .iter()
                        .cloned(),
                );
            }
        }
        out.sort_by_key(|d| d.primary.as_ref().map(|l| (l.span.file, l.span.lo)));
        out.dedup();
        Rc::new(out)
    }
}

fn is_first(db: &Db, item: &ItemRef, name_span: Span) -> bool {
    let scope = db.get::<ModuleItems>(&(item.pkg, item.module));
    scope
        .find(&item.name)
        .is_some_and(|i| i.decl.name_span == name_span)
}

/// A signature written as a program would write it, for tests and tools.
pub fn render_fn(db: &Db, f: &FnSig) -> String {
    let mut s = format!("fn {}", f.name);
    s.push_str(&render_generics(db, &f.generics));
    s.push('(');
    let mut parts = Vec::new();
    match f.receiver {
        Some(Receiver::Read) => parts.push("self".to_string()),
        Some(Receiver::Mut) => parts.push("mut self".to_string()),
        Some(Receiver::Own) => parts.push("own self".to_string()),
        None => {}
    }
    for p in &f.params {
        let conv = p
            .convention
            .as_deref()
            .map_or(String::new(), |c| format!("{c} "));
        let default = if p.has_default { " = …" } else { "" };
        parts.push(format!("{conv}{}: {}{default}", p.name, display(db, p.ty)));
    }
    s.push_str(&parts.join(", "));
    s.push_str(") -> ");
    s.push_str(&display(db, f.ret));
    if f.fails != Ty::NEVER {
        s.push_str(" fails ");
        s.push_str(&display(db, f.fails));
    }
    s.push_str(&render_wheres(db, &f.wheres));
    if f.builtin {
        s.insert_str(0, "@builtin ");
    }
    s
}

/// `<T: Ord, U>`
pub fn render_generics(db: &Db, generics: &[Generic]) -> String {
    if generics.iter().all(|g| g.param) {
        return String::new();
    }
    let parts: Vec<String> = generics
        .iter()
        .filter(|g| !g.param)
        .map(|g| {
            let mut s = if g.length {
                format!("comptime {}", g.name)
            } else {
                g.name.to_string()
            };
            if !g.bounds.is_empty() {
                let b: Vec<String> = g.bounds.iter().map(|t| display(db, *t)).collect();
                s.push_str(": ");
                s.push_str(&b.join(" + "));
            }
            if let Some(d) = g.default {
                s.push_str(" = ");
                s.push_str(&display(db, d));
            }
            s
        })
        .collect();
    format!("<{}>", parts.join(", "))
}

fn render_wheres(db: &Db, wheres: &[(Ty, Vec<Ty>)]) -> String {
    if wheres.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = wheres
        .iter()
        .map(|(t, b)| {
            let is = matches!(b[..], [b] if matches!(crate::ty::pool(db).kind(b), TyKind::Is(_)));
            let b: Vec<String> = b.iter().map(|t| display(db, *t)).collect();
            let sep = if is { " " } else { ": " };
            format!("{}{sep}{}", display(db, *t), b.join(" + "))
        })
        .collect();
    format!(" where {}", parts.join(", "))
}

/// Every signature of a module, one per line, for tests and tools.
pub fn render_module(db: &Db, pkg: Pkg, module: u32) -> String {
    let mut out = String::new();
    for item in &db.get::<ModuleItems>(&(pkg, module)).items {
        let r = ItemRef {
            pkg,
            module,
            name: item.decl.name.clone(),
        };
        let sig = db.get::<ItemSignature>(&r);
        let g = render_generics(db, &sig.generics);
        let w = render_wheres(db, &sig.wheres);
        let name = &item.decl.name;
        match &sig.kind {
            SigKind::Struct(fields) => {
                let f: Vec<String> = fields
                    .iter()
                    .map(|f| {
                        format!(
                            "{}: {}",
                            f.name.as_deref().unwrap_or("_"),
                            display(db, f.ty)
                        )
                    })
                    .collect();
                if f.is_empty() {
                    out.push_str(&format!("struct {name}{g}{w};\n"));
                } else {
                    out.push_str(&format!("struct {name}{g}{w} {{ {} }}\n", f.join(", ")));
                }
            }
            SigKind::Enum(variants) => {
                let v: Vec<String> = variants
                    .iter()
                    .map(|v| {
                        if v.fields.is_empty() {
                            v.name.to_string()
                        } else {
                            let f: Vec<String> = v
                                .fields
                                .iter()
                                .map(|f| match &f.name {
                                    Some(n) => format!("{n}: {}", display(db, f.ty)),
                                    None => display(db, f.ty),
                                })
                                .collect();
                            format!("{}({})", v.name, f.join(", "))
                        }
                    })
                    .collect();
                out.push_str(&format!("enum {name}{g}{w} {{ {} }}\n", v.join(", ")));
            }
            SigKind::Fn(f) => out.push_str(&format!("{}\n", render_fn(db, f))),
            SigKind::Alias(t) => out.push_str(&format!("type {name}{g} = {}\n", display(db, *t))),
            SigKind::Trait {
                supertraits,
                assoc,
                consts,
                methods,
            } => {
                let sup = if supertraits.is_empty() {
                    String::new()
                } else {
                    let s: Vec<String> = supertraits.iter().map(|t| display(db, *t)).collect();
                    format!(": {}", s.join(" + "))
                };
                out.push_str(&format!("trait {name}{g}{sup}{w}\n"));
                for a in assoc {
                    out.push_str(&format!("    {}\n", render_assoc(db, a)));
                }
                for c in consts {
                    let value = if c.has_body { " = …" } else { "" };
                    let ty = display(db, c.ret);
                    out.push_str(&format!("    val {}: {ty}{value}\n", c.name));
                }
                for m in methods {
                    let body = if m.has_body { " { … }" } else { "" };
                    out.push_str(&format!("    {}{body}\n", render_fn(db, m)));
                }
            }
            SigKind::Const(t) => {
                let t = t.map_or("_".to_string(), |t| display(db, t));
                out.push_str(&format!("val {name}: {t}\n"));
            }
            SigKind::Other => {}
        }
    }
    for imp in &db.get::<ModuleImpls>(&(pkg, module)).impls {
        let g = render_generics(db, &imp.generics);
        let t = imp
            .trait_
            .map_or(String::new(), |t| format!("{} for ", display(db, t)));
        let w = render_wheres(db, &imp.wheres);
        out.push_str(&format!("impl{g} {t}{}{w}\n", display(db, imp.self_ty)));
        for a in &imp.assoc {
            out.push_str(&format!("    {}\n", render_assoc(db, a)));
        }
        for c in &imp.consts {
            out.push_str(&format!("    val {}: {}\n", c.name, display(db, c.ret)));
        }
        for m in &imp.methods {
            out.push_str(&format!("    {}\n", render_fn(db, m)));
        }
    }
    out
}

fn render_assoc(db: &Db, a: &AssocType) -> String {
    let mut s = format!("type {}", a.name);
    if !a.bounds.is_empty() {
        let b: Vec<String> = a.bounds.iter().map(|t| display(db, *t)).collect();
        s.push_str(": ");
        s.push_str(&b.join(" + "));
    }
    if let Some(t) = a.ty {
        s.push_str(" = ");
        s.push_str(&display(db, t));
    }
    s
}
