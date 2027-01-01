//! Files, imports, attributes and declarations.

use super::types::{bounds, effects, fails_and_effects, result, type_};
use super::{exprs, foreign, member_name, name, patterns, skip_balanced};
use crate::kind::SyntaxKind::{self, *};
use crate::parser::{Marker, Parser};

/// Keywords that start an item, used to resynchronise after an error.
const ITEM_START: &[SyntaxKind] = &[
    IMPORT_KW,
    FN_KW,
    STRUCT_KW,
    ENUM_KW,
    TRAIT_KW,
    IMPL_KW,
    TYPE_KW,
    VAL_KW,
    CONTRACT_KW,
    DERIVE_KW,
    TEST_KW,
    BENCH_KW,
    FUZZ_KW,
    EXPORT_KW,
    AT,
    CAPABILITY_KW,
    COMPTIME_KW,
];

/// Parses an import or an item at the top level of a file.
pub(crate) fn item_or_import(p: &mut Parser) {
    if p.at(IMPORT_KW) {
        import(p);
    } else if !item(p) {
        recover(
            p,
            "expected an item: `fn`, `struct`, `variant`, `trait`, `impl`, `val`, `test`, …",
        );
    }
}

/// Reports an error and skips tokens up to the next item.
fn recover(p: &mut Parser, message: &str) {
    p.error(format!("{message}, found {}", p.found()));
    let m = p.start();
    // The current token couldn't start an item, so it is always skipped,
    // even when it is one of `ITEM_START` (`comptime` without `fn`).
    let mut first = true;
    loop {
        match p.current() {
            EOF => break,
            L_BRACE | L_PAREN | L_BRACK => skip_balanced(p),
            k if !first && ITEM_START.contains(&k) && p.at_line_start() => break,
            _ => p.bump(),
        }
        first = false;
    }
    m.complete(p, ERROR_NODE);
}

/// Inside `{ … }` of items: reports one error and skips to the next item or
/// to the closing `}`.
fn recover_in_braces(p: &mut Parser, message: &str) {
    p.error(format!("{message}, found {}", p.found()));
    let m = p.start();
    // The current token couldn't start an item, so it is always skipped,
    // even when it is one of `ITEM_START` (`comptime` without `fn`).
    let mut first = true;
    loop {
        match p.current() {
            EOF | R_BRACE => break,
            L_BRACE | L_PAREN | L_BRACK => skip_balanced(p),
            k if !first && ITEM_START.contains(&k) => break,
            _ => p.bump(),
        }
        first = false;
    }
    m.complete(p, ERROR_NODE);
}

/// `import std/fs.{File, Path as P};`
fn import(p: &mut Parser) {
    let m = p.start();
    p.bump();
    let path = p.start();
    if p.eat(TILDE) {
        while p.eat(SLASH) {
            segment(p);
        }
    } else {
        segment(p);
        while p.eat(SLASH) {
            segment(p);
        }
    }
    path.complete(p, IMPORT_PATH);
    if p.at(DOT) && p.nth_at(1, L_BRACE) {
        p.bump();
        let list = p.start();
        p.bump();
        while !p.at(R_BRACE) && !p.at(EOF) {
            let it = p.start();
            name(p);
            if p.eat(AS_KW) {
                name(p);
            }
            it.complete(p, IMPORT_ITEM);
            if !p.eat(COMMA) {
                break;
            }
        }
        p.expect(R_BRACE);
        list.complete(p, IMPORT_LIST);
    }
    if p.eat(AS_KW) {
        name(p);
    }
    p.expect(SEMI);
    m.complete(p, IMPORT);
}

/// A path segment of an import: a name, which may be spelled like a keyword.
/// Names joined by `.` or `-` with no space form one segment, as in the
/// package name `github.com/tsootr/postgres`; `.{` starts the item list.
fn segment(p: &mut Parser) {
    let is_name = |k: SyntaxKind| k == IDENT || k.is_keyword();
    if is_name(p.current()) {
        p.bump();
        while (p.at(DOT) || p.at(MINUS))
            && p.after_joined()
            && p.next_joined()
            && is_name(p.look(1))
        {
            p.bump();
            p.bump();
        }
    } else {
        p.error_expected("a module name");
    }
}

