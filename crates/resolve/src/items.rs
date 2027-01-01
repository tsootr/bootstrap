//! The items of each file and each module.
//!
//! [`FileItems`] reads only the headers of a file's items and its imports, so
//! its answer doesn't change when a function body is edited, and nothing that
//! depends on a module's items runs again. The names a file uses, which
//! depend on bodies, are a separate query, [`NamesUsed`].

use crate::package::{FileText, Modules, Pkg};
use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::{Db, Query, StableHash, StableHasher, stable_hash_fields};
use std::fmt;
use std::rc::Rc;
use syntax::{Element, Node, SyntaxKind};

/// A parsed file. Its fingerprint is the hash of the text it was parsed
/// from, since the tree is a function of the text.
#[derive(Clone)]
pub struct ParsedFile {
    pub parse: Rc<syntax::Parse>,
    text_hash: db::Fingerprint,
}

impl fmt::Debug for ParsedFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ParsedFile({:?})", self.text_hash)
    }
}

impl StableHash for ParsedFile {
    fn stable_hash(&self, h: &mut StableHasher) {
        self.text_hash.stable_hash(h);
    }
}

/// Query: the syntax tree of a file.
#[derive(Debug)]
pub struct ParseFile;
impl Query for ParseFile {
    type Key = FileId;
    type Value = ParsedFile;
    const NAME: &'static str = "parse_file";
    const VIEWS: bool = false;
    fn execute(db: &Db, file: &FileId) -> ParsedFile {
        let text = match crate::generated::is(*file) {
            true => crate::generated::part(db, *file).map_or("".into(), |p| p.text),
            false => db.input::<FileText>(file),
        };
        ParsedFile {
            text_hash: db::fingerprint(&*text),
            parse: Rc::new(
                if db
                    .try_input::<crate::package::DocBlock>(file)
                    .unwrap_or(false)
                {
                    syntax::parse_doc_block(&text)
                } else {
                    syntax::parse(&text)
                },
            ),
        }
    }
}

/// The message for a syntax error (`E0002`), or for a construct of another
/// language (`E0001`).
pub fn syntax_error(file: FileId, e: &syntax::ParseError) -> Diagnostic {
    let span = Span::new(file, e.lo, e.hi);
    match &e.instead {
        Some(help) => Diagnostic::error(codes::E0001, span, e.message.clone()).help(help.clone()),
        None => Diagnostic::error(codes::E0002, span, e.message.clone()),
    }
}

/// Query: the syntax errors of a file, as [`syntax_error`] makes them.
#[derive(Debug)]
pub struct SyntaxErrors;
impl Query for SyntaxErrors {
    type Key = FileId;
    type Value = Rc<Vec<Diagnostic>>;
    const NAME: &'static str = "syntax_errors";
    const VIEWS: bool = false;
    fn execute(db: &Db, file: &FileId) -> Self::Value {
        let parsed = db.get::<ParseFile>(file);
        let errors = parsed.parse.errors.iter();
        Rc::new(errors.map(|e| syntax_error(*file, e)).collect())
    }
}

/// What kind of item a name declares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    Fn,
    Struct,
    Enum,
    Trait,
    TypeAlias,
    /// A module-level `val`.
    Const,
    Contract,
    Derive,
}

impl ItemKind {
    /// The word used in messages: "function", "struct", …
    pub fn describe(self) -> &'static str {
        match self {
            ItemKind::Fn => "function",
            ItemKind::Struct => "struct",
            ItemKind::Enum => "variant",
            ItemKind::Trait => "trait",
            ItemKind::TypeAlias => "type alias",
            ItemKind::Const => "constant",
            ItemKind::Contract => "contract",
            ItemKind::Derive => "derive",
        }
    }
}

/// Who can see an item ([modules](https://github.com/tsootr/reference/blob/main/modules.md#visibility)).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Vis {
    /// No modifier: the item's module.
    Module,
    /// `export(package)`: the item's package.
    Pkg,
    /// `export`: every package.
    Pub,
}

impl Vis {
    /// What the node `VISIBILITY` of a declaration says.
    pub fn written(node: syntax::Node) -> Vis {
        let has = |w: &[&str]| node.tokens().any(|t| w.contains(&t.text()));
        match has(&["export", "pub"]) {
            true if has(&["package", "pkg"]) => Vis::Pkg,
            true => Vis::Pub,
            false => Vis::Module,
        }
    }

