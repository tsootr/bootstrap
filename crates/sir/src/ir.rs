//! The definition of SIR. The page `docs/internals/specs/sir.md` describes it.

use base::define_idx;
use base::idx::Idx;
use base::idx::IndexVec;
use base::source::Span;
use std::rc::Rc;
pub use types::Convention;
pub use types::{FnRef, ImplKey};
use types::{Generic, ItemRef, Ty};

define_idx!(
    /// A value: the result of one instruction, or a parameter of a block.
    pub struct ValueId;
);
define_idx!(
    /// Storage of a function: a parameter, a variable, or a temporary.
    pub struct LocalId;
);
define_idx!(
    /// A basic block.
    pub struct BlockId;
);

/// The block where a function starts.
pub const ENTRY: usize = 0;

/// How far a function has come.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Stage {
    /// Only the header: a function without a body, or whose body hasn't been
    /// lowered.
    Declared,
    /// After lowering: loads and stores don't say yet whether they copy,
    /// move, initialise or replace, and nothing is dropped.
    Raw,
    /// After the ownership pass: every move, copy and drop is written.
    Owned,
}

#[derive(Clone, Hash, Debug)]
pub struct Local {
    /// The name in the source; `None` for a temporary.
    pub name: Option<Rc<str>>,
    pub ty: Ty,
    /// Set for the parameters, which are the first locals.
    pub param: Option<Convention>,
    /// Declared with `mut`: it can be assigned again.
    pub mutable: bool,
    pub span: Span,
}

/// What a value is.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ValueKind {
    /// A value of the type, owned by whoever holds it.
    Owned,
    /// An access to storage of the type, open until its `end_access`.
    Access { mutable: bool },
}

#[derive(Clone, Hash, Debug)]
pub struct Value {
    pub ty: Ty,
    pub kind: ValueKind,
    /// The program uses it for nothing, as in `a;`. A value that nothing uses
    /// and that isn't discarded belongs to an operation that never runs.
    pub discarded: bool,
}

/// Where a place starts.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Base {
    Local(LocalId),
    /// The storage that an access value gives access to.
    Access(ValueId),
    /// A module-level `val`: read only.
    Item(Rc<ItemRef>),
}

/// One step from a value to a part of it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Proj {
    /// A field of a struct or a tuple, by position.
    Field(u32),
    /// A field of a struct whose fields share their place, by position.
    Overlay(u32),
    /// A field of a variant of an enum. The enum holds that variant.
    Variant(u32, u32),
    /// The value inside `SinglePtr`, `SharedPtr` or `SyncSharedPtr`.
    Deref,
    /// An element of an array or a list. Panics when the index is out of bounds.
    Index(ValueId),
}

/// Storage, or a part of it.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Place {
    pub base: Base,
    pub proj: Vec<Proj>,
}

impl Place {
    pub fn project(mut self, p: Proj) -> Place {
        self.proj.push(p);
        self
    }
}

impl From<LocalId> for Place {
    fn from(l: LocalId) -> Place {
        Place {
            base: Base::Local(l),
            proj: Vec::new(),
        }
    }
}

impl From<ValueId> for Place {
    fn from(v: ValueId) -> Place {
        Place {
            base: Base::Access(v),
            proj: Vec::new(),
        }
    }
}

/// An argument of a call. The access of `Read` and `Mut` lasts for the call.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Arg {
    /// Gives a value to an `own` parameter.
    Own(ValueId),
    /// Lends a value to a default parameter; the caller keeps it.
    Lend(ValueId),
    /// Lends a place to a default parameter.
    Read(Place),
    /// Lends a place to a default parameter of another type, which its value
    /// converts to: a `dyn` or an `Option`. Nothing is copied or moved.
    ReadAs(Place, Ty),
    /// Lends a place to a `mut` parameter.
    Mut(Place),
}

/// Who is responsible for a clause that doesn't hold.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Blame {
    /// `requires`.
    Caller,
    /// `ensures`.
    Function,
    /// `invariant`.
    Type,
}

