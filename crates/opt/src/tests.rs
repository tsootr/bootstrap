//! Functions made by hand, before and after.

mod random;

use crate::optimise;
use base::idx::Idx;
use base::source::{FileId, Span};
use lir::{
    Addr, Bin, Block, BlockId, Callee, Checked, Cmp, Func, FuncId, Inst, Kind, Origin, Program,
    Slot, SlotId, Term, Val,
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
    p.entry = Some(p.funcs.push(f));
    p
}

/// Adds a function like `function`, and gives its number.
fn another(p: &mut Program, name: &str, mut other: Program) -> FuncId {
    let mut f = std::mem::take(&mut other.funcs[FuncId::from_usize(0)]);
    f.name = name.into();
    p.funcs.push(f)
}

fn call_of(to: FuncId, result: Option<usize>, args: Vec<Val>) -> Inst {
    Inst::call(result.map(v), Callee::Func(to), args)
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

/// A pair is made, copied to another slot, and read there. The space behind
/// its small field isn't copied.
#[test]
fn a_pair() {
    let field = |s: usize, n: i32| Addr::Slot(SlotId::from_usize(s), n);
    let mut p = function(
        6,
        &[1, 3],
        3,
        vec![(
            vec![
                Inst::Const(v(1), 1),
                Inst::Store(field(0, 0), v(0)),
                Inst::Store(field(0, 8), v(1)),
                Inst::Copy(field(1, 0), field(0, 0), 16),
                Inst::Load(v(2), field(1, 0)),
                Inst::Load(v(3), field(1, 8)),
                // From other memory, and back: only what is needed.
                Inst::Copy(field(2, 0), Addr::Val(v(0), 16), 16),
                Inst::Load(v(4), field(2, 8)),
                Inst::Copy(Addr::Val(v(0), 32), field(1, 0), 16),
                Inst::Conv(lir::Conv::ExtendU, v(5), v(3)),
                call(vec![v(2), v(4), v(5)], None),
            ],
            Term::Return(Some(v(2))),
        )],
    );
    for s in p.funcs[FuncId::from_usize(0)].slots.iter_mut() {
        s.size = 16;
    }
    base::assert_snapshot!("a_pair", after(p));
}

/// A slot whose address is used, one with a read of half a field, and what is
/// copied from it stay in memory.
#[test]
fn not_split() {
    let field = |s: usize, n: i32| Addr::Slot(SlotId::from_usize(s), n);
    let mut p = function(
        5,
        &[3],
        3,
        vec![(
            vec![
                Inst::Store(field(0, 0), v(0)),
                Inst::Store(field(0, 8), v(0)),
                Inst::Copy(field(1, 0), field(0, 0), 16),
                Inst::AddrOf(v(1), field(1, 0)),
                call(vec![v(1)], None),
                Inst::Store(field(2, 0), v(0)),
                Inst::Store(field(2, 8), v(0)),
                Inst::Load(v(3), field(2, 9)),
                Inst::Conv(lir::Conv::ExtendU, v(4), v(3)),
            ],
            Term::Return(Some(v(4))),
        )],
    );
    for s in p.funcs[FuncId::from_usize(0)].slots.iter_mut() {
        s.size = 16;
    }
    base::assert_snapshot!("not_split", after(p));
}

/// A copy of half a field: both slots stay in memory.
#[test]
fn half_a_field() {
    let field = |s: usize, n: i32| Addr::Slot(SlotId::from_usize(s), n);
    let mut p = function(
        3,
        &[],
        2,
        vec![(
            vec![
                Inst::Store(field(0, 0), v(0)),
                Inst::Store(field(1, 0), v(0)),
                Inst::Copy(field(1, 4), field(0, 0), 4),
                Inst::Load(v(1), field(1, 0)),
            ],
            Term::Return(Some(v(1))),
        )],
    );
    for s in p.funcs[FuncId::from_usize(0)].slots.iter_mut() {
        s.size = 16;
    }
    base::assert_snapshot!("half_a_field", after(p));
}

/// What takes the place of a copy comes from the same place in the source, and
/// the instructions after it keep theirs.
#[test]
fn places_of_copies() {
    let field = |s: usize, n: i32| Addr::Slot(SlotId::from_usize(s), n);
    let mut p = function(
        3,
        &[],
        1,
        vec![(
            vec![
                Inst::Copy(field(0, 0), Addr::Val(v(0), 0), 16),
                Inst::Load(v(1), field(0, 0)),
                Inst::Load(v(2), field(0, 8)),
                call(vec![v(1), v(2)], None),
                Inst::Fence,
            ],
            Term::Return(Some(v(1))),
        )],
    );
    let at = |n: u32| Origin {
        span: Span::new(FileId::from_usize(0), n, n),
        vars: Default::default(),
    };
    let f = &mut p.funcs[FuncId::from_usize(0)];
    f.slots[SlotId::from_usize(0)].size = 16;
    f.blocks[b(0)].places = vec![
        (0, at(10)),
        (1, at(20)),
        (3, at(30)),
        (4, at(40)),
        (5, at(50)),
    ];
    optimise(&mut p);
    let b = &p.funcs[FuncId::from_usize(0)].blocks[b(0)];
    // Two reads instead of the copy, the call and the fence.
    assert_eq!(b.insts.len(), 4);
    let places: Vec<(u32, u32)> = b.places.iter().map(|p| (p.0, p.1.span.lo)).collect();
    assert_eq!(places, [(0, 10), (2, 30), (3, 40), (4, 50)]);
}

/// `f` calls `larger`, which has a branch, and that calls `twice`.
#[test]
fn small_functions() {
    let id = FuncId::from_usize;
    let mut p = function(
        4,
        &[],
        0,
        vec![(
            vec![
                call_of(id(1), Some(1), vec![v(0)]),
                call_of(id(1), Some(2), vec![v(1)]),
                Inst::Bin(Bin::Mul, v(3), v(1), v(2)),
            ],
            Term::Return(Some(v(3))),
        )],
    );
    let larger = function(
        5,
        &[3],
        0,
        vec![
            (
                vec![
                    call_of(id(2), Some(1), vec![v(0)]),
                    Inst::Const(v(2), 100),
                    Inst::Cmp {
                        op: lir::Cmp::Gt,
                        signed: true,
                        to: v(3),
                        a: v(1),
                        b: v(2),
                    },
                ],
                Term::Branch(v(3), b(1), b(2)),
            ),
            (vec![], Term::Return(Some(v(1)))),
            (
                vec![Inst::Bin(Bin::Add, v(4), v(0), v(2))],
                Term::Return(Some(v(4))),
            ),
        ],
    );
    another(&mut p, "larger", larger);
    let sum = Inst::Bin(Bin::Add, v(1), v(0), v(0));
    let twice = function(2, &[], 0, vec![(vec![sum], Term::Return(Some(v(1))))]);
    another(&mut p, "twice", twice);
    base::assert_snapshot!("small_functions", after(p));
}

/// A function writes its result to an address, as `text_of` does. In the
/// caller that is a variable, which becomes a value.
#[test]
fn a_result_in_memory() {
    let mut p = function(
        3,
        &[],
        1,
        vec![(
            vec![
                Inst::AddrOf(v(1), s(0)),
                call_of(FuncId::from_usize(1), None, vec![v(1), v(0)]),
                Inst::Load(v(2), Addr::Slot(SlotId::from_usize(0), 8)),
            ],
            Term::Return(Some(v(2))),
        )],
    );
    let f = &mut p.funcs[FuncId::from_usize(0)];
    f.slots[SlotId::from_usize(0)].size = 16;
    let mut pair = function(
        2,
        &[],
        0,
        vec![(
            vec![Inst::Copy(Addr::Val(v(0), 0), Addr::Val(v(1), 0), 16)],
            Term::Return(None),
        )],
    );
    let f = &mut pair.funcs[FuncId::from_usize(0)];
    f.params.push(v(1));
    f.result = None;
    another(&mut p, "pair", pair);
    base::assert_snapshot!("a_result_in_memory", after(p));
}

/// Whether the call of a function with this body stays, when the caller and
/// the function look at the limit of the stack or not.
fn stays(body: Vec<(Vec<Inst>, Term)>, caller: bool, called: bool) -> bool {
    let to = FuncId::from_usize(1);
    let insts = vec![call_of(to, Some(1), vec![v(0)])];
    let mut p = function(2, &[], 0, vec![(insts, Term::Return(Some(v(1))))]);
    p.funcs[FuncId::from_usize(0)].checked = caller;
    let mut other = function(3, &[2], 0, body);
    other.funcs[FuncId::from_usize(0)].checked = called;
    another(&mut p, "called", other);
    after(p).contains("call called")
}

#[test]
fn calls_that_stay() {
    let returns = || Term::Return(Some(v(0)));
    let small = || vec![(vec![], returns())];
    for (caller, called, stay) in [
        (true, true, false),
        (false, false, false),
        (true, false, false),
        // The caller has only the room below the limit.
        (false, true, true),
    ] {
        assert_eq!(stays(small(), caller, called), stay, "{caller} {called}");
    }
    let turns = || {
        let odd = Inst::Conv(lir::Conv::Truncate, v(2), v(0));
        vec![
            (vec![], Term::Goto(b(1), vec![])),
            (vec![odd], Term::Branch(v(2), b(1), b(2))),
            (vec![], returns()),
        ]
    };
    assert!(!stays(turns(), true, true));
    // A loop of the runtime would give way to other tasks.
    assert!(stays(turns(), true, false));
    // It asks for its own frame.
    assert!(stays(
        vec![(vec![Inst::Frame(v(1))], returns())],
        true,
        true
    ));
    // It calls itself.
    let again = call_of(FuncId::from_usize(1), Some(1), vec![v(0)]);
    assert!(stays(vec![(vec![again], returns())], true, true));
}

/// The code of a function keeps its own places in the source, and what comes
/// after the call keeps its place.
#[test]
fn places_of_a_copied_function() {
    let to = FuncId::from_usize(1);
    let insts = vec![
        Inst::Const(v(1), 1),
        call_of(to, Some(2), vec![v(1)]),
        Inst::Bin(Bin::Add, v(3), v(2), v(0)),
    ];
    let at = |n: u32| Origin {
        span: Span::new(FileId::from_usize(0), n, n),
        vars: Default::default(),
    };
    for (name, own) in [("called", 90), ("std/runtime.called", 20)] {
        let blocks = vec![
            (vec![], Term::Goto(b(1), vec![])),
            (insts.clone(), Term::Return(Some(v(3)))),
        ];
        let mut p = function(4, &[], 0, blocks);
        let first = FuncId::from_usize(0);
        p.funcs[first].blocks[b(1)].places =
            vec![(0, at(10)), (1, at(20)), (2, at(30)), (3, at(40))];
        let sum = Inst::Bin(Bin::Add, v(1), v(0), v(0));
        let mut other = function(2, &[], 0, vec![(vec![sum], Term::Return(Some(v(1))))]);
        other.funcs[first].blocks[b(0)].places = vec![(0, at(90))];
        other.funcs[first].span = Some(at(80).span);
        another(&mut p, name, other);
        optimise(&mut p);
        let b = &p.funcs[first].blocks[b(1)];
        let places: Vec<(u32, u32)> = b.places.iter().map(|p| (p.0, p.1.span.lo)).collect();
        assert_eq!(places, [(0, 10), (1, own), (2, 30), (3, 40)], "{name}");
    }
}

/// A page fault in a kernel shows the calls that lead to it. In a process, it
/// ends the program without a report.
#[test]
fn a_function_that_can_fault() {
    for bare in [false, true] {
        let to = FuncId::from_usize(1);
        let insts = vec![call_of(to, Some(1), vec![v(0)])];
        let mut p = function(2, &[], 0, vec![(insts, Term::Return(Some(v(1))))]);
        let read = Inst::Load(v(1), Addr::Val(v(0), 0));
        let other = function(2, &[], 0, vec![(vec![read], Term::Return(Some(v(1))))]);
        another(&mut p, "called", other);
        let memory = p.statics.push(Slot { size: 8, align: 8 });
        p.bare = bare.then_some(lir::Bare {
            stack: memory,
            locals: memory,
        });
        assert_eq!(after(p).contains("call called"), bare);
    }
}

/// Two addresses in a row that lead into a variable: 8 and 8 and 8 bytes.
#[test]
fn an_address_in_a_variable() {
    let mut p = function(
        4,
        &[],
        1,
        vec![(
            vec![
                Inst::AddrOf(v(1), Addr::Slot(SlotId::from_usize(0), 8)),
                Inst::AddrOf(v(2), Addr::Val(v(1), 8)),
                Inst::Store(Addr::Slot(SlotId::from_usize(0), 24), v(0)),
                Inst::Load(v(3), Addr::Val(v(2), 8)),
            ],
            Term::Return(Some(v(3))),
        )],
    );
    p.funcs[FuncId::from_usize(0)].slots[SlotId::from_usize(0)].size = 32;
    crate::join::addresses(&mut p.funcs[FuncId::from_usize(0)]);
    let Inst::Load(_, at) = &p.funcs[FuncId::from_usize(0)].blocks[b(0)].insts[3] else {
        panic!("the last instruction is a load");
    };
    assert_eq!(*at, Addr::Slot(SlotId::from_usize(0), 24));
}

/// `b2` has only one `goto`, but also an exit, so it stays. `b4` is only for a
/// panic, so it stays out of the way of the other code.
#[test]
fn blocks_that_stay() {
    let mut p = function(
        2,
        &[1],
        0,
        vec![
            (vec![], Term::Goto(b(1), vec![])),
            (
                vec![
                    Inst::Conv(lir::Conv::Truncate, v(1), v(0)),
                    Inst::Exit(v(1), b(2)),
                ],
                Term::Goto(b(3), vec![]),
            ),
            (vec![Inst::Fence], Term::Goto(b(4), vec![])),
            (vec![Inst::Fence, Inst::Fence], Term::Goto(b(2), vec![])),
            (vec![], Term::Return(Some(v(0)))),
        ],
    );
    let f = &mut p.funcs[FuncId::from_usize(0)];
    f.blocks[b(4)].rare = true;
    crate::join::blocks(f);
    let ends: Vec<_> = f
        .blocks
        .iter()
        .map(|b| (b.insts.len(), b.term.clone()))
        .collect();
    let goto = |n| Some(Term::Goto(b(n), vec![]));
    // `b3` became the end of `b1`.
    assert_eq!(ends[1], (4, goto(2)));
    assert_eq!(ends[2], (1, goto(4)));
    assert_eq!(ends[3], (0, Some(Term::Unreachable)));
    assert_eq!(ends[4], (0, Some(Term::Return(Some(v(0))))));
}

/// A line of a backtrace, as `lir` writes it.
fn line(p: &mut Program, text: &str, hidden: bool) -> lir::DataId {
    let size = text.len() as u64 | u64::from(hidden) << 63;
    let mut bytes = size.to_le_bytes().to_vec();
    bytes.extend(text.bytes());
    p.data.push(lir::Data::from(bytes))
}

/// The texts of a line and of those that follow it, as the runtime reads them.
fn texts(p: &Program, id: lir::DataId) -> Vec<String> {
    let (bytes, mut at, mut out) = (&p.data[id].bytes, 0, Vec::new());
    loop {
        let size = u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        let len = (size & (lir::MORE - 1)) as usize;
        out.push(String::from_utf8(bytes[at + 8..at + 8 + len].to_vec()).unwrap());
        if size & lir::MORE == 0 {
            assert_eq!(bytes.len(), at + 8 + len);
            return out;
        }
        at += 8 + len.div_ceil(8) * 8;
    }
}

const LAST: usize = 3;

/// `f` calls `middle` with a cleanup block and a line, `middle` calls `inner`,
/// and `inner` calls `last`, which is too large, twice: with a line and a
/// cleanup block, and without. `change` can change the program before.
fn with_cleanup(change: impl Fn(&mut Program)) -> Program {
    let id = FuncId::from_usize;
    let with = |to: usize, unwind: Option<usize>, line| {
        let mut i = call_of(id(to), None, vec![v(0)]);
        if let Inst::Call(c) = &mut i {
            (c.unwind, c.line) = (unwind.map(b), line);
        }
        i
    };
    let returns = || Term::Return(Some(v(0)));
    let end = || (vec![call_of(id(4), None, vec![])], Term::Unreachable);
    let mut lines = Program::default();
    let [first, second, third] = ["at 1", "at line 2", "3"].map(|t| line(&mut lines, t, false));
    let start = || (vec![], Term::Goto(b(1), vec![]));
    let blocks = vec![
        start(),
        (vec![with(1, Some(2), Some(first))], returns()),
        (
            vec![Inst::Fence, call_of(id(4), None, vec![])],
            Term::Unreachable,
        ),
    ];
    let mut p = function(1, &[], 0, blocks);
    p.data = lines.data;
    let middle = vec![start(), (vec![with(2, None, Some(second))], returns())];
    let inner = vec![
        start(),
        (
            vec![with(LAST, Some(2), Some(third)), with(LAST, None, None)],
            returns(),
        ),
        end(),
    ];
    let much = vec![(vec![Inst::Fence; 100], returns())];
    for (name, blocks) in [("middle", middle), ("inner", inner), ("last", much)] {
        let mut other = function(1, &[], 0, blocks);
        other.funcs[id(0)].result = None;
        for b in other.funcs[id(0)].blocks.iter_mut() {
            if b.term == Some(returns()) {
                b.term = Some(Term::Return(None));
            }
        }
        another(&mut p, name, other);
    }
    let mut go_on = function(1, &[], 0, vec![(vec![Inst::Fence; 100], Term::Unreachable)]);
    go_on.funcs[id(0)].params.clear();
    go_on.funcs[id(0)].result = None;
    p.go_on = Some(another(&mut p, "go_on", go_on));
    for f in p.funcs.iter_mut() {
        for b in f.blocks.iter_mut() {
            b.rare = b.term == Some(Term::Unreachable);
        }
    }
    change(&mut p);
    assert_eq!(lir::verify(&p), Vec::<String>::new());
    optimise(&mut p);
    assert_eq!(lir::verify(&p), Vec::<String>::new());
    p
}

fn calls_in(p: &Program, f: usize) -> Vec<lir::Call> {
    let blocks = p.funcs[FuncId::from_usize(f)].blocks.iter();
    let calls = blocks.flat_map(|b| &b.insts).filter_map(|i| match i {
        Inst::Call(c) => Some(c.clone()),
        _ => None,
    });
    calls.collect()
}

/// Only the calls of `last` are left, with the lines of all callers, and the
/// cleanup block of `inner` goes on to that of `f`.
#[test]
fn calls_in_a_copy() {
    let p = with_cleanup(|_| {});
    let f = &p.funcs[FuncId::from_usize(0)];
    let calls = calls_in(&p, 0);
    let is = |c: &&lir::Call, n: usize| c.callee == Callee::Func(FuncId::from_usize(n));
    let last: Vec<_> = calls.iter().filter(|c| is(c, LAST)).collect();
    assert_eq!(calls.len(), 3, "{}", lir::print(&p));
    assert_eq!(calls.iter().filter(|c| is(c, 4)).count(), 1);
    let lines = |c: &lir::Call| texts(&p, c.line.unwrap());
    assert_eq!(lines(last[0]), ["3", "at line 2", "at 1"]);
    // A call without a line has that of the call that was replaced.
    assert_eq!(lines(last[1]), ["at line 2", "at 1"]);
    let outer = last[1].unwind.unwrap();
    assert!(matches!(f.blocks[outer].insts[0], Inst::Fence));
    // The cleanup block of `inner` does nothing itself.
    let own = last[0].unwind.unwrap();
    assert_ne!(own, outer);
    assert_eq!(f.blocks[own].term, Some(Term::Goto(outer, vec![])));
    assert!(f.blocks[own].insts.is_empty());
}

/// Without a cleanup block in the caller, the runtime looks for the next one.
#[test]
fn a_copy_without_an_outer_cleanup() {
    let p = with_cleanup(|p| {
        let f = &mut p.funcs[FuncId::from_usize(0)];
        let Inst::Call(c) = &mut f.blocks[b(1)].insts[0] else {
            panic!("the call of `middle`");
        };
        c.unwind = None;
    });
    let calls = calls_in(&p, 0);
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.callee == Callee::Func(p.go_on.unwrap()))
            .count(),
        1
    );
    assert_eq!(calls.iter().filter(|c| c.unwind.is_some()).count(), 1);
}

