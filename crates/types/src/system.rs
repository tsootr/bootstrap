//! System code in packages (`https://github.com/tsootr/reference/blob/main/system-layer.md`, system
//! code in packages): who may contain it (`E1901`), its `Safety:` texts
//! (`E1905`), and addresses in public signatures (`E1902`). The checker looks
//! at every use of a `@system` function.

use crate::attrs::{attr_name, attr_nodes};
use crate::builtins::{SYSTEM_MODULES, item_name};
use crate::check::Checker;
use crate::lower::{Lower, prelude_item};
use crate::signature::{FnSig, Impl, ItemSignature, ModuleImpls, SigKind, has_attr};
use crate::traits::{TraitImpls, impl_at};
use crate::ty::{ItemRef, Ty, TyKind, display, pool};
use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::{Db, Query};
use resolve::{Dir, Modules, PackageManifest, ParseFile, Pkg, Vis, WorkspaceInput};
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

/// The files of the standard library where `@system` still means that the
/// function, the `impl` or the type itself contains system code. The list gets
/// shorter with step B1 of the plan for the core, and then goes away.
const OLD: &[&str] = &[
    "fs/system.tsr",
    "io/io.tsr",
    "net/system.tsr",
    "os/system.tsr",
    "prelude/basics.tsr",
    "prelude/bytes.tsr",
    "prelude/channel.tsr",
    "prelude/functions.tsr",
    "prelude/list.tsr",
    "prelude/numbers.tsr",
    "prelude/range.tsr",
    "prelude/shared.tsr",
    "prelude/str.tsr",
    "prelude/task.tsr",
    "prelude/testing.tsr",
    "prelude/time.tsr",
    "runtime/calls.tsr",
    "runtime/channels.tsr",
    "runtime/context.tsr",
    "runtime/files.tsr",
    "runtime/floats.tsr",
    "runtime/image.tsr",
    "runtime/interop.tsr",
    "runtime/letters.tsr",
    "runtime/numbers.tsr",
    "runtime/panics.tsr",
    "runtime/rings.tsr",
    "runtime/search.tsr",
    "runtime/show.tsr",
    "runtime/signals.tsr",
    "runtime/sockets.tsr",
    "runtime/system.tsr",
    "runtime/tasks.tsr",
    "runtime/tests.tsr",
    "runtime/timers.tsr",
    "runtime/wide.tsr",
    "runtime/workers.tsr",
    "sync/sync.tsr",
    "testing/property.tsr",
];

/// Query: the files of [`OLD`].
#[derive(Debug)]
struct OldFiles;
impl Query for OldFiles {
    type Key = ();
    type Value = Rc<Vec<FileId>>;
    const NAME: &'static str = "old_system_files";

    fn execute(db: &Db, _: &()) -> Self::Value {
        let mut out = Vec::new();
        for m in &db.get::<Modules>(&Pkg::Std).modules {
            let Some(listing) = db.try_input::<Dir>(&m.dir).flatten() else {
                continue;
            };
            let is_old = |name: &str| {
                let mut all = OLD.iter().filter_map(|o| o.rsplit_once('/'));
                all.any(|(module, file)| *module == *m.path && file == name)
            };
            let files = listing.files.iter().filter(|f| is_old(&f.name));
            out.extend(files.filter_map(|f| f.file));
        }
        Rc::new(out)
    }
}

/// Whether a file of the standard library still has the old marks.
pub(crate) fn is_old(db: &Db, file: FileId) -> bool {
    db.get::<OldFiles>(&()).contains(&file)
}

