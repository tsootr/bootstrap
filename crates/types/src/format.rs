//! Format specifiers, the `:.2` of `"{x:.2}"`: how they are read and which
//! types they are for (`https://github.com/tsootr/lang/blob/main/docs/std/str.md`, interpolation and formatting).

use crate::ty::{ItemRef, Ty, TyKind, display, pool};
use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::Db;
use resolve::Pkg;
use syntax::{Element, Node, SyntaxKind, Token};

/// The largest width and number of decimals.
const MAX: usize = 65_535;

/// `"{x:*>8.2e}"` has the fill `*`, the side `>`, the width 8, 2 decimals and
/// the form `e`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormatSpec {
    pub fill: char,
    /// `<`, `>` or `^`.
    pub side: Option<char>,
    /// The width starts with a zero: zeros go between the sign and the digits.
    pub zeros: bool,
    pub width: usize,
    pub decimals: Option<usize>,
    /// `x`, `X`, `b`, `o` or `e`.
    pub form: Option<char>,
}

impl FormatSpec {
    /// Reads a specifier other than `?` and `#?`; `None` when it isn't one.
    pub fn parse(text: &str) -> Option<FormatSpec> {
        let is_side = |c: &char| matches!(c, '<' | '>' | '^');
        let mut cs = text.chars();
        let (first, second) = (cs.next()?, cs.next());
        let (fill, side, rest) = match second.filter(is_side) {
            Some(side) => (first, Some(side), cs.as_str()),
            None if is_side(&first) => (' ', Some(first), &text[1..]),
            None => (' ', None, text),
        };
        let (width, rest) = digits(rest);
        let zeros = width.starts_with('0');
        // `:0` and `:<08` don't say what the zeros are for, and `:>` has no
        // width to fill.
        if zeros && (side.is_some() || width.len() == 1) || side.is_some() && width.is_empty() {
            return None;
        }
        let (decimals, rest) = match rest.strip_prefix('.') {
            Some(rest) => {
                let (n, rest) = digits(rest);
                (Some(number(n)?), rest)
            }
            None => (None, rest),
        };
        let form = match rest {
            "" => None,
            "x" | "X" | "b" | "o" | "e" => rest.chars().next(),
            _ => return None,
        };
        Some(FormatSpec {
            fill,
            side,
            zeros,
            width: if width.is_empty() { 0 } else { number(width)? },
            decimals,
            form,
        })
    }

    /// The part that a value of the type `ty` can't be shown with, and what
    /// it is for.
    fn misfit(&self, db: &Db, ty: Ty) -> Option<(String, &'static str)> {
        let (mut integer, mut float, mut text) = (false, false, false);
        let mut big = false;
        match pool(db).kind(ty) {
            TyKind::Error | TyKind::Never => return None,
            TyKind::Scalar(s) => (integer, float) = (s.is_integer(), s.is_float()),
            TyKind::Adt(
                ItemRef {
                    pkg: Pkg::Std,
                    name,
                    ..
                },
                _,
            ) => {
                text = &*name == "Str";
                // `std/math`.
                float = &*name == "Decimal";
                big = &*name == "BigInt";
            }
            _ => {}
        }
        if let Some(form) = self.form {
            if form == 'e' && !integer && !float && !big {
                return Some(("e".into(), "`e` is for numbers"));
            }
            if form != 'e' && !integer {
                return Some((form.into(), "`x`, `X`, `b` and `o` are for integers"));
            }
        }
        if let Some(n) = self.decimals.filter(|_| !float && !text) {
            let what = "decimals are for floats; of a `Str`, they are the number of characters";
            return Some((format!(".{n}"), what));
        }
        let zeros = self.zeros && !integer && !float && !big;
        zeros.then(|| (format!("0{}", self.width), "zeros are for numbers"))
    }
}

/// The digits that `text` starts with, and the rest.
fn digits(text: &str) -> (&str, &str) {
    let end = text.find(|c: char| !c.is_ascii_digit());
    text.split_at(end.unwrap_or(text.len()))
}

fn number(digits: &str) -> Option<usize> {
    digits.parse().ok().filter(|n| *n <= MAX)
}

/// The specifier of a value in a string, an `INTERP` node, without its `:`.
pub fn written(interp: Node<'_>) -> &str {
    let text = token(interp).map_or("", |t| t.text());
    text.strip_prefix(':').unwrap_or(text)
}

/// Whether the specifier asks for the `Debug` form.
pub(crate) fn is_debug(spec: &str) -> bool {
    matches!(spec, "?" | "#?")
}

fn token(interp: Node<'_>) -> Option<Token<'_>> {
    interp.children().find_map(|c| match c {
        Element::Token(t) if t.kind() == SyntaxKind::FMT_SPEC => Some(t),
        _ => None,
    })
}

/// Reads the specifier at `interp`, if it has one other than `?` and `#?`
/// (`E0217`).
pub(crate) fn read(
    file: FileId,
    interp: Node,
) -> Result<Option<(FormatSpec, Span)>, Box<Diagnostic>> {
    let Some(token) = token(interp) else {
        return Ok(None);
    };
    let text = written(interp);
    let (lo, hi) = token.range();
    if text.is_empty() {
        let msg = "a format specifier is missing after `:`";
        let d = Diagnostic::error(codes::E0217, Span::new(file, lo, hi), msg);
        return Err(Box::new(
            d.help("without a specifier, there is no `:` either"),
        ));
    }
    let span = Span::new(file, lo + 1, hi);
    if is_debug(text) {
        return Ok(None);
    }
    match FormatSpec::parse(text) {
        Some(spec) => Ok(Some((spec, span))),
        None => {
            let msg = format!("`{text}` isn't a format specifier");
            let d = Diagnostic::error(codes::E0217, span, msg).help(
                "a specifier is a width (`>8`, `<8`, `^8`, `08`), decimals (`.2`), \
                 one of `x`, `X`, `b`, `o` and `e`, these together (`>8.2`), `?` or `#?`",
            );
            Err(Box::new(d))
        }
    }
}

/// `E0217`: a value of the type `ty` can't be shown with `spec`.
pub(crate) fn check(db: &Db, spec: &FormatSpec, ty: Ty, span: Span) -> Option<Diagnostic> {
    let (part, note) = spec.misfit(db, ty)?;
    let msg = format!(
        "the format specifier `{part}` doesn't work on `{}`",
        display(db, ty)
    );
    Some(Diagnostic::error(codes::E0217, span, msg).note(note))
}