/// What has to keep a frame of its own.
#[test]
fn frames_that_stay() {
    // Whether `f` calls `last` itself: then `inner` was copied.
    let copied = |change: &dyn Fn(&mut Program)| {
        let p = with_cleanup(change);
        calls_in(&p, 0)
            .iter()
            .any(|c| c.callee == Callee::Func(FuncId::from_usize(LAST)))
    };
    fn first(p: &mut Program, f: usize) -> &mut lir::Call {
        match &mut p.funcs[FuncId::from_usize(f)].blocks[b(1)].insts[0] {
            Inst::Call(c) => c,
            _ => panic!("a call"),
        }
    }
    assert!(copied(&|_| {}));
    assert!(!copied(&|p| first(p, 2).guarded = true));
    assert!(!copied(&|p| first(p, 2).catches = true));
    assert!(!copied(
        &|p| p.broken_contract = Some(FuncId::from_usize(LAST))
    ));
    assert!(!copied(&|p| {
        let hidden = line(p, "std", true);
        first(p, 2).line = Some(hidden);
    }));
    // `f` has a scope, and `inner` a cleanup block.
    let scope = |p: &mut Program| {
        let f = &mut p.funcs[FuncId::from_usize(0)];
        let at = f.vals.push(Kind::I64);
        f.blocks[b(1)].insts.push(Inst::Frame(at));
    };
    assert!(!copied(&scope));
    assert!(copied(&|p| {
        scope(p);
        first(p, 2).unwind = None;
    }));
}

