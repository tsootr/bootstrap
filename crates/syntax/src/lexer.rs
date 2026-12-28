//! The lexer: source text to tokens.
//!
//! Every byte of the input belongs to exactly one token, whitespace and
//! comments included, so the text can be rebuilt from the tokens. Problems
//! (an unknown character, an unclosed string) produce an error and the lexer
//! goes on.
//!
//! A string with values, `"total: {n:.2} items"`, is split into pieces with
//! ordinary tokens in between:
//!
//! ```text
//! STR_HEAD `"total: {`   IDENT `n`   FMT_SPEC `:.2`   STR_TAIL `} items"`
//! ```
//!
//! so the parser reads each value as an expression. `{{` and `}}` (or `\{`
//! and `\}`) are literal braces. A literal tagged `re` is raw, as `r"…"` is:
//! its backslashes and braces belong to the regular expression. Inside a value, brackets
//! are counted: a `}` closes the value only when every `(`, `[` and `{` opened
//! inside it is closed, and a `:` starts a format specification only there.

use crate::kind::SyntaxKind::{self, *};

/// The tokens of a text, as parallel arrays, ending with `EOF`.
#[derive(Debug, Default)]
pub struct Lexed {
    kinds: Vec<SyntaxKind>,
    /// Where each token starts. One more entry than tokens: the text length.
    starts: Vec<u32>,
    pub errors: Vec<LexError>,
}

/// A problem found by the lexer.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LexError {
    /// Byte range of the problem.
    pub lo: u32,
    pub hi: u32,
    pub message: String,
}

/// The units of a duration, those of two letters first.
const UNITS: [&str; 7] = ["ns", "us", "ms", "s", "m", "h", "d"];

/// The unit that another word for it means.
fn long_unit(word: &str) -> Option<&'static str> {
    Some(match word {
        "nanos" | "nanoseconds" => "ns",
        "micros" | "microseconds" => "us",
        "millis" | "milliseconds" => "ms",
        "sec" | "secs" | "second" | "seconds" => "s",
        "min" | "mins" | "minute" | "minutes" => "m",
        "hr" | "hrs" | "hour" | "hours" => "h",
        "day" | "days" => "d",
        _ => return None,
    })
}

impl Lexed {
    /// The number of tokens, `EOF` included.
    pub fn len(&self) -> usize {
        self.kinds.len()
    }

    /// Whether there is no token (never true: there is always `EOF`).
    pub fn is_empty(&self) -> bool {
        self.kinds.is_empty()
    }

    /// The kind of token `i`.
    pub fn kind(&self, i: usize) -> SyntaxKind {
        self.kinds[i]
    }

    /// All kinds.
    pub fn kinds(&self) -> &[SyntaxKind] {
        &self.kinds
    }

    /// The byte range of token `i`.
    pub fn range(&self, i: usize) -> (u32, u32) {
        (self.starts[i], self.starts[i + 1])
    }

    /// The text of token `i`.
    pub fn text<'a>(&self, src: &'a str, i: usize) -> &'a str {
        let (lo, hi) = self.range(i);
        &src[lo as usize..hi as usize]
    }
}

/// How a string being lexed is quoted.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Quote {
    /// `"…"`
    Single,
    /// `"""…"""`
    Triple,
}

/// An open `{…}` value inside a string.
#[derive(Clone, Copy, Debug)]
struct Interp {
    quote: Quote,
    /// Brackets opened inside the value and not yet closed.
    depth: u32,
}

/// Splits `src` into tokens.
pub fn lex(src: &str) -> Lexed {
    assert!(src.len() < u32::MAX as usize, "source larger than 4 GiB");
    let mut l = Lexer {
        src: src.as_bytes(),
        text: src,
        pos: 0,
        out: Lexed::default(),
        interps: Vec::new(),
        raw_next: false,
    };
    l.run();
    l.out
}

struct Lexer<'a> {
    src: &'a [u8],
    text: &'a str,
    pos: usize,
    out: Lexed,
    interps: Vec<Interp>,
    /// Set after the tag `re`: its literal is raw (see `std/regex`).
    raw_next: bool,
}

