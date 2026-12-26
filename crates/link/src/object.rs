//! An object file, which a linker such as `ld` turns into an executable.
//! Every place that needs an address is listed for it.

use crate::dwarf::Debug;
use crate::elf::{self, Out, Section};
use cg_fast::{Code, Place};

/// The kinds of places that need an address: 64 bits, the distance from the
/// place, and 32 bits without a sign.
const WHOLE: u32 = 1;
const DISTANCE: u32 = 2;
const SHORT: u32 = 10;
/// The distance to where the linker puts the address of a symbol.
const TABLE: u32 = 9;

/// The sections that addresses are in, in the order of their symbols, which
/// start at 1.
const TEXT: u16 = 1;
const DATA: u16 = 2;
const ZEROS: u16 = 3;
/// The sections before those of the debugger.
const FIRST: usize = 5;

/// The symbol of the section of a place, and the offset in it.
fn symbol(p: Place) -> (u32, i64) {
    let (section, n) = match p {
        Place::Text(n) => (TEXT, n),
        Place::Data(n) => (DATA, n),
        Place::Zeros(n) => (ZEROS, n),
        Place::Import(_) => unreachable!("only code uses C functions"),
    };
    (section.into(), n as i64)
}

/// A place that needs an address: where it is, of which kind, the symbol, and
/// what is added to it.
type Use = (usize, u32, u32, i64);

/// The bytes of the object file, with these sections for a debugger.
pub fn object(code: &Code, debug: &[Debug]) -> Vec<u8> {
    let mut out = elf::header(1, 0, 0);
    out.align(16);
    let text = out.0.len();
    out.0.extend(&code.text);
    out.align(16);
    let data = out.0.len();
    out.0.extend(&code.data);
    if let Some(at) = code.names {
        // The linker finds the addresses, and puts them where it likes.
        out.0[data + at..data + at + 8].fill(0);
    }
    let mut sections = vec![
        Section::default(),
        Section {
            flags: 6,
            align: 16,
            ..Section::new(".text", text, code.text.len())
        },
        Section {
            flags: 2,
            align: 16,
            ..Section::new(".rodata", data, code.data.len())
        },
        Section {
            kind: 8,
            flags: 3,
            align: 4096,
            ..Section::new(".bss", out.0.len(), code.zeros)
        },
        // The stack can't be run.
        Section::new(".note.GNU-stack", out.0.len(), 0),
    ];
    debug_assert_eq!(sections.len(), FIRST);
    elf::debug_sections(&mut out, &mut sections, debug);

    let mut text_uses = Vec::new();
    // The symbols of C functions come last.
    let imports = 1 + 3 + debug.len() + code.symbols.len();
    for (at, to) in &code.text_uses {
        if let Place::Import(n) = to {
            text_uses.push((*at, TABLE, (imports + n) as u32, -4));
            continue;
        }
        let (symbol, n) = symbol(*to);
        // The distance counts from the end of the place.
        text_uses.push((*at, DISTANCE, symbol, n - 4));
    }
    let mut data_uses = Vec::new();
    for (at, to) in &code.data_uses {
        let (symbol, n) = symbol(*to);
        data_uses.push((*at, WHOLE, symbol, n));
    }
    for (at, to) in &code.short_uses {
        let (symbol, n) = symbol(*to);
        data_uses.push((*at, SHORT, symbol, n + number(&code.data, *at)));
    }
    let mut all = vec![(TEXT, text_uses), (DATA, data_uses)];
    // Symbols 1 to 3, and one for each section of the debugger.
    let mut local = vec![TEXT, DATA, ZEROS];
    local.extend((0..debug.len()).map(|n| (FIRST + n) as u16));
    for (n, d) in debug.iter().enumerate() {
        let mut uses = Vec::new();
        for (at, to) in &d.uses {
            let (symbol, n) = symbol(*to);
            uses.push((*at, WHOLE, symbol, n));
        }
        for (at, name) in &d.positions {
            let to = debug.iter().position(|d| d.name == *name);
            let symbol = 4 + to.unwrap_or_else(|| unreachable!("no section {name}")) as u32;
            uses.push((*at, SHORT, symbol, number(&d.bytes, *at)));
        }
        all.push(((FIRST + n) as u16, uses));
    }

    // The table of symbols comes after the lists that refer to it.
    all.retain(|u| !u.1.is_empty());
    let table = sections.len() + all.len();
    for (section, uses) in all {
        list(&mut out, &mut sections, (section, table), &uses);
    }
    elf::symbols(&mut out, &mut sections, code, 0, &local, &code.imports);
    elf::finish(out, sections)
}

/// The four bytes at `at`.
fn number(bytes: &[u8], at: usize) -> i64 {
    let mut n = [0; 4];
    n.copy_from_slice(&bytes[at..at + 4]);
    u32::from_le_bytes(n).into()
}

/// Writes the places of a section that need an address. `to` is the section,
/// and the one with the symbols.
fn list(out: &mut Out, all: &mut Vec<Section>, to: (u16, usize), uses: &[Use]) {
    out.align(8);
    let name = format!(".rela{}", all[to.0 as usize].name);
    let start = out.0.len();
    for (at, kind, symbol, more) in uses {
        out.u64(*at as u64);
        out.u32(*kind);
        out.u32(*symbol);
        out.u64(*more as u64);
    }
    all.push(Section {
        kind: 4,
        // Its information is the number of a section.
        flags: 0x40,
        link: to.1 as u32,
        info: to.0.into(),
        align: 8,
        entry: 24,
        ..Section::new(&name, start, out.0.len() - start)
    });
}
