//! What a program's values are while it is interpreted.
//!
//! A value owns its parts, as in the language: moving it out of a place
//! leaves [`Value::Empty`]. Values don't know their type; the instruction
//! that uses one does.

use crate::run::Code;
use base::source::Span;
use std::rc::Rc;
use types::{ItemRef, Ty};

/// The number of a cell on the heap.
pub type CellId = u32;
/// The number of a running function.
pub type FrameId = u32;

#[derive(Clone, Debug, Default)]
pub enum Value {
    /// No value: a variable before its first value, or after its value was
    /// moved out.
    #[default]
    Empty,
    Unit,
    Bool(bool),
    /// Any integer, a character, or a duration in nanoseconds. A `UInt128`
    /// is stored by its bits.
    Int(i128),
    Float(f64),
    Str(Rc<String>),
    Bytes(Bytes),
    /// The fields of a struct or a tuple, or the items of an array or a
    /// list. A struct that keeps capabilities has them after its fields.
    Many(Vec<Value>),
    /// A variant of an enum and its fields; the capabilities it keeps
    /// follow. A member of an error set is a variant with one field.
    Enum(u32, Vec<Value>),
    Box(Box<Value>),
    /// `SharedPtr`, `SyncSharedPtr` or `CheckedPtr`: a handle that counts.
    Handle(CellId),
    Weak(CellId),
    Closure(Box<Closure>),
    /// A value behind `dyn Trait`, with its type.
    Dyn(Ty, Box<Value>),
    /// A type, for reflection.
    Type(Ty),
    /// What `quote` gives.
    Code(Rc<Vec<Piece>>),
    /// The implementations that a value keeps.
    Caps(Caps),
    /// Not a value of the program: storage lent to a parameter, or an open
    /// access.
    Ref(Rc<Path>),
    /// The access that a `subscript` gave, and its waiting frame.
    Lent(Rc<Path>, FrameId),
    /// A value that implements a capability. It moved to a cell, because
    /// values can keep it.
    Shared(CellId),
    /// An open `provide`: the implementations before it, and a cell to
    /// release.
    Provided(Caps, Option<CellId>, bool),
}

/// Frees values that the program left, without `drop`. Rust alone would use
/// up the stack for a long chain of boxes.
pub fn free(mut all: Vec<Value>) {
    while let Some(v) = all.pop() {
        match v {
            Value::Many(vs) | Value::Enum(_, vs) => all.extend(vs),
            Value::Box(v) | Value::Dyn(_, v) => all.push(*v),
            Value::Closure(c) => all.extend(c.captures),
            _ => {}
        }
    }
}

/// Whether more than `levels` values are inside each other.
pub fn deeper_than(v: &Value, levels: usize) -> bool {
    let mut all = vec![(v, 0)];
    while let Some((v, level)) = all.pop() {
        if level > levels {
            return true;
        }
        match v {
            Value::Many(vs) | Value::Enum(_, vs) => all.extend(vs.iter().map(|v| (v, level + 1))),
            Value::Box(v) => all.push((v, level + 1)),
            _ => {}
        }
    }
    false
}

/// Bytes that several values can share, each its own part.
#[derive(Clone, Debug)]
pub struct Bytes {
    all: Rc<Vec<u8>>,
    lo: usize,
    hi: usize,
}

impl From<Vec<u8>> for Bytes {
    fn from(b: Vec<u8>) -> Bytes {
        let (lo, hi) = (0, b.len());
        let all = Rc::new(b);
        Bytes { all, lo, hi }
    }
}

impl std::ops::Deref for Bytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.all[self.lo..self.hi]
    }
}

impl Bytes {
    /// The bytes `lo..hi` of these, which must exist.
    pub fn slice(&self, lo: usize, hi: usize) -> Bytes {
        let all = self.all.clone();
        let (lo, hi) = (self.lo + lo, self.lo + hi);
        Bytes { all, lo, hi }
    }

    pub fn append(&mut self, b: &[u8]) {
        let whole = self.lo == 0 && self.hi == self.all.len();
        match Rc::get_mut(&mut self.all).filter(|_| whole) {
            Some(all) => all.extend_from_slice(b),
            None => self.all = Rc::new([&**self, b].concat()),
        }
        (self.lo, self.hi) = (0, self.all.len());
    }
}

/// A part of generated code.
#[derive(Clone, Debug)]
pub struct Piece {
    pub text: Rc<str>,
    /// The code of the derive that gave it. Empty for a name, which gets the
    /// place where it is inserted.
    pub from: Span,
    /// The type that the text stands for, whatever the text means where it
    /// is inserted.
    pub ty: Option<Ty>,
}

#[derive(Clone, Debug)]
pub struct Closure {
    pub code: Rc<Code>,
    /// The first parameters of the body.
    pub captures: Vec<Value>,
    pub caps: Caps,
}

/// The capabilities provided at a point; those not in the list have the
/// system's implementation.
pub type Caps = Option<Rc<Cap>>;

