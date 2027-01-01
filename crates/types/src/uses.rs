//! What a use of a declaration says about its attributes: the result of a
//! `@must_use` function is used (`E0222`), and a use of something
//! `@deprecated` gives a warning (`https://github.com/tsootr/reference/blob/main/attributes.md`).

use crate::attrs::{attr_name, attr_nodes};
use crate::body::{BodyFacts, CheckFile};
use crate::check::facts::{Def, Facts, FnUse, TryFact};
use crate::fnref::FnRef;
use crate::lower::{Found, Lower, with_item_node};
use crate::signature::{FnSig, ItemSignature, ModuleImpls, SigKind};
use crate::tests::attr_value;
use crate::ty::{ItemRef, Ty, TyKind, pool};
use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::{Db, Query};
use resolve::lints::{
    DEPRECATED, NEEDLESS_CATCH, NEEDLESS_ERRDEFER, NEEDLESS_TRY, UNNAMED_LITERAL_ARG,
};
use resolve::{Modules, ParseFile, Pkg};
use std::rc::Rc;
use syntax::{Element, Node, SyntaxKind as K};

/// Query: the errors and warnings of a package about what it uses.
#[derive(Debug)]
pub struct UseChecks;
impl Query for UseChecks {
    type Key = Pkg;
    type Value = Rc<Vec<Diagnostic>>;
    const NAME: &'static str = "use_checks";

    fn execute(db: &Db, pkg: &Pkg) -> Self::Value {
        let mut out = Vec::new();
        let any = db.get::<AnyDeprecated>(&());
        for module in &db.get::<Modules>(pkg).modules {
            for &file in module.files.iter().chain(&module.test_files) {
                let parsed = db.get::<ParseFile>(&file);
                let facts = db.get::<BodyFacts>(&file);
                for &id in &facts.ignored {
                    ignored(db, file, &facts, parsed.parse.node(id), &mut out);
                }
                unnamed_literals(db, file, &facts, parsed.parse.root(), &mut out);
                // What can fail isn't known for sure next to an error.
                let checked = db.get::<CheckFile>(&file);
                if !checked.diagnostics.iter().any(Diagnostic::is_error) {
                    for n in parsed.parse.root().all_nodes() {
                        needless_catch(file, &facts, n, &mut out);
                        needless_try(file, &facts, n, &mut out);
                    }
                    needless_errdefer(file, &facts, parsed.parse.root(), &mut out);
                }
                if any {
                    let mut l = Lower::new(db, file);
                    deprecated(db, &mut l, &facts, parsed.parse.root(), &mut out);
                }
            }
        }
        Rc::new(out)
    }
}

/// Query: whether the word `deprecated` is anywhere in the program. Mostly it
/// isn't, and then no use has to be looked at. What derives write counts too,
/// because the word is in the code of the derive.
#[derive(Debug)]
struct AnyDeprecated;
impl Query for AnyDeprecated {
    type Key = ();
    type Value = bool;
    const NAME: &'static str = "any_deprecated";

    fn execute(db: &Db, _: &()) -> bool {
        crate::traits::packages(db).into_iter().any(|pkg| {
            let tree = db.get::<Modules>(&pkg);
            let mut files = tree
                .modules
                .iter()
                .flat_map(|m| m.files.iter().chain(&m.test_files));
            files.any(|f| {
                db.get::<ParseFile>(f)
                    .parse
                    .root()
                    .text()
                    .contains(DEPRECATED)
            })
        })
    }
}

/// The text of `@deprecated("text")` on a declaration.
pub(crate) fn deprecation(file: FileId, node: Node) -> Option<Rc<str>> {
    let mut all = attr_nodes(node);
    let a = all.find(|a| attr_name(file, *a).is_some_and(|(n, _)| n == DEPRECATED))?;
    let text = attr_value(a).1.map_or("", |v| v.text().trim());
    Some(syntax::literal::text(text).into())
}

/// The name of a function in messages.
pub fn fn_name(func: &FnRef) -> Rc<str> {
    match func {
        FnRef::Item(i) => i.name.clone(),
        FnRef::Method { name, .. } | FnRef::TraitMethod { name, .. } => name.clone(),
        _ => "the function".into(),
    }
}

