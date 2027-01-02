//! The scope of each file: its module's items and its imports, with the
//! checks of `https://github.com/tsootr/reference/blob/main/modules.md` (imports and visibility).

use crate::items::{FileItemsQuery, ModuleItems, NameSet, NamesUsed, ParseFile, Vis};
use crate::manifest::closest;
use crate::package::{ModuleRef, Modules, PackageManifest, Pkg, ResolvePath, WorkspaceInput};
use crate::prelude;
use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::{Db, Query, StableHash, StableHasher, stable_hash_fields};
use std::rc::Rc;
use syntax::{Element, Node, SyntaxKind};

/// Where a file belongs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Owner {
    pub pkg: Pkg,
    pub module: u32,
    /// A `*_test.tsr` file.
    pub test: bool,
}

stable_hash_fields!(Owner { pkg, module, test });

/// Every file of every module, sorted by file id.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Owners(pub Vec<(FileId, Owner)>);

stable_hash_fields!(Owners { 0 });

impl Owners {
    pub fn get(&self, file: FileId) -> Option<Owner> {
        self.0
            .binary_search_by(|(f, _)| f.cmp(&file))
            .ok()
            .map(|i| self.0[i].1)
    }
}

/// Query: which module each file belongs to. Its key is `()`.
#[derive(Debug)]
pub struct FileOwners;
impl Query for FileOwners {
    type Key = ();
    type Value = Rc<Owners>;
    const NAME: &'static str = "file_owners";
    const VIEWS: bool = false;

    fn execute(db: &Db, _: &()) -> Self::Value {
        let ws = db.input::<WorkspaceInput>(&());
        let mut pkgs: Vec<Pkg> = (0..ws.packages.len() as u32).map(Pkg::Local).collect();
        if ws.std.is_some() {
            pkgs.push(Pkg::Std);
        }
        let mut out = Vec::new();
        for pkg in pkgs {
            let tree = db.get::<Modules>(&pkg);
            for (i, m) in tree.modules.iter().enumerate() {
                for (files, test) in [(&m.files, false), (&m.test_files, true)] {
                    for &f in files {
                        out.push((
                            f,
                            Owner {
                                pkg,
                                module: i as u32,
                                test,
                            },
                        ));
                    }
                }
            }
        }
        out.sort_by_key(|(f, _)| *f);
        Rc::new(Owners(out))
    }
}

/// How a module is shown to someone working in package `from`: `~/users`
/// inside its own package, `std/fs`, or `github.com/acme/billing/users`.
pub fn module_name(db: &Db, pkg: Pkg, module: u32, from: Pkg) -> String {
    let tree = db.get::<Modules>(&pkg);
    let path = &tree.modules[module as usize].path;
    let prefix = match pkg {
        Pkg::Std => "std".to_string(),
        Pkg::Local(_) if pkg == from => "~".to_string(),
        Pkg::Local(n) => db
            .get::<PackageManifest>(&n)
            .manifest
            .package
            .as_ref()
            .map_or_else(|| "?".to_string(), |p| p.name.clone()),
    };
    if path.is_empty() {
        prefix
    } else {
        format!("{prefix}/{path}")
    }
}

/// What a name of a file's scope refers to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Binding {
    /// An item of the file's own module.
    Item { module: u32, name: Rc<str> },
    /// A module, bound by `import path;`.
    Module(ModuleRef),
    /// An item of another module, bound by `import path.{Name}`.
    Imported { module: ModuleRef, name: Rc<str> },
    /// An import whose path couldn't be resolved; it was reported.
    Unresolved,
    /// A prelude name, not hidden by anything in the file.
    Prelude,
}

