//! Functions of C libraries (`https://github.com/tsootr/reference/blob/main/interop.md`): which packages
//! declare them, how (`E1903`), and with which types (`E1904`).

use crate::ItemRef;
use crate::attrs::{attr_name, attr_nodes};
use crate::builtins::{has_body, item_name};
use crate::lower::{prelude_item, std_item, with_item_node};
use crate::signature::{FnSig, ItemSignature, SigKind};
use crate::ty::{Convention, Scalar, Ty, TyKind, display, pool};
use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::{Db, Query};
use resolve::{Modules, PackageManifest, ParseFile, Pkg};
use std::rc::Rc;
use syntax::{Node, SyntaxKind as K};

/// How C gets an argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CParam {
    /// The number itself.
    Number(Scalar),
    /// The address of a number, which C may change.
    ChangedNumber(Scalar),
    /// `Str` or `Bytes`: an address and a length.
    Text,
    /// `mut BytesBuilder`: the same, and C may change the bytes.
    Buffer,
    /// `CStr`: an address. `none` is the null address when `option`.
    CStr { option: bool },
    /// `Handle<T>`: an address. `none` is the null address when `option`.
    Handle { option: bool },
    /// The address of a handle or of null, which C may change.
    ChangedHandle,
}

/// What C gives back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CResult {
    Nothing,
    Number(Scalar),
    /// `Option<CStr>`: a copy of the text.
    CStr,
    /// `Option<Handle<T>>`.
    Handle,
}

/// The number types of C, and `Bool`.
fn number(db: &Db, ty: Ty) -> Option<Scalar> {
    use Scalar::*;
    match pool(db).kind(ty) {
        TyKind::Scalar(
            s @ (Int8 | Int16 | Int32 | Int64 | UInt8 | UInt16 | UInt32 | UInt64 | Float32
            | Float64 | Bool),
        ) => Some(s),
        _ => None,
    }
}

/// The struct or the variant that `ty` is.
fn adt(db: &Db, ty: Ty) -> Option<(ItemRef, Rc<[Ty]>)> {
    match pool(db).kind(ty) {
        TyKind::Adt(item, args) => Some((item, args)),
        _ => None,
    }
}

fn in_prelude(db: &Db, item: &ItemRef, name: &str) -> bool {
    *item.name == *name && prelude_item(db, name).is_some_and(|(i, _)| i == *item)
}

fn in_interop(db: &Db, item: &ItemRef, name: &str) -> bool {
    *item.name == *name && std_item(db, "interop", name).is_some_and(|i| i == *item)
}

/// `T` of an `Option<T>`.
fn optional(db: &Db, ty: Ty) -> Option<Ty> {
    let (item, args) = adt(db, ty)?;
    in_prelude(db, &item, "Option").then(|| args[0])
}

/// How C gets a parameter; `None` when it can't.
pub fn param(db: &Db, passing: Convention, ty: Ty) -> Option<CParam> {
    let inner = optional(db, ty);
    let option = inner.is_some();
    match passing {
        Convention::Own => None,
        Convention::Mut => {
            if let Some(n) = number(db, ty) {
                return Some(CParam::ChangedNumber(n));
            }
            let (item, _) = adt(db, inner.unwrap_or(ty))?;
            if option {
                in_interop(db, &item, "Handle").then_some(CParam::ChangedHandle)
            } else {
                in_prelude(db, &item, "BytesBuilder").then_some(CParam::Buffer)
            }
        }
        Convention::Read => {
            if let Some(n) = number(db, ty) {
                return Some(CParam::Number(n));
            }
            let (item, _) = adt(db, inner.unwrap_or(ty))?;
            if in_interop(db, &item, "CStr") {
                Some(CParam::CStr { option })
            } else if in_interop(db, &item, "Handle") {
                Some(CParam::Handle { option })
            } else {
                let text = in_prelude(db, &item, "Str") || in_prelude(db, &item, "Bytes");
                (text && !option).then_some(CParam::Text)
            }
        }
    }
}

/// What the result of a C function becomes; `None` when it can't be one.
pub fn result(db: &Db, ty: Ty) -> Option<CResult> {
    if ty == Ty::UNIT {
        return Some(CResult::Nothing);
    }
    if let Some(n) = number(db, ty) {
        return Some(CResult::Number(n));
    }
    let (item, _) = adt(db, optional(db, ty)?)?;
    if in_interop(db, &item, "CStr") {
        Some(CResult::CStr)
    } else {
        in_interop(db, &item, "Handle").then_some(CResult::Handle)
    }
}

/// A function of a C library.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CFn {
    /// Its name in C.
    pub symbol: Rc<str>,
    pub blocking: bool,
}

