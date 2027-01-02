//! Calls of the functions that have no body in the standard library: those
//! of `std/sys`, and the operators of the scalar types.

use crate::ir::*;
use crate::layout::{Layout, is_wide};
use crate::lower::{Loc, Lower, Stop, func_id};
use base::idx::Idx;
use mono::Builtin;
use sir::{Arg, BinOp, ValueId};
use std::rc::Rc;
use types::{ConstVal, Scalar, Ty, TyKind, pool};

/// The operator that a function of a number type or of a trait stands for.
pub(crate) fn operator(name: &str) -> Option<BinOp> {
    Some(match name {
        "Eq.eq" => BinOp::Eq,
        "Add.add" => BinOp::Add,
        "Sub.sub" => BinOp::Sub,
        "Mul.mul" => BinOp::Mul,
        "Div.div" => BinOp::Div,
        "Rem.rem" => BinOp::Rem,
        _ => match name.split_once('.')?.1 {
            "wrapping_add" => BinOp::WrapAdd,
            "wrapping_sub" => BinOp::WrapSub,
            "wrapping_mul" => BinOp::WrapMul,
            _ => return None,
        },
    })
}

/// The number of a float type of 8 or 16 bits in `std/runtime/floats.tsr`.
pub(crate) fn small_float(s: Scalar) -> Option<u64> {
    Some(match s {
        Scalar::Float16 => 0,
        Scalar::BFloat16 => 1,
        Scalar::F8E4M3 => 2,
        Scalar::F8E5M2 => 3,
        _ => return None,
    })
}

/// What an access does, for `checked_access` of `std/runtime/check.tsr`.
const READS: u64 = 0;
const WRITES: u64 = 1;
const CHANGES: u64 = 2;
/// Is added when the address has to be a multiple of the size.
const ALIGNED: u64 = 4;

/// The name of the `sys.Order` of an atomic operation or a fence.
fn order_of(db: &db::Db, b: &Builtin) -> Rc<str> {
    match b.targs.last().map(|t| pool(db).kind(*t)) {
        Some(TyKind::Value(ConstVal::Variant(name, _))) => name,
        _ => "Sequential".into(),
    }
}

