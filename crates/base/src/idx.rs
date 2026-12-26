//! Typed 32-bit indices and the vectors they address.
//!
//! Compiler data lives in flat arrays. One item refers to another by its
//! position, a 32-bit index whose type says which array it belongs to, so an
//! index into the token array can't be used on the node array by mistake.
//! An [`IndexVec`] that only grows is the compiler's arena.

use std::fmt;
use std::marker::PhantomData;
use std::ops::{Index, IndexMut};

/// A typed index. Implemented by types declared with [`define_idx!`].
pub trait Idx: Copy + Eq + Ord + std::hash::Hash + fmt::Debug {
    /// Builds an index from a position. Panics above `u32::MAX - 1`.
    fn from_usize(n: usize) -> Self;
    /// The position this index denotes.
    fn index(self) -> usize;
}

/// Declares a typed index: `define_idx!(pub struct NodeId);`.
///
/// The type has 4 bytes, and so has an `Option` of it.
#[macro_export]
macro_rules! define_idx {
    ($(#[$meta:meta])* $vis:vis struct $name:ident;) => {
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
        // The position plus one.
        $vis struct $name(::std::num::NonZeroU32);

        impl $crate::idx::Idx for $name {
            #[inline]
            fn from_usize(n: usize) -> Self {
                assert!(n < u32::MAX as usize, concat!(stringify!($name), " overflow"));
                $name(::std::num::NonZeroU32::MIN.saturating_add(n as u32))
            }
            #[inline]
            fn index(self) -> usize {
                self.as_u32() as usize
            }
        }

        impl $name {
            /// The raw value of the index.
            #[inline]
            #[allow(dead_code)]
            pub fn as_u32(self) -> u32 {
                self.0.get() - 1
            }
        }

        impl ::std::hash::Hash for $name {
            #[inline]
            fn hash<H: ::std::hash::Hasher>(&self, state: &mut H) {
                state.write_u32(self.as_u32());
            }
        }

        impl ::std::fmt::Debug for $name {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                write!(f, concat!(stringify!($name), "({})"), self.as_u32())
            }
        }
    };
}

/// A vector addressed by a typed index `I`.
pub struct IndexVec<I: Idx, T> {
    raw: Vec<T>,
    _marker: PhantomData<fn(&I)>,
}

impl<I: Idx, T> IndexVec<I, T> {
    /// An empty vector.
    pub const fn new() -> Self {
        IndexVec {
            raw: Vec::new(),
            _marker: PhantomData,
        }
    }

    /// An empty vector with room for `n` elements.
    pub fn with_capacity(n: usize) -> Self {
        IndexVec {
            raw: Vec::with_capacity(n),
            _marker: PhantomData,
        }
    }

    /// Appends `value` and returns its index.
    #[inline]
    pub fn push(&mut self, value: T) -> I {
        let id = I::from_usize(self.raw.len());
        self.raw.push(value);
        id
    }

    /// The index the next [`push`](Self::push) will return.
    pub fn next_index(&self) -> I {
        I::from_usize(self.raw.len())
    }

    /// The number of elements.
    pub fn len(&self) -> usize {
        self.raw.len()
    }

    /// Whether the vector has no element.
    pub fn is_empty(&self) -> bool {
        self.raw.is_empty()
    }

    /// The element at `id`, if it exists.
    pub fn get(&self, id: I) -> Option<&T> {
        self.raw.get(id.index())
    }

    /// The elements, in index order.
    pub fn iter(&self) -> std::slice::Iter<'_, T> {
        self.raw.iter()
    }

    /// The elements with their indices, in index order.
    pub fn iter_enumerated(&self) -> impl ExactSizeIterator<Item = (I, &T)> + '_ {
        self.raw
            .iter()
            .enumerate()
            .map(|(n, t)| (I::from_usize(n), t))
    }

    /// Every valid index, in order.
    pub fn indices(&self) -> impl ExactSizeIterator<Item = I> + use<I, T> {
        (0..self.raw.len()).map(I::from_usize)
    }

    /// The elements, to change them.
    pub fn iter_mut(&mut self) -> std::slice::IterMut<'_, T> {
        self.raw.iter_mut()
    }

    /// The elements as a slice.
    pub fn as_slice(&self) -> &[T] {
        &self.raw
    }
}

impl<I: Idx, T> Default for IndexVec<I, T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<I: Idx, T: Clone> Clone for IndexVec<I, T> {
    fn clone(&self) -> Self {
        IndexVec {
            raw: self.raw.clone(),
            _marker: PhantomData,
        }
    }
}

impl<I: Idx, T: std::hash::Hash> std::hash::Hash for IndexVec<I, T> {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.raw.hash(h);
    }
}

impl<I: Idx, T: PartialEq> PartialEq for IndexVec<I, T> {
    fn eq(&self, other: &Self) -> bool {
        self.raw == other.raw
    }
}

impl<I: Idx, T: Eq> Eq for IndexVec<I, T> {}

impl<I: Idx, T: fmt::Debug> fmt::Debug for IndexVec<I, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.iter_enumerated()).finish()
    }
}

impl<I: Idx, T> Index<I> for IndexVec<I, T> {
    type Output = T;
    #[inline]
    fn index(&self, id: I) -> &T {
        &self.raw[id.index()]
    }
}

impl<I: Idx, T> IndexMut<I> for IndexVec<I, T> {
    #[inline]
    fn index_mut(&mut self, id: I) -> &mut T {
        &mut self.raw[id.index()]
    }
}

impl<I: Idx, T> FromIterator<T> for IndexVec<I, T> {
    fn from_iter<It: IntoIterator<Item = T>>(iter: It) -> Self {
        IndexVec {
            raw: iter.into_iter().collect(),
            _marker: PhantomData,
        }
    }
}

impl<I: Idx, T> Extend<T> for IndexVec<I, T> {
    fn extend<It: IntoIterator<Item = T>>(&mut self, iter: It) {
        self.raw.extend(iter)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    define_idx!(
        struct TestId;
    );

    #[test]
    fn push_and_index() {
        let mut v: IndexVec<TestId, &str> = IndexVec::new();
        let a = v.push("a");
        let b = v.push("b");
        assert_eq!(v[a], "a");
        assert_eq!(v[b], "b");
        assert_eq!(b.index(), 1);
        assert_eq!(v.next_index().index(), 2);
        assert_eq!(format!("{b:?}"), "TestId(1)");
        let pairs: Vec<_> = v.iter_enumerated().map(|(i, s)| (i.index(), *s)).collect();
        assert_eq!(pairs, [(0, "a"), (1, "b")]);
    }

    #[test]
    fn mutate() {
        let mut v: IndexVec<TestId, i32> = (0..3).collect();
        let last = TestId::from_usize(2);
        v[last] += 10;
        assert_eq!(v.as_slice(), &[0, 1, 12]);
    }
}
