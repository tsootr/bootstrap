//! The functions, their variables and the types: `.debug_info` and what it
//! refers to.

use super::{Debug, Lines};
use base::hash::FastMap;
use base::idx::IndexVec;
use cg_fast::{Code, Find, Function, Place};
use lir::{Field, Shape, TypeId, Var};
use std::ops::Range;

/// Numbers of the format: attributes and their forms.
mod at {
    pub const NAME: (u64, u64) = (0x03, 0x08);
    pub const SIZE: (u64, u64) = (0x0b, 0x0f);
    pub const ENCODING: (u64, u64) = (0x3e, 0x0b);
    pub const START: (u64, u64) = (0x11, 0x01);
    pub const LENGTH: (u64, u64) = (0x12, 0x07);
    pub const FILE: (u64, u64) = (0x3a, 0x0f);
    pub const LINE: (u64, u64) = (0x3b, 0x0f);
    /// The position of the type in the section.
    pub const TYPE: (u64, u64) = (0x49, 0x13);
    pub const OFFSET: (u64, u64) = (0x38, 0x0f);
    pub const VALUE: (u64, u64) = (0x1c, 0x0f);
    pub const COUNT: (u64, u64) = (0x37, 0x0f);
    /// The position of a list in another section.
    pub const PLACES: (u64, u64) = (0x02, 0x17);
    pub const RANGES: (u64, u64) = (0x55, 0x17);
    /// It isn't in the source.
    pub const HIDDEN: (u64, u64) = (0x34, 0x19);
}

/// The kinds of entries.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Unit = 1,
    Function,
    Hidden,
    Scalar,
    Address,
    AnyAddress,
    Code,
    CodeType,
    Struct,
    Empty,
    Field,
    Names,
    Name,
    Variants,
    Tag,
    Variant,
    Array,
    Length,
    Param,
    Variable,
    Block,
}

type Attributes = &'static [(u64, u64)];

/// Each kind: what it is, whether others follow inside, and its attributes.
const KINDS: &[(Kind, u64, bool, Attributes)] = &[
    (
        Kind::Unit,
        0x11,
        true,
        // The compiler, the language, the main file, the directory, the
        // lines, and the code.
        &[
            (0x25, 0x08),
            (0x13, 0x05),
            at::NAME,
            (0x1b, 0x08),
            (0x10, 0x17),
            at::START,
            at::LENGTH,
        ],
    ),
    (
        Kind::Function,
        0x2e,
        true,
        // The last one says where its frame is.
        &[
            at::NAME,
            at::FILE,
            at::LINE,
            at::START,
            at::LENGTH,
            (0x40, 0x18),
        ],
    ),
    (
        Kind::Hidden,
        0x2e,
        false,
        &[at::NAME, at::START, at::LENGTH, at::HIDDEN],
    ),
    (
        Kind::Scalar,
        0x24,
        false,
        &[at::NAME, at::ENCODING, at::SIZE],
    ),
    (Kind::Address, 0x0f, false, &[at::SIZE, at::TYPE]),
    (Kind::AnyAddress, 0x0f, false, &[at::SIZE]),
    (Kind::Code, 0x0f, false, &[at::SIZE, at::TYPE]),
    (Kind::CodeType, 0x15, false, &[]),
    (Kind::Struct, 0x13, true, &[at::NAME, at::SIZE]),
    (Kind::Empty, 0x13, false, &[at::NAME, at::SIZE]),
    (Kind::Field, 0x0d, false, &[at::NAME, at::TYPE, at::OFFSET]),
    (Kind::Names, 0x04, true, &[at::NAME, at::SIZE]),
    (Kind::Name, 0x28, false, &[at::NAME, at::VALUE]),
    // The entry of the number of the variant.
    (Kind::Variants, 0x33, true, &[(0x15, 0x13)]),
    (Kind::Tag, 0x0d, false, &[at::NAME, at::TYPE, at::OFFSET]),
    (Kind::Variant, 0x19, true, &[(0x16, 0x0f)]),
    (Kind::Array, 0x01, true, &[at::TYPE]),
    (Kind::Length, 0x21, false, &[at::COUNT]),
    (
        Kind::Param,
        0x05,
        false,
        &[at::NAME, at::FILE, at::LINE, at::TYPE, at::PLACES],
    ),
    (
        Kind::Variable,
        0x34,
        false,
        &[at::NAME, at::FILE, at::LINE, at::TYPE, at::PLACES],
    ),
    (Kind::Block, 0x0b, true, &[at::RANGES]),
];