/// A function with 60 instructions is copied if only one call leads to it, and
/// no address. Then nothing is left of it.
#[test]
fn a_function_with_one_call() {
    let to = FuncId::from_usize(1);
    let copied = |calls: usize, size: usize, change: &dyn Fn(&mut Program)| {
        let insts = vec![call_of(to, None, vec![]); calls];
        let mut p = function(1, &[], 0, vec![(insts, Term::Return(Some(v(0))))]);
        let much = vec![(vec![Inst::Fence; size], Term::Return(None))];
        let mut other = function(1, &[], 0, much);
        let f = &mut other.funcs[FuncId::from_usize(0)];
        (f.params, f.result) = (vec![], None);
        another(&mut p, "called", other);
        change(&mut p);
        optimise(&mut p);
        let left = calls_in(&p, 0).len();
        assert!(left == 0 || left == calls);
        left == 0
    };
    assert!(copied(2, 40, &|_| {}));
    assert!(!copied(2, 60, &|_| {}));
    assert!(copied(1, 60, &|_| {}));
    assert!(!copied(1, 101, &|_| {}));
    // Something else can call it too.
    assert!(!copied(1, 60, &|p| p.at_limit = Some(to)));
    assert!(!copied(1, 60, &|p| {
        let refs = vec![(0, lir::Symbol::Func(to))];
        p.data.push(lir::Data {
            bytes: vec![0; 8],
            refs,
        });
    }));
    assert!(!copied(1, 60, &|p| {
        let f = &mut p.funcs[FuncId::from_usize(0)];
        let at = f.vals.push(Kind::I64);
        f.blocks[b(0)]
            .insts
            .push(Inst::Symbol(at, lir::Symbol::Func(to)));
    }));
}

