//! The documentation corpus: every code block of `docs/` and `examples/`.
//!
//! The rules come from `docs/internals/specs/doc-tests.md`. This crate finds
//! the blocks, classifies them (run, `no_run`, `compile_fail`, `fragment`,
//! `file=`), strips hidden lines, reads the expected `// Output:` lines, and
//! checks everything that can be checked without a compiler:
//!
//! - every `tsootr` info string is valid;
//! - every `compile_fail` block names documented error codes;
//! - every `file=` block appears, unchanged, in its project's file;
//! - every fixture belongs to a page;
//! - every link names a file that exists ([`links`]).
//!
//! Each phase of the compiler tests itself against this list.

pub mod links;
mod markdown;
pub mod rules;

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

pub use markdown::extract_blocks;

/// What a block is checked for.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Kind {
    /// ` ```tsootr `: compiled and run.
    Run,
    /// ` ```tsootr no_run `: compiled only.
    NoRun,
    /// ` ```tsootr compile_fail E0301 `: must fail with one of the codes.
    CompileFail(Vec<String>),
    /// ` ```tsootr fragment `: not compiled.
    Fragment,
    /// ` ```lang file=path `: part of a file of the page's project.
    ProjectFile(String),
    /// Any other language: not checked.
    Other,
}

impl Kind {
    /// Whether the block is compiled on its own (run, `no_run`, `compile_fail`).
    pub fn is_compiled(&self) -> bool {
        matches!(self, Kind::Run | Kind::NoRun | Kind::CompileFail(_))
    }
}

/// Where a page comes from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Origin {
    /// A Markdown page.
    Markdown,
    /// The `///` doc comments of a source file.
    DocComment,
}

/// One fenced code block.
#[derive(Clone, Debug)]
pub struct Block {
    /// The 1-based line of the opening fence in its file.
    pub line: u32,
    /// The language, the first word of the info string.
    pub lang: String,
    /// The whole info string.
    pub info: String,
    pub kind: Kind,
    /// The text that is compiled: hidden lines included, without their `# `.
    pub source: String,
    /// The expected output lines, when the block has `// Output:`.
    pub output: Option<Vec<String>>,
    /// Problems found in the info string or the block.
    pub problems: Vec<String>,
}

/// A page and its blocks.
#[derive(Debug)]
pub struct Page {
    /// Relative to the repository root.
    pub path: PathBuf,
    pub origin: Origin,
    /// The project named by `<!-- project: … -->`, relative to the root.
    pub project: Option<PathBuf>,
    /// The fixture file next to the page, relative to the root.
    pub fixture: Option<PathBuf>,
    pub blocks: Vec<Block>,
}

/// Every page, source file and project under `docs/` and `examples/`.
#[derive(Debug)]
pub struct Corpus {
    pub root: PathBuf,
    pub pages: Vec<Page>,
    /// Every `.tsr` file, relative to the root.
    pub sources: Vec<PathBuf>,
    /// Every directory holding a `tsootr.toml`, relative to the root.
    pub projects: Vec<PathBuf>,
    /// Every fixture file, relative to the root.
    pub fixtures: Vec<PathBuf>,
}

/// A problem found in the corpus, with its position.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Problem {
    pub file: PathBuf,
    pub line: u32,
    pub message: String,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.file.display(), self.line, self.message)
    }
}

/// Block counts by kind.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Stats {
    pub pages: usize,
    pub run: usize,
    pub no_run: usize,
    pub compile_fail: usize,
    pub fragment: usize,
    pub project_file: usize,
    pub other: usize,
    pub sources: usize,
    pub source_lines: usize,
    pub projects: usize,
    pub fixtures: usize,
}

/// The pages of the standard library, in the submodule `lang`.
pub const STD_PAGES: &str = "lang/docs/std";

/// The repository root: the nearest ancestor of `start` with `docs/STYLE.md`.
pub fn find_root(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|p| p.join("docs/STYLE.md").is_file())
        .map(Path::to_path_buf)
}

/// The repository root of this source tree.
pub fn default_root() -> PathBuf {
    find_root(Path::new(env!("CARGO_MANIFEST_DIR"))).expect("repository root not found")
}

impl Corpus {
    /// Reads every page and source file under `root/docs` and `root/examples`,
    /// and the pages of the standard library.
    pub fn load(root: &Path) -> std::io::Result<Corpus> {
        Corpus::load_paths(root, &["docs".into(), "examples".into(), STD_PAGES.into()])
    }

