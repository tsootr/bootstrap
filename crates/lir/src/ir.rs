//! The definition of LIR.

use base::define_idx;
use base::idx::IndexVec;
use base::source::Span;
use std::rc::Rc;

define_idx!(
    /// A value: the result of one instruction, or a parameter.
    pub struct Val;
);
define_idx!(
    /// The type of a variable, for a debugger.
    pub struct TypeId;
);
define_idx!(
    /// Memory of a function.
    pub struct SlotId;
);
define_idx!(
    pub struct BlockId;
);
define_idx!(
    pub struct FuncId;
);
define_idx!(
    /// Constant data of the program.
    pub struct DataId;
);
define_idx!(
    /// Memory that exists once and starts with zeros.
    pub struct StaticId;
);

/// The size of the memory that each thread has for itself.
pub const LOCALS: u32 = 4096;

/// What a register or a memory access holds.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    I8,
    I16,
    I32,
    I64,
    F32,
    F64,
    /// 16 bytes, which hold several numbers. It is in a register for floats.
    V128,
}

impl Kind {
    pub fn size(self) -> u32 {
        match self {
            Kind::I8 => 1,
            Kind::I16 => 2,
            Kind::I32 | Kind::F32 => 4,
            Kind::I64 | Kind::F64 => 8,
            Kind::V128 => 16,
        }
    }

    /// Whether it is in a register for floats.
    pub fn is_float(self) -> bool {
        matches!(self, Kind::F32 | Kind::F64 | Kind::V128)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Slot {
    pub size: u32,
    pub align: u32,
}

/// A place in memory.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Addr {
    Slot(SlotId, i32),
    /// The address in a value, and an offset.
    Val(Val, i32),
}

impl Addr {
    /// `n` bytes further.
    pub fn plus(self, n: u32) -> Addr {
        match self {
            Addr::Slot(s, o) => Addr::Slot(s, o + n as i32),
            Addr::Val(v, o) => Addr::Val(v, o + n as i32),
        }
    }
}

/// Something with one address in the whole program.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Symbol {
    Data(DataId),
    Static(StaticId),
    Func(FuncId),
    /// The table of all calls, which a panic reads: how many there are, and
    /// for each one, by rising address, the address after it, the one of its
    /// cleanup block, and the one of its line in a backtrace. Each number
    /// has 32 bits, and 0 stands for nothing.
    Calls,
    /// The code that goes on with another stack.
    Switch,
    /// The code that starts a thread.
    Thread,
    /// The code that calls a C function on another stack.
    CallC,
    /// The code that calls a function of the system on the current stack.
    CallHere,
    /// The code that a thread of the C library starts with.
    CThread,
    /// The code that the system calls for a signal.
    Signal,
    /// The code that turns interrupts off and stops the processor.
    Halt,
    /// The code that the processor enters for an interrupt. It calls this
    /// function. `true` when the processor also gives an error code.
    Interrupt(FuncId, bool),
    /// Where the address of a function of a C library is. An executable has
    /// them one after the other.
    Import(u32),
    /// How many imports there are, and the address of the name of each. An
    /// object file has none here: another linker finds their addresses.
    Names,
}

/// Constant bytes. `refs` are the places in them that hold an address.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct Data {
    pub bytes: Vec<u8>,
    pub refs: Vec<(u32, Symbol)>,
}

impl From<Vec<u8>> for Data {
    fn from(bytes: Vec<u8>) -> Data {
        Data {
            bytes,
            refs: Vec::new(),
        }
    }
}

/// Operators whose operands and result have one kind.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Bin {
    /// These three also work on floats.
    Add,
    Sub,
    Mul,
    /// The upper half of the product of two numbers of 64 bits without a sign.
    MulHigh,
    /// A division of floats.
    DivF,
    And,
    Or,
    Xor,
    /// The amount is smaller than the number of bits.
    Shl,
    ShrS,
    ShrU,
    /// By any amount, for 32 and 64 bits.
    Rotl,
    Rotr,
    /// The divisor isn't 0, and the result fits.
    DivS,
    DivU,
    RemS,
    RemU,
}

/// `add`, `sub` and `mul` with a check that the result fits.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Checked {
    Add,
    Sub,
    Mul,
}

