//! The values of literals (`https://github.com/tsootr/reference/blob/main/grammar.md`, lexical grammar).
//! The lexer has reported malformed ones, so these functions only answer
//! `None` for them.

use crate::{Element, Node, SyntaxKind as K};

/// The value of an integer literal: `1_000`, `0xff`, `0b101`.
pub fn int(text: &str) -> Option<u128> {
    let t = text.replace('_', "");
    let (digits, radix) = match t.get(..2) {
        Some("0x") => (&t[2..], 16),
        Some("0o") => (&t[2..], 8),
        Some("0b") => (&t[2..], 2),
        _ => (&t[..], 10),
    };
    u128::from_str_radix(digits, radix).ok()
}

pub fn float(text: &str) -> Option<f64> {
    text.replace('_', "").parse().ok()
}

/// The most digits of a literal of `Decimal` or `BigInt` (R2104).
pub const MAX_DIGITS: usize = 1000;

/// A number without rounding: the first divided by 10 to the power of the second. If the third
/// isn't empty, it has the digits instead of the first. `None` for one of too many digits.
pub fn exact(text: &str, negative: bool) -> Option<(i64, i64, String)> {
    let text = text.replace('_', "");
    let sign = if negative { "-" } else { "" };
    if matches!(text.get(..2), Some("0x" | "0o" | "0b")) {
        if text.len() - 2 > MAX_DIGITS {
            return None;
        }
        let small = int(&text).and_then(|n| i64::try_from(n).ok());
        return Some(match small {
            Some(n) => (if negative { -n } else { n }, 0, String::new()),
            None => (0, 0, format!("{sign}{text}")),
        });
    }
    let (number, power) = text.split_once(['e', 'E']).unwrap_or((&text, "0"));
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    let power: i64 = power.parse().ok()?;
    let scale = (fraction.len() as i64).checked_sub(power)?;
    let mut digits = format!("{whole}{fraction}");
    let most = MAX_DIGITS as i64;
    if scale > most || scale < -most || digits.len() as i64 - scale.min(0) > most {
        return None;
    }
    digits.push_str(&"0".repeat((-scale).max(0) as usize));
    let digits = format!("{sign}{digits}");
    Some(match digits.parse() {
        Ok(n) => (n, scale.max(0), String::new()),
        Err(_) => (0, scale.max(0), digits),
    })
}

/// The nanoseconds of a duration literal: `5s`, `1.5ms`.
pub fn duration(text: &str) -> Option<i64> {
    let t = text.replace('_', "");
    let at = t.find(|c: char| c.is_ascii_alphabetic() && c != 'e' && c != 'E')?;
    let (number, unit) = t.split_at(at);
    let scale: i128 = match unit {
        "ns" => 1,
        "us" => 1_000,
        "ms" => 1_000_000,
        "s" => 1_000_000_000,
        "m" => 60 * 1_000_000_000,
        "h" => 3_600 * 1_000_000_000,
        "d" => 86_400 * 1_000_000_000,
        _ => return None,
    };
    let n = match number.parse::<i128>() {
        Ok(n) => n.checked_mul(scale)?,
        Err(_) => (number.parse::<f64>().ok()? * scale as f64).round() as i128,
    };
    n.try_into().ok()
}

/// The character of `'a'` or `'\n'`, and of the byte `b'a'`.
pub fn char(text: &str) -> Option<char> {
    let inner = text.trim_start_matches('b');
    let inner = inner.strip_prefix('\'')?.strip_suffix('\'')?;
    unescaped(inner).chars().next()
}

/// The bytes of `b"…"`.
pub fn bytes(text: &str) -> Vec<u8> {
    let inner = text.strip_prefix("b\"").and_then(|t| t.strip_suffix('"'));
    let mut rest = inner.unwrap_or_default();
    let mut out = Vec::with_capacity(rest.len());
    while let Some(at) = rest.find('\\') {
        out.extend(rest[..at].bytes());
        let escape = &rest[at..];
        let len = match escape.as_bytes().get(1) {
            Some(b'x') => 4,
            Some(b'u') => escape.find('}').map_or(escape.len(), |i| i + 1),
            _ => 2,
        };
        // A literal with an error can end too early.
        let (escape, after) = escape.split_at_checked(len).unwrap_or((escape, ""));
        match escape.strip_prefix("\\x") {
            Some(hex) => out.extend(u8::from_str_radix(hex, 16)),
            None => out.extend(unescaped(escape).bytes()),
        }
        rest = after;
    }
    out.extend(rest.bytes());
    out
}

/// The text between the values of a `STRING_EXPR`: one more piece than
/// there are values.
pub fn pieces(node: Node) -> Vec<String> {
    let (raw, parts) = parts(node);
    decode(raw, parts).iter().map(|p| written(p)).collect()
}

