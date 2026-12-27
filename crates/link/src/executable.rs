//! An executable. Nothing is loaded beside it, unless it calls C: then the
//! system's loader brings the libraries, and fills in the addresses of their
//! functions (`docs/internals/specs/lir.md`, calling C).

use crate::dwarf::Debug;
use crate::elf::{self, HEADER, Out, SEGMENT, Section};
use cg_fast::{Code, Place};
use resolve::manifest::Image;
use std::ops::Range;

/// The C library of the system.
const C_LIBRARY: &str = "libc.so.6";

/// Where the file starts in memory.
const BASE: u64 = 0x40_0000;
const PAGE: u64 = 0x1000;
/// The bits of an address below 2 GiB, or of its distance from the start of
/// the highest 2 GiB.
const SHORT: u32 = 0x7fff_ffff;
/// The kind of a segment that is part of the memory.
const LOAD: u32 = 1;
/// The segments of every program, and what one with C has beside them.
const SEGMENTS: usize = 4;
const MORE: usize = 3;
const INTERPRETER: u32 = 3;
const DYNAMIC: u32 = 2;

/// An entry in the table of segments. `moved` is added to the address for the
/// place where a loader puts it.
#[expect(
    clippy::too_many_arguments,
    reason = "these are the fields of an entry"
)]
fn segment(
    out: &mut Out,
    kind: u32,
    flags: u32,
    offset: u64,
    addr: u64,
    size: u64,
    align: u64,
    moved: u64,
) {
    out.u32(kind);
    out.u32(flags);
    out.u64(offset);
    out.u64(addr);
    out.u64(addr.wrapping_add(moved));
    // Memory that starts with zeros isn't in the file.
    let zeros = kind == LOAD && flags & 2 != 0 && offset == 0;
    out.u64(if zeros { 0 } else { size });
    out.u64(size);
    out.u64(align);
}

/// The bytes of the executable file.
pub fn executable(code: &Code) -> Vec<u8> {
    with_debug(code, &[])
}

/// The bytes of the executable file, with these sections for a debugger. The
/// system doesn't load them.
pub fn with_debug(code: &Code, debug: &[Debug]) -> Vec<u8> {
    file(code, debug, BASE, 0)
}

/// The same for a program without an operating system.
pub fn at_image(code: &Code, debug: &[Debug], image: &Image) -> Vec<u8> {
    let moved = image.load_address.wrapping_sub(image.address);
    file(code, debug, image.address, moved)
}

/// More than a program of this size takes up in memory, with its headers and
/// the ends of its pages.
pub fn size_in_memory(code: &Code) -> u64 {
    (code.text.len() + code.data.len() + code.zeros) as u64 + 5 * PAGE
}

