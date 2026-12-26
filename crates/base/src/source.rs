//! Source files, spans and positions.
//!
//! A [`Span`] is a byte range in one file. Positions shown to people are
//! [`LineCol`]s: a 1-based line, and a 1-based column counted in characters,
//! so `é` counts as one column.

use crate::define_idx;
use crate::idx::IndexVec;

define_idx! {
    /// A file in a [`SourceMap`].
    pub struct FileId;
}

/// A byte range `lo..hi` in one file.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Span {
    pub file: FileId,
    pub lo: u32,
    pub hi: u32,
}

impl Span {
    /// A span from `lo` to `hi` in `file`.
    pub fn new(file: FileId, lo: u32, hi: u32) -> Span {
        debug_assert!(lo <= hi);
        Span { file, lo, hi }
    }

    /// The smallest span covering both. Both must be in the same file.
    pub fn to(self, other: Span) -> Span {
        debug_assert_eq!(self.file, other.file);
        Span {
            file: self.file,
            lo: self.lo.min(other.lo),
            hi: self.hi.max(other.hi),
        }
    }

    /// Whether `other` lies inside this span.
    pub fn contains(self, other: Span) -> bool {
        self.file == other.file && self.lo <= other.lo && other.hi <= self.hi
    }

    /// The length in bytes.
    pub fn len(self) -> u32 {
        self.hi - self.lo
    }

    /// Whether the span covers no byte (an insertion point).
    pub fn is_empty(self) -> bool {
        self.lo == self.hi
    }
}

/// A position for people: 1-based line and character column.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct LineCol {
    pub line: u32,
    pub col: u32,
}

/// One source file.
#[derive(Debug)]
pub struct SourceFile {
    /// The path shown in diagnostics, relative to the package when possible.
    pub path: String,
    pub text: String,
    /// The byte offset where each line starts. The first entry is 0.
    line_starts: Vec<u32>,
}

impl SourceFile {
    fn new(path: String, text: String) -> SourceFile {
        assert!(
            text.len() < u32::MAX as usize,
            "source file larger than 4 GiB: {path}"
        );
        let mut line_starts = vec![0];
        line_starts.extend(text.match_indices('\n').map(|(i, _)| i as u32 + 1));
        SourceFile {
            path,
            text,
            line_starts,
        }
    }

    /// The number of lines. A final newline doesn't start a new line.
    pub fn line_count(&self) -> usize {
        let n = self.line_starts.len();
        if n > 1 && self.line_starts[n - 1] as usize == self.text.len() {
            n - 1
        } else {
            n
        }
    }

    /// The position of byte `offset`, which must be on a character boundary.
    pub fn line_col(&self, offset: u32) -> LineCol {
        let line = self.line_starts.partition_point(|&s| s <= offset) - 1;
        let start = self.line_starts[line] as usize;
        let col = self.text[start..offset as usize].chars().count();
        LineCol {
            line: line as u32 + 1,
            col: col as u32 + 1,
        }
    }

    /// The text of 1-based line `line`, without its line ending.
    pub fn line_text(&self, line: u32) -> &str {
        let i = line as usize - 1;
        let start = self.line_starts[i] as usize;
        let end = self
            .line_starts
            .get(i + 1)
            .map_or(self.text.len(), |&e| e as usize);
        self.text[start..end].trim_end_matches(['\n', '\r'])
    }

    /// The byte offset where 1-based line `line` starts.
    pub fn line_start(&self, line: u32) -> u32 {
        self.line_starts[line as usize - 1]
    }
}

/// Every source file of a build.
#[derive(Default, Debug)]
pub struct SourceMap {
    files: IndexVec<FileId, SourceFile>,
}

impl SourceMap {
    /// An empty map.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a file and returns its id.
    pub fn add(&mut self, path: impl Into<String>, text: impl Into<String>) -> FileId {
        self.files.push(SourceFile::new(path.into(), text.into()))
    }

    /// The file `id`.
    pub fn file(&self, id: FileId) -> &SourceFile {
        &self.files[id]
    }

    /// Shows the file under another name.
    pub fn rename(&mut self, id: FileId, path: impl Into<String>) {
        self.files[id].path = path.into();
    }

    /// The position where `span` starts.
    pub fn start(&self, span: Span) -> LineCol {
        self.files[span.file].line_col(span.lo)
    }

    /// The position where `span` ends.
    pub fn end(&self, span: Span) -> LineCol {
        self.files[span.file].line_col(span.hi)
    }

    /// The text `span` covers.
    pub fn text(&self, span: Span) -> &str {
        &self.files[span.file].text[span.lo as usize..span.hi as usize]
    }

    /// All files.
    pub fn files(&self) -> impl ExactSizeIterator<Item = (FileId, &SourceFile)> {
        self.files.iter_enumerated()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions() {
        let mut map = SourceMap::new();
        let f = map.add("a.tsr", "fn main() {\n    val café = 1;\n}\n");
        let file = map.file(f);
        assert_eq!(file.line_count(), 3);
        assert_eq!(file.line_col(0), LineCol { line: 1, col: 1 });
        let eq = file.text.find('=').unwrap() as u32;
        // `café` has 5 bytes but 4 characters.
        assert_eq!(file.line_col(eq), LineCol { line: 2, col: 14 });
        assert_eq!(file.line_text(2), "    val café = 1;");
        assert_eq!(file.line_text(3), "}");
        let span = Span::new(f, eq, eq + 1);
        assert_eq!(map.text(span), "=");
        assert_eq!(map.end(span), LineCol { line: 2, col: 15 });
    }

    #[test]
    fn no_final_newline_and_crlf() {
        let mut map = SourceMap::new();
        let f = map.add("b.tsr", "a\r\nb");
        let file = map.file(f);
        assert_eq!(file.line_count(), 2);
        assert_eq!(file.line_text(1), "a");
        assert_eq!(file.line_text(2), "b");
        assert_eq!(file.line_col(3), LineCol { line: 2, col: 1 });
    }

    #[test]
    fn empty_file() {
        let mut map = SourceMap::new();
        let f = map.add("c.tsr", "");
        assert_eq!(map.file(f).line_count(), 1);
        assert_eq!(map.file(f).line_col(0), LineCol { line: 1, col: 1 });
    }
}