/// The place in the source of the byte `at` of the text of a `STRING_EXPR`,
/// in which its values are left out. At the place of a value, it is what
/// follows the value.
pub fn place(node: Node, at: usize) -> u32 {
    let (raw, parts) = parts(node);
    let mut left = at;
    let ends = parts.iter().map(|(text, lo)| lo + text.len() as u32);
    let ends: Vec<u32> = ends.collect();
    for c in decode(raw, parts).iter().flatten() {
        if left < c.0.len_utf8() {
            return c.1;
        }
        left -= c.0.len_utf8();
    }
    // The closing quotes.
    ends.last().map_or(node.range().0, |e| e - 1)
}

/// A character of a literal, and where it is written.
type Placed = (char, u32);

/// The tokens of a `STRING_EXPR` with their places, and whether it is raw.
fn parts(node: Node<'_>) -> (bool, Vec<(&str, u32)>) {
    let mut raw = false;
    let mut parts = Vec::new();
    for c in node.children() {
        if let Element::Token(t) = c {
            match t.kind() {
                K::IDENT => raw = matches!(t.text(), "r" | "re"),
                K::STRING | K::STR_HEAD | K::STR_MID | K::STR_TAIL => {
                    parts.push((t.text(), t.range().0))
                }
                _ => {}
            }
        }
    }
    (raw, parts)
}

/// The text of a string token without values, as written in a pattern.
pub fn text(token: &str) -> String {
    let parts = decode(false, vec![(token, 0)]);
    parts.first().map_or(String::new(), |p| written(p))
}

fn written(piece: &[Placed]) -> String {
    piece.iter().map(|c| c.0).collect()
}

fn decode(mut raw: bool, mut parts: Vec<(&str, u32)>) -> Vec<Vec<Placed>> {
    let Some(first) = parts.first_mut() else {
        return Vec::new();
    };
    if let Some(rest) = first.0.strip_prefix('r') {
        raw = true;
        *first = (rest, first.1 + 1);
    }
    let triple = first.0.starts_with("\"\"\"");
    let quotes = if triple { "\"\"\"" } else { "\"" };
    let last = parts.len() - 1;
    let mut texts = Vec::new();
    for (i, (p, lo)) in parts.iter().enumerate() {
        // Each part is between quotes or braces.
        let open = if i == 0 { quotes } else { "}" };
        let close = if i == last { quotes } else { "{" };
        let (p, lo) = match p.strip_prefix(open) {
            Some(rest) => (rest, lo + open.len() as u32),
            None => (*p, *lo),
        };
        let p = p.strip_suffix(close).unwrap_or(p);
        // A line break is `\n`, also in a file with the line ends of Windows.
        let inside = |at: usize| !p[at..].starts_with("\r\n");
        let placed = p.char_indices().filter(|(at, _)| inside(*at));
        let placed = placed.map(|(at, c)| (c, lo + at as u32));
        texts.push(placed.collect::<Vec<Placed>>());
    }
    if triple {
        unindent(&mut texts);
    }
    if raw {
        return texts;
    }
    texts.iter().map(|t| unescape(t, true)).collect()
}

fn starts_with(text: &[Placed], start: &str) -> bool {
    start.chars().zip(text).filter(|(a, b)| *a == b.0).count() == start.len()
}

fn is_blank(c: &Placed) -> bool {
    matches!(c.0, ' ' | '\t')
}

/// Removes the first newline and the common indentation of a literal on
/// several lines.
fn unindent(texts: &mut [Vec<Placed>]) {
    let first = &mut texts[0];
    if !starts_with(first, "\n") {
        return;
    }
    let mut common = usize::MAX;
    for t in texts.iter() {
        let lines: Vec<&[Placed]> = t.split(|c| c.0 == '\n').skip(1).collect();
        for (j, line) in lines.iter().enumerate() {
            let indent = line.iter().take_while(|c| is_blank(c)).count();
            let ends_text = j + 1 == lines.len();
            // A blank line has no indentation of its own. The line of the
            // closing quotes, and one that goes on with a value, do.
            if !ends_text && indent == line.len() {
                continue;
            }
            common = common.min(indent);
        }
    }
    if common == usize::MAX {
        common = 0;
    }
    for t in texts.iter_mut() {
        let mut left = 0;
        t.retain(|c| {
            let keep = left == 0 || !is_blank(c);
            left = match c.0 {
                '\n' => common,
                _ if keep => 0,
                _ => left - 1,
            };
            keep
        });
    }
    texts[0].remove(0);
}

