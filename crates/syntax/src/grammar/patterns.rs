//! Patterns: `some(x)`, `.Variant(a, ..)`, `Point { x, y: 0 }`, `1..=9`, `a | b`.

use super::types::{path_type, type_};
use crate::kind::SyntaxKind::{self, *};
use crate::parser::Parser;

/// Literal tokens that can be patterns.
const LITERALS: &[SyntaxKind] = &[
    INT, FLOAT, DURATION, CHAR, BYTE, BYTES, STRING, TRUE_KW, FALSE_KW,
];

/// A pattern: alternatives separated by `|`.
pub(crate) fn pattern(p: &mut Parser) {
    if !p.enter() {
        p.err_and_bump("pattern nests too deeply");
        return;
    }
    let m = p.start();
    sub_pattern(p);
    if p.at(PIPE) {
        while p.eat(PIPE) {
            sub_pattern(p);
        }
        m.complete(p, OR_PAT);
    } else {
        m.abandon(p);
    }
    p.leave();
}

/// A pattern that may carry a type: `e: IoError`, used in `catch` and `match`
/// arms, and `(x: Int)` in property tests.
pub(crate) fn pattern_with_type(p: &mut Parser) {
    if p.at(IDENT) && p.nth_at(1, COLON) {
        let m = p.start();
        p.bump();
        p.bump();
        type_(p);
        m.complete(p, BIND_PAT);
    } else {
        pattern(p);
    }
}

/// `name @ pattern` or a single pattern.
fn sub_pattern(p: &mut Parser) {
    if p.at(IDENT) && p.nth_at(1, AT) {
        let m = p.start();
        p.bump();
        p.bump();
        atom(p);
        m.complete(p, BIND_PAT);
    } else {
        atom(p);
    }
}

fn atom(p: &mut Parser) {
    let m = p.start();
    let kind = match p.current() {
        UNDERSCORE => {
            p.bump();
            WILDCARD_PAT
        }
        NONE_KW => {
            p.bump();
            NONE_PAT
        }
        MUT_KW => {
            p.bump();
            super::name(p);
            MUT_PAT
        }
        DOT2 => {
            p.bump();
            REST_PAT
        }
        MINUS if matches!(p.nth(1), INT | FLOAT) => {
            p.bump();
            p.bump();
            literal_or_range(p)
        }
        k if LITERALS.contains(&k) => {
            p.bump();
            literal_or_range(p)
        }
        STR_HEAD => {
            p.error("a pattern can't contain `{…}` values");
            super::skip_balanced(p);
            LITERAL_PAT
        }
        DOT => {
            p.bump();
            super::name(p);
            if p.at(L_PAREN) {
                field_pats(p);
            }
            VARIANT_PAT
        }
        IDENT | SELF_TYPE_KW => {
            // `x`, `some(x)`, `Shape.Circle(r)`, `Point { x, .. }`.
            let simple = p.at(IDENT) && !matches!(p.nth(1), DOT | L_PAREN | L_BRACE | LT);
            if simple {
                p.bump();
                IDENT_PAT
            } else {
                path_type(p);
                match p.current() {
                    L_PAREN => {
                        field_pats(p);
                        VARIANT_PAT
                    }
                    L_BRACE => {
                        struct_fields(p);
                        STRUCT_PAT
                    }
                    _ => VARIANT_PAT,
                }
            }
        }
        L_PAREN => {
            p.bump();
            let mut n = 0;
            let mut comma = false;
            while !p.at(R_PAREN) && !p.at(EOF) {
                pattern_with_type(p);
                n += 1;
                if !p.eat(COMMA) {
                    break;
                }
                comma = true;
            }
            p.expect(R_PAREN);
            let _ = (n, comma);
            TUPLE_PAT
        }
        L_BRACK => {
            p.bump();
            let mut rest = false;
            while !p.at(R_BRACK) && !p.at(EOF) {
                if p.at(DOT2) && std::mem::replace(&mut rest, true) {
                    p.error("the pattern of a list has only one `..`");
                }
                pattern(p);
                if !p.eat(COMMA) {
                    break;
                }
            }
            p.expect(R_BRACK);
            LIST_PAT
        }
        _ => {
            m.abandon(p);
            p.error_expected("a pattern");
            return;
        }
    };
    m.complete(p, kind);
}

/// After a literal: `..` or `..=` and a second literal make a range. Unlike a
/// range between `[` and `]`, one in a pattern always has both ends.
fn literal_or_range(p: &mut Parser) -> SyntaxKind {
    if p.at(DOT2) || p.at(DOT2EQ) {
        p.bump();
        p.eat(MINUS);
        if LITERALS.contains(&p.current()) {
            p.bump();
        } else {
            p.error_expected("the end of the range");
        }
        RANGE_PAT
    } else {
        LITERAL_PAT
    }
}

/// `(a, name: b, ..)`
fn field_pats(p: &mut Parser) {
    p.bump();
    while !p.at(R_PAREN) && !p.at(EOF) {
        let f = p.start();
        rest_is_last(p, R_PAREN);
        if (p.at(IDENT) || p.current().is_keyword()) && p.nth_at(1, COLON) {
            p.bump();
            p.bump();
        }
        pattern(p);
        f.complete(p, FIELD_PAT);
        if !p.eat(COMMA) {
            break;
        }
    }
    p.expect(R_PAREN);
}

/// Reports a `..` before other fields.
fn rest_is_last(p: &mut Parser, close: SyntaxKind) {
    if p.at(DOT2) && p.nth_at(1, COMMA) && !p.nth_at(2, close) {
        p.error("`..` stands at the end, after the other fields");
    }
}

/// `{ x, y: 0, .. }`
fn struct_fields(p: &mut Parser) {
    p.bump();
    while !p.at(R_BRACE) && !p.at(EOF) {
        let f = p.start();
        rest_is_last(p, R_BRACE);
        if p.at(DOT2) {
            p.bump();
            f.complete(p, REST_PAT);
        } else {
            let is_mut = !p.nth_at(1, COLON) && p.eat(MUT_KW);
            super::field_name(p);
            if !is_mut && p.eat(COLON) {
                pattern(p);
            }
            f.complete(p, FIELD_PAT);
        }
        if !p.eat(COMMA) {
            break;
        }
    }
    p.expect(R_BRACE);
}