/// The signature of a function, a method or a constant of an `impl` block.
pub(crate) fn signature(db: &Db, func: &FnRef) -> Option<FnSig> {
    let of_impl = |imp: &crate::fnref::ImplKey, name: &str| {
        let impls = db.get::<ModuleImpls>(&(imp.pkg, imp.module));
        let imp = impls.impls.get(imp.index as usize)?;
        let mut all = imp.methods.iter().chain(&imp.consts);
        all.find(|m| *m.name == *name).cloned()
    };
    match func {
        FnRef::Item(item) => match &db.get::<ItemSignature>(item).kind {
            SigKind::Fn(f) => Some(f.clone()),
            _ => None,
        },
        FnRef::Method { imp, name } | FnRef::AssocConst { imp, name } => of_impl(imp, name),
        FnRef::TraitMethod { trait_, name } => match &db.get::<ItemSignature>(trait_).kind {
            SigKind::Trait {
                methods, consts, ..
            } => {
                let mut all = methods.iter().chain(consts);
                all.find(|m| m.name == *name).cloned()
            }
            _ => None,
        },
        FnRef::At { file, .. } => {
            let facts = db.get::<BodyFacts>(file);
            let body = facts.bodies.iter().find(|b| b.func == *func)?;
            body.sig.as_deref().cloned()
        }
        _ => None,
    }
}

/// `E0222`: the value of the expression `e`, which nothing uses, comes from
/// a function that says it must be used.
fn ignored(db: &Db, file: FileId, facts: &Facts, e: Node, out: &mut Vec<Diagnostic>) {
    match e.kind() {
        // Their value is the one inside.
        K::PAREN_EXPR | K::TRY_EXPR | K::CATCH_EXPR => {
            if let Some(inside) = e.child_nodes().next() {
                ignored(db, file, facts, inside, out);
            }
        }
        K::CALL_EXPR => {
            let Some(Def::Fn(FnUse { func, .. })) = facts.call(e).map(|c| &c.callee) else {
                return;
            };
            if let Some(sig) = signature(db, func).filter(|s| s.must_use) {
                let (lo, hi) = e.range();
                let msg = format!("the result of `{}` must be used", sig.name);
                let d = Diagnostic::error(codes::E0222, Span::new(file, lo, hi), msg);
                out.push(d.help("write `_ = …;` if you really don't need it"));
            }
        }
        _ => {}
    }
}

/// Looks at a `catch` after something that can't fail: `5 catch { … }`.
fn needless_catch(file: FileId, facts: &Facts, node: Node, out: &mut Vec<Diagnostic>) {
    let Some(e) = node
        .child_nodes()
        .next()
        .filter(|_| node.kind() == K::CATCH_EXPR)
    else {
        return;
    };
    let can_fail = |t: &Ty| *t != Ty::NEVER;
    // Where the type isn't known, there is an error already.
    if facts.caught(node).is_none_or(|c| c.iter().any(can_fail))
        || facts.ty(e).is_none_or(|t| t == Ty::ERROR)
    {
        return;
    }
    let (lo, hi) = e.range();
    let msg = "this can't fail, so its `catch` never runs";
    let d = Diagnostic::warning(NEEDLESS_CATCH, Span::new(file, lo, hi), msg);
    out.push(d.help("remove the `catch`"));
}

/// Looks at a `try` before something that can't fail: `try 5`.
fn needless_try(file: FileId, facts: &Facts, node: Node, out: &mut Vec<Diagnostic>) {
    let Some(e) = node
        .child_nodes()
        .next()
        .filter(|_| node.kind() == K::TRY_EXPR)
    else {
        return;
    };
    if facts.tried(node).is_none_or(TryFact::leaves) || facts.ty(e).is_none_or(|t| t == Ty::ERROR) {
        return;
    }
    let (lo, hi) = node.range();
    let msg = "nothing here can fail, so this `try` does nothing";
    let d = Diagnostic::warning(NEEDLESS_TRY, Span::new(file, lo, hi), msg);
    out.push(d.help("remove the `try`"));
}

/// Looks for an `errdefer` in code that no error and no `none` can leave.
/// `root` is a file, or the code of a function, a closure or a task.
fn needless_errdefer(file: FileId, facts: &Facts, root: Node, out: &mut Vec<Diagnostic>) {
    let mut waiting = Vec::new();
    let mut fails = false;
    let mut open = vec![root];
    while let Some(n) = open.pop() {
        fails |= n.kind() == K::FAIL_EXPR || facts.tried(n).is_some_and(TryFact::leaves);
        if n.kind() == K::DEFER_STMT && has_word(n, K::ERRDEFER_KW) {
            waiting.push(n);
        }
        for c in n.child_nodes() {
            match is_alone(n, c) {
                true => needless_errdefer(file, facts, c, out),
                false => open.push(c),
            }
        }
    }
    if fails {
        return;
    }
    for n in waiting {
        let (lo, hi) = n.range();
        let msg = "nothing here can fail, so this `errdefer` never runs";
        let d = Diagnostic::warning(NEEDLESS_ERRDEFER, Span::new(file, lo, hi), msg);
        out.push(d.help("remove it, or write `defer`"));
    }
}

