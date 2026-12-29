//! Attributes: who reads each one, and where it may be written
//! (`https://github.com/tsootr/reference/blob/main/attributes.md`, attributes; `E1301`).

use crate::signature;
use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::{Db, Query};
use resolve::Vis;
use resolve::{Binding, FileScopeQuery, ModuleItems, ModuleRef, Modules, ParseFile, Pkg};
use std::rc::Rc;
use syntax::{Element, Node, SyntaxKind as K};

/// What a declaration is, for the attributes that apply to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Struct,
    Enum,
    Trait,
    Fn,
    Test,
    Item,
    Variant,
    Field,
    Param,
}

impl Target {
    fn with_article(self) -> String {
        let name = self.name();
        let an = name.starts_with(['a', 'e', 'i']);
        format!("{} {name}", if an { "an" } else { "a" })
    }

    fn of(kind: K) -> Option<Target> {
        Some(match kind {
            K::STRUCT_DECL => Target::Struct,
            K::ENUM_DECL => Target::Enum,
            K::TRAIT_DECL => Target::Trait,
            K::FN_DECL => Target::Fn,
            K::TEST_DECL => Target::Test,
            K::IMPL_DECL | K::CONST_DECL | K::TYPE_ALIAS | K::CONTRACT_DECL | K::DERIVE_DECL => {
                Target::Item
            }
            K::VARIANT => Target::Variant,
            K::FIELD | K::VARIANT_FIELD => Target::Field,
            K::PARAM => Target::Param,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Target::Struct => "struct",
            Target::Enum => "enum",
            Target::Trait => "trait",
            Target::Fn => "function",
            Target::Test => "test",
            Target::Item => "item",
            Target::Variant => "variant",
            Target::Field => "field",
            Target::Param => "parameter",
        }
    }
}

/// The attributes the compiler reads, and where each applies.
fn compiler_attr(name: &str) -> Option<&'static [Target]> {
    use Target::*;
    const TYPE: &[Target] = &[Struct, Enum];
    const FN: &[Target] = &[Fn];
    const ANY: &[Target] = &[Struct, Enum, Trait, Fn, Item, Variant, Field];
    const TEST: &[Target] = &[Test];
    Some(match name {
        "derive" => &[Struct, Enum, Trait],
        "repr" | "secret" => TYPE,
        "open" => &[Struct],
        "inline" | "cold" | "tailrec" | "must_use" | "no_alloc" | "kernel" | "tile_kernel"
        | "tune" | "multiversion" | "extern" | "blocking" | "supplies" | "interrupt" => FN,
        "deprecated" | "internal" => ANY,
        "skip" | "only" | "slow" | "integration" | "timeout" | "deterministic" | "flaky"
        | "cases" => TEST,
        "system" | "extern_callback" | "builtin" => &[Struct, Enum, Trait, Fn, Item],
        _ => return None,
    })
}

/// What is wrong with the value of an attribute that the compiler reads:
/// `None` when it is right. Those of tests are in [`crate::tests`], and those
/// of C functions in [`crate::interop`].
fn wrong_value(name: &str, a: Node) -> Option<String> {
    let (label, value) = crate::tests::attr_value(a);
    let text = value.map_or("", |v| v.text().trim());
    let word = |words: &[&str]| label.is_none() && words.contains(&text);
    let forms = match name {
        "cold" | "tailrec" | "must_use" | "no_alloc" | "internal" | "open" | "blocking"
        | "interrupt" | "secret" | "kernel" | "tile_kernel" | "system" | "builtin"
            if value.is_none() =>
        {
            return None;
        }
        "cold" | "tailrec" | "must_use" | "no_alloc" | "internal" | "open" | "blocking"
        | "interrupt" | "secret" | "kernel" | "tile_kernel" | "system" | "builtin" => {
            format!("`@{name}`")
        }
        "inline" if value.is_none() || word(&["never"]) => return None,
        "inline" => "`@inline` or `@inline(never)`".into(),
        "repr" if label.is_none() && crate::layout::is_known(&crate::layout::words(a)) => {
            return None;
        }
        "repr" => "`@repr(Int)`, `@repr(C)`, `@repr(packed)` or `@repr(C, overlay)`".into(),
        "supplies" if word(&["pages", "panic"]) => return None,
        "supplies" => "`@supplies(pages)` or `@supplies(panic)`".into(),
        "deprecated" => {
            let plain = value.is_some_and(|v| v.child_nodes().next().is_none());
            let quoted = text.starts_with('"') && text.len() > 2;
            if label.is_none() && plain && quoted {
                return None;
            }
            "`@deprecated(\"what to use instead\")`".into()
        }
        _ => return None,
    };
    Some(format!("`@{name}` is written {forms}"))
}

