//! Random functions on small numbers, which run before and after a pass with
//! every input.

use super::{b, v};
use base::idx::Idx;
use lir::{Bin, Block, BlockId, Checked, Cmp, Conv, Func, Inst, Kind, Term, Val};

struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % n
    }

    fn one<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len())]
    }
}

struct Make {
    f: Func,
    r: Random,
    now: BlockId,
    /// The values that can be used here.
    known: Vec<Val>,
}

const CMPS: [Cmp; 6] = [Cmp::Eq, Cmp::Ne, Cmp::Lt, Cmp::Le, Cmp::Gt, Cmp::Ge];

impl Make {
    fn val(&mut self, k: Kind) -> Val {
        self.f.vals.push(k)
    }

    fn block(&mut self) -> BlockId {
        self.f.blocks.push(Block::default())
    }

    fn add(&mut self, i: Inst) {
        self.f.blocks[self.now].insts.push(i);
    }

    fn end(&mut self, t: Term) {
        self.f.blocks[self.now].term = Some(t);
    }

    fn number(&mut self, k: Kind) -> Val {
        let n = match self.r.below(3) {
            0 => self
                .r
                .one(&[0, 1, 2, 10, 100, 126, 127, 128, 129, 254, 255]),
            1 => self.r.one(&[u64::MAX, u64::MAX - 1, 32767, 32768, 65535]),
            _ => self.r.below(256) as u64,
        };
        let to = self.val(k);
        self.add(Inst::Const(to, n & (u64::MAX >> (64 - 8 * k.size()))));
        to
    }

    /// A number from `least` on, below `end`.
    fn small(&mut self, k: Kind, least: usize, end: usize) -> Val {
        let to = self.val(k);
        let n = least + self.r.below(end - least);
        self.add(Inst::Const(to, n as u64));
        to
    }

    /// Something of this kind, more often one of the last values.
    fn any(&mut self, k: Kind) -> Val {
        let of: Vec<Val> = self
            .known
            .iter()
            .copied()
            .filter(|v| self.f.vals[*v] == k)
            .collect();
        match self.r.below(4) {
            0 => self.number(k),
            _ if of.is_empty() => self.number(k),
            1 => of[of.len() - 1],
            _ => self.r.one(&of),
        }
    }

    fn kind(&mut self) -> Kind {
        self.r.one(&[Kind::I8, Kind::I8, Kind::I16])
    }

    fn compare(&mut self) -> Val {
        let k = self.kind();
        let (a, b, to) = (self.any(k), self.any(k), self.val(Kind::I8));
        let (op, signed) = (self.r.one(&CMPS), self.r.below(2) == 0);
        self.add(Inst::Cmp {
            op,
            signed,
            to,
            a,
            b,
        });
        to
    }

    /// A block that ends the function.
    fn fail(&mut self) -> BlockId {
        let to = self.block();
        self.f.blocks[to].term = Some(Term::Return(None));
        to
    }

    fn step(&mut self) {
        let k = self.kind();
        let to = match self.r.below(12) {
            0..=3 => {
                let (a, b, to, fail) = (self.any(k), self.any(k), self.val(k), self.fail());
                let op = self
                    .r
                    .one(&[Checked::Add, Checked::Add, Checked::Sub, Checked::Mul]);
                let signed = self.r.below(2) == 0;
                self.add(Inst::Checked {
                    op,
                    signed,
                    to,
                    a,
                    b,
                    fail,
                });
                to
            }
            4 => {
                let (v, to) = (self.compare(), self.fail());
                self.add(Inst::Exit(v, to));
                v
            }
            5 => self.compare(),
            6 | 7 => {
                let (op, from, k) = self.r.one(&[
                    (Conv::ExtendS, Kind::I8, Kind::I16),
                    (Conv::ExtendU, Kind::I8, Kind::I16),
                    (Conv::Truncate, Kind::I16, Kind::I8),
                ]);
                let (a, to) = (self.any(from), self.val(k));
                self.add(Inst::Conv(op, to, a));
                to
            }
            _ => {
                let op = self.r.one(&[
                    Bin::Add,
                    Bin::Sub,
                    Bin::Mul,
                    Bin::MulHigh,
                    Bin::And,
                    Bin::Or,
                    Bin::Xor,
                    Bin::Shl,
                    Bin::ShrS,
                    Bin::ShrU,
                    Bin::Rotl,
                    Bin::Rotr,
                    Bin::DivS,
                    Bin::DivU,
                    Bin::RemS,
                    Bin::RemU,
                ]);
                let a = match self.r.below(4) {
                    // From 20 to 27.
                    0 => {
                        let (a, few, more) =
                            (self.any(k), self.small(k, 7, 8), self.small(k, 20, 21));
                        let (low, a_few) = (self.val(k), self.val(k));
                        self.add(Inst::Bin(Bin::And, low, a, few));
                        self.add(Inst::Bin(Bin::Add, a_few, low, more));
                        a_few
                    }
                    _ => self.any(k),
                };
                let least =
                    usize::from(matches!(op, Bin::DivS | Bin::DivU | Bin::RemS | Bin::RemU));
                let shifts = matches!(op, Bin::Shl | Bin::ShrS | Bin::ShrU);
                let b = match self.r.below(4) {
                    // These don't work with every number.
                    0 if least == 1 || shifts => self.small(k, least, 8),
                    1 if least == 1 => self.small(k, 1, 128),
                    2 if least == 1 || shifts => {
                        let (a, few) = (self.any(k), self.small(k, 0, 8));
                        let (to, one) = (self.val(k), self.small(k, least, 2));
                        self.add(Inst::Bin(Bin::And, to, a, few));
                        let b = self.val(k);
                        self.add(Inst::Bin(Bin::Or, b, to, one));
                        b
                    }
                    _ => self.any(k),
                };
                let to = self.val(k);
                self.add(Inst::Bin(op, to, a, b));
                to
            }
        };
        self.known.push(to);
    }