/// A clause that a function evaluates. A panic in it is a violation.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Clause {
    pub span: Span,
    pub blame: Blame,
    /// The start of the report.
    pub text: Rc<str>,
}

/// Why a task is started.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum TaskKind {
    /// `spawn`. Its errors belong to the scope.
    Plain,
    /// `spawn`, with a `join` that surely runs and takes its errors.
    Joined,
    /// The block of a `timeout`, which counts as code of this task: what it
    /// uses doesn't have to be `Send`.
    Inside,
    /// A pass of a `parallel for`, with the number of the argument that is
    /// the index of the pass: no two tasks get the same one.
    Each(Option<u32>),
}

#[derive(Clone, PartialEq, Hash, Debug)]
pub enum Const {
    Unit,
    Bool(bool),
    /// An integer. The type says its size.
    Int(i128),
    /// A value of `UInt128` above the largest `i128`.
    BigInt(u128),
    /// The bits of an `f64`; the type says which float it becomes.
    Float(u64),
    Char(char),
    Str(Rc<str>),
    Bytes(Rc<[u8]>),
    /// Nanoseconds.
    Duration(i64),
    /// The value that a type argument stands for: a length, or the argument
    /// of a `comptime` parameter. For any other type: the type itself, a
    /// value of type `Type`.
    Of(Ty),
    /// Whether every clause of a contract is checked, and not only the
    /// `requires` clauses: a `Bool` that is known when the program is built.
    AllChecks,
    /// Whether the report of a contract can show values, which needs a heap: a
    /// `Bool` that is known when the program is built.
    ShowsValues,
    /// The file and the line of a place in the source, as text.
    Place(Span),
}

/// How a load takes the value out of its place.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Load {
    /// Not decided yet. Raw stage only.
    Use,
    /// The place keeps its value. For plain types, `SharedPtr` and `SyncSharedPtr`.
    Copy,
    /// The place is left without a value.
    Move,
}

/// What a store does with the place's old value.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Store {
    /// Not decided yet. Raw stage only.
    Any,
    /// The place holds no value.
    Init,
    /// The old value is dropped after the new one is written.
    Replace,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum UnOp {
    Neg,
    Not,
    BitNot,
}

/// Operators on two scalars of one type. Arithmetic that overflows and
/// division by zero panic.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    /// Integer arithmetic that wraps around instead of panicking.
    WrapAdd,
    WrapSub,
    WrapMul,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl BinOp {
    /// Whether the result is a `Bool`.
    pub fn compares(self) -> bool {
        self as u8 >= BinOp::Eq as u8
    }

    pub fn wraps(self) -> bool {
        matches!(self, BinOp::WrapAdd | BinOp::WrapSub | BinOp::WrapMul)
    }

    pub fn is_bitwise(self) -> bool {
        (BinOp::BitAnd as u8..=BinOp::Shr as u8).contains(&(self as u8))
    }
}

/// What a call calls.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Callee {
    /// A function known here, with its type arguments. `self_ty` is the type
    /// that implements the trait, for a [`FnRef::TraitMethod`].
    Fn {
        func: FnRef,
        self_ty: Option<Ty>,
        targs: Vec<Ty>,
    },
    /// A method of the current implementation of a capability.
    Cap { cap: ItemRef, name: Rc<str> },
    /// A value of a function type, which the call only borrows.
    Value(ValueId),
    /// The function value in a place, borrowed for the call.
    Place(Place),
}

/// An instruction. Those with a result define one [`ValueId`]. A program has
/// millions of them, so what is large and rare is behind a pointer.
#[derive(Clone, PartialEq, Hash, Debug)]
pub enum Op {
    Const(Const),
    Unary(UnOp, ValueId),
    Binary(BinOp, ValueId, ValueId),
    /// A conversion between number types, `Int32(x)`: panics when the value
    /// doesn't fit.
    Convert(ValueId),

