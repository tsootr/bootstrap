//! The string interner.
//!
//! Every name of the program is stored once and replaced by a [`Symbol`], a
//! 32-bit number. Comparing two names is then comparing two numbers.
//!
//! All text is kept in one growing buffer. A table from hash to symbol, with a
//! chain for colliding hashes, finds an existing symbol without storing the
//! text twice.
//!
//! The interner is single-threaded for now. Parallel phases will use one
//! interner per thread merged at the end, or a sharded one; see the
//! architecture page.

use crate::hash::{FastMap, hash_str};
use std::fmt;

/// An interned string.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Symbol(u32);

impl Symbol {
    /// The raw number of the symbol.
    pub fn as_u32(self) -> u32 {
        self.0
    }
}

impl fmt::Debug for Symbol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Symbol({})", self.0)
    }
}

/// Stores strings once and hands out [`Symbol`]s.
#[derive(Default)]
pub struct Interner {
    /// The text of every symbol, one after another.
    text: String,
    /// For each symbol: where its text starts and ends in `text`.
    spans: Vec<(u32, u32)>,
    /// For each symbol: the next symbol with the same hash.
    next: Vec<Option<Symbol>>,
    /// The most recent symbol for each hash.
    heads: FastMap<u64, Symbol>,
}

impl Interner {
    /// An empty interner.
    pub fn new() -> Self {
        Self::default()
    }

    /// The symbol for `s`, adding it if it is new.
    pub fn intern(&mut self, s: &str) -> Symbol {
        let h = hash_str(s);
        let head = self.heads.get(&h).copied();
        let mut cur = head;
        while let Some(sym) = cur {
            if self.resolve(sym) == s {
                return sym;
            }
            cur = self.next[sym.0 as usize];
        }
        let start = self.text.len();
        self.text.push_str(s);
        let end = self.text.len();
        assert!(end <= u32::MAX as usize, "interner text exceeds 4 GiB");
        let sym = Symbol(u32::try_from(self.spans.len()).expect("too many symbols"));
        self.spans.push((start as u32, end as u32));
        self.next.push(head);
        self.heads.insert(h, sym);
        sym
    }

    /// The symbol for `s`, if it was interned.
    pub fn get(&self, s: &str) -> Option<Symbol> {
        let mut cur = self.heads.get(&hash_str(s)).copied();
        while let Some(sym) = cur {
            if self.resolve(sym) == s {
                return Some(sym);
            }
            cur = self.next[sym.0 as usize];
        }
        None
    }

    /// The text of `sym`.
    pub fn resolve(&self, sym: Symbol) -> &str {
        let (start, end) = self.spans[sym.0 as usize];
        &self.text[start as usize..end as usize]
    }

    /// The number of distinct strings.
    pub fn len(&self) -> usize {
        self.spans.len()
    }

    /// Whether nothing was interned.
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }
}

impl fmt::Debug for Interner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Interner")
            .field("len", &self.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_text_same_symbol() {
        let mut i = Interner::new();
        let a = i.intern("hello");
        let b = i.intern("world");
        let c = i.intern("hello");
        assert_eq!(a, c);
        assert_ne!(a, b);
        assert_eq!(i.resolve(b), "world");
        assert_eq!(i.len(), 2);
        assert_eq!(i.get("world"), Some(b));
        assert_eq!(i.get("nope"), None);
    }

    #[test]
    fn empty_and_unicode() {
        let mut i = Interner::new();
        let e = i.intern("");
        let u = i.intern("café");
        assert_eq!(i.resolve(e), "");
        assert_eq!(i.resolve(u), "café");
        assert_eq!(i.intern("café"), u);
    }

    #[test]
    fn many_symbols_roundtrip() {
        let mut i = Interner::new();
        let syms: Vec<_> = (0..10_000).map(|n| i.intern(&format!("name{n}"))).collect();
        for (n, s) in syms.iter().enumerate() {
            assert_eq!(i.resolve(*s), format!("name{n}"));
            assert_eq!(i.intern(&format!("name{n}")), *s);
        }
    }
}
