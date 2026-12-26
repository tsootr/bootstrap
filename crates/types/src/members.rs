//! Names declared twice as members of one type, trait or `impl` block, or as
//! type parameters:
//! `E1210`, and default values in an `impl` of a trait: `E0605`
//! (`https://github.com/tsootr/reference/blob/main/types.md`).

use crate::builtins::item_name;
use crate::check::is_expr_node;
use crate::lower::{first_name, is_comptime};
use crate::signature::{FnSig, Impl, ItemSignature, ModuleImpls, SigKind};
use crate::traits::{ImplRef, overlap};
use crate::ty::{TyKind, display, pool};
use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::{Db, Query};
use resolve::ParseFile;
use std::collections::HashMap;
use std::rc::Rc;
use syntax::{Element, Node, SyntaxKind as K, Token};

/// Query: the members of the declarations of a file that have the name of
/// another one of the same declaration, and the default values of parameters
/// where they have no effect.
#[derive(Debug)]
pub struct MemberChecks;
impl Query for MemberChecks {
    type Key = FileId;
    type Value = Rc<Vec<Diagnostic>>;
    const NAME: &'static str = "member_checks";

    fn execute(db: &Db, file: &FileId) -> Self::Value {
        let parsed = db.get::<ParseFile>(file);
        let mut out = Vec::new();
        for node in parsed.parse.root().all_nodes() {
            if has_params(node.kind()) {
                type_params(*file, node, &mut out);
                type_defaults(*file, node, &mut out);
            }
        }
        for item in parsed.parse.root().child_nodes() {
            in_item(*file, item, &mut out);
            if item.kind() == K::IMPL_DECL && has_token(item, K::FOR_KW) {
                defaults(*file, item, &mut out);
            }
        }
        Rc::new(out)
    }
}

/// The declarations that can have type parameters or `comptime` parameters.
fn has_params(kind: K) -> bool {
    matches!(
        kind,
        K::FN_DECL
            | K::STRUCT_DECL
            | K::ENUM_DECL
            | K::TRAIT_DECL
            | K::IMPL_DECL
            | K::SUBSCRIPT_DECL
            | K::TYPE_ALIAS
            | K::CONTRACT_DECL
            | K::DERIVE_DECL
            | K::FUZZ_DECL
    )
}

/// Reports the type parameters that the declaration `node` declares twice.
fn type_params(file: FileId, node: Node, out: &mut Vec<Diagnostic>) {
    let own = declared_params(node);
    if own.is_empty() {
        return;
    }
    let whose = || match item_name(node) {
        Some(name) if node.kind() != K::IMPL_DECL => format!("`{}`", name.text()),
        _ => "this `impl` block".to_string(),
    };
    let span = |t: Token| Span::new(file, t.range().0, t.range().1);
    for (i, name) in own.iter().enumerate() {
        if let Some(first) = own[..i].iter().find(|n| n.text() == name.text()) {
            let whose = format!("in {}", whose());
            out.push(twice(name.text(), &whose, span(*name), span(*first)));
        }
    }
    // The methods of a trait or an `impl` see its type parameters. A
    // function inside another one doesn't see those of the outer one.
    if matches!(node.kind(), K::TRAIT_DECL | K::IMPL_DECL) {
        let lists = node.child_nodes().filter(|n| n.kind() == K::ITEM_LIST);
        for name in lists
            .flat_map(|l| l.child_nodes())
            .flat_map(declared_params)
        {
            if let Some(first) = own.iter().find(|n| n.text() == name.text()) {
                let text = name.text();
                let msg = format!("`{text}` is already a type parameter of {}", whose());
                out.push(
                    Diagnostic::error(codes::E1210, span(name), msg)
                        .secondary(span(*first), "the other declaration")
                        .help("give one of them another name"),
                );
            }
        }
    }
}

/// `E0002`: only the type parameters of traits and functions have defaults.
fn type_defaults(file: FileId, node: Node, out: &mut Vec<Diagnostic>) {
    if matches!(node.kind(), K::TRAIT_DECL | K::FN_DECL) {
        return;
    }
    for (name, span) in params_with_default(file, node) {
        let msg = format!("the type parameter `{name}` can't have a default here");
        out.push(
            Diagnostic::error(codes::E0002, span, msg)
                .help("only type parameters of traits and functions can have one"),
        );
    }
}

