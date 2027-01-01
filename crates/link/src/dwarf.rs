//! What a debugger needs to know, in the format DWARF 5: which code belongs
//! to which line, the functions with their variables, and how to find the caller
//! of a function at each instruction (`docs/internals/specs/lir.md`,
//! debuggers).

mod entries;

use base::hash::FastMap;
use base::source::{FileId, SourceMap, Span};
use cg_fast::{Code, Function, Place};
use comptime::Machine;
use db::Db;

/// A section that isn't loaded.
#[derive(Clone, Debug, Default)]
pub struct Debug {
    pub name: &'static str,
    pub bytes: Vec<u8>,
    /// Places in `bytes` that need an address: eight bytes each.
    pub uses: Vec<(usize, Place)>,
    /// Places in `bytes` with a position in the section of this name: four
    /// bytes each. Another linker puts the sections of several files together.
    pub positions: Vec<(usize, &'static str)>,
}

impl Debug {
    fn new(name: &'static str) -> Debug {
        Debug {
            name,
            ..Debug::default()
        }
    }

    fn u8(&mut self, n: u8) {
        self.bytes.push(n);
    }

    fn u16(&mut self, n: u16) {
        self.bytes.extend(n.to_le_bytes());
    }

    fn u32(&mut self, n: u32) {
        self.bytes.extend(n.to_le_bytes());
    }

    fn u64(&mut self, n: u64) {
        self.bytes.extend(n.to_le_bytes());
    }

    /// A whole number in as few groups of seven bits as it needs.
    fn uleb(&mut self, mut n: u64) {
        while n >= 128 {
            self.u8(n as u8 | 128);
            n >>= 7;
        }
        self.u8(n as u8);
    }

    fn sleb(&mut self, mut n: i64) {
        while !(-64..64).contains(&n) {
            self.u8(n as u8 | 128);
            n >>= 7;
        }
        self.u8(n as u8 & 127);
    }

    fn text(&mut self, s: &str) {
        self.bytes.extend(s.bytes().filter(|b| *b != 0));
        self.u8(0);
    }

    fn address(&mut self, to: Place) {
        self.uses.push((self.bytes.len(), to));
        self.u64(0);
    }

    /// The position `n` in another section.
    fn position(&mut self, section: &'static str, n: u32) {
        self.positions.push((self.bytes.len(), section));
        self.u32(n);
    }

    /// Starts a part that begins with its length; [`end`](Self::end) writes
    /// the length.
    fn start(&mut self) -> usize {
        self.u32(0);
        self.bytes.len()
    }

    fn end(&mut self, start: usize) {
        let size = (self.bytes.len() - start) as u32;
        self.bytes[start - 4..start].copy_from_slice(&size.to_le_bytes());
    }
}

/// The files and lines of the places in the source.
struct Lines<'a> {
    db: &'a Db,
    sources: &'a SourceMap,
    /// The number of each file, in the order of `names`.
    files: FastMap<FileId, u64>,
    names: Vec<String>,
    known: FastMap<Span, (u64, u32)>,
}

impl Lines<'_> {
    /// The number of the file and the line. The code that a derive gave is
    /// where the derive is.
    fn of(&mut self, span: Span) -> (u64, u32) {
        if let Some(l) = self.known.get(&span) {
            return *l;
        }
        let at = resolve::generated::origin(self.db, span);
        let file = self.sources.file(at.file);
        let next = self.names.len() as u64;
        let number = *self.files.entry(at.file).or_insert(next);
        if number == next {
            self.names.push(file.path.clone());
        }
        // What belongs to a whole block is what happens when it ends.
        let text = &file.text[at.lo as usize..at.hi as usize];
        let place = match text.starts_with('{') && text.ends_with('}') {
            true => at.hi - 1,
            false => at.lo,
        };
        let l = (number, file.line_col(place).line);
        self.known.insert(span, l);
        l
    }
}

