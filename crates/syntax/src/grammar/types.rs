//! Types: `List<Int>`, `http.Router`, `(A, B)`, `[T; N]`, `fn(T) -> U`, `A + B`.

use super::{exprs, name};
use crate::kind::SyntaxKind::{self, *};
use crate::parser::{CompletedMarker, Parser};

/// Tokens that can start a type.
pub(crate) const TYPE_START: &[SyntaxKind] = &[IDENT, L_PAREN, L_BRACK, FN_KW, SELF_TYPE_KW];

pub(crate) fn at_type_start(p: &mut Parser) -> bool {
    p.at_any(TYPE_START)
}

/// Parses a type, or reports one missing. `A + B` is a value with both traits.
pub(crate) fn type_(p: &mut Parser) {
    let Some(first) = one_type(p) else { return };
    if p.at(PLUS) {
        let list = first.precede(p);
        while p.eat(PLUS) {
            one_type(p);
        }
        let sum = list.complete(p, BOUNDS).precede(p);
        sum.complete(p, TRAIT_SUM_TYPE);
    }
}

/// A type without `+`, which separates the traits of a bound.
fn one_type(p: &mut Parser) -> Option<CompletedMarker> {
    if !p.enter() {
        super::skip_balanced(p);
        return None;
    }
    super::foreign::convention(p);
    if p.at_word("dyn") && p.nth_at(1, IDENT) {
        super::foreign::dyn_word(p);
    }
    let done = match p.current() {
        IDENT if at_fn_type(p) => Some(fn_type(p, false)),
        IDENT => Some(path_type(p)),
        SELF_TYPE_KW if p.nth_at(1, DOT) => Some(path_type(p)),
        SELF_TYPE_KW => {
            let m = p.start();
            p.bump();
            Some(m.complete(p, SELF_TYPE))
        }
        L_PAREN => {
            let m = p.start();
            p.bump();
            while !p.at(R_PAREN) && !p.at(EOF) {
                type_(p);
                if !p.eat(COMMA) {
                    break;
                }
            }
            p.expect(R_PAREN);
            Some(m.complete(p, TUPLE_TYPE))
        }
        L_BRACK => {
            let m = p.start();
            p.bump();
            type_(p);
            p.expect(SEMI);
            exprs::expr(p);
            p.expect(R_BRACK);
            Some(m.complete(p, ARRAY_TYPE))
        }
        FN_KW => Some(fn_type(p, false)),
        _ => {
            p.error_expected("a type");
            None
        }
    };
    p.leave();
    done
}

/// `-> R` of a function. A `with` behind a function type in it is the one of the function.
pub(crate) fn result(p: &mut Parser) {
    let r = p.start();
    p.bump();
    if at_fn_type(p) {
        fn_type(p, true);
    } else {
        type_(p);
    }
    r.complete(p, RET_TYPE);
}

/// Whether a function type begins here.
fn at_fn_type(p: &mut Parser) -> bool {
    p.at(FN_KW) || p.at_word("extern") && p.nth_at(1, FN_KW)
}

/// `fn(T, mut U) -> R fails E with C`, or `extern fn(…) -> R`. The type checker refuses the
/// `with`; for the result of a function (`is_result`), it isn't a part of the type.
fn fn_type(p: &mut Parser, is_result: bool) -> CompletedMarker {
    let m = p.start();
    if p.at_word("extern") {
        p.bump();
    }
    p.expect(FN_KW);
    p.expect(L_PAREN);
    while !p.at(R_PAREN) && !p.at(EOF) {
        if p.at(MUT_KW) || p.at(OWN_KW) {
            p.bump();
        }
        type_(p);
        if !p.eat(COMMA) {
            break;
        }
    }
    p.expect(R_PAREN);
    if p.expect(ARROW) {
        if is_result && at_fn_type(p) {
            fn_type(p, true);
        } else {
            type_(p);
        }
    }
    fails(p);
    if !is_result {
        effects(p);
    }
    m.complete(p, FN_TYPE)
}

/// `fails A, B` and `with C, D`, each optional, in this order.
pub(crate) fn fails_and_effects(p: &mut Parser) {
    fails(p);
    effects(p);
}

