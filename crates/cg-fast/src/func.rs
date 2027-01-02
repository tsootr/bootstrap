//! One function, from start to end.
//!
//! Each value has a *home*, eight bytes of the frame, once it needs one. A
//! value used in several blocks is written to its home when it is defined,
//! so no block has to know which registers another one used. Any other value
//! goes there only when its register is needed for something else, or before
//! a call, because no register survives one.
//!
//! In a release build, some values have a register of their own instead
//! ([`regs`](crate::regs)).

use crate::asm::*;
use crate::divide::{self, Way};
use crate::regs::{self, Plan, Spot};
use base::hash::FastSet;
use base::idx::{Idx, IndexVec};
use lir::{
    Addr, Bin, BlockId, Callee, Checked, Cmp, Conv, DataId, Func, FuncId, Inst, Kind, Origin,
    SlotId, Special, StaticId, Symbol, Term, Val,
};

/// The registers that hold values. `rax`, `rbx`, `rcx`, `rdx`, `xmm0` and
/// `xmm1` are for the work within one instruction. A debug build uses only the
/// first [`FEW`] of each.
const INTS: [Reg; 10] = [RSI, RDI, R8, R9, R10, R11, R12, R13, R14, R15];
const FLOATS: [Xmm; 14] = {
    let mut all = [Xmm(2); 14];
    let mut n = 0;
    while n < all.len() {
        all[n] = Xmm(n as u8 + 2);
        n += 1;
    }
    all
};
const FEW: usize = 6;
const ARGS: [Reg; 6] = [RDI, RSI, RDX, RCX, R8, R9];
const SYSCALL_ARGS: [Reg; 6] = [RDI, RSI, RDX, R10, R8, R9];
const FLOAT_ARGS: usize = 8;
/// Above this many bytes, a copy is one instruction that repeats.
const SMALL_COPY: u32 = 128;

/// A step to the address of a variable.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Find {
    /// This offset from `rbp`.
    Frame(i32),
    Add(i32),
    /// The address that is in memory at the address so far.
    Load,
    /// The item whose number is at this offset from `rbp`, for items of this
    /// size.
    Item(i32, u32),
}

#[derive(Debug, Default)]
pub struct Done {
    pub code: Vec<u8>,
    /// Where the distance to the code for a stack that is used up belongs.
    pub limits: Vec<usize>,
    /// Where the distance to a function belongs.
    pub calls: Vec<(usize, FuncId)>,
    pub symbols: Vec<(usize, Symbol)>,
    pub sites: Vec<Site>,
    /// Where the code comes from: from this offset on, this place in the
    /// source. `None` for code that belongs to no place.
    pub places: Vec<(usize, Option<Origin>)>,
    /// How to find the address of each variable of the function.
    pub vars: Vec<Option<Vec<Find>>>,
    /// Where the parameters are in their places, and the body begins.
    pub body: usize,
    /// Where it gives up its frame and returns.
    pub leaves: Vec<usize>,
}

/// A call that has a cleanup block or a line in a backtrace, by offsets.
#[derive(Clone, Copy, Debug)]
pub struct Site {
    pub after: usize,
    pub unwind: Option<usize>,
    pub guarded: bool,
    pub catches: bool,
    pub line: Option<DataId>,
}

#[derive(Clone, Copy, Default)]
struct State {
    /// The position of its register in [`INTS`] or [`FLOATS`].
    reg: Option<u8>,
    /// The same for a register that it has in the whole function. Then `reg`
    /// is `None`.
    fixed: Option<u8>,
    /// The offset of its home from `rbp`.
    home: Option<i32>,
    /// Its home holds the value.
    saved: bool,
    /// The uses that are still to come in the text.
    left: u32,
    /// It is used in other blocks than the one that defines it.
    far: bool,
    /// It is this constant, in a release build. Then it has no home.
    known: Option<u64>,
}

struct Gen<'f> {
    f: &'f Func,
    asm: Asm,
    out: Done,
    vals: Vec<State>,
    slots: IndexVec<SlotId, i32>,
    ints: [Option<Val>; INTS.len()],
    floats: [Option<Val>; FLOATS.len()],
    /// The registers that the current instruction reads.
    held: Vec<Val>,
    /// Which register to give up next.
    turn: usize,
    /// The size of the frame so far.
    size: i32,
    blocks: Vec<Option<usize>>,
    jumps: Vec<(usize, BlockId)>,
    /// The calls with a cleanup block or a line: where they end.
    /// Those of `out`, and the cleanup block of each.
    sites: Vec<(Site, Option<BlockId>)>,
    /// The values that are in their homes from the start: parameters of the
    /// function and of blocks.
    always: FastSet<Val>,
    /// The cleanup blocks that a panic goes to.
    lands: Vec<bool>,
    /// Where a cleanup block needs the size of the frame.
    sizes: Vec<usize>,
    /// The blocks that a loop starts with, when it has to look whether the
    /// task gives way.
    loops: Vec<bool>,
    /// The program has several threads.
    threads: bool,
    /// What takes the place of the memory of a thread.
    thread_memory: Option<StaticId>,
    /// Checks of the limit: where the distance to the rare path belongs, and
    /// where that one comes back to. And the values that are in registers of
    /// their own there.
    checks: Vec<(usize, usize, Vec<Val>)>,
    /// The registers for the whole function, in a release build.
    plan: Option<Plan>,
    /// How many whole numbers and floats can be in registers.
    pool: [usize; 2],
    /// A bit for each register that belongs to a value in this block.
    taken: [u16; 2],
    /// In a release build, the `Bool` that the next instruction or the end of
    /// the block tests.
    tested: Option<Val>,
    /// The flags of the processor say whether this `Bool` is true: when the
    /// condition holds.
    flags: Option<(Val, Cond)>,
}

/// Compiles a function. With `tasks`, its loops look at the limit too.
/// `locals` is the memory that takes the place of that of a thread, in a
/// program without an operating system. With `release`, values can have
/// registers in the whole function.
pub fn compile(f: &Func, tasks: bool, locals: Option<StaticId>, release: bool) -> Done {
    let mut g = Gen {
        f,
        asm: Asm::default(),
        out: Done::default(),
        vals: vec![State::default(); f.vals.len()],
        slots: IndexVec::default(),
        ints: [None; INTS.len()],
        floats: [None; FLOATS.len()],
        held: Vec::new(),
        turn: 0,
        size: 0,
        blocks: vec![None; f.blocks.len()],
        jumps: Vec::new(),
        sites: Vec::new(),
        always: f
            .params
            .iter()
            .chain(f.blocks.iter().flat_map(|b| &b.params))
            .copied()
            .collect(),
        lands: vec![false; f.blocks.len()],
        sizes: Vec::new(),
        loops: vec![false; f.blocks.len()],
        threads: tasks,
        thread_memory: locals,
        checks: Vec::new(),
        plan: None,
        pool: match release {
            true => [INTS.len(), FLOATS.len()],
            false => [FEW; 2],
        },
        taken: [0; 2],
        tested: None,
        flags: None,
    };
    for i in f.blocks.iter().flat_map(|b| &b.insts) {
        if let Inst::Call(c) = i
            && let Some(b) = c.unwind
        {
            g.lands[b.index()] = true;
        }
    }
    g.count_uses();
    let (order, usual) = g.order();
    if release {
        let plan = regs::plan(f, &order, usual, &g.lands);
        for (s, r) in g.vals.iter_mut().zip(&plan.fixed) {
            s.fixed = *r;
        }
        g.plan = Some(plan);
        for i in f.blocks.iter().flat_map(|b| &b.insts) {
            if let Inst::Const(v, n) = i
                && !f.vals[*v].is_float()
            {
                g.vals[v.index()].known = Some(*n);
            }
        }
    }
    // Most instructions take fewer bytes.
    let insts: usize = f.blocks.iter().map(|b| b.insts.len()).sum();
    g.asm.code.reserve(insts * 10 + 64);
    for s in f.slots.iter() {
        let align = s.align.max(1) as i32;
        g.size = (g.size + s.size as i32 + align - 1) / align * align;
        g.slots.push(-g.size);
    }
    let whole = f.span.map(|span| Origin {
        span,
        vars: Default::default(),
    });
    g.mark(whole.as_ref());
    g.asm.push(RBP);
    g.asm.mov(RBP, RSP);
    g.check();
    g.asm.add_imm(RSP, 0);
    let frame = g.asm.code.len() - 4;
    g.params();
    debug_assert!(g.is_in_order(&order), "{} uses a value too early", f.name);
    if f.checked && tasks {
        g.find_loops(&order);
    }
    for (n, b) in order.iter().enumerate() {
        if n == 1 {
            g.out.body = g.asm.code.len();
        }
        g.block(*b, order.get(n + 1).copied());
    }
    for (at, to) in std::mem::take(&mut g.jumps) {
        let to = g.blocks[to.index()].unwrap_or_else(|| unreachable!("a jump to a missing block"));
        let distance = to as i64 - (at as i64 + 4);
        g.asm.code[at..at + 4].copy_from_slice(&(distance as i32).to_le_bytes());
    }
    if !g.checks.is_empty() {
        g.mark(whole.as_ref());
    }
    for (jump, back, inside) in std::mem::take(&mut g.checks) {
        let at = g.asm.code.len();
        let distance = |from: usize, to: usize| (to as i64 - (from as i64 + 4)) as i32;
        g.asm.code[jump..jump + 4].copy_from_slice(&distance(jump, at).to_le_bytes());
        // Another task can run now, so no register is safe.
        for v in inside
            .iter()
            .filter(|v| !g.is_stored(**v))
            .copied()
            .collect::<Vec<_>>()
        {
            g.store_fixed(v);
        }
        let call = g.asm.call();
        g.out.limits.push(call);
        g.load_fixed(&inside);
        let end = g.asm.jump();
        g.asm.code[end..end + 4].copy_from_slice(&distance(end, back).to_le_bytes());
    }
    // The frame is a multiple of 16, as `rsp` is after `push rbp`.
    let size = (g.size + 15) / 16 * 16;
    for at in std::mem::take(&mut g.sizes).into_iter().chain([frame]) {
        g.asm.code[at..at + 4].copy_from_slice(&(-size).to_le_bytes());
    }
    for (site, to) in std::mem::take(&mut g.sites) {
        let unwind = to.and_then(|b| g.blocks[b.index()]);
        g.out.sites.push(Site { unwind, ..site });
    }
    g.out.vars = f.vars.iter().map(|v| g.find(v.at.as_ref()?)).collect();
    g.out.leaves = g.asm.leaves;
    g.out.code = g.asm.code;
    g.out
}

/// The code for a stack that is used up. It keeps the registers that can
/// have arguments, and calls a function whose distance belongs at the place
/// it gives. Only `rsp` is needed at the end of a block, where it is called
/// too.
pub fn limit_reached() -> (Vec<u8>, usize, Vec<usize>) {
    let mut asm = Asm::default();
    asm.push(RBP);
    asm.mov(RBP, RSP);
    // Six whole numbers and eight floats: a multiple of 16.
    asm.add_imm(RSP, -112);
    for (n, r) in ARGS.iter().enumerate() {
        asm.store(8, Mem(RBP, -8 * (n as i32 + 1)), *r);
    }
    for n in 0..FLOAT_ARGS {
        asm.store_float(8, Mem(RBP, -48 - 8 * (n as i32 + 1)), Xmm(n as u8));
    }
    let call = asm.call();
    for (n, r) in ARGS.iter().enumerate() {
        asm.load(8, *r, Mem(RBP, -8 * (n as i32 + 1)));
    }
    for n in 0..FLOAT_ARGS {
        asm.load_float(8, Xmm(n as u8), Mem(RBP, -48 - 8 * (n as i32 + 1)));
    }
    asm.leave();
    (asm.code, call, asm.leaves)
}