#[derive(Debug)]
pub struct Cap {
    pub cap: ItemRef,
    /// The type and the value; `None` for the system's.
    pub by: Option<(Ty, CellId)>,
    pub next: Caps,
    /// The nearest implementation of each capability from here on. A program
    /// can be inside thousands of `using`, and a search through all of them
    /// at each level would take the square of their number.
    pub nearest: Vec<(ItemRef, Option<(Ty, CellId)>)>,
}

impl Cap {
    /// `next` with one more implementation in front.
    pub fn before(cap: ItemRef, by: Option<(Ty, CellId)>, next: Caps) -> Caps {
        let mut nearest = next.as_ref().map_or_else(Vec::new, |n| n.nearest.clone());
        match nearest.iter_mut().find(|(c, _)| *c == cap) {
            Some(n) => n.1 = by,
            None => nearest.push((cap.clone(), by)),
        }
        Some(Rc::new(Cap {
            cap,
            by,
            next,
            nearest,
        }))
    }
}

impl Drop for Cap {
    /// Frees the links after this one in a loop: thousands of them, one
    /// inside the other, would use up the stack.
    fn drop(&mut self) {
        let mut next = self.next.take();
        while let Some(mut link) = next.and_then(|n| Rc::try_unwrap(n).ok()) {
            next = link.next.take();
        }
    }
}

/// Where a path starts.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Root {
    Local(FrameId, u32),
    /// A value of a frame that has no name.
    Reg(FrameId, u32),
    /// A value being destroyed.
    Work(FrameId, u32),
    Cell(CellId),
    /// The value of a module-level `val`, which nothing changes.
    Const(u32),
}

/// Storage: where it starts, and the number of the part at each step. The
/// inside of a `SinglePtr` or a `dyn` is part 0.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Path {
    pub root: Root,
    pub steps: Vec<u32>,
}

impl From<Root> for Path {
    fn from(root: Root) -> Path {
        Path {
            root,
            steps: Vec::new(),
        }
    }
}

impl Value {
    /// How much memory the value has for itself, without that of its parts.
    pub fn new_bytes(&self) -> usize {
        match self {
            Value::Str(s) if Rc::strong_count(s) == 1 => s.len(),
            Value::Bytes(b) if Rc::strong_count(&b.all) == 1 => b.all.len(),
            Value::Many(vs) => size_of_val(&vs[..]),
            _ => 0,
        }
    }

    pub fn str(s: impl Into<String>) -> Value {
        Value::Str(Rc::new(s.into()))
    }

    /// `some(x)` or `none`.
    pub fn option(x: Option<Value>) -> Value {
        match x {
            Some(x) => Value::Enum(0, vec![x]),
            None => Value::Enum(1, Vec::new()),
        }
    }

    /// `ok(x)` or `err(e)`.
    pub fn result(x: Result<Value, Value>) -> Value {
        match x {
            Ok(x) => Value::Enum(0, vec![x]),
            Err(e) => Value::Enum(1, vec![e]),
        }
    }

    pub fn is_empty(&self) -> bool {
        matches!(self, Value::Empty)
    }

    /// Whether it, or a part of it, was moved out.
    pub fn has_gap(&self) -> bool {
        match self {
            Value::Empty => true,
            Value::Many(vs) | Value::Enum(_, vs) => vs.iter().any(Value::has_gap),
            _ => false,
        }
    }

    /// Whether copying it costs nothing.
    pub fn is_scalar(&self) -> bool {
        matches!(
            self,
            Value::Unit | Value::Bool(_) | Value::Int(_) | Value::Float(_)
        )
    }

    /// Part number `i`, as steps of a [`Path`] count them.
    pub fn part(&self, i: u32) -> Option<&Value> {
        match self {
            Value::Many(vs) | Value::Enum(_, vs) => vs.get(i as usize),
            Value::Box(v) | Value::Dyn(_, v) if i == 0 => Some(v),
            Value::Closure(c) => c.captures.get(i as usize),
            _ => None,
        }
    }

    pub fn part_mut(&mut self, i: u32) -> Option<&mut Value> {
        match self {
            Value::Many(vs) | Value::Enum(_, vs) => vs.get_mut(i as usize),
            Value::Box(v) | Value::Dyn(_, v) if i == 0 => Some(v),
            Value::Closure(c) => c.captures.get_mut(i as usize),
            _ => None,
        }
    }

    /// The implementations that the value keeps.
    pub fn kept(&self) -> Option<&Caps> {
        match self {
            Value::Many(vs) | Value::Enum(_, vs) => match vs.last() {
                Some(Value::Caps(c)) => Some(c),
                _ => None,
            },
            _ => None,
        }
    }

    /// Takes them out of the value.
    pub fn take_kept(&mut self) -> Caps {
        match self {
            Value::Many(vs) | Value::Enum(_, vs) => match vs.last_mut() {
                Some(Value::Caps(c)) => c.take(),
                _ => None,
            },
            _ => None,
        }
    }
}
