//! The parser core: a cursor over significant tokens that records events.
//!
//! Grammar functions (in [`crate::grammar`]) call [`Parser::start`] to open a
//! node, consume tokens, and complete the node with its kind. The parser
//! records this as a flat list of events, which [`crate::tree`] turns into the
//! syntax tree, putting whitespace and comments back between the tokens.
//!
//! A node can be opened *before* an already completed one with
//! [`CompletedMarker::precede`]: `a + b` completes `a`, then wraps it in a
//! `BIN_EXPR`. Errors never stop the parser; it records them and goes on.

use crate::kind::SyntaxKind::{self, *};
use crate::lexer::Lexed;
use crate::tree::ParseError;

/// One step of the parse.
#[derive(Debug, Clone)]
pub(crate) enum Event {
    /// Opens a node. `forward_parent` points at a later `Start` that becomes
    /// this node's parent (set by `precede`).
    Start {
        kind: SyntaxKind,
        forward_parent: Option<u32>,
    },
    /// Closes the innermost open node.
    Finish,
    /// Consumes one significant token.
    Token,
    /// An abandoned `Start`.
    Tombstone,
}

/// How deeply constructs may nest before the parser gives up on them.
pub(crate) const MAX_DEPTH: u32 = 200;

/// How many lookahead steps may pass without consuming a token before the
/// parser is considered stuck. Unwinding from [`MAX_DEPTH`] at the end of the
/// file takes a few thousand steps; a loop that makes no progress uses this
/// up in well under a millisecond.
const FUEL: u32 = 50_000;

pub(crate) struct Parser<'a> {
    pub(crate) src: &'a str,
    lexed: &'a Lexed,
    /// Indices of the significant tokens in `lexed`, ending with `EOF`.
    sig: Vec<u32>,
    pos: usize,
    pub(crate) events: Vec<Event>,
    pub(crate) errors: Vec<ParseError>,
    depth: u32,
    /// Steps since the last token was consumed, to catch loops that stall.
    fuel: u32,
}

