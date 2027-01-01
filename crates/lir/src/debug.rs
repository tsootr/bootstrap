//! What a debugger knows about the variables of a function: their types,
//! where they are, and in which part of the code they hold a value
//! (`docs/internals/specs/lir.md`, debuggers).

use crate::ir::*;
use crate::layout::{LIST_LEN, LIST_ROOM, STR_LEN, STR_OWNER, inner};
use crate::lower::{Cx, Loc, Lower};
use base::hash::FastMap;
use base::idx::{Idx, IndexVec};
use resolve::Pkg;
use sir::{Base, Load, LocalId, Op, Place, Proj};
use types::shape::{fields, variants};
use types::{Scalar, Ty, TyKind, display, pool};

/// The types of the variables, each described once.
#[derive(Default)]
pub(crate) struct Types {
    known: FastMap<Key, TypeId>,
    pub all: IndexVec<TypeId, Type>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Key {
    Of(Ty),
    AddressOf(TypeId),
    Address,
    Code,
}

fn field(name: &str, at: u32, ty: TypeId) -> Field {
    Field {
        name: name.into(),
        at,
        ty,
    }
}

impl Cx<'_, '_> {
    fn made(&mut self, key: Key, ty: Type) -> TypeId {
        if let Some(id) = self.types.known.get(&key) {
            return *id;
        }
        let id = self.types.all.push(ty);
        self.types.known.insert(key, id);
        id
    }

    fn address_of(&mut self, ty: TypeId) -> TypeId {
        let shape = Shape::Address(Some(ty));
        self.made(Key::AddressOf(ty), Type::new("", 8, shape))
    }

    fn address(&mut self) -> TypeId {
        self.made(Key::Address, Type::new("", 8, Shape::Address(None)))
    }

    /// The description of `ty`; `None` if it can't be stored.
    fn debug_type(&mut self, ty: Ty) -> Option<TypeId> {
        let db = self.m.db;
        let ty = inner(db, ty);
        if let Some(id) = self.types.known.get(&Key::Of(ty)) {
            return Some(*id);
        }
        let layout = self.layouts.of(self.m, ty).ok()?;
        // A type can have an address of itself inside.
        let hidden = Type::new(&display(db, ty), layout.size, Shape::Struct(Vec::new()));
        let id = self.types.all.push(hidden);
        self.types.known.insert(Key::Of(ty), id);
        if let Some(shape) = self.shape(ty, &layout) {
            self.types.all[id].shape = shape;
        }
        Some(id)
    }

    fn fields(&mut self, all: impl Iterator<Item = (String, u32, Ty)>) -> Vec<Field> {
        let all = all.filter_map(|(name, at, ty)| Some(field(&name, at, self.debug_type(ty)?)));
        all.collect()
    }

