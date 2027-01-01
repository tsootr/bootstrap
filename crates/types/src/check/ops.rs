//! Operators, indexing, `for` and interpolation on types that implement
//! their traits (`https://github.com/tsootr/reference/blob/main/operators.md`; `https://github.com/tsootr/reference/blob/main/types.md`,
//! operators).

use super::Checker;
use super::facts::Def;
use crate::infer::VarKind;
use crate::ty::{Ty, TyKind};
use base::diag::codes;
use base::source::Span;

impl Checker<'_> {
    /// The trait an operator calls.
    pub(crate) fn op_trait_name(op: &str) -> Option<&'static str> {
        Some(match op {
            "+" => "Add",
            "-" => "Sub",
            "*" => "Mul",
            "/" => "Div",
            "%" => "Rem",
            "==" | "!=" => "Eq",
            "<" | "<=" | ">" | ">=" => "Ord",
            _ => return None,
        })
    }

    /// Whether nothing can be said about `ty` for an operator.
    pub(super) fn opaque(&self, ty: Ty) -> bool {
        let ty = self.infer.shallow(ty);
        (matches!(self.kind(ty), TyKind::Error | TyKind::Assoc(..)) && !self.is_param(ty))
            || self.infer.var_kind(ty) == Some(VarKind::Any)
    }

    /// Whether nothing will ever be known about `ty`. A type that is only open
    /// so far isn't: what is required of it waits until it is decided.
    fn hopeless(&self, ty: Ty) -> bool {
        self.opaque(ty) && !self.is_open(ty)
    }

    /// Whether nothing is known about `ty` yet, not even that it is a number.
    pub(super) fn is_open(&self, ty: Ty) -> bool {
        self.infer.var_kind(self.infer.shallow(ty)) == Some(VarKind::Any)
    }

    /// `l op r` through `Add<R>`, `Sub<R>`, …: the type of the result is
    /// the implementation's `Output`.
    pub(crate) fn op_call(&mut self, op: &str, l: Ty, r: Ty, span: Span) -> Ty {
        if self.is_open(l) {
            return self.open_value(format!("before `{op}`"), span);
        }
        let Some(name) = Self::op_trait_name(op) else {
            // `+%` and the like are only for whole numbers.
            if !self.opaque(l) {
                self.not_whole(op, l, span);
            }
            return Ty::ERROR;
        };
        if self.opaque(l) {
            return Ty::ERROR;
        }
        let Some(tr) = self.lang_trait(name, &[r]) else {
            return Ty::ERROR;
        };
        let exact = crate::lower::exact_literal(self.db, &self.kind(self.infer.shallow(l)));
        let decimal = exact.is_some() && self.as_lang(l, "Decimal").is_some();
        let note = match op {
            "/" if decimal => "say how many digits to keep: `a.div(b, scale: 2)`".into(),
            "%" if decimal => "`a.div_rem(b)` gives the rest".into(),
            _ => format!("`{op}` requires `{name}`"),
        };
        self.require(l, tr, span, Some(note));
        // One error is enough for `a + b + c`.
        if self.is_param(l) && self.implements(l, tr) == super::Answer::No {
            return Ty::ERROR;
        }
        match self.assoc_of(l, tr, "Output") {
            Some(t) => self.normalize(t),
            None => Ty::ERROR,
        }
    }

    /// `a == b` and `a < b` on types other than the scalars.
    pub(crate) fn compare(&mut self, op: &str, l: Ty, span: Span) {
        let Some(name) = Self::op_trait_name(op) else {
            return;
        };
        if self.hopeless(l) {
            return;
        }
        if let Some(tr) = self.lang_trait(name, &[]) {
            self.require(l, tr, span, Some(format!("`{op}` requires `{name}`")));
        }
    }

    /// `-x` through `Neg`.
    pub(crate) fn neg(&mut self, t: Ty, span: Span) -> Ty {
        if self.hopeless(t) {
            return Ty::ERROR;
        }
        let Some(tr) = self.lang_trait("Neg", &[]) else {
            return Ty::ERROR;
        };
        self.require(t, tr, span, Some("unary `-` requires `Neg`".to_string()));
        // `fn neg(self) -> Self`.
        t
    }

    /// `x in c` through `Contains<X>`.
    pub(crate) fn contains(&mut self, x: Ty, c: Ty, span: Span) {
        if self.hopeless(c) {
            return;
        }
        if let Some(tr) = self.lang_trait("Contains", &[x]) {
            self.require(c, tr, span, Some("`in` requires `Contains`".to_string()));
        }
    }

    /// `c[i]` through `Index<I>`.
    pub(crate) fn index_call(&mut self, c: Ty, i: Ty, span: Span) -> Ty {
        if self.is_open(c) {
            return self.open_value("before `[…]`".into(), span);
        }
        if self.never_has("Index", c, span) {
            return Ty::ERROR;
        }
        if self.opaque(c) {
            return Ty::ERROR;
        }
        let Some(tr) = self.lang_trait("Index", &[i]) else {
            return Ty::ERROR;
        };
        self.require(c, tr, span, Some("`[…]` requires `Index`".to_string()));
        match self.assoc_of(c, tr, "Output") {
            Some(o) => self.normalize(o),
            None => Ty::ERROR,
        }
    }

    /// `E0604`: `Never` implements the traits that say nothing about its
    /// values, but it has no associated types.
    fn never_has(&mut self, trait_: &str, ty: Ty, span: Span) -> bool {
        let never = matches!(self.kind(self.infer.shallow(ty)), TyKind::Never);
        if never {
            let msg = format!("`Never` doesn't implement `{trait_}`");
            self.err(codes::E0604, span, msg);
        }
        never
    }

    /// The items of `for x in v` when `v` implements `Iterator` or
    /// `Iterable`.
    pub(crate) fn iter_item(&mut self, ty: Ty, span: Span) -> Ty {
        if self.is_open(ty) {
            return self.open_value("that this `for` goes through".into(), span);
        }
        if self.never_has("Iterable", ty, span) {
            return Ty::ERROR;
        }
        if self.opaque(ty) {
            return Ty::ERROR;
        }
        let (Some(iterator), Some(iterable)) = (
            self.lang_trait("Iterator", &[]),
            self.lang_trait("Iterable", &[]),
        ) else {
            return Ty::ERROR;
        };
        let snap = self.infer.snapshot();
        if self.implements_once(ty, iterator) {
            self.require(ty, iterator, span, None);
            self.noted = Some(Def::Iterator);
            let item = self.assoc_of(ty, iterator, "Item");
            return self.dyn_item(item, ty, iterator, "Item", span);
        }
        self.infer.rollback(snap);
        let snap = self.infer.snapshot();
        if self.implements_once(ty, iterable)
            && let Some(it) = self.assoc_of(ty, iterable, "Iter")
        {
            let it = self.dyn_item(Some(it), ty, iterable, "Iter", span);
            if it == Ty::ERROR {
                return it;
            }
            self.noted = Some(Def::Iterable(it));
            let item = self.assoc_of(it, iterator, "Item");
            return self.dyn_item(item, it, iterator, "Item", span);
        }
        self.infer.rollback(snap);
        self.require(
            ty,
            iterable,
            span,
            Some("`for` requires `Iterable` or `Iterator`".to_string()),
        );
        Ty::ERROR
    }

    /// `found`, the associated type `name` that a `for` loop needs of `ty`
    /// (`E0608` when `ty` is a `dyn` that doesn't give it).
    fn dyn_item(&mut self, found: Option<Ty>, ty: Ty, trait_: Ty, name: &str, span: Span) -> Ty {
        let Some(found) = found.map(|t| self.normalize(t)) else {
            return Ty::ERROR;
        };
        if let TyKind::Assoc(base, _) = self.kind(found)
            && let TyKind::Dyn(_) = self.kind(base)
            && let TyKind::Trait(item, _) = self.kind(trait_)
        {
            self.err_not_given("`for` can't go through", ty, &item, name, span);
            return Ty::ERROR;
        }
        found
    }

    /// `"{x}"` requires `Show`, and `"{x:?}"` requires `Debug`.
    pub(crate) fn interpolated(&mut self, ty: Ty, debug: bool, span: Span) {
        if self.hopeless(ty) {
            return;
        }
        let name = if debug { "Debug" } else { "Show" };
        if let Some(tr) = self.lang_trait(name, &[]) {
            let note = if debug {
                "`{x:?}` requires `Debug`"
            } else {
                "`{x}` requires `Show`"
            };
            self.require(ty, tr, span, Some(note.to_string()));
        }
    }
}
