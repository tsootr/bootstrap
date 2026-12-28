//! The plans of functions made by hand, and moves that are carried out.

use super::*;
use crate::asm::{R10, R11, R12, RCX};
use lir::{Block, Callee, Kind, Term};

fn b(n: usize) -> BlockId {
    BlockId::from_usize(n)
}

fn v(n: usize) -> Val {
    Val::from_usize(n)
}

/// The parameters of a block, its instructions and its end.
type Part = (Vec<Val>, Vec<Inst>, Term);

/// A function with the parameter `v0` and this many values. The blocks are in
/// the order of the text.
fn function(vals: usize, blocks: Vec<Part>) -> Func {
    let mut f = Func {
        params: vec![v(0)],
        ..Func::default()
    };
    for _ in 0..vals {
        f.vals.push(Kind::I64);
    }
    for (params, insts, term) in blocks {
        f.blocks.push(Block {
            params,
            insts,
            term: Some(term),
            ..Block::default()
        });
    }
    f
}

fn plan_of(f: &Func, lands: &[usize]) -> Plan {
    let order: Vec<BlockId> = (0..f.blocks.len()).map(b).collect();
    let lands: Vec<bool> = (0..order.len()).map(|n| lands.contains(&n)).collect();
    plan(f, &order, order.len(), &lands)
}

fn add(to: usize, a: usize, c: usize) -> Inst {
    Inst::Bin(lir::Bin::Add, v(to), v(a), v(c))
}

fn call(unwind: Option<BlockId>) -> Inst {
    let to = Callee::Func(lir::FuncId::from_usize(0));
    let mut i = Inst::call(None, to, vec![]);
    if let Inst::Call(c) = &mut i {
        c.unwind = unwind;
    }
    i
}

/// `v1` counts in a loop, which also reads `v0`. Its body starts with `body`.
fn counter(mut body: Vec<Inst>) -> Func {
    body.push(add(4, 1, 0));
    let zero = vec![Inst::Const(v(2), 0)];
    let blocks = vec![
        (vec![], zero, Term::Goto(b(1), vec![v(2)])),
        (
            vec![v(1)],
            vec![add(3, 1, 0)],
            Term::Branch(v(3), b(2), b(3)),
        ),
        (vec![], body, Term::Goto(b(1), vec![v(4)])),
        (vec![], vec![], Term::Return(Some(v(1)))),
    ];
    function(5, blocks)
}

#[test]
fn a_loop_without_calls() {
    let p = plan_of(&counter(vec![]), &[]);
    assert!(p.fixed[0].is_some() && p.fixed[1].is_some());
    assert_ne!(p.fixed[0], p.fixed[1]);
    // Nothing is in memory.
    assert!(!p.stored.contains(&true) && p.again.is_empty());
    let mut inside = p.inside[1].clone();
    inside.sort();
    assert_eq!(inside, [v(0), v(1)]);
    // What is used in one block gets its register there.
    assert_eq!(&p.fixed[2..], [None; 3]);
}

/// Both values are read again after the call.
#[test]
fn a_call_in_the_loop() {
    let p = plan_of(&counter(vec![call(None)]), &[]);
    for n in 0..2 {
        assert!(p.fixed[n].is_some() && p.stored[n]);
        assert!(p.again[&(b(2), 0)].contains(&v(n)));
    }
}

/// Nothing uses the values between the two calls, so they are read once.
#[test]
fn two_calls_in_a_row() {
    let p = plan_of(&counter(vec![call(None), call(None)]), &[]);
    assert!(!p.again.contains_key(&(b(2), 0)));
    assert_eq!(p.again[&(b(2), 1)].len(), 2);
}

/// A panic loses the registers, so the cleanup block reads memory.
#[test]
fn a_cleanup_block() {
    let blocks = vec![
        (vec![], vec![call(Some(b(3)))], Term::Goto(b(1), vec![])),
        (vec![], vec![add(1, 0, 0)], Term::Branch(v(1), b(1), b(2))),
        (vec![], vec![], Term::Return(None)),
        (vec![], vec![add(2, 0, 0)], Term::Goto(b(2), vec![])),
    ];
    let p = plan_of(&function(3, blocks), &[3]);
    assert!(p.fixed[0].is_some() && p.stored[0]);
    assert_eq!(p.landing[3], [v(0)]);
    assert_eq!(p.again[&(b(0), 0)], [v(0)]);
}

/// Every way to fill four places from the same four, carried out.
#[test]
fn moves_in_a_row() {
    let ints = [
        Spot::Int(R10),
        Spot::Int(R11),
        Spot::Frame(-8),
        Spot::Int(R12),
    ];
    let floats = [
        Spot::Float(Xmm(8)),
        Spot::Frame(-16),
        Spot::Float(Xmm(9)),
        Spot::Frame(-24),
    ];
    for places in [ints, floats] {
        for n in 0..4_usize.pow(4) {
            let from = |k: usize| places[n / 4_usize.pow(k as u32) % 4];
            let mut now: Vec<(Spot, Spot)> = places.iter().map(|p| (*p, *p)).collect();
            let moves = (0..4).map(|k| (places[k], from(k))).collect();
            let mut steps = 0;
            in_a_row(moves, &mut |to, at| {
                steps += 1;
                assert!(steps < 10, "case {n} goes round");
                // It is needed for a copy from memory to memory.
                assert_ne!(to, Spot::Int(RCX));
                let value = now.iter().find(|p| p.0 == at).unwrap().1;
                now.retain(|p| p.0 != to);
                now.push((to, value));
            });
            for (k, p) in places.iter().enumerate() {
                assert!(now.contains(&(*p, from(k))), "case {n}, place {k}");
            }
        }
    }
}

