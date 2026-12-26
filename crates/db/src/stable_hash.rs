//! Content hashes that stay the same across runs and machines.
//!
//! The database compares answers by their [`Fingerprint`], a 128-bit hash of
//! their content. In phase 7 these fingerprints are stored under
//! `target/cache/`, so they must not depend on memory addresses, on the order
//! of a hash map, or on the platform. This module's hasher is fixed for that
//! reason; [`base::hash::FastHasher`] is faster but may change at any time.
//!
//! Every type stored in the database implements [`StableHash`]. The rule for
//! implementing it by hand: write every field in a fixed order, write a tag
//! before the fields of each enum variant, and never hash an address. Lengths
//! of sequences are written by the provided implementations, so `["ab", "c"]`
//! and `["a", "bc"]` differ.

use std::collections::BTreeMap;
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

/// A 128-bit content hash.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Fingerprint(pub u128);

impl fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:032x}", self.0)
    }
}

const K1: u64 = 0x9e37_79b9_7f4a_7c15;
const K2: u64 = 0xc2b2_ae3d_27d4_eb4f;

/// Computes [`Fingerprint`]s. The algorithm is part of the on-disk format:
/// changing it invalidates every cache.
#[derive(Clone, Debug)]
pub struct StableHasher {
    a: u64,
    b: u64,
    words: u64,
}

impl Default for StableHasher {
    fn default() -> Self {
        Self::new()
    }
}

impl StableHasher {
    /// A hasher in its initial state.
    pub fn new() -> Self {
        StableHasher {
            a: 0x243f_6a88_85a3_08d3,
            b: 0x1319_8a2e_0370_7344,
            words: 0,
        }
    }

    #[inline]
    fn mix(&mut self, w: u64) {
        self.a = (self.a ^ w).wrapping_mul(K1).rotate_left(29);
        self.b = (self.b.rotate_left(23) ^ w.wrapping_mul(K2)).wrapping_add(self.a);
        self.words += 1;
    }

    /// Adds one 64-bit word.
    #[inline]
    pub fn write_u64(&mut self, n: u64) {
        self.mix(n);
    }

    /// Adds a byte string, preceded by its length.
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        self.mix(bytes.len() as u64);
        let (chunks, rest) = bytes.as_chunks::<8>();
        for chunk in chunks {
            self.mix(u64::from_le_bytes(*chunk));
        }
        if !rest.is_empty() {
            let mut buf = [0u8; 8];
            buf[..rest.len()].copy_from_slice(rest);
            self.mix(u64::from_le_bytes(buf));
        }
    }

    /// The fingerprint of everything written so far.
    pub fn finish(&self) -> Fingerprint {
        let a = fmix(self.a ^ self.words);
        let b = fmix(self.b.wrapping_add(a));
        Fingerprint(((a as u128) << 64) | b as u128)
    }
}

/// The final mixing step of MurmurHash3: every input bit affects every output bit.
fn fmix(mut k: u64) -> u64 {
    k ^= k >> 33;
    k = k.wrapping_mul(0xff51_afd7_ed55_8ccd);
    k ^= k >> 33;
    k = k.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    k ^ (k >> 33)
}

/// Adds a value through its `Hash`, for large structures of numbers and
/// names. The value must not hold anything that differs between runs, such
/// as a pointer.
pub fn write_hash<T: std::hash::Hash>(value: &T, h: &mut StableHasher) {
    struct Words<'a>(&'a mut StableHasher);
    impl std::hash::Hasher for Words<'_> {
        fn finish(&self) -> u64 {
            self.0.a
        }
        fn write(&mut self, bytes: &[u8]) {
            self.0.write_bytes(bytes);
        }
        fn write_u8(&mut self, n: u8) {
            self.0.mix(n as u64);
        }
        fn write_u32(&mut self, n: u32) {
            self.0.mix(n as u64);
        }
        fn write_u64(&mut self, n: u64) {
            self.0.mix(n);
        }
        fn write_usize(&mut self, n: usize) {
            self.0.mix(n as u64);
        }
        fn write_isize(&mut self, n: isize) {
            self.0.mix(n as u64);
        }
    }
    value.hash(&mut Words(h));
}

