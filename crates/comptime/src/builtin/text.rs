//! `Str` and `Char`, parsing, and format specifiers.

use super::hash::feed;
use super::num::{fits, limits};
use super::scalar::ordering;
use super::{Args, Native, Run};
use crate::Fault;
use crate::run::{Machine, Stop, panic};
use crate::value::Value;
use std::rc::Rc;
use types::format::FormatSpec;
use types::{Scalar, Ty, TyKind, pool};

fn strs<'s>(parts: impl Iterator<Item = &'s str>) -> Result<Value, Stop> {
    Ok(Value::Many(parts.map(Value::str).collect()))
}

fn offset(at: Option<usize>) -> Result<Value, Stop> {
    Ok(Value::option(at.map(|i| Value::Int(i as i128))))
}

fn chr(m: &Machine<'_>, v: &Value) -> Result<char, Stop> {
    Ok(char::from_u32(m.int(v)? as u32).unwrap_or('\u{fffd}'))
}

/// A character in single quotes, with escapes.
pub fn quote_char(c: char) -> String {
    match c {
        '\'' => "'\\''".into(),
        '"' => "'\"'".into(),
        c => format!("'{}'", escape(c)),
    }
}

fn escape(c: char) -> String {
    match c {
        '\n' => "\\n".into(),
        '\r' => "\\r".into(),
        '\t' => "\\t".into(),
        '\0' => "\\0".into(),
        '\\' => "\\\\".into(),
        '"' => "\\\"".into(),
        c if c.is_control() => format!("\\u{{{:x}}}", c as u32),
        c => c.to_string(),
    }
}

pub fn quote(s: &str) -> String {
    let inside: String = s.chars().map(escape).collect();
    format!("\"{inside}\"")
}

/// What the hash of a text or of bytes depends on.
pub fn hash_words(b: &[u8]) -> Vec<u64> {
    let word = |b: &[u8]| b.iter().rev().fold(0u64, |w, b| w << 8 | *b as u64);
    let mut words: Vec<u64> = b.chunks(8).map(word).collect();
    words.push(b.len() as u64);
    words
}

/// Changes a text in place.
fn change(m: &mut Machine<'_>, v: &Value, f: impl FnOnce(&mut String)) -> Result<Value, Stop> {
    let p = m.path_of(v)?;
    if let Value::Str(s) = m.at_mut(&p)? {
        // One that others share is copied.
        let before = if Rc::strong_count(s) == 1 { s.len() } else { 0 };
        f(Rc::make_mut(s));
        let new = s.len().saturating_sub(before);
        m.count_memory(new);
    }
    Ok(Value::Unit)
}

/// How long `s` is at most once `to` stands for the first `n` places of
/// `from`.
fn grown(s: &str, from: &str, to: &str, n: usize) -> Option<usize> {
    // Most texts are short: there is no need to look for the places.
    let most = s
        .len()
        .checked_add((s.len() + 1).min(n).checked_mul(to.len())?)?;
    match most < 1 << 16 {
        true => Some(0),
        false => s
            .len()
            .checked_add(s.matches(from).take(n).count() * to.len()),
    }
}

/// A place in a text must be between two characters.
fn boundary(s: &str, at: usize) -> Result<(), Stop> {
    match s.is_char_boundary(at) {
        true => Ok(()),
        false => panic(format!("byte {at} is inside a character")),
    }
}

macro_rules! chars {
    ($f:expr) => {
        |m, _, a| {
            let f: fn(char) -> bool = $f;
            Ok(Value::Bool(f(chr(m, &a[0])?)))
        }
    };
}

/// The only character of a case conversion, or the character itself.
fn single(c: char, mut to: impl Iterator<Item = char>) -> char {
    match (to.next(), to.next()) {
        (Some(x), None) => x,
        _ => c,
    }
}