    fn shape(&mut self, ty: Ty, layout: &crate::layout::Layout) -> Option<Shape> {
        let db = self.m.db;
        let kind = pool(db).kind(ty);
        if let TyKind::Adt(item, args) = &kind
            && item.pkg == Pkg::Std
        {
            let int = |cx: &mut Self| cx.debug_type(Ty::scalar(Scalar::Int64));
            match &*item.name {
                "Str" | "Bytes" => {
                    let byte = self.debug_type(Ty::scalar(Scalar::UInt8))?;
                    let (at, owner) = (self.address_of(byte), self.address());
                    return Some(Shape::Struct(vec![
                        field("at", 0, at),
                        field("len", STR_LEN, int(self)?),
                        field("owner", STR_OWNER, owner),
                    ]));
                }
                "List" => {
                    let item = self.debug_type(args[0])?;
                    let at = self.address_of(item);
                    return Some(Shape::Struct(vec![
                        field("at", 0, at),
                        field("len", LIST_LEN, int(self)?),
                        field("room", LIST_ROOM, int(self)?),
                    ]));
                }
                "SinglePtr" | "SharedPtr" | "SyncSharedPtr" | "WeakPtr" | "CheckedPtr" => {
                    let value = match args.first().and_then(|t| self.debug_type(*t)) {
                        Some(t) => self.address_of(t),
                        None => self.address(),
                    };
                    return Some(Shape::Struct(vec![field("value", 0, value)]));
                }
                "Task" | "Spawner" => {
                    return Some(Shape::Struct(vec![field("at", 0, self.address())]));
                }
                "OwnItems" => return None,
                _ => {}
            }
        }
        match kind {
            TyKind::Scalar(s) => return Some(scalar(s)),
            TyKind::Array(item, n) => {
                let n = pool(db).length(n)?;
                return Some(Shape::Array(self.debug_type(item)?, n as u64));
            }
            TyKind::Dyn(_) => {
                let at = self.address();
                return Some(Shape::Struct(vec![
                    field("value", 0, at),
                    field("table", 8, at),
                ]));
            }
            TyKind::Fn(..) => {
                let code = self.made(Key::Code, Type::new("", 8, Shape::Code));
                let captured = self.address();
                return Some(Shape::Struct(vec![
                    field("code", 0, code),
                    field("captured", 8, captured),
                ]));
            }
            _ => {}
        }
        if let Some(all) = fields(db, ty) {
            let all = all.iter().zip(&layout.fields).map(|((name, ty), at)| {
                // The parts of a tuple have numbers.
                let digit = name.starts_with(|c: char| c.is_ascii_digit());
                let name = if digit {
                    format!("_{name}")
                } else {
                    name.to_string()
                };
                (name, *at, *ty)
            });
            return Some(Shape::Struct(self.fields(all)));
        }
        let ((tag, at), all) = (layout.variants.as_ref()?, variants(db, ty)?);
        let all = all.iter().zip(at).map(|((name, tys), at)| {
            let of = at.iter().zip(tys).enumerate();
            let of = of.map(|(n, (at, ty))| (format!("_{n}"), *at, *ty));
            (name.to_string(), self.fields(of))
        });
        Some(Shape::Enum(tag.size(), all.collect()))
    }
}

fn scalar(s: Scalar) -> Shape {
    match s {
        Scalar::Bool => Shape::Bool,
        Scalar::Char => Shape::Char,
        // No debugger knows floats of 8 bits: these are their bits.
        s if s.is_float() && s.size() > 1 => Shape::Float,
        s if s.is_integer() && s.name().starts_with('I') => Shape::Signed,
        _ => Shape::Unsigned,
    }
}

// ---- Where a variable has a value ---------------------------------------------------

type Set = Vec<bool>;

/// For each block, the variables that have a value at its start, whatever
/// way led there. A variable that was moved has none.
pub(crate) struct Alive {
    starts: Vec<Option<Set>>,
}

impl Alive {
    pub fn new(sir: &sir::Function, order: &[sir::BlockId]) -> Alive {
        let mut out = Alive {
            starts: vec![None; sir.blocks.len()],
        };
        let params = sir.locals.iter().map(|l| l.param.is_some()).collect();
        out.starts[sir::ENTRY] = Some(params);
        let mut changed = true;
        while std::mem::take(&mut changed) {
            for id in order {
                let Some(mut set) = out.starts[id.index()].clone() else {
                    continue;
                };
                let b = &sir.blocks[*id];
                for i in &b.insts {
                    let before = i.cleanup.map(|to| (to, set.clone()));
                    step(sir, &i.op, &mut set);
                    if let Some((to, mut both)) = before {
                        meet(&mut both, &set);
                        changed |= out.reach(to, &both);
                    }
                }
                if let Some(t) = &b.term {
                    t.each_target(&mut |to, _| changed |= out.reach(to, &set));
                }
            }
        }
        out
    }

    /// The start of `to` can be reached with `set`. Says whether that changes
    /// what is known.
    fn reach(&mut self, to: sir::BlockId, set: &Set) -> bool {
        match &mut self.starts[to.index()] {
            Some(old) => meet(old, set),
            new => {
                *new = Some(set.clone());
                true
            }
        }
    }

    pub fn at(&self, b: sir::BlockId) -> Set {
        self.starts[b.index()].clone().unwrap_or_default()
    }
}

/// Keeps what is in both. Says whether that changed the first one.
fn meet(a: &mut Set, b: &Set) -> bool {
    let mut changed = false;
    for (a, b) in a.iter_mut().zip(b) {
        changed |= *a && !b;
        *a &= b;
    }
    changed
}

/// What an instruction does to the variables that have a value.
pub(crate) fn step(sir: &sir::Function, op: &Op, set: &mut Set) {
    let whole = |p: &Place| match p.base {
        Base::Local(l) if p.proj.is_empty() => Some(l.index()),
        _ => None,
    };
    match op.inner() {
        // A name stands for a place that has a value.
        Op::Live(l) => set[l.index()] = sir.names.iter().any(|n| n.0 == *l),
        Op::Dead(l) => set[l.index()] = false,
        Op::Store(_, p, _) => whole(p).into_iter().for_each(|l| set[l] = true),
        Op::Load(Load::Move, p) | Op::DropPlace(p) => {
            whole(p).into_iter().for_each(|l| set[l] = false);
        }
        _ => {}
    }
}

impl Lower<'_, '_, '_> {
    /// From here on, these variables have a value.
    pub(crate) fn alive(&mut self, set: &Set) {
        let is = |n: &u32| set.get(self.shown[*n as usize].index()) == Some(&true);
        if self
            .vars
            .iter()
            .copied()
            .eq((0..self.shown.len() as u32).filter(is))
        {
            return;
        }
        self.vars = (0..self.shown.len() as u32).filter(is).collect();
    }

