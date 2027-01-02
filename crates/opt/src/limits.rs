//! Checks that can't fail.
//!
//! Each value has a smallest and a largest number that it can be: a byte that
//! became a larger number is never below 0. A condition that holds on every way
//! to a place says more: inside `while at < len`, `at` is below `len`.

use crate::checks::number;
use base::idx::{Idx, IndexVec};
use lir::{Bin, BlockId, Checked, Cmp, Conv, Func, Inst, Kind, Term, Val};

/// How often a limit of a parameter moves before it counts as unknown.
const MOVES: u8 = 2;
/// After so many rounds without an end, nothing changes.
const ROUNDS: usize = 16;
/// How many conditions are looked at for one question.
const FACTS: usize = 32;

/// The numbers with a sign that a value can be, from the first to the last.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Range(i128, i128);

impl Range {
    fn all(k: Kind) -> Range {
        // A vector is no number, so nothing is known about it.
        if k.size() == 16 {
            return Range(i128::MIN, i128::MAX);
        }
        let half = 1i128 << (8 * k.size() - 1);
        Range(-half, half - 1)
    }

    /// The same bits as numbers without a sign.
    fn unsigned(self, k: Kind) -> Range {
        match self.0 >= 0 {
            true => self,
            false => Range(0, (1 << (8 * k.size())) - 1),
        }
    }

    fn of(self, signed: bool, k: Kind) -> Range {
        if signed { self } else { self.unsigned(k) }
    }

    /// All numbers of the kind if one doesn't fit.
    fn fit(self, k: Kind) -> Range {
        if self.is_in(Range::all(k)) {
            self
        } else {
            Range::all(k)
        }
    }

    fn is_in(self, o: Range) -> bool {
        o.0 <= self.0 && self.1 <= o.1
    }

    fn with(self, o: Range) -> Range {
        Range(self.0.min(o.0), self.1.max(o.1))
    }

    /// The numbers in both, if there are any.
    fn both(self, o: Range) -> Option<Range> {
        let r = Range(self.0.max(o.0), self.1.min(o.1));
        (r.0 <= r.1).then_some(r)
    }

    fn corners(self, o: Range, f: impl Fn(i128, i128) -> i128) -> Range {
        let all = [
            f(self.0, o.0),
            f(self.0, o.1),
            f(self.1, o.0),
            f(self.1, o.1),
        ];
        all.iter()
            .fold(Range(all[0], all[0]), |r, n| r.with(Range(*n, *n)))
    }

    fn compute(self, op: Checked, o: Range) -> Range {
        match op {
            Checked::Add => Range(self.0 + o.0, self.1 + o.1),
            Checked::Sub => Range(self.0 - o.1, self.1 - o.0),
            Checked::Mul => self.corners(o, |a, b| a.saturating_mul(b)),
        }
    }
}

/// How two numbers can be to each other.
const LESS: u8 = 1;
const SAME: u8 = 2;
const MORE: u8 = 4;

fn ways(op: Cmp) -> u8 {
    match op {
        Cmp::Eq => SAME,
        Cmp::Ne => LESS | MORE,
        Cmp::Lt => LESS,
        Cmp::Le => LESS | SAME,
        Cmp::Gt => MORE,
        Cmp::Ge => MORE | SAME,
    }
}

fn turned(ways: u8) -> u8 {
    let less = if ways & MORE != 0 { LESS } else { 0 };
    let more = if ways & LESS != 0 { MORE } else { 0 };
    ways & SAME | less | more
}

/// A comparison whose answer is known at some places.
#[derive(Clone, Copy)]
struct Fact {
    signed: bool,
    a: Val,
    b: Val,
    ways: u8,
}

/// A part of a block, up to an instruction that can leave it.
struct Piece {
    block: BlockId,
    first: usize,
    /// One behind the last one.
    end: usize,
    /// Whether the block ends with it.
    last: bool,
    fact: Option<Fact>,
    /// The nearest piece with a fact that each way to this one goes through.
    over: Option<usize>,
}

