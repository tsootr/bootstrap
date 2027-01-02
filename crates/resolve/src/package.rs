//! Packages and their modules, as inputs and queries of the database.
//!
//! The inputs describe the file system as the [loader](crate::loader) found
//! it: one listing per directory, the text of each source file, and which
//! directories are packages. Everything else is derived by queries, so that
//! editing a file's text never recomputes the module tree, and adding a file
//! that isn't a source file stops at the tree.

use crate::ParseFile;
use crate::manifest::{self, Manifest, closest};
use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::{Db, Input, Query, StableHash, StableHasher, stable_hash_fields};
use std::fmt;
use std::rc::Rc;
use syntax::{Element, SyntaxKind};

/// An absolute path with `/` separators, as a database key.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VPath(Rc<str>);

impl VPath {
    /// Wraps a path. Backslashes become `/`, and a final `/` is removed.
    pub fn new(path: &str) -> VPath {
        let p = path.replace('\\', "/");
        let p = if p.len() > 1 {
            p.trim_end_matches('/')
        } else {
            &p
        };
        VPath(p.into())
    }

    /// `self/name`, where `name` may contain `/`.
    pub fn join(&self, name: &str) -> VPath {
        if name.is_empty() {
            self.clone()
        } else {
            VPath::new(&format!("{}/{name}", self.0))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for VPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", &*self.0)
    }
}

impl StableHash for VPath {
    fn stable_hash(&self, h: &mut StableHasher) {
        self.0.stable_hash(h);
    }
}

/// One file of a directory listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    pub name: Rc<str>,
    /// Set for the files the compiler reads: `.tsr` files and `tsootr.toml`.
    pub file: Option<FileId>,
}

/// The contents of a directory, sorted by name.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct DirListing {
    pub dirs: Vec<Rc<str>>,
    pub files: Vec<FileEntry>,
}

impl DirListing {
    pub fn file(&self, name: &str) -> Option<&FileEntry> {
        self.files.iter().find(|f| &*f.name == name)
    }
}

stable_hash_fields!(FileEntry { name, file });
stable_hash_fields!(DirListing { dirs, files });

/// The packages of the build and the standard library.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Workspace {
    /// The directories of the packages being built, and after them those of
    /// the packages that they only use.
    pub packages: Vec<VPath>,
    /// How many of `packages` are only used.
    pub used: u32,
    /// The dependencies that were found, by package.
    pub links: Vec<Link>,
    /// The directory of the standard library's sources, if it was found.
    pub std: Option<VPath>,
}

stable_hash_fields!(Workspace {
    packages,
    used,
    links,
    std
});

impl Workspace {
    /// Whether the package `n` is only used by those being built. Its tests
    /// aren't part of the build.
    pub fn is_used(&self, n: u32) -> bool {
        n + self.used >= self.packages.len() as u32
    }

    fn link(&self, from: u32, name: &str) -> Option<&Link> {
        let mut all = self.links.iter();
        all.find(|l| l.from == from && *l.name == *name)
    }

    /// The packages on a way from `from` to `to`, with both, along what
    /// packages need outside their tests.
    pub fn way(&self, from: u32, to: u32) -> Option<Vec<u32>> {
        let mut ways = vec![vec![from]];
        let mut seen = vec![from];
        while let Some(way) = ways.pop() {
            let last = way[way.len() - 1];
            if last == to {
                return Some(way);
            }
            for l in self.links.iter().filter(|l| l.from == last && !l.dev) {
                if !seen.contains(&l.to) {
                    seen.push(l.to);
                    ways.push([way.clone(), vec![l.to]].concat());
                }
            }
        }
        None
    }
}

/// A dependency that is in a directory: the package `from` calls the package
/// `to` by `name`. Both are positions in [`Workspace::packages`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub from: u32,
    pub name: Rc<str>,
    pub to: u32,
    /// Only for the tests of `from`.
    pub dev: bool,
}

stable_hash_fields!(Link {
    from,
    name,
    to,
    dev
});

