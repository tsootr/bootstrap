//! Patterns: the names they bind, with their types, and their shape for
//! the exhaustiveness check (`https://github.com/tsootr/reference/blob/main/expressions.md`, patterns).

use super::{Checker, Local, LocalKind};
use crate::infer::VarKind;
use crate::lower::{Expect, Found};
use crate::signature::{ItemSignature, SigKind};
use crate::ty::{Scalar, Ty, TyKind};
use base::diag::{Diagnostic, codes};
use resolve::ItemKind;
use std::rc::Rc;
use syntax::{Element, Node, SyntaxKind as K};

/// The shape of a pattern, for the exhaustiveness check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pat {
    /// Matches every value: `_`, a name.
    Wild,
    /// Binds the whole value to a name, and matches the pattern inside.
    Bind(Rc<Binding>, Box<Pat>),
    /// A constructor with a pattern for each of its fields.
    Ctor(Ctor, Vec<Pat>),
    /// `p1 | p2`.
    Or(Vec<Pat>),
}

/// A name that a pattern binds.
#[derive(Debug, PartialEq, Eq)]
pub struct Binding {
    pub name: Rc<str>,
    pub span: base::source::Span,
    /// Written `mut name`.
    pub mutable: bool,
}

/// The constructors of the types the check knows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ctor {
    /// A variant of an enum, by its position.
    Variant(usize),
    Bool(bool),
    /// The one constructor of a tuple or a struct.
    Single,
    /// A list of exactly this length.
    List(usize),
    /// A list with `prefix` items, then `..`, then `suffix` items.
    ListRest(usize, usize),
    /// The value inside `SinglePtr`, `SharedPtr` or `SyncSharedPtr`, which the pattern matches.
    Deref,
    /// A literal or a range of a type with too many values to list: a
    /// `match` on it needs a pattern that matches every value.
    Lit(String),
}

/// The way from a matched value to a part of it: the constructors on it, each
/// with the number of the field.
pub type Way<'p> = Vec<(&'p Ctor, usize)>;

/// The names that `pats`, the alternatives of a pattern, give to different
/// parts of the value, as `n` in `A(n) | B(_, n)`: each binding with its way.
/// The items of one list count as the same part.
pub fn apart<'p>(pats: &[&'p Pat]) -> Vec<(&'p Rc<Binding>, Way<'p>)> {
    fn walk<'p>(p: &'p Pat, way: &mut Way<'p>, out: &mut Vec<(&'p Rc<Binding>, Way<'p>)>) {
        match p {
            Pat::Wild => {}
            Pat::Bind(b, inner) => {
                out.push((b, way.clone()));
                walk(inner, way, out);
            }
            Pat::Ctor(c, args) => {
                for (i, a) in args.iter().enumerate() {
                    way.push((c, i));
                    walk(a, way, out);
                    way.pop();
                }
            }
            Pat::Or(alts) => alts.iter().for_each(|a| walk(a, way, out)),
        }
    }
    let list = |c: &Ctor| matches!(c, Ctor::List(_) | Ctor::ListRest(..));
    let same = |a: &Way, b: &Way| {
        let mut steps = a.iter().zip(b);
        a.len() == b.len() && steps.all(|(a, b)| a == b || list(a.0) && list(b.0))
    };
    let mut all = Vec::new();
    for p in pats {
        walk(p, &mut Vec::new(), &mut all);
    }
    let differs = |x: &(&Rc<Binding>, Way)| {
        let mut others = all.iter().filter(|o| o.0.name == x.0.name);
        others.any(|o| !same(&o.1, &x.1))
    };
    all.iter().filter(|x| differs(x)).cloned().collect()
}

/// What the names of a pattern are for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PatUse {
    /// The code after it, as in `val` and `is`.
    After,
    /// The same, where the pattern looks into a place that it can change:
    /// `&place is …`.
    Lent,
    /// The arm of a `match` or a `catch`.
    Arm,
}

/// Whether a node is a pattern.
pub(crate) fn is_pat(kind: K) -> bool {
    matches!(
        kind,
        K::OR_PAT
            | K::BIND_PAT
            | K::IDENT_PAT
            | K::WILDCARD_PAT
            | K::LITERAL_PAT
            | K::RANGE_PAT
            | K::VARIANT_PAT
            | K::STRUCT_PAT
            | K::TUPLE_PAT
            | K::LIST_PAT
            | K::REST_PAT
            | K::NONE_PAT
            | K::MUT_PAT
    )
}

fn tokens(node: Node) -> Vec<syntax::Token> {
    node.children()
        .filter_map(|c| match c {
            Element::Token(t) if !t.kind().is_trivia() => Some(t),
            _ => None,
        })
        .collect()
}

fn sub_pats(node: Node) -> Vec<Node> {
    node.child_nodes().filter(|n| is_pat(n.kind())).collect()
}

/// A field of a variant or struct pattern: its name, if it has one, and its
/// sub-pattern; a name alone binds the field.
enum FieldPat<'t> {
    Positional(Node<'t>),
    Named(syntax::Token<'t>, Option<Node<'t>>),
    Rest,
}

