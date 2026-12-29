//! `E0219`: a literal that doesn't fit its type, which is known
//! only at the end of the body. And the operators on bits, whose operands are
//! whole numbers (`https://github.com/tsootr/reference/blob/main/operators.md`, bitwise operators).

use super::Checker;
use crate::infer::VarKind;
use crate::ty::{Scalar, Ty, TyKind};
use base::diag::{Diagnostic, codes};
use base::source::Span;
use std::rc::Rc;
use syntax::{Node, SyntaxKind as K, Token, literal};

/// A literal, and the type that it takes from its context.
#[derive(Clone, Debug)]
pub(crate) struct Number {
    span: Span,
    /// `None` for one that has more than 128 bits.
    value: Option<u128>,
    negative: bool,
    ty: Ty,
}

/// A number with a fraction, or a duration. Its sign doesn't matter: the types
/// reach as far on both sides.
#[derive(Clone, Debug)]
pub(crate) struct Fraction {
    span: Span,
    /// Infinite for a duration of too many nanoseconds.
    value: f64,
    ty: Ty,
}

impl Number {
    fn fits(&self, s: Scalar) -> bool {
        let Some(n) = self.value else { return false };
        let bits = s.size() * 8;
        let signed = matches!(
            s,
            Scalar::Int8 | Scalar::Int16 | Scalar::Int32 | Scalar::Int64 | Scalar::Int128
        );
        match (signed, self.negative) {
            (true, true) => n <= 1 << (bits - 1),
            (true, false) => n < 1 << (bits - 1),
            (false, true) => n == 0,
            (false, false) => n <= u128::MAX >> (128 - bits),
        }
    }
}

/// An operand of an operator on bits. A literal gets its type later.
#[derive(Clone, Debug)]
pub(crate) struct Whole {
    op: Rc<str>,
    ty: Ty,
    span: Span,
}

