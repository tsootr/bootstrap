//! Every instruction that the code generator writes, read back by
//! `objdump`.

use cg_fast::asm::*;
use std::process::Command;

struct Listing {
    asm: Asm,
    expected: Vec<String>,
}

impl Listing {
    fn add(&mut self, text: String, f: impl FnOnce(&mut Asm)) {
        f(&mut self.asm);
        self.expected.push(text);
    }
}

fn name(r: Reg, size: u32) -> String {
    const OLD: [&str; 8] = ["ax", "cx", "dx", "bx", "sp", "bp", "si", "di"];
    let n = r.0 as usize;
    match (OLD.get(n), size) {
        (Some(o), 8) => format!("r{o}"),
        (Some(o), 4) => format!("e{o}"),
        (Some(o), 2) => o.to_string(),
        (Some(o), _) if n < 4 => format!("{}l", &o[..1]),
        (Some(o), _) => format!("{o}l"),
        (None, 8) => format!("r{n}"),
        (None, 4) => format!("r{n}d"),
        (None, 2) => format!("r{n}w"),
        (None, _) => format!("r{n}b"),
    }
}

fn mem(m: Mem, size: u32) -> String {
    let what = match size {
        1 => "BYTE",
        2 => "WORD",
        4 => "DWORD",
        _ => "QWORD",
    };
    let base = name(m.0, 8);
    // `objdump` leaves out an offset that isn't written.
    match (m.1, m.0.0 & 7) {
        (0, 5) => format!("{what} PTR [{base}+0x0]"),
        (0, _) => format!("{what} PTR [{base}]"),
        (n, _) if n < 0 => format!("{what} PTR [{base}-{:#x}]", -n),
        (n, _) => format!("{what} PTR [{base}+{n:#x}]"),
    }
}

/// The instructions, as `objdump` shows them.
fn disassembled(code: &[u8]) -> Vec<String> {
    let path = std::env::temp_dir().join(format!("tsootr-encoding-{}", std::process::id()));
    std::fs::write(&path, code).unwrap();
    let out = Command::new("objdump")
        .args(["-D", "-b", "binary", "-m", "i386:x86-64", "-M", "intel"])
        .args(["--no-show-raw-insn"])
        .arg(&path)
        .output()
        .expect("objdump, of the package binutils");
    std::fs::remove_file(&path).unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    let lines = text.lines().filter_map(|l| {
        let (at, rest) = l.trim_start().split_once(":\t")?;
        u64::from_str_radix(at, 16).ok()?;
        let rest = rest.split('#').next().unwrap_or_default();
        // A prefix that `al` to `bl` don't need, and that does nothing.
        let rest = rest.strip_prefix("rex ").unwrap_or(rest);
        Some(rest.split_whitespace().collect::<Vec<_>>().join(" "))
    });
    lines.collect()
}