/// The sections for a debugger.
pub fn sections(m: &Machine<'_>, code: &Code) -> Vec<Debug> {
    let Some(sources) = m.sources else {
        return Vec::new();
    };
    let mut lines = Lines {
        db: m.db,
        sources,
        files: FastMap::default(),
        names: Vec::new(),
        known: FastMap::default(),
    };
    // Not where the package is on this computer: the same source gives the
    // same program everywhere.
    let here = "";
    let mut all = entries::sections(code, &mut lines, here);
    all.push(line_table(code, &mut lines, here));
    all.push(frames(code));
    all.push(script());
    all
}

/// The script in Python that shows strings, lists and variants as Tsootr writes
/// them. `gdb` runs it when it opens the program, if the user allows that.
fn script() -> Debug {
    let mut out = Debug::new(".debug_gdb_scripts");
    // A script in Python, with its name in the first line.
    out.u8(4);
    out.text(concat!("tsootr\n", include_str!("dwarf/show.py")));
    out
}

// ---- Lines ----------------------------------------------------------------------

/// The steps in lines that one byte can take, and its first number.
const LINE_BASE: i64 = -5;
const LINE_RANGE: i64 = 14;
const OPCODE_BASE: i64 = 13;

/// One step of the table: from this address on, the code has this line.
struct Row {
    at: usize,
    file: u64,
    line: u32,
    /// The parameters of the function are in their places.
    body: bool,
}

/// The rows of the function `f`, and its end.
fn rows(code: &Code, f: &Function, lines: &mut Lines, next: &mut usize) -> Vec<Row> {
    let mut out: Vec<Row> = Vec::new();
    let end = f.start + f.size;
    let Some(span) = f.span else {
        return out;
    };
    let whole = lines.of(span);
    let body = f.start + f.body;
    let mut seen = false;
    while let Some((at, span)) = code.places.get(*next).filter(|p| p.0 < end) {
        *next += 1;
        if *at < f.start {
            continue;
        }
        let first = *at >= body && !seen;
        seen |= first;
        // Everything before the body belongs to the declaration.
        let (file, line) = match span {
            _ if *at < body => whole,
            Some(s) => lines.of(s.span),
            None => (whole.0, 0),
        };
        let same = |r: &Row| (r.file, r.line) == (file, line);
        if first || !out.last().is_some_and(same) {
            out.push(Row {
                at: *at,
                file,
                line,
                body: first,
            });
        }
    }
    out
}

fn line_table(code: &Code, lines: &mut Lines, here: &str) -> Debug {
    let mut program = Debug::new(".debug_line");
    let mut next = 0;
    for f in &code.symbols {
        let rows = rows(code, f, lines, &mut next);
        let Some(first) = rows.first() else { continue };
        // Goes to an address, with an operation that has its length first.
        program.u8(0);
        program.uleb(9);
        program.u8(2);
        program.address(Place::Text(first.at));
        let (mut at, mut file, mut line) = (first.at, 1, 1i64);
        for r in &rows {
            if r.file != file {
                program.u8(4);
                program.uleb(r.file);
                file = r.file;
            }
            if r.body {
                program.u8(10);
            }
            let (by, step) = (r.line as i64 - line, (r.at - at) as i64);
            let short = LINE_BASE..LINE_BASE + LINE_RANGE;
            let both = (by - LINE_BASE) + LINE_RANGE * step + OPCODE_BASE;
            if short.contains(&by) && both < 256 {
                program.u8(both as u8);
            } else {
                program.u8(3);
                program.sleb(by);
                program.u8(2);
                program.uleb(step as u64);
                program.u8(1);
            }
            (at, line) = (r.at, r.line as i64);
        }
        program.u8(2);
        program.uleb((f.start + f.size - at) as u64);
        program.bytes.extend([0, 1, 1]);
    }

    let mut out = Debug::new(".debug_line");
    let start = out.start();
    out.u16(5);
    out.u8(8); // the bytes of an address
    out.u8(0);
    let header = out.start();
    out.u8(1); // the smallest step in the code
    out.u8(1);
    out.u8(1); // each row is a place to stop
    out.u8(LINE_BASE as i8 as u8);
    out.u8(LINE_RANGE as u8);
    out.u8(OPCODE_BASE as u8);
    // How many operands each of the common operations has.
    out.bytes.extend([0, 1, 1, 1, 1, 0, 0, 0, 1, 0, 0, 1]);
    // Directories: only a path, written here.
    out.u8(1);
    out.uleb(1);
    out.uleb(0x08);
    out.uleb(1);
    out.text(here);
    // Files: a path, and the number of the directory.
    out.u8(2);
    out.uleb(1);
    out.uleb(0x08);
    out.uleb(2);
    out.uleb(0x0b);
    out.uleb(lines.names.len() as u64);
    for name in &lines.names {
        out.text(name);
        out.u8(0);
    }
    out.end(header);
    let shift = out.bytes.len();
    let uses = program.uses.iter().map(|(n, p)| (n + shift, *p));
    out.uses.extend(uses);
    out.bytes.extend(program.bytes);
    out.end(start);
    out
}

