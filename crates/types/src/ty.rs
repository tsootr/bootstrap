//! Types and the intern pool.
//!
//! A [`Ty`] is a 32-bit index into the pool of the database. The pool stores
//! each distinct [`TyKind`] once, so two types are equal exactly when their
//! indices are equal. The pool only grows, and the same kind always gets the
//! same index, so queries read and extend it without recording a dependency
//! ([`Db::shared`]).

use crate::fnref::{FnRef, Measure};
use crate::signature::Receiver;
use base::hash::FastMap;
use db::{Db, StableHash, StableHasher};
use resolve::Pkg;
use std::cell::RefCell;
use std::rc::Rc;

/// A type: an index into the [`TyPool`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct Ty(u32);

impl Ty {
    /// The number of the type in the pool, for places that know no types.
    pub fn number(self) -> u32 {
        self.0
    }

    /// The type that [`Ty::number`] gave `n` for.
    pub fn from_number(n: u32) -> Ty {
        Ty(n)
    }

    /// The type of an expression whose type couldn't be found. An error was
    /// reported where it arose; later checks accept it silently.
    pub const ERROR: Ty = Ty(0);
    /// `Never`.
    pub const NEVER: Ty = Ty(1);
    /// `()`.
    pub const UNIT: Ty = Ty(2);
    pub const BOOL: Ty = Ty(3 + Scalar::Bool as u32);
    pub const INT: Ty = Ty(3 + Scalar::Int64 as u32);

    /// The index in the pool.
    pub fn index(self) -> u32 {
        self.0
    }

    /// The type of a scalar.
    pub fn scalar(s: Scalar) -> Ty {
        Ty(3 + s as u32)
    }
}

impl StableHash for Ty {
    fn stable_hash(&self, h: &mut StableHasher) {
        self.0.stable_hash(h);
    }
}

/// The types the compiler implements whose values are numbers or flags
/// (`https://github.com/tsootr/reference/blob/main/builtin-types.md`, scalars).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub enum Scalar {
    Int8,
    Int16,
    Int32,
    Int64,
    Int128,
    UInt8,
    UInt16,
    UInt32,
    UInt64,
    UInt128,
    Float16,
    BFloat16,
    Float32,
    Float64,
    F8E4M3,
    F8E5M2,
    Bool,
    Char,
    Duration,
}

impl Scalar {
    /// Every scalar, in the order of the variant.
    pub const ALL: [Scalar; 19] = [
        Scalar::Int8,
        Scalar::Int16,
        Scalar::Int32,
        Scalar::Int64,
        Scalar::Int128,
        Scalar::UInt8,
        Scalar::UInt16,
        Scalar::UInt32,
        Scalar::UInt64,
        Scalar::UInt128,
        Scalar::Float16,
        Scalar::BFloat16,
        Scalar::Float32,
        Scalar::Float64,
        Scalar::F8E4M3,
        Scalar::F8E5M2,
        Scalar::Bool,
        Scalar::Char,
        Scalar::Duration,
    ];

    /// The name a program writes. `Int64`, `UInt64` and `Byte` are aliases
    /// declared in the standard library.
    pub fn name(self) -> &'static str {
        match self {
            Scalar::Int8 => "Int8",
            Scalar::Int16 => "Int16",
            Scalar::Int32 => "Int32",
            Scalar::Int64 => "Int",
            Scalar::Int128 => "Int128",
            Scalar::UInt8 => "UInt8",
            Scalar::UInt16 => "UInt16",
            Scalar::UInt32 => "UInt32",
            Scalar::UInt64 => "UInt",
            Scalar::UInt128 => "UInt128",
            Scalar::Float16 => "Float16",
            Scalar::BFloat16 => "BFloat16",
            Scalar::Float32 => "Float32",
            Scalar::Float64 => "Float",
            Scalar::F8E4M3 => "F8E4M3",
            Scalar::F8E5M2 => "F8E5M2",
            Scalar::Bool => "Bool",
            Scalar::Char => "Char",
            Scalar::Duration => "Duration",
        }
    }

    /// The scalar a program names `name`.
    pub fn from_name(name: &str) -> Option<Scalar> {
        Scalar::ALL.into_iter().find(|s| s.name() == name)
    }

    /// The size of a value in bytes.
    pub fn size(self) -> u32 {
        match self {
            Scalar::Int8 | Scalar::UInt8 | Scalar::F8E4M3 | Scalar::F8E5M2 | Scalar::Bool => 1,
            Scalar::Int16 | Scalar::UInt16 | Scalar::Float16 | Scalar::BFloat16 => 2,
            Scalar::Int32 | Scalar::UInt32 | Scalar::Float32 | Scalar::Char => 4,
            Scalar::Int64 | Scalar::UInt64 | Scalar::Float64 | Scalar::Duration => 8,
            Scalar::Int128 | Scalar::UInt128 => 16,
        }
    }

    /// Whether the scalar is an integer type.
    pub fn is_integer(self) -> bool {
        (self as u32) <= Scalar::UInt128 as u32
    }

    /// Whether the scalar is a float type.
    pub fn is_float(self) -> bool {
        (Scalar::Float16 as u32..=Scalar::F8E5M2 as u32).contains(&(self as u32))
    }
}

