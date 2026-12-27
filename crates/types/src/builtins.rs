//! The names the compiler knows in the standard library, marked `@builtin`
//! there (`https://github.com/tsootr/reference/blob/main/builtin-types.md`, types the compiler implements),
//! and the checks of that attribute (`E1901`).

use crate::ty::Scalar;
use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::{Db, Query};
use resolve::{FileOwners, Modules, PackageManifest, ParseFile, Pkg, WorkspaceInput};
use std::rc::Rc;
use syntax::{Element, Node, SyntaxKind};

/// The types the compiler knows besides the scalars: `Never`, and the types
/// that literals and operators produce, `Type` and `Code`. The errors of `Parse` are here until
/// `@derive(Error)` exists (phase 3), so that their methods can be
/// `@builtin`.
pub const TYPES: &[&str] = &[
    "Arc",
    "Box",
    "Bytes",
    "Cell",
    "Code",
    "List",
    "Map",
    "Never",
    "Option",
    "Ordering",
    "OwnItems",
    "ParseBoolError",
    "ParseFloatError",
    "ParseIntError",
    "Range",
    "Rc",
    "Result",
    "Spawner",
    "Str",
    "Task",
    "Type",
    "Weak",
];

/// Types written in Tsootr that have `@builtin` methods: what reflection
/// gives, what is behind both ends of a channel, and `std/sync`.
const MIXED: &[&str] = &[
    "Atomic",
    "Field",
    "Queue",
    "SystemEnv",
    "SystemFile",
    "SystemFs",
    "SystemProcess",
    "SystemSocket",
    "SystemStdio",
    "Variant",
];

/// The traits that operators, `for`, `try` and interpolation call, and
/// `Std`, which a `with` clause expands to every standard capability.
pub const TRAITS: &[&str] = &[
    "Add", "Contains", "Copy", "Debug", "Default", "Div", "Drop", "Eq", "Error", "From", "Hash",
    "Index", "Iterable", "Iterator", "Mul", "Neg", "Ord", "Parse", "Plain", "Rem", "Send", "Show",
    "Std", "Sub", "TryFrom",
];

/// The standard capabilities that `Std` stands for
/// (`https://github.com/tsootr/reference/blob/main/capabilities.md`, declaring a capability).
pub const STD_CAPABILITIES: &[&str] = &[
    "Clock", "Net", "Fs", "Env", "Rand", "Log", "Stdio", "Process", "Metrics", "Gpu",
];

/// The lowercase module aliases of the prelude, and the capability that
/// their functions require.
pub const CAPABILITY_ALIASES: &[(&str, &str)] = &[
    ("env", "Env"),
    ("fs", "Fs"),
    ("log", "Log"),
    ("net", "Net"),
    ("rand", "Rand"),
];

/// The functions of `std/sys`, which only compiled programs have.
pub const SYSTEM: &[&str] = &[
    "align_of",
    "atomic_add",
    "atomic_compare_swap",
    "atomic_load",
    "atomic_store",
    "atomic_swap",
    "bits_of",
    "call_table",
    "stack_limit",
    "step_of",
    "catching",
    "copy_bytes",
    "destroys",
    "forget",
    "land_at",
    "local_of",
    "on_signal",
    "read_at",
    "scalar_less",
    "scalar_next",
    "set_bits",
    "size_of",
    "square_root",
    "c_names",
    "c_table",
    "c_thread",
    "call_c",
    "call_at",
    "call_here",
    "has_c",
    "run_c",
    "start_thread",
    "static_of",
    "switch_stack",
    "syscall",
    "this_frame",
    "write_at",
];

/// The other functions the compiler implements.
pub const FUNCTIONS: &[&str] = &[
    "__field_default",
    "array_items",
    "array_of",
    "bytes_array",
    "bytes_of",
    "case_ended",
    "check_cancel",
    "check_fails",
    "check_snapshot",
    "clock_advance",
    "clock_new",
    "clock_steady",
    "clock_unix",
    "duration_over",
    "duration_ratio",
    "duration_times",
    "number_as",
    "number_fits",
    "format_text",
    "ident",
    "input_is",
    "input_shows",
    "isolate",
    "lines_of",
    "list_array",
    "note_text",
    "open_queue",
    "panic",
    "property_cases",
    "property_gives_up",
    "property_reports",
    "property_seed",
    "quote_text",
    "quote_two",
    "quote_value",
    "row_fails",
    "row_panics",
    "row_passes",
    "row_starts",
    "select_wait",
    "sleep_on",
    "wrong_text",
];

/// Whether `name` is a type the compiler knows.
pub fn is_type(name: &str) -> bool {
    Scalar::from_name(name).is_some() || TYPES.contains(&name)
}

/// Every name the compiler expects the standard library to declare.
pub fn all_names() -> impl Iterator<Item = &'static str> {
    Scalar::ALL
        .into_iter()
        .map(Scalar::name)
        .chain(TYPES.iter().copied())
        .chain(TRAITS.iter().copied())
        .chain(FUNCTIONS.iter().copied())
        .chain(SYSTEM.iter().copied())
}