/// A value whose content can be hashed the same way in every run.
pub trait StableHash {
    /// Writes the content of `self` into `h`.
    fn stable_hash(&self, h: &mut StableHasher);
}

/// The fingerprint of one value.
pub fn fingerprint<T: StableHash + ?Sized>(value: &T) -> Fingerprint {
    let mut h = StableHasher::new();
    value.stable_hash(&mut h);
    h.finish()
}

macro_rules! unsigned {
    ($($t:ty)*) => {$(
        impl StableHash for $t {
            #[inline]
            fn stable_hash(&self, h: &mut StableHasher) {
                h.write_u64(*self as u64);
            }
        }
    )*};
}
unsigned!(u8 u16 u32 u64 usize bool char);

macro_rules! signed {
    ($($t:ty)*) => {$(
        impl StableHash for $t {
            #[inline]
            fn stable_hash(&self, h: &mut StableHasher) {
                h.write_u64(*self as i64 as u64);
            }
        }
    )*};
}
signed!(i8 i16 i32 i64 isize);

impl StableHash for u128 {
    fn stable_hash(&self, h: &mut StableHasher) {
        h.write_u64(*self as u64);
        h.write_u64((*self >> 64) as u64);
    }
}

impl StableHash for i128 {
    fn stable_hash(&self, h: &mut StableHasher) {
        (*self as u128).stable_hash(h);
    }
}

impl StableHash for () {
    fn stable_hash(&self, _: &mut StableHasher) {}
}

impl StableHash for str {
    fn stable_hash(&self, h: &mut StableHasher) {
        h.write_bytes(self.as_bytes());
    }
}

impl StableHash for String {
    fn stable_hash(&self, h: &mut StableHasher) {
        self.as_str().stable_hash(h);
    }
}

impl<T: StableHash> StableHash for [T] {
    fn stable_hash(&self, h: &mut StableHasher) {
        h.write_u64(self.len() as u64);
        for x in self {
            x.stable_hash(h);
        }
    }
}

impl<T: StableHash, const N: usize> StableHash for [T; N] {
    fn stable_hash(&self, h: &mut StableHasher) {
        self.as_slice().stable_hash(h);
    }
}

impl<T: StableHash> StableHash for Vec<T> {
    fn stable_hash(&self, h: &mut StableHasher) {
        self.as_slice().stable_hash(h);
    }
}

impl<T: StableHash> StableHash for Option<T> {
    fn stable_hash(&self, h: &mut StableHasher) {
        match self {
            None => h.write_u64(0),
            Some(x) => {
                h.write_u64(1);
                x.stable_hash(h);
            }
        }
    }
}

impl<T: StableHash, E: StableHash> StableHash for Result<T, E> {
    fn stable_hash(&self, h: &mut StableHasher) {
        match self {
            Ok(x) => {
                h.write_u64(0);
                x.stable_hash(h);
            }
            Err(e) => {
                h.write_u64(1);
                e.stable_hash(h);
            }
        }
    }
}

impl<K: StableHash, V: StableHash> StableHash for BTreeMap<K, V> {
    fn stable_hash(&self, h: &mut StableHasher) {
        h.write_u64(self.len() as u64);
        for (k, v) in self {
            k.stable_hash(h);
            v.stable_hash(h);
        }
    }
}

macro_rules! pointer {
    ($($p:ident)*) => {$(
        impl<T: StableHash + ?Sized> StableHash for $p<T> {
            fn stable_hash(&self, h: &mut StableHasher) {
                (**self).stable_hash(h);
            }
        }
    )*};
}
pointer!(Box Rc Arc);

impl<T: StableHash + ?Sized> StableHash for &T {
    fn stable_hash(&self, h: &mut StableHasher) {
        (**self).stable_hash(h);
    }
}

