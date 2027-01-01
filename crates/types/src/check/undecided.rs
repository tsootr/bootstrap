//! `E0218`: a type that nothing in the body decides, as in `val xs = [];`.

use super::Checker;
use crate::infer::VarKind;
use crate::signature::ItemSignature;
use crate::ty::{Ty, TyKind, display};
use base::diag::{Diagnostic, codes};
use base::source::Span;
use std::rc::Rc;
use syntax::Node;

/// Something whose type was open when it was checked. What follows usually
/// decides it.
#[derive(Clone, Debug)]
pub(crate) struct Open {
    what: What,
    span: Span,
    /// Where the whole expression ends.
    end: u32,
    ty: Ty,
}

#[derive(Clone, Debug)]
enum What {
    /// `.Red` where no type is expected.
    Variant(Rc<str>),
    /// `comptime.name`, which looks like a case.
    Comptime(Rc<str>),
    /// `x.name`, `x + …`, `x[0]` or `x()`, where the type of `x` is open: which
    /// value that is, as in "before `.name`".
    Value(Rc<str>),
    /// A pattern that takes a value apart whose type is open.
    Pattern,
    /// A parameter of a closure.
    Param(Rc<str>),
    /// A `val` or a `mut`.
    Variable(Rc<str>),
    /// A type parameter of the function called or named.
    Argument {
        of: Rc<str>,
        param: Rc<str>,
    },
    Expr,
}