pub const TABLE: &[(&str, Run)] = &[
    ("Str.len", |m, _, a| {
        Ok(Value::Int(m.text(&a[0])?.len() as i128))
    }),
    ("Str.starts_with", |m, _, a| {
        Ok(Value::Bool(m.text(&a[0])?.starts_with(m.text(&a[1])?)))
    }),
    ("Str.ends_with", |m, _, a| {
        Ok(Value::Bool(m.text(&a[0])?.ends_with(m.text(&a[1])?)))
    }),
    ("Str.find", |m, _, a| {
        offset(m.text(&a[0])?.find(m.text(&a[1])?))
    }),
    ("Str.rfind", |m, _, a| {
        offset(m.text(&a[0])?.rfind(m.text(&a[1])?))
    }),
    ("Str.is_boundary", |m, _, a| {
        let at = m.int(&a[1])? as usize;
        Ok(Value::Bool(m.text(&a[0])?.is_char_boundary(at)))
    }),
    ("Str.slice", |m, _, a| {
        let s = m.text_rc(&a[0])?;
        let (lo, hi) = m.bounds(&a[1], s.len())?;
        boundary(&s, lo)?;
        boundary(&s, hi)?;
        Ok(Value::str(&s[lo..hi]))
    }),
    ("Str.split", |m, _, a| {
        let (s, sep) = (m.text(&a[0])?, m.text(&a[1])?);
        if sep.is_empty() {
            return panic("an empty separator");
        }
        strs(s.split(sep))
    }),
    ("Str.splitn", |m, _, a| {
        let (s, sep) = (m.text(&a[0])?, m.text(&a[1])?);
        if sep.is_empty() {
            return panic("an empty separator");
        }
        strs(s.splitn(m.int(&a[2])?.max(0) as usize, sep))
    }),
    ("Str.split_whitespace", |m, _, a| {
        strs(m.text(&a[0])?.split_whitespace())
    }),
    ("Str.lines", |m, _, a| strs(m.text(&a[0])?.lines())),
    ("Str.trim", |m, _, a| Ok(Value::str(m.text(&a[0])?.trim()))),
    ("Str.trim_start", |m, _, a| {
        Ok(Value::str(m.text(&a[0])?.trim_start()))
    }),
    ("Str.trim_end", |m, _, a| {
        Ok(Value::str(m.text(&a[0])?.trim_end()))
    }),
    ("Str.to_lower", |m, _, a| {
        Ok(Value::str(m.text(&a[0])?.to_lowercase()))
    }),
    ("Str.to_upper", |m, _, a| {
        Ok(Value::str(m.text(&a[0])?.to_uppercase()))
    }),
    ("Str.replacen", |m, _, a| {
        let (s, from, to) = (m.text(&a[0])?, m.text(&a[1])?, m.text(&a[2])?);
        let n = m.int(&a[3])?.max(0) as usize;
        let size = grown(s, from, to, n);
        m.make_room(size)?;
        let (s, from, to) = (m.text(&a[0])?, m.text(&a[1])?, m.text(&a[2])?);
        Ok(Value::str(s.replacen(from, to, n)))
    }),
    ("Str.replace", |m, _, a| {
        let (s, from, to) = (m.text(&a[0])?, m.text(&a[1])?, m.text(&a[2])?);
        let size = grown(s, from, to, usize::MAX);
        m.make_room(size)?;
        let (s, from, to) = (m.text(&a[0])?, m.text(&a[1])?, m.text(&a[2])?);
        Ok(Value::str(s.replace(from, to)))
    }),
    ("Str.repeat", |m, _, a| {
        let n = m.int(&a[1])?;
        if n < 0 {
            return panic(format!("a negative number of copies, {n}"));
        }
        let size = usize::try_from(n).ok();
        let size = size.and_then(|n| m.text(&a[0]).ok()?.len().checked_mul(n));
        m.make_room(size)?;
        Ok(Value::str(m.text(&a[0])?.repeat(n as usize)))
    }),
    ("Str.push", |m, _, a| {
        let c = chr(m, &a[1])?;
        change(m, &a[0], |s| s.push(c))
    }),
    // Only compiled code has room that isn't used.
    ("Str.reserve", |_, _, _| Ok(Value::Unit)),
    ("Str.push_str", |m, _, a| {
        let x = m.text_rc(&a[1])?;
        change(m, &a[0], |s| s.push_str(&x))
    }),
    ("Str.insert", |m, _, a| {
        let (x, at) = (m.text_rc(&a[1])?, m.int(&a[2])?);
        let s = m.text(&a[0])?;
        if at < 0 || at > s.len() as i128 {
            return panic(format!(
                "index {at} is out of bounds for length {}",
                s.len()
            ));
        }
        boundary(s, at as usize)?;
        change(m, &a[0], |s| s.insert_str(at as usize, &x))
    }),
    ("Str.truncate", |m, _, a| {
        let n = m.int(&a[1])?.max(0) as usize;
        let s = m.text(&a[0])?;
        if n >= s.len() {
            return Ok(Value::Unit);
        }
        boundary(s, n)?;
        change(m, &a[0], |s| s.truncate(n))
    }),
    ("Str.char_list", |m, _, a| {
        let cs = m.text(&a[0])?.chars().map(|c| Value::Int(c as i128));
        Ok(Value::Many(cs.collect()))
    }),
    ("Str.char_from", |m, _, a| {
        let at = m.int(&a[1])? as usize;
        let c = m.text(&a[0])?.get(at..).and_then(|t| t.chars().next());
        let wrong = || Stop::Fault(Fault::Internal(format!("no character starts at {at}")));
        Ok(Value::Int(c.ok_or_else(wrong)? as i128))
    }),
    ("Contains<Str> for Str.contains", |m, _, a| {
        Ok(Value::Bool(m.text(&a[0])?.contains(m.text(&a[1])?)))
    }),
    ("Contains<Char> for Str.contains", |m, _, a| {
        let c = chr(m, &a[1])?;
        Ok(Value::Bool(m.text(&a[0])?.contains(c)))
    }),
    ("Eq for Str.eq", |m, _, a| {
        Ok(Value::Bool(m.text(&a[0])? == m.text(&a[1])?))
    }),
    ("Ord for Str.cmp", |m, _, a| {
        Ok(ordering(m.text(&a[0])?.cmp(m.text(&a[1])?)))
    }),
    ("Hash for Str.hash", |m, _, a| {
        let words = hash_words(m.text(&a[0])?.as_bytes());
        feed(m, &a[1], &words)
    }),
    ("Show for Str.show", |m, _, a| {
        Ok(Value::Str(m.text_rc(&a[0])?))
    }),
    ("Debug for Str.debug", |m, _, a| {
        Ok(Value::str(quote(m.text(&a[0])?)))
    }),
    ("Copy for Str.copy", |m, _, a| {
        Ok(Value::Str(m.text_rc(&a[0])?))
    }),
    ("Add for Str.add", |m, _, a| {
        Ok(Value::str(format!("{}{}", m.text(&a[0])?, m.text(&a[1])?)))
    }),
    ("Char.is_alphabetic", chars!(char::is_alphabetic)),
    ("Char.is_numeric", chars!(char::is_numeric)),
    ("Char.is_alphanumeric", chars!(char::is_alphanumeric)),
    ("Char.is_whitespace", chars!(char::is_whitespace)),
    ("Char.is_uppercase", chars!(char::is_uppercase)),
    ("Char.is_lowercase", chars!(char::is_lowercase)),
    ("Char.to_lower", |m, _, a| {
        let c = chr(m, &a[0])?;
        Ok(Value::Int(single(c, c.to_lowercase()) as i128))
    }),
    ("Char.to_upper", |m, _, a| {
        let c = chr(m, &a[0])?;
        Ok(Value::Int(single(c, c.to_uppercase()) as i128))
    }),
    ("Char.to_digit", |m, _, a| {
        let radix = m.int(&a[1])?;
        if !(2..=36).contains(&radix) {
            return panic(format!("a radix of {radix}; it goes from 2 to 36"));
        }
        let d = chr(m, &a[0])?.to_digit(radix as u32);
        Ok(Value::option(d.map(|d| Value::Int(d as i128))))
    }),
    ("Char.len_utf8", |m, _, a| {
        Ok(Value::Int(chr(m, &a[0])?.len_utf8() as i128))
    }),
    ("Char.to_int", |m, _, a| Ok(Value::Int(m.int(&a[0])?))),
    ("Char.from_int", |m, _, a| {
        let c = u32::try_from(m.int(&a[0])?).ok().and_then(char::from_u32);
        Ok(Value::option(c.map(|c| Value::Int(c as i128))))
    }),
    ("format_text", format_text),
    ("lines_of", |m, _, a| {
        Ok(Value::str(on_lines(m.text(&a[0])?)))
    }),
];