/// Whether the errors of `part`, which is directly in `node`, don't leave the
/// function around it: it is a function, a closure, a task, or in a `defer`.
fn is_alone(node: Node, part: Node) -> bool {
    match node.kind() {
        K::SOURCE_FILE | K::DEFER_STMT | K::SPAWN_EXPR | K::CLOSURE => true,
        K::SCOPE_EXPR => {
            let word = node.tokens().find(|t| !t.kind().is_trivia());
            part.kind() == K::BLOCK && word.is_some_and(|t| t.text() != "scope")
        }
        K::FOR_EXPR => part.kind() == K::BLOCK && has_word(node, K::PARALLEL_KW),
        _ => matches!(part.kind(), K::FN_DECL | K::SUBSCRIPT_DECL | K::TEST_DECL),
    }
}

/// Whether `node` itself has the keyword `word`, and not only a part of it.
fn has_word(node: Node, word: K) -> bool {
    let is_word = |c| matches!(c, Element::Token(t) if t.kind() == word);
    node.children().any(is_word)
}

/// The most parameters of a function whose arguments need no names.
const FEW_PARAMS: usize = 2;

/// Looks for calls in `node` and below it with a literal that doesn't say
/// what it is for: `f(x, true, 3)`.
fn unnamed_literals(db: &Db, file: FileId, facts: &Facts, node: Node, out: &mut Vec<Diagnostic>) {
    if node.kind() == K::CALL_EXPR {
        unnamed_in_call(db, file, facts, node, out);
    }
    for c in node.child_nodes() {
        unnamed_literals(db, file, facts, c, out);
    }
}

fn unnamed_in_call(db: &Db, file: FileId, facts: &Facts, call: Node, out: &mut Vec<Diagnostic>) {
    let Some(fact) = facts.call(call).filter(|f| f.params.len() > FEW_PARAMS) else {
        return;
    };
    // The parameters of a function value, a tuple struct and a case may
    // have no names.
    let Def::Fn(FnUse { func, .. }) = &fact.callee else {
        return;
    };
    let list = call.child_nodes().find(|c| c.kind() == K::ARG_LIST);
    let args = list.into_iter().flat_map(|l| l.child_nodes());
    let args: Vec<Node> = args.filter(|a| a.kind() == K::ARG).collect();
    let has_name = |a: &Node| {
        let mut own = a.children();
        own.any(|c| matches!(c, Element::Token(t) if t.kind() == K::COLON))
    };
    let end = args.iter().position(has_name).unwrap_or(args.len());
    // `counts.upsert(word, 1, fn(mut n) => n += 1)`: the closure would need
    // a name too, and says enough without one.
    let closure = |a: &Node| a.child_nodes().any(|e| e.kind() == K::CLOSURE);
    if args[..end].last().is_some_and(closure) {
        return;
    }
    // What a function takes first mostly follows from its name, and so do the
    // numbers right after it: `Date.new(2026, 3, 1)`.
    let is_number = |a: &&Node| matches!(unclear(**a), Some(Unclear::Number));
    let clear = args[..end].iter().take_while(is_number).count();
    let bare = args[..end].iter().enumerate();
    let mut bare = bare.filter(|(i, a)| match unclear(**a) {
        Some(Unclear::Number) => *i >= clear,
        Some(Unclear::Bool) => true,
        None => false,
    });
    let Some((first, _)) = bare.next() else {
        return;
    };
    let Some(sig) = signature(db, func) else {
        return;
    };
    let of = |n: usize| Some(&sig.params.get(*fact.args.get(n)? as usize)?.name);
    // A name such as `x` says nothing either.
    if of(first).is_none_or(|name| name.chars().count() == 1) {
        return;
    }
    // An argument without a name can't follow one with a name.
    let named = args[first..end].iter().enumerate();
    let named: Option<Vec<String>> = named
        .map(|(i, a)| {
            let (name, value) = (of(first + i)?, a.text().trim());
            // After the first name, that of a variable is also that of the
            // parameter.
            Some(match i > 0 && **name == *value {
                true => value.to_string(),
                false => format!("{name}: {value}"),
            })
        })
        .collect();
    let Some(named) = named else {
        return;
    };
    let (lo, hi) = args[first].range();
    let msg = format!("nothing says what `{}` is for", args[first].text().trim());
    let d = Diagnostic::warning(UNNAMED_LITERAL_ARG, Span::new(file, lo, hi), msg);
    out.push(d.help(format!("give it a name: `{}`", named.join(", "))));
}

/// A literal that says nothing about its meaning.
enum Unclear {
    Bool,
    Number,
}