    /// The variables that a debugger shows.
    pub(crate) fn name_variables(&mut self, sir: &sir::Function) {
        if crate::ir::shown(&self.f).is_none() {
            return;
        }
        for (id, l) in sir.locals.iter_enumerated() {
            let Some(name) = &l.name else { continue };
            let Some(ty) = self.cx.debug_type(l.ty) else {
                continue;
            };
            self.shown.push(id);
            self.f.vars.push(Var {
                name: name.clone(),
                span: l.span,
                ty,
                param: l.param.is_some() && id.index() >= sir.captures as usize,
                at: None,
            });
        }
    }

    /// Says where the variables are, now that everything has its place.
    pub(crate) fn place_variables(&mut self, sir: &sir::Function) {
        for n in 0..self.shown.len() {
            let id = self.shown[n];
            let place = sir.names.iter().find(|x| x.0 == id);
            let place = place.map_or_else(|| id.into(), |x| x.1.clone());
            self.f.vars[n].at = self.find_place(sir, &place);
        }
    }

    /// How a debugger finds a place.
    fn find_place(&mut self, sir: &sir::Function, p: &Place) -> Option<Vec<Find>> {
        let captured = |l: LocalId| self.captured.get(l.index()).cloned();
        let mut out = match p.base {
            Base::Local(l) => match captured(l) {
                Some(way) => way,
                None => way(*self.locals.get(l.index())?),
            },
            Base::Access(v) => match self.loc(v).ok()? {
                Loc::Val(v) => way(Addr::Val(v, 0)),
                _ => return None,
            },
            Base::Item(_) => return None,
        };
        let db = self.cx.m.db;
        let mut so_far = Place {
            base: p.base.clone(),
            proj: Vec::new(),
        };
        for step in &p.proj {
            let ty = sir::verify::place_ty(db, sir, &so_far).ok()?;
            so_far.proj.push(*step);
            let layout = self.layout(ty).ok()?;
            match step {
                Proj::Field(n) | Proj::Overlay(n) => {
                    out.push(Find::Add(layout.fields[*n as usize] as i32))
                }
                Proj::Variant(..) if inner(db, ty) != ty => {}
                Proj::Variant(v, n) => {
                    let at = layout.variants.as_ref()?.1[*v as usize][*n as usize];
                    out.push(Find::Add(at as i32));
                }
                Proj::Deref => out.push(Find::Load),
                Proj::Index(i) => {
                    let Loc::Val(i) = self.loc(*i).ok()? else {
                        return None;
                    };
                    if !matches!(pool(db).kind(ty), TyKind::Array(..)) {
                        out.push(Find::Load);
                    }
                    let item = sir::verify::place_ty(db, sir, &so_far).ok()?;
                    out.push(Find::Item(i, self.layout(item).ok()?.size));
                }
            }
        }
        Some(out)
    }
}

/// The way to an address.
pub(crate) fn way(a: Addr) -> Vec<Find> {
    match a {
        Addr::Slot(s, n) => vec![Find::Slot(s), Find::Add(n)],
        Addr::Val(v, n) => vec![Find::Val(v), Find::Add(n)],
    }
}

/// The variables of one part of a `subscript`, whose slots moved to the
/// memory at the address `memory`.
pub(crate) fn moved(vars: &mut [Var], memory: Val, slots: &[u32]) {
    for w in vars.iter_mut().filter_map(|v| v.at.as_mut()) {
        if let Some(Find::Slot(s)) = w.first().copied() {
            w.splice(..1, [Find::Val(memory), Find::Add(slots[s.index()] as i32)]);
        }
    }
}
