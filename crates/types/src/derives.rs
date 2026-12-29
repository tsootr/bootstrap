//! Derives written in Tsootr: where they are used, the attributes they read,
//! and the checks of both (`https://github.com/tsootr/reference/blob/main/attributes.md`, derives).

use crate::attrs::find_derive;
use crate::body::{Ctx, merge};
use crate::check::BodyResult;
use crate::check::is_expr_node;
use crate::fnref::FnRef;
use crate::lower::{Expect, Lower, is_type_node, type_child};
use crate::signature::{FnSig, ItemSignature, SigKind};
use crate::traits::derive_names;
use crate::ty::{ItemRef, Ty, TyKind, pool};
use base::diag::{DiagId, Diagnostic, codes};
use base::source::{FileId, Span};
use db::{Db, Query};
use resolve::{Binding, FileScopeQuery, ParseFile, Pkg};
use std::rc::Rc;
use syntax::{Element, Node, SyntaxKind as K, literal};

/// The derives that are built into the compiler.
pub(crate) const BUILT_IN: &[&str] = &[
    "Copy", "Debug", "Default", "Eq", "Error", "Hash", "Ord", "Plain", "Show",
];

/// `@derive(Columns)` on a type, where `Columns` is written in Tsootr.
#[derive(Clone, Debug)]
pub struct Use {
    /// The type or trait that it is written on.
    pub on: ItemRef,
    /// The name of the derive, and where the attribute says it.
    pub derive: Rc<str>,
    pub span: Span,
    /// The declaration of the derive.
    pub home: FileId,
    pub decl: u32,
}

/// The derives written in Tsootr that the types of a file use, in order.
pub fn uses(db: &Db, file: FileId) -> Vec<Use> {
    let parsed = db.get::<ParseFile>(&file);
    let mut out = Vec::new();
    for node in parsed.parse.root().child_nodes() {
        if !matches!(node.kind(), K::STRUCT_DECL | K::ENUM_DECL | K::TRAIT_DECL) {
            continue;
        }
        let names = derive_names(file, node);
        let found = names.into_iter().filter_map(|(name, span)| {
            let (home, decl) = find_derive(db, file, &name)?;
            Some((name, span, home, decl))
        });
        for (derive, span, home, decl) in found.collect::<Vec<_>>() {
            let owner = Lower::new(db, file).scope.owner;
            let Some((owner, name)) = owner.zip(crate::builtins::item_name(node)) else {
                continue;
            };
            out.push(Use {
                on: ItemRef {
                    pkg: owner.pkg,
                    module: owner.module,
                    name: name.text().into(),
                },
                derive: derive.into(),
                span,
                home,
                decl,
            });
        }
    }
    out
}

/// Query: whether a file uses a derive written in Tsootr.
#[derive(Debug)]
pub struct UsesDerives;
impl Query for UsesDerives {
    type Key = FileId;
    type Value = bool;
    const NAME: &'static str = "uses_derives";
    const VIEWS: bool = false;

    fn execute(db: &Db, file: &FileId) -> bool {
        !uses(db, *file).is_empty()
    }
}

/// An attribute that a derive declares.
#[derive(Clone, Debug)]
pub struct Declared {
    pub name: Rc<str>,
    pub ty: Ty,
    pub home: FileId,
    pub span: Span,
    /// The expression of the default value.
    pub default: Option<u32>,
}

/// The arguments of `ty` when it is the type `name` of the prelude.
pub(crate) fn prelude_args(db: &Db, ty: Ty, name: &str) -> Option<Rc<[Ty]>> {
    match pool(db).kind(ty) {
        TyKind::Adt(i, args) if i.pkg == Pkg::Std && &*i.name == name => Some(args),
        _ => None,
    }
}

/// The attributes that the derive `decl` of the file `home` declares.
pub fn declared(db: &Db, home: FileId, decl: u32) -> Vec<Declared> {
    read_clause(db, home, decl).0
}

