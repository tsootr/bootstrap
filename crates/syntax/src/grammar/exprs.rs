//! Blocks, statements and expressions.
//!
//! Binary operators are parsed by precedence climbing over the levels of
//! `https://github.com/tsootr/reference/blob/main/operators.md`. In the head of `if`, `while`, `for`,
//! `match`, `guard`, `using` and contract clauses, `{` always starts the body,
//! so a struct literal there needs parentheses (grammar.md, ambiguity notes).

use super::types::{self, type_};
use super::{foreign, items, name, patterns, skip_balanced};
use crate::kind::SyntaxKind::{self, *};
use crate::parser::{CompletedMarker, Parser};

/// Restrictions on the expression being parsed.
#[derive(Clone, Copy, Default)]
struct R {
    /// `{` can't start a struct literal: it starts the body that follows.
    no_struct: bool,
}

/// Parses an expression.
pub(crate) fn expr(p: &mut Parser) {
    if expr_r(p, R::default()).is_none() {
        p.error_expected("an expression");
    }
}

/// Parses an expression in a position followed by a block.
pub(crate) fn expr_no_struct(p: &mut Parser) {
    if expr_r(p, R { no_struct: true }).is_none() {
        p.error_expected("an expression");
    }
}

fn expr_r(p: &mut Parser, r: R) -> Option<CompletedMarker> {
    if !p.enter() {
        skip_balanced(p);
        return None;
    }
    let cm = catch_expr(p, r);
    p.leave();
    cm
}

/// The expression level of `catch`: `binary catch …`.
fn catch_expr(p: &mut Parser, r: R) -> Option<CompletedMarker> {
    let lhs = binary(p, 0, r)?;
    // `x catch { … }.len()`: the call applies to the whole expression.
    Some(continue_binary(p, lhs, r))
}

/// After `catch`: `e { block }`, `{ arms }`, or a fallback value.
fn catch_handler(p: &mut Parser, r: R) {
    if p.at(IDENT) && p.nth_at(1, L_BRACE) {
        let pat = p.start();
        p.bump();
        pat.complete(p, IDENT_PAT);
        block(p);
    } else if p.at(L_BRACE) {
        let m = p.start();
        p.bump();
        match_arms(p);
        p.expect(R_BRACE);
        m.complete(p, CATCH_ARMS);
    } else {
        let errors = p.errors.len();
        if binary(p, 0, r).is_none() && p.errors.len() == errors {
            p.error_expected("a value or a block after `catch`");
        }
    }
}

const LEVEL_SHIFT: u8 = 9;

