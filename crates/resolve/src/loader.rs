//! Reads packages from disk into the database's inputs.
//!
//! The loader is the only part of `resolve` that touches the file system. It
//! walks each package directory, records one [`Dir`] listing per directory,
//! adds every `.tsr` file and `tsootr.toml` to the [`SourceMap`] and sets its
//! [`FileText`]. Queries then work from these inputs alone.

use crate::embed::{self, EmbeddedFile};
use crate::items::ParseFile;
use crate::manifest;
use crate::package::{Dir, DirListing, FileEntry, FileText, VPath, Workspace, WorkspaceInput};
use base::diag::Diagnostic;
use base::source::{FileId, SourceMap};
use db::Db;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// The directory containing `tsootr.toml`, starting at `start` and going up.
pub fn find_package_root(start: &Path) -> Option<PathBuf> {
    let start = std::path::absolute(start).ok()?;
    start
        .ancestors()
        .find(|d| d.join("tsootr.toml").is_file())
        .map(Path::to_path_buf)
}

/// Where the standard library's sources come from.
#[derive(Clone, Copy, Debug)]
pub enum StdSource<'a> {
    /// Not loaded: every `std/` import is an error.
    Missing,
    /// A directory.
    Dir(&'a Path),
    /// The one that the same database loaded before. Nothing is read again.
    Loaded,
    /// Files held in memory, as `(path, text)` with `/` separators, such as
    /// `("prelude/list.tsr", "…")`. The `tsootr` binary carries the library
    /// this way, so it needs no other file.
    Files(&'a [(&'a str, &'a str)]),
}

/// The directory name that stands for [`StdSource::Files`] in the database.
/// Every directory on disk is absolute, so it can't be one of them.
const EMBEDDED_STD: &str = "std";

/// What [`load`] found.
#[derive(Debug)]
pub struct Loaded {
    /// The package directories, in the order of [`Workspace::packages`].
    pub packages: Vec<PathBuf>,
    /// The errors in the `tsootr.toml` of a workspace that is no package. Those
    /// of a package are in its [`crate::PackageManifest`].
    pub diagnostics: Vec<Diagnostic>,
}

/// Loads the package or workspace at `root` and the standard library at
/// `std`, and sets the inputs of `db`. Paths shown in diagnostics are
/// relative to `shown_from` when the files are below it.
pub fn load(
    db: &mut Db,
    sources: &mut SourceMap,
    root: &Path,
    std: Option<&Path>,
    shown_from: &Path,
) -> io::Result<Loaded> {
    let std = std.map_or(StdSource::Missing, StdSource::Dir);
    load_with(db, sources, root, std, shown_from)
}

/// [`load`], with the standard library from any [`StdSource`].
pub fn load_with(
    db: &mut Db,
    sources: &mut SourceMap,
    root: &Path,
    std: StdSource,
    shown_from: &Path,
) -> io::Result<Loaded> {
    let root = std::path::absolute(root)?;
    let mut l = Loader {
        db,
        sources,
        shown_from: std::path::absolute(shown_from)?,
        read: Vec::new(),
    };
    l.walk(&root)?;

    let mut packages = Vec::new();
    let listing = l.db.try_input::<Dir>(&vpath(&root)).flatten();
    let file = listing.and_then(|d| d.file("tsootr.toml").and_then(|f| f.file));
    let (m, mut diagnostics) = match file {
        Some(file) => manifest::parse(&l.db.input::<FileText>(&file), file),
        None => Default::default(),
    };
    if m.package.is_some() || m.workspace.is_none() {
        packages.push(root.clone());
        diagnostics.clear();
    }
    for member in m.workspace.iter().flatten() {
        for dir in expand_member(&root, member) {
            if !packages.contains(&dir) {
                packages.push(dir);
            }
        }
    }
    // Members outside the root directory weren't walked with it.
    for p in &packages {
        if !p.starts_with(&root) {
            l.walk(p)?;
        }
    }
    l.embedded(&packages);
    let std = l.std(std)?;
    let ws = Workspace {
        packages: packages.iter().map(|p| vpath(p)).collect(),
        std,
    };
    l.db.set::<WorkspaceInput>((), Rc::new(ws));
    Ok(Loaded {
        packages,
        diagnostics,
    })
}

/// Loads one source file as a package of its own, whose root module holds
/// only that file. This is how a file outside any package is compiled.
pub fn load_file(
    db: &mut Db,
    sources: &mut SourceMap,
    file: &Path,
    std: StdSource,
    shown_from: &Path,
) -> io::Result<Loaded> {
    let file = std::path::absolute(file)?;
    let mut l = Loader {
        db,
        sources,
        shown_from: std::path::absolute(shown_from)?,
        read: Vec::new(),
    };
    let source = l.read(&file)?;
    let manifest = l.add(
        "tsootr.toml".into(),
        "[package]\nname = \"main\"\nversion = \"0.0.0\"\nedition = \"2026\"\n".into(),
    );
    // The package's directory is the path of the file itself, which can't
    // also be a directory.
    let root = vpath(&file);
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let entry = |name: &str, file| FileEntry {
        name: name.into(),
        file: Some(file),
    };
    l.db.set::<Dir>(
        root.join("src"),
        Some(Rc::new(DirListing {
            dirs: Vec::new(),
            files: vec![entry(&name, source)],
        })),
    );
    l.db.set::<Dir>(
        root.clone(),
        Some(Rc::new(DirListing {
            dirs: vec!["src".into()],
            files: vec![entry("tsootr.toml", manifest)],
        })),
    );
    l.embedded(file.parent().map(Path::to_path_buf).as_slice());
    let std = l.std(std)?;
    let ws = Workspace {
        packages: vec![root],
        std,
    };
    l.db.set::<WorkspaceInput>((), Rc::new(ws));
    Ok(Loaded {
        packages: vec![file],
        diagnostics: Vec::new(),
    })
}

/// `services/*` is every directory of `services` that has a `tsootr.toml`.
fn expand_member(root: &Path, member: &str) -> Vec<PathBuf> {
    match member.strip_suffix("/*") {
        Some(parent) => {
            let mut dirs: Vec<PathBuf> = std::fs::read_dir(root.join(parent))
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.join("tsootr.toml").is_file())
                .collect();
            dirs.sort();
            dirs
        }
        None => vec![root.join(member)],
    }
}

