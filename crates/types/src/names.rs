//! The style of the names that a program declares
//! (`https://github.com/tsootr/reference/blob/main/names-and-bindings.md`, identifiers; `E0126`).

use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::Db;
use resolve::{DocBlock, Modules, ParseFile, Pkg};
use syntax::{Element, Node, SyntaxKind as K};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Style {
    /// `HttpClient`
    Camel,
    /// `max_retries`
    Snake,
    /// `MAX_BODY_SIZE`
    Screaming,
}

impl Style {
    fn describe(self) -> &'static str {
        match self {
            Style::Camel => "`UpperCamel`",
            Style::Snake => "`snake_case`",
            Style::Screaming => "`SCREAMING_SNAKE`",
        }
    }

    /// Whether `name`, without the `_` at its start, has this style.
    pub(crate) fn fits(self, name: &str) -> bool {
        let name = name.trim_start_matches('_');
        match self {
            Style::Camel => !name.starts_with(|c: char| c.is_lowercase()) && !name.contains('_'),
            Style::Snake => !name.contains(char::is_uppercase),
            Style::Screaming => !name.contains(char::is_lowercase),
        }
    }

    /// `name` in this style.
    fn of(self, name: &str) -> String {
        let bare = name.trim_start_matches('_');
        let mut words: Vec<String> = Vec::new();
        let mut before = '_';
        for c in bare.chars() {
            let starts = before == '_' || (c.is_uppercase() && !before.is_uppercase());
            if starts && c != '_' {
                words.push(String::new());
            }
            if let Some(w) = words.last_mut().filter(|_| c != '_') {
                w.push(c.to_ascii_lowercase());
            }
            before = c;
        }
        let start = &name[..name.len() - bare.len()];
        let words = match self {
            Style::Snake => words.join("_"),
            Style::Screaming => words.join("_").to_uppercase(),
            Style::Camel => words
                .iter()
                .map(|w| w[..1].to_uppercase() + &w[1..])
                .collect(),
        };
        format!("{start}{words}")
    }
}

/// The error of the name of `what` (`a type`) in the wrong style.
pub(crate) fn check(name: &str, at: Span, what: &str, style: Style) -> Option<Diagnostic> {
    if style.fits(name) {
        return None;
    }
    let msg = format!(
        "`{name}` isn't in the style of {what}, which is {}",
        style.describe()
    );
    let better = style.of(name);
    Some(Diagnostic::error(codes::E0126, at, msg).help(format!("call it `{better}`")))
}

/// The names of the modules of a package, and of what their files declare.
/// The checker looks at the names of variables.
pub(crate) fn package(db: &Db, pkg: Pkg) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for m in &db.get::<Modules>(&pkg).modules {
        let all = m.files.iter().chain(&m.test_files);
        if let Some(first) = all.clone().next() {
            let last = m.path.rsplit('/').next().unwrap_or_default();
            out.extend(check(
                last,
                Span::new(*first, 0, 0),
                "a module",
                Style::Snake,
            ));
        }
        // The blocks of a page share values such as `price`, which are the
        // variables of the example.
        let is_block = |f: &FileId| db.try_input::<DocBlock>(f).unwrap_or(false);
        let page = all.clone().any(is_block);
        let mut tags = Vec::new();
        for file in all.clone() {
            formats(db.get::<ParseFile>(file).parse.root(), &mut tags);
        }
        for file in all {
            let parsed = db.get::<ParseFile>(file);
            let root = parsed.parse.root();
            walk(pkg, *file, root, &tags, &mut |k, d| {
                if !(page && k == K::CONST_DECL) {
                    out.push(d);
                }
            });
        }
    }
    out
}

/// The types with an `impl TemplateFormat`: the tags of template literals,
/// as in `sql"…"`.
fn formats(node: Node, tags: &mut Vec<String>) {
    for n in node.child_nodes() {
        if n.kind() == K::IMPL_DECL {
            let mut types = n.child_nodes().filter(|c| c.kind() == K::PATH_TYPE);
            if let (Some(of), Some(ty)) = (types.next(), types.next())
                && of.text().trim().rsplit('.').next() == Some("TemplateFormat")
            {
                tags.push(ty.text().trim().to_string());
            }
        } else {
            formats(n, tags);
        }
    }
}

fn walk(pkg: Pkg, file: FileId, node: Node, tags: &[String], out: &mut dyn FnMut(K, Diagnostic)) {
    for n in node.child_nodes() {
        let named = match n.kind() {
            K::STRUCT_DECL | K::ENUM_DECL | K::TYPE_ALIAS | K::ASSOC_TYPE => {
                Some(("a type", Style::Camel))
            }
            K::TRAIT_DECL => Some(("a trait", Style::Camel)),
            K::DERIVE_DECL => Some(("a derive", Style::Camel)),
            // `some`, `ok` and `err` read like keywords.
            K::VARIANT if pkg != Pkg::Std => Some(("a variant", Style::Camel)),
            K::GENERIC_PARAM => Some(("a type parameter", Style::Camel)),
            K::FN_DECL | K::SUBSCRIPT_DECL => Some(("a function", Style::Snake)),
            K::CONTRACT_DECL => Some(("a contract", Style::Snake)),
            K::PARAM => Some(("a parameter", Style::Snake)),
            K::FIELD | K::VARIANT_FIELD => Some(("a field", Style::Snake)),
            K::CONST_DECL if node.kind() != K::BLOCK => Some(("a constant", Style::Screaming)),
            K::QUOTE_EXPR => continue,
            _ => None,
        };
        // The tokens of the node itself: the type of a field has names too.
        let name = n.children().find_map(|c| match c {
            Element::Token(t) if t.kind() == K::IDENT => Some(t),
            _ => None,
        });
        if let (Some((what, style)), Some(t)) = (named, name)
            && !(n.kind() == K::STRUCT_DECL && tags.iter().any(|tag| tag == t.text()))
        {
            let (lo, hi) = t.range();
            if let Some(d) = check(t.text(), Span::new(file, lo, hi), what, style) {
                out(n.kind(), d);
            }
        }
        walk(pkg, file, n, tags, out);
    }
}
