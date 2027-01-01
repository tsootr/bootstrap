//! The exhaustiveness of patterns: whether some value matches no arm, and
//! one such value to show. This is the usefulness check of pattern matrices
//! (Maranget, "Warnings for pattern matching", 2007): the arms cover every
//! value when the wildcard pattern isn't useful after them.

use super::Checker;
use super::pat::{Ctor, Pat, range_ends};
use crate::infer::VarKind;
use crate::signature::{ItemSignature, SigKind};
use crate::ty::{Scalar, Ty, TyKind};
use base::diag::{DiagId, Diagnostic, codes};
use std::rc::Rc;
use syntax::{Node, literal};

/// The values of a type, as constructors.
enum Space {
    /// A variant: each case's name and field types.
    Variants(Vec<(Rc<str>, Vec<Ty>)>),
    Bool,
    /// A tuple, or a struct with its name and field names.
    Single(Vec<Ty>, Option<(Rc<str>, Vec<Rc<str>>)>),
    List(Ty),
    /// An array of a known length.
    Array(Ty, usize),
    /// `SinglePtr`, `SharedPtr` or `SyncSharedPtr`: patterns match the value inside.
    Wrapper(Ty),
    /// Too many values to list: numbers, text.
    Infinite,
    /// A type this step can't see into: every pattern counts as covering.
    Unknown,
}

type Row = Vec<Pat>;

/// How deep the check looks into a value.
const DEEPEST: u32 = 32;