/// Comparisons. For floats, `signed` has no meaning, and all but `Ne` are
/// false when an operand is NaN.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Conv {
    /// To a larger kind of whole number.
    ExtendS,
    ExtendU,
    /// To a smaller kind of whole number.
    Truncate,
    /// From an `i64` with a sign to a float.
    IntToFloat,
    /// From a float to an `i64`, towards zero. The result fits.
    FloatToInt,
    /// Between `f32` and `f64`.
    Float,
    /// The square root of a float of the same kind.
    Root,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Callee {
    Func(FuncId),
    Addr(Val),
}

/// Is added to the length of a line in a backtrace that another one follows.
pub const MORE: u64 = 1 << 62;

#[derive(Clone, PartialEq, Debug)]
pub struct Call {
    pub result: Option<Val>,
    pub callee: Callee,
    pub args: Vec<Val>,
    /// Where a panic of the function goes on.
    pub unwind: Option<BlockId>,
    /// The function can go on after the call when the block of a scope is
    /// stopped.
    pub guarded: bool,
    /// It is the call of `isolate`, which stops a panic.
    pub catches: bool,
    /// The line of the call in a backtrace: its length in 64 bits, and its
    /// text. The highest bit hides it, and [`MORE`] says that another line
    /// follows, from the next multiple of 8 bytes on.
    pub line: Option<DataId>,
}

/// What only an instruction of the processor can do. Those with `privileged`
/// are refused in a process.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Special {
    /// Reads as many bytes as the result has from a port.
    PortRead,
    /// Writes the second value to a port.
    PortWrite,
    /// The control register with this number.
    ReadControl(u8),
    WriteControl(u8),
    ReadMsr,
    WriteMsr,
    /// Writes four numbers of 32 bits to the address in the last value.
    Cpuid,
    /// Encrypts eight blocks with AES: their address, that of the keys, and the
    /// number of rounds.
    AesBlocks,
    /// The code of AES-GCM for more blocks: the address of its state, that of
    /// the blocks, and their number.
    GcmBlocks,
    /// CRC-32C of eight more bytes.
    Crc,
    /// The table of segments: its address, and its last byte in the highest
    /// 16 bits.
    LoadGdt,
    /// The same for the table of interrupts.
    LoadIdt,
    /// The segment for code, and the one for data.
    LoadSegments,
    LoadTask,
    ForgetPage,
    /// Whether interrupts were on.
    InterruptsOff,
    InterruptsOn,
    /// Turns interrupts on and waits for one, with nothing between the two.
    Wait,
}

impl Special {
    /// How many values it reads.
    pub fn args(self) -> usize {
        match self {
            Special::ReadControl(_)
            | Special::InterruptsOff
            | Special::InterruptsOn
            | Special::Wait => 0,
            Special::PortRead
            | Special::WriteControl(_)
            | Special::ReadMsr
            | Special::LoadTask
            | Special::ForgetPage => 1,
            Special::PortWrite
            | Special::WriteMsr
            | Special::LoadGdt
            | Special::LoadIdt
            | Special::LoadSegments
            | Special::Crc => 2,
            Special::Cpuid | Special::AesBlocks | Special::GcmBlocks => 3,
        }
    }

    /// Whether only a program without a system can use it.
    pub fn privileged(self) -> bool {
        !matches!(
            self,
            Special::Cpuid | Special::AesBlocks | Special::GcmBlocks | Special::Crc
        )
    }

    pub fn has_result(self) -> bool {
        matches!(
            self,
            Special::PortRead
                | Special::ReadControl(_)
                | Special::ReadMsr
                | Special::InterruptsOff
                | Special::Crc
        )
    }
}