impl<'a> Parser<'a> {
    pub(crate) fn new(src: &'a str, lexed: &'a Lexed) -> Parser<'a> {
        let sig = (0..lexed.len())
            .filter(|&i| !lexed.kind(i).is_trivia())
            .map(|i| i as u32)
            .collect();
        Parser {
            src,
            lexed,
            sig,
            pos: 0,
            events: Vec::new(),
            errors: Vec::new(),
            depth: 0,
            fuel: FUEL,
        }
    }

    /// The kind of the significant token `n` places ahead.
    pub(crate) fn nth(&mut self, n: usize) -> SyntaxKind {
        self.fuel = self.fuel.checked_sub(1).expect("parser is stuck");
        let i = (self.pos + n).min(self.sig.len() - 1);
        self.lexed.kind(self.sig[i] as usize)
    }

    /// Like [`nth`](Self::nth), for lookahead scans that may read far ahead.
    pub(crate) fn look(&self, n: usize) -> SyntaxKind {
        let i = (self.pos + n).min(self.sig.len() - 1);
        self.lexed.kind(self.sig[i] as usize)
    }

    pub(crate) fn current(&mut self) -> SyntaxKind {
        self.nth(0)
    }

    pub(crate) fn at(&mut self, kind: SyntaxKind) -> bool {
        self.nth(0) == kind
    }

    pub(crate) fn nth_at(&mut self, n: usize, kind: SyntaxKind) -> bool {
        self.nth(n) == kind
    }

    pub(crate) fn at_any(&mut self, kinds: &[SyntaxKind]) -> bool {
        kinds.contains(&self.nth(0))
    }

    /// The text of the significant token `n` places ahead.
    pub(crate) fn nth_text(&self, n: usize) -> &'a str {
        let i = (self.pos + n).min(self.sig.len() - 1);
        self.lexed.text(self.src, self.sig[i] as usize)
    }

    /// The text of the significant token before the current one.
    pub(crate) fn last_text(&self) -> &'a str {
        let i = self.pos.saturating_sub(1);
        self.lexed.text(self.src, self.sig[i] as usize)
    }

    /// Whether the current token is the identifier `word` (a contextual keyword).
    pub(crate) fn at_word(&mut self, word: &str) -> bool {
        self.at(IDENT) && self.nth_text(0) == word
    }

    pub(crate) fn nth_word(&mut self, n: usize, word: &str) -> bool {
        self.nth_at(n, IDENT) && self.nth_text(n) == word
    }

    /// Whether the significant tokens `n` and `n + 1` ahead touch, with no
    /// whitespace or comment between them.
    pub(crate) fn joined(&self, n: usize) -> bool {
        let i = self.pos + n;
        if i + 1 >= self.sig.len() {
            return false;
        }
        self.sig[i] + 1 == self.sig[i + 1]
    }

    /// Whether the current token directly follows the previous one, with no
    /// whitespace or comment between them.
    pub(crate) fn after_joined(&self) -> bool {
        self.pos > 0
            && self.pos < self.sig.len()
            && self.sig[self.pos - 1] + 1 == self.sig[self.pos]
    }

    /// Whether the token after the current one follows it with nothing in
    /// between, not even whitespace.
    pub(crate) fn next_joined(&self) -> bool {
        self.pos + 1 < self.sig.len() && self.sig[self.pos] + 1 == self.sig[self.pos + 1]
    }

    /// Whether the current token is the first on its line.
    pub(crate) fn at_line_start(&self) -> bool {
        let i = self.sig[self.pos.min(self.sig.len() - 1)] as usize;
        i == 0 || {
            let prev = i - 1;
            self.lexed.kind(prev) == WHITESPACE && self.lexed.text(self.src, prev).contains('\n')
        }
    }

    /// Consumes the current token.
    pub(crate) fn bump(&mut self) {
        // At the end of the file nothing is consumed, so the fuel isn't
        // refilled: a loop that keeps "bumping" EOF is caught as stuck.
        if self.pos < self.sig.len() - 1 {
            self.pos += 1;
            self.events.push(Event::Token);
            self.fuel = FUEL;
        }
    }

    /// Consumes the current token if it has kind `kind`.
    pub(crate) fn eat(&mut self, kind: SyntaxKind) -> bool {
        if self.at(kind) {
            self.bump();
            true
        } else {
            false
        }
    }

    /// Consumes `kind`, or reports that it is missing.
    pub(crate) fn expect(&mut self, kind: SyntaxKind) -> bool {
        if self.eat(kind) {
            return true;
        }
        let what = kind
            .text()
            .map(|t| format!("`{t}`"))
            .unwrap_or_else(|| describe(kind).to_string());
        self.error_expected(&what);
        false
    }

    /// Reports "expected X, found Y" at the current token, without consuming it.
    pub(crate) fn error_expected(&mut self, what: &str) {
        let found = self.found();
        self.error(format!("expected {what}, found {found}"));
    }

    /// A description of the current token for messages.
    pub(crate) fn found(&self) -> String {
        match self.look(0) {
            EOF => "the end of the file".to_string(),
            k if k.text().is_some() => format!("`{}`", self.nth_text(0)),
            IDENT => format!("`{}`", self.nth_text(0)),
            k => describe(k).to_string(),
        }
    }

    /// Records an error at the current token.
    pub(crate) fn error(&mut self, message: impl Into<String>) {
        let i = self.sig[self.pos.min(self.sig.len() - 1)] as usize;
        let (lo, hi) = self.lexed.range(i);
        // When the token is on a later line, point just after the previous token.
        let (lo, hi) = if self.pos > 0 && self.at_line_start() {
            let prev = self.sig[self.pos - 1] as usize;
            let end = self.lexed.range(prev).1;
            (end, end)
        } else {
            (lo, hi)
        };
        if self.errors.last().is_some_and(|e| e.lo == lo) {
            return; // one error per position
        }
        self.errors.push(ParseError {
            lo,
            hi,
            message: message.into(),
            instead: None,
        });
    }

    /// Reports the current token as a word of another language, and what to
    /// write instead.
    pub(crate) fn foreign(&mut self, message: impl Into<String>, instead: impl Into<String>) {
        let (lo, hi) = self.lexed.range(self.sig[self.pos] as usize);
        self.errors.push(ParseError {
            lo,
            hi,
            message: message.into(),
            instead: Some(instead.into()),
        });
    }

    /// Reports an error and wraps the current token in an `ERROR_NODE`.
    pub(crate) fn err_and_bump(&mut self, message: impl Into<String>) {
        self.error(message);
        if !self.at(EOF) {
            let m = self.start();
            self.bump();
            m.complete(self, ERROR_NODE);
        }
    }

    /// Called at the top of a loop that has no other way to stop: when the
    /// previous pass consumed nothing, reports the current token and skips it,
    /// so that every pass makes progress. `last` starts as `usize::MAX`.
    pub(crate) fn progress(&mut self, last: &mut usize) {
        if self.pos == *last {
            let found = self.found();
            self.err_and_bump(format!("unexpected {found}"));
        }
        *last = self.pos;
    }

    pub(crate) fn start(&mut self) -> Marker {
        let pos = self.events.len() as u32;
        self.events.push(Event::Start {
            kind: ERROR_NODE,
            forward_parent: None,
        });
        Marker { pos, done: false }
    }

    /// Enters one level of nesting. Returns `false` (after reporting) when
    /// the code nests too deeply; the caller then skips the construct.
    pub(crate) fn enter(&mut self) -> bool {
        if self.depth >= MAX_DEPTH {
            self.error(format!("code nests more than {MAX_DEPTH} levels deep"));
            return false;
        }
        self.depth += 1;
        true
    }

    pub(crate) fn leave(&mut self) {
        self.depth -= 1;
    }
}