const NONE: usize = usize::MAX;

struct Look<'f> {
    f: &'f Func,
    pieces: Vec<Piece>,
    ranges: Vec<Option<Range>>,
}

/// The pieces of a function that something leads to.
fn pieces(f: &Func) -> Vec<Piece> {
    let mut first = vec![0; f.blocks.len()];
    let mut all: Vec<(BlockId, usize, usize)> = Vec::new();
    for (id, b) in f.blocks.iter_enumerated() {
        first[id.index()] = all.len();
        let mut start = 0;
        for (n, i) in b.insts.iter().enumerate() {
            if i.exit().is_some() {
                all.push((id, start, n + 1));
                start = n + 1;
            }
        }
        all.push((id, start, b.insts.len()));
    }
    let ways_out = |n: usize| {
        let (id, _, end) = all[n];
        let b = &f.blocks[id];
        let mut out = Vec::new();
        if all.get(n + 1).is_some_and(|p| p.0 == id) {
            out.push(n + 1);
            out.extend(b.insts[end - 1].exit().map(|to| first[to.index()]));
        } else if let Some(t) = &b.term {
            t.each_target(&mut |to| out.push(first[to.index()]));
        }
        out
    };
    // Backwards from the last one that is done.
    let mut order = Vec::new();
    let mut seen = vec![false; all.len()];
    let mut work = vec![(0, false)];
    while let Some((n, done)) = work.pop() {
        if done {
            order.push(n);
        } else if !std::mem::replace(&mut seen[n], true) {
            work.push((n, true));
            work.extend(ways_out(n).into_iter().map(|to| (to, false)));
        }
    }
    order.reverse();
    let mut place = vec![NONE; all.len()];
    for (at, n) in order.iter().enumerate() {
        place[*n] = at;
    }
    let mut from: Vec<Vec<usize>> = vec![Vec::new(); order.len()];
    for (at, n) in order.iter().enumerate() {
        for to in ways_out(*n) {
            from[place[to]].push(at);
        }
    }
    let mut over = vec![NONE; order.len()];
    over[0] = 0;
    let mut changed = true;
    while changed {
        changed = false;
        for at in 1..order.len() {
            let mut new = NONE;
            for p in from[at].iter().filter(|p| over[**p] != NONE) {
                let mut p = *p;
                while new != NONE && p != new {
                    if p > new {
                        p = over[p]
                    } else {
                        new = over[new]
                    }
                }
                new = p;
            }
            changed |= over[at] != new;
            over[at] = new;
        }
    }
    let mut made: Vec<Option<Fact>> = vec![None; f.vals.len()];
    for i in f.blocks.iter().flat_map(|b| &b.insts) {
        if let Inst::Cmp {
            op,
            signed,
            to,
            a,
            b,
        } = i
            && !f.vals[*a].is_float()
        {
            let (signed, a, b, ways) = (*signed, *a, *b, ways(*op));
            made[to.index()] = Some(Fact { signed, a, b, ways });
        }
    }
    let fact = |at: usize| {
        let [before] = from[at][..] else { return None };
        let (id, _, end) = all[order[before]];
        let b = &f.blocks[id];
        let next = order[at] == order[before] + 1 && all[order[at]].0 == id;
        let last = all.get(order[before] + 1).is_none_or(|p| p.0 != id);
        let (v, holds) = match (&b.term, last) {
            (Some(Term::Branch(v, yes, no)), true) if yes != no => (*v, *yes == all[order[at]].0),
            (_, false) => match &b.insts[end - 1] {
                Inst::Exit(v, _) => (*v, !next),
                _ => return None,
            },
            _ => return None,
        };
        let f = made[v.index()]?;
        let ways = if holds {
            f.ways
        } else {
            f.ways ^ (LESS | SAME | MORE)
        };
        Some(Fact { ways, ..f })
    };
    let mut out: Vec<Piece> = Vec::with_capacity(order.len());
    for (at, n) in order.iter().enumerate() {
        let (block, first, end) = all[*n];
        // It is done already, because it comes before this one.
        let above = out.get(over[at]).map(|p| match p.fact {
            Some(_) => Some(over[at]),
            None => p.over,
        });
        out.push(Piece {
            block,
            first,
            end,
            last: all.get(n + 1).is_none_or(|p| p.0 != block),
            fact: fact(at),
            over: above.flatten(),
        });
    }
    out
}