/// Parses an item if one starts here. Returns `false`, consuming nothing,
/// when the current token can't start an item.
pub(crate) fn item(p: &mut Parser) -> bool {
    item_in(p, Within::Module)
}

/// The error for `export` in a function (R1249).
pub(crate) const EXPORT_IN_BLOCK: &str =
    "`export` can't stand in a function: nothing outside sees what is declared here";

/// The error for any other declaration in a function (R0464).
const ONLY_FUNCTIONS: &str = "only a function can be declared in a function; if this is meant to be outside, a `}` is missing before it";

/// What an item is written in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Within {
    Module,
    Block,
    Trait,
    Impl,
}

fn item_in(p: &mut Parser, within: Within) -> bool {
    let m = p.start();
    let has_attrs = attributes(p);
    if within == Within::Block && at_export(p) {
        p.error(EXPORT_IN_BLOCK);
    }
    let has_vis = visibility(p, within);
    foreign::modifiers(p);
    if within == Within::Block
        && matches!(
            p.current(),
            STRUCT_KW
                | ENUM_KW
                | TRAIT_KW
                | CAPABILITY_KW
                | IMPL_KW
                | TYPE_KW
                | VAL_KW
                | CONTRACT_KW
                | DERIVE_KW
                | TEST_KW
                | BENCH_KW
                | FUZZ_KW
        )
    {
        p.error(ONLY_FUNCTIONS);
    }
    let kind = match p.current() {
        FN_KW => {
            fn_decl(p);
            FN_DECL
        }
        COMPTIME_KW if p.nth_at(1, FN_KW) => {
            p.bump();
            fn_decl(p);
            FN_DECL
        }
        STRUCT_KW => struct_decl(p),
        ENUM_KW => enum_decl(p),
        _ if foreign::at_enum(p) => {
            foreign::enum_word(p);
            enum_decl(p)
        }
        TRAIT_KW | CAPABILITY_KW => trait_decl(p),
        IMPL_KW => impl_decl(p),
        TYPE_KW => type_alias(p),
        VAL_KW => const_decl(p, within),
        CONTRACT_KW => contract_decl(p),
        DERIVE_KW => derive_decl(p),
        TEST_KW => test_decl(p),
        BENCH_KW => {
            p.bump();
            p.expect(STRING);
            exprs::block(p);
            BENCH_DECL
        }
        FUZZ_KW => {
            p.bump();
            p.expect(STRING);
            param_list(p);
            exprs::block(p);
            FUZZ_DECL
        }
        IDENT if p.at_word("subscript") => subscript_decl(p),
        _ if foreign::at_variable(p) => {
            foreign::variable(p, false);
            const_rest(p, Within::Module)
        }
        _ if foreign::declaration(p) => ERROR_NODE,
        SUBSCRIPT_KW => subscript_decl(p),
        _ => {
            if has_attrs || has_vis {
                p.error_expected("an item after the attributes");
                m.complete(p, ERROR_NODE);
                return true;
            }
            m.abandon(p);
            return false;
        }
    };
    m.complete(p, kind);
    true
}

/// Parses attributes; returns whether there were any.
pub(crate) fn attributes(p: &mut Parser) -> bool {
    let mut any = false;
    while p.at(AT) {
        any = true;
        attribute(p);
    }
    any
}