/// An item declared in a module: a struct, a variant, a trait or an alias.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ItemRef {
    pub pkg: Pkg,
    pub module: u32,
    pub name: Rc<str>,
}

db::stable_hash_fields!(ItemRef { pkg, module, name });

/// How a parameter is passed (`https://github.com/tsootr/reference/blob/main/memory.md`, parameter
/// conventions).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Convention {
    /// Default: a read-only borrow.
    Read,
    /// `mut`: an exclusive borrow.
    Mut,
    /// `own`: the callee owns the value.
    Own,
}

impl StableHash for Convention {
    fn stable_hash(&self, h: &mut StableHasher) {
        (*self as u8).stable_hash(h);
    }
}

impl Convention {
    /// The convention that a parameter's word gives. A `comptime` parameter
    /// is read only.
    pub fn from_word(word: Option<&str>) -> Convention {
        match word {
            Some("mut") => Convention::Mut,
            Some("own") => Convention::Own,
            _ => Convention::Read,
        }
    }

    /// The word before the parameter, with a space after it.
    pub fn prefix(self) -> &'static str {
        match self {
            Convention::Read => "",
            Convention::Mut => "mut ",
            Convention::Own => "own ",
        }
    }
}

impl From<Receiver> for Convention {
    fn from(r: Receiver) -> Convention {
        match r {
            Receiver::Read => Convention::Read,
            Receiver::Mut => Convention::Mut,
            Receiver::Own => Convention::Own,
        }
    }
}

/// A value known during compilation that is part of a type: a length, or the
/// argument of a `comptime` parameter.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum ConstVal {
    Int(i128),
    Bool(bool),
    /// A case without data: its name and number.
    Variant(Rc<str>, u32),
    Array(Rc<[ConstVal]>),
}

impl std::fmt::Display for ConstVal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConstVal::Int(n) => write!(f, "{n}"),
            ConstVal::Bool(b) => write!(f, "{b}"),
            ConstVal::Variant(name, _) => write!(f, ".{name}"),
            ConstVal::Array(vs) => {
                f.write_str("[")?;
                for (i, v) in vs.iter().enumerate() {
                    let comma = if i > 0 { ", " } else { "" };
                    write!(f, "{comma}{v}")?;
                }
                f.write_str("]")
            }
        }
    }
}

/// What a type is.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum TyKind {
    Error,
    Never,
    Scalar(Scalar),
    /// `()` and `(A, B)`.
    Tuple(Rc<[Ty]>),
    /// `[T; N]`. The length is a [`TyKind::Value`], or a parameter.
    Array(Ty, Ty),
    /// A value as a type argument: a length, or the argument of a `comptime`
    /// parameter.
    Value(ConstVal),
    /// Such a value that is still to be computed, by running this body.
    Later(FnRef),
    /// A struct or a variant, with its type arguments.
    Adt(ItemRef, Rc<[Ty]>),
    /// A trait, in a bound or in a [`TyKind::Dyn`].
    Trait(ItemRef, Rc<[Ty]>),
    /// `A + B` as a type, a value of any type with these traits: the traits, each followed by a [`TyKind::Given`] for
    /// every associated type that is given.
    Dyn(Rc<[Ty]>),
    /// `Item = Int` after a trait of a [`TyKind::Dyn`].
    Given(Rc<str>, Ty),
    /// `fn(A, mut B) -> R fails E`: the parameters, the return type and the
    /// error set, `Never` for a function type without `fails`.
    Fn(Rc<[(Convention, Ty)]>, Ty, Ty),
    /// The error set of a `fails` clause with two or more types, built only
    /// by [`TyPool::error_set`]: sorted and without duplicates.
    ErrorSet(Rc<[Ty]>),
    /// A type parameter of the item whose signature holds the type.
    Param(Rc<str>),
    /// In place of a trait in a bound: the type is this one. `Item = Int` of
    /// a bound `I: Iterator<Item = Int>` gives `I.Item` this bound.
    Is(Ty),
    /// `Self` inside a trait.
    SelfTy,
    /// An associated type: `Self.Item`, `T.Error`.
    Assoc(Ty, Rc<str>),
    /// A type still to be inferred, while a body is checked: an index into
    /// the variables of that body's [`Infer`](crate::infer::Infer).
    Infer(u32),
}

