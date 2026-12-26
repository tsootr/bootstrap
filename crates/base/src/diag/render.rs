//! The text form of a diagnostic, for people.
//!
//! ```text
//! error[E0302]: `names` is used later (line 4)
//!   --> src/team.tsr:3:23
//!    |
//!  3 |     val team = Team { names }
//!    |                       ^^^^^ moved here
//!  4 |     println("{names}")
//!    |               ----- used later here
//!    = help: write `names.copy()` to keep an independent copy
//! ```
//!
//! The primary position is underlined with `^`, secondary ones with `-`.
//! Line numbers take at least two columns. Labels in other files get their
//! own excerpt, introduced by `:::`.

use super::{Diagnostic, Fix};
use crate::source::{SourceFile, SourceMap, Span};
use std::fmt::Write as _;

const TAB: &str = "    ";

struct Mark<'a> {
    span: Span,
    message: &'a str,
    primary: bool,
}

impl Diagnostic {
    /// The diagnostic as text, ending with a newline.
    pub fn render(&self, map: &SourceMap) -> String {
        let mut out = String::new();
        match self.id {
            Some(id) => {
                let _ = writeln!(
                    out,
                    "{}[{}]: {}",
                    self.severity.as_str(),
                    id.as_str(),
                    self.message
                );
            }
            None => {
                let _ = writeln!(out, "{}: {}", self.severity.as_str(), self.message);
            }
        }

        let mut marks: Vec<Mark> = Vec::new();
        if let Some(p) = &self.primary {
            marks.push(Mark {
                span: p.span,
                message: &p.message,
                primary: true,
            });
        }
        for s in &self.secondary {
            marks.push(Mark {
                span: s.span,
                message: &s.message,
                primary: false,
            });
        }

        let max_line = marks
            .iter()
            .map(|m| map.start(m.span).line)
            .max()
            .unwrap_or(1);
        let width = max_line.to_string().len().max(2);
        let gutter = " ".repeat(width + 1);

        // One excerpt per file, the primary's file first.
        let mut files = Vec::new();
        for m in &marks {
            if !files.contains(&m.span.file) {
                files.push(m.span.file);
            }
        }
        for (gi, &file_id) in files.iter().enumerate() {
            let file = map.file(file_id);
            let group: Vec<&Mark> = marks.iter().filter(|m| m.span.file == file_id).collect();
            let first = file.line_col(group[0].span.lo);
            let arrow = if gi == 0 { "-->" } else { ":::" };
            let _ = writeln!(
                out,
                "{}{arrow} {}:{}:{}",
                " ".repeat(width),
                file.path,
                first.line,
                first.col
            );
            let _ = writeln!(out, "{gutter}|");

            let mut lines: Vec<u32> = group
                .iter()
                .map(|m| file.line_col(m.span.lo).line)
                .collect();
            lines.sort_unstable();
            lines.dedup();
            for line in lines {
                let text = file.line_text(line).replace('\t', TAB);
                push_trimmed(&mut out, &format!("{line:>width$} | {text}"));
                let mut on_line: Vec<&&Mark> = group
                    .iter()
                    .filter(|m| file.line_col(m.span.lo).line == line)
                    .collect();
                on_line.sort_by_key(|m| (m.span.lo, !m.primary));
                for m in on_line {
                    let (col, len) = underline(file, line, m.span);
                    let ch = if m.primary { "^" } else { "-" };
                    let mut row = format!("{gutter}| {}{}", " ".repeat(col), ch.repeat(len));
                    if !m.message.is_empty() {
                        row.push(' ');
                        row.push_str(m.message);
                    }
                    push_trimmed(&mut out, &row);
                }
            }
        }

        for h in &self.help {
            let _ = writeln!(out, "{gutter}= help: {h}");
        }
        for n in &self.notes {
            let _ = writeln!(out, "{gutter}= note: {n}");
        }
        for f in &self.fixes {
            let _ = writeln!(out, "{gutter}= fix: {}", describe_fix(map, f));
        }
        out
    }
}

/// The display column (0-based) where `span` starts on `line`, and the number
/// of marks under it. A span that continues on later lines is underlined to
/// the end of its first line; an empty span gets one mark.
fn underline(file: &SourceFile, line: u32, span: Span) -> (usize, usize) {
    let start = file.line_start(line) as usize;
    let text = file.line_text(line);
    let lo = span.lo as usize - start;
    let hi = (span.hi as usize - start).min(text.len()).max(lo);
    let col = display_width(&text[..lo]);
    let len = display_width(&text[lo..hi]).max(1);
    (col, len)
}

fn display_width(s: &str) -> usize {
    s.chars()
        .map(|c| if c == '\t' { TAB.len() } else { 1 })
        .sum()
}

fn push_trimmed(out: &mut String, line: &str) {
    out.push_str(line.trim_end());
    out.push('\n');
}

/// `replace `x` (3:5) with `y``, `insert `y` at 3:5`, `remove `x` (3:5)`, or the
/// fix's title when it has several edits.
fn describe_fix(map: &SourceMap, fix: &Fix) -> String {
    let [edit] = fix.edits.as_slice() else {
        return fix.title.clone();
    };
    let pos = map.start(edit.span);
    let old = map.text(edit.span);
    let at = format!("{}:{}", pos.line, pos.col);
    match (old.is_empty(), edit.text.is_empty()) {
        (true, _) => format!("insert `{}` at {at}", edit.text),
        (false, true) => format!("remove `{old}` ({at})"),
        (false, false) => format!("replace `{old}` ({at}) with `{}`", edit.text),
    }
}
