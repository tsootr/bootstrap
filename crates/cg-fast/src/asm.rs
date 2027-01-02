//! The encoding of the x86-64 instructions that the code generator uses.

/// A register for whole numbers and addresses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Reg(pub u8);

pub const RAX: Reg = Reg(0);
pub const RCX: Reg = Reg(1);
pub const RDX: Reg = Reg(2);
pub const RBX: Reg = Reg(3);
pub const RSP: Reg = Reg(4);
pub const RBP: Reg = Reg(5);
pub const RSI: Reg = Reg(6);
pub const RDI: Reg = Reg(7);
pub const R8: Reg = Reg(8);
pub const R9: Reg = Reg(9);
pub const R10: Reg = Reg(10);
pub const R11: Reg = Reg(11);
pub const R12: Reg = Reg(12);
pub const R13: Reg = Reg(13);
pub const R14: Reg = Reg(14);
pub const R15: Reg = Reg(15);

/// A register for floats.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Xmm(pub u8);

/// Memory: a register and an offset.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Mem(pub Reg, pub i32);

/// Conditions, as the processor numbers them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cond {
    Overflow = 0,
    Below = 2,
    AboveEqual = 3,
    Equal = 4,
    NotEqual = 5,
    BelowEqual = 6,
    Above = 7,
    Parity = 10,
    NoParity = 11,
    Less = 12,
    GreaterEqual = 13,
    LessEqual = 14,
    Greater = 15,
}

impl Cond {
    /// The condition that holds when this one doesn't.
    pub fn opposite(self) -> Cond {
        match self {
            Cond::Overflow => unreachable!("nothing jumps when there is no overflow"),
            Cond::Below => Cond::AboveEqual,
            Cond::AboveEqual => Cond::Below,
            Cond::Equal => Cond::NotEqual,
            Cond::NotEqual => Cond::Equal,
            Cond::BelowEqual => Cond::Above,
            Cond::Above => Cond::BelowEqual,
            Cond::Parity => Cond::NoParity,
            Cond::NoParity => Cond::Parity,
            Cond::Less => Cond::GreaterEqual,
            Cond::GreaterEqual => Cond::Less,
            Cond::LessEqual => Cond::Greater,
            Cond::Greater => Cond::LessEqual,
        }
    }
}

/// Operations on two registers of one size.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Alu {
    Add = 0x00,
    Or = 0x08,
    And = 0x20,
    Sub = 0x28,
    Xor = 0x30,
    Cmp = 0x38,
    Test = 0x84,
    Mov = 0x88,
}

/// Operations on one register, with `rax` and `rdx`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum One {
    Mul = 4,
    Imul = 5,
    Div = 6,
    Idiv = 7,
}

/// Shifts by `cl`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shift {
    Rol = 0,
    Ror = 1,
    Shl = 4,
    Shr = 5,
    Sar = 7,
}

/// Operations on floats.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sse {
    Add = 0x58,
    Mul = 0x59,
    Sub = 0x5c,
    Div = 0x5e,
}

/// The second operand of an instruction.
#[derive(Clone, Copy)]
enum Rm {
    Reg(u8),
    Mem(Mem),
}

#[derive(Clone, Debug, Default)]
pub struct Asm {
    pub code: Vec<u8>,
    /// Where it leaves the function.
    pub leaves: Vec<usize>,
}

