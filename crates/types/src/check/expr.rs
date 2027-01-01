//! Expressions: literals, names and paths, calls, fields, operators,
//! collections and control flow.

use super::facts::{CallFact, Def, FnUse};
use super::methods::{Lookup, Method};
use super::pat::PatUse;
use super::solve::Answer;
use super::{Checker, Local, LocalKind, LoopKind, visible};
use crate::concrete::Args;
use crate::fnref::{FnRef, ImplKey};
use crate::infer::VarKind;
use crate::lower::{Found, item_in, prelude_module, std_item, subst, written_args};
use crate::shape::{is_counted, is_plain};
use crate::signature::{Field, FnSig, ItemSignature, ModuleImpls, Receiver, SigKind};
use crate::ty::{ConstVal, Convention, ItemRef, Scalar, Ty, TyKind};
use base::diag::{Diagnostic, codes};
use base::source::Span;
use resolve::items::Vis;
use resolve::{ItemKind, ModuleItems, Pkg};
use std::rc::Rc;
use syntax::{Element, Node, SyntaxKind as K};

/// The name that `pat` gives to the whole value, of the names `locals` that
/// it binds.
fn whole_name(pat: Node, locals: &[Local]) -> Option<Rc<str>> {
    match pat.kind() {
        K::OR_PAT => pat.child_nodes().find_map(|p| whole_name(p, locals)),
        K::IDENT_PAT | K::MUT_PAT | K::BIND_PAT => {
            let name = pat.children().find_map(|c| match c {
                Element::Token(t) if t.kind() == K::IDENT => Some(t.text().to_string()),
                _ => None,
            })?;
            let bound = locals.iter().find(|l| *l.name == *name);
            bound.map(|l| l.name.clone())
        }
        _ => None,
    }
}

/// Whether `n` is `&place`.
fn is_lent(n: Node) -> bool {
    n.kind() == K::PREFIX_EXPR && op_token(n).is_some_and(|t| t.kind() == K::AMP)
}

/// Whether a node is an expression.
pub(crate) fn is_expr(kind: K) -> bool {
    matches!(
        kind,
        K::LITERAL
            | K::STRING_EXPR
            | K::NAME_REF
            | K::PATH_EXPR
            | K::VARIANT_EXPR
            | K::PAREN_EXPR
            | K::TUPLE_EXPR
            | K::LIST_EXPR
            | K::MAP_EXPR
            | K::STRUCT_LIT
            | K::CLOSURE
            | K::IF_EXPR
            | K::MATCH_EXPR
            | K::LOOP_EXPR
            | K::FOR_EXPR
            | K::WHILE_EXPR
            | K::SCOPE_EXPR
            | K::SELECT_EXPR
            | K::USING_EXPR
            | K::SYSTEM_EXPR
            | K::QUOTE_EXPR
            | K::MEASURE_EXPR
            | K::COMPTIME_EXPR
            | K::TRY_EXPR
            | K::FAIL_EXPR
            | K::RETURN_EXPR
            | K::BREAK_EXPR
            | K::CONTINUE_EXPR
            | K::SPAWN_EXPR
            | K::YIELD_EXPR
            | K::CATCH_EXPR
            | K::BIN_EXPR
            | K::PREFIX_EXPR
            | K::RANGE_EXPR
            | K::IS_EXPR
            | K::FIELD_EXPR
            | K::OPT_FIELD_EXPR
            | K::CALL_EXPR
            | K::INDEX_EXPR
            | K::GENERIC_EXPR
            | K::BLOCK
    )
}

/// Whether a method of an `impl` block is one of the library.
fn is_of_library(from: &FnFrom) -> bool {
    matches!(&from.func, FnRef::Method { imp, .. } if imp.pkg == resolve::Pkg::Std)
}

/// Whether a call is one of an assertion of the prelude.
fn is_assertion(from: &FnFrom) -> bool {
    matches!(&from.func, FnRef::Item(i) if i.pkg == resolve::Pkg::Std)
}

/// A field of the struct `name`, for messages.
pub(super) fn field_shown(name: &str, f: &Field) -> String {
    match f.name.as_deref() {
        Some(n) if !n.starts_with(|c: char| c.is_ascii_digit()) => {
            format!("field `{n}` of `{name}`")
        }
        _ => format!("the field of `{name}`"),
    }
}

/// How the item `name` becomes visible. `near` says whether it is used in
/// its own package.
fn wider(vis: Vis, name: &str, near: bool) -> String {
    match near && vis == Vis::Module {
        true => format!("add `export(package)` or `export` to `{name}`"),
        false => format!("add `export` to `{name}`"),
    }
}

/// Why something of the module `shown` can't be used from elsewhere.
fn hidden(vis: Vis, shown: &str) -> String {
    match vis {
        Vis::Pkg => "is `export(package)`: visible only inside its package".into(),
        _ => format!("is private to module `{shown}`"),
    }
}

/// `E1202`: what the module `from` can't use of another one, although `span` names it.
pub(crate) fn hidden_item(
    db: &db::Db,
    item: &ItemRef,
    from: Option<(resolve::Pkg, u32)>,
    span: Span,
) -> Option<Diagnostic> {
    let scope = db.get::<ModuleItems>(&(item.pkg, item.module));
    let decl = &scope.find(&item.name)?.decl;
    if visible(db, decl.vis, item.pkg, item.module, from) {
        return None;
    }
    let owner = from.map_or(item.pkg, |f| f.0);
    let shown = resolve::imports::module_name(db, item.pkg, item.module, owner);
    let why = hidden(decl.vis, &shown);
    let msg = format!("{} `{}` {why}", decl.kind.describe(), item.name);
    Some(Diagnostic::error(codes::E1202, span, msg).secondary(decl.name_span, "declared here"))
}

/// A parameter, as a call sees it.
struct Formal {
    /// The number of the parameter, or nothing, when it has no name.
    name: Rc<str>,
    conv: Convention,
    ty: Ty,
    has_default: bool,
}

pub(crate) fn exprs(node: Node) -> Vec<Node> {
    node.child_nodes().filter(|n| is_expr(n.kind())).collect()
}

/// The start of a path or a call: an expression, or `Self`.
fn head(node: Node) -> Option<Node> {
    node.child_nodes()
        .find(|n| is_expr(n.kind()) || n.kind() == K::SELF_TYPE)
}

/// The body of a closure or an arm after `=>`: an expression, or an
/// assignment.
pub(crate) fn body_expr(node: Node) -> Option<Node> {
    node.child_nodes()
        .filter(|n| is_expr(n.kind()) || n.kind() == K::ASSIGN_STMT)
        .last()
}

/// The first significant token of `node` that isn't inside a child node.
/// An expression without the parentheses around it.
pub(crate) fn strip(node: Node) -> Node {
    match exprs(node).first() {
        Some(e) if node.kind() == K::PAREN_EXPR => strip(*e),
        _ => node,
    }
}

pub(crate) fn op_token(node: Node) -> Option<syntax::Token> {
    node.children().find_map(|c| match c {
        Element::Token(t) if !t.kind().is_trivia() => Some(t),
        _ => None,
    })
}

/// Whether this is the literal `none`. `[none; count]` needs no copies.
pub fn is_none(node: Node) -> bool {
    node.kind() == K::LITERAL && op_token(node).is_some_and(|t| t.kind() == K::NONE_KW)
}

/// The prelude type that a literal has when nothing else is expected.
fn natural_type(node: Node) -> Option<&'static str> {
    match node.kind() {
        K::LITERAL => match op_token(node)?.kind() {
            K::INT => Some("Int"),
            K::FLOAT => Some("Float"),
            K::DURATION => Some("Duration"),
            K::CHAR => Some("Char"),
            K::BYTE => Some("UInt8"),
            K::TRUE_KW | K::FALSE_KW => Some("Bool"),
            K::STRING => Some("Str"),
            K::BYTES => Some("Bytes"),
            _ => None,
        },
        K::PREFIX_EXPR if op_token(node)?.kind() == K::MINUS => {
            natural_type(*exprs(node).first()?).filter(|n| matches!(*n, "Int" | "Float"))
        }
        K::STRING_EXPR if super::template::tag(node).is_none() => Some("Str"),
        K::LIST_EXPR => Some("List"),
        K::MAP_EXPR => Some("Map"),
        _ => None,
    }
}

/// The name after `.` or `?.` in a field expression.
fn member(node: Node) -> Option<syntax::Token> {
    let mut after_dot = false;
    for c in node.children() {
        if let Element::Token(t) = c {
            match t.kind() {
                K::DOT | K::QUESTION_DOT => after_dot = true,
                k if after_dot && !k.is_trivia() => return Some(t),
                _ => {}
            }
        }
    }
    None
}

/// Which function a [`Res::Fn`] or a [`Method`] is.
#[derive(Clone, Debug)]
pub(crate) struct FnFrom {
    pub func: FnRef,
    /// The type that implements the trait, for a method of a trait.
    pub self_ty: Option<Ty>,
    /// A method of a capability.
    pub cap: bool,
}

impl FnFrom {
    pub(crate) fn of(func: FnRef) -> FnFrom {
        FnFrom {
            func,
            self_ty: None,
            cap: false,
        }
    }

    pub(crate) fn used(&self, map: &[(Rc<str>, Ty)]) -> FnUse {
        FnUse {
            func: self.func.clone(),
            self_ty: self.self_ty,
            targs: map.iter().map(|m| m.1).collect(),
            cap: self.cap,
        }
    }
}

/// What a name or a path refers to.
#[derive(Clone, Debug)]
pub(crate) enum Res {
    Value(Ty),
    /// A function: its signature, the type arguments chosen for its type
    /// parameters (and those of its `impl`), and the receiver of a method.
    Fn {
        sig: Rc<FnSig>,
        map: Vec<(Rc<str>, Ty)>,
        name: String,
        /// Bounds of the call besides the function's own (see
        /// [`Method::extra`]).
        extra: Vec<(Ty, Ty)>,
        from: FnFrom,
    },
    /// A case of a variant, with its fields' types.
    Variant {
        enum_ty: Ty,
        name: Rc<str>,
        fields: Vec<Field>,
    },
    /// A tuple struct, called to build a value.
    TupleStruct {
        ty: Ty,
        fields: Vec<Field>,
        name: Rc<str>,
    },
    /// A type, as the start of a path: `Shape.Circle`, `List.new`.
    Type(Ty),
    /// The name of a type alias, with the types chosen for its type
    /// parameters. After [`Checker::resolve`], it is the type.
    Alias {
        ty: Ty,
        item: ItemRef,
        args: Vec<Ty>,
    },
    /// A trait, as the start of a path: `Show.show(x)`, `Into<Int>.into(x)`,
    /// with the type arguments that are written.
    Trait(ItemRef, Option<Rc<[Ty]>>),
    Module(Pkg, u32),
    /// Nothing can be said; any error was reported elsewhere.
    Silent,
}