    /// The variable starts to exist, without a value.
    Live(LocalId),
    /// The variable's scope ends. In the raw stage, the ownership pass
    /// decides whether a value must be dropped here.
    Dead(LocalId),
    /// The variable names a part of a value: what a pattern or a loop binds.
    /// Raw stage only: the ownership pass makes it an access, a copy or a
    /// move. Changes to a `mutable` one reach the place.
    Bind {
        local: LocalId,
        mutable: bool,
        place: Place,
        /// The names of the same pattern that are known to stand for other
        /// parts, although two indices aren't known to be different.
        apart: Vec<LocalId>,
    },
    Load(Load, Place),
    Store(Store, Place, ValueId),
    /// Destroys the value in a place.
    DropPlace(Place),
    /// Lets go of the implementations that a value keeps whose parts were
    /// moved out or destroyed one by one.
    LetGo(Place),
    /// Destroys a value.
    DropValue(ValueId),
    /// The number of the variant that a place holds, as an `Int`.
    Tag(Place),

    /// Builds a struct, a tuple, an array or a list from all its parts, in
    /// order.
    Make(Vec<ValueId>),
    /// Builds an array whose items are all copies of one value: a plain one,
    /// or a variant without fields (`Function::is_bare_variant`).
    Repeat(ValueId),
    /// Joins pieces of text into one: an interpolated string.
    Concat(Vec<ValueId>),
    /// Builds an enum or an error set: the variant's number and fields.
    MakeVariant(u32, Vec<ValueId>),
    /// An error, or a set of errors, as a member of a larger set.
    Widen(ValueId),
    /// A value behind `dyn Trait`.
    MakeDyn(ValueId),
    /// The closure number `n` of this function, with what it captures. A
    /// closure that borrows is used only while those accesses are open.
    MakeClosure(u32, Vec<Arg>),
    /// The value of the closure number `n`, which takes and captures
    /// nothing, computed once during compilation: `comptime e`.
    Comptime(u32),

    Call(Box<Callee>, Vec<Arg>),
    /// Opens an access to a place that outlives one instruction: for `for`,
    /// patterns, captures and tasks.
    BeginAccess {
        mutable: bool,
        place: Place,
    },
    /// Runs a `subscript` up to its `yield`; the result is an access to what
    /// it yields.
    Project {
        mutable: bool,
        callee: Box<Callee>,
        args: Vec<Arg>,
    },
    /// Makes the value of a place the implementation of a capability; the
    /// result is an access, and closing it brings the previous one back.
    Provide {
        cap: Rc<ItemRef>,
        place: Place,
    },
    EndAccess(ValueId),

    /// Opens a scope for tasks; the result is its `Spawner`.
    BeginScope,
    /// Starts the closure number `body` as a task of the scope `scope`, with
    /// what it captures as its arguments. What it borrows stays borrowed
    /// until the scope ends. The result is its `Task`.
    Spawn {
        scope: ValueId,
        how: TaskKind,
        body: u32,
        args: Vec<Arg>,
    },
    /// Waits until every task of the scope has ended. The result is `()`, or
    /// a `Result` with the first error that belongs to the scope.
    EndScope {
        scope: ValueId,
        /// The scope is left by an error or a panic: its tasks are cancelled
        /// first, and their failures are dropped.
        cancel: bool,
    },
    /// The body of a `drop` or an action of a `defer` begins, or ends. No
    /// cancellation stops the task between the two.
    CleansUp(bool),
    /// Panics because a clause doesn't hold. The value is the text of the
    /// report, without the places.
    Violated(Blame, ValueId),
    /// An instruction in the block of a scope whose tasks can fail. The
    /// result is an `Option`: `none` when it stopped because one of them did.
    Guarded(Box<Op>),
}

impl Op {
    /// The instruction itself, without its guard.
    pub fn inner(&self) -> &Op {
        match self {
            Op::Guarded(op) => op.inner(),
            op => op,
        }
    }