impl Checker<'_> {
    /// A value of type `ty` that no unguarded row matches, written as a
    /// pattern; `None` when the rows cover every value.
    pub(crate) fn missing(&mut self, rows: &[(Pat, bool)], ty: Ty) -> Option<String> {
        let rows: Vec<Row> = rows
            .iter()
            .filter(|(_, guarded)| !guarded)
            .map(|(p, _)| vec![p.clone()])
            .collect();
        if matches!(self.space(ty), Space::Unknown) {
            // A type parameter can have values, which need an arm.
            let has_values = !self.unknown(ty) && !matches!(self.kind(ty), TyKind::Never);
            return (rows.is_empty() && has_values).then(|| "_".into());
        }
        self.useful(&rows, &[ty], 0).map(|mut w| w.remove(0))
    }

    /// Whether an arm with the pattern `p` can run after the arms `before`:
    /// the pattern of each, and whether it has a guard.
    pub(crate) fn can_run(&mut self, before: &[(Pat, bool)], p: &Pat, ty: Ty) -> bool {
        let rows: Vec<Row> = before
            .iter()
            .filter(|(_, guarded)| !guarded)
            .map(|(p, _)| vec![p.clone()])
            .collect();
        self.adds(&rows, &vec![p.clone()], &[ty], 0)
    }

    /// Whether it is known what the patterns match that were checked since
    /// there were `before` errors. A part that is never reached doesn't make
    /// them unknown.
    pub(crate) fn known_since(&self, before: usize) -> bool {
        !self.guessed
            && self.diags[before..]
                .iter()
                .all(|d| d.id == Some(DiagId::Code(codes::E0220)))
    }

    /// `E0220`: an arm with the pattern `p` can never run.
    pub(crate) fn dead_arm(&mut self, p: Node) {
        let d = Diagnostic::error(codes::E0220, self.span(p), "this arm can never run")
            .help("the arms before it match all of its values: remove it or move it up");
        self.push(d);
    }

    /// `E0220`: the ones before an alternative of `node` match all of its
    /// values.
    pub(crate) fn dead_alternative(&mut self, node: Node, alts: &[Pat], ty: Ty) {
        let rows: Vec<Row> = alts.iter().map(|p| vec![p.clone()]).collect();
        let dead = (1..alts.len()).find(|i| !self.adds(&rows[..*i], &rows[*i], &[ty], 0));
        let mut parts = node.child_nodes().filter(|n| super::pat::is_pat(n.kind()));
        if let Some(part) = dead.and_then(|i| parts.nth(i)) {
            self.never_matches(part);
        }
    }

    /// `E0220`: the alternative `part` of a pattern has no values of its own.
    pub(crate) fn never_matches(&mut self, part: Node) {
        let msg = "this alternative can never match";
        let d = Diagnostic::error(codes::E0220, self.span(part), msg);
        self.push(d.help("the ones before it match all of its values: remove it"));
    }

    /// `E0220`: the range pattern `node` has no values.
    pub(crate) fn empty_range(&mut self, node: Node) {
        if Interval::of(node.text().trim()).is_some_and(|i| i.0 > i.1) {
            let msg = "this range is empty, so no value matches it";
            let d = Diagnostic::error(codes::E0220, self.span(node), msg);
            self.push(d.help("the smaller value comes first: `1..5`"));
        }
    }

    /// The smallest and the largest value of a type whose values are in order,
    /// if patterns can name them all.
    fn all_values(&mut self, ty: Ty) -> Option<Interval> {
        let ty = self.infer.shallow(ty);
        let TyKind::Scalar(s) = self.kind(ty) else {
            return None;
        };
        Some(match s {
            Scalar::Char => Interval(0, place(char::MAX)),
            Scalar::Int8 => Interval(i8::MIN.into(), i8::MAX.into()),
            Scalar::Int16 => Interval(i16::MIN.into(), i16::MAX.into()),
            Scalar::Int32 => Interval(i32::MIN.into(), i32::MAX.into()),
            Scalar::Int64 => Interval(i64::MIN.into(), i64::MAX.into()),
            Scalar::Int128 => Interval(i128::MIN, i128::MAX),
            Scalar::UInt8 => Interval(0, u8::MAX.into()),
            Scalar::UInt16 => Interval(0, u16::MAX.into()),
            Scalar::UInt32 => Interval(0, u32::MAX.into()),
            Scalar::UInt64 => Interval(0, u64::MAX.into()),
            _ => return None,
        })
    }

    /// Whether some value matches `row` and none of `rows`. True when that
    /// isn't known.
    fn adds(&mut self, rows: &[Row], row: &Row, tys: &[Ty], depth: u32) -> bool {
        if tys.is_empty() {
            return rows.is_empty();
        }
        if rows.is_empty() || depth > DEEPEST {
            return true;
        }
        let rows = Self::expand(rows);
        let mine = Self::expand(std::slice::from_ref(row));
        if mine.len() != 1 {
            return mine.iter().any(|r| self.adds(&rows, r, tys, depth));
        }
        let row = &mine[0];
        if let Pat::Ctor(Ctor::Lit(text), _) = &row[0]
            && let Some(mine) = Interval::of(text)
        {
            // The parts of the range that the other rows tell apart.
            return mine.split(intervals(&rows)).into_iter().any(|part| {
                let rest = Self::within(&rows, part);
                self.adds(&rest, &row[1..].to_vec(), &tys[1..], depth + 1)
            });
        }
        let space = self.space(tys[0]);
        let heads: Vec<&Pat> = rows.iter().chain([row]).map(|r| &r[0]).collect();
        let all = ctors_of(&space, &heads).unwrap_or_default();
        // The constructors of this row's values, when they matter.
        let seen = |c: &Ctor| heads.iter().any(|h| covers(h, c));
        let split: Vec<(Ctor, Vec<Ty>)> = match &row[0] {
            Pat::Ctor(c @ Ctor::Lit(_), _) => vec![(c.clone(), Vec::new())],
            Pat::Wild if !all.iter().all(|(c, _)| seen(c)) => Vec::new(),
            Pat::Wild => all,
            h => all.into_iter().filter(|(c, _)| covers(h, c)).collect(),
        };
        if split.is_empty() {
            // Only rows that take every value of this column count.
            let rest: Vec<Row> = rows
                .iter()
                .filter(|r| matches!(r[0], Pat::Wild))
                .map(|r| r[1..].to_vec())
                .collect();
            return self.adds(&rest, &row[1..].to_vec(), &tys[1..], depth + 1);
        }
        split.into_iter().any(|(c, fields)| {
            let n = fields.len();
            let theirs = Self::specialize(&rows, &c, n);
            let mine = Self::specialize(std::slice::from_ref(row), &c, n);
            let mut next = fields;
            next.extend_from_slice(&tys[1..]);
            mine.iter().any(|r| self.adds(&theirs, r, &next, depth + 1))
        })
    }

    fn space(&mut self, ty: Ty) -> Space {
        let ty = self.infer.shallow(ty);
        match self.kind(ty) {
            TyKind::Scalar(Scalar::Bool) => Space::Bool,
            TyKind::Scalar(_) => Space::Infinite,
            // The type of a number literal.
            TyKind::Infer(_) if self.infer.var_kind(ty) != Some(VarKind::Any) => Space::Infinite,
            TyKind::Tuple(items) => Space::Single(items.to_vec(), None),
            TyKind::Array(t, len) => match self.infer.pool.length(self.infer.shallow(len)) {
                Some(n) => Space::Array(t, n as usize),
                None => Space::List(t),
            },
            TyKind::Adt(item, args) => {
                if let Some(t) = self.wrapped(ty) {
                    return Space::Wrapper(t);
                }
                if let Some(a) = self.as_lang(ty, "List") {
                    return Space::List(a[0]);
                }
                let sig = self.db.get::<ItemSignature>(&item);
                let params = self.db.get::<crate::lower::ItemGenerics>(&item);
                let map: Vec<(Rc<str>, Ty)> = params
                    .iter()
                    .map(|(n, _)| n.clone())
                    .zip(args.iter().copied())
                    .collect();
                let mut sub = |t: Ty| self.settled(t, &map);
                match &sig.kind {
                    SigKind::Enum(variants) => Space::Variants(
                        variants
                            .iter()
                            .map(|v| (v.name.clone(), v.fields.iter().map(|f| sub(f.ty)).collect()))
                            .collect(),
                    ),
                    SigKind::Struct(fields)
                        if !fields.is_empty() || !crate::builtins::is_type(&item.name) =>
                    {
                        let names = fields
                            .iter()
                            .map(|f| f.name.clone().unwrap_or_default())
                            .collect();
                        Space::Single(
                            fields.iter().map(|f| sub(f.ty)).collect(),
                            Some((item.name.clone(), names)),
                        )
                    }
                    _ => Space::Infinite,
                }
            }
            _ => Space::Unknown,
        }
    }

    /// Rows whose first pattern is an alternative are split into one row
    /// per alternative.
    fn expand(rows: &[Row]) -> Vec<Row> {
        let mut out = Vec::new();
        for r in rows {
            match r.first() {
                Some(Pat::Or(alts)) => {
                    for a in alts {
                        let mut nr = vec![a.clone()];
                        nr.extend_from_slice(&r[1..]);
                        out.extend(Self::expand(&[nr]));
                    }
                }
                // Two texts are the same if they stand for the same characters.
                Some(Pat::Ctor(Ctor::Lit(text), _)) if quoted(text).is_some() => {
                    let same = quoted(text).unwrap_or_default();
                    let mut nr = vec![Pat::Ctor(Ctor::Lit(same), Vec::new())];
                    nr.extend_from_slice(&r[1..]);
                    out.push(nr);
                }
                Some(Pat::Bind(_, p)) => {
                    let mut nr = vec![(**p).clone()];
                    nr.extend_from_slice(&r[1..]);
                    out.extend(Self::expand(&[nr]));
                }
                _ => out.push(r.clone()),
            }
        }
        out
    }

    /// Whether the all-wildcard row of `tys` is useful after `rows`, with a
    /// witness: one pattern per column for a value no row matches.
    fn useful(&mut self, rows: &[Row], tys: &[Ty], depth: u32) -> Option<Vec<String>> {
        if tys.is_empty() {
            return if rows.is_empty() {
                Some(Vec::new())
            } else {
                None
            };
        }
        // Deep types (a recursive variant) stop here: no witness.
        if depth > DEEPEST {
            return None;
        }
        let rows = Self::expand(rows);
        let space = self.space(tys[0]);
        let heads: Vec<&Pat> = rows.iter().map(|r| &r[0]).collect();
        if matches!(space, Space::Unknown) {
            let tail: Vec<Row> = rows.iter().map(|r| r[1..].to_vec()).collect();
            return self.useful(&tail, &tys[1..], depth + 1).map(|mut w| {
                w.insert(0, "_".into());
                w
            });
        }
        // Ranges that have all values of the type together.
        if let Some(whole) = self.all_values(tys[0]) {
            let theirs = intervals(&rows);
            let parts = whole.split(theirs.clone());
            if parts.iter().all(|p| theirs.iter().any(|i| i.holds(*p))) {
                return parts.into_iter().find_map(|part| {
                    let rest = Self::within(&rows, part);
                    let mut w = self.useful(&rest, &tys[1..], depth + 1)?;
                    w.insert(0, "_".into());
                    Some(w)
                });
            }
        }
        let ctors = ctors_of(&space, &heads);
        let complete = ctors
            .as_ref()
            .is_some_and(|cs| cs.iter().all(|(c, _)| heads.iter().any(|h| covers(h, c))));
        if complete {
            for (c, fields) in ctors.unwrap_or_default() {
                let srows = Self::specialize(&rows, &c, fields.len());
                let mut ntys = fields.clone();
                ntys.extend_from_slice(&tys[1..]);
                if let Some(w) = self.useful(&srows, &ntys, depth + 1) {
                    let (args, rest) = w.split_at(fields.len());
                    let mut out = vec![show_ctor(&space, &c, args, open_at(&space, &c, &heads))];
                    out.extend_from_slice(rest);
                    return Some(out);
                }
            }
            return None;
        }
        let defaults: Vec<Row> = rows
            .iter()
            .filter(|r| matches!(r[0], Pat::Wild))
            .map(|r| r[1..].to_vec())
            .collect();
        let mut w = self.useful(&defaults, &tys[1..], depth + 1)?;
        let head = match ctors {
            Some(cs) => {
                let (c, fields) = cs
                    .into_iter()
                    .find(|(c, _)| !heads.iter().any(|h| covers(h, c)))
                    .expect("an incomplete set misses a constructor");
                let wild: Vec<String> = fields.iter().map(|_| "_".to_string()).collect();
                show_ctor(&space, &c, &wild, open_at(&space, &c, &heads))
            }
            None => "_".into(),
        };
        w.insert(0, head);
        Some(w)
    }

    /// The rows that match every value of `part`, without their first column.
    fn within(rows: &[Row], part: Interval) -> Vec<Row> {
        let matching = rows.iter().filter(|r| match &r[0] {
            Pat::Ctor(Ctor::Lit(t), _) => Interval::of(t).is_some_and(|i| i.holds(part)),
            h => matches!(h, Pat::Wild),
        });
        matching.map(|r| r[1..].to_vec()).collect()
    }

    /// The rows that match constructor `c`, with its fields in place of the
    /// first column.
    fn specialize(rows: &[Row], c: &Ctor, arity: usize) -> Vec<Row> {
        let mut out = Vec::new();
        for r in rows {
            let fields: Option<Vec<Pat>> = match &r[0] {
                Pat::Wild => Some(vec![Pat::Wild; arity]),
                Pat::Ctor(rc, args) if rc == c => Some(args.clone()),
                Pat::Ctor(Ctor::ListRest(p, s), args) => match c {
                    Ctor::List(n) if *n >= p + s => {
                        let mut f = args[..*p].to_vec();
                        f.extend(std::iter::repeat_n(Pat::Wild, n - p - s));
                        f.extend_from_slice(&args[*p..]);
                        Some(f)
                    }
                    _ => None,
                },
                _ => None,
            };
            if let Some(mut f) = fields {
                f.resize(arity, Pat::Wild);
                f.extend_from_slice(&r[1..]);
                out.push(f);
            }
        }
        out
    }
}