    fn some(&mut self, deep: usize) {
        for _ in 0..1 + self.r.below(4) {
            match self.r.below(if deep == 0 { 4 } else { 7 }) {
                0..=3 => self.step(),
                4 | 5 => self.either(deep - 1),
                _ => self.again(deep - 1),
            }
        }
    }

    /// Two ways, and what each of them found.
    fn either(&mut self, deep: usize) {
        let (is, k) = (self.compare(), self.kind());
        let (yes, no, after) = (self.block(), self.block(), self.block());
        let known = self.known.len();
        if self.r.below(3) == 0 {
            // Without a second way.
            self.end(Term::Branch(is, yes, after));
            self.now = yes;
            self.some(deep);
            self.end(Term::Goto(after, Vec::new()));
            self.f.blocks[no].term = Some(Term::Unreachable);
            self.known.truncate(known);
            self.now = after;
            return;
        }
        self.end(Term::Branch(is, yes, no));
        for way in [yes, no] {
            self.now = way;
            self.some(deep);
            let found = self.any(k);
            self.end(Term::Goto(after, vec![found]));
            self.known.truncate(known);
        }
        let found = self.val(k);
        self.f.blocks[after].params.push(found);
        self.known.push(found);
        self.now = after;
    }

    /// A loop with one variable, which often counts.
    fn again(&mut self, deep: usize) {
        let k = self.kind();
        let (start, at) = (self.any(k), self.val(k));
        let (head, body, after) = (self.block(), self.block(), self.block());
        self.end(Term::Goto(head, vec![start]));
        self.f.blocks[head].params.push(at);
        self.now = head;
        self.known.push(at);
        let (to, is) = (self.any(k), self.val(Kind::I8));
        let (op, signed) = (self.r.one(&CMPS), self.r.below(3) != 0);
        self.add(Inst::Cmp {
            op,
            signed,
            to: is,
            a: at,
            b: to,
        });
        self.end(Term::Branch(is, body, after));
        let known = self.known.len();
        self.now = body;
        self.some(deep);
        let next = match self.r.below(3) {
            0 => self.any(k),
            _ => {
                let (one, to, fail) = (self.val(k), self.val(k), self.fail());
                self.add(Inst::Const(one, 1));
                let op = self.r.one(&[Checked::Add, Checked::Sub]);
                self.add(Inst::Checked {
                    op,
                    signed,
                    to,
                    a: at,
                    b: one,
                    fail,
                });
                to
            }
        };
        self.end(Term::Goto(head, vec![next]));
        self.known.truncate(known);
        self.now = after;
    }
}

fn make(seed: u64) -> Func {
    let mut m = Make {
        f: Func::default(),
        r: Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1),
        now: b(0),
        known: vec![v(0)],
    };
    m.val(Kind::I8);
    m.f.params.push(v(0));
    m.block();
    m.some(3);
    m.end(Term::Return(None));
    m.f
}