    pub fn inner_mut(&mut self) -> &mut Op {
        match self {
            Op::Guarded(op) => op.inner_mut(),
            op => op,
        }
    }
}

#[derive(Clone, Hash, Debug)]
pub struct Inst {
    pub op: Op,
    pub result: Option<ValueId>,
    /// The cleanup block that runs if this instruction panics. Without one,
    /// the panic leaves the function at once.
    pub cleanup: Option<BlockId>,
    /// The cleanup block of a panic at this point, whether or not this
    /// instruction can panic: for what the ownership pass adds here. Raw
    /// stage only.
    pub scope: Option<BlockId>,
    pub span: Span,
}

/// A jump: the block, and a value for each of its parameters.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Target {
    pub block: BlockId,
    pub args: Vec<ValueId>,
}

impl From<BlockId> for Target {
    fn from(block: BlockId) -> Target {
        Target {
            block,
            args: Vec::new(),
        }
    }
}

/// How a block ends.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Term {
    Goto(Target),
    /// On a `Bool`: the target for `true`, then for `false`.
    Branch(ValueId, Target, Target),
    /// On an integer or a `Char`.
    Switch {
        value: ValueId,
        cases: Vec<(i128, Target)>,
        default: Target,
    },
    /// Takes an enum apart: each case's block gets the fields of its variant
    /// as its parameters. The default's block gets the whole value back.
    SwitchVariant {
        value: ValueId,
        cases: Vec<(u32, BlockId)>,
        default: Option<BlockId>,
    },
    /// Leaves the function with its result: for a function that can fail, a
    /// `Result`.
    Return(ValueId),
    /// In a `subscript`: gives the caller access to a place, and goes on when
    /// the caller closes it.
    Yield {
        mutable: bool,
        place: Place,
        next: BlockId,
    },
    /// In a cleanup block: goes on unwinding.
    Resume,
    /// Never reached, for example after a call that returns `Never`.
    Unreachable,
}

#[derive(Clone, Hash, Debug, Default)]
pub struct Block {
    pub params: Vec<ValueId>,
    pub insts: Vec<Inst>,
    /// `None` only while the block is being built.
    pub term: Option<Term>,
    /// Reached only by a panic.
    pub cleanup: bool,
    /// Like [`Inst::scope`], for the end of the block.
    pub scope: Option<BlockId>,
}

#[derive(Clone, Hash, Debug)]
pub struct Function {
    pub id: FnRef,
    pub stage: Stage,
    pub generics: Vec<Generic>,
    /// The bounds of the type parameters, from the declaration and its
    /// `where` clauses.
    pub bounds: Vec<(Ty, Ty)>,
    /// How many of `locals` are parameters. For a closure, what it captures
    /// comes first.
    pub params: u32,
    /// A closure of a chain of iterators that is used up where it is
    /// written: nothing keeps it longer.
    pub chained: bool,
    /// How many of the parameters are captures. The closure keeps an `own`
    /// one: its body only borrows it.
    pub captures: u32,
    /// The type a body returns: `Result<T, E>` for `-> T fails E`.
    pub result: Ty,
    /// The written return type and error set.
    pub ret: Ty,
    pub fails: Ty,
    pub caps: Vec<ItemRef>,
    /// The capabilities a method uses from its `self`, which keeps the
    /// implementations it was created with.
    pub self_caps: Vec<ItemRef>,
    /// Implemented by the compiler: it never has a body.
    pub builtin: bool,
    /// Declared with `@tailrec`: the place of its name.
    pub tailrec: Option<Span>,
    pub locals: IndexVec<LocalId, Local>,
    /// The places that names of patterns and loops stand for, for debuggers:
    /// the owned stage uses the places themselves. Such a local has no value
    /// between its `live` and its `dead`.
    pub names: Vec<(LocalId, Place)>,
    pub values: IndexVec<ValueId, Value>,
    pub blocks: IndexVec<BlockId, Block>,
    pub closures: Vec<Rc<Function>>,
    /// For [`FnRef::Checked`] and [`FnRef::Invariant`].
    pub clauses: Vec<Clause>,
    /// The guards of `match` arms, with the variables of each arm. Raw
    /// stage: the ownership pass checks that a guard moves none of them.
    pub guards: Vec<(Span, Vec<LocalId>)>,
    pub span: Span,
}