/// The listing of `dir`, or `None` if it doesn't exist or wasn't loaded.
pub fn dir_listing(db: &Db, dir: &VPath) -> Option<Rc<DirListing>> {
    db.try_input::<Dir>(dir).flatten()
}

/// Input: the listing of a directory, or `None` if it doesn't exist.
#[derive(Debug)]
pub struct Dir;
impl Input for Dir {
    type Key = VPath;
    type Value = Option<Rc<DirListing>>;
    const NAME: &'static str = "dir";
}

/// Input: the text of a file the compiler reads.
#[derive(Debug)]
pub struct FileText;
impl Input for FileText {
    type Key = FileId;
    type Value = Rc<str>;
    const NAME: &'static str = "file_text";
}

/// Input: whether a file is a block of code from the documentation, whose
/// statements may stand at the top level. Files not set aren't.
#[derive(Debug)]
pub struct DocBlock;
impl Input for DocBlock {
    type Key = FileId;
    type Value = bool;
    const NAME: &'static str = "doc_block";
}

/// Input: the packages of the build. Its key is `()`.
#[derive(Debug)]
pub struct WorkspaceInput;
impl Input for WorkspaceInput {
    type Key = ();
    type Value = Rc<Workspace>;
    const NAME: &'static str = "workspace";
}

/// A package: the standard library or one of the workspace's packages, by
/// its position in [`Workspace::packages`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Pkg {
    Std,
    Local(u32),
}

impl StableHash for Pkg {
    fn stable_hash(&self, h: &mut StableHasher) {
        match self {
            Pkg::Std => h.write_u64(0),
            Pkg::Local(i) => {
                h.write_u64(1);
                i.stable_hash(h);
            }
        }
    }
}

/// A package's `tsootr.toml`, read and checked.
#[derive(Clone, Debug, PartialEq)]
pub struct LoadedManifest {
    pub file: Option<FileId>,
    pub manifest: Manifest,
    /// `E1204` errors; empty when the manifest is valid.
    pub diagnostics: Vec<Diagnostic>,
}

stable_hash_fields!(LoadedManifest {
    file,
    manifest,
    diagnostics
});

/// Query: the manifest of local package `n`.
#[derive(Debug)]
pub struct PackageManifest;
impl Query for PackageManifest {
    type Key = u32;
    type Value = Rc<LoadedManifest>;
    const NAME: &'static str = "package_manifest";
    const VIEWS: bool = false;

    fn execute(db: &Db, n: &u32) -> Self::Value {
        let ws = db.input::<WorkspaceInput>(&());
        let dir = ws.packages[*n as usize].clone();
        let file = dir_listing(db, &dir).and_then(|l| l.file("tsootr.toml").and_then(|f| f.file));
        let Some(file) = file else {
            return Rc::new(LoadedManifest {
                file: None,
                manifest: Manifest::default(),
                diagnostics: vec![Diagnostic::new(
                    base::diag::Severity::Error,
                    Some(base::diag::DiagId::Code(codes::E1204)),
                    None,
                    format!("{} has no `tsootr.toml`", dir.as_str()),
                )],
            });
        };
        let text = db.input::<FileText>(&file);
        let (manifest, mut diagnostics) = manifest::parse(&text, file);
        for bin in &manifest.bins {
            let (parent, name) = match bin.main.rsplit_once('/') {
                Some((p, n)) => (p, n),
                None => ("", bin.main.as_str()),
            };
            let exists = dir_listing(db, &dir.join(parent)).is_some_and(|l| l.file(name).is_some());
            if exists && !declares_main(db, &dir.join(parent), name) {
                let msg = format!("`{}` declares no function `main`", bin.main);
                diagnostics.push(
                    Diagnostic::error(codes::E1204, bin.main_span, msg)
                        .help(format!("the binary `{}` starts with it", bin.name)),
                );
            }
            if !exists {
                diagnostics.push(
                    Diagnostic::error(
                        codes::E1204,
                        bin.main_span,
                        format!(
                            "`main` of binary `{}`: file `{}` doesn't exist",
                            bin.name, bin.main
                        ),
                    )
                    .help("`main` is relative to the directory of `tsootr.toml`"),
                );
            }
        }
        for d in &manifest.dependencies {
            // What a used package needs for its tests isn't loaded.
            if !(d.dev && ws.is_used(*n)) {
                diagnostics.extend(dependency_error(db, &ws, *n, d));
            }
        }
        if !ws.is_used(*n) {
            system_permissions(db, &ws, *n, &manifest, &mut diagnostics);
        }
        Rc::new(LoadedManifest {
            file: Some(file),
            manifest,
            diagnostics,
        })
    }
}