impl Lexer<'_> {
    fn run(&mut self) {
        while self.pos < self.src.len() {
            let start = self.pos;
            let raw = std::mem::take(&mut self.raw_next);
            let kind = if raw && self.peek(0) == b'"' {
                self.raw_string_body(start)
            } else {
                self.token()
            };
            debug_assert!(self.pos > start, "lexer made no progress at {start}");
            self.push(kind, start);
        }
        if let Some(i) = self.interps.last() {
            let msg = match i.quote {
                Quote::Single => "string value `{` is never closed",
                Quote::Triple => "string value `{` is never closed in `\"\"\"` string",
            };
            self.error(self.src.len(), self.src.len(), msg);
        }
        self.out.kinds.push(EOF);
        self.out.starts.push(self.src.len() as u32);
        self.out.starts.push(self.src.len() as u32);
    }

    fn push(&mut self, kind: SyntaxKind, start: usize) {
        self.out.kinds.push(kind);
        self.out.starts.push(start as u32);
    }

    fn error(&mut self, lo: usize, hi: usize, message: impl Into<String>) {
        self.out.errors.push(LexError {
            lo: lo as u32,
            hi: hi as u32,
            message: message.into(),
        });
    }

    fn peek(&self, n: usize) -> u8 {
        self.src.get(self.pos + n).copied().unwrap_or(0)
    }

    fn at(&self, s: &str) -> bool {
        self.src[self.pos..].starts_with(s.as_bytes())
    }

    /// The kind of the last token that isn't whitespace or a comment.
    fn last_significant(&self) -> Option<SyntaxKind> {
        self.out
            .kinds
            .iter()
            .rev()
            .copied()
            .find(|k| !k.is_trivia())
    }

    /// Lexes one token starting at `self.pos` and returns its kind.
    fn token(&mut self) -> SyntaxKind {
        // Some editors begin a file with this mark.
        if self.pos == 0 && self.at("\u{feff}") {
            self.pos += '\u{feff}'.len_utf8();
            return WHITESPACE;
        }
        let c = self.peek(0);
        match c {
            b' ' | b'\t' | b'\n' | b'\r' => {
                while matches!(self.peek(0), b' ' | b'\t' | b'\n' | b'\r') {
                    self.pos += 1;
                }
                WHITESPACE
            }
            b'/' if self.peek(1) == b'/' => self.line_comment(),
            b'/' if self.peek(1) == b'*' => self.block_comment(),
            b'r' if self.peek(1) == b'"' => self.raw_string(),
            b'b' if self.peek(1) == b'\'' => {
                self.pos += 1;
                self.char_lit(true);
                BYTE
            }
            b'b' if self.peek(1) == b'"' => self.bytes_lit(),
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => self.ident(),
            b'0'..=b'9' => self.number(),
            b'"' => self.string_start(),
            b'\'' => self.char_lit(false),
            b'{' | b'(' | b'[' => {
                if let Some(i) = self.interps.last_mut() {
                    i.depth += 1;
                }
                self.pos += 1;
                match c {
                    b'{' => L_BRACE,
                    b'(' => L_PAREN,
                    _ => L_BRACK,
                }
            }
            b'}' if self.interps.last().is_some_and(|i| i.depth == 0) => {
                let quote = self.interps.pop().unwrap().quote;
                self.pos += 1;
                self.string_body(quote, STR_MID, STR_TAIL)
            }
            b':' if self.interps.last().is_some_and(|i| i.depth == 0) => {
                // A format specification runs to the `}` that closes the value.
                while self.pos < self.src.len() && !matches!(self.peek(0), b'}' | b'\n' | b'"') {
                    self.pos += 1;
                }
                FMT_SPEC
            }
            b'}' | b')' | b']' => {
                if let Some(i) = self.interps.last_mut() {
                    i.depth = i.depth.saturating_sub(1);
                }
                self.pos += 1;
                match c {
                    b'}' => R_BRACE,
                    b')' => R_PAREN,
                    _ => R_BRACK,
                }
            }
            _ => self.punct().unwrap_or_else(|| self.unknown()),
        }
    }

    fn unknown(&mut self) -> SyntaxKind {
        let start = self.pos;
        let ch = self.text[start..].chars().next().unwrap();
        self.pos += ch.len_utf8();
        let msg = match ch {
            '#' => "`#` is not part of Tsootr syntax".to_string(),
            c if c.is_alphabetic() => {
                format!("`{c}`: names use ASCII letters, digits and `_` only")
            }
            c => format!("unexpected character `{}`", c.escape_default()),
        };
        self.error(start, self.pos, msg);
        ERROR
    }

    fn punct(&mut self) -> Option<SyntaxKind> {
        let (kind, len) = match (self.peek(0), self.peek(1), self.peek(2)) {
            (b'.', b'.', b'=') => (DOT2EQ, 3),
            (b'<', b'<', b'=') => (SHLEQ, 3),
            (b'+', b'%', b'=') => (PLUSPERCENTEQ, 3),
            (b'-', b'%', b'=') => (MINUSPERCENTEQ, 3),
            (b'*', b'%', b'=') => (STARPERCENTEQ, 3),
            (b'-', b'>', _) => (ARROW, 2),
            (b'=', b'>', _) => (FAT_ARROW, 2),
            (b'=', b'=', _) => (EQ2, 2),
            (b'!', b'=', _) => (NEQ, 2),
            (b'<', b'=', _) => (LTEQ, 2),
            (b'<', b'<', _) => (SHL, 2),
            (b'&', b'&', _) => (AMP2, 2),
            (b'|', b'|', _) => (PIPE2, 2),
            (b'&', b'=', _) => (AMPEQ, 2),
            (b'|', b'=', _) => (PIPEEQ, 2),
            (b'^', b'=', _) => (CARETEQ, 2),
            (b'+', b'=', _) => (PLUSEQ, 2),
            (b'-', b'=', _) => (MINUSEQ, 2),
            (b'*', b'=', _) => (STAREQ, 2),
            (b'/', b'=', _) => (SLASHEQ, 2),
            (b'%', b'=', _) => (PERCENTEQ, 2),
            (b'+', b'%', _) => (PLUSPERCENT, 2),
            (b'-', b'%', _) => (MINUSPERCENT, 2),
            (b'*', b'%', _) => (STARPERCENT, 2),
            (b'.', b'.', _) => (DOT2, 2),
            (b'?', b'.', _) => (QUESTION_DOT, 2),
            (b'?', b'?', _) => (QUESTION2, 2),
            (b'+', ..) => (PLUS, 1),
            (b'-', ..) => (MINUS, 1),
            (b'*', ..) => (STAR, 1),
            (b'/', ..) => (SLASH, 1),
            (b'%', ..) => (PERCENT, 1),
            (b'=', ..) => (EQ, 1),
            (b'<', ..) => (LT, 1),
            (b'>', ..) => (GT, 1),
            (b'.', ..) => (DOT, 1),
            (b',', ..) => (COMMA, 1),
            (b';', ..) => (SEMI, 1),
            (b':', ..) => (COLON, 1),
            (b'@', ..) => (AT, 1),
            (b'&', ..) => (AMP, 1),
            (b'~', ..) => (TILDE, 1),
            (b'|', ..) => (PIPE, 1),
            (b'^', ..) => (CARET, 1),
            (b'!', ..) => (BANG, 1),
            _ => return None,
        };
        self.pos += len;
        Some(kind)
    }

    fn line_comment(&mut self) -> SyntaxKind {
        let kind = if self.at("///") && !self.at("////") {
            DOC_COMMENT
        } else if self.at("//!") {
            INNER_DOC_COMMENT
        } else {
            COMMENT
        };
        while self.pos < self.src.len() && self.peek(0) != b'\n' {
            self.pos += 1;
        }
        kind
    }

    fn block_comment(&mut self) -> SyntaxKind {
        let start = self.pos;
        self.pos += 2;
        let mut depth = 1;
        while self.pos < self.src.len() {
            if self.at("/*") {
                depth += 1;
                self.pos += 2;
            } else if self.at("*/") {
                depth -= 1;
                self.pos += 2;
                if depth == 0 {
                    return BLOCK_COMMENT;
                }
            } else {
                self.pos += 1;
            }
        }
        self.error(start, start + 2, "`/*` comment is never closed");
        BLOCK_COMMENT
    }

    fn ident(&mut self) -> SyntaxKind {
        let start = self.pos;
        while matches!(self.peek(0), b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_') {
            self.pos += 1;
        }
        let text = &self.text[start..self.pos];
        if text == "_" {
            return UNDERSCORE;
        }
        if text == "re" && self.peek(0) == b'"' {
            self.raw_next = true;
        }
        SyntaxKind::keyword(text).unwrap_or(IDENT)
    }

    fn digits(&mut self, ok: fn(u8) -> bool) -> usize {
        let start = self.pos;
        while ok(self.peek(0)) || (self.peek(0) == b'_' && ok(self.peek(1))) {
            self.pos += 1;
        }
        self.pos - start
    }

    fn number(&mut self) -> SyntaxKind {
        let start = self.pos;
        let radix = match (self.peek(0), self.peek(1)) {
            (b'0', b'x') => Some((16, (|b: u8| b.is_ascii_hexdigit()) as fn(u8) -> bool)),
            (b'0', b'o') => Some((8, (|b: u8| (b'0'..=b'7').contains(&b)) as fn(u8) -> bool)),
            (b'0', b'b') => Some((2, (|b: u8| b == b'0' || b == b'1') as fn(u8) -> bool)),
            _ => None,
        };
        let mut kind = INT;
        if let Some((_, ok)) = radix {
            self.pos += 2;
            // A `_` stands between two digits, so not after the prefix.
            if !ok(self.peek(0)) || self.digits(ok) == 0 {
                self.error(start, self.pos, "number prefix with no digits");
            }
        } else {
            self.digits(|b| b.is_ascii_digit());
            // After `.`, as in `t.0.1`, a number is a field index: no fraction.
            let after_dot = self.last_significant() == Some(DOT);
            if !after_dot && self.peek(0) == b'.' && self.peek(1).is_ascii_digit() {
                self.pos += 1;
                self.digits(|b| b.is_ascii_digit());
                kind = FLOAT;
            }
            if !after_dot
                && matches!(self.peek(0), b'e' | b'E')
                && (self.peek(1).is_ascii_digit()
                    || (matches!(self.peek(1), b'+' | b'-') && self.peek(2).is_ascii_digit()))
            {
                self.pos += if self.peek(1).is_ascii_digit() { 1 } else { 2 };
                self.digits(|b| b.is_ascii_digit());
                kind = FLOAT;
            }
            if !after_dot {
                for unit in UNITS {
                    if self.at(unit) && !is_ident_byte(self.peek(unit.len())) {
                        self.pos += unit.len();
                        return DURATION;
                    }
                }
            }
        }
        if is_ident_byte(self.peek(0)) {
            let suffix_start = self.pos;
            while is_ident_byte(self.peek(0)) {
                self.pos += 1;
            }
            let suffix = &self.text[suffix_start..self.pos];
            let msg = match long_unit(suffix) {
                Some(unit) => format!("unknown number suffix `{suffix}`: write `{unit}`"),
                None => format!(
                    "unknown number suffix `{suffix}`: the units of a duration are {}",
                    UNITS.map(|u| format!("`{u}`")).join(", ")
                ),
            };
            self.error(suffix_start, self.pos, msg);
        }
        kind
    }

    /// `'a'`, or what follows the `b` of the byte `b'a'`.
    fn char_lit(&mut self, byte: bool) -> SyntaxKind {
        let start = self.pos;
        self.pos += 1;
        match self.peek(0) {
            b'\\' => self.escape(byte),
            b'\'' | b'\n' | 0 => {
                self.error(start, self.pos, "empty character literal");
            }
            _ => {
                let ch = self.text[self.pos..].chars().next().unwrap();
                self.pos += ch.len_utf8();
            }
        }
        let one = &self.text[start + 1..self.pos];
        let big =
            one.starts_with("\\u") && crate::literal::char(&format!("'{one}'")) > Some('\u{7f}');
        if byte && (big || !one.is_ascii()) {
            let msg = "a byte literal holds one ASCII character; write another byte as `\\xE9`";
            self.error(start + 1, self.pos, msg);
        }
        if self.peek(0) == b'\'' {
            self.pos += 1;
        } else {
            while self.pos < self.src.len() && !matches!(self.peek(0), b'\'' | b'\n') {
                self.pos += 1;
            }
            if self.peek(0) == b'\'' {
                self.pos += 1;
                self.error(
                    start,
                    self.pos,
                    "a character literal holds one character; use \"…\" for text",
                );
            } else {
                self.error(start, self.pos, "character literal is never closed");
            }
        }
        CHAR
    }

    /// Lexes an escape sequence starting at `\`, in a literal of bytes or of
    /// text.
    fn escape(&mut self, bytes: bool) {
        let start = self.pos;
        self.pos += 1;
        match self.peek(0) {
            b'n' | b't' | b'r' | b'0' | b'\\' | b'"' | b'\'' | b'{' | b'}' => self.pos += 1,
            b'u' if self.peek(1) == b'{' => {
                self.pos += 2;
                let n = self.digits(|b| b.is_ascii_hexdigit());
                if self.peek(0) == b'}' && (1..=6).contains(&n) {
                    self.pos += 1;
                    let hex = self.text[start + 3..self.pos - 1].replace('_', "");
                    if u32::from_str_radix(&hex, 16)
                        .ok()
                        .and_then(char::from_u32)
                        .is_none()
                    {
                        self.error(start, self.pos, "not a Unicode scalar value");
                    }
                } else {
                    self.error(start, self.pos, "malformed `\\u{…}` escape");
                }
            }
            b'x' => {
                self.pos += 1;
                let hex = self.src[self.pos..].iter().take(2);
                let n = hex.take_while(|b| b.is_ascii_hexdigit()).count();
                self.pos += n;
                if !bytes {
                    let msg = "`\\x` is for bytes, as in `b\"\\xE9\"`; use `\\u{…}` in text";
                    self.error(start, self.pos, msg);
                } else if n != 2 {
                    self.error(start, self.pos, "`\\x` needs two hexadecimal digits");
                }
            }
            0 => self.error(start, self.pos, "`\\` at the end of the file"),
            _ => {
                let ch = self.text[self.pos..].chars().next().unwrap();
                self.pos += ch.len_utf8();
                self.error(start, self.pos, format!("unknown escape `\\{ch}`"));
            }
        }
    }

    fn string_start(&mut self) -> SyntaxKind {
        if self.at("\"\"\"") {
            self.pos += 3;
            self.string_body(Quote::Triple, STR_HEAD, STRING)
        } else {
            self.pos += 1;
            self.string_body(Quote::Single, STR_HEAD, STRING)
        }
    }

    /// Lexes string text up to the next `{` (returning `open`, and entering
    /// the value) or the closing quotes (returning `close`).
    fn string_body(&mut self, quote: Quote, open: SyntaxKind, close: SyntaxKind) -> SyntaxKind {
        let start = self.pos;
        loop {
            match self.peek(0) {
                0 if self.pos >= self.src.len() => {
                    self.error(start.saturating_sub(1), self.pos, "string is never closed");
                    return close;
                }
                b'\\' => self.escape(false),
                b'{' if self.peek(1) == b'{' => self.pos += 2,
                b'}' if self.peek(1) == b'}' => self.pos += 2,
                b'{' => {
                    self.pos += 1;
                    self.interps.push(Interp { quote, depth: 0 });
                    return open;
                }
                b'"' if quote == Quote::Single => {
                    self.pos += 1;
                    return close;
                }
                b'"' if self.at("\"\"\"") => {
                    self.pos += 3;
                    return close;
                }
                b'\n' if quote == Quote::Single => {
                    self.error(
                        start.saturating_sub(1),
                        self.pos,
                        "string is never closed on this line; use \"\"\" for text on several lines",
                    );
                    return close;
                }
                b'}' => {
                    self.error(
                        self.pos,
                        self.pos + 1,
                        "a literal `}` in a string is written `}}`",
                    );
                    self.pos += 1;
                }
                _ => {
                    let ch = self.text[self.pos..].chars().next().unwrap();
                    self.pos += ch.len_utf8();
                }
            }
        }
    }

    /// `b"…"`: escapes, but no values: `{` and `}` are ordinary bytes.
    fn bytes_lit(&mut self) -> SyntaxKind {
        let start = self.pos;
        self.pos += 2;
        loop {
            match self.peek(0) {
                b'"' => {
                    self.pos += 1;
                    return BYTES;
                }
                b'\\' => self.escape(true),
                b'\n' | 0 if self.peek(0) == b'\n' || self.pos >= self.src.len() => {
                    self.error(start, self.pos, "byte string is never closed on this line");
                    return BYTES;
                }
                _ => {
                    let ch = self.text[self.pos..].chars().next().unwrap();
                    if !ch.is_ascii() {
                        self.error(
                            self.pos,
                            self.pos + ch.len_utf8(),
                            "a byte string holds ASCII text only; write another byte as `\\xE9`",
                        );
                    }
                    self.pos += ch.len_utf8();
                }
            }
        }
    }

    fn raw_string(&mut self) -> SyntaxKind {
        let start = self.pos;
        self.pos += 1; // `r`
        self.raw_string_body(start)
    }

    /// Lexes a raw literal from its opening quotes: no escapes, no values.
    fn raw_string_body(&mut self, start: usize) -> SyntaxKind {
        let triple = self.at("\"\"\"");
        self.pos += if triple { 3 } else { 1 };
        loop {
            if self.pos >= self.src.len() {
                self.error(start, self.pos, "raw string is never closed");
                return STRING;
            }
            if triple && self.at("\"\"\"") {
                self.pos += 3;
                return STRING;
            }
            match self.peek(0) {
                b'"' if !triple => {
                    self.pos += 1;
                    return STRING;
                }
                b'\n' if !triple => {
                    self.error(start, self.pos, "raw string is never closed on this line");
                    return STRING;
                }
                _ => {
                    let ch = self.text[self.pos..].chars().next().unwrap();
                    self.pos += ch.len_utf8();
                }
            }
        }
    }
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[cfg(test)]
mod tests;