impl Checker<'_> {
    fn note_open(&mut self, what: What, span: Span, end: u32, ty: Ty) {
        if self.facts.is_some() && !self.infer.pool.is_settled(ty) {
            self.open.push(Open {
                what,
                span,
                end,
                ty,
            });
        }
    }

    pub(crate) fn open_expr(&mut self, node: Node, ty: Ty) {
        if !self.infer.pool.is_settled(ty) {
            let span = self.span(node);
            self.note_open(What::Expr, span, span.hi, ty);
        }
    }

    /// Whether `.name` looks like the function in `comptime.name(…)`: their names are written
    /// in lower case.
    pub(crate) fn like_comptime_fn(&self, name: &str) -> bool {
        self.compiling && name.starts_with(char::is_lowercase)
    }

    /// `.Red` where no type is expected. What follows can't decide it.
    pub(crate) fn open_variant(&mut self, name: &str, args: Option<Node>, span: Span) -> Ty {
        // In `.Many([.Leaf])`, only the first one is reported.
        let inside = self.open.len();
        self.args_as(args, None);
        self.open.truncate(inside);
        let ty = self.infer.fresh(VarKind::Any);
        let what = match self.like_comptime_fn(name) {
            true => What::Comptime(name.into()),
            false => What::Variant(name.into()),
        };
        self.note_open(what, span, span.hi, ty);
        ty
    }

    /// A member of a value whose type is open at that place. A later use
    /// comes too late.
    pub(crate) fn open_member(&mut self, name: &str, span: Span) -> Ty {
        self.open_value(format!("before `.{name}`"), span)
    }

    /// What a value gives whose type is open at that place, and has to be
    /// known there. `which` says which value it is.
    pub(crate) fn open_value(&mut self, which: String, span: Span) -> Ty {
        let ty = self.infer.fresh(VarKind::Any);
        self.note_open(What::Value(which.into()), span, span.hi, ty);
        ty
    }

    /// A pattern that takes a value of the open type `ty` apart. A later use
    /// comes too late.
    pub(crate) fn open_pattern(&mut self, node: Node, ty: Ty) {
        if self.infer.var_kind(ty) == Some(VarKind::Any) {
            let (span, own) = (self.span(node), self.infer.fresh(VarKind::Any));
            self.note_open(What::Pattern, span, span.hi, own);
        }
    }

    pub(crate) fn open_param(&mut self, name: &str, span: Span, ty: Ty) {
        self.note_open(What::Param(name.into()), span, span.hi, ty);
    }

    pub(crate) fn open_variable(&mut self, name: &str, span: Span, ty: Ty) {
        self.note_open(What::Variable(name.into()), span, span.hi, ty);
    }

    /// The type arguments of the function `of`, named at `span`, which
    /// `node` calls or names.
    pub(crate) fn open_args(&mut self, node: Node, span: Span, of: &str, map: &[(Rc<str>, Ty)]) {
        self.open_params(self.span(node).hi, span, of, map);
    }

    fn open_params(&mut self, end: u32, span: Span, of: &str, map: &[(Rc<str>, Ty)]) {
        for (param, ty) in map {
            let what = What::Argument {
                of: of.into(),
                param: param.clone(),
            };
            self.note_open(what, span, end, *ty);
        }
    }

    /// The type arguments of `ty`, of which a trait's function or a constant is
    /// named at `span`: `Page.count()`, where `Page` has a type parameter. The
    /// expression ends at `end`.
    pub(crate) fn open_self(&mut self, end: u32, span: Span, ty: Option<Ty>) {
        let Some(ty) = ty.map(|t| self.infer.shallow(t)) else {
            return;
        };
        if let TyKind::Adt(item, args) = self.kind(ty) {
            let generics = self.db.get::<ItemSignature>(&item).generics.clone();
            let names = generics.iter().map(|g| g.name.clone());
            let map: Vec<_> = names.zip(args.iter().copied()).collect();
            self.open_params(end, span, &item.name, &map);
        }
    }

    /// Whether something in the body has an error, which can be the reason why
    /// a type isn't known.
    pub(crate) fn after_error(&self) -> bool {
        // The error may be elsewhere: in the signature of what is used.
        let idle = |n: usize| self.idle.iter().any(|r| r.contains(&n));
        let types = self.facts.iter().flat_map(|f| f.types.iter().enumerate());
        let types = types.filter(|(n, _)| !idle(*n)).map(|(_, t)| t);
        !self.diags.is_empty()
            || !self.lower.diagnostics.is_empty()
            || types
                .map(|t| self.infer.resolve(t.1))
                .any(|t| self.infer.pool.has_error(t))
    }

    /// Reports each type that is still open at the end of the body, once,
    /// where it can be written or where it comes from. Another error may be
    /// the reason, so there must be none.
    pub(crate) fn check_undecided(&mut self) {
        let mut open = std::mem::take(&mut self.open);
        let errors = !self.diags.is_empty() || !self.lower.diagnostics.is_empty();
        // The names of such a pattern have no type, which isn't an error by
        // itself.
        let pattern = open.iter().any(|o| matches!(o.what, What::Pattern));
        if open.is_empty() || errors || !pattern && self.after_error() {
            return;
        }
        // The types that depend on such a member say nothing more.
        let member = open.iter().find_map(|o| match &o.what {
            What::Value(which) => Some((which.to_string(), o.span)),
            What::Pattern => Some(("that this pattern takes apart".into(), o.span)),
            _ => None,
        });
        if let Some((which, span)) = member {
            let msg = format!("the type of the value {which} isn't known here");
            let d = Diagnostic::error(codes::E0218, span, msg);
            self.push(d.help("write the type of the variable, such as `fn(x: Int) => …`"));
            return;
        }
        // Names first, as they can be given a type. Then in the order in
        // which the values are computed: `[]` before `f([])`.
        open.sort_by_key(|o| match &o.what {
            What::Variant(_) | What::Comptime(_) | What::Value(_) | What::Pattern => {
                (0, o.span.lo, 0)
            }
            What::Param(_) => (1, o.span.lo, 0),
            What::Variable(_) => (2, o.span.lo, 0),
            What::Argument { .. } => (3, o.end, 0),
            What::Expr => (3, o.end, 1),
        });
        let mut reported: Vec<Ty> = Vec::new();
        for o in open {
            let ty = self.infer.resolve(o.ty);
            let ty = self.normalize(ty);
            let ty = self.infer.resolve(ty);
            let mut vars = Vec::new();
            self.infer.pool.variables(ty, &mut vars);
            let variant = matches!(o.what, What::Variant(_) | What::Comptime(_));
            if !variant && vars.iter().all(|v| reported.contains(v)) {
                continue;
            }
            reported.append(&mut vars);
            let shown = display(self.db, ty);
            let whole = matches!(self.kind(ty), TyKind::Infer(_));
            let known = match whole {
                true => String::new(),
                false => format!(": only `{shown}` is known"),
            };
            let d = |msg: String| Diagnostic::error(codes::E0218, o.span, msg);
            let d = match o.what {
                What::Value(_) | What::Pattern => continue,
                What::Comptime(name) => no_comptime_fn(&name, o.span),
                What::Variant(name) => {
                    d(format!("nothing says which variant `.{name}` belongs to")).help(format!(
                        "write the variant before the dot: `Color.{name}`, for example"
                    ))
                }
                What::Param(name) => d(format!("nothing says what the type of `{name}` is{known}"))
                    .help(format!("write its type: `{name}: Int`, for example")),
                What::Variable(name) => {
                    d(format!("nothing says what the type of `{name}` is{known}")).help(match whole
                    {
                        true => format!("write its type: `{name}: Int`, for example"),
                        false => format!(
                            "write its type: `{name}: {}`, for example",
                            shown.replace('_', "Int")
                        ),
                    })
                }
                What::Argument { of, param } => d(format!(
                    "nothing says what the type parameter `{param}` of `{of}` is{known}"
                ))
                .help("write the type arguments, or give the result a type"),
                What::Expr => d(format!(
                    "nothing says what the type of this value is{known}"
                ))
                .help("put the value in a variable with a type"),
            };
            self.push(d);
        }
    }
}

/// `E0204`: `comptime.name` that doesn't exist.
pub(crate) fn no_comptime_fn(name: &str, span: Span) -> Diagnostic {
    let msg = format!("`comptime` has no function `{name}`");
    Diagnostic::error(codes::E0204, span, msg)
        .help("it has `embed_file` and `embed_bytes`, which read a file")
}
