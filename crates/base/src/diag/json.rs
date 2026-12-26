//! The JSON form of a diagnostic, as shown in chapter 17 of the book.

use super::{DiagId, Diagnostic, Label};
use crate::source::{SourceMap, Span};
use std::fmt::Write as _;

/// The address of the online explanation of each code.
const DOCS_URL: &str = "https://lang.tsootr.org/errors/";

impl Diagnostic {
    /// The diagnostic as one line of JSON.
    pub fn to_json(&self, map: &SourceMap) -> String {
        let mut o = String::from("{");
        match self.id {
            Some(id) => field_str(&mut o, "code", id.as_str()),
            None => o.push_str("\"code\":null"),
        }
        o.push(',');
        field_str(&mut o, "severity", self.severity.as_str());
        o.push(',');
        field_str(&mut o, "message", &self.message);
        o.push_str(",\"primary\":");
        match &self.primary {
            Some(l) => label(&mut o, map, l),
            None => o.push_str("null"),
        }
        o.push_str(",\"secondary\":[");
        for (i, l) in self.secondary.iter().enumerate() {
            if i > 0 {
                o.push(',');
            }
            label(&mut o, map, l);
        }
        o.push_str("],\"help\":");
        str_array(&mut o, &self.help);
        o.push_str(",\"notes\":");
        str_array(&mut o, &self.notes);
        o.push_str(",\"fixes\":[");
        for (i, f) in self.fixes.iter().enumerate() {
            if i > 0 {
                o.push(',');
            }
            o.push('{');
            field_str(&mut o, "title", &f.title);
            o.push_str(",\"edits\":[");
            for (j, e) in f.edits.iter().enumerate() {
                if j > 0 {
                    o.push(',');
                }
                o.push('{');
                field_str(&mut o, "file", &map.file(e.span.file).path);
                o.push_str(",\"range\":");
                range(&mut o, map, e.span);
                o.push(',');
                field_str(&mut o, "text", &e.text);
                o.push('}');
            }
            o.push_str("]}");
        }
        o.push(']');
        if let Some(DiagId::Code(c)) = self.id {
            o.push(',');
            field_str(&mut o, "docs", &format!("{DOCS_URL}{c}"));
        }
        o.push('}');
        o
    }
}

fn label(o: &mut String, map: &SourceMap, l: &Label) {
    let pos = map.start(l.span);
    o.push('{');
    field_str(o, "file", &map.file(l.span.file).path);
    let _ = write!(o, ",\"line\":{},\"col\":{},", pos.line, pos.col);
    field_str(o, "label", &l.message);
    o.push('}');
}

fn range(o: &mut String, map: &SourceMap, span: Span) {
    let (a, b) = (map.start(span), map.end(span));
    let _ = write!(o, "[[{},{}],[{},{}]]", a.line, a.col, b.line, b.col);
}

fn str_array(o: &mut String, items: &[String]) {
    o.push('[');
    for (i, s) in items.iter().enumerate() {
        if i > 0 {
            o.push(',');
        }
        string(o, s);
    }
    o.push(']');
}

fn field_str(o: &mut String, name: &str, value: &str) {
    string(o, name);
    o.push(':');
    string(o, value);
}

/// Writes `s` as a JSON string.
pub fn string(o: &mut String, s: &str) {
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(o, "\\u{:04x}", c as u32);
            }
            c => o.push(c),
        }
    }
    o.push('"');
}