/// The function `check` panics in `fails`, which never returns. The code of
/// `fails` isn't copied into `check`, nor is `text`, which only the panic
/// needs. So `check` stays small enough to be copied itself.
#[test]
fn code_for_a_panic() {
    let id = FuncId::from_usize;
    let start = || (vec![], Term::Goto(b(1), vec![]));
    let mut p = function(
        1,
        &[],
        0,
        vec![
            start(),
            (
                vec![call_of(id(1), None, vec![v(0)])],
                Term::Return(Some(v(0))),
            ),
        ],
    );
    let check = vec![
        start(),
        (
            vec![Inst::Conv(lir::Conv::Truncate, v(1), v(0))],
            Term::Branch(v(1), b(2), b(3)),
        ),
        // No block says that it is only for a panic.
        (
            vec![call_of(id(3), None, vec![v(0)])],
            Term::Goto(b(4), vec![]),
        ),
        (vec![], Term::Return(None)),
        (vec![call_of(id(2), None, vec![v(0)])], Term::Unreachable),
    ];
    let fails = vec![start(), (vec![Inst::Fence], Term::Unreachable)];
    let text = vec![start(), (vec![Inst::Fence], Term::Return(None))];
    for (name, blocks) in [("check", check), ("fails", fails), ("text", text)] {
        let mut other = function(2, &[1], 0, blocks);
        other.funcs[id(0)].result = None;
        another(&mut p, name, other);
    }
    optimise(&mut p);
    let calls = calls_in(&p, 0);
    let called: Vec<_> = calls.iter().map(|c| c.callee).collect();
    assert_eq!(called.len(), 2, "{}", lir::print(&p));
    assert!(called.contains(&Callee::Func(id(2))) && called.contains(&Callee::Func(id(3))));
}