// ---- Parsing ----------------------------------------------------------------

fn scalar_of(n: &Native) -> Scalar {
    let ty = n.name.trim_start_matches("Parse for ");
    let ty = ty.split('.').next().unwrap_or(ty);
    Scalar::from_name(ty).unwrap_or(Scalar::Int64)
}

/// `Empty`, `BadDigit(at, char)` and `Overflow` are the cases 0, 1, 2.
pub fn parse_int(m: &mut Machine<'_>, n: &Native, a: Args<'_>) -> Result<Value, Stop> {
    let s = scalar_of(n);
    let text = m.text(&a[0])?;
    let fail = |v: u32, fields| Ok(Value::result(Err(Value::Enum(v, fields))));
    if text.is_empty() {
        return fail(0, Vec::new());
    }
    let signed = limits(s).0 < 0;
    let digits = match text.strip_prefix('+') {
        Some(d) => d,
        None if signed => text.strip_prefix('-').unwrap_or(text),
        None => text,
    };
    let minus = signed && text.starts_with('-');
    if digits.is_empty() {
        let c = text.chars().next().unwrap_or(' ');
        return fail(1, vec![Value::Int(0), Value::Int(c as i128)]);
    }
    let mut out: Option<i128> = Some(0);
    let mut large: Option<u128> = Some(0);
    for (i, c) in digits.char_indices() {
        let Some(d) = c.to_digit(10) else {
            let at = (text.len() - digits.len() + i) as i128;
            return fail(1, vec![Value::Int(at), Value::Int(c as i128)]);
        };
        let d = d as i128;
        large = large.and_then(|x| x.checked_mul(10)?.checked_add(d as u128));
        out = out.and_then(|x| x.checked_mul(10)?.checked_add(if minus { -d } else { d }));
    }
    let value = match s {
        Scalar::UInt128 => large.map(|x| x as i128),
        _ => out.filter(|x| fits(*x, s)),
    };
    match value {
        Some(x) => Ok(Value::result(Ok(Value::Int(x)))),
        None => fail(2, Vec::new()),
    }
}