/// The `@builtin` attribute of an item node, if it has one.
pub fn builtin_attr(node: Node) -> Option<Node> {
    attr_named(node, "builtin")
}

/// The attribute `@name` of a declaration, also in a block `@{ … }`.
pub(crate) fn attr_named<'t>(node: Node<'t>, name: &str) -> Option<Node<'t>> {
    crate::attrs::attr_nodes(node).find(|a| {
        // Its first word is its name.
        let mut words = a.tokens().filter(|t| t.kind() != SyntaxKind::AT);
        words.find(|t| !t.kind().is_trivia()).map(|t| t.text()) == Some(name)
    })
}

/// Whether a function node has a body.
pub fn has_body(node: Node) -> bool {
    node.child_nodes()
        .any(|c| matches!(c.kind(), SyntaxKind::BLOCK | SyntaxKind::FN_BODY))
}

/// The name of an item node: the first identifier among its own tokens,
/// or the keyword after `fn`.
pub fn item_name(node: Node) -> Option<syntax::Token> {
    let mut after_fn = false;
    for c in node.children() {
        if let Element::Token(t) = c {
            match t.kind() {
                SyntaxKind::FN_KW => after_fn = true,
                SyntaxKind::IDENT => return Some(t),
                k if after_fn && k.is_keyword() => return Some(t),
                k if !k.is_trivia() => after_fn = false,
                _ => {}
            }
        }
    }
    None
}

/// The name of the type an `impl` block is for: the last path segment of
/// its type, after `for` when there is one.
fn impl_self_name(node: Node) -> Option<String> {
    let types: Vec<Node> = node
        .child_nodes()
        .filter(|n| n.kind() == SyntaxKind::PATH_TYPE)
        .collect();
    let ty = types.last()?;
    let path = ty.child_nodes().find(|n| n.kind() == SyntaxKind::PATH)?;
    path.tokens()
        .rfind(|t| t.kind() == SyntaxKind::IDENT)
        .map(|t| t.text().to_string())
}

/// The modules that only the standard library can import.
const SYSTEM_MODULES: &[&str] = &["sys", "runtime"];

/// The types of `std/sys`, which no public signature may name.
const SYSTEM_TYPES: &[&str] = &["Ptr", "PtrMut"];

/// Keeps the system layer inside the standard library and the packages that
/// may contain system code
/// (`https://github.com/tsootr/reference/blob/main/system-layer.md`, where system code is allowed).
fn system_layer(db: &Db, file: FileId, root: Node, out: &mut Vec<Diagnostic>) {
    let owner = db.get::<FileOwners>(&()).get(file);
    let span = |(lo, hi): (u32, u32)| Span::new(file, lo, hi);
    let in_std = owner.as_ref().is_some_and(|o| o.pkg == Pkg::Std);
    let Some(owner) = owner.filter(|_| in_std) else {
        let pkg = match owner.map(|o| o.pkg) {
            Some(Pkg::Local(n)) => Some(n),
            _ => None,
        };
        let allowed = pkg.is_some_and(|n| db.get::<PackageManifest>(&n).manifest.system_code);
        // A file outside a package is a package with the path of the file.
        let ws = db.input::<WorkspaceInput>(&());
        let alone = pkg.is_none_or(|n| ws.packages[n as usize].as_str().ends_with(".tsr"));
        let refused = |at: Span| {
            if allowed {
                let msg = "system code in packages isn't built yet";
                return Diagnostic::error(codes::E0003, at, msg);
            }
            let msg = "only a package with `[system] code = true` can contain system code";
            let help = match alone {
                true => "a single file has no `tsootr.toml`: put it in a package",
                false => "add it to `tsootr.toml`, or use a package that hides the system code",
            };
            Diagnostic::error(codes::E1901, at, msg).help(help)
        };
        for item in root.child_nodes() {
            if item.kind() == SyntaxKind::IMPORT
                && let Some(path) = item
                    .child_nodes()
                    .find(|n| n.kind() == SyntaxKind::IMPORT_PATH)
                && let text = path.text().trim().to_string()
                && SYSTEM_MODULES
                    .iter()
                    .any(|m| text.strip_prefix("std/") == Some(m))
            {
                let at = span(path.range());
                out.push(match &*text {
                    "std/sys" => refused(at),
                    _ => {
                        let msg = format!("only the standard library can import `{text}`");
                        Diagnostic::error(codes::E1901, at, msg)
                    }
                });
            }
            let inside = item.child_nodes().flat_map(Node::child_nodes);
            for n in [item].into_iter().chain(inside) {
                if let Some(a) = attr_named(n, "system") {
                    out.push(refused(span(a.range())));
                }
            }
        }
        return;
    };
    let modules = db.get::<Modules>(&Pkg::Std);
    let path = &modules.modules[owner.module as usize].path;
    if SYSTEM_MODULES.contains(&&**path) {
        return;
    }
    for item in root.child_nodes() {
        let lists = item
            .child_nodes()
            .filter(|n| n.kind() == SyntaxKind::ITEM_LIST);
        let methods = lists.flat_map(Node::child_nodes);
        for f in [item].into_iter().chain(methods) {
            if f.kind() != SyntaxKind::FN_DECL {
                continue;
            }
            // The names of these functions are used nowhere else.
            let marked = attr_named(f, "system").or(attr_named(item, "system"));
            if marked.is_none()
                && let Some(t) = f
                    .tokens()
                    .find(|t| t.kind() == SyntaxKind::IDENT && SYSTEM.contains(&t.text()))
            {
                let msg = format!("`{}` can only be used in `@system` code", t.text());
                out.push(Diagnostic::error(codes::E1901, span(t.range()), msg));
            }
            let public = f
                .child_nodes()
                .any(|n| n.kind() == SyntaxKind::VISIBILITY && n.text().trim() == "pub");
            let bodies = |n: &Node| !matches!(n.kind(), SyntaxKind::BLOCK | SyntaxKind::FN_BODY);
            let mut signature = f.child_nodes().filter(bodies);
            let named = signature.find_map(|n| {
                n.tokens()
                    .find(|t| t.kind() == SyntaxKind::IDENT && SYSTEM_TYPES.contains(&t.text()))
            });
            if public && let Some(t) = named {
                let msg = format!("a public function can't have a `{}`", t.text());
                out.push(Diagnostic::error(codes::E1902, span(t.range()), msg));
            }
        }
    }
}