impl StableHash for Binding {
    fn stable_hash(&self, h: &mut StableHasher) {
        match self {
            Binding::Item { module, name } => {
                h.write_u64(0);
                module.stable_hash(h);
                name.stable_hash(h);
            }
            Binding::Module(m) => {
                h.write_u64(1);
                m.stable_hash(h);
            }
            Binding::Imported { module, name } => {
                h.write_u64(2);
                module.stable_hash(h);
                name.stable_hash(h);
            }
            Binding::Unresolved => h.write_u64(3),
            Binding::Prelude => h.write_u64(4),
        }
    }
}

/// A name of a file's scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bound {
    pub name: Rc<str>,
    pub binding: Binding,
    /// Where the name is declared or imported.
    pub span: Span,
}

stable_hash_fields!(Bound {
    name,
    binding,
    span
});

/// The names a file can use at its top level, apart from the prelude.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct FileScope {
    pub owner: Option<Owner>,
    /// Sorted by name.
    pub names: Vec<Bound>,
    /// `E1201`, `E1202`, `E1205`–`E1207`, `E1210`, `E1211`.
    pub diagnostics: Vec<Diagnostic>,
}

stable_hash_fields!(FileScope {
    owner,
    names,
    diagnostics
});

impl FileScope {
    /// What `name` refers to at the top level of the file: a declaration or
    /// an import first, then the prelude.
    pub fn lookup(&self, name: &str) -> Option<Binding> {
        let i = self.names.partition_point(|b| &*b.name < name);
        match self.names.get(i) {
            Some(b) if &*b.name == name => Some(b.binding.clone()),
            _ if prelude::contains(name) => Some(Binding::Prelude),
            _ => None,
        }
    }
}

/// Whether an item with visibility `vis` in module `(pkg, module)` can be
/// named from module `(from_pkg, from_module)`. The tests in `tests/` see what
/// another package does.
pub fn visible(db: &Db, vis: Vis, pkg: Pkg, module: u32, from_pkg: Pkg, from_module: u32) -> bool {
    let same = pkg == from_pkg && module == from_module;
    match vis {
        Vis::Pub => true,
        Vis::Pkg => same || pkg == from_pkg && !is_outside(db, from_pkg, from_module),
        Vis::Module => same,
    }
}

/// Whether a module is in the directory `tests/` of its package.
pub fn is_outside(db: &Db, pkg: Pkg, module: u32) -> bool {
    let tree = db.get::<Modules>(&pkg);
    tree.modules[module as usize].is_outside()
}

