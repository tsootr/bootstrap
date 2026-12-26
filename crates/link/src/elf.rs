//! What every ELF file has: a header, sections, and the names of functions.

use crate::dwarf::Debug;
use cg_fast::Code;
use std::rc::Rc;

pub const HEADER: usize = 64;
/// The size of an entry in the table of segments.
pub const SEGMENT: usize = 56;

/// A section, which tells tools what a part of the file is.
#[derive(Default)]
pub struct Section {
    pub name: String,
    pub kind: u32,
    pub flags: u64,
    pub addr: u64,
    pub offset: usize,
    pub size: usize,
    pub link: u32,
    pub info: u32,
    pub align: u64,
    pub entry: u64,
}

impl Section {
    pub fn new(name: &str, offset: usize, size: usize) -> Section {
        Section {
            name: name.into(),
            // Bytes that only the program knows.
            kind: 1,
            offset,
            size,
            align: 1,
            ..Section::default()
        }
    }
}

#[derive(Default)]
pub struct Out(pub Vec<u8>);

impl Out {
    pub fn u16(&mut self, n: u16) {
        self.0.extend(n.to_le_bytes());
    }

    pub fn u32(&mut self, n: u32) {
        self.0.extend(n.to_le_bytes());
    }

    pub fn u64(&mut self, n: u64) {
        self.0.extend(n.to_le_bytes());
    }

    pub fn align(&mut self, n: usize) {
        self.0.resize(self.0.len().next_multiple_of(n), 0);
    }
}

/// The start of the file. `kind` is 1 for an object file, and 2 for an
/// executable, which has a table of segments after the header.
pub fn header(kind: u16, entry: u64, segments: usize) -> Out {
    let mut out = Out::default();
    out.0.extend(b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0");
    out.u16(kind);
    out.u16(62); // for x86-64
    out.u32(1);
    out.u64(entry);
    out.u64(if segments > 0 { HEADER as u64 } else { 0 });
    out.u64(0); // the table of sections, written by `finish`
    out.u32(0);
    out.u16(HEADER as u16);
    out.u16(if segments > 0 { SEGMENT as u16 } else { 0 });
    out.u16(segments as u16);
    out.u16(64);
    out.u16(0);
    out.u16(0);
    out
}

/// Writes the sections of the debugger, without the places that need an
/// address.
pub fn debug_sections(out: &mut Out, sections: &mut Vec<Section>, debug: &[Debug]) {
    for d in debug {
        out.align(8);
        sections.push(Section::new(d.name, out.0.len(), d.bytes.len()));
        out.0.extend(&d.bytes);
    }
}

/// Writes the table of symbols: `local` ones for the start of sections, then
/// the functions. `addr` is added to the place of each function, which is in
/// section 1. Only `_start` has a meaning for other files. `missing` are the
/// names of functions that other files have.
pub fn symbols(
    out: &mut Out,
    sections: &mut Vec<Section>,
    code: &Code,
    addr: u64,
    local: &[u16],
    missing: &[Rc<str>],
) {
    out.align(8);
    let start = out.0.len();
    let mut names = vec![0];
    out.0.extend([0; 24]);
    for section in local {
        out.u32(0);
        out.0.extend([0x03, 0]);
        out.u16(*section);
        out.u64(0);
        out.u64(0);
    }
    let first = |f: &&cg_fast::Function| f.name == "_start";
    let others = code.symbols.iter().filter(|f| !first(f));
    let all: Vec<_> = others.chain(code.symbols.iter().filter(first)).collect();
    for f in &all {
        out.u32(names.len() as u32);
        names.extend(f.name.bytes().chain([0]));
        // A function, which is global or local.
        out.0.extend([if first(f) { 0x12 } else { 0x02 }, 0]);
        out.u16(1);
        out.u64(addr + f.start as u64);
        out.u64(f.size as u64);
    }
    for name in missing {
        out.u32(names.len() as u32);
        names.extend(name.bytes().chain([0]));
        out.0.extend([0x10, 0]);
        out.u16(0);
        out.u64(0);
        out.u64(0);
    }
    let strings = out.0.len();
    out.0.extend(&names);
    let globals = all.iter().filter(|f| first(f)).count();
    sections.push(Section {
        kind: 2,
        link: sections.len() as u32 + 1,
        // Where the global ones start.
        info: (1 + local.len() + all.len() - globals) as u32,
        align: 8,
        entry: 24,
        ..Section::new(".symtab", start, strings - start)
    });
    sections.push(Section {
        kind: 3,
        ..Section::new(".strtab", strings, names.len())
    });
}

/// Writes the names and the table of the sections, and says in the header
/// where they are.
pub fn finish(mut out: Out, mut sections: Vec<Section>) -> Vec<u8> {
    let start = out.0.len();
    sections.push(Section {
        kind: 3,
        ..Section::new(".shstrtab", start, 0)
    });
    let mut names = Vec::new();
    for s in &sections {
        names.push((out.0.len() - start) as u32);
        out.0.extend(s.name.bytes().chain([0]));
    }
    if let Some(s) = sections.last_mut() {
        s.size = out.0.len() - start;
    }
    out.align(8);
    let table = out.0.len() as u64;
    for (s, name) in sections.iter().zip(names) {
        out.u32(name);
        out.u32(s.kind);
        out.u64(s.flags);
        out.u64(s.addr);
        out.u64(s.offset as u64);
        out.u64(s.size as u64);
        out.u32(s.link);
        out.u32(s.info);
        out.u64(s.align);
        out.u64(s.entry);
    }
    let count = sections.len() as u16;
    out.0[40..48].copy_from_slice(&table.to_le_bytes());
    out.0[60..62].copy_from_slice(&count.to_le_bytes());
    out.0[62..64].copy_from_slice(&(count - 1).to_le_bytes());
    out.0
}