fn read_clause(db: &Db, home: FileId, decl: u32) -> (Vec<Declared>, Vec<Diagnostic>) {
    let parsed = db.get::<ParseFile>(&home);
    let mut l = Lower::in_body(db, home);
    let clause = parsed.parse.node(decl);
    let clause = clause.child_nodes().filter(|n| n.kind() == K::DERIVE_ATTRS);
    let fields = clause.flat_map(|a| a.child_nodes());
    let found = fields
        .filter(|f| f.kind() == K::FIELD)
        .filter_map(|f| {
            Some(Declared {
                name: crate::builtins::item_name(f)?.text().into(),
                ty: type_child(f).map_or(Ty::ERROR, |t| l.lower(t, Expect::Type)),
                home,
                span: Span::new(home, f.range().0, f.range().1),
                default: f.child_nodes().find(|n| is_expr_node(*n)).map(Node::id),
            })
        })
        .collect();
    (found, l.diagnostics)
}

/// A part of a declaration that has attributes of its own.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Place {
    pub variant: Option<u32>,
    pub field: Option<u32>,
}

/// The node of a part of the declaration `node`.
pub fn node_at<'t>(node: Node<'t>, place: Place) -> Option<Node<'t>> {
    let mut all = places(node).into_iter();
    all.find(|(p, _)| *p == place).map(|(_, n)| n)
}

/// Every part of a declaration, and the declaration itself.
fn places<'t>(node: Node<'t>) -> Vec<(Place, Node<'t>)> {
    fn fields<'t>(of: Node<'t>, variant: Option<u32>, out: &mut Vec<(Place, Node<'t>)>) {
        let lists = of.child_nodes().filter(|n| {
            matches!(
                n.kind(),
                K::FIELD_LIST | K::VARIANT_FIELDS | K::TUPLE_FIELDS
            )
        });
        let all = lists.flat_map(|l| l.child_nodes());
        // The fields of a tuple struct are only types.
        let is_field = |k: K| matches!(k, K::FIELD | K::VARIANT_FIELD) || is_type_node(k);
        let all = all.filter(|n| is_field(n.kind()));
        for (n, i) in all.zip(0..) {
            let field = Some(i);
            out.push((Place { variant, field }, n));
        }
    }
    let mut out = vec![(Place::default(), node)];
    fields(node, None, &mut out);
    let lists = node.child_nodes().filter(|n| n.kind() == K::VARIANT_LIST);
    let variants = lists.flat_map(|l| l.child_nodes());
    for (v, i) in variants.filter(|v| v.kind() == K::VARIANT).zip(0..) {
        let variant = Some(i);
        out.push((
            Place {
                variant,
                field: None,
            },
            v,
        ));
        fields(v, variant, &mut out);
    }
    out
}

/// The attribute `name` written on a declaration.
pub fn attribute<'t>(on: Node<'t>, name: &str) -> Option<Node<'t>> {
    let direct = on.child_nodes().flat_map(|c| match c.kind() {
        K::ATTRIBUTE => vec![c],
        K::ATTRIBUTE_BLOCK => c.child_nodes().collect(),
        _ => Vec::new(),
    });
    let mut all = direct.filter(|a| a.kind() == K::ATTRIBUTE);
    all.find(|a| {
        let mut words = a.children().filter_map(|c| match c {
            Element::Token(t) if t.kind() == K::IDENT || t.kind().is_keyword() => Some(t),
            _ => None,
        });
        words.next().is_some_and(|t| t.text() == name)
    })
}

/// How the value of an attribute is written.
#[derive(Clone, Copy, Debug)]
pub enum Written<'t> {
    /// `@skip`
    Flag,
    /// `@column("x")`, or `column: "x"` in a block.
    Value(Node<'t>),
    /// Several values, or values with names.
    Several(Node<'t>),
}

pub fn written(attr: Node) -> Written {
    if let Some(v) = attr.child_nodes().find(|n| is_expr_node(*n)) {
        return Written::Value(v);
    }
    match named_values(attr).as_slice() {
        [] => Written::Flag,
        [one] if one.name.is_none() => one.value.map_or(Written::Flag, Written::Value),
        _ => Written::Several(attr),
    }
}

/// One of the values of an attribute: `short: 'p'`, or `"x"` without a name.
#[derive(Clone, Copy, Debug)]
pub struct AttrValue<'t> {
    pub name: Option<&'t str>,
    pub value: Option<Node<'t>>,
    pub node: Node<'t>,
}

