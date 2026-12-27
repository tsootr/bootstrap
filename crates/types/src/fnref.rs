//! The name of a function or of another body, for the stages after
//! checking.

use crate::traits::ImplRef;
use crate::ty::{ItemRef, Ty};
use base::source::FileId;
use db::{StableHash, StableHasher, stable_hash_fields};
use std::rc::Rc;

/// A function, or another piece of code that is run like one.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum FnRef {
    /// A function of a module.
    Item(ItemRef),
    /// A method or an associated function of an `impl` block. Its type
    /// arguments are those of the block, then its own.
    Method { imp: ImplKey, name: Rc<str> },
    /// A method of a trait. Its type arguments are those of the trait, then
    /// its own. As a definition, it is the trait's default body; in a call,
    /// the type that implements the trait picks the implementation.
    TraitMethod { trait_: ItemRef, name: Rc<str> },
    /// The `subscript` number `index` of an `impl` block. One declaration
    /// gives two functions: one lends for reading, one for changing.
    Subscript {
        imp: ImplKey,
        index: u32,
        mutable: bool,
    },
    /// The closure number `index` written in `parent`.
    Closure { parent: Rc<FnRef>, index: u32 },
    /// The value of a module-level `val`, computed.
    Const(ItemRef),
    /// The value of a `val` of an `impl` block.
    AssocConst { imp: ImplKey, name: Rc<str> },
    /// The default value of parameter number `index` of `of`; the receiver
    /// has no number. Its type arguments are those of `of`.
    Default { of: Rc<FnRef>, index: u32 },
    /// The default value of field number `index` of a struct.
    FieldDefault { item: ItemRef, index: u32 },
    /// A body that nothing outside its file can name: a test, a function of
    /// a `test group` or of a body, the statements of an example. `node` is
    /// its position in the syntax tree, 0 for the statements of the file.
    At { file: FileId, node: u32 },
    /// The function that checks the clauses of `of`, and the invariant of
    /// its type, around a call. Its type arguments are those of `of`.
    Checked(Rc<FnRef>),
    /// `of` itself, without checks: what its [`FnRef::Checked`] calls.
    Direct(Rc<FnRef>),
    /// Checks the invariant of this struct.
    Invariant(ItemRef),
    /// The contract `of` as a function that describes the clause that fails.
    Why(Rc<FnRef>),
    /// The size of a type, or something like it, where a type needs it as a
    /// length. No function has this name.
    Layout { what: Measure, of: Ty },
}

/// What a function of `std/sys` says about the layout of a type.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Measure {
    Size,
    Align,
    /// Where this field starts.
    Offset(Rc<str>),
}

impl Measure {
    /// What the function `name` gives. That of `offset_of` still needs the
    /// name of the field.
    pub fn named(name: &str) -> Option<Measure> {
        Some(match name {
            "size_of" => Measure::Size,
            "align_of" => Measure::Align,
            "offset_of" => Measure::Offset("".into()),
            _ => return None,
        })
    }
}

/// The position of an `impl` block (see [`ImplRef`]).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ImplKey {
    pub pkg: resolve::Pkg,
    pub module: u32,
    pub index: u32,
}

impl FnRef {
    /// The function that a [`FnRef::Direct`] is about, or itself.
    pub fn undirected(&self) -> &FnRef {
        match self {
            FnRef::Direct(of) => of,
            _ => self,
        }
    }
}

stable_hash_fields!(ImplKey { pkg, module, index });

impl ImplKey {
    pub fn to_ref(self) -> ImplRef {
        ImplRef {
            pkg: self.pkg,
            module: self.module,
            index: self.index,
        }
    }
}

impl StableHash for FnRef {
    fn stable_hash(&self, h: &mut StableHasher) {
        match self {
            FnRef::Item(i) => {
                0u8.stable_hash(h);
                i.stable_hash(h);
            }
            FnRef::Method { imp, name } => {
                1u8.stable_hash(h);
                imp.stable_hash(h);
                name.stable_hash(h);
            }
            FnRef::TraitMethod { trait_, name } => {
                2u8.stable_hash(h);
                trait_.stable_hash(h);
                name.stable_hash(h);
            }
            FnRef::Subscript {
                imp,
                index,
                mutable,
            } => {
                3u8.stable_hash(h);
                imp.stable_hash(h);
                index.stable_hash(h);
                mutable.stable_hash(h);
            }
            FnRef::Closure { parent, index } => {
                4u8.stable_hash(h);
                parent.stable_hash(h);
                index.stable_hash(h);
            }
            FnRef::Const(i) => {
                5u8.stable_hash(h);
                i.stable_hash(h);
            }
            FnRef::AssocConst { imp, name } => {
                6u8.stable_hash(h);
                imp.stable_hash(h);
                name.stable_hash(h);
            }
            FnRef::Default { of, index } => {
                7u8.stable_hash(h);
                of.stable_hash(h);
                index.stable_hash(h);
            }
            FnRef::FieldDefault { item, index } => {
                8u8.stable_hash(h);
                item.stable_hash(h);
                index.stable_hash(h);
            }
            FnRef::At { file, node } => {
                9u8.stable_hash(h);
                file.stable_hash(h);
                node.stable_hash(h);
            }
            FnRef::Checked(of) => (10u8, of).stable_hash(h),
            FnRef::Direct(of) => (11u8, of).stable_hash(h),
            FnRef::Invariant(i) => (12u8, i).stable_hash(h),
            FnRef::Why(of) => (13u8, of).stable_hash(h),
            FnRef::Layout { what, of } => {
                let (kind, name) = match what {
                    Measure::Size => (0u8, ""),
                    Measure::Align => (1, ""),
                    Measure::Offset(name) => (2, &**name),
                };
                (14u8, kind).stable_hash(h);
                name.stable_hash(h);
                of.stable_hash(h);
            }
        }
    }
}
