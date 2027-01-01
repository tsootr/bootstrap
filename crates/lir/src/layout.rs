//! Sizes, alignments and offsets (`docs/internals/specs/lir.md`, layout of
//! values).

use crate::ir::Kind;
use base::hash::FastMap;
use comptime::Machine;
use comptime::value::Value;
use db::Db;
use resolve::Pkg;
use std::rc::Rc;
use types::shape::{fields, variants};
use types::{ItemRef, Scalar, Ty, TyKind, display, pool};

/// How a type is stored.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Layout {
    pub size: u32,
    pub align: u32,
    /// Set for a type whose values are passed in registers.
    pub scalar: Option<Scalar>,
    /// For a struct, a tuple or an array of one item: where each field is.
    pub fields: Vec<u32>,
    /// For an enum: the kind of its tag, and where the fields of each
    /// variant are.
    pub variants: Option<(Kind, Vec<Vec<u32>>)>,
    /// Where the implementations of capabilities start that a value keeps.
    pub kept: u32,
}

impl Layout {
    pub fn is_empty(&self) -> bool {
        self.size == 0
    }

    pub fn of(size: u32, align: u32) -> Layout {
        Layout {
            size,
            align,
            scalar: None,
            fields: Vec::new(),
            variants: None,
            kept: 0,
        }
    }
}

/// The kind of register for a scalar; `None` for one that has none. A float of
/// 8 or 16 bits is kept as its bits, and becomes a `Float` for every operator.
pub fn kind(s: Scalar) -> Option<Kind> {
    Some(match s {
        Scalar::Float32 => Kind::F32,
        Scalar::Float64 => Kind::F64,
        s => match s.size() {
            1 => Kind::I8,
            2 => Kind::I16,
            4 => Kind::I32,
            8 => Kind::I64,
            _ => return None,
        },
    })
}

/// Whether a number has 128 bits. It is never in a register.
pub fn is_wide(s: Scalar) -> bool {
    s.is_integer() && s.size() == 16
}

/// The start of `Str`: the address, the length and the owner.
pub const STR_LEN: u32 = 8;
pub const STR_OWNER: u32 = 16;

/// The start of `List`: the address of the items, their number, and the
/// room.
pub const LIST_LEN: u32 = 8;
pub const LIST_ROOM: u32 = 16;

fn up(n: u32, align: u32) -> u32 {
    n.next_multiple_of(align)
}

/// A `Result<T, Never>` is stored as its `T`. Generic code has one where
/// other code has the value itself.
pub fn inner(db: &Db, ty: Ty) -> Ty {
    match pool(db).kind(ty) {
        TyKind::Adt(item, args)
            if item.pkg == Pkg::Std && &*item.name == "Result" && args[1] == Ty::NEVER =>
        {
            inner(db, args[0])
        }
        _ => ty,
    }
}

/// The same for a constant: its value has the `ok(…)`, and memory doesn't.
pub fn inner_value<'v>(db: &Db, mut v: &'v Value, mut ty: Ty) -> (&'v Value, Ty) {
    loop {
        let TyKind::Adt(item, args) = pool(db).kind(ty) else {
            return (v, ty);
        };
        let is_result = item.pkg == Pkg::Std && &*item.name == "Result";
        match v {
            Value::Enum(0, vs) if is_result && args[1] == Ty::NEVER && vs.len() == 1 => {
                (v, ty) = (&vs[0], args[0]);
            }
            _ => return (v, inner(db, ty)),
        }
    }
}

#[derive(Debug, Default)]
pub struct Layouts {
    /// The capabilities that the program provides.
    provided: Vec<ItemRef>,
    known: FastMap<Ty, Result<Rc<Layout>, String>>,
}

impl Layouts {
    pub fn new(provided: Vec<ItemRef>) -> Layouts {
        Layouts {
            provided,
            known: FastMap::default(),
        }
    }

    /// The layout of `ty`, or what compiled code doesn't support yet.
    pub fn of(&mut self, m: &mut Machine<'_>, ty: Ty) -> Result<Rc<Layout>, String> {
        if let Some(l) = self.known.get(&ty) {
            return l.clone();
        }
        // A type inside itself has a size only behind a `SinglePtr`.
        let shown = display(m.db, ty);
        self.known
            .insert(ty, Err(format!("the recursive type `{shown}`")));
        let l = self
            .compute(m, ty)
            .map(|l| Rc::new(self.with_kept(m, ty, l)));
        self.known.insert(ty, l.clone());
        l
    }

    /// Adds an address for each capability that a `ty` keeps.
    fn with_kept(&self, m: &mut Machine<'_>, ty: Ty, mut l: Layout) -> Layout {
        if self.provided.is_empty() {
            return l;
        }
        let kept = m.info(ty).kept.clone();
        let count = kept.iter().filter(|c| self.provided.contains(c)).count();
        if count > 0 {
            l.kept = up(l.size, 8);
            l.align = l.align.max(8);
            l.size = up(l.kept + 8 * count as u32, l.align);
        }
        l
    }