fn abbreviations() -> Debug {
    let mut out = Debug::new(".debug_abbrev");
    for (kind, tag, inside, attrs) in KINDS {
        out.uleb(*kind as u64);
        out.uleb(*tag);
        out.u8(*inside as u8);
        for (attr, form) in *attrs {
            out.uleb(*attr);
            out.uleb(*form);
        }
        out.u16(0);
    }
    out.u8(0);
    out
}

struct Entries<'c> {
    code: &'c Code,
    info: Debug,
    /// Where the entry of each type is.
    types: IndexVec<TypeId, u32>,
    /// The places in `info` for the position of a type.
    uses: Vec<(usize, TypeId)>,
    /// Lists of places, and of ranges.
    places: Debug,
    ranges: Debug,
}

pub(super) fn sections(code: &Code, lines: &mut Lines, here: &str) -> Vec<Debug> {
    let list = |name| {
        let mut out = Debug::new(name);
        let start = out.start();
        out.u16(5);
        out.u8(8); // the bytes of an address
        out.u8(0);
        out.u32(0); // no table of the lists
        (out, start)
    };
    let (places, places_start) = list(".debug_loclists");
    let (ranges, ranges_start) = list(".debug_rnglists");
    let mut e = Entries {
        code,
        info: Debug::new(".debug_info"),
        types: IndexVec::default(),
        uses: Vec::new(),
        places,
        ranges,
    };
    let start = e.info.start();
    e.info.u16(5);
    e.info.u8(1); // a compile unit
    e.info.u8(8); // the bytes of an address
    e.info.position(".debug_abbrev", 0); // its kinds
    e.open(Kind::Unit);
    e.info.text("tsootr");
    // C, the nearest language that debuggers know.
    e.info.u16(0x1d);
    let main = code.symbols.iter().find(|f| f.name == "main");
    let main = main.and_then(|f| f.span).map_or(0, |s| lines.of(s).0);
    let name = lines.names.get(main as usize).cloned();
    e.info.text(&name.unwrap_or_default());
    e.info.text(here);
    e.info.position(".debug_line", 0);
    e.info.address(Place::Text(0));
    e.info.u64(code.text.len() as u64);
    e.types();
    let mut next = 0;
    for f in &code.symbols {
        e.function(f, lines, &mut next);
    }
    e.info.u8(0);
    e.info.end(start);
    for (at, ty) in e.uses {
        e.info.bytes[at..at + 4].copy_from_slice(&e.types[ty].to_le_bytes());
    }
    e.places.end(places_start);
    e.ranges.end(ranges_start);
    vec![abbreviations(), e.info, e.places, e.ranges]
}

