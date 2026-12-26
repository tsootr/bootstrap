//! A fast hasher for the compiler's internal tables.
//!
//! The standard library's default hasher resists denial-of-service attacks,
//! which the compiler doesn't need: its keys come from the program being
//! compiled, and a slow hash shows up in every table lookup. This one mixes
//! each word with a multiply and a rotate, which is enough for small keys such
//! as indices and short strings.
//!
//! It is not stable across versions and must never be used for content
//! hashes stored on disk.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

const SEED: u64 = 0x51_7c_c1_b7_27_22_0a_95;

/// A fast, non-cryptographic hasher.
#[derive(Default, Clone, Copy, Debug)]
pub struct FastHasher {
    hash: u64,
}

impl FastHasher {
    #[inline]
    fn add(&mut self, word: u64) {
        self.hash = (self.hash.rotate_left(5) ^ word).wrapping_mul(SEED);
    }
}

impl Hasher for FastHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let (chunks, rest) = bytes.as_chunks::<8>();
        for chunk in chunks {
            self.add(u64::from_le_bytes(*chunk));
        }
        if !rest.is_empty() {
            let mut buf = [0u8; 8];
            buf[..rest.len()].copy_from_slice(rest);
            self.add(u64::from_le_bytes(buf));
        }
    }

    #[inline]
    fn write_u8(&mut self, n: u8) {
        self.add(n as u64);
    }
    #[inline]
    fn write_u32(&mut self, n: u32) {
        self.add(n as u64);
    }
    #[inline]
    fn write_u64(&mut self, n: u64) {
        self.add(n);
    }
    #[inline]
    fn write_usize(&mut self, n: usize) {
        self.add(n as u64);
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.hash
    }
}

/// Builds [`FastHasher`]s.
pub type FastBuild = BuildHasherDefault<FastHasher>;
/// A `HashMap` using [`FastHasher`].
pub type FastMap<K, V> = HashMap<K, V, FastBuild>;
/// A `HashSet` using [`FastHasher`].
pub type FastSet<T> = HashSet<T, FastBuild>;

/// Hashes a string with [`FastHasher`].
pub fn hash_str(s: &str) -> u64 {
    let mut h = FastHasher::default();
    h.write(s.as_bytes());
    h.write_u8(0xff);
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinct_short_strings() {
        let words = [
            "",
            "a",
            "b",
            "ab",
            "ba",
            "fn",
            "val",
            "mut",
            "abcdefgh",
            "abcdefghi",
        ];
        let hashes: FastSet<u64> = words.iter().map(|w| hash_str(w)).collect();
        assert_eq!(hashes.len(), words.len());
    }

    #[test]
    fn map_works() {
        let mut m: FastMap<u32, &str> = FastMap::default();
        m.insert(7, "seven");
        assert_eq!(m[&7], "seven");
    }
}