impl Checker<'_> {
    /// Whether a type that is expected can be the one of a number. A type of
    /// which nothing is known says nothing.
    pub(crate) fn may_be_number(&self, ty: Ty) -> bool {
        let ty = self.infer.shallow(ty);
        match self.kind(ty) {
            TyKind::Scalar(s) => s.is_integer() || s.is_float(),
            _ => self.infer.var_kind(ty).is_some_and(|k| k != VarKind::Any),
        }
    }

    /// Whether a type that is expected can be the one of a whole number.
    pub(crate) fn may_be_whole(&self, ty: Ty) -> bool {
        let ty = self.infer.shallow(ty);
        match self.kind(ty) {
            TyKind::Scalar(s) => s.is_integer(),
            _ => self.infer.var_kind(ty).is_some_and(|k| k != VarKind::Float),
        }
    }

    /// `l op rhs` for `&`, `|`, `^`, `<<` and `>>`: the type of `l`.
    pub(crate) fn bits(&mut self, op: &str, l: Ty, l_span: Span, rhs: Node) -> Ty {
        let l = self.whole(op, l, l_span);
        if matches!(op, "<<" | ">>") {
            self.check(rhs, Ty::scalar(Scalar::Int64));
            return l;
        }
        if l == Ty::ERROR {
            self.read(rhs, None);
            return l;
        }
        let r = self.read(rhs, Some(l));
        self.coerce(r, l, self.span(rhs));
        l
    }

    /// An operand of `op`, which has to be a whole number (`E0201`).
    pub(crate) fn whole(&mut self, op: &str, ty: Ty, span: Span) -> Ty {
        let ty = self.infer.shallow(ty);
        if self.infer.var_kind(ty).is_some() {
            self.wholes.push(Whole {
                op: op.into(),
                ty,
                span,
            });
            return ty;
        }
        match self.kind(ty) {
            TyKind::Scalar(s) if s.is_integer() => ty,
            _ if self.opaque(ty) => Ty::ERROR,
            _ => {
                self.not_whole(op, ty, span);
                Ty::ERROR
            }
        }
    }

    pub(super) fn not_whole(&mut self, op: &str, ty: Ty, span: Span) {
        let msg = format!("`{op}` needs an integer, found {}", self.show(ty));
        let d = Diagnostic::error(codes::E0201, span, msg);
        let logic = match op {
            _ if ty != Ty::scalar(Scalar::Bool) => None,
            "&" => Some("write `&&` for `Bool` values"),
            "|" => Some("write `||` for `Bool` values"),
            "^" => Some("write `!=` for `Bool` values"),
            "~" => Some("write `!` for a `Bool` value"),
            _ => None,
        };
        self.push(match logic {
            Some(h) => d.help(h),
            None => d,
        });
    }

    pub(crate) fn check_wholes(&mut self) {
        let mut seen: Vec<Span> = Vec::new();
        for w in std::mem::take(&mut self.wholes) {
            let ty = self.infer.resolve(w.ty);
            let fine = match self.kind(ty) {
                TyKind::Scalar(s) => s.is_integer(),
                _ => ty == Ty::ERROR || self.opaque(ty),
            };
            // A closure can be checked twice.
            if !fine && !seen.contains(&w.span) {
                seen.push(w.span);
                self.not_whole(&w.op, ty, w.span);
            }
        }
    }

    pub(crate) fn note_number(&mut self, t: Token, span: Span, ty: Ty) {
        self.numbers.push(Number {
            span,
            value: literal::int(t.text()),
            negative: false,
            ty,
        });
    }

    /// A literal of the kind `FLOAT` or `DURATION`.
    pub(crate) fn note_fraction(&mut self, t: Token, span: Span, ty: Ty) {
        let value = match t.kind() {
            K::DURATION if literal::duration(t.text()).is_none() => f64::INFINITY,
            K::FLOAT => literal::float(t.text()).unwrap_or(0.0),
            _ => 0.0,
        };
        self.fractions.push(Fraction { span, value, ty });
    }

    /// `node` is a minus sign in front of `of`: a literal and its sign are
    /// one number.
    pub(crate) fn negate_number(&mut self, node: Node, of: Node) {
        let (whole, inner) = (self.span(node), self.span(of));
        if of.kind() == K::LITERAL
            && let Some(n) = self.numbers.iter_mut().rev().find(|n| n.span == inner)
        {
            (n.negative, n.span) = (true, whole);
        }
    }

    /// The numbers of a literal pattern or a range pattern.
    pub(crate) fn note_pattern(&mut self, tokens: &[Token], ty: Ty) {
        let mut minus = None;
        for t in tokens {
            let (lo, hi) = t.range();
            match t.kind() {
                K::MINUS => minus = Some(lo),
                K::INT => self.numbers.push(Number {
                    span: Span::new(self.lower.file, minus.take().unwrap_or(lo), hi),
                    value: literal::int(t.text()),
                    negative: tokens
                        .iter()
                        .any(|m| m.kind() == K::MINUS && m.range().1 == lo),
                    ty,
                }),
                K::FLOAT | K::DURATION => {
                    let span = Span::new(self.lower.file, minus.take().unwrap_or(lo), hi);
                    self.note_fraction(*t, span, ty);
                }
                _ => {}
            }
        }
    }

    pub(crate) fn check_numbers(&mut self) {
        let mut seen: Vec<Span> = Vec::new();
        for n in std::mem::take(&mut self.numbers) {
            let ty = self.infer.resolve(n.ty);
            let TyKind::Scalar(s) = self.kind(ty) else {
                continue;
            };
            // A closure can be checked twice.
            if !s.is_integer() || n.fits(s) || seen.contains(&n.span) {
                continue;
            }
            seen.push(n.span);
            let sign = if n.negative { "-" } else { "" };
            let what = match n.value {
                Some(v) => format!("{sign}{v} doesn't fit `{}`", s.name()),
                None => "the number doesn't fit any type".into(),
            };
            let d = Diagnostic::error(codes::E0219, n.span, what);
            self.push(match range(s) {
                Some((lo, hi)) => d.help(format!("`{}` holds {lo} to {hi}", s.name())),
                None => d,
            });
        }
        for f in std::mem::take(&mut self.fractions) {
            let ty = self.infer.resolve(f.ty);
            let TyKind::Scalar(s) = self.kind(ty) else {
                continue;
            };
            let large = match s {
                // Each is the middle between the largest number of the type and the next
                // that there would be. From there on, it is rounded up.
                Scalar::F8E4M3 => f.value.abs() >= 464.0,
                Scalar::F8E5M2 => f.value.abs() >= 61440.0,
                Scalar::Float16 => f.value.abs() >= 65520.0,
                Scalar::BFloat16 => f.value.abs() >= 3.396_177_529_230_46e38,
                Scalar::Float32 => (f.value as f32).is_infinite(),
                _ => f.value.is_infinite(),
            };
            if !large || seen.contains(&f.span) {
                continue;
            }
            seen.push(f.span);
            let what = format!("the number doesn't fit `{}`", s.name());
            let d = Diagnostic::error(codes::E0219, f.span, what);
            self.push(match s {
                Scalar::Duration => d.help("a `Duration` is at most 106751 days"),
                _ => d,
            });
        }
    }
}

/// The smallest and the largest number of a type.
fn range(s: Scalar) -> Option<(i128, i128)> {
    let bits = s.size() * 8;
    Some(match s {
        Scalar::Int8 | Scalar::Int16 | Scalar::Int32 | Scalar::Int64 => {
            (-(1 << (bits - 1)), (1 << (bits - 1)) - 1)
        }
        Scalar::UInt8 | Scalar::UInt16 | Scalar::UInt32 | Scalar::UInt64 => (0, (1 << bits) - 1),
        _ => return None,
    })
}