/// The ranges in the first column of `rows`.
fn intervals(rows: &[Row]) -> Vec<Interval> {
    let of = |r: &Row| match &r[0] {
        Pat::Ctor(Ctor::Lit(t), _) => Interval::of(t),
        _ => None,
    };
    rows.iter().filter_map(of).collect()
}

/// The value of a text or of bytes, written in one way: `"a"` and `"\u{61}"`
/// have the same one.
fn quoted(text: &str) -> Option<String> {
    if text.starts_with("b\"") {
        return Some(format!("bytes {:?}", literal::bytes(text)));
    }
    text.starts_with(['"', 'r'])
        .then(|| format!("text {:?}", literal::text(text)))
}

/// Whether the pattern `h` matches values of the constructor `c`.
fn covers(h: &Pat, c: &Ctor) -> bool {
    match (h, c) {
        (Pat::Ctor(a, _), b) if a == b => true,
        (Pat::Ctor(Ctor::ListRest(p, s), _), Ctor::List(n)) => *n >= p + s,
        _ => false,
    }
}

/// All constructors of a type with the types of their fields, if they can be
/// listed. Of lists, one more length than the patterns `heads` name.
fn ctors_of(space: &Space, heads: &[&Pat]) -> Option<Vec<(Ctor, Vec<Ty>)>> {
    match space {
        Space::Variants(vs) => Some(
            vs.iter()
                .enumerate()
                .map(|(i, (_, fs))| (Ctor::Variant(i), fs.clone()))
                .collect(),
        ),
        Space::Bool => Some(vec![
            (Ctor::Bool(false), vec![]),
            (Ctor::Bool(true), vec![]),
        ]),
        Space::Single(fs, _) => Some(vec![(Ctor::Single, fs.clone())]),
        Space::Wrapper(t) => Some(vec![(Ctor::Deref, vec![*t])]),
        Space::List(elem) => Some(
            (0..=longest(heads))
                .map(|n| (Ctor::List(n), vec![*elem; n]))
                .collect(),
        ),
        Space::Array(elem, len) => {
            let n = array_items(*len, heads).0;
            Some(vec![(Ctor::List(n), vec![*elem; n])])
        }
        Space::Infinite | Space::Unknown => None,
    }
}