/// `@name`, `@name(args)` or `@{ name, name: value, name: (args) }`.
fn attribute(p: &mut Parser) {
    let m = p.start();
    p.bump();
    if p.at(L_BRACE) {
        p.bump();
        while !p.at(R_BRACE) && !p.at(EOF) {
            let e = p.start();
            attr_name(p);
            if p.eat(COLON) {
                if p.at(L_PAREN) {
                    attr_args(p);
                } else {
                    exprs::expr(p);
                }
            }
            e.complete(p, ATTRIBUTE);
            if !p.eat(COMMA) {
                break;
            }
        }
        p.expect(R_BRACE);
        m.complete(p, ATTRIBUTE_BLOCK);
        return;
    }
    attr_name(p);
    if p.at(L_PAREN) {
        attr_args(p);
    }
    m.complete(p, ATTRIBUTE);
}

/// An attribute name: an identifier, possibly spelled like a keyword (`@test`).
fn attr_name(p: &mut Parser) {
    if p.at(IDENT) || p.current().is_keyword() {
        p.bump();
    } else {
        p.error_expected("an attribute name");
    }
}

/// `(a, name: value, …)`
fn attr_args(p: &mut Parser) {
    p.expect(L_PAREN);
    while !p.at(R_PAREN) && !p.at(EOF) {
        let a = p.start();
        if (p.at(IDENT) || p.current().is_keyword()) && p.nth_at(1, COLON) {
            p.bump();
            p.bump();
        }
        exprs::expr(p);
        a.complete(p, ATTR_ARG);
        if !p.eat(COMMA) {
            break;
        }
    }
    p.expect(R_PAREN);
}

/// Whether `export` stands here, or `pub`, which other languages write.
pub(crate) fn at_export(p: &mut Parser) -> bool {
    p.at(EXPORT_KW) || at_pub(p)
}

/// Whether the name `pub` stands here as the word of another language: before
/// an item, a name, or `(…)` and one of them.
fn at_pub(p: &mut Parser) -> bool {
    if !p.at_word("pub") {
        return false;
    }
    let after = match p.nth(1) {
        L_PAREN if p.nth_at(2, IDENT) && p.nth_at(3, R_PAREN) => 4,
        _ => 1,
    };
    p.nth_at(after, IDENT) || ITEM_START.contains(&p.look(after))
}

/// Takes `export` or `pub`, with `(package)` after it.
fn export_word(p: &mut Parser) {
    let is_foreign = at_pub(p);
    p.bump();
    if p.at(L_PAREN) {
        p.bump();
        if p.at_word("package") || is_foreign {
            p.bump();
        } else {
            p.error_expected("`package`");
        }
        p.expect(R_PAREN);
    }
}

/// `export`, `export(package)`, and the words that say what other packages
/// can do: `readonly` or `opaque` before `struct`, and `helper` before a
/// member of an `impl` block. Returns whether any is present.
fn visibility(p: &mut Parser, within: Within) -> bool {
    let word = |p: &mut Parser, n: usize| {
        ["readonly", "opaque", "helper"]
            .into_iter()
            .find(|w| p.nth_word(n, w))
            .filter(|_| {
                ITEM_START.contains(&p.look(n + 1))
                    || p.look(n + 1) == SUBSCRIPT_KW
                    || p.nth_word(n + 1, "subscript")
            })
    };
    if !at_export(p) && word(p, 0).is_none() {
        return false;
    }
    let m = p.start();
    if at_export(p) {
        let inside = matches!(within, Within::Impl | Within::Trait);
        if at_pub(p) {
            let help = match (inside, p.nth_at(1, L_PAREN)) {
                (true, _) => "remove it: a member is as visible as its type",
                (_, true) => "write `export(package)`",
                _ => "write `export`",
            };
            p.foreign("Tsootr has no `pub`", help);
        } else if within == Within::Impl {
            p.error("a member is as visible as its type: remove `export`, or write `helper` to keep it inside the package");
        } else if within == Within::Trait {
            p.error("a trait says who sees its functions, so `export` can't stand here");
        }
        export_word(p);
    }
    if let Some(w) = word(p, 0) {
        let fits = match w {
            "helper" => within == Within::Impl,
            _ => p.nth_at(1, STRUCT_KW),
        };
        if !fits {
            let what = match w {
                "helper" => "members of an `impl` block",
                _ => "structs",
            };
            p.error(format!("`{w}` is only for {what}"));
        }
        p.bump();
    }
    m.complete(p, VISIBILITY);
    true
}