/// The code that goes on with another stack: it writes the address of its
/// frame to its first argument, and returns from the frame at the second.
pub fn switch() -> (Vec<u8>, Vec<usize>) {
    let mut asm = Asm::default();
    asm.push(RBP);
    asm.mov(RBP, RSP);
    asm.store(8, Mem(ARGS[0], 0), RBP);
    asm.mov(RBP, ARGS[1]);
    asm.leave();
    (asm.code, asm.leaves)
}

/// The code that starts a thread with the flags in its first argument. The
/// new thread returns from the frame at the second. The third one is the
/// address of its own memory, or 0 for that of the thread that starts it.
pub fn thread() -> (Vec<u8>, Vec<usize>) {
    let mut asm = Asm::default();
    asm.push(RBP);
    asm.mov(RBP, RSP);
    // The system keeps this register, also for the new thread.
    asm.mov(R8, ARGS[2]);
    asm.imm(RAX, 56);
    for r in [RDX, R10] {
        asm.imm(r, 0);
    }
    asm.syscall();
    asm.alu(Alu::Test, 8, RAX, RAX);
    let old = asm.jump_if(Cond::NotEqual);
    asm.mov(RBP, RSP);
    asm.alu(Alu::Test, 8, R8, R8);
    let shared = asm.jump_if(Cond::Equal);
    set_locals(&mut asm, R8);
    here(&mut asm, shared);
    here(&mut asm, old);
    asm.leave();
    (asm.code, asm.leaves)
}

/// The code that calls a C function. Its arguments are the address of the block
/// with the arguments (`lir/src/interop.rs`), the function, the size of what
/// goes on the stack, and the end of the stack to use.
pub fn call_c() -> (Vec<u8>, Vec<usize>) {
    let mut asm = Asm::default();
    asm.push(RBP);
    asm.mov(RBP, RSP);
    // C keeps this register, and `rbp`.
    asm.mov(RBX, ARGS[0]);
    asm.mov(R11, ARGS[1]);
    asm.mov(RSP, ARGS[3]);
    asm.alu(Alu::Sub, 8, RSP, ARGS[2]);
    asm.mov(RCX, ARGS[2]);
    asm.lea(RSI, Mem(RBX, 112));
    asm.mov(RDI, RSP);
    asm.copy_bytes();
    for (n, r) in ARGS.into_iter().enumerate() {
        asm.load(8, r, Mem(RBX, n as i32 * 8));
    }
    for n in 0..FLOAT_ARGS as u8 {
        asm.load_float(8, Xmm(n), Mem(RBX, 48 + n as i32 * 8));
    }
    asm.call_reg(R11);
    asm.store(8, Mem(RBX, 0), RAX);
    asm.store_float(8, Mem(RBX, 48), Xmm(0));
    asm.leave();
    (asm.code, asm.leaves)
}

/// The code that calls the function at its first argument with the other two,
/// by the rules of C but on the stack of the caller.
pub fn call_here() -> (Vec<u8>, Vec<usize>) {
    let mut asm = Asm::default();
    asm.push(RBP);
    asm.mov(RBP, RSP);
    asm.and_imm(RSP, -16);
    asm.mov(R11, ARGS[0]);
    asm.mov(ARGS[0], ARGS[1]);
    asm.mov(ARGS[1], ARGS[2]);
    asm.call_reg(R11);
    asm.leave();
    (asm.code, asm.leaves)
}

/// The code that a thread of the C library starts with. It returns from the
/// frame at its argument, which is followed by the address of the thread's own
/// memory.
pub fn c_thread() -> (Vec<u8>, Vec<usize>) {
    let mut asm = Asm::default();
    asm.push(RBP);
    asm.mov(RBP, ARGS[0]);
    asm.load(8, R8, Mem(ARGS[0], 16));
    set_locals(&mut asm, R8);
    asm.leave();
    (asm.code, asm.leaves)
}

/// The code that the system calls for a signal. It writes the number of the
/// signal, with 64 bits, to the file whose number is where another handler has
/// the address to return to. It needs nothing of the thread, because a signal
/// can come at any time and to any thread.
pub fn signal() -> (Vec<u8>, Vec<usize>) {
    let mut asm = Asm::default();
    asm.push(RDI);
    asm.load(8, RDI, Mem(RSP, 8));
    asm.mov(RSI, RSP);
    asm.imm(RDX, 8);
    asm.imm(RAX, 1);
    asm.syscall();
    // The thread goes on with all its registers as they were.
    asm.add_imm(RSP, 16);
    asm.imm(RAX, 15);
    asm.syscall();
    (asm.code, asm.leaves)
}

/// The code that turns interrupts off and stops the processor for ever.
pub fn halt() -> (Vec<u8>, Vec<usize>) {
    // cli; hlt; and back to `hlt`.
    (vec![0xfa, 0xf4, 0xeb, 0xfd], Vec::new())
}

/// The code that the processor enters for an interrupt.
pub struct Entry {
    pub code: Vec<u8>,
    /// Where the distance to the function belongs. The call ends behind it.
    pub call: usize,
    /// Where the distances to the limit of the stack belong.
    pub limits: [usize; 2],
}

/// The registers that compiled code uses, besides `rsp` and `rbp`. `rax`
/// comes back last. A debug build doesn't use the last four.
const USED: [Reg; 14] = [
    RAX, RCX, RDX, RBX, RSI, RDI, R8, R9, R10, R11, R12, R13, R14, R15,
];

/// The code that saves the registers for an interrupt, calls a function, and
/// goes back. Its frame starts like every other one, but the error code is
/// where another one has the address to return to, or 0 when there is none.
/// The processor has put `sys.Interrupted` above it.
pub fn interrupt(has_code: bool, release: bool) -> Entry {
    let mut asm = Asm::default();
    let (used, floats) = match release {
        true => (&USED[..], 16),
        false => (&USED[..10], 8),
    };
    if !has_code {
        asm.push_zero();
    }
    asm.push(RBP);
    asm.mov(RBP, RSP);
    // The processor starts with a multiple of 16 and pushes five numbers. With
    // the code, `rbp` and this, a call finds a multiple of 16 again.
    let ints = 8 * used.len() as i32;
    let all = ints + 16 * floats;
    asm.add_imm(RSP, -(all + 24));
    let int = |n: usize| Mem(RBP, -8 * (n as i32 + 1));
    let float = |n: i32| Mem(RBP, -ints - 16 * (n + 1));
    let below = |n: i32| Mem(RBP, -(all + n));
    let (limit, rules, usual) = (below(8), below(12), below(16));
    for (n, r) in used.iter().enumerate() {
        asm.store(8, int(n), *r);
    }
    for n in 0..floats {
        asm.whole_float(true, Xmm(n as u8), float(n));
    }
    asm.copy_upwards();
    asm.float_rules(true, rules);
    asm.imm(RAX, 0x1f80);
    asm.store(4, usual, RAX);
    asm.float_rules(false, usual);
    // This may be another stack, so there is no limit until the end.
    let first = asm.lea_far(RAX);
    asm.load(8, RCX, Mem(RAX, 0));
    asm.store(8, limit, RCX);
    asm.imm(RCX, 0);
    asm.store(8, Mem(RAX, 0), RCX);
    asm.lea(ARGS[0], Mem(RBP, 16));
    asm.load(8, ARGS[1], Mem(RBP, 8));
    let call = asm.call();
    let second = asm.lea_far(RAX);
    asm.load(8, RCX, limit);
    asm.store(8, Mem(RAX, 0), RCX);
    asm.float_rules(false, rules);
    for n in 0..floats {
        asm.whole_float(false, Xmm(n as u8), float(n));
    }
    for (n, r) in used.iter().enumerate().rev() {
        asm.load(8, *r, int(n));
    }
    asm.end_interrupt();
    Entry {
        code: asm.code,
        call,
        limits: [first, second],
    }
}

/// Makes the memory at the address in `r` that of the thread. The system can't
/// refuse an address of the program.
fn set_locals(asm: &mut Asm, r: Reg) {
    asm.mov(RSI, r);
    asm.imm(RDI, SET_GS);
    asm.imm(RAX, 158);
    asm.syscall();
}

/// The number of `gs` for the system call `arch_prctl`.
const SET_GS: u64 = 0x1001;

/// Lets the jump whose distance is at `from` come here.
fn here(asm: &mut Asm, from: usize) {
    let distance = (asm.code.len() - from - 4) as i32;
    asm.code[from..from + 4].copy_from_slice(&distance.to_le_bytes());
}

/// The room below the limit of the stack that a function uses unasked.
const SMALL_FRAME: i32 = 4096;

