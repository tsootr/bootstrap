//! `comptime.embed_file("…")` and `comptime.embed_bytes("…")`: files of the
//! package whose contents become constants of the program
//! (`https://github.com/tsootr/reference/blob/main/attributes.md`, `comptime`).
//!
//! The path is a literal, so the loader finds the files before anything is
//! compiled, and they are inputs of the build like the sources.

use base::source::FileId;
use db::Input;
use db::stable_hash_fields;
use std::path::{Component, Path};
use std::rc::Rc;
use syntax::{Node, SyntaxKind as K, literal};

/// Input: the file that a source file embeds, by the path written there.
#[derive(Debug)]
pub struct EmbeddedFile;
impl Input for EmbeddedFile {
    type Key = (FileId, Rc<str>);
    type Value = Rc<Contents>;
    const NAME: &'static str = "embedded_file";
}

/// What a file holds, or why it can't be embedded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contents {
    pub bytes: Rc<[u8]>,
    pub problem: Option<Rc<str>>,
}

stable_hash_fields!(Contents { bytes, problem });

/// A call of one of the two functions.
#[derive(Clone, Debug)]
pub struct Embed {
    /// `embed_file`, whose result is a `Str`; the other gives `Bytes`.
    pub text: bool,
    /// `None` when the argument isn't one literal without values.
    pub path: Option<Rc<str>>,
}

/// The call at `node`, a [`VARIANT_EXPR`](K::VARIANT_EXPR): after `comptime`,
/// `.embed_file(…)` has the form of a case.
pub fn embed(node: Node) -> Option<Embed> {
    if node.kind() != K::VARIANT_EXPR {
        return None;
    }
    let name = node.tokens().find(|t| t.kind() == K::IDENT)?;
    let text = match name.text() {
        "embed_file" => true,
        "embed_bytes" => false,
        _ => return None,
    };
    let list = node.child_nodes().find(|n| n.kind() == K::ARG_LIST);
    let args: Vec<Node> = list.into_iter().flat_map(Node::child_nodes).collect();
    let path = match args[..] {
        [arg] => arg
            .child_nodes()
            .find(|n| n.kind() == K::STRING_EXPR && arg.text().trim() == n.text().trim())
            .and_then(|s| <[String; 1]>::try_from(literal::pieces(s)).ok())
            .map(|[p]| p.into()),
        _ => None,
    };
    Some(Embed { text, path })
}

/// The call that `comptime` at `node` begins with, as in
/// `comptime.embed_file("a.txt").len()`.
pub fn after_comptime(node: Node) -> Option<Node> {
    let mut at = node.child_nodes().next()?;
    while at.kind() != K::VARIANT_EXPR {
        at = at.child_nodes().next()?;
    }
    embed(at).map(|_| at)
}

/// Every path that the file with the tree `root` embeds.
pub(crate) fn paths(root: Node) -> Vec<Rc<str>> {
    let mut out = Vec::new();
    let mut open = vec![root];
    while let Some(n) = open.pop() {
        if n.kind() == K::COMPTIME_EXPR {
            out.extend(after_comptime(n).and_then(embed).and_then(|e| e.path));
        }
        open.extend(n.child_nodes());
    }
    out
}

/// The file at `path` among the files of a library held in memory.
pub(crate) fn in_memory(files: &[(&str, &[u8])], path: &str) -> Contents {
    let found = files.iter().find(|(p, _)| *p == path);
    Contents {
        bytes: found.map_or_else(|| Rc::new([]) as Rc<[u8]>, |(_, b)| (*b).into()),
        problem: match found {
            Some(_) => None,
            None => Some(format!("the package has no file `{path}`").into()),
        },
    }
}

/// Reads the file at `path`, below the directory `package`.
pub(crate) fn read(package: &Path, path: &str) -> Contents {
    let bad = |problem: String| Contents {
        bytes: Rc::new([]),
        problem: Some(problem.into()),
    };
    let missing = || bad(format!("the package has no file `{path}`"));
    let outside = || bad(format!("`{path}` is outside the package"));
    // Decided from the path alone, so the error doesn't depend on the files
    // of the computer.
    let mut depth = 0;
    for part in Path::new(path).components() {
        match part {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir if depth > 0 => depth -= 1,
            _ => return outside(),
        }
    }
    let (Ok(root), Ok(full)) = (package.canonicalize(), package.join(path).canonicalize()) else {
        return missing();
    };
    // A link can lead out of it.
    if !full.starts_with(&root) {
        return outside();
    }
    if !full.is_file() {
        return missing();
    }
    match std::fs::read(&full) {
        Ok(bytes) => Contents {
            bytes: bytes.into(),
            problem: None,
        },
        Err(e) => bad(format!("`{path}` can't be read: {e}")),
    }
}