    /// Reads the pages and the source files among `paths`: files and
    /// directories, relative to `root`.
    pub fn load_paths(root: &Path, paths: &[PathBuf]) -> std::io::Result<Corpus> {
        let mut files = Vec::new();
        for path in paths.iter().map(|p| root.join(p)) {
            if fs::metadata(&path)?.is_dir() {
                walk(&path, &mut files)?;
            } else {
                files.push(path);
            }
        }
        files.sort();
        files.dedup();
        let rel = |p: &Path| p.strip_prefix(root).unwrap_or(p).to_path_buf();

        let mut corpus = Corpus {
            root: root.to_path_buf(),
            pages: Vec::new(),
            sources: Vec::new(),
            projects: Vec::new(),
            fixtures: Vec::new(),
        };
        for path in &files {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name == "tsootr.toml" {
                corpus.projects.push(rel(path.parent().unwrap()));
                continue;
            }
            let ext = path.extension().and_then(|e| e.to_str());
            if ext == Some("tsr") {
                let in_fixtures =
                    path.parent().and_then(|p| p.file_name()) == Some("fixtures".as_ref());
                if in_fixtures {
                    corpus.fixtures.push(rel(path));
                } else {
                    corpus.sources.push(rel(path));
                }
                let text = fs::read_to_string(path)?;
                let blocks = markdown::extract_doc_comment_blocks(&text);
                if !blocks.is_empty() {
                    corpus.pages.push(Page {
                        path: rel(path),
                        origin: Origin::DocComment,
                        project: None,
                        fixture: None,
                        blocks,
                    });
                }
            } else if ext == Some("md") {
                let text = fs::read_to_string(path)?;
                let (mut blocks, project) = markdown::extract_page(&text);
                // The pages of the older reference don't change any more, so
                // their code has words that the language doesn't have now.
                if rel(path).starts_with(rules::REFERENCE) {
                    blocks.clear();
                }
                let stem = path.file_stem().unwrap();
                let fixture = path
                    .parent()
                    .unwrap()
                    .join("fixtures")
                    .join(stem)
                    .with_extension("tsr");
                corpus.pages.push(Page {
                    path: rel(path),
                    origin: Origin::Markdown,
                    project: project.map(PathBuf::from),
                    fixture: fixture.is_file().then(|| rel(&fixture)),
                    blocks,
                });
            }
        }
        Ok(corpus)
    }

    /// Counts pages, blocks and files.
    pub fn stats(&self) -> std::io::Result<Stats> {
        let mut s = Stats {
            pages: self.pages.len(),
            sources: self.sources.len(),
            projects: self.projects.len(),
            fixtures: self.fixtures.len(),
            ..Stats::default()
        };
        for b in self.pages.iter().flat_map(|p| &p.blocks) {
            match b.kind {
                Kind::Run => s.run += 1,
                Kind::NoRun => s.no_run += 1,
                Kind::CompileFail(_) => s.compile_fail += 1,
                Kind::Fragment => s.fragment += 1,
                Kind::ProjectFile(_) => s.project_file += 1,
                Kind::Other => s.other += 1,
            }
        }
        for f in &self.sources {
            s.source_lines += fs::read_to_string(self.root.join(f))?.lines().count();
        }
        Ok(s)
    }

    /// The problems of a page that can be found without compiling, each at
    /// the line of its block.
    pub fn page_problems(&self, page: &Page) -> Vec<Problem> {
        let mut problems = Vec::new();
        let mut report = |line: u32, message: String| {
            problems.push(Problem {
                file: page.path.clone(),
                line,
                message,
            });
        };
        if let Some(project) = &page.project
            && !self.root.join(project).join("tsootr.toml").is_file()
        {
            let msg = format!("project `{}` has no tsootr.toml", project.display());
            report(1, msg);
        }
        for b in &page.blocks {
            for p in &b.problems {
                report(b.line, p.clone());
            }
            match &b.kind {
                Kind::CompileFail(codes) => {
                    for c in codes {
                        if base::diag::Code::parse(c).is_none() {
                            let msg =
                                format!("`{c}` is not listed in docs/reference/diagnostics.md");
                            report(b.line, msg);
                        }
                    }
                }
                Kind::ProjectFile(file) => {
                    let Some(project) = &page.project else {
                        let msg = "`file=` block on a page without `<!-- project: … -->`";
                        report(b.line, msg.into());
                        continue;
                    };
                    let shown = project.join(file);
                    let found = match fs::read_to_string(self.root.join(&shown)) {
                        Err(_) => Err("the file doesn't exist".to_string()),
                        Ok(text) => appears_in(&b.source, &text),
                    };
                    if let Err(msg) = found {
                        report(b.line, format!("{}: {msg}", shown.display()));
                    }
                }
                _ => {}
            }
        }
        problems
    }