/// The file of a program that begins at `base` in memory.
fn file(code: &Code, debug: &[Debug], base: u64, moved: u64) -> Vec<u8> {
    let with_c = !code.imports.is_empty();
    let segments = SEGMENTS + if with_c { MORE } else { 0 };
    let text = (HEADER + segments * SEGMENT).next_multiple_of(16);
    let data = (text + code.text.len()).next_multiple_of(16);
    let text_addr = base + text as u64;
    // On a page of its own, because it can't be run. The system needs the
    // same position within the page in the file and in memory.
    let data_addr = base + PAGE + data as u64;

    let data_end = data_addr + code.data.len() as u64;
    // What the loader reads and writes has whole pages of its own.
    let loaded_addr = data_end.next_multiple_of(PAGE);
    let loaded = with_c.then(|| Loaded::new(code, loaded_addr));
    let loaded_size = loaded.as_ref().map_or(0, |l| l.bytes.len());
    let zeros_addr = (loaded_addr + loaded_size as u64).next_multiple_of(PAGE);
    let address = |p: Place| match p {
        Place::Text(n) => text_addr + n as u64,
        Place::Data(n) => data_addr + n as u64,
        Place::Zeros(n) => zeros_addr + n as u64,
        Place::Import(n) => loaded_addr + loaded.as_ref().map_or(0, |l| l.table + 8 * n) as u64,
    };

    let mut out = elf::header(2, text_addr + code.entry as u64, segments);
    // Readable is 4, writable 2, and executable 1.
    let end = (text + code.text.len()) as u64;
    let loaded_at = (data + code.data.len()).next_multiple_of(PAGE as usize);
    let part = |r: &Range<usize>| {
        let (at, addr) = (loaded_at + r.start, loaded_addr + r.start as u64);
        (at as u64, addr, r.len() as u64)
    };
    if let Some(l) = &loaded {
        // It has to be the first one.
        let (at, addr, size) = part(&l.interpreter);
        segment(&mut out, INTERPRETER, 4, at, addr, size, 1, moved);
    }
    segment(&mut out, LOAD, 5, 0, base, end, PAGE, moved);
    segment(
        &mut out,
        LOAD,
        4,
        data as u64,
        data_addr,
        code.data.len() as u64,
        PAGE,
        moved,
    );
    if let Some(l) = &loaded {
        let (at, addr, size) = part(&(0..l.bytes.len()));
        segment(&mut out, LOAD, 6, at, addr, size, PAGE, moved);
    }
    let kind = if code.zeros > 0 { LOAD } else { 0 };
    segment(
        &mut out,
        kind,
        6,
        0,
        zeros_addr,
        code.zeros as u64,
        PAGE,
        moved,
    );
    if let Some(l) = &loaded {
        let (at, addr, size) = part(&l.dynamic);
        segment(&mut out, DYNAMIC, 6, at, addr, size, 8, moved);
    }
    // The stack can't be run.
    segment(&mut out, 0x6474_e551, 6, 0, 0, 0, 16, moved);

    out.0.resize(text, 0);
    out.0.extend(&code.text);
    for (at, to) in &code.text_uses {
        let here = text_addr + *at as u64 + 4;
        let distance = address(*to).wrapping_sub(here) as i32;
        out.0[text + at..text + at + 4].copy_from_slice(&distance.to_le_bytes());
    }
    out.0.resize(data, 0);
    out.0.extend(&code.data);
    for (at, to) in &code.data_uses {
        out.0[data + at..data + at + 8].copy_from_slice(&address(*to).to_le_bytes());
    }

    for (at, to) in &code.short_uses {
        let bytes = &mut out.0[data + at..data + at + 4];
        for (b, a) in bytes
            .iter_mut()
            .zip((address(*to) as u32 & SHORT).to_le_bytes())
        {
            *b |= a;
        }
    }

    let mut sections = vec![
        Section::default(),
        Section {
            flags: 6,
            addr: text_addr,
            align: 16,
            ..Section::new(".text", text, code.text.len())
        },
        Section {
            flags: 2,
            addr: data_addr,
            align: 16,
            ..Section::new(".rodata", data, code.data.len())
        },
    ];
    if let Some(l) = &loaded {
        out.0.resize(loaded_at, 0);
        out.0.extend(&l.bytes);
        l.sections(&mut sections, loaded_at, loaded_addr);
    }
    let first = sections.len();
    elf::debug_sections(&mut out, &mut sections, debug);
    for (d, s) in debug.iter().zip(&sections[first..]) {
        for (at, to) in &d.uses {
            let bytes = address(*to).to_le_bytes();
            out.0[s.offset + at..s.offset + at + 8].copy_from_slice(&bytes);
        }
    }
    elf::symbols(&mut out, &mut sections, code, text_addr, &[], &[]);
    elf::finish(out, sections)
}

/// What the loader needs, in the order of the memory.
struct Loaded {
    bytes: Vec<u8>,
    /// The path of the loader.
    interpreter: Range<usize>,
    /// The functions that the program needs, and their names.
    symbols: Range<usize>,
    names: Range<usize>,
    /// How to find a function of the program itself, which has none.
    hash: Range<usize>,
    /// Where the loader writes the addresses.
    uses: Range<usize>,
    dynamic: Range<usize>,
    /// The table of the addresses.
    table: usize,
}