fn is_identifier(s: &str) -> bool {
    let mut b = s.bytes();
    b.next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        && b.all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

/// Query: the top-level scope of a file.
#[derive(Debug)]
pub struct FileScopeQuery;
impl Query for FileScopeQuery {
    type Key = FileId;
    type Value = Rc<FileScope>;
    const NAME: &'static str = "file_scope";
    const VIEWS: bool = false;

    fn execute(db: &Db, file: &FileId) -> Self::Value {
        if crate::generated::is(*file) {
            return Rc::new(crate::generated::scope(db, *file));
        }
        let Some(owner) = db.get::<FileOwners>(&()).get(*file) else {
            return Rc::new(FileScope::default());
        };
        let items = db.get::<FileItemsQuery>(file);
        let own = db.get::<ModuleItems>(&(owner.pkg, owner.module));
        let here = module_name(db, owner.pkg, owner.module, owner.pkg);
        let mut diagnostics = Vec::new();

        let mut names: Vec<Bound> = own
            .items
            .iter()
            .filter(|m| !m.test || owner.test)
            .map(|m| Bound {
                name: m.decl.name.clone(),
                binding: Binding::Item {
                    module: owner.module,
                    name: m.decl.name.clone(),
                },
                span: m.decl.name_span,
            })
            .collect();
        // Names declared twice were reported by `ModuleItems`; keep one.
        names.dedup_by(|a, b| a.name == b.name);
        let declared = names.len();

        for imp in &items.imports {
            let target = db.get::<ResolvePath>(&(owner.pkg, imp.path.clone()));
            if !owner.test {
                let found = crate::package::only_for_tests(db, owner.pkg, &imp.path, imp.path_span);
                diagnostics.extend(found);
            }
            let target = match target {
                Ok(ModuleRef::External { package, .. }) => {
                    let msg = format!("the code of `{package}` isn't here");
                    diagnostics.push(Diagnostic::error(codes::E1205, imp.path_span, msg).help(
                        "packages can't be downloaded yet: write `{ path = \"…\" }` with the \
                         directory of the package in `tsootr.toml`",
                    ));
                    None
                }
                Ok(t) => Some(t),
                Err(e) => {
                    diagnostics.push(e.diagnostic(imp.path_span));
                    None
                }
            };
            let module_binding = |t: &Option<ModuleRef>| match t {
                Some(t) => Binding::Module(t.clone()),
                None => Binding::Unresolved,
            };
            match &imp.items {
                Some(list) => {
                    for it in list {
                        let binding = match &target {
                            Some(ModuleRef::Module { pkg, module }) => {
                                match check_item(
                                    db,
                                    owner,
                                    *pkg,
                                    *module,
                                    &it.name,
                                    &mut diagnostics,
                                ) {
                                    true => Binding::Imported {
                                        module: target.clone().unwrap(),
                                        name: it.name.name.clone(),
                                    },
                                    false => Binding::Unresolved,
                                }
                            }
                            Some(t) => Binding::Imported {
                                module: t.clone(),
                                name: it.name.name.clone(),
                            },
                            None => Binding::Unresolved,
                        };
                        let bound = it.bound();
                        names.push(Bound {
                            name: bound.name.clone(),
                            binding,
                            span: bound.span,
                        });
                    }
                    if let Some(alias) = &imp.alias {
                        names.push(Bound {
                            name: alias.name.clone(),
                            binding: module_binding(&target),
                            span: alias.span,
                        });
                    }
                }
                None => {
                    let (name, span) = match &imp.alias {
                        Some(a) => (a.name.clone(), a.span),
                        None => (imp.last_segment().into(), imp.path_span),
                    };
                    if !is_identifier(&name) {
                        let help = if &*name == "~" {
                            "import items of the root module with `import ~.{Name};`".to_string()
                        } else {
                            let short = name.replace(['-', '.'], "_");
                            let short = if is_identifier(&short) {
                                short
                            } else {
                                "name".into()
                            };
                            format!("write `import {} as {short};`", imp.path)
                        };
                        diagnostics.push(
                            Diagnostic::error(
                                codes::E1211,
                                imp.path_span,
                                format!("`{name}` isn't a name a module can be bound to"),
                            )
                            .help(help),
                        );
                        continue;
                    }
                    names.push(Bound {
                        name,
                        binding: module_binding(&target),
                        span,
                    });
                }
            }
        }

        // An import may not bind a name that the module declares, or that
        // another import of the file binds.
        let (decls, imported) = names.split_at(declared);
        let mut seen: Vec<&Bound> = Vec::new();
        for b in imported {
            if let Some(d) = decls.iter().find(|d| d.name == b.name) {
                diagnostics.push(
                    Diagnostic::error(
                        codes::E1210,
                        b.span,
                        format!("`{}` is already declared in module `{here}`", b.name),
                    )
                    .secondary(d.span, "declared here")
                    .help("import it under another name with `as`"),
                );
            } else if let Some(first) = seen.iter().find(|s| s.name == b.name) {
                diagnostics.push(
                    Diagnostic::error(
                        codes::E1210,
                        b.span,
                        format!("`{}` is imported twice", b.name),
                    )
                    .secondary(first.span, "first imported here"),
                );
            }
            seen.push(b);
        }
        names.sort_by(|a, b| a.name.cmp(&b.name));
        Rc::new(FileScope {
            owner: Some(owner),
            names,
            diagnostics,
        })
    }
}

/// Where an item of the library is that was in `module` in version 0.0.2.
pub fn new_home(module: &str, name: &str) -> Option<&'static str> {
    if module != "std/net" {
        return None;
    }
    Some(match name {
        "TcpListener" | "TcpStream" | "TcpWriter" => "std/net/tcp",
        "UdpSocket" => "std/net/udp",
        "IpAddr" | "IpNet" | "SocketAddr" | "AddrParseError" => "std/net/ip",
        "lookup" => "std/net/dns",
        _ => return None,
    })
}