/// The intern pool: every type of a build, stored once.
#[derive(Debug)]
pub struct TyPool {
    kinds: RefCell<Vec<TyKind>>,
    ids: RefCell<FastMap<TyKind, Ty>>,
    /// For each type, whether no part of it waits for inference or for an
    /// associated type.
    settled: RefCell<Vec<bool>>,
}

impl Default for TyPool {
    fn default() -> Self {
        let pool = TyPool {
            kinds: RefCell::new(Vec::new()),
            ids: RefCell::new(FastMap::default()),
            settled: RefCell::new(Vec::new()),
        };
        // The fixed types, at the indices of the constants of `Ty`.
        pool.intern(TyKind::Error);
        pool.intern(TyKind::Never);
        pool.intern(TyKind::Tuple(Rc::new([])));
        for s in Scalar::ALL {
            pool.intern(TyKind::Scalar(s));
        }
        pool
    }
}

impl TyPool {
    /// The type of kind `kind`, adding it if it is new.
    pub fn intern(&self, kind: TyKind) -> Ty {
        if let Some(&ty) = self.ids.borrow().get(&kind) {
            return ty;
        }
        let settled = self.parts_settled(&kind);
        self.settled.borrow_mut().push(settled);
        let mut kinds = self.kinds.borrow_mut();
        let ty = Ty(kinds.len() as u32);
        kinds.push(kind.clone());
        self.ids.borrow_mut().insert(kind, ty);
        ty
    }

    fn parts_settled(&self, kind: &TyKind) -> bool {
        let settled = self.settled.borrow();
        let is = |t: &Ty| settled[t.0 as usize];
        match kind {
            TyKind::Infer(_) | TyKind::Assoc(..) => false,
            TyKind::Tuple(ts) | TyKind::Dyn(ts) | TyKind::ErrorSet(ts) => ts.iter().all(is),
            TyKind::Adt(_, ts) | TyKind::Trait(_, ts) => ts.iter().all(is),
            TyKind::Array(t, n) => is(t) && is(n),
            TyKind::Is(t) | TyKind::Given(_, t) => is(t),
            TyKind::Later(_) => false,
            TyKind::Value(_) => true,
            TyKind::Fn(ps, r, f) => ps.iter().all(|p| is(&p.1)) && is(r) && is(f),
            TyKind::Error
            | TyKind::Never
            | TyKind::Scalar(_)
            | TyKind::Param(_)
            | TyKind::SelfTy => true,
        }
    }

    /// Whether no part of `ty` waits for inference or for an associated
    /// type, so that resolving it changes nothing.
    pub fn is_settled(&self, ty: Ty) -> bool {
        self.settled.borrow()[ty.0 as usize]
    }

    /// The array type of `n` items.
    pub fn array(&self, item: Ty, n: usize) -> Ty {
        let len = self.intern(TyKind::Value(ConstVal::Int(n as i128)));
        self.intern(TyKind::Array(item, len))
    }

    /// The number that a length stands for, if it is known.
    pub fn length(&self, len: Ty) -> Option<u64> {
        match self.kind(len) {
            TyKind::Value(ConstVal::Int(n)) => u64::try_from(n).ok(),
            _ => None,
        }
    }

    /// Whether `ty` is a type parameter, `Self`, or an associated type of
    /// one: a type that generic code knows only by its bounds.
    pub fn of_param(&self, ty: Ty) -> bool {
        match self.kind(ty) {
            TyKind::Param(_) | TyKind::SelfTy => true,
            TyKind::Assoc(base, _) => self.of_param(base),
            _ => false,
        }
    }