/// Whether the function at `node` is `@system` for its callers.
pub(crate) fn is_marked(l: &Lower, node: Node) -> bool {
    has_attr(node, "system") && !is_old(l.db, l.file)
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
    let in_std = pkg == Some(Pkg::Std);
    let pkg = match pkg {
        Some(Pkg::Local(n)) => Some(n),
        _ => None,
    };
    let allowed = in_std || pkg.is_some_and(|n| db.get::<PackageManifest>(&n).manifest.system_code);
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
    for item in root
        .child_nodes()
        .filter(|n| n.kind() == K::IMPORT && !in_std)
    {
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
            continue;
        }
        let of_impl = code.get(i + 2).is_some_and(|t| t.kind() == K::IMPL_KW);
        if block || of_impl {
            let end = all.partition_point(|t| t.range().0 < code[i].range().0);
            if !is_explained(&all[..end]) {
                let (msg, help) = match block {
                    true => (
                        "this `@system` block has no `Safety:` comment",
                        "write `// Safety: …` before it, and say why nothing can go wrong here",
                    ),
                    false => (
                        "this `@system impl` has no `Safety:` comment",
                        "write `// Safety: …` before it, and say why another task can use and \
                         destroy a value, and why several can read it at once",
                    ),
                };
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
    let mut same_line = true;
    for (i, t) in before.iter().enumerate().rev() {
        if t.kind() == K::WHITESPACE && t.text().contains('\n') {
            same_line = false;
        }
        match t.kind() {
            K::COMMENT if is_safety(t.text().trim_start_matches('/')) => return true,
            K::BLOCK_COMMENT if is_safety(t.text().trim_start_matches(['/', '*'])) => return true,
            K::SEMI if depth <= 0 => return false,
            // `if x { @system { … } }` in one line.
            K::L_BRACE if same_line => {}
            K::L_BRACE if opens_struct(&before[..i]) => {}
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

/// Whether a `{` after these tokens begins the fields of a struct value, as in
/// `val s = Slot {`.
fn opens_struct(before: &[Token]) -> bool {
    let mut code = before.iter().rev().filter(|t| !t.kind().is_trivia());
    let is_type = |t: &Token| t.text().starts_with(char::is_uppercase);
    if !code.next().is_some_and(is_type) {
        return false;
    }
    // The module before it: `slots.Slot {`.
    let mut last = code.next();
    while last.is_some_and(|t| t.kind() == K::DOT) {
        code.next();
        last = code.next();
    }
    last.is_none_or(|t| {
        matches!(
            t.kind(),
            K::EQ
                | K::FAT_ARROW
                | K::L_PAREN
                | K::L_BRACK
                | K::L_BRACE
                | K::R_BRACE
                | K::COMMA
                | K::COLON
                | K::SEMI
                | K::RETURN_KW
        )
    })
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
        let allowed = match pkg {
            Pkg::Local(n) => db.get::<PackageManifest>(n).manifest.system_code,
            Pkg::Std => true,
        };
        if !allowed {
            return Rc::new(out);
        }
        let old = |file: FileId| *pkg == Pkg::Std && is_old(db, file);
        for (module, m) in db.get::<Modules>(pkg).modules.iter().enumerate() {
            let module = module as u32;
            let in_sys = is_sys(db, *pkg, module);
            for &file in m.files.iter().chain(&m.test_files).filter(|f| !old(**f)) {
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
                            (K::FN_DECL, SigKind::Fn(sig)) => signature(db, in_sys, sig, &mut out),
                            _ => {
                                let methods = crate::traits::trait_items(db, &item);
                                let public = has_pub(node);
                                for sig in methods.iter().flat_map(|m| m.0.iter()) {
                                    // Its methods are as visible as the trait.
                                    let vis = if public { Vis::Pub } else { sig.vis };
                                    let sig = FnSig { vis, ..sig.clone() };
                                    signature(db, in_sys, &sig, &mut out);
                                }
                            }
                        }
                    }
                }
            }
            for imp in &db.get::<ModuleImpls>(&(*pkg, module)).impls {
                // Those of a trait have the signature of the trait.
                if imp.trait_.is_none() && !old(imp.file) {
                    let subscripts = imp.subscripts.iter();
                    for sig in imp.methods.iter().chain(subscripts) {
                        signature(db, in_sys, sig, &mut out);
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
            return;
        }
        let msg = "`@system` applies to a function, a block or an `impl` of `Send`";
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

/// Whether this is `Ptr` or `PtrMut` of `std/sys`.
pub(crate) fn is_address(db: &Db, item: &ItemRef) -> bool {
    matches!(&*item.name, "Ptr" | "PtrMut") && is_sys(db, item.pkg, item.module)
}

/// The `@system impl Send` of a type, if it has one: for each type parameter
/// of the type, whether it has to be `Send` too.
pub(crate) fn promise(db: &Db, ty: &ItemRef) -> Option<Vec<bool>> {
    let send = prelude_item(db, "Send")?.0;
    let index = db.get::<TraitImpls>(&());
    for r in index.of(&send) {
        let Some(imp) = impl_at(db, r).filter(|i| i.system) else {
            continue;
        };
        if let TyKind::Adt(item, args) = pool(db).kind(imp.self_ty)
            && item == *ty
        {
            let bounds = Checker::bounds_of(&imp.generics, &imp.wheres, &pool(db));
            let is_send = |t: Ty| matches!(pool(db).kind(t), TyKind::Trait(i, _) if i == send);
            let needed = |a: &Ty| bounds.iter().any(|(t, b)| t == a && is_send(*b));
            return Some(args.iter().map(needed).collect());
        }
    }
    None
}

/// `E0609`: a `@system impl Send` for a type with something else that isn't
/// `Send`, or only for some of the types with this name.
pub(crate) fn check_promise(db: &Db, imp: &Impl, out: &mut Vec<Diagnostic>) {
    let pool = pool(db);
    let TyKind::Adt(item, args) = pool.kind(imp.self_ty) else {
        return;
    };
    // Not a type of this module (`E0607`).
    if item.pkg == Pkg::Std {
        return;
    }
    let mut error = |msg: String, help: String| {
        out.push(Diagnostic::error(codes::E0609, imp.span, msg).help(help));
    };
    let shown = display(db, imp.self_ty);
    let own = &db.get::<ItemSignature>(&item).generics;
    // A use of the type looks only at the bounds `Send`.
    let general = args.iter().enumerate().all(|(n, a)| {
        matches!(pool.kind(*a), TyKind::Param(_) | TyKind::Value(_)) && !args[..n].contains(a)
    });
    let bounds = Checker::bounds_of(&imp.generics, &imp.wheres, &pool);
    let is_known = |(t, b): &(Ty, Ty)| {
        let at = args.iter().position(|a| a == t);
        at.is_some_and(|n| own.get(n).is_some_and(|g| g.length || g.bounds.contains(b)))
            || at.is_some()
                && matches!(pool.kind(*b), TyKind::Trait(i, _) if i.pkg == Pkg::Std && &*i.name == "Send")
    };
    if !general || !bounds.iter().all(is_known) {
        let name = &item.name;
        error(
            format!("`@system impl Send` has to be for every `{name}`"),
            "give it the type parameters of the type, with no other bound than `Send`".into(),
        );
        return;
    }
    if let Some(why) = crate::shape::not_send(db, imp.self_ty, &bounds) {
        let ty = display(db, why.ty);
        let what = match &why.field {
            Some(f) => format!("its field `{f}` contains `{ty}`"),
            None => format!("it contains `{ty}`"),
        };
        let help = match pool.kind(why.ty) {
            TyKind::Param(_) => format!("add the bound `{ty}: Send`"),
            TyKind::Adt(i, _) if is_address(db, &i) => {
                "the type that keeps this address needs a `@system impl Send` of its own".into()
            }
            _ => "the promise is only about the addresses of the type: everything else has to be \
                  `Send`"
                .into(),
        };
        error(format!("`{shown}` can't be `Send`: {what}"), help);
    }
}

/// `E1902`: an address in the signature of a public function.
fn signature(db: &Db, in_sys: bool, sig: &FnSig, out: &mut Vec<Diagnostic>) {
    // Giving addresses is what `std/sys` is for.
    if sig.vis != Vis::Pub || sig.system || in_sys {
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
pub(crate) fn has_address(db: &Db, ty: Ty) -> bool {
    let any = |tys: &[Ty]| tys.iter().any(|t| has_address(db, *t));
    match pool(db).kind(ty) {
        TyKind::Adt(i, args) => is_address(db, &i) || any(&args),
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

#[cfg(test)]
mod tests {
    /// Every file with the old marks is there, and has some.
    #[test]
    fn old_files() {
        let std = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std");
        for file in super::OLD {
            let text = std::fs::read_to_string(std.join(file)).expect(file);
            assert!(text.contains("@system"), "{file} has no old marks");
        }
    }
}