/// Checks that `name` is an item of module `(pkg, module)` that `owner` can
/// see, reporting `E1207` or `E1202` otherwise.
fn check_item(
    db: &Db,
    owner: Owner,
    pkg: Pkg,
    module: u32,
    name: &crate::items::Named,
    diagnostics: &mut Vec<Diagnostic>,
) -> bool {
    let scope = db.get::<ModuleItems>(&(pkg, module));
    let shown = module_name(db, pkg, module, owner.pkg);
    let found = scope
        .find(&name.name)
        .filter(|m| !m.test || (owner.test && pkg == owner.pkg && module == owner.module));
    let Some(item) = found else {
        let visible_names = scope
            .items
            .iter()
            .filter(|m| !m.test && visible(db, m.decl.vis, pkg, module, owner.pkg, owner.module))
            .map(|m| &*m.decl.name);
        let d = Diagnostic::error(
            codes::E1207,
            name.span,
            format!("no item `{}` in module `{shown}`", name.name),
        );
        if let Some(home) = new_home(&shown, &name.name) {
            diagnostics.push(d.help(format!(
                "`{}` is in `{home}` since version 0.0.3",
                name.name
            )));
            return false;
        }
        diagnostics.push(match closest(&name.name, visible_names) {
            Some(s) => d.help(format!("did you mean `{s}`?")),
            None => d,
        });
        return false;
    };
    if !visible(db, item.decl.vis, pkg, module, owner.pkg, owner.module) {
        let message = match item.decl.vis {
            Vis::Pkg => format!(
                "{} `{}` is `export(package)`: visible only inside its package{}",
                item.decl.kind.describe(),
                name.name,
                match pkg == owner.pkg {
                    true => ", and not in `tests/`",
                    false => "",
                }
            ),
            _ => format!(
                "{} `{}` is private to module `{shown}`",
                item.decl.kind.describe(),
                name.name
            ),
        };
        let outside = is_outside(db, owner.pkg, owner.module);
        let help = match (item.decl.vis, pkg == owner.pkg && !outside) {
            (Vis::Module, true) => format!("add `export(package)` or `export` to `{}`", name.name),
            _ => format!("add `export` to `{}`", name.name),
        };
        diagnostics.push(
            Diagnostic::error(codes::E1202, name.span, message)
                .secondary(item.decl.name_span, "declared here")
                .help(help),
        );
        return false;
    }
    true
}

/// Whether an item is `export` or `export(package)`.
fn is_public(item: Node) -> bool {
    item.child_nodes()
        .any(|n| n.kind() == SyntaxKind::VISIBILITY)
}

/// Whether `name` is a trait of the module `from` and the file that uses the
/// names `used` may call one of its methods, which needs the import. Without
/// a name, any trait of the module that isn't private to it.
fn calls_trait(db: &Db, from: &ModuleRef, name: Option<&str>, used: &NameSet) -> bool {
    let ModuleRef::Module { pkg, module } = from else {
        return false;
    };
    let tree = db.get::<Modules>(pkg);
    tree.modules[*module as usize].files.iter().any(|f| {
        let parsed = db.get::<ParseFile>(f);
        let word = |n: Node| {
            n.children().find_map(|c| match c {
                Element::Token(t) if t.kind() == SyntaxKind::IDENT => Some(t.text().to_string()),
                _ => None,
            })
        };
        let root = parsed.parse.root();
        let mut traits = root.child_nodes().filter(|n| {
            n.kind() == SyntaxKind::TRAIT_DECL
                && match name {
                    Some(_) => word(*n).as_deref() == name,
                    None => is_public(*n),
                }
        });
        traits.any(|t| {
            let parts = t.child_nodes();
            let mut all = parts.flat_map(|n| std::iter::once(n).chain(n.child_nodes()));
            all.any(|n| {
                n.kind() == SyntaxKind::FN_DECL && word(n).is_some_and(|m| used.contains(&m))
            })
        })
    })
}