impl Gen<'_> {
    /// Marks the blocks that a later one goes back to.
    fn find_loops(&mut self, order: &[BlockId]) {
        let mut seen = vec![false; self.f.blocks.len()];
        for b in order {
            seen[b.index()] = true;
            if let Some(t) = &self.f.blocks[*b].term {
                t.each_target(&mut |to| self.loops[to.index()] |= seen[to.index()]);
            }
        }
    }

    /// The stack check.
    fn check(&mut self) {
        // More than the frame can need.
        let most = self.size + 8 * self.f.vals.len() as i32;
        let small = most <= SMALL_FRAME;
        let insts = || self.f.blocks.iter().flat_map(|b| &b.insts);
        let calls = insts().any(|i| matches!(i, Inst::Call(_)));
        if !self.f.checked || small && !calls {
            return;
        }
        let start = self.asm.code.len();
        let r = if small { RSP } else { RAX };
        if !small {
            self.asm.mov(RAX, RSP);
            self.asm.add_imm(RAX, 0);
            self.sizes.push(self.asm.code.len() - 4);
        }
        self.compare_limit(r, start, Vec::new());
    }

    /// Goes to the rare path when `r` is below the limit, and then back to
    /// `start`. The values in `inside` keep their registers.
    fn compare_limit(&mut self, r: Reg, start: usize, inside: Vec<Val>) {
        match self.thread_memory {
            Some(s) => {
                let at = self.asm.compare_far(r);
                self.out.symbols.push((at, Symbol::Static(s)));
            }
            None => self.asm.compare_local(r),
        }
        let jump = self.asm.jump_if(Cond::Below);
        self.checks.push((jump, start, inside));
    }

    /// Counts the uses of each value, and finds those used far away.
    fn count_uses(&mut self) {
        let mut home: Vec<Option<BlockId>> = vec![None; self.f.vals.len()];
        for (id, b) in self.f.blocks.iter_enumerated() {
            for i in &b.insts {
                if let Some(r) = i.result() {
                    home[r.index()] = Some(id);
                }
            }
        }
        let vals = &mut self.vals;
        for (id, b) in self.f.blocks.iter_enumerated() {
            let mut see = |v: Val| {
                let s = &mut vals[v.index()];
                s.left += 1;
                s.far |= home[v.index()] != Some(id);
            };
            b.insts.iter().for_each(|i| i.each_use(&mut see));
            if let Some(t) = &b.term {
                t.each_use(&mut see);
            }
        }
    }

    /// The blocks that are reached, each after those that every way to it
    /// goes through: the text defines a value before it uses it. Those that
    /// only report a panic come last, and the number says how many come before
    /// them.
    fn order(&self) -> (Vec<BlockId>, usize) {
        let mut seen = vec![false; self.f.blocks.len()];
        let mut all = Vec::new();
        // A block comes back, marked, when those after it are done.
        let mut work = vec![(BlockId::from_usize(0), false)];
        while let Some((id, done)) = work.pop() {
            if done {
                all.push(id);
                continue;
            }
            if std::mem::replace(&mut seen[id.index()], true) {
                continue;
            }
            work.push((id, true));
            let b = &self.f.blocks[id];
            // What is looked at last comes first in the text.
            if let Some(t) = &b.term {
                t.each_target(&mut |b| work.push((b, false)));
            }
            work.extend(b.insts.iter().filter_map(Inst::exit).map(|b| (b, false)));
        }
        all.reverse();
        // Blocks that end the program or a panic come last, with those that
        // only they lead to: these use their values.
        let mut late = vec![false; self.f.blocks.len()];
        let mut from: Vec<Vec<BlockId>> = vec![Vec::new(); self.f.blocks.len()];
        let mut placed = vec![false; self.f.blocks.len()];
        for id in &all {
            let b = &self.f.blocks[*id];
            let mut before = from[id.index()].iter().filter(|b| placed[b.index()]);
            late[id.index()] = id.index() > 0
                && (matches!(b.term, Some(Term::Unreachable)) || before.all(|b| late[b.index()]));
            placed[id.index()] = true;
            if let Some(t) = &b.term {
                t.each_target(&mut |to| from[to.index()].push(*id));
            }
            for to in b.insts.iter().filter_map(Inst::exit) {
                from[to.index()].push(*id);
            }
        }
        let (last, mut out): (Vec<_>, Vec<_>) = all.into_iter().partition(|b| late[b.index()]);
        let usual = out.len();
        out.extend(last);
        (out, usual)
    }

    /// Whether the text defines each value before it uses it.
    fn is_in_order(&self, order: &[BlockId]) -> bool {
        let mut known = vec![false; self.f.vals.len()];
        self.f.params.iter().for_each(|p| known[p.index()] = true);
        let mut fine = true;
        for b in order {
            let b = &self.f.blocks[*b];
            b.params.iter().for_each(|p| known[p.index()] = true);
            for i in &b.insts {
                i.each_use(&mut |v| fine &= known[v.index()]);
                if let Some(r) = i.result() {
                    known[r.index()] = true;
                }
            }
            if let Some(t) = &b.term {
                t.each_use(&mut |v| fine &= known[v.index()]);
            }
        }
        fine
    }

    // ---- Where values are ---------------------------------------------------

    fn kind(&self, v: Val) -> Kind {
        self.f.vals[v]
    }

    fn state(&mut self, v: Val) -> &mut State {
        &mut self.vals[v.index()]
    }

    /// The home of a value, made when it is first asked for.
    fn home(&mut self, v: Val) -> Mem {
        let n = match self.vals[v.index()].home {
            Some(n) => n,
            None => {
                self.size = (self.size + 7) / 8 * 8 + self.kind(v).size().max(8) as i32;
                let n = -self.size;
                self.state(v).home = Some(n);
                n
            }
        };
        Mem(RBP, n)
    }

    /// Writes a value to its home, if it isn't there.
    fn save(&mut self, v: Val) {
        let s = self.vals[v.index()];
        let (false, Some(r), None) = (s.saved, s.reg, s.known) else {
            return;
        };
        let m = self.home(v);
        match self.kind(v).is_float() {
            true => {
                let size = self.kind(v).size().max(8);
                self.asm.store_float(size, m, FLOATS[r as usize]);
            }
            false => self.asm.store(8, m, INTS[r as usize]),
        }
        self.state(v).saved = true;
    }

    fn table(&mut self, float: bool) -> &mut [Option<Val>] {
        match float {
            true => &mut self.floats,
            false => &mut self.ints,
        }
    }

    /// A register for `v`. Whatever it held goes to its home.
    fn take_reg(&mut self, v: Val) -> usize {
        if let Some(r) = self.vals[v.index()].fixed {
            return r as usize;
        }
        let float = self.kind(v).is_float();
        let (pool, taken) = (self.pool[float as usize], self.taken[float as usize]);
        let other = |n: usize| taken & 1 << n == 0;
        let table = &self.table(float)[..pool];
        let free = (0..pool).find(|n| table[*n].is_none() && other(*n));
        let n = free.unwrap_or_else(|| {
            loop {
                self.turn += 1;
                let n = self.turn % pool;
                if !other(n) {
                    continue;
                }
                let old = self.table(float)[n];
                if old.is_none_or(|o| !self.held.contains(&o)) {
                    break n;
                }
            }
        });
        if let Some(old) = self.table(float)[n] {
            self.save(old);
            self.state(old).reg = None;
        }
        self.table(float)[n] = Some(v);
        self.state(v).reg = Some(n as u8);
        n
    }

    /// The position of the register that holds `v`, loaded if needed.
    fn in_reg(&mut self, v: Val) -> usize {
        if let Some(r) = self.vals[v.index()].fixed {
            return r as usize;
        }
        self.held.push(v);
        if let Some(r) = self.vals[v.index()].reg {
            return r as usize;
        }
        let n = self.take_reg(v);
        if let Some(known) = self.vals[v.index()].known {
            self.asm.imm(INTS[n], known);
            return n;
        }
        let m = self.home(v);
        match self.kind(v).is_float() {
            true => self
                .asm
                .load_float(self.kind(v).size().max(8), FLOATS[n], m),
            false => self.asm.load(8, INTS[n], m),
        }
        n
    }

    fn int(&mut self, v: Val) -> Reg {
        INTS[self.in_reg(v)]
    }

    fn float(&mut self, v: Val) -> Xmm {
        FLOATS[self.in_reg(v)]
    }

    /// The instruction has read its operands. A register whose value isn't
    /// used again is free, and keeps its content until it is written.
    fn used(&mut self, i: &Inst) {
        i.each_use(&mut |v| self.used_once(v));
        self.held.clear();
    }

    fn used_once(&mut self, v: Val) {
        let float = self.kind(v).is_float();
        let s = self.state(v);
        s.left -= 1;
        if s.left == 0
            && !s.far
            && let Some(r) = s.reg.take()
        {
            self.table(float)[r as usize] = None;
        }
    }

    /// The register for a new value.
    fn new_int(&mut self, v: Val) -> Reg {
        INTS[self.take_reg(v)]
    }

    fn new_float(&mut self, v: Val) -> Xmm {
        FLOATS[self.take_reg(v)]
    }

    /// `v` has its value in its register.
    fn defined(&mut self, v: Val) {
        let s = self.vals[v.index()];
        if s.fixed.is_some() {
            if self.is_stored(v) {
                self.store_fixed(v);
            }
        } else if s.far {
            self.save(v);
        } else if s.left == 0
            && let Some(r) = self.state(v).reg.take()
        {
            let float = self.kind(v).is_float();
            self.table(float)[r as usize] = None;
        }
    }

    /// A value with a register of its own is also in its home.
    fn is_stored(&self, v: Val) -> bool {
        self.plan.as_ref().is_some_and(|p| p.stored[v.index()])
    }

    /// Writes the register that belongs to `v` to its home.
    fn store_fixed(&mut self, v: Val) {
        let m = self.home(v);
        self.copy(self.in_frame(v, m.1), self.spot(v));
    }

    /// The home of `v` at this offset.
    fn in_frame(&self, v: Val, n: i32) -> Spot {
        match self.kind(v) {
            Kind::V128 => Spot::WideFrame(n),
            _ => Spot::Frame(n),
        }
    }

    /// Reads the registers that belong to these values from their homes.
    fn load_fixed(&mut self, vals: &[Val]) {
        for v in vals {
            let m = self.home(*v);
            self.copy(self.spot(*v), self.in_frame(*v, m.1));
        }
    }

    /// Where a value is now: in a register if it has one, or else in its home,
    /// which has to exist.
    fn spot(&self, v: Val) -> Spot {
        let s = self.vals[v.index()];
        if let Some(n) = s.known {
            return Spot::Const(n);
        }
        match (s.fixed.or(s.reg), self.kind(v).is_float()) {
            (Some(r), true) => Spot::Float(FLOATS[r as usize]),
            (Some(r), false) => Spot::Int(INTS[r as usize]),
            (None, _) => match s.home {
                Some(n) => self.in_frame(v, n),
                None => unreachable!("{v:?} is nowhere"),
            },
        }
    }

    /// Copies a whole value. Between two places in memory it uses `rcx`.
    fn copy(&mut self, to: Spot, from: Spot) {
        match (to, from) {
            (Spot::Int(to), Spot::Int(from)) => self.asm.mov(to, from),
            (Spot::Int(to), Spot::Frame(n)) => self.asm.load(8, to, Mem(RBP, n)),
            (Spot::Float(to), Spot::Float(from)) => self.asm.movf(to, from),
            (Spot::Float(to), Spot::Int(from)) => self.asm.bits(to, from),
            (Spot::Float(to), Spot::Frame(n)) => self.asm.load_float(8, to, Mem(RBP, n)),
            (Spot::Frame(n), Spot::Int(from)) => self.asm.store(8, Mem(RBP, n), from),
            (Spot::Frame(n), Spot::Float(from)) => self.asm.store_float(8, Mem(RBP, n), from),
            (Spot::Frame(_), Spot::Frame(_)) => {
                self.copy(Spot::Int(RCX), from);
                self.copy(to, Spot::Int(RCX));
            }
            (Spot::Int(to), Spot::Const(n)) => self.asm.imm(to, n),
            (Spot::Frame(at), Spot::Const(n)) => match i32::try_from(n as i64) {
                Ok(n) => self.asm.store_imm(8, Mem(RBP, at), n),
                Err(_) => {
                    self.asm.imm(RCX, n);
                    self.asm.store(8, Mem(RBP, at), RCX);
                }
            },
            (Spot::Float(to), Spot::WideFrame(n)) => self.asm.load_float(16, to, Mem(RBP, n)),
            (Spot::WideFrame(n), Spot::Float(from)) => {
                self.asm.store_float(16, Mem(RBP, n), from);
            }
            (Spot::WideFrame(to), Spot::WideFrame(from)) => {
                for n in [0, 8] {
                    self.copy(Spot::Frame(to + n), Spot::Frame(from + n));
                }
            }
            (Spot::WideFrame(_), _) | (_, Spot::WideFrame(_)) => {
                unreachable!("a vector among numbers")
            }
            (Spot::Int(_), Spot::Float(_)) => unreachable!("a float among whole numbers"),
            (Spot::Float(_), Spot::Const(_)) => unreachable!("a whole number among floats"),
            (Spot::Const(_), _) => unreachable!("a constant doesn't change"),
        }
    }

    /// Copies a value to a register that belongs to no value, after
    /// [`leave_regs`](Self::leave_regs).
    fn load(&mut self, r: Reg, v: Val) {
        if let Some(n) = self.vals[v.index()].known {
            return self.asm.imm(r, n);
        }
        match self.vals[v.index()].fixed {
            Some(from) => self.asm.mov(r, INTS[from as usize]),
            None => {
                let m = self.home(v);
                self.asm.load(8, r, m);
            }
        }
    }

    /// Before a call: every value that is used again is in its home, and no
    /// register holds one.
    fn leave_regs(&mut self) {
        for v in self.ints.into_iter().chain(self.floats).flatten() {
            self.save(v);
        }
        self.forget_regs();
    }

    /// Before a call in a release build: every value that is used after `i` is
    /// in its home. Those that only `i` reads can stay in their registers until
    /// it has them. A float is always in its home, or has a register for the
    /// whole function.
    fn leave_needed(&mut self, i: &Inst) {
        for v in self.floats.into_iter().flatten() {
            self.save(v);
            self.state(v).reg = None;
        }
        self.floats = [None; FLOATS.len()];
        for v in self.ints.into_iter().flatten() {
            let mut here = 0;
            i.each_use(&mut |u| here += u32::from(u == v));
            if self.vals[v.index()].left > here {
                self.save(v);
            }
        }
    }

    fn forget_regs(&mut self) {
        for v in self.ints.into_iter().chain(self.floats).flatten() {
            self.state(v).reg = None;
        }
        self.ints = [None; INTS.len()];
        self.floats = [None; FLOATS.len()];
    }

    /// The constant `v` for an instruction on `size` bytes, if it can be a part
    /// of it. With two bytes, such an instruction is slow to read.
    fn part(&self, v: Val, size: u32) -> Option<i32> {
        let n = self.vals[v.index()].known?;
        match size {
            1 => Some(n as i8 as i32),
            4 => Some(n as i32),
            8 => i32::try_from(n as i64).ok(),
            _ => None,
        }
    }

    fn mem(&mut self, a: Addr) -> Mem {
        match a {
            Addr::Slot(s, n) => Mem(RBP, self.slots[s] + n),
            Addr::Val(v, n) => Mem(self.int(v), n),
        }
    }

    // ---- The parts of a function ----------------------------------------------

    fn params(&mut self) {
        let (mut ints, mut floats, mut stack) = (0, 0, 0);
        for v in self.f.params.clone() {
            let from = if self.kind(v).is_float() && floats < FLOAT_ARGS {
                floats += 1;
                Spot::Float(Xmm(floats as u8 - 1))
            } else if !self.kind(v).is_float() && ints < ARGS.len() {
                ints += 1;
                Spot::Int(ARGS[ints - 1])
            } else {
                // Above the old `rbp` and the return address.
                self.state(v).home = Some(16 + 8 * stack);
                stack += 1;
                Spot::Frame(8 + 8 * stack)
            };
            let fixed = self.vals[v.index()].fixed.is_some();
            if fixed {
                // It belongs to no argument.
                self.copy(self.spot(v), from);
            }
            if !matches!(from, Spot::Frame(_)) && (!fixed || self.is_stored(v)) {
                let m = self.home(v);
                self.copy(Spot::Frame(m.1), from);
            }
            self.state(v).saved = true;
        }
    }

    /// Finds a variable by the frame. A value without a home of its own at
    /// every point can't be found.
    fn find(&self, way: &[lir::Find]) -> Option<Vec<Find>> {
        let home = |v: Val| {
            let s = self.vals[v.index()];
            let kept = match s.fixed {
                Some(_) => self.is_stored(v),
                None => s.far || self.always.contains(&v),
            };
            s.home.filter(|_| kept)
        };
        let mut out: Vec<Find> = Vec::new();
        for step in way {
            match *step {
                lir::Find::Slot(s) => out.push(Find::Frame(self.slots[s])),
                lir::Find::Val(v) => out.extend([Find::Frame(home(v)?), Find::Load]),
                lir::Find::Add(n) => match out.last_mut() {
                    Some(Find::Frame(at) | Find::Add(at)) => *at += n,
                    _ if n == 0 => {}
                    _ => out.push(Find::Add(n)),
                },
                lir::Find::Load => out.push(Find::Load),
                lir::Find::Item(v, size) => out.push(Find::Item(home(v)?, size)),
            }
        }
        Some(out)
    }

    /// The code from here on comes from `span`.
    fn mark(&mut self, span: Option<&Origin>) {
        let (at, places) = (self.asm.code.len(), &mut self.out.places);
        if places.last().is_some_and(|p| p.0 == at) {
            places.pop();
        }
        if places.last().is_none_or(|p| p.1.as_ref() != span) {
            places.push((at, span.cloned()));
        }
    }

    fn block(&mut self, id: BlockId, next: Option<BlockId>) {
        self.forget_regs();
        let plan = |g: &Self, of: fn(&Plan) -> &Vec<Vec<Val>>| {
            let list = g.plan.as_ref().map(|p| of(p)[id.index()].clone());
            list.unwrap_or_default()
        };
        self.taken = self.plan.as_ref().map_or([0; 2], |p| p.taken[id.index()]);
        self.blocks[id.index()] = Some(self.asm.code.len());
        self.mark(self.f.blocks[id].places.first().map(|p| &p.1));
        if self.lands[id.index()] {
            // A panic only sets `rbp`. This is one instruction: with two, an
            // interrupt between them would overwrite the frame.
            self.asm.frame_end(0);
            self.sizes.push(self.asm.code.len() - 4);
        }
        let landing = plan(self, |p| &p.landing);
        self.load_fixed(&landing);
        if self.loops[id.index()] {
            // No other value is only in a register here.
            let start = self.asm.code.len();
            let inside = plan(self, |p| &p.inside);
            self.compare_limit(RSP, start, inside);
        }
        let b = &self.f.blocks[id];
        for p in &b.params {
            if self.vals[p.index()].fixed.is_none() {
                self.home(*p);
                self.state(*p).saved = true;
            }
        }
        let mut places = b.places.iter().peekable();
        for (n, i) in b.insts.iter().enumerate() {
            if let Some((_, from)) = places.next_if(|p| p.0 as usize == n) {
                self.mark(Some(from));
            }
            if self.plan.is_some() {
                self.tested = match (b.insts.get(n + 1), &b.term) {
                    (Some(Inst::Exit(v, _)), _) => Some(*v),
                    (None, Some(Term::Branch(v, ..))) => Some(*v),
                    _ => None,
                };
            }
            self.inst(i);
            if regs::crosses(i) {
                let again = self
                    .plan
                    .as_ref()
                    .and_then(|p| p.again.get(&(id, n as u32)));
                let again = again.cloned().unwrap_or_default();
                self.load_fixed(&again);
            }
        }
        // Only the end of the block.
        if let Some((_, from)) = places.next() {
            self.mark(Some(from));
        }
        match &b.term {
            Some(Term::Goto(to, args)) => {
                self.give(*to, args);
                self.goto(*to, next);
            }
            Some(Term::Branch(v, yes, no)) => {
                let holds = self.test(*v);
                if Some(*yes) == next {
                    let at = self.asm.jump_if(holds.opposite());
                    self.jumps.push((at, *no));
                } else {
                    let at = self.asm.jump_if(holds);
                    self.jumps.push((at, *yes));
                    self.goto(*no, next);
                }
            }
            Some(Term::Return(v)) => {
                if let Some(v) = v {
                    match self.kind(*v).is_float() {
                        true => {
                            let r = self.float(*v);
                            self.asm.movf(Xmm(0), r);
                        }
                        false => {
                            let r = self.int(*v);
                            self.asm.mov(RAX, r);
                        }
                    }
                }
                self.asm.leave();
            }
            Some(Term::Land(frame, to)) => {
                let (frame, to) = (self.int(*frame), self.int(*to));
                self.asm.mov(RAX, to);
                self.asm.mov(RBP, frame);
                self.asm.jump_reg(RAX);
            }
            Some(Term::Unreachable) | None => self.asm.stop(),
        }
        self.held.clear();
    }

    /// Sets the flags, if they don't say it already: `v` is true when the
    /// condition holds.
    fn test(&mut self, v: Val) -> Cond {
        if let Some((known, holds)) = self.flags.take() {
            debug_assert!(known == v, "the flags are about another value");
            return holds;
        }
        let r = self.int(v);
        self.asm.alu(Alu::Test, 1, r, r);
        Cond::NotEqual
    }

    fn goto(&mut self, to: BlockId, next: Option<BlockId>) {
        if Some(to) != next {
            let at = self.asm.jump();
            self.jumps.push((at, to));
        }
    }

    /// Writes the values for the parameters of `to` to their homes. All are
    /// read before one is written: a parameter can be an argument.
    fn give(&mut self, to: BlockId, args: &[Val]) {
        if self.plan.is_some() {
            return self.give_at_once(to, args);
        }
        let params = &self.f.blocks[to].params;
        if let ([p], [a]) = (&params[..], args) {
            let m = self.home(*p);
            match self.kind(*a).is_float() {
                true => {
                    let r = self.float(*a);
                    self.asm.store_float(8, m, r);
                }
                false => {
                    let r = self.int(*a);
                    self.asm.store(8, m, r);
                }
            }
            return;
        }
        for a in args {
            self.save(*a);
            let m = self.home(*a);
            self.asm.push_mem(m);
        }
        for p in params.iter().rev() {
            let m = self.home(*p);
            self.asm.pop_mem(m);
        }
    }

    /// The same in a release build, where values can stay in registers.
    fn give_at_once(&mut self, to: BlockId, args: &[Val]) {
        let params = &self.f.blocks[to].params;
        let mut moves = Vec::with_capacity(args.len());
        for (p, a) in params.iter().zip(args) {
            // Another register can still hold the parameter when a block goes
            // to itself, but the next round reads its home.
            let place = match self.vals[p.index()].fixed {
                Some(_) => self.spot(*p),
                None => {
                    let n = self.home(*p).1;
                    self.in_frame(*p, n)
                }
            };
            moves.push((place, self.spot(*a)));
        }
        regs::in_a_row(moves, &mut |to, from| self.copy(to, from));
        for p in params {
            if self.is_stored(*p) {
                self.store_fixed(*p);
            }
        }
    }

    fn inst(&mut self, i: &Inst) {
        match i {
            // It is made where it is used.
            Inst::Const(v, _) if self.vals[v.index()].known.is_some() => {}
            Inst::Const(v, n) => {
                if self.kind(*v).is_float() {
                    let r = self.new_float(*v);
                    self.asm.imm(RAX, *n);
                    self.asm.bits(r, RAX);
                } else {
                    let r = self.new_int(*v);
                    self.asm.imm(r, *n);
                }
                self.defined(*v);
            }
            Inst::AddrOf(v, a) => {
                let m = self.mem(*a);
                self.used(i);
                let r = self.new_int(*v);
                self.asm.lea(r, m);
                self.defined(*v);
            }
            Inst::Symbol(v, s) => {
                let r = self.new_int(*v);
                let at = self.asm.lea_far(r);
                self.out.symbols.push((at, *s));
                self.defined(*v);
            }
            Inst::Bin(op, v, a, b) if self.kind(*v).is_float() => {
                let size = self.kind(*v).size();
                let (ra, rb) = (self.float(*a), self.float(*b));
                self.used(i);
                let r = self.new_float(*v);
                let op = match op {
                    Bin::Add => Sse::Add,
                    Bin::Sub => Sse::Sub,
                    Bin::Mul => Sse::Mul,
                    _ => Sse::Div,
                };
                // In its own register, unless that still holds the other side.
                let work = if self.plan.is_some() && r != rb {
                    r
                } else {
                    Xmm(0)
                };
                self.asm.movf(work, ra);
                self.asm.sse(op, size, work, rb);
                self.asm.movf(r, work);
                self.defined(*v);
            }
            Inst::Bin(op, v, a, b) if self.with_part(*op, *v, *a, *b).is_some() => {
                let size = self.kind(*v).size();
                let Some((op, a, n)) = self.with_part(*op, *v, *a, *b) else {
                    unreachable!("it was there");
                };
                let ra = self.int(a);
                self.used(i);
                let r = self.new_int(*v);
                match op {
                    Some(op) => {
                        self.asm.mov(r, ra);
                        self.asm.alu_imm(op, size.max(4), r, n);
                    }
                    None => self.asm.imul_imm(size.max(4), r, ra, n),
                }
                self.defined(*v);
            }
            Inst::Bin(op @ (Bin::DivS | Bin::DivU | Bin::RemS | Bin::RemU), v, a, b)
                if self.vals[b.index()].known.is_some_and(|n| n != 0) =>
            {
                let size = self.kind(*v).size();
                let by = self.vals[b.index()].known.unwrap_or(1);
                let ra = self.int(*a);
                self.used(i);
                let r = self.new_int(*v);
                self.divide(*op, size, r, ra, by);
                self.defined(*v);
            }
            Inst::Bin(op @ (Bin::Shl | Bin::ShrS | Bin::ShrU | Bin::Rotl | Bin::Rotr), v, a, b)
                if self.vals[b.index()].known.is_some() =>
            {
                let size = self.kind(*v).size();
                let by = self.vals[b.index()].known.unwrap_or(0);
                let ra = self.int(*a);
                self.used(i);
                let r = self.new_int(*v);
                self.asm.extend(*op == Bin::ShrS, size, RAX, ra);
                let work = size.max(4);
                // The processor looks at as many bits of the amount.
                let by = by as u8 & (work as u8 * 8 - 1);
                self.asm.shift_imm(shift(*op), work, RAX, by);
                self.asm.mov(r, RAX);
                self.defined(*v);
            }
            Inst::Bin(op, v, a, b) => {
                let size = self.kind(*v).size();
                let (ra, rb) = (self.int(*a), self.int(*b));
                self.used(i);
                let r = self.new_int(*v);
                self.whole(*op, size, r, ra, rb);
                self.defined(*v);
            }
            Inst::Checked {
                op,
                signed,
                to,
                a,
                b,
                fail,
            } => {
                let size = self.kind(*to).size();
                let swaps = !matches!(op, Checked::Sub) && self.part(*b, size).is_none();
                let (a, b) = if swaps && self.part(*a, size).is_some() {
                    (b, a)
                } else {
                    (a, b)
                };
                let part = self.part(*b, size);
                let part = part.filter(|_| !matches!(op, Checked::Mul) || *signed && size > 1);
                let ra = self.int(*a);
                let rb = if part.is_some() { ra } else { self.int(*b) };
                self.used(i);
                let r = self.new_int(*to);
                self.asm.mov(RAX, ra);
                let wrong = match (op, signed) {
                    (Checked::Mul, true) => {
                        match part {
                            Some(n) => self.asm.imul_imm(size, RAX, RAX, n),
                            None => self.asm.one(One::Imul, size, rb),
                        }
                        Cond::Overflow
                    }
                    (Checked::Mul, false) => {
                        self.asm.one(One::Mul, size, rb);
                        Cond::Overflow
                    }
                    (op, signed) => {
                        let op = match op {
                            Checked::Add => Alu::Add,
                            _ => Alu::Sub,
                        };
                        match part {
                            Some(n) => self.asm.alu_imm(op, size, RAX, n),
                            None => self.asm.alu(op, size, RAX, rb),
                        }
                        if *signed { Cond::Overflow } else { Cond::Below }
                    }
                };
                let at = self.asm.jump_if(wrong);
                self.jumps.push((at, *fail));
                self.asm.mov(r, RAX);
                self.defined(*to);
            }
            Inst::Cmp {
                op,
                signed,
                to,
                a,
                b,
            } => {
                let size = self.kind(*a).size();
                if self.kind(*a).is_float() {
                    let (ra, rb) = (self.float(*a), self.float(*b));
                    self.compare_floats(*op, size, ra, rb);
                } else {
                    let holds = self.compare(condition(*op, *signed), size, *a, *b);
                    let s = self.vals[to.index()];
                    if self.tested == Some(*to) && s.left == 1 && !s.far {
                        self.flags = Some((*to, holds));
                        self.used(i);
                        return;
                    }
                    self.asm.set(holds, RAX);
                }
                self.used(i);
                let r = self.new_int(*to);
                self.asm.extend(false, 1, r, RAX);
                self.defined(*to);
            }
            Inst::Conv(op, v, a) => self.convert(i, *op, *v, *a),
            Inst::Load(v, a) | Inst::LoadNow(v, a) => {
                let (size, m) = (self.kind(*v).size(), self.mem(*a));
                self.used(i);
                if self.kind(*v).is_float() {
                    let r = self.new_float(*v);
                    self.asm.load_float(size, r, m);
                } else {
                    let r = self.new_int(*v);
                    self.asm.load(size, r, m);
                }
                self.defined(*v);
            }
            Inst::Store(a, v) => {
                let (size, m) = (self.kind(*v).size(), self.mem(*a));
                if self.kind(*v).is_float() {
                    let r = self.float(*v);
                    self.asm.store_float(size, m, r);
                } else if let Some(n) = self.part(*v, size) {
                    self.asm.store_imm(size, m, n);
                } else {
                    let r = self.int(*v);
                    self.asm.store(size, m, r);
                }
                self.used(i);
            }
            Inst::Copy(to, from, n) if *n > SMALL_COPY => {
                self.leave_regs();
                self.far_address(RSI, *from);
                self.far_address(RDI, *to);
                self.asm.imm(RCX, *n as u64);
                self.asm.copy_bytes();
                self.used(i);
            }
            Inst::Copy(to, from, n) => {
                let (to, from) = (self.mem(*to), self.mem(*from));
                let mut at = 0;
                while at < *n {
                    let left = *n - at;
                    let size = [8, 4, 2, 1].into_iter().find(|s| *s <= left).unwrap_or(1);
                    self.asm.load(size, RAX, Mem(from.0, from.1 + at as i32));
                    self.asm.store(size, Mem(to.0, to.1 + at as i32), RAX);
                    at += size;
                }
                self.used(i);
            }
            Inst::Move(to, from, n) => {
                self.leave_regs();
                for (v, r) in [(to, RDI), (from, RSI), (n, RCX)] {
                    self.load(r, *v);
                }
                self.asm.copy_bytes();
                self.used(i);
            }
            Inst::Exit(v, to) => {
                let holds = self.test(*v);
                let at = self.asm.jump_if(holds);
                self.jumps.push((at, *to));
                self.used(i);
            }
            Inst::Frame(v) => {
                let r = self.new_int(*v);
                self.asm.mov(r, RBP);
                self.defined(*v);
            }
            Inst::Call(lir::Call {
                result: v,
                callee,
                args,
                unwind,
                guarded,
                catches,
                line,
            }) => {
                let direct = self.plan.is_some();
                match direct {
                    true => self.leave_needed(i),
                    false => self.leave_regs(),
                }
                let called = match callee {
                    Callee::Addr(to) if direct => Some(*to),
                    _ => None,
                };
                let after = self.arguments(args, called);
                self.forget_regs();
                match callee {
                    Callee::Func(id) => {
                        let at = self.asm.call();
                        self.out.calls.push((at, *id));
                    }
                    Callee::Addr(_) if direct => self.asm.call_reg(RBX),
                    Callee::Addr(to) => {
                        self.load(RAX, *to);
                        self.asm.call_reg(RAX);
                    }
                }
                if unwind.is_some() || line.is_some() {
                    let site = Site {
                        after: self.asm.code.len(),
                        unwind: None,
                        guarded: *guarded,
                        catches: *catches,
                        line: *line,
                    };
                    self.sites.push((site, *unwind));
                }
                if after > 0 {
                    self.asm.add_imm(RSP, after);
                }
                self.used(i);
                let Some(v) = v else { return };
                if self.kind(*v).is_float() {
                    let r = self.new_float(*v);
                    self.asm.movf(r, Xmm(0));
                } else {
                    let r = self.new_int(*v);
                    self.asm.mov(r, RAX);
                }
                self.defined(*v);
            }
            Inst::Local(v, n) => {
                let r = self.new_int(*v);
                match self.thread_memory {
                    Some(s) => {
                        let at = self.asm.lea_far(r);
                        self.out.symbols.push((at, Symbol::Static(s)));
                    }
                    None => self.asm.load_local(r, 8),
                }
                if *n > 0 {
                    self.asm.lea(r, Mem(r, *n as i32));
                }
                self.defined(*v);
            }
            Inst::Swap(v, a, x) | Inst::Fetch(v, a, x) => {
                let (size, m) = (self.kind(*x).size(), self.mem(*a));
                let x = self.int(*x);
                self.asm.mov(RAX, x);
                if matches!(i, Inst::Swap(..)) {
                    self.asm.swap(size, m, RAX);
                } else {
                    self.lock();
                    self.asm.swap_add(size, m, RAX);
                }
                self.used(i);
                let r = self.new_int(*v);
                self.asm.mov(r, RAX);
                self.defined(*v);
            }
            Inst::Compare {
                to,
                at,
                expected,
                new,
            } => {
                let (size, m) = (self.kind(*to).size(), self.mem(*at));
                let (expected, new) = (self.int(*expected), self.int(*new));
                self.asm.mov(RAX, expected);
                self.lock();
                self.asm.compare_swap(size, m, new);
                self.used(i);
                let r = self.new_int(*to);
                self.asm.mov(r, RAX);
                self.defined(*to);
            }
            Inst::CompareWide(at, expected, new) => {
                let (at, old, new) = (self.mem(*at), self.mem(*expected), self.mem(*new));
                let next = |m: Mem| Mem(m.0, m.1 + 8);
                self.asm.load(8, RAX, old);
                self.asm.load(8, RDX, next(old));
                self.asm.load(8, RBX, new);
                self.asm.load(8, RCX, next(new));
                self.lock();
                self.asm.compare_swap_wide(at);
                self.asm.store(8, old, RAX);
                self.asm.store(8, next(old), RDX);
                self.used(i);
            }
            Inst::Fence => self.asm.fence(),
            Inst::Special(what, v, args) => {
                self.leave_regs();
                let size = v.map_or(0, |v| self.kind(v).size());
                self.special(*what, size, args);
                self.used(i);
                let Some(v) = v else { return };
                let r = self.new_int(*v);
                self.asm.mov(r, RAX);
                self.defined(*v);
            }
            Inst::ToVector(v, x) => {
                let from = self.int(*x);
                self.used(i);
                let r = self.new_float(*v);
                self.asm.bits(r, from);
                self.defined(*v);
            }
            Inst::Vector(what, v, args) => {
                let from: Vec<Xmm> = args.iter().map(|a| self.float(*a)).collect();
                self.used(i);
                if !self.kind(*v).is_float() {
                    let r = self.new_int(*v);
                    self.asm.vector(*what, r.0, from[0]);
                } else if let [a, b] = from[..] {
                    let r = self.new_float(*v);
                    // In its own register, unless that still holds the other side.
                    let work = if r != b || a == b { r } else { Xmm(0) };
                    self.asm.movf(work, a);
                    self.asm
                        .vector(*what, work.0, if a == b { work } else { b });
                    self.asm.movf(r, work);
                } else {
                    let r = self.new_float(*v);
                    self.asm.vector(*what, r.0, from[0]);
                }
                self.defined(*v);
            }
            Inst::Syscall(v, n, args) => {
                self.leave_regs();
                // `r10` can belong to a value that a later argument reads, so
                // it comes last in a release build.
                let release = self.plan.is_some();
                let late = |r: &Reg| release && *r == R10;
                let regs = || args.iter().zip(SYSCALL_ARGS);
                for (a, r) in regs().filter(|a| !late(&a.1)) {
                    self.load(r, *a);
                }
                for (a, r) in regs().filter(|a| late(&a.1)) {
                    self.load(r, *a);
                }
                self.asm.imm(RAX, *n as u64);
                self.asm.syscall();
                self.used(i);
                let r = self.new_int(*v);
                self.asm.mov(r, RAX);
                self.defined(*v);
            }
        }
        self.held.clear();
    }

    /// An instruction with its operands, which are in their homes. A result of
    /// `size` bytes is in `rax`.
    fn special(&mut self, what: Special, size: u32, args: &[Val]) {
        let to: &[Reg] = match what {
            Special::PortRead => &[RDX],
            Special::PortWrite => &[RDX, RAX],
            Special::ReadMsr => &[RCX],
            Special::WriteMsr => &[RCX, RAX],
            Special::Cpuid => &[RAX, RCX, RSI],
            Special::AesBlocks | Special::GcmBlocks => &[RAX, RDX, RCX],
            _ => &[RAX, RDX],
        };
        for (a, r) in args.iter().zip(to) {
            self.load(*r, *a);
        }
        match what {
            Special::PortRead => self.asm.port(false, size),
            Special::PortWrite => {
                let size = self.kind(args[1]).size();
                self.asm.port(true, size);
            }
            Special::ReadControl(n) => self.asm.control(false, n),
            Special::WriteControl(n) => self.asm.control(true, n),
            Special::ReadMsr => self.asm.read_msr(),
            Special::WriteMsr => self.asm.write_msr(),
            Special::Cpuid => {
                self.asm.cpuid();
                for (n, r) in [RAX, RBX, RCX, RDX].into_iter().enumerate() {
                    self.asm.store(4, Mem(RSI, n as i32 * 4), r);
                }
            }
            Special::AesBlocks => self.asm.code.extend(AES_BLOCKS),
            Special::GcmBlocks => self.asm.code.extend(GCM_BLOCKS),
            // crc32 rax, rdx
            Special::Crc => self.asm.code.extend([0xf2, 0x48, 0x0f, 0x38, 0xf1, 0xc2]),
            Special::LoadGdt | Special::LoadIdt => {
                // The processor reads the last byte of the table, in 16 bits,
                // and then its address.
                self.asm.push(RAX);
                self.asm.push(RDX);
                self.asm.load_table(what == Special::LoadIdt, Mem(RSP, 6));
                self.asm.add_imm(RSP, 16);
            }
            Special::LoadSegments => self.asm.load_segments(RAX, RDX),
            Special::LoadTask => self.asm.load_task(RAX),
            Special::ForgetPage => self.asm.forget_page(Mem(RAX, 0)),
            Special::InterruptsOff => self.asm.interrupts_off(),
            Special::InterruptsOn => self.asm.interrupts_on(),
            Special::Wait => {
                self.asm.interrupts_on();
                self.asm.halt();
            }
        }
    }

    /// With one thread, each instruction is one step anyway.
    fn lock(&mut self) {
        if self.threads {
            self.asm.lock();
        }
    }

    /// Passes the arguments. Each one is in its home or in a register. Returns
    /// how many bytes of the stack they use.
    ///
    /// In a release build, `called` is the address of the function, which goes
    /// to `rbx`. All whole numbers move at the same time then, because one can
    /// be in the register of another one's argument.
    fn arguments(&mut self, args: &[Val], called: Option<Val>) -> i32 {
        let (mut ints, mut floats, mut stack) = (Vec::new(), Vec::new(), Vec::new());
        for a in args {
            match self.kind(*a).is_float() {
                true if floats.len() < FLOAT_ARGS => floats.push(*a),
                false if ints.len() < ARGS.len() => ints.push(*a),
                _ => stack.push(*a),
            }
        }
        let odd = stack.len() % 2 == 1;
        if odd {
            self.asm.add_imm(RSP, -8);
        }
        for a in stack.iter().rev() {
            match self.spot(*a) {
                Spot::Int(r) => self.asm.push(r),
                Spot::Float(r) => {
                    self.asm.add_imm(RSP, -8);
                    self.asm.store_float(8, Mem(RSP, 0), r);
                }
                Spot::Frame(n) => self.asm.push_mem(Mem(RBP, n)),
                Spot::WideFrame(_) => unreachable!("no function takes a vector"),
                Spot::Const(n) => {
                    self.asm.imm(RAX, n);
                    self.asm.push(RAX);
                }
            }
        }
        if self.plan.is_some() {
            let to = ARGS.into_iter().zip(&ints);
            let to = to.map(|(r, a)| (r, *a)).chain(called.map(|a| (RBX, a)));
            let moves: Vec<_> = to.map(|(r, a)| (Spot::Int(r), self.spot(a))).collect();
            regs::in_a_row(moves, &mut |to, from| self.copy(to, from));
        } else {
            for (a, r) in ints.iter().zip(ARGS) {
                self.load(r, *a);
            }
        }
        for (n, a) in floats.iter().enumerate() {
            self.copy(Spot::Float(Xmm(n as u8)), self.spot(*a));
        }
        8 * (stack.len() as i32 + odd as i32)
    }

    /// An address, after [`leave_regs`](Self::leave_regs).
    fn far_address(&mut self, r: Reg, a: Addr) {
        match a {
            Addr::Slot(s, n) => self.asm.lea(r, Mem(RBP, self.slots[s] + n)),
            Addr::Val(v, n) => {
                self.load(r, v);
                if n != 0 {
                    self.asm.lea(r, Mem(r, n));
                }
            }
        }
    }

    /// Compares two whole numbers: `holds`, or its mirror image, is what the
    /// flags say then.
    fn compare(&mut self, holds: Cond, size: u32, a: Val, b: Val) -> Cond {
        let (a, b, holds) = match self.part(b, size).is_none() && self.part(a, size).is_some() {
            true => (b, a, mirrored(holds)),
            false => (a, b, holds),
        };
        let ra = self.int(a);
        match self.part(b, size) {
            // The same flags, in fewer bytes.
            Some(0) => self.asm.alu(Alu::Test, size, ra, ra),
            Some(n) => self.asm.alu_imm(Alu::Cmp, size, ra, n),
            None => {
                let rb = self.int(b);
                self.asm.alu(Alu::Cmp, size, ra, rb);
            }
        }
        holds
    }

    /// How to write an operator with a constant as a part of the instruction:
    /// the operation, or `None` for a product, the other operand and the
    /// constant.
    fn with_part(&self, op: Bin, v: Val, a: Val, b: Val) -> Option<(Option<Alu>, Val, i32)> {
        let op = match op {
            Bin::Add => Some(Alu::Add),
            Bin::Sub => Some(Alu::Sub),
            Bin::And => Some(Alu::And),
            Bin::Or => Some(Alu::Or),
            Bin::Xor => Some(Alu::Xor),
            Bin::Mul => None,
            _ => return None,
        };
        let size = self.kind(v).size();
        // The upper bits of the small kinds don't matter.
        let part = |v| self.part(v, if size == 2 { 4 } else { size });
        match (part(a), part(b)) {
            (_, Some(n)) => Some((op, a, n)),
            (Some(n), None) if op != Some(Alu::Sub) => Some((op, b, n)),
            _ => None,
        }
    }

    /// A division by the constant `by`, or its rest. `r` may be the register of
    /// `a`. Every number has 64 bits here.
    fn divide(&mut self, op: Bin, size: u32, r: Reg, a: Reg, by: u64) {
        let unused = 64 - 8 * size;
        let with_sign = matches!(op, Bin::DivS | Bin::RemS);
        let by = match with_sign {
            true => (by << unused) as i64 >> unused,
            false => (by << unused >> unused) as i64,
        };
        // Below 64 bits, a number without a sign is one with a sign too.
        let signed = with_sign || size < 8;
        let size_of = if signed { by.unsigned_abs() } else { by as u64 };
        let way = match signed {
            true => divide::signed(size_of),
            false => divide::unsigned(size_of),
        };
        let asm = &mut self.asm;
        asm.extend(with_sign, size, RCX, a);
        // The quotient by the absolute value of `by`, in `rax`. `x` is in `rcx`.
        match way {
            Way::Shift(n) => {
                asm.mov(RAX, RCX);
                if with_sign && n > 0 {
                    // Rounds towards 0.
                    asm.shift_imm(Shift::Sar, 8, RAX, 63);
                    asm.shift_imm(Shift::Shr, 8, RAX, 64 - n as u8);
                    asm.alu(Alu::Add, 8, RAX, RCX);
                }
                let shift = if signed { Shift::Sar } else { Shift::Shr };
                asm.shift_imm(shift, 8, RAX, n as u8);
            }
            Way::High { times, shift } | Way::More { times, shift } => {
                let more = matches!(way, Way::More { .. });
                asm.imm(RAX, times);
                asm.one(if signed { One::Imul } else { One::Mul }, 8, RCX);
                if signed {
                    if more {
                        asm.alu(Alu::Add, 8, RDX, RCX);
                    }
                    asm.shift_imm(Shift::Sar, 8, RDX, shift as u8);
                    asm.mov(RAX, RDX);
                    if with_sign {
                        asm.mov(RDX, RCX);
                        asm.shift_imm(Shift::Sar, 8, RDX, 63);
                        asm.alu(Alu::Sub, 8, RAX, RDX);
                    }
                } else {
                    asm.mov(RAX, RDX);
                    if more {
                        asm.mov(RAX, RCX);
                        asm.alu(Alu::Sub, 8, RAX, RDX);
                        asm.shift_imm(Shift::Shr, 8, RAX, 1);
                        asm.alu(Alu::Add, 8, RAX, RDX);
                    }
                    asm.shift_imm(Shift::Shr, 8, RAX, shift as u8);
                }
            }
        }
        match op {
            Bin::DivS | Bin::DivU => {
                if with_sign && by < 0 {
                    asm.imm(RDX, 0);
                    asm.alu(Alu::Sub, 8, RDX, RAX);
                    asm.mov(RAX, RDX);
                }
            }
            // `x` less what the quotient stands for. Its sign is that of `x`.
            _ => {
                match (way, i32::try_from(size_of)) {
                    (Way::Shift(n), _) => asm.shift_imm(Shift::Shl, 8, RAX, n as u8),
                    (_, Ok(n)) => asm.imul_imm(8, RAX, RAX, n),
                    _ => {
                        asm.imm(RDX, size_of);
                        asm.imul(8, RAX, RDX);
                    }
                }
                asm.alu(Alu::Sub, 8, RCX, RAX);
                asm.mov(RAX, RCX);
            }
        }
        asm.mov(r, RAX);
    }

    /// An operator on whole numbers. `r` may be the register of an operand.
    fn whole(&mut self, op: Bin, size: u32, r: Reg, a: Reg, b: Reg) {
        // The upper bits don't matter, so 32 bits do for the small kinds.
        let work = size.max(4);
        let simple = match op {
            Bin::Add => Some(Alu::Add),
            Bin::Sub => Some(Alu::Sub),
            Bin::And => Some(Alu::And),
            Bin::Or => Some(Alu::Or),
            Bin::Xor => Some(Alu::Xor),
            _ => None,
        };
        let signed = matches!(op, Bin::ShrS | Bin::DivS | Bin::RemS);
        match op {
            Bin::Shl | Bin::ShrS | Bin::ShrU | Bin::Rotl | Bin::Rotr => {
                self.asm.mov(RCX, b);
                self.asm.extend(signed, size, RAX, a);
                self.asm.shift(shift(op), work, RAX);
            }
            Bin::MulHigh => {
                self.asm.mov(RCX, b);
                self.asm.mov(RAX, a);
                self.asm.one(One::Mul, work, RCX);
                self.asm.mov(RAX, RDX);
            }
            Bin::DivS | Bin::DivU | Bin::RemS | Bin::RemU => {
                self.asm.extend(signed, size, RCX, b);
                self.asm.extend(signed, size, RAX, a);
                match signed {
                    true => {
                        self.asm.sign(work);
                        self.asm.one(One::Idiv, work, RCX);
                    }
                    false => {
                        self.asm.imm(RDX, 0);
                        self.asm.one(One::Div, work, RCX);
                    }
                }
                if matches!(op, Bin::RemS | Bin::RemU) {
                    self.asm.mov(RAX, RDX);
                }
            }
            _ => {
                let to = if r == b { RAX } else { r };
                self.asm.mov(to, a);
                match simple {
                    Some(op) => self.asm.alu(op, work, to, b),
                    None => self.asm.imul(work, to, b),
                }
                self.asm.mov(r, to);
                return;
            }
        }
        self.asm.mov(r, RAX);
    }

    /// Leaves 0 or 1 in `al`. A comparison with NaN sets the flags of
    /// "below", "equal" and "parity".
    fn compare_floats(&mut self, op: Cmp, size: u32, a: Xmm, b: Xmm) {
        let (a, b) = match op {
            Cmp::Lt | Cmp::Le => (b, a),
            _ => (a, b),
        };
        self.asm.compare(size, a, b);
        match op {
            Cmp::Lt | Cmp::Gt => self.asm.set(Cond::Above, RAX),
            Cmp::Le | Cmp::Ge => self.asm.set(Cond::AboveEqual, RAX),
            Cmp::Eq => {
                self.asm.set(Cond::Equal, RAX);
                self.asm.set(Cond::NoParity, RCX);
                self.asm.alu(Alu::And, 1, RAX, RCX);
            }
            Cmp::Ne => {
                self.asm.set(Cond::NotEqual, RAX);
                self.asm.set(Cond::Parity, RCX);
                self.asm.alu(Alu::Or, 1, RAX, RCX);
            }
        }
    }

    fn convert(&mut self, i: &Inst, op: Conv, v: Val, a: Val) {
        let size = self.kind(a).size();
        match op {
            Conv::ExtendS | Conv::ExtendU | Conv::Truncate => {
                let from = self.int(a);
                self.used(i);
                let r = self.new_int(v);
                match op {
                    Conv::Truncate => self.asm.mov(r, from),
                    _ => self.asm.extend(op == Conv::ExtendS, size, r, from),
                }
            }
            Conv::IntToFloat => {
                let from = self.int(a);
                self.used(i);
                let (r, size) = (self.new_float(v), self.kind(v).size());
                self.asm.int_to_float(size, r, from);
            }
            Conv::FloatToInt => {
                let from = self.float(a);
                self.used(i);
                let r = self.new_int(v);
                self.asm.float_to_int(size, r, from);
            }
            Conv::Float => {
                let from = self.float(a);
                self.used(i);
                let r = self.new_float(v);
                self.asm.float_to_float(size, r, from);
            }
            Conv::Root => {
                let from = self.float(a);
                self.used(i);
                let r = self.new_float(v);
                self.asm.root(size, r, from);
            }
        }
        self.defined(v);
    }
}

