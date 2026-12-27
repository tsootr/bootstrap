//! Names used as lengths in types, `[T; N]` and `Grid<T, N>`, that stand for
//! something other than an `Int`, `E0201`, or for a negative one, `E0410`
//! (`https://github.com/tsootr/reference/blob/main/types.md`, length parameters).
//!
//! Signatures are lowered before the types and values of constants are
//! known, so this is a check of its own. Finding a value runs code, which
//! needs the declarations to be checked: it goes with the checks of bodies.

use crate::fnref::{FnRef, Measure};
use crate::lower::{Lower, first_name, is_comptime, type_child, written_args};
use crate::ty::{ConstVal, Ty, TyKind, display, pool};
use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::{Db, Query};
use resolve::ParseFile;
use std::rc::Rc;
use syntax::{Element, Node, SyntaxKind as K};

/// Query: the wrong lengths in the types of a file.
#[derive(Debug)]
pub struct LengthChecks;
impl Query for LengthChecks {
    type Key = FileId;
    type Value = Rc<Vec<Diagnostic>>;
    const NAME: &'static str = "length_checks";

    fn execute(db: &Db, file: &FileId) -> Self::Value {
        let parsed = db.get::<ParseFile>(file);
        let mut walk = Walk {
            lower: Lower::new(db, *file),
            params: Vec::new(),
            out: Vec::new(),
        };
        walk.node(parsed.parse.root());
        Rc::new(walk.out)
    }
}

struct Walk<'a, 't> {
    lower: Lower<'a>,
    /// The parameters in scope, type parameters included.
    params: Vec<Node<'t>>,
    out: Vec<Diagnostic>,
}

impl<'t> Walk<'_, 't> {
    fn node(&mut self, node: Node<'t>) {
        let outer = self.params.len();
        for list in node.child_nodes() {
            if matches!(list.kind(), K::GENERIC_PARAMS | K::PARAM_LIST) {
                self.params.extend(list.child_nodes());
            }
        }
        match node.kind() {
            K::ARRAY_TYPE => {
                let after = node
                    .children()
                    .skip_while(|c| !matches!(c, Element::Token(t) if t.kind() == K::SEMI));
                let length = after.filter_map(|c| match c {
                    Element::Node(n) => Some(n),
                    Element::Token(_) => None,
                });
                length.for_each(|n| self.length(n));
            }
            K::TYPE_ARGS => written_args(node).for_each(|n| self.length(n)),
            _ => {}
        }
        for child in node.child_nodes() {
            self.node(child);
        }
        self.params.truncate(outer);
    }

    /// Checks the name at `node`, if it is that of a value.
    fn length(&mut self, node: Node) {
        if let Some((what, of, _)) = self.lower.measured(node) {
            let db = self.lower.db;
            let (lo, hi) = node.range();
            let at = Span::new(self.lower.file, lo, hi);
            if matches!(pool(db).kind(of), TyKind::Error) {
                return;
            }
            let wrong = match &what {
                Measure::Offset(name) => crate::layout::no_field(db, of, name, at),
                _ => None,
            };
            let why = || crate::layout::measure(db, &what, of).err();
            let wrong = wrong.or_else(|| crate::layout::no_constant(db, of, why()?, at));
            self.out.extend(wrong);
            return;
        }
        let text = node.text().trim();
        let (lo, hi) = node.range();
        let span = Span::new(self.lower.file, lo, hi);
        let named = |p: &&Node| first_name(**p).is_some_and(|t| t.text() == text);
        let problem = match self.params.iter().rev().find(named) {
            Some(p) if p.kind() == K::PARAM && is_comptime(*p) => match type_child(*p) {
                Some(ty) if ty.text().trim() != "Int" => {
                    not_int(text, &format!("`{}`", ty.text().trim()))
                }
                _ => return,
            },
            Some(_) => return,
            None => {
                let Some(item) = self.lower.const_item(node) else {
                    return;
                };
                let db = self.lower.db;
                let ty = crate::later::const_ty(db, &item);
                if ty == Ty::ERROR {
                    // The constant has the error.
                    return;
                }
                if ty != Ty::INT {
                    not_int(text, &format!("`{}`", display(db, ty)))
                } else {
                    let value = crate::later::value(db, &FnRef::Const(item));
                    match pool(db).kind(value) {
                        TyKind::Value(ConstVal::Int(n)) if n < 0 => {
                            self.out.push(negative(text, n, span));
                            return;
                        }
                        _ => return,
                    }
                }
            }
        };
        self.out
            .push(Diagnostic::error(codes::E0201, span, problem));
    }
}

/// `E0410`: the length `text` is `n`, which is less than 0.
pub(crate) fn negative(text: &str, n: i128, at: Span) -> Diagnostic {
    let msg = match text == n.to_string() {
        true => format!("a length can't be negative: `{text}`"),
        false => format!("a length can't be negative, and `{text}` is {n}"),
    };
    Diagnostic::error(codes::E0410, at, msg)
}

fn not_int(name: &str, ty: &str) -> String {
    format!("a length is an `Int`, and `{name}` has the type {ty}")
}