fn named_values<'t>(attr: Node<'t>) -> Vec<AttrValue<'t>> {
    let args = attr.child_nodes().filter(|n| n.kind() == K::ATTR_ARG);
    args.map(|node| {
        let mut tokens = node.children().filter_map(|c| match c {
            Element::Token(t) if !t.kind().is_trivia() => Some(t),
            _ => None,
        });
        let first = tokens.next();
        let named = tokens.next().is_some_and(|t| t.kind() == K::COLON);
        AttrValue {
            name: first.filter(|_| named).map(|t| t.text()),
            value: node.child_nodes().find(|n| is_expr_node(*n)),
            node,
        }
    })
    .collect()
}

/// The values of an attribute whose type is a struct, by the name of the
/// field. A name alone has no value: it means `true`.
pub fn struct_values<'t>(attr: Node<'t>) -> Vec<AttrValue<'t>> {
    let mut all = named_values(attr);
    for a in &mut all {
        if a.name.is_none()
            && let Some(v) = a.value.filter(|v| v.kind() == K::NAME_REF)
        {
            a.name = Some(v.text().trim());
            a.value = None;
        }
    }
    all
}

/// What the type of an attribute asks for.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Wants {
    /// The name of a field.
    Field,
    /// The name of a field, for an attribute of the type `Option<Field>`.
    MaybeField,
    /// The names of fields.
    Fields,
    /// A value of the type inside `Option`.
    Inside(Ty),
    /// Values for the fields of a struct.
    Struct(ItemRef),
    Value(Ty),
}

pub fn wants(db: &Db, ty: Ty) -> Wants {
    let is_field = |t: Ty| prelude_args(db, t, "Field").is_some();
    if is_field(ty) {
        return Wants::Field;
    }
    match (
        prelude_args(db, ty, "List").as_deref(),
        prelude_args(db, ty, "Option").as_deref(),
    ) {
        (Some([t]), _) if is_field(*t) => Wants::Fields,
        (_, Some([t])) if is_field(*t) => Wants::MaybeField,
        (_, Some([t])) => Wants::Inside(*t),
        _ => match pool(db).kind(ty) {
            TyKind::Adt(item, _) if has_named_fields(db, &item) => Wants::Struct(item),
            _ => Wants::Value(ty),
        },
    }
}

/// Whether `item` is a struct with named fields that code can write: not one
/// of the prelude, such as `Range`.
fn has_named_fields(db: &Db, item: &ItemRef) -> bool {
    let prelude = crate::lower::prelude_module(db, "discard");
    let own = item.pkg != Pkg::Std || Some(item.module) != prelude;
    let sig = own.then(|| db.get::<ItemSignature>(item));
    matches!(sig.as_ref().map(|s| &s.kind), Some(SigKind::Struct(fields))
        if fields.first().is_some_and(|f| f.name.is_some()))
}

/// The names in the value of an attribute that names fields.
pub fn field_names(value: Node) -> Vec<Node> {
    match value.kind() {
        K::LIST_EXPR => value.child_nodes().filter(|n| is_expr_node(*n)).collect(),
        _ => vec![value],
    }
}

/// The names of the fields that an attribute at `place` can name, with the
/// place of each.
pub fn fields_near(decl: Node, place: Place) -> Vec<(String, Place)> {
    let near = places(decl)
        .into_iter()
        .filter(|(p, _)| p.variant == place.variant && p.field.is_some());
    near.map(|(p, n)| {
        let name = n.children().find_map(|c| match c {
            Element::Token(t) if t.kind() == K::IDENT => Some(t.text().to_string()),
            _ => None,
        });
        let number = p.field.map_or(String::new(), |i| i.to_string());
        (name.unwrap_or(number), p)
    })
    .collect()
}

/// The signature of a body that gives a value.
fn value_sig(ty: Ty, span: Span) -> FnSig {
    let mut sig = FnSig::of_value("the attribute".into(), ty, span);
    sig.comptime = true;
    sig
}

/// Checks `value` as a constant of type `ty`, a body of its own.
fn check_value(cx: &Ctx, value: Node, ty: Ty, out: &mut BodyResult) -> Vec<Diagnostic> {
    let (lo, hi) = value.range();
    let sig = value_sig(ty, Span::new(cx.file, lo, hi));
    let func = FnRef::At {
        file: cx.file,
        node: value.id(),
    };
    let c = cx.checker(&func, value, Some(&sig), ty);
    let mut r = c.as_constant().check_value(value, Some(ty), &[], None);
    let found = std::mem::take(&mut r.diagnostics);
    merge(out, r);
    found
}