impl Function {
    /// The parameters, in order.
    pub fn param_locals(&self) -> impl Iterator<Item = &Local> {
        self.locals.iter().take(self.params as usize)
    }

    /// Replaces every local that the code names.
    pub fn map_locals(&mut self, f: &impl Fn(LocalId) -> LocalId) {
        let mut place = |p: &mut Place| {
            if let Base::Local(l) = &mut p.base {
                *l = f(*l);
            }
        };
        for (l, p) in &mut self.names {
            *l = f(*l);
            place(p);
        }
        for block in self.blocks.iter_mut() {
            for inst in &mut block.insts {
                if let Op::Live(l) | Op::Dead(l) | Op::Bind { local: l, .. } = &mut inst.op {
                    *l = f(*l);
                }
                if let Op::Bind { apart, .. } = &mut inst.op {
                    apart.iter_mut().for_each(|l| *l = f(*l));
                }
                inst.op.each_place_mut(&mut place);
            }
            if let Some(Term::Yield { place: p, .. }) = &mut block.term {
                place(p);
            }
        }
    }
}

impl Arg {
    /// The value it names, if any.
    pub fn value(&self) -> Option<ValueId> {
        match self {
            Arg::Own(v) | Arg::Lend(v) => Some(*v),
            _ => None,
        }
    }

    fn each_value_mut(&mut self, f: &mut impl FnMut(&mut ValueId)) {
        if let Arg::Own(v) | Arg::Lend(v) = self {
            f(v);
        }
    }

    pub fn place(&self) -> Option<&Place> {
        match self {
            Arg::Read(p) | Arg::ReadAs(p, _) | Arg::Mut(p) => Some(p),
            _ => None,
        }
    }
}

/// How an instruction uses a value.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Use {
    /// The value is gone afterwards, unless it is plain.
    Take,
    /// The value is only read, or an access is used and stays open.
    Look,
}

impl Place {
    pub fn each_value_mut(&mut self, f: &mut impl FnMut(&mut ValueId)) {
        if let Base::Access(v) = &mut self.base {
            f(v);
        }
        for p in &mut self.proj {
            if let Proj::Index(v) = p {
                f(v);
            }
        }
    }

    pub fn each_use(&self, f: &mut impl FnMut(ValueId, Use)) {
        if let Base::Access(v) = self.base {
            f(v, Use::Look);
        }
        for p in &self.proj {
            if let Proj::Index(v) = p {
                f(*v, Use::Look);
            }
        }
    }
}

fn arg_uses(args: &[Arg], f: &mut impl FnMut(ValueId, Use)) {
    for a in args {
        match a {
            Arg::Own(v) => f(*v, Use::Take),
            Arg::Lend(v) => f(*v, Use::Look),
            Arg::Read(p) | Arg::ReadAs(p, _) | Arg::Mut(p) => p.each_use(f),
        }
    }
}

