//! System code in packages (`https://github.com/tsootr/reference/blob/main/system-layer.md`, system
//! code in packages): who may contain it (`E1901`), its `Safety:` texts
//! (`E1905`), and addresses in public signatures (`E1902`). The checker looks
//! at every use of a `@system` function.

use crate::attrs::{attr_name, attr_nodes};
use crate::builtins::{SYSTEM_MODULES, item_name};
use crate::lower::Lower;
use crate::signature::{FnSig, ItemSignature, ModuleImpls, SigKind, has_attr};
use crate::ty::{ItemRef, Ty, TyKind, pool};
use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::{Db, Query};
use resolve::{Modules, PackageManifest, ParseFile, Pkg, Vis, WorkspaceInput};
use std::rc::Rc;
use syntax::{Node, SyntaxKind as K, Token};

/// Whether `node` is in a `@system` block. A function that is declared in the
/// block isn't: it can be called from elsewhere.
pub(crate) fn in_block(node: Node) -> bool {
    let around = node.around();
    let decides = |n: &&Node| matches!(n.kind(), K::SYSTEM_EXPR | K::FN_DECL);
    let inner = around.iter().rev().find(decides);
    inner.is_some_and(|n| n.kind() == K::SYSTEM_EXPR)
}

/// Whether the function at `node` is `@system` for its callers. In the
/// standard library, that is so only in `std/sys`.
pub(crate) fn is_marked(l: &Lower, node: Node) -> bool {
    has_attr(node, "system")
        && match l.scope.owner {
            Some(o) if o.pkg == Pkg::Std => is_sys(l.db, o.pkg, o.module),
            _ => true,
        }
}

/// Whether this is the module `std/sys`.
pub fn is_sys(db: &Db, pkg: Pkg, module: u32) -> bool {
    pkg == Pkg::Std && db.get::<Modules>(&Pkg::Std).find("sys") == Some(module)
}

/// The places of the word `system` behind an `@`, also in the code of a
/// `quote`, and whether a block follows. `n @ system` is a pattern.
fn marks<'t>(tokens: &[Token<'t>]) -> Vec<(usize, bool)> {
    let is = |i: usize, k: K| tokens.get(i).is_some_and(|t| t.kind() == k);
    let mark = |i: &usize| {
        is(*i, K::AT)
            && tokens.get(i + 1).is_some_and(|t| t.text() == "system")
            && !(*i > 0 && is(i - 1, K::IDENT))
    };
    let all = (0..tokens.len()).filter(mark);
    all.map(|i| (i, is(i + 2, K::L_BRACE))).collect()
}

/// `E1901`: system code in a package without the permission for it. In one
/// that has it, `E1905`: a block without a `Safety:` comment.
pub(crate) fn permission(
    db: &Db,
    file: FileId,
    pkg: Option<Pkg>,
    root: Node,
    out: &mut Vec<Diagnostic>,
) {
    let span = |(lo, hi): (u32, u32)| Span::new(file, lo, hi);
    let pkg = match pkg {
        Some(Pkg::Local(n)) => Some(n),
        _ => None,
    };
    let allowed = pkg.is_some_and(|n| db.get::<PackageManifest>(&n).manifest.system_code);
    let refused = |at: Span| {
        // A file outside a package is a package with the path of the file.
        let ws = db.input::<WorkspaceInput>(&());
        let alone = pkg.is_none_or(|n| ws.packages[n as usize].as_str().ends_with(".tsr"));
        let msg = "only a package with `[system] code = true` can contain system code";
        let help = match alone {
            true => "a single file has no `tsootr.toml`: put it in a package",
            false => "add it to `tsootr.toml`, or use a package that hides the system code",
        };
        Diagnostic::error(codes::E1901, at, msg).help(help)
    };
    for item in root.child_nodes().filter(|n| n.kind() == K::IMPORT) {
        let mut paths = item.child_nodes().filter(|n| n.kind() == K::IMPORT_PATH);
        let Some(path) = paths.next() else {
            continue;
        };
        let text = path.text().trim();
        let of_std = text.strip_prefix("std/");
        if !of_std.is_some_and(|m| SYSTEM_MODULES.contains(&m)) {
            continue;
        }
        let at = span(path.range());
        if text != "std/sys" {
            let msg = format!("only the standard library can import `{text}`");
            out.push(Diagnostic::error(codes::E1901, at, msg));
        } else if !allowed {
            out.push(refused(at));
        }
    }
    if !root.text().contains("system") {
        return;
    }
    if !allowed {
        // `@{ system, … }`.
        for block in root.all_nodes().filter(|n| n.kind() == K::ATTRIBUTE_BLOCK) {
            for a in block.child_nodes() {
                if a.tokens().find(|t| !t.kind().is_trivia()).map(|t| t.text()) == Some("system") {
                    out.push(refused(span(a.range())));
                }
            }
        }
    }
    let all: Vec<Token> = root.tokens().collect();
    let code: Vec<Token> = all
        .iter()
        .filter(|t| !t.kind().is_trivia())
        .copied()
        .collect();
    for (i, block) in marks(&code) {
        let at = span((code[i].range().0, code[i + 1].range().1));
        if !allowed {
            out.push(refused(at));
        } else if block {
            let end = all.partition_point(|t| t.range().0 < code[i].range().0);
            if !is_explained(&all[..end]) {
                let msg = "this `@system` block has no `Safety:` comment";
                let help = "write `// Safety: …` before it, and say why nothing can go wrong here";
                out.push(Diagnostic::error(codes::E1905, at, msg).help(help));
            }
        }
    }
}