impl Asm {
    /// Prefixes, the opcode, and the operands `reg` and `rm`. `size` is that
    /// of the operation in bytes. `low` says that `reg` or `rm` is the low
    /// byte of a register, which needs a prefix for `rsi` and `rdi`.
    fn op(&mut self, prefix: Option<u8>, size: u32, low: bool, code: &[u8], reg: u8, rm: Rm) {
        if size == 2 {
            self.code.push(0x66);
        }
        self.code.extend(prefix);
        let base = match rm {
            Rm::Reg(r) => r,
            Rm::Mem(m) => m.0.0,
        };
        let rex = 0x40 | ((size == 8) as u8) << 3 | (reg >> 3) << 2 | base >> 3;
        if rex != 0x40 || low {
            self.code.push(rex);
        }
        self.code.extend(code);
        let reg = (reg & 7) << 3;
        match rm {
            Rm::Reg(r) => self.code.push(0xc0 | reg | r & 7),
            Rm::Mem(Mem(base, n)) => {
                let b = base.0 & 7;
                // An offset of 0 from `rbp` or `r13` has no short form.
                let wide = match i8::try_from(n) {
                    Ok(0) if b != 5 => 0x00,
                    Ok(_) => 0x40,
                    Err(_) => 0x80,
                };
                self.code.push(wide | reg | b);
                if b == 4 {
                    self.code.push(0x24);
                }
                match wide {
                    0x00 => {}
                    0x40 => self.code.push(n as u8),
                    _ => self.code.extend(n.to_le_bytes()),
                }
            }
        }
    }

    pub fn alu(&mut self, op: Alu, size: u32, to: Reg, from: Reg) {
        let code = op as u8 | (size > 1) as u8;
        self.op(None, size, size == 1, &[code], from.0, Rm::Reg(to.0));
    }

    /// The same with a constant, whose sign is extended to the size. Not for two
    /// bytes, nor for `test` and `mov`.
    pub fn alu_imm(&mut self, op: Alu, size: u32, to: Reg, n: i32) {
        let (reg, rm) = (op as u8 >> 3, Rm::Reg(to.0));
        match i8::try_from(n) {
            Ok(n) => {
                let code = if size > 1 { 0x83 } else { 0x80 };
                self.op(None, size, size == 1, &[code], reg, rm);
                self.code.push(n as u8);
            }
            Err(_) => {
                self.op(None, size, false, &[0x81], reg, rm);
                self.code.extend(n.to_le_bytes());
            }
        }
    }

    /// The low 32 or 64 bits of a product with a constant.
    pub fn imul_imm(&mut self, size: u32, to: Reg, from: Reg, n: i32) {
        let rm = Rm::Reg(from.0);
        match i8::try_from(n) {
            Ok(n) => {
                self.op(None, size, false, &[0x6b], to.0, rm);
                self.code.push(n as u8);
            }
            Err(_) => {
                self.op(None, size, false, &[0x69], to.0, rm);
                self.code.extend(n.to_le_bytes());
            }
        }
    }

    /// Writes a constant of 1, 4 or 8 bytes to memory. Its sign is extended.
    pub fn store_imm(&mut self, size: u32, to: Mem, n: i32) {
        let code = 0xc6 | (size > 1) as u8;
        self.op(None, size, false, &[code], 0, Rm::Mem(to));
        match size {
            1 => self.code.push(n as u8),
            _ => self.code.extend(n.to_le_bytes()),
        }
    }

    /// Copies a whole register.
    pub fn mov(&mut self, to: Reg, from: Reg) {
        if to != from {
            self.alu(Alu::Mov, 8, to, from);
        }
    }

    /// The low 32 or 64 bits of a product.
    pub fn imul(&mut self, size: u32, to: Reg, from: Reg) {
        self.op(None, size, false, &[0x0f, 0xaf], to.0, Rm::Reg(from.0));
    }

    /// `rdx:rax = rax * r`, or the quotient in `rax` and the rest in `rdx`.
    /// With one byte, `ax` holds the product.
    pub fn one(&mut self, op: One, size: u32, r: Reg) {
        let code = 0xf6 | (size > 1) as u8;
        self.op(None, size, size == 1, &[code], op as u8, Rm::Reg(r.0));
    }

    pub fn shift(&mut self, op: Shift, size: u32, r: Reg) {
        self.op(None, size, false, &[0xd3], op as u8, Rm::Reg(r.0));
    }

    /// A shift by a constant, for 32 or 64 bits.
    pub fn shift_imm(&mut self, op: Shift, size: u32, r: Reg, n: u8) {
        if n > 0 {
            self.op(None, size, false, &[0xc1], op as u8, Rm::Reg(r.0));
            self.code.push(n);
        }
    }

