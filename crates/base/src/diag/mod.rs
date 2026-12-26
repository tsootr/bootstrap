//! Diagnostics: errors and warnings with positions, labels, help and fixes.
//!
//! Every error has a stable code from `https://github.com/tsootr/reference/blob/main/diagnostics.md` (see
//! [`codes`]). Warnings come from lints, which are named instead of numbered.
//! A diagnostic is printed for people by [`Diagnostic::render`] and for tools
//! by [`Diagnostic::to_json`]; both forms are shown in chapter 17 of the book.

pub mod json;
mod render;

use crate::source::Span;
use std::fmt;

/// The documented error codes, generated from `https://github.com/tsootr/reference/blob/main/diagnostics.md`.
pub mod codes {
    use super::{Code, CodeInfo};
    include!(concat!(env!("OUT_DIR"), "/codes.rs"));
}

/// The documentation of one error code.
#[derive(Debug)]
pub struct CodeInfo {
    /// `"E0301"`.
    pub code: &'static str,
    /// The section of the reference page, such as `"Memory"`.
    pub area: &'static str,
    /// The first paragraph of the entry.
    pub summary: &'static str,
    /// The whole entry, as Markdown.
    pub explanation: &'static str,
}

/// A documented error code. The constants are in [`codes`].
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Code(pub(crate) u16);

impl Code {
    /// The code's documentation.
    pub fn info(self) -> &'static CodeInfo {
        &codes::REGISTRY[self.0 as usize]
    }

    /// `"E0301"`.
    pub fn as_str(self) -> &'static str {
        self.info().code
    }

    /// The code written as `text`, if it is documented. Case doesn't matter.
    pub fn parse(text: &str) -> Option<Code> {
        let text = text.trim().to_ascii_uppercase();
        codes::REGISTRY
            .binary_search_by(|c| c.code.cmp(text.as_str()))
            .ok()
            .map(|i| Code(i as u16))
    }

    /// Every documented code, in order.
    pub fn all() -> impl ExactSizeIterator<Item = Code> {
        (0..codes::REGISTRY.len()).map(|i| Code(i as u16))
    }
}

impl fmt::Debug for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What a diagnostic is identified by.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DiagId {
    /// An error code.
    Code(Code),
    /// A lint, such as `"large-plain"`.
    Lint(&'static str),
}

impl DiagId {
    /// The code or lint name.
    pub fn as_str(self) -> &'static str {
        match self {
            DiagId::Code(c) => c.as_str(),
            DiagId::Lint(l) => l,
        }
    }
}

/// How serious a diagnostic is.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Severity {
    Warning,
    Error,
}

impl Severity {
    /// `"error"` or `"warning"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
        }
    }
}

/// A span with a message.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Label {
    pub span: Span,
    pub message: String,
}

/// One replacement of source text.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Edit {
    /// The text replaced. Empty for an insertion.
    pub span: Span,
    /// The new text. Empty for a deletion.
    pub text: String,
}

/// A change that fixes the problem without a decision, applied by `tsootr fix`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Fix {
    pub title: String,
    pub edits: Vec<Edit>,
}

/// An error or a warning.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Diagnostic {
    pub severity: Severity,
    pub id: Option<DiagId>,
    pub message: String,
    /// The main position. Absent for problems outside source files.
    pub primary: Option<Label>,
    pub secondary: Vec<Label>,
    pub help: Vec<String>,
    pub notes: Vec<String>,
    pub fixes: Vec<Fix>,
}

impl Diagnostic {
    /// An error with a code, at `span`.
    pub fn error(code: Code, span: Span, message: impl Into<String>) -> Diagnostic {
        Diagnostic::new(
            Severity::Error,
            Some(DiagId::Code(code)),
            Some(span),
            message,
        )
    }

    /// A warning from lint `lint`, at `span`.
    pub fn warning(lint: &'static str, span: Span, message: impl Into<String>) -> Diagnostic {
        Diagnostic::new(
            Severity::Warning,
            Some(DiagId::Lint(lint)),
            Some(span),
            message,
        )
    }

    /// A diagnostic with every field given.
    pub fn new(
        severity: Severity,
        id: Option<DiagId>,
        span: Option<Span>,
        message: impl Into<String>,
    ) -> Diagnostic {
        Diagnostic {
            severity,
            id,
            message: message.into(),
            primary: span.map(|span| Label {
                span,
                message: String::new(),
            }),
            secondary: Vec::new(),
            help: Vec::new(),
            notes: Vec::new(),
            fixes: Vec::new(),
        }
    }

    /// Sets the message under the primary position.
    pub fn label(mut self, message: impl Into<String>) -> Self {
        if let Some(p) = &mut self.primary {
            p.message = message.into();
        }
        self
    }

    /// Adds a secondary position.
    pub fn secondary(mut self, span: Span, message: impl Into<String>) -> Self {
        self.secondary.push(Label {
            span,
            message: message.into(),
        });
        self
    }

    /// Adds a `help:` line.
    pub fn help(mut self, message: impl Into<String>) -> Self {
        self.help.push(message.into());
        self
    }

    /// Adds a `note:` line.
    pub fn note(mut self, message: impl Into<String>) -> Self {
        self.notes.push(message.into());
        self
    }

    /// Adds a fix made of one replacement.
    pub fn fix(self, title: impl Into<String>, span: Span, text: impl Into<String>) -> Self {
        self.fix_edits(
            title,
            vec![Edit {
                span,
                text: text.into(),
            }],
        )
    }

    /// Adds a fix made of several replacements.
    pub fn fix_edits(mut self, title: impl Into<String>, edits: Vec<Edit>) -> Self {
        self.fixes.push(Fix {
            title: title.into(),
            edits,
        });
        self
    }

    /// Whether this is an error.
    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }
}

#[cfg(test)]
mod tests;