/// Whether a comment of the statement or the arm that these tokens end with
/// begins with `Safety:`. After another block, a new one is needed.
fn is_explained(before: &[Token]) -> bool {
    // Closed brackets between here and there, and an arrow outside them.
    let (mut depth, mut arrow) = (0, false);
    for t in before.iter().rev() {
        match t.kind() {
            K::COMMENT if is_safety(t.text().trim_start_matches('/')) => return true,
            K::BLOCK_COMMENT if is_safety(t.text().trim_start_matches(['/', '*'])) => return true,
            K::SEMI if depth <= 0 => return false,
            K::L_BRACE | K::R_BRACE => return false,
            K::R_PAREN | K::R_BRACK => depth += 1,
            K::L_PAREN | K::L_BRACK => depth -= 1,
            K::FAT_ARROW if depth <= 0 => arrow = true,
            // The arm before this one.
            K::COMMA if depth <= 0 && arrow => return false,
            _ => {}
        }
    }
    false
}

/// Whether a line of a comment is `Safety: ` with a text.
fn is_safety(line: &str) -> bool {
    let text = line.trim_start().strip_prefix("Safety:");
    text.is_some_and(|t| !t.trim_end_matches(['*', '/']).trim().is_empty())
}

/// Query: the errors in the declarations of a package that may contain system
/// code.
#[derive(Debug)]
pub struct SystemChecks;
impl Query for SystemChecks {
    type Key = Pkg;
    type Value = Rc<Vec<Diagnostic>>;
    const NAME: &'static str = "system_checks";

    fn execute(db: &Db, pkg: &Pkg) -> Self::Value {
        let mut out = Vec::new();
        let Pkg::Local(n) = pkg else {
            return Rc::new(out);
        };
        if !db.get::<PackageManifest>(n).manifest.system_code {
            return Rc::new(out);
        }
        for (module, m) in db.get::<Modules>(pkg).modules.iter().enumerate() {
            let module = module as u32;
            for &file in m.files.iter().chain(&m.test_files) {
                let parsed = db.get::<ParseFile>(&file);
                for node in parsed.parse.root().all_nodes() {
                    mark(file, node, &mut out);
                }
                for node in parsed.parse.root().child_nodes() {
                    if let Some(name) = item_name(node)
                        && matches!(node.kind(), K::FN_DECL | K::TRAIT_DECL)
                    {
                        let item = ItemRef {
                            pkg: *pkg,
                            module,
                            name: name.text().into(),
                        };
                        match (node.kind(), &db.get::<ItemSignature>(&item).kind) {
                            (K::FN_DECL, SigKind::Fn(sig)) => signature(db, sig, &mut out),
                            _ => {
                                let methods = crate::traits::trait_items(db, &item);
                                let public = has_pub(node);
                                for sig in methods.iter().flat_map(|m| m.0.iter()) {
                                    // Its methods are as visible as the trait.
                                    let vis = if public { Vis::Pub } else { sig.vis };
                                    let sig = FnSig { vis, ..sig.clone() };
                                    signature(db, &sig, &mut out);
                                }
                            }
                        }
                    }
                }
            }
            for imp in &db.get::<ModuleImpls>(&(*pkg, module)).impls {
                // Those of a trait have the signature of the trait.
                if imp.trait_.is_none() {
                    let subscripts = imp.subscripts.iter();
                    for sig in imp.methods.iter().chain(subscripts) {
                        signature(db, sig, &mut out);
                    }
                }
            }
        }
        Rc::new(out)
    }
}