/// Query: the `E1901` errors of `@builtin` in a file.
#[derive(Debug)]
pub struct BuiltinChecks;
impl Query for BuiltinChecks {
    type Key = FileId;
    type Value = Rc<Vec<Diagnostic>>;
    const NAME: &'static str = "builtin_checks";

    fn execute(db: &Db, file: &FileId) -> Self::Value {
        let parsed = db.get::<ParseFile>(file);
        let in_std = db
            .get::<FileOwners>(&())
            .get(*file)
            .is_some_and(|o| o.pkg == Pkg::Std);
        let span = |(lo, hi): (u32, u32)| Span::new(*file, lo, hi);
        let mut out = Vec::new();
        system_layer(db, *file, parsed.parse.root(), &mut out);
        let check_fn = |node: Node, attr: Node, out: &mut Vec<Diagnostic>| {
            // Compiled programs run the body, and the interpreter its own code.
            if has_body(node) && attr_named(node, "system").is_none() {
                out.push(Diagnostic::error(
                    codes::E1901,
                    span(attr.range()),
                    "a `@builtin` function has a body only if it is `@system`",
                ));
            }
        };
        for item in parsed.parse.root().child_nodes() {
            let attr = builtin_attr(item);
            if let Some(attr) = attr {
                if !in_std {
                    out.push(Diagnostic::error(
                        codes::E1901,
                        span(attr.range()),
                        "`@builtin` is only allowed in the standard library",
                    ));
                    continue;
                }
                let name = item_name(item)
                    .map(|t| t.text().to_string())
                    .unwrap_or_default();
                let known = match item.kind() {
                    SyntaxKind::STRUCT_DECL | SyntaxKind::ENUM_DECL => is_type(&name),
                    SyntaxKind::TRAIT_DECL => TRAITS.contains(&name.as_str()),
                    SyntaxKind::FN_DECL => FUNCTIONS.contains(&&*name) || SYSTEM.contains(&&*name),
                    _ => {
                        out.push(Diagnostic::error(
                            codes::E1901,
                            span(attr.range()),
                            "`@builtin` applies to a struct, an enum, a trait or a function",
                        ));
                        continue;
                    }
                };
                if !known {
                    out.push(Diagnostic::error(
                        codes::E1901,
                        span(attr.range()),
                        format!("`{name}` isn't a name the compiler knows"),
                    ));
                }
                if item.kind() == SyntaxKind::FN_DECL {
                    check_fn(item, attr, &mut out);
                }
            }
            // Methods: inside an `impl` of a built-in type, or a built-in trait.
            let container_ok = match item.kind() {
                SyntaxKind::IMPL_DECL => {
                    impl_self_name(item).is_some_and(|n| is_type(&n) || MIXED.contains(&&*n))
                }
                SyntaxKind::TRAIT_DECL => attr.is_some(),
                _ => continue,
            };
            let Some(list) = item
                .child_nodes()
                .find(|n| n.kind() == SyntaxKind::ITEM_LIST)
            else {
                continue;
            };
            for method in list
                .child_nodes()
                .filter(|n| n.kind() == SyntaxKind::FN_DECL)
            {
                let Some(attr) = builtin_attr(method) else {
                    continue;
                };
                if !in_std {
                    out.push(Diagnostic::error(
                        codes::E1901,
                        span(attr.range()),
                        "`@builtin` is only allowed in the standard library",
                    ));
                } else if !container_ok {
                    out.push(Diagnostic::error(
                        codes::E1901,
                        span(attr.range()),
                        "`@builtin` methods belong to the types and traits the compiler knows",
                    ));
                } else {
                    check_fn(method, attr, &mut out);
                }
            }
        }
        Rc::new(out)
    }
}