/// An operation with vectors. The library knows which ones it can use.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Vector {
    /// The prefix, if there is one, and the bytes of the instruction, the last
    /// one in the lowest bits.
    pub code: u32,
    /// The byte behind it that says more.
    pub part: Option<u8>,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Inst {
    /// The bits of a whole number or a float.
    Const(Val, u64),
    AddrOf(Val, Addr),
    /// The address of a symbol.
    Symbol(Val, Symbol),
    Bin(Bin, Val, Val, Val),
    /// Goes to the block if the result doesn't fit.
    Checked {
        op: Checked,
        signed: bool,
        to: Val,
        a: Val,
        b: Val,
        fail: BlockId,
    },
    Cmp {
        op: Cmp,
        signed: bool,
        to: Val,
        a: Val,
        b: Val,
    },
    Conv(Conv, Val, Val),
    Load(Val, Addr),
    /// The same for memory that another thread or a device can change or watch.
    /// The read happens, exactly once and here: no pass may remove it, or use
    /// what an earlier one gave.
    LoadNow(Val, Addr),
    Store(Addr, Val),
    /// Copies bytes between places that don't overlap: to, from, how many.
    Copy(Addr, Addr, u32),
    /// Copies as many bytes as the last value says, from the first one on:
    /// to, from, how many.
    Move(Val, Val, Val),
    /// Goes to the block if the value is 1.
    Exit(Val, BlockId),
    Call(Call),
    /// The address of the frame of the function.
    Frame(Val),
    /// The number of the call is a constant.
    Syscall(Val, u32, Vec<Val>),
    /// The address of a place in the memory of the thread that runs, which
    /// starts with the limit of the stack.
    Local(Val, u32),
    /// Puts the last value in memory, and gives the one that was there. Like
    /// the next three, it is one step for all threads.
    Swap(Val, Addr, Val),
    /// Adds the last value to the one in memory, and gives the old one.
    Fetch(Val, Addr, Val),
    /// Puts `new` in memory if `expected` is there. Gives the old value.
    Compare {
        to: Val,
        at: Addr,
        expected: Val,
        new: Val,
    },
    /// The same with 16 bytes: where they are, the expected ones, and the new
    /// ones. The old ones take the place of the expected ones. The first
    /// address is a multiple of 16.
    CompareWide(Addr, Addr, Addr),
    /// Every read and write before it is done before those after it, for all
    /// threads and devices.
    Fence,
    /// The result, if there is one, and what it reads.
    Special(Special, Option<Val>, Vec<Val>),
    /// The result, and one or two vectors. The result of one vector can also be
    /// a number.
    Vector(Vector, Val, Vec<Val>),
    /// A vector whose lower half is this number, and the upper one 0.
    ToVector(Val, Val),
}

#[derive(Clone, PartialEq, Debug)]
pub enum Term {
    Goto(BlockId, Vec<Val>),
    Branch(Val, BlockId, BlockId),
    Return(Option<Val>),
    /// Goes on in another active function: the address of its frame, and the
    /// one of its cleanup block.
    Land(Val, Val),
    Unreachable,
}

/// Where an instruction comes from.
#[derive(Clone, PartialEq, Debug)]
pub struct Origin {
    pub span: Span,
    /// The positions in [`Func::vars`] of the variables that have a value.
    pub vars: Rc<[u32]>,
}

/// A variable that a debugger shows.
#[derive(Clone, PartialEq, Debug)]
pub struct Var {
    pub name: Rc<str>,
    pub span: Span,
    pub ty: TypeId,
    pub param: bool,
    /// How to find its address, if there is a way.
    pub at: Option<Vec<Find>>,
}

/// A step to the address of a variable.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Find {
    /// The address of the slot.
    Slot(SlotId),
    /// This value.
    Val(Val),
    Add(i32),
    /// The address that is in memory at the address so far.
    Load,
    /// The item with this number, for items of this size.
    Item(Val, u32),
}

/// How a debugger shows the values of a type.
#[derive(Clone, PartialEq, Debug)]
pub struct Type {
    pub name: String,
    pub size: u32,
    pub shape: Shape,
}