fn vpath(p: &Path) -> VPath {
    VPath::new(&p.to_string_lossy())
}

struct Loader<'a> {
    db: &'a mut Db,
    sources: &'a mut SourceMap,
    shown_from: PathBuf,
    /// The source files read, with their places on disk.
    read: Vec<(FileId, PathBuf)>,
}

/// An error that names the file or directory it is about.
fn at(path: &Path, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("cannot read `{}`: {e}", path.display()))
}

impl Loader<'_> {
    fn add(&mut self, shown: String, text: String) -> FileId {
        let id = self.sources.add(shown, text.clone());
        self.db.set::<FileText>(id, text.into());
        id
    }

    fn read(&mut self, path: &Path) -> io::Result<FileId> {
        let text = std::fs::read_to_string(path).map_err(|e| at(path, e))?;
        let shown = path
            .strip_prefix(&self.shown_from)
            .unwrap_or(path)
            .to_string_lossy()
            .into_owned();
        let id = self.add(shown, text);
        self.read.push((id, path.to_path_buf()));
        Ok(id)
    }

    /// Reads the files that the sources of `packages` embed. A package inside
    /// the directory of another one has only its own files.
    fn embedded(&mut self, packages: &[PathBuf]) {
        for (file, path) in std::mem::take(&mut self.read) {
            let owner = packages.iter().filter(|p| path.starts_with(p));
            let Some(package) = owner.max_by_key(|p| p.as_os_str().len()) else {
                continue;
            };
            if !self.db.input::<FileText>(&file).contains("embed_") {
                continue;
            }
            let parsed = self.db.get::<ParseFile>(&file);
            for path in embed::paths(parsed.parse.root()) {
                let contents = embed::read(package, &path);
                self.db.set::<EmbeddedFile>((file, path), Rc::new(contents));
            }
        }
    }

    /// Loads the standard library; returns its directory.
    fn std(&mut self, std: StdSource) -> io::Result<Option<VPath>> {
        match std {
            StdSource::Missing => Ok(None),
            StdSource::Dir(dir) => {
                let dir = std::path::absolute(dir)?;
                self.walk(&dir)?;
                Ok(Some(vpath(&dir)))
            }
            StdSource::Loaded => {
                let before = self.db.try_input::<WorkspaceInput>(&());
                Ok(before.and_then(|ws| ws.std.clone()))
            }
            StdSource::Files(files) => {
                let root = VPath::new(EMBEDDED_STD);
                let mut dirs: BTreeMap<String, DirListing> = BTreeMap::new();
                dirs.insert(String::new(), DirListing::default());
                for (path, text) in files {
                    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
                    let id = self.add(format!("{EMBEDDED_STD}/{path}"), text.to_string());
                    // Every directory above the file is listed in its parent.
                    let mut below = dir;
                    while !below.is_empty() {
                        let (parent, last) = below.rsplit_once('/').unwrap_or(("", below));
                        dirs.entry(below.to_string()).or_default();
                        let up = dirs.entry(parent.to_string()).or_default();
                        if !up.dirs.iter().any(|d| &**d == last) {
                            up.dirs.push(last.into());
                        }
                        below = parent;
                    }
                    dirs.entry(dir.to_string())
                        .or_default()
                        .files
                        .push(FileEntry {
                            name: name.into(),
                            file: Some(id),
                        });
                }
                for (dir, mut listing) in dirs {
                    listing.dirs.sort();
                    listing.files.sort_by(|a, b| a.name.cmp(&b.name));
                    self.db.set::<Dir>(root.join(&dir), Some(Rc::new(listing)));
                }
                Ok(Some(root))
            }
        }
    }

    /// Records `dir` and everything below it, except hidden directories and
    /// build output (`target` in the directory of a package).
    fn walk(&mut self, dir: &Path) -> io::Result<()> {
        let mut dirs = Vec::new();
        let mut files = Vec::new();
        for entry in std::fs::read_dir(dir).map_err(|e| at(dir, e))? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let ty = entry.file_type()?;
            if ty.is_dir() {
                dirs.push(name);
            } else {
                files.push(name);
            }
        }
        dirs.sort();
        files.sort();
        let mut listing = DirListing::default();
        for name in &files {
            let path = dir.join(name);
            let file = if name.ends_with(".tsr") || name == "tsootr.toml" {
                Some(self.read(&path)?)
            } else {
                None
            };
            listing.files.push(FileEntry {
                name: name.as_str().into(),
                file,
            });
        }
        // Hidden directories and build output aren't part of any package. A
        // module can have the name `target`.
        let is_package = files.iter().any(|f| f == "tsootr.toml");
        dirs.retain(|d| !d.starts_with('.') && !(is_package && d == "target"));
        listing.dirs = dirs.iter().map(|d| d.as_str().into()).collect();
        self.db.set::<Dir>(vpath(dir), Some(Rc::new(listing)));
        for d in &dirs {
            self.walk(&dir.join(d))?;
        }
        Ok(())
    }
}