/// The `tsootr.toml` of another package. Not a query, because packages can
/// depend on each other by mistake.
fn manifest_of(db: &Db, dir: &VPath) -> Option<Manifest> {
    let file = dir_listing(db, dir)?.file("tsootr.toml")?.file?;
    Some(manifest::parse(&db.input::<FileText>(&file), file).0)
}

/// The name and the version that a package gives itself.
fn name_and_version(db: &Db, dir: &VPath) -> Option<(String, String)> {
    let p = manifest_of(db, dir)?.package?;
    Some((p.name, p.version))
}

/// The package `n`, which is built, names every package with system code
/// that it depends on (`E1901`), and no other name (`E1204`).
fn system_permissions(db: &Db, ws: &Workspace, n: u32, m: &Manifest, out: &mut Vec<Diagnostic>) {
    let me = m.package.as_ref().map_or("", |p| &p.name);
    // Each package that `n` needs, with the names on the way to it.
    let mut found: Vec<(u32, Vec<String>)> = vec![(n, vec![me.to_string()])];
    // Whether every package that is needed is there.
    let mut complete = true;
    let mut missing: Vec<Vec<String>> = Vec::new();
    let mut next = 0;
    while next < found.len() {
        let (at, way) = found[next].clone();
        next += 1;
        let other = (at != n).then(|| manifest_of(db, &ws.packages[at as usize]));
        let of = match &other {
            None => m,
            Some(Some(of)) => of,
            Some(None) => {
                complete = false;
                continue;
            }
        };
        let name = &way[way.len() - 1];
        if of.system_code && at != n && !m.system_allow.iter().any(|a| a.0 == *name) {
            missing.push(way.clone());
        }
        for d in of.dependencies.iter().filter(|d| at == n || !d.dev) {
            match ws.link(at, &d.name) {
                Some(l) if found.iter().any(|f| f.0 == l.to) => {}
                Some(l) => found.push((l.to, [way.clone(), vec![d.name.clone()]].concat())),
                None => complete = false,
            }
        }
    }
    let names = m.system_allow.iter().map(|a| &a.0);
    let names = names.chain(missing.iter().filter_map(|w| w.last()));
    let names: Vec<String> = names.map(|a| format!("\"{a}\"")).collect();
    let help = format!(
        "after a review, write `allow = [{}]` in the section `[system]`",
        names.join(", ")
    );
    for way in &missing {
        let first = m.dependencies.iter().find(|d| d.name == way[1]);
        let span = first.map(|d| d.span).expect("the way starts here");
        let name = &way[way.len() - 1];
        let msg = format!("`{name}` contains system code, and `{me}` doesn't allow it");
        let mut d = Diagnostic::error(codes::E1901, span, msg).help(help.clone());
        if way.len() > 2 {
            let way: Vec<String> = way.iter().map(|w| format!("`{w}`")).collect();
            d = d.note(way.join(" needs "));
        }
        out.push(d);
    }
    for (name, span) in m.system_allow.iter().filter(|_| complete) {
        if !found[1..].iter().any(|f| f.1.last() == Some(name)) {
            let msg = format!("`{me}` doesn't depend on `{name}`");
            let help = "`allow` names packages that this one uses, also through others";
            out.push(Diagnostic::error(codes::E1204, *span, msg).help(help));
        }
    }
}