/// What `@extern` on `item` says, when it is a function of a C library.
pub fn c_fn(db: &Db, item: &ItemRef) -> Option<CFn> {
    with_item_node(db, item, |file, node| {
        if node.kind() != K::FN_DECL || has_body(node) {
            return None;
        }
        let (at, _) = attr(file, node, "extern")?;
        Some(CFn {
            symbol: symbol(at)?,
            blocking: attr(file, node, "blocking").is_some(),
        })
    })?
}

fn at_node(file: FileId, n: Node) -> Span {
    let (lo, hi) = n.range();
    Span::new(file, lo, hi)
}

/// The attribute `name` of a declaration.
fn attr<'t>(file: FileId, node: Node<'t>, name: &str) -> Option<(Node<'t>, Span)> {
    attr_nodes(node).find_map(|a| {
        let (n, span) = attr_name(file, a)?;
        (n == name).then_some((a, span))
    })
}

/// The name in `@extern(c, "name")`.
fn symbol(at: Node) -> Option<Rc<str>> {
    let mut args = at.child_nodes().filter(|n| n.kind() == K::ATTR_ARG);
    let (abi, name) = (args.next()?, args.next()?);
    if args.next().is_some() || abi.text().trim() != "c" {
        return None;
    }
    let quoted = name.text().trim();
    let name = quoted.strip_prefix('"')?.strip_suffix('"')?;
    let letter = |c: char| c.is_ascii_alphabetic() || c == '_';
    let ok = name.starts_with(letter) && name.chars().all(|c| letter(c) || c.is_ascii_digit());
    ok.then(|| name.into())
}

/// The errors of a function that is declared inside another one, which can't
/// be a function of C.
pub(crate) fn nested(file: FileId, node: Node, out: &mut Vec<Diagnostic>) {
    if !outside_module(file, node, "another function", out) {
        no_body(file, node, out);
    }
}

/// Reports `@extern` and `@blocking` on such a function, and tells whether
/// there were any.
fn outside_module(file: FileId, node: Node, place: &str, out: &mut Vec<Diagnostic>) -> bool {
    for name in ["extern", "blocking"] {
        if let Some((_, at)) = attr(file, node, name) {
            let msg = format!("`@{name}` doesn't apply to a function in {place}");
            out.push(Diagnostic::error(codes::E1903, at, msg));
            return true;
        }
    }
    false
}

/// A function without a body that nothing else gives a meaning.
fn no_body(file: FileId, node: Node, out: &mut Vec<Diagnostic>) {
    if !has_body(node)
        && let Some(name) = item_name(node)
    {
        let (lo, hi) = name.range();
        let msg = format!("`{}` has no body", name.text());
        out.push(Diagnostic::error(
            codes::E1903,
            Span::new(file, lo, hi),
            msg,
        ));
    }
}

/// Query: the errors of the C functions of a package.
#[derive(Debug)]
pub struct InteropChecks;
impl Query for InteropChecks {
    type Key = Pkg;
    type Value = Rc<Vec<Diagnostic>>;
    const NAME: &'static str = "interop_checks";