pub fn parse_float(m: &mut Machine<'_>, n: &Native, a: Args<'_>) -> Result<Value, Stop> {
    let text = m.text(&a[0])?;
    let x: Option<f64> = text.parse().ok();
    Ok(Value::result(match x {
        Some(x) => Ok(Value::Float(super::num::round_to(x, scalar_of(n)))),
        None => Err(Value::Enum(!text.is_empty() as u32, Vec::new())),
    }))
}

pub fn parse_bool(m: &mut Machine<'_>, _: &Native, a: Args<'_>) -> Result<Value, Stop> {
    Ok(Value::result(match m.text(&a[0])? {
        "true" => Ok(Value::Bool(true)),
        "false" => Ok(Value::Bool(false)),
        s => Err(Value::Enum(!s.is_empty() as u32, Vec::new())),
    }))
}

// ---- Format specifiers --------------------------------------------------------

/// `format_text<T>(x, shown, spec)`: `"{x:spec}"`, where `shown` is `x` as
/// `Show` shows it.
fn format_text(m: &mut Machine<'_>, n: &Native, a: Args<'_>) -> Result<Value, Stop> {
    let s = scalar_kind(m, n.targs[0]);
    let x = m.follow(&a[0])?;
    let mut text = m.text(&a[1])?.to_string();
    let written = m.text(&a[2])?;
    // The checker lets only right ones through (`E0217`).
    let Some(spec) = FormatSpec::parse(written) else {
        return panic(format!("`{written}` isn't a format specifier"));
    };
    match (spec.form, x, spec.decimals) {
        (None, Value::Float(x), Some(d)) => text = format!("{x:.d$}"),
        // Of a text, the first characters.
        (None, _, Some(d)) => text = text.chars().take(d).collect(),
        (None, _, None) => {}
        (Some('e'), Value::Float(x), Some(d)) => text = format!("{x:.d$e}"),
        (Some('e'), Value::Float(x), None) => text = format!("{x:e}"),
        (Some('e'), Value::Int(x), _) => text = format!("{x:e}"),
        (Some(form), Value::Int(x), _) => {
            let bits = s.map_or(64, |s| s.size() * 8);
            let u = match bits {
                128 => *x as u128,
                n => *x as u128 & ((1 << n) - 1),
            };
            text = match form {
                'x' => format!("{u:x}"),
                'X' => format!("{u:X}"),
                'b' => format!("{u:b}"),
                _ => format!("{u:o}"),
            };
        }
        _ => return panic(format!("`{written}` doesn't work on this value")),
    }
    let missing = spec.width.saturating_sub(text.chars().count());
    if spec.zeros {
        let at = text.starts_with('-') as usize;
        text.insert_str(at, &"0".repeat(missing));
        return Ok(Value::str(text));
    }
    // Numbers go to the right, everything else to the left.
    let number = matches!(x, Value::Int(_) | Value::Float(_)) && s != Some(Scalar::Char);
    let left = match spec.side {
        Some('<') => 0,
        Some('>') => missing,
        Some(_) => missing / 2,
        None if number => missing,
        None => 0,
    };
    let pad = |n: usize| std::iter::repeat_n(spec.fill, n);
    let out: String = pad(left)
        .chain(text.chars())
        .chain(pad(missing - left))
        .collect();
    Ok(Value::str(out))
}