/// A field has no visibility of its own (R0508): reports one.
fn field_visibility(p: &mut Parser) {
    let pub_ = at_pub(p);
    // A field can be named by a keyword.
    if !pub_ && !(p.at(EXPORT_KW) && !p.nth_at(1, COLON)) {
        return;
    }
    let m = p.start();
    let help = "the struct says what other packages can do with its fields";
    match pub_ {
        true => p.foreign("Tsootr has no `pub`", format!("remove it: {help}")),
        false => p.error(format!("a field has no `export` of its own: {help}")),
    }
    export_word(p);
    m.complete(p, VISIBILITY);
}

/// `fn name<T>(params) -> R fails E with C where … requires … { body }`,
/// with the current token at `fn`.
pub(crate) fn fn_decl(p: &mut Parser) {
    p.expect(FN_KW);
    member_name(p);
    if p.at(LT) {
        generic_params(p);
    }
    param_list(p);
    if p.at(ARROW) {
        result(p);
    } else {
        p.error_expected("the return type, `-> ()` if there is no result");
    }
    fails_and_effects(p);
    if p.at(WHERE_KW) {
        where_clause(p);
    }
    contract_clauses(p);
    fn_body(p);
}

/// The body of a function: a block, `=> expr;`, or `;` for a declaration
/// without a body.
fn fn_body(p: &mut Parser) {
    match p.current() {
        L_BRACE => exprs::block(p),
        FAT_ARROW => {
            let m = p.start();
            p.bump();
            exprs::expr(p);
            p.expect(SEMI);
            m.complete(p, FN_BODY);
        }
        SEMI => p.bump(),
        _ => p.error_expected("a function body `{ … }`"),
    }
}

/// `requires …, …` and `ensures …, …` clause lists.
fn contract_clauses(p: &mut Parser) {
    while p.at_word("requires") || p.at_word("ensures") {
        let m = p.start();
        p.bump();
        loop {
            clause(p);
            if !p.eat(COMMA) {
                break;
            }
        }
        m.complete(p, CONTRACT_CLAUSES);
    }
}

/// `expr` or `expr else "message"`.
fn clause(p: &mut Parser) {
    let m = p.start();
    exprs::expr_no_struct(p);
    if p.eat(ELSE_KW) {
        exprs::expr_no_struct(p);
    }
    m.complete(p, CLAUSE);
}

/// `(self, a: Int, mut b: List<Int> = [])`
pub(crate) fn param_list(p: &mut Parser) {
    let m = p.start();
    if !p.expect(L_PAREN) {
        m.complete(p, PARAM_LIST);
        return;
    }
    while !p.at(R_PAREN) && !p.at(EOF) {
        param(p);
        if !p.eat(COMMA) {
            break;
        }
    }
    p.expect(R_PAREN);
    m.complete(p, PARAM_LIST);
}

fn param(p: &mut Parser) {
    let m = p.start();
    attributes(p);
    foreign::convention(p);
    let conv = p.at(MUT_KW) || p.at(OWN_KW);
    if conv && p.nth_at(1, SELF_KW) || p.at(SELF_KW) {
        if conv {
            p.bump();
        }
        p.bump();
        m.complete(p, SELF_PARAM);
        return;
    }
    if conv || p.at(COMPTIME_KW) {
        p.bump();
    }
    name(p);
    p.expect(COLON);
    type_(p);
    if p.eat(EQ) {
        exprs::expr(p);
    }
    m.complete(p, PARAM);
}