impl Type {
    pub fn new(name: &str, size: u32, shape: Shape) -> Type {
        Type {
            name: name.into(),
            size,
            shape,
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Shape {
    Signed,
    Unsigned,
    Bool,
    Char,
    Float,
    /// An address, of a value of this type if it is known.
    Address(Option<TypeId>),
    /// The address of code.
    Code,
    Struct(Vec<Field>),
    /// The size of the number of the case, which comes first, and the
    /// name and the fields of each case.
    Enum(u32, Vec<(String, Vec<Field>)>),
    Array(TypeId, u64),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Field {
    pub name: String,
    pub at: u32,
    pub ty: TypeId,
}

/// Where a function is declared, if a debugger shows its source. It steps over
/// the functions of the runtime, which no program calls itself.
pub fn shown(f: &Func) -> Option<Span> {
    let inside = ["std/runtime.", "std/sys."];
    f.span
        .filter(|_| !inside.iter().any(|m| f.name.contains(m)))
}

#[derive(Clone, Debug, Default)]
pub struct Block {
    pub params: Vec<Val>,
    pub insts: Vec<Inst>,
    /// Where the instructions come from: from this number on, this place in
    /// the source. In the order of the numbers.
    pub places: Vec<(u32, Origin)>,
    /// `None` only while the block is being built.
    pub term: Option<Term>,
    /// Only a panic or the report of a contract gets here.
    pub rare: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Func {
    pub name: String,
    /// Where it is declared. `None` for one that the compiler made.
    pub span: Option<Span>,
    /// It starts by looking whether the stack is used up.
    pub checked: bool,
    /// The variables that a debugger shows.
    pub vars: Vec<Var>,
    pub params: Vec<Val>,
    pub result: Option<Kind>,
    pub slots: IndexVec<SlotId, Slot>,
    pub vals: IndexVec<Val, Kind>,
    pub blocks: IndexVec<BlockId, Block>,
}

#[derive(Clone, Debug, Default)]
pub struct Program {
    pub funcs: IndexVec<FuncId, Func>,
    pub data: IndexVec<DataId, Data>,
    pub statics: IndexVec<StaticId, Slot>,
    /// The types of the variables.
    pub types: IndexVec<TypeId, Type>,
    /// The functions of C libraries that it calls.
    pub imports: Vec<Rc<str>>,
    /// The libraries they are in, without that of the system itself.
    pub libs: Vec<String>,
    /// Runs first, and never returns. Its argument is a function that the C
    /// library calls at the end, or 0.
    pub entry: Option<FuncId>,
    /// What a function calls when the stack is used up.
    pub at_limit: Option<FuncId>,
    /// Ends a cleanup block: goes on in the next frame that has one.
    pub go_on: Option<FuncId>,
    /// Reports a broken contract. It counts frames to find who is to blame.
    pub broken_contract: Option<FuncId>,
    /// Makes a panic in a clause a broken contract. It counts frames too.
    pub clause_panicked: Option<FuncId>,
    /// It has tasks: loops look whether they have to give way.
    pub tasks: bool,
    /// It runs without an operating system.
    pub bare: Option<Bare>,
}

/// The memory that a program without an operating system brings itself.
#[derive(Clone, Copy, Debug)]
pub struct Bare {
    /// The first stack.
    pub stack: StaticId,
    /// What other programs have for each thread.
    pub locals: StaticId,
}

impl Block {
    /// Adds an instruction that comes from `span`, where `vars` have a value.
    pub fn push(&mut self, i: Inst, span: Span, vars: &Rc<[u32]>) {
        self.mark(span, vars);
        self.insts.push(i);
    }

    /// What is added from here on comes from `span`, where `vars` have a value.
    pub fn mark(&mut self, span: Span, vars: &Rc<[u32]>) {
        let last = self.places.last().map(|p| &p.1);
        if last.is_none_or(|p| p.span != span || p.vars != *vars) {
            let vars = vars.clone();
            self.places
                .push((self.insts.len() as u32, Origin { span, vars }));
        }
    }
}

impl Inst {
    pub fn call(result: Option<Val>, callee: Callee, args: Vec<Val>) -> Inst {
        Inst::Call(Call {
            result,
            callee,
            args,
            unwind: None,
            guarded: false,
            catches: false,
            line: None,
        })
    }

    /// The value it defines.
    pub fn result(&self) -> Option<Val> {
        match self {
            Inst::Const(v, _)
            | Inst::AddrOf(v, _)
            | Inst::Symbol(v, _)
            | Inst::Bin(_, v, ..)
            | Inst::Checked { to: v, .. }
            | Inst::Cmp { to: v, .. }
            | Inst::Conv(_, v, _)
            | Inst::Load(v, _)
            | Inst::LoadNow(v, _)
            | Inst::Frame(v)
            | Inst::Local(v, _)
            | Inst::Swap(v, ..)
            | Inst::Fetch(v, ..)
            | Inst::Compare { to: v, .. }
            | Inst::Vector(_, v, _)
            | Inst::ToVector(v, _)
            | Inst::Syscall(v, ..) => Some(*v),
            Inst::Call(c) => c.result,
            Inst::Special(_, v, _) => *v,
            Inst::Store(..)
            | Inst::Copy(..)
            | Inst::CompareWide(..)
            | Inst::Fence
            | Inst::Move(..)
            | Inst::Exit(..) => None,
        }
    }

    /// The same, to change it.
    pub fn result_mut(&mut self) -> Option<&mut Val> {
        match self {
            Inst::Const(v, _)
            | Inst::AddrOf(v, _)
            | Inst::Symbol(v, _)
            | Inst::Bin(_, v, ..)
            | Inst::Checked { to: v, .. }
            | Inst::Cmp { to: v, .. }
            | Inst::Conv(_, v, _)
            | Inst::Load(v, _)
            | Inst::LoadNow(v, _)
            | Inst::Frame(v)
            | Inst::Local(v, _)
            | Inst::Swap(v, ..)
            | Inst::Fetch(v, ..)
            | Inst::Compare { to: v, .. }
            | Inst::Vector(_, v, _)
            | Inst::ToVector(v, _)
            | Inst::Syscall(v, ..) => Some(v),
            Inst::Call(c) => c.result.as_mut(),
            Inst::Special(_, v, _) => v.as_mut(),
            Inst::Store(..)
            | Inst::Copy(..)
            | Inst::CompareWide(..)
            | Inst::Fence
            | Inst::Move(..)
            | Inst::Exit(..) => None,
        }
    }

    pub fn each_use(&self, f: &mut impl FnMut(Val)) {
        let mut addr = |a: &Addr| {
            if let Addr::Val(v, _) = a {
                f(*v);
            }
        };
        match self {
            Inst::Const(..) | Inst::Symbol(..) | Inst::Frame(_) | Inst::Local(..) | Inst::Fence => {
            }
            Inst::AddrOf(_, a) | Inst::Load(_, a) | Inst::LoadNow(_, a) => addr(a),
            Inst::Store(a, v) | Inst::Swap(_, a, v) | Inst::Fetch(_, a, v) => {
                addr(a);
                f(*v);
            }
            Inst::Compare {
                at, expected, new, ..
            } => {
                addr(at);
                f(*expected);
                f(*new);
            }
            Inst::CompareWide(a, b, c) => {
                addr(a);
                addr(b);
                addr(c);
            }
            Inst::Copy(a, b, _) => {
                addr(a);
                addr(b);
            }
            Inst::Move(a, b, c) => {
                f(*a);
                f(*b);
                f(*c);
            }
            Inst::Bin(_, _, a, b) | Inst::Checked { a, b, .. } | Inst::Cmp { a, b, .. } => {
                f(*a);
                f(*b);
            }
            Inst::Conv(_, _, a) | Inst::Exit(a, _) => f(*a),
            Inst::Call(c) => {
                if let Callee::Addr(v) = &c.callee {
                    f(*v);
                }
                c.args.iter().for_each(|a| f(*a));
            }
            Inst::ToVector(_, x) => f(*x),
            Inst::Syscall(_, _, args) | Inst::Special(_, _, args) | Inst::Vector(_, _, args) => {
                args.iter().for_each(|a| f(*a));
            }
        }
    }

    /// Calls `f` with every value that it reads, to change it.
    pub fn each_use_mut(&mut self, f: &mut impl FnMut(&mut Val)) {
        self.each_addr_mut(&mut |a| {
            if let Addr::Val(v, _) = a {
                f(v);
            }
        });
        match self {
            Inst::Const(..)
            | Inst::Symbol(..)
            | Inst::Frame(_)
            | Inst::Local(..)
            | Inst::Fence
            | Inst::AddrOf(..)
            | Inst::Load(..)
            | Inst::LoadNow(..)
            | Inst::Copy(..)
            | Inst::CompareWide(..) => {}
            Inst::Store(_, v) | Inst::Swap(_, _, v) | Inst::Fetch(_, _, v) => f(v),
            Inst::Compare { expected, new, .. } => {
                f(expected);
                f(new);
            }
            Inst::Move(a, b, c) => {
                f(a);
                f(b);
                f(c);
            }
            Inst::Bin(_, _, a, b) | Inst::Checked { a, b, .. } | Inst::Cmp { a, b, .. } => {
                f(a);
                f(b);
            }
            Inst::Conv(_, _, a) | Inst::Exit(a, _) => f(a),
            Inst::Call(c) => {
                if let Callee::Addr(v) = &mut c.callee {
                    f(v);
                }
                c.args.iter_mut().for_each(f);
            }
            Inst::ToVector(_, x) => f(x),
            Inst::Syscall(_, _, args) | Inst::Special(_, _, args) | Inst::Vector(_, _, args) => {
                args.iter_mut().for_each(f);
            }
        }
    }

    /// Calls `f` with every place in memory that it names.
    pub fn each_addr(&self, f: &mut impl FnMut(&Addr)) {
        match self {
            Inst::AddrOf(_, a)
            | Inst::Load(_, a)
            | Inst::LoadNow(_, a)
            | Inst::Store(a, _)
            | Inst::Swap(_, a, _)
            | Inst::Fetch(_, a, _)
            | Inst::Compare { at: a, .. } => f(a),
            Inst::Copy(a, b, _) => {
                f(a);
                f(b);
            }
            Inst::CompareWide(a, b, c) => {
                f(a);
                f(b);
                f(c);
            }
            Inst::Const(..)
            | Inst::Symbol(..)
            | Inst::Bin(..)
            | Inst::Checked { .. }
            | Inst::Cmp { .. }
            | Inst::Conv(..)
            | Inst::Move(..)
            | Inst::Exit(..)
            | Inst::Call(_)
            | Inst::Frame(_)
            | Inst::Syscall(..)
            | Inst::Fence
            | Inst::Special(..)
            | Inst::Vector(..)
            | Inst::ToVector(..)
            | Inst::Local(..) => {}
        }
    }

    /// Calls `f` with every place in memory that it names, to change it.
    pub fn each_addr_mut(&mut self, f: &mut impl FnMut(&mut Addr)) {
        match self {
            Inst::AddrOf(_, a)
            | Inst::Load(_, a)
            | Inst::LoadNow(_, a)
            | Inst::Store(a, _)
            | Inst::Swap(_, a, _)
            | Inst::Fetch(_, a, _)
            | Inst::Compare { at: a, .. } => f(a),
            Inst::Copy(a, b, _) => {
                f(a);
                f(b);
            }
            Inst::CompareWide(a, b, c) => {
                f(a);
                f(b);
                f(c);
            }
            Inst::Const(..)
            | Inst::Symbol(..)
            | Inst::Bin(..)
            | Inst::Checked { .. }
            | Inst::Cmp { .. }
            | Inst::Conv(..)
            | Inst::Move(..)
            | Inst::Exit(..)
            | Inst::Call(_)
            | Inst::Frame(_)
            | Inst::Syscall(..)
            | Inst::Fence
            | Inst::Special(..)
            | Inst::Vector(..)
            | Inst::ToVector(..)
            | Inst::Local(..) => {}
        }
    }

    /// The block it can go to.
    pub fn exit(&self) -> Option<BlockId> {
        match self {
            Inst::Checked { fail, .. } => Some(*fail),
            Inst::Exit(_, b) => Some(*b),
            Inst::Call(c) => c.unwind,
            _ => None,
        }
    }

    /// The same, to change it.
    pub fn exit_mut(&mut self) -> Option<&mut BlockId> {
        match self {
            Inst::Checked { fail, .. } => Some(fail),
            Inst::Exit(_, b) => Some(b),
            Inst::Call(c) => c.unwind.as_mut(),
            _ => None,
        }
    }
}

impl Term {
    /// Calls `f` with every value that it reads, to change it.
    pub fn each_use_mut(&mut self, f: &mut impl FnMut(&mut Val)) {
        match self {
            Term::Goto(_, args) => args.iter_mut().for_each(f),
            Term::Branch(v, ..) | Term::Return(Some(v)) => f(v),
            Term::Land(a, b) => {
                f(a);
                f(b);
            }
            Term::Return(None) | Term::Unreachable => {}
        }
    }

    pub fn each_use(&self, f: &mut impl FnMut(Val)) {
        match self {
            Term::Goto(_, args) => args.iter().for_each(|a| f(*a)),
            Term::Branch(v, ..) | Term::Return(Some(v)) => f(*v),
            Term::Land(a, b) => {
                f(*a);
                f(*b);
            }
            Term::Return(None) | Term::Unreachable => {}
        }
    }

    /// Calls `f` with every block that it goes to, to change it.
    pub fn each_target_mut(&mut self, f: &mut impl FnMut(&mut BlockId)) {
        match self {
            Term::Goto(b, _) => f(b),
            Term::Branch(_, a, b) => {
                f(a);
                f(b);
            }
            Term::Return(_) | Term::Land(..) | Term::Unreachable => {}
        }
    }

    pub fn each_target(&self, f: &mut impl FnMut(BlockId)) {
        match self {
            Term::Goto(b, _) => f(*b),
            Term::Branch(_, a, b) => {
                f(*a);
                f(*b);
            }
            Term::Return(_) | Term::Land(..) | Term::Unreachable => {}
        }
    }
}
