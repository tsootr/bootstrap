//! The paths of a function: the variables whose value is followed, and the
//! parts of them that are moved on their own.
//!
//! The paths of a variable are numbered in the order of a walk through the
//! tree, so a path and everything inside it is a range of numbers. The bit
//! of a path that has parts of its own stands for the rest of the value:
//! everything outside those parts.

use crate::kinds::{Kind, Kinds};
use base::idx::{Idx, IndexVec};
use sir::{Base, Convention, Function, Local, LocalId, Op, Place, Proj, Store};
use types::Ty;
use types::shape::has_drop;

/// A path that is followed.
#[derive(Clone, Debug)]
pub struct Node {
    pub place: Place,
    pub ty: Ty,
    pub parent: Option<u32>,
    /// The number after the last path inside this one.
    pub end: u32,
}

/// The path a place leads to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Found {
    pub node: u32,
    /// Whether the place is this path, and not a part of it that isn't
    /// followed on its own.
    pub exact: bool,
}

#[derive(Debug)]
pub struct Paths {
    pub nodes: Vec<Node>,
    roots: Vec<Option<u32>>,
    /// For a name that a pattern or a loop binds: the place it stands for,
    /// which may start at another such name.
    pub names: Vec<Option<Place>>,
    /// For each name of a pattern: other names of it that stand for other
    /// parts. Of two such names, one knows the other.
    pub apart: Vec<Vec<LocalId>>,
}

/// Who owns the value of a local.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Owner {
    /// The function.
    Here,
    /// The caller, who gets the value back: a `mut` parameter.
    Lent,
    /// Somebody else.
    Other,
    /// The closure, across its calls: a captured variable.
    Closure,
}

pub fn owner(f: &Function, l: LocalId) -> Owner {
    match f.locals[l].param {
        _ if l.index() < f.captures as usize => Owner::Closure,
        None | Some(Convention::Own) => Owner::Here,
        Some(Convention::Mut) => Owner::Lent,
        Some(Convention::Read) => Owner::Other,
    }
}

/// The type of a place that is known to exist.
pub fn ty_of(kinds: &Kinds, f: &Function, p: &Place) -> Ty {
    sir::verify::place_ty(kinds.db, f, p).unwrap_or(Ty::ERROR)
}

/// The places that names stand for. `Err` is a name that stands for
/// different parts, depending on the path.
pub fn names(f: &Function) -> Result<Vec<Option<Place>>, LocalId> {
    let mut names: Vec<Option<Place>> = vec![None; f.locals.len()];
    for i in f.blocks.iter().flat_map(|b| &b.insts) {
        if let Op::Bind { local, place, .. } = &i.op {
            match &names[local.index()] {
                None => names[local.index()] = Some(place.clone()),
                Some(p) if p == place => {}
                Some(_) => return Err(*local),
            }
        }
    }
    Ok(names)
}

fn apart(f: &Function) -> Vec<Vec<LocalId>> {
    let mut all = vec![Vec::new(); f.locals.len()];
    for i in f.blocks.iter().flat_map(|b| &b.insts) {
        if let Op::Bind { local, apart, .. } = &i.op {
            all[local.index()].extend(apart.iter().copied());
        }
    }
    all
}

/// `p` without the names of patterns and loops in it.
pub fn resolve(names: &[Option<Place>], p: &Place) -> Place {
    let mut p = p.clone();
    while let Base::Local(l) = p.base
        && let Some(whole) = &names[l.index()]
    {
        let rest = std::mem::take(&mut p.proj);
        p = whole.clone();
        p.proj.extend(rest);
    }
    p
}

/// The followed variables: every one that owns a value to destroy, every
/// one declared without a value, and the `mut` parameters in `lent`.
/// `moved` are the parts that are moved on their own.
pub fn build(
    kinds: &Kinds,
    f: &Function,
    names: Vec<Option<Place>>,
    mut moved: Vec<Place>,
) -> Paths {
    let late = declared_late(f);
    let mut nodes = Vec::new();
    let mut roots = vec![None; f.locals.len()];
    moved.dedup();
    for (l, local) in f.locals.iter_enumerated() {
        if names[l.index()].is_some() {
            continue;
        }
        let parts = || moved.iter().filter(|p| p.base == Base::Local(l));
        let wanted = match owner(f, l) {
            Owner::Here => kinds.kind(local.ty) != Kind::Plain || late[l.index()],
            Owner::Lent => parts().next().is_some(),
            _ => false,
        };
        if wanted {
            roots[l.index()] = Some(nodes.len() as u32);
            let steps: Vec<&[Proj]> = parts().map(|p| p.proj.as_slice()).collect();
            add(kinds, f, &mut nodes, l.into(), local.ty, None, &steps);
        }
    }
    Paths {
        nodes,
        roots,
        names,
        apart: apart(f),
    }
}