/// What is wrong with a dependency of the package `n` that has a `path`.
fn dependency_error(
    db: &Db,
    ws: &Workspace,
    n: u32,
    d: &manifest::Dependency,
) -> Option<Diagnostic> {
    let path = d.path.as_ref()?;
    let error = |msg: String| Diagnostic::error(codes::E1204, d.span, msg);
    let Some(link) = ws.link(n, &d.name) else {
        return Some(
            error(format!("there is no package in the directory `{path}`"))
                .help("`path` is the directory of a `tsootr.toml`, relative to this one"),
        );
    };
    let named = |n: u32| name_and_version(db, &ws.packages[n as usize]);
    // Its own `tsootr.toml` has an error, which is reported there.
    let (name, version) = named(link.to)?;
    if name != d.name {
        return Some(
            error(format!("the package in `{path}` has the name `{name}`"))
                .help(format!("write `\"{name}\"` instead of `\"{}\"`", d.name)),
        );
    }
    if let Some(r) = &d.requirement
        && !manifest::accepts(r, &version)
    {
        return Some(error(format!(
            "`{name}` in `{path}` has the version {version}, and `{r}` doesn't accept it"
        )));
    }
    if !d.dev
        && let Some(way) = ws.way(link.to, n)
    {
        let names = std::iter::once(n).chain(way);
        let names: Vec<String> = names
            .map(|n| format!("`{}`", named(n).map_or("?".into(), |p| p.0)))
            .collect();
        return Some(
            error("packages can't depend on each other".into()).note(names.join(" needs ")),
        );
    }
    let mut others = 0..ws.packages.len() as u32;
    let other = others.find(|o| *o != link.to && named(*o).is_some_and(|p| p.0 == name))?;
    let (a, b) = (&ws.packages[link.to as usize], &ws.packages[other as usize]);
    Some(
        error(format!(
            "this build has two packages with the name `{name}`"
        ))
        .note(format!("they are in `{}` and `{}`", a.as_str(), b.as_str())),
    )
}

fn declares_main(db: &Db, dir: &VPath, name: &str) -> bool {
    let listing = dir_listing(db, dir);
    let Some(file) = listing.and_then(|l| l.file(name).and_then(|f| f.file)) else {
        // Not a `.tsr` file.
        return false;
    };
    let parsed = db.get::<ParseFile>(&file);
    // What the parser couldn't read may have been `main`.
    !parsed.parse.errors.is_empty()
        || parsed.parse.root().child_nodes().any(|n| {
            n.kind() == SyntaxKind::FN_DECL
                && n.children()
                    .find_map(|c| match c {
                        Element::Token(t) if t.kind() == SyntaxKind::IDENT => Some(t.text()),
                        _ => None,
                    })
                    .is_some_and(|name| name == "main")
        })
}

/// A module: a directory that contains `.tsr` files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Module {
    /// The path below the package's root module: `""` for the root,
    /// `"billing/invoice"` for `src/billing/invoice/`.
    pub path: Rc<str>,
    pub dir: VPath,
    /// The files compiled in every build, sorted by name.
    pub files: Vec<FileId>,
    /// The `*_test.tsr` files, compiled only with tests.
    pub test_files: Vec<FileId>,
}

impl Module {
    /// Whether it is in the directory `tests/` of the package. No import can
    /// name it, and it sees only what is `export`.
    pub fn is_outside(&self) -> bool {
        self.path
            .strip_prefix(TESTS)
            .is_some_and(|p| p.is_empty() || p.starts_with('/'))
    }
}

/// The path of the module of the files in `tests/`.
const TESTS: &str = "../tests";

/// The modules of a package, sorted by path.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ModuleTree {
    pub modules: Vec<Module>,
}

impl ModuleTree {
    /// The module at `path` (`""` for the root module).
    pub fn find(&self, path: &str) -> Option<u32> {
        self.modules
            .binary_search_by(|m| (*m.path).cmp(path))
            .ok()
            .map(|i| i as u32)
    }
}

stable_hash_fields!(Module {
    path,
    dir,
    files,
    test_files
});
stable_hash_fields!(ModuleTree { modules });

/// Query: the modules of a package. A local package's modules are under its
/// `src/` directory; the standard library's are directly in its directory.
#[derive(Debug)]
pub struct Modules;
impl Query for Modules {
    type Key = Pkg;
    type Value = Rc<ModuleTree>;
    const NAME: &'static str = "modules";
    const VIEWS: bool = false;