    /// Whether `ty` or a part of it depends on a type parameter.
    pub fn has_param(&self, ty: Ty) -> bool {
        let any = |ts: &[Ty]| ts.iter().any(|t| self.has_param(*t));
        match self.kind(ty) {
            TyKind::Param(_) | TyKind::SelfTy => true,
            TyKind::Array(t, n) => self.has_param(t) || self.has_param(n),
            TyKind::Is(t) | TyKind::Given(_, t) | TyKind::Assoc(t, _) => self.has_param(t),
            TyKind::Tuple(ts) | TyKind::ErrorSet(ts) | TyKind::Dyn(ts) => any(&ts),
            TyKind::Adt(_, ts) | TyKind::Trait(_, ts) => any(&ts),
            TyKind::Fn(ps, r, f) => {
                ps.iter().any(|p| self.has_param(p.1)) || self.has_param(r) || self.has_param(f)
            }
            TyKind::Error
            | TyKind::Infer(_)
            | TyKind::Value(_)
            | TyKind::Later(_)
            | TyKind::Never
            | TyKind::Scalar(_) => false,
        }
    }

    /// Whether part of `ty` is still to be inferred, or has an error.
    pub fn is_open(&self, ty: Ty) -> bool {
        let any = |ts: &[Ty]| ts.iter().any(|t| self.is_open(*t));
        match self.kind(ty) {
            TyKind::Error | TyKind::Infer(_) => true,
            TyKind::Array(t, n) => self.is_open(t) || self.is_open(n),
            TyKind::Is(t) | TyKind::Given(_, t) => self.is_open(t),
            TyKind::Value(_) | TyKind::Later(_) => false,
            TyKind::Tuple(ts) | TyKind::ErrorSet(ts) | TyKind::Dyn(ts) => any(&ts),
            TyKind::Adt(_, ts) | TyKind::Trait(_, ts) => any(&ts),
            TyKind::Fn(ps, r, f) => {
                ps.iter().any(|p| self.is_open(p.1)) || self.is_open(r) || self.is_open(f)
            }
            TyKind::Assoc(b, _) => self.is_open(b),
            TyKind::Never | TyKind::Scalar(_) | TyKind::Param(_) | TyKind::SelfTy => false,
        }
    }

    /// Adds the inference variables in `ty` to `out`.
    pub fn variables(&self, ty: Ty, out: &mut Vec<Ty>) {
        self.each_part(ty, &mut |t, kind| {
            if let TyKind::Infer(_) = kind {
                out.push(t);
            }
        });
    }

    /// Whether a part of `ty` is unknown because of an error.
    pub fn has_error(&self, ty: Ty) -> bool {
        let mut found = false;
        self.each_part(ty, &mut |_, kind| found |= matches!(kind, TyKind::Error));
        found
    }

    /// Calls `f` with `ty` and each type inside it.
    fn each_part(&self, ty: Ty, f: &mut dyn FnMut(Ty, &TyKind)) {
        let kind = self.kind(ty);
        f(ty, &kind);
        let mut all = |ts: &[Ty]| ts.iter().for_each(|t| self.each_part(*t, f));
        match kind {
            TyKind::Array(t, n) => all(&[t, n]),
            TyKind::Is(t) | TyKind::Given(_, t) | TyKind::Assoc(t, _) => all(&[t]),
            TyKind::Tuple(ts) | TyKind::ErrorSet(ts) | TyKind::Dyn(ts) => all(&ts),
            TyKind::Adt(_, ts) | TyKind::Trait(_, ts) => all(&ts),
            TyKind::Fn(ps, r, e) => {
                ps.iter().for_each(|p| all(&[p.1]));
                all(&[r, e]);
            }
            TyKind::Error
            | TyKind::Infer(_)
            | TyKind::Value(_)
            | TyKind::Later(_)
            | TyKind::Never
            | TyKind::Scalar(_)
            | TyKind::Param(_)
            | TyKind::SelfTy => {}
        }
    }

    /// What `ty` is.
    pub fn kind(&self, ty: Ty) -> TyKind {
        self.kinds.borrow()[ty.0 as usize].clone()
    }

    /// The error set made of `tys`: the members of nested sets are taken
    /// out, `Never` is left out, and each type appears once, in a fixed
    /// order. No type is `Never`; one type is that type.
    pub fn error_set(&self, tys: impl IntoIterator<Item = Ty>) -> Ty {
        let mut all = Vec::new();
        for t in tys {
            match self.kind(t) {
                TyKind::ErrorSet(inner) => all.extend(inner.iter().copied()),
                TyKind::Never => {}
                _ => all.push(t),
            }
        }
        all.sort();
        all.dedup();
        // The order of the written form, which doesn't depend on the order
        // in which types were interned.
        all.sort_by_cached_key(|t| {
            let mut s = String::new();
            write_ty(self, *t, &mut s);
            s
        });
        match all.len() {
            0 => Ty::NEVER,
            1 => all[0],
            _ => self.intern(TyKind::ErrorSet(all.into())),
        }
    }