/// Adds the path `place` and, inside it, those that `steps` lead to.
fn add(
    kinds: &Kinds,
    f: &Function,
    nodes: &mut Vec<Node>,
    place: Place,
    ty: Ty,
    parent: Option<u32>,
    steps: &[&[Proj]],
) {
    let n = nodes.len();
    nodes.push(Node {
        place: place.clone(),
        ty,
        parent,
        end: 0,
    });
    let mut done: Vec<Proj> = Vec::new();
    for first in steps.iter().filter_map(|s| s.first()) {
        if done.contains(first) {
            continue;
        }
        done.push(*first);
        let inside = steps.iter().filter(|s| s.first() == Some(first));
        let inside: Vec<&[Proj]> = inside.map(|s| &s[1..]).collect();
        let part = place.clone().project(*first);
        let ty = ty_of(kinds, f, &part);
        add(kinds, f, nodes, part, ty, Some(n as u32), &inside);
    }
    nodes[n].end = nodes.len() as u32;
}

/// The locals that don't get a value where they are declared.
fn declared_late(f: &Function) -> Vec<bool> {
    let mut late = vec![false; f.locals.len()];
    let is_new = |l: &Local| l.name.is_some() && l.param.is_none();
    for b in f.blocks.iter() {
        for (i, inst) in b.insts.iter().enumerate() {
            let Op::Live(l) = &inst.op else { continue };
            // Lowering computes the first value before the variable starts.
            let stored = b.insts.get(i + 1).is_some_and(|i| match &i.op {
                Op::Store(Store::Any, p, _) => p.base == Base::Local(*l) && p.proj.is_empty(),
                Op::Bind { local, .. } => local == l,
                _ => false,
            });
            late[l.index()] |= !stored && is_new(&f.locals[*l]);
        }
    }
    late
}

impl Paths {
    /// The path of a place without names, if its variable is followed.
    pub fn find(&self, p: &Place) -> Option<Found> {
        let Base::Local(l) = p.base else { return None };
        let mut node = self.roots[l.index()]?;
        for (i, step) in p.proj.iter().enumerate() {
            let next = self
                .children(node)
                .find(|c| self.nodes[*c as usize].place.proj[i] == *step);
            match next {
                Some(c) => node = c,
                None => return Some(Found { node, exact: false }),
            }
        }
        Some(Found { node, exact: true })
    }

    pub fn root(&self, l: LocalId) -> Option<u32> {
        self.roots[l.index()]
    }

    /// The paths directly inside `n`.
    pub fn children(&self, n: u32) -> impl Iterator<Item = u32> + '_ {
        let end = self.nodes[n as usize].end;
        let mut next = n + 1;
        std::iter::from_fn(move || {
            let c = (next < end).then_some(next)?;
            next = self.nodes[c as usize].end;
            Some(c)
        })
    }

    /// `n` and every path inside it.
    pub fn range(&self, n: u32) -> std::ops::Range<u32> {
        n..self.nodes[n as usize].end
    }

    pub fn local(&self, n: u32) -> LocalId {
        match self.nodes[n as usize].place.base {
            Base::Local(l) => l,
            _ => unreachable!("a path starts at a variable"),
        }
    }
}

/// Why a value can't be moved out of a place.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Fixed {
    /// It is an element of a list or an array.
    Element,
    /// It is borrowed: a parameter, or what a loop or pattern names.
    Borrowed,
    /// It is a variable that a closure captured.
    Captured,
    /// It is a module-level `val`.
    Module,
    /// It is inside this `SinglePtr`, `SharedPtr` or `SyncSharedPtr`.
    Wrapped(Place, Ty),
    /// It is inside a value of a type that implements `Drop`.
    Drops(Ty),
}

/// Whether a value may be moved out of `p`, a place without names.
pub fn movable(kinds: &Kinds, f: &Function, p: &Place) -> Result<(), Fixed> {
    let element = p.proj.iter().any(|s| matches!(s, Proj::Index(_)));
    if element {
        return Err(Fixed::Element);
    }
    let l = match &p.base {
        Base::Item(_) => return Err(Fixed::Module),
        Base::Access(_) => return Err(Fixed::Borrowed),
        Base::Local(l) => *l,
    };
    match owner(f, l) {
        Owner::Closure => return Err(Fixed::Captured),
        Owner::Other => return Err(Fixed::Borrowed),
        Owner::Here | Owner::Lent => {}
    }
    let mut ty = f.locals[l].ty;
    for (i, step) in p.proj.iter().enumerate() {
        if *step == Proj::Deref {
            let mut wrapper = p.clone();
            wrapper.proj.truncate(i);
            return Err(Fixed::Wrapped(wrapper, ty));
        }
        if has_drop(kinds.db, ty) {
            return Err(Fixed::Drops(ty));
        }
        ty = sir::verify::project(kinds.db, ty, step).unwrap_or(Ty::ERROR);
    }
    Ok(())
}

/// Which values some instruction or jump uses.
pub fn used_values(f: &Function) -> IndexVec<sir::ValueId, bool> {
    let mut used: IndexVec<sir::ValueId, bool> = f.values.iter().map(|_| false).collect();
    for b in f.blocks.iter() {
        for i in &b.insts {
            i.op.each_use(&mut |v, _| used[v] = true);
        }
        if let Some(t) = &b.term {
            t.each_use(&mut |v, _| used[v] = true);
            t.each_target(&mut |_, args| args.iter().for_each(|v| used[*v] = true));
        }
    }
    used
}