/// Query: the imports of a file that nothing in it uses (`E1208`). The
/// import of a trait is used by the calls of its methods.
#[derive(Debug)]
pub struct UnusedImports;
impl Query for UnusedImports {
    type Key = FileId;
    type Value = Rc<Vec<Diagnostic>>;
    const NAME: &'static str = "unused_imports";
    const VIEWS: bool = false;

    fn execute(db: &Db, file: &FileId) -> Self::Value {
        let words = db.get::<NamesUsed>(file);
        Rc::new(unused_imports(db, *file, &words, &words))
    }
}

/// The imports of a file that nothing in it uses, if `used` are the names that
/// stand for something outside of its bodies, and `methods` those of the
/// methods that it calls.
///
/// Before the types are checked, only the words of the file are known. So this
/// runs again at the end, with what its names stand for.
pub fn unused_imports(db: &Db, file: FileId, used: &NameSet, methods: &NameSet) -> Vec<Diagnostic> {
    let Some(owner) = db.get::<FileOwners>(&()).get(file) else {
        return Vec::new();
    };
    let items = db.get::<FileItemsQuery>(&file);
    let scope = db.get::<FileScopeQuery>(&file);
    // A name whose import failed was reported already.
    let failed = |name: &crate::items::Named| {
        scope
            .names
            .iter()
            .any(|b| b.span == name.span && b.binding == Binding::Unresolved)
    };
    let mut out = Vec::new();
    for imp in &items.imports {
        // Reported by the scope. Of a package whose code isn't here, nobody knows
        // which traits the import brings.
        let from = match db.get::<ResolvePath>(&(owner.pkg, imp.path.clone())) {
            Err(_) | Ok(ModuleRef::External { .. }) => continue,
            Ok(from) => from,
        };
        let remove = |d: Diagnostic| d.fix("remove the import", imp.span, "");
        match &imp.items {
            None => {
                let name = imp.alias.as_ref().map_or(imp.last_segment(), |a| &*a.name);
                let prelude_module = imp.alias.is_none() && prelude::MODULES.contains(&&*imp.path);
                // A name that isn't an identifier binds nothing (`E1211`).
                if !prelude_module
                    && is_identifier(name)
                    && !used.contains(name)
                    && !calls_trait(db, &from, None, methods)
                {
                    out.push(remove(Diagnostic::error(
                        codes::E1208,
                        imp.span,
                        format!("unused import `{name}`"),
                    )));
                }
            }
            Some(list)
                if list.is_empty()
                    && imp.alias.as_ref().is_none_or(|a| !used.contains(&a.name)) =>
            {
                let msg = "unused import: the list names nothing";
                out.push(remove(Diagnostic::error(codes::E1208, imp.span, msg)));
            }
            Some(list) => {
                let unused: Vec<_> = list
                    .iter()
                    .filter(|it| !used.contains(&it.bound().name) && !failed(it.bound()))
                    .filter(|it| !calls_trait(db, &from, Some(&it.name.name), methods))
                    .collect();
                let alias_unused = imp.alias.as_ref().is_none_or(|a| !used.contains(&a.name));
                let all = list
                    .iter()
                    .all(|it| unused.iter().any(|u| std::ptr::eq(*u, it)));
                if !unused.is_empty() && all && alias_unused {
                    let names: Vec<String> = unused
                        .iter()
                        .map(|it| format!("`{}`", it.bound().name))
                        .collect();
                    out.push(remove(Diagnostic::error(
                        codes::E1208,
                        imp.span,
                        format!("unused import {}", names.join(", ")),
                    )));
                } else {
                    for it in unused {
                        out.push(Diagnostic::error(
                            codes::E1208,
                            it.bound().span,
                            format!("unused import `{}`", it.bound().name),
                        ));
                    }
                }
            }
        }
    }
    out
}