/// Every value that the function computes with this input, in order, and the
/// blocks that it goes through. `None` when an operation isn't allowed.
fn run(f: &Func, input: u64) -> Option<Vec<(usize, u64)>> {
    let mut now = vec![0u64; f.vals.len()];
    let mut out = Vec::new();
    now[0] = input;
    let mut at = b(0);
    'blocks: while out.len() < 400 {
        out.push((usize::MAX, at.index() as u64));
        let block = &f.blocks[at];
        for i in &block.insts {
            let int =
                |v: Val, signed: bool| crate::checks::number(f.vals[v], signed, now[v.index()]);
            let n = match i {
                Inst::Const(_, n) => *n as i128,
                Inst::Cmp {
                    op, signed, a, b, ..
                } => {
                    let (a, b) = (int(*a, *signed), int(*b, *signed));
                    i128::from(match op {
                        Cmp::Eq => a == b,
                        Cmp::Ne => a != b,
                        Cmp::Lt => a < b,
                        Cmp::Le => a <= b,
                        Cmp::Gt => a > b,
                        Cmp::Ge => a >= b,
                    })
                }
                Inst::Checked {
                    op,
                    signed,
                    to,
                    a,
                    b,
                    fail,
                } => {
                    let (a, b) = (int(*a, *signed), int(*b, *signed));
                    let n = match op {
                        Checked::Add => a + b,
                        Checked::Sub => a - b,
                        Checked::Mul => a * b,
                    };
                    if crate::checks::number(f.vals[*to], *signed, n as u64) != n {
                        at = *fail;
                        continue 'blocks;
                    }
                    n
                }
                Inst::Exit(v, to) => {
                    if now[v.index()] & 1 == 1 {
                        at = *to;
                        continue 'blocks;
                    }
                    continue;
                }
                Inst::Conv(op, _, a) => int(*a, *op == Conv::ExtendS),
                Inst::Bin(op, _, a, b) => {
                    let bits = 8 * f.vals[*a].size() as i128;
                    let ((sa, sb), (ua, ub)) = (
                        (int(*a, true), int(*b, true)),
                        (int(*a, false), int(*b, false)),
                    );
                    match op {
                        Bin::Add => sa + sb,
                        Bin::Sub => sa - sb,
                        Bin::Mul => sa * sb,
                        Bin::MulHigh => ((ua as u128 * ub as u128) >> bits) as i128,
                        Bin::And => sa & sb,
                        Bin::Or => sa | sb,
                        Bin::Xor => sa ^ sb,
                        Bin::Shl | Bin::ShrS | Bin::ShrU if ub >= bits => return None,
                        Bin::Shl => sa << ub,
                        Bin::ShrS => sa >> ub,
                        Bin::ShrU => ua >> ub,
                        Bin::Rotl | Bin::Rotr => {
                            let n = match op {
                                Bin::Rotl => ub % bits,
                                _ => (bits - ub % bits) % bits,
                            };
                            ua << n | ua >> (bits - n)
                        }
                        _ if ub == 0 => return None,
                        Bin::DivS | Bin::RemS if sb == -1 => return None,
                        Bin::DivS => sa / sb,
                        Bin::RemS => sa % sb,
                        Bin::DivU => ua / ub,
                        Bin::RemU => ua % ub,
                        Bin::DivF => return None,
                    }
                }
                other => panic!("{other:?} isn't made here"),
            };
            let to = i.result().expect("it has a result");
            now[to.index()] = n as u64 & (u64::MAX >> (64 - 8 * f.vals[to].size()));
            out.push((to.index(), now[to.index()]));
        }
        match block.term.as_ref().expect("the block ends") {
            Term::Goto(to, args) => {
                let args: Vec<u64> = args.iter().map(|a| now[a.index()]).collect();
                for (p, a) in f.blocks[*to].params.iter().zip(args) {
                    now[p.index()] = a;
                    out.push((p.index(), a));
                }
                at = *to;
            }
            Term::Branch(v, yes, no) => at = if now[v.index()] & 1 == 1 { *yes } else { *no },
            _ => return Some(out),
        }
    }
    Some(out)
}

/// No check goes away that could fail, and no value changes.
#[test]
fn limits_of_random_functions() {
    let (mut removed, mut ran, mut without_end) = (0, 0, 0);
    for seed in 1..=3000 {
        let before = make(seed);
        let mut after = before.clone();
        let Some(limits) = crate::limits::of(&before) else {
            without_end += 1;
            continue;
        };
        removed += usize::from(crate::limits::unneeded(&mut after));
        for input in 0..256 {
            let was = run(&before, input);
            ran += usize::from(was.is_some());
            for (v, n) in was.iter().flatten().filter(|(v, _)| *v != usize::MAX) {
                let n = crate::checks::number(before.vals[Val::from_usize(*v)], true, *n);
                let (first, last) = limits[*v].expect("something leads there");
                assert!(
                    first <= n && n <= last,
                    "seed {seed}: {n} for {v}:\n{before:#?}"
                );
            }
            if was.is_some() && was != run(&after, input) {
                panic!("seed {seed}, input {input}:\n{before:#?}\n{after:#?}");
            }
        }
    }
    assert!(
        removed > 1000 && ran > 100_000 && without_end < 1,
        "{removed} functions, {ran} runs, {without_end} without an end"
    );
}