/// `<T, U: Ord + Hash, comptime N: Int>`; a trait's parameter may have a
/// default: `<R = Self>`.
fn generic_params(p: &mut Parser) {
    let m = p.start();
    p.bump();
    while !p.at(GT) && !p.at(EOF) {
        let g = p.start();
        p.eat(COMPTIME_KW);
        name(p);
        if p.eat(COLON) {
            bounds(p);
        }
        if p.eat(EQ) {
            type_(p);
        }
        g.complete(p, GENERIC_PARAM);
        if !p.eat(COMMA) {
            break;
        }
    }
    p.expect(GT);
    m.complete(p, GENERIC_PARAMS);
}

/// `where T: Ord, U: Show`
fn where_clause(p: &mut Parser) {
    let m = p.start();
    p.bump();
    loop {
        let w = p.start();
        type_(p);
        p.expect(COLON);
        bounds(p);
        w.complete(p, WHERE_PRED);
        if !p.eat(COMMA) {
            break;
        }
    }
    m.complete(p, WHERE_CLAUSE);
}

fn struct_decl(p: &mut Parser) -> SyntaxKind {
    p.bump();
    name(p);
    if p.at(LT) {
        generic_params(p);
    }
    foreign::extends(p, false);
    if p.at(WHERE_KW) {
        where_clause(p);
    }
    match p.current() {
        L_BRACE => {
            let f = p.start();
            p.bump();
            while !p.at(R_BRACE) && !p.at(EOF) {
                if p.at_word("invariant") && !p.nth_at(1, COLON) {
                    let i = p.start();
                    p.bump();
                    clause(p);
                    i.complete(p, INVARIANT);
                } else {
                    field(p);
                }
                if !p.eat(COMMA) {
                    // A missing `,` before another field: report it and go on.
                    if p.at(IDENT) && p.nth_at(1, COLON) {
                        p.error_expected("`,` between fields");
                        continue;
                    }
                    break;
                }
            }
            p.expect(R_BRACE);
            f.complete(p, FIELD_LIST);
        }
        L_PAREN => {
            let f = p.start();
            p.bump();
            while !p.at(R_PAREN) && !p.at(EOF) {
                type_(p);
                if !p.eat(COMMA) {
                    break;
                }
            }
            p.expect(R_PAREN);
            f.complete(p, TUPLE_FIELDS);
            p.expect(SEMI);
        }
        _ => {
            p.expect(SEMI);
        }
    }
    STRUCT_DECL
}

/// `@attr name: Type = default`
fn field(p: &mut Parser) {
    let m = p.start();
    attributes(p);
    field_visibility(p);
    member_name(p);
    p.expect(COLON);
    type_(p);
    if p.eat(EQ) {
        exprs::expr(p);
    }
    m.complete(p, FIELD);
}

/// The number of a case, as in `Low = 1` or `Below = -1`. It is written
/// out, so that a reader sees which number stands for the case.
fn variant_number(p: &mut Parser) {
    let sign = usize::from(p.at(MINUS));
    let ends = p.nth_at(sign + 1, COMMA) || p.nth_at(sign + 1, R_BRACE);
    if p.nth_at(sign, INT) && ends {
        let minus = p.start();
        let signed = p.eat(MINUS);
        let n = p.start();
        p.bump();
        n.complete(p, LITERAL);
        if signed {
            minus.complete(p, PREFIX_EXPR);
        } else {
            minus.abandon(p);
        }
    } else {
        p.error("the number of a case is written out, as in `Low = 1`");
        let wrong = p.start();
        exprs::expr(p);
        wrong.complete(p, ERROR_NODE);
    }
}