/// Whether `name` means a derive of the compiler.
fn built_in(cx: &Ctx, name: &str) -> bool {
    let l = Lower::in_body(cx.db, cx.file);
    matches!(crate::traits::derived_trait(&l, name), Some(i)
        if i.pkg == Pkg::Std && BUILT_IN.contains(&&*i.name))
}

/// The error for a name in `@derive(…)` that no derive has.
fn not_a_derive(cx: &Ctx, decl: Node, name: &str, span: Span) -> Option<Diagnostic> {
    let scope = cx.db.get::<FileScopeQuery>(&cx.file);
    let wrong = |msg: String| Some(Diagnostic::error(codes::E0124, span, msg));
    match scope.lookup(name) {
        // The import was reported.
        Some(Binding::Unresolved) => None,
        Some(_) if built_in(cx, name) => match decl.kind() {
            K::TRAIT_DECL => wrong(format!("`{name}` can't be derived for a trait")),
            _ => None,
        },
        Some(_) => wrong(format!("`{name}` isn't a derive"))
            .map(|d| d.help(format!("write the `impl` block, or a `derive {name}`"))),
        None => {
            let all = scope.names.iter().map(|b| &*b.name);
            let all = all.filter(|n| find_derive(cx.db, cx.file, n).is_some());
            let near = resolve::manifest::closest(name, all.chain(BUILT_IN.iter().copied()));
            let d = wrong(format!("no derive `{name}` in scope"));
            match near {
                Some(n) => d.map(|d| d.help(format!("did you mean `{n}`?"))),
                None => d,
            }
        }
    }
}

/// What has the fields that an attribute at `place`, on the node `on`, can
/// name.
fn owner_of(place: Place, on: Node) -> String {
    match (place.variant, crate::builtins::item_name(on)) {
        (Some(_), Some(v)) if place.field.is_none() => format!("the variant `{}`", v.text()),
        (Some(_), _) => "the variant".to_string(),
        _ => "the struct".to_string(),
    }
}

/// Checks the values of the attributes that `@derive(Error)` reads on the
/// type `decl` (`E1301`), and the format specifiers in its messages
/// (`E0217`): `read_attrs` takes only what is right here.
fn check_error_attrs(cx: &Ctx, decl: Node, out: &mut Vec<Diagnostic>) {
    let (db, file) = (cx.db, cx.file);
    let sig = cx.item(decl).map(|item| db.get::<ItemSignature>(&item));
    let field_ty = |variant: Option<u32>, at: usize| -> Option<Ty> {
        let fields = match (&sig.as_ref()?.kind, variant) {
            (SigKind::Struct(fields), None) => fields,
            (SigKind::Enum(variants), Some(v)) => &variants.get(v as usize)?.fields,
            _ => return None,
        };
        fields.get(at).map(|f| f.ty)
    };
    let mut specs = Vec::new();
    for (place, on) in places(decl) {
        // The attributes are on a struct, or on the variants of an enum.
        if place.field.is_some() || (decl.kind() == K::ENUM_DECL) != place.variant.is_some() {
            continue;
        }
        let near = fields_near(decl, place);
        let names: Vec<Rc<str>> = near.iter().map(|(n, _)| n.as_str().into()).collect();
        let mut wrong = |at: Node, msg: String, help: Option<String>| {
            let (lo, hi) = at.range();
            let d = Diagnostic::error(codes::E1301, Span::new(file, lo, hi), msg);
            out.push(match help {
                Some(h) => d.help(h),
                None => d,
            });
        };
        let not_a_field = |text: &str| {
            let near = resolve::manifest::closest(text, names.iter().map(|n| &**n));
            (
                format!("`{text}` isn't a field of {}", owner_of(place, on)),
                near.map(|n| format!("did you mean `{n}`?")),
            )
        };
        for (name, needs) in [
            ("msg", "a text in quotes"),
            ("code", "a text in quotes, without values in it"),
            ("source", "the name of a field"),
        ] {
            let Some(attr) = attribute(on, name) else {
                continue;
            };
            let Written::Value(value) = written(attr) else {
                wrong(attr, format!("the attribute `{name}` needs {needs}"), None);
                continue;
            };
            if name == "source" {
                let text = value.text().trim();
                if !names.iter().any(|n| **n == *text) {
                    let (msg, help) = not_a_field(text);
                    wrong(value, msg, help);
                }
                continue;
            }
            let values = value.child_nodes().filter(|c| c.kind() == K::INTERP);
            let values: Vec<Node> = values.collect();
            if value.kind() != K::STRING_EXPR || (name == "code" && !values.is_empty()) {
                wrong(value, format!("the attribute `{name}` needs {needs}"), None);
                continue;
            }
            for v in values {
                // A missing value is an error of the parser.
                let Some(e) = expr_nodes(v).first().copied() else {
                    continue;
                };
                let text = e.text().trim();
                if let Some(at) = field_at(&names, text) {
                    specs.extend(match crate::format::read(file, v) {
                        Ok(Some((spec, span))) => field_ty(place.variant, at)
                            .and_then(|ty| crate::format::check(db, &spec, ty, span)),
                        Ok(None) => None,
                        Err(d) => Some(*d),
                    });
                    continue;
                }
                let (msg, help) = not_a_field(text);
                let help = match e.kind() {
                    K::NAME_REF | K::LITERAL => help,
                    _ => Some("a message can only show fields: write `impl Show` and `impl Error` for anything else".into()),
                };
                wrong(e, msg, help);
            }
        }
    }
    out.extend(specs);
}