    fn execute(db: &Db, pkg: &Pkg) -> Self::Value {
        let ws = db.input::<WorkspaceInput>(&());
        let root = match pkg {
            Pkg::Std => ws.std.clone(),
            Pkg::Local(n) => Some(ws.packages[*n as usize].join("src")),
        };
        let mut tree = ModuleTree::default();
        if let Some(root) = root {
            collect(db, &root, String::new(), &mut tree.modules);
        }
        if let Pkg::Local(n) = pkg
            && ws.is_used(*n)
        {
            tree.modules.retain(|m| !m.files.is_empty());
            for m in &mut tree.modules {
                m.test_files.clear();
            }
        } else if let Pkg::Local(n) = pkg {
            let dir = &ws.packages[*n as usize];
            for bin in &db.get::<PackageManifest>(n).manifest.bins {
                bin_module(db, dir, &bin.main, &mut tree.modules);
            }
            test_modules(db, &dir.join("tests"), TESTS.to_string(), &mut tree.modules);
        }
        tree.modules.sort_by(|a, b| a.path.cmp(&b.path));
        Rc::new(tree)
    }
}

/// The modules of the directory `tests/`, whose files are all for tests. A
/// directory in it that has a `tsootr.toml` is another package.
fn test_modules(db: &Db, dir: &VPath, path: String, out: &mut Vec<Module>) {
    let Some(listing) = dir_listing(db, dir) else {
        return;
    };
    if listing.file("tsootr.toml").is_some() || out.iter().any(|m| m.dir == *dir) {
        return;
    }
    let source = |f: &FileEntry| f.file.filter(|_| f.name.ends_with(".tsr"));
    let test_files: Vec<FileId> = listing.files.iter().filter_map(source).collect();
    if !test_files.is_empty() {
        out.push(Module {
            path: path.as_str().into(),
            dir: dir.clone(),
            files: Vec::new(),
            test_files,
        });
    }
    for d in listing.dirs.iter().filter(|d| !d.starts_with('.')) {
        test_modules(db, &dir.join(d), format!("{path}/{d}"), out);
    }
}

/// The module of a binary whose `main` isn't under `src/`: the files next to
/// it. Its path starts with `..`, which no import can name.
fn bin_module(db: &Db, package: &VPath, main: &str, out: &mut Vec<Module>) {
    let parent = main.rsplit_once('/').map_or("", |(p, _)| p);
    let dir = package.join(parent);
    if parent == "src" || parent.starts_with("src/") || out.iter().any(|m| m.dir == dir) {
        return;
    }
    let path = match parent {
        "" => "..".to_string(),
        _ => format!("../{parent}"),
    };
    let mut found = Vec::new();
    collect(db, &dir, path.clone(), &mut found);
    out.extend(found.into_iter().find(|m| *m.path == *path));
}

fn collect(db: &Db, dir: &VPath, path: String, out: &mut Vec<Module>) {
    let Some(listing) = dir_listing(db, dir) else {
        return;
    };
    let (mut files, mut test_files) = (Vec::new(), Vec::new());
    for f in &listing.files {
        if let (Some(id), Some(stem)) = (f.file, f.name.strip_suffix(".tsr")) {
            if stem.ends_with("_test") {
                test_files.push(id);
            } else {
                files.push(id);
            }
        }
    }
    if !files.is_empty() || !test_files.is_empty() {
        out.push(Module {
            path: path.as_str().into(),
            dir: dir.clone(),
            files,
            test_files,
        });
    }
    for d in &listing.dirs {
        if d.starts_with('.') {
            continue;
        }
        let sub = if path.is_empty() {
            d.to_string()
        } else {
            format!("{path}/{d}")
        };
        collect(db, &dir.join(d), sub, out);
    }
}

/// What an import path refers to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModuleRef {
    /// A module of the standard library or of a workspace package, by its
    /// position in that package's [`ModuleTree`].
    Module { pkg: Pkg, module: u32 },
    /// A module of a dependency whose code isn't there: only those with a
    /// `path` are loaded. An import of it is an error.
    External {
        package: Rc<str>,
        path: Rc<str>,
        dev: bool,
    },
}