    /// Copies the sign of `rax` to all of `rdx`, for 32 or 64 bits.
    pub fn sign(&mut self, size: u32) {
        if size == 8 {
            self.code.push(0x48);
        }
        self.code.push(0x99);
    }

    pub fn imm(&mut self, to: Reg, n: u64) {
        if n == 0 {
            self.alu(Alu::Xor, 4, to, to);
        } else if n <= u32::MAX as u64 {
            // Clears the upper half.
            if to.0 > 7 {
                self.code.push(0x41);
            }
            self.code.push(0xb8 | to.0 & 7);
            self.code.extend((n as u32).to_le_bytes());
        } else if let Ok(n) = i32::try_from(n as i64) {
            self.op(None, 8, false, &[0xc7], 0, Rm::Reg(to.0));
            self.code.extend(n.to_le_bytes());
        } else {
            self.code.push(0x48 | to.0 >> 3);
            self.code.push(0xb8 | to.0 & 7);
            self.code.extend(n.to_le_bytes());
        }
    }

    /// `rsp = rbp + n`, with four bytes for `n` at the end.
    pub fn frame_end(&mut self, n: i32) {
        self.code.extend([0x48, 0x8d, 0xa5]);
        self.code.extend(n.to_le_bytes());
    }

    /// `r += n`. Changes no register but `r`.
    pub fn add_imm(&mut self, r: Reg, n: i32) {
        self.op(None, 8, false, &[0x81], 0, Rm::Reg(r.0));
        self.code.extend(n.to_le_bytes());
    }

    /// `to`, all 64 bits, from the low `size` bytes of `from`.
    pub fn extend(&mut self, signed: bool, size: u32, to: Reg, from: Reg) {
        let rm = Rm::Reg(from.0);
        match (signed, size) {
            (true, 1) => self.op(None, 8, true, &[0x0f, 0xbe], to.0, rm),
            (true, 2) => self.op(None, 8, false, &[0x0f, 0xbf], to.0, rm),
            (true, 4) => self.op(None, 8, false, &[0x63], to.0, rm),
            (false, 1) => self.op(None, 4, true, &[0x0f, 0xb6], to.0, rm),
            (false, 2) => self.op(None, 4, false, &[0x0f, 0xb7], to.0, rm),
            (false, 4) => self.alu(Alu::Mov, 4, to, from),
            _ => self.mov(to, from),
        }
    }

    /// Reads `size` bytes; the rest of the register becomes 0.
    pub fn load(&mut self, size: u32, to: Reg, from: Mem) {
        let rm = Rm::Mem(from);
        match size {
            1 => self.op(None, 4, false, &[0x0f, 0xb6], to.0, rm),
            2 => self.op(None, 4, false, &[0x0f, 0xb7], to.0, rm),
            n => self.op(None, n, false, &[0x8b], to.0, rm),
        }
    }

    pub fn store(&mut self, size: u32, to: Mem, from: Reg) {
        let code = 0x88 | (size > 1) as u8;
        self.op(None, size, size == 1, &[code], from.0, Rm::Mem(to));
    }

    pub fn lea(&mut self, to: Reg, m: Mem) {
        self.op(None, 8, false, &[0x8d], to.0, Rm::Mem(m));
    }

    /// The address of something at a distance still to be written; returns
    /// where the four bytes are.
    pub fn lea_far(&mut self, to: Reg) -> usize {
        let rex = 0x48 | (to.0 >> 3) << 2;
        self.code.extend([rex, 0x8d, (to.0 & 7) << 3 | 5]);
        self.rel()
    }

    /// Compares `r` with the eight bytes at the start of the memory of the
    /// thread, to which `gs` points: `fs` belongs to the C library.
    pub fn compare_local(&mut self, r: Reg) {
        self.local(0x3b, r, 0);
    }

    /// Compares `r` with eight bytes at a distance still to be written; returns
    /// where the four bytes are.
    pub fn compare_far(&mut self, r: Reg) -> usize {
        let rex = 0x48 | (r.0 >> 3) << 2;
        self.code.extend([rex, 0x3b, (r.0 & 7) << 3 | 5]);
        self.rel()
    }