/// Checks the values of the attributes that the derives of the type `decl`
/// read (`E1301`).
pub(crate) fn check_attributes(cx: &Ctx, decl: Node, out: &mut BodyResult) {
    let (db, file) = (cx.db, cx.file);
    let mut known: Vec<Declared> = Vec::new();
    for (other, span) in crate::traits::no_derive_names(file, decl) {
        let msg = format!("`{other}` isn't a derive");
        out.diagnostics
            .push(Diagnostic::error(codes::E0124, span, msg));
    }
    for (name, span) in derive_names(file, decl) {
        match find_derive(db, file, &name) {
            Some((home, node)) => known.extend(declared(db, home, node)),
            None => {
                if name == "Error" && built_in(cx, &name) {
                    check_error_attrs(cx, decl, &mut out.diagnostics);
                }
                out.diagnostics.extend(not_a_derive(cx, decl, &name, span));
            }
        }
    }
    if known.is_empty() {
        return;
    }
    for (place, on) in places(decl) {
        for d in &known {
            let Some(attr) = attribute(on, &d.name) else {
                continue;
            };
            let at = AttrPlace {
                decl,
                place,
                on,
                what: format!("the attribute `{}`", d.name),
                declared: format!(
                    "the derive declares `{}: {}`",
                    d.name,
                    crate::display(db, d.ty)
                ),
            };
            at.check(cx, attr, written(attr), d.ty, out);
        }
    }
}

/// An attribute, or a value in one, for its errors.
struct AttrPlace<'t> {
    decl: Node<'t>,
    place: Place,
    on: Node<'t>,
    what: String,
    declared: String,
}