/// The checks of a division by 10, and the blocks that only they lead to, are
/// gone. Those of a division by an unknown number stay.
#[test]
fn checks_of_a_division() {
    let checks = |by: Inst| {
        let zero = |to, a, b| Inst::Cmp {
            op: Cmp::Eq,
            signed: false,
            to: v(to),
            a: v(a),
            b: v(b),
        };
        let mut p = function(
            10,
            &[3, 6, 7, 8],
            1,
            vec![
                (
                    vec![
                        by,
                        Inst::Const(v(2), 0),
                        zero(3, 1, 2),
                        Inst::Exit(v(3), b(1)),
                        Inst::Const(v(4), i64::MIN as u64),
                        Inst::Const(v(5), u64::MAX),
                        zero(6, 0, 4),
                        zero(7, 1, 5),
                        Inst::Bin(Bin::And, v(8), v(6), v(7)),
                        Inst::Exit(v(8), b(1)),
                        Inst::Bin(Bin::DivS, v(9), v(0), v(1)),
                    ],
                    Term::Return(Some(v(9))),
                ),
                (vec![], Term::Return(Some(v(0)))),
            ],
        );
        optimise(&mut p);
        let f = &p.funcs[FuncId::from_usize(0)];
        let left = f.blocks.iter().flat_map(|b| &b.insts);
        left.filter(|i| matches!(i, Inst::Exit(..))).count()
    };
    assert_eq!(checks(Inst::Const(v(1), 10)), 0);
    assert_eq!(checks(Inst::Const(v(1), 0)), 1);
    assert_eq!(checks(Inst::Const(v(1), u64::MAX)), 1);
    assert_eq!(checks(Inst::Load(v(1), Addr::Val(v(0), 0))), 2);
}

