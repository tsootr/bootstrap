//! Constructs of other languages (`E0001`, `https://github.com/tsootr/reference/blob/main/keywords.md`).
//!
//! The words are ordinary names wherever a name can stand. They are
//! recognised by what follows: `class Foo`, `let x` and `async fn` mean
//! nothing else. After the message, the parser goes on as if the form of
//! Tsootr was written, so that one mistake gives one error.

use super::{exprs, patterns, skip_balanced, types};
use crate::kind::SyntaxKind::*;
use crate::parser::{CompletedMarker, Parser};

fn at_one_of(p: &mut Parser, words: &[&str]) -> bool {
    p.at(IDENT) && words.contains(&p.nth_text(0))
}

/// `let x`, `var x`, `const X`, `static X`, and `let (a, b) =`.
pub(super) fn at_variable(p: &mut Parser) -> bool {
    if !at_one_of(p, &["let", "var", "const", "static"]) {
        return false;
    }
    match p.nth(1) {
        IDENT | MUT_KW | UNDERSCORE => true,
        // `let(a, b)` alone is a call.
        L_PAREN => {
            let (mut depth, mut i) = (0u32, 1);
            loop {
                match p.look(i) {
                    L_PAREN => depth += 1,
                    R_PAREN => depth -= 1,
                    EOF => return false,
                    _ => {}
                }
                i += 1;
                if depth == 0 {
                    return p.look(i) == EQ;
                }
            }
        }
        _ => false,
    }
}

/// The `else { … }` after `let pattern = value`.
pub(super) fn let_else(p: &mut Parser) {
    if p.eat(ELSE_KW) {
        exprs::block(p);
        p.eat(SEMI);
    }
}

/// Reports the word of [`at_variable`], and takes it with a `mut` after it.
/// Outside functions, nothing can be `mut`.
pub(super) fn variable(p: &mut Parser, in_function: bool) {
    let word = p.nth_text(0);
    let mutable = p.nth_at(1, MUT_KW);
    let at = if mutable { 2 } else { 1 };
    let name = match p.nth(at) {
        IDENT if p.nth_at(at + 1, L_PAREN) => None,
        IDENT => Some(p.nth_text(at)),
        _ => None,
    };
    let help = match (word, name) {
        ("static", _) | (_, Some(_)) if word == "static" || !in_function => {
            let name = name.unwrap_or("X");
            format!(
                "write `val {name} = …`: outside functions, its value is computed when the program is built"
            )
        }
        ("const", Some(n)) => format!("write `val {n} = …`"),
        (_, Some(n)) if mutable => format!("write `mut {n} = …`"),
        (_, Some(n)) => {
            format!("write `val {n} = …`, or `mut {n} = …` for a variable that changes")
        }
        (_, None) if p.nth_at(at, IDENT) => {
            "write `guard value is pattern else { … }`, or use `match`".to_string()
        }
        _ => "write `val`, or `mut` for variables that change".to_string(),
    };
    p.foreign(format!("Tsootr has no `{word}`"), help);
    p.bump();
    p.eat(MUT_KW);
}

/// Whether a declaration starts here that [`modifiers`] or [`declaration`]
/// takes, and not a closure.
pub(super) fn at_item(p: &mut Parser) -> bool {
    if at_enum(p) {
        return true;
    }
    if at_one_of(p, DECLARATIONS) {
        return p.nth_at(1, IDENT);
    }
    let mut i = 0;
    while p.look(i) == IDENT && MODIFIERS.contains(&p.nth_text(i)) {
        i += 1;
    }
    i > 0
        && match p.look(i) {
            FN_KW => p.look(i + 1) == IDENT,
            IMPL_KW | TRAIT_KW => p.nth_text(i - 1) == "unsafe",
            _ => false,
        }
}

/// Whether `enum Name {` or `enum Name<` stands here. `enum` is a name like any
/// other, so what follows says that a declaration is meant.
pub(super) fn at_enum(p: &mut Parser) -> bool {
    p.at_word("enum") && p.nth_at(1, IDENT) && matches!(p.look(2), L_BRACE | LT)
}

/// Reports `enum`; what follows is read like a `variant`.
pub(super) fn enum_word(p: &mut Parser) {
    p.foreign("Tsootr has no `enum`".to_string(), "write `variant`");
}

const MODIFIERS: &[&str] = &["async", "unsafe", "gen", "static"];
const DECLARATIONS: &[&str] = &["class", "actor", "effect", "macro"];

/// Reports and takes the words before `fn`, `impl` or `trait` that Tsootr
/// doesn't have: `async fn`, `unsafe impl`.
pub(super) fn modifiers(p: &mut Parser) {
    if at_item(p) {
        while at_one_of(p, MODIFIERS) {
            word(p);
        }
    }
}

/// Reports a word that is left out in Tsootr, and takes it.
fn word(p: &mut Parser) {
    let word = p.nth_text(0);
    let help = match word {
        "async" => "remove it: any function can wait, and `spawn` starts a task",
        "await" => "remove it: a call waits for its result by itself",
        "unsafe" => "remove it, or write `@system` in a package that contains system code",
        "gen" => "implement `Iterator`, whose `next` gives one item at a time",
        _ => "remove it: a function in an `impl` block without `self` belongs to the type",
    };
    p.foreign(format!("Tsootr has no `{word}`"), help);
    p.bump();
}

