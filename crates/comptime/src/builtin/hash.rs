//! `Hasher`: SipHash-1-3, as in `lang/std/runtime/mixing.tsr`.

use super::Run;
use super::text::hash_words;
use crate::run::{Machine, Stop};
use crate::value::Value;

/// The state of a hasher: the four words of SipHash, and how many words it
/// was fed.
type Mixer = [u64; 5];

/// The state without a key.
const MIXER: Mixer = [
    0x736f_6d65_7073_6575,
    0x646f_7261_6e64_6f6d,
    0x6c79_6765_6e65_7261,
    0x7465_6462_7974_6573,
    0,
];

/// A round of SipHash.
fn stir([a, b, c, d, _]: &mut Mixer) {
    *a = a.wrapping_add(*b);
    *b = b.rotate_left(13) ^ *a;
    *c = c.wrapping_add(*d);
    *d = d.rotate_left(16) ^ *c;
    *a = a.rotate_left(32).wrapping_add(*d);
    *d = d.rotate_left(21) ^ *a;
    *c = c.wrapping_add(*b);
    *b = b.rotate_left(17) ^ *c;
    *c = c.rotate_left(32);
}

fn mixed(mut s: Mixer) -> u64 {
    let last = s[4] << 59;
    s[3] ^= last;
    stir(&mut s);
    s[0] ^= last;
    s[2] ^= 255;
    (0..3).for_each(|_| stir(&mut s));
    s[0] ^ s[1] ^ s[2] ^ s[3]
}

fn mixer_of(vs: &[Value]) -> Option<Mixer> {
    let [Value::Many(words)] = vs else {
        return None;
    };
    let mut s = [0; 5];
    for (to, from) in s.iter_mut().zip(words) {
        let Value::Int(n) = from else {
            return None;
        };
        *to = *n as u64;
    }
    Some(s)
}

fn hasher(s: &Mixer) -> Value {
    let words = s.iter().map(|w| Value::Int(*w as i128)).collect();
    Value::Many(vec![Value::Many(words)])
}

/// Mixes words into the state of a hasher.
pub fn feed(m: &mut Machine<'_>, h: &Value, words: &[u64]) -> Result<Value, Stop> {
    let state = m.many_mut(h)?;
    if let Some(mut s) = mixer_of(state) {
        for w in words {
            s[3] ^= w;
            stir(&mut s);
            s[0] ^= w;
            s[4] = s[4].wrapping_add(1);
        }
        if let Value::Many(vs) = hasher(&s) {
            *state = vs;
        }
    }
    Ok(Value::Unit)
}

pub const TABLE: &[(&str, Run)] = &[
    ("Hasher.fixed", |_, _, _| Ok(hasher(&MIXER))),
    ("Hasher.of_maps", |_, _, _| Ok(hasher(&MIXER))),
    ("has_instructions", |_, _, _| Ok(Value::Bool(false))),
    ("has_vectors", |_, _, _| Ok(Value::Bool(false))),
    ("Hasher.maps_have_key", |_, _, _| Ok(Value::Bool(false))),
    ("Hasher.write_bytes_of", |m, _, a| {
        let words = match m.follow(&a[1])? {
            Value::Str(s) => hash_words(s.as_bytes()),
            _ => hash_words(m.bytes(&a[1])?),
        };
        feed(m, &a[0], &words)
    }),
    ("Hasher.finish", |m, _, a| {
        let s = mixer_of(m.many(&a[0])?).unwrap_or(MIXER);
        Ok(Value::Int(mixed(s) as i128))
    }),
];