    fn compute(&mut self, m: &mut Machine<'_>, ty: Ty) -> Result<Layout, String> {
        let db = m.db;
        let shown = || format!("the type `{}`", display(db, ty));
        let whole = inner(db, ty);
        if whole != ty {
            return self.of(m, whole).map(|l| (*l).clone());
        }
        if let TyKind::Adt(item, _) = pool(db).kind(ty)
            && item.pkg == Pkg::Std
        {
            match &*item.name {
                "SinglePtr" | "SharedPtr" | "SyncSharedPtr" | "WeakPtr" | "CheckedPtr" => {
                    return Ok(Layout::of(8, 8));
                }
                "List" => return Ok(Layout::of(24, 8)),
                // The address of what the runtime knows about it.
                "Task" | "Spawner" => {
                    return Ok(Layout {
                        scalar: Some(Scalar::UInt64),
                        ..Layout::of(8, 8)
                    });
                }
                "OwnItems" => return Ok(Layout::of(32, 8)),
                _ => {}
            }
            if matches!(&*item.name, "Str" | "Bytes") {
                return Ok(Layout::of(24, 8));
            }
            if mono::OPAQUE.contains(&&*item.name) {
                return Err(shown());
            }
        }
        match pool(db).kind(ty) {
            TyKind::Never => return Ok(Layout::of(0, 1)),
            // Two halves in memory, the lower one first.
            TyKind::Scalar(s) if is_wide(s) => return Ok(Layout::of(16, 16)),
            TyKind::Scalar(s) => {
                kind(s).ok_or_else(shown)?;
                return Ok(Layout {
                    scalar: Some(s),
                    ..Layout::of(s.size(), s.size())
                });
            }
            TyKind::Array(item, n) => {
                let n = pool(db).length(n).ok_or_else(shown)?;
                let l = self.of(m, item)?;
                let size = u32::try_from(n as u64 * l.size as u64).ok();
                // Offsets are 32-bit numbers with a sign.
                let size = size.filter(|s| *s < 1 << 30).ok_or_else(shown)?;
                return Ok(Layout::of(size, l.align));
            }
            // The address of the value and of its table, or of the code and
            // what it captured.
            TyKind::Dyn(_) | TyKind::Fn(..) => return Ok(Layout::of(16, 8)),
            TyKind::ErrorSet(_) | TyKind::Tuple(_) | TyKind::Adt(..) => {}
            _ => return Err(shown()),
        }
        if types::layout::form(db, ty).is_some() {
            let all = types::layout::fixed(db, ty).map_err(|_| shown())?;
            // Offsets are 32-bit numbers with a sign.
            if all.size >= 1 << 30 {
                return Err(shown());
            }
            return Ok(Layout {
                fields: all.fields.iter().map(|at| *at as u32).collect(),
                ..Layout::of(all.size as u32, all.align as u32)
            });
        }
        if let Some(fs) = fields(db, ty) {
            let tys: Vec<Ty> = fs.iter().map(|f| f.1).collect();
            let (fields, size, align) = self.product(m, &tys, 0)?;
            return Ok(Layout {
                fields,
                ..Layout::of(up(size, align), align)
            });
        }
        let vs = variants(db, ty).ok_or_else(shown)?;
        let tag = match vs.len() {
            0..=0x100 => Kind::I8,
            0x101..=0x10000 => Kind::I16,
            _ => Kind::I32,
        };
        // The fields start where they suit every variant, so that the start
        // of the payload doesn't depend on the variant.
        let mut align = tag.size();
        for (_, tys) in &vs {
            align = align.max(self.product(m, tys, 0)?.2);
        }
        let start = up(tag.size(), align);
        let (mut size, mut all) = (tag.size(), Vec::new());
        for (_, tys) in &vs {
            let (at, end, _) = self.product(m, tys, start)?;
            if end > start {
                size = size.max(end);
            }
            all.push(at);
        }
        Ok(Layout {
            variants: Some((tag, all)),
            ..Layout::of(up(size, align), align)
        })
    }

    /// Lays out fields from the offset `start`: where each one is, the end,
    /// and the largest alignment.
    fn product(
        &mut self,
        m: &mut Machine<'_>,
        tys: &[Ty],
        start: u32,
    ) -> Result<(Vec<u32>, u32, u32), String> {
        let ls: Result<Vec<_>, _> = tys.iter().map(|t| self.of(m, *t)).collect();
        let ls = ls?;
        let mut order: Vec<usize> = (0..ls.len()).collect();
        order.sort_by_key(|i| std::cmp::Reverse(ls[*i].align));
        let (mut at, mut end) = (vec![0; ls.len()], start);
        for i in order {
            end = up(end, ls[i].align);
            at[i] = end;
            end += ls[i].size;
        }
        let align = ls.iter().map(|l| l.align).max().unwrap_or(1);
        Ok((at, end, align))
    }
}