/// `text` with its escapes replaced; in a string, also `{{` and `}}`.
fn unescape(text: &[Placed], braces: bool) -> Vec<Placed> {
    let mut out = Vec::with_capacity(text.len());
    let mut chars = text.iter().copied().peekable();
    while let Some((c, at)) = chars.next() {
        match c {
            '\\' => match chars.next().map(|c| c.0) {
                Some('n') => out.push(('\n', at)),
                Some('t') => out.push(('\t', at)),
                Some('r') => out.push(('\r', at)),
                Some('0') => out.push(('\0', at)),
                // Only in a byte, `b'\xE9'`.
                Some('x') => {
                    let hex: String = chars.by_ref().take(2).map(|c| c.0).collect();
                    let n = u8::from_str_radix(&hex, 16).ok();
                    out.extend(n.map(|b| (char::from(b), at)));
                }
                Some('u') => {
                    let hex = chars.by_ref().skip(1).map(|c| c.0);
                    let hex: String = hex.take_while(|c| *c != '}').collect();
                    let n = u32::from_str_radix(&hex.replace('_', ""), 16).ok();
                    out.extend(n.and_then(char::from_u32).map(|c| (c, at)));
                }
                Some(c) => out.push((c, at)),
                None => {}
            },
            '{' | '}' if braces => {
                chars.next_if(|next| next.0 == c);
                out.push((c, at));
            }
            c => out.push((c, at)),
        }
    }
    out
}

/// The text of a character or of bytes between their quotes.
fn unescaped(text: &str) -> String {
    let placed: Vec<Placed> = text.chars().map(|c| (c, 0)).collect();
    written(&unescape(&placed, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(src: &str) -> Vec<String> {
        let p = crate::parse_doc_block(&format!("{src};"));
        assert!(p.errors.is_empty(), "{src}: {:?}", p.errors);
        let mut stack = vec![p.root()];
        while let Some(n) = stack.pop() {
            if n.kind() == K::STRING_EXPR {
                return pieces(n);
            }
            stack.extend(n.child_nodes());
        }
        panic!("no string in {src}");
    }

    #[test]
    fn numbers() {
        assert_eq!(int("1_000"), Some(1000));
        assert_eq!(int("0xff"), Some(255));
        assert_eq!(int("0o17"), Some(15));
        assert_eq!(int("0b101"), Some(5));
        assert_eq!(float("1_0.5e2"), Some(1050.0));
        assert_eq!(duration("5s"), Some(5_000_000_000));
        assert_eq!(duration("1.5ms"), Some(1_500_000));
        assert_eq!(duration("1d"), Some(86_400_000_000_000));
        assert_eq!(char(r"b'\xE9'"), Some('\u{e9}'));
        assert_eq!(bytes(r#"b"a\\x\xE0\n\u{e9}{""#), b"a\\x\xE0\n\xC3\xA9{");
        assert_eq!(char("'a'"), Some('a'));
        assert_eq!(char(r"'\u{1F600}'"), Some('\u{1F600}'));
        assert_eq!(char(r"b'\n'"), Some('\n'));
        assert_eq!(char(r"'\''"), Some('\''));
        assert_eq!(char("'{'"), Some('{'));
    }

    #[test]
    fn strings() {
        assert_eq!(parsed(r#""a\tb {{x}} \{""#), ["a\tb {x} {"]);
        assert_eq!(parsed(r#""""#), [""]);
        assert_eq!(parsed(r#""{1} and {2}!""#), ["", " and ", "!"]);
        assert_eq!(parsed(r#"r"a\d{3}""#), [r"a\d{3}"]);
        let windows = "\"\"\"\r\n  a\\r\r\n\r\n    b {1}\r\n  c\r\n  \"\"\"";
        assert_eq!(parsed(windows), ["a\r\n\n  b ", "\nc\n"]);
        assert_eq!(parsed("r\"\"\"a\r\nb\"\"\""), ["a\nb"]);
        assert_eq!(parsed("\"\"\"one \"line\" \"\"\""), ["one \"line\" "]);
        assert_eq!(
            parsed("\"\"\"\n    a\n      b\n\n    {1} c\n    \"\"\""),
            ["a\n  b\n\n", " c\n"]
        );
        assert_eq!(text(r#""a\n""#), "a\n");
        // The line of the closing quotes counts too.
        assert_eq!(parsed("\"\"\"\n    a\n  \"\"\""), ["  a\n"]);
    }

    /// Every byte of the text is found where it is written.
    #[test]
    fn places() {
        for (src, at, found) in [
            (r#"x"abc""#, 1, "bc\""),
            (r#"x"a\n\u{e9}b{v}c""#, 1, r"\n\u{e9}b{v}c"),
            (r#"x"a\n\u{e9}b{v}c""#, 2, r"\u{e9}b{v}c"),
            (r#"x"a\n\u{e9}b{v}c""#, 4, "b{v}c"),
            (r#"x"a\n\u{e9}b{v}c""#, 5, "c"),
            (r#"x"a{v}""#, 1, "\""),
            ("x\"\"\"\n    ab\n      {v} c\n    \"\"\"", 3, "  {v}"),
            ("x\"\"\"\n    ab\n      {v} c\n    \"\"\"", 6, "c\n"),
        ] {
            let p = crate::parse_doc_block(&format!("{src};"));
            let mut stack = vec![p.root()];
            let mut n = p.root();
            while let Some(c) = stack.pop() {
                n = if c.kind() == K::STRING_EXPR { c } else { n };
                stack.extend(c.child_nodes());
            }
            let place = place(n, at) as usize;
            assert!(
                src[place..].starts_with(found),
                "{src} {at}: {}",
                &src[place..]
            );
        }
    }
}