    /// How the visibility is written: `export`, `export(package)`, or nothing.
    pub fn describe(self) -> &'static str {
        match self {
            Vis::Module => "private",
            Vis::Pkg => "`export(package)`",
            Vis::Pub => "`export`",
        }
    }
}

/// A named item: its header only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemDecl {
    pub name: Rc<str>,
    pub kind: ItemKind,
    pub vis: Vis,
    pub name_span: Span,
}

/// A name with where it is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Named {
    pub name: Rc<str>,
    pub span: Span,
}

/// One name of an import list: `Path` or `Path as P`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportItem {
    pub name: Named,
    pub alias: Option<Named>,
}

impl ImportItem {
    /// The name the item is bound to in the file.
    pub fn bound(&self) -> &Named {
        self.alias.as_ref().unwrap_or(&self.name)
    }
}

/// An `import` line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportDecl {
    /// The path without spaces, as [`ResolvePath`](crate::ResolvePath) takes it.
    pub path: Rc<str>,
    pub path_span: Span,
    /// `.{…}`: the listed items. When present, the module name isn't bound.
    pub items: Option<Vec<ImportItem>>,
    /// `as name` after the path or the list.
    pub alias: Option<Named>,
    /// The whole import, for removing it.
    pub span: Span,
}

impl ImportDecl {
    /// The last segment of the path, which `import path;` binds.
    pub fn last_segment(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or("")
    }
}

/// The headers of a file: its items and its imports.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct FileItems {
    pub items: Vec<ItemDecl>,
    pub imports: Vec<ImportDecl>,
}

impl StableHash for ItemKind {
    fn stable_hash(&self, h: &mut StableHasher) {
        h.write_u64(*self as u64);
    }
}
impl StableHash for Vis {
    fn stable_hash(&self, h: &mut StableHasher) {
        h.write_u64(*self as u64);
    }
}
stable_hash_fields!(ItemDecl {
    name,
    kind,
    vis,
    name_span
});
stable_hash_fields!(Named { name, span });
stable_hash_fields!(ImportItem { name, alias });
stable_hash_fields!(ImportDecl {
    path,
    path_span,
    items,
    alias,
    span
});
stable_hash_fields!(FileItems { items, imports });

/// Query: the item headers and imports of a file.
#[derive(Debug)]
pub struct FileItemsQuery;
impl Query for FileItemsQuery {
    type Key = FileId;
    type Value = Rc<FileItems>;
    const NAME: &'static str = "file_items";
    const VIEWS: bool = false;

    fn execute(db: &Db, file: &FileId) -> Self::Value {
        let parsed = db.get::<ParseFile>(file);
        let root = parsed.parse.root();
        let span = |(lo, hi): (u32, u32)| Span::new(*file, lo, hi);
        let mut out = FileItems::default();
        for node in root.child_nodes() {
            match node.kind() {
                SyntaxKind::IMPORT => {
                    if let Some(i) = import(node, &span) {
                        out.imports.push(i);
                    }
                }
                kind => {
                    if let Some(d) = item(node, kind, &span) {
                        out.items.push(d);
                    }
                }
            }
        }
        Rc::new(out)
    }
}

fn item(node: Node, kind: SyntaxKind, span: &dyn Fn((u32, u32)) -> Span) -> Option<ItemDecl> {
    let kind = match kind {
        SyntaxKind::FN_DECL => ItemKind::Fn,
        SyntaxKind::STRUCT_DECL => ItemKind::Struct,
        SyntaxKind::ENUM_DECL => ItemKind::Enum,
        SyntaxKind::TRAIT_DECL => ItemKind::Trait,
        SyntaxKind::TYPE_ALIAS => ItemKind::TypeAlias,
        SyntaxKind::CONST_DECL => ItemKind::Const,
        SyntaxKind::CONTRACT_DECL => ItemKind::Contract,
        SyntaxKind::DERIVE_DECL => ItemKind::Derive,
        _ => return None,
    };
    let mut vis = Vis::Module;
    let mut name = None;
    // A function may be named by a keyword: the token after `fn`.
    let mut after_fn = false;
    for c in node.children() {
        match c {
            Element::Node(n) if n.kind() == SyntaxKind::VISIBILITY => {
                vis = Vis::written(n);
            }
            Element::Token(t) if t.kind() == SyntaxKind::FN_KW => after_fn = true,
            Element::Token(t)
                if name.is_none()
                    && (t.kind() == SyntaxKind::IDENT || (after_fn && t.kind().is_keyword())) =>
            {
                name = Some(t);
            }
            Element::Token(t) if !t.kind().is_trivia() => after_fn = false,
            _ => {}
        }
    }
    let name = name?;
    Some(ItemDecl {
        name: name.text().into(),
        kind,
        vis,
        name_span: span(name.range()),
    })
}