/// Comparisons of constants know the size and the sign of their numbers.
#[test]
fn known_comparisons() {
    let holds = |op, signed, a: u64, b: u64, small: bool| {
        let mut p = function(
            4,
            if small { &[1, 2, 3] } else { &[3] },
            0,
            vec![(
                vec![
                    Inst::Const(v(1), a),
                    Inst::Const(v(2), b),
                    Inst::Cmp {
                        op,
                        signed,
                        to: v(3),
                        a: v(1),
                        b: v(2),
                    },
                ],
                Term::Return(Some(v(3))),
            )],
        );
        optimise(&mut p);
        let f = &p.funcs[FuncId::from_usize(0)];
        let mut all = f.blocks.iter().flat_map(|b| &b.insts);
        match all.next() {
            Some(Inst::Const(_, n)) => *n == 1,
            other => panic!("{other:?} is left"),
        }
    };
    let minus = u64::MAX;
    assert!(holds(Cmp::Lt, true, minus, 1, false));
    assert!(holds(Cmp::Gt, false, minus, 1, false));
    // The upper bits of a byte don't count.
    assert!(holds(Cmp::Eq, false, minus, 255, true));
    assert!(holds(Cmp::Le, true, 200, 0, true));
    assert!(holds(Cmp::Ge, false, 200, 100, true));
    assert!(!holds(Cmp::Ne, true, 256, 0, true));
}

