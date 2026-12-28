//! The formatter: lays out Tsootr source in the one standard layout of
//! `docs/internals/specs/formatter.md`.
//!
//! ```
//! let out = fmt::format("fn main()->(){println( \"hi\" ) ;}").unwrap();
//! assert_eq!(out, "fn main() -> () {\n    println(\"hi\");\n}\n");
//! ```

mod doc;
mod layout;

use syntax::{Parse, ParseError, SyntaxKind};

/// Formats a source file. A file with syntax errors isn't formatted: its
/// errors are returned.
pub fn format(text: &str) -> Result<String, Vec<ParseError>> {
    layout(text, syntax::parse(text))
}

/// Formats a documentation example, where statements may appear at the top
/// level next to items.
pub fn format_doc_block(text: &str) -> Result<String, Vec<ParseError>> {
    layout(text, syntax::parse_doc_block(text))
}

fn layout(text: &str, parse: Parse) -> Result<String, Vec<ParseError>> {
    if !parse.errors.is_empty() {
        return Err(parse.errors);
    }
    let doc = layout::Layout::new(text).node(parse.root(), SyntaxKind::SOURCE_FILE);
    // Comments and texts are kept as written, except for the line ends of
    // Windows, which mean the same.
    let out = doc::print(&doc).replace("\r\n", "\n");
    Ok(if out == "\n" { String::new() } else { out })
}