fn enum_decl(p: &mut Parser) -> SyntaxKind {
    p.bump();
    name(p);
    if p.at(LT) {
        generic_params(p);
    }
    let l = p.start();
    p.expect(L_BRACE);
    while !p.at(R_BRACE) && !p.at(EOF) {
        let v = p.start();
        attributes(p);
        // `none` is a keyword, and the name of a case of `Option`.
        if !p.eat(NONE_KW) {
            name(p);
        }
        if p.at(L_PAREN) {
            let fs = p.start();
            p.bump();
            while !p.at(R_PAREN) && !p.at(EOF) {
                let f = p.start();
                attributes(p);
                if (p.at(IDENT) || p.current().is_keyword()) && p.nth_at(1, COLON) {
                    p.bump();
                    p.bump();
                }
                type_(p);
                f.complete(p, VARIANT_FIELD);
                if !p.eat(COMMA) {
                    break;
                }
            }
            p.expect(R_PAREN);
            fs.complete(p, VARIANT_FIELDS);
        }
        if p.eat(EQ) {
            variant_number(p);
        }
        v.complete(p, VARIANT);
        if !p.eat(COMMA) {
            break;
        }
    }
    p.expect(R_BRACE);
    l.complete(p, VARIANT_LIST);
    ENUM_DECL
}

fn trait_decl(p: &mut Parser) -> SyntaxKind {
    p.eat(CAPABILITY_KW);
    p.expect(TRAIT_KW);
    name(p);
    if p.at(LT) {
        generic_params(p);
    }
    foreign::extends(p, true);
    if p.eat(COLON) {
        bounds(p);
    }
    item_list(p, Within::Trait);
    TRAIT_DECL
}

fn impl_decl(p: &mut Parser) -> SyntaxKind {
    p.bump();
    if p.at(LT) {
        generic_params(p);
    }
    type_(p);
    if p.eat(FOR_KW) {
        type_(p);
    }
    effects(p);
    if p.at(WHERE_KW) {
        where_clause(p);
    }
    item_list(p, Within::Impl);
    IMPL_DECL
}

/// The `{ … }` of a trait or an `impl`: functions, constants, contracts,
/// associated types and subscripts.
fn item_list(p: &mut Parser, within: Within) {
    let m = p.start();
    if !p.expect(L_BRACE) {
        m.complete(p, ITEM_LIST);
        return;
    }
    let mut last = usize::MAX;
    while !p.at(R_BRACE) && !p.at(EOF) {
        p.progress(&mut last);
        if p.at(TYPE_KW) {
            assoc_type(p);
        } else if !item_in(p, within) {
            recover_in_braces(p, "expected a function, constant or type");
        }
    }
    p.expect(R_BRACE);
    m.complete(p, ITEM_LIST);
}

/// `type Item;`, `type Item: Bound;` or `type Item = Int;` inside a trait or impl.
fn assoc_type(p: &mut Parser) {
    let m = p.start();
    p.bump();
    name(p);
    if p.eat(COLON) {
        bounds(p);
    }
    if p.eat(EQ) {
        type_(p);
    }
    p.expect(SEMI);
    m.complete(p, ASSOC_TYPE);
}

fn subscript_decl(p: &mut Parser) -> SyntaxKind {
    p.bump();
    param_list(p);
    if p.eat(ARROW) {
        type_(p);
    }
    exprs::block(p);
    SUBSCRIPT_DECL
}

fn type_alias(p: &mut Parser) -> SyntaxKind {
    p.bump();
    name(p);
    if p.at(LT) {
        generic_params(p);
    }
    if p.eat(EQ) {
        type_(p);
    }
    p.expect(SEMI);
    TYPE_ALIAS
}

/// `val NAME: T = expr;`. Only a module-level constant can leave out its
/// type, and only one of a trait its value.
fn const_decl(p: &mut Parser, within: Within) -> SyntaxKind {
    p.bump();
    const_rest(p, within)
}

fn const_rest(p: &mut Parser, within: Within) -> SyntaxKind {
    name(p);
    let typed = match within {
        Within::Module | Within::Block => p.eat(COLON),
        Within::Trait | Within::Impl => p.expect(COLON),
    };
    if typed {
        type_(p);
    }
    if !(within == Within::Trait && p.at(SEMI)) && p.expect(EQ) {
        exprs::expr(p);
    }
    p.expect(SEMI);
    CONST_DECL
}