impl Lower<'_, '_, '_> {
    /// With `--sys-check`, looks at an access to a value of the type of `b`.
    fn check_one(&mut self, b: &Builtin, at: Val, how: u64) -> Result<(), Stop> {
        let one_step = !matches!(&*b.name, "read_at" | "write_at" | "vector_at" | "vector_to");
        let size = self.layout(b.targs[0])?.size;
        let size = self.num(Kind::I64, size as u64);
        self.check_access(at, size, if one_step { how + ALIGNED } else { how })
    }

    fn check_access(&mut self, at: Val, size: Val, how: u64) -> Result<(), Stop> {
        if !self.cx.m.sys_check || self.src.code.name.starts_with(mono::CHECKED) {
            return Ok(());
        }
        let how = self.num(Kind::I64, how);
        self.helper("checked_access", None, vec![at, size, how])
    }

    pub(crate) fn builtin(
        &mut self,
        sir: &sir::Function,
        b: &Builtin,
        args: &[Arg],
        r: ValueId,
    ) -> Result<Loc, Stop> {
        if b.self_ty == Ty::NEVER || &*b.name == mono::NO_SYSTEM {
            // There is no value to call it on, so nothing comes here. Or `link`
            // refuses a program that could come here.
            self.end(Term::Unreachable);
            self.cur = self.pad();
            return self.place_for(sir, r);
        }
        if &*b.name == comptime::instance::NO_CHECK {
            return self.place_for(sir, r);
        }
        if &*b.name == "interrupt_entry" {
            return self.interrupt_entry(args);
        }
        let mut given = Vec::new();
        for a in args {
            given.push(self.given(sir, a)?);
        }
        let scalar = match pool(self.cx.m.db).kind(b.self_ty) {
            TyKind::Scalar(s) => Some(s),
            _ => None,
        };
        if let Some(s) = scalar.filter(|s| is_wide(*s)) {
            if let Some(loc) = self.wide_method(sir, &b.name, s, &given, r)? {
                return Ok(loc);
            }
            return self.refuse(format!("the built-in function `{}`", b.name));
        }
        if let Some(s) = scalar {
            if let Some(loc) = self.of_scalar(&b.name, s, &given, sir, r)? {
                return Ok(loc);
            }
            return self.refuse(format!("the built-in function `{}`", b.name));
        }
        if let ("number_fits" | "number_as", &[x]) = (&*b.name, &given[..]) {
            let (from, to) = (self.scalar_ty(b.targs[0])?, self.scalar_ty(b.targs[1])?);
            return match &*b.name {
                "number_fits" => Ok(Loc::Val(self.number_fits(from, to, x)?)),
                _ => self.number_as(sir, from, to, x, r),
            };
        }
        if let Some(s) = b.targs.first().and_then(|t| self.wide_ty(*t))
            && let Some(loc) = self.wide_function(sir, &b.name, s, &given, r)?
        {
            return Ok(loc);
        }
        let first = |l: &mut Self| l.layout(b.targs.first().copied().unwrap_or(Ty::ERROR));
        match (&*b.name, &given[..]) {
            ("volatile_read_at", [Loc::Val(at)]) => {
                self.check_one(b, *at, READS)?;
                self.load_now(sir.values[r].ty, *at)
            }
            ("read_at", [Loc::Val(at)]) => {
                self.check_one(b, *at, READS)?;
                self.load(sir.values[r].ty, Addr::Val(*at, 0))
            }
            ("write_at" | "volatile_write_at", [Loc::Val(at), x]) => {
                self.check_one(b, *at, WRITES)?;
                self.store(b.targs[0], Addr::Val(*at, 0), *x)?;
                Ok(Loc::None)
            }
            ("copy_bytes", [Loc::Val(to), Loc::Val(from), Loc::Val(n)]) => {
                self.check_access(*from, *n, READS)?;
                self.check_access(*to, *n, WRITES)?;
                self.emit(Inst::Move(*to, *from, *n));
                Ok(Loc::None)
            }
            ("bits_of", [x]) => {
                let from = first(self)?;
                let at = self.in_memory(&from, *x);
                self.load(sir.values[r].ty, at)
            }
            ("set_bits", [Loc::Mem(at), bits]) => {
                self.store(b.targs[1], *at, *bits)?;
                Ok(Loc::None)
            }
            ("forget", _) => Ok(Loc::None),
            (
                "vector_at" | "vector_to" | "vector_from" | "vector_spread" | "vector_of_one"
                | "vector_of_two" | "vector_bits",
                _,
            ) => self.vector(sir, b, &given, r),
            ("square_root", [Loc::Val(x)]) => Ok(Loc::Val(self.conv(Conv::Root, Kind::F64, *x))),
            ("duration_times" | "duration_over", [Loc::Val(d), n]) => {
                let times = self.num(Kind::I8, (&*b.name == "duration_times") as u64);
                let s = self.scalar_ty(b.targs[0])?;
                let wide = match *n {
                    Loc::Mem(at) => Some(at),
                    Loc::Val(n) if s == Scalar::UInt64 => {
                        let zero = self.num(Kind::I64, 0);
                        Some(self.halves(n, zero))
                    }
                    _ => None,
                };
                if let Some(at) = wide {
                    let signed = self.num(Kind::I8, (s == Scalar::Int128) as u64);
                    let (at, v) = (self.address(at), self.val(Kind::I64));
                    self.helper("scale_wide", Some(v), vec![*d, at, signed, times])?;
                    return Ok(Loc::Val(v));
                }
                let Loc::Val(n) = n else {
                    return self.refuse("a duration times something else than a number");
                };
                let (name, n) = self.any_number(s, *n, ["scale_int", "scale_float"])?;
                let v = self.val(Kind::I64);
                self.helper(name, Some(v), vec![*d, n, times])?;
                Ok(Loc::Val(v))
            }
            ("duration_ratio", [Loc::Val(x), Loc::Val(y)]) => {
                let x = self.conv(Conv::IntToFloat, Kind::F64, *x);
                let y = self.conv(Conv::IntToFloat, Kind::F64, *y);
                Ok(Loc::Val(self.bin(Bin::DivF, Kind::F64, x, y)))
            }
            ("format_text", [x, Loc::Mem(shown), Loc::Mem(spec)]) => {
                let (x, shown, spec) = (*x, self.address(*shown), self.address(*spec));
                let mut args = vec![shown, spec];
                let name = match (pool(self.cx.m.db).kind(b.targs[0]), x) {
                    (TyKind::Scalar(s), Loc::Val(x)) if s.is_float() => {
                        args.insert(0, self.as_f64(s, x)?);
                        "format_float"
                    }
                    (TyKind::Scalar(s), Loc::Val(x)) if s.is_integer() => {
                        let k = self.kind(s)?;
                        let x = match k {
                            Kind::I64 => x,
                            _ => self.conv(Conv::ExtendU, Kind::I64, x),
                        };
                        args.insert(0, x);
                        "format_int"
                    }
                    _ => "format_other",
                };
                let Some(id) = self.cx.p.helpers.get(name).copied() else {
                    return self.refuse("the built-in function `format_text`");
                };
                self.call_with(sir, Callee::Func(func_id(id)), args, r)
            }
            ("destroys", _) => {
                let any = self.drop_id(b.targs[0])?.is_some();
                Ok(Loc::Val(self.num(Kind::I8, any as u64)))
            }
            ("step_of", _) => Ok(Loc::Val(match self.step_fn(b.targs[0])? {
                Some(f) => self.symbol(Symbol::Func(f)),
                None => self.num(Kind::I64, 0),
            })),
            ("call_at", [Loc::Val(f), Loc::Val(at), Loc::Val(list)]) => {
                self.call(None, Callee::Addr(*f), vec![*at, *list]);
                Ok(Loc::None)
            }
            ("scalar_less", [Loc::Val(x), Loc::Val(y)]) => {
                let s = self.scalar_ty(b.targs[0])?;
                Ok(Loc::Val(self.binary(BinOp::Lt, s, *x, *y)?))
            }
            ("scalar_next", [Loc::Val(x), Loc::Val(up)]) => {
                let s = self.scalar_ty(b.targs[0])?;
                Ok(Loc::Val(self.next_scalar(s, *x, *up)?))
            }
            ("this_frame", _) => {
                let v = self.val(Kind::I64);
                self.emit(Inst::Frame(v));
                Ok(Loc::Val(v))
            }
            ("call_table", _) => Ok(Loc::Val(self.symbol(Symbol::Calls))),
            ("switch_stack", [Loc::Val(from), Loc::Val(to)]) => {
                let code = self.symbol(Symbol::Switch);
                self.call(None, Callee::Addr(code), vec![*from, *to]);
                Ok(Loc::None)
            }
            ("start_thread", [Loc::Val(flags), Loc::Val(stack), Loc::Val(locals)]) => {
                let code = self.symbol(Symbol::Thread);
                let v = self.val(Kind::I64);
                self.call(Some(v), Callee::Addr(code), vec![*flags, *stack, *locals]);
                Ok(Loc::Val(v))
            }
            ("stack_limit", _) => {
                let v = self.val(Kind::I64);
                self.emit(Inst::Local(v, 0));
                Ok(Loc::Val(v))
            }
            ("land_at", [Loc::Val(frame), Loc::Val(to)]) => {
                self.end(Term::Land(*frame, *to));
                // Nothing comes here.
                self.cur = self.pad();
                Ok(Loc::None)
            }
            ("catching", [Loc::Mem(f)]) => {
                let ty = sir.values[r].ty;
                let (layout, to) = (self.layout(ty)?, self.place_for(sir, r)?);
                let (Loc::Mem(at), Some((k, all))) = (to, &layout.variants) else {
                    return self.refuse("the result of `isolate`");
                };
                // `some` is case 0, and `none` case 1.
                let value = types::shape::variants(self.cx.m.db, ty)
                    .and_then(|v| v[0].1.first().copied())
                    .unwrap_or(Ty::ERROR);
                let (inside, start) = (self.layout(value)?, at.plus(all[0][0]));
                let result = match inside.scalar {
                    Some(s) => {
                        let k = self.kind(s)?;
                        Loc::Val(self.val(k))
                    }
                    None if inside.is_empty() => Loc::None,
                    None => Loc::Mem(start),
                };
                let (pad, done) = (self.pad(), self.pad());
                (self.unwind, self.catching) = (Some(pad), true);
                self.call_value(*f, result, Vec::new())?;
                (self.unwind, self.catching) = (None, false);
                if let Loc::Val(v) = result {
                    self.emit(Inst::Store(start, v));
                }
                for (n, block) in [(0, self.cur), (1, pad)] {
                    self.cur = block;
                    let tag = self.num(*k, n);
                    self.emit(Inst::Store(at, tag));
                    self.end(Term::Goto(done, Vec::new()));
                }
                self.cur = done;
                Ok(to)
            }
            ("size_of", _) => {
                let n = first(self)?.size;
                Ok(Loc::Val(self.num(Kind::I64, n as u64)))
            }
            ("align_of", _) => {
                let n = first(self)?.align;
                Ok(Loc::Val(self.num(Kind::I64, n as u64)))
            }
            ("static_of", _) => {
                let l = first(self)?;
                let align = match b.targs.last().map(|t| pool(self.cx.m.db).kind(*t)) {
                    Some(TyKind::Value(ConstVal::Int(n))) => l.align.max(n as u32),
                    _ => l.align,
                };
                let checked = self.cx.m.sys_check;
                let room = match checked {
                    // The bytes behind it belong to nobody.
                    true => Layout::of(l.size.next_multiple_of(8) + 32, align.max(8)),
                    false => Layout::of(l.size, align),
                };
                let id = self.cx.static_of(b.targs[0], &room);
                let v = self.val(Kind::I64);
                self.emit(Inst::Symbol(v, Symbol::Static(id)));
                if checked {
                    let size = self.num(Kind::I64, l.size as u64);
                    self.helper("checked_static", None, vec![v, size])?;
                }
                Ok(Loc::Val(v))
            }
            ("local_of", _) => {
                let l = first(self)?;
                let start = self.cx.local_of(b.targs[0], &l);
                let v = self.val(Kind::I64);
                self.emit(Inst::Local(v, start));
                Ok(Loc::Val(v))
            }
            ("atomic_load", [Loc::Val(at), ..]) => {
                self.check_one(b, *at, READS)?;
                let l = first(self)?;
                if l.scalar.is_some() {
                    // Each load of the processor is one step.
                    return self.load_now(sir.values[r].ty, *at);
                }
                let at = Addr::Val(*at, 0);
                // Puts 0 in memory if 0 is there.
                let found = self.zeros(&l);
                self.emit(Inst::CompareWide(at, found, found));
                Ok(Loc::Mem(found))
            }
            ("atomic_store", [Loc::Val(at), Loc::Val(x), ..]) => {
                self.check_one(b, *at, WRITES)?;
                // The processor keeps the order of what it writes. Only a read
                // that comes later could be done first.
                if *order_of(self.cx.m.db, b) != *"Sequential" {
                    self.emit(Inst::Store(Addr::Val(*at, 0), *x));
                    return Ok(Loc::None);
                }
                let old = self.val(self.f.vals[*x]);
                self.emit(Inst::Swap(old, Addr::Val(*at, 0), *x));
                Ok(Loc::None)
            }
            ("atomic_swap" | "atomic_add", [Loc::Val(at), Loc::Val(x), ..]) => {
                self.check_one(b, *at, CHANGES)?;
                self.cx.shares |= !self.src.code.std;
                let (old, at) = (self.val(self.f.vals[*x]), Addr::Val(*at, 0));
                self.emit(match &*b.name {
                    "atomic_swap" => Inst::Swap(old, at, *x),
                    _ => Inst::Fetch(old, at, *x),
                });
                Ok(Loc::Val(old))
            }
            ("atomic_compare_swap", [Loc::Val(at), Loc::Val(expected), Loc::Val(new), ..]) => {
                self.check_one(b, *at, CHANGES)?;
                self.cx.shares |= !self.src.code.std;
                let to = self.val(self.f.vals[*new]);
                self.emit(Inst::Compare {
                    to,
                    at: Addr::Val(*at, 0),
                    expected: *expected,
                    new: *new,
                });
                Ok(Loc::Val(to))
            }
            ("atomic_compare_swap", [Loc::Val(at), Loc::Mem(expected), Loc::Mem(new), ..]) => {
                self.check_one(b, *at, CHANGES)?;
                self.cx.shares |= !self.src.code.std;
                let l = first(self)?;
                let found = self.slot(&l);
                self.emit(Inst::Copy(found, *expected, l.size));
                self.emit(Inst::CompareWide(Addr::Val(*at, 0), found, *new));
                Ok(Loc::Mem(found))
            }
            // Nothing here changes the order of the instructions, and the
            // processor keeps it, except for a read after a write.
            ("fence", _) => {
                if *order_of(self.cx.m.db, b) == *"Sequential" {
                    self.emit(Inst::Fence);
                }
                Ok(Loc::None)
            }
            ("compiler_fence", _) => Ok(Loc::None),
            (
                "read_port" | "write_port" | "read_control" | "write_control" | "read_msr"
                | "write_msr" | "cpuid_to" | "aes_blocks" | "gcm_blocks" | "crc32c_of"
                | "load_gdt_at" | "load_idt_at" | "load_segments" | "load_task" | "forget_page"
                | "interrupts_off" | "interrupts_on" | "wait_for_interrupt",
                _,
            ) => self.special(sir, b, &given, r),
            ("take_memory", [Loc::Val(size)]) => {
                let at = self.val(Kind::I64);
                self.helper("allocate", Some(at), vec![*size])?;
                Ok(Loc::Val(at))
            }
            ("return_memory", [Loc::Val(at), Loc::Val(size)]) => {
                self.helper("free", None, vec![*at, *size])?;
                Ok(Loc::None)
            }
            ("address_of" | "place_of", [Loc::Mem(at)]) => Ok(Loc::Val(self.address(*at))),
            // A value without bytes. No access uses the address.
            ("address_of", _) => Ok(Loc::Val(self.num(Kind::I64, 0))),
            ("syscall", [.., args]) => {
                let numbers = b.targs.iter().map(|t| match pool(self.cx.m.db).kind(*t) {
                    TyKind::Value(ConstVal::Int(n)) => u32::try_from(n).ok(),
                    _ => None,
                });
                let [Some(k), Some(n)] = numbers.collect::<Vec<_>>()[..] else {
                    return self.refuse("a system call without a number");
                };
                let mut all = Vec::new();
                // An empty array has no place.
                for i in 0..k {
                    let Loc::Mem(at) = args else {
                        return self.refuse("the arguments of this system call");
                    };
                    let v = self.val(Kind::I64);
                    self.emit(Inst::Load(v, at.plus(i * 8)));
                    all.push(v);
                }
                let v = self.val(Kind::I64);
                self.emit(Inst::Syscall(v, n, all));
                Ok(Loc::Val(v))
            }
            ("has_c", _) => {
                let any = !self.cx.p.c_fns.is_empty();
                Ok(Loc::Val(self.num(Kind::I8, any as u64)))
            }
            ("c_names" | "c_table" | "c_thread", _) if self.cx.p.c_fns.is_empty() => {
                Ok(Loc::Val(self.num(Kind::I64, 0)))
            }
            ("c_thread", _) => Ok(Loc::Val(self.symbol(Symbol::CThread))),
            ("halt", _) => {
                let code = self.symbol(Symbol::Halt);
                self.call(None, Callee::Addr(code), Vec::new());
                self.end(Term::Unreachable);
                self.cur = self.pad();
                Ok(Loc::None)
            }
            ("code_start", _) => {
                let n = self.cx.m.bare.as_ref().map_or(0, |b| b.code_start());
                Ok(Loc::Val(self.num(Kind::I64, n)))
            }
            ("first_stack", _) if self.cx.m.bare.is_some() => Ok(Loc::Val(
                self.symbol(Symbol::Static(StaticId::from_usize(0))),
            )),
            // Without a function that supplies them, `link` refuses a program
            // that comes here.
            ("more_pages", _) => {
                self.end(Term::Unreachable);
                self.cur = self.pad();
                self.place_for(sir, r)
            }
            ("on_signal", _) => Ok(Loc::Val(self.symbol(Symbol::Signal))),
            ("call_here", [Loc::Val(f), Loc::Val(a), Loc::Val(b)]) => {
                let v = self.val(Kind::I64);
                let code = self.symbol(Symbol::CallHere);
                self.call(Some(v), Callee::Addr(code), vec![*f, *a, *b]);
                Ok(Loc::Val(v))
            }
            ("run_c", [Loc::Val(block), Loc::Val(f), Loc::Val(size)]) => {
                if !self.cx.p.c_fns.is_empty() {
                    self.run_c(*block, *f, *size)?;
                }
                Ok(Loc::None)
            }
            ("c_names", _) => Ok(Loc::Val(self.symbol(Symbol::Names))),
            ("c_table", _) => Ok(Loc::Val(self.symbol(Symbol::Import(0)))),
            ("call_c", [.., Loc::Mem(at)]) => {
                if self.cx.p.c_fns.is_empty() {
                    // Nothing comes here.
                    return Ok(Loc::Val(self.num(Kind::I64, 0)));
                }
                let numbers = b.targs.iter().map(|t| match pool(self.cx.m.db).kind(*t) {
                    TyKind::Value(ConstVal::Int(n)) => Some(n),
                    _ => None,
                });
                let [Some(k), Some(n)] = numbers.collect::<Vec<_>>()[..] else {
                    return self.refuse("a call of C without a number");
                };
                let Some(name) = crate::interop::runtime_function(n) else {
                    return self.refuse("a C function that the runtime doesn't call");
                };
                let mut all = Vec::new();
                for i in 0..k as u32 {
                    let v = self.val(Kind::I64);
                    self.emit(Inst::Load(v, at.plus(i * 8)));
                    all.push(v);
                }
                let v = self.call_c(name, &all, Some(Kind::I64), false)?;
                Ok(v.map_or(Loc::None, Loc::Val))
            }
            _ => self.refuse(format!("the built-in function `{}`", b.name)),
        }
    }

    /// The entry of the function whose name is the argument, which the checker
    /// has looked at. As a value, the name is a closure that only calls the
    /// function.
    fn interrupt_entry(&mut self, args: &[Arg]) -> Result<Loc, Stop> {
        let funcs = &self.cx.p.funcs;
        let func = |c: &mono::Called| match c {
            mono::Called::Func(id) => Some(*id),
            _ => None,
        };
        let value = match args {
            [Arg::Lend(v) | Arg::Own(v)] => self.src.calls.get(v).and_then(func),
            _ => None,
        };
        let Some(id) = value.and_then(|v| funcs[v].calls.values().find_map(func)) else {
            return self.refuse("the entry of a function without a name");
        };
        let has_code = funcs[id].code.f.params == 2;
        let entry = Symbol::Interrupt(func_id(id), has_code);
        Ok(Loc::Val(self.symbol(entry)))
    }

    /// A function that is one instruction of the processor.
    fn special(
        &mut self,
        sir: &sir::Function,
        b: &Builtin,
        given: &[Loc],
        r: ValueId,
    ) -> Result<Loc, Stop> {
        let register = b
            .targs
            .last()
            .and_then(|t| match pool(self.cx.m.db).kind(*t) {
                TyKind::Value(ConstVal::Int(n)) => u8::try_from(n).ok(),
                _ => None,
            });
        let what = match (&*b.name, register) {
            ("read_port", _) => Special::PortRead,
            ("write_port", _) => Special::PortWrite,
            ("read_control", Some(n)) => Special::ReadControl(n),
            ("write_control", Some(n)) => Special::WriteControl(n),
            ("read_msr", _) => Special::ReadMsr,
            ("write_msr", _) => Special::WriteMsr,
            ("cpuid_to", _) => Special::Cpuid,
            ("aes_blocks", _) => Special::AesBlocks,
            ("gcm_blocks", _) => Special::GcmBlocks,
            ("crc32c_of", _) => Special::Crc,
            ("load_gdt_at", _) => Special::LoadGdt,
            ("load_idt_at", _) => Special::LoadIdt,
            ("load_segments", _) => Special::LoadSegments,
            ("load_task", _) => Special::LoadTask,
            ("forget_page", _) => Special::ForgetPage,
            ("interrupts_off", _) => Special::InterruptsOff,
            ("interrupts_on", _) => Special::InterruptsOn,
            ("wait_for_interrupt", _) => Special::Wait,
            _ => return self.refuse(format!("the built-in function `{}`", b.name)),
        };
        // The number of a register isn't a value here.
        let args = given.iter().rev().take(what.args()).rev();
        let args = args.filter_map(|a| match a {
            Loc::Val(v) => Some(*v),
            _ => None,
        });
        let args: Vec<Val> = args.collect();
        let to = match what.has_result() {
            true => {
                let s = self.scalar_ty(sir.values[r].ty)?;
                let k = self.kind(s)?;
                Some(self.val(k))
            }
            false => None,
        };
        self.emit(Inst::Special(what, to, args));
        Ok(to.map_or(Loc::None, Loc::Val))
    }

    /// A vector of two numbers, the first one in the lower half.
    fn pair(&mut self, low: Val, high: Val) -> Val {
        let a = self.val(Kind::V128);
        self.emit(Inst::ToVector(a, low));
        let b = if low == high { a } else { self.val(Kind::V128) };
        if b != a {
            self.emit(Inst::ToVector(b, high));
        }
        let both = self.val(Kind::V128);
        let punpcklqdq = Vector {
            code: 0x66_0f_6c,
            part: None,
        };
        self.emit(Inst::Vector(punpcklqdq, both, vec![a, b]));
        both
    }

    /// An operation with vectors, for 16 bytes after the other.
    fn vector(
        &mut self,
        sir: &sir::Function,
        b: &Builtin,
        given: &[Loc],
        r: ValueId,
    ) -> Result<Loc, Stop> {
        let number = |l: &Self, n: usize| match pool(l.cx.m.db).kind(b.targs[n]) {
            TyKind::Value(ConstVal::Int(n)) => i64::try_from(n).ok(),
            _ => None,
        };
        let refused = || format!("the built-in function `{}`", b.name);
        if let ("vector_at", [Loc::Val(at)]) = (&*b.name, given) {
            self.check_one(b, *at, READS)?;
            let l = self.layout(sir.values[r].ty)?;
            let to = self.slot(&l);
            for n in 0..l.size / 16 {
                let v = self.val(Kind::V128);
                self.emit(Inst::Load(v, Addr::Val(*at, 16 * n as i32)));
                self.emit(Inst::Store(to.plus(16 * n), v));
            }
            return Ok(Loc::Mem(to));
        }
        if &*b.name == "vector_from" {
            let [Loc::Val(x)] = given else {
                return self.refuse(refused());
            };
            let l = self.layout(sir.values[r].ty)?;
            let to = self.slot(&l);
            let v = self.pair(*x, *x);
            for n in 0..l.size / 16 {
                self.emit(Inst::Store(to.plus(16 * n), v));
            }
            return Ok(Loc::Mem(to));
        }
        if let ("vector_to", [Loc::Val(at), Loc::Mem(from)]) = (&*b.name, given) {
            self.check_one(b, *at, WRITES)?;
            for n in 0..self.layout(b.targs[0])?.size / 16 {
                let v = self.val(Kind::V128);
                self.emit(Inst::Load(v, from.plus(16 * n)));
                self.emit(Inst::Store(Addr::Val(*at, 16 * n as i32), v));
            }
            return Ok(Loc::None);
        }
        if let ("vector_spread", [_, Loc::Val(bits)]) = (&*b.name, given) {
            let Some(lanes) = number(self, b.targs.len() - 1) else {
                return self.refuse(refused());
            };
            let l = self.layout(sir.values[r].ty)?;
            let to = self.slot(&l);
            let mut words = Vec::new();
            for n in 0..l.size / 8 {
                let by = self.num(Kind::I64, n as u64 * lanes as u64);
                let there = self.bin(Bin::ShrU, Kind::I64, *bits, by);
                let mask = self.num(Kind::I64, (1 << lanes) - 1);
                let these = self.bin(Bin::And, Kind::I64, there, mask);
                // A 1 in each lane.
                let ones = (0..lanes).fold(0, |all, i| all | 1u64 << (i * 64 / lanes));
                let ones = self.num(Kind::I64, ones);
                words.push(self.bin(Bin::Mul, Kind::I64, these, ones));
            }
            for (n, two) in words.as_chunks::<2>().0.iter().enumerate() {
                let v = self.pair(two[0], two[1]);
                self.emit(Inst::Store(to.plus(16 * n as u32), v));
            }
            return Ok(Loc::Mem(to));
        }
        // The numbers that are known during compilation come after the types.
        let last = b.targs.len();
        let (Some(code), Some(part)) = (number(self, last - 2), number(self, last - 1)) else {
            return self.refuse(refused());
        };
        let to_bits = &*b.name == "vector_bits";
        let what = Vector {
            code: code as u32,
            part: u8::try_from(part).ok().filter(|_| !to_bits),
        };
        let mut from = Vec::new();
        for g in &given[2..] {
            let Loc::Mem(at) = g else {
                return self.refuse(refused());
            };
            from.push(*at);
        }
        let pieces = self.layout(b.targs[0])?.size / 16;
        let read = |l: &mut Self, n: u32| {
            let mut args = Vec::new();
            for at in &from {
                let v = l.val(Kind::V128);
                l.emit(Inst::Load(v, at.plus(16 * n)));
                args.push(v);
            }
            args
        };
        if to_bits {
            let mut all = self.num(Kind::I64, 0);
            for n in 0..pieces {
                let args = read(self, n);
                let bits = self.val(Kind::I64);
                self.emit(Inst::Vector(what, bits, args));
                let lanes = part as u64;
                let mask = self.num(Kind::I64, (1 << lanes) - 1);
                let these = self.bin(Bin::And, Kind::I64, bits, mask);
                let by = self.num(Kind::I64, lanes * n as u64);
                let there = self.bin(Bin::Shl, Kind::I64, these, by);
                all = self.bin(Bin::Or, Kind::I64, all, there);
            }
            return Ok(Loc::Val(all));
        }
        let l = self.layout(sir.values[r].ty)?;
        let to = self.slot(&l);
        for n in 0..pieces {
            let args = read(self, n);
            let v = self.val(Kind::V128);
            self.emit(Inst::Vector(what, v, args));
            self.emit(Inst::Store(to.plus(16 * n), v));
        }
        Ok(Loc::Mem(to))
    }

    /// Memory of the function for a value of 16 bytes that are 0.
    fn zeros(&mut self, l: &Rc<Layout>) -> Addr {
        let (at, zero) = (self.slot(l), self.num(Kind::I64, 0));
        self.emit(Inst::Store(at, zero));
        self.emit(Inst::Store(at.plus(8), zero));
        at
    }

    /// A float of the type `s` as a `Float`. It is exact.
    pub(crate) fn as_f64(&mut self, s: Scalar, x: Val) -> Result<Val, Stop> {
        let Some(n) = small_float(s) else {
            return Ok(match s {
                Scalar::Float32 => self.conv(Conv::Float, Kind::F64, x),
                _ => x,
            });
        };
        let bits = self.conv(Conv::ExtendU, Kind::I64, x);
        let (n, v) = (self.num(Kind::I64, n), self.val(Kind::F64));
        self.helper("grow_float", Some(v), vec![bits, n])?;
        Ok(v)
    }

    /// The nearest float of the type `s`.
    pub(crate) fn round_f64(&mut self, s: Scalar, x: Val) -> Result<Val, Stop> {
        let Some(n) = small_float(s) else {
            return Ok(match s {
                Scalar::Float32 => self.conv(Conv::Float, Kind::F32, x),
                _ => x,
            });
        };
        let (n, v) = (self.num(Kind::I64, n), self.val(Kind::I64));
        self.helper("shrink_float", Some(v), vec![x, n])?;
        let k = self.kind(s)?;
        Ok(self.narrow(k, v))
    }

    /// A number as an `Int` or a `Float`, and which of two functions takes
    /// it.
    fn any_number(
        &mut self,
        s: Scalar,
        x: Val,
        names: [&'static str; 2],
    ) -> Result<(&'static str, Val), Stop> {
        if s.is_float() {
            return Ok((names[1], self.as_f64(s, x)?));
        }
        let k = self.kind(s)?;
        Ok((names[0], self.widen(s, k, x)))
    }

    /// `x + 1` if `up` is 1, and `x - 1` if it is 0. There are no
    /// characters from D800 to DFFF.
    fn next_scalar(&mut self, s: Scalar, x: Val, up: Val) -> Result<Val, Stop> {
        let k = self.kind(s)?;
        let up = match k {
            Kind::I8 => up,
            _ => self.conv(Conv::ExtendU, k, up),
        };
        let one = self.num(k, 1);
        let twice = self.bin(Bin::Add, k, up, up);
        let by = self.bin(Bin::Sub, k, twice, one);
        let next = self.bin(Bin::Add, k, x, by);
        if s != Scalar::Char {
            return Ok(next);
        }
        let mut out = next;
        for (wrong, by) in [(0xd800, 0x800), (0xdfff, -0x800i64 as u64)] {
            let wrong = self.num(k, wrong);
            let is = self.cmp(Cmp::Eq, false, next, wrong);
            let is = self.conv(Conv::ExtendU, k, is);
            let by = self.num(k, by & 0xffff_ffff);
            let by = self.bin(Bin::Mul, k, is, by);
            out = self.bin(Bin::Add, k, out, by);
        }
        Ok(out)
    }

    /// An argument as a value; the place itself for a `mut` one.
    pub(crate) fn given(&mut self, sir: &sir::Function, a: &Arg) -> Result<Loc, Stop> {
        match a {
            Arg::Own(v) | Arg::Lend(v) => self.loc(*v),
            Arg::Read(p) => {
                let ty = self.place_ty(sir, p)?;
                let (layout, at) = (self.layout(ty)?, self.place(sir, p)?);
                match layout.scalar {
                    Some(_) => self.load(ty, at),
                    None if layout.is_empty() => Ok(Loc::None),
                    None => Ok(Loc::Mem(at)),
                }
            }
            Arg::Mut(p) => Ok(Loc::Mem(self.place(sir, p)?)),
            Arg::ReadAs(p, to) => {
                let (from, at) = (self.place_ty(sir, p)?, self.place(sir, p)?);
                Ok(Loc::Mem(self.lent_as(from, *to, at)?))
            }
        }
    }

    /// Where the bytes of a value are, after a value in a register is
    /// written to memory.
    pub(crate) fn in_memory(&mut self, layout: &Rc<Layout>, x: Loc) -> Addr {
        match x {
            Loc::Mem(at) => at,
            Loc::Val(v) => {
                let at = self.slot(layout);
                self.emit(Inst::Store(at, v));
                at
            }
            Loc::None => self.slot(layout),
        }
    }

    fn of_scalar(
        &mut self,
        name: &str,
        s: Scalar,
        given: &[Loc],
        sir: &sir::Function,
        r: ValueId,
    ) -> Result<Option<Loc>, Stop> {
        let vals: Vec<Val> = given
            .iter()
            .filter_map(|l| match l {
                Loc::Val(v) => Some(*v),
                _ => None,
            })
            .collect();
        if let ("Hash.hash", [x, Loc::Mem(hasher)]) = (name, given) {
            let hasher = self.address(*hasher);
            self.hash_scalar(s, *x, hasher)?;
            return Ok(Some(Loc::None));
        }
        if let (Some(op), [a, b]) = (operator(name), &vals[..]) {
            return Ok(Some(Loc::Val(self.binary(op, s, *a, *b)?)));
        }
        let method = name.split_once('.').map_or(name, |n| n.1);
        if let Some(loc) = self.int_method(method, s, &vals, sir, r)? {
            return Ok(Some(loc));
        }
        Ok(Some(match (name, &vals[..]) {
            ("Copy.copy", [a]) => Loc::Val(*a),
            ("Neg.neg", [a]) => Loc::Val(self.unary(sir::UnOp::Neg, s, *a)?),
            ("Default.default", []) => {
                let k = self.kind(s)?;
                Loc::Val(self.num(k, 0))
            }
            ("Duration.as_nanos", [a]) => Loc::Val(*a),
            ("Ord.cmp", [a, b]) => {
                // 0 for `Less`, 1 for `Equal`, 2 for `Greater`.
                let mut ge = self.binary(BinOp::Ge, s, *a, *b)?;
                let mut gt = self.binary(BinOp::Gt, s, *a, *b)?;
                if s.is_float() {
                    // `NaN` comes after every number, and is equal to itself.
                    let nan = self.binary(BinOp::Ne, s, *a, *a)?;
                    let number = self.binary(BinOp::Eq, s, *b, *b)?;
                    let after = self.bin(Bin::And, Kind::I8, nan, number);
                    ge = self.bin(Bin::Or, Kind::I8, ge, nan);
                    gt = self.bin(Bin::Or, Kind::I8, gt, after);
                }
                let tag = self.bin(Bin::Add, Kind::I8, ge, gt);
                let to = self.place_for(sir, r)?;
                self.store(sir.values[r].ty, to_mem(to), Loc::Val(tag))?;
                to
            }
            (_, [a]) if matches!(method, "show" | "debug" | "to_str") => {
                if s.is_float() {
                    // A smaller one is exact as a `Float32`.
                    let x = self.as_f64(s, *a)?;
                    let single = self.num(Kind::I8, (s != Scalar::Float64) as u64);
                    let Some(id) = self.cx.p.helpers.get("show_float").copied() else {
                        return Ok(None);
                    };
                    let to = Callee::Func(func_id(id));
                    return Ok(Some(self.call_with(sir, to, vec![x, single], r)?));
                }
                let quoted = s == Scalar::Char && method == "debug";
                let shows = if quoted {
                    Some("quote_char")
                } else {
                    mono::shows(s)
                };
                let helper = shows.and_then(|n| self.cx.p.helpers.get(n));
                let Some(id) = helper.copied() else {
                    return Ok(None);
                };
                let a = match s {
                    Scalar::Bool | Scalar::Char => *a,
                    _ => {
                        let k = self.kind(s)?;
                        self.widen(s, k, *a)
                    }
                };
                self.call_with(sir, Callee::Func(func_id(id)), vec![a], r)?
            }
            _ => return Ok(None),
        }))
    }

    /// The methods of the integer types on their bits, and those that say
    /// whether the result fits.
    fn int_method(
        &mut self,
        name: &str,
        s: Scalar,
        vals: &[Val],
        sir: &sir::Function,
        r: ValueId,
    ) -> Result<Option<Loc>, Stop> {
        if s.is_float() {
            return Ok(None);
        }
        let k = self.kind(s)?;
        let checked = match name {
            "checked_add" => Some(Checked::Add),
            "checked_sub" => Some(Checked::Sub),
            "checked_mul" => Some(Checked::Mul),
            _ => None,
        };
        if let (Some(op), [a, b]) = (checked, vals) {
            let ty = sir.values[r].ty;
            let (layout, to) = (self.layout(ty)?, self.place_for(sir, r)?);
            let (Loc::Mem(at), Some((tag, all))) = (to, &layout.variants) else {
                return Ok(None);
            };
            let (fail, done, v) = (self.pad(), self.pad(), self.val(k));
            self.emit(Inst::Checked {
                op,
                signed: comptime::builtin::num::limits(s).0 < 0,
                to: v,
                a: *a,
                b: *b,
                fail,
            });
            self.emit(Inst::Store(at.plus(all[0][0]), v));
            // `some` is case 0, and `none` case 1.
            for (n, block) in [(0, self.cur), (1, fail)] {
                self.cur = block;
                let n = self.num(*tag, n);
                self.emit(Inst::Store(at, n));
                self.end(Term::Goto(done, Vec::new()));
            }
            self.cur = done;
            return Ok(Some(to));
        }
        let v = match (name, vals) {
            ("mul_high", [a, b]) => self.bin(Bin::MulHigh, k, *a, *b),
            ("rotate_left" | "rotate_right", [a, n]) if k.size() >= 4 => {
                let n = self.narrow(k, *n);
                let left = name == "rotate_left";
                self.bin(if left { Bin::Rotl } else { Bin::Rotr }, k, *a, n)
            }
            ("rotate_left" | "rotate_right", [a, n]) => {
                let bits = k.size() as u64 * 8;
                let mask = self.num(Kind::I64, bits - 1);
                let zero = self.num(Kind::I64, 0);
                let back = self.bin(Bin::Sub, Kind::I64, zero, *n);
                let (left, right) = match name {
                    "rotate_left" => (*n, back),
                    _ => (back, *n),
                };
                let part = |l: &mut Self, op: Bin, n: Val| {
                    let n = l.bin(Bin::And, Kind::I64, n, mask);
                    let n = l.narrow(k, n);
                    l.bin(op, k, *a, n)
                };
                let (x, y) = (part(self, Bin::Shl, left), part(self, Bin::ShrU, right));
                self.bin(Bin::Or, k, x, y)
            }
            _ => return Ok(None),
        };
        Ok(Some(Loc::Val(v)))
    }

    /// Mixes a scalar into the state of a hasher, like the interpreter does.
    fn hash_scalar(&mut self, s: Scalar, x: Loc, hasher: Val) -> Result<(), Stop> {
        let Loc::Val(x) = x else {
            return self.refuse("the hash of a value without bytes");
        };
        if s.is_float() {
            return self.refuse("the hash of a float");
        }
        let k = self.kind(s)?;
        if s == Scalar::Bool {
            let x = self.conv(Conv::ExtendU, Kind::I64, x);
            return self.helper("feed_word", None, vec![hasher, x]);
        }
        let x = self.widen(s, k, x);
        self.helper("feed_word", None, vec![hasher, x])
    }

    /// Calls a function with arguments that are ready.
    pub(crate) fn call_with(
        &mut self,
        sir: &sir::Function,
        to: Callee,
        args: Vec<Val>,
        r: ValueId,
    ) -> Result<Loc, Stop> {
        let result = self.place_for(sir, r)?;
        self.call_into(result, to, args);
        Ok(result)
    }

    /// A call whose result goes to `result`.
    pub(crate) fn call_into(&mut self, result: Loc, to: Callee, args: Vec<Val>) {
        let mut given = Vec::new();
        if let Loc::Mem(at) = result {
            given.push(self.address(at));
        }
        given.extend(args);
        let v = match result {
            Loc::Val(v) => Some(v),
            _ => None,
        };
        self.call(v, to, given);
    }
}

pub(crate) fn to_mem(l: Loc) -> Addr {
    match l {
        Loc::Mem(at) => at,
        Loc::Val(v) => Addr::Val(v, 0),
        Loc::None => unreachable!("a variant has a tag"),
    }
}