/// The modules of the same package that a module's non-test files import,
/// with the first import of each.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Edges(pub Vec<(u32, Span)>);

stable_hash_fields!(Edges { 0 });

/// Query: the import edges of a module, for finding cycles.
#[derive(Debug)]
pub struct ModuleImports;
impl Query for ModuleImports {
    type Key = (Pkg, u32);
    type Value = Rc<Edges>;
    const NAME: &'static str = "module_imports";
    const VIEWS: bool = false;

    fn execute(db: &Db, (pkg, module): &(Pkg, u32)) -> Self::Value {
        let tree = db.get::<Modules>(pkg);
        let mut edges: Vec<(u32, Span)> = Vec::new();
        for &f in &tree.modules[*module as usize].files {
            for imp in &db.get::<FileItemsQuery>(&f).imports {
                if let Ok(ModuleRef::Module { pkg: p, module: m }) =
                    db.get::<ResolvePath>(&(*pkg, imp.path.clone()))
                    && p == *pkg
                    && !edges.iter().any(|(e, _)| *e == m)
                {
                    edges.push((m, imp.path_span));
                }
            }
        }
        Rc::new(Edges(edges))
    }
}

/// Query: the import cycles of a package (`E1209`), one per group of modules
/// that import each other.
#[derive(Debug)]
pub struct ImportCycles;
impl Query for ImportCycles {
    type Key = Pkg;
    type Value = Rc<Vec<Diagnostic>>;
    const NAME: &'static str = "import_cycles";
    const VIEWS: bool = false;

    fn execute(db: &Db, pkg: &Pkg) -> Self::Value {
        let n = db.get::<Modules>(pkg).modules.len();
        let edges: Vec<Rc<Edges>> = (0..n as u32)
            .map(|m| db.get::<ModuleImports>(&(*pkg, m)))
            .collect();
        let mut out = Vec::new();
        for group in strongly_connected(n, &edges) {
            let cyclic = group.len() > 1
                || edges[group[0]]
                    .0
                    .iter()
                    .any(|(t, _)| *t as usize == group[0]);
            if !cyclic {
                continue;
            }
            let start = *group.iter().min().unwrap();
            let path = cycle_from(start, &group, &edges);
            let names: Vec<String> = path
                .iter()
                .chain(std::iter::once(&start))
                .map(|&m| module_name(db, *pkg, m as u32, *pkg))
                .collect();
            let last = *path.last().unwrap();
            let span = edges[last]
                .0
                .iter()
                .find(|(t, _)| *t as usize == start)
                .unwrap()
                .1;
            out.push(if path.len() == 1 {
                Diagnostic::error(
                    codes::E1209,
                    span,
                    format!("module `{}` imports itself", names[0]),
                )
                .help(
                    "remove the import: a module's items can be used in all its files without one",
                )
            } else {
                Diagnostic::error(
                    codes::E1209,
                    span,
                    format!("import cycle: {}", names.join(" -> ")),
                )
                .help("move what both modules need into a third module that both import")
            });
        }
        Rc::new(out)
    }
}