/// `contract name(params) = clause;` or `contract name(params) { clause; … }`.
fn contract_decl(p: &mut Parser) -> SyntaxKind {
    p.bump();
    name(p);
    if p.at(LT) {
        generic_params(p);
    }
    param_list(p);
    if p.eat(EQ) {
        clause(p);
        p.expect(SEMI);
    } else if p.expect(L_BRACE) {
        if p.at(R_BRACE) {
            p.error("a contract needs a condition");
        }
        while !p.at(R_BRACE) && !p.at(EOF) {
            clause(p);
            if !p.eat(SEMI) && !p.at(R_BRACE) {
                p.error_expected("`;`");
                break;
            }
        }
        p.expect(R_BRACE);
    }
    CONTRACT_DECL
}

/// `derive Name(ty: Type) -> Impl attrs { … } { body }`
fn derive_decl(p: &mut Parser) -> SyntaxKind {
    p.bump();
    name(p);
    param_list(p);
    if p.at(ARROW) {
        let r = p.start();
        p.bump();
        type_(p);
        r.complete(p, RET_TYPE);
    }
    if p.at_word("attrs") && p.nth_at(1, L_BRACE) {
        let a = p.start();
        p.bump();
        p.bump();
        while !p.at(R_BRACE) && !p.at(EOF) {
            let f = p.start();
            name(p);
            p.expect(COLON);
            type_(p);
            if p.eat(EQ) {
                exprs::expr(p);
            }
            f.complete(p, FIELD);
            if !p.eat(COMMA) {
                break;
            }
        }
        p.expect(R_BRACE);
        a.complete(p, DERIVE_ATTRS);
    }
    exprs::block(p);
    DERIVE_DECL
}

/// `test "name" { … }`, `test "name" for (x: T) in gen where … with C { … }`,
/// or `test group "name" { items }`.
fn test_decl(p: &mut Parser) -> SyntaxKind {
    p.bump();
    if p.at_word("group") {
        p.bump();
        if p.at(STRING) && p.nth_text(0) == "\"\"" {
            p.error("a test group needs a name");
        }
        p.expect(STRING);
        p.expect(L_BRACE);
        let mut last = usize::MAX;
        while !p.at(R_BRACE) && !p.at(EOF) {
            p.progress(&mut last);
            if p.at(IMPORT_KW) {
                import(p);
            } else if !item(p) {
                recover_in_braces(p, "expected a test or an item");
            }
        }
        p.expect(R_BRACE);
        return TEST_GROUP;
    }
    test_name(p);
    if p.eat(FOR_KW) {
        patterns::pattern(p);
        p.expect(IN_KW);
        exprs::expr_no_struct(p);
        if p.eat(WHERE_KW) {
            exprs::expr_no_struct(p);
        }
    }
    fails_and_effects(p);
    exprs::block(p);
    TEST_DECL
}

/// A test name: a plain string. Values in it are not allowed but are parsed.
fn test_name(p: &mut Parser) {
    if p.at(STRING) {
        if p.nth_text(0) == "\"\"" {
            p.error("a test needs a name");
        }
        p.bump();
    } else if p.at(STR_HEAD) {
        exprs::expr(p);
    } else {
        p.error_expected("the test's name, a string");
    }
}

/// Parses an item inside a block (a nested declaration). Returns whether one
/// was found.
pub(crate) fn item_in_block(p: &mut Parser) -> bool {
    let starts = match p.current() {
        AT if exprs::at_system_block(p) => false,
        AT | STRUCT_KW | ENUM_KW | TRAIT_KW | CAPABILITY_KW | IMPL_KW | CONTRACT_KW | DERIVE_KW
        | TEST_KW => true,
        FN_KW => p.nth_at(1, IDENT),
        TYPE_KW => p.nth_at(1, IDENT),
        IDENT => foreign::at_item(p),
        _ => false,
    };
    if !starts {
        return false;
    }
    let m: Marker = p.start();
    item_in(p, Within::Block);
    m.complete(p, ITEM_STMT);
    true
}