    /// Reads eight bytes from the memory of the thread.
    pub fn load_local(&mut self, to: Reg, n: i32) {
        self.local(0x8b, to, n);
    }

    fn local(&mut self, code: u8, r: Reg, n: i32) {
        let rex = 0x48 | (r.0 >> 3) << 2;
        self.code
            .extend([0x65, rex, code, (r.0 & 7) << 3 | 4, 0x25]);
        self.code.extend(n.to_le_bytes());
    }

    /// The next instruction is one step for all processors.
    pub fn lock(&mut self) {
        self.code.push(0xf0);
    }

    /// `mfence`.
    pub fn fence(&mut self) {
        self.code.extend([0x0f, 0xae, 0xf0]);
    }

    /// Exchanges `r` and memory, always in one step.
    pub fn swap(&mut self, size: u32, at: Mem, r: Reg) {
        let code = 0x86 | (size > 1) as u8;
        self.op(None, size, size == 1 && r.0 > 3, &[code], r.0, Rm::Mem(at));
    }

    /// Adds `r` to memory, and leaves the old value in `r`.
    pub fn swap_add(&mut self, size: u32, at: Mem, r: Reg) {
        let code = 0xc0 | (size > 1) as u8;
        self.op(
            None,
            size,
            size == 1 && r.0 > 3,
            &[0x0f, code],
            r.0,
            Rm::Mem(at),
        );
    }

    /// Puts `r` in memory if `rax` is there. `rax` becomes the old value.
    pub fn compare_swap(&mut self, size: u32, at: Mem, r: Reg) {
        let code = 0xb0 | (size > 1) as u8;
        self.op(
            None,
            size,
            size == 1 && r.0 > 3,
            &[0x0f, code],
            r.0,
            Rm::Mem(at),
        );
    }

    /// Puts `rcx:rbx` in memory if `rdx:rax` is there. `rdx:rax` becomes the
    /// old value.
    pub fn compare_swap_wide(&mut self, at: Mem) {
        self.op(None, 8, false, &[0x0f, 0xc7], 1, Rm::Mem(at));
    }

    fn rel(&mut self) -> usize {
        let at = self.code.len();
        self.code.extend([0; 4]);
        at
    }

    pub fn push(&mut self, r: Reg) {
        if r.0 > 7 {
            self.code.push(0x41);
        }
        self.code.push(0x50 | r.0 & 7);
    }

    pub fn push_mem(&mut self, m: Mem) {
        self.op(None, 4, false, &[0xff], 6, Rm::Mem(m));
    }

    pub fn pop_mem(&mut self, m: Mem) {
        self.op(None, 4, false, &[0x8f], 0, Rm::Mem(m));
    }

    /// The low byte of `r` becomes 0 or 1.
    pub fn set(&mut self, c: Cond, r: Reg) {
        self.op(None, 1, true, &[0x0f, 0x90 | c as u8], 0, Rm::Reg(r.0));
    }

    /// A jump whose distance is still to be written; returns where.
    pub fn jump(&mut self) -> usize {
        self.code.push(0xe9);
        self.rel()
    }

    pub fn jump_if(&mut self, c: Cond) -> usize {
        self.code.extend([0x0f, 0x80 | c as u8]);
        self.rel()
    }

    pub fn call(&mut self) -> usize {
        self.code.push(0xe8);
        self.rel()
    }

    /// Clears the bits of `r` that aren't in `n`.
    pub fn and_imm(&mut self, r: Reg, n: i32) {
        self.op(None, 8, false, &[0x81], 4, Rm::Reg(r.0));
        self.code.extend(n.to_le_bytes());
    }

    pub fn call_reg(&mut self, r: Reg) {
        self.op(None, 4, false, &[0xff], 2, Rm::Reg(r.0));
    }

    pub fn jump_reg(&mut self, r: Reg) {
        self.op(None, 4, false, &[0xff], 4, Rm::Reg(r.0));
    }

    /// `mov rsp, rbp; pop rbp; ret`.
    pub fn leave(&mut self) {
        self.leaves.push(self.code.len());
        self.code.extend([0xc9, 0xc3]);
    }