/// The type parameters of `node` that have a default, and where it is.
fn params_with_default(file: FileId, node: Node) -> Vec<(String, Span)> {
    let lists = node.child_nodes().filter(|n| n.kind() == K::GENERIC_PARAMS);
    lists
        .flat_map(|l| l.child_nodes())
        .filter(|p| p.kind() == K::GENERIC_PARAM && has_token(*p, K::EQ))
        .filter_map(|p| {
            let default = p.child_nodes().last()?;
            let (lo, hi) = default.range();
            Some((first_name(p)?.text().to_string(), Span::new(file, lo, hi)))
        })
        .collect()
}

/// The names that types can use as parameters of `node`: its type
/// parameters and its `comptime` parameters.
fn declared_params(node: Node) -> Vec<Token> {
    let lists = node
        .child_nodes()
        .filter(|n| matches!(n.kind(), K::GENERIC_PARAMS | K::PARAM_LIST));
    lists
        .flat_map(|l| l.child_nodes())
        .filter(|p| p.kind() == K::GENERIC_PARAM || is_comptime(*p))
        .filter_map(first_name)
        .collect()
}

fn has_token(node: Node, kind: K) -> bool {
    node.children()
        .any(|c| matches!(c, Element::Token(t) if t.kind() == kind))
}

/// `E0605`: a call may not know which `impl` it runs, so the default values
/// are those of the trait.
fn defaults(file: FileId, item: Node, out: &mut Vec<Diagnostic>) {
    let methods = item
        .child_nodes()
        .filter(|n| n.kind() == K::ITEM_LIST)
        .flat_map(|l| l.child_nodes())
        .filter(|n| n.kind() == K::FN_DECL);
    for method in methods {
        for (name, span) in params_with_default(file, method) {
            let msg = format!(
                "the type parameter `{name}` can't have a default in the `impl` of a trait"
            );
            out.push(
                Diagnostic::error(codes::E0605, span, msg)
                    .help("a call uses the default that the trait declares: write it there"),
            );
        }
        let params = method
            .child_nodes()
            .filter(|n| n.kind() == K::PARAM_LIST)
            .flat_map(|l| l.child_nodes())
            .filter(|n| n.kind() == K::PARAM && has_token(*n, K::EQ));
        for param in params {
            let (Some(name), Some(value)) = (
                first_name(param),
                param.child_nodes().find(|n| is_expr_node(*n)),
            ) else {
                continue;
            };
            let (lo, hi) = value.range();
            let msg = format!(
                "the parameter `{}` can't have a default value in the `impl` of a trait",
                name.text()
            );
            out.push(
                Diagnostic::error(codes::E0605, Span::new(file, lo, hi), msg)
                    .help("a call uses the default value that the trait declares: write it there"),
            );
        }
    }
}

fn in_item(file: FileId, item: Node, out: &mut Vec<Diagnostic>) {
    let whose = match item.kind() {
        K::STRUCT_DECL | K::ENUM_DECL | K::TRAIT_DECL => match item_name(item) {
            Some(name) => format!("in `{}`", name.text()),
            None => return,
        },
        K::IMPL_DECL => "in this `impl` block".to_string(),
        _ => return,
    };
    for list in item.child_nodes() {
        match list.kind() {
            K::FIELD_LIST | K::VARIANT_LIST | K::ITEM_LIST => unique(file, list, &whose, out),
            _ => {}
        }
        for v in list.child_nodes().filter(|n| n.kind() == K::VARIANT) {
            let Some(name) = name_of(v) else { continue };
            let whose = format!("in the variant `{}`", name.text());
            for fields in v.child_nodes().filter(|n| n.kind() == K::VARIANT_FIELDS) {
                unique(file, fields, &whose, out);
            }
        }
    }
}

/// Reports the children of `list` that have the name of an earlier one.
fn unique(file: FileId, list: Node, whose: &str, out: &mut Vec<Diagnostic>) {
    let mut seen: HashMap<&str, Span> = HashMap::new();
    for name in list.child_nodes().filter_map(name_of) {
        let (lo, hi) = name.range();
        let span = Span::new(file, lo, hi);
        match seen.get(name.text()) {
            Some(first) => out.push(twice(name.text(), whose, span, *first)),
            None => {
                seen.insert(name.text(), span);
            }
        }
    }
}