/// `v1` is made in a block where its register never has to hold it, because
/// calls follow. The block still writes to the register, so `v0`, which is
/// used after that, can't have the same one.
#[test]
fn the_block_that_makes_a_value() {
    let again = |to: usize, n: usize| vec![add(to, n, n)];
    let blocks = vec![
        (vec![], vec![], Term::Goto(b(1), vec![])),
        (vec![], again(2, 0), Term::Branch(v(2), b(1), b(2))),
        (
            vec![],
            vec![add(1, 0, 0), add(3, 0, 0), call(None)],
            Term::Goto(b(3), vec![]),
        ),
        (vec![], vec![call(None)], Term::Goto(b(4), vec![])),
        (vec![], again(4, 1), Term::Branch(v(4), b(4), b(5))),
        (vec![], vec![], Term::Return(None)),
    ];
    let p = plan_of(&function(5, blocks), &[]);
    assert!(p.fixed[0].is_some() && p.fixed[1].is_some());
    assert_ne!(p.fixed[0], p.fixed[1]);
}

/// The fourth argument of a system call goes to `r10`, which belongs to the
/// value that is the fifth one. So the fifth one is read before.
#[test]
fn arguments_of_a_system_call() {
    let mut p = lir::Program::default();
    let args = vec![v(1), v(1), v(1), v(1), v(0)];
    let blocks = vec![
        (vec![], vec![], Term::Goto(b(1), vec![])),
        (vec![], vec![add(2, 0, 0)], Term::Branch(v(2), b(1), b(2))),
        (
            vec![],
            vec![add(1, 0, 0), Inst::Syscall(v(3), 9, args)],
            Term::Return(None),
        ),
    ];
    let f = function(4, blocks);
    assert_eq!(plan_of(&f, &[]).fixed[0], Some(LONG_INTS.start));
    p.funcs.push(f);
    let text = crate::compile(&p, true).text;
    let find = |code: &[u8]| text.windows(code.len()).position(|w| w == code);
    // mov r8, r10; and mov r10, [rbp - …].
    let (read, written) = (find(&[0x4d, 0x89, 0xd0]), find(&[0x4c, 0x8b, 0x55]));
    assert!(read.is_some() && read < written, "{read:?} {written:?}");
}

/// The machine code of one block with a loop in front, in a release build.
fn text_of(insts: Vec<Inst>, end: Term) -> Vec<u8> {
    let mut p = lir::Program::default();
    let blocks = vec![
        (vec![], vec![], Term::Goto(b(1), vec![])),
        (vec![], insts, end),
        (vec![], vec![], Term::Return(None)),
        (vec![], vec![Inst::Fence], Term::Return(None)),
    ];
    let mut f = function(4, blocks);
    f.vals[v(1)] = lir::Kind::I8;
    p.funcs.push(f);
    crate::compile(&p, true).text
}

fn less(to: usize, a: usize, b: usize) -> Inst {
    Inst::Cmp {
        op: lir::Cmp::Lt,
        signed: true,
        to: v(to),
        a: v(a),
        b: v(b),
    }
}

/// Only a comparison right before the branch, which nothing else uses, leaves
/// its result in the flags of the processor.
#[test]
fn a_comparison_and_its_branch() {
    // setl al.
    let writes = |insts, end| {
        let text = text_of(insts, end);
        text.windows(3).any(|w| w == [0x0f, 0x9c, 0xc0])
    };
    let branch = || Term::Branch(v(1), b(2), b(3));
    let leaves = || Inst::Exit(v(1), b(3));
    let other = || Term::Goto(b(2), vec![]);
    assert!(!writes(vec![less(1, 0, 0)], branch()));
    assert!(!writes(vec![less(1, 0, 0), leaves()], other()));
    // Something comes between, which can change the flags.
    assert!(writes(vec![less(1, 0, 0), add(2, 0, 0)], branch()));
    // It is used twice.
    assert!(writes(vec![less(1, 0, 0), leaves()], branch()));
}

/// `cmp rdi, 100` and its mirror image: a jump for "less", and for "greater".
#[test]
fn a_comparison_with_a_constant() {
    let jump = |a, b_| {
        let insts = vec![
            Inst::Const(v(2), 100),
            less(1, a, b_),
            Inst::Exit(v(1), b(3)),
        ];
        let text = text_of(insts, Term::Goto(b(2), vec![]));
        let at = text
            .windows(2)
            .position(|w| w[1] == 100 && w[0] & 0xf8 == 0xf8);
        let at = at.expect("the constant is a part of the instruction") + 2;
        (text[at], text[at + 1])
    };
    assert_eq!(jump(0, 2), (0x0f, 0x8c));
    assert_eq!(jump(2, 0), (0x0f, 0x8f));
}