/// Why an import path refers to nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathError {
    /// `E1205`: the first segment is neither `std`, `~` nor a dependency.
    UnknownPackage { name: Rc<str> },
    /// `E1201`: the package's own name instead of `~`.
    OwnName { suggestion: Rc<str> },
    /// `E1206`: no module there.
    NoModule {
        shown: Rc<str>,
        suggestion: Option<Rc<str>>,
    },
    /// The standard library's sources weren't found.
    NoStd,
    /// The dependency isn't at its `path`, which is an error in `tsootr.toml`.
    NoCode,
}

impl StableHash for ModuleRef {
    fn stable_hash(&self, h: &mut StableHasher) {
        match self {
            ModuleRef::Module { pkg, module } => {
                h.write_u64(0);
                pkg.stable_hash(h);
                module.stable_hash(h);
            }
            ModuleRef::External { package, path, dev } => {
                h.write_u64(1);
                package.stable_hash(h);
                path.stable_hash(h);
                dev.stable_hash(h);
            }
        }
    }
}

impl StableHash for PathError {
    fn stable_hash(&self, h: &mut StableHasher) {
        match self {
            PathError::UnknownPackage { name } => {
                h.write_u64(0);
                name.stable_hash(h);
            }
            PathError::OwnName { suggestion } => {
                h.write_u64(1);
                suggestion.stable_hash(h);
            }
            PathError::NoModule { shown, suggestion } => {
                h.write_u64(2);
                shown.stable_hash(h);
                suggestion.stable_hash(h);
            }
            PathError::NoStd => h.write_u64(3),
            PathError::NoCode => h.write_u64(4),
        }
    }
}

impl PathError {
    /// The error, reported at the import path's `span`.
    pub fn diagnostic(&self, span: Span) -> Diagnostic {
        match self {
            PathError::UnknownPackage { name } => Diagnostic::error(
                codes::E1205,
                span,
                format!("no package `{name}` in the dependencies of this package"),
            )
            .help("add it to `[dependencies]` in `tsootr.toml`"),
            PathError::OwnName { suggestion } => Diagnostic::error(
                codes::E1201,
                span,
                "a package imports its own modules with `~`",
            )
            .help(format!("write `{suggestion}`"))
            .fix(
                format!("write `{suggestion}`"),
                span,
                suggestion.to_string(),
            ),
            PathError::NoModule { shown, suggestion } => {
                let place = if shown.starts_with("std/") {
                    "in the standard library"
                } else if shown.starts_with('~') {
                    "in this package"
                } else {
                    "in that package"
                };
                let d =
                    Diagnostic::error(codes::E1206, span, format!("no module `{shown}` {place}"));
                match suggestion {
                    _ if **shown == *"std/http" => {
                        d.help("`std/http` is `std/net/http` since version 0.0.3")
                    }
                    Some(s) => d.help(format!("did you mean `{s}`?")),
                    None => d,
                }
            }
            PathError::NoStd => Diagnostic::error(
                codes::E1206,
                span,
                "the standard library's sources weren't found",
            )
            .note("set `TSOOTR_STD` to the directory of the standard library"),
            // Left out next to the error in `tsootr.toml`.
            PathError::NoCode => {
                Diagnostic::error(codes::E1205, span, "the code of this package isn't there")
            }
        }
    }
}

/// Query: what the import path `path` means in a package. The path is
/// written as in the source, without spaces: `~/links`, `std/sql/sqlite`,
/// `github.com/acme/stripe`. Inside the standard library, `~` and `std` both
/// name the standard library, which has no dependencies.
#[derive(Debug)]
pub struct ResolvePath;
impl Query for ResolvePath {
    type Key = (Pkg, Rc<str>);
    type Value = Result<ModuleRef, PathError>;
    const NAME: &'static str = "resolve_path";
    const VIEWS: bool = false;