impl Loaded {
    fn new(code: &Code, addr: u64) -> Loaded {
        let mut out = Out::default();
        out.0.extend(b"/lib64/ld-linux-x86-64.so.2\0");
        let interpreter = 0..out.0.len();
        let mut names = vec![0];
        let mut name = |text: &str| {
            let at = names.len();
            names.extend(text.bytes().chain([0]));
            at
        };

        out.align(8);
        let start = out.0.len();
        out.0.extend([0; 24]);
        for i in &code.imports {
            out.u32(name(i) as u32);
            // A function that every file sees, and that this one doesn't have.
            out.0.extend([0x12, 0]);
            out.u16(0);
            out.u64(0);
            out.u64(0);
        }
        let symbols = start..out.0.len();
        let libs = code.libs.iter().map(String::as_str);
        let mut needed: Vec<_> = libs.collect();
        // Last, so that a library can have its own version of a function.
        if !needed.contains(&C_LIBRARY) {
            needed.push(C_LIBRARY);
        }
        let needed: Vec<_> = needed.into_iter().map(name).collect();
        let start = out.0.len();
        out.0.extend(&names);
        let names = start..out.0.len();

        out.align(8);
        let start = out.0.len();
        let count = code.imports.len() as u32 + 1;
        // One list, which is empty.
        for n in [1, count, 0] {
            out.u32(n);
        }
        (0..count).for_each(|_| out.u32(0));
        let hash = start..out.0.len();

        out.align(8);
        let start = out.0.len();
        let uses = start..start + code.imports.len() * 24;
        // Two numbers each, and the last one is 0.
        let dynamic = uses.end..uses.end + (needed.len() + 11) * 16;
        let table = dynamic.end;
        for n in 0..code.imports.len() {
            out.u64(addr + (table + 8 * n) as u64);
            // The address of the symbol.
            out.u64((n as u64 + 1) << 32 | 6);
            out.u64(0);
        }
        let at = |r: &Range<usize>| addr + r.start as u64;
        let mut entries: Vec<(u64, u64)> = needed.iter().map(|n| (1, *n as u64)).collect();
        entries.extend([
            (4, at(&hash)),
            (5, at(&names)),
            (6, at(&symbols)),
            (10, names.len() as u64),
            (11, 24),
            (7, at(&uses)),
            (8, uses.len() as u64),
            (9, 24),
            // The loader finds every function before the program starts.
            (30, 8),
            // For a debugger.
            (21, 0),
            (0, 0),
        ]);
        for (tag, value) in entries {
            out.u64(tag);
            out.u64(value);
        }
        debug_assert_eq!(out.0.len(), table);
        let end = (table + 8 * code.imports.len()).next_multiple_of(PAGE as usize);
        out.0.resize(end, 0);
        Loaded {
            bytes: out.0,
            interpreter,
            symbols,
            names,
            hash,
            uses,
            dynamic,
            table,
        }
    }

    /// Adds the sections, which only tools look at.
    fn sections(&self, all: &mut Vec<Section>, offset: usize, addr: u64) {
        let symbols = all.len() as u32 + 1;
        let table = self.table..self.bytes.len();
        let parts = [
            (".interp", 1, 2, &self.interpreter, 0, 0),
            (".dynsym", 11, 2, &self.symbols, symbols + 1, 24),
            (".dynstr", 3, 2, &self.names, 0, 0),
            (".hash", 5, 2, &self.hash, symbols, 4),
            (".rela.dyn", 4, 2, &self.uses, symbols, 24),
            (".dynamic", 6, 3, &self.dynamic, symbols + 1, 16),
            (".got", 1, 3, &table, 0, 8),
        ];
        for (name, kind, flags, part, link, entry) in parts {
            all.push(Section {
                kind,
                flags,
                addr: addr + part.start as u64,
                link,
                // The first symbol that other files see.
                info: (kind == 11) as u32,
                align: if entry == 0 { 1 } else { 8 },
                entry,
                ..Section::new(name, offset + part.start, part.len())
            });
        }
    }
}
