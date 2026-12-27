//! Lexer, parser and lossless syntax tree of Tsootr.
//!
//! The grammar is in `https://github.com/tsootr/reference/blob/main/grammar.md`; the design of this crate is
//! in `docs/internals/specs/compiler-architecture.md`.
//!
//! ```
//! let parse = syntax::parse("fn main() -> () { println(\"hi\"); }");
//! assert!(parse.errors.is_empty());
//! assert_eq!(parse.root().text(), "fn main() -> () { println(\"hi\"); }");
//! ```

mod grammar;
pub mod kind;
pub mod lexer;
pub mod literal;
mod parser;
pub mod tree;

pub use kind::SyntaxKind;
pub use lexer::{Lexed, lex};
pub use tree::{Element, Node, Parse, ParseError, Token};

/// Parses a source file. Never fails: problems are listed in
/// [`Parse::errors`], and the tree still holds every byte of `text`.
pub fn parse(text: &str) -> Parse {
    let lexed = lex(text);
    let mut p = parser::Parser::new(text, &lexed);
    grammar::source_file(&mut p);
    let events = std::mem::take(&mut p.events);
    let errors = std::mem::take(&mut p.errors);
    drop(p);
    Parse::build(text.to_string(), lexed, events, errors)
}

/// Parses a documentation example, where statements may appear at the top
/// level next to items (`docs/internals/specs/doc-tests.md`).
pub fn parse_doc_block(text: &str) -> Parse {
    let lexed = lex(text);
    let mut p = parser::Parser::new(text, &lexed);
    grammar::doc_block(&mut p);
    let events = std::mem::take(&mut p.events);
    let errors = std::mem::take(&mut p.errors);
    drop(p);
    Parse::build(text.to_string(), lexed, events, errors)
}