    pub fn syscall(&mut self) {
        self.code.extend([0x0f, 0x05]);
    }

    /// Stops the program.
    pub fn stop(&mut self) {
        self.code.extend([0x0f, 0x0b]);
    }

    /// Copies `rcx` bytes from `rsi` to `rdi`.
    pub fn copy_bytes(&mut self) {
        self.code.extend([0xf3, 0xa4]);
    }

    // ---- What a process can't do ------------------------------------------------

    /// Reads `size` bytes into `rax` from the port in `dx`, or writes them.
    pub fn port(&mut self, write: bool, size: u32) {
        if size == 2 {
            self.code.push(0x66);
        }
        self.code.push(0xec | (write as u8) << 1 | (size > 1) as u8);
    }

    /// Copies a control register to `rax`, or `rax` to it.
    pub fn control(&mut self, write: bool, n: u8) {
        let code = [0x0f, 0x20 | (write as u8) << 1];
        self.op(None, 4, false, &code, n, Rm::Reg(RAX.0));
    }

    /// `rax` becomes the register whose number is in `ecx`.
    pub fn read_msr(&mut self) {
        // rdmsr; shl rdx, 32; or rax, rdx
        self.code.extend([0x0f, 0x32, 0x48, 0xc1, 0xe2, 32]);
        self.alu(Alu::Or, 8, RAX, RDX);
    }

    pub fn write_msr(&mut self) {
        // shr rdx, 32; wrmsr
        self.mov(RDX, RAX);
        self.code.extend([0x48, 0xc1, 0xea, 32, 0x0f, 0x30]);
    }

    pub fn cpuid(&mut self) {
        self.code.extend([0x0f, 0xa2]);
    }

    /// Loads the table of segments, or that of interrupts.
    pub fn load_table(&mut self, interrupts: bool, from: Mem) {
        let reg = 2 | interrupts as u8;
        self.op(None, 4, false, &[0x0f, 0x01], reg, Rm::Mem(from));
    }

    /// `cs` becomes `code`; `ds`, `es` and `ss` become `data`. Changes `rax`.
    pub fn load_segments(&mut self, code: Reg, data: Reg) {
        for segment in [3, 0, 2] {
            self.op(None, 4, false, &[0x8e], segment, Rm::Reg(data.0));
        }
        // Only a far return can change `cs`: it takes the address behind
        // itself and the segment from the stack.
        self.push(code);
        let at = self.lea_far(RAX);
        self.push(RAX);
        self.code.extend([0x48, 0xcb]);
        let distance = (self.code.len() - at - 4) as i32;
        self.code[at..at + 4].copy_from_slice(&distance.to_le_bytes());
    }

    pub fn load_task(&mut self, r: Reg) {
        self.op(None, 4, false, &[0x0f, 0x00], 3, Rm::Reg(r.0));
    }

    pub fn forget_page(&mut self, at: Mem) {
        self.op(None, 4, false, &[0x0f, 0x01], 7, Rm::Mem(at));
    }

    /// `rax` becomes 1 if interrupts were on, or else 0.
    pub fn interrupts_off(&mut self) {
        // pushfq; pop rax; cli; shr eax, 9; and eax, 1
        self.code
            .extend([0x9c, 0x58, 0xfa, 0xc1, 0xe8, 9, 0x83, 0xe0, 1]);
    }

    pub fn interrupts_on(&mut self) {
        self.code.push(0xfb);
    }

    /// Pushes eight bytes that are 0.
    pub fn push_zero(&mut self) {
        self.code.extend([0x6a, 0]);
    }

    /// Copies go upwards from here on, as compiled code expects.
    pub fn copy_upwards(&mut self) {
        self.code.push(0xfc);
    }

    /// Reads or writes a whole register for floats.
    pub fn whole_float(&mut self, write: bool, r: Xmm, m: Mem) {
        self.op(None, 4, false, &[0x0f, 0x10 | write as u8], r.0, Rm::Mem(m));
    }

    /// Reads or writes the register that says how floats are rounded.
    pub fn float_rules(&mut self, write: bool, m: Mem) {
        self.op(None, 4, false, &[0x0f, 0xae], 2 | write as u8, Rm::Mem(m));
    }