/// The binary operator at the current token: its kind, precedence level
/// (higher binds tighter), associativity and token count.
fn binop(p: &mut Parser) -> Option<(u8, Assoc, usize)> {
    use Assoc::*;
    let k = p.current();
    Some(match k {
        QUESTION2 => (1, Right, 1),
        PIPE2 => (2, Left, 1),
        AMP2 => (3, Left, 1),
        IDENT => (foreign::logic_level(p)?, Left, 1),
        EQ2 | NEQ | LT | LTEQ | IN_KW => (4, Neither, 1),
        // `>` followed directly by `=` is `>=`, and `>>` is a shift.
        GT if p.joined(0) && p.nth_at(1, GT) => match p.joined(1) && p.nth_at(2, EQ) {
            true => return None, // `x >>= n`
            false => (LEVEL_SHIFT, Left, 2),
        },
        GT => (
            4,
            Neither,
            if p.nth_at(1, EQ) && p.joined(0) { 2 } else { 1 },
        ),
        DOT2 | DOT2EQ => (5, Neither, 1),
        PIPE => (6, Left, 1),
        CARET => (7, Left, 1),
        AMP => (8, Left, 1),
        SHL => (LEVEL_SHIFT, Left, 1),
        PLUS | MINUS | PLUSPERCENT | MINUSPERCENT => (10, Left, 1),
        STAR | SLASH | PERCENT | STARPERCENT => (11, Left, 1),
        _ => return None,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Assoc {
    Left,
    Right,
    /// Doesn\'t chain: `a < b < c` is an error.
    Neither,
}

/// Precedence climbing: operators of level above `min`.
fn binary(p: &mut Parser, min: u8, r: R) -> Option<CompletedMarker> {
    let lhs = match unary(p, r) {
        Some(l) => l,
        None => {
            // `..x`: a range with no start.
            if (p.at(DOT2) || p.at(DOT2EQ)) && min < 5 {
                let m = p.start();
                p.bump();
                if at_expr_start(p) {
                    binary(p, 5, r);
                }
                m.complete(p, RANGE_EXPR)
            } else {
                return None;
            }
        }
    };
    Some(binary_rest(p, lhs, min, r))
}

/// The operators after the left operand `lhs` of [`binary`].
fn binary_rest(p: &mut Parser, mut lhs: CompletedMarker, min: u8, r: R) -> CompletedMarker {
    let mut last_level = None;
    loop {
        // `x is pattern` sits at the comparison level.
        if p.at(IS_KW) && min < 4 {
            let m = lhs.precede(p);
            p.bump();
            patterns::pattern(p);
            lhs = m.complete(p, IS_EXPR);
            last_level = Some(4);
            continue;
        }
        let Some((level, assoc, ntok)) = binop(p) else {
            break;
        };
        if level <= min {
            break;
        }
        if assoc == Assoc::Neither && last_level == Some(level) {
            let found = p.found();
            p.error(format!(
                "{found} can't follow another operator of the same kind: add parentheses"
            ));
        }
        let is_range = level == 5;
        let m = lhs.precede(p);
        foreign::logic(p);
        for _ in 0..ntok {
            p.bump();
        }
        if is_range && !at_expr_start(p) {
            // `a..`: a range with no end.
            lhs = m.complete(p, RANGE_EXPR);
            last_level = Some(level);
            continue;
        }
        let next_min = if assoc == Assoc::Right {
            level - 1
        } else {
            level
        };
        if binary(p, next_min, r).is_none() {
            p.error_expected("an expression after the operator");
        }
        lhs = m.complete(p, if is_range { RANGE_EXPR } else { BIN_EXPR });
        last_level = Some(level);
    }
    lhs
}

/// Whether a name is followed by the start of another expression, one that
/// can't go on with the name: `outer 3`, but not `outer(3)` or `outer - 3`.
fn label_and_value(p: &mut Parser) -> bool {
    p.current() == IDENT
        && !(p.joined(0) && matches!(p.nth(1), STRING | STR_HEAD))
        && matches!(
            p.nth(1),
            IDENT
                | INT
                | FLOAT
                | DURATION
                | CHAR
                | BYTE
                | BYTES
                | STRING
                | STR_HEAD
                | TRUE_KW
                | FALSE_KW
                | NONE_KW
                | SELF_KW
                | BANG
                | FN_KW
                | IF_KW
                | MATCH_KW
                | TRY_KW
        )
}

/// Tokens that can start an expression.
fn at_expr_start(p: &mut Parser) -> bool {
    at_system_block(p)
        || matches!(
            p.current(),
            IDENT
                | INT
                | FLOAT
                | DURATION
                | CHAR
                | BYTE
                | BYTES
                | STRING
                | STR_HEAD
                | TRUE_KW
                | FALSE_KW
                | NONE_KW
                | SELF_KW
                | UNDERSCORE
                | SELF_TYPE_KW
                | L_PAREN
                | L_BRACK
                | L_BRACE
                | DOT
                | MINUS
                | BANG
                | TILDE
                | AMP
                | FN_KW
                | IF_KW
                | MATCH_KW
                | LOOP_KW
                | FOR_KW
                | WHILE_KW
                | PARALLEL_KW
                | SCOPE_KW
                | SELECT_KW
                | USING_KW
                | QUOTE_KW
                | COMPTIME_KW
                | TRY_KW
                | FAIL_KW
                | RETURN_KW
                | BREAK_KW
                | CONTINUE_KW
                | SPAWN_KW
                | YIELD_KW
        )
}

/// Prefix operators and keywords, then a postfix expression.
fn unary(p: &mut Parser, r: R) -> Option<CompletedMarker> {
    if p.at(IDENT) {
        foreign::prefix(p);
        if let Some(cm) = foreign::condition(p) {
            return Some(cm);
        }
        if !r.no_struct && foreign::block_word(p) {
            let cm = block_cm(p);
            return Some(postfix_ops(p, cm, r));
        }
    }
    let kind = match p.current() {
        IDENT | MINUS | BANG | TILDE | AMP if !p.at(IDENT) || foreign::at_not(p) => {
            let m = p.start();
            foreign::logic(p);
            p.bump();
            if !p.enter() {
                skip_balanced(p);
                return Some(m.complete(p, PREFIX_EXPR));
            }
            if unary(p, r).is_none() {
                p.error_expected("an expression");
            }
            p.leave();
            return Some(m.complete(p, PREFIX_EXPR));
        }
        TRY_KW => TRY_EXPR,
        FAIL_KW => FAIL_EXPR,
        RETURN_KW => RETURN_EXPR,
        SPAWN_KW => SPAWN_EXPR,
        YIELD_KW => YIELD_EXPR,
        BREAK_KW => BREAK_EXPR,
        CONTINUE_KW => CONTINUE_EXPR,
        COMPTIME_KW => COMPTIME_EXPR,
        _ => return postfix(p, r),
    };
    // Keyword prefixes take the whole expression to their right.
    let m = p.start();
    p.bump();
    match kind {
        CONTINUE_EXPR => {
            // `continue outer`: a label.
            if p.at(IDENT) {
                p.bump();
            }
        }
        BREAK_EXPR | RETURN_EXPR => {
            // `break outer` and `break value` look the same; names are
            // resolved later. In `break outer value`, the label is alone.
            if kind == BREAK_EXPR && label_and_value(p) {
                let label = p.start();
                p.bump();
                label.complete(p, NAME_REF);
            }
            if at_expr_start(p) {
                expr_r(p, r);
            }
        }
        SPAWN_EXPR if p.at(L_BRACE) => {
            // `spawn { … }` ends at its block, so `spawn { … }.join()` works.
            block(p);
            let cm = m.complete(p, SPAWN_EXPR);
            return Some(postfix_ops(p, cm, r));
        }
        _ => {
            if expr_r(p, r).is_none() {
                p.error_expected("an expression");
            }
            if kind == TRY_EXPR && p.at_word("context") && matches!(p.nth(1), STRING | STR_HEAD) {
                p.bump();
                primary(p, r);
            }
        }
    }
    Some(m.complete(p, kind))
}

/// A primary expression and its postfix operations.
fn postfix(p: &mut Parser, r: R) -> Option<CompletedMarker> {
    let lhs = primary(p, r)?;
    Some(postfix_ops(p, lhs, r))
}

/// Field accesses, calls, indexing and struct literals after `lhs`.
fn postfix_ops(p: &mut Parser, mut lhs: CompletedMarker, r: R) -> CompletedMarker {
    loop {
        lhs = match p.current() {
            DOT if p.nth_at(1, SPAWN_KW) && spawned_ahead(p, r) => {
                // `s.spawn work()`: `s` is a `Spawner`.
                let m = lhs.precede(p);
                p.bump();
                p.bump();
                if p.at(L_BRACE) {
                    block(p);
                } else {
                    expr_r(p, r);
                    return m.complete(p, SPAWN_EXPR);
                }
                m.complete(p, SPAWN_EXPR)
            }
            DOT if foreign::at_dot_await(p) => {
                let m = lhs.precede(p);
                p.bump();
                foreign::await_word(p);
                m.complete(p, FIELD_EXPR)
            }
            DOT if matches!(p.nth(1), IDENT | INT) || p.nth(1).is_keyword() => {
                let m = lhs.precede(p);
                p.bump();
                p.bump();
                let cm = m.complete(p, FIELD_EXPR);
                generic_suffix(p, cm)
            }
            QUESTION_DOT => {
                let m = lhs.precede(p);
                p.bump();
                if p.at(INT) {
                    p.bump();
                } else {
                    super::member_name(p);
                }
                m.complete(p, OPT_FIELD_EXPR)
            }
            L_PAREN => {
                let takes_pattern = takes_pattern(p, lhs);
                let m = lhs.precede(p);
                call_args(p, R_PAREN, takes_pattern);
                m.complete(p, CALL_EXPR)
            }
            L_BRACK => {
                let m = lhs.precede(p);
                arg_list(p, R_BRACK);
                m.complete(p, INDEX_EXPR)
            }
            L_BRACE
                if is_path_like(lhs)
                    && struct_lit_ahead(p)
                    && (!r.no_struct || block_follows_braces(p)) =>
            {
                let m = lhs.precede(p);
                struct_lit_body(p);
                m.complete(p, STRUCT_LIT)
            }
            L_BRACE if r.no_struct && is_path_like(lhs) && fields_ahead(p) => {
                p.error("a struct literal needs parentheses here: `(T { … })`");
                let m = lhs.precede(p);
                struct_lit_body(p);
                m.complete(p, STRUCT_LIT)
            }
            _ => break,
        };
    }
    // `Self` alone is a value, like the name of the type.
    match lhs.kind() {
        SELF_TYPE => lhs.turn_into(p, NAME_REF),
        _ => lhs,
    }
}

/// Whether `.spawn` at the current token starts a task: the body follows it.
/// In `cmd.spawn()`, it is the name of a method.
fn spawned_ahead(p: &mut Parser, r: R) -> bool {
    match p.nth(2) {
        IDENT | SELF_KW | SELF_TYPE_KW | TRY_KW | IF_KW | MATCH_KW | LOOP_KW | FOR_KW
        | WHILE_KW | SCOPE_KW | SELECT_KW | USING_KW => true,
        L_BRACE => !r.no_struct,
        _ => false,
    }
}

/// Whether the `{…}` group at the current token is followed by another `{`:
/// then, even where `{` starts a body, the first group is a struct literal
/// (`using Payments = Accepting {} { … }`).
fn block_follows_braces(p: &Parser) -> bool {
    let mut depth = 0;
    let mut i = 0;
    loop {
        match p.look(i) {
            L_BRACE | L_PAREN | L_BRACK => depth += 1,
            R_BRACE | R_PAREN | R_BRACK => {
                depth -= 1;
                if depth == 0 {
                    // `using A = One {}, B = Two {} { … }`
                    let another = [COMMA, IDENT, EQ];
                    return p.look(i + 1) == L_BRACE
                        || (1..).zip(another).all(|(n, k)| p.look(i + n) == k);
                }
            }
            EOF => return false,
            _ => {}
        }
        i += 1;
    }
}

/// Whether `cm` can name a struct type: `Point`, `geo.Point`, `SinglePtr<T>`, `Self`.
fn is_path_like(cm: CompletedMarker) -> bool {
    matches!(cm.kind(), NAME_REF | FIELD_EXPR | GENERIC_EXPR | SELF_TYPE)
}

/// After a name: `<…>` type arguments when the lookahead rule allows them.
fn generic_suffix(p: &mut Parser, cm: CompletedMarker) -> CompletedMarker {
    if p.at(LT) && types::type_args_ahead(p, 0).is_some() {
        let m = cm.precede(p);
        types::type_args(p);
        m.complete(p, GENERIC_EXPR)
    } else {
        cm
    }
}

/// Whether the `{` at the current token opens a struct literal's fields:
/// `{}`, `{ name: …`, `{ name, …`, `{ name }` or `{ ..base }`.
fn struct_lit_ahead(p: &mut Parser) -> bool {
    match p.look(1) {
        R_BRACE | DOT2 => true,
        IDENT => matches!(p.look(2), COLON | COMMA | R_BRACE),
        k => k.is_keyword() && p.look(2) == COLON,
    }
}

/// Whether the `{` at the current token can't start a block, because
/// `name: value` or `..base` follows. A block can start with a label.
fn fields_ahead(p: &mut Parser) -> bool {
    let label = [FOR_KW, WHILE_KW, LOOP_KW, PARALLEL_KW];
    match p.look(1) {
        IDENT => p.look(2) == COLON && !label.contains(&p.look(3)),
        k => k == DOT2,
    }
}

/// `{ a: 1, b, ..base }`
fn struct_lit_body(p: &mut Parser) {
    p.bump();
    while !p.at(R_BRACE) && !p.at(EOF) {
        if p.at(DOT2) {
            let s = p.start();
            p.bump();
            expr(p);
            s.complete(p, STRUCT_SPREAD);
        } else {
            let f = p.start();
            super::field_name(p);
            if p.eat(COLON) {
                expr(p);
            }
            f.complete(p, STRUCT_LIT_FIELD);
        }
        if !p.eat(COMMA) {
            break;
        }
    }
    p.expect(R_BRACE);
}

/// Whether `lhs`, before a `(`, names an assertion whose second argument is
/// a pattern.
fn takes_pattern(p: &mut Parser, lhs: CompletedMarker) -> bool {
    lhs.kind() == NAME_REF && matches!(p.last_text(), "expect_err" | "expect_match")
}

/// `(a, name: b)` or `[i]`, ending at `close`.
fn arg_list(p: &mut Parser, close: SyntaxKind) {
    call_args(p, close, false);
}

/// Like [`arg_list`]; with `then_pattern`, what follows the first argument
/// is a pattern.
fn call_args(p: &mut Parser, close: SyntaxKind, then_pattern: bool) {
    let m = p.start();
    p.bump();
    if close == R_BRACK && p.at(close) {
        p.error_expected("an index");
    }
    let mut first = true;
    while !p.at(close) && !p.at(EOF) {
        let a = p.start();
        if then_pattern && !std::mem::replace(&mut first, false) {
            patterns::pattern(p);
            a.complete(p, ARG);
            if !p.eat(COMMA) {
                break;
            }
            continue;
        }
        if (p.at(IDENT) || p.current().is_keyword()) && p.nth_at(1, COLON) && !p.nth_at(2, COLON) {
            p.bump();
            p.bump();
        }
        if expr_r(p, R::default()).is_none() {
            p.error_expected("an argument");
            a.abandon(p);
            if !p.at(COMMA) && !p.at(close) {
                p.err_and_bump("unexpected token in the arguments");
            }
        } else {
            a.complete(p, ARG);
        }
        if !p.eat(COMMA) {
            break;
        }
    }
    p.expect(close);
    m.complete(p, ARG_LIST);
}

/// A primary expression, or `None` (reporting nothing, consuming nothing)
/// when the current token can't start one.
fn primary(p: &mut Parser, r: R) -> Option<CompletedMarker> {
    let k = p.current();
    let cm = match k {
        INT | FLOAT | DURATION | CHAR | BYTE | BYTES | TRUE_KW | FALSE_KW | NONE_KW => {
            let m = p.start();
            p.bump();
            m.complete(p, LITERAL)
        }
        STRING | STR_HEAD => string(p),
        IDENT if matches!(p.nth(1), STRING | STR_HEAD) && p.joined(0) => string(p),
        IDENT
            if p.nth_at(1, COLON)
                && matches!(p.nth(2), LOOP_KW | FOR_KW | WHILE_KW | PARALLEL_KW) =>
        {
            labeled_loop(p)
        }
        IDENT if p.at_word("measure") && p.nth_at(1, L_BRACE) => {
            let m = p.start();
            p.bump();
            block(p);
            m.complete(p, MEASURE_EXPR)
        }
        IDENT if p.at_word("race") && p.nth_at(1, L_BRACE) => {
            let m = p.start();
            p.bump();
            block(p);
            m.complete(p, SCOPE_EXPR)
        }
        IDENT if p.at_word("timeout") && p.nth_at(1, L_PAREN) && timeout_block_ahead(p) => {
            let m = p.start();
            p.bump();
            arg_list(p, R_PAREN);
            block(p);
            m.complete(p, SCOPE_EXPR)
        }
        IDENT => {
            let m = p.start();
            p.bump();
            let cm = m.complete(p, NAME_REF);
            generic_suffix(p, cm)
        }
        SELF_KW | UNDERSCORE => {
            // `_` is only valid as the target of `_ = expr;`, checked later.
            let m = p.start();
            p.bump();
            m.complete(p, NAME_REF)
        }
        SELF_TYPE_KW => {
            let m = p.start();
            p.bump();
            m.complete(p, SELF_TYPE)
        }
        DOT if p.nth_at(1, IDENT) => {
            let m = p.start();
            p.bump();
            p.bump();
            if p.at(L_PAREN) {
                arg_list(p, R_PAREN);
            }
            m.complete(p, VARIANT_EXPR)
        }
        L_PAREN => paren_or_tuple(p),
        L_BRACK => list_or_map(p),
        L_BRACE => block_cm(p),
        FN_KW if matches!(p.nth(1), L_PAREN | L_BRACK) => closure(p),
        IF_KW => if_expr(p),
        MATCH_KW => match_expr(p),
        LOOP_KW | FOR_KW | WHILE_KW | PARALLEL_KW => loop_like(p, None),
        SCOPE_KW => {
            let m = p.start();
            p.bump();
            if p.eat(AS_KW) {
                name(p);
            }
            block(p);
            m.complete(p, SCOPE_EXPR)
        }
        SELECT_KW => select_expr(p),
        USING_KW => using_expr(p),
        AT if at_system_block(p) => {
            let m = p.start();
            p.bump();
            p.bump();
            block(p);
            m.complete(p, SYSTEM_EXPR)
        }
        QUOTE_KW => {
            // The body is code with `{…}` insertions in any position, so it is
            // kept as tokens and parsed after the insertions are made.
            let m = p.start();
            p.bump();
            if p.at(L_BRACE) {
                quoted(p);
            } else {
                p.error_expected("`{`");
            }
            m.complete(p, QUOTE_EXPR)
        }
        _ => {
            let _ = r;
            return None;
        }
    };
    Some(cm)
}

/// Whether `timeout(…)` is followed by a block: the scope form.
fn timeout_block_ahead(p: &Parser) -> bool {
    let mut depth = 0;
    let mut i = 1;
    loop {
        match p.look(i) {
            L_PAREN | L_BRACK | L_BRACE => depth += 1,
            R_PAREN | R_BRACK | R_BRACE => {
                depth -= 1;
                if depth == 0 {
                    return p.look(i + 1) == L_BRACE;
                }
            }
            EOF => return false,
            _ => {}
        }
        i += 1;
    }
}

/// `"text {value:spec} more"`, with an optional tag right before the quotes.
fn string(p: &mut Parser) -> CompletedMarker {
    let m = p.start();
    if p.at(IDENT) {
        p.bump(); // the tag
    }
    if p.eat(STRING) {
        return m.complete(p, STRING_EXPR);
    }
    p.bump(); // STR_HEAD
    loop {
        let i = p.start();
        if expr_r(p, R::default()).is_none() {
            p.error_expected("an expression inside `{…}`");
        }
        p.eat(FMT_SPEC);
        i.complete(p, INTERP);
        match p.current() {
            STR_MID => p.bump(),
            STR_TAIL => {
                p.bump();
                break;
            }
            EOF => break,
            _ => {
                p.error_expected("`}` to close the value in the string");
                // Skip to the end of the value.
                while !matches!(p.current(), STR_MID | STR_TAIL | EOF) {
                    p.bump();
                }
            }
        }
    }
    m.complete(p, STRING_EXPR)
}

/// `()`, `(e)`, `(a, b)`
fn paren_or_tuple(p: &mut Parser) -> CompletedMarker {
    let m = p.start();
    p.bump();
    let mut n = 0;
    let mut trailing_comma = false;
    while !p.at(R_PAREN) && !p.at(EOF) {
        if expr_r(p, R::default()).is_none() {
            p.error_expected("an expression");
            break;
        }
        n += 1;
        trailing_comma = p.eat(COMMA);
        if !trailing_comma {
            break;
        }
    }
    p.expect(R_PAREN);
    m.complete(
        p,
        if n == 1 && !trailing_comma {
            PAREN_EXPR
        } else {
            TUPLE_EXPR
        },
    )
}

/// `[a, b]`, `[]`, `[:]` or `[k: v, …]`
fn list_or_map(p: &mut Parser) -> CompletedMarker {
    let m = p.start();
    p.bump();
    if p.at(COLON) && p.nth_at(1, R_BRACK) {
        p.bump();
        p.bump();
        return m.complete(p, MAP_EXPR);
    }
    let mut is_map = None;
    while !p.at(R_BRACK) && !p.at(EOF) {
        let e = p.start();
        if expr_r(p, R::default()).is_none() {
            e.abandon(p);
            p.error_expected("an expression");
            break;
        }
        if p.at(SEMI) && is_map.is_none() {
            // `[value; count]`: a fixed-size array of copies.
            e.abandon(p);
            p.bump();
            expr(p);
            break;
        }
        // The first item says whether it is a map.
        let is_entry = p.at(COLON);
        if *is_map.get_or_insert(is_entry) != is_entry {
            p.error_expected(if is_entry { "`,` or `]`" } else { "`:`" });
        }
        if is_entry {
            p.bump();
            expr(p);
            e.complete(p, MAP_ENTRY);
        } else {
            e.abandon(p);
        }
        if !p.eat(COMMA) {
            break;
        }
    }
    p.expect(R_BRACK);
    m.complete(
        p,
        if is_map == Some(true) {
            MAP_EXPR
        } else {
            LIST_EXPR
        },
    )
}

/// `fn(a, b) => expr`, `fn(x: Int) -> Int { … }`, `fn[n = 1](x) => x + n`
fn closure(p: &mut Parser) -> CompletedMarker {
    let m = p.start();
    p.bump();
    if p.at(L_BRACK) {
        let c = p.start();
        p.bump();
        while !p.at(R_BRACK) && !p.at(EOF) {
            let cap = p.start();
            name(p);
            if p.eat(EQ) {
                expr(p);
            }
            cap.complete(p, CAPTURE);
            if !p.eat(COMMA) {
                break;
            }
        }
        p.expect(R_BRACK);
        c.complete(p, CAPTURE_LIST);
    }
    let params = p.start();
    p.expect(L_PAREN);
    while !p.at(R_PAREN) && !p.at(EOF) {
        let cp = p.start();
        foreign::convention(p);
        if p.at(MUT_KW) || p.at(OWN_KW) {
            p.bump();
        }
        if p.at(UNDERSCORE) {
            p.bump();
        } else if matches!(p.current(), L_PAREN | L_BRACK | DOT)
            || p.at(IDENT) && matches!(p.nth(1), DOT | L_PAREN | L_BRACE | AT)
        {
            patterns::pattern(p);
        } else {
            name(p);
        }
        if p.eat(COLON) {
            type_(p);
        }
        cp.complete(p, CLOSURE_PARAM);
        if !p.eat(COMMA) {
            break;
        }
    }
    p.expect(R_PAREN);
    params.complete(p, CLOSURE_PARAMS);
    if p.eat(ARROW) {
        type_(p);
        closure_fails(p);
        block(p);
    } else if p.eat(FAT_ARROW) {
        if arm_body(p).is_none() {
            p.error_expected("the closure's body");
        }
    } else {
        closure_fails(p);
        if p.at(L_BRACE) {
            block(p);
        } else {
            p.error_expected("`=>` or `->` after the closure's parameters");
        }
    }
    m.complete(p, CLOSURE)
}

/// The `fails` clause of a closure. It has no `with` clause.
fn closure_fails(p: &mut Parser) {
    types::fails(p);
    if p.at(WITH_KW) {
        p.error("a closure has no `with` clause: it uses the capabilities of the code around it");
        types::effects(p);
    }
}

fn if_expr(p: &mut Parser) -> CompletedMarker {
    let m = p.start();
    p.bump();
    expr_no_struct(p); // `if comptime cond` is a `comptime` prefix expression
    block(p);
    if p.eat(ELSE_KW) {
        if p.at(IF_KW) {
            if_expr(p);
        } else {
            block(p);
        }
    }
    m.complete(p, IF_EXPR)
}

fn match_expr(p: &mut Parser) -> CompletedMarker {
    let m = p.start();
    p.bump();
    p.eat(AMP);
    expr_no_struct(p);
    let arms = p.start();
    if p.expect(L_BRACE) {
        match_arms(p);
        p.expect(R_BRACE);
    }
    arms.complete(p, MATCH_ARMS);
    m.complete(p, MATCH_EXPR)
}

/// `pattern if guard => body,` repeated, up to the closing `}`.
fn match_arms(p: &mut Parser) {
    let mut last = usize::MAX;
    while !p.at(R_BRACE) && !p.at(EOF) {
        p.progress(&mut last);
        let arm = p.start();
        let before = p.events.len();
        patterns::pattern_with_type(p);
        if p.events.len() == before {
            // No pattern could be read: skip a token so that the loop advances.
            p.err_and_bump("expected a pattern");
            arm.complete(p, MATCH_ARM);
            continue;
        }
        if p.at(IF_KW) {
            let g = p.start();
            p.bump();
            expr(p);
            g.complete(p, MATCH_GUARD);
        }
        p.expect(FAT_ARROW);
        let errors = p.errors.len();
        let body = arm_body(p);
        if body.is_none() && p.errors.len() == errors {
            p.error_expected("the value of the arm");
        }
        let block_like = body.is_some_and(|b| ends_with_block(b.kind()));
        arm.complete(p, MATCH_ARM);
        if !p.eat(COMMA) && !p.at(R_BRACE) && !block_like {
            p.error_expected("`,` after the arm");
        }
    }
}

/// The body of a match arm: an expression, or an assignment (`r *= k`).
fn arm_body(p: &mut Parser) -> Option<CompletedMarker> {
    // A body that ends with a block ends at its `}`: the next line usually
    // starts with the next arm's pattern, such as `.Variant`.
    if at_block_like_start(p) {
        return block_like_expr(p);
    }
    let e = expr_r(p, R::default())?;
    if let Some(tokens) = at_assign_op(p) {
        let m = e.precede(p);
        (0..tokens).for_each(|_| p.bump());
        expr(p);
        return Some(m.complete(p, ASSIGN_STMT));
    }
    Some(e)
}

/// How many tokens the assignment operator here has.
fn at_assign_op(p: &mut Parser) -> Option<usize> {
    match p.current() {
        EQ | PLUSEQ | MINUSEQ | STAREQ | SLASHEQ | PERCENTEQ | PLUSPERCENTEQ | MINUSPERCENTEQ
        | STARPERCENTEQ | AMPEQ | PIPEEQ | CARETEQ | SHLEQ => Some(1),
        GT if p.joined(0) && p.nth_at(1, GT) && p.joined(1) && p.nth_at(2, EQ) => Some(3),
        _ => None,
    }
}

/// `label: loop`, `label: for …`, `label: while …`
fn labeled_loop(p: &mut Parser) -> CompletedMarker {
    let label = p.start();
    p.bump();
    p.bump();
    let l = label.complete(p, LABEL);
    loop_like(p, Some(l))
}

/// `loop { }`, `while c { }`, `parallel(args) for mut x in own xs { }`
fn loop_like(p: &mut Parser, label: Option<CompletedMarker>) -> CompletedMarker {
    let m = match label {
        Some(l) => l.precede(p),
        None => p.start(),
    };
    let kind = match p.current() {
        LOOP_KW => {
            p.bump();
            block(p);
            LOOP_EXPR
        }
        WHILE_KW => {
            p.bump();
            expr_no_struct(p);
            block(p);
            WHILE_EXPR
        }
        _ => {
            if p.eat(PARALLEL_KW) && p.at(L_PAREN) {
                arg_list(p, R_PAREN);
            }
            p.expect(FOR_KW);
            p.eat(MUT_KW);
            // `for i, x in …` is short for `for (i, x) in …`.
            let pat = p.start();
            patterns::pattern(p);
            if p.at(COMMA) {
                while p.eat(COMMA) {
                    patterns::pattern(p);
                }
                pat.complete(p, TUPLE_PAT);
            } else {
                pat.abandon(p);
            }
            p.expect(IN_KW);
            p.eat(OWN_KW);
            expr_no_struct(p);
            block(p);
            FOR_EXPR
        }
    };
    m.complete(p, kind)
}

/// `select { v = rx.recv() => …, after(1s) => …, default => … }`
fn select_expr(p: &mut Parser) -> CompletedMarker {
    let m = p.start();
    p.bump();
    p.expect(L_BRACE);
    let mut last = usize::MAX;
    while !p.at(R_BRACE) && !p.at(EOF) {
        p.progress(&mut last);
        let arm = p.start();
        if p.at_word("after") && p.nth_at(1, L_PAREN) {
            p.bump();
            arg_list(p, R_PAREN);
        } else if p.at_word("default") && p.nth_at(1, FAT_ARROW) {
            p.bump();
        } else {
            patterns::pattern(p);
            p.expect(EQ);
            expr_no_struct(p);
        }
        p.expect(FAT_ARROW);
        let body = expr_r(p, R::default());
        let block_like = body.is_some_and(|b| ends_with_block(b.kind()));
        arm.complete(p, SELECT_ARM);
        if !p.eat(COMMA) && !p.at(R_BRACE) && !block_like {
            p.error_expected("`,` after the arm");
        }
    }
    p.expect(R_BRACE);
    m.complete(p, SELECT_EXPR)
}

/// `using Clock = FakeClock.new(), Rand = SeededRand.new(0) { … }`
fn using_expr(p: &mut Parser) -> CompletedMarker {
    let m = p.start();
    p.bump();
    loop {
        let b = p.start();
        types::type_(p);
        p.expect(EQ);
        expr_no_struct(p);
        b.complete(p, USING_BINDING);
        if !p.eat(COMMA) {
            break;
        }
    }
    block(p);
    m.complete(p, USING_EXPR)
}

/// Whether an expression of this kind ends with a block, so that it needs no
/// `;` as a statement and no `,` as a match arm.
fn ends_with_block(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        BLOCK
            | IF_EXPR
            | MATCH_EXPR
            | LOOP_EXPR
            | FOR_EXPR
            | WHILE_EXPR
            | SCOPE_EXPR
            | SELECT_EXPR
            | USING_EXPR
            | SYSTEM_EXPR
            | QUOTE_EXPR
            | SPAWN_EXPR
            | MEASURE_EXPR
    )
}

/// Parses a block, or reports one missing.
/// The braces of a `quote` and the code inside. `{` with an expression right
/// behind it, as in `{T}`, inserts a value; `{ x }` is code.
fn quoted(p: &mut Parser) {
    p.bump();
    let mut open = vec![R_BRACE];
    while let Some(&close) = open.last() {
        match p.current() {
            EOF => {
                p.error_expected("`}`");
                return;
            }
            L_BRACE if p.next_joined() && !p.nth_at(1, R_BRACE) => {
                let m = p.start();
                p.bump();
                expr(p);
                p.expect(R_BRACE);
                m.complete(p, QUOTE_INSERT);
                continue;
            }
            L_BRACE => open.push(R_BRACE),
            L_PAREN => open.push(R_PAREN),
            L_BRACK => open.push(R_BRACK),
            STR_HEAD => open.push(STR_TAIL),
            k if k == close => {
                open.pop();
            }
            _ => {}
        }
        p.bump();
    }
}

pub(crate) fn block(p: &mut Parser) {
    if p.at(L_BRACE) {
        block_cm(p);
    } else {
        p.error_expected("a block `{ … }`");
    }
}

fn block_cm(p: &mut Parser) -> CompletedMarker {
    let m = p.start();
    if !p.enter() {
        skip_balanced(p);
        return m.complete(p, BLOCK);
    }
    p.bump();
    let mut last = usize::MAX;
    while !p.at(R_BRACE) && !p.at(EOF) {
        p.progress(&mut last);
        statement(p);
    }
    p.expect(R_BRACE);
    p.leave();
    m.complete(p, BLOCK)
}

/// A block-like expression at the start of a statement or a match arm. It
/// ends at its `}`, unless `.name`, `?.name` or `catch` follows directly
/// (grammar.md, "Where a block-like expression ends").
fn block_like_expr(p: &mut Parser) -> Option<CompletedMarker> {
    let r = R::default();
    let e = if p.at(SPAWN_KW) {
        let m = p.start();
        p.bump();
        block(p);
        m.complete(p, SPAWN_EXPR)
    } else {
        primary(p, r)?
    };
    if (p.at(DOT) || p.at(QUESTION_DOT)) && p.after_joined() {
        let e = postfix_ops(p, e, r);
        return Some(continue_binary(p, e, r));
    }
    if p.at(CATCH_KW) {
        return Some(continue_binary(p, e, r));
    }
    Some(e)
}

/// Goes on parsing binary operators and `catch` after the operand `lhs`.
fn continue_binary(p: &mut Parser, lhs: CompletedMarker, r: R) -> CompletedMarker {
    let mut lhs = binary_rest(p, lhs, 0, r);
    while p.at(CATCH_KW) {
        let m = lhs.precede(p);
        p.bump();
        let arms = p.at(L_BRACE);
        catch_handler(p, r);
        lhs = m.complete(p, CATCH_EXPR);
        if arms {
            lhs = postfix_ops(p, lhs, r);
        }
    }
    lhs
}

/// Whether `@system {` comes next: a block, and no attribute of an item.
pub(super) fn at_system_block(p: &mut Parser) -> bool {
    p.at(AT) && p.nth_word(1, "system") && p.nth_at(2, L_BRACE)
}

/// Keywords that start an expression that ends with a block.
fn at_block_like_start(p: &mut Parser) -> bool {
    match p.current() {
        IF_KW | MATCH_KW | LOOP_KW | FOR_KW | WHILE_KW | PARALLEL_KW | SCOPE_KW | SELECT_KW
        | USING_KW | L_BRACE => true,
        SPAWN_KW => p.nth_at(1, L_BRACE),
        AT => at_system_block(p),
        IDENT => {
            (p.nth_at(1, COLON) && matches!(p.nth(2), LOOP_KW | FOR_KW | WHILE_KW | PARALLEL_KW))
                || ((p.at_word("race") || p.at_word("measure")) && p.nth_at(1, L_BRACE))
        }
        _ => false,
    }
}

/// One statement of a block. A tail expression (the block's value) is left
/// without an `EXPR_STMT` node.
pub(crate) fn statement(p: &mut Parser) {
    if foreign::at_variable(p) {
        let m = p.start();
        foreign::variable(p, true);
        patterns::pattern(p);
        if p.eat(COLON) {
            type_(p);
        }
        if p.eat(EQ) {
            expr(p);
        }
        if p.at(ELSE_KW) {
            foreign::let_else(p);
        } else {
            semi(p);
        }
        m.complete(p, LET_STMT);
        return;
    }
    foreign::block_word(p);
    match p.current() {
        SEMI => {
            p.bump(); // an empty statement
            return;
        }
        VAL_KW | MUT_KW => {
            let m = p.start();
            p.bump();
            patterns::pattern(p);
            if p.eat(COLON) {
                type_(p);
            }
            if p.eat(EQ) {
                expr(p);
            }
            semi(p);
            m.complete(p, LET_STMT);
            return;
        }
        DEFER_KW | ERRDEFER_KW => {
            let m = p.start();
            p.bump();
            if p.at(L_BRACE) {
                block(p);
                p.eat(SEMI);
            } else {
                expr(p);
                semi(p);
            }
            m.complete(p, DEFER_STMT);
            return;
        }
        GUARD_KW => {
            let m = p.start();
            p.bump();
            expr_no_struct(p);
            p.expect(ELSE_KW);
            block(p);
            p.eat(SEMI);
            m.complete(p, GUARD_STMT);
            return;
        }
        _ => {}
    }
    if p.at(IDENT) && items::at_export(p) {
        p.err_and_bump(items::EXPORT_IN_BLOCK);
        return;
    }
    if items::item_in_block(p) {
        return;
    }

    let m = p.start();
    let block_like = at_block_like_start(p);
    let e = if block_like {
        block_like_expr(p)
    } else {
        expr_r(p, R::default())
    };
    let Some(e) = e else {
        m.abandon(p);
        let message = if items::at_export(p) {
            items::EXPORT_IN_BLOCK.to_string()
        } else {
            format!("expected a statement, found {}", p.found())
        };
        p.err_and_bump(message);
        return;
    };

    // Assignment: `place op expr`.
    if let Some(tokens) = at_assign_op(p) {
        (0..tokens).for_each(|_| p.bump());
        expr(p);
        semi(p);
        m.complete(p, ASSIGN_STMT);
        return;
    }

    if p.eat(SEMI) {
        m.complete(p, EXPR_STMT);
    } else if p.at(R_BRACE) || p.at(EOF) {
        m.abandon(p); // the tail
    } else if block_like && ends_with_block(e.kind()) {
        m.complete(p, EXPR_STMT);
    } else {
        p.error_expected("`;`");
        m.complete(p, EXPR_STMT);
    }
}

/// The `;` that ends a statement. It may be left out before the `}` that
/// closes the block (grammar.md, statement terminators).
fn semi(p: &mut Parser) {
    if !p.eat(SEMI) && !p.at(R_BRACE) && !p.at(EOF) {
        p.error_expected("`;`");
    }
}