/// An open node.
#[must_use = "a marker must be completed or abandoned"]
pub(crate) struct Marker {
    pos: u32,
    done: bool,
}

impl Marker {
    pub(crate) fn complete(mut self, p: &mut Parser, kind: SyntaxKind) -> CompletedMarker {
        self.done = true;
        match &mut p.events[self.pos as usize] {
            Event::Start { kind: k, .. } => *k = kind,
            _ => unreachable!(),
        }
        p.events.push(Event::Finish);
        CompletedMarker {
            pos: self.pos,
            kind,
        }
    }

    pub(crate) fn abandon(mut self, p: &mut Parser) {
        self.done = true;
        let i = self.pos as usize;
        if i == p.events.len() - 1 {
            p.events.pop();
        } else {
            p.events[i] = Event::Tombstone;
        }
    }
}

impl Drop for Marker {
    fn drop(&mut self) {
        if !self.done && !std::thread::panicking() {
            panic!("marker dropped without being completed or abandoned");
        }
    }
}

/// A completed node, which can still be wrapped in a new parent.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CompletedMarker {
    pos: u32,
    kind: SyntaxKind,
}

impl CompletedMarker {
    /// Opens a node that will contain this one.
    pub(crate) fn precede(self, p: &mut Parser) -> Marker {
        let m = p.start();
        match &mut p.events[self.pos as usize] {
            Event::Start { forward_parent, .. } => *forward_parent = Some(m.pos - self.pos),
            _ => unreachable!(),
        }
        m
    }

    pub(crate) fn kind(self) -> SyntaxKind {
        self.kind
    }

    /// The same node with another kind, once what follows has decided it.
    pub(crate) fn turn_into(self, p: &mut Parser, to: SyntaxKind) -> CompletedMarker {
        match &mut p.events[self.pos as usize] {
            Event::Start { kind, .. } => *kind = to,
            _ => unreachable!(),
        }
        CompletedMarker { kind: to, ..self }
    }
}

/// A short description of a token kind for error messages.
pub(crate) fn describe(kind: SyntaxKind) -> &'static str {
    match kind {
        IDENT => "a name",
        INT | FLOAT => "a number",
        DURATION => "a duration",
        CHAR => "a character",
        STRING | STR_HEAD => "a string",
        EOF => "the end of the file",
        _ => "a token",
    }
}
