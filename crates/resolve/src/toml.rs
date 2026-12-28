//! A TOML reader for `tsootr.toml`.
//!
//! It reads TOML 1.0 except dates and times, which no field of `tsootr.toml`
//! uses: tables, arrays of tables, dotted keys, the four kinds of strings,
//! integers, floats, booleans, arrays and inline tables. Every value keeps the
//! byte range it was written at, so that errors in the manifest point at the
//! right place.

use std::fmt;

/// A value with the byte range of its text.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub value: Value,
    pub lo: u32,
    pub hi: u32,
}

/// A TOML value.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Str(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    Array(Vec<Item>),
    Table(Table),
}

impl Value {
    /// The name of the value's type, for error messages.
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Str(_) => "a string",
            Value::Int(_) => "an integer",
            Value::Float(_) => "a float",
            Value::Bool(_) => "a boolean",
            Value::Array(_) => "an array",
            Value::Table(_) => "a table",
        }
    }
}

/// A table: keys in the order they were written.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Table {
    pub entries: Vec<Entry>,
    /// Defined by a `[header]`, so a second header for it is an error.
    defined: bool,
    /// Written inline (`{ … }`), so nothing can be added to it later.
    closed: bool,
}

/// One `key = value` of a table.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub key: String,
    /// The byte range of the key where it was first written.
    pub key_lo: u32,
    pub key_hi: u32,
    pub item: Item,
    /// Created by `[[key]]`: more tables can be appended to it.
    array_of_tables: bool,
}

impl Table {
    /// The entry for `key`.
    pub fn get(&self, key: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.key == key)
    }

    fn get_mut(&mut self, key: &str) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|e| e.key == key)
    }
}

/// A syntax error, at a byte range of the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub lo: u32,
    pub hi: u32,
    pub message: String,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (at byte {})", self.message, self.lo)
    }
}

/// Parses a TOML document.
pub fn parse(text: &str) -> Result<Table, Error> {
    let mut p = Reader {
        s: text.as_bytes(),
        text,
        // Some editors begin a file with this mark.
        pos: if text.starts_with('\u{feff}') { 3 } else { 0 },
    };
    let mut root = Table::default();
    // The path of the table that `key = value` lines go into.
    let mut current: Vec<(String, u32, u32)> = Vec::new();
    loop {
        p.skip_blank_lines();
        if p.eof() {
            return Ok(root);
        }
        if p.peek() == b'[' {
            let lo = p.pos;
            let array = p.s.get(p.pos + 1) == Some(&b'[');
            p.pos += if array { 2 } else { 1 };
            p.skip_ws();
            let path = p.key_path()?;
            p.skip_ws();
            let close: &[u8] = if array { b"]]" } else { b"]" };
            if !p.s[p.pos..].starts_with(close) {
                return Err(p.error_here(format!(
                    "expected `{}` to end the table header",
                    std::str::from_utf8(close).unwrap()
                )));
            }
            p.pos += close.len();
            let hi = p.pos as u32;
            open_header(&mut root, &path, array, lo as u32, hi)?;
            current = path;
        } else {
            let path = p.key_path()?;
            p.skip_ws();
            p.expect(b'=', "`=` after the key")?;
            p.skip_ws();
            let item = p.value()?;
            let table = table_at(&mut root, &current, p.text)?;
            insert(table, &path, item)?;
        }
        p.end_of_line()?;
    }
}

/// Finds the table that a header path names, following arrays of tables to
/// their last element.
fn table_at<'t>(
    root: &'t mut Table,
    path: &[(String, u32, u32)],
    _text: &str,
) -> Result<&'t mut Table, Error> {
    let mut t = root;
    for (key, lo, hi) in path {
        let e = t.get_mut(key).ok_or_else(|| Error {
            lo: *lo,
            hi: *hi,
            message: format!("no table `{key}`"),
        })?;
        t = descend(e, *lo, *hi)?;
    }
    Ok(t)
}

/// The table inside entry `e`: the entry itself, or the last table of an
/// array of tables.
fn descend(e: &mut Entry, lo: u32, hi: u32) -> Result<&mut Table, Error> {
    let array_of_tables = e.array_of_tables;
    let type_name = e.item.value.type_name();
    let message = format!("`{}` is already {type_name}, not a table", e.key);
    match &mut e.item.value {
        Value::Table(t) => Ok(t),
        Value::Array(items) if array_of_tables => match items.last_mut() {
            Some(Item {
                value: Value::Table(t),
                ..
            }) => Ok(t),
            _ => unreachable!("arrays of tables hold tables"),
        },
        _ => Err(Error { lo, hi, message }),
    }
}