/// `class Foo …`, and other declarations without a counterpart. Reports and
/// skips the whole declaration; returns whether there was one.
pub(super) fn declaration(p: &mut Parser) -> bool {
    if !at_one_of(p, DECLARATIONS) || !p.nth_at(1, IDENT) {
        return false;
    }
    let name = p.nth_text(1);
    let (what, help) = match p.nth_text(0) {
        "class" => (
            "classes",
            format!(
                "use `struct {name} {{ … }}` with `impl {name} {{ … }}`; for types that share functions, use a `trait`"
            ),
        ),
        "actor" => (
            "actors",
            "use a task that owns the data and receives from a channel".to_string(),
        ),
        "effect" => (
            "effects",
            format!("use a capability: `capability trait {name} {{ … }}`"),
        ),
        _ => (
            "macros",
            "use a function, a `comptime` function, or a `derive`".to_string(),
        ),
    };
    p.foreign(format!("Tsootr has no {what}"), help);
    p.bump();
    loop {
        match p.current() {
            EOF | R_BRACE => break,
            L_BRACE => {
                skip_balanced(p);
                break;
            }
            L_PAREN | L_BRACK => skip_balanced(p),
            SEMI => {
                p.bump();
                break;
            }
            // The declaration has no body, and the next one starts.
            k if k.is_keyword() && p.at_line_start() => break,
            _ => p.bump(),
        }
    }
    true
}

/// `struct A extends B`, `trait A extends B`.
pub(super) fn extends(p: &mut Parser, is_trait: bool) {
    if !p.at_word("extends") {
        return;
    }
    let help = match is_trait {
        true => "write `trait A: B`",
        false => "put the other struct in a field, or the functions they share in a `trait`",
    };
    p.foreign("Tsootr has no `extends`", help);
    p.bump();
    loop {
        types::type_(p);
        if !p.eat(COMMA) {
            break;
        }
    }
}

/// `inout x: T` and `sink x: T`, and `x: inout T`. Reports and takes the
/// word; returns whether there was one.
pub(super) fn convention(p: &mut Parser) -> bool {
    if !at_one_of(p, &["inout", "sink"]) || !matches!(p.nth(1), IDENT | SELF_KW | L_BRACK) {
        return false;
    }
    let (what, own) = match p.nth_text(0) {
        "inout" => ("in-out", "mut"),
        _ => ("ownership-taking", "own"),
    };
    let form = match p.nth(1) {
        SELF_KW => format!("{own} self"),
        IDENT if p.nth_at(2, COLON) => format!("{own} {}: T", p.nth_text(1)),
        _ => format!("{own} x: T"),
    };
    let help = format!("write `{own}` before the name of the parameter");
    p.foreign(format!("Tsootr writes {what} parameters as `{form}`"), help);
    p.bump();
    true
}

/// `unsafe { … }` and `async { … }`: reports and takes the word before the
/// block.
pub(super) fn block_word(p: &mut Parser) -> bool {
    let found = at_one_of(p, &["unsafe", "async"]) && p.nth_at(1, L_BRACE);
    if found && p.nth_text(0) == "async" {
        p.foreign(
            "Tsootr has no `async`",
            "write `spawn { … }` for a task, inside a `scope`",
        );
        p.bump();
    } else if found {
        word(p);
    }
    found
}

/// `await f()` and `async fn(x) => …`: reports and takes the word before an
/// expression.
pub(super) fn prefix(p: &mut Parser) {
    if p.at_word("await") && matches!(p.nth(1), IDENT | SELF_KW)
        || p.at_word("async") && p.nth_at(1, FN_KW)
    {
        word(p);
    }
}

/// `f().await`, with the current token at the `.`. After a variable, it
/// could be a field.
pub(super) fn at_dot_await(p: &mut Parser) -> bool {
    p.nth_word(1, "await") && !p.nth_at(2, L_PAREN) && p.last_text() == ")"
}

/// The word of [`at_dot_await`].
pub(super) fn await_word(p: &mut Parser) {
    word(p);
}

/// `let some(x) = value` as a condition.
pub(super) fn condition(p: &mut Parser) -> Option<CompletedMarker> {
    if !p.at_word("let") || !matches!(p.nth(1), IDENT | DOT | UNDERSCORE) {
        return None;
    }
    if p.nth_at(1, DOT) && p.next_joined() {
        return None; // `let.field`
    }
    let m = p.start();
    p.foreign(
        "Tsootr has no `let` in a condition",
        "write `value is pattern`, such as `if user is some(u) { … }`",
    );
    p.bump();
    patterns::pattern(p);
    if p.expect(EQ) {
        exprs::expr_no_struct(p);
    }
    Some(m.complete(p, ERROR_NODE))
}

/// `dyn Trait`.
pub(super) fn dyn_word(p: &mut Parser) {
    p.foreign(
        "Tsootr has no `dyn`",
        "leave it out: the name of a trait is already a type",
    );
    p.bump();
}

/// The level of `and` or `or` after an operand, where no name can stand.
pub(super) fn logic_level(p: &mut Parser) -> Option<u8> {
    match p.nth_text(0) {
        "or" => Some(2),
        "and" => Some(3),
        _ => None,
    }
}

/// `not x`: before another operand, `not` can't be a name. `not (x)` could
/// be a call; the checker reports it when there is no such function.
pub(super) fn at_not(p: &mut Parser) -> bool {
    p.at_word("not")
        && match p.nth(1) {
            IDENT => !matches!(p.nth_text(1), "and" | "or"),
            SELF_KW | TRUE_KW | FALSE_KW | BANG | TRY_KW | MATCH_KW => true,
            _ => false,
        }
}

/// Reports the word of an operator, if it is one.
pub(super) fn logic(p: &mut Parser) {
    if !p.at(IDENT) {
        return;
    }
    let (word, help) = match p.nth_text(0) {
        "and" => ("and", "write `a && b`"),
        "or" => ("or", "write `a || b`"),
        _ => ("not", "write `!a`"),
    };
    p.foreign(format!("Tsootr has no operator `{word}`"), help);
}