impl Entries<'_> {
    fn open(&mut self, k: Kind) {
        self.info.uleb(k as u64);
    }

    /// The end of what is inside an entry.
    fn close(&mut self) {
        self.info.u8(0);
    }

    fn here(&self) -> u32 {
        self.info.bytes.len() as u32
    }

    fn ty(&mut self, ty: TypeId) {
        self.uses.push((self.info.bytes.len(), ty));
        self.info.u32(0);
    }

    // ---- Types ------------------------------------------------------------------

    fn types(&mut self) {
        let code_type = self.here();
        self.open(Kind::CodeType);
        for t in self.code.types.iter() {
            let at = self.here();
            self.types.push(at);
            match &t.shape {
                Shape::Signed => self.scalar(&t.name, 5, t.size),
                Shape::Unsigned => self.scalar(&t.name, 7, t.size),
                Shape::Bool => self.scalar(&t.name, 2, t.size),
                Shape::Char => self.scalar(&t.name, 0x10, t.size),
                Shape::Float => self.scalar(&t.name, 4, t.size),
                Shape::Address(to) => {
                    self.open(to.map_or(Kind::AnyAddress, |_| Kind::Address));
                    self.info.uleb(t.size.into());
                    to.iter().for_each(|to| self.ty(*to));
                }
                Shape::Code => {
                    self.open(Kind::Code);
                    self.info.uleb(t.size.into());
                    self.info.u32(code_type);
                }
                Shape::Struct(all) => self.product(&t.name, t.size, all),
                Shape::Enum(tag, vs) => self.variants(&t.name, t.size, *tag, vs),
                Shape::Array(item, n) => {
                    self.open(Kind::Array);
                    self.ty(*item);
                    self.open(Kind::Length);
                    self.info.uleb(*n);
                    self.close();
                }
            }
        }
    }

    fn scalar(&mut self, name: &str, encoding: u8, size: u32) {
        self.open(Kind::Scalar);
        self.info.text(name);
        self.info.u8(encoding);
        self.info.uleb(size.into());
    }

    fn product(&mut self, name: &str, size: u32, fields: &[Field]) {
        let kind = if fields.is_empty() {
            Kind::Empty
        } else {
            Kind::Struct
        };
        self.open(kind);
        self.info.text(name);
        self.info.uleb(size.into());
        for f in fields {
            self.open(Kind::Field);
            self.info.text(&f.name);
            self.ty(f.ty);
            self.info.uleb(f.at.into());
        }
        if kind == Kind::Struct {
            self.close();
        }
    }

    /// An enum whose number of the variant has the size `tag_size`.
    fn variants(&mut self, name: &str, size: u32, tag_size: u32, all: &[(String, Vec<Field>)]) {
        // The names of the variants: all there is to an enum without fields.
        let tag = self.here();
        self.open(Kind::Names);
        self.info.text(name);
        self.info.uleb(tag_size.into());
        for (n, (name, _)) in all.iter().enumerate() {
            self.open(Kind::Name);
            self.info.text(name);
            self.info.uleb(n as u64);
        }
        self.close();
        if all.iter().all(|v| v.1.is_empty()) {
            return;
        }
        // Each variant is a struct of its own.
        let structs: Vec<u32> = all
            .iter()
            .map(|(name, fields)| {
                let at = self.here();
                self.product(name, size, fields);
                at
            })
            .collect();
        // Moves the type to its own entry.
        if let Some(last) = self.types.iter_mut().last() {
            *last = self.info.bytes.len() as u32;
        }
        self.open(Kind::Struct);
        self.info.text(name);
        self.info.uleb(size.into());
        self.open(Kind::Variants);
        let tag_at = self.here() + 4;
        self.info.u32(tag_at);
        self.open(Kind::Tag);
        self.info.text("tag");
        self.info.u32(tag);
        self.info.uleb(0);
        for (n, ((name, _), at)) in all.iter().zip(structs).enumerate() {
            self.open(Kind::Variant);
            self.info.uleb(n as u64);
            self.open(Kind::Field);
            self.info.text(name);
            self.info.u32(at);
            self.info.uleb(0);
            self.close();
        }
        self.close();
        self.close();
    }

    // ---- Functions --------------------------------------------------------------

    fn function(&mut self, f: &Function, lines: &mut Lines, next: &mut usize) {
        let Some(span) = f.span else {
            self.open(Kind::Hidden);
            self.info.text(&f.name);
            self.info.address(Place::Text(f.start));
            self.info.u64(f.size as u64);
            return;
        };
        let (file, line) = lines.of(span);
        self.open(Kind::Function);
        self.info.text(&f.name);
        self.info.uleb(file);
        self.info.uleb(line as u64);
        self.info.address(Place::Text(f.start));
        self.info.u64(f.size as u64);
        // The frame is where `rbp` points.
        self.info.uleb(1);
        self.info.u8(0x56);
        self.variables(f, lines, next);
        self.close();
    }

    fn variables(&mut self, f: &Function, lines: &mut Lines, next: &mut usize) {
        let end = f.start + f.size;
        let places = &self.code.places;
        while places.get(*next).is_some_and(|p| p.0 < f.start) {
            *next += 1;
        }
        // Two variables with one name never have a value at the same time.
        // A debugger looks for a name from the inside out, so these are in
        // blocks of their own, one for each set of them.
        let twice = |v: &Var| !v.param && f.vars.iter().filter(|o| o.0.name == v.name).count() > 1;
        let twice: Vec<bool> = f.vars.iter().map(|v| twice(&v.0)).collect();
        let mut ranges: Vec<Vec<Range<usize>>> = vec![Vec::new(); f.vars.len()];
        let mut sets: Vec<(Vec<u32>, Vec<Range<usize>>)> = Vec::new();
        let mut known: FastMap<Vec<u32>, usize> = FastMap::default();
        while let Some((at, origin)) = places.get(*next).filter(|p| p.0 < end) {
            *next += 1;
            let Some(origin) = origin else { continue };
            let to = places.get(*next).map_or(end, |p| p.0.min(end));
            for v in origin.vars.iter() {
                extend(&mut ranges[*v as usize], *at..to);
            }
            let set = origin.vars.iter().copied();
            let set: Vec<u32> = set.filter(|v| twice[*v as usize]).collect();
            if !set.is_empty() {
                let n = *known.entry(set.clone()).or_insert_with(|| {
                    sets.push((set, Vec::new()));
                    sets.len() - 1
                });
                extend(&mut sets[n].1, *at..to);
            }
        }
        let mut lists = vec![None; f.vars.len()];
        for (n, (_, way)) in f.vars.iter().enumerate() {
            lists[n] = self.places_of(&ranges[n], way.as_deref());
        }
        for (n, (v, _)) in f.vars.iter().enumerate().filter(|v| !twice[v.0]) {
            if let Some(at) = lists[n] {
                self.variable(v, at, lines);
            }
        }
        for (set, ranges) in sets {
            let at = self.ranges.bytes.len() as u32;
            for r in ranges {
                self.ranges.u8(4);
                self.ranges.uleb(r.start as u64);
                self.ranges.uleb(r.end as u64);
            }
            self.ranges.u8(0);
            self.open(Kind::Block);
            self.info.position(".debug_rnglists", at);
            for n in set {
                if let Some(at) = lists[n as usize] {
                    self.variable(&f.vars[n as usize].0, at, lines);
                }
            }
            self.close();
        }
    }

    fn variable(&mut self, v: &Var, at: u32, lines: &mut Lines) {
        let (file, line) = lines.of(v.span);
        self.open(if v.param { Kind::Param } else { Kind::Variable });
        self.info.text(&v.name);
        self.info.uleb(file);
        self.info.uleb(line as u64);
        self.ty(v.ty);
        self.info.position(".debug_loclists", at);
    }

    /// Writes the list that says where a variable is, for each part of the
    /// code, and gives its position. `None` if it never has a value.
    fn places_of(&mut self, ranges: &[Range<usize>], way: Option<&[Find]>) -> Option<u32> {
        if ranges.is_empty() {
            return None;
        }
        let out = &mut self.places;
        let at = out.bytes.len() as u32;
        if let Some(way) = way {
            let way = expression(way);
            for r in ranges {
                out.u8(4);
                out.uleb(r.start as u64);
                out.uleb(r.end as u64);
                out.uleb(way.len() as u64);
                out.bytes.extend(&way);
            }
        }
        out.u8(0);
        Some(at)
    }
}

/// Adds a range that starts at or after the end of the last one.
fn extend(all: &mut Vec<Range<usize>>, r: Range<usize>) {
    match all.last_mut() {
        Some(last) if last.end == r.start => last.end = r.end,
        _ if r.is_empty() => {}
        _ => all.push(r),
    }
}

/// The steps to an address, for the machine with a stack of the format.
fn expression(way: &[Find]) -> Vec<u8> {
    let mut out = Debug::default();
    let frame = |out: &mut Debug, n: i32| {
        out.u8(0x91);
        out.sleb(n.into());
    };
    for step in way {
        match *step {
            Find::Frame(n) => frame(&mut out, n),
            Find::Load => out.u8(6),
            Find::Add(n) if n >= 0 => {
                out.u8(0x23);
                out.uleb(n as u64);
            }
            Find::Add(n) => {
                out.u8(0x11);
                out.sleb(n.into());
                out.u8(0x22);
            }
            Find::Item(n, size) => {
                frame(&mut out, n);
                out.u8(6);
                out.u8(0x10);
                out.uleb(size.into());
                out.bytes.extend([0x1e, 0x22]);
            }
        }
    }
    out.bytes
}