fn open_header(
    root: &mut Table,
    path: &[(String, u32, u32)],
    array: bool,
    lo: u32,
    hi: u32,
) -> Result<(), Error> {
    let (last, parents) = path.split_last().expect("a key path has a key");
    let mut t = root;
    for (key, klo, khi) in parents {
        if t.get(key).is_none() {
            t.entries
                .push(new_entry(key, *klo, *khi, Value::Table(Table::default())));
        }
        t = descend(t.get_mut(key).unwrap(), *klo, *khi)?;
        if t.closed {
            return Err(Error {
                lo: *klo,
                hi: *khi,
                message: format!("the inline table `{key}` can't be extended"),
            });
        }
    }
    let (key, klo, khi) = last;
    let fresh = Table {
        defined: true,
        ..Table::default()
    };
    match t.get_mut(key) {
        None if array => {
            let mut e = new_entry(
                key,
                *klo,
                *khi,
                Value::Array(vec![Item {
                    value: Value::Table(fresh),
                    lo,
                    hi,
                }]),
            );
            e.array_of_tables = true;
            t.entries.push(e);
        }
        None => t
            .entries
            .push(new_entry(key, *klo, *khi, Value::Table(fresh))),
        Some(e) if array => match &mut e.item.value {
            Value::Array(items) if e.array_of_tables => items.push(Item {
                value: Value::Table(fresh),
                lo,
                hi,
            }),
            v => {
                return Err(Error {
                    lo: *klo,
                    hi: *khi,
                    message: format!("`{key}` is already {}", v.type_name()),
                });
            }
        },
        Some(e) => match &mut e.item.value {
            Value::Table(t) if !t.defined && !t.closed => t.defined = true,
            Value::Table(_) => {
                return Err(Error {
                    lo: *klo,
                    hi: *khi,
                    message: format!("the table `{key}` is defined twice"),
                });
            }
            v => {
                return Err(Error {
                    lo: *klo,
                    hi: *khi,
                    message: format!("`{key}` is already {}, not a table", v.type_name()),
                });
            }
        },
    }
    Ok(())
}

fn new_entry(key: &str, lo: u32, hi: u32, value: Value) -> Entry {
    Entry {
        key: key.to_string(),
        key_lo: lo,
        key_hi: hi,
        item: Item { value, lo, hi },
        array_of_tables: false,
    }
}

/// Inserts `a.b.c = item` into `t`, creating the tables `a` and `a.b`.
fn insert(t: &mut Table, path: &[(String, u32, u32)], item: Item) -> Result<(), Error> {
    let (last, parents) = path.split_last().expect("a key path has a key");
    let mut t = t;
    for (key, lo, hi) in parents {
        if t.get(key).is_none() {
            t.entries
                .push(new_entry(key, *lo, *hi, Value::Table(Table::default())));
        }
        let e = t.get_mut(key).unwrap();
        if e.array_of_tables {
            return Err(Error {
                lo: *lo,
                hi: *hi,
                message: format!("`{key}` is an array of tables"),
            });
        }
        t = descend(e, *lo, *hi)?;
        if t.closed {
            return Err(Error {
                lo: *lo,
                hi: *hi,
                message: format!("the inline table `{key}` can't be extended"),
            });
        }
    }
    let (key, lo, hi) = last;
    if t.get(key).is_some() {
        return Err(Error {
            lo: *lo,
            hi: *hi,
            message: format!("the key `{key}` is defined twice"),
        });
    }
    let mut e = new_entry(key, *lo, *hi, Value::Bool(false));
    e.item = item;
    t.entries.push(e);
    Ok(())
}

struct Reader<'a> {
    s: &'a [u8],
    text: &'a str,
    pos: usize,
}

