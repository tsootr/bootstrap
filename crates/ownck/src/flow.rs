//! What the instructions do to the followed paths, and the two questions
//! asked about every block: which paths are used later, and which may hold
//! a value.

use crate::body::Body;
use base::idx::Idx;
use sir::{BlockId, ENTRY, Term};
use std::ops::Range;

/// One effect of an instruction on a range of paths.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Effect {
    /// The value is looked at, changed in place, or copied.
    Read,
    /// A borrow that began earlier still needs the value, such as that of a
    /// running task. It doesn't use a variable that has no value.
    Keep,
    /// The value is given away: a move, unless it is used later.
    Take,
    /// The path gets a value.
    Assign,
    /// The variable starts to exist, without a value.
    Start,
    /// The variable's scope ends.
    End,
    /// A panic here runs a cleanup block, `lo`.
    Panic,
}

#[derive(Clone, Copy, Debug)]
pub struct Step {
    /// The number of the instruction in its block. That of the end of the
    /// block is the number of instructions.
    pub inst: u32,
    pub effect: Effect,
    pub lo: u32,
    pub hi: u32,
}

impl Step {
    pub fn range(&self) -> Range<u32> {
        self.lo..self.hi
    }

    pub fn overlaps(&self, r: &Range<u32>) -> bool {
        self.effect != Effect::Panic && self.lo < r.end && r.start < self.hi
    }
}

/// One set of paths for each block.
#[derive(Clone, Debug)]
pub struct Rows {
    words: usize,
    data: Vec<u64>,
}

impl Rows {
    pub fn new(blocks: usize, paths: usize) -> Rows {
        let words = paths.div_ceil(64);
        Rows {
            words,
            data: vec![0; blocks * words],
        }
    }

    pub fn row(&self, b: BlockId) -> &[u64] {
        &self.data[b.index() * self.words..][..self.words]
    }

    /// Adds `set` to the row of `b`; whether it grew.
    pub fn add(&mut self, b: BlockId, set: &[u64]) -> bool {
        let row = &mut self.data[b.index() * self.words..][..self.words];
        let mut grew = false;
        for (a, b) in row.iter_mut().zip(set) {
            grew |= *b & !*a != 0;
            *a |= *b;
        }
        grew
    }
}

/// The bits of `r` within word `w`.
fn mask(w: usize, r: &Range<u32>) -> u64 {
    let start = (w * 64) as u32;
    let lo = r.start.clamp(start, start + 64) - start;
    let hi = r.end.clamp(start, start + 64) - start;
    let below = |n: u32| if n == 64 { u64::MAX } else { (1 << n) - 1 };
    below(hi) & !below(lo)
}

pub fn set(row: &mut [u64], r: &Range<u32>, on: bool) {
    for (w, word) in row.iter_mut().enumerate() {
        let m = mask(w, r);
        if on {
            *word |= m;
        } else {
            *word &= !m;
        }
    }
}

pub fn any(row: &[u64], r: &Range<u32>) -> bool {
    row.iter().enumerate().any(|(w, x)| x & mask(w, r) != 0)
}

/// What a path may hold at a point of the function. A path with neither bit
/// is in code that isn't reached.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct State {
    pub full: Vec<u64>,
    pub empty: Vec<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Holds {
    Full,
    Empty,
    /// It depends on the way taken to here.
    Mixed,
}

impl State {
    pub fn assign(&mut self, r: &Range<u32>, full: bool) {
        set(&mut self.full, r, full);
        set(&mut self.empty, r, !full);
    }

    pub fn holds(&self, r: &Range<u32>) -> Holds {
        match (any(&self.full, r), any(&self.empty, r)) {
            (true, false) => Holds::Full,
            (true, true) => Holds::Mixed,
            (false, _) => Holds::Empty,
        }
    }

    /// What is known about the paths in `r` alone.
    pub fn only(&self, r: &Range<u32>) -> State {
        let part = |row: &[u64]| {
            let words = row.iter().enumerate();
            words.map(|(w, x)| x & mask(w, r)).collect()
        };
        State {
            full: part(&self.full),
            empty: part(&self.empty),
        }
    }

    /// Follows one step. `copied` says that a `Take` copies.
    pub fn step(&mut self, s: &Step, copied: bool) {
        match s.effect {
            Effect::Assign => self.assign(&s.range(), true),
            Effect::Take if !copied => self.assign(&s.range(), false),
            Effect::Start | Effect::End => self.assign(&s.range(), false),
            _ => {}
        }
    }
}

/// The steps of a function, block by block.
#[derive(Debug, Default)]
pub struct Steps {
    pub list: Vec<Step>,
    pub blocks: Vec<Range<usize>>,
    /// For each step, whether a `Take` copies: a handle that is used later.
    pub copied: Vec<bool>,
}

impl Steps {
    pub fn of(&self, b: BlockId) -> &[Step] {
        &self.list[self.blocks[b.index()].clone()]
    }
}

/// The blocks a block goes to, without panics.
pub fn successors(t: &Term, f: &mut impl FnMut(BlockId)) {
    t.each_target(&mut |b, _| f(b));
}