/// `if v0 < 1 { 1 } else { v0 < 9 }`, whose answer goes to a block that only
/// branches on it. `more` is added there, and `end` is one of its sides.
fn an_answer(more: Vec<Inst>, end: Val, shown: Option<Val>) -> Func {
    let less = |to, b| Inst::Cmp {
        op: Cmp::Lt,
        signed: true,
        to: v(to),
        a: v(0),
        b: v(b),
    };
    let mut p = function(
        12,
        &[3, 4, 5, 6, 7],
        0,
        vec![
            (vec![], Term::Goto(b(1), vec![])),
            (
                vec![Inst::Const(v(1), 1), Inst::Const(v(2), 9), less(3, 1)],
                Term::Branch(v(3), b(2), b(3)),
            ),
            (
                vec![Inst::Const(v(4), 1)],
                Term::Goto(b(4), vec![v(4), v(1)]),
            ),
            (vec![less(5, 2)], Term::Goto(b(4), vec![v(5), v(2)])),
            (more, Term::Branch(v(6), b(5), b(6))),
            (vec![], Term::Return(Some(end))),
            (vec![], Term::Return(Some(v(0)))),
        ],
    );
    p.funcs[FuncId::from_usize(0)].blocks[b(4)].params = vec![v(6), v(8)];
    let var = |v| lir::Var {
        name: "x".into(),
        span: Span::new(FileId::from_usize(0), 0, 1),
        ty: Idx::from_usize(0),
        param: false,
        at: Some(vec![lir::Find::Val(v)]),
    };
    p.funcs[FuncId::from_usize(0)].vars = shown.into_iter().map(var).collect();
    optimise(&mut p);
    std::mem::take(&mut p.funcs[FuncId::from_usize(0)])
}

/// How many blocks have parameters.
fn with_params(f: &Func) -> usize {
    f.blocks.iter().filter(|b| !b.params.is_empty()).count()
}

#[test]
fn a_known_answer() {
    // Each way goes to its side, and the second one asks at its own end.
    let f = an_answer(vec![], v(2), None);
    assert_eq!(with_params(&f), 0);
    let ends = |t: fn(&Term) -> bool| {
        f.blocks
            .iter()
            .filter_map(|b| b.term.as_ref())
            .filter(|x| t(x))
            .count()
    };
    assert_eq!(ends(|t| matches!(t, Term::Branch(..))), 2);
    // A block that computes more is left out only where all of it is known.
    let and = Inst::Bin(Bin::Xor, v(7), v(6), v(6));
    assert_eq!(with_params(&an_answer(vec![and], v(2), None)), 0);
}

#[test]
fn an_answer_that_stays() {
    // Something else uses a value of the block.
    assert_eq!(with_params(&an_answer(vec![], v(8), None)), 1);
    // A debugger finds a variable by it.
    assert_eq!(with_params(&an_answer(vec![], v(2), Some(v(8)))), 1);
    // The block does something.
    let store = Inst::Store(Addr::Val(v(0), 0), v(8));
    assert_eq!(with_params(&an_answer(vec![store], v(2), None)), 1);
}