fn twice(name: &str, whose: &str, at: Span, first: Span) -> Diagnostic {
    let msg = format!("`{name}` is declared twice {whose}");
    Diagnostic::error(codes::E1210, at, msg).secondary(first, "the other declaration")
}

/// The name that a member declares; a positional field has none.
fn name_of(member: Node) -> Option<Token> {
    let tokens = member.children().filter_map(|c| match c {
        Element::Token(t) if !t.kind().is_trivia() => Some(t),
        _ => None,
    });
    match member.kind() {
        K::FN_DECL | K::CONST_DECL | K::CONTRACT_DECL | K::ASSOC_TYPE => item_name(member),
        K::VARIANT => tokens
            .into_iter()
            .find(|t| matches!(t.kind(), K::IDENT | K::NONE_KW)),
        // `name: Type`, where the name may be a keyword.
        K::FIELD | K::VARIANT_FIELD => {
            let mut before = None;
            for t in tokens {
                if t.kind() == K::COLON {
                    return before;
                }
                before = Some(t);
            }
            None
        }
        _ => None,
    }
}

/// The `subscript`s of the `impl` block `imp` with as many parameters as an
/// earlier one for the same type: `x[…]` is chosen by that number.
fn subscripts(
    db: &Db,
    here: &ImplRef,
    imp: &Impl,
    impls: &crate::signature::Impls,
    out: &mut Vec<Diagnostic>,
) {
    for (n, s) in imp.subscripts.iter().enumerate() {
        let count = s.params.len();
        let same = |all: &[FnSig]| all.iter().find(|o| o.params.len() == count).cloned();
        let earlier = impls.impls.iter().take(here.index as usize);
        let mut other = earlier
            .filter(|i| i.trait_.is_none())
            .filter_map(|i| Some((i, same(&i.subscripts)?)));
        let first = same(&imp.subscripts[..n])
            .or_else(|| Some(other.find(|(i, _)| overlap(db, imp, i))?.1));
        if let Some(first) = first {
            let many = if count == 1 { "" } else { "s" };
            let whose = display(db, imp.self_ty);
            let msg = format!(
                "a `subscript` with {count} parameter{many} is declared twice for `{whose}`"
            );
            out.push(
                Diagnostic::error(codes::E1210, s.name_span, msg)
                    .secondary(first.name_span, "the other declaration")
                    .help("`x[…]` is chosen by the number of values between the brackets"),
            );
        }
    }
}

/// The members of the `impl` block `imp`, which has no trait, that an
/// earlier block for the same type declares, and those without `self` that
/// are named like a variant.
pub(crate) fn in_other_blocks(db: &Db, here: &ImplRef, imp: &Impl, out: &mut Vec<Diagnostic>) {
    let members = |i: &Impl| -> Vec<FnSig> { i.methods.iter().chain(&i.consts).cloned().collect() };
    let whose = format!("for `{}`", display(db, imp.self_ty));
    let own = members(imp);
    let impls = db.get::<ModuleImpls>(&(here.pkg, here.module));
    subscripts(db, here, imp, &impls, out);
    let earlier = impls.impls.iter().take(here.index as usize);
    for other in earlier.filter(|i| i.trait_.is_none()) {
        let theirs = members(other);
        let mut same = own
            .iter()
            .filter_map(|m| Some((m, theirs.iter().find(|o| o.name == m.name)?)))
            .peekable();
        // `impl Id<Int>` and `impl Id<Str>` are for different types.
        if same.peek().is_some() && overlap(db, imp, other) {
            out.extend(same.map(|(m, o)| twice(&m.name, &whose, m.name_span, o.name_span)));
        }
    }
    let TyKind::Adt(item, _) = pool(db).kind(imp.self_ty) else {
        return;
    };
    if let SigKind::Enum(variants) = &db.get::<ItemSignature>(&item).kind {
        // `r.ok()` is called on a value, so it isn't the variant `Result.ok`.
        let after_type = own.iter().filter(|m| m.receiver.is_none());
        for m in after_type.filter(|m| variants.iter().any(|v| v.name == m.name)) {
            let msg = format!("`{}` is already a variant of `{}`", m.name, item.name);
            out.push(Diagnostic::error(codes::E1210, m.name_span, msg));
        }
    }
}