/// `fails A, B`, if it is there.
pub(crate) fn fails(p: &mut Parser) {
    if p.at(FAILS_KW) {
        let m = p.start();
        p.bump();
        type_list(p);
        m.complete(p, FAILS_CLAUSE);
    }
}

/// `with C, D`, if it is there.
pub(crate) fn effects(p: &mut Parser) {
    if p.at(WITH_KW) {
        let m = p.start();
        p.bump();
        type_list(p);
        m.complete(p, WITH_CLAUSE);
    }
}

/// `A, B, C` after `fails` or `with`. A comma followed by `name:` or by a
/// closing bracket ends the
/// list: it starts the next parameter (`f: fn() fails E, g: Int`).
fn type_list(p: &mut Parser) {
    loop {
        type_(p);
        let ends = p.nth_at(1, R_PAREN)
            || p.nth_at(1, R_BRACE)
            || (p.nth_at(1, IDENT) && p.nth_at(2, COLON));
        if !p.at(COMMA) || ends {
            break;
        }
        p.bump();
    }
}

/// `a.b.C<T>`: a path of names, then optional type arguments.
pub(crate) fn path_type(p: &mut Parser) -> CompletedMarker {
    let m = p.start();
    path(p);
    if p.at(LT) {
        type_args(p);
    }
    m.complete(p, PATH_TYPE)
}

/// `a.b.C`
pub(crate) fn path(p: &mut Parser) {
    let m = p.start();
    if !p.eat(SELF_TYPE_KW) {
        name(p);
    }
    while p.at(DOT) && p.nth_at(1, IDENT) {
        p.bump();
        p.bump();
    }
    m.complete(p, PATH);
}

/// `<T, U, 32, Item = V>`: types, lengths (an integer or a constant name),
/// and, in a bound, what an associated type is.
pub(crate) fn type_args(p: &mut Parser) {
    let m = p.start();
    p.expect(LT);
    while !p.at(GT) && !p.at(EOF) {
        if p.at(INT) {
            let lit = p.start();
            p.bump();
            lit.complete(p, LITERAL);
        } else if p.at(IDENT) && p.nth_at(1, EQ) {
            let arg = p.start();
            p.bump();
            p.bump();
            type_(p);
            arg.complete(p, ASSOC_ARG);
        } else if at_type_start(p) {
            type_(p);
        } else {
            p.error_expected("a type");
            break;
        }
        if !p.eat(COMMA) {
            break;
        }
    }
    p.expect(GT);
    m.complete(p, TYPE_ARGS);
}

/// `A + B + C`
pub(crate) fn bounds(p: &mut Parser) {
    let m = p.start();
    one_type(p);
    while p.eat(PLUS) {
        one_type(p);
    }
    m.complete(p, BOUNDS);
}

/// Whether the tokens from `n` ahead form balanced type arguments followed by
/// a token that allows them in an expression (grammar.md, "Type arguments in
/// expressions"). Returns the number of tokens of the `<…>` span.
pub(crate) fn type_args_ahead(p: &Parser, n: usize) -> Option<usize> {
    if p.look(n) != LT {
        return None;
    }
    // What closes the brackets that are open here.
    let mut open = Vec::new();
    let mut i = n;
    loop {
        match p.look(i) {
            LT => open.push(GT),
            L_PAREN => open.push(R_PAREN),
            L_BRACK => open.push(R_BRACK),
            k @ (GT | R_PAREN | R_BRACK) => {
                if open.pop() != Some(k) {
                    return None;
                }
                if open.is_empty() {
                    break;
                }
            }
            // `[Int; 3]`
            SEMI if open.last() == Some(&R_BRACK) => {}
            IDENT | COMMA | DOT | INT | FN_KW | SELF_TYPE_KW | ARROW | PLUS | MUT_KW | OWN_KW
            | FAILS_KW | WITH_KW => {}
            _ => return None,
        }
        i += 1;
        if i - n > 64 {
            return None;
        }
    }
    let after = p.look(i + 1);
    // `>` directly followed by `=` is `>=`, a comparison.
    if after == EQ && p.joined(i) {
        return None;
    }
    matches!(
        after,
        L_PAREN | DOT | L_BRACE | QUESTION_DOT | R_PAREN | R_BRACK | COMMA | SEMI | R_BRACE
    )
    .then_some(i + 1 - n)
}