impl Op {
    /// Calls `f` with every value the instruction uses.
    pub fn each_use(&self, f: &mut impl FnMut(ValueId, Use)) {
        match self {
            Op::Const(_)
            | Op::Live(_)
            | Op::Dead(_)
            | Op::Comptime(_)
            | Op::CleansUp(_)
            | Op::BeginScope => {}
            Op::Spawn { scope, args, .. } => {
                f(*scope, Use::Look);
                arg_uses(args, f);
            }
            Op::EndScope { scope, .. } => f(*scope, Use::Look),
            Op::Guarded(op) => op.each_use(f),
            Op::Unary(_, v) | Op::Convert(v) => f(*v, Use::Look),
            Op::Violated(_, v) => f(*v, Use::Take),
            Op::Binary(_, a, b) => {
                f(*a, Use::Look);
                f(*b, Use::Look);
            }
            Op::Load(_, p)
            | Op::DropPlace(p)
            | Op::LetGo(p)
            | Op::Tag(p)
            | Op::Bind { place: p, .. } => p.each_use(f),
            Op::Store(_, p, v) => {
                p.each_use(f);
                f(*v, Use::Take);
            }
            Op::DropValue(v) | Op::Widen(v) | Op::MakeDyn(v) | Op::Repeat(v) | Op::EndAccess(v) => {
                f(*v, Use::Take)
            }
            Op::Make(vs) | Op::MakeVariant(_, vs) | Op::Concat(vs) => {
                vs.iter().for_each(|v| f(*v, Use::Take))
            }
            Op::MakeClosure(_, args) => arg_uses(args, f),
            Op::Call(callee, args) | Op::Project { callee, args, .. } => {
                match &**callee {
                    Callee::Value(v) => f(*v, Use::Look),
                    Callee::Place(p) => p.each_use(f),
                    _ => {}
                }
                arg_uses(args, f);
            }
            Op::BeginAccess { place, .. } | Op::Provide { place, .. } => place.each_use(f),
        }
    }
}

impl Op {
    /// Calls `f` with every place the instruction names.
    pub fn each_place<'a>(&'a self, f: &mut impl FnMut(&'a Place)) {
        match self {
            Op::Load(_, p)
            | Op::Store(_, p, _)
            | Op::DropPlace(p)
            | Op::LetGo(p)
            | Op::Tag(p)
            | Op::Bind { place: p, .. }
            | Op::BeginAccess { place: p, .. }
            | Op::Provide { place: p, .. } => f(p),
            Op::MakeClosure(_, args) | Op::Spawn { args, .. } => {
                args.iter().filter_map(Arg::place).for_each(f)
            }
            Op::Guarded(op) => op.each_place(f),
            Op::Call(callee, args) | Op::Project { callee, args, .. } => {
                if let Callee::Place(p) = &**callee {
                    f(p);
                }
                args.iter().filter_map(Arg::place).for_each(f);
            }
            _ => {}
        }
    }

    /// Calls `f` with every place the instruction names, to change it.
    pub fn each_place_mut(&mut self, f: &mut impl FnMut(&mut Place)) {
        let in_args = |args: &mut Vec<Arg>, f: &mut dyn FnMut(&mut Place)| {
            for a in args {
                if let Arg::Read(p) | Arg::ReadAs(p, _) | Arg::Mut(p) = a {
                    f(p);
                }
            }
        };
        match self {
            Op::Load(_, p)
            | Op::Store(_, p, _)
            | Op::DropPlace(p)
            | Op::LetGo(p)
            | Op::Tag(p)
            | Op::Bind { place: p, .. }
            | Op::BeginAccess { place: p, .. }
            | Op::Provide { place: p, .. } => f(p),
            Op::MakeClosure(_, args) | Op::Spawn { args, .. } => in_args(args, f),
            Op::Guarded(op) => op.each_place_mut(f),
            Op::Call(callee, args) | Op::Project { callee, args, .. } => {
                if let Callee::Place(p) = &mut **callee {
                    f(p);
                }
                in_args(args, f);
            }
            _ => {}
        }
    }