// ---- Frames ---------------------------------------------------------------------

/// The functions at the start of a stack: of the program, of a thread of a
/// worker, of the one that watches them, of one that waits for the system, and
/// of a task.
const FIRST: [&str; 5] = [
    "_start",
    "std/runtime.first_rest",
    "std/runtime.watch",
    "std/runtime.help",
    "std/runtime.run_task",
];

/// How to find the caller of each function. Registers have the numbers of
/// DWARF: 6 is `rbp`, 7 is `rsp`, and 16 the address after the call.
fn frames(code: &Code) -> Debug {
    let mut out = Debug::new(".debug_frame");
    let start = out.start();
    out.u32(u32::MAX); // what all functions have in common
    out.u8(4);
    out.text("");
    out.u8(8);
    out.u8(0);
    out.uleb(1);
    out.sleb(-8);
    out.uleb(16);
    // The caller's `rsp` is 8 above, and the address is below that.
    out.bytes.extend([0x0c, 7, 8, 0x80 | 16, 1]);
    pad(&mut out);
    out.end(start);
    for f in &code.symbols {
        let start = out.start();
        out.position(".debug_frame", 0);
        out.address(Place::Text(f.start));
        out.u64(f.size as u64);
        let interrupt = f.name.starts_with("{interrupt ");
        if interrupt || FIRST.contains(&&*f.name) {
            // Nothing called it.
            out.bytes.extend([0x07, 16]);
        }
        if f.name != "_start" && !interrupt {
            // After `push rbp`, and after `mov rbp, rsp`.
            out.bytes.extend([0x41, 0x0e, 16, 0x80 | 6, 2]);
            out.bytes.extend([0x43, 0x0d, 6]);
            let mut at = 4;
            for l in &f.leaves {
                // After `leave`, until the next instruction after `ret`.
                advance(&mut out, l + 1 - at);
                out.bytes.extend([0x0a, 0x0c, 7, 8, 0xc0 | 6]);
                advance(&mut out, 1);
                out.u8(0x0b);
                at = l + 2;
            }
        }
        pad(&mut out);
        out.end(start);
    }
    out
}

fn advance(out: &mut Debug, by: usize) {
    match by {
        0..64 => out.u8(0x40 | by as u8),
        64..0x1_0000 => {
            out.u8(3);
            out.u16(by as u16);
        }
        _ => {
            out.u8(4);
            out.u32(by as u32);
        }
    }
}

/// Fills up to a multiple of eight bytes, with operations that do nothing.
fn pad(out: &mut Debug) {
    while !out.bytes.len().is_multiple_of(8) {
        out.u8(0);
    }
}