fn import(node: Node, span: &dyn Fn((u32, u32)) -> Span) -> Option<ImportDecl> {
    let mut path = None;
    let mut items = None;
    let mut alias = None;
    let mut after_as = false;
    for c in node.children() {
        match c {
            Element::Node(n) if n.kind() == SyntaxKind::IMPORT_PATH => path = Some(n),
            Element::Node(n) if n.kind() == SyntaxKind::IMPORT_LIST => {
                items = Some(
                    n.child_nodes()
                        .filter(|i| i.kind() == SyntaxKind::IMPORT_ITEM)
                        .filter_map(|i| import_item(i, span))
                        .collect(),
                );
            }
            Element::Token(t) if t.kind() == SyntaxKind::AS_KW => after_as = true,
            Element::Token(t) if after_as && is_name(t.kind()) => {
                alias = Some(Named {
                    name: t.text().into(),
                    span: span(t.range()),
                });
                after_as = false;
            }
            _ => {}
        }
    }
    let path = path?;
    let text: String = path
        .tokens()
        .filter(|t| !t.kind().is_trivia())
        .map(|t| t.text())
        .collect();
    // A path the parser had to stop in (`import std/;`) was reported as a
    // syntax error; there is nothing to resolve.
    if text.is_empty() || text.ends_with('/') || text.contains("//") {
        return None;
    }
    let (lo, hi) = node_range(node);
    Some(ImportDecl {
        path: text.into(),
        path_span: span(node_range(path)),
        items,
        alias,
        span: span((lo, hi)),
    })
}

fn import_item(node: Node, span: &dyn Fn((u32, u32)) -> Span) -> Option<ImportItem> {
    let mut names = node.tokens().filter(|t| is_name(t.kind())).map(|t| Named {
        name: t.text().into(),
        span: span(t.range()),
    });
    let name = names.next()?;
    Some(ImportItem {
        name,
        alias: names.next(),
    })
}

fn is_name(kind: SyntaxKind) -> bool {
    kind == SyntaxKind::IDENT || (kind.is_keyword() && kind != SyntaxKind::AS_KW)
}

/// The range of a node's significant tokens, without trivia.
fn node_range(node: Node) -> (u32, u32) {
    let mut toks = node.tokens().filter(|t| !t.kind().is_trivia());
    match toks.next() {
        Some(first) => {
            let last = node.tokens().rfind(|t| !t.kind().is_trivia()).unwrap();
            (first.range().0, last.range().1)
        }
        None => node.range(),
    }
}

/// The identifiers a file uses outside its imports, sorted. Words inside
/// string literals count too, because templates such as `html"<.Card>"` name
/// items in their text. So a field or a local variable spelled like an import
/// counts as a use of it. `types` looks again when it knows what each name
/// stands for.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct NameSet(pub Vec<Rc<str>>);

impl NameSet {
    /// Each of `names` once.
    pub fn of(mut names: Vec<&str>) -> NameSet {
        names.sort_unstable();
        names.dedup();
        NameSet(names.into_iter().map(Rc::from).collect())
    }

    pub fn contains(&self, name: &str) -> bool {
        self.0.binary_search_by(|n| (**n).cmp(name)).is_ok()
    }
}

stable_hash_fields!(NameSet { 0 });

/// Query: the names a file uses.
#[derive(Debug)]
pub struct NamesUsed;
impl Query for NamesUsed {
    type Key = FileId;
    type Value = Rc<NameSet>;
    const NAME: &'static str = "names_used";
    const VIEWS: bool = false;

