//! `Bytes`, and numbers as bytes.

use super::hash::feed;
use super::num::round_to;
use super::scalar::ordering;
use super::text::{hash_words, quote};
use super::{Native, Run};
use crate::run::{Machine, Stop, panic};
use crate::value::{Bytes, Value};
use types::{Scalar, TyKind, pool};

impl Machine<'_> {
    pub fn bytes<'v>(&'v self, v: &'v Value) -> Result<&'v Bytes, Stop> {
        match self.follow(v)? {
            Value::Bytes(b) => Ok(b),
            v => self.wrong(v, "bytes"),
        }
    }
}

/// The type of number that a function reads or writes.
fn number(m: &Machine<'_>, n: &Native) -> Scalar {
    match pool(m.db).kind(n.targs[0]) {
        TyKind::Scalar(s) => s,
        _ => Scalar::UInt8,
    }
}

fn is_true(m: &Machine<'_>, v: &Value) -> Result<bool, Stop> {
    Ok(matches!(m.follow(v)?, Value::Bool(true)))
}

/// `b"GET "`, or the digits of bytes that aren't ASCII.
fn shown(b: &[u8]) -> String {
    match std::str::from_utf8(b) {
        Ok(s) if s.is_ascii() => format!("b{}", quote(s)),
        _ => format!("Bytes({})", hex(b)),
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

/// Adds `more` at the end of the `Bytes` that `v` refers to.
fn add(m: &mut Machine<'_>, v: &Value, more: &[u8]) -> Result<Value, Stop> {
    let p = m.path_of(v)?;
    if let Value::Bytes(b) = m.at_mut(&p)? {
        b.append(more);
        m.count_memory(more.len());
    }
    Ok(Value::Unit)
}

pub const TABLE: &[(&str, Run)] = &[
    ("Bytes.len", |m, _, a| {
        Ok(Value::Int(m.bytes(&a[0])?.len() as i128))
    }),
    ("Bytes.slice", |m, _, a| {
        let b = m.bytes(&a[0])?;
        let (lo, hi) = m.bounds(&a[1], b.len())?;
        Ok(Value::Bytes(b.slice(lo, hi)))
    }),
    ("Bytes.to_list", |m, _, a| {
        let items = m.bytes(&a[0])?.iter().map(|b| Value::Int(*b as i128));
        Ok(Value::Many(items.collect()))
    }),
    ("Bytes.starts_with", |m, _, a| {
        Ok(Value::Bool(m.bytes(&a[0])?.starts_with(m.bytes(&a[1])?)))
    }),
    ("Bytes.find", |m, _, a| {
        let (b, part) = (m.bytes(&a[0])?, m.bytes(&a[1])?);
        let at = match &part[..] {
            [] => Some(0),
            [one] => b.iter().position(|x| x == one),
            part => b.windows(part.len()).position(|w| w == part),
        };
        Ok(Value::option(at.map(|i| Value::Int(i as i128))))
    }),
    ("Bytes.place_of", |m, _, a| {
        let (b, x, start) = (m.bytes(&a[0])?, m.int(&a[1])?, m.int(&a[2])?.max(0));
        let at = (start..b.len() as i128).find(|i| b[*i as usize] as i128 == x);
        Ok(Value::option(at.map(Value::Int)))
    }),
    ("Bytes.to_hex", |m, _, a| {
        Ok(Value::str(hex(m.bytes(&a[0])?)))
    }),
    ("Bytes.read", |m, n, a| {
        let (b, at, big) = (m.bytes(&a[0])?, m.int(&a[1])?, is_true(m, &a[2])?);
        let s = number(m, n);
        let size = s.size() as i128;
        if at < 0 || at + size > b.len() as i128 {
            return panic(format!(
                "a number of {size} bytes at {at} is out of bounds for length {}",
                b.len()
            ));
        }
        let mut b = b[at as usize..(at + size) as usize].to_vec();
        if !big {
            b.reverse();
        }
        let bits = b.iter().fold(0u128, |n, b| n << 8 | *b as u128);
        Ok(match s {
            Scalar::Float32 => Value::Float(f32::from_bits(bits as u32) as f64),
            s if s.is_float() => Value::Float(f64::from_bits(bits as u64)),
            // The highest bit is the sign.
            s if !s.name().starts_with('U') => {
                let rest = 128 - 8 * size as u32;
                Value::Int((bits << rest) as i128 >> rest)
            }
            _ => Value::Int(bits as i128),
        })
    }),
    ("Bytes.put", |m, n, a| {
        let s = number(m, n);
        let bits = match m.follow(&a[1])? {
            Value::Int(i) => *i as u128,
            Value::Float(x) if s == Scalar::Float32 => (round_to(*x, s) as f32).to_bits() as u128,
            Value::Float(x) => x.to_bits() as u128,
            v => return m.wrong(v, "a number"),
        };
        let mut b = bits.to_le_bytes()[..s.size() as usize].to_vec();
        if is_true(m, &a[2])? {
            b.reverse();
        }
        add(m, &a[0], &b)
    }),
    ("Bytes.put_words", |m, _, a| {
        let mut b = Vec::new();
        for word in m.many(&a[1])?.to_vec() {
            match word {
                Value::Int(n) => b.extend((n as u64).to_le_bytes()),
                other => return m.wrong(&other, "a number"),
            }
        }
        add(m, &a[0], &b)
    }),
    // Only compiled code has room that isn't used.
    ("Bytes.reserve", |_, _, _| Ok(Value::Unit)),
    // A list and an array have the same form.
    ("bytes_array", |_, _, a| Ok(std::mem::take(&mut a[0]))),
    ("Bytes.append", |m, _, a| {
        let more = m.bytes(&a[1])?.clone();
        add(m, &a[0], &more)
    }),
    ("Bytes.wrong_utf8", |m, _, a| {
        let e = std::str::from_utf8(m.bytes(&a[0])?).err();
        Ok(Value::Int(e.map_or(-1, |e| e.valid_up_to() as i128)))
    }),
    ("Bytes.as_text", |m, _, a| {
        Ok(Value::str(String::from_utf8_lossy(m.bytes(&a[0])?)))
    }),
    ("Index<Int> for Bytes.index", |m, _, a| {
        let (b, i) = (m.bytes(&a[0])?, m.int(&a[1])?);
        match usize::try_from(i).ok().and_then(|i| b.get(i)) {
            Some(x) => Ok(Value::Int(*x as i128)),
            None => panic(format!("index {i} is out of bounds for length {}", b.len())),
        }
    }),
    ("From<List> for Bytes.from", |m, _, a| {
        let items = m.many(&a[0])?.iter().map(|v| Ok(m.int(v)? as u8));
        let b = items.collect::<Result<Vec<u8>, Stop>>()?;
        Ok(Value::Bytes(b.into()))
    }),
    ("From<Str> for Bytes.from", |m, _, a| {
        let b = m.text(&a[0])?.as_bytes().to_vec();
        Ok(Value::Bytes(b.into()))
    }),
    ("Eq for Bytes.eq", |m, _, a| {
        Ok(Value::Bool(**m.bytes(&a[0])? == **m.bytes(&a[1])?))
    }),
    ("Ord for Bytes.cmp", |m, _, a| {
        Ok(ordering((**m.bytes(&a[0])?).cmp(m.bytes(&a[1])?)))
    }),
    ("Hash for Bytes.hash", |m, _, a| {
        let words = hash_words(m.bytes(&a[0])?);
        feed(m, &a[1], &words)
    }),
    ("Debug for Bytes.debug", |m, _, a| {
        Ok(Value::str(shown(m.bytes(&a[0])?)))
    }),
    ("Copy for Bytes.copy", |m, _, a| {
        Ok(Value::Bytes(m.bytes(&a[0])?.clone()))
    }),
];