fn is_int(a: Node) -> bool {
    crate::tests::attr_value(a)
        .1
        .is_some_and(|v| v.text().trim() == "Int")
}

/// Attributes that the reference describes and the compiler can't do yet.
const NOT_BUILT: &[&str] = &[
    "extern_callback",
    "kernel",
    "multiversion",
    "secret",
    "tile_kernel",
    "tune",
];

/// The names of [`compiler_attr`], for suggestions.
const COMPILER_ATTRS: &[&str] = &[
    "blocking",
    "builtin",
    "cases",
    "cold",
    "deprecated",
    "derive",
    "deterministic",
    "extern",
    "extern_callback",
    "flaky",
    "inline",
    "integration",
    "internal",
    "interrupt",
    "kernel",
    "multiversion",
    "must_use",
    "no_alloc",
    "only",
    "open",
    "repr",
    "secret",
    "skip",
    "slow",
    "supplies",
    "system",
    "tailrec",
    "tile_kernel",
    "timeout",
    "tune",
];

/// The derives of the standard library, and the module of each.
const STD_HOMES: &[(&str, &str)] = &[
    ("Arbitrary", "testing"),
    ("Cli", "cli"),
    ("Data", "data"),
    ("Problem", "http"),
];

/// The standard derives, for "read by derive …" hints.
const STD_DERIVES: &[&str] = &[
    "Data", "Xml", "Wire", "Row", "Validate", "Cli", "Config", "Error", "Problem",
];

/// The attributes of the derives of the standard library
/// (`https://github.com/tsootr/book/blob/main/15-metaprogramming.md`, attributes read by derives), until
/// they are written in Tsootr: each with whether it is required.
fn std_derive_attrs(name: &str) -> Option<&'static [(&'static str, bool)]> {
    Some(match name {
        "Eq" | "Ord" | "Hash" | "Show" | "Debug" | "Copy" | "Plain" | "Default" => &[],
        "Xml" => &[("xml", false)],
        "Wire" => &[("wire", false)],
        "Row" => &[("sql", false)],
        "Validate" => &[("validate", false)],
        "Config" => &[("config", false)],
        "Error" => &[("msg", true), ("code", false), ("source", false)],
        _ => return None,
    })
}

/// One attribute as written: its name and where.
pub(crate) struct Attr<'t> {
    pub name: String,
    pub span: Span,
    pub node: Node<'t>,
}