/// For each block, the paths used at its start or later, before they get a
/// new value. With `kept`, a borrow that is still open is a use.
pub fn used_later(b: &Body, kept: bool) -> Rows {
    let (f, n) = (&b.f, b.paths.nodes.len());
    let mut rows = Rows::new(f.blocks.len(), n);
    let mut now = vec![0; n.div_ceil(64)];
    let mut again = true;
    while again {
        again = false;
        for i in (0..f.blocks.len()).rev() {
            let id = BlockId::from_usize(i);
            after(b, &rows, id, &mut now);
            for s in b.steps.of(id).iter().rev() {
                before(&rows, s, kept, &mut now);
            }
            again |= rows.add(id, &now);
        }
    }
    rows
}

/// The paths used after the end of `id`.
pub fn after(b: &Body, rows: &Rows, id: BlockId, now: &mut [u64]) {
    now.fill(0);
    if let Some(t) = &b.f.blocks[id].term {
        successors(t, &mut |to| {
            for (a, b) in now.iter_mut().zip(rows.row(to)) {
                *a |= b;
            }
        });
    }
}

/// From the paths used after a step to those used from it on.
pub fn before(rows: &Rows, s: &Step, kept: bool, now: &mut [u64]) {
    match s.effect {
        Effect::Read | Effect::Take => set(now, &s.range(), true),
        Effect::Keep if kept => set(now, &s.range(), true),
        Effect::Keep => {}
        Effect::Assign | Effect::Start | Effect::End => set(now, &s.range(), false),
        Effect::Panic => {
            for (a, b) in now
                .iter_mut()
                .zip(rows.row(BlockId::from_usize(s.lo as usize)))
            {
                *a |= b;
            }
        }
    }
}

/// The state at the start of each block that the block `from` leads to,
/// when `start` is the one there.
#[derive(Debug)]
pub struct Held {
    pub full: Rows,
    pub empty: Rows,
    pub reached: Vec<bool>,
}

impl Held {
    pub fn at(&self, b: BlockId) -> State {
        State {
            full: self.full.row(b).to_vec(),
            empty: self.empty.row(b).to_vec(),
        }
    }
}

pub fn held(b: &Body, from: BlockId, start: &State) -> Held {
    let (blocks, n) = (b.f.blocks.len(), b.paths.nodes.len());
    let mut out = Held {
        full: Rows::new(blocks, n),
        empty: Rows::new(blocks, n),
        reached: vec![false; blocks],
    };
    out.full.add(from, &start.full);
    out.empty.add(from, &start.empty);
    out.reached[from.index()] = true;
    let mut dirty = vec![false; blocks];
    dirty[from.index()] = true;
    let mut again = true;
    while again {
        again = false;
        for i in 0..blocks {
            if !std::mem::take(&mut dirty[i]) {
                continue;
            }
            let id = BlockId::from_usize(i);
            let mut s = out.at(id);
            let range = b.steps.blocks[i].clone();
            for (step, copied) in b.steps.list[range.clone()]
                .iter()
                .zip(&b.steps.copied[range])
            {
                s.step(step, *copied);
            }
            if let Some(t) = &b.f.blocks[id].term {
                successors(t, &mut |to| {
                    let grew = out.full.add(to, &s.full) | out.empty.add(to, &s.empty);
                    if grew || !out.reached[to.index()] {
                        out.reached[to.index()] = true;
                        dirty[to.index()] = true;
                        again |= to.index() <= i;
                    }
                });
            }
        }
    }
    out
}

/// What the variables hold when the function starts.
pub fn start(b: &Body) -> State {
    let words = b.paths.nodes.len().div_ceil(64);
    let mut s = State {
        full: vec![0; words],
        empty: vec![0; words],
    };
    for (l, local) in b.f.locals.iter_enumerated() {
        if let Some(root) = b.paths.root(l) {
            s.assign(&b.paths.range(root), local.param.is_some());
        }
    }
    s
}

/// Whether a block is only an end that a panic goes through: no choice, no
/// values from elsewhere.
fn is_simple(b: &sir::Block) -> bool {
    let plain_end = match &b.term {
        Some(Term::Goto(t)) => t.args.is_empty(),
        Some(Term::Resume | Term::Unreachable) => true,
        _ => false,
    };
    plain_end && b.params.is_empty()
}

/// For each block, whether it and those after it are simple, up to an end.
/// An endless loop in a `defer` has no end.
pub fn straight(f: &sir::Function) -> Vec<bool> {
    let mut known: Vec<Option<bool>> = vec![None; f.blocks.len()];
    for start in f.blocks.indices() {
        let mut way = Vec::new();
        let mut at = start;
        let ends = loop {
            if let Some(k) = known[at.index()] {
                break k;
            }
            // Until the end is known: coming here again is a loop.
            known[at.index()] = Some(false);
            way.push(at);
            match &f.blocks[at].term {
                _ if !is_simple(&f.blocks[at]) => break false,
                Some(Term::Goto(t)) => at = t.block,
                _ => break true,
            }
        };
        way.iter().for_each(|b| known[b.index()] = Some(ends));
    }
    known.into_iter().map(|k| k == Some(true)).collect()
}

/// The block where the function starts.
pub fn first() -> BlockId {
    BlockId::from_usize(ENTRY)
}