fn field_pats(node: Node) -> Vec<FieldPat> {
    let mut out = Vec::new();
    for f in node.child_nodes() {
        match f.kind() {
            K::REST_PAT => out.push(FieldPat::Rest),
            K::FIELD_PAT => {
                let toks = tokens(f);
                let sub = sub_pats(f).first().copied();
                match (toks.first(), sub) {
                    (Some(n), sub) if n.kind() == K::IDENT || n.kind().is_keyword() => {
                        out.push(FieldPat::Named(*n, sub))
                    }
                    (_, Some(p)) if p.kind() == K::REST_PAT => out.push(FieldPat::Rest),
                    (_, Some(p)) => out.push(FieldPat::Positional(p)),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    out
}

impl Checker<'_> {
    /// Checks a pattern against the type `ty` of the value it matches.
    /// Returns its shape and the names it binds, declared with `kind`.
    pub(crate) fn pattern(&mut self, node: Node, ty: Ty, kind: LocalKind) -> (Pat, Vec<Local>) {
        let mut out = Vec::new();
        let p = self.pat(node, ty, kind, &mut out);
        if self.pat_use != PatUse::Arm {
            self.one_part(&p, &out);
        }
        self.note_pat(node, ty, &p);
        (p, out)
    }

    /// The same for a pattern that tests a value, in `match`, `catch` or `is`:
    /// a name there can't be that of a constant (`E0221`).
    pub(crate) fn test(&mut self, node: Node, ty: Ty, kind: LocalKind) -> (Pat, Vec<Local>) {
        self.tests_value = true;
        let out = self.pattern(node, ty, kind);
        self.tests_value = false;
        out
    }

    /// The same for the pattern of an arm.
    pub(crate) fn arm(&mut self, node: Node, ty: Ty, kind: LocalKind) -> (Pat, Vec<Local>) {
        let before = std::mem::replace(&mut self.pat_use, PatUse::Arm);
        let out = self.test(node, ty, kind);
        self.pat_use = before;
        out
    }

    /// A name stands for one part of the value in the code after a pattern:
    /// that code is there once. An arm is there for each alternative.
    fn one_part(&mut self, pat: &Pat, locals: &[Local]) {
        let lent = self.pat_use == PatUse::Lent;
        for l in locals {
            let of = apart(&[pat]);
            let Some((b, _)) = of.iter().find(|(b, _)| b.name == l.name) else {
                continue;
            };
            // `mut x` is a variable of its own.
            if b.mutable && lent {
                let msg = format!(
                    "`{}` stands for a different part in each alternative of the pattern, \
                     so it can't be changed in place",
                    b.name
                );
                let d = Diagnostic::error(codes::E0209, b.span, msg);
                self.push(d.help("use `match &… { … }`, where this is possible"));
            } else if !b.mutable
                && let Some(plain) = self.lang_trait("Plain", &[])
            {
                let note = format!(
                    "`{}` stands for a different part in each alternative, so it is a copy; \
                     in an arm of a `match`, it can have any type",
                    b.name
                );
                self.require(l.ty, plain, b.span, Some(note));
            }
        }
    }

    /// Whether `name` is a constant of this file, or an imported one.
    fn names_constant(&mut self, name: &str) -> bool {
        matches!(self.lower.find(name), Some(Found::Item(_, ItemKind::Const)))
    }

    /// The name of a type alone, as a pattern: every value of the type.
    pub(crate) fn whole_type(&mut self, node: Node, ty: Ty) -> Pat {
        self.note_pat(node, ty, &Pat::Wild);
        Pat::Wild
    }

    /// `e @ IoError`, where `IoError` is the type of the whole value.
    pub(crate) fn name_of_whole(&mut self, node: Node, ty: Ty) -> (Pat, Vec<Local>) {
        let mut out = Vec::new();
        let pat = match tokens(node).into_iter().find(|t| t.kind() == K::IDENT) {
            Some(name) => self.bind(name, ty, LocalKind::Part(true), &mut out),
            None => Pat::Wild,
        };
        self.note_pat(node, ty, &pat);
        (pat, out)
    }

    fn bind(&mut self, name: syntax::Token, ty: Ty, kind: LocalKind, out: &mut Vec<Local>) -> Pat {
        let span = self.token_span(name);
        if self.tests_value && self.names_constant(name.text()) {
            let name = name.text();
            let msg = format!("`{name}` is a constant, and a name in a pattern is a new variable");
            let d = Diagnostic::error(codes::E0221, span, msg).help(format!(
                "write `n if n == {name}` to compare with it, or choose another name"
            ));
            self.push(d);
        }
        let is_key = self
            .key_pat
            .is_some_and(|(lo, hi)| lo <= span.lo && span.hi <= hi);
        let kind = if is_key { LocalKind::LoopVar } else { kind };
        out.push(Local {
            name: name.text().into(),
            ty,
            kind,
            span,
            sig: None,
            at: 0,
        });
        if self.facts.is_none() {
            return Pat::Wild;
        }
        let binding = Binding {
            name: name.text().into(),
            span,
            mutable: kind == LocalKind::Mut,
        };
        Pat::Bind(Rc::new(binding), Box::new(Pat::Wild))
    }

    fn pat_mismatch(&mut self, node: Node, ty: Ty, what: &str) -> Pat {
        let msg = format!("this pattern matches {what}, not {}", self.show(ty));
        self.err(codes::E0201, self.span(node), msg);
        Pat::Wild
    }

    /// Whether `ty` is that of a number literal that nothing has decided yet.
    fn is_number(&self, ty: Ty) -> bool {
        let kind = self.infer.var_kind(ty);
        kind.is_some_and(|k| k != VarKind::Any)
    }

    fn pat(&mut self, node: Node, ty: Ty, kind: LocalKind, out: &mut Vec<Local>) -> Pat {
        let ty = self.infer.shallow(ty);
        if let Some(inside) = self.wrapped(ty)
            && self.takes_apart(node, inside)
        {
            if self.as_lang(ty, "SinglePtr").is_none() {
                self.matched_shared = Some(ty);
            }
            let p = self.pat(node, inside, kind, out);
            return Pat::Ctor(Ctor::Deref, vec![p]);
        }
        match node.kind() {
            K::WILDCARD_PAT | K::REST_PAT => Pat::Wild,
            K::IDENT_PAT => {
                let Some(name) = tokens(node).first().copied() else {
                    return Pat::Wild;
                };
                // A variant without fields of the matched enum.
                if let Some((i, fields)) = self.variant_index(ty, name.text()) {
                    if fields != 0 {
                        let msg = format!(
                            "variant `{}` has fields: write `{}(…)`",
                            name.text(),
                            name.text()
                        );
                        self.err(codes::E0201, self.span(node), msg);
                    }
                    return Pat::Ctor(Ctor::Variant(i), vec![Pat::Wild; fields]);
                }
                self.bind(name, ty, kind, out)
            }
            K::MUT_PAT => match tokens(node).into_iter().find(|t| t.kind() == K::IDENT) {
                Some(name) => self.bind(name, ty, LocalKind::Mut, out),
                None => Pat::Wild,
            },
            // `name: Type`, in the loop of a property test.
            K::BIND_PAT if tokens(node).iter().any(|t| t.kind() == K::COLON) => {
                let written = node
                    .child_nodes()
                    .find(|n| super::is_type_child(*n))
                    .map_or(Ty::ERROR, |n| self.written(n));
                if !self.infer.unify(written, ty) {
                    let what = self.show(written);
                    return self.pat_mismatch(node, ty, &what);
                }
                match tokens(node).into_iter().find(|t| t.kind() == K::IDENT) {
                    Some(name) => self.bind(name, written, kind, out),
                    None => Pat::Wild,
                }
            }
            K::BIND_PAT => {
                let bound = tokens(node)
                    .into_iter()
                    .find(|t| t.kind() == K::IDENT)
                    .map_or(Pat::Wild, |name| self.bind(name, ty, kind, out));
                let inner = match sub_pats(node).first() {
                    Some(p) => self.pat(*p, ty, kind, out),
                    None => Pat::Wild,
                };
                match bound {
                    Pat::Bind(b, _) => Pat::Bind(b, Box::new(inner)),
                    _ => inner,
                }
            }
            K::LITERAL_PAT => self.literal_pat(node, ty),
            K::RANGE_PAT => {
                let toks = tokens(node);
                if let Some(first) = toks
                    .iter()
                    .find(|t| matches!(t.kind(), K::INT | K::CHAR | K::FLOAT))
                {
                    let lit = self.lit_ty(first.kind());
                    if !self.infer.unify(lit, ty) {
                        let what = format!("a range of {}", self.show(lit));
                        return self.pat_mismatch(node, ty, &what);
                    }
                    self.note_pattern(&toks, ty);
                }
                self.empty_range(node);
                Pat::Ctor(Ctor::Lit(node.text().trim().to_string()), Vec::new())
            }
            K::NONE_PAT => self.variant_pat(node, ty, "none", &[], kind, out),
            K::VARIANT_PAT => {
                let name = variant_name(node);
                let fields = field_pats(node);
                match name {
                    Some(n) => self.variant_pat(node, ty, &n, &fields, kind, out),
                    None => Pat::Wild,
                }
            }
            K::STRUCT_PAT => self.struct_pat(node, ty, kind, out),
            K::TUPLE_PAT => {
                let subs = sub_pats(node);
                let tys: Rc<[Ty]> = match self.kind(ty) {
                    TyKind::Tuple(t) if t.len() == subs.len() => t,
                    TyKind::Tuple(t) => {
                        let msg = format!(
                            "this pattern has {} items, the tuple has {}",
                            subs.len(),
                            t.len()
                        );
                        self.err(codes::E0201, self.span(node), msg);
                        return Pat::Wild;
                    }
                    TyKind::Infer(_) if !self.is_number(ty) => {
                        let vars: Rc<[Ty]> = subs
                            .iter()
                            .map(|_| self.infer.fresh(VarKind::Any))
                            .collect();
                        let t = self.intern(TyKind::Tuple(vars.clone()));
                        self.infer.unify(t, ty);
                        vars
                    }
                    _ if self.unknown(ty) => subs.iter().map(|_| Ty::ERROR).collect(),
                    _ => {
                        subs.iter().for_each(|p| {
                            self.pat(*p, Ty::ERROR, kind, out);
                        });
                        let msg = format!("this pattern matches a tuple, not {}", self.show(ty));
                        let d = Diagnostic::error(codes::E0201, self.span(node), msg);
                        let counts = self.in_for && subs.len() == 2;
                        self.push(match counts {
                            true => {
                                d.help("for the position of each item, go through `.enumerate()`")
                            }
                            false => d,
                        });
                        return Pat::Wild;
                    }
                };
                let args = subs
                    .iter()
                    .zip(tys.iter())
                    .map(|(p, t)| self.pat(*p, *t, kind, out))
                    .collect();
                Pat::Ctor(Ctor::Single, args)
            }
            K::LIST_PAT => {
                let mut len = None;
                let elem = match self.kind(ty) {
                    TyKind::Array(t, n) => {
                        len = self.infer.pool.length(self.infer.shallow(n));
                        t
                    }
                    _ => match self.as_lang(ty, "List") {
                        Some(a) => a[0],
                        None if self.unknown(ty) => {
                            self.open_pattern(node, ty);
                            Ty::ERROR
                        }
                        None => {
                            sub_pats(node).iter().for_each(|p| {
                                self.pat(*p, Ty::ERROR, kind, out);
                            });
                            return self.pat_mismatch(node, ty, "a list");
                        }
                    },
                };
                let subs = sub_pats(node);
                let rest = subs.iter().position(|p| p.kind() == K::REST_PAT);
                let args: Vec<Pat> = subs
                    .iter()
                    .filter(|p| p.kind() != K::REST_PAT)
                    .map(|p| self.pat(*p, elem, kind, out))
                    .collect();
                if let Some(len) = len
                    && (args.len() as u64 > len || rest.is_none() && args.len() as u64 != len)
                {
                    let n = args.len();
                    let items = match (n, rest) {
                        (1, None) => "1 item".to_string(),
                        (_, None) => format!("{n} items"),
                        (_, Some(_)) => format!("{n} or more items"),
                    };
                    let msg = format!("this pattern has {items}, the array has {len}");
                    let d = Diagnostic::error(codes::E0201, self.span(node), msg);
                    let d = if n as u64 > len {
                        d
                    } else {
                        d.help("write `..` for the other items")
                    };
                    self.push(d);
                    return Pat::Wild;
                }
                match rest {
                    Some(r) => Pat::Ctor(Ctor::ListRest(r, args.len() - r), args),
                    None => Pat::Ctor(Ctor::List(args.len()), args),
                }
            }
            K::OR_PAT => {
                let mut alts = Vec::new();
                let mut first: Option<Vec<Local>> = None;
                let before = self.diags.len();
                for p in sub_pats(node) {
                    let mut locals = Vec::new();
                    alts.push(self.pat(p, ty, kind, &mut locals));
                    match &first {
                        None => first = Some(locals),
                        Some(f) => self.same_names(f, &locals, self.span(p)),
                    }
                }
                out.extend(first.unwrap_or_default());
                if ty != Ty::ERROR && self.known_since(before) {
                    self.dead_alternative(node, &alts, ty);
                }
                Pat::Or(alts)
            }
            _ => Pat::Wild,
        }
    }

    /// `Rgb(r, _, b)`, whose value `ty` is a struct of that name.
    fn tuple_struct_pat(
        &mut self,
        node: Node,
        ty: Ty,
        fields: &[FieldPat],
        kind: LocalKind,
        out: &mut Vec<Local>,
    ) -> Pat {
        let path = node.child_nodes().find(|n| super::is_type_child(*n));
        let written = path.map(|n| self.pattern_type(n));
        if let Some(w) = written
            && !self.infer.unify(w, ty)
        {
            let what = self.show(w);
            self.bind_unknown(fields, kind, out);
            return self.pat_mismatch(node, ty, &what);
        }
        let known = self.struct_fields_pub(ty);
        let positional = |f: &crate::signature::Field| {
            let name = f.name.as_deref().unwrap_or("0");
            name.starts_with(|c: char| c.is_ascii_digit())
        };
        let Some((item, sfields)) = known.filter(|(_, f)| f.iter().all(positional)) else {
            self.bind_unknown(fields, kind, out);
            let msg = "the fields of this struct have names, so its pattern has braces";
            let d = Diagnostic::error(codes::E0201, self.span(node), msg);
            let name = path.map_or("", |n| n.text().trim());
            self.push(d.help(format!("write `{name} {{ … }}`")));
            return Pat::Wild;
        };
        let name = &item.name;
        let mut args = vec![Pat::Wild; sfields.len()];
        let (mut next, mut rest) = (0, false);
        for f in fields {
            match f {
                FieldPat::Rest => rest = true,
                FieldPat::Positional(p) => {
                    let field = sfields.get(next);
                    if let Some(f) = field {
                        self.check_field_visible(&item, f, self.span(*p));
                    }
                    let before = out.len();
                    let sub = self.pat(*p, field.map_or(Ty::ERROR, |f| f.ty), kind, out);
                    if let Some(f) = field {
                        self.keeps_parts(&item, f, &out[before..]);
                    }
                    if next < args.len() {
                        args[next] = sub;
                    }
                    next += 1;
                }
                FieldPat::Named(n, sub) => {
                    let msg = format!("the fields of `{name}` have no names");
                    self.err(codes::E0204, self.token_span(*n), msg);
                    if let Some(p) = sub {
                        self.pat(*p, Ty::ERROR, kind, out);
                    }
                    rest = true;
                }
            }
        }
        let n = sfields.len();
        if next > n || next < n && !rest {
            let s = if n == 1 { "" } else { "s" };
            let msg = format!("`{name}` has {n} field{s}, the pattern has {next}");
            let d = Diagnostic::error(codes::E0210, self.span(node), msg);
            self.push(match next < n {
                true => d.help("add `..` to skip the other fields"),
                false => d,
            });
        }
        Pat::Ctor(Ctor::Single, args)
    }

    /// Whether the pattern looks into a value of type `ty`, and doesn't only
    /// name it.
    fn takes_apart(&mut self, node: Node, ty: Ty) -> bool {
        match node.kind() {
            K::LITERAL_PAT
            | K::RANGE_PAT
            | K::NONE_PAT
            | K::VARIANT_PAT
            | K::STRUCT_PAT
            | K::TUPLE_PAT
            | K::LIST_PAT => true,
            K::IDENT_PAT => {
                let ty = self.unwrap_all(ty);
                let name = tokens(node).first().map(|t| t.text().to_string());
                name.is_some_and(|n| self.variant_index(ty, &n).is_some())
            }
            _ => false,
        }
    }

    /// `E0209`: the alternatives of a pattern bind the same names, with the
    /// same types.
    pub(crate) fn same_names(&mut self, a: &[Local], b: &[Local], span: base::source::Span) {
        for l in a {
            if self.names_constant(&l.name) {
                continue;
            }
            match b.iter().find(|x| x.name == l.name) {
                None => {
                    let msg = format!(
                        "`{}` is bound in one alternative of the pattern but not in the other",
                        l.name
                    );
                    self.err(codes::E0209, span, msg);
                }
                Some(x) => {
                    if !self.infer.unify(l.ty, x.ty) {
                        let msg = format!(
                            "`{}` has a different type in each alternative of the pattern",
                            l.name
                        );
                        self.err(codes::E0209, x.span, msg);
                    }
                }
            }
        }
        for x in b {
            if !a.iter().any(|l| l.name == x.name) && !self.names_constant(&x.name) {
                let msg = format!(
                    "`{}` is bound in one alternative of the pattern but not in the other",
                    x.name
                );
                self.err(codes::E0209, x.span, msg);
            }
        }
    }

    fn lit_ty(&mut self, kind: K) -> Ty {
        match kind {
            K::INT => self.infer.fresh(VarKind::Int),
            K::FLOAT => self.infer.fresh(VarKind::Float),
            K::CHAR => Ty::scalar(Scalar::Char),
            K::BYTE => Ty::scalar(Scalar::UInt8),
            K::TRUE_KW | K::FALSE_KW => Ty::scalar(Scalar::Bool),
            K::STRING => self.lang_ty("Str", &[]),
            K::BYTES => self.lang_ty("Bytes", &[]),
            K::DURATION => Ty::scalar(Scalar::Duration),
            _ => Ty::ERROR,
        }
    }

    fn literal_pat(&mut self, node: Node, ty: Ty) -> Pat {
        let toks = tokens(node);
        let lit = toks.iter().find(|t| t.kind() != K::MINUS).copied();
        let lit = match lit {
            Some(l) => l,
            None => {
                // A string pattern is a `STRING_EXPR` node.
                if node.child_nodes().any(|n| n.kind() == K::STRING_EXPR) {
                    let s = self.lang_ty("Str", &[]);
                    if !self.infer.unify(s, ty) {
                        return self.pat_mismatch(node, ty, "a `Str`");
                    }
                    return Pat::Ctor(Ctor::Lit(node.text().trim().to_string()), Vec::new());
                }
                return Pat::Wild;
            }
        };
        let lt = self.lit_ty(lit.kind());
        if !self.infer.unify(lt, ty) {
            let what = self.show(lt);
            return self.pat_mismatch(node, ty, &what);
        }
        self.note_pattern(&toks, ty);
        match lit.kind() {
            K::TRUE_KW => Pat::Ctor(Ctor::Bool(true), Vec::new()),
            K::FALSE_KW => Pat::Ctor(Ctor::Bool(false), Vec::new()),
            _ => Pat::Ctor(Ctor::Lit(node.text().trim().to_string()), Vec::new()),
        }
    }

    /// The position and number of fields of the variant `name` of the enum
    /// `ty`.
    pub(crate) fn variant_index(&self, ty: Ty, name: &str) -> Option<(usize, usize)> {
        variant_index(self.db, self.infer.shallow(ty), name)
    }

    fn variant_pat(
        &mut self,
        node: Node,
        ty: Ty,
        name: &str,
        fields: &[FieldPat],
        kind: LocalKind,
        out: &mut Vec<Local>,
    ) -> Pat {
        let mut ty = ty;
        // `some`, `none`, `ok`, `err` on a value whose type isn't known yet.
        if matches!(self.kind(ty), TyKind::Infer(_)) && !self.is_number(ty) {
            let enum_name = match name {
                "some" | "none" => Some("Option"),
                "ok" | "err" => Some("Result"),
                _ => None,
            };
            if let Some(item) = enum_name.and_then(|e| self.lang(e)) {
                let params = self.db.get::<crate::lower::ItemGenerics>(&item);
                let args: Rc<[Ty]> = params
                    .iter()
                    .map(|_| self.infer.fresh(VarKind::Any))
                    .collect();
                let t = self.intern(TyKind::Adt(item, args));
                self.infer.unify(t, ty);
                ty = t;
            }
        }
        let parens = tokens(node).iter().any(|t| t.kind() == K::L_PAREN);
        if self.other_enum(node, ty) {
            self.bind_unknown(fields, kind, out);
            return Pat::Wild;
        }
        let Some((index, _)) = self.variant_index(ty, name) else {
            if parens
                && let TyKind::Adt(item, _) = self.kind(ty)
                && *item.name == *name
                && let SigKind::Struct(_) = &self.db.get::<ItemSignature>(&item).kind
            {
                return self.tuple_struct_pat(node, ty, fields, kind, out);
            }
            self.bind_unknown(fields, kind, out);
            if self.unknown(ty) {
                self.open_pattern(node, ty);
                return Pat::Wild;
            }
            if let TyKind::Adt(item, _) = self.kind(ty)
                && let SigKind::Enum(variants) = &self.db.get::<ItemSignature>(&item).kind
            {
                let mut d = Diagnostic::error(
                    codes::E0204,
                    self.span(node),
                    format!("no variant `{name}` on `{}`", item.name),
                );
                if let Some(s) = resolve::manifest::closest(name, variants.iter().map(|v| &*v.name))
                {
                    d = d.help(format!("did you mean `{s}`?"));
                }
                self.push(d);
                return Pat::Wild;
            }
            if fields.is_empty() && self.names_unit_struct(node, ty, name) {
                return Pat::Wild;
            }
            // `Rgb(r, g, b)` can be a struct as well.
            let dot = node.text().starts_with('.');
            let what = match parens && !dot && name.starts_with(char::is_uppercase) {
                true => format!("`{name}(…)`"),
                false => format!("a variant `{name}`"),
            };
            return self.pat_mismatch(node, ty, &what);
        };
        let Some(super::expr::Res::Variant {
            fields: vfields, ..
        }) = self.variant_res(ty, name)
        else {
            return Pat::Wild;
        };
        if parens && vfields.is_empty() {
            self.bind_unknown(fields, kind, out);
            let msg = format!("variant `{name}` has no fields: write it without `(…)`");
            self.err(codes::E0201, self.span(node), msg);
            return Pat::Wild;
        }
        let mut args = vec![Pat::Wild; vfields.len()];
        let mut seen = vec![false; vfields.len()];
        let rest = fields.iter().any(|f| matches!(f, FieldPat::Rest));
        let positional = fields
            .iter()
            .filter(|f| matches!(f, FieldPat::Positional(_)))
            .count();
        let named = fields.iter().any(|f| matches!(f, FieldPat::Named(..)));
        if !rest && !named && positional != vfields.len() {
            let n = vfields.len();
            let msg = format!(
                "variant `{name}` has {n} field{}, the pattern has {positional}",
                if n == 1 { "" } else { "s" }
            );
            let d = Diagnostic::error(codes::E0210, self.span(node), msg);
            let d = if positional < n {
                d.help("add `..` to skip the other fields")
            } else {
                d
            };
            self.push(d);
        }
        if named && !rest && positional == 0 {
            let missing = vfields.iter().filter_map(|f| f.name.as_deref()).find(|n| {
                !fields
                    .iter()
                    .any(|f| matches!(f, FieldPat::Named(t, _) if t.text() == *n))
            });
            if let Some(m) = missing {
                let d = Diagnostic::error(
                    codes::E0210,
                    self.span(node),
                    format!("missing field `{m}` in the pattern of `{name}`"),
                )
                .help("add `..` to skip the other fields");
                self.push(d);
            }
        }
        let mut next = 0;
        for f in fields {
            match f {
                FieldPat::Rest => {}
                FieldPat::Positional(p) => {
                    let t = vfields.get(next).map_or(Ty::ERROR, |f| f.ty);
                    let sub = self.pat(*p, t, kind, out);
                    if next < args.len() {
                        args[next] = sub;
                        self.once(
                            &mut seen,
                            next,
                            vfields[next].name.as_deref(),
                            self.span(*p),
                        );
                    }
                    next += 1;
                }
                FieldPat::Named(n, sub) => {
                    match vfields
                        .iter()
                        .position(|f| f.name.as_deref() == Some(n.text()))
                    {
                        Some(i) => {
                            let t = vfields[i].ty;
                            self.once(&mut seen, i, Some(n.text()), self.token_span(*n));
                            args[i] = match sub {
                                Some(p) => self.pat(*p, t, kind, out),
                                None => self.bind(*n, t, kind, out),
                            };
                        }
                        None => {
                            // `Card(last4)`: a positional binding.
                            if sub.is_none() && next < vfields.len() && !named_only(fields) {
                                let t = vfields.get(next).map_or(Ty::ERROR, |f| f.ty);
                                args[next] = self.bind(*n, t, kind, out);
                                let name = vfields[next].name.as_deref();
                                self.once(&mut seen, next, name, self.token_span(*n));
                                next += 1;
                                continue;
                            }
                            let msg = format!("variant `{name}` has no field `{}`", n.text());
                            self.err(codes::E0204, self.token_span(*n), msg);
                        }
                    }
                }
            }
        }
        Pat::Ctor(Ctor::Variant(index), args)
    }

    /// `E0210`: a pattern has one pattern for each field.
    fn once(&mut self, seen: &mut [bool], i: usize, name: Option<&str>, span: base::source::Span) {
        if std::mem::replace(&mut seen[i], true) {
            let name = name.map_or(i.to_string(), str::to_string);
            let msg = format!("field `{name}` stands twice in the pattern");
            self.err(codes::E0210, span, msg);
        }
    }

    /// `E0201`: whether the path of a variant pattern names another type than
    /// `ty`, as `Shape` in `Shape.Circle`.
    fn other_enum(&mut self, node: Node, ty: Ty) -> bool {
        let Some(path) = node.child_nodes().find(|n| super::is_type_child(*n)) else {
            return false;
        };
        let Some(of) = self.lower.type_of_variant(path) else {
            return false;
        };
        match (self.kind(of), self.kind(ty)) {
            (TyKind::Error, _) => true,
            (TyKind::Adt(a, _), TyKind::Adt(b, _)) if a == b => false,
            (_, TyKind::Infer(_) | TyKind::Error) => false,
            _ => {
                let what = self.show(of);
                self.pat_mismatch(node, ty, &what);
                true
            }
        }
    }

    fn variant_res(&mut self, ty: Ty, name: &str) -> Option<super::expr::Res> {
        let TyKind::Adt(item, args) = self.kind(ty) else {
            return None;
        };
        let sig = self.db.get::<ItemSignature>(&item);
        let SigKind::Enum(variants) = &sig.kind else {
            return None;
        };
        let v = variants.iter().find(|v| &*v.name == name)?;
        let params = self.db.get::<crate::lower::ItemGenerics>(&item);
        let map: Vec<(Rc<str>, Ty)> = params
            .iter()
            .map(|(n, _)| n.clone())
            .zip(args.iter().copied())
            .collect();
        let fields = v
            .fields
            .iter()
            .map(|f| crate::signature::Field {
                ty: self.settled(f.ty, &map),
                ..f.clone()
            })
            .collect();
        Some(super::expr::Res::Variant {
            enum_ty: ty,
            name: v.name.clone(),
            fields,
        })
    }

    fn bind_unknown(&mut self, fields: &[FieldPat], kind: LocalKind, out: &mut Vec<Local>) {
        self.guessed = true;
        for f in fields {
            match f {
                FieldPat::Positional(p) => {
                    self.pat(*p, Ty::ERROR, kind, out);
                }
                FieldPat::Named(n, sub) => match sub {
                    Some(p) => {
                        self.pat(*p, Ty::ERROR, kind, out);
                    }
                    None => {
                        self.bind(*n, Ty::ERROR, kind, out);
                    }
                },
                FieldPat::Rest => {}
            }
        }
    }

    /// Whether the path of `node`, such as `stats.EmptyInput`, is the
    /// struct `ty`, which has no fields: every value matches.
    fn names_unit_struct(&mut self, node: Node, ty: Ty, name: &str) -> bool {
        if !matches!(self.kind(ty), TyKind::Adt(item, _) if &*item.name == name)
            || tokens(node).iter().any(|t| t.kind() == K::L_PAREN)
            || !matches!(self.struct_fields_pub(ty), Some((_, f)) if f.is_empty())
        {
            return false;
        }
        let path = node.child_nodes().find(|n| super::is_type_child(*n));
        path.is_some_and(|n| {
            let written = self.pattern_type(n);
            self.infer.unify(written, ty)
        })
    }

    /// The type that a pattern names, with fresh variables for the type
    /// arguments it leaves out.
    pub(crate) fn pattern_type(&mut self, node: Node) -> Ty {
        let written = self.lower.lower(node, Expect::Pattern);
        match self.kind(written) {
            TyKind::Adt(item, args) if args.is_empty() => {
                let params = self.db.get::<crate::lower::ItemGenerics>(&item);
                let vars: Rc<[Ty]> = params
                    .iter()
                    .map(|_| self.infer.fresh(VarKind::Any))
                    .collect();
                self.intern(TyKind::Adt(item, vars))
            }
            _ => written,
        }
    }

    fn struct_pat(&mut self, node: Node, ty: Ty, kind: LocalKind, out: &mut Vec<Local>) -> Pat {
        let fields = field_pats(node);
        if let Some(name) = variant_name(node)
            && self.variant_index(ty, &name).is_some()
        {
            self.bind_unknown(&fields, kind, out);
            let msg = format!("`{name}` is a variant: its fields are in parentheses");
            let d = Diagnostic::error(codes::E0201, self.span(node), msg);
            self.push(d.help(format!("write `{name}(…)`")));
            return Pat::Wild;
        }
        let written = node
            .child_nodes()
            .find(|n| super::is_type_child(*n))
            .map(|n| self.pattern_type(n));
        let ty = match written {
            Some(w) => {
                if !self.infer.unify(w, ty) {
                    let what = self.show(w);
                    self.bind_unknown(&fields, kind, out);
                    return self.pat_mismatch(node, ty, &what);
                }
                w
            }
            None => ty,
        };
        let known = self.struct_fields_pub(ty);
        let known = known.filter(|(_, f)| !f.is_empty() || !self.built_in(ty));
        let Some((item, sfields)) = known else {
            self.bind_unknown(&fields, kind, out);
            if self.unknown(ty) {
                self.open_pattern(node, ty);
            } else {
                let msg = format!("{} isn't a struct", self.show(ty));
                self.err(codes::E0201, self.span(node), msg);
            }
            return Pat::Wild;
        };
        let mut args = vec![Pat::Wild; sfields.len()];
        let mut seen = vec![false; sfields.len()];
        let mut rest = false;
        for f in &fields {
            match f {
                FieldPat::Rest => rest = true,
                FieldPat::Positional(p) => {
                    self.pat(*p, Ty::ERROR, kind, out);
                }
                FieldPat::Named(n, sub) => {
                    let span = self.token_span(*n);
                    match sfields
                        .iter()
                        .position(|f| f.name.as_deref() == Some(n.text()))
                    {
                        Some(i) => {
                            self.check_field_visible(&item, &sfields[i], span);
                            if crate::layout::is_overlay(self.db, ty)
                                && !crate::system::in_block(node)
                            {
                                self.unsafe_field(ty, n.text(), span);
                            }
                            self.once(&mut seen, i, Some(n.text()), span);
                            let t = sfields[i].ty;
                            let before = out.len();
                            args[i] = match sub {
                                Some(p) => self.pat(*p, t, kind, out),
                                None => self.bind(*n, t, kind, out),
                            };
                            self.keeps_parts(&item, &sfields[i], &out[before..]);
                        }
                        None => {
                            let mut d = Diagnostic::error(
                                codes::E0204,
                                span,
                                format!("no field `{}` on `{}`", n.text(), item.name),
                            );
                            if let Some(s) = resolve::manifest::closest(
                                n.text(),
                                sfields.iter().filter_map(|f| f.name.as_deref()),
                            ) {
                                d = d.help(format!("did you mean `{s}`?"));
                            }
                            self.push(d);
                            if let Some(p) = sub {
                                self.pat(*p, Ty::ERROR, kind, out);
                            }
                        }
                    }
                }
            }
        }
        if !rest && let Some(i) = seen.iter().position(|s| !s) {
            let fname = sfields[i].name.as_deref().unwrap_or("");
            let d = Diagnostic::error(
                codes::E0210,
                self.span(node),
                format!("missing field `{fname}` in the pattern of `{}`", item.name),
            )
            .help("add `..` to skip the other fields");
            self.push(d);
        }
        Pat::Ctor(Ctor::Single, args)
    }

    /// `E0120`: the names `bound` in the pattern of the field `f` change it
    /// where it is, which a `readonly` struct doesn't allow.
    fn keeps_parts(
        &mut self,
        item: &crate::ty::ItemRef,
        f: &crate::signature::Field,
        bound: &[Local],
    ) {
        if !self.in_place || !self.sees_field(item, f.vis) || self.sees_field(item, f.change) {
            return;
        }
        if let Some(l) = bound.iter().find(|l| l.kind == LocalKind::Mut) {
            let shown = super::expr::field_shown(&item.name, f);
            self.field_kept(l.span, &shown, &item.name);
        }
    }

    fn struct_fields_pub(
        &mut self,
        ty: Ty,
    ) -> Option<(crate::ty::ItemRef, Vec<crate::signature::Field>)> {
        let TyKind::Adt(item, args) = self.kind(ty) else {
            return None;
        };
        let sig = self.db.get::<ItemSignature>(&item);
        let SigKind::Struct(fields) = &sig.kind else {
            return None;
        };
        let params = self.db.get::<crate::lower::ItemGenerics>(&item);
        let map: Vec<(Rc<str>, Ty)> = params
            .iter()
            .map(|(n, _)| n.clone())
            .zip(args.iter().copied())
            .collect();
        let fields = self.subst_fields(&item, fields, &map);
        Some((item, fields))
    }

    /// `E0208`: `val` and `for` take only patterns that match every value.
    pub(crate) fn irrefutable(&mut self, pat: &Pat, ty: Ty, node: Node, what: &str) {
        if let Some(missing) = self.missing(&[(pat.clone(), false)], ty) {
            let written = node.text().trim().to_string();
            let d = Diagnostic::error(
                codes::E0208,
                self.span(node),
                format!("`{what}` needs a pattern that matches every value; `{written}` doesn't match `{missing}`"),
            )
            .help(format!("use `guard … is {written} else {{ … }}` or `match`"));
            self.push(d);
        }
    }
}

/// The ends of a range pattern. A literal is a range of one value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RangeEnds<'a> {
    pub start: &'a str,
    pub end: &'a str,
    /// Written `..`, so that `end` doesn't belong to the range.
    pub open: bool,
    /// Whether it is written as a range.
    pub range: bool,
}

/// Takes the text of a literal or range pattern apart.
pub fn range_ends(text: &str) -> RangeEnds<'_> {
    // The dots of a range aren't those within a character.
    let skip = match text.find('\'') {
        Some(q) if q <= 1 => {
            let escaped = text[q + 1..].starts_with('\\');
            let from = q + if escaped { 3 } else { 2 };
            let close = text.get(from..).and_then(|t| t.find('\''));
            close.map_or(text.len(), |c| c + from)
        }
        _ => 0,
    };
    let quoted = text.starts_with(['"', 'r']) || text.starts_with("b\"");
    let dots = text[skip..].find("..").filter(|_| !quoted);
    let Some(dots) = dots.map(|i| i + skip) else {
        return RangeEnds {
            start: text,
            end: text,
            open: false,
            range: false,
        };
    };
    let end = &text[dots + 2..];
    RangeEnds {
        start: text[..dots].trim(),
        end: end.strip_prefix('=').unwrap_or(end).trim(),
        open: !end.starts_with('='),
        range: true,
    }
}

/// Whether every field of a pattern is written with its name.
fn named_only(fields: &[FieldPat]) -> bool {
    fields.iter().all(|f| !matches!(f, FieldPat::Positional(_)))
        && fields
            .iter()
            .any(|f| matches!(f, FieldPat::Named(_, Some(_))))
}

/// The position and number of fields of the variant `name` of the enum `ty`.
pub(crate) fn variant_index(db: &db::Db, ty: Ty, name: &str) -> Option<(usize, usize)> {
    let TyKind::Adt(item, _) = crate::ty::pool(db).kind(ty) else {
        return None;
    };
    let sig = db.get::<ItemSignature>(&item);
    let SigKind::Enum(variants) = &sig.kind else {
        return None;
    };
    let at = variants.iter().position(|v| &*v.name == name)?;
    Some((at, variants[at].fields.len()))
}

/// The variant name of a variant pattern: after `.`, or the last segment of
/// its path.
fn variant_name(node: Node) -> Option<String> {
    let mut after_dot = false;
    for c in node.children() {
        match c {
            Element::Token(t) if t.kind() == K::DOT => after_dot = true,
            Element::Token(t) if after_dot && !t.kind().is_trivia() => {
                return Some(t.text().to_string());
            }
            Element::Node(n) if n.kind() == K::PATH_TYPE => {
                return n
                    .child_nodes()
                    .find(|p| p.kind() == K::PATH)
                    .and_then(|p| {
                        p.tokens()
                            .rfind(|t| t.kind() == K::IDENT || t.kind().is_keyword())
                    })
                    .map(|t| t.text().to_string());
            }
            _ => {}
        }
    }
    None
}
