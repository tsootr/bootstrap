//! Functions made by hand, before and after.

use crate::optimise;
use base::idx::Idx;
use base::source::{FileId, Span};
use lir::{
    Addr, Bin, Block, BlockId, Callee, Checked, Func, FuncId, Inst, Kind, Origin, Program, Slot,
    SlotId, Term, Val,
};

fn b(n: usize) -> BlockId {
    BlockId::from_usize(n)
}

fn v(n: usize) -> Val {
    Val::from_usize(n)
}

fn s(n: usize) -> Addr {
    Addr::Slot(SlotId::from_usize(n), 0)
}

/// A function `f(v0: i64) -> i64` with these values, all `i64` except those in
/// `bools`, and `slots` slots.
fn function(vals: usize, bools: &[usize], slots: usize, blocks: Vec<(Vec<Inst>, Term)>) -> Program {
    let mut f = Func {
        name: "f".into(),
        params: vec![v(0)],
        result: Some(Kind::I64),
        ..Func::default()
    };
    for n in 0..vals {
        f.vals.push(match bools.contains(&n) {
            true => Kind::I8,
            false => Kind::I64,
        });
    }
    for _ in 0..slots {
        f.slots.push(Slot { size: 8, align: 8 });
    }
    for (insts, term) in blocks {
        f.blocks.push(Block {
            insts,
            term: Some(term),
            ..Block::default()
        });
    }
    let mut p = Program::default();
    p.funcs.push(f);
    p
}

/// The text of the function after the optimiser, which has to be right.
fn after(mut p: Program) -> String {
    assert_eq!(lir::verify(&p), Vec::<String>::new());
    optimise(&mut p);
    assert_eq!(lir::verify(&p), Vec::<String>::new(), "{}", lir::print(&p));
    lir::print(&p)
}

fn add(to: usize, a: usize, c: usize, fail: usize) -> Inst {
    Inst::Checked {
        op: Checked::Add,
        signed: true,
        to: v(to),
        a: v(a),
        b: v(c),
        fail: b(fail),
    }
}

fn call(args: Vec<Val>, unwind: Option<BlockId>) -> Inst {
    let mut i = Inst::call(None, Callee::Addr(v(0)), args);
    if let Inst::Call(c) = &mut i {
        c.unwind = unwind;
    }
    i
}

/// A counter and a value that the loop doesn't change: only the first one
/// needs a parameter.
#[test]
fn a_loop() {
    let text = after(function(
        8,
        &[5],
        2,
        vec![
            (
                vec![
                    Inst::Const(v(1), 0),
                    Inst::Store(s(0), v(1)),
                    Inst::Store(s(1), v(0)),
                ],
                Term::Goto(b(1), vec![]),
            ),
            (
                vec![
                    Inst::Load(v(2), s(0)),
                    Inst::Load(v(3), s(1)),
                    Inst::Cmp {
                        op: lir::Cmp::Lt,
                        signed: true,
                        to: v(5),
                        a: v(2),
                        b: v(3),
                    },
                ],
                Term::Branch(v(5), b(2), b(3)),
            ),
            (
                vec![
                    Inst::Load(v(4), s(0)),
                    Inst::Bin(Bin::Add, v(6), v(4), v(3)),
                    Inst::Store(s(0), v(6)),
                ],
                Term::Goto(b(1), vec![]),
            ),
            (vec![Inst::Load(v(7), s(0))], Term::Return(Some(v(7)))),
        ],
    ));
    base::assert_snapshot!("a_loop", text);
}

/// Two instructions of one block go to the same cleanup block, and the
/// variable changes in between. A block can't have parameters there.
#[test]
fn exits_with_other_values() {
    let text = after(function(
        6,
        &[],
        1,
        vec![
            (
                vec![
                    Inst::Store(s(0), v(0)),
                    call(vec![], Some(b(1))),
                    Inst::Const(v(1), 7),
                    Inst::Store(s(0), v(1)),
                    call(vec![], Some(b(1))),
                    add(2, 0, 1, 1),
                ],
                Term::Return(Some(v(2))),
            ),
            (
                vec![Inst::Load(v(3), s(0)), call(vec![v(3)], None)],
                Term::Unreachable,
            ),
        ],
    ));
    base::assert_snapshot!("exits_with_other_values", text);
}

/// A variable that is written on one way only, and one whose address is used.
#[test]
fn not_written_everywhere() {
    let text = after(function(
        7,
        &[1],
        2,
        vec![
            (
                vec![
                    Inst::Conv(lir::Conv::Truncate, v(1), v(0)),
                    Inst::AddrOf(v(2), s(1)),
                    Inst::Store(s(1), v(0)),
                    call(vec![v(2)], None),
                ],
                Term::Branch(v(1), b(1), b(2)),
            ),
            (vec![Inst::Store(s(0), v(0))], Term::Goto(b(2), vec![])),
            (
                vec![
                    Inst::Load(v(3), s(0)),
                    Inst::Load(v(4), s(1)),
                    Inst::Bin(Bin::Add, v(5), v(3), v(4)),
                    // Nothing uses these.
                    Inst::Const(v(6), 5),
                ],
                Term::Return(Some(v(5))),
            ),
        ],
    ));
    base::assert_snapshot!("not_written_everywhere", text);
}

/// Instructions keep their places when others are removed.
#[test]
fn places() {
    let mut p = function(
        4,
        &[],
        1,
        vec![(
            vec![
                Inst::Store(s(0), v(0)),
                Inst::Const(v(1), 1),
                Inst::Load(v(2), s(0)),
                Inst::Bin(Bin::Add, v(3), v(2), v(1)),
            ],
            Term::Return(Some(v(3))),
        )],
    );
    let at = |n: u32| Origin {
        span: Span::new(FileId::from_usize(0), n, n),
        vars: Default::default(),
    };
    let block = |p: &mut Program| p.funcs[FuncId::from_usize(0)].blocks[b(0)].clone();
    p.funcs[FuncId::from_usize(0)].blocks[b(0)].places = vec![
        (0, at(10)),
        (1, at(20)),
        (2, at(30)),
        (3, at(40)),
        (4, at(50)),
    ];
    optimise(&mut p);
    let b = block(&mut p);
    assert_eq!(b.insts.len(), 2);
    let places: Vec<(u32, u32)> = b.places.iter().map(|p| (p.0, p.1.span.lo)).collect();
    assert_eq!(places, [(0, 20), (1, 40), (2, 50)]);
}