/// The condition for the same comparison with its operands exchanged.
fn mirrored(c: Cond) -> Cond {
    match c {
        Cond::Below => Cond::Above,
        Cond::Above => Cond::Below,
        Cond::BelowEqual => Cond::AboveEqual,
        Cond::AboveEqual => Cond::BelowEqual,
        Cond::Less => Cond::Greater,
        Cond::Greater => Cond::Less,
        Cond::LessEqual => Cond::GreaterEqual,
        Cond::GreaterEqual => Cond::LessEqual,
        c => c,
    }
}

fn condition(op: Cmp, signed: bool) -> Cond {
    match (op, signed) {
        (Cmp::Eq, _) => Cond::Equal,
        (Cmp::Ne, _) => Cond::NotEqual,
        (Cmp::Lt, true) => Cond::Less,
        (Cmp::Le, true) => Cond::LessEqual,
        (Cmp::Gt, true) => Cond::Greater,
        (Cmp::Ge, true) => Cond::GreaterEqual,
        (Cmp::Lt, false) => Cond::Below,
        (Cmp::Le, false) => Cond::BelowEqual,
        (Cmp::Gt, false) => Cond::Above,
        (Cmp::Ge, false) => Cond::AboveEqual,
    }
}

/// The instruction for a shift or a rotation.
fn shift(op: Bin) -> Shift {
    match op {
        Bin::Shl => Shift::Shl,
        Bin::ShrS => Shift::Sar,
        Bin::Rotl => Shift::Rol,
        Bin::Rotr => Shift::Ror,
        _ => Shift::Shr,
    }
}