macro_rules! tuple {
    ($($name:ident)+) => {
        impl<$($name: StableHash),+> StableHash for ($($name,)+) {
            #[allow(non_snake_case)]
            fn stable_hash(&self, h: &mut StableHasher) {
                let ($($name,)+) = self;
                $($name.stable_hash(h);)+
            }
        }
    };
}
tuple!(A);
tuple!(A B);
tuple!(A B C);
tuple!(A B C D);
tuple!(A B C D E);

impl StableHash for Fingerprint {
    fn stable_hash(&self, h: &mut StableHasher) {
        self.0.stable_hash(h);
    }
}

/// Hashes the symbol's number, which is only meaningful within one run: the
/// same string can get another number in the next run. Fingerprints that
/// contain symbols can't be stored on disk until phase 7 makes the interner
/// deterministic or stores it with the cache.
impl StableHash for base::intern::Symbol {
    fn stable_hash(&self, h: &mut StableHasher) {
        h.write_u64(self.as_u32() as u64);
    }
}

/// Implements [`StableHash`] for a struct by hashing the listed fields in
/// order: `db::stable_hash_fields!(Module { path, files });`, or
/// `stable_hash_fields!(Names { 0 })` for a tuple struct. List every field
/// that affects the value's meaning.
#[macro_export]
macro_rules! stable_hash_fields {
    ($t:ty { $($field:tt),* $(,)? }) => {
        impl $crate::StableHash for $t {
            fn stable_hash(&self, h: &mut $crate::StableHasher) {
                $( $crate::StableHash::stable_hash(&self.$field, h); )*
            }
        }
    };
}

// Base types. File ids, like symbols, are numbers given out within one run.

impl StableHash for base::source::FileId {
    fn stable_hash(&self, h: &mut StableHasher) {
        h.write_u64(self.as_u32() as u64);
    }
}

stable_hash_fields!(base::source::Span { file, lo, hi });

impl StableHash for base::diag::DiagId {
    fn stable_hash(&self, h: &mut StableHasher) {
        self.as_str().stable_hash(h);
    }
}

impl StableHash for base::diag::Severity {
    fn stable_hash(&self, h: &mut StableHasher) {
        self.as_str().stable_hash(h);
    }
}

stable_hash_fields!(base::diag::Label { span, message });
stable_hash_fields!(base::diag::Edit { span, text });
stable_hash_fields!(base::diag::Fix { title, edits });
stable_hash_fields!(base::diag::Diagnostic {
    severity,
    id,
    message,
    primary,
    secondary,
    help,
    notes,
    fixes
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_value() {
        // The algorithm is part of the cache format: if this test fails, the
        // change invalidates every stored cache, and the cache format version
        // must change with it.
        assert_eq!(
            format!("{:?}", fingerprint("tsootr")),
            "e29632c5416d47279c513d39d532ae58"
        );
        assert_eq!(
            format!("{:?}", fingerprint(&(1u32, vec![2u8, 3]))),
            "290a7be3ebb54776bdd6322d9261ff6a"
        );
        assert_eq!(fingerprint("tsootr"), fingerprint(&String::from("tsootr")));
    }

    #[test]
    fn lengths_separate_sequences() {
        let a = fingerprint(&vec!["ab".to_string(), "c".to_string()]);
        let b = fingerprint(&vec!["a".to_string(), "bc".to_string()]);
        assert_ne!(a, b);
        assert_ne!(fingerprint(&Some(0u32)), fingerprint(&None::<u32>));
        assert_ne!(fingerprint(&(1u8, 2u8)), fingerprint(&(2u8, 1u8)));
    }

    #[test]
    fn many_small_values_distinct() {
        let mut seen = std::collections::HashSet::new();
        for i in 0..100_000u64 {
            assert!(seen.insert(fingerprint(&i)));
        }
        for i in 0..1000u32 {
            assert!(seen.insert(fingerprint(&format!("s{i}"))));
        }
    }
}
