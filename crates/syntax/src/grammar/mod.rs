//! The grammar of `https://github.com/tsootr/reference/blob/main/grammar.md`, as recursive-descent functions.
//!
//! - `items`: files, imports, attributes and declarations;
//! - `types`: type syntax;
//! - `exprs`: statements, blocks and expressions;
//! - `patterns`: patterns.
//!
//! Each function parses one construct starting at the current token, and
//! records errors without stopping. Nesting is limited by
//! [`crate::parser::MAX_DEPTH`].

pub(crate) mod exprs;
mod foreign;
pub(crate) mod items;
pub(crate) mod patterns;
pub(crate) mod types;

use crate::kind::SyntaxKind::*;
use crate::parser::Parser;

/// Parses a whole file.
pub(crate) fn source_file(p: &mut Parser) {
    let m = p.start();
    let mut after_items = false;
    let mut last = usize::MAX;
    while !p.at(EOF) {
        p.progress(&mut last);
        if p.at(IMPORT_KW) && after_items {
            p.error("an import is written at the top of the file, before every item");
        }
        after_items |= !p.at(IMPORT_KW);
        items::item_or_import(p);
    }
    m.complete(p, SOURCE_FILE);
}

/// Parses a documentation example: imports, items and statements in any
/// order (`docs/internals/specs/doc-tests.md`). A top-level `val` is parsed as
/// a statement; whether it is an item depends on its uses.
pub(crate) fn doc_block(p: &mut Parser) {
    let m = p.start();
    let mut last = usize::MAX;
    while !p.at(EOF) {
        p.progress(&mut last);
        match p.current() {
            IMPORT_KW => items::item_or_import(p),
            VAL_KW | MUT_KW => exprs::statement(p),
            AT if exprs::at_system_block(p) => exprs::statement(p),
            _ if foreign::at_variable(p) => exprs::statement(p),
            _ => {
                if !items::item(p) {
                    exprs::statement(p);
                }
            }
        }
    }
    m.complete(p, SOURCE_FILE);
}

/// Parses `name` or reports it missing.
pub(crate) fn name(p: &mut Parser) -> bool {
    if p.at(IDENT) {
        p.bump();
        true
    } else if p.current().is_keyword() {
        let word = p.nth_text(0);
        p.err_and_bump(format!("`{word}` is a keyword and can't be used as a name"));
        false
    } else {
        p.error_expected("a name");
        false
    }
}

/// The name of a function, a method or a field: an identifier or a keyword
/// (`https://github.com/tsootr/reference/blob/main/keywords.md`). Such a name is used after `.`.
pub(crate) fn member_name(p: &mut Parser) -> bool {
    if p.at(IDENT) || p.current().is_keyword() {
        p.bump();
        true
    } else {
        p.error_expected("a name");
        false
    }
}

/// The name of a field in a struct literal or a struct pattern. A keyword
/// needs a `:` after it, because alone it would also name a variable.
pub(crate) fn field_name(p: &mut Parser) -> bool {
    if p.nth_at(1, COLON) {
        member_name(p)
    } else {
        name(p)
    }
}

/// Skips a balanced group starting at `(`, `[` or `{`, keeping the tokens.
pub(crate) fn skip_balanced(p: &mut Parser) {
    let mut depth = 0u32;
    loop {
        match p.current() {
            L_PAREN | L_BRACK | L_BRACE | STR_HEAD => depth += 1,
            R_PAREN | R_BRACK | R_BRACE | STR_TAIL => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    p.bump();
                    return;
                }
            }
            EOF => return,
            _ => {}
        }
        p.bump();
        if depth == 0 {
            return;
        }
    }
}