    fn execute(db: &Db, (pkg, path): &(Pkg, Rc<str>)) -> Self::Value {
        let segments: Vec<&str> = path.split('/').collect();
        let rest = |k: usize| segments[k..].join("/");
        let n = match pkg {
            Pkg::Std => {
                return match segments[0] {
                    "~" | "std" => in_tree(db, Pkg::Std, &rest(1), "std"),
                    first => Err(PathError::UnknownPackage { name: first.into() }),
                };
            }
            Pkg::Local(n) => n,
        };
        match segments[0] {
            "~" => in_tree(db, Pkg::Local(*n), &rest(1), "~"),
            "std" => {
                if db.input::<WorkspaceInput>(&()).std.is_none() {
                    return Err(PathError::NoStd);
                }
                in_tree(db, Pkg::Std, &rest(1), "std")
            }
            _ => {
                let loaded = db.get::<PackageManifest>(n);
                let m = &loaded.manifest;
                let own = m.package.as_ref().map(|p| p.name.as_str()).unwrap_or("");
                let own_len = prefix_len(&segments, own);
                if own_len > 0 {
                    let tail = rest(own_len);
                    let suggestion = if tail.is_empty() {
                        "~".to_string()
                    } else {
                        format!("~/{tail}")
                    };
                    return Err(PathError::OwnName {
                        suggestion: suggestion.into(),
                    });
                }
                match dependency_of(m, &segments) {
                    Some((k, d)) if d.path.is_some() => {
                        let ws = db.input::<WorkspaceInput>(&());
                        match ws.link(*n, &d.name) {
                            Some(l) => in_tree(db, Pkg::Local(l.to), &rest(k), &d.name),
                            None => Err(PathError::NoCode),
                        }
                    }
                    Some((k, d)) => Ok(ModuleRef::External {
                        package: d.name.as_str().into(),
                        path: rest(k).into(),
                        dev: d.dev,
                    }),
                    None => Err(PathError::UnknownPackage { name: path.clone() }),
                }
            }
        }
    }
}

/// The dependency that an import path begins with, and how many segments its
/// name has. One for all code goes before one for tests.
fn dependency_of<'a>(
    m: &'a Manifest,
    segments: &[&str],
) -> Option<(usize, &'a manifest::Dependency)> {
    let all = m.dependencies.iter();
    all.map(|d| (prefix_len(segments, &d.name), d))
        .filter(|(k, _)| *k > 0)
        .max_by_key(|(k, d)| (*k, !d.dev))
}

/// `E1205`: a file that isn't a test imports what is only for tests.
pub(crate) fn only_for_tests(db: &Db, pkg: Pkg, path: &str, span: Span) -> Option<Diagnostic> {
    let Pkg::Local(n) = pkg else { return None };
    let segments: Vec<&str> = path.split('/').collect();
    if matches!(segments[0], "~" | "std") {
        return None;
    }
    let loaded = db.get::<PackageManifest>(&n);
    let (_, d) = dependency_of(&loaded.manifest, &segments).filter(|(_, d)| d.dev)?;
    let msg = format!("only tests can import `{}`", d.name);
    let help = "it is in `[dev-dependencies]`: move it to `[dependencies]` in `tsootr.toml`";
    Some(Diagnostic::error(codes::E1205, span, msg).help(help))
}

/// How many segments of `segments` the package name `name` covers, or 0.
fn prefix_len(segments: &[&str], name: &str) -> usize {
    if name.is_empty() {
        return 0;
    }
    let parts: Vec<&str> = name.split('/').collect();
    if segments.len() >= parts.len() && segments[..parts.len()] == parts[..] {
        parts.len()
    } else {
        0
    }
}

fn in_tree(db: &Db, pkg: Pkg, path: &str, prefix: &str) -> Result<ModuleRef, PathError> {
    let tree = db.get::<Modules>(&pkg);
    let shown = |p: &str| {
        if p.is_empty() {
            prefix.to_string()
        } else {
            format!("{prefix}/{p}")
        }
    };
    match tree.find(path) {
        Some(module) => Ok(ModuleRef::Module { pkg, module }),
        None => Err(PathError::NoModule {
            shown: shown(path).into(),
            suggestion: closest(path, tree.modules.iter().map(|m| &*m.path))
                .map(|p| shown(p).into()),
        }),
    }
}