/// The length that stands for all lists with this many items or more. No
/// pattern of `heads` has this length exactly, and the items that they name at
/// the start and at the end don't overlap.
fn longest(heads: &[&Pat]) -> usize {
    let (mut exact, mut start, mut end) = (0, 0, 0);
    for h in heads {
        match h {
            Pat::Ctor(Ctor::List(n), _) => exact = exact.max(*n),
            Pat::Ctor(Ctor::ListRest(p, s), _) => {
                start = start.max(*p);
                end = end.max(*s);
            }
            _ => {}
        }
    }
    (exact + 1).max(start + end)
}

/// How many items of an array of length `len` the patterns `heads` tell
/// apart, and how many of these are at its front. The items between those and
/// the ones at the end can have any value, so a long array is as cheap as a
/// short one.
fn array_items(len: usize, heads: &[&Pat]) -> (usize, usize) {
    let (mut front, mut back) = (0, 0);
    for h in heads {
        match h {
            Pat::Ctor(Ctor::List(n), _) => front = front.max(*n),
            Pat::Ctor(Ctor::ListRest(p, s), _) => {
                front = front.max(*p);
                back = back.max(*s);
            }
            _ => {}
        }
    }
    (len.min(front + back), front.min(len))
}

/// Where the pattern written for the list constructor `c` has its `..`: the
/// longest list stands for "this many or more", and an array may have items
/// that no pattern of the column names.
fn open_at(space: &Space, c: &Ctor, heads: &[&Pat]) -> Option<usize> {
    let Ctor::List(n) = c else { return None };
    if let Space::Array(_, len) = space {
        let (items, front) = array_items(*len, heads);
        return (items < *len).then_some(front);
    }
    let end = heads.iter().filter_map(|h| match h {
        Pat::Ctor(Ctor::ListRest(_, s), _) => Some(*s),
        _ => None,
    });
    (*n == longest(heads)).then(|| n - end.max().unwrap_or(0))
}