    /// Calls `f` with every value the instruction uses, to change it.
    pub fn each_value_mut(&mut self, f: &mut impl FnMut(&mut ValueId)) {
        self.each_place_mut(&mut |p| p.each_value_mut(f));
        match self.inner_mut() {
            Op::Unary(_, v)
            | Op::Convert(v)
            | Op::Violated(_, v)
            | Op::Store(_, _, v)
            | Op::DropValue(v)
            | Op::Widen(v)
            | Op::MakeDyn(v)
            | Op::Repeat(v)
            | Op::EndAccess(v) => f(v),
            Op::Binary(_, a, b) => {
                f(a);
                f(b);
            }
            Op::Make(vs) | Op::MakeVariant(_, vs) | Op::Concat(vs) => vs.iter_mut().for_each(f),
            Op::MakeClosure(_, args) => args.iter_mut().for_each(|a| a.each_value_mut(f)),
            Op::Spawn { scope, args, .. } => {
                f(scope);
                args.iter_mut().for_each(|a| a.each_value_mut(f));
            }
            Op::EndScope { scope, .. } => f(scope),
            Op::Call(callee, args) | Op::Project { callee, args, .. } => {
                if let Callee::Value(v) = &mut **callee {
                    f(v);
                }
                args.iter_mut().for_each(|a| a.each_value_mut(f));
            }
            _ => {}
        }
    }
}

impl Term {
    /// Calls `f` with every value the terminator uses itself. The arguments
    /// of its targets are taken by the path that runs: see
    /// [`each_target`](Term::each_target).
    pub fn each_use(&self, f: &mut impl FnMut(ValueId, Use)) {
        match self {
            Term::Branch(v, ..) | Term::Switch { value: v, .. } => f(*v, Use::Look),
            Term::SwitchVariant { value, .. } | Term::Return(value) => f(*value, Use::Take),
            Term::Yield { place, .. } => place.each_use(f),
            Term::Goto(_) | Term::Resume | Term::Unreachable => {}
        }
    }

    /// Calls `f` with every value the terminator names, to change it.
    pub fn each_value_mut(&mut self, f: &mut impl FnMut(&mut ValueId)) {
        match self {
            Term::Goto(t) => t.args.iter_mut().for_each(f),
            Term::Branch(v, a, b) => {
                f(v);
                a.args.iter_mut().chain(&mut b.args).for_each(f);
            }
            Term::Switch {
                value,
                cases,
                default,
            } => {
                f(value);
                let args = cases.iter_mut().flat_map(|c| &mut c.1.args);
                args.chain(&mut default.args).for_each(f);
            }
            Term::SwitchVariant { value, .. } | Term::Return(value) => f(value),
            Term::Yield { place, .. } => place.each_value_mut(f),
            Term::Resume | Term::Unreachable => {}
        }
    }

    /// Calls `f` with every block the terminator names, to change it.
    pub fn each_block(&mut self, f: &mut impl FnMut(&mut BlockId)) {
        match self {
            Term::Goto(t) => f(&mut t.block),
            Term::Branch(_, a, b) => {
                f(&mut a.block);
                f(&mut b.block);
            }
            Term::Switch { cases, default, .. } => {
                cases.iter_mut().for_each(|(_, t)| f(&mut t.block));
                f(&mut default.block);
            }
            Term::SwitchVariant { cases, default, .. } => {
                cases.iter_mut().for_each(|(_, b)| f(b));
                default.iter_mut().for_each(f);
            }
            Term::Yield { next, .. } => f(next),
            Term::Return(_) | Term::Resume | Term::Unreachable => {}
        }
    }

    /// Calls `f` with every block the terminator can go to, and the values
    /// given to its parameters. For a `SwitchVariant` the values come from
    /// the variant, so the list is empty.
    pub fn each_target<'a>(&'a self, f: &mut impl FnMut(BlockId, &'a [ValueId])) {
        match self {
            Term::Goto(t) => f(t.block, &t.args),
            Term::Branch(_, a, b) => {
                f(a.block, &a.args);
                f(b.block, &b.args);
            }
            Term::Switch { cases, default, .. } => {
                cases.iter().for_each(|(_, t)| f(t.block, &t.args));
                f(default.block, &default.args);
            }
            Term::SwitchVariant { cases, default, .. } => {
                cases.iter().for_each(|(_, b)| f(*b, &[]));
                default.iter().for_each(|b| f(*b, &[]));
            }
            Term::Yield { next, .. } => f(*next, &[]),
            Term::Return(_) | Term::Resume | Term::Unreachable => {}
        }
    }
}