fn unclear(node: Node) -> Option<Unclear> {
    let inside = node.child_nodes().last();
    match node.kind() {
        K::ARG | K::PREFIX_EXPR => unclear(inside?),
        K::LITERAL => match node.tokens().find(|t| !t.kind().is_trivia())?.text() {
            "true" | "false" => Some(Unclear::Bool),
            t if t.starts_with(|c: char| c.is_ascii_digit()) => Some(Unclear::Number),
            _ => None,
        },
        _ => None,
    }
}

/// Looks for uses of deprecated declarations in `node` and below it.
fn deprecated(db: &Db, l: &mut Lower, facts: &Facts, node: Node, out: &mut Vec<Diagnostic>) {
    let file = l.file;
    let is_decl = matches!(
        node.kind(),
        K::STRUCT_DECL
            | K::ENUM_DECL
            | K::TRAIT_DECL
            | K::FN_DECL
            | K::IMPL_DECL
            | K::CONST_DECL
            | K::TYPE_ALIAS
            | K::CONTRACT_DECL
            | K::VARIANT
            | K::FIELD
    );
    if is_decl {
        // What is deprecated itself may use what goes away with it.
        let of_type = |n: Node| {
            let mut types = n.child_nodes().filter(|c| c.kind() == K::PATH_TYPE);
            types.any(|t| item_text(db, l, t).is_some())
        };
        if deprecation(file, node).is_some() || node.kind() == K::IMPL_DECL && of_type(node) {
            return;
        }
    }
    let found = match node.kind() {
        K::IMPORT | K::ATTRIBUTE | K::ATTRIBUTE_BLOCK => return,
        K::PATH_TYPE => item_text(db, l, node).map(|t| (node, t)),
        K::STRUCT_LIT_FIELD => None,
        _ => used(db, facts, node),
    };
    if let Some((at, (name, text))) = found {
        // The name, without what is before it.
        let last = at.tokens().rfind(|t| t.text() == &*name);
        let (lo, hi) = last.map_or(at.range(), |t| t.range());
        let msg = match text.is_empty() {
            true => format!("`{name}` is deprecated"),
            false => format!("`{name}` is deprecated: {text}"),
        };
        let d = Diagnostic::warning(DEPRECATED, Span::new(file, lo, hi), msg);
        if !out.contains(&d) {
            out.push(d);
        }
    }
    for c in node.child_nodes() {
        deprecated(db, l, facts, c, out);
    }
}

type Name = (Rc<str>, Rc<str>);

/// The name and the text of the deprecated item that a type names.
fn item_text(db: &Db, l: &Lower, node: Node) -> Option<Name> {
    match l.named(node)? {
        Found::Item(item, _) => of_item(db, &item),
        _ => None,
    }
}

fn of_item(db: &Db, item: &ItemRef) -> Option<Name> {
    let text = with_item_node(db, item, deprecation)??;
    Some((item.name.clone(), text))
}

/// What an expression or a pattern uses, if it is deprecated.
fn used<'t>(db: &Db, facts: &Facts, node: Node<'t>) -> Option<(Node<'t>, Name)> {
    let def = facts.def(node);
    let found = match def? {
        Def::Fn(f) | Def::Const(f) => match &f.func {
            FnRef::Item(i) | FnRef::Const(i) => of_item(db, i),
            func => signature(db, func).and_then(|s| Some((s.name, s.deprecated?))),
        },
        Def::Variant(n) => {
            let item = adt(db, facts.ty(node)?)?;
            member(db, &item, *n, K::VARIANT_LIST).or_else(|| of_item(db, &item))
        }
        Def::Struct => of_item(db, &adt(db, facts.ty(node)?)?),
        Def::Type(t) => of_item(db, &adt(db, *t)?),
        Def::Field(n) => {
            let base = node.child_nodes().next()?;
            member(db, &adt(db, facts.ty(base)?)?, *n, K::FIELD_LIST)
        }
        _ => None,
    };
    Some((node, found?))
}

/// The type that `ty` is, or that a function gives which makes one.
fn adt(db: &Db, ty: Ty) -> Option<ItemRef> {
    match pool(db).kind(ty) {
        TyKind::Adt(item, _) => Some(item),
        TyKind::Fn(_, ret, _) => adt(db, ret),
        _ => None,
    }
}

/// The case or the field number `n` of a type, if it is deprecated.
fn member(db: &Db, item: &ItemRef, n: u32, list: K) -> Option<Name> {
    with_item_node(db, item, |file, node| {
        let list = node.child_nodes().find(|c| c.kind() == list)?;
        let one = |c: &Node| matches!(c.kind(), K::VARIANT | K::FIELD);
        let m = list.child_nodes().filter(one).nth(n as usize)?;
        let text = deprecation(file, m)?;
        let name = m.children().find_map(|c| match c {
            Element::Token(t) if t.kind() == K::IDENT => Some(t.text()),
            _ => None,
        });
        Some((name?.into(), text))
    })?
}