fn scalar_kind(m: &Machine<'_>, ty: Ty) -> Option<Scalar> {
    match pool(m.db).kind(ty) {
        TyKind::Scalar(s) => Some(s),
        _ => None,
    }
}

/// A `Debug` form with each part of a struct, list or case on its own
/// line. Text in quotes stays as it is.
fn on_lines(s: &str) -> String {
    let cs: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut depth = 0usize;
    let mut i = 0;
    let line = |out: &mut String, depth: usize| {
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('\n');
        out.push_str(&"    ".repeat(depth));
    };
    while i < cs.len() {
        let c = cs[i];
        match c {
            '"' | '\'' => {
                out.push(c);
                i += 1;
                while i < cs.len() {
                    out.push(cs[i]);
                    if cs[i] == '\\' {
                        i += 1;
                        out.extend(cs.get(i));
                    } else if cs[i] == c {
                        break;
                    }
                    i += 1;
                }
            }
            '(' | '[' | '{' => {
                let mut next = i + 1;
                while cs.get(next) == Some(&' ') {
                    next += 1;
                }
                out.push(c);
                if matches!(cs.get(next), Some(')' | ']' | '}')) {
                    out.push(cs[next]);
                    i = next;
                } else {
                    depth += 1;
                    line(&mut out, depth);
                    i = next - 1;
                }
            }
            ')' | ']' | '}' => {
                depth = depth.saturating_sub(1);
                if !out.trim_end().ends_with(',') {
                    while out.ends_with(' ') {
                        out.pop();
                    }
                    out.push(',');
                }
                line(&mut out, depth);
                out.push(c);
            }
            ',' if depth > 0 => {
                out.push(',');
                if cs.get(i + 1) == Some(&' ') {
                    i += 1;
                }
                if !matches!(cs.get(i + 1), Some(')' | ']' | '}')) {
                    line(&mut out, depth);
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    out
}
