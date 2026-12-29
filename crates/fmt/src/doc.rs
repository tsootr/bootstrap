//! Layout documents and their printer.
//!
//! A [`Doc`] says what to print and where a line may break; the printer
//! decides, group by group from the outside in, whether a group fits flat in
//! the remaining width. This is the method of Wadler's "A prettier printer"
//! (see `docs/internals/specs/formatter.md`).

/// The soft line-width limit.
pub(crate) const WIDTH: usize = 100;

/// The indentation of one level.
const INDENT: usize = 4;

pub(crate) enum Doc {
    /// Text printed as is. It may contain line feeds (strings written on
    /// several lines); the width that counts is the one up to the first.
    Text(String),
    /// One space, always.
    Space,
    /// A space when flat, a line break when broken.
    Line,
    /// Nothing when flat, a line break when broken.
    Soft,
    /// Like [`Line`](Self::Line), but the line only ends when what follows, up to the
    /// next place where it can, doesn't fit.
    Fill,
    /// One or two line feeds (two leave a blank line), whatever the mode.
    Newlines(u8),
    Concat(Vec<Doc>, bool),
    /// Its contents, indented one more level after each line break.
    Indent(Vec<Doc>, bool),
    /// Contents laid out flat if they fit, broken otherwise.
    Group(Vec<Doc>, bool),
    /// Text printed only when the enclosing group is broken.
    IfBreak(String),
    /// A line comment after code: ends the line.
    Trailing(String),
    /// A comment on its own line.
    OwnLine(String),
    /// Forces the enclosing groups to break.
    BreakParent,
}

impl Doc {
    /// Whether the document must break the groups that contain it.
    fn hard(&self) -> bool {
        match self {
            Doc::Newlines(_) | Doc::Trailing(_) | Doc::OwnLine(_) | Doc::BreakParent => true,
            Doc::Concat(_, h) | Doc::Indent(_, h) | Doc::Group(_, h) => *h,
            _ => false,
        }
    }
}

pub(crate) fn concat(v: Vec<Doc>) -> Doc {
    let h = v.iter().any(Doc::hard);
    Doc::Concat(v, h)
}

pub(crate) fn indent(v: Vec<Doc>) -> Doc {
    let h = v.iter().any(Doc::hard);
    Doc::Indent(v, h)
}

pub(crate) fn group(v: Vec<Doc>) -> Doc {
    let h = v.iter().any(Doc::hard);
    Doc::Group(v, h)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Flat,
    Break,
}

type Cmd<'d> = (usize, Mode, &'d Doc);

/// Prints `doc`, then aligns the trailing comments.
pub(crate) fn print(doc: &Doc) -> String {
    let mut p = Printer::default();
    let mut stack: Vec<Cmd> = vec![(0, Mode::Break, doc)];
    while let Some((ind, mode, d)) = stack.pop() {
        match d {
            Doc::Text(s) => p.text(ind, s),
            Doc::Space => p.space(),
            Doc::Line | Doc::Fill if mode == Mode::Flat => p.space(),
            Doc::Fill if !p.pending && fits(&[], &stack, WIDTH as isize - p.col as isize - 1) => {
                p.space()
            }
            Doc::Fill => p.newlines(ind, 1),
            Doc::Line => p.newlines(ind, 1),
            Doc::Soft if mode == Mode::Break => p.newlines(ind, 1),
            Doc::Soft => {}
            Doc::Newlines(n) => p.newlines(ind, *n),
            Doc::Concat(v, _) => stack.extend(v.iter().rev().map(|x| (ind, mode, x))),
            Doc::Indent(v, _) => stack.extend(v.iter().rev().map(|x| (ind + INDENT, mode, x))),
            Doc::Group(v, hard) => {
                let m = if mode == Mode::Flat {
                    Mode::Flat
                } else if *hard {
                    Mode::Break
                } else {
                    let col = if p.pending { ind } else { p.col };
                    if fits(v, &stack, WIDTH as isize - col as isize) {
                        Mode::Flat
                    } else {
                        Mode::Break
                    }
                };
                stack.extend(v.iter().rev().map(|x| (ind, m, x)));
            }
            Doc::IfBreak(s) if mode == Mode::Break => p.text(ind, s),
            Doc::IfBreak(_) => {}
            Doc::Trailing(c) => p.trailing(ind, c),
            Doc::OwnLine(c) => p.own_line(ind, c),
            Doc::BreakParent => {}
        }
    }
    p.finish()
}