/// A constructor with its fields, written as a pattern.
fn show_ctor(space: &Space, c: &Ctor, args: &[String], list_open: Option<usize>) -> String {
    match (space, c) {
        (Space::Variants(vs), Ctor::Variant(i)) => {
            let name = &vs[*i].0;
            let lower = name.starts_with(|ch: char| ch.is_ascii_lowercase());
            let prefix = if lower { "" } else { "." };
            if args.is_empty() {
                format!("{prefix}{name}")
            } else {
                format!("{prefix}{name}({})", args.join(", "))
            }
        }
        (_, Ctor::Bool(b)) => b.to_string(),
        (_, Ctor::Deref) => args[0].clone(),
        (Space::Single(_, Some((name, fields))), Ctor::Single) => {
            // A struct with positional fields: `Rgb(0, _, _)`.
            if fields
                .iter()
                .any(|f| f.starts_with(|c: char| c.is_ascii_digit()))
            {
                return match args.iter().all(|a| a == "_") {
                    true => format!("{name}(..)"),
                    false => format!("{name}({})", args.join(", ")),
                };
            }
            let set: Vec<String> = fields
                .iter()
                .zip(args)
                .filter(|(_, a)| *a != "_")
                .map(|(f, a)| format!("{f}: {a}"))
                .collect();
            if set.is_empty() {
                format!("{name} {{ .. }}")
            } else {
                format!("{name} {{ {}, .. }}", set.join(", "))
            }
        }
        (Space::Single(..), Ctor::Single) => {
            if args.len() == 1 {
                format!("({},)", args[0])
            } else {
                format!("({})", args.join(", "))
            }
        }
        (Space::List(_) | Space::Array(..), Ctor::List(_)) => match list_open {
            Some(at) => {
                let mut items = args.to_vec();
                items.insert(at, "..".into());
                format!("[{}]", items.join(", "))
            }
            None => format!("[{}]", args.join(", ")),
        },
        _ => "_".into(),
    }
}