/// Blocks that only lead to each other don't keep the optimiser busy.
#[test]
fn a_circle() {
    let mut p = function(
        1,
        &[],
        0,
        vec![
            (vec![], Term::Goto(b(1), vec![])),
            (vec![], Term::Goto(b(2), vec![])),
            (vec![], Term::Goto(b(3), vec![])),
            (vec![], Term::Goto(b(2), vec![])),
        ],
    );
    optimise(&mut p);
}

/// The bits of floats have another order: `-1.0 < 1.0` isn't answered.
#[test]
fn floats_that_are_compared() {
    let mut p = function(
        4,
        &[3],
        0,
        vec![(
            vec![
                Inst::Const(v(1), (-1f64).to_bits()),
                Inst::Const(v(2), 1f64.to_bits()),
                Inst::Cmp {
                    op: Cmp::Lt,
                    signed: false,
                    to: v(3),
                    a: v(1),
                    b: v(2),
                },
            ],
            Term::Return(Some(v(3))),
        )],
    );
    let f = &mut p.funcs[FuncId::from_usize(0)];
    f.vals[v(1)] = Kind::F64;
    f.vals[v(2)] = Kind::F64;
    optimise(&mut p);
    assert_eq!(p.funcs[FuncId::from_usize(0)].blocks[b(0)].insts.len(), 3);
}

/// A read that nothing uses goes away, but not one that another thread or a
/// device can watch, and none in a kernel.
#[test]
fn reads_without_a_use() {
    let left = |bare: bool| {
        let insts = vec![
            Inst::Load(v(1), Addr::Val(v(0), 0)),
            Inst::LoadNow(v(2), Addr::Val(v(0), 8)),
            Inst::Load(v(3), Addr::Val(v(0), 16)),
        ];
        let mut p = function(4, &[], 0, vec![(insts, Term::Return(Some(v(3))))]);
        p.bare = bare.then_some(lir::Bare {
            stack: Idx::from_usize(0),
            locals: Idx::from_usize(0),
        });
        optimise(&mut p);
        p.funcs[FuncId::from_usize(0)].blocks[b(0)].insts.clone()
    };
    assert_eq!(left(true).len(), 3);
    let left = left(false);
    assert!(matches!(left[..], [Inst::LoadNow(..), Inst::Load(..)]));
}

/// `for at in 0..v0`, which asks again whether `at` is in it, whether a byte is
/// one, and whether the next `at` fits.
#[test]
fn checks_that_cannot_fail() {
    let cmp = |op, signed, to, a, b| Inst::Cmp {
        op,
        signed,
        to: v(to),
        a: v(a),
        b: v(b),
    };
    let loops = |start: u64, down: bool| {
        let fail = 4;
        let mut p = function(
            13,
            &[3, 5, 6, 7, 9, 10],
            0,
            vec![
                (
                    vec![Inst::Const(v(1), start), Inst::Const(v(11), 0)],
                    Term::Goto(b(1), vec![v(1)]),
                ),
                (
                    vec![cmp(if down { Cmp::Gt } else { Cmp::Lt }, true, 3, 2, 0)],
                    Term::Branch(v(3), b(2), b(3)),
                ),
                (
                    vec![
                        cmp(Cmp::Lt, true, 5, 2, 11),
                        Inst::Exit(v(5), b(fail)),
                        cmp(Cmp::Le, true, 6, 0, 2),
                        Inst::Exit(v(6), b(fail)),
                        Inst::Load(v(7), Addr::Val(v(0), 0)),
                        Inst::Conv(lir::Conv::ExtendU, v(8), v(7)),
                        cmp(Cmp::Lt, true, 9, 8, 11),
                        Inst::Exit(v(9), b(fail)),
                        Inst::Store(Addr::Val(v(0), 8), v(8)),
                        Inst::Const(v(4), if down { u64::MAX } else { 1 }),
                        add(12, 2, 4, fail),
                    ],
                    Term::Goto(b(1), vec![v(12)]),
                ),
                (vec![], Term::Return(Some(v(2)))),
                (vec![], Term::Return(Some(v(0)))),
            ],
        );
        p.funcs[FuncId::from_usize(0)].blocks[b(1)].params = vec![v(2)];
        optimise(&mut p);
        assert_eq!(lir::verify(&p), Vec::<String>::new());
        let f = &p.funcs[FuncId::from_usize(0)];
        let left = f.blocks.iter().flat_map(|b| &b.insts);
        left.filter(|i| i.exit().is_some()).count()
    };
    assert_eq!(loops(0, false), 0);
    // It can start below 0 now, which is the only thing that can go wrong.
    assert_eq!(loops(-5i64 as u64, false), 1);
    // Down to `v0`, it can be below 0 as well, and is never `v0` itself.
    assert_eq!(loops(0, true), 2);
}