/// Whether `docs`, printed flat, and what follows them up to the next line
/// break fit in `width`.
fn fits(docs: &[Doc], rest: &[Cmd], mut width: isize) -> bool {
    let mut stack: Vec<(Mode, &Doc)> = docs.iter().rev().map(|d| (Mode::Flat, d)).collect();
    let mut ri = rest.len();
    loop {
        if width < 0 {
            return false;
        }
        let (mode, d) = match stack.pop() {
            Some(x) => x,
            None if ri == 0 => return true,
            None => {
                ri -= 1;
                (rest[ri].1, rest[ri].2)
            }
        };
        match d {
            Doc::Text(s) => match s.find('\n') {
                Some(i) => return width >= chars(&s[..i]) as isize,
                None => width -= chars(s) as isize,
            },
            Doc::Space => width -= 1,
            Doc::Line | Doc::Soft | Doc::Fill if mode == Mode::Break => return true,
            Doc::Line | Doc::Fill => width -= 1,
            Doc::Soft | Doc::BreakParent => {}
            Doc::Newlines(_) | Doc::Trailing(_) | Doc::OwnLine(_) => return true,
            Doc::Concat(v, _) | Doc::Indent(v, _) => {
                stack.extend(v.iter().rev().map(|x| (mode, x)))
            }
            Doc::Group(v, hard) => {
                let m = if *hard && mode == Mode::Break {
                    Mode::Break
                } else {
                    mode
                };
                stack.extend(v.iter().rev().map(|x| (m, x)));
            }
            Doc::IfBreak(s) if mode == Mode::Break => width -= chars(s) as isize,
            Doc::IfBreak(_) => {}
        }
    }
}

fn chars(s: &str) -> usize {
    s.chars().count()
}

#[derive(Default)]
struct Printer {
    out: String,
    /// The column of the end of `out`, in characters.
    col: usize,
    /// The number of the current line, from 0.
    line: usize,
    /// Where the current line starts in `out`.
    line_start: usize,
    /// A line comment ended the line: the next text goes on a new line.
    pending: bool,
    /// Trailing comments: the line and the column where its code ends.
    trailing: Vec<(usize, usize)>,
}

impl Printer {
    fn line_is_blank(&self) -> bool {
        self.out[self.line_start..].bytes().all(|b| b == b' ')
    }

    fn trim_spaces(&mut self) {
        let len = self.out.trim_end_matches(' ').len().max(self.line_start);
        self.col -= self.out.len() - len;
        self.out.truncate(len);
    }

    fn text(&mut self, ind: usize, s: &str) {
        if self.pending {
            self.newlines(ind, 1);
        }
        self.out.push_str(s);
        match s.rfind('\n') {
            Some(i) => {
                self.line += s.matches('\n').count();
                self.line_start = self.out.len() - (s.len() - i - 1);
                self.col = chars(&s[i + 1..]);
            }
            None => self.col += chars(s),
        }
    }

    fn space(&mut self) {
        if !self.pending {
            self.out.push(' ');
            self.col += 1;
        }
    }

    /// Ends the line so that `n - 1` blank lines follow, counting the line
    /// feeds already there, and indents the new line.
    fn newlines(&mut self, ind: usize, n: u8) {
        self.trim_spaces();
        if self.out.is_empty() {
            self.pending = false;
            return;
        }
        let have = self.out.bytes().rev().take_while(|&b| b == b'\n').count();
        for _ in have..n as usize {
            self.out.push('\n');
            self.line += 1;
        }
        self.line_start = self.out.len();
        self.out.extend(std::iter::repeat_n(' ', ind));
        self.col = ind;
        self.pending = false;
    }

    fn trailing(&mut self, ind: usize, c: &str) {
        // A line has one comment: a second one would become a part of the first.
        if self.pending || self.line_is_blank() {
            return self.own_line(ind, c);
        }
        self.trim_spaces();
        self.trailing.push((self.line, self.col));
        self.out.push(' ');
        self.out.push_str(c);
        self.col += 1 + chars(c);
        self.pending = true;
    }

    fn own_line(&mut self, ind: usize, c: &str) {
        if self.line_is_blank() {
            // Indent the empty line for the comment.
            self.out.truncate(self.line_start);
            self.out.extend(std::iter::repeat_n(' ', ind));
            self.col = ind;
        } else {
            self.newlines(ind, 1);
        }
        // A block comment can have several lines, which `text` counts.
        self.text(ind, c);
        self.pending = true;
    }

    fn finish(mut self) -> String {
        let len = self.out.trim_end().len();
        self.out.truncate(len);
        self.out.push('\n');
        align(&self.out, &self.trailing)
    }
}

/// Aligns the trailing comments of consecutive lines: they start two spaces
/// after the longest code of their run.
fn align(text: &str, trailing: &[(usize, usize)]) -> String {
    if trailing.is_empty() {
        return text.to_string();
    }
    let mut lines: Vec<String> = text.split('\n').map(str::to_string).collect();
    let mut i = 0;
    while i < trailing.len() {
        let mut j = i + 1;
        while j < trailing.len() && trailing[j].0 == trailing[j - 1].0 + 1 {
            j += 1;
        }
        let column = trailing[i..j].iter().map(|t| t.1).max().unwrap() + 2;
        for &(line, end) in &trailing[i..j] {
            let l = &lines[line];
            let split = l.char_indices().nth(end).map_or(l.len(), |(b, _)| b);
            let (code, comment) = l.split_at(split);
            let new = format!(
                "{code}{:pad$}{}",
                "",
                comment.trim_start(),
                pad = column - end
            );
            lines[line] = new;
        }
        i = j;
    }
    lines.join("\n")
}