/// The attributes written on a declaration: `@name(…)` and the entries of
/// `@{ … }` blocks.
pub(crate) fn attrs_of(file: FileId, node: Node<'_>) -> Vec<Attr<'_>> {
    let named = attr_nodes(node).filter_map(|a| Some((a, attr_name(file, a)?)));
    let named = named.map(|(node, (name, span))| Attr { name, span, node });
    named.collect()
}

/// The nodes of the attributes on a declaration.
pub(crate) fn attr_nodes(node: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    let written = |c: &Node| matches!(c.kind(), K::ATTRIBUTE | K::ATTRIBUTE_BLOCK);
    node.child_nodes().filter(written).flat_map(|c| {
        let alone = (c.kind() == K::ATTRIBUTE).then_some(c);
        let block = (c.kind() == K::ATTRIBUTE_BLOCK).then(|| c.child_nodes());
        let block = block.into_iter().flatten();
        alone
            .into_iter()
            .chain(block.filter(|n| n.kind() == K::ATTRIBUTE))
    })
}

/// The name of an attribute, and where it is.
pub(crate) fn attr_name(file: FileId, a: Node) -> Option<(String, Span)> {
    a.children().find_map(|c| match c {
        Element::Token(t)
            if t.text()
                .starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') =>
        {
            let (lo, hi) = t.range();
            Some((t.text().to_string(), Span::new(file, lo, hi)))
        }
        _ => None,
    })
}

/// The names of the attributes on the declaration of `item`, in order.
pub fn names(db: &Db, item: &crate::ItemRef) -> Vec<String> {
    let names = crate::lower::with_item_node(db, item, |file, node| {
        let all = attrs_of(file, node).into_iter();
        all.map(|a| a.name).collect()
    });
    names.unwrap_or_default()
}

/// An attribute that a derive of a type reads.
struct Read {
    name: String,
    required: bool,
    /// Whether it can be on a field: those of an error are on the struct or
    /// the variant.
    on_fields: bool,
    /// Whether it can be on a whole enum: those of an error are on each variant.
    on_enum: bool,
}

impl Read {
    /// Whether it can be on a `target`.
    fn is_for(&self, target: Target) -> bool {
        match target {
            Target::Field => self.on_fields,
            Target::Enum => self.on_enum,
            _ => true,
        }
    }
}

/// What the derives of a type allow: the attributes they read; `None` when a derive isn't known, so that
/// nothing can be said.
fn derive_attrs(db: &Db, file: FileId, node: Node) -> Option<Vec<Read>> {
    let mut out = Vec::new();
    let names: Vec<String> = crate::traits::derive_names(file, node)
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    for name_of_derive in names {
        let name = &*name_of_derive;
        let declared = find_derive(db, file, name).map(|(home, decl)| {
            let parsed = db.get::<ParseFile>(&home);
            let std = db.get::<FileScopeQuery>(&home).owner.map(|o| o.pkg) == Some(Pkg::Std);
            (declared_attrs(parsed.parse.node(decl)), std)
        });
        let (attrs, std): (Vec<(String, bool)>, bool) = declared.or_else(|| {
            let known = std_derive_attrs(name)?;
            Some((
                known.iter().map(|(n, r)| (n.to_string(), *r)).collect(),
                true,
            ))
        })?;
        let on_fields = !(std && matches!(name, "Error" | "Problem"));
        out.extend(attrs.into_iter().map(|(name, required)| Read {
            name,
            required,
            on_fields,
            on_enum: !(std && name_of_derive == "Error"),
        }));
    }
    Some(out)
}

/// The declaration of the derive that `name` means in `file`: its file and
/// its node.
pub(crate) fn find_derive(db: &Db, file: FileId, name: &str) -> Option<(FileId, u32)> {
    let scope = db.get::<FileScopeQuery>(&file);
    let (pkg, module, name) = match scope.lookup(name) {
        // Those of the library are known everywhere, like the derives of the
        // compiler.
        None => {
            let (_, home) = STD_HOMES.iter().find(|(n, _)| *n == name)?;
            let module = db.get::<Modules>(&Pkg::Std).find(home)?;
            (Pkg::Std, module, Rc::from(name))
        }
        Some(b) => match b {
            Binding::Item { module, name } => (scope.owner?.pkg, module, name),
            Binding::Imported {
                module: ModuleRef::Module { pkg, module },
                name,
            } => (pkg, module, name),
            _ => return None,
        },
    };
    let items = db.get::<ModuleItems>(&(pkg, module));
    let home = items.find_derive(&name)?.file;
    let parsed = db.get::<ParseFile>(&home);
    let decl = parsed.parse.root().child_nodes().find(|n| {
        n.kind() == K::DERIVE_DECL
            && crate::builtins::item_name(*n).is_some_and(|t| *t.text() == *name)
    })?;
    Some((home, decl.id()))
}

/// The `attrs { … }` clause of the derive `decl`.
fn declared_attrs(decl: Node) -> Vec<(String, bool)> {
    decl.child_nodes()
        .filter(|n| n.kind() == K::DERIVE_ATTRS)
        .flat_map(|a| a.child_nodes())
        .filter(|f| f.kind() == K::FIELD)
        .filter_map(|f| {
            let name = f.children().find_map(|c| match c {
                Element::Token(t) if t.kind() == K::IDENT => Some(t.text().to_string()),
                _ => None,
            })?;
            let has_default = f
                .children()
                .any(|c| matches!(c, Element::Token(t) if t.kind() == K::EQ));
            Some((name, !has_default))
        })
        .collect()
}

/// Query: the errors of the attributes of a package (`E1301`).
#[derive(Debug)]
pub struct AttrChecks;
impl Query for AttrChecks {
    type Key = Pkg;
    type Value = Rc<Vec<Diagnostic>>;
    const NAME: &'static str = "attr_checks";

    fn execute(db: &Db, pkg: &Pkg) -> Self::Value {
        let mut out = Vec::new();
        let tree = db.get::<Modules>(pkg);
        for module in &tree.modules {
            for &file in module.files.iter().chain(&module.test_files) {
                let parsed = db.get::<ParseFile>(&file);
                for node in parsed.parse.root().child_nodes() {
                    check_decl(db, file, node, None, &mut out);
                    // Functions that are declared in a body.
                    let statements = node.all_nodes().filter(|n| n.kind() == K::ITEM_STMT);
                    for f in statements.flat_map(|n| n.child_nodes()) {
                        check_decl(db, file, f, None, &mut out);
                    }
                }
            }
        }
        Rc::new(out)
    }
}

/// Checks the attributes of a declaration and of its members. `allowed`
/// holds what the derives of the enclosing type read, when known.
fn check_decl(
    db: &Db,
    file: FileId,
    node: Node,
    allowed: Option<&Option<Vec<Read>>>,
    out: &mut Vec<Diagnostic>,
) {
    let Some(target) = Target::of(node.kind()) else {
        // Test groups, item lists and parameter lists hold declarations.
        if matches!(
            node.kind(),
            K::TEST_GROUP
                | K::ITEM_LIST
                | K::PARAM_LIST
                | K::FIELD_LIST
                | K::VARIANT_LIST
                | K::VARIANT_FIELDS
        ) {
            for c in node.child_nodes() {
                check_decl(db, file, c, allowed, out);
            }
        }
        return;
    };
    // A type's derives decide what its variants and fields may carry.
    let own;
    let allowed = match target {
        Target::Struct | Target::Enum => {
            own = derive_attrs(db, file, node);
            Some(&own)
        }
        Target::Variant | Target::Field => allowed,
        _ => None,
    };
    let attrs = attrs_of(file, node);
    let what = crate::builtins::item_name(node)
        .map(|t| format!("{} `{}`", target.name(), t.text()))
        .unwrap_or_else(|| target.name().to_string());
    let derives = crate::traits::derive_names(file, node);
    for (i, (name, span)) in derives.iter().enumerate() {
        if derives[..i].iter().any(|(other, _)| other == name) {
            let msg = format!("the derive `{name}` is listed twice on {what}");
            out.push(Diagnostic::error(codes::E1301, *span, msg));
        }
    }
    for (i, a) in attrs.iter().enumerate() {
        if attrs[..i].iter().any(|b| b.name == a.name) {
            out.push(Diagnostic::error(
                codes::E1301,
                a.span,
                format!("`@{}` is written twice on {what}", a.name),
            ));
            continue;
        }
        // A derive may read a name the compiler reads elsewhere, as `skip` on
        // a field.
        let reads = |r: &Read| r.name == a.name && r.is_for(target);
        let derive_reads = matches!(allowed, Some(Some(list)) if list.iter().any(reads));
        if let Some(targets) = compiler_attr(&a.name).filter(|_| !derive_reads) {
            if !targets.contains(&target) {
                out.push(Diagnostic::error(
                    codes::E1301,
                    a.span,
                    format!("`@{}` doesn't apply to {}", a.name, target.with_article()),
                ));
            } else if let Some(msg) = wrong_value(&a.name, a.node) {
                out.push(Diagnostic::error(codes::E1301, a.span, msg));
            } else if a.name == "repr" && (target == Target::Enum) != is_int(a.node) {
                let kind = target.with_article();
                let own = match target {
                    Target::Enum => "`@repr(Int)`",
                    _ => "`@repr(C)` and `@repr(packed)`",
                };
                let msg = format!("this `@repr` doesn't apply to {kind}");
                let help = format!("{kind} can have {own}");
                out.push(Diagnostic::error(codes::E1301, a.span, msg).help(help));
            } else if NOT_BUILT.contains(&&*a.name) {
                let msg = format!("`@{}` isn't built yet", a.name);
                out.push(Diagnostic::error(codes::E0003, a.span, msg));
            } else if a.name == crate::no_alloc::NAME {
                out.extend(crate::no_alloc::check(file, node, a.span));
            } else if a.name == "internal" && signature::written_vis(node) != Vis::Pub {
                let msg = "`@internal` is for `pub` items: others aren't documented anyway";
                out.push(Diagnostic::error(codes::E1301, a.span, msg));
            }
            continue;
        }
        match allowed {
            // A derive that isn't known may read anything.
            Some(None) => {}
            _ if derive_reads => {}
            _ => {
                let mut valid: Vec<&str> = match allowed {
                    Some(Some(list)) => {
                        let here = |r: &&Read| r.is_for(target);
                        list.iter().filter(here).map(|r| r.name.as_str()).collect()
                    }
                    _ => Vec::new(),
                };
                valid.sort();
                let reader = STD_DERIVES.iter().find(|d| {
                    std_derive_attrs(d).is_some_and(|l| l.iter().any(|(n, _)| *n == a.name))
                });
                let mut d = Diagnostic::error(
                    codes::E1301,
                    a.span,
                    format!("unknown attribute `{}` on {what}", a.name),
                );
                let candidates = valid.iter().copied().chain(
                    COMPILER_ATTRS
                        .iter()
                        .copied()
                        .filter(|n| compiler_attr(n).is_some_and(|t| t.contains(&target))),
                );
                let elsewhere =
                    matches!(allowed, Some(Some(list)) if list.iter().any(|r| r.name == a.name));
                if elsewhere {
                    d = d.help(format!(
                        "write it above the struct or the variant: `@{{ {}: … }}`",
                        a.name
                    ));
                } else if let Some(s) = resolve::manifest::closest(&a.name, candidates) {
                    d = d.help(format!("did you mean `{s}`?"));
                } else if let Some(r) = reader.filter(|_| matches!(allowed, Some(Some(_)))) {
                    d = d.help(format!(
                        "`{}` is read by the derive `{r}`: add it to `@derive(…)`",
                        a.name
                    ));
                } else if !valid.is_empty() {
                    d = d.help(format!(
                        "the derives of this type read: {}",
                        valid.join(", ")
                    ));
                }
                out.push(d);
            }
        }
    }
    if target == Target::Enum {
        crate::repr::check(file, node, out);
    }
    // Required attributes: on each variant of an enum, or on a struct.
    if let Some(Some(list)) = allowed {
        let required: Vec<&str> = list
            .iter()
            .filter(|r| r.required)
            .map(|r| r.name.as_str())
            .collect();
        let carriers: Vec<Node> = match target {
            Target::Struct => vec![node],
            Target::Enum => node
                .child_nodes()
                .filter(|n| n.kind() == K::VARIANT_LIST)
                .flat_map(|l| l.child_nodes())
                .filter(|v| v.kind() == K::VARIANT)
                .collect(),
            _ => Vec::new(),
        };
        for c in carriers {
            let have = attrs_of(file, c);
            for r in &required {
                if !have.iter().any(|a| a.name == *r) {
                    let name = crate::builtins::item_name(c);
                    let (lo, hi) = name.map_or(c.range(), |t| t.range());
                    let who = name.map_or(String::new(), |t| format!(" on `{}`", t.text()));
                    out.push(Diagnostic::error(
                        codes::E1301,
                        Span::new(file, lo, hi),
                        format!("missing attribute `{r}`{who}"),
                    ));
                }
            }
        }
    }
    for c in node.child_nodes() {
        check_decl(db, file, c, allowed, out);
    }
}