impl Reader<'_> {
    fn eof(&self) -> bool {
        self.pos >= self.s.len()
    }

    fn peek(&self) -> u8 {
        self.s.get(self.pos).copied().unwrap_or(0)
    }

    fn error_here(&self, message: impl Into<String>) -> Error {
        let lo = self.pos.min(self.s.len()) as u32;
        let hi = if self.eof() {
            lo
        } else {
            let ch = self.text[self.pos..]
                .chars()
                .next()
                .map_or(1, char::len_utf8);
            lo + ch as u32
        };
        Error {
            lo,
            hi,
            message: message.into(),
        }
    }

    fn expect(&mut self, b: u8, what: &str) -> Result<(), Error> {
        if self.peek() == b {
            self.pos += 1;
            Ok(())
        } else {
            Err(self.error_here(format!("expected {what}")))
        }
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), b' ' | b'\t') {
            self.pos += 1;
        }
    }

    fn skip_comment(&mut self) {
        if self.peek() == b'#' {
            while !self.eof() && self.peek() != b'\n' {
                self.pos += 1;
            }
        }
    }

    fn skip_blank_lines(&mut self) {
        loop {
            self.skip_ws();
            self.skip_comment();
            match self.peek() {
                b'\n' => self.pos += 1,
                b'\r' if self.s.get(self.pos + 1) == Some(&b'\n') => self.pos += 2,
                _ => return,
            }
        }
    }

    /// Whitespace, newlines and comments, as allowed inside arrays. A lone
    /// `\r` is left in place, for the caller to report.
    fn skip_ws_newlines(&mut self) {
        self.skip_blank_lines();
    }

    fn end_of_line(&mut self) -> Result<(), Error> {
        self.skip_ws();
        self.skip_comment();
        match self.peek() {
            _ if self.eof() => Ok(()),
            b'\n' => {
                self.pos += 1;
                Ok(())
            }
            b'\r' if self.s.get(self.pos + 1) == Some(&b'\n') => {
                self.pos += 2;
                Ok(())
            }
            _ => Err(self.error_here("expected the end of the line")),
        }
    }

    /// `a.b."c d"`: a dotted key.
    fn key_path(&mut self) -> Result<Vec<(String, u32, u32)>, Error> {
        let mut path = vec![self.key()?];
        loop {
            let save = self.pos;
            self.skip_ws();
            if self.peek() == b'.' {
                self.pos += 1;
                self.skip_ws();
                path.push(self.key()?);
            } else {
                self.pos = save;
                return Ok(path);
            }
        }
    }

    fn key(&mut self) -> Result<(String, u32, u32), Error> {
        let lo = self.pos as u32;
        let key = match self.peek() {
            b'"' => self.basic_string()?,
            b'\'' => self.literal_string()?,
            c if is_bare(c) => {
                let start = self.pos;
                while is_bare(self.peek()) {
                    self.pos += 1;
                }
                self.text[start..self.pos].to_string()
            }
            _ => return Err(self.error_here("expected a key")),
        };
        Ok((key, lo, self.pos as u32))
    }

    fn value(&mut self) -> Result<Item, Error> {
        let lo = self.pos as u32;
        let value = match self.peek() {
            b'"' if self.s[self.pos..].starts_with(b"\"\"\"") => Value::Str(self.multiline(b'"')?),
            b'\'' if self.s[self.pos..].starts_with(b"'''") => Value::Str(self.multiline(b'\'')?),
            b'"' => Value::Str(self.basic_string()?),
            b'\'' => Value::Str(self.literal_string()?),
            b'[' => self.array()?,
            b'{' => self.inline_table()?,
            b't' if self.s[self.pos..].starts_with(b"true") => {
                self.pos += 4;
                Value::Bool(true)
            }
            b'f' if self.s[self.pos..].starts_with(b"false") => {
                self.pos += 5;
                Value::Bool(false)
            }
            c if c.is_ascii_digit() || matches!(c, b'+' | b'-' | b'i' | b'n') => self.number()?,
            _ => return Err(self.error_here("expected a value")),
        };
        Ok(Item {
            value,
            lo,
            hi: self.pos as u32,
        })
    }

    fn array(&mut self) -> Result<Value, Error> {
        self.pos += 1;
        let mut items = Vec::new();
        loop {
            self.skip_ws_newlines();
            if self.peek() == b']' {
                self.pos += 1;
                return Ok(Value::Array(items));
            }
            items.push(self.value()?);
            self.skip_ws_newlines();
            match self.peek() {
                b',' => self.pos += 1,
                b']' => {}
                _ => return Err(self.error_here("expected `,` or `]` in the array")),
            }
        }
    }

    fn inline_table(&mut self) -> Result<Value, Error> {
        self.pos += 1;
        let mut t = Table::default();
        self.skip_ws();
        if self.peek() == b'}' {
            self.pos += 1;
            t.closed = true;
            return Ok(Value::Table(t));
        }
        loop {
            self.skip_ws();
            let path = self.key_path()?;
            self.skip_ws();
            self.expect(b'=', "`=` after the key")?;
            self.skip_ws();
            let item = self.value()?;
            insert(&mut t, &path, item)?;
            self.skip_ws();
            match self.peek() {
                b',' => self.pos += 1,
                b'}' => {
                    self.pos += 1;
                    t.closed = true;
                    return Ok(Value::Table(t));
                }
                _ => {
                    return Err(
                        self.error_here("expected `,` or `}` in the inline table, on one line")
                    );
                }
            }
        }
    }

    fn basic_string(&mut self) -> Result<String, Error> {
        let lo = self.pos;
        self.pos += 1;
        let mut out = String::new();
        loop {
            match self.peek() {
                b'"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => out.push(self.escape()?),
                b'\n' | b'\r' => break,
                _ if self.eof() => break,
                _ => {
                    let ch = self.text[self.pos..].chars().next().unwrap();
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
        Err(Error {
            lo: lo as u32,
            hi: self.pos as u32,
            message: "string with no closing `\"`".into(),
        })
    }

    fn literal_string(&mut self) -> Result<String, Error> {
        let lo = self.pos;
        self.pos += 1;
        let start = self.pos;
        while !self.eof() && !matches!(self.peek(), b'\'' | b'\n' | b'\r') {
            self.pos += 1;
        }
        if self.peek() != b'\'' {
            return Err(Error {
                lo: lo as u32,
                hi: self.pos as u32,
                message: "string with no closing `'`".into(),
            });
        }
        let s = self.text[start..self.pos].to_string();
        self.pos += 1;
        Ok(s)
    }

    /// `"""…"""` or `'''…'''`. A newline right after the opening quotes is
    /// dropped; in the basic form, `\` at the end of a line joins the lines.
    fn multiline(&mut self, quote: u8) -> Result<String, Error> {
        let lo = self.pos;
        self.pos += 3;
        if self.s[self.pos..].starts_with(b"\r\n") {
            self.pos += 2;
        } else if self.peek() == b'\n' {
            self.pos += 1;
        }
        let mut out = String::new();
        loop {
            if self.eof() {
                return Err(Error {
                    lo: lo as u32,
                    hi: self.pos as u32,
                    message: "multi-line string with no closing quotes".into(),
                });
            }
            if self.peek() == quote && self.s[self.pos..].starts_with(&[quote; 3]) {
                // Up to two quotes just before the closing ones belong to the text.
                let mut n = 3;
                while n < 5 && self.s.get(self.pos + n) == Some(&quote) {
                    n += 1;
                }
                for _ in 3..n {
                    out.push(quote as char);
                }
                self.pos += n;
                return Ok(out);
            }
            if quote == b'"' && self.peek() == b'\\' {
                let after = &self.s[self.pos + 1..];
                let rest = after
                    .iter()
                    .position(|c| !matches!(c, b' ' | b'\t'))
                    .unwrap_or(after.len());
                if matches!(after.get(rest), Some(b'\n' | b'\r')) {
                    self.pos += 1;
                    while matches!(self.peek(), b' ' | b'\t' | b'\n' | b'\r') {
                        self.pos += 1;
                    }
                    continue;
                }
                out.push(self.escape()?);
                continue;
            }
            let ch = self.text[self.pos..].chars().next().unwrap();
            out.push(ch);
            self.pos += ch.len_utf8();
        }
    }

    fn escape(&mut self) -> Result<char, Error> {
        let lo = self.pos;
        self.pos += 1;
        let unknown = |hi: usize| Error {
            lo: lo as u32,
            hi: hi as u32,
            message: "unknown escape in a string".into(),
        };
        let Some(c) = self.text.get(self.pos..).and_then(|t| t.chars().next()) else {
            return Err(unknown(self.pos.min(self.s.len())));
        };
        self.pos += c.len_utf8();
        let simple = match c {
            'b' => Some('\u{8}'),
            't' => Some('\t'),
            'n' => Some('\n'),
            'f' => Some('\u{c}'),
            'r' => Some('\r'),
            '"' => Some('"'),
            '\\' => Some('\\'),
            _ => None,
        };
        if let Some(ch) = simple {
            return Ok(ch);
        }
        let digits = match c {
            'u' => 4,
            'U' => 8,
            _ => return Err(unknown(self.pos)),
        };
        let hex = self.text.get(self.pos..self.pos + digits).unwrap_or("");
        let ch = u32::from_str_radix(hex, 16).ok().and_then(char::from_u32);
        match ch {
            Some(ch) if hex.len() == digits => {
                self.pos += digits;
                Ok(ch)
            }
            _ => Err(Error {
                lo: lo as u32,
                hi: (self.pos + hex.len()) as u32,
                message: "invalid unicode escape".into(),
            }),
        }
    }

    fn number(&mut self) -> Result<Value, Error> {
        let lo = self.pos;
        while matches!(self.peek(), b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'+' | b'-' | b'.' | b':')
        {
            self.pos += 1;
        }
        let raw = &self.text[lo..self.pos];
        let bad = |message: &str| Error {
            lo: lo as u32,
            hi: (lo + raw.len()) as u32,
            message: message.into(),
        };
        if raw.contains(':') || (raw.len() >= 5 && raw.as_bytes()[4] == b'-') {
            return Err(bad("dates and times aren't used in `tsootr.toml`"));
        }
        let (sign, body) = match raw.as_bytes()[0] {
            b'+' => (1, &raw[1..]),
            b'-' => (-1, &raw[1..]),
            _ => (1, raw),
        };
        match body {
            "inf" => return Ok(Value::Float(sign as f64 * f64::INFINITY)),
            "nan" => return Ok(Value::Float(f64::NAN)),
            _ => {}
        }
        let underscores_ok = !body.starts_with('_')
            && !body.ends_with('_')
            && !body.contains("__")
            && !body.contains("_.")
            && !body.contains("._");
        if !underscores_ok {
            return Err(bad("`_` must be between digits"));
        }
        let digits = body.replace('_', "");
        let radix = match digits.get(..2) {
            Some("0x") => 16,
            Some("0o") => 8,
            Some("0b") => 2,
            _ => 10,
        };
        if radix != 10 {
            if sign == -1 || raw.starts_with('+') {
                return Err(bad("a hexadecimal, octal or binary number has no sign"));
            }
            return i64::from_str_radix(&digits[2..], radix)
                .map(Value::Int)
                .map_err(|_| bad("invalid number"));
        }
        let is_float = digits.contains(['.', 'e', 'E']);
        if digits.len() > 1 && digits.starts_with('0') && !digits.starts_with("0.") && !is_float {
            return Err(bad("a decimal integer can't start with `0`"));
        }
        if is_float {
            let ok = digits
                .split(['e', 'E'])
                .next()
                .is_some_and(|m| !m.starts_with('.') && !m.ends_with('.'));
            return match digits.parse::<f64>() {
                Ok(f) if ok => Ok(Value::Float(sign as f64 * f)),
                _ => Err(bad("invalid number")),
            };
        }
        digits
            .parse::<i64>()
            .ok()
            .and_then(|n| n.checked_mul(sign))
            .map(Value::Int)
            .ok_or_else(|| bad("invalid integer"))
    }
}

fn is_bare(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'-'
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The document as `path = value` lines, for compact assertions. An
    /// array shows the source text of each item, which checks the spans.
    fn flat(text: &str) -> String {
        fn walk(t: &Table, prefix: &str, text: &str, out: &mut String) {
            for e in &t.entries {
                let path = if prefix.is_empty() {
                    e.key.clone()
                } else {
                    format!("{prefix}.{}", e.key)
                };
                item(&e.item, &path, text, out);
            }
        }
        fn item(i: &Item, path: &str, text: &str, out: &mut String) {
            match &i.value {
                Value::Table(t) => walk(t, path, text, out),
                Value::Array(items)
                    if items.iter().all(|x| matches!(x.value, Value::Table(_)))
                        && !items.is_empty() =>
                {
                    for (n, x) in items.iter().enumerate() {
                        item(x, &format!("{path}[{n}]"), text, out);
                    }
                }
                Value::Array(items) => {
                    let parts: Vec<&str> = items
                        .iter()
                        .map(|x| &text[x.lo as usize..x.hi as usize])
                        .collect();
                    out.push_str(&format!("{path} = [{}]\n", parts.join(", ")));
                }
                v => out.push_str(&format!("{path} = {v:?}\n")),
            }
        }
        let mut out = String::new();
        match parse(text) {
            Ok(t) => walk(&t, "", text, &mut out),
            Err(e) => out = format!("error {}..{}: {}", e.lo, e.hi, e.message),
        }
        out
    }

    #[test]
    fn manifest_shapes() {
        let got = flat(
            r#"
# a comment
[package]
name = "myapp"   # trailing comment
version = '0.3.0'

[dependencies]
"github.com/acme/stripe" = "1.4"
"github.com/tsootr/postgres" = { version = "2.1", features = ["tls"] }

[[bin]]
name = "server"

[[bin]]
name = "migrate"

[build]
release.lto = true
targets = [
    "linux-x64",   # comment in an array
    "linux-arm64",
]
steps = 1_000_000
"#,
        );
        assert_eq!(
            got,
            r#"package.name = Str("myapp")
package.version = Str("0.3.0")
dependencies.github.com/acme/stripe = Str("1.4")
dependencies.github.com/tsootr/postgres.version = Str("2.1")
dependencies.github.com/tsootr/postgres.features = ["tls"]
bin[0].name = Str("server")
bin[1].name = Str("migrate")
build.release.lto = Bool(true)
build.targets = ["linux-x64", "linux-arm64"]
build.steps = Int(1000000)
"#
        );
    }

    #[test]
    fn values() {
        assert_eq!(
            flat("a = -0x10"),
            "error 4..9: a hexadecimal, octal or binary number has no sign"
        );
        assert_eq!(flat("a = 0x1f"), "a = Int(31)\n");
        assert_eq!(flat("a = 1.5e3"), "a = Float(1500.0)\n");
        assert_eq!(flat("a = \"\\u00e9\\t\""), "a = Str(\"é\\t\")\n");
        assert_eq!(flat("a = \"\"\"\nx\\\n   y\"\"\""), "a = Str(\"xy\")\n");
        assert_eq!(flat("a = '''\nraw\\n'''"), "a = Str(\"raw\\\\n\")\n");
        assert_eq!(
            flat("a = 1979-05-27"),
            "error 4..14: dates and times aren't used in `tsootr.toml`"
        );
        assert_eq!(flat("a = {}"), "");
        assert_eq!(flat("a = []"), "a = []\n");
    }

    #[test]
    fn errors() {
        assert_eq!(
            flat("a = 1\na = 2"),
            "error 6..7: the key `a` is defined twice"
        );
        assert_eq!(
            flat("[t]\n[t]"),
            "error 5..6: the table `t` is defined twice"
        );
        assert_eq!(
            flat("a = 1\n[a]"),
            "error 7..8: `a` is already an integer, not a table"
        );
        assert_eq!(flat("a = \"x"), "error 4..6: string with no closing `\"`");
        assert_eq!(
            flat("a = 1 b = 2"),
            "error 6..7: expected the end of the line"
        );
        assert_eq!(
            flat("[t"),
            "error 2..2: expected `]` to end the table header"
        );
        assert_eq!(
            flat("a = {b = 1}\n[a.c]"),
            "error 13..14: the inline table `a` can't be extended"
        );
        assert_eq!(
            flat("a = 01"),
            "error 4..6: a decimal integer can't start with `0`"
        );
        assert_eq!(flat("= 1"), "error 0..1: expected a key");
        assert_eq!(flat("\u{feff}a = 1\r\nb = 2\r\n"), flat("a = 1\nb = 2\n"));
        assert_eq!(flat("a = [1,\r2]"), "error 7..8: expected a value");
        assert_eq!(
            flat("a = \"\\é\""),
            "error 5..8: unknown escape in a string"
        );
    }

    #[test]
    fn implicit_table_then_header() {
        assert_eq!(
            flat("[a.b]\nx = 1\n[a]\ny = 2"),
            "a.b.x = Int(1)\na.y = Int(2)\n"
        );
    }
}