    /// Every problem that can be found without compiling.
    pub fn check(&self) -> Vec<Problem> {
        let mut problems = Vec::new();
        let mut report = |file: &Path, line: u32, message: String| {
            problems.push(Problem {
                file: file.to_path_buf(),
                line,
                message,
            });
        };

        for p in self.pages.iter().flat_map(|p| self.page_problems(p)) {
            report(&p.file, p.line, p.message);
        }
        for f in &self.fixtures {
            let page = f
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .join(f.file_stem().unwrap())
                .with_extension("md");
            if !self.pages.iter().any(|p| p.path == page) {
                report(
                    f,
                    1,
                    format!("fixture without a page: {} doesn't exist", page.display()),
                );
            }
        }
        problems
    }
}

/// Checks that `block` appears in `file`: its parts, separated by lines that
/// are exactly `// …`, appear as consecutive lines, in order.
pub fn appears_in(block: &str, file: &str) -> Result<(), String> {
    let file_lines: Vec<&str> = file.lines().map(str::trim_end).collect();
    let mut parts: Vec<Vec<&str>> = vec![Vec::new()];
    for line in block.lines() {
        if line.trim() == "// …" {
            parts.push(Vec::new());
        } else {
            parts.last_mut().unwrap().push(line.trim_end());
        }
    }
    let mut from = 0;
    for part in parts.iter().filter(|p| !p.is_empty()) {
        let found = (from..file_lines.len().saturating_sub(part.len() - 1))
            .find(|&i| file_lines[i..i + part.len()] == part[..]);
        match found {
            Some(i) => from = i + part.len(),
            None => {
                let first = part[0].trim();
                return Err(format!(
                    "the part starting with `{first}` doesn't appear (consecutively, in order) in the file"
                ));
            }
        }
    }
    Ok(())
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        if name == "node_modules" || name == "target" || name.to_string_lossy().starts_with('.') {
            continue;
        }
        if entry.file_type()?.is_dir() {
            walk(&path, out)?;
        } else {
            out.push(path);
        }
    }
    Ok(())
}

/// A file of a package made from a page: its name, its text, and whether it
/// is a block of the page.
pub type PageFile = (String, String, bool);

impl Block {
    /// Whether the block is a complete program.
    pub fn is_program(&self) -> bool {
        self.source.contains("fn main(")
    }
}

impl Page {
    /// The files of the package that the page's blocks form together: the
    /// fixture, and each block that isn't a program of its own. `root` is
    /// the repository.
    pub fn module_files(&self, root: &Path) -> std::io::Result<Vec<PageFile>> {
        // A module needs a file.
        let mut out = vec![("page.tsr".into(), String::new(), false)];
        if let Some(f) = &self.fixture {
            let text = std::fs::read_to_string(root.join(f))?;
            out.push(("fixture.tsr".into(), text, false));
        }
        for (i, b) in self.blocks.iter().enumerate() {
            let shared = matches!(b.kind, Kind::Run | Kind::NoRun) && b.lang == "tsootr";
            if shared && !b.is_program() {
                out.push((format!("block_{i}.tsr"), b.source.clone(), true));
            }
        }
        Ok(out)
    }
}

/// The names of the types, functions and traits a block declares.
fn declared(source: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in source.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        for w in words.windows(2) {
            if matches!(w[0], "struct" | "variant" | "fn" | "trait" | "type") {
                let name = w[1].chars();
                let name: String = name
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    out.push(name);
                }
            }
        }
    }
    out
}

/// The page's files without the blocks that declare a name `source` also
/// declares: a complete program or a `compile_fail` block is a module of
/// its own, whose items take the place of the page's.
pub fn without_clashes(base: &[PageFile], source: &str) -> Vec<PageFile> {
    let own = declared(source);
    base.iter()
        .filter(|(name, text, _)| {
            name == "fixture.tsr" || !declared(text).iter().any(|n| own.contains(n))
        })
        .cloned()
        .collect()
}
