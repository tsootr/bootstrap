//! Packages, manifests and modules: what the import paths of a program refer
//! to.
//!
//! - [`toml`]: a TOML reader for `tsootr.toml`.
//! - [`manifest`]: the fields of `tsootr.toml` and their checks (`E1204`).
//! - [`package`]: the database inputs that describe the files, and the
//!   queries for manifests, module trees and import paths (`E1201`, `E1205`,
//!   `E1206`).
//! - [`items`]: the item headers and imports of each file, and the items of
//!   each module (`E1210`).
//! - [`imports`]: the scope of each file, with the checks of imports and
//!   visibility (`E1202`, `E1207`–`E1211`), and import cycles.
//! - [`prelude`]: the names every file can use without an import.
//! - [`embed`]: the files that `comptime.embed_file` puts into a program.
//! - [`loader`]: reads a package from disk into those inputs.
//!
//! The rules are in `https://github.com/tsootr/reference/blob/main/modules.md` and `https://github.com/tsootr/reference/blob/main/cli.md`.
//! Dependencies with a `path` are loaded with the package that needs them. The
//! others can't be downloaded yet, so an import of one is an error.

pub mod embed;
pub mod generated;
pub mod imports;
pub mod items;
pub mod lints;
pub mod loader;
pub mod manifest;
pub mod package;
pub mod prelude;
pub mod toml;

pub use imports::{
    Binding, Bound, FileOwners, FileScope, FileScopeQuery, ImportCycles, ModuleImports, Owner,
    PackageDiagnostics, UnusedImports, module_errors, unused_imports,
};
pub use items::{
    FileItems, FileItemsQuery, ImportDecl, ItemDecl, ItemKind, ModuleItems, ModuleScope, NamesUsed,
    ParseFile, SyntaxErrors, Vis,
};
pub use package::{
    Dir, DirListing, DocBlock, FileEntry, FileText, LoadedManifest, Module, ModuleRef, ModuleTree,
    Modules, PackageManifest, PathError, Pkg, ResolvePath, VPath, Workspace, WorkspaceInput,
};