#[test]
fn encodings() {
    let mut l = Listing {
        asm: Asm::default(),
        expected: Vec::new(),
    };
    let regs: Vec<Reg> = (0..16).map(Reg).collect();
    let some = [RAX, RSP, RBP, RSI, RDI, R8, Reg(12), Reg(13), Reg(15)];
    let alus = [
        (Alu::Add, "add"),
        (Alu::Or, "or"),
        (Alu::And, "and"),
        (Alu::Sub, "sub"),
        (Alu::Xor, "xor"),
        (Alu::Cmp, "cmp"),
        (Alu::Test, "test"),
        (Alu::Mov, "mov"),
    ];
    for size in [1, 2, 4, 8] {
        for (op, text) in alus {
            for a in some {
                for b in some {
                    let t = format!("{text} {},{}", name(a, size), name(b, size));
                    l.add(t, |s| s.alu(op, size, a, b));
                }
            }
        }
        for r in &regs {
            for (op, text) in [
                (One::Mul, "mul"),
                (One::Imul, "imul"),
                (One::Div, "div"),
                (One::Idiv, "idiv"),
            ] {
                l.add(format!("{text} {}", name(*r, size)), |s| {
                    s.one(op, size, *r)
                });
            }
        }
        for m in some {
            for n in [0, 8, -8, 127, -128, 128, -4096, 1 << 20] {
                let (m, r) = (Mem(m, n), R9);
                let load = match size {
                    1 | 2 => format!("movzx {},{}", name(r, 4), mem(m, size)),
                    _ => format!("mov {},{}", name(r, size), mem(m, size)),
                };
                l.add(load, |s| s.load(size, r, m));
                for r in [RSI, R9] {
                    let t = format!("mov {},{}", mem(m, size), name(r, size));
                    l.add(t, |s| s.store(size, m, r));
                }
            }
        }
    }
    for size in [4, 8] {
        for (a, b) in [(RAX, R9), (R9, RSI), (RDI, RCX)] {
            let t = format!("imul {},{}", name(a, size), name(b, size));
            l.add(t, |s| s.imul(size, a, b));
        }
        for (op, text) in [
            (Shift::Shl, "shl"),
            (Shift::Shr, "shr"),
            (Shift::Sar, "sar"),
        ] {
            for r in [RAX, R11] {
                l.add(format!("{text} {},cl", name(r, size)), |s| {
                    s.shift(op, size, r)
                });
            }
        }
    }
    l.add("cdq".into(), |s| s.sign(4));
    l.add("cqo".into(), |s| s.sign(8));
    for r in &regs {
        l.add(format!("xor {0},{0}", name(*r, 4)), |s| s.imm(*r, 0));
        l.add(format!("mov {},0xfffffffe", name(*r, 4)), |s| {
            s.imm(*r, 0xffff_fffe)
        });
        l.add(format!("mov {},0xfffffffffffffffe", name(*r, 8)), |s| {
            s.imm(*r, -2i64 as u64)
        });
        l.add(format!("movabs {},0x123456789abcdef0", name(*r, 8)), |s| {
            s.imm(*r, 0x1234_5678_9abc_def0)
        });
        l.add(format!("add {},0x1000", name(*r, 8)), |s| {
            s.add_imm(*r, 0x1000)
        });
        l.add(format!("push {}", name(*r, 8)), |s| s.push(*r));
        l.add(format!("call {}", name(*r, 8)), |s| s.call_reg(*r));
        for (c, text) in [
            (Cond::Overflow, "o"),
            (Cond::Below, "b"),
            (Cond::AboveEqual, "ae"),
            (Cond::Equal, "e"),
            (Cond::NotEqual, "ne"),
            (Cond::BelowEqual, "be"),
            (Cond::Above, "a"),
            (Cond::Parity, "p"),
            (Cond::NoParity, "np"),
            (Cond::Less, "l"),
            (Cond::GreaterEqual, "ge"),
            (Cond::LessEqual, "le"),
            (Cond::Greater, "g"),
        ] {
            l.add(format!("set{text} {}", name(*r, 1)), |s| s.set(c, *r));
        }
    }
    for (a, b) in [(RSI, RDI), (R8, RSI), (RAX, R9), (R10, R11)] {
        let (a8, a4) = (name(a, 8), name(a, 4));
        for (size, text) in [(1, "movsx"), (2, "movsx"), (4, "movsxd")] {
            l.add(format!("{text} {a8},{}", name(b, size)), |s| {
                s.extend(true, size, a, b)
            });
        }
        for (size, text) in [(1, "movzx"), (2, "movzx"), (4, "mov")] {
            l.add(format!("{text} {a4},{}", name(b, size)), |s| {
                s.extend(false, size, a, b)
            });
        }
    }
    for m in some.map(|r| Mem(r, -24)) {
        let text = mem(m, 8);
        l.add(format!("push {text}"), |s| s.push_mem(m));
        l.add(format!("pop {text}"), |s| s.pop_mem(m));
        let at = text.trim_start_matches("QWORD PTR ").to_string();
        l.add(format!("lea r10,{at}"), |s| s.lea(R10, m));
    }
    for (a, b) in [(Xmm(0), Xmm(1)), (Xmm(7), Xmm(12)), (Xmm(9), Xmm(3))] {
        let (x, y) = (a.0, b.0);
        for (size, s1, other) in [(4, "ss", "sd"), (8, "sd", "ss")] {
            for (op, text) in [
                (Sse::Add, "add"),
                (Sse::Sub, "sub"),
                (Sse::Mul, "mul"),
                (Sse::Div, "div"),
            ] {
                l.add(format!("{text}{s1} xmm{x},xmm{y}"), |s| {
                    s.sse(op, size, a, b)
                });
            }
            l.add(format!("ucomi{s1} xmm{x},xmm{y}"), |s| {
                s.compare(size, a, b)
            });
            l.add(format!("sqrt{s1} xmm{x},xmm{y}"), |s| s.root(size, a, b));
            l.add(format!("cvt{s1}2{other} xmm{x},xmm{y}"), |s| {
                s.float_to_float(size, a, b)
            });
            for r in [RAX, R9] {
                let r8 = name(r, 8);
                l.add(format!("cvtsi2{s1} xmm{x},{r8}"), |s| {
                    s.int_to_float(size, a, r)
                });
                l.add(format!("cvtt{s1}2si {r8},xmm{y}"), |s| {
                    s.float_to_int(size, r, b)
                });
            }
            for m in [Mem(RBP, -8), Mem(Reg(12), 300)] {
                let at = mem(m, size);
                l.add(format!("mov{s1} xmm{x},{at}"), |s| s.load_float(size, a, m));
                l.add(format!("mov{s1} {at},xmm{y}"), |s| {
                    s.store_float(size, m, b)
                });
            }
        }
        l.add(format!("movaps xmm{x},xmm{y}"), |s| s.movf(a, b));
        for (text, code, part) in [
            ("paddb xmm{x},xmm{y}", 0x660ffc, None),
            ("pshufd xmm{x},xmm{y},0xb1", 0x660f70, Some(0xb1)),
            ("mulps xmm{x},xmm{y}", 0x0f59, None),
            ("cmpltpd xmm{x},xmm{y}", 0x660fc2, Some(1)),
        ] {
            let text = text.replace("{x}", &x.to_string());
            let what = lir::Vector { code, part };
            l.add(text.replace("{y}", &y.to_string()), |s| {
                s.vector(what, a.0, b)
            });
        }
        l.add(format!("pmovmskb edx,xmm{y}"), |s| {
            s.vector(
                lir::Vector {
                    code: 0x660fd7,
                    part: None,
                },
                2,
                b,
            )
        });
        l.add(format!("movq xmm{x},r9"), |s| s.bits(a, R9));
    }
    for r in [RSP, RAX, Reg(9)] {
        let text = format!("cmp {},QWORD PTR gs:0x0", name(r, 8));
        l.add(text, |s| s.compare_local(r));
        let text = format!("mov {},QWORD PTR gs:0x8", name(r, 8));
        l.add(text, |s| s.load_local(r, 8));
    }
    for m in [Mem(RDI, 0), Mem(Reg(9), 300)] {
        for r in [RAX, RSI, Reg(10)] {
            for size in [1, 2, 4, 8] {
                let (at, reg) = (mem(m, size), name(r, size));
                l.add(format!("xchg {at},{reg}"), |s| s.swap(size, m, r));
                l.add(format!("lock xadd {at},{reg}"), |s| {
                    s.lock();
                    s.swap_add(size, m, r);
                });
                l.add(format!("lock cmpxchg {at},{reg}"), |s| {
                    s.lock();
                    s.compare_swap(size, m, r);
                });
            }
        }
        let at = mem(m, 8).replace("QWORD", "OWORD");
        l.add(format!("lock cmpxchg16b {at}"), |s| {
            s.lock();
            s.compare_swap_wide(m);
        });
    }
    l.add("syscall".into(), Asm::syscall);
    l.add("rep movs BYTE PTR [rdi],BYTE PTR [rsi]".into(), |s| {
        s.copy_bytes()
    });
    l.add("ud2".into(), Asm::stop);
    l.expected.push("leave".into());
    l.add("ret".into(), Asm::leave);

    let found = disassembled(&l.asm.code);
    for (n, (a, b)) in found.iter().zip(&l.expected).enumerate() {
        assert_eq!(a, b, "instruction {n}");
    }
    assert_eq!(found.len(), l.expected.len());
}
