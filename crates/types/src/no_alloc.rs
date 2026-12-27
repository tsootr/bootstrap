//! `@no_alloc`: the functions that can't allocate
//! (`https://github.com/tsootr/reference/blob/main/memory.md`, functions that
//! don't allocate; `E0312`). The crate `link` follows their calls.

use crate::attrs::{attr_name, attr_nodes};
use crate::fnref::FnRef;
use crate::traits::{impl_at, impl_trait};
use crate::uses::signature;
use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::{Db, Query};
use resolve::{Modules, ParseFile, Pkg};
use syntax::{Node, SyntaxKind as K};

pub(crate) const NAME: &str = "no_alloc";

/// Whether `f` has the mark: its own, or that of the method of the trait that
/// it implements.
pub fn has_mark(db: &Db, f: &FnRef) -> bool {
    match f {
        FnRef::Checked(of) | FnRef::Direct(of) => return has_mark(db, of),
        FnRef::Method { imp, name } => {
            let trait_ = impl_at(db, &imp.to_ref()).and_then(|i| impl_trait(db, &i));
            if let Some((trait_, _)) = trait_
                && has_mark(
                    db,
                    &FnRef::TraitMethod {
                        trait_,
                        name: name.clone(),
                    },
                )
            {
                return true;
            }
        }
        _ => {}
    }
    signature(db, f).is_some_and(|s| s.no_alloc)
}

/// Query: whether the mark may be in a package. Most programs don't have it,
/// so that nothing has to look for it.
#[derive(Debug)]
pub struct MayHaveMarks;
impl Query for MayHaveMarks {
    type Key = Pkg;
    type Value = bool;
    const NAME: &'static str = "may_have_no_alloc";

    fn execute(db: &Db, pkg: &Pkg) -> bool {
        let modules = db.get::<Modules>(pkg);
        let mut files = modules
            .modules
            .iter()
            .flat_map(|m| m.files.iter().chain(&m.test_files));
        files.any(|f| in_file(db, *f))
    }
}

/// Whether the mark may be in a file.
pub fn in_file(db: &Db, file: FileId) -> bool {
    db.get::<ParseFile>(&file)
        .parse
        .root()
        .text()
        .contains(NAME)
}

/// `E0312`: the attribute on a function that has nothing to check, or that
/// isn't there when the program runs.
pub(crate) fn check(file: FileId, node: Node, at: Span) -> Option<Diagnostic> {
    let is_c = attr_nodes(node).any(|a| attr_name(file, a).is_some_and(|(n, _)| n == "extern"));
    let comptime = node.tokens().any(|t| t.kind() == K::COMPTIME_KW) && {
        // The word of the declaration, not one in its parameters or its body.
        node.children()
            .any(|c| matches!(c, syntax::Element::Token(t) if t.kind() == K::COMPTIME_KW))
    };
    let why = match (is_c, comptime) {
        (true, _) => "a C function: the compiler can't see what it does",
        (_, true) => "a `comptime fn`: it runs during compilation",
        _ => return None,
    };
    let msg = format!("`@{NAME}` doesn't apply to {why}");
    Some(Diagnostic::error(codes::E0312, at, msg))
}