impl Op {
    /// Whether running the instruction can panic.
    pub fn can_panic(&self) -> bool {
        let indexes = |p: &Place| p.proj.iter().any(|x| matches!(x, Proj::Index(_)));
        let any = |args: &[Arg]| args.iter().filter_map(Arg::place).any(indexes);
        match self {
            Op::Const(_)
            | Op::Comptime(_)
            | Op::Live(_)
            | Op::Make(_)
            | Op::MakeVariant(..)
            | Op::Concat(_)
            | Op::Widen(_)
            | Op::MakeDyn(_)
            | Op::CleansUp(_)
            | Op::BeginScope => false,
            Op::Unary(op, _) => *op == UnOp::Neg,
            Op::Binary(op, ..) => {
                let bits = matches!(op, BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor);
                !op.compares() && !op.wraps() && !bits
            }
            Op::MakeClosure(_, args) | Op::Spawn { args, .. } => any(args),
            Op::Guarded(op) => op.can_panic(),
            // A task may have panicked.
            Op::EndScope { .. } => true,
            Op::Load(_, p) | Op::Tag(p) | Op::Bind { place: p, .. } => indexes(p),
            // Copying the value may run any code.
            Op::Repeat(_) => true,
            Op::BeginAccess { place, .. } | Op::Provide { place, .. } => indexes(place),
            Op::Store(how, p, _) => *how != Store::Init || indexes(p),
            // The `drop` of a type, the end of a `subscript`: any code.
            Op::DropPlace(_) | Op::LetGo(_) | Op::DropValue(_) | Op::EndAccess(_) => true,
            // In the raw stage it may stand for a drop.
            Op::Dead(_) => true,
            Op::Convert(_) | Op::Call(..) | Op::Project { .. } | Op::Violated(..) => true,
        }
    }
}

/// The methods of `Iterator` that return an iterator, which keeps the
/// closures and the iterators it was given.
pub const ADAPTERS: &[&str] = &[
    "map",
    "filter",
    "filter_map",
    "flat_map",
    "take",
    "skip",
    "take_while",
    "skip_while",
    "step_by",
    "enumerate",
    "zip",
    "chain",
    "chunks",
    "inspect",
    "peekable",
    "rev",
];

/// The name of the method of the trait `Iterator` that `f` is.
pub fn iterator_method(f: &FnRef) -> Option<&Rc<str>> {
    match f {
        FnRef::TraitMethod { trait_, name }
            if trait_.pkg == resolve::Pkg::Std && &*trait_.name == "Iterator" =>
        {
            Some(name)
        }
        _ => None,
    }
}

impl Function {
    /// Whether the value is a variant without fields, such as `none`. It owns
    /// nothing, whatever its type is.
    pub fn is_bare_variant(&self, v: ValueId) -> bool {
        let mut insts = self.blocks.iter().flat_map(|b| &b.insts);
        insts
            .find(|i| i.result == Some(v))
            .is_some_and(|i| matches!(i.op.inner(), Op::MakeVariant(_, vs) if vs.is_empty()))
    }

    /// The blocks that only a panic or the report of a contract gets to, by
    /// their number.
    pub fn rare_blocks(&self) -> Vec<bool> {
        let mut rare: Vec<bool> = self.blocks.iter().map(|b| b.cleanup).collect();
        let mut work: Vec<BlockId> = Vec::new();
        for b in self.blocks.iter() {
            // What shows the values of a contract that fails.
            if let Some(Term::Branch(v, yes, _)) = &b.term
                && b.insts
                    .iter()
                    .any(|i| i.result == Some(*v) && matches!(i.op, Op::Const(Const::ShowsValues)))
            {
                work.push(yes.block);
            }
        }
        while let Some(b) = work.pop() {
            if std::mem::replace(&mut rare[b.index()], true) {
                continue;
            }
            if let Some(t) = &self.blocks[b].term {
                t.each_target(&mut |to, _| work.push(to));
            }
        }
        rare
    }
}