impl Checker<'_> {
    /// The type of an expression. `expected` guides inference; the caller
    /// checks the result against it.
    pub(crate) fn expr(&mut self, node: Node, expected: Option<Ty>) -> Ty {
        if !self.through.is_empty() {
            // It may be checked for the second time.
            let id = node.id();
            self.through.retain(|t| t.0 != id);
        }
        let mut t = match expected.and_then(|e| self.literal_into(node, e)) {
            Some(t) => t,
            None => self.expr_ty(node, expected),
        };
        if !self.projections.is_empty() && self.infer.var_kind(t) == Some(VarKind::Any) {
            self.settle_projections();
            t = self.infer.shallow(t);
        }
        self.note_ty(node, t);
        t
    }

    /// A literal takes the type `expected` when that type implements `From`
    /// for it (`https://github.com/tsootr/reference/blob/main/names-and-bindings.md`, literals).
    fn literal_into(&mut self, node: Node, expected: Ty) -> Option<Ty> {
        let natural = natural_type(node)?;
        let mut want = self.infer.shallow(expected);
        if let Some(of) = self.as_lang(want, "Option") {
            want = self.infer.shallow(of[0]);
        }
        let TyKind::Adt(item, _) = self.kind(want) else {
            return None;
        };
        if item.pkg == Pkg::Std && &*item.name == natural {
            return None;
        }
        if let Some(t) = self.exact_literal(node, natural, want) {
            return Some(t);
        }
        let from = self.literal_source(node, natural, want)?;
        if from == Ty::ERROR {
            self.expr_ty(node, None);
            return Some(Ty::ERROR);
        }
        let found = self.expr_ty(node, Some(from));
        self.coerce(found, from, self.span(node));
        if let Some(f) = &mut self.facts {
            f.literals.push((node.id(), from));
        }
        Some(want)
    }

    /// A number as it is written, for a `Decimal` or a `BigInt` (R2104).
    fn exact_literal(&mut self, node: Node, natural: &str, want: Ty) -> Option<Ty> {
        if !matches!(natural, "Int" | "Float") {
            return None;
        }
        let literal = crate::lower::exact_literal(self.db, &self.kind(want))?;
        let from = Ty::scalar(Scalar::from_name(natural)?);
        let trait_ = self.intern(TyKind::Trait(literal, [from].into()));
        if self.implements(want, trait_) != Answer::Yes {
            return None;
        }
        let number = if node.kind() == K::LITERAL {
            node
        } else {
            *exprs(node).first()?
        };
        if syntax::literal::exact(op_token(number)?.text(), false).is_none() {
            let msg = format!(
                "a literal has at most {} digits",
                syntax::literal::MAX_DIGITS
            );
            return Some(self.err(codes::E0219, self.span(node), msg));
        }
        if let Some(f) = &mut self.facts {
            f.literals.push((node.id(), from));
        }
        Some(want)
    }

    /// The type `A` of the literal `node` for which `want` implements
    /// `From<A>`; the error type, once reported, when there are several.
    fn literal_source(&mut self, node: Node, natural: &str, want: Ty) -> Option<Ty> {
        let args = match natural {
            "List" => 1,
            "Map" => 2,
            _ => 0,
        };
        let any: Vec<Ty> = (0..args).map(|_| self.infer.fresh(VarKind::Any)).collect();
        let from = match Scalar::from_name(natural) {
            Some(s) => Ty::scalar(s),
            None => self.lang_ty(natural, &any),
        };
        let mut answer = self.takes(want, from);
        if answer == Answer::Yes {
            return Some(from);
        }
        // Another type of number.
        let kind = match natural {
            "Int" => Some(VarKind::Int),
            "Float" => Some(VarKind::Float),
            _ => None,
        };
        if let Some(kind) = kind {
            let number = self.infer.fresh(kind);
            answer = self.takes(want, number);
            if answer == Answer::Yes {
                return Some(number);
            }
        }
        if answer == Answer::Maybe {
            let want = self.show(want);
            let msg = format!("{want} implements `From` for several types of this literal");
            let help = format!(
                "store the literal in a `val` with its type, and write `{}.from(…)` with it",
                want.trim_matches('`')
            );
            let d = Diagnostic::error(codes::E0601, self.span(node), msg);
            return Some(self.push(d.help(help)));
        }
        None
    }

    /// Whether `want` implements `From<from>`. A yes binds variables of both.
    pub(crate) fn takes(&mut self, want: Ty, from: Ty) -> Answer {
        let Some(trait_) = self.lang_trait("From", &[from]) else {
            return Answer::No;
        };
        let snap = self.infer.snapshot();
        let answer = self.implements(want, trait_);
        if answer != Answer::Yes {
            self.infer.rollback(snap);
        }
        answer
    }

    /// The format specifier of a value in a string.
    pub(super) fn format_spec(
        &mut self,
        interp: Node,
    ) -> Option<(crate::format::FormatSpec, Span)> {
        crate::format::read(self.lower.file, interp).unwrap_or_else(|d| {
            self.push(*d);
            None
        })
    }

    fn expr_ty(&mut self, node: Node, expected: Option<Ty>) -> Ty {
        match node.kind() {
            K::LITERAL => self.literal(node, expected),
            K::STRING_EXPR => {
                if let Some(tag) = super::template::tag(node) {
                    self.template(node, tag)
                } else {
                    for i in node.child_nodes().filter(|n| n.kind() == K::INTERP) {
                        let debug = crate::format::is_debug(crate::format::written(i));
                        let spec = self.format_spec(i);
                        for e in exprs(i) {
                            let t = self.expr(e, None);
                            if let Some((spec, at)) = &spec {
                                self.specs.push((t, spec.clone(), *at));
                            }
                            let span = self.span(e);
                            self.interpolated(t, debug, span);
                        }
                    }
                    self.lang_ty("Str", &[])
                }
            }
            K::NAME_REF | K::FIELD_EXPR | K::GENERIC_EXPR | K::PATH_EXPR => {
                let res = self.resolve(node, expected);
                self.name_value(res, node, expected)
            }
            K::OPT_FIELD_EXPR => self.opt_field(node, None),
            K::VARIANT_EXPR => self.variant_expr(node, expected),
            K::COMPTIME_EXPR => self.comptime_expr(node, expected),
            K::PAREN_EXPR => match exprs(node).first() {
                Some(e) => self.expr(*e, expected),
                None => Ty::UNIT,
            },
            K::TUPLE_EXPR => {
                let items = exprs(node);
                let hint: Option<Rc<[Ty]>> = expected.and_then(|e| match self.kind(e) {
                    TyKind::Tuple(t) if t.len() == items.len() => Some(t),
                    _ => None,
                });
                let tys: Rc<[Ty]> = items
                    .iter()
                    .enumerate()
                    .map(|(i, e)| match &hint {
                        Some(h) => self.check(*e, h[i]),
                        None => self.expr(*e, None),
                    })
                    .collect();
                self.intern(TyKind::Tuple(tys))
            }
            K::LIST_EXPR => self.list(node, expected),
            K::MAP_EXPR => self.map_lit(node, expected),
            K::STRUCT_LIT => self.struct_lit(node, expected),
            K::BLOCK => self.block(node, expected),
            K::SYSTEM_EXPR => match node.child_nodes().next() {
                Some(b) => self.expr(b, expected),
                None => Ty::ERROR,
            },
            K::QUOTE_EXPR => self.quote(node),
            K::IF_EXPR => self.if_expr(node, expected),
            K::MATCH_EXPR => self.match_expr(node, expected),
            K::LOOP_EXPR | K::FOR_EXPR | K::WHILE_EXPR => self.loop_expr(node),
            K::BREAK_EXPR | K::CONTINUE_EXPR => self.break_expr(node),
            K::RETURN_EXPR => {
                let ret = self.ret;
                let leaves = self.loops.iter().find_map(|l| match l.kind {
                    LoopKind::Value(what) => Some(what),
                    LoopKind::Defer => Some("a `defer`"),
                    _ => None,
                });
                if let Some(what) = leaves {
                    for e in exprs(node) {
                        self.expr(e, None);
                    }
                    let msg = format!("`return` can't leave {what}");
                    self.err(codes::E0207, self.span(node), msg);
                    return Ty::NEVER;
                }
                match exprs(node).first() {
                    Some(e) => {
                        self.check(*e, ret);
                    }
                    None => {
                        self.coerce(Ty::UNIT, ret, self.span(node));
                    }
                }
                Ty::NEVER
            }
            K::FAIL_EXPR => self.fail_expr(node),
            K::TRY_EXPR if exprs(node).first().is_some_and(|e| e.kind() == K::IS_EXPR) => {
                self.lone_cond(node);
                Ty::scalar(Scalar::Bool)
            }
            K::TRY_EXPR => self.try_expr(node, expected),
            K::CATCH_EXPR => self.catch_expr(node, expected),
            K::BIN_EXPR => self.binary(node, expected),
            K::PREFIX_EXPR => self.prefix(node, expected),
            K::RANGE_EXPR => self.range(node),
            K::IS_EXPR => {
                self.lone_cond(node);
                Ty::scalar(Scalar::Bool)
            }
            K::CALL_EXPR => self.call(node, expected),
            K::INDEX_EXPR => self.index(node),
            K::CLOSURE => self.closure(node, expected),
            // The body of a closure or of an arm: see `body_expr`.
            K::ASSIGN_STMT => {
                self.assign(node);
                Ty::UNIT
            }
            K::USING_EXPR => self.using_expr(node, expected),
            K::YIELD_EXPR => self.yield_expr(node),
            K::SCOPE_EXPR => self.scope_expr(node, expected),
            K::SPAWN_EXPR => self.spawn_expr(node),
            K::SELECT_EXPR => self.select_expr(node, expected),
            // Compile-time code later.
            _ => Ty::ERROR,
        }
    }

    fn literal(&mut self, node: Node, expected: Option<Ty>) -> Ty {
        let Some(t) = op_token(node) else {
            return Ty::ERROR;
        };
        match t.kind() {
            K::INT => {
                let ty = self.infer.fresh(VarKind::Int);
                self.note_number(t, self.span(node), ty);
                ty
            }
            K::FLOAT => {
                let ty = self.infer.fresh(VarKind::Float);
                self.note_fraction(t, self.span(node), ty);
                ty
            }
            K::DURATION => {
                let ty = Ty::scalar(Scalar::Duration);
                self.note_fraction(t, self.span(node), ty);
                ty
            }
            K::CHAR => Ty::scalar(Scalar::Char),
            K::BYTE => Ty::scalar(Scalar::UInt8),
            K::TRUE_KW | K::FALSE_KW => Ty::scalar(Scalar::Bool),
            K::NONE_KW => {
                if let Some(e) = expected
                    && self.as_lang(e, "Option").is_some()
                {
                    return e;
                }
                let v = self.infer.fresh(VarKind::Any);
                self.lang_ty("Option", &[v])
            }
            K::STRING => self.lang_ty("Str", &[]),
            K::BYTES => self.lang_ty("Bytes", &[]),
            _ => Ty::ERROR,
        }
    }

    // ----- names and paths -----

    fn fresh_map(&mut self, names: impl Iterator<Item = Rc<str>>) -> Vec<(Rc<str>, Ty)> {
        names.map(|n| (n, self.infer.fresh(VarKind::Any))).collect()
    }

    /// The type of `item` with a fresh variable for each type parameter.
    pub(super) fn item_ty(&mut self, item: &ItemRef) -> Ty {
        if item.pkg == Pkg::Std {
            if let Some(s) = Scalar::from_name(&item.name) {
                return Ty::scalar(s);
            }
            if &*item.name == "Never" {
                return Ty::NEVER;
            }
        }
        let params = self.db.get::<crate::lower::ItemGenerics>(item);
        let args: Rc<[Ty]> = params
            .iter()
            .map(|_| self.infer.fresh(VarKind::Any))
            .collect();
        self.intern(TyKind::Adt(item.clone(), args))
    }

    /// The substitution of an item's type parameters by the arguments of
    /// `ty`.
    fn args_map(&self, item: &ItemRef, ty: Ty) -> Vec<(Rc<str>, Ty)> {
        let params = self.db.get::<crate::lower::ItemGenerics>(item);
        match self.kind(ty) {
            TyKind::Adt(_, args) => params
                .iter()
                .map(|(n, _)| n.clone())
                .zip(args.iter().copied())
                .collect(),
            _ => Vec::new(),
        }
    }

    /// What an item refers to as a value or the start of a path.
    fn item_res(&mut self, item: ItemRef, kind: ItemKind, span: Span) -> Res {
        match kind {
            ItemKind::Fn | ItemKind::Contract => {
                let sig = self.db.get::<ItemSignature>(&item);
                match &sig.kind {
                    SigKind::Fn(f) => {
                        let map = self.fresh_map(f.generics.iter().map(|g| g.name.clone()));
                        Res::Fn {
                            sig: Rc::new(f.clone()),
                            map,
                            name: item.name.to_string(),
                            extra: Vec::new(),
                            from: FnFrom::of(FnRef::Item(item)),
                        }
                    }
                    _ => Res::Silent,
                }
            }
            ItemKind::Const => {
                let t = crate::later::const_ty(self.db, &item);
                let from = FnFrom::of(FnRef::Const(item));
                self.noted = Some(Def::Const(from.used(&[])));
                Res::Value(t)
            }
            ItemKind::Struct => {
                let ty = self.item_ty(&item);
                let sig = self.db.get::<ItemSignature>(&item);
                match &sig.kind {
                    SigKind::Struct(fields)
                        if !fields.is_empty() && fields[0].name.as_deref() == Some("0") =>
                    {
                        let map = self.args_map(&item, ty);
                        let fields = self.subst_fields(&item, fields, &map);
                        Res::TupleStruct {
                            ty,
                            fields,
                            name: item.name.clone(),
                        }
                    }
                    _ => Res::Type(ty),
                }
            }
            ItemKind::Enum => Res::Type(self.item_ty(&item)),
            ItemKind::TypeAlias => match self.db.get::<ItemSignature>(&item).kind {
                SigKind::Alias(t) => {
                    let params = self.db.get::<crate::lower::ItemGenerics>(&item);
                    let map = self.fresh_map(params.iter().map(|(n, _)| n.clone()));
                    Res::Alias {
                        ty: self.settled(t, &map),
                        item,
                        args: map.into_iter().map(|(_, t)| t).collect(),
                    }
                }
                _ => Res::Silent,
            },
            ItemKind::Trait => Res::Trait(item, None),
            ItemKind::Derive => {
                let name = &item.name;
                let msg = format!("`{name}` is a derive, not a value");
                let d = Diagnostic::error(codes::E0124, span, msg);
                self.push(d.help(format!("write `@derive({name})` before a type")));
                Res::Silent
            }
        }
    }

    /// The type of a part of a declaration, with its type arguments, and
    /// with the types that its associated types are known to be.
    pub(crate) fn settled(&mut self, ty: Ty, map: &[(Rc<str>, Ty)]) -> Ty {
        let ty = crate::later::settle(self.db, subst(&self.infer.pool, ty, map));
        self.normalize(ty)
    }

    /// The fields of `item`, or of a case of it, for its arguments `map`.
    pub(super) fn subst_fields(
        &mut self,
        item: &ItemRef,
        fields: &[Field],
        map: &[(Rc<str>, Ty)],
    ) -> Vec<Field> {
        let mut args = None;
        if fields.iter().any(|f| self.has_assoc(f.ty)) {
            let known = map.iter().map(|(n, t)| (n.clone(), self.infer.resolve(*t)));
            args = Some(Args::of_item(self.db, item, known.collect()));
        }
        let put = |f: &Field| Field {
            ty: match &args {
                Some(a) => {
                    let ty = a.put(self.db, f.ty);
                    self.settled(ty, &[])
                }
                None => self.settled(f.ty, map),
            },
            ..f.clone()
        };
        fields.iter().map(put).collect()
    }

    /// What a name, a path or a generic path refers to.
    pub(crate) fn resolve(&mut self, node: Node, expected: Option<Ty>) -> Res {
        match self.resolve_noted(node, expected) {
            Res::Alias { ty, .. } => Res::Type(ty),
            res => res,
        }
    }

    fn resolve_noted(&mut self, node: Node, expected: Option<Ty>) -> Res {
        self.noted = None;
        let res = self.resolve_node(node, expected);
        let noted = self.noted.take();
        // With type arguments, the name inside has been looked at.
        if let Res::Fn { sig, .. } = &res
            && node.kind() != K::GENERIC_EXPR
        {
            self.system_use(node, self.span(node), sig);
            self.offset_value(node, &res);
        }
        if matches!(noted, Some(Def::Const(_))) {
            self.constants.push(node.id());
        }
        if self.facts.is_some() {
            if let Some(def) = noted.or_else(|| self.def_of(&res)) {
                self.note_def(node, def);
            }
            if let Res::Value(t) = res {
                self.note_ty(node, t);
            }
        }
        res
    }

    /// Whether this is `offset_of` of `std/sys`, whose argument is the name of
    /// a field.
    fn is_offset(&self, from: &FnFrom) -> bool {
        matches!(&from.func, FnRef::Item(i)
            if &*i.name == "offset_of" && crate::system::is_sys(self.db, i.pkg, i.module))
    }

    /// `E0410`: `offset_of` as a value, which nothing could give a field.
    fn offset_value(&mut self, node: Node, res: &Res) {
        if !matches!(res, Res::Fn { from, .. } if self.is_offset(from)) {
            return;
        }
        let around = node.around();
        let mut outer = around.iter().rev().filter(|n| n.kind() != K::GENERIC_EXPR);
        let called = outer.next().is_some_and(|n| {
            let first = n.child_nodes().next();
            n.kind() == K::CALL_EXPR && first.is_some_and(|f| f.range().0 == node.range().0)
        });
        if !called {
            let msg = "`offset_of` isn't a value: it is called with the name of a field";
            self.err(codes::E0410, self.span(node), msg);
        }
    }

    /// `E1908`: `sys.interrupt_entry` without the name of a function that an
    /// interrupt can enter.
    fn check_entry(&mut self, from: &FnFrom, args: Option<Node>, span: Span) {
        if !crate::interrupts::is_entry(self.db, &from.func) {
            return;
        }
        let Some((_, given)) = self.arg_nodes(args).first().copied() else {
            return;
        };
        let named = matches!(given.kind(), K::NAME_REF | K::FIELD_EXPR);
        let errors = self.diags.len();
        let fits = named
            && match self.resolve(given, None) {
                Res::Fn { from, .. } => crate::interrupts::has_mark(self.db, &from.func),
                Res::Silent => true,
                _ => false,
            };
        // They were found with the argument already.
        self.diags.truncate(errors);
        if !fits {
            let at = if given.text().is_empty() {
                span
            } else {
                self.span(given)
            };
            let msg = "`interrupt_entry` takes the name of a function with `@interrupt`";
            self.err(codes::E1908, at, msg);
        }
    }

    /// The type and the field of `sys.offset_of<T>("field")`.
    fn check_offset(
        &mut self,
        from: &FnFrom,
        map: &[(Rc<str>, Ty)],
        args: Option<Node>,
        span: Span,
    ) {
        if !self.is_offset(from) {
            return;
        }
        let ty = map.last().map_or(Ty::ERROR, |m| self.infer.resolve(m.1));
        let Some(args) = args.filter(|_| !self.unknown(ty)) else {
            return;
        };
        let given = args.child_nodes().next();
        let at = given.map_or(span, |a| self.span(a));
        let wrong = match crate::lower::only_text(args) {
            Some(name) => crate::layout::no_field(self.db, ty, &name, at),
            None => given.map(|_| {
                let msg = "the name of the field has to be written here as a text, without `{…}`";
                Diagnostic::error(codes::E0410, at, msg)
            }),
        };
        let wrong = wrong.or_else(|| {
            let why = crate::layout::fixed(self.db, ty).err()?;
            crate::layout::no_constant(self.db, ty, why, at)
        });
        if let Some(d) = wrong {
            self.push(d);
        }
    }

    /// `E1901`: a field of a struct whose fields share their place is read
    /// outside a `@system` block. `base` is the struct, before the `.`.
    fn overlay_read(&mut self, base: Node, ty: Ty, name: &str, field: Ty, span: Span) {
        if !crate::layout::is_overlay(self.db, ty)
            || crate::system::in_block(base)
            || self.is_written(base, field)
        {
            return;
        }
        self.unsafe_field(ty, name, span);
    }

    pub(super) fn unsafe_field(&mut self, ty: Ty, name: &str, span: Span) {
        let shown = self.show(ty);
        let msg = format!("only a `@system` block can read the field `{name}` of {shown}");
        let help = "the fields share their place, so its bytes may come from another field: write \
                    `@system { … }`, below a comment that begins with `Safety:` and says why they \
                    are right";
        self.push(Diagnostic::error(codes::E1901, span, msg).help(help));
    }

    /// Whether the field after `base`, of type `ty`, is only the target of a
    /// `=`: itself, or a field or an element somewhere in it.
    fn is_written(&self, base: Node, mut ty: Ty) -> bool {
        let around = base.around();
        let mut outer = around.iter().rev();
        let Some(mut inner) = outer.next().copied() else {
            return false;
        };
        for n in outer {
            let first = n.child_nodes().next().is_some_and(|f| f.id() == inner.id());
            match (n.kind(), self.kind(ty)) {
                (K::FIELD_EXPR, _) if first => {
                    let all = crate::shape::fields(self.db, ty).unwrap_or_default();
                    let name = member(*n);
                    let Some(f) = all.iter().find(|f| name.is_some_and(|t| *f.0 == *t.text()))
                    else {
                        return false;
                    };
                    ty = f.1;
                }
                (K::INDEX_EXPR, TyKind::Array(item, _)) if first => ty = item,
                (K::ASSIGN_STMT, _) => {
                    return first && op_token(*n).is_some_and(|t| t.kind() == K::EQ);
                }
                _ => return false,
            }
            inner = *n;
        }
        false
    }

    /// `E1901`: the `@system` function `name` is used outside a `@system`
    /// block.
    fn system_use(&mut self, node: Node, at: Span, sig: &FnSig) {
        if !sig.system || crate::system::in_block(node) {
            return;
        }
        let name = &sig.name;
        let msg = format!("`{name}` is `@system`: only a `@system` block can use it");
        let help = "write `@system { … }` around the call, below a comment that begins with \
                    `Safety:` and says why it is right";
        self.push(Diagnostic::error(codes::E1901, at, msg).help(help));
    }

    /// What a function, a case or a struct is, for lowering.
    fn def_of(&self, res: &Res) -> Option<Def> {
        Some(match res {
            Res::Fn { map, from, .. } => Def::Fn(from.used(map)),
            Res::Variant { enum_ty, name, .. } => {
                Def::Variant(self.variant_index(*enum_ty, name)?.0 as u32)
            }
            Res::TupleStruct { .. } | Res::Type(_) | Res::Alias { .. } => Def::Struct,
            _ => return None,
        })
    }

    fn resolve_node(&mut self, node: Node, expected: Option<Ty>) -> Res {
        if let Some(ty) = self.lower.inserted(node) {
            return self.named_type(ty);
        }
        match node.kind() {
            K::NAME_REF => self.resolve_name(node, expected),
            K::GENERIC_EXPR => {
                let inner = exprs(node).first().copied();
                let args = self.explicit_args(node);
                let Some(inner) = inner else {
                    return Res::Silent;
                };
                let res = self.resolve_noted(inner, None);
                self.apply_type_args(res, &args, self.span(inner))
            }
            K::FIELD_EXPR => self.resolve_field(node, expected),
            K::SELF_TYPE => match self.lower.self_ty {
                Some(ty) => self.named_type(ty),
                None => {
                    self.lower.self_type(node);
                    Res::Silent
                }
            },
            // `f(1)` in `f(1)()`: what is expected is the type of the whole
            // call, not that of the function.
            _ => Res::Value(self.expr(node, None)),
        }
    }

    /// A type that isn't named by an item: `Self`, or one that a derive
    /// inserted.
    fn named_type(&mut self, ty: Ty) -> Res {
        match self.struct_fields(ty) {
            // `Self(…)` builds a tuple struct.
            Some((item, fields))
                if fields
                    .first()
                    .is_some_and(|f| f.name.as_deref() == Some("0")) =>
            {
                let name = item.name.clone();
                Res::TupleStruct { ty, fields, name }
            }
            _ => Res::Type(ty),
        }
    }

    /// `quote { … }`: each value inserted is an expression.
    fn quote(&mut self, node: Node) -> Ty {
        if !self.compiling {
            let msg = "`quote` runs only during compilation";
            let d = Diagnostic::error(codes::E1307, self.span(node), msg);
            self.push(d.help("use it in a derive or in a `comptime fn`"));
        }
        for i in node.child_nodes().filter(|n| n.kind() == K::QUOTE_INSERT) {
            if let Some(e) = exprs(i).first() {
                self.expr(*e, None);
            }
        }
        self.lang_ty("Code", &[])
    }

    /// `x.attr("name")` and `x.has_attr("name")` in a derive: the `attrs`
    /// clause says what the name means. `ty` is the type that the call has
    /// without it.
    fn attr_call(&mut self, name: &str, args: Option<Node>, span: Span, ty: Ty) -> Ty {
        let arg = args.and_then(|a| {
            let first = a.child_nodes().find(|n| n.kind() == K::ARG)?;
            let value = exprs(first).first().copied()?;
            let plain = matches!(value.kind(), K::LITERAL | K::STRING_EXPR)
                && !value.child_nodes().any(|n| n.kind() == K::INTERP);
            let text = value.text().trim();
            let text = text.strip_prefix('"')?.strip_suffix('"')?;
            plain.then(|| (value, text.to_string()))
        });
        let Some((value, wanted)) = arg else {
            let msg = "the name of an attribute is a string literal here";
            return self.err(codes::E1301, span, msg);
        };
        let Some(declared) = self.derive.clone() else {
            let msg = format!("`{name}` can be called only in the body of a derive");
            let d = Diagnostic::error(codes::E1301, span, msg)
                .help("the `attrs` clause of the derive says which attributes there are");
            return self.push(d);
        };
        match declared.iter().find(|d| *d.name == *wanted) {
            Some(d) if name == "attr" => {
                self.infer.unify(ty, d.ty);
                d.ty
            }
            Some(_) => ty,
            None => {
                let msg = format!("the derive declares no attribute `{wanted}`");
                let d = Diagnostic::error(codes::E1301, self.span(value), msg);
                let names = declared.iter().map(|d| &*d.name);
                let d = match resolve::manifest::closest(&wanted, names) {
                    Some(s) => d.help(format!("did you mean `{s}`?")),
                    None => d.help("add it to the `attrs` clause"),
                };
                self.push(d)
            }
        }
    }

    /// Gives the explicit type arguments `f<A, B>` to a function or a type.
    fn apply_type_args(&mut self, res: Res, args: &[(Ty, Node)], span: Span) -> Res {
        match res {
            Res::Fn {
                sig,
                map,
                name,
                extra,
                from,
            } => {
                // The function's own type parameters come last in `map`,
                // after those of its `impl`.
                let start = map.len() - sig.generics.len();
                let n = sig.generics.iter().filter(|g| !g.param).count();
                if args.len() != n {
                    self.err(
                        codes::E0201,
                        span,
                        format!(
                            "`{name}` takes {n} type argument{}, found {}",
                            if n == 1 { "" } else { "s" },
                            args.len()
                        ),
                    );
                } else {
                    for (i, a) in args.iter().enumerate() {
                        let g = &sig.generics[i];
                        self.give_arg(&name, &g.name, g.length, map[start + i].1, *a);
                    }
                }
                Res::Fn {
                    sig,
                    map,
                    name,
                    extra,
                    from,
                }
            }
            Res::Type(ty) | Res::TupleStruct { ty, .. } => {
                if let TyKind::Scalar(s) = self.kind(ty) {
                    let msg = format!("`{}` takes no type arguments", s.name());
                    self.err(codes::E0201, span, msg);
                }
                if let TyKind::Adt(item, vars) = self.kind(ty) {
                    let (n, found) = (vars.len(), args.len());
                    if n != found {
                        let s = if n == 1 { "" } else { "s" };
                        let msg =
                            format!("`{}` takes {n} type argument{s}, found {found}", item.name);
                        self.err(codes::E0201, span, msg);
                    }
                    let params = self.db.get::<crate::lower::ItemGenerics>(&item);
                    let lengths = self.db.get::<crate::lower::ItemLengths>(&item);
                    let params = params.iter().zip(&*lengths);
                    for (((param, _), length), (v, a)) in params.zip(vars.iter().zip(args)) {
                        self.give_arg(&item.name, param, *length, *v, *a);
                    }
                }
                res
            }
            Res::Alias {
                ty,
                item,
                args: vars,
            } => {
                let (n, found) = (vars.len(), args.len());
                if n != found {
                    let s = if n == 1 { "" } else { "s" };
                    let msg = format!("`{}` takes {n} type argument{s}, found {found}", item.name);
                    self.err(codes::E0201, span, msg);
                }
                let params = self.db.get::<crate::lower::ItemGenerics>(&item);
                let lengths = self.db.get::<crate::lower::ItemLengths>(&item);
                let params = params.iter().zip(&*lengths);
                for (((param, _), length), (v, a)) in params.zip(vars.iter().zip(args)) {
                    self.give_arg(&item.name, param, *length, *v, *a);
                }
                Res::Type(ty)
            }
            Res::Trait(item, _) => {
                let params = self.db.get::<crate::lower::ItemGenerics>(&item);
                let lengths = self.db.get::<crate::lower::ItemLengths>(&item);
                let least = params.iter().filter(|(_, default)| !default).count();
                let (most, found) = (params.len(), args.len());
                if !(least..=most).contains(&found) {
                    let n = match least == most {
                        true => format!("{most}"),
                        false => format!("{least} to {most}"),
                    };
                    let s = if most == 1 { "" } else { "s" };
                    let msg = format!("`{}` takes {n} type argument{s}, found {found}", item.name);
                    self.err(codes::E0201, span, msg);
                    return Res::Silent;
                }
                let errors = self.diags.len();
                let mut given = Vec::new();
                for (((param, _), length), arg) in params.iter().zip(&*lengths).zip(args) {
                    let var = self.infer.fresh(VarKind::Any);
                    self.give_arg(&item.name, param, *length, var, *arg);
                    given.push(var);
                }
                if self.diags.len() > errors || args.iter().any(|a| a.0 == Ty::ERROR) {
                    return Res::Silent;
                }
                Res::Trait(item, Some(given.into()))
            }
            Res::Value(_) => {
                self.err(codes::E0201, span, "a value takes no type arguments");
                Res::Silent
            }
            Res::Variant { enum_ty, name, .. } => {
                let of = match self.kind(enum_ty) {
                    TyKind::Adt(item, _) => item.name.to_string(),
                    _ => self.show(enum_ty),
                };
                let msg = format!("the case `{name}` takes no type arguments");
                let d = Diagnostic::error(codes::E0201, span, msg);
                self.push(d.help(format!("write them behind the variant: `{of}<…>.{name}`")));
                Res::Silent
            }
            other @ (Res::Module(..) | Res::Silent) => other,
        }
    }

    /// Whether the variable `name` is outside of the `comptime` expression
    /// being checked.
    fn is_running(&self, name: &str) -> bool {
        let scopes = self.scopes[self.running..].iter();
        self.running > 0 && !scopes.flatten().any(|l| &*l.name == name)
    }

    /// `E0410` for a variable of the program in a `comptime` expression.
    pub(crate) fn only_running(&mut self, l: &Local, span: Span) -> bool {
        let running = l.kind != LocalKind::Comptime && self.is_running(&l.name);
        if running {
            let msg = format!("`{}` is not known at compile time", l.name);
            let d = Diagnostic::error(codes::E0410, span, msg);
            self.push(d.secondary(l.span, "it gets its value while the program runs"));
        }
        running
    }

    /// `comptime e`: `e` is a body of its own, which runs during compilation.
    fn comptime_expr(&mut self, node: Node, expected: Option<Ty>) -> Ty {
        let Some(e) = exprs(node).first().copied() else {
            return Ty::ERROR;
        };
        let running = std::mem::replace(&mut self.running, self.scopes.len());
        let any = self.any_error();
        let sink = std::mem::replace(&mut self.sink, any);
        let loops = std::mem::take(&mut self.loops);
        self.no_return("a `comptime` expression");
        let caps = std::mem::take(&mut self.caps);
        let owner = std::mem::replace(&mut self.cap_owner, super::caps::CapOwner::Comptime);
        let compiling = std::mem::replace(&mut self.compiling, true);
        // The scopes around it have no tasks yet.
        let own_tasks = std::mem::replace(&mut self.own_tasks, self.tasks.len());
        let name = std::mem::replace(&mut self.fn_name, "the `comptime` expression".into());
        let mark = self.raised.len();
        self.scopes.push(Vec::new());
        self.embed = resolve::embed::after_comptime(node).map(|n| n.id());
        let ty = self.expr(e, expected);
        self.unhandled(mark);
        self.pop_scope();
        self.fn_name = name;
        self.caps = caps;
        self.cap_owner = owner;
        self.compiling = compiling;
        self.own_tasks = own_tasks;
        self.loops = loops;
        self.sink = sink;
        self.running = running;
        ty
    }

    /// The value of the constant expression `node` as a type argument, for a
    /// parameter of type `ty`. `None` when it can't be one.
    fn const_arg(&mut self, node: Node, ty: Ty) -> Option<Ty> {
        let v = self.lower.const_value(node, ty)?;
        Some(self.normalize(v))
    }

    fn resolve_name(&mut self, node: Node, expected: Option<Ty>) -> Res {
        let name = node.text().trim().to_string();
        let span = self.span(node);
        if let Some(l) = self.lookup_local(&name).cloned() {
            if let Some(sig) = l.sig {
                let map = self.fresh_map(sig.generics.iter().map(|g| g.name.clone()));
                return Res::Fn {
                    sig,
                    map,
                    name: name.clone(),
                    extra: Vec::new(),
                    from: FnFrom::of(FnRef::At {
                        file: self.lower.file,
                        node: l.at,
                    }),
                };
            }
            if self.only_running(&l, span) {
                return Res::Value(Ty::ERROR);
            }
            return Res::Value(l.ty);
        }
        if name == "self" {
            let d = Diagnostic::error(codes::E0124, span, "there is no `self` here")
                .help("only a method with a `self` parameter has one");
            self.push(d);
            return Res::Silent;
        }
        let found = self.lower.find(&name).or_else(|| self.assertion(&name));
        if found.is_none()
            && let Some(r) = self.option_variant(&name, expected)
        {
            return r;
        }
        match found {
            Some(Found::Item(item, kind)) => self.item_res(item, kind, span),
            Some(Found::Module(Some((pkg, m)))) => Res::Module(pkg, m),
            Some(Found::SelfTy) => match self.lower.self_ty {
                Some(t) => Res::Type(t),
                None => {
                    self.lower.self_type(node);
                    Res::Silent
                }
            },
            Some(Found::Param) => {
                // A length is an `Int`; a type isn't a value.
                let p = self.intern(TyKind::Param(name.as_str().into()));
                let mut of = self.bounds.iter().filter(|(t, _)| *t == p);
                match of.find(|(_, b)| !matches!(self.kind(*b), TyKind::Trait(..))) {
                    Some((_, ty)) => Res::Value(*ty),
                    None => Res::Type(p),
                }
            }
            Some(Found::Module(None) | Found::Silent) => {
                self.lower.missing_module(&name, span);
                Res::Silent
            }
            None => {
                if let Some(at) = self.gone_local(&name) {
                    let d = Diagnostic::error(
                        codes::E0121,
                        span,
                        format!("`{name}` is not in scope here"),
                    )
                    .secondary(at, "declared in a block that has ended");
                    self.push(d);
                    return Res::Silent;
                }
                if let Some(at) = self.coming_local(&name) {
                    let msg = format!("`{name}` is not in scope here");
                    let d = Diagnostic::error(codes::E0121, span, msg)
                        .secondary(at, "it exists from the end of its declaration");
                    self.push(d);
                    return Res::Silent;
                }
                let names = self.value_names();
                let mut d =
                    Diagnostic::error(codes::E0124, span, format!("no value `{name}` in scope"));
                if let Some(at) = self.outside(&name) {
                    d = d
                        .secondary(
                            at,
                            "this variable isn't visible in a function declared inside",
                        )
                        .help("pass it as an argument, or use a closure: `val f = fn(…) => …;`");
                } else if name == "_" {
                    d = Diagnostic::error(codes::E0124, span, "`_` isn't a variable")
                        .help("`_` discards a value: give it a name to use it");
                } else if name == "not" {
                    d = Diagnostic::error(codes::E0001, span, "Tsootr has no operator `not`")
                        .help("write `!a`");
                } else if super::assert::NAMES.contains(&&*name) {
                    d = d.help("assertions are only for tests: use `assert(…)` in other code");
                } else if self.in_old {
                    d = d.help(
                        "`old(…)` is computed when the function is entered: it can use \
                         the parameters only",
                    );
                } else if self.contract_ctx.is_some() && matches!(&*name, "result" | "old") {
                    d = d.help(format!("`{name}` is only available in `ensures` clauses"));
                } else if let Some(s) =
                    resolve::manifest::closest(&name, names.iter().map(|n| &**n))
                {
                    d = d.help(format!("did you mean `{s}`?"));
                }
                self.push(d);
                Res::Silent
            }
        }
    }

    /// `some`, `ok` and `err` used as functions.
    fn option_variant(&mut self, name: &str, expected: Option<Ty>) -> Option<Res> {
        let enum_name = match name {
            "some" => "Option",
            "ok" | "err" => "Result",
            _ => return None,
        };
        let item = self.lang(enum_name)?;
        let ty = match expected {
            Some(e) if self.as_lang(e, enum_name).is_some() => e,
            _ => self.item_ty(&item),
        };
        self.variant_of(ty, name)
    }

    /// The case `name` of the variant `ty`, with its fields' types.
    fn variant_of(&mut self, ty: Ty, name: &str) -> Option<Res> {
        let TyKind::Adt(item, _) = self.kind(ty) else {
            return None;
        };
        let sig = self.db.get::<ItemSignature>(&item);
        let SigKind::Enum(variants) = &sig.kind else {
            return None;
        };
        let v = variants.iter().find(|v| &*v.name == name)?;
        let map = self.args_map(&item, ty);
        Some(Res::Variant {
            enum_ty: ty,
            name: v.name.clone(),
            fields: self.subst_fields(&item, &v.fields, &map),
        })
    }

    fn resolve_field(&mut self, node: Node, expected: Option<Ty>) -> Res {
        let Some(base) = head(node) else {
            return Res::Silent;
        };
        let Some(name_tok) = member(node) else {
            return Res::Silent;
        };
        let name = name_tok.text().to_string();
        let span = self.token_span(name_tok);
        let base_name = base.text().trim();
        let base_res = if base.kind() == K::NAME_REF
            && self.lookup_local(base_name).is_none()
            && matches!(self.lower.find(base_name), Some(Found::Param))
        {
            // `T.parse(s)`: a function of a trait that `T` implements.
            Res::Type(self.intern(TyKind::Param(base_name.into())))
        } else if matches!(
            base.kind(),
            K::NAME_REF | K::FIELD_EXPR | K::GENERIC_EXPR | K::SELF_TYPE
        ) || self.lower.inserted(base).is_some()
        {
            self.resolve(base, None)
        } else {
            Res::Value(self.expr(base, None))
        };
        match base_res {
            Res::Module(pkg, m) => match item_in(self.db, pkg, m, &name) {
                Some((item, kind)) => {
                    self.check_item_visible(&item, span);
                    self.item_res(item, kind, span)
                }
                None => {
                    let owner = self.lower.scope.owner.map_or(pkg, |o| o.pkg);
                    let shown = resolve::imports::module_name(self.db, pkg, m, owner);
                    self.err(
                        codes::E0124,
                        span,
                        format!("no item `{name}` in module `{shown}`"),
                    );
                    Res::Silent
                }
            },
            Res::Type(ty) | Res::Alias { ty, .. } | Res::TupleStruct { ty, .. } => {
                match self.assoc_type(ty, &name) {
                    Some(t) => Res::Type(t),
                    None => self.assoc(ty, &name, span, expected),
                }
            }
            Res::Trait(item, given) => {
                match self.trait_path_fn(&item, given.as_deref(), &name, span) {
                    Some(m) if crate::traits::is_capability(self.db, &item) => {
                        self.need_cap(&item, span, &format!("{}.{name}", item.name));
                        Res::Fn {
                            sig: m.sig,
                            map: m.map,
                            name: format!("{}.{name}", item.name),
                            extra: m.extra,
                            from: m.from,
                        }
                    }
                    Some(m) => Res::Fn {
                        sig: m.sig,
                        map: m.map,
                        name: format!("{}.{name}", item.name),
                        extra: m.extra,
                        from: m.from,
                    },
                    None if crate::traits::trait_const(self.db, &item, &name).is_some() => {
                        let of = &item.name;
                        let msg = format!("`{of}.{name}` doesn't say whose constant it is");
                        let d = Diagnostic::error(codes::E0204, span, msg);
                        self.push(d.help(format!(
                            "write a type that implements `{of}` before `.{name}`"
                        )));
                        Res::Silent
                    }
                    None => {
                        let msg = format!("no method `{name}` in trait `{}`", item.name);
                        self.err(codes::E0204, span, msg);
                        Res::Silent
                    }
                }
            }
            Res::Value(ty) => Res::Value(self.field_of(base, ty, &name, span)),
            Res::Fn { name: f, .. } => {
                self.err(
                    codes::E0204,
                    span,
                    format!("no field `{name}` on the function `{f}`"),
                );
                Res::Silent
            }
            // A case has no fields before it is made.
            Res::Variant { name: v, .. } => {
                self.err(codes::E0204, span, format!("no field `{name}` on `{v}`"));
                Res::Silent
            }
            Res::Silent => Res::Silent,
        }
    }

    pub(super) fn check_item_visible(&mut self, item: &ItemRef, span: Span) {
        let from = self.lower.scope.owner.map(|o| (o.pkg, o.module));
        if let Some(d) = hidden_item(self.db, item, from, span) {
            self.push(d);
        }
    }

    /// `Self.Item`, as the start of a path: an associated type.
    fn assoc_type(&mut self, ty: Ty, name: &str) -> Option<Ty> {
        if !name.starts_with(|c: char| c.is_ascii_uppercase()) || !self.is_param(ty) {
            return None;
        }
        let declared = self
            .known_traits(ty)
            .into_iter()
            .any(|t| match self.kind(t) {
                TyKind::Trait(item, _) => matches!(
                    &self.db.get::<ItemSignature>(&item).kind,
                    SigKind::Trait { assoc, .. } if assoc.iter().any(|a| &*a.name == name)
                ),
                _ => false,
            });
        declared.then(|| self.intern(TyKind::Assoc(ty, name.into())))
    }

    /// `Type.name`: a case, an associated constant or function.
    fn assoc(&mut self, ty: Ty, name: &str, span: Span, expected: Option<Ty>) -> Res {
        let ty = match expected {
            // `E<Int>.A` says more than the type that is expected.
            Some(e) if self.same_item(e, ty) => {
                let snap = self.infer.snapshot();
                if self.infer.unify(e, ty) {
                    e
                } else {
                    self.infer.rollback(snap);
                    ty
                }
            }
            _ => ty,
        };
        if let Some(v) = self.variant_of(ty, name) {
            return v;
        }
        let own = self.method(ty, name);
        // One that can't be seen doesn't hide the function of a trait.
        let (own, private) = match own {
            Some(m) if !self.sees_method(&m) => (None, Some(m)),
            own => (own, None),
        };
        if let Some(m) = own {
            if self.needs_value(&m, ty, name, span) {
                return Res::Silent;
            }
            return Res::Fn {
                sig: m.sig,
                map: m.map,
                name: name.to_string(),
                extra: m.extra,
                from: m.from,
            };
        }
        // `T.default()`, `Money.parse(s)`: a function of a trait.
        match self.trait_method(ty, name, span) {
            Lookup::Found(m) => {
                if self.needs_value(&m, ty, name, span) {
                    return Res::Silent;
                }
                return Res::Fn {
                    sig: m.sig,
                    map: m.map,
                    name: name.to_string(),
                    extra: m.extra,
                    from: m.from,
                };
            }
            Lookup::Ambiguous => return Res::Silent,
            Lookup::NotFound => {}
        }
        if let Some(m) = private {
            self.private_method(ty, &m, span);
            return Res::Silent;
        }
        if let Some((t, at, vis)) = self.assoc_const(ty, name) {
            self.check_member_visible(ty, name, "constant", (at, vis), span);
            self.open_self(span.hi, span, Some(ty));
            return Res::Value(t);
        }
        let errors = self.diags.len();
        if let Some((t, used)) = self.trait_const(ty, name, span) {
            self.noted = Some(Def::Const(used));
            self.open_self(span.hi, span, Some(ty));
            return Res::Value(t);
        }
        if self.diags.len() > errors {
            return Res::Silent;
        }
        // A missing case: a variant's case names start with an
        // upper-case letter.
        if let TyKind::Adt(item, _) = self.kind(ty) {
            let sig = self.db.get::<ItemSignature>(&item);
            if let SigKind::Enum(variants) = &sig.kind
                && name.starts_with(|c: char| c.is_ascii_uppercase())
            {
                let mut d = Diagnostic::error(
                    codes::E0204,
                    span,
                    format!("no case `{name}` on `{}`", item.name),
                );
                if let Some(s) = resolve::manifest::closest(name, variants.iter().map(|v| &*v.name))
                {
                    d = d.help(format!("did you mean `{s}`?"));
                }
                self.push(d);
                return Res::Silent;
            }
        }
        self.no_method(ty, name, span);
        Res::Silent
    }

    /// `x[i, j]` through a `subscript` declaration of the type of `x`.
    fn subscript(&mut self, ty: Ty, node: Node) -> Option<Ty> {
        let (pkg, module) = self.impl_module(ty)?;
        let impls = self.db.get::<ModuleImpls>(&(pkg, module));
        let args = node.child_nodes().find(|n| n.kind() == K::ARG_LIST);
        let n_args = args.map_or(0, |a| {
            a.child_nodes().filter(|n| n.kind() == K::ARG).count()
        });
        // The number of parameters decides. When none fits, the message is
        // about the first one.
        let fits =
            |i: &crate::signature::Impl| i.subscripts.iter().any(|s| s.params.len() == n_args);
        let all = || {
            impls
                .impls
                .iter()
                .zip(0..)
                .filter(|(i, _)| !i.subscripts.is_empty())
        };
        for (imp, at) in all().filter(|(i, _)| fits(i)).chain(all()) {
            let snap = self.infer.snapshot();
            let map = self.fresh_map(imp.generics.iter().map(|g| g.name.clone()));
            let self_ty = subst(&self.infer.pool, imp.self_ty, &map);
            if !self.infer.unify(self_ty, ty) {
                self.infer.rollback(snap);
                continue;
            }
            let index = imp
                .subscripts
                .iter()
                .position(|s| s.params.len() == n_args)
                .unwrap_or(0);
            let sig = imp.subscripts[index].clone();
            let place = ((pkg, module), sig.vis);
            self.check_member_visible(ty, "[]", "subscript", place, self.span(node));
            let params = self.sig_formals(&sig, &map, self.span(node));
            let args = self.match_args(&params, args, "the subscript", self.span(node));
            let ret = subst(&self.infer.pool, sig.ret, &map);
            let func = FnRef::Subscript {
                imp: ImplKey {
                    pkg,
                    module,
                    index: at,
                },
                index: index as u32,
                mutable: false,
            };
            let callee = Def::Fn(FnFrom::of(func).used(&map));
            let recv = match sig.receiver {
                Some(Receiver::Mut) => Convention::Mut,
                _ => Convention::Read,
            };
            // What is assigned or lent with `&` is checked as a whole.
            if recv == Convention::Mut
                && self.written != Some(node.range())
                && let Some(base) = exprs(node).first()
            {
                self.check_root_mutable(strip(*base));
            }
            self.note_call(node, callee, Some(recv), args, &params, ret);
            return Some(ret);
        }
        None
    }

    /// `E0410`: the arguments of `comptime` parameters are constants.
    /// Their values become type arguments in `map`.
    fn comptime_args(
        &mut self,
        sig: &FnSig,
        map: &[(Rc<str>, Ty)],
        args: Option<Node>,
        span: Span,
    ) {
        if !sig
            .params
            .iter()
            .any(|p| p.convention.as_deref() == Some("comptime"))
        {
            return;
        }
        let mut next = 0;
        let mut given = vec![false; sig.params.len()];
        for (name, arg) in self.arg_nodes(args) {
            let index = match name {
                Some(n) => sig.params.iter().position(|p| *p.name == *n.text()),
                None => {
                    next += 1;
                    Some(next - 1)
                }
            };
            let Some((i, p)) = index.and_then(|i| Some((i, sig.params.get(i)?))) else {
                continue;
            };
            given[i] = true;
            if p.convention.as_deref() != Some("comptime") {
                continue;
            }
            let var = map.iter().rev().find(|(n, _)| *n == p.name).map(|m| m.1);
            if self.is_constant(arg)
                && let Some(var) = var
            {
                let ty = subst(&self.infer.pool, p.ty, map);
                let ty = self.normalize(ty);
                let v = self.const_arg(arg, ty).unwrap_or_else(|| {
                    // `P.LIMIT` is as good as `comptime P.LIMIT`.
                    let arg = strip(arg);
                    self.note_computed(arg);
                    let (file, node) = (self.lower.file, arg.id());
                    self.intern(TyKind::Later(FnRef::At { file, node }))
                });
                if !self.infer.unify(var, v) {
                    let msg = format!("expected {}, found {}", self.show(var), self.show(v));
                    let mut d = Diagnostic::error(codes::E0201, self.span(arg), msg);
                    if matches!(self.kind(self.infer.resolve(v)), TyKind::Later(_)) {
                        d = d.note("the value isn't known while this function is checked");
                    }
                    self.push(d);
                }
                continue;
            }
            if !self.is_constant(arg) {
                let text = arg.text().trim().to_string();
                let d = Diagnostic::error(
                    codes::E0410,
                    self.span(arg),
                    format!("`{text}` is not known at compile time"),
                )
                .help(
                    "pass a literal, a constant or another `comptime` parameter, or an \
                     expression of those after `comptime`",
                );
                self.push(d);
            }
        }
        let left_out = sig.params.iter().zip(given).filter(|p| !p.1);
        for (p, _) in left_out {
            self.default_arg(sig, map, &p.name, span);
        }
    }

    /// Gives the `comptime` parameter `name`, which a call leaves out, the
    /// value of its default.
    fn default_arg(&mut self, sig: &FnSig, map: &[(Rc<str>, Ty)], name: &str, span: Span) {
        let mut all = sig.generics.iter();
        let Some(default) = all
            .find(|g| g.param && *g.name == *name)
            .and_then(|g| g.default)
        else {
            return;
        };
        let default = crate::later::settle(self.db, default);
        let mut value = crate::later::computed(self.db, default);
        if matches!(self.kind(value), TyKind::Later(_)) {
            let msg = format!("the default of `{name}` is not known at compile time");
            let d = Diagnostic::error(codes::E0410, span, msg);
            self.push(d.help(format!("write the argument: `{name}: …`")));
            value = Ty::ERROR;
        }
        if let Some(var) = map.iter().rev().find(|(n, _)| **n == *name) {
            self.infer.unify(var.1, value);
        }
    }

    /// Whether an expression is known during compilation: a literal, a
    /// module-level `val`, a `comptime` parameter, a case without data,
    /// a `comptime` expression, or a list or tuple of those.
    fn is_constant(&self, node: Node) -> bool {
        match node.kind() {
            K::LITERAL | K::COMPTIME_EXPR => true,
            K::STRING_EXPR => !node.child_nodes().any(|n| n.kind() == K::INTERP),
            K::PAREN_EXPR | K::PREFIX_EXPR | K::LIST_EXPR | K::TUPLE_EXPR => {
                exprs(node).iter().all(|e| self.is_constant(*e))
            }
            K::VARIANT_EXPR => !node.child_nodes().any(|n| n.kind() == K::ARG_LIST),
            // `sys.size_of<Header>()`.
            K::CALL_EXPR => {
                let of = self.lower.measured(node);
                of.is_some_and(|m| !self.infer.pool.has_param(m.1))
            }
            K::NAME_REF => match self.lookup_local(node.text().trim()) {
                Some(l) => l.kind == LocalKind::Comptime,
                None => true,
            },
            // `m.LIMIT`, `Color.Red`, `P.LIMIT`: a path that starts outside the body.
            K::FIELD_EXPR => {
                let mut base = node;
                while base.kind() == K::FIELD_EXPR {
                    match head(base) {
                        Some(b) => base = b,
                        None => return false,
                    }
                }
                match base.kind() {
                    K::NAME_REF => self.lookup_local(base.text().trim()).is_none(),
                    // `Self.LIMIT`, `Row<Int>.LIMIT`.
                    K::SELF_TYPE | K::GENERIC_EXPR => true,
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// `E0204`: no method `name` for a type whose methods are known.
    fn no_method(&mut self, recv: Ty, name: &str, span: Span) {
        let recv = self.infer.resolve(recv);
        if self.unknown(recv) {
            return;
        }
        if matches!(self.kind(recv), TyKind::Fn(..)) {
            let msg = format!("no method `{name}` on {}", self.show(recv));
            let d = Diagnostic::error(codes::E0204, span, msg);
            self.push(match name {
                "copy" => d.help(
                    "a function type doesn't say what its value captured, so it isn't `Copy`; \
                     several owners can share a struct that holds it, in a `SharedPtr`",
                ),
                _ => d,
            });
            return;
        }
        // The method exists, in an `impl` whose trait is already an error.
        let index = self.db.get::<crate::traits::TraitImpls>(&());
        let written = index.broken.iter().any(|r| {
            crate::traits::impl_at(self.db, r).is_some_and(|h| {
                crate::traits::same_head(self.db, h.self_ty, recv)
                    && h.methods.iter().any(|m| &*m.name == name)
            })
        });
        if written {
            return;
        }
        let shown = self.show(recv);
        let near = self.near_method(recv, name);
        let msg = format!("no method `{name}` on {shown}");
        let d = Diagnostic::error(codes::E0204, span, msg);
        self.push(match near {
            Some(near) => d.help(format!("did you mean `{near}`?")),
            None => d,
        });
    }

    /// The names of the methods that the type `ty` itself has and that the
    /// code being checked can see.
    pub(crate) fn method_names(&mut self, ty: Ty) -> Vec<Rc<str>> {
        let Some(module) = self.impl_module(ty) else {
            return Vec::new();
        };
        let impls = self.db.get::<ModuleImpls>(&module);
        let own = impls.impls.iter().filter(|i| i.trait_.is_none());
        own.flat_map(|i| i.methods.iter().map(|m| m.name.clone()))
            .collect()
    }

    /// Whether a value of type `ty` has a method `name`, of its own or of a
    /// trait. Reports nothing.
    pub(crate) fn has_method(&mut self, ty: Ty, name: &str) -> bool {
        let (snap, errors) = (self.infer.snapshot(), self.diags.len());
        let found = match self.method(ty, name) {
            Some(m) => Some(m).filter(|m| self.sees_method(m)),
            None => match self.trait_method(ty, name, Span::new(self.lower.file, 0, 0)) {
                Lookup::Found(m) => Some(m),
                _ => None,
            },
        };
        self.infer.rollback(snap);
        self.diags.truncate(errors);
        found.is_some_and(|m| m.sig.receiver.is_some())
    }

    fn same_item(&self, a: Ty, b: Ty) -> bool {
        match (self.kind(a), self.kind(b)) {
            (TyKind::Adt(x, _), TyKind::Adt(y, _)) => x == y,
            _ => false,
        }
    }

    /// The module whose `impl` blocks hold the methods of `ty`.
    fn impl_module(&self, ty: Ty) -> Option<(Pkg, u32)> {
        match self.kind(ty) {
            TyKind::Adt(item, _) => Some((item.pkg, item.module)),
            TyKind::Scalar(s) => prelude_module(self.db, s.name()).map(|m| (Pkg::Std, m)),
            _ => None,
        }
    }

    /// The inherent method `name` of `ty`: its signature, the substitution
    /// of the type parameters of its `impl` and of its own, and the `impl`'s
    /// type. Methods of traits are found from step 2.6 on.
    pub(crate) fn method(&mut self, ty: Ty, name: &str) -> Option<Method> {
        let (pkg, module) = self.impl_module(ty)?;
        let impls = self.db.get::<ModuleImpls>(&(pkg, module));
        let all = impls.impls.iter().zip(0..);
        for (imp, index) in all.filter(|(i, _)| i.trait_.is_none()) {
            let Some(m) = imp.methods.iter().find(|m| &*m.name == name) else {
                continue;
            };
            let snap = self.infer.snapshot();
            let mut map = self.fresh_map(imp.generics.iter().map(|g| g.name.clone()));
            let self_ty = subst(&self.infer.pool, imp.self_ty, &map);
            if self.infer.unify(self_ty, ty) {
                map.extend(self.fresh_map(m.generics.iter().map(|g| g.name.clone())));
                // The bounds of the `impl` block apply to its methods.
                let extra = Checker::bounds_of(&imp.generics, &imp.wheres, &self.infer.pool);
                let sig = self.sig_with_self(m, self_ty);
                let func = FnRef::Method {
                    imp: ImplKey { pkg, module, index },
                    name: m.name.clone(),
                };
                return Some(Method {
                    sig: Rc::new(sig),
                    map,
                    extra,
                    from: FnFrom::of(func),
                });
            }
            self.infer.rollback(snap);
        }
        None
    }

    /// Whether the code being checked can see the inherent method `m`.
    fn sees_method(&self, m: &Method) -> bool {
        let FnRef::Method { imp, .. } = &m.from.func else {
            return true;
        };
        let from = self.lower.scope.owner.map(|o| (o.pkg, o.module));
        visible(self.db, m.sig.vis, imp.pkg, imp.module, from)
    }

    /// `E1202`: the inherent method `m` of `ty` can't be seen from here.
    fn private_method(&mut self, ty: Ty, m: &Method, span: Span) {
        let FnRef::Method { imp, .. } = &m.from.func else {
            return;
        };
        let what = match m.sig.receiver {
            Some(_) => "method",
            None => "function",
        };
        let at = ((imp.pkg, imp.module), m.sig.vis);
        self.check_member_visible(ty, &m.sig.name, what, at, span);
    }

    /// `E1202`: the member `name` of an `impl` of `ty` is used where it can't
    /// be seen. `at` is the module of the `impl`.
    fn check_member_visible(
        &mut self,
        ty: Ty,
        name: &str,
        what: &str,
        (at, vis): ((Pkg, u32), Vis),
        span: Span,
    ) {
        let from = self.lower.scope.owner.map(|o| (o.pkg, o.module));
        if visible(self.db, vis, at.0, at.1, from) {
            return;
        }
        let owner = from.map_or(at.0, |o| o.0);
        let shown = resolve::imports::module_name(self.db, at.0, at.1, owner);
        let of = self.show(ty);
        let item = match self.kind(ty) {
            TyKind::Adt(i, _) => crate::exposed::declared(self.db, &i).map(|d| (i.name, d.vis)),
            _ => None,
        };
        // The type is visible, so the member says `helper`.
        let helper = item.as_ref().is_none_or(|(_, v)| *v == Vis::Pub);
        let why = match helper {
            true => "is a `helper`: visible only inside its package".to_string(),
            false => hidden(vis, &shown),
        };
        let msg = format!("{what} `{name}` of {of} {why}");
        let mut d = Diagnostic::error(codes::E1202, span, msg);
        if at.0 != Pkg::Std {
            d = d.help(match (item, what) {
                (Some((i, v)), _) if !helper => wider(v, &i, owner == at.0),
                (_, "subscript") => "remove `helper` from the `subscript`".to_string(),
                _ => format!("remove `helper` from `{name}`"),
            });
        }
        self.push(d);
    }

    fn assoc_const(&mut self, ty: Ty, name: &str) -> Option<(Ty, (Pkg, u32), Vis)> {
        let (pkg, module) = self.impl_module(ty)?;
        let impls = self.db.get::<ModuleImpls>(&(pkg, module));
        let all = impls.impls.iter().zip(0..);
        for (imp, index) in all.filter(|(i, _)| i.trait_.is_none()) {
            if let Some(c) = imp.consts.iter().find(|c| &*c.name == name) {
                let snap = self.infer.snapshot();
                let map = self.fresh_map(imp.generics.iter().map(|g| g.name.clone()));
                let self_ty = subst(&self.infer.pool, imp.self_ty, &map);
                if self.infer.unify(self_ty, ty) {
                    let func = FnRef::AssocConst {
                        imp: ImplKey { pkg, module, index },
                        name: name.into(),
                    };
                    self.noted = Some(Def::Const(FnFrom::of(func).used(&map)));
                    let ty = subst(&self.infer.pool, c.ret, &map);
                    return Some((ty, (pkg, module), c.vis));
                }
                self.infer.rollback(snap);
            }
        }
        None
    }

    /// The fields of `ty` when it is a struct, with its type arguments.
    fn struct_fields(&mut self, ty: Ty) -> Option<(ItemRef, Vec<Field>)> {
        let TyKind::Adt(item, _) = self.kind(ty) else {
            return None;
        };
        let sig = self.db.get::<ItemSignature>(&item);
        let SigKind::Struct(fields) = &sig.kind else {
            return None;
        };
        let map = self.args_map(&item, ty);
        Some((item.clone(), self.subst_fields(&item, fields, &map)))
    }

    /// `value.name` that isn't called: a field. `node` is the value.
    fn field_of(&mut self, node: Node, ty: Ty, name: &str, span: Span) -> Ty {
        let mut ty = self.infer.shallow(ty);
        while self.wrapped(ty).is_some() && self.method(ty, name).is_none() {
            ty = self.step_through(node, ty).expect("checked");
        }
        match self.kind(ty) {
            TyKind::Tuple(items) => {
                if let Ok(i) = name.parse::<usize>()
                    && let Some(t) = items.get(i)
                {
                    self.noted = Some(Def::Field(i as u32));
                    return *t;
                }
                let msg = format!("no field `{name}` on {}", self.show(ty));
                return self.err(codes::E0204, span, msg);
            }
            TyKind::Adt(..) => {}
            // The bounds of a type parameter give methods only.
            _ if self.is_param(ty) => {
                let msg = format!("no field `{name}` on {}", self.show(ty));
                return self.err(codes::E0204, span, msg);
            }
            _ => return self.no_field(node, ty, name, span),
        }
        if let Some((item, fields)) = self.struct_fields(ty) {
            let at = fields.iter().position(|f| f.name.as_deref() == Some(name));
            if let Some(i) = at {
                let f = &fields[i];
                // `m.keys`, where a method has the name of a hidden field.
                let from = self.lower.scope.owner.map(|o| (o.pkg, o.module));
                if !visible(self.db, f.vis, item.pkg, item.module, from)
                    && self.method(ty, name).is_some()
                {
                    return self.no_field(node, ty, name, span);
                }
                self.check_field_visible(&item, f, span);
                self.keeps_field(node, &item, f);
                self.overlay_read(node, ty, name, f.ty, span);
                self.noted = Some(Def::Field(i as u32));
                return f.ty;
            }
            if self.method(ty, name).is_some() {
                return self.no_field(node, ty, name, span);
            }
            let mut d = Diagnostic::error(
                codes::E0204,
                span,
                format!("no field `{name}` on {}", self.show(ty)),
            );
            if let Some(s) =
                resolve::manifest::closest(name, fields.iter().filter_map(|f| f.name.as_deref()))
            {
                d = d.help(format!("did you mean `{s}`?"));
            }
            return self.push(d);
        }
        if self.as_lang(ty, "Option").is_some() && self.method(ty, name).is_none() {
            let d = Diagnostic::error(
                codes::E0204,
                span,
                format!("no field `{name}` on {}", self.show(ty)),
            )
            .help(format!(
                "to reach a field of the value inside, write `?.{name}`"
            ));
            return self.push(d);
        }
        self.no_field(node, ty, name, span)
    }

    /// The field `name` of a type that isn't a struct, or a method without
    /// its `(…)`. `node` is the value.
    fn no_field(&mut self, node: Node, ty: Ty, name: &str, span: Span) -> Ty {
        if self.infer.var_kind(ty) == Some(VarKind::Any) {
            return self.open_member(name, span);
        }
        if self.unknown(ty) {
            return Ty::ERROR;
        }
        let number = match self.infer.var_kind(ty) {
            Some(VarKind::Int) => Ty::INT,
            Some(VarKind::Float) => Ty::scalar(Scalar::Float64),
            _ => ty,
        };
        let is_method = self.method(number, name).is_some()
            || matches!(self.trait_method(number, name, span), Lookup::Found(_));
        let shown = self.show(ty);
        let d = if is_method {
            let msg = format!("`{name}` is a method of {shown}, not a field");
            Diagnostic::error(codes::E0204, span, msg).help(format!("call it: `.{name}(…)`"))
        } else {
            let msg = format!("no field `{name}` on {shown}");
            let d = Diagnostic::error(codes::E0204, span, msg);
            let units = ["ns", "us", "ms", "s", "m", "h", "d"];
            match node.kind() == K::LITERAL && units.contains(&name) {
                true => d.help(format!("write the duration `{}{name}`", node.text().trim())),
                false => d,
            }
        };
        self.push(d)
    }

    /// `E1202`: a field is read where it can't be.
    pub(crate) fn check_field_visible(&mut self, item: &ItemRef, f: &Field, span: Span) {
        if !self.sees_field(item, f.vis) {
            self.field_hidden(item, f, span);
        }
    }

    /// `E1202`: a field is given in a value that is made where it can't be.
    fn check_field_given(&mut self, item: &ItemRef, f: &Field, span: Span) {
        if !self.sees_field(item, f.change) {
            self.field_hidden(item, f, span);
        }
    }

    /// Whether the code being checked is where `vis` reaches, for a struct.
    pub(crate) fn sees_field(&self, item: &ItemRef, vis: Vis) -> bool {
        let from = self.lower.scope.owner.map(|o| (o.pkg, o.module));
        visible(self.db, vis, item.pkg, item.module, from)
    }

    fn field_hidden(&mut self, item: &ItemRef, f: &Field, span: Span) {
        let from = self.lower.scope.owner.map(|o| (o.pkg, o.module));
        let owner = from.map_or(item.pkg, |o| o.0);
        let shown = resolve::imports::module_name(self.db, item.pkg, item.module, owner);
        let name = &item.name;
        let whole = crate::exposed::declared(self.db, item).map_or(Vis::Module, |d| d.vis);
        let what = field_shown(name, f);
        let mut use_fn = format!("use a function of `{shown}`");
        if let Some(m) = self.pub_constructor(item) {
            use_fn.push_str(&format!(" such as `{name}.{m}`"));
        }
        let (why, help) = match whole {
            Vis::Pub if f.vis == Vis::Pub => (
                format!("can't be given here: `{name}` is `readonly` outside its package"),
                use_fn,
            ),
            Vis::Pub => (
                format!("can't be used here: `{name}` is `opaque` outside its package"),
                use_fn,
            ),
            _ => {
                let add = wider(whole, name, owner == item.pkg);
                (hidden(whole, &shown), format!("{add}, or {use_fn}"))
            }
        };
        let msg = format!("{what} {why}");
        self.push(Diagnostic::error(codes::E1202, span, msg).help(help));
    }

    /// `T(…)` allowed only where its fields can be given.
    fn check_tuple_visible(&mut self, ty: Ty, fields: &[Field], span: Span) {
        if let TyKind::Adt(item, _) = self.kind(ty)
            && let Some(f) = fields.first()
        {
            self.check_field_given(&item, f, span);
        }
    }

    /// The first `export` function of `item`'s own `impl` blocks that has no
    /// receiver and returns the type: a way to build a value.
    fn pub_constructor(&self, item: &ItemRef) -> Option<Rc<str>> {
        let is_item =
            |t: Ty| matches!(self.kind(t), TyKind::Adt(i, _) if i == *item) || t == Ty::ERROR;
        let impls = self
            .db
            .get::<crate::signature::ModuleImpls>(&(item.pkg, item.module));
        for imp in &impls.impls {
            if imp.trait_.is_some() || !is_item(imp.self_ty) {
                continue;
            }
            for m in imp.methods.iter().filter(|m| m.receiver.is_none()) {
                let built = is_item(m.ret)
                    || matches!(self.kind(m.ret), TyKind::Adt(_, a) if a.first().is_some_and(|t| is_item(*t)));
                if built && m.vis == Vis::Pub {
                    return Some(m.name.clone());
                }
            }
        }
        None
    }

    /// The value of what a path refers to.
    /// The value of a name: a type is one where a `Type` is expected.
    fn name_value(&mut self, res: Res, node: Node, expected: Option<Ty>) -> Ty {
        let wanted = expected.map(|e| self.infer.shallow(e));
        let wanted = wanted.filter(|e| is_reflected(&self.kind(*e)));
        let ty = match &res {
            Res::Type(t) | Res::TupleStruct { ty: t, .. } => Some(*t),
            Res::Trait(item, given) => {
                let args = given.clone().unwrap_or_default();
                Some(self.intern(TyKind::Trait(item.clone(), args)))
            }
            Res::Silent if node.kind() == K::NAME_REF => {
                let name = node.text();
                let name = name.trim();
                let is_param = self.lookup_local(name).is_none()
                    && matches!(self.lower.find(name), Some(Found::Param));
                is_param.then(|| self.intern(TyKind::Param(name.into())))
            }
            _ => None,
        };
        let (Some(ty), Some(wanted)) = (ty, wanted) else {
            return self.res_value(res, node);
        };
        if !self.compiling {
            let msg = format!("{} is a type, not a value", self.show(ty));
            let d = Diagnostic::error(codes::E1307, self.span(node), msg);
            self.push(d.help("only code that runs during compilation can use types as values"));
            return wanted;
        }
        if let TyKind::Adt(item, args) = self.kind(ty)
            && args
                .iter()
                .any(|a| matches!(self.kind(*a), TyKind::Infer(_)))
        {
            let msg = format!("`{}` needs its type arguments here", item.name);
            self.err(codes::E0201, self.span(node), msg);
            return wanted;
        }
        if let Some(facts) = &mut self.facts {
            facts.defs.retain(|d| d.0 != node.id());
            facts.defs.push((node.id(), Def::Type(ty)));
        }
        wanted
    }

    /// Whether the program has no values of `ty` when it runs, because a
    /// `Type` or a `Code` is in it, although it uses `ty` here. A function
    /// that gets one itself runs only during compilation.
    pub(super) fn only_in_compiler(&self, ty: Ty) -> bool {
        !self.compiling
            && self.has_reflected(ty)
            && !self
                .scopes
                .iter()
                .flatten()
                .any(|l| self.has_reflected(l.ty))
    }

    fn has_reflected(&self, ty: Ty) -> bool {
        let kind = self.kind(self.infer.shallow(ty));
        let any = |ts: &[Ty]| ts.iter().any(|t| self.has_reflected(*t));
        match &kind {
            TyKind::Adt(i, _) if i.pkg == resolve::Pkg::Std && &*i.name == "Code" => true,
            TyKind::Adt(_, args) => is_reflected(&kind) || any(args),
            TyKind::Tuple(ts) => any(ts),
            TyKind::Array(t, _) => self.has_reflected(*t),
            TyKind::Fn(params, ret, _) => {
                params.iter().any(|p| self.has_reflected(p.1)) || self.has_reflected(*ret)
            }
            _ => false,
        }
    }

    /// `E1307`: code that runs in the program uses a `comptime fn`, or a
    /// function whose parameters or result are types. Says whether it does.
    fn only_compiling(&mut self, sig: &FnSig, name: &str, span: Span) -> bool {
        let of_types = sig.params.iter().map(|p| p.ty).chain([sig.ret]);
        let only = sig.comptime || of_types.into_iter().any(|t| self.only_in_compiler(t));
        if only && !self.compiling {
            let msg = format!("`{name}` runs only during compilation");
            let d = Diagnostic::error(codes::E1307, span, msg);
            self.push(d.help("write `comptime` before the call"));
        }
        only
    }

    /// `E0602`: the method `drop` is named. It runs once, when the value is
    /// destroyed, so the program never calls it.
    fn not_drop(&mut self, sig: &FnSig, name: &str, span: Span) {
        // `Drop.drop(&x)` has the receiver among its parameters. A function
        // of a module may be called `drop`.
        if sig.receiver.is_some() && name == "drop" || name == "Drop.drop" {
            let msg = "`drop` can't be called: it runs when the value is destroyed";
            let d = Diagnostic::error(codes::E0602, span, msg);
            self.push(d.help("`discard(x)` destroys `x` here"));
        }
    }

    pub(super) fn built_in(&self, ty: Ty) -> bool {
        // The compiler knows what is inside `Str` or `Spawner`: the library
        // declares them without fields.
        let kind = self.kind(ty);
        matches!(kind, TyKind::Adt(i, _) if i.pkg == Pkg::Std && crate::builtins::is_type(&i.name))
    }

    fn res_value(&mut self, res: Res, node: Node) -> Ty {
        match res {
            Res::Value(t) => t,
            Res::Fn {
                sig,
                map,
                name,
                extra,
                from,
            } => {
                let sig = self.through_bounds(sig, &map, &extra, self.span(node));
                self.call_bounds(&sig, &map, &extra, &from, &name, self.span(node));
                self.only_compiling(&sig, &name, self.span(node));
                self.not_drop(&sig, &name, self.span(node));
                self.open_args(node, self.span(node), &name, &map);
                self.open_self(self.span(node).hi, self.span(node), from.self_ty);
                // The value keeps them, as a closure that calls it would.
                self.need_caps(&sig, self.span(node), &name);
                let pool = &self.infer.pool;
                sig.value_ty(pool, |t| subst(pool, t, &map))
            }
            Res::Variant {
                enum_ty, fields, ..
            } => {
                self.creates(enum_ty, self.span(node));
                if fields.is_empty() {
                    enum_ty
                } else {
                    let params = fields.iter().map(|f| (Convention::Own, f.ty)).collect();
                    self.intern(TyKind::Fn(params, enum_ty, Ty::NEVER))
                }
            }
            Res::TupleStruct { ty, fields, .. } => {
                self.check_tuple_visible(ty, &fields, self.span(node));
                self.creates(ty, self.span(node));
                let params = fields.iter().map(|f| (Convention::Own, f.ty)).collect();
                self.intern(TyKind::Fn(params, ty, Ty::NEVER))
            }
            Res::Type(ty) | Res::Alias { ty, .. } => {
                // A struct without fields is its own value: `Marker`.
                if let Some((_, fields)) = self.struct_fields(ty)
                    && fields.is_empty()
                    && !self.built_in(ty)
                {
                    self.creates(ty, self.span(node));
                    return ty;
                }
                if ty == Ty::ERROR {
                    return ty;
                }
                let msg = format!("`{}` is a type, not a value", node.text().trim());
                self.err(codes::E0124, self.span(node), msg)
            }
            Res::Module(..) => {
                let name = node.text().trim().to_string();
                self.err(
                    codes::E0124,
                    self.span(node),
                    format!("`{name}` is a module, not a value"),
                )
            }
            Res::Trait(item, _) => self.err(
                codes::E0124,
                self.span(node),
                format!("`{}` is a trait, not a value", item.name),
            ),
            Res::Silent => Ty::ERROR,
        }
    }

    // ----- calls -----

    /// A call. An error of it says when its name hides something of the
    /// prelude, as `log` does in `val log = 1; log.info("a");`.
    fn call(&mut self, node: Node, expected: Option<Ty>) -> Ty {
        let before = self.diags.len();
        let ty = self.call_of(node, expected);
        if self.diags.len() == before {
            return ty;
        }
        let Some(callee) = head(node) else {
            return ty;
        };
        let mut first = callee;
        while let Some(n) = head(first).filter(|_| first.kind() != K::CALL_EXPR) {
            first = n;
        }
        let Some(note) = self.hides(first.text().trim()) else {
            return ty;
        };
        let args = node.child_nodes().find(|n| n.kind() == K::ARG_LIST);
        let args = self.arg_nodes(args);
        let mut own: Vec<Span> = args.iter().map(|(_, e)| self.span(*e)).collect();
        own.push(self.span(node));
        let name = self.span(callee);
        for d in &mut self.diags[before..] {
            let Some(at) = d.primary.as_ref().map(|l| l.span) else {
                continue;
            };
            let here = own.contains(&at) || (name.lo <= at.lo && at.hi <= name.hi);
            if here && d.severity == base::diag::Severity::Error && !d.notes.contains(&note) {
                d.notes.push(note.clone());
            }
        }
        ty
    }

    fn call_of(&mut self, node: Node, expected: Option<Ty>) -> Ty {
        let Some(callee) = head(node) else {
            return Ty::ERROR;
        };
        let args = node.child_nodes().find(|n| n.kind() == K::ARG_LIST);
        let call_span = self.span(callee);
        if let Some(t) = self.old_call(callee, args) {
            return t;
        }
        self.alias_call(callee, call_span);
        // A method call `recv.name(…)` or `recv?.name(…)`.
        let (inner, explicit) = match callee.kind() {
            K::GENERIC_EXPR => (
                exprs(callee).first().copied().unwrap_or(callee),
                Some(callee),
            ),
            _ => (callee, None),
        };
        if inner.kind() == K::OPT_FIELD_EXPR {
            return self.opt_field(inner, args);
        }
        if inner.kind() == K::FIELD_EXPR
            && let Some(base) = head(inner)
            && let Some(name_tok) = member(inner)
            && (self.is_value_path(base) || self.is_unit_with(base, name_tok.text()))
        {
            let recv = self.expr(base, None);
            let at = (base, base);
            return self.method_call(node, recv, at, name_tok, explicit, args, expected);
        }
        if self.takes_pattern(callee) {
            return self.pattern_assertion(callee, args);
        }
        let res = self.resolve(callee, expected);
        self.call_res(node, res, callee, args, expected)
    }

    /// Whether the start of a field path is a value rather than a module or
    /// a type.
    /// Whether `node` names a struct without fields that has a method `name`
    /// with a `self`: the call is on its only value.
    fn is_unit_with(&mut self, node: Node, name: &str) -> bool {
        let item = match node.kind() {
            K::NAME_REF => self.lower.find(node.text().trim()),
            K::FIELD_EXPR => match (head(node), member(node)) {
                (Some(b), Some(n)) if b.kind() == K::NAME_REF => {
                    match self.lower.find(b.text().trim()) {
                        Some(Found::Module(Some((pkg, m)))) => {
                            item_in(self.db, pkg, m, n.text()).map(|(i, k)| Found::Item(i, k))
                        }
                        _ => None,
                    }
                }
                _ => None,
            },
            _ => None,
        };
        let Some(Found::Item(item, ItemKind::Struct)) = item else {
            return false;
        };
        let ty = self.item_ty(&item);
        if self.struct_fields(ty).is_none_or(|(_, f)| !f.is_empty()) {
            return false;
        }
        self.has_method(ty, name)
    }

    /// `E0204`: a method with a `self` is called on the type `ty`.
    fn needs_value(&mut self, m: &Method, ty: Ty, name: &str, span: Span) -> bool {
        if m.sig.receiver.is_none() {
            return false;
        }
        let shown = crate::display(self.db, self.infer.resolve(ty));
        let msg = format!("`{name}` is called on a value of `{shown}`, not on the type");
        let d = Diagnostic::error(codes::E0204, span, msg);
        self.push(d.help(format!("write the value before `.{name}`")));
        true
    }

    fn is_value_path(&mut self, node: Node) -> bool {
        if self.lower.inserted(node).is_some() {
            return false;
        }
        match node.kind() {
            K::NAME_REF => {
                let name = node.text().trim();
                if self.lookup_local(name).is_some() || name == "self" {
                    return true;
                }
                match self.lower.find(name) {
                    Some(Found::Item(_, kind)) => matches!(kind, ItemKind::Const | ItemKind::Fn),
                    Some(Found::Module(_) | Found::Param | Found::SelfTy) => false,
                    Some(Found::Silent) => !name.starts_with(|c: char| c.is_ascii_uppercase()),
                    None => true,
                }
            }
            K::FIELD_EXPR => match head(node) {
                Some(b) if self.is_value_path(b) => true,
                // `module.item`: a value when the item is a constant or a
                // function.
                Some(b) if matches!(b.kind(), K::NAME_REF | K::SELF_TYPE) => {
                    match (self.lower.find(b.text().trim()), member(node)) {
                        (Some(Found::Module(Some((pkg, m)))), Some(name)) => {
                            matches!(
                                item_in(self.db, pkg, m, name.text()),
                                Some((_, ItemKind::Const | ItemKind::Fn))
                            )
                        }
                        // `UInt8.MAX`, `Color.Red`, and `UInt64.MAX` of an alias.
                        (
                            Some(
                                Found::SelfTy
                                | Found::Param
                                | Found::Item(
                                    _,
                                    ItemKind::Struct | ItemKind::Enum | ItemKind::TypeAlias,
                                ),
                            ),
                            Some(name),
                        ) => self.is_type_value(b, name.text()),
                        _ => false,
                    }
                }
                // `W<Int>.LIMIT`, `Self.Item.LIMIT`.
                Some(b) if matches!(b.kind(), K::GENERIC_EXPR | K::FIELD_EXPR) => {
                    member(node).is_some_and(|name| self.is_type_value(b, name.text()))
                }
                _ => false,
            },
            K::GENERIC_EXPR | K::SELF_TYPE => false,
            _ => true,
        }
    }

    /// Whether `name` is a constant or a case of the type that `node`
    /// names.
    fn is_type_value(&mut self, node: Node, name: &str) -> bool {
        let text = node.text().trim();
        let noted = self.noted.take();
        let open = self.open.len();
        let errors = (self.lower.diagnostics.len(), self.diags.len());
        let of = match node.kind() == K::NAME_REF
            && matches!(self.lower.find(text), Some(Found::Param))
        {
            true => Res::Type(self.intern(TyKind::Param(text.into()))),
            false => self.resolve(node, None),
        };
        let found = match of {
            Res::Type(ty) | Res::Alias { ty, .. } | Res::TupleStruct { ty, .. } => {
                self.variant_of(ty, name).is_some()
                    || self.assoc_const(ty, name).is_some()
                    || self.has_trait_const(ty, name)
            }
            _ => false,
        };
        // The path is resolved again where it is used.
        self.lower.diagnostics.truncate(errors.0);
        self.diags.truncate(errors.1);
        self.open.truncate(open);
        self.noted = noted;
        found
    }

    /// `recv_node` is the receiver, and `through` the node that says how it
    /// is read through a wrapper.
    #[allow(clippy::too_many_arguments)]
    fn method_call(
        &mut self,
        node: Node,
        mut recv: Ty,
        (recv_node, through): (Node, Node),
        name_tok: syntax::Token,
        explicit: Option<Node>,
        args: Option<Node>,
        expected: Option<Ty>,
    ) -> Ty {
        let name = name_tok.text().to_string();
        let span = self.token_span(name_tok);
        if matches!(name.as_str(), "attr" | "has_attr") {
            let of = self.infer.shallow(recv);
            let reflected = ["Type", "Field", "Case"];
            if reflected.iter().any(|t| self.as_lang(of, t).is_some())
                && let Some(Method {
                    sig,
                    map,
                    extra,
                    from,
                }) = self.method(recv, &name)
            {
                let res = Res::Fn {
                    sig,
                    map,
                    name: name.clone(),
                    extra,
                    from,
                };
                let ty = self.call_res(node, res, recv_node, args, None);
                return self.attr_call(&name, args, span, ty);
            }
        }
        // The methods of `SinglePtr`, `SharedPtr` and `SyncSharedPtr` come before those of the
        // value inside.
        let mut private = None;
        let found = loop {
            match self.method(recv, &name) {
                Some(m) if self.sees_method(&m) => break Some(m),
                // One that can't be seen hides nothing.
                Some(m) => private = private.or(Some((recv, m))),
                None => {}
            }
            // An array lends its items to the reading methods of a list,
            // which come before those of traits, as for a list.
            if let TyKind::Array(item, _) = self.kind(self.infer.shallow(recv)) {
                let list = self.lang_ty("List", &[item]);
                let snap = self.infer.snapshot();
                match self.method(list, &name) {
                    Some(m) if m.sig.receiver == Some(Receiver::Read) && self.sees_method(&m) => {
                        break Some(m);
                    }
                    _ => self.infer.rollback(snap),
                }
            }
            match self.trait_method(recv, &name, span) {
                Lookup::Found(m) => break Some(m),
                Lookup::Ambiguous => {
                    self.unchecked_args(args);
                    return Ty::ERROR;
                }
                Lookup::NotFound => {}
            }
            // `10.div_ceil(3)`: a literal whose type is still open is an
            // `Int` or a `Float`.
            let number = match self.infer.var_kind(self.infer.shallow(recv)) {
                Some(VarKind::Int) => Some(Ty::INT),
                Some(VarKind::Float) => Some(Ty::scalar(Scalar::Float64)),
                _ => None,
            };
            if let Some(t) = number
                && self.method(t, &name).is_some()
                && self.infer.unify(recv, t)
            {
                recv = t;
                continue;
            }
            match self.step_through(through, recv) {
                Some(t) => recv = t,
                None => break None,
            }
        };
        match found {
            Some(Method {
                sig,
                map,
                extra,
                from,
            }) => {
                self.takes_receiver = sig.receiver == Some(Receiver::Own);
                self.system_use(node, span, &sig);
                if sig.receiver.is_none() && !self.is_unit_with(recv_node, &name) {
                    let shown = crate::display(self.db, self.infer.resolve(recv));
                    let msg = format!("`{name}` has no `self`, so it isn't called on a value");
                    let d = Diagnostic::error(codes::E0204, span, msg);
                    self.push(d.help(format!(
                        "write the type before the dot: `{shown}.{name}(…)`"
                    )));
                }
                if sig.receiver == Some(Receiver::Mut) {
                    // After `?.`, the value in the `Option` can be a shared one.
                    let inside = self.through.iter().find(|t| t.0 == strip(through).id());
                    match inside.and_then(|t| t.2) {
                        Some(ty) if through.id() != recv_node.id() => self.shared(recv_node, ty),
                        _ => self.check_root_mutable(recv_node),
                    }
                }
                let mut res = Res::Fn {
                    sig,
                    map,
                    name,
                    extra,
                    from,
                };
                if let Some(g) = explicit {
                    let tys = self.explicit_args(g);
                    res = self.apply_type_args(res, &tys, span);
                }
                self.call_res(node, res, recv_node, args, expected)
            }
            None => {
                // A field holding a function.
                if let Some((item, fields)) = self.struct_fields(recv)
                    && let Some(f) = fields
                        .iter()
                        .find(|f| f.name.as_deref() == Some(name.as_str()))
                        .cloned()
                {
                    self.check_field_visible(&item, &f, span);
                    return self.call_res(node, Res::Value(f.ty), recv_node, args, expected);
                }
                if self.infer.var_kind(recv) == Some(VarKind::Any) {
                    self.args_as(args, None);
                    return self.open_member(&name, span);
                }
                self.unchecked_args(args);
                match private {
                    Some((of, m)) => self.private_method(of, &m, span),
                    None => {
                        self.no_method(recv, &name, span);
                    }
                }
                Ty::ERROR
            }
        }
    }

    /// The type arguments of `g`, with where they are written.
    fn explicit_args<'t>(&mut self, g: Node<'t>) -> Vec<(Ty, Node<'t>)> {
        g.child_nodes()
            .filter(|n| n.kind() == K::TYPE_ARGS)
            .flat_map(written_args)
            .map(|n| {
                let ty = self.lower.type_arg(n);
                (self.normalize(ty), n)
            })
            .collect()
    }

    /// Gives the type parameter `var` its written argument.
    fn give_arg(&mut self, of: &str, param: &str, length: bool, var: Ty, arg: (Ty, Node)) {
        let wrong = self.lower.check_arg(of, param, length, arg.0, arg.1);
        let ty = match wrong {
            Some(d) => self.push(d),
            None => arg.0,
        };
        self.infer.unify(var, ty);
    }

    fn unchecked_args(&mut self, args: Option<Node>) {
        // Nothing is known of the parameters' types.
        self.args_as(args, Some(Ty::ERROR));
    }

    pub(crate) fn args_as(&mut self, args: Option<Node>, expected: Option<Ty>) {
        if let Some(a) = args {
            for arg in a.child_nodes().filter(|n| n.kind() == K::ARG) {
                for e in exprs(arg) {
                    self.expr(e, expected);
                }
            }
        }
    }

    /// The arguments of a call: each with its name, when it has one.
    pub(crate) fn arg_nodes<'t>(
        &self,
        args: Option<Node<'t>>,
    ) -> Vec<(Option<syntax::Token<'t>>, Node<'t>)> {
        let Some(a) = args else { return Vec::new() };
        let mut by_name = false;
        a.child_nodes()
            .filter(|n| n.kind() == K::ARG)
            .filter_map(|arg| {
                let toks: Vec<syntax::Token> = arg
                    .children()
                    .filter_map(|c| match c {
                        Element::Token(t) if !t.kind().is_trivia() => Some(t),
                        _ => None,
                    })
                    .collect();
                let named = match toks.as_slice() {
                    [n, c, ..] if c.kind() == K::COLON => Some(*n),
                    _ => None,
                };
                let e = *exprs(arg).first()?;
                by_name |= named.is_some();
                // After an argument with a name, the name of a variable is
                // also that of the parameter: `f(size: 2, most)`.
                let short = by_name && named.is_none() && e.kind() == K::NAME_REF;
                Some((
                    if short {
                        e.tokens().find(|t| !t.kind().is_trivia())
                    } else {
                        named
                    },
                    e,
                ))
            })
            .collect()
    }

    fn call_res(
        &mut self,
        node: Node,
        res: Res,
        callee: Node,
        args: Option<Node>,
        expected: Option<Ty>,
    ) -> Ty {
        let span = self.span(callee);
        let def = self.facts.is_some().then(|| self.def_of(&res)).flatten();
        let def = def.unwrap_or(Def::Value);
        match res {
            Res::Fn {
                sig,
                map,
                name,
                extra,
                from,
            } => {
                let sig = self.through_bounds(sig, &map, &extra, span);
                let ret = subst(&self.infer.pool, sig.ret, &map);
                let ret = self.normalize_open(ret, span);
                // The arguments decide which implementation it comes from.
                if !self.is_projected(ret) {
                    self.hint(ret, expected);
                }
                let params = self.sig_formals(&sig, &map, span);
                let only = self.only_compiling(&sig, &name, span);
                self.not_drop(&sig, &name, span);
                // One error is enough: the arguments may be types.
                let compiling = self.compiling;
                self.compiling |= only;
                self.need_caps(&sig, span, &name);
                let capture = is_of_library(&from) && self.is_capture_fn(&name, ret);
                let captures = is_assertion(&from) && super::assert::CAPTURES.contains(&&*name);
                let mark = self.raised.len();
                let outer = std::mem::replace(&mut self.capturing, capture);
                self.captures = captures;
                let hints = self.hints.len();
                self.expect_defaults(&sig, &map);
                let given = self.match_args(&params, args, &format!("`{name}`"), span);
                self.hints.truncate(hints);
                self.compiling = compiling;
                self.capturing = outer;
                self.comptime_args(&sig, &map, args, span);
                self.check_offset(&from, &map, args, span);
                self.check_entry(&from, args, span);
                if capture {
                    // The failures of the arguments become the `Result`.
                    self.take_raised(mark);
                }
                self.call_bounds(&sig, &map, &extra, &from, &name, span);
                let fails = subst(&self.infer.pool, sig.fails, &map);
                let fails = self.call_fails(fails, span);
                self.raise(fails, span, &name);
                let recv = sig.receiver.map(Convention::from);
                self.note_call(node, def, recv, given, &params, ret);
                self.note_fails(fails);
                self.open_args(node, span, &name, &map);
                self.open_self(self.span(node).hi, span, from.self_ty);
                ret
            }
            Res::Variant {
                enum_ty,
                name,
                fields,
            } => {
                self.hint(enum_ty, expected);
                self.creates(enum_ty, span);
                if fields.is_empty() {
                    return self.err(
                        codes::E0205,
                        span,
                        format!("case `{name}` has no fields: write it without `(…)`"),
                    );
                }
                let params: Vec<Formal> = fields
                    .iter()
                    .enumerate()
                    .map(|(i, f)| Formal {
                        name: f.name.clone().unwrap_or_else(|| i.to_string().into()),
                        conv: Convention::Own,
                        ty: self.normalize_open(f.ty, span),
                        has_default: false,
                    })
                    .collect();
                let given = self.match_args(&params, args, &format!("`{name}`"), span);
                self.note_call(node, def, None, given, &params, enum_ty);
                enum_ty
            }
            Res::TupleStruct { ty, fields, name } => {
                self.check_tuple_visible(ty, &fields, span);
                self.hint(ty, expected);
                self.creates(ty, span);
                let params: Vec<Formal> = fields
                    .iter()
                    .map(|f| Formal {
                        name: f.name.clone().unwrap_or_default(),
                        conv: Convention::Own,
                        ty: self.normalize_open(f.ty, span),
                        has_default: false,
                    })
                    .collect();
                let given = self.match_args(&params, args, &format!("`{name}`"), span);
                self.note_call(node, def, None, given, &params, ty);
                ty
            }
            Res::Type(ty) | Res::Alias { ty, .. } => {
                // `Int(x)`, `Float(n)`: a conversion between numbers.
                if let TyKind::Scalar(s) = self.kind(ty)
                    && (s.is_integer() || s.is_float())
                {
                    let given = self.arg_nodes(args);
                    if given.len() != 1 {
                        let name = callee.text().trim();
                        let msg = format!("`{name}(…)` converts one number, found {}", given.len());
                        self.err(codes::E0203, span, msg);
                    }
                    for (_, e) in given {
                        let from = self.expr(e, None);
                        let number = std_item(self.db, "prelude", "Number");
                        if let Some(number) = number {
                            let number = self.intern(TyKind::Trait(number, Rc::new([])));
                            let note = format!("`{}(…)` converts a number", callee.text().trim());
                            self.require(from, number, self.span(e), Some(note));
                        }
                    }
                    self.note_call(node, Def::Convert, None, vec![0], &[], ty);
                    return ty;
                }
                self.unchecked_args(args);
                if ty == Ty::ERROR {
                    return Ty::ERROR;
                }
                let name = callee.text().trim();
                let msg = format!("the type `{name}` can't be called");
                let has_fields = matches!(self.kind(ty), TyKind::Adt(..))
                    && crate::shape::fields(self.db, ty).is_some_and(|f| !f.is_empty());
                let mut d = Diagnostic::error(codes::E0205, span, msg);
                if has_fields {
                    d = d.help(format!("write its fields by name: `{name} {{ … }}`"));
                }
                self.push(d);
                Ty::ERROR
            }
            Res::Value(t) => match self.kind(t) {
                TyKind::Fn(params, ret, fails) => {
                    let ps: Vec<Formal> = params
                        .iter()
                        .enumerate()
                        .map(|(i, (conv, ty))| Formal {
                            name: i.to_string().into(),
                            conv: *conv,
                            ty: *ty,
                            has_default: false,
                        })
                        .collect();
                    let given = self.match_args(&ps, args, "the function", span);
                    let name = callee.text().trim().to_string();
                    let fails = self.call_fails(fails, span);
                    self.raise(fails, span, &name);
                    self.note_call(node, def, None, given, &ps, ret);
                    self.note_fails(fails);
                    ret
                }
                _ if self.is_open(t) => {
                    self.args_as(args, None);
                    self.open_value("that is called".into(), span)
                }
                _ if self.unknown(t) => {
                    self.unchecked_args(args);
                    Ty::ERROR
                }
                _ => {
                    self.unchecked_args(args);
                    let what = match self.infer.var_kind(t) {
                        Some(VarKind::Int) => "`Int`".to_string(),
                        Some(VarKind::Float) => "`Float`".to_string(),
                        _ => self.show(t),
                    };
                    let name = callee.text().trim().to_string();
                    self.err(
                        codes::E0205,
                        span,
                        format!("`{name}` has type {what}, not a function type"),
                    )
                }
            },
            Res::Module(..) | Res::Trait(..) => {
                self.unchecked_args(args);
                let what = if matches!(res, Res::Trait(..)) {
                    "trait"
                } else {
                    "module"
                };
                let msg = format!("the {what} `{}` can't be called", callee.text().trim());
                self.err(codes::E0205, span, msg)
            }
            Res::Silent => {
                self.unchecked_args(args);
                Ty::ERROR
            }
        }
    }

    /// Lets the expected type decide variables of `ty`, when it can. `Never`
    /// says nothing about the expected type: in `if c { 1 } else { panic("") }`
    /// the other branch decides it.
    fn hint(&mut self, ty: Ty, expected: Option<Ty>) {
        if matches!(self.kind(ty), TyKind::Never) {
            return;
        }
        if let Some(e) = expected {
            let snap = self.infer.snapshot();
            if !self.infer.unify(ty, e) {
                self.infer.rollback(snap);
            }
        }
    }

    /// Matches arguments to parameters (`E0203`) and checks each.
    /// Returns the number of the parameter of each argument.
    fn match_args(
        &mut self,
        params: &[Formal],
        args: Option<Node>,
        what: &str,
        span: Span,
    ) -> Vec<u32> {
        // Not those of the calls inside the arguments.
        let captures = std::mem::take(&mut self.captures);
        let mut numbers = Vec::new();
        let args = self.arg_nodes(args);
        let mut given = vec![false; params.len()];
        let mut next = 0;
        let mut by_name = false;
        for (name, e) in args {
            if name.is_none() && by_name {
                let msg = "an argument without a name comes after one with a name";
                let d = Diagnostic::error(codes::E0203, self.span(e), msg).help(
                    "give the arguments without names first, or write the name: `name: value`",
                );
                self.push(d);
                self.expr(e, None);
                // Which parameters are missing can't be said.
                given.fill(true);
                break;
            }
            by_name |= name.is_some();
            let index = match name {
                Some(n) => match params.iter().position(|p| *p.name == *n.text()) {
                    Some(i) => i,
                    None => {
                        let span = self.token_span(n);
                        let mut d = Diagnostic::error(
                            codes::E0203,
                            span,
                            format!("{what} has no parameter `{}`", n.text()),
                        );
                        if span == self.span(e) {
                            d = d
                                .note("after an argument with a name, a variable stands for the parameter with its name")
                                .help("write the name of the parameter: `name: value`");
                        } else if let Some(s) =
                            resolve::manifest::closest(n.text(), params.iter().map(|p| &*p.name))
                        {
                            d = d.help(format!("did you mean `{s}`?"));
                        }
                        self.push(d);
                        self.expr(e, None);
                        continue;
                    }
                },
                None => {
                    while next < params.len() && given[next] {
                        next += 1;
                    }
                    if next >= params.len() {
                        let n = params.len();
                        let msg = format!(
                            "{what} takes {n} argument{}, found more",
                            if n == 1 { "" } else { "s" }
                        );
                        self.err(codes::E0203, self.span(e), msg);
                        self.expr(e, None);
                        continue;
                    }
                    next
                }
            };
            if given[index] {
                let msg = format!("parameter `{}` is given twice", params[index].name);
                self.err(codes::E0203, self.span(e), msg);
            }
            given[index] = true;
            if self.facts.is_some() {
                numbers.push(index as u32);
            }
            if captures && e.kind() == K::CALL_EXPR {
                let want = params[index].ty;
                let found = self.captured(e, Some(want));
                self.coerce(found, want, self.span(e));
                continue;
            }
            let (e, changes) = self.passed(e, &params[index]);
            match params[index].conv {
                Convention::Own => self.check(e, params[index].ty),
                Convention::Mut => self.check_mut(e, params[index].ty),
                Convention::Read => self.check_read(e, params[index].ty),
            };
            if changes {
                self.check_root_mutable(e);
            }
        }
        let missing: Vec<&Rc<str>> = params
            .iter()
            .zip(&given)
            .filter(|(p, g)| !**g && !p.has_default)
            .map(|(p, _)| &p.name)
            .collect();
        if let Some(first) = missing.first() {
            let msg = if first.parse::<usize>().is_ok() {
                format!(
                    "{what} takes {} argument{}, found fewer",
                    params.len(),
                    if params.len() == 1 { "" } else { "s" }
                )
            } else {
                format!("missing argument `{first}` in the call of {what}")
            };
            self.err(codes::E0203, span, msg);
        }
        numbers
    }

    /// Records a call.
    fn note_call(
        &mut self,
        node: Node,
        callee: Def,
        recv: Option<Convention>,
        args: Vec<u32>,
        params: &[Formal],
        ret: Ty,
    ) {
        if let Some(f) = &mut self.facts {
            let call = CallFact {
                callee,
                recv,
                args,
                params: params.iter().map(|p| (p.conv, p.ty)).collect(),
                ret,
                fails: Ty::NEVER,
            };
            f.calls.push((node.id(), call));
        }
    }

    /// Records the error set of the call recorded last.
    fn note_fails(&mut self, fails: Ty) {
        if let Some(c) = self.facts.as_mut().and_then(|f| f.calls.last_mut()) {
            c.1.fails = fails;
        }
    }

    /// The parameters of a signature, as a call sees them.
    fn sig_formals(&mut self, sig: &FnSig, map: &[(Rc<str>, Ty)], span: Span) -> Vec<Formal> {
        let mut out = Vec::with_capacity(sig.params.len());
        for p in &sig.params {
            let ty = subst(&self.infer.pool, p.ty, map);
            out.push(Formal {
                name: p.name.clone(),
                conv: p.passing(),
                ty: self.normalize_open(ty, span),
                has_default: p.has_default,
            });
        }
        out
    }

    /// Checks that `arg` is written as its parameter wants: `&place` for a
    /// `mut` parameter and no `&` for others (`E0211`), with a place that
    /// can change (`E0120`), which the caller checks when the second result
    /// is true. Returns the expression without the `&`.
    fn passed<'t>(&mut self, arg: Node<'t>, to: &Formal) -> (Node<'t>, bool) {
        let amp = is_lent(arg);
        let inner = match exprs(arg).first() {
            Some(e) if amp => *e,
            _ => arg,
        };
        // The parameters of tuple fields and function types have no name.
        let param = if to.name.starts_with(|c: char| c.is_ascii_digit()) || to.name.is_empty() {
            "the parameter".to_string()
        } else {
            format!("parameter `{}`", to.name)
        };
        let text = inner.text().trim().to_string();
        let is_place = super::place_root(inner).is_some();
        let span = self.span(arg);
        if to.conv != Convention::Mut {
            if amp {
                let msg = format!("{param} isn't `mut`, so its argument has no `&`");
                self.push(
                    Diagnostic::error(codes::E0211, span, msg).help(format!("write `{text}`")),
                );
            }
        } else if !is_place {
            let msg = format!("{param} is `mut`: its argument must be a variable or a part of one");
            self.push(
                Diagnostic::error(codes::E0211, span, msg)
                    .help("store the value in a `mut` variable, and pass that with `&`"),
            );
        } else if amp {
            return (inner, true);
        } else {
            let msg = format!("{param} is `mut`: its argument is written with `&`");
            self.push(Diagnostic::error(codes::E0211, span, msg).help(format!("write `&{text}`")));
        }
        (inner, false)
    }

    /// `match &place` and `&place is …`: the arms can change `place`, so it
    /// has to be one (`E0211`) that can change (`E0120`). Its value may turn
    /// out to be shared only in a later arm: the result says whether to look
    /// again.
    fn check_matched(&mut self, place: Node) -> bool {
        if let Some(ty) = self.matched_shared.take() {
            self.shared(place, ty);
            return false;
        }
        if super::place_root(place).is_some() {
            let before = self.diags.len();
            self.check_root_mutable(place);
            return self.diags.len() == before;
        }
        let msg = "`&` is written before a variable or a part of one";
        let d = Diagnostic::error(codes::E0211, self.span(place), msg);
        self.push(d.help("match the value without `&`: a name `mut x` in a pattern then owns it"));
        false
    }

    // ----- `?.` -----

    /// `base?.name` or `base?.name(args)`: `none` when `base` is, and `some`
    /// of the field or result otherwise, not nested.
    fn opt_field(&mut self, node: Node, args: Option<Node>) -> Ty {
        let Some(base) = exprs(node).first().copied() else {
            return Ty::ERROR;
        };
        let Some(name_tok) = member(node) else {
            return Ty::ERROR;
        };
        let (base_ty, entry) = self.look_at(base);
        let inner = match self.as_lang(base_ty, "Option") {
            Some(args) => args[0],
            None if self.infer.var_kind(base_ty) == Some(VarKind::Any) => {
                self.args_as(args, None);
                let which = format!("before `?.{}`", name_tok.text());
                return self.open_value(which, self.token_span(name_tok));
            }
            None if self.unknown(base_ty) => {
                self.unchecked_args(args);
                return Ty::ERROR;
            }
            None => {
                self.unchecked_args(args);
                let msg = format!("`?.` needs an `Option`, found {}", self.show(base_ty));
                return self.err(codes::E0201, self.token_span(name_tok), msg);
            }
        };
        let name = name_tok.text().to_string();
        let span = self.token_span(name_tok);
        self.takes_receiver = false;
        let t = match args {
            Some(_) => self.method_call(node, inner, (base, node), name_tok, None, args, None),
            None => {
                self.noted = None;
                let t = self.field_of(node, inner, &name, span);
                if let Some(d) = self.noted.take() {
                    self.note_def(node, d);
                }
                t
            }
        };
        if let Some(v) = entry {
            // What isn't copied implicitly has to be given away.
            let given = match args {
                Some(_) => self.takes_receiver,
                None => {
                    let t = self.infer.resolve(t);
                    !is_plain(self.db, t, &self.bounds) && !is_counted(self.db, t, &self.bounds)
                }
            };
            if given {
                self.copies_entry(base, v);
            }
        }
        if self.as_lang(t, "Option").is_some()
            || self.unknown(t) && self.infer.var_kind(t).is_none() && t == Ty::ERROR
        {
            return t;
        }
        self.lang_ty("Option", &[t])
    }

    // ----- cases, structs and collections -----

    /// `.embed_file("…")` after `comptime` (`E1309`).
    fn embed_file(&mut self, node: Node) -> Ty {
        let Some(embed) = resolve::embed::embed(node) else {
            return Ty::ERROR;
        };
        if let Err(d) = crate::embed::contents(self.db, self.lower.file, node) {
            self.push(*d);
        }
        self.lang_ty(if embed.text { "Str" } else { "Bytes" }, &[])
    }

    fn variant_expr(&mut self, node: Node, expected: Option<Ty>) -> Ty {
        if self.embed == Some(node.id()) {
            return self.embed_file(node);
        }
        let Some(name_tok) = member(node) else {
            return Ty::ERROR;
        };
        let name = name_tok.text().to_string();
        let span = self.token_span(name_tok);
        let args = node.child_nodes().find(|n| n.kind() == K::ARG_LIST);
        let Some(e) = expected.map(|e| self.infer.shallow(e)) else {
            return self.open_variant(&name, args, span);
        };
        if self.unknown(e) {
            if self.infer.var_kind(e).is_some() {
                return self.open_variant(&name, args, span);
            }
            self.unchecked_args(args);
            return Ty::ERROR;
        }
        // `.Case` where an `Option<Variant>` is expected.
        let target = match self.as_lang(e, "Option") {
            Some(a) if self.variant_of(e, &name).is_none() => a[0],
            _ => e,
        };
        match self.variant_of(target, &name) {
            Some(res) => match (&res, args) {
                (
                    Res::Variant {
                        enum_ty, fields, ..
                    },
                    None,
                ) => {
                    if !fields.is_empty() {
                        let msg = format!("case `{name}` has fields: write `.{name}(…)`");
                        return self.err(codes::E0201, span, msg);
                    }
                    if let Some(d) = self.def_of(&res) {
                        self.note_def(node, d);
                    }
                    self.creates(*enum_ty, self.span(node));
                    *enum_ty
                }
                _ => self.call_res(node, res, node, args, Some(target)),
            },
            None => {
                self.unchecked_args(args);
                if let TyKind::Adt(item, _) = self.kind(target)
                    && let SigKind::Enum(variants) = &self.db.get::<ItemSignature>(&item).kind
                {
                    let mut d = Diagnostic::error(
                        codes::E0204,
                        span,
                        format!("no case `{name}` on `{}`", item.name),
                    );
                    if let Some(s) =
                        resolve::manifest::closest(&name, variants.iter().map(|v| &*v.name))
                    {
                        d = d.help(format!("did you mean `{s}`?"));
                    }
                    return self.push(d);
                }
                if self.like_comptime_fn(&name) {
                    return self.push(super::undecided::no_comptime_fn(&name, span));
                }
                let msg = format!("`.{name}` needs a variant here, found {}", self.show(e));
                self.err(codes::E0201, span, msg)
            }
        }
    }

    fn list(&mut self, node: Node, expected: Option<Ty>) -> Ty {
        let items = exprs(node);
        let repeat = node
            .children()
            .any(|c| matches!(c, Element::Token(t) if t.kind() == K::SEMI));
        if repeat {
            // `[value; n]`: an array of `n` copies of `value`.
            let [value, count] = items.as_slice() else {
                return Ty::ERROR;
            };
            let before = self.diags.len();
            self.check(*count, Ty::scalar(Scalar::Int64));
            let reported = self.diags.len() > before;
            let len = match self.is_constant(*count) {
                true => self.const_arg(*count, Ty::scalar(Scalar::Int64)),
                false => None,
            };
            let elem_expected = expected.and_then(|e| match self.kind(e) {
                TyKind::Array(t, _) => Some(t),
                _ => None,
            });
            let elem = match elem_expected {
                Some(t) => self.check(*value, t),
                None => self.expr(*value, None),
            };
            if reported {
                return Ty::ERROR;
            }
            let Some(len) = len else {
                let text = count.text().trim().to_string();
                let d = Diagnostic::error(
                    codes::E0410,
                    self.span(*count),
                    format!("`{text}` can't be the length of an array"),
                );
                self.push(d.help(
                    "a length is an integer, a module-level `val`, or a length or `comptime` \
                     parameter; `List.from_fn` makes a list of any length",
                ));
                return Ty::ERROR;
            };
            if let TyKind::Value(ConstVal::Int(n)) = self.kind(len)
                && n < 0
            {
                let text = count.text().trim();
                let d = crate::lengths::negative(text, n, self.span(*count));
                self.push(d);
                return Ty::ERROR;
            }
            if !is_none(*value) {
                self.require_copy(
                    elem,
                    self.span(*value),
                    "`[value; count]` holds copies of the value",
                );
            }
            return self.intern(TyKind::Array(elem, len));
        }
        if expected.is_some_and(|e| self.kind(e) == TyKind::Error) {
            for i in items {
                self.expr(i, None);
            }
            return Ty::ERROR;
        }
        if let Some(e) = expected
            && let TyKind::Array(elem, len) = self.kind(e)
        {
            for i in &items {
                self.check(*i, elem);
            }
            let n = self.intern(TyKind::Value(ConstVal::Int(items.len() as i128)));
            if !self.infer.unify(len, n) {
                let len = self.show(len);
                let len = len.trim_matches('`');
                let msg = format!("expected an array of {len} items, found {}", items.len());
                self.err(codes::E0201, self.span(node), msg);
            }
            return e;
        }
        let elem = match expected.and_then(|e| self.as_lang(e, "List")) {
            Some(a) => a[0],
            None => self.infer.fresh(VarKind::Any),
        };
        for i in items {
            self.check(i, elem);
        }
        self.lang_ty("List", &[elem])
    }

    fn map_lit(&mut self, node: Node, expected: Option<Ty>) -> Ty {
        if expected.is_some_and(|e| self.kind(e) == TyKind::Error) {
            for entry in node.child_nodes().filter(|n| n.kind() == K::MAP_ENTRY) {
                for x in exprs(entry) {
                    self.expr(x, None);
                }
            }
            return Ty::ERROR;
        }
        let (k, v) = match expected.and_then(|e| self.as_lang(e, "Map")) {
            Some(a) => (a[0], a[1]),
            None => (
                self.infer.fresh(VarKind::Any),
                self.infer.fresh(VarKind::Any),
            ),
        };
        let mut first = None;
        for entry in node.child_nodes().filter(|n| n.kind() == K::MAP_ENTRY) {
            let parts = exprs(entry);
            if let [key, value] = parts.as_slice() {
                self.check(*key, k);
                self.check(*value, v);
                first = first.or(Some(*key));
            }
        }
        if let Some(key) = first {
            self.require_hash(k, self.span(key));
        }
        self.lang_ty("Map", &[k, v])
    }

    fn struct_lit(&mut self, node: Node, expected: Option<Ty>) -> Ty {
        let Some(path) = head(node) else {
            return Ty::ERROR;
        };
        let span = self.span(path);
        let res = self.resolve(path, None);
        if let Res::Variant { name, .. } = &res {
            self.unchecked_fields(node);
            let path = path.text().trim().to_string();
            let d = Diagnostic::error(codes::E0124, span, format!("`{path}` is a case, not a struct"))
                .help(format!("a case is built with `(…)`: `{path}(…)`, with `name: value` for named fields of `{name}`"));
            return self.push(d);
        }
        let ty = match res {
            Res::Type(t) => t,
            Res::Silent => {
                self.unchecked_fields(node);
                return Ty::ERROR;
            }
            _ => {
                self.unchecked_fields(node);
                let name = path.text().trim().to_string();
                return self.err(codes::E0124, span, format!("`{name}` isn't a struct"));
            }
        };
        let ty = match expected {
            Some(e) if self.same_item(e, ty) => {
                self.infer.unify(ty, e);
                e
            }
            _ => ty,
        };
        // The library declares `Str` without fields, but `Str {}` isn't one.
        let fields = self.struct_fields(ty);
        let fields = fields.filter(|(_, f)| !f.is_empty() || !self.built_in(ty));
        let Some((item, fields)) = fields else {
            self.unchecked_fields(node);
            if self.unknown(ty) {
                return Ty::ERROR;
            }
            let msg = format!("{} isn't a struct", self.show(ty));
            return self.err(codes::E0124, span, msg);
        };
        self.creates(ty, span);
        self.lit_fields(node, &item.name.clone(), &item, &fields, ty, span);
        ty
    }

    /// The fields of a struct literal, or of a case with named fields:
    /// each known, visible, given once, and every field without a default
    /// given unless there is a spread `..base`.
    fn lit_fields(
        &mut self,
        node: Node,
        owner: &str,
        item: &ItemRef,
        fields: &[Field],
        ty: Ty,
        span: Span,
    ) {
        let mut given: Vec<Rc<str>> = Vec::new();
        let mut spread = false;
        for f in node.child_nodes() {
            match f.kind() {
                K::STRUCT_LIT_FIELD => {
                    let Some(name_tok) = op_token(f) else {
                        continue;
                    };
                    let name: Rc<str> = name_tok.text().into();
                    let fspan = self.token_span(name_tok);
                    let value = exprs(f).first().copied();
                    let Some(field) = fields
                        .iter()
                        .find(|x| x.name.as_deref() == Some(&*name))
                        .cloned()
                    else {
                        let mut d = Diagnostic::error(
                            codes::E0204,
                            fspan,
                            format!("no field `{name}` on `{owner}`"),
                        );
                        if let Some(s) = resolve::manifest::closest(
                            &name,
                            fields.iter().filter_map(|f| f.name.as_deref()),
                        ) {
                            d = d.help(format!("did you mean `{s}`?"));
                        }
                        self.push(d);
                        if let Some(v) = value {
                            self.expr(v, None);
                        }
                        continue;
                    };
                    self.check_field_given(item, &field, fspan);
                    if given.contains(&name) {
                        self.err(
                            codes::E0210,
                            fspan,
                            format!("field `{name}` is given twice"),
                        );
                    }
                    given.push(name.clone());
                    match value {
                        Some(v) => {
                            let want = self.normalize_open(field.ty, fspan);
                            self.check(v, want);
                        }
                        // `T { name }`: the local `name`.
                        None => {
                            let t = match self.lookup_local(&name).cloned() {
                                Some(l) if self.only_running(&l, fspan) => Ty::ERROR,
                                Some(l) => l.ty,
                                None => {
                                    let msg = format!("no value `{name}` in scope");
                                    let d = Diagnostic::error(codes::E0124, fspan, msg);
                                    let d = match self.outside(&name) {
                                        Some(at) => d.secondary(
                                            at,
                                            "not visible in a function declared inside",
                                        ),
                                        None => d,
                                    };
                                    self.push(d)
                                }
                            };
                            self.coerce(t, field.ty, fspan);
                        }
                    }
                }
                K::STRUCT_SPREAD => {
                    spread = true;
                    if let Some(e) = exprs(f).first() {
                        self.check(*e, ty);
                    }
                }
                _ => {}
            }
        }
        if crate::layout::is_overlay(self.db, ty) {
            if spread || given.len() != 1 {
                let msg = format!("a value of `{owner}` is written with exactly one field");
                let d = Diagnostic::error(codes::E0210, span, msg);
                self.push(d.help(
                    "the fields share their place: write one, and assign to the others later",
                ));
            }
            return;
        }
        // Where a field can't be given, it can't be filled in either: no
        // literal can be written.
        let hidden: Vec<&Field> = fields
            .iter()
            .filter(|f| !self.sees_field(item, f.change))
            .collect();
        let is_given = |f: &Field| given.iter().any(|g| Some(&**g) == f.name.as_deref());
        if let Some(f) = hidden.first()
            && !hidden.iter().any(|f| is_given(f))
        {
            self.check_field_given(item, f, span);
        }
        if !spread {
            let missing: Vec<&str> = fields
                .iter()
                .filter(|f| !f.has_default)
                .filter(|f| self.sees_field(item, f.change))
                .filter_map(|f| f.name.as_deref())
                .filter(|n| !given.iter().any(|g| &**g == *n))
                .collect();
            if let Some(m) = missing.first() {
                let msg = if missing.len() == 1 {
                    format!("missing field `{m}` in the literal of `{owner}`")
                } else {
                    let list: Vec<String> = missing.iter().map(|m| format!("`{m}`")).collect();
                    format!(
                        "missing fields {} in the literal of `{owner}`",
                        list.join(", ")
                    )
                };
                self.err(codes::E0210, span, msg);
            }
        }
    }

    fn unchecked_fields(&mut self, node: Node) {
        for f in node.child_nodes() {
            if matches!(f.kind(), K::STRUCT_LIT_FIELD | K::STRUCT_SPREAD) {
                for e in exprs(f) {
                    self.expr(e, None);
                }
            }
        }
    }

    pub(super) fn require_copy(&mut self, ty: Ty, span: Span, note: &str) {
        if let Some(copy) = self.lang_trait("Copy", &[]) {
            self.require(ty, copy, span, Some(note.into()));
        }
    }

    /// A map finds its keys, of type `ty`, by their hashes.
    fn require_hash(&mut self, ty: Ty, span: Span) {
        if let Some(hash) = self.lang_trait("Hash", &[]) {
            let note = "the keys of a map need `Hash`";
            self.require(ty, hash, span, Some(note.into()));
        }
    }

    /// `map[key]` at `node` is a copy of the value, of type `ty`.
    fn copies_entry(&mut self, node: Node, ty: Ty) {
        let note = "`map[key]` gives a copy of the value";
        self.require_copy(ty, self.span(node), note);
    }

    /// The type of `node`, which a pattern or `?.` looks at, and the type of
    /// the values when it is `map[key]`.
    pub(crate) fn look_at(&mut self, node: Node) -> (Ty, Option<Ty>) {
        let before = self.looked_at.replace(strip(node).range());
        let ty = self.expr(node, None);
        self.looked_at = before;
        (ty, self.entry.take())
    }

    /// `pat` is matched with `map[key]` at `node`, whose values have the type
    /// `ty`. A name for the whole `Option` needs a copy: the map has only the
    /// value.
    fn names_entry(&mut self, node: Node, ty: Ty, pat: Node, locals: &[Local], changes: bool) {
        let Some(name) = whole_name(pat, locals) else {
            return;
        };
        if !changes {
            return self.copies_entry(node, ty);
        }
        let msg = format!("`{name}` names an entry that may be missing, so it can't be changed");
        let d = Diagnostic::error(codes::E0120, self.span(pat), msg);
        self.push(d.help(
            "match it with `some(mut v)`; `map[key] = v` adds an entry, and `map.remove(key)` \
             removes one",
        ));
    }

    fn index(&mut self, node: Node) -> Ty {
        let Some(base) = exprs(node).first().copied() else {
            return Ty::ERROR;
        };
        let index = node
            .child_nodes()
            .find(|n| n.kind() == K::ARG_LIST)
            .and_then(|a| a.child_nodes().find(|n| n.kind() == K::ARG))
            .and_then(|a| exprs(a).first().copied());
        // `[9, 3, 5][n]` needs no list on the heap: an array does.
        let repeat = |t: syntax::Token| t.kind() == K::SEMI;
        let items = (base.kind() == K::LIST_EXPR && !base.tokens().any(repeat))
            .then(|| exprs(base).len())
            .filter(|n| *n > 0 && index.is_some_and(|i| i.kind() != K::RANGE_EXPR));
        let array = items.map(|n| {
            let item = self.infer.fresh(VarKind::Any);
            self.infer.pool.array(item, n)
        });
        let base_ty = self.read(base, array);
        let Some(index) = index else { return Ty::ERROR };
        let int = Ty::scalar(Scalar::Int64);
        let is_range = index.kind() == K::RANGE_EXPR;
        let range_of_int = self.lang_ty("Range", &[int]);
        let elem = match self.kind(base_ty) {
            TyKind::Array(t, _) => Some(t),
            _ => self.as_lang(base_ty, "List").map(|a| a[0]),
        };
        if let Some(t) = elem {
            if is_range {
                self.range_index(node, index, range_of_int);
                let note = "a part `xs[a..b]` is a new list, with copies of the items";
                self.require_copy(t, self.span(node), note);
                return self.lang_ty("List", &[t]);
            }
            self.check(index, int);
            return t;
        }
        if let Some(a) = self.as_lang(base_ty, "Map") {
            self.check(index, a[0]);
            self.require_hash(a[0], self.span(index));
            let here = Some(node.range());
            if self.looked_at == here || self.written == here {
                self.entry = Some(a[1]);
            } else {
                self.copies_entry(node, a[1]);
            }
            return self.lang_ty("Option", &[a[1]]);
        }
        if self.as_lang(base_ty, "Str").is_some() && is_range {
            self.range_index(node, index, range_of_int);
            return base_ty;
        }
        if let Some(t) = self.subscript(base_ty, node) {
            return t;
        }
        if !self.unknown(base_ty) {
            self.computed.push(node.id());
        }
        let i = self.expr(index, None);
        let span = self.span(node);
        self.index_call(base_ty, i, span)
    }

    /// The range in `x[a..b]` at `node`. The start and the end can be left
    /// out, and nowhere else (`E0201`).
    fn range_index(&mut self, node: Node, range: Node, ty: Ty) {
        self.computed.push(node.id());
        self.open_range = Some(range.id());
        self.check(range, ty);
        self.open_range = None;
    }

    /// `a..b` and `a..=b`.
    fn range(&mut self, node: Node) -> Ty {
        let parts = exprs(node);
        let of_index = self.open_range.take() == Some(node.id());
        let elem = self.infer.fresh(VarKind::Any);
        for p in &parts {
            self.check(*p, elem);
        }
        let op = |c: &Element, k| matches!(c, Element::Token(t) if t.kind() == k);
        // What stands before the dots is the start.
        let no_end = node.children().filter(|c| !op(c, K::WHITESPACE)).last();
        let no_end = no_end.is_some_and(|c| op(&c, K::DOT2) || op(&c, K::DOT2EQ));
        let inclusive = node.children().any(|c| op(&c, K::DOT2EQ));
        let text = node.text().trim().to_string();
        if no_end && inclusive {
            let msg = format!("`{text}` has no end to include");
            let d = Diagnostic::error(codes::E0201, self.span(node), msg);
            self.push(d.help("write the end after `..=`, or `..` without one"));
        } else if parts.len() < 2 && !of_index {
            let what = match (parts.is_empty(), no_end) {
                (true, _) => "no start and no end",
                (_, true) => "no end",
                _ => "no start",
            };
            let msg =
                format!("`{text}` has {what}, which only an index such as `xs[{text}]` allows");
            let d = Diagnostic::error(codes::E0201, self.span(node), msg);
            self.push(d.help("write both ends of the range"));
        }
        self.lang_ty("Range", &[elem])
    }

    // ----- operators -----

    fn binary(&mut self, node: Node, expected: Option<Ty>) -> Ty {
        let parts = exprs(node);
        let [lhs, rhs] = parts.as_slice() else {
            return Ty::ERROR;
        };
        // `>=` and `>>` are two tokens.
        let op: String = node
            .children()
            .filter_map(|c| match c {
                Element::Token(t) if !t.kind().is_trivia() => Some(t.text()),
                _ => None,
            })
            .collect();
        let bool_ty = Ty::scalar(Scalar::Bool);
        match op.as_str() {
            "&&" => {
                self.lone_cond(node);
                bool_ty
            }
            "||" => {
                self.check(*lhs, bool_ty);
                self.check(*rhs, bool_ty);
                bool_ty
            }
            "??" => {
                // Where nothing uses the value, any type is right.
                let expected = expected.filter(|t| *t != Ty::UNIT);
                let l = self.expr(*lhs, expected.map(|e| self.lang_ty("Option", &[e])));
                match self.as_lang(l, "Option") {
                    Some(a) => {
                        self.check(*rhs, a[0]);
                        a[0]
                    }
                    // `x ?? 3`, where `x` is a parameter of a closure: its
                    // type is found later, and has to be an `Option`.
                    None if self.infer.var_kind(l) == Some(VarKind::Any) => {
                        let inside = self.infer.fresh(VarKind::Any);
                        let option = self.lang_ty("Option", &[inside]);
                        self.infer.unify(l, option);
                        let r = self.expr(*rhs, expected);
                        if !matches!(self.kind(r), TyKind::Never) {
                            self.coerce(r, inside, self.last_span(*rhs));
                        }
                        inside
                    }
                    None if self.unknown(l) => {
                        let r = self.expr(*rhs, expected);
                        if matches!(self.kind(r), TyKind::Never) {
                            Ty::ERROR
                        } else {
                            r
                        }
                    }
                    None => {
                        self.expr(*rhs, None);
                        let msg =
                            format!("`??` needs an `Option` on its left, found {}", self.show(l));
                        self.err(codes::E0201, self.span(*lhs), msg)
                    }
                }
            }
            "==" | "!=" | "<" | "<=" | ">" | ">=" => {
                let l = self.read(*lhs, None);
                if self.is_never(l) {
                    self.read(*rhs, None);
                    return bool_ty;
                }
                self.check_read(*rhs, l);
                let ls = self.infer.shallow(l);
                // Numbers, `Bool` and `Char` compare without a lookup.
                let number = self.infer.var_kind(ls).is_some() && !self.is_open(ls);
                if !number && !matches!(self.kind(ls), TyKind::Scalar(_)) {
                    let span = op_token(node).map_or(self.span(node), |t| self.token_span(t));
                    self.compare(&op, l, span);
                }
                bool_ty
            }
            "in" => {
                let l = self.read(*lhs, None);
                let r = self.read(*rhs, None);
                if !self.is_never(l) {
                    self.contains(l, r, self.span(node));
                }
                bool_ty
            }
            "+" | "-" | "*" | "/" | "%" => {
                // The type that is expected is the one of the result. Only for
                // numbers it is also the one of the left side.
                let l = self.read(*lhs, expected.filter(|t| self.may_be_number(*t)));
                self.arith(&op, l, *rhs, self.span(*rhs))
            }
            "+%" | "-%" | "*%" | "&" | "|" | "^" | "<<" | ">>" => {
                let l = self.read(*lhs, expected.filter(|t| self.may_be_whole(*t)));
                if self.is_never(l) {
                    self.read(*rhs, None);
                    return l;
                }
                self.bits(&op, l, self.span(*lhs), *rhs)
            }
            _ => {
                self.expr(*lhs, None);
                self.expr(*rhs, None);
                Ty::ERROR
            }
        }
    }

    /// Whether an operand of this type leaves before its operator runs. It
    /// fits every type (R0202), so it says nothing about the other operand.
    fn is_never(&self, ty: Ty) -> bool {
        matches!(self.kind(self.infer.shallow(ty)), TyKind::Never)
    }

    /// The type of `l op rhs` for an arithmetic operator.
    pub(crate) fn arith(&mut self, op: &str, l: Ty, rhs: Node, span: Span) -> Ty {
        let l = self.infer.shallow(l);
        let numeric = |c: &Self, t: Ty| match c.kind(t) {
            TyKind::Scalar(s) => s.is_integer() || s.is_float(),
            _ => c.infer.var_kind(t).is_some_and(|k| k != VarKind::Any),
        };
        let duration = Ty::scalar(Scalar::Duration);
        if l == duration {
            if matches!(op, "*" | "/") {
                let r = self.read(rhs, None);
                if op == "/" && self.infer.shallow(r) == duration {
                    return Ty::scalar(Scalar::Float64);
                }
                return if self.unknown(r) || numeric(self, r) {
                    duration
                } else {
                    self.coerce(r, Ty::scalar(Scalar::Int64), span)
                };
            }
            self.check_read(rhs, duration);
            return duration;
        }
        if numeric(self, l) {
            let r = self.read(rhs, Some(l));
            let is_whole = match self.kind(l) {
                TyKind::Scalar(s) => s.is_integer(),
                _ => self.infer.var_kind(l) != Some(VarKind::Float),
            };
            if r == duration && op == "*" && is_whole {
                return duration;
            }
            self.coerce(r, l, span);
            return l;
        }
        if op == "+" && self.as_lang(l, "Str").is_some() {
            self.check_read(rhs, l);
            return l;
        }
        // `price * 0.20`
        let exact = matches!(natural_type(rhs), Some("Int" | "Float"))
            && crate::lower::exact_literal(self.db, &self.kind(l)).is_some();
        let r = self.read(rhs, exact.then_some(l));
        // An operand not yet known takes the type of a number on the other
        // side: `fn(x) => x * 2`.
        if self.infer.var_kind(l) == Some(VarKind::Any) && numeric(self, self.infer.shallow(r)) {
            self.infer.unify(l, r);
            return l;
        }
        self.op_call(op, l, r, span)
    }

    fn prefix(&mut self, node: Node, expected: Option<Ty>) -> Ty {
        let Some(e) = exprs(node).first().copied() else {
            return Ty::ERROR;
        };
        match op_token(node).map(|t| t.kind()) {
            Some(K::BANG) => {
                let b = Ty::scalar(Scalar::Bool);
                self.check(e, b);
                b
            }
            Some(K::MINUS) => {
                let t = self.read(e, expected.filter(|t| self.may_be_number(*t)));
                self.negate_number(node, e);
                match self.kind(t) {
                    // `-1` is a number of its own, which has to fit its type.
                    TyKind::Scalar(s) if s.is_integer() && e.kind() == K::LITERAL => t,
                    _ if self.infer.var_kind(t).is_some() && e.kind() == K::LITERAL => t,
                    _ if self.unknown(t) && self.infer.var_kind(t).is_none() => t,
                    _ => self.neg(t, self.span(node)),
                }
            }
            Some(K::TILDE) => {
                let t = self.read(e, expected.filter(|t| self.may_be_whole(*t)));
                self.whole("~", t, self.span(e))
            }
            Some(K::AMP) => {
                let t = self.expr(e, expected);
                // An argument of a function that isn't known.
                if expected == Some(Ty::ERROR) {
                    return t;
                }
                let msg = "`&` is written only before the argument of a `mut` parameter, \
                           and before a value that is matched";
                let d = Diagnostic::error(codes::E0211, self.span(node), msg);
                self.push(d.help("a borrow can't be kept in a variable or returned"));
                t
            }
            _ => self.expr(e, expected),
        }
    }

    /// Checks a condition that no block follows. The names that it binds end
    /// with it, and follow the same rules as others.
    fn lone_cond(&mut self, node: Node) {
        let locals = self.cond(node);
        self.scopes.push(Vec::new());
        self.declare_all(locals);
        self.scopes.pop();
    }

    /// Checks a condition, and returns the names its `is` tests bind where
    /// it is true (`https://github.com/tsootr/reference/blob/main/expressions.md`, pattern tests).
    pub(crate) fn cond(&mut self, node: Node) -> Vec<Local> {
        let bool_ty = Ty::scalar(Scalar::Bool);
        match node.kind() {
            K::PAREN_EXPR => match exprs(node).first() {
                Some(e) => self.cond(*e),
                None => Vec::new(),
            },
            // `try e is p` reads as `(try e) is p`.
            K::TRY_EXPR if exprs(node).first().is_some_and(|e| e.kind() == K::IS_EXPR) => {
                let is = exprs(node)[0];
                let Some(e) = exprs(is).first().copied() else {
                    return Vec::new();
                };
                self.effect_in_contract(self.span(node), "uses `try`");
                let (found, raised) = self.failing(e, None);
                let t = self.tried(node, found, raised);
                match is.child_nodes().find(|n| super::pat::is_pat(n.kind())) {
                    Some(p) => self.test(p, t, LocalKind::Part(true)).1,
                    None => Vec::new(),
                }
            }
            K::IS_EXPR => {
                let Some(e) = exprs(node).first().copied() else {
                    return Vec::new();
                };
                let (e, changes) = match exprs(e).first() {
                    Some(place) if is_lent(e) => (*place, true),
                    _ => (e, false),
                };
                let (t, entry) = self.look_at(e);
                let pat = node.child_nodes().find(|n| super::pat::is_pat(n.kind()));
                let Some(p) = pat else { return Vec::new() };
                self.matched_shared = None;
                self.pat_use = if changes { PatUse::Lent } else { PatUse::After };
                self.in_place = changes;
                let (_, locals) = self.test(p, t, LocalKind::Part(changes));
                self.in_place = false;
                self.pat_use = PatUse::After;
                if changes {
                    self.check_matched(e);
                }
                if let Some(ty) = entry {
                    self.names_entry(e, ty, p, &locals, changes);
                }
                locals
            }
            K::BIN_EXPR
                if node
                    .children()
                    .any(|c| matches!(c, Element::Token(t) if t.kind() == K::AMP2)) =>
            {
                let parts = exprs(node);
                let [l, r] = parts.as_slice() else {
                    return Vec::new();
                };
                let mut left = self.cond(*l);
                self.scopes.push(left.clone());
                let right = self.cond(*r);
                self.scopes.pop();
                left.extend(right);
                left
            }
            _ => {
                self.check(node, bool_ty);
                Vec::new()
            }
        }
    }

    // ----- control flow -----

    fn if_expr(&mut self, node: Node, expected: Option<Ty>) -> Ty {
        let parts: Vec<Node> = node.child_nodes().collect();
        let Some(cond) = parts.first().copied() else {
            return Ty::ERROR;
        };
        let locals = self.cond(cond);
        let then = parts.iter().skip(1).find(|n| n.kind() == K::BLOCK).copied();
        let els = parts
            .iter()
            .skip(1)
            .filter(|n| matches!(n.kind(), K::BLOCK | K::IF_EXPR))
            .nth(1)
            .copied();
        let unit = expected.is_some_and(|e| self.infer.shallow(e) == Ty::UNIT);
        let branch_expected = if els.is_none() {
            Some(Ty::UNIT)
        } else {
            expected
        };
        self.scopes.push(Vec::new());
        self.declare_all(locals);
        let then_ty = match then {
            Some(b) => self.block(b, branch_expected),
            None => Ty::ERROR,
        };
        self.pop_scope();
        let Some(els) = els else {
            return Ty::UNIT;
        };
        let target = match expected {
            Some(e) if !unit => Some(e),
            _ if unit => Some(Ty::UNIT),
            _ if matches!(self.kind(then_ty), TyKind::Never) => None,
            _ => Some(then_ty),
        };
        let else_ty = self.expr(els, target);
        match target {
            Some(t) => {
                if !unit {
                    if let Some(b) = then {
                        self.coerce(then_ty, t, self.last_span(b));
                    }
                    self.coerce(else_ty, t, self.last_span(els));
                }
                if matches!(self.kind(then_ty), TyKind::Never)
                    && matches!(self.kind(else_ty), TyKind::Never)
                {
                    Ty::NEVER
                } else {
                    t
                }
            }
            None => else_ty,
        }
    }

    pub(crate) fn last_span(&self, n: Node) -> Span {
        if n.kind() == K::BLOCK
            && let Some(last) = n.child_nodes().last()
        {
            return self.span(last);
        }
        self.span(n)
    }

    fn match_expr(&mut self, node: Node, expected: Option<Ty>) -> Ty {
        let Some(scrutinee) = exprs(node).first().copied() else {
            return Ty::ERROR;
        };
        let (st, entry) = self.look_at(scrutinee);
        let arms: Vec<Node> = node
            .child_nodes()
            .filter(|n| n.kind() == K::MATCH_ARMS)
            .flat_map(|a| a.child_nodes())
            .filter(|n| n.kind() == K::MATCH_ARM)
            .collect();
        let unit = expected.is_some_and(|e| self.infer.shallow(e) == Ty::UNIT);
        let mut target = expected;
        let mut rows = Vec::new();
        let mut sure = true;
        let mut all_never = !arms.is_empty();
        // `match &x` lets the arms change `x`.
        let changes = node
            .children()
            .any(|c| matches!(c, Element::Token(t) if t.kind() == K::AMP));
        self.matched_shared = None;
        let mut unchecked = changes;
        for arm in &arms {
            let Some(p) = arm.child_nodes().find(|n| super::pat::is_pat(n.kind())) else {
                continue;
            };
            self.scopes.push(Vec::new());
            let before = self.diags.len();
            self.guessed = false;
            self.in_place = changes;
            let (pat, locals) = self.arm(p, st, LocalKind::Part(changes));
            self.in_place = false;
            sure &= self.known_since(before);
            if unchecked && (self.matched_shared.is_some() || arm.id() == arms[0].id()) {
                unchecked = self.check_matched(scrutinee);
            }
            if let Some(ty) = entry {
                self.names_entry(scrutinee, ty, p, &locals, changes);
            }
            self.declare_all(locals);
            let guard = arm.child_nodes().find(|n| n.kind() == K::MATCH_GUARD);
            if let Some(g) = guard {
                let gl = match exprs(g).first() {
                    Some(e) => self.cond(*e),
                    None => Vec::new(),
                };
                self.declare_all(gl);
            }
            if sure && !self.can_run(&rows, &pat, st) {
                // One message is enough.
                self.dead_arm(p);
                sure = false;
            }
            rows.push((pat, guard.is_some()));
            if let Some(body) = body_expr(*arm) {
                let t = self.expr(body, target);
                if !matches!(self.kind(t), TyKind::Never) {
                    all_never = false;
                }
                match target {
                    Some(tt) if !unit => {
                        self.coerce(t, tt, self.last_span(body));
                    }
                    Some(_) => {}
                    None if !matches!(self.kind(t), TyKind::Never) => target = Some(t),
                    None => {}
                }
            }
            self.pop_scope();
        }
        let span = op_token(node).map_or(self.span(node), |t| self.token_span(t));
        if let Some(missing) = self.missing(&rows, st) {
            let d = Diagnostic::error(
                codes::E0202,
                span,
                format!("this `match` doesn't cover `{missing}`"),
            )
            .help("add an arm for it, or `_ => …` for every remaining case");
            self.push(d);
        }
        if all_never {
            return Ty::NEVER;
        }
        if unit {
            return Ty::UNIT;
        }
        target.unwrap_or(Ty::NEVER)
    }

    fn loop_expr(&mut self, node: Node) -> Ty {
        let kind = match node.kind() {
            K::LOOP_EXPR => LoopKind::Loop,
            K::FOR_EXPR => LoopKind::For,
            _ => LoopKind::While,
        };
        let body = node.child_nodes().filter(|n| n.kind() == K::BLOCK).last();
        self.scopes.push(Vec::new());
        match kind {
            LoopKind::For => {
                let pat = node.child_nodes().find(|n| super::pat::is_pat(n.kind()));
                let iter = super::before_body(node).first().copied();
                let it = iter.map_or(Ty::ERROR, |e| self.read(e, None));
                self.pass_options(node);
                let span = iter.map_or(self.span(node), |e| self.span(e));
                self.noted = None;
                let elem = self.elem_of(it, span);
                if let Some(d) = self.noted.take() {
                    self.note_def(node, d);
                }
                let mutable = node
                    .children()
                    .any(|c| matches!(c, Element::Token(t) if t.kind() == K::MUT_KW));
                let kind = if mutable {
                    LocalKind::Mut
                } else {
                    LocalKind::LoopVar
                };
                let mut lends = false;
                if mutable && let Some(e) = iter {
                    // Other values, and those taken with `own`, give items of
                    // their own.
                    let own = |c| matches!(c, Element::Token(t) if t.kind() == K::OWN_KW);
                    let in_place = matches!(self.kind(self.infer.shallow(it)), TyKind::Array(..))
                        || self.as_lang(it, "List").is_some()
                        || self.as_lang(it, "Map").is_some();
                    if in_place && !node.children().any(own) {
                        lends = true;
                        self.check_root_mutable(e);
                    } else {
                        self.check_not_shared(e);
                    }
                }
                let own = |c| matches!(c, Element::Token(t) if t.kind() == K::OWN_KW);
                if let Some(p) = pat
                    && let Some(kv) = self.as_lang(it, "Map")
                    && !node.children().any(own)
                {
                    self.entry_pat(p, &kv, mutable, span);
                }
                if let Some(p) = pat {
                    self.in_for = true;
                    self.in_place = lends;
                    let (pat_ir, locals) = self.pattern(p, elem, kind);
                    self.in_place = false;
                    self.in_for = false;
                    self.key_pat = None;
                    self.irrefutable(&pat_ir, elem, p, "for");
                    self.declare_all(locals);
                }
            }
            LoopKind::While => {
                if let Some(c) = super::before_body(node).first() {
                    let locals = self.cond(*c);
                    self.declare_all(locals);
                }
            }
            LoopKind::Loop | LoopKind::Defer | LoopKind::Value(_) => {}
        }
        let parallel = |c| matches!(c, Element::Token(t) if t.kind() == K::PARALLEL_KW);
        if node.children().any(parallel) {
            if let Some(b) = body {
                self.passes(node, b);
            }
            self.pop_scope();
            return Ty::UNIT;
        }
        self.push_loop(node, kind);
        if let Some(b) = body {
            self.block(b, Some(Ty::UNIT));
        }
        let ctx = self.loops.pop();
        self.pop_scope();
        match kind {
            LoopKind::Loop => ctx.and_then(|c| c.break_ty).unwrap_or(Ty::NEVER),
            _ => Ty::UNIT,
        }
    }

    /// A loop over a map binds the key and the value where they are. One name
    /// for both needs a pair, which is a copy.
    fn entry_pat(&mut self, p: Node, kv: &[Ty], mutable: bool, span: Span) {
        let mut parts = p.child_nodes().filter(|n| super::pat::is_pat(n.kind()));
        match (p.kind(), parts.next()) {
            (K::WILDCARD_PAT, _) => {}
            (K::TUPLE_PAT, Some(key)) => self.key_pat = Some(key.range()),
            _ if mutable => {
                let msg = "an entry of a map can't be changed as a whole, because of its key";
                let d = Diagnostic::error(codes::E0120, self.span(p), msg);
                self.push(d.help("write `for mut (key, value) in …`, and change the value"));
            }
            _ => {
                let note = "one name for a key and its value is a copy of both; \
                            `for (key, value) in …` copies nothing";
                kv.iter().for_each(|t| self.require_copy(*t, span, note));
            }
        }
    }

    /// The type of the items a `for` loop goes through. `Iterable` is
    /// checked from step 2.6 on; until then the collections of the prelude
    /// are known.
    pub(crate) fn elem_of(&mut self, ty: Ty, span: Span) -> Ty {
        if let TyKind::Array(t, _) = self.kind(ty) {
            return t;
        }
        if let Some(a) = self.as_lang(ty, "List") {
            return a[0];
        }
        if let Some(a) = self.as_lang(ty, "Range") {
            // A loop over integers counts; other ranges are iterators.
            let item = self.infer.shallow(a[0]);
            let counts = match self.kind(item) {
                TyKind::Scalar(s) => s.is_integer(),
                TyKind::Infer(_) => self.infer.var_kind(item) != Some(VarKind::Float),
                TyKind::Error => true,
                _ => false,
            };
            if counts {
                return item;
            }
        }
        if let Some(a) = self.as_lang(ty, "Map") {
            return self.intern(TyKind::Tuple([a[0], a[1]].into()));
        }
        self.iter_item(ty, span)
    }

    /// The body of a task or a `timeout` that is being checked, for messages.
    fn task_body(&self) -> Option<&'static str> {
        match &*self.fn_name {
            "the loop" => Some("a pass of a `parallel for`"),
            "the task" => Some("a task"),
            "the timeout" => Some("the block of a `timeout`"),
            _ => None,
        }
    }

    /// `E0207`: a `break` or a `continue` in `body`.
    fn leaves_a_task(&mut self, word: &str, body: &str, span: Span) -> Ty {
        let msg = format!("`{word}` can't leave {body}");
        let d = Diagnostic::error(codes::E0207, span, msg).help("`return` ends it");
        self.push(d);
        Ty::ERROR
    }

    fn break_expr(&mut self, node: Node) -> Ty {
        let is_break = node.kind() == K::BREAK_EXPR;
        let word = if is_break { "break" } else { "continue" };
        let mut parts = exprs(node);
        // The name after the word: a token in `continue`, an expression in
        // `break`, which may start with a value instead.
        let token = node.children().find_map(|c| match c {
            Element::Token(t) if t.kind() == K::IDENT => Some(t),
            _ => None,
        });
        let name = match (token, parts.first()) {
            (Some(t), _) => Some((t.text(), self.token_span(t))),
            (None, Some(n)) if n.kind() == K::NAME_REF => Some((n.text().trim(), self.span(*n))),
            _ => None,
        };
        let label = name.filter(|(l, _)| self.is_label(l)).map(|(l, _)| l);
        if let Some((name, at)) = name
            && label.is_none()
        {
            // A label of a loop outside the closure or the nested function
            // being checked. A variable may have the same name.
            let inside = if self.outer_labels.iter().any(|l| **l == *name) {
                Some("closure")
            } else if self.lookup_local(name).is_none() && self.labelled_outside(node, name) {
                Some("nested function")
            } else {
                None
            };
            if inside.is_some()
                && let Some(body) = self.task_body()
            {
                let span = op_token(node).map_or(self.span(node), |t| self.token_span(t));
                return self.leaves_a_task(word, body, span);
            }
            if let Some(what) = inside {
                let msg =
                    format!("`{word} {name}` is inside a {what}; it can't leave the loop `{name}`");
                return self.err(codes::E0215, self.span(node), msg);
            }
            if !is_break {
                let msg = format!("no loop around this has the label `{name}`");
                return self.err(codes::E0124, at, msg);
            }
        }
        if label.is_some() && token.is_none() {
            parts.remove(0);
        }
        let value = parts.first().copied();
        let span = op_token(node).map_or(self.span(node), |t| self.token_span(t));
        let index = match label {
            Some(l) => self
                .loops
                .iter()
                .rposition(|c| c.label.as_deref() == Some(l)),
            None => self.loops.len().checked_sub(1),
        };
        let Some(index) = index else {
            if let Some(v) = value {
                self.expr(v, None);
            }
            if let Some(body) = self.task_body() {
                return self.leaves_a_task(word, body, span);
            }
            return self.err(codes::E0207, span, format!("`{word}` outside a loop"));
        };
        if self.loops[index..].iter().any(|l| !l.is_loop()) {
            if let Some(v) = value {
                self.expr(v, None);
            }
            let msg = match self.loops.iter().any(super::LoopCtx::is_loop) {
                true => format!("`{word}` can't leave a `defer`"),
                false => format!("`{word}` outside a loop"),
            };
            return self.err(codes::E0207, span, msg);
        }
        if let Some(v) = value {
            if self.loops[index].kind != LoopKind::Loop {
                self.expr(v, None);
                return self.err(
                    codes::E0207,
                    self.span(v),
                    "a `for` or `while` loop has no value: `break` takes no value here",
                );
            }
            if let Some(bt) = self.loops[index].break_ty {
                self.check(v, bt);
                return Ty::NEVER;
            }
            let t = self.expr(v, None);
            match self.loops[index].break_ty {
                // A `break` inside `v` gave the loop its type.
                Some(bt) => {
                    self.coerce(t, bt, self.span(v));
                }
                None if matches!(self.kind(t), TyKind::Never) => {}
                None => self.loops[index].break_ty = Some(t),
            }
        } else if is_break && self.loops[index].kind == LoopKind::Loop {
            match self.loops[index].break_ty {
                Some(bt) => {
                    self.coerce(Ty::UNIT, bt, span);
                }
                None => self.loops[index].break_ty = Some(Ty::UNIT),
            }
        }
        Ty::NEVER
    }
}

/// Whether `kind` is the type `Type` of the prelude.
fn is_reflected(kind: &TyKind) -> bool {
    matches!(kind, TyKind::Adt(i, _) if i.pkg == resolve::Pkg::Std && &*i.name == "Type")
}