impl AttrPlace<'_> {
    fn wrong(&self, cx: &Ctx, at: Node, msg: String, out: &mut BodyResult) {
        let (lo, hi) = at.range();
        let d = Diagnostic::error(codes::E1301, Span::new(cx.file, lo, hi), msg);
        out.diagnostics.push(d.help(self.declared.clone()));
    }

    /// Checks what is written at `node` as a value of the type `ty`.
    fn check(&self, cx: &Ctx, node: Node, written: Written, ty: Ty, out: &mut BodyResult) {
        let what = &self.what;
        let wants = wants(cx.db, ty);
        let value = match (written, &wants) {
            (Written::Flag, _) if ty == Ty::BOOL => return,
            (Written::Flag, _) => {
                return self.wrong(cx, node, format!("{what} needs a value"), out);
            }
            (_, Wants::Struct(item)) => return self.check_struct(cx, node, item, out),
            (Written::Several(_), _) => {
                let msg = format!("{what} takes one value, without a name");
                return self.wrong(cx, node, msg, out);
            }
            (Written::Value(v), _) => v,
        };
        let ty = match wants {
            Wants::Fields if value.kind() != K::LIST_EXPR => {
                return self.wrong(cx, value, format!("{what} takes a list of fields"), out);
            }
            Wants::Field | Wants::MaybeField | Wants::Fields => {
                let near = fields_near(self.decl, self.place);
                for n in field_names(value) {
                    let text = n.text().trim();
                    if !near.iter().any(|(f, _)| f == text) {
                        let owner = owner_of(self.place, self.on);
                        self.wrong(cx, n, format!("`{text}` isn't a field of {owner}"), out);
                    }
                }
                return;
            }
            Wants::Inside(t) | Wants::Value(t) => t,
            Wants::Struct(_) => return,
        };
        let (lo, hi) = value.range();
        for mut e in check_value(cx, value, ty, out) {
            let whole = e.primary.as_ref().is_some_and(|l| {
                let s = l.span;
                (s.file, s.lo, s.hi) == (cx.file, lo, hi)
            });
            if whole && e.id == Some(DiagId::Code(codes::E0201)) {
                e.id = Some(DiagId::Code(codes::E1301));
                e.message = format!("{what}: {}", e.message);
                e = e.help(self.declared.clone());
            }
            out.diagnostics.push(e);
        }
    }

    /// Checks the values at `node`, for the fields of the struct `item`.
    fn check_struct(&self, cx: &Ctx, node: Node, item: &ItemRef, out: &mut BodyResult) {
        let what = &self.what;
        let sig = cx.db.get::<ItemSignature>(item);
        let SigKind::Struct(fields) = &sig.kind else {
            return;
        };
        let names = names_of(fields);
        let mut given: Vec<usize> = Vec::new();
        for v in struct_values(node) {
            let Some(name) = v.name else {
                let msg = format!("{what} takes values with names");
                return self.wrong(cx, v.node, msg, out);
            };
            let Some(i) = field_at(&names, name) else {
                let (lo, hi) = v.node.range();
                let msg = format!("{what} has no value `{name}`");
                let d = Diagnostic::error(codes::E1301, Span::new(cx.file, lo, hi), msg);
                let near = resolve::manifest::closest(name, names.iter().map(|n| &**n));
                out.diagnostics.push(d.help(match near {
                    Some(n) => format!("did you mean `{n}`?"),
                    None => format!("it has: {}", names.join(", ")),
                }));
                continue;
            };
            if given.contains(&i) {
                self.wrong(cx, v.node, format!("`{name}` is given twice"), out);
                continue;
            }
            given.push(i);
            let ty = fields[i].ty;
            let at = AttrPlace {
                what: format!("`{name}` in {what}"),
                declared: format!(
                    "`{}` declares `{name}: {}`",
                    item.name,
                    crate::display(cx.db, ty)
                ),
                ..*self
            };
            let written = v.value.map_or(Written::Flag, Written::Value);
            at.check(cx, v.node, written, ty, out);
        }
        for (i, f) in fields.iter().enumerate() {
            if !f.has_default && !given.contains(&i) {
                let msg = format!("{what} needs a value for `{}`", names[i]);
                self.wrong(cx, node, msg, out);
            }
        }
    }
}

/// Checks the declaration of a derive: its attributes and its body.
pub(crate) fn check_derive_decl(cx: &Ctx, node: Node, out: &mut BodyResult) {
    let (db, file) = (cx.db, cx.file);
    let (attrs, mut wrong) = read_clause(db, file, node.id());
    out.diagnostics.append(&mut wrong);
    for (i, a) in attrs.iter().enumerate() {
        if attrs[..i].iter().any(|b| b.name == a.name) {
            let msg = format!("the attribute `{}` is declared twice", a.name);
            out.diagnostics
                .push(Diagnostic::error(codes::E1301, a.span, msg));
        }
        if let Some(d) = a.default {
            let parsed = db.get::<ParseFile>(&file);
            let found = check_value(cx, parsed.parse.node(d), a.ty, out);
            out.diagnostics.extend(found);
        }
    }
    let mut l = Lower::in_body(db, file);
    let mut sig = crate::signature::fn_sig(&mut l, node);
    out.diagnostics.append(&mut l.diagnostics);
    sig.comptime = true;
    let is = |t: Ty, name: &str| t == Ty::ERROR || prelude_args(db, t, name).is_some();
    if !matches!(sig.params.as_slice(), [p] if is(p.ty, "Type")) || !is(sig.ret, "Code") {
        let msg = format!(
            "the derive `{0}` isn't written `derive {0}(ty: Type) -> Impl`",
            sig.name
        );
        let d = Diagnostic::error(codes::E1306, sig.name_span, msg);
        out.diagnostics.push(d);
        return;
    }
    let func = FnRef::At {
        file,
        node: node.id(),
    };
    let c = cx.checker(&func, node, Some(&sig), sig.ret);
    merge(out, c.in_derive(attrs).check_fn(&sig, node, &[], None));
}