    fn execute(db: &Db, pkg: &Pkg) -> Self::Value {
        let mut out = Vec::new();
        for (module, m) in db.get::<Modules>(pkg).modules.iter().enumerate() {
            for &file in m.files.iter().chain(&m.test_files) {
                let parsed = db.get::<ParseFile>(&file);
                for node in parsed.parse.root().child_nodes() {
                    match node.kind() {
                        K::TEST_GROUP => in_group(file, node, &mut out),
                        K::FN_DECL => check(db, *pkg, module as u32, file, node, &mut out),
                        K::IMPL_DECL | K::TRAIT_DECL if *pkg != Pkg::Std => {
                            let in_impl = node.kind() == K::IMPL_DECL;
                            let place = if in_impl {
                                "an `impl` block"
                            } else {
                                "a trait"
                            };
                            let lists = node.child_nodes().filter(|n| n.kind() == K::ITEM_LIST);
                            let members = lists.flat_map(Node::child_nodes);
                            for f in members.filter(|f| f.kind() == K::FN_DECL) {
                                if !outside_module(file, f, place, &mut out) && in_impl {
                                    no_body(file, f, &mut out);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        Rc::new(out)
    }
}

/// Checks the functions of a test group.
fn in_group(file: FileId, group: Node, out: &mut Vec<Diagnostic>) {
    for node in group.child_nodes() {
        match node.kind() {
            K::TEST_GROUP => in_group(file, node, out),
            K::FN_DECL if !outside_module(file, node, "a test group", out) => {
                no_body(file, node, out);
            }
            _ => {}
        }
    }
}

/// Checks a function of a module.
fn check(db: &Db, pkg: Pkg, module: u32, file: FileId, node: Node, out: &mut Vec<Diagnostic>) {
    let mut error = |span, msg: String| out.push(Diagnostic::error(codes::E1903, span, msg));
    let Some((at, span)) = attr(file, node, "extern") else {
        if let Some((_, span)) = attr(file, node, "blocking") {
            error(span, "`@blocking` needs `@extern` next to it".into());
        } else if pkg != Pkg::Std {
            no_body(file, node, out);
        }
        return;
    };
    let Pkg::Local(n) = pkg else {
        error(span, "the standard library doesn't call C".into());
        return;
    };
    if !db.get::<PackageManifest>(&n).manifest.interop_c {
        let msg = "only a package with `[interop] c = true` can call C";
        let help = "add it to `tsootr.toml`, or use a package that wraps the library";
        out.push(Diagnostic::error(codes::E1903, span, msg).help(help));
        return;
    }
    if has_body(node) {
        error(span, "a function with `@extern` has no body".into());
        return;
    }
    if symbol(at).is_none() {
        error(
            span,
            "`@extern` is written `@extern(c, \"name\")`, with a name of C".into(),
        );
    }
    let Some(name) = item_name(node) else {
        return;
    };
    let item = ItemRef {
        pkg,
        module,
        name: name.text().into(),
    };
    let signature = db.get::<ItemSignature>(&item);
    let SigKind::Fn(sig) = &signature.kind else {
        return;
    };
    let mut error = |msg: &str| out.push(Diagnostic::error(codes::E1903, sig.name_span, msg));
    if !sig.generics.is_empty() {
        error("a C function has no type parameters and no `comptime` parameters");
    } else if sig.comptime {
        error("a C function can't run during compilation");
    }
    if sig.fails != Ty::NEVER {
        error("a C function can't fail: it has no `fails` clause");
    }
    types(db, file, node, sig, out);
}

/// `E1904`: the types of the parameters and of the result.
fn types(db: &Db, file: FileId, node: Node, sig: &FnSig, out: &mut Vec<Diagnostic>) {
    // A type with an error of its own has been reported.
    let wrong = |ty: Ty| ty != Ty::ERROR;
    let lists = node.child_nodes().filter(|n| n.kind() == K::PARAM_LIST);
    let params = lists.flat_map(Node::child_nodes);
    let params = params.filter(|n| n.kind() == K::PARAM);
    for (p, at) in sig.params.iter().zip(params) {
        if param(db, p.passing(), p.ty).is_some() || !wrong(p.ty) {
            continue;
        }
        let ty = display(db, p.ty);
        let word = p.convention.as_deref().map(|c| format!("{c} "));
        let msg = format!(
            "a C function can't take a `{}{ty}`",
            word.unwrap_or_default()
        );
        let mut d = Diagnostic::error(codes::E1904, at_node(file, at), msg);
        if let Some(help) = instead(db, p.passing(), p.ty) {
            d = d.help(help);
        }
        out.push(d);
    }
    if result(db, sig.ret).is_none() && wrong(sig.ret) {
        let at = node.child_nodes().find(|n| n.kind() == K::RET_TYPE);
        let at = at.and_then(|n| n.child_nodes().next());
        let at = at.map_or(sig.name_span, |n| at_node(file, n));
        let msg = format!("a C function can't return a `{}`", display(db, sig.ret));
        let mut d = Diagnostic::error(codes::E1904, at, msg);
        let result_of = |name| adt(db, sig.ret).is_some_and(|(i, _)| in_interop(db, &i, name));
        if result_of("CStr") || result_of("Handle") {
            d = d.help("C can return the null address: write `Option<…>`");
        }
        out.push(d);
    }
}

/// What to use in place of a type that C can't take.
fn instead(db: &Db, passing: Convention, ty: Ty) -> Option<&'static str> {
    if passing == Convention::Own && param(db, Convention::Read, ty).is_some() {
        return Some("C never becomes the owner of a value: leave out `own`");
    }
    let (item, _) = adt(db, ty)?;
    if passing == Convention::Mut {
        let bytes = in_prelude(db, &item, "Bytes") || in_prelude(db, &item, "Str");
        return if bytes {
            Some("C can fill a `mut BytesBuilder`")
        } else {
            in_interop(db, &item, "Handle")
                .then_some("C can set a handle to the null address: write `mut Option<Handle<…>>`")
        };
    }
    in_prelude(db, &item, "BytesBuilder")
        .then_some("C can read `Bytes`, or fill a `mut BytesBuilder`")
}