impl Look<'_> {
    fn kind(&self, v: Val) -> Kind {
        self.f.vals[v]
    }

    /// The conditions that hold in a piece.
    fn facts(&self, at: usize) -> impl Iterator<Item = Fact> + '_ {
        let up = |at: &usize| self.pieces[*at].over;
        let all = std::iter::successors(Some(at), up);
        all.filter_map(|at| self.pieces[at].fact).take(FACTS)
    }

    /// The numbers that `v` can be in a piece.
    fn range(&self, v: Val, at: usize) -> Option<Range> {
        let k = self.kind(v);
        let mut r = self.ranges[v.index()]?;
        if r.0 == r.1 {
            return Some(r);
        }
        for f in self.facts(at) {
            let (other, ways) = match v {
                v if v == f.a => (f.b, f.ways),
                v if v == f.b => (f.a, turned(f.ways)),
                _ => continue,
            };
            let Some(o) = self.ranges[other.index()] else {
                continue;
            };
            let o = o.of(f.signed, k);
            let mut limit = r.of(f.signed, k);
            if ways & MORE == 0 {
                limit.1 = limit.1.min(o.1 - i128::from(ways & SAME == 0));
            }
            if ways & LESS == 0 {
                limit.0 = limit.0.max(o.0 + i128::from(ways & SAME == 0));
            }
            // Without a sign, it only says something about the numbers from 0.
            if limit.0 <= limit.1 && (f.signed || limit.1 <= Range::all(k).1) {
                r = r.both(limit).unwrap_or(r);
            }
        }
        Some(r)
    }

    /// The answer to a comparison in a piece.
    fn answer(&self, f: Fact, at: usize) -> Option<bool> {
        let k = self.kind(f.a);
        let (a, b) = (self.range(f.a, at)?, self.range(f.b, at)?);
        let natural = a.0 >= 0 && b.0 >= 0;
        let (a, b) = (a.of(f.signed, k), b.of(f.signed, k));
        let mut can = 0;
        can |= if a.0 < b.1 { LESS } else { 0 };
        can |= if a.1 > b.0 { MORE } else { 0 };
        can |= if a.both(b).is_some() { SAME } else { 0 };

        for o in self.facts(at) {
            let mut ways = match (o.a, o.b) {
                (a, b) if (a, b) == (f.a, f.b) => o.ways,
                (a, b) if (b, a) == (f.a, f.b) => turned(o.ways),
                _ => continue,
            };
            // Whether they are the same doesn't depend on the sign.
            if o.signed != f.signed && !natural {
                ways |= if ways & (LESS | MORE) != 0 {
                    LESS | MORE
                } else {
                    0
                };
            }
            can &= ways;
        }
        match can {
            0 => None,
            _ if can & !f.ways == 0 => Some(true),
            _ if can & f.ways == 0 => Some(false),
            _ => None,
        }
    }

    /// Whether `a op b` always fits, and the numbers that it can be.
    fn checked(&self, i: &Inst, at: usize) -> Option<(bool, Range)> {
        let Inst::Checked {
            op,
            signed,
            to,
            a,
            b,
            ..
        } = i
        else {
            return None;
        };
        let k = self.kind(*to);
        let [a, b] = [self.range(*a, at)?, self.range(*b, at)?].map(|r| r.of(*signed, k));
        let all = match signed {
            true => Range::all(k),
            false => Range(0, (1 << (8 * k.size())) - 1),
        };
        let r = a.compute(*op, b);
        // It goes on only with a result that fits.
        let left = r.both(all).map_or(Range::all(k), |r| r.fit(k));
        Some((r.is_in(all), left))
    }

    /// The numbers that the result of an instruction can be, once those of its
    /// operands are known.
    fn result(&self, i: &Inst, at: usize) -> Option<Range> {
        let k = self.kind(i.result()?);
        if k.is_float() {
            return Some(Range::all(k));
        }
        let whole = |v: &Val| !self.kind(*v).is_float();
        match i {
            Inst::Const(_, n) => {
                let n = number(k, true, *n);
                Some(Range(n, n))
            }
            Inst::Checked { .. } => self.checked(i, at).map(|c| c.1),
            Inst::Cmp {
                a, b, op, signed, ..
            } if whole(a) => {
                let (signed, a, b, ways) = (*signed, *a, *b, ways(*op));
                self.range(a, at)?;
                self.range(b, at)?;
                Some(match self.answer(Fact { signed, a, b, ways }, at) {
                    Some(yes) => Range(yes.into(), yes.into()),
                    None => Range(0, 1),
                })
            }
            Inst::Cmp { .. } => Some(Range(0, 1)),
            Inst::Conv(op, _, v) if whole(v) => {
                let r = self.range(*v, at)?;
                Some(match op {
                    Conv::ExtendS => r,
                    Conv::ExtendU => r.unsigned(self.kind(*v)),
                    Conv::Truncate => r.fit(k),
                    _ => Range::all(k),
                })
            }
            Inst::Bin(op, _, a, b) => {
                let (a, b) = (self.range(*a, at)?, self.range(*b, at)?);
                let all = Range::all(k);
                Some(match op {
                    Bin::Add => a.compute(Checked::Add, b).fit(k),
                    Bin::Sub => a.compute(Checked::Sub, b).fit(k),
                    Bin::Mul => a.compute(Checked::Mul, b).fit(k),
                    Bin::And if a.0 >= 0 && b.0 >= 0 => Range(0, a.1.min(b.1)),
                    Bin::And if a.0 >= 0 => Range(0, a.1),
                    Bin::And if b.0 >= 0 => Range(0, b.1),
                    Bin::ShrS | Bin::ShrU if a.0 >= 0 && b.0 >= 0 => {
                        Range(a.0 >> b.1.min(64), a.1 >> b.0.min(64))
                    }
                    Bin::ShrS if b.0 >= 0 => a.corners(b, |a, b| a >> b.min(64)),
                    Bin::ShrU if b.0 >= 0 => Range(0, a.unsigned(k).1 >> b.0.min(64)).fit(k),
                    Bin::DivS | Bin::DivU if a.0 >= 0 && b.0 > 0 => Range(a.0 / b.1, a.1 / b.0),
                    Bin::DivS if b.0 > 0 => a.corners(b, |a, b| a / b),
                    Bin::RemS | Bin::RemU if a.0 >= 0 && b.0 > 0 => Range(0, a.1.min(b.1 - 1)),
                    Bin::RemS if b.0 > 0 => Range(1 - b.1, b.1 - 1),
                    Bin::RemU if b.0 > 0 => Range(0, b.1 - 1),
                    _ => all,
                })
            }
            _ => Some(Range::all(k)),
        }
    }

    /// Finds the numbers of all values. `false` when that takes too long.
    fn find(&mut self) -> bool {
        let mut moves: IndexVec<Val, [u8; 2]> = IndexVec::new();
        self.f.vals.iter().for_each(|_| {
            moves.push([0; 2]);
        });
        for v in self
            .f
            .params
            .iter()
            .chain(&self.f.blocks[BlockId::from_usize(0)].params)
        {
            self.ranges[v.index()] = Some(Range::all(self.kind(*v)));
        }
        for _ in 0..ROUNDS {
            let mut changed = false;
            for at in 0..self.pieces.len() {
                let p = &self.pieces[at];
                let f = self.f;
                let (b, last) = (&f.blocks[p.block], p.last);
                for i in &b.insts[p.first..p.end] {
                    let (Some(v), Some(new)) = (i.result(), self.result(i, at)) else {
                        continue;
                    };
                    let old = self.ranges[v.index()];
                    let new = old.map_or(new, |o| o.with(new));
                    changed |= old != Some(new);
                    self.ranges[v.index()] = Some(new);
                }
                let Some(Term::Goto(to, args)) = b.term.as_ref().filter(|_| last) else {
                    continue;
                };
                for (p, a) in f.blocks[*to].params.iter().zip(args) {
                    let Some(r) = self.range(*a, at) else {
                        continue;
                    };
                    let old = self.ranges[p.index()];
                    let mut new = old.map_or(r, |o| o.with(r));
                    if let Some(old) = old {
                        let all = Range::all(self.kind(*p));
                        let m = &mut moves[*p];
                        if new.0 < old.0 {
                            m[0] += 1;
                            new.0 = if m[0] > MOVES { all.0 } else { new.0 };
                        }
                        if new.1 > old.1 {
                            m[1] += 1;
                            new.1 = if m[1] > MOVES { all.1 } else { new.1 };
                        }
                    }
                    changed |= old != Some(new);
                    self.ranges[p.index()] = Some(new);
                }
            }
            if !changed {
                return true;
            }
        }
        false
    }
}