    /// The members of an error set: none for `Never`.
    pub fn members(&self, set: Ty) -> Vec<Ty> {
        match self.kind(set) {
            TyKind::Never => Vec::new(),
            TyKind::ErrorSet(tys) => tys.to_vec(),
            _ => vec![set],
        }
    }

    /// The number of distinct types so far.
    pub fn len(&self) -> usize {
        self.kinds.borrow().len()
    }

    /// Whether the pool is empty; it never is, since it starts with the
    /// fixed types.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The intern pool of `db`.
pub fn pool(db: &Db) -> Rc<TyPool> {
    db.shared::<TyPool>()
}

/// Shorthands for building types.
pub fn intern(db: &Db, kind: TyKind) -> Ty {
    pool(db).intern(kind)
}

/// `ty` written as a program writes it.
pub fn display(db: &Db, ty: Ty) -> String {
    let mut out = String::new();
    write_ty(&pool(db), ty, &mut out);
    out
}

fn write_list(pool: &TyPool, tys: &[Ty], sep: &str, out: &mut String) {
    for (i, t) in tys.iter().enumerate() {
        if i > 0 {
            out.push_str(sep);
        }
        write_ty(pool, *t, out);
    }
}

fn write_args(pool: &TyPool, args: &[Ty], out: &mut String) {
    if !args.is_empty() {
        out.push('<');
        write_list(pool, args, ", ", out);
        out.push('>');
    }
}

fn write_ty(pool: &TyPool, ty: Ty, out: &mut String) {
    match pool.kind(ty) {
        TyKind::Error => out.push_str("{error}"),
        TyKind::Never => out.push_str("Never"),
        TyKind::Scalar(s) => out.push_str(s.name()),
        TyKind::Tuple(items) => {
            out.push('(');
            write_list(pool, &items, ", ", out);
            if items.len() == 1 {
                out.push(',');
            }
            out.push(')');
        }
        TyKind::Array(t, len) => {
            out.push('[');
            write_ty(pool, t, out);
            out.push_str("; ");
            write_ty(pool, len, out);
            out.push(']');
        }
        TyKind::Value(v) => out.push_str(&v.to_string()),
        TyKind::Later(FnRef::Const(i)) => out.push_str(&i.name),
        TyKind::Later(FnRef::Layout { what, of }) => {
            let (name, field) = match &what {
                Measure::Size => ("size_of", String::new()),
                Measure::Align => ("align_of", String::new()),
                Measure::Offset(f) => ("offset_of", format!("{f:?}")),
            };
            out.push_str(&format!("sys.{name}<"));
            write_ty(pool, of, out);
            out.push_str(&format!(">({field})"));
        }
        TyKind::Later(_) => out.push_str("comptime _"),
        TyKind::Adt(item, args) | TyKind::Trait(item, args) => {
            out.push_str(&item.name);
            write_args(pool, &args, out);
        }
        TyKind::Is(t) => {
            out.push_str("= ");
            write_ty(pool, t, out);
        }
        TyKind::Dyn(traits) => {
            let is_given = |t: &Ty| matches!(pool.kind(*t), TyKind::Given(..));
            let mut rest = &traits[..];
            while let [first, after @ ..] = rest {
                let n = after.iter().take_while(|t| is_given(t)).count();
                let (given, next) = after.split_at(n);
                match pool.kind(*first) {
                    TyKind::Trait(item, args) => {
                        out.push_str(&item.name);
                        let all: Vec<Ty> = args.iter().chain(given).copied().collect();
                        write_args(pool, &all, out);
                    }
                    _ => write_ty(pool, *first, out),
                }
                if !next.is_empty() {
                    out.push_str(" + ");
                }
                rest = next;
            }
        }
        TyKind::Given(name, t) => {
            out.push_str(&name);
            out.push_str(" = ");
            write_ty(pool, t, out);
        }
        TyKind::Fn(params, ret, fails) => {
            out.push_str("fn(");
            for (i, (conv, t)) in params.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(conv.prefix());
                write_ty(pool, *t, out);
            }
            out.push_str(") -> ");
            write_ty(pool, ret, out);
            if fails != Ty::NEVER {
                out.push_str(" fails ");
                write_ty(pool, fails, out);
            }
        }
        TyKind::ErrorSet(tys) => write_list(pool, &tys, ", ", out),
        TyKind::Param(name) => out.push_str(&name),
        TyKind::Infer(_) => out.push('_'),
        TyKind::SelfTy => out.push_str("Self"),
        TyKind::Assoc(base, name) => {
            write_ty(pool, base, out);
            out.push('.');
            out.push_str(&name);
        }
    }
}