/// Whether `pub` is written on a declaration, for everyone.
fn has_pub(node: Node) -> bool {
    let mut words = node.child_nodes().filter(|n| n.kind() == K::VISIBILITY);
    words.any(|n| n.text().trim() == "pub")
}

/// The mark of a declaration: what it applies to, and its `Safety:` text.
fn mark(file: FileId, node: Node, out: &mut Vec<Diagnostic>) {
    let mut attrs = attr_nodes(node);
    let is_system = |a: &Node| attr_name(file, *a).is_some_and(|(n, _)| n == "system");
    let Some(attr) = attrs.find(is_system) else {
        return;
    };
    let (lo, hi) = attr.range();
    let at = Span::new(file, lo, hi);
    if node.kind() != K::FN_DECL {
        let of_send = |n: Node| n.kind() == K::PATH_TYPE && n.text().trim() == "Send";
        if node.kind() == K::IMPL_DECL && node.child_nodes().any(of_send) {
            // `E0609` for every `impl` of `Send`, until this one is built.
            return;
        }
        let msg = "`@system` applies to a function or a block";
        let help = "mark the functions whose callers have to make sure of something";
        out.push(Diagnostic::error(codes::E1901, at, msg).help(help));
        return;
    }
    let name = item_name(node).map_or("", |t| t.text());
    if name == "main" && node.around().len() == 1 {
        let msg = "`main` can't be `@system`: nothing calls it that could make sure of something";
        out.push(Diagnostic::error(codes::E1901, at, msg));
        return;
    }
    if !is_documented(node) {
        let msg = format!("the `@system` function `{name}` has no `Safety:` text");
        let help = "write `/// Safety: …` in its documentation, and say what the caller has to \
                    make sure of";
        out.push(Diagnostic::error(codes::E1905, at, msg).help(help));
    }
}

/// Whether the documentation of a function has a `Safety:` text. In a body,
/// the comment is outside the node of the function.
fn is_documented(node: Node) -> bool {
    if crate::derives::doc(node).lines().any(is_safety) {
        return true;
    }
    let (lo, _) = node.range();
    let around = node.around();
    let all = around[0].tokens().take_while(|t| t.range().0 < lo);
    let all: Vec<Token> = all.collect();
    let close = all.iter().rev().take_while(|t| t.kind().is_trivia());
    let mut docs = close.filter(|t| t.kind() == K::DOC_COMMENT);
    docs.any(|t| is_safety(t.text().trim_start_matches('/')))
}

/// `E1902`: an address in the signature of a public function.
fn signature(db: &Db, sig: &FnSig, out: &mut Vec<Diagnostic>) {
    if sig.vis != Vis::Pub || sig.system {
        return;
    }
    let bounds = sig
        .wheres
        .iter()
        .flat_map(|w| [w.0].into_iter().chain(w.1.iter().copied()));
    let params = sig.params.iter().map(|p| p.ty);
    let mut all = params.chain([sig.ret, sig.fails]).chain(bounds);
    if all.any(|t| has_address(db, t)) {
        let what = match &*sig.name {
            "" => "the signature of this public `subscript` has an address".to_string(),
            name => format!("the signature of the public function `{name}` has an address"),
        };
        let help = "hide the address in a type with private fields, or mark the function with \
                    `@system`";
        out.push(Diagnostic::error(codes::E1902, sig.name_span, what).help(help));
    }
}

/// Whether `ty` names an address, also as an argument of another type.
fn has_address(db: &Db, ty: Ty) -> bool {
    let any = |tys: &[Ty]| tys.iter().any(|t| has_address(db, *t));
    match pool(db).kind(ty) {
        TyKind::Adt(i, args) => {
            matches!(&*i.name, "Ptr" | "PtrMut") && is_sys(db, i.pkg, i.module) || any(&args)
        }
        TyKind::Tuple(ts) | TyKind::Trait(_, ts) | TyKind::Dyn(ts) | TyKind::ErrorSet(ts) => {
            any(&ts)
        }
        TyKind::Fn(params, ret, fails) => {
            params.iter().any(|p| has_address(db, p.1)) || any(&[ret, fails])
        }
        TyKind::Array(t, _) | TyKind::Is(t) | TyKind::Given(_, t) | TyKind::Assoc(t, _) => {
            has_address(db, t)
        }
        _ => false,
    }
}