/// The first and the last number that each value can be.
#[cfg(test)]
pub(crate) fn of(f: &Func) -> Option<Vec<Option<(i128, i128)>>> {
    let mut l = Look {
        f,
        pieces: pieces(f),
        ranges: vec![None; f.vals.len()],
    };
    let done = l.find();
    done.then(|| l.ranges.iter().map(|r| r.map(|r| (r.0, r.1))).collect())
}

/// Removes them. Whether it removed one.
pub(crate) fn unneeded(f: &mut Func) -> bool {
    let checks = |i: &Inst| matches!(i, Inst::Checked { .. } | Inst::Cmp { .. });
    if !f.blocks.iter().flat_map(|b| &b.insts).any(checks) {
        return false;
    }
    let mut l = Look {
        f,
        pieces: pieces(f),
        ranges: vec![None; f.vals.len()],
    };
    if !l.find() {
        return false;
    }
    let mut new: Vec<(BlockId, usize, Inst)> = Vec::new();
    let mut known: Vec<Option<bool>> = vec![None; f.vals.len()];
    for (at, p) in l.pieces.iter().enumerate() {
        for n in p.first..p.end {
            let i = &f.blocks[p.block].insts[n];
            match i {
                Inst::Cmp {
                    op,
                    signed,
                    to,
                    a,
                    b,
                } if !f.vals[*a].is_float() => {
                    let (signed, a, b, ways) = (*signed, *a, *b, ways(*op));
                    if let Some(yes) = l.answer(Fact { signed, a, b, ways }, at) {
                        known[to.index()] = Some(yes);
                        new.push((p.block, n, Inst::Const(*to, yes.into())));
                    }
                }
                Inst::Checked { op, to, a, b, .. } if l.checked(i, at).is_some_and(|c| c.0) => {
                    let op = match op {
                        Checked::Add => Bin::Add,
                        Checked::Sub => Bin::Sub,
                        Checked::Mul => Bin::Mul,
                    };
                    new.push((p.block, n, Inst::Bin(op, *to, *a, *b)));
                }
                _ => {}
            }
        }
    }
    let changed = !new.is_empty();
    for (b, n, i) in new {
        f.blocks[b].insts[n] = i;
    }
    for b in f.blocks.iter_mut() {
        if let Some(Term::Branch(v, yes, no)) = &b.term
            && let Some(holds) = known[v.index()]
        {
            b.term = Some(Term::Goto(if holds { *yes } else { *no }, Vec::new()));
        }
    }
    changed
}