/// Encrypts eight blocks with AES: those at `rax`, with the keys at `rdx` and
/// the number of rounds in `ecx`. Only `xmm0` and `xmm1` are free, so the
/// others come back at the end.
#[rustfmt::skip]
const AES_BLOCKS: [u8; 294] = [
    0x48, 0x83, 0xec, 0x70, // sub rsp,0x70
    0x0f, 0x11, 0x14, 0x24, // movups XMMWORD PTR [rsp],xmm2
    0x0f, 0x11, 0x5c, 0x24, 0x10, // movups XMMWORD PTR [rsp+0x10],xmm3
    0x0f, 0x11, 0x64, 0x24, 0x20, // movups XMMWORD PTR [rsp+0x20],xmm4
    0x0f, 0x11, 0x6c, 0x24, 0x30, // movups XMMWORD PTR [rsp+0x30],xmm5
    0x0f, 0x11, 0x74, 0x24, 0x40, // movups XMMWORD PTR [rsp+0x40],xmm6
    0x0f, 0x11, 0x7c, 0x24, 0x50, // movups XMMWORD PTR [rsp+0x50],xmm7
    0x44, 0x0f, 0x11, 0x44, 0x24, 0x60, // movups XMMWORD PTR [rsp+0x60],xmm8
    0x44, 0x0f, 0x10, 0x02, // movups xmm8,XMMWORD PTR [rdx]
    0x0f, 0x10, 0x00, // movups xmm0,XMMWORD PTR [rax]
    0x0f, 0x10, 0x48, 0x10, // movups xmm1,XMMWORD PTR [rax+0x10]
    0x0f, 0x10, 0x50, 0x20, // movups xmm2,XMMWORD PTR [rax+0x20]
    0x0f, 0x10, 0x58, 0x30, // movups xmm3,XMMWORD PTR [rax+0x30]
    0x0f, 0x10, 0x60, 0x40, // movups xmm4,XMMWORD PTR [rax+0x40]
    0x0f, 0x10, 0x68, 0x50, // movups xmm5,XMMWORD PTR [rax+0x50]
    0x0f, 0x10, 0x70, 0x60, // movups xmm6,XMMWORD PTR [rax+0x60]
    0x0f, 0x10, 0x78, 0x70, // movups xmm7,XMMWORD PTR [rax+0x70]
    0x66, 0x41, 0x0f, 0xef, 0xc0, // pxor xmm0,xmm8
    0x66, 0x41, 0x0f, 0xef, 0xc8, // pxor xmm1,xmm8
    0x66, 0x41, 0x0f, 0xef, 0xd0, // pxor xmm2,xmm8
    0x66, 0x41, 0x0f, 0xef, 0xd8, // pxor xmm3,xmm8
    0x66, 0x41, 0x0f, 0xef, 0xe0, // pxor xmm4,xmm8
    0x66, 0x41, 0x0f, 0xef, 0xe8, // pxor xmm5,xmm8
    0x66, 0x41, 0x0f, 0xef, 0xf0, // pxor xmm6,xmm8
    0x66, 0x41, 0x0f, 0xef, 0xf8, // pxor xmm7,xmm8
    0x48, 0x83, 0xc2, 0x10, // add rdx,0x10
    0x44, 0x0f, 0x10, 0x02, // movups xmm8,XMMWORD PTR [rdx]
    0xff, 0xc9, // dec ecx
    0x74, 0x32, // je 0xb0
    0x66, 0x41, 0x0f, 0x38, 0xdc, 0xc0, // aesenc xmm0,xmm8
    0x66, 0x41, 0x0f, 0x38, 0xdc, 0xc8, // aesenc xmm1,xmm8
    0x66, 0x41, 0x0f, 0x38, 0xdc, 0xd0, // aesenc xmm2,xmm8
    0x66, 0x41, 0x0f, 0x38, 0xdc, 0xd8, // aesenc xmm3,xmm8
    0x66, 0x41, 0x0f, 0x38, 0xdc, 0xe0, // aesenc xmm4,xmm8
    0x66, 0x41, 0x0f, 0x38, 0xdc, 0xe8, // aesenc xmm5,xmm8
    0x66, 0x41, 0x0f, 0x38, 0xdc, 0xf0, // aesenc xmm6,xmm8
    0x66, 0x41, 0x0f, 0x38, 0xdc, 0xf8, // aesenc xmm7,xmm8
    0xeb, 0xc2, // jmp 0x72
    0x66, 0x41, 0x0f, 0x38, 0xdd, 0xc0, // aesenclast xmm0,xmm8
    0x66, 0x41, 0x0f, 0x38, 0xdd, 0xc8, // aesenclast xmm1,xmm8
    0x66, 0x41, 0x0f, 0x38, 0xdd, 0xd0, // aesenclast xmm2,xmm8
    0x66, 0x41, 0x0f, 0x38, 0xdd, 0xd8, // aesenclast xmm3,xmm8
    0x66, 0x41, 0x0f, 0x38, 0xdd, 0xe0, // aesenclast xmm4,xmm8
    0x66, 0x41, 0x0f, 0x38, 0xdd, 0xe8, // aesenclast xmm5,xmm8
    0x66, 0x41, 0x0f, 0x38, 0xdd, 0xf0, // aesenclast xmm6,xmm8
    0x66, 0x41, 0x0f, 0x38, 0xdd, 0xf8, // aesenclast xmm7,xmm8
    0x0f, 0x11, 0x00, // movups XMMWORD PTR [rax],xmm0
    0x0f, 0x11, 0x48, 0x10, // movups XMMWORD PTR [rax+0x10],xmm1
    0x0f, 0x11, 0x50, 0x20, // movups XMMWORD PTR [rax+0x20],xmm2
    0x0f, 0x11, 0x58, 0x30, // movups XMMWORD PTR [rax+0x30],xmm3
    0x0f, 0x11, 0x60, 0x40, // movups XMMWORD PTR [rax+0x40],xmm4
    0x0f, 0x11, 0x68, 0x50, // movups XMMWORD PTR [rax+0x50],xmm5
    0x0f, 0x11, 0x70, 0x60, // movups XMMWORD PTR [rax+0x60],xmm6
    0x0f, 0x11, 0x78, 0x70, // movups XMMWORD PTR [rax+0x70],xmm7
    0x0f, 0x10, 0x14, 0x24, // movups xmm2,XMMWORD PTR [rsp]
    0x0f, 0x10, 0x5c, 0x24, 0x10, // movups xmm3,XMMWORD PTR [rsp+0x10]
    0x0f, 0x10, 0x64, 0x24, 0x20, // movups xmm4,XMMWORD PTR [rsp+0x20]
    0x0f, 0x10, 0x6c, 0x24, 0x30, // movups xmm5,XMMWORD PTR [rsp+0x30]
    0x0f, 0x10, 0x74, 0x24, 0x40, // movups xmm6,XMMWORD PTR [rsp+0x40]
    0x0f, 0x10, 0x7c, 0x24, 0x50, // movups xmm7,XMMWORD PTR [rsp+0x50]
    0x44, 0x0f, 0x10, 0x44, 0x24, 0x60, // movups xmm8,XMMWORD PTR [rsp+0x60]
    0x48, 0x83, 0xc4, 0x70, // add rsp,0x70
];