    fn execute(db: &Db, file: &FileId) -> Self::Value {
        let parsed = db.get::<ParseFile>(file);
        let mut names: Vec<&str> = Vec::new();
        for node in parsed.parse.root().child_nodes() {
            if node.kind() != SyntaxKind::IMPORT {
                add_words(node, &mut names);
            }
        }
        Rc::new(NameSet::of(names))
    }
}

/// Adds the names in a node and the words in its texts.
pub fn add_words<'t>(node: Node<'t>, names: &mut Vec<&'t str>) {
    for t in node.tokens() {
        match t.kind() {
            SyntaxKind::IDENT => names.push(t.text()),
            SyntaxKind::STRING
            | SyntaxKind::STR_HEAD
            | SyntaxKind::STR_MID
            | SyntaxKind::STR_TAIL => {
                let is_part = |c: char| c.is_ascii_alphanumeric() || c == '_';
                let words = t.text().split(|c| !is_part(c));
                names.extend(words.filter(|w| !w.is_empty()));
            }
            _ => {}
        }
    }
}

/// An item of a module, with the file that declares it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleItem {
    pub decl: ItemDecl,
    pub file: FileId,
    /// Declared in a `*_test.tsr` file: part of the module only in tests.
    pub test: bool,
}

/// The items of a module, sorted by name, and the names declared twice.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ModuleScope {
    pub items: Vec<ModuleItem>,
    /// `E1210` errors.
    pub diagnostics: Vec<Diagnostic>,
}

impl ModuleScope {
    /// The item named `name`; for a name declared twice, the first one.
    pub fn find(&self, name: &str) -> Option<&ModuleItem> {
        let i = self.items.partition_point(|m| &*m.decl.name < name);
        self.items.get(i).filter(|m| &*m.decl.name == name)
    }

    /// The derive named `name`.
    pub fn find_derive(&self, name: &str) -> Option<&ModuleItem> {
        let i = self.items.partition_point(|m| &*m.decl.name < name);
        self.items[i..]
            .iter()
            .take_while(|m| &*m.decl.name == name)
            .find(|m| m.decl.kind == ItemKind::Derive)
    }
}

stable_hash_fields!(ModuleItem { decl, file, test });
stable_hash_fields!(ModuleScope { items, diagnostics });

/// Query: the items of module `module` of a package.
#[derive(Debug)]
pub struct ModuleItems;
impl Query for ModuleItems {
    type Key = (Pkg, u32);
    type Value = Rc<ModuleScope>;
    const NAME: &'static str = "module_items";
    const VIEWS: bool = false;

    fn execute(db: &Db, (pkg, module): &(Pkg, u32)) -> Self::Value {
        let tree = db.get::<Modules>(pkg);
        let m = &tree.modules[*module as usize];
        let mut items = Vec::new();
        for (files, test) in [(&m.files, false), (&m.test_files, true)] {
            for &file in files {
                for decl in &db.get::<FileItemsQuery>(&file).items {
                    items.push(ModuleItem {
                        decl: decl.clone(),
                        file,
                        test,
                    });
                }
            }
        }
        // Stable: declarations keep the order of the files, which are sorted.
        // A derive comes after an item of the same name, which `find` then
        // returns: derives have their own namespace.
        let is_derive = |i: &ModuleItem| i.decl.kind == ItemKind::Derive;
        items.sort_by(|a, b| {
            a.decl
                .name
                .cmp(&b.decl.name)
                .then(is_derive(a).cmp(&is_derive(b)))
        });
        let shown = crate::imports::module_name(db, *pkg, *module, *pkg);
        let mut diagnostics = Vec::new();
        for pair in items.windows(2) {
            if pair[0].decl.name == pair[1].decl.name && is_derive(&pair[0]) == is_derive(&pair[1])
            {
                let d = Diagnostic::error(
                    codes::E1210,
                    pair[1].decl.name_span,
                    format!(
                        "`{}` is declared twice in module `{shown}`",
                        pair[1].decl.name
                    ),
                )
                .secondary(pair[0].decl.name_span, "the other declaration");
                let programs = &*pair[0].decl.name == "main"
                    && pair[0].decl.name_span.file != pair[1].decl.name_span.file;
                diagnostics.push(match programs {
                    true => d.help(
                        "all files of a folder are one module: a second program needs a folder of its own",
                    ),
                    false => d,
                });
            }
        }
        Rc::new(ModuleScope { items, diagnostics })
    }
}