/// The strongly connected groups of the import graph (Tarjan's algorithm).
fn strongly_connected(n: usize, edges: &[Rc<Edges>]) -> Vec<Vec<usize>> {
    struct T<'a> {
        edges: &'a [Rc<Edges>],
        index: Vec<Option<usize>>,
        low: Vec<usize>,
        on_stack: Vec<bool>,
        stack: Vec<usize>,
        next: usize,
        out: Vec<Vec<usize>>,
    }
    impl T<'_> {
        fn visit(&mut self, v: usize) {
            self.index[v] = Some(self.next);
            self.low[v] = self.next;
            self.next += 1;
            self.stack.push(v);
            self.on_stack[v] = true;
            for &(w, _) in &self.edges[v].0 {
                let w = w as usize;
                match self.index[w] {
                    None => {
                        self.visit(w);
                        self.low[v] = self.low[v].min(self.low[w]);
                    }
                    Some(iw) if self.on_stack[w] => self.low[v] = self.low[v].min(iw),
                    _ => {}
                }
            }
            if Some(self.low[v]) == self.index[v] {
                let mut group = Vec::new();
                loop {
                    let w = self.stack.pop().unwrap();
                    self.on_stack[w] = false;
                    group.push(w);
                    if w == v {
                        break;
                    }
                }
                group.sort();
                self.out.push(group);
            }
        }
    }
    let mut t = T {
        edges,
        index: vec![None; n],
        low: vec![0; n],
        on_stack: vec![false; n],
        stack: Vec::new(),
        next: 0,
        out: Vec::new(),
    };
    for v in 0..n {
        if t.index[v].is_none() {
            t.visit(v);
        }
    }
    t.out.sort();
    t.out
}

/// A shortest path of modules inside `group` from `start` back to `start`,
/// without repeating `start` at the end.
fn cycle_from(start: usize, group: &[usize], edges: &[Rc<Edges>]) -> Vec<usize> {
    // Breadth-first search, so the reported cycle is as short as possible.
    let mut prev: Vec<Option<usize>> = vec![None; edges.len()];
    let mut queue = std::collections::VecDeque::from([start]);
    let mut seen = vec![false; edges.len()];
    seen[start] = true;
    while let Some(v) = queue.pop_front() {
        for &(w, _) in &edges[v].0 {
            let w = w as usize;
            if w == start {
                let mut path = vec![v];
                let mut cur = v;
                while let Some(p) = prev[cur] {
                    path.push(p);
                    cur = p;
                }
                path.reverse();
                return path;
            }
            if group.contains(&w) && !seen[w] {
                seen[w] = true;
                prev[w] = Some(v);
                queue.push_back(w);
            }
        }
    }
    vec![start]
}

/// Query: every error of names, imports and modules in local package `n`,
/// sorted by position: the manifest, names declared twice, the imports of
/// every file, unused imports and import cycles.
#[derive(Debug)]
pub struct PackageDiagnostics;
impl Query for PackageDiagnostics {
    type Key = u32;
    type Value = Rc<Vec<Diagnostic>>;
    const NAME: &'static str = "package_diagnostics";
    const VIEWS: bool = false;

    fn execute(db: &Db, n: &u32) -> Self::Value {
        let mut out: Vec<Diagnostic> = db.get::<PackageManifest>(n).diagnostics.clone();
        out.extend(module_errors(db, Pkg::Local(*n)));
        out.sort_by_key(|d| d.primary.as_ref().map(|l| (l.span.file, l.span.lo)));
        Rc::new(out)
    }
}

/// What is wrong with the declarations and imports of the modules of `pkg`.
pub fn module_errors(db: &Db, pkg: Pkg) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let tree = db.get::<Modules>(&pkg);
    for (i, m) in tree.modules.iter().enumerate() {
        out.extend(
            db.get::<ModuleItems>(&(pkg, i as u32))
                .diagnostics
                .iter()
                .cloned(),
        );
        for f in m.files.iter().chain(&m.test_files) {
            out.extend(db.get::<FileScopeQuery>(f).diagnostics.iter().cloned());
            out.extend(db.get::<UnusedImports>(f).iter().cloned());
        }
    }
    out.extend(db.get::<ImportCycles>(&pkg).iter().cloned());
    out
}