/// The values that a literal or a range pattern matches, both ends included.
/// Numbers and characters are mapped to integers in the same order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Interval(i128, i128);

impl Interval {
    /// `None` for text, which is compared as it is written, and for a
    /// number too large for the map.
    fn of(text: &str) -> Option<Interval> {
        let r = range_ends(text);
        let (lo, hi) = (number(r.start)?, number(r.end)?);
        // An `Int` and a `Float` have different maps.
        (lo.1 == hi.1).then_some(Interval(lo.0, hi.0 - i128::from(r.open)))
    }

    /// Whether every value of `part` is in it.
    fn holds(self, part: Interval) -> bool {
        self.0 <= part.0 && part.1 <= self.1
    }

    /// Cuts it where one of `others` begins or ends. An empty range matches
    /// nothing, and has no parts.
    fn split(self, others: Vec<Interval>) -> Vec<Interval> {
        // Where a part begins.
        let mut cuts = vec![self.0];
        for o in others {
            cuts.extend([Some(o.0), o.1.checked_add(1)].into_iter().flatten());
        }
        cuts.retain(|c| (self.0..=self.1).contains(c));
        cuts.sort_unstable();
        cuts.dedup();
        let ends = cuts.iter().skip(1).map(|c| c - 1).chain([self.1]);
        let parts = cuts.iter().zip(ends);
        parts.map(|(lo, hi)| Interval(*lo, hi)).collect()
    }
}

/// The place of a character among all of them. The numbers from D800 to DFFF
/// aren't characters.
fn place(c: char) -> i128 {
    let n = i128::from(u32::from(c));
    if n > 0xDFFF { n - 0x800 } else { n }
}

/// The value of a number, character or duration, and whether it is a float.
fn number(text: &str) -> Option<(i128, bool)> {
    let (sign, digits) = match text.strip_prefix('-') {
        Some(t) => (-1, t.trim_start()),
        None => (1, text),
    };
    if digits.starts_with("b'") || digits.starts_with('\'') {
        return literal::char(digits).map(|c| (place(c), false));
    }
    if !digits.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    if let Some(i) = literal::int(digits) {
        return Some((i128::try_from(i).ok()? * sign, false));
    }
    if let Some(d) = literal::duration(digits) {
        return Some((i128::from(d) * sign, false));
    }
    // The bits of positive floats have the order of the floats.
    let bits = literal::float(digits)?.to_bits();
    Some((i128::from(bits) * sign, true))
}