/// The code of AES-GCM for more blocks: the state at `rax`, the blocks at
/// `rdx`, and their number in `rcx`. The state has the code so far, the number
/// to multiply with, and the order that turns the bytes of a block around. The
/// method is that of S. Gueron and M. Kounavis, *Intel Carry-Less
/// Multiplication Instruction and its Usage for Computing the GCM Mode*.
#[rustfmt::skip]
const GCM_BLOCKS: [u8; 384] = [
    0x48, 0x81, 0xec, 0x80, 0x00, 0x00, 0x00, // sub rsp,0x80
    0x0f, 0x11, 0x14, 0x24, // movups XMMWORD PTR [rsp],xmm2
    0x0f, 0x11, 0x5c, 0x24, 0x10, // movups XMMWORD PTR [rsp+0x10],xmm3
    0x0f, 0x11, 0x64, 0x24, 0x20, // movups XMMWORD PTR [rsp+0x20],xmm4
    0x0f, 0x11, 0x6c, 0x24, 0x30, // movups XMMWORD PTR [rsp+0x30],xmm5
    0x0f, 0x11, 0x74, 0x24, 0x40, // movups XMMWORD PTR [rsp+0x40],xmm6
    0x0f, 0x11, 0x7c, 0x24, 0x50, // movups XMMWORD PTR [rsp+0x50],xmm7
    0x44, 0x0f, 0x11, 0x44, 0x24, 0x60, // movups XMMWORD PTR [rsp+0x60],xmm8
    0x44, 0x0f, 0x11, 0x4c, 0x24, 0x70, // movups XMMWORD PTR [rsp+0x70],xmm9
    0x0f, 0x10, 0x00, // movups xmm0,XMMWORD PTR [rax]
    0x0f, 0x10, 0x48, 0x10, // movups xmm1,XMMWORD PTR [rax+0x10]
    0x0f, 0x10, 0x68, 0x20, // movups xmm5,XMMWORD PTR [rax+0x20]
    0x0f, 0x10, 0x12, // movups xmm2,XMMWORD PTR [rdx]
    0x66, 0x0f, 0x38, 0x00, 0xd5, // pshufb xmm2,xmm5
    0x66, 0x0f, 0xef, 0xc2, // pxor xmm0,xmm2
    0x66, 0x0f, 0x6f, 0xd8, // movdqa xmm3,xmm0
    0x66, 0x0f, 0x3a, 0x44, 0xd9, 0x00, // pclmullqlqdq xmm3,xmm1
    0x66, 0x0f, 0x6f, 0xe0, // movdqa xmm4,xmm0
    0x66, 0x0f, 0x3a, 0x44, 0xe1, 0x10, // pclmullqhqdq xmm4,xmm1
    0x66, 0x0f, 0x6f, 0xf0, // movdqa xmm6,xmm0
    0x66, 0x0f, 0x3a, 0x44, 0xf1, 0x01, // pclmulhqlqdq xmm6,xmm1
    0x66, 0x0f, 0x6f, 0xf8, // movdqa xmm7,xmm0
    0x66, 0x0f, 0x3a, 0x44, 0xf9, 0x11, // pclmulhqhqdq xmm7,xmm1
    0x66, 0x0f, 0xef, 0xe6, // pxor xmm4,xmm6
    0x66, 0x0f, 0x6f, 0xf4, // movdqa xmm6,xmm4
    0x66, 0x0f, 0x73, 0xde, 0x08, // psrldq xmm6,0x8
    0x66, 0x0f, 0x73, 0xfc, 0x08, // pslldq xmm4,0x8
    0x66, 0x0f, 0xef, 0xdc, // pxor xmm3,xmm4
    0x66, 0x0f, 0xef, 0xfe, // pxor xmm7,xmm6
    0x66, 0x44, 0x0f, 0x6f, 0xc3, // movdqa xmm8,xmm3
    0x66, 0x44, 0x0f, 0x6f, 0xcf, // movdqa xmm9,xmm7
    0x66, 0x0f, 0x72, 0xf3, 0x01, // pslld xmm3,0x1
    0x66, 0x0f, 0x72, 0xf7, 0x01, // pslld xmm7,0x1
    0x66, 0x41, 0x0f, 0x72, 0xd0, 0x1f, // psrld xmm8,0x1f
    0x66, 0x41, 0x0f, 0x72, 0xd1, 0x1f, // psrld xmm9,0x1f
    0x66, 0x41, 0x0f, 0x6f, 0xd0, // movdqa xmm2,xmm8
    0x66, 0x41, 0x0f, 0x73, 0xf9, 0x04, // pslldq xmm9,0x4
    0x66, 0x41, 0x0f, 0x73, 0xf8, 0x04, // pslldq xmm8,0x4
    0x66, 0x0f, 0x73, 0xda, 0x0c, // psrldq xmm2,0xc
    0x66, 0x41, 0x0f, 0xeb, 0xd8, // por xmm3,xmm8
    0x66, 0x41, 0x0f, 0xeb, 0xf9, // por xmm7,xmm9
    0x66, 0x0f, 0xeb, 0xfa, // por xmm7,xmm2
    0x66, 0x44, 0x0f, 0x6f, 0xc3, // movdqa xmm8,xmm3
    0x66, 0x44, 0x0f, 0x6f, 0xcb, // movdqa xmm9,xmm3
    0x66, 0x0f, 0x6f, 0xd3, // movdqa xmm2,xmm3
    0x66, 0x41, 0x0f, 0x72, 0xf0, 0x1f, // pslld xmm8,0x1f
    0x66, 0x41, 0x0f, 0x72, 0xf1, 0x1e, // pslld xmm9,0x1e
    0x66, 0x0f, 0x72, 0xf2, 0x19, // pslld xmm2,0x19
    0x66, 0x45, 0x0f, 0xef, 0xc1, // pxor xmm8,xmm9
    0x66, 0x44, 0x0f, 0xef, 0xc2, // pxor xmm8,xmm2
    0x66, 0x45, 0x0f, 0x6f, 0xc8, // movdqa xmm9,xmm8
    0x66, 0x41, 0x0f, 0x73, 0xf8, 0x0c, // pslldq xmm8,0xc
    0x66, 0x41, 0x0f, 0x73, 0xd9, 0x04, // psrldq xmm9,0x4
    0x66, 0x41, 0x0f, 0xef, 0xd8, // pxor xmm3,xmm8
    0x66, 0x0f, 0x6f, 0xd3, // movdqa xmm2,xmm3
    0x66, 0x0f, 0x6f, 0xe3, // movdqa xmm4,xmm3
    0x66, 0x0f, 0x6f, 0xf3, // movdqa xmm6,xmm3
    0x66, 0x0f, 0x72, 0xd2, 0x01, // psrld xmm2,0x1
    0x66, 0x0f, 0x72, 0xd4, 0x02, // psrld xmm4,0x2
    0x66, 0x0f, 0x72, 0xd6, 0x07, // psrld xmm6,0x7
    0x66, 0x0f, 0xef, 0xd4, // pxor xmm2,xmm4
    0x66, 0x0f, 0xef, 0xd6, // pxor xmm2,xmm6
    0x66, 0x41, 0x0f, 0xef, 0xd1, // pxor xmm2,xmm9
    0x66, 0x0f, 0xef, 0xda, // pxor xmm3,xmm2
    0x66, 0x0f, 0xef, 0xfb, // pxor xmm7,xmm3
    0x66, 0x0f, 0x6f, 0xc7, // movdqa xmm0,xmm7
    0x48, 0x83, 0xc2, 0x10, // add rdx,0x10
    0x48, 0xff, 0xc9, // dec rcx
    0x0f, 0x85, 0xee, 0xfe, 0xff, 0xff, // jne 0x3b
    0x0f, 0x11, 0x00, // movups XMMWORD PTR [rax],xmm0
    0x0f, 0x10, 0x14, 0x24, // movups xmm2,XMMWORD PTR [rsp]
    0x0f, 0x10, 0x5c, 0x24, 0x10, // movups xmm3,XMMWORD PTR [rsp+0x10]
    0x0f, 0x10, 0x64, 0x24, 0x20, // movups xmm4,XMMWORD PTR [rsp+0x20]
    0x0f, 0x10, 0x6c, 0x24, 0x30, // movups xmm5,XMMWORD PTR [rsp+0x30]
    0x0f, 0x10, 0x74, 0x24, 0x40, // movups xmm6,XMMWORD PTR [rsp+0x40]
    0x0f, 0x10, 0x7c, 0x24, 0x50, // movups xmm7,XMMWORD PTR [rsp+0x50]
    0x44, 0x0f, 0x10, 0x44, 0x24, 0x60, // movups xmm8,XMMWORD PTR [rsp+0x60]
    0x44, 0x0f, 0x10, 0x4c, 0x24, 0x70, // movups xmm9,XMMWORD PTR [rsp+0x70]
    0x48, 0x81, 0xc4, 0x80, 0x00, 0x00, 0x00, // add rsp,0x80
];
