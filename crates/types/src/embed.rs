//! What `comptime.embed_file` gives (`https://github.com/tsootr/reference/blob/main/attributes.md`,
//! `comptime`).

use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::Db;
use resolve::embed::{EmbeddedFile, embed};
use std::rc::Rc;
use syntax::Node;

/// The value of a call.
#[derive(Clone, Debug)]
pub enum Embedded {
    Text(Rc<str>),
    Bytes(Rc<[u8]>),
}

/// The value of the call at `node`, or why it has none (`E1309`).
pub fn contents(db: &Db, file: FileId, node: Node) -> Result<Embedded, Box<Diagnostic>> {
    let (lo, hi) = node.range();
    let error = |msg: &str| Diagnostic::error(codes::E1309, Span::new(file, lo, hi), msg);
    let call = embed(node);
    let Some((text, path)) = call.and_then(|c| Some((c.text, c.path?))) else {
        return Err(error("the path of an embedded file is one string literal")
            .help("the compiler reads the file before it runs any code")
            .into());
    };
    // The files of the standard library embed nothing.
    let Some(found) = db.try_input::<EmbeddedFile>(&(file, path.clone())) else {
        return Err(error("a file can't be embedded here").into());
    };
    if let Some(problem) = &found.problem {
        return Err(error(problem)
            .help("the path starts at the directory of `tsootr.toml`")
            .into());
    }
    if !text {
        return Ok(Embedded::Bytes(found.bytes.clone()));
    }
    match std::str::from_utf8(&found.bytes) {
        Ok(s) => Ok(Embedded::Text(s.into())),
        Err(_) => Err(error(&format!("`{path}` isn't UTF-8 text"))
            .help("`comptime.embed_bytes` gives the bytes of any file")
            .into()),
    }
}