/// The text of the doc comment above a declaration, without its `///`.
pub fn doc(node: Node) -> String {
    let lines = node.children().filter_map(|c| match c {
        Element::Token(t) if t.kind() == K::DOC_COMMENT => Some(t.text()),
        _ => None,
    });
    let lines = lines.map(|l| {
        let l = l.strip_prefix("///").unwrap_or(l).trim_end();
        l.strip_prefix(' ').unwrap_or(l)
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// The type that a derive on `item` receives: with its own type parameters
/// as arguments.
pub fn subject(db: &Db, item: &ItemRef) -> Ty {
    let sig = db.get::<crate::ItemSignature>(item);
    let param = |g: &crate::Generic| pool(db).intern(TyKind::Param(g.name.clone()));
    let args: Rc<[Ty]> = sig.generics.iter().map(param).collect();
    let kind = match sig.kind {
        crate::SigKind::Trait { .. } => TyKind::Trait(item.clone(), args),
        _ => TyKind::Adt(item.clone(), args),
    };
    pool(db).intern(kind)
}

/// A piece of a message.
#[derive(Clone, Debug)]
pub enum Piece {
    Text(String),
    /// A field, by its name or number, and its format.
    Field(String, String),
}

/// The attributes that `@derive(Error)` reads.
#[derive(Debug, Default)]
pub struct ErrorAttrs {
    pub msg: Option<Vec<Piece>>,
    pub code: Option<String>,
    /// The number of the field.
    pub source: Option<usize>,
}

fn expr_nodes(n: Node) -> Vec<Node> {
    n.child_nodes().filter(|c| is_expr_node(*c)).collect()
}

/// The attributes of `node`, a struct or a variant with these fields.
pub fn read_attrs(node: Node, fields: &[Rc<str>]) -> ErrorAttrs {
    let value = |name: &str| match written(attribute(node, name)?) {
        Written::Value(v) => Some(v),
        _ => None,
    };
    let source = value("source").map(|v| v.text().trim());
    ErrorAttrs {
        msg: value("msg").map(pieces),
        code: value("code").and_then(|v| literal::pieces(v).first().cloned()),
        source: source.and_then(|at| fields.iter().position(|f| **f == *at)),
    }
}

fn pieces(n: Node) -> Vec<Piece> {
    let texts = literal::pieces(n);
    let values: Vec<Node> = n.child_nodes().filter(|c| c.kind() == K::INTERP).collect();
    let mut out = Vec::new();
    for (i, t) in texts.into_iter().enumerate() {
        if !t.is_empty() {
            out.push(Piece::Text(t));
        }
        if let Some(v) = values.get(i) {
            let name = expr_nodes(*v).first().map(|e| e.text().trim().to_string());
            let spec = crate::format::written(*v);
            out.push(Piece::Field(name.unwrap_or_default(), spec.to_string()));
        }
    }
    out
}

/// The names of the fields of a struct or a variant: their numbers, for
/// those without a name.
pub fn names_of(fields: &[crate::signature::Field]) -> Vec<Rc<str>> {
    let names = fields.iter().zip(0..);
    names
        .map(|(f, i)| f.name.clone().unwrap_or_else(|| i.to_string().into()))
        .collect()
}

/// The field that a message names, by its name or its number.
pub fn field_at(names: &[Rc<str>], name: &str) -> Option<usize> {
    let named = names.iter().position(|n| **n == *name);
    named.or_else(|| name.parse().ok().filter(|i| *i < names.len()))
}
