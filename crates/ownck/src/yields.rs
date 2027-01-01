//! What a `subscript` lends: one `yield` runs on every path to its end, and
//! gives a part of a parameter (`E0212`). What it lends of a parameter that
//! it only reads can't be changed (`E0120`).

use crate::cycles::with_body;
use crate::report::Report;
use base::idx::Idx;
use base::source::Span;
use db::Db;
use sir::{Arg, Base, BlockId, Callee, FnRef, Function, LocalId, Op, Place, Proj, Term};
use std::rc::Rc;
use types::{Convention, Ty};

pub fn check(db: &Db, f: &Function, report: &mut Report) {
    // The form for changing has the same calls as the one for reading, and
    // more of them open their place to change it.
    if !matches!(f.id, FnRef::Subscript { mutable: true, .. }) {
        changes(db, f, report);
    }
    if !matches!(f.id, FnRef::Subscript { .. }) {
        return;
    }
    // Whether a block can be reached before a `yield`, and after one.
    let mut reached = vec![[false; 2]; f.blocks.len()];
    let mut work = vec![(BlockId::from_usize(0), 0)];
    while let Some((b, after)) = work.pop() {
        if std::mem::replace(&mut reached[b.index()][after], true) {
            continue;
        }
        if let Some(t) = &f.blocks[b].term {
            let after = match t {
                Term::Yield { .. } => 1,
                _ => after,
            };
            t.each_target(&mut |to, _| work.push((to, after)));
        }
    }
    for (b, [before, after]) in f.blocks.iter().zip(&reached) {
        match &b.term {
            Some(Term::Return(_)) if *before => report.lends_nothing(f.span),
            Some(Term::Yield { next, .. }) if *after => report.lends_twice(yield_span(f, *next)),
            Some(Term::Yield { place, next, .. }) if *before => {
                let from = lent_from(db, f, place, &mut Vec::new());
                if let Some(own) = from.own {
                    let l = own.map(|l| &f.locals[l]);
                    let named = l.and_then(|l| Some((l.name.as_deref()?, l.span)));
                    report.lends_own(yield_span(f, *next), named);
                }
            }
            _ => {}
        }
    }
}

/// Where the `yield` is that goes on at `next`.
fn yield_span(f: &Function, next: BlockId) -> Span {
    f.blocks[next].insts.first().map_or(f.span, |i| i.span)
}

/// Reports what is changed through a `subscript` that lends an argument it
/// only reads.
fn changes(db: &Db, f: &Function, report: &mut Report) {
    for i in f.blocks.iter().flat_map(|b| &b.insts) {
        // The access of a `mut self` changes its value, but not always what it lends.
        if let Op::Project { callee, .. } = i.op.inner()
            && let Callee::Fn { func, .. } = &**callee
            && matches!(func, FnRef::Subscript { mutable: true, .. })
        {
            let lent = lends(db, func, &mut Vec::new());
            let read = lent.params.iter().find(|(_, name)| &**name != "self");
            if let Some((_, name)) = read {
                report.lent_for_reading(name, i.span);
            } else if let Some(ty) = lent.shared {
                report.lent_shared(&types::display(db, ty), i.span);
            }
        }
    }
}

/// Where a place that is lent comes from.
#[derive(Default)]
struct From {
    params: Vec<LocalId>,
    /// It can be in a value of the `subscript` itself: in this variable, or
    /// in one without a name.
    own: Option<Option<LocalId>>,
    /// The `SharedPtr` or `SyncSharedPtr` that it can be in.
    shared: Option<Ty>,
}

/// What a `subscript` lends.
#[derive(Default)]
struct Lent {
    /// The parameters that it only reads and can lend a part of, with their
    /// names.
    params: Vec<(usize, Rc<str>)>,
    /// The `SharedPtr` or `SyncSharedPtr` that the part can be in.
    shared: Option<Ty>,
}

/// What the `subscript` `func` lends. `within` are those that are being
/// looked at.
fn lends(db: &Db, func: &FnRef, within: &mut Vec<FnRef>) -> Lent {
    let mut out = Lent::default();
    if within.contains(func) {
        return out;
    }
    within.push(func.clone());
    with_body(db, func, &[], &mut |f| {
        for b in f.blocks.iter() {
            let Some(Term::Yield { place, .. }) = &b.term else {
                continue;
            };
            let from = lent_from(db, f, place, within);
            out.shared = out.shared.or(from.shared);
            for l in from.params {
                let p = &f.locals[l];
                let known = out.params.iter().any(|(i, _)| *i == l.index());
                if p.param == Some(Convention::Read) && !known {
                    out.params
                        .push((l.index(), p.name.clone().unwrap_or_else(|| "self".into())));
                }
            }
        }
    });
    out
}

fn lent_from(db: &Db, f: &Function, place: &Place, within: &mut Vec<FnRef>) -> From {
    let mut from = From::default();
    let mut work = vec![place.clone()];
    let mut seen = Vec::new();
    let insts = || f.blocks.iter().flat_map(|b| &b.insts);
    while let Some(place) = work.pop() {
        if seen.contains(&place) {
            continue;
        }
        from.shared = from.shared.or_else(|| shared_in(db, f, &place));
        seen.push(place.clone());
        match place.base {
            Base::Local(l) if f.locals[l].param.is_some() => from.params.push(l),
            // A name of a pattern stands for a part of what was matched.
            Base::Local(l) => {
                let before = work.len();
                work.extend(insts().filter_map(|i| match i.op.inner() {
                    Op::Bind { local, place, .. } if *local == l => Some(place.clone()),
                    _ => None,
                }));
                if work.len() == before {
                    from.own = Some(Some(l));
                }
            }
            Base::Access(v) => match insts().find(|i| i.result == Some(v)).map(|i| i.op.inner()) {
                Some(Op::BeginAccess { place, .. }) => work.push(place.clone()),
                Some(Op::Project { callee, args, .. }) => {
                    lent_args(db, callee, args, within, &mut work, &mut from);
                }
                _ => {}
            },
            Base::Item(_) => {}
        }
    }
    from
}

/// The `SharedPtr` or `SyncSharedPtr` through which `place` is reached.
fn shared_in(db: &Db, f: &Function, place: &Place) -> Option<Ty> {
    let mut whole = place.clone();
    while let Some(last) = whole.proj.pop() {
        if last == Proj::Deref
            && let Ok(ty) = sir::verify::place_ty(db, f, &whole)
            && types::shape::is_counted(db, ty, &f.bounds)
        {
            return Some(ty);
        }
    }
    None
}

/// What another `subscript` lends of its arguments.
fn lent_args(
    db: &Db,
    callee: &Callee,
    args: &[Arg],
    within: &mut Vec<FnRef>,
    work: &mut Vec<Place>,
    from: &mut From,
) {
    let Callee::Fn { func, .. } = callee else {
        return;
    };
    // The receiver, which the form for changing doesn't only read.
    let lent = lends(db, func, within);
    from.shared = from.shared.or(lent.shared);
    for i in std::iter::once(0).chain(lent.params.into_iter().map(|p| p.0)) {
        match args.get(i) {
            Some(Arg::Read(p) | Arg::ReadAs(p, _) | Arg::Mut(p)) => work.push(p.clone()),
            Some(Arg::Lend(_) | Arg::Own(_)) => from.own = Some(None),
            None => {}
        }
    }
}
