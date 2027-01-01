//! Patterns: `match`, `is`, and what patterns bind.
//!
//! The arms of a `match` become a decision tree: each part of the value is
//! tested at most once on a path. The arms that are still possible after a
//! test go on together.

use super::*;
use syntax::literal;
use types::Scalar;
use types::check::{Binding, Ctor, Pat, Way, apart, range_ends};

/// A step from the matched value to a part of it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
    Field(u32),
    Variant(u32, u32),
    /// The value inside `SinglePtr`, `SharedPtr` or `SyncSharedPtr`.
    Deref,
    /// An item of a list or an array, from the front.
    Item(usize),
    /// An item of a list, from the end: 1 is the last one.
    FromEnd(usize),
}

type Path = Vec<Step>;

fn step(path: &[Step], s: Step) -> Path {
    let mut p = path.to_vec();
    p.push(s);
    p
}

/// A pattern on the way down the tree: what is still to be tested.
#[derive(Clone, Debug)]
struct Row<'p> {
    arm: usize,
    tests: Vec<(Path, &'p Pat)>,
    binds: Vec<(&'p Rc<Binding>, Path)>,
}

impl<'p> Row<'p> {
    fn test_at(&self, path: &Path) -> Option<&'p Pat> {
        self.tests.iter().find(|t| t.0 == *path).map(|t| t.1)
    }

    /// The row after its test at `path` succeeded, with `more` to test.
    fn passed(&self, path: &Path, more: Vec<(Path, &'p Pat)>) -> Row<'p> {
        let mut row = self.clone();
        let at = row.tests.iter().position(|t| t.0 == *path);
        if let Some(i) = at {
            row.tests.splice(i..=i, more);
        }
        row
    }

    /// Takes names and wildcards out of the tests, and gives each
    /// alternative a row of its own.
    fn simplify(mut self, out: &mut Vec<Row<'p>>) {
        let mut i = 0;
        while i < self.tests.len() {
            let (path, pat) = self.tests[i].clone();
            match pat {
                Pat::Wild => {
                    self.tests.remove(i);
                }
                Pat::Bind(b, inner) => {
                    self.binds.push((b, path));
                    self.tests[i].1 = inner;
                }
                Pat::Or(alts) => {
                    for a in alts {
                        let mut row = self.clone();
                        row.tests[i].1 = a;
                        row.simplify(out);
                    }
                    return;
                }
                Pat::Ctor(..) => i += 1,
            }
        }
        out.push(self);
    }
}

/// The value of a literal pattern.
#[derive(Clone, PartialEq, Debug)]
enum Lit {
    One(Const),
    /// The start, the end, and whether the end belongs to the range.
    Range(Option<Const>, Option<Const>, bool),
}

/// The lengths of lists already known on a path.
type Lens = Vec<(Path, ValueId)>;

/// The names an arm binds and the parts they stand for, once its first way
/// in is written.
type Names = Option<Vec<(Rc<str>, LocalId, Path)>>;

/// A name for a part of a list. The ways into an arm compute the position of
/// the part apart, or reach different parts, so the arm's block gets the
/// positions as parameters and binds the name itself.
#[derive(Clone, Debug)]
struct Late {
    local: LocalId,
    mutable: bool,
    place: Place,
    /// See [`Op::Bind`].
    apart: Vec<LocalId>,
}

/// Whether two ways to a part lead to different ones: each goes on where the
/// other one takes another step.
fn part_ways(a: &Path, b: &Path) -> bool {
    a.iter().zip(b).any(|(a, b)| a != b)
}

/// A block that several ways lead to, and the names it binds.
type Landing = (BlockId, Vec<Late>);

/// What is done where a row matches. It ends the block, and gives the block
/// where the rows after it are tried, if the row can still fail.
type Leaf<'f, 'l, 's> = dyn FnMut(&mut Lowerer<'l, 's>, &Row, &Lens) -> Option<BlockId> + 'f;

/// An arm of a `match` or a `catch`.
pub(super) struct Arm<'t, 'p> {
    pub node: Node<'t>,
    /// The alternatives.
    pub pats: Vec<&'p Pat>,
    /// The name for the whole error, made a `dyn Error` when the arm runs.
    pub whole: Option<Rc<Binding>>,
}

impl<'a, 't> Lowerer<'a, 't> {
    // ---- The decision tree --------------------------------------------------

    /// Tests the rows in order on the value in `base`. Where none matches,
    /// it goes to `otherwise`; without one, the checker has shown that this
    /// can't happen.
    fn tree(
        &mut self,
        n: Node<'t>,
        base: &Place,
        rows: Vec<Row>,
        lens: &Lens,
        otherwise: Option<BlockId>,
        leaf: &mut Leaf<'_, 'a, 't>,
    ) {
        let mut simple = Vec::new();
        rows.into_iter().for_each(|r| r.simplify(&mut simple));
        let rows = simple;
        let Some(first) = rows.first() else {
            match otherwise {
                Some(b) => self.b.goto(b, Vec::new()),
                None => self.b.end(Term::Unreachable),
            }
            return;
        };
        let Some((path, Pat::Ctor(ctor, args))) = first.tests.first().cloned() else {
            if let Some(next) = leaf(self, first, lens) {
                self.b.switch_to(next);
                self.tree(n, base, rows[1..].to_vec(), lens, otherwise, leaf);
            }
            return;
        };
        let place = self.part(base, &path, lens);
        let ty = self.b.place_ty(&place);
        match ctor {
            Ctor::Single | Ctor::Deref => {
                let at = |i| match ctor {
                    Ctor::Deref => Step::Deref,
                    _ => Step::Field(i as u32),
                };
                let rows = rows.iter().map(|r| match r.test_at(&path) {
                    Some(Pat::Ctor(_, args)) => r.passed(&path, parts(&path, args, at)),
                    _ => r.clone(),
                });
                let rows = rows.collect();
                self.tree(n, base, rows, lens, otherwise, leaf);
            }
            Ctor::Variant(_) => {
                let mut found: Vec<usize> = Vec::new();
                for r in &rows {
                    if let Some(Pat::Ctor(Ctor::Variant(v), _)) = r.test_at(&path)
                        && !found.contains(v)
                    {
                        found.push(*v);
                    }
                }
                let all = variants(self.db, ty).map_or(0, |v| v.len());
                let tag = (all != 1).then(|| self.b.tag(place));
                let start = self.b.current();
                let mut cases = Vec::new();
                for v in &found {
                    let block = match tag {
                        Some(_) => self.b.new_block(),
                        // The only variant needs no test.
                        None => start,
                    };
                    cases.push((*v as i128, block.into()));
                    let rest = rows.iter().filter_map(|r| match r.test_at(&path) {
                        Some(Pat::Ctor(Ctor::Variant(w), args)) if w == v => {
                            let at = |i| Step::Variant(*v as u32, i as u32);
                            Some(r.passed(&path, parts(&path, args, at)))
                        }
                        Some(_) => None,
                        None => Some(r.clone()),
                    });
                    let rest = rest.collect();
                    self.b.switch_to(block);
                    self.tree(n, base, rest, lens, otherwise, leaf);
                }
                if let Some(value) = tag {
                    let default = self.b.new_block();
                    self.b.switch_to(default);
                    if found.len() < all {
                        let rest = without(&rows, &path);
                        self.tree(n, base, rest, lens, otherwise, leaf);
                    } else {
                        self.b.end(Term::Unreachable);
                    }
                    self.b.switch_to(start);
                    self.b.end(Term::Switch {
                        value,
                        cases,
                        default: default.into(),
                    });
                }
            }
            Ctor::Bool(_) => {
                let v = self.b.load(Load::Use, place);
                let (yes, no) = (self.b.new_block(), self.b.new_block());
                self.b.end(Term::Branch(v, yes.into(), no.into()));
                for (block, value) in [(yes, true), (no, false)] {
                    let rest = rows.iter().filter_map(|r| match r.test_at(&path) {
                        Some(Pat::Ctor(Ctor::Bool(b), _)) => {
                            (*b == value).then(|| r.passed(&path, Vec::new()))
                        }
                        _ => Some(r.clone()),
                    });
                    let rest = rest.collect();
                    self.b.switch_to(block);
                    self.tree(n, base, rest, lens, otherwise, leaf);
                }
            }
            Ctor::Lit(text) => {
                let Some(lit) = self.lit(text, ty) else {
                    self.missing(n, "a literal pattern of a later step");
                    return self.b.end(Term::Unreachable);
                };
                self.lit_test(
                    n,
                    base,
                    &rows,
                    (&path, place, ty),
                    lit,
                    lens,
                    otherwise,
                    leaf,
                );
            }
            Ctor::List(_) | Ctor::ListRest(..) => {
                self.list_test(
                    n,
                    base,
                    &rows,
                    (&path, place, ty),
                    (ctor, args.len()),
                    lens,
                    otherwise,
                    leaf,
                );
            }
        }
    }

    /// Tests for one literal or range, or for all the integers and
    /// characters that the rows compare with at this place.
    #[allow(clippy::too_many_arguments)]
    fn lit_test(
        &mut self,
        n: Node<'t>,
        base: &Place,
        rows: &[Row],
        (path, place, ty): (&Path, Place, Ty),
        lit: Lit,
        lens: &Lens,
        otherwise: Option<BlockId>,
        leaf: &mut Leaf<'_, 'a, 't>,
    ) {
        let lit_of = |l: &Self, r: &Row| match r.test_at(path) {
            Some(Pat::Ctor(Ctor::Lit(t), _)) => l.lit(t, ty),
            _ => None,
        };
        if let Lit::One(c) = &lit
            && number(c).is_some()
        {
            let mut found: Vec<i128> = Vec::new();
            for r in rows {
                if let Some(Lit::One(c)) = lit_of(self, r)
                    && let Some(i) = number(&c)
                    && !found.contains(&i)
                {
                    found.push(i);
                }
            }
            let unsigned = matches!(self.pool.kind(ty), TyKind::Scalar(Scalar::UInt128));
            let value = self.b.load(Load::Use, place);
            let start = self.b.current();
            let mut cases = Vec::new();
            for i in &found {
                let rest = rows.iter().filter_map(|r| match lit_of(self, r) {
                    Some(l) => holds(&l, *i, unsigned).then(|| r.passed(path, Vec::new())),
                    None => Some(r.clone()),
                });
                let rest = rest.collect();
                let block = self.b.new_block();
                cases.push((*i, block.into()));
                self.b.switch_to(block);
                self.tree(n, base, rest, lens, otherwise, leaf);
            }
            let rest = rows.iter();
            let rest = rest.filter(|r| !matches!(lit_of(self, r), Some(Lit::One(_))));
            let rest = rest.cloned().collect();
            let default = self.b.new_block();
            self.b.switch_to(default);
            self.tree(n, base, rest, lens, otherwise, leaf);
            self.b.switch_to(start);
            self.b.end(Term::Switch {
                value,
                cases,
                default: default.into(),
            });
            return;
        }
        let no = self.b.new_block();
        match &lit {
            Lit::One(c) => {
                let c = self.b.constant(c.clone(), ty);
                let v = self.equal(ty, place, c);
                self.go_if(v, no);
            }
            Lit::Range(lo, hi, inclusive) => {
                let v = self.b.load(Load::Use, place);
                let last = if *inclusive { BinOp::Le } else { BinOp::Lt };
                for (end, op) in [(lo, BinOp::Ge), (hi, last)] {
                    if let Some(c) = end {
                        let c = self.b.constant(c.clone(), ty);
                        let v = self.b.binary(op, v, c);
                        self.go_if(v, no);
                    }
                }
            }
        }
        let yes = rows.iter().filter_map(|r| match lit_of(self, r) {
            Some(l) if l == lit => Some(r.passed(path, Vec::new())),
            // Another value than the one just found.
            Some(Lit::One(_)) if matches!(lit, Lit::One(_)) => None,
            _ => Some(r.clone()),
        });
        let yes = yes.collect();
        self.tree(n, base, yes, lens, otherwise, leaf);
        self.b.switch_to(no);
        let rest = rows
            .iter()
            .filter(|r| lit_of(self, r).as_ref() != Some(&lit));
        let rest = rest.cloned().collect();
        self.tree(n, base, rest, lens, otherwise, leaf);
    }

    /// Tests the length of a list. That of an array is known.
    #[allow(clippy::too_many_arguments)]
    fn list_test(
        &mut self,
        n: Node<'t>,
        base: &Place,
        rows: &[Row],
        (path, place, ty): (&Path, Place, Ty),
        (ctor, count): (&Ctor, usize),
        lens: &Lens,
        otherwise: Option<BlockId>,
        leaf: &mut Leaf<'_, 'a, 't>,
    ) {
        // The rows for lists of `len` items, or of at least `len`.
        let fits = |len: usize, exact: bool| -> Vec<Row> {
            let rest = rows.iter().filter_map(|r| {
                let Some(Pat::Ctor(c, args)) = r.test_at(path) else {
                    return Some(r.clone());
                };
                match c {
                    Ctor::List(m) if exact => {
                        (*m == len).then(|| r.passed(path, parts(path, args, Step::Item)))
                    }
                    Ctor::List(m) => (*m >= len).then(|| r.clone()),
                    Ctor::ListRest(p, s) if p + s <= len => {
                        let at = |i: usize| match i {
                            i if i < *p => Step::Item(i),
                            i if exact => Step::Item(len - (p + s - i)),
                            i => Step::FromEnd(p + s - i),
                        };
                        Some(r.passed(path, parts(path, args, at)))
                    }
                    _ => (!exact).then(|| r.clone()),
                }
            });
            rest.collect()
        };
        if let TyKind::Array(_, len) = self.pool.kind(ty)
            && let Some(len) = self.pool.length(len)
        {
            let rest = fits(len as usize, true);
            return self.tree(n, base, rest, lens, otherwise, leaf);
        }
        let exact = matches!(ctor, Ctor::List(_));
        if !exact && count == 0 {
            // `[..]` matches every list.
            return self.tree(n, base, fits(0, false), lens, otherwise, leaf);
        }
        let mut lens = lens.clone();
        let len = match lens.iter().find(|l| l.0 == *path) {
            Some(l) => l.1,
            None => {
                let v = match self.pool.kind(ty) {
                    TyKind::Array(_, n) => self.array_len(n),
                    _ => self.list_len(place, ty),
                };
                lens.push((path.clone(), v));
                v
            }
        };
        let c = self.b.constant(Const::Int(count as i128), Ty::INT);
        let op = if exact { BinOp::Eq } else { BinOp::Ge };
        let v = self.b.binary(op, len, c);
        let no = self.b.new_block();
        self.go_if(v, no);
        self.tree(n, base, fits(count, exact), &lens, otherwise, leaf);
        self.b.switch_to(no);
        let rest = rows.iter().filter(|r| match r.test_at(path) {
            Some(Pat::Ctor(Ctor::List(m), _)) if exact => *m != count,
            Some(Pat::Ctor(Ctor::List(m), _)) => *m < count,
            Some(Pat::Ctor(Ctor::ListRest(p, s), _)) => exact || p + s < count,
            _ => true,
        });
        let rest = rest.cloned().collect();
        self.tree(n, base, rest, &lens, otherwise, leaf);
    }

    /// Goes on where `v` is true, and to `no`, in the same scope, otherwise.
    pub(super) fn go_if(&mut self, v: ValueId, no: BlockId) {
        let yes = self.b.new_block();
        self.b.end(Term::Branch(v, yes.into(), no.into()));
        self.b.switch_to(yes);
    }

    pub(super) fn list_len(&mut self, list: Place, ty: Ty) -> ValueId {
        let args = self.as_prelude(ty, "List").unwrap_or_else(|| [].into());
        self.method_call("List", "len", &args, vec![Arg::Read(list)], Ty::INT)
    }

    /// The place of a part of the value in `base`.
    fn part(&mut self, base: &Place, path: &Path, lens: &Lens) -> Place {
        let mut place = base.clone();
        for (i, s) in path.iter().enumerate() {
            let proj = match *s {
                Step::Field(f) => {
                    let of = self.b.place_ty(&self.found(place.clone()));
                    crate::builder::field_step(self.db, of, f)
                }
                Step::Variant(v, f) => Proj::Variant(v, f),
                Step::Deref => Proj::Deref,
                Step::Item(k) => Proj::Index(self.b.constant(Const::Int(k as i128), Ty::INT)),
                Step::FromEnd(k) => {
                    let len = lens.iter().find(|l| l.0 == path[..i]);
                    let len = len.expect("the length was tested").1;
                    let k = self.b.constant(Const::Int(k as i128), Ty::INT);
                    Proj::Index(self.b.binary(BinOp::Sub, len, k))
                }
            };
            place = place.project(proj);
        }
        self.found(place)
    }

    /// The value of a literal or range pattern of type `ty`.
    fn lit(&self, text: &str, ty: Ty) -> Option<Lit> {
        if text.starts_with(['"', 'r']) {
            return Some(Lit::One(Const::Str(literal::text(text).into())));
        }
        if text.starts_with("b\"") {
            return Some(Lit::One(Const::Bytes(literal::bytes(text).into())));
        }
        let scalar = match self.pool.kind(ty) {
            TyKind::Scalar(s) => s,
            _ => return None,
        };
        let one = |t: &str| -> Option<Const> {
            let (sign, t) = match t.strip_prefix('-') {
                Some(t) => (-1, t.trim()),
                None => (1, t),
            };
            Some(match scalar {
                Scalar::Char => Const::Char(literal::char(t)?),
                Scalar::Duration => Const::Duration(literal::duration(t)? * sign as i64),
                s if s.is_float() => {
                    let f = literal::float(t).or(literal::int(t).map(|i| i as f64));
                    Const::Float((f? * sign as f64).to_bits())
                }
                _ if t.starts_with('b') => Const::Int(literal::char(t)? as i128),
                _ => match (literal::int(t)?, i128::try_from(literal::int(t)?)) {
                    (_, Ok(i)) => Const::Int(i * sign),
                    (_, Err(_)) if sign < 0 => Const::Int(i128::MIN),
                    (v, Err(_)) => Const::BigInt(v),
                },
            })
        };
        let r = range_ends(text);
        if !r.range {
            return one(text).map(Lit::One);
        }
        let end = |t: &str| match t {
            "" => Some(None),
            t => one(t).map(Some),
        };
        Some(Lit::Range(end(r.start)?, end(r.end)?, !r.open))
    }

    // ---- What patterns bind -------------------------------------------------

    /// Declares the names of a row that matched. Every way into an arm
    /// declares the same variables, in the same order. With `view`, a `mut`
    /// name changes the matched value; otherwise it is a variable of its own.
    /// Gives the names that the block after it has to bind (`land_row`).
    fn bind_row(
        &mut self,
        base: &Place,
        row: &Row,
        lens: &Lens,
        names: &mut Names,
        (view, guarded): (bool, bool),
    ) -> Vec<Late> {
        let mut late = Vec::new();
        let order: Vec<Rc<str>> = match names {
            Some(known) => known.iter().map(|k| k.0.clone()).collect(),
            None => row.binds.iter().map(|b| b.0.name.clone()).collect(),
        };
        let mut out: Vec<(Rc<str>, LocalId, Path)> = Vec::new();
        for (i, name) in order.into_iter().enumerate() {
            let Some((b, path)) = row.binds.iter().find(|b| b.0.name == name) else {
                continue;
            };
            let place = self.part(base, path, lens);
            let ty = self.b.place_ty(&place);
            let known = names.as_ref().map(|k| k[i].clone());
            let id = match &known {
                Some(k) => k.1,
                None => self.variable(&name, ty, b.mutable, b.span.lo),
            };
            let waits = guarded && self.waits_for_guard(b, ty, view);
            if self.owns_part(b, base, ty, view) && !waits {
                let v = self.b.load(Load::Use, place);
                self.start(id, Some(name.clone()), true);
                self.b.store(Store::Any, id, v);
            } else {
                self.start(id, Some(name.clone()), false);
                self.part_of(Base::Local(id), &place);
                let in_list = |s: &Step| matches!(s, Step::Item(_) | Step::FromEnd(_));
                let same = |a: &Step, b: &Step| a == b || in_list(a) && in_list(b);
                let alike =
                    |a: &Path| a.len() == path.len() && a.iter().zip(path).all(|(a, b)| same(a, b));
                // The names before this one that stand for other parts, in
                // every alternative.
                let apart: Vec<LocalId> = out
                    .iter()
                    .filter(|o| part_ways(&o.2, path))
                    .map(|o| o.1)
                    .collect();
                let as_before = names.iter().flatten().take(i).all(|k| {
                    let was = known.as_ref().is_some_and(|now| part_ways(&k.2, &now.2));
                    was == apart.contains(&k.1)
                });
                if known.is_some_and(|k| !alike(&k.2)) || !as_before {
                    self.unsupported.get_or_insert(Unsupported {
                        what: "alternatives that give one name to different parts".into(),
                        span: b.span,
                    });
                }
                let changes = self.is_changing_form() && self.can_change(base);
                let mutable = b.mutable && !waits || self.lends_part(b, base) && changes;
                if !changes {
                    self.only_read.push(id);
                }
                if path.iter().any(in_list) {
                    late.push(Late {
                        local: id,
                        mutable,
                        place,
                        apart,
                    });
                } else {
                    self.b.push(Op::Bind {
                        local: id,
                        mutable,
                        place,
                        apart,
                    });
                }
            }
            out.push((name, id, path.clone()));
        }
        names.get_or_insert(out);
        late
    }

    /// Whether a `mut` name of an arm with a guard only names its part at
    /// first, because the next arm needs the value if the guard is false
    /// (R0335).
    fn waits_for_guard(&self, b: &Binding, ty: Ty, view: bool) -> bool {
        b.mutable && !view && !self.is_plain(ty)
    }

    /// After a guard was true: such names get their values, as variables of
    /// their own.
    fn take_guarded(&mut self, base: &Place, row: &Row, lens: &Lens, view: bool) {
        for (b, path) in &row.binds {
            let place = self.part(base, path, lens);
            let ty = self.b.place_ty(&place);
            if !self.waits_for_guard(b, ty, view) {
                continue;
            }
            if let Some(lent) = self.bound.remove(&b.span.lo) {
                self.homes.remove(&Base::Local(lent));
            }
            let id = self.variable(&b.name, ty, true, b.span.lo);
            let v = self.b.load(Load::Use, place);
            self.start(id, Some(b.name.clone()), true);
            self.b.store(Store::Any, id, v);
        }
    }

    /// Binds the names of `late` here: there is only one way to this block.
    fn bind_late(&mut self, late: Vec<Late>) {
        for l in late {
            self.b.push(Op::Bind {
                local: l.local,
                mutable: l.mutable,
                place: l.place,
                apart: l.apart,
            });
        }
    }

    /// Goes to the block that every way into an arm leads to, made by the
    /// first way, with the positions of the parts in `late`.
    fn land_row(&mut self, to: &mut Option<Landing>, base: &Place, late: Vec<Late>) {
        let from = base.proj.len();
        let mut args = Vec::new();
        for l in &late {
            args.extend(l.place.proj[from..].iter().filter_map(|p| match p {
                Proj::Index(v) => Some(*v),
                _ => None,
            }));
        }
        let block = match to {
            Some((b, _)) => *b,
            None => {
                let block = self.b.new_block();
                let mut names = late;
                for l in &mut names {
                    for p in &mut l.place.proj[from..] {
                        if let Proj::Index(v) = p {
                            *v = self.b.block_param(block, Ty::INT);
                        }
                    }
                }
                *to = Some((block, names));
                block
            }
        };
        self.b.goto(block, args);
    }

    /// Goes on where the value in `place` matches, with the names of the
    /// pattern declared. Otherwise it goes to the block of `no`, after
    /// leaving every scope down to the given depth.
    pub(super) fn matches(
        &mut self,
        n: Node<'t>,
        pat: &Pat,
        place: &Place,
        view: bool,
        no: Option<(BlockId, usize)>,
    ) {
        let otherwise = no.map(|(b, mark)| self.way_out(b, mark));
        let row = Row {
            arm: 0,
            tests: vec![(Vec::new(), pat)],
            binds: Vec::new(),
        };
        let mark = self.open();
        let mut after = None;
        let mut names = None;
        let mut entries = Vec::new();
        let at = place.clone();
        self.tree(
            n,
            place,
            vec![row],
            &Vec::new(),
            otherwise,
            &mut |l, row, lens| {
                let late = l.bind_row(&at, row, lens, &mut names, (view, false));
                entries = l.entries.split_off(mark);
                l.set_cleanup();
                l.land_row(&mut after, &at, late);
                None
            },
        );
        self.entries.extend(entries);
        self.set_cleanup();
        // A pattern that nothing matches leads nowhere.
        let (after, late) = after.unwrap_or_else(|| (self.b.new_block(), Vec::new()));
        self.b.switch_to(after);
        self.bind_late(late);
    }

    /// Binds the names of a pattern that always matches to a new value. A
    /// pattern that is only a name is a variable with that value.
    pub(super) fn bind_value(&mut self, n: Node<'t>, pat: &Pat, v: ValueId) {
        match pat {
            Pat::Bind(b, inner) if **inner == Pat::Wild => {
                let ty = self.b.value_ty(v);
                let id = self.declare(&b.name, ty, b.mutable, b.span.lo);
                self.b.store(Store::Any, id, v);
            }
            _ => {
                let whole = self.temp(v);
                self.bind_all(n, pat, whole.into(), false);
            }
        }
    }

    /// Binds the names of a pattern that always matches.
    pub(super) fn bind_all(&mut self, n: Node<'t>, pat: &Pat, place: Place, view: bool) {
        self.matches(n, pat, &place, view, None);
    }

    /// `e is p`; `tried` is the `try` of `try e is p`.
    pub(super) fn is_test(
        &mut self,
        n: Node<'t>,
        tried: Option<Node<'t>>,
        no: BlockId,
        mark: usize,
    ) {
        let pat = n.child_nodes().find_map(|p| self.facts.pat(p));
        let (Some(e), Some((ty, pat))) = (exprs(n).first().copied(), pat) else {
            return self.missing(n, "a pattern whose type isn't known");
        };
        self.known(n, *ty);
        let (e, view) = match exprs(e).first() {
            Some(place) if e.kind() == K::PREFIX_EXPR && has_token(e, K::AMP) => (*place, true),
            _ => (e, false),
        };
        let before = self.open();
        let place = match tried {
            Some(t) => {
                let v = self.try_value(t, e, None);
                self.temp(v).into()
            }
            None => self.matched(e, view, &[pat]),
        };
        self.at(n);
        let depth = self.open();
        self.matches(n, pat, &place, view, Some((no, mark)));
        if !self.names_part(depth) {
            self.end_accesses(before);
        }
    }

    /// The place that `pats` are matched with. A name for a whole
    /// `map[key]` needs a copy: the map has no `Option`.
    fn matched(&mut self, e: Node<'t>, view: bool, pats: &[&Pat]) -> Place {
        fn names_all(p: &Pat) -> bool {
            match p {
                Pat::Bind(..) => true,
                Pat::Or(alts) => alts.iter().any(names_all),
                _ => false,
            }
        }
        let lent = |p: &&&Pat| {
            let mut found = false;
            each_name(p, &mut |b| found |= self.lent.contains(&b.name));
            found
        };
        let lent = pats.iter().any(|p| lent(&p));
        let view = view || lent && self.lends_to_change(e);
        match pats.iter().any(|p| names_all(p)) {
            true => self.place(e, view),
            false => self.look_at(e, view),
        }
    }

    // ---- `match` ------------------------------------------------------------

    pub(super) fn match_expr(&mut self, n: Node<'t>) -> ValueId {
        let ty = self.ty(n);
        let Some(e) = exprs(n).first().copied() else {
            return self.b.unit();
        };
        let view = has_token(n, K::AMP);
        let nodes = child(n, K::MATCH_ARMS).into_iter();
        let nodes = nodes.flat_map(|a| a.child_nodes());
        let mut arms = Vec::new();
        for node in nodes.filter(|a| a.kind() == K::MATCH_ARM) {
            if let Some((_, pat)) = node.child_nodes().find_map(|p| self.facts.pat(p)) {
                arms.push(Arm {
                    node,
                    pats: vec![pat],
                    whole: None,
                });
            }
        }
        let done = self.join(ty);
        let mark = self.open();
        let pats: Vec<&Pat> = arms.iter().flat_map(|a| a.pats.clone()).collect();
        let place = self.matched(e, view, &pats);
        self.at(n);
        self.arms(n, &place, &arms, view, done, mark);
        self.land(done)
    }

    /// Runs the first arm that matches the value in `place`, leaves the
    /// scopes down to `mark`, which end here, and goes to `done`.
    pub(super) fn arms(
        &mut self,
        n: Node<'t>,
        place: &Place,
        arms: &[Arm<'t, '_>],
        view: bool,
        done: Join,
        mark: usize,
    ) {
        let rows = arms.iter().enumerate().flat_map(|(arm, a)| {
            a.pats.iter().map(move |p| Row {
                arm,
                tests: vec![(Vec::new(), *p)],
                binds: Vec::new(),
            })
        });
        let rows = rows.collect();
        let depth = self.open();
        // The block of each arm without a guard, and what is in scope there.
        let mut bodies: Vec<Option<Landing>> = vec![None; arms.len()];
        let mut scopes: Vec<Vec<Scoped<'t>>> = vec![Vec::new(); arms.len()];
        let mut names: Vec<Names> = vec![None; arms.len()];
        let apart: Vec<bool> = arms
            .iter()
            .map(|a| self.parts_differ(place, a, view))
            .collect();
        self.tree(n, place, rows, &Vec::new(), None, &mut |l, row, lens| {
            let arm = &arms[row.arm];
            l.at(arm.node);
            let guard = child(arm.node, K::MATCH_GUARD);
            // Every way into an arm with a guard has a body of its own, and
            // so has every way into one whose names stand for different
            // parts. Its variables aren't those of the body of another way.
            let own_body = guard.is_some() || apart[row.arm];
            if own_body {
                let (lo, hi) = arm.node.range();
                l.bound.retain(|at, _| !(lo..hi).contains(at));
            }
            let known = match own_body {
                true => &mut None,
                false => &mut names[row.arm],
            };
            let late = l.bind_row(place, row, lens, known, (view, guard.is_some()));
            if let Some(b) = &arm.whole {
                if guard.is_some() {
                    l.missing(arm.node, "a guard on an arm that names every error");
                }
                l.bind_whole(place, b);
            }
            if let Some(g) = guard {
                l.bind_late(late);
                // The variables of the pattern: the guard adds its own.
                let (lo, hi) = arm.node.range();
                let named = l.bound.iter().filter(|(at, _)| (lo..hi).contains(at));
                let named = named.map(|(_, id)| *id).collect();
                l.b.add_guard(l.span_of(g), named);
                let next = l.b.new_block();
                if let Some(c) = exprs(g).first() {
                    l.cond(*c, next, depth);
                }
                l.at(arm.node);
                l.take_guarded(place, row, lens, view);
                l.arm_with(arm.node, done, mark, depth);
                l.entries.truncate(depth);
                l.set_cleanup();
                return Some(next);
            }
            if own_body {
                l.bind_late(late);
                l.arm_with(arm.node, done, mark, depth);
                l.entries.truncate(depth);
                l.set_cleanup();
                return None;
            }
            let scope = l.entries.split_off(depth);
            if bodies[row.arm].is_none() {
                scopes[row.arm] = scope;
            }
            l.set_cleanup();
            l.land_row(&mut bodies[row.arm], place, late);
            None
        });
        for ((arm, body), scope) in arms.iter().zip(bodies).zip(scopes) {
            // An arm that nothing reaches has no block.
            let Some((block, late)) = body else { continue };
            self.b.switch_to(block);
            self.bind_late(late);
            self.entries.extend(scope);
            self.set_cleanup();
            self.arm_with(arm.node, done, mark, depth);
            self.entries.truncate(depth);
        }
        self.entries.truncate(mark);
        self.set_cleanup();
    }

    /// Whether a name of the arm stands for another part of the value in
    /// `base` in each alternative, and isn't a variable of its own.
    fn parts_differ(&mut self, base: &Place, arm: &Arm, view: bool) -> bool {
        apart(&arm.pats).iter().any(|(b, way)| {
            let ty = self.ty_of_part(base, way);
            !self.owns_part(b, base, ty, view)
        })
    }

    /// Whether a name for a part of type `ty` is a variable of its own: a
    /// plain value is copied, and any other name stands for the part.
    fn owns_part(&self, b: &Binding, base: &Place, ty: Ty, view: bool) -> bool {
        match b.mutable {
            true => !view,
            false => self.is_plain(ty) && !self.lends_part(b, base),
        }
    }

    /// Whether a `yield` can give the part of `base` that `b` names.
    fn lends_part(&self, b: &Binding, base: &Place) -> bool {
        let given = match base.base {
            Base::Local(l) => {
                let own = self.b.function().locals[l].param.is_none();
                !own || self.looked_up.contains_key(&l) || self.homes.contains_key(&base.base)
            }
            Base::Access(_) => true,
            Base::Item(_) => false,
        };
        given && !b.mutable && self.lent.contains(&b.name)
    }

    /// Whether this is the form of a `subscript` that lends for changing.
    fn is_changing_form(&self) -> bool {
        matches!(self.b.function().id, FnRef::Subscript { mutable: true, .. })
    }

    /// Whether this form of a `subscript` opens the place `e`, which it
    /// lends, to change it. A parameter that it only reads stays read only.
    pub(super) fn lends_to_change(&mut self, e: Node<'t>) -> bool {
        if !self.is_changing_form() {
            return false;
        }
        let mut names = Vec::new();
        root_name(e, &mut names);
        let root = names.first().and_then(|n| self.lookup(n, false));
        root.is_none_or(|l| self.can_change(&l.into()))
    }

    fn can_change(&self, p: &Place) -> bool {
        let f = self.b.function();
        match &p.base {
            Base::Local(l) => match self.looked_up.get(l) {
                Some(value) => self.can_change(value),
                None => {
                    f.locals[*l].param != Some(types::Convention::Read)
                        && !self.only_read.contains(l)
                }
            },
            Base::Access(v) => matches!(f.values[*v].kind, ValueKind::Access { mutable: true }),
            Base::Item(_) => false,
        }
    }

    /// Whether a name declared since `from` stands for a part of the value
    /// that was matched. Otherwise nothing looks at it any more.
    fn names_part(&self, from: usize) -> bool {
        self.entries[from..].iter().any(|e| {
            matches!(e.entry, Entry::Local { id, .. } if self.homes.contains_key(&Base::Local(id)))
        })
    }

    /// The body of an arm whose names were declared from `depth` on. The
    /// accesses opened since `mark` to reach the value end before it when no
    /// name needs them.
    fn arm_with(&mut self, arm: Node<'t>, done: Join, mark: usize, depth: usize) {
        if self.names_part(depth) {
            return self.arm_body(arm, done, mark);
        }
        let entries = self.entries.clone();
        self.end_accesses(mark);
        self.arm_body(arm, done, mark);
        self.entries = entries;
    }

    fn ty_of_part(&self, base: &Place, way: &Way) -> Ty {
        let mut place = base.clone();
        for (ctor, i) in way {
            let i = *i as u32;
            let step = match ctor {
                Ctor::Variant(v) => Proj::Variant(*v as u32, i),
                Ctor::Deref => Proj::Deref,
                // The items of a list have one type, whatever their index.
                Ctor::List(_) | Ctor::ListRest(..) => Proj::Index(base::idx::Idx::from_usize(0)),
                _ => {
                    let of = self.b.place_ty(&self.found(place.clone()));
                    crate::builder::field_step(self.db, of, i)
                }
            };
            place = place.project(step);
        }
        self.b.place_ty(&self.found(place))
    }

    pub(super) fn arm_body(&mut self, arm: Node<'t>, done: Join, mark: usize) {
        let v = match last_expr(arm) {
            Some(e) => self.scoped(|l| l.body_value(e, done.ty)),
            None => self.b.unit(),
        };
        self.leave(mark, false);
        self.give(done, v);
    }

    /// The value of the body of an arm or a closure, which can also be an
    /// assignment.
    pub(super) fn body_value(&mut self, e: Node<'t>, want: Ty) -> ValueId {
        if e.kind() == K::ASSIGN_STMT {
            self.discard(e);
            return self.b.unit();
        }
        self.expr(e, want)
    }
}

/// The names at the start of what each `yield` in `n` gives: `v` for
/// `yield v.items[i]`.
pub(super) fn lent_names(n: Node, out: &mut Vec<Rc<str>>) {
    if n.kind() == K::YIELD_EXPR {
        exprs(n).first().iter().for_each(|e| root_name(**e, out));
    }
    n.child_nodes().for_each(|c| lent_names(c, out));
}

/// The name at the start of the place `e`.
fn root_name(e: Node, out: &mut Vec<Rc<str>>) {
    match e.kind() {
        K::NAME_REF => out.push(e.text().trim().into()),
        K::FIELD_EXPR | K::INDEX_EXPR | K::PAREN_EXPR => {
            exprs(e).first().iter().for_each(|e| root_name(**e, out));
        }
        _ => {}
    }
}

fn each_name(p: &Pat, f: &mut dyn FnMut(&Binding)) {
    match p {
        Pat::Wild => {}
        Pat::Bind(b, inner) => {
            f(b);
            each_name(inner, f);
        }
        Pat::Ctor(_, all) | Pat::Or(all) => all.iter().for_each(|p| each_name(p, f)),
    }
}

/// The body of an arm or a closure: its last expression.
pub(super) fn last_expr(n: Node) -> Option<Node> {
    n.child_nodes()
        .filter(|c| is_expr_node(*c) || c.kind() == K::ASSIGN_STMT)
        .last()
}

/// The patterns `args`, each at its own step from `path`.
fn parts<'p>(path: &[Step], args: &'p [Pat], at: impl Fn(usize) -> Step) -> Vec<(Path, &'p Pat)> {
    let args = args.iter().enumerate();
    args.map(|(i, p)| (step(path, at(i)), p)).collect()
}

/// The rows that test nothing at `path`.
fn without<'p>(rows: &[Row<'p>], path: &Path) -> Vec<Row<'p>> {
    let rows = rows.iter().filter(|r| r.test_at(path).is_none());
    rows.cloned().collect()
}

/// The number that `switch` compares with. A `UInt128` is the `i128` with its bits.
fn number(c: &Const) -> Option<i128> {
    match c {
        Const::Int(i) => Some(*i),
        Const::BigInt(n) => Some(*n as i128),
        Const::Char(c) => Some(*c as i128),
        _ => None,
    }
}

/// Whether the value `i` matches the literal or is in the range. `unsigned` says that it is a
/// `UInt128`.
fn holds(l: &Lit, i: i128, unsigned: bool) -> bool {
    // Turning the highest bit around brings unsigned numbers into the order of signed ones.
    let order = |n: i128| if unsigned { n ^ i128::MIN } else { n };
    match l {
        Lit::One(c) => number(c) == Some(i),
        Lit::Range(lo, hi, inclusive) => {
            let lo = lo.as_ref().and_then(number);
            let hi = hi.as_ref().and_then(number);
            lo.is_none_or(|lo| order(lo) <= order(i))
                && hi.is_none_or(|hi| order(i) < order(hi) || *inclusive && i == hi)
        }
    }
}