    /// Goes back from an interrupt, with `rbp` as at the start of the frame
    /// and an error code above it.
    pub fn end_interrupt(&mut self) {
        self.code.push(0xc9);
        self.add_imm(RSP, 8);
        self.code.extend([0x48, 0xcf]);
    }

    /// Stops the processor until an interrupt comes.
    pub fn halt(&mut self) {
        self.code.push(0xf4);
    }

    // ---- Floats ---------------------------------------------------------------

    fn scalar(size: u32) -> Option<u8> {
        match size {
            4 => Some(0xf3),
            8 => Some(0xf2),
            // All 16 bytes.
            _ => None,
        }
    }

    pub fn sse(&mut self, op: Sse, size: u32, to: Xmm, from: Xmm) {
        let code = [0x0f, op as u8];
        self.op(Self::scalar(size), 4, false, &code, to.0, Rm::Reg(from.0));
    }

    /// Copies a whole register.
    pub fn movf(&mut self, to: Xmm, from: Xmm) {
        if to != from {
            self.op(None, 4, false, &[0x0f, 0x28], to.0, Rm::Reg(from.0));
        }
    }

    pub fn load_float(&mut self, size: u32, to: Xmm, from: Mem) {
        self.op(
            Self::scalar(size),
            4,
            false,
            &[0x0f, 0x10],
            to.0,
            Rm::Mem(from),
        );
    }

    pub fn store_float(&mut self, size: u32, to: Mem, from: Xmm) {
        self.op(
            Self::scalar(size),
            4,
            false,
            &[0x0f, 0x11],
            from.0,
            Rm::Mem(to),
        );
    }

    /// The bits of a whole register.
    pub fn bits(&mut self, to: Xmm, from: Reg) {
        self.op(Some(0x66), 8, false, &[0x0f, 0x6e], to.0, Rm::Reg(from.0));
    }

    /// Compares; the carry and parity flags say how.
    pub fn compare(&mut self, size: u32, a: Xmm, b: Xmm) {
        let prefix = (size == 8).then_some(0x66);
        self.op(prefix, 4, false, &[0x0f, 0x2e], a.0, Rm::Reg(b.0));
    }

    /// From a 64-bit number to a float of `size` bytes.
    pub fn int_to_float(&mut self, size: u32, to: Xmm, from: Reg) {
        self.op(
            Self::scalar(size),
            8,
            false,
            &[0x0f, 0x2a],
            to.0,
            Rm::Reg(from.0),
        );
    }

    /// From a float of `size` bytes to a 64-bit number, towards zero.
    pub fn float_to_int(&mut self, size: u32, to: Reg, from: Xmm) {
        self.op(
            Self::scalar(size),
            8,
            false,
            &[0x0f, 0x2c],
            to.0,
            Rm::Reg(from.0),
        );
    }

    /// From a float of `size` bytes to the other size.
    pub fn float_to_float(&mut self, size: u32, to: Xmm, from: Xmm) {
        self.op(
            Self::scalar(size),
            4,
            false,
            &[0x0f, 0x5a],
            to.0,
            Rm::Reg(from.0),
        );
    }

    /// An operation with vectors. `reg` is a register for floats or for whole
    /// numbers.
    pub fn vector(&mut self, what: lir::Vector, reg: u8, from: Xmm) {
        let all = what.code.to_be_bytes();
        let Some(first) = all.iter().position(|b| *b != 0) else {
            // A branch that never runs: the type has no such instruction.
            return;
        };
        let (prefix, code) = match all[first] {
            0x0f => (None, &all[first..]),
            p => (Some(p), &all[first + 1..]),
        };
        self.op(prefix, 4, false, code, reg, Rm::Reg(from.0));
        self.code.extend(what.part);
    }

    /// The square root.
    pub fn root(&mut self, size: u32, to: Xmm, from: Xmm) {
        let code = &[0x0f, 0x51];
        self.op(Self::scalar(size), 4, false, code, to.0, Rm::Reg(from.0));
    }
}
