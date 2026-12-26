//! Calls of C functions (`docs/internals/specs/lir.md`, calling C).

use crate::ir::*;
use crate::lower::{Lower, Stop};
use types::Ty;
use types::interop::{CParam, CResult};
use types::signature::{ItemSignature, SigKind};

/// What a call of C needs is in one block of memory: the whole numbers for
/// its registers, the floats, and then what goes on the stack. The results
/// take the places of the first number and the first float.
const FLOATS: u32 = INTS * 8;
const STACK: u32 = FLOATS + 64;
const INTS: u32 = 6;
const MOST_FLOATS: u32 = 8;

/// The functions of the C library that the runtime calls, by the numbers that
/// `call_c` of `std/sys` gets.
const RUNTIME: &[&str] = &["exit", "__cxa_atexit", "dlsym", "pthread_create"];

pub(crate) fn runtime_function(n: i128) -> Option<&'static str> {
    RUNTIME.get(usize::try_from(n).ok()?).copied()
}

impl Lower<'_, '_, '_> {
    /// Calls the function `name` of a C library. Whole numbers have 64 bits.
    pub(crate) fn call_c(
        &mut self,
        name: &str,
        args: &[Val],
        result: Option<Kind>,
        blocking: bool,
    ) -> Result<Option<Val>, Stop> {
        let (mut ints, mut floats, mut more) = (0, 0, 0);
        let mut places = Vec::new();
        for a in args {
            let float = self.f.vals[*a].is_float();
            let (used, most, start) = match float {
                true => (&mut floats, MOST_FLOATS, FLOATS),
                false => (&mut ints, INTS, 0),
            };
            places.push(if *used < most {
                *used += 1;
                start + (*used - 1) * 8
            } else {
                more += 1;
                STACK + (more - 1) * 8
            });
        }
        // The stack of a call is a multiple of 16.
        let size = u32::next_multiple_of(more * 8, 16);
        let block = Addr::Slot(
            self.f.slots.push(Slot {
                size: STACK + size,
                align: 8,
            }),
            0,
        );
        for (a, at) in args.iter().zip(places) {
            self.emit(Inst::Store(block.plus(at), *a));
        }
        let import = self.cx.import(name);
        let at = self.symbol(Symbol::Import(import));
        let to = self.load_int(Addr::Val(at, 0));
        let (block_at, size) = (self.address(block), self.num(Kind::I64, size.into()));
        if blocking {
            self.helper("wait_for_c", None, vec![block_at, to, size])?;
        } else {
            self.run_c(block_at, to, size)?;
        }
        Ok(result.map(|k| {
            let v = self.val(k);
            let at = if k.is_float() { FLOATS } else { 0 };
            self.emit(Inst::Load(v, block.plus(at)));
            v
        }))
    }

    /// Calls the function at `to` with the block, on the stack for C of this
    /// thread.
    pub(crate) fn run_c(&mut self, block: Val, to: Val, size: Val) -> Result<(), Stop> {
        let stack = self.val(Kind::I64);
        self.helper("c_stack", Some(stack), Vec::new())?;
        let code = self.symbol(Symbol::CallC);
        self.call(None, Callee::Addr(code), vec![block, to, size, stack]);
        Ok(())
    }

    fn load_int(&mut self, at: Addr) -> Val {
        let v = self.val(Kind::I64);
        self.emit(Inst::Load(v, at));
        v
    }

    /// 1 if the address is null, as a tag: `none` is variant 1.
    fn is_null(&mut self, v: Val) -> Val {
        let zero = self.num(Kind::I64, 0);
        self.cmp(Cmp::Eq, false, v, zero)
    }

    /// An address that isn't null, also for no bytes.
    fn never_null(&mut self, v: Val) -> Val {
        let tag = self.is_null(v);
        let more = self.conv(Conv::ExtendU, Kind::I64, tag);
        self.bin(Bin::Or, Kind::I64, v, more)
    }

    /// The first eight bytes of the value inside the `Option` at `at`, or 0.
    fn inside_or_null(&mut self, ty: Ty, at: Addr) -> Result<Val, Stop> {
        let start = self.inside(ty)?;
        let (tag, v) = (self.val(Kind::I8), self.load_int(at.plus(start)));
        self.emit(Inst::Load(tag, at));
        // All bits are set for `some`, which is variant 0.
        let tag = self.conv(Conv::ExtendU, Kind::I64, tag);
        let one = self.num(Kind::I64, 1);
        let mask = self.bin(Bin::Sub, Kind::I64, tag, one);
        Ok(self.bin(Bin::And, Kind::I64, v, mask))
    }

    /// Where the value inside an `Option` starts.
    fn inside(&mut self, ty: Ty) -> Result<u32, Stop> {
        match &self.layout(ty)?.variants {
            Some((Kind::I8, all)) => Ok(all[0][0]),
            _ => self.refuse("an `Option` for C"),
        }
    }

    /// The function around the C function `n`, with the parameters and the
    /// result that it has in its declaration.
    pub(crate) fn around_c(&mut self, n: u32) -> Result<(), Stop> {
        let (item, c) = self.cx.p.c_fns[n as usize].clone();
        let db = self.cx.m.db;
        let signature = db.get::<ItemSignature>(&item);
        let SigKind::Fn(sig) = &signature.kind else {
            return self.refuse("a C function without a signature");
        };
        self.f.name = format!("{{c}} {}", c.symbol);
        self.cur = self.pad();
        let result = types::interop::result(db, sig.ret);
        let Some(result) = result else {
            return self.refuse("the result of a C function");
        };
        let out = match result {
            CResult::Nothing => None,
            CResult::Number(s) => {
                self.f.result = Some(self.kind(s)?);
                None
            }
            CResult::CStr | CResult::Handle => Some(self.param(Kind::I64)),
        };
        let mut args = Vec::new();
        // The handles that C can change: where C finds the address, and the
        // `Option`.
        let mut changed = Vec::new();
        for p in &sig.params {
            let Some(how) = types::interop::param(db, p.passing(), p.ty) else {
                return self.refuse("a parameter of a C function");
            };
            if let CParam::Number(s) = how {
                let k = self.kind(s)?;
                let v = self.param(k);
                let small = !k.is_float() && k.size() < 8;
                args.push(match small {
                    true if crate::numbers::is_signed(s) => self.conv(Conv::ExtendS, Kind::I64, v),
                    true => self.conv(Conv::ExtendU, Kind::I64, v),
                    false => v,
                });
                continue;
            }
            let v = self.param(Kind::I64);
            let at = Addr::Val(v, 0);
            match how {
                CParam::Number(_) => {}
                CParam::ChangedNumber(_) => args.push(v),
                CParam::Text | CParam::Buffer => {
                    if how == CParam::Buffer {
                        self.helper("own_bytes", None, vec![v])?;
                    }
                    let data = self.load_int(at);
                    args.push(self.never_null(data));
                    let len = self.load_int(at.plus(crate::layout::STR_LEN));
                    args.push(len);
                }
                CParam::CStr { option: false } | CParam::Handle { option: false } => {
                    let v = self.load_int(at);
                    args.push(v);
                }
                CParam::CStr { .. } | CParam::Handle { .. } => {
                    let v = self.inside_or_null(p.ty, at)?;
                    args.push(v);
                }
                CParam::ChangedHandle => {
                    let v = self.inside_or_null(p.ty, at)?;
                    let own = self.f.slots.push(Slot { size: 8, align: 8 });
                    let own = Addr::Slot(own, 0);
                    self.emit(Inst::Store(own, v));
                    let v = self.address(own);
                    args.push(v);
                    changed.push((own, at, self.inside(p.ty)?));
                }
            }
        }
        let kind = match result {
            CResult::Nothing => None,
            CResult::Number(s) => Some(self.kind(s)?),
            CResult::CStr | CResult::Handle => Some(Kind::I64),
        };
        let found = self.call_c(&c.symbol, &args, kind, c.blocking)?;
        for (own, to, start) in changed {
            let v = self.load_int(own);
            self.set_option(to, start, v);
        }
        if let (Some(out), Some(v)) = (out, found) {
            let to = Addr::Val(out, 0);
            let start = self.inside(sig.ret)?;
            if result == CResult::CStr {
                let at = self.address(to.plus(start));
                self.helper("c_text", None, vec![at, v])?;
                let tag = self.is_null(v);
                self.emit(Inst::Store(to, tag));
            } else {
                self.set_option(to, start, v);
            }
        }
        let found = found.filter(|_| out.is_none());
        self.end(Term::Return(found));
        Ok(())
    }

    /// Writes an address as an `Option`: null is `none`.
    fn set_option(&mut self, to: Addr, start: u32, v: Val) {
        let tag = self.is_null(v);
        self.emit(Inst::Store(to, tag));
        self.emit(Inst::Store(to.plus(start), v));
    }

    fn param(&mut self, k: Kind) -> Val {
        let v = self.val(k);
        self.f.params.push(v);
        v
    }
}
