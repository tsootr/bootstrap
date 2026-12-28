// `logstat summary FILE` (`examples/projects/logstat`), with the steps of the
// standard library of Tsootr: lines of a file that is read in blocks, a JSON
// decoder that gives one key after the other, and a sort for each percentile.
use std::{collections::HashMap, fs::File, io::Read, rc::Rc};

struct Level { count: usize, key: Option<Rc<str>> }
struct Decoder<'a> { text: &'a str, data: &'a [u8], at: usize, open: Vec<Level> }
type Res<T> = Result<T, String>;

impl<'a> Decoder<'a> {
    fn peek(&self) -> u8 { if self.at < self.data.len() { self.data[self.at] } else { 0 } }
    fn space(&mut self) {
        while matches!(self.peek(), b' ' | b'\n' | b'\r' | b'\t') { self.at += 1; }
    }
    fn invalid<T>(&self, why: &str) -> Res<T> { Err(format!("{} at {}", why, self.at)) }
    fn word(&mut self, w: &str) -> bool {
        let end = self.at + w.len();
        if end > self.data.len() || &self.data[self.at..end] != w.as_bytes() { return false; }
        if self.data.get(end).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_') { return false; }
        self.at = end;
        true
    }
    fn kind(&mut self) -> Res<&'static str> {
        self.space();
        match self.peek() {
            b'{' => return Ok("object"),
            b'[' => return Ok("array"),
            b'"' => return Ok("string"),
            b'-' | b'0'..=b'9' => return Ok("number"),
            _ => {}
        }
        let at = self.at;
        for (word, kind) in [("true", "boolean"), ("false", "boolean"), ("null", "null")] {
            if self.word(word) { self.at = at; return Ok(kind); }
        }
        self.invalid("expected a value")
    }
    fn need(&mut self, kind: &str) -> Res<()> {
        if self.kind()? == kind { Ok(()) } else { self.invalid("another type") }
    }
    fn begin(&mut self, kind: &str) -> Res<()> {
        self.need(kind)?;
        if self.open.len() == 128 { return self.invalid("too many levels"); }
        self.at += 1;
        self.open.push(Level { count: 0, key: None });
        Ok(())
    }
    fn next(&mut self, end: u8) -> Res<bool> {
        self.space();
        let level = self.open.len() - 1;
        let first = self.open[level].count == 0;
        if !first && self.peek() == b',' {
            self.at += 1;
            self.space();
            if self.peek() == end { return self.invalid("a comma before the end"); }
        } else if !first && self.peek() != end {
            return self.invalid("expected `,`");
        }
        if self.peek() == end { self.at += 1; self.open.pop(); return Ok(false); }
        self.open[level].count += 1;
        Ok(true)
    }
    fn quoted(&mut self) -> Res<Rc<str>> {
        self.at += 1;
        let mut out = String::new();
        let mut from = self.at;
        loop {
            if self.at >= self.data.len() { return self.invalid("a string without end"); }
            let b = self.data[self.at];
            if b != b'"' && b != b'\\' {
                if b < 32 { return self.invalid("a control character"); }
                self.at += 1;
                continue;
            }
            out.push_str(&self.text[from..self.at]);
            self.at += 1;
            if b == b'"' { return Ok(out.into()); }
            out.push(match self.peek() {
                b'"' => '"', b'\\' => '\\', b'/' => '/', b'n' => '\n', b't' => '\t', b'r' => '\r',
                _ => return self.invalid("an escape that isn't in this input"),
            });
            self.at += 1;
            from = self.at;
        }
    }
    fn digits(&mut self) -> Res<()> {
        let from = self.at;
        while self.peek().is_ascii_digit() { self.at += 1; }
        if self.at == from { self.invalid("expected a digit") } else { Ok(()) }
    }
    fn number(&mut self) -> Res<&'a str> {
        self.need("number")?;
        let from = self.at;
        if self.peek() == b'-' { self.at += 1; }
        self.digits()?;
        if self.peek() == b'.' { self.at += 1; self.digits()?; }
        if matches!(self.peek(), b'e' | b'E') {
            self.at += 1;
            if matches!(self.peek(), b'+' | b'-') { self.at += 1; }
            self.digits()?;
        }
        Ok(&self.text[from..self.at])
    }
    fn str(&mut self) -> Res<Rc<str>> { self.need("string")?; self.quoted() }
    fn next_key(&mut self) -> Res<Option<Rc<str>>> {
        if !self.next(b'}')? { return Ok(None); }
        if self.peek() != b'"' { return self.invalid("expected a key"); }
        let key = self.quoted()?;
        self.space();
        if self.peek() != b':' { return self.invalid("expected `:`"); }
        self.at += 1;
        let level = self.open.len() - 1;
        self.open[level].key = Some(key.clone());
        Ok(Some(key))
    }
    fn skip(&mut self) -> Res<()> {
        match self.kind()? {
            "null" => { self.word("null"); }
            "boolean" => { let _ = self.word("true") || self.word("false"); }
            "number" => { self.number()?; }
            "string" => { self.str()?; }
            "array" => { self.begin("array")?; while self.next(b']')? { self.skip()?; } }
            _ => { self.begin("object")?; while self.next_key()?.is_some() { self.skip()?; } }
        }
        Ok(())
    }
}

#[derive(Clone)]
#[allow(dead_code)]
struct Request { method: Rc<str>, path: Rc<str>, status: i64, duration_ms: f64 }

const KEYS: [&str; 5] = ["msg", "method", "path", "status", "duration_ms"];

fn parse_line(line: &str) -> Res<Option<Request>> {
    let mut d = Decoder { text: line, data: line.as_bytes(), at: 0, open: Vec::new() };
    let (mut msg, mut method, mut path, mut status, mut time) = (None, None, None, None, None);
    d.begin("object")?;
    while let Some(key) = d.next_key()? {
        match KEYS.iter().position(|k| **k == *key) {
            Some(0) => msg = Some(d.str()?),
            Some(1) => method = Some(d.str()?),
            Some(2) => path = Some(d.str()?),
            Some(3) => status = Some(d.number()?.parse::<i64>().map_err(|e| e.to_string())?),
            Some(4) => time = Some(d.number()?.parse::<f64>().map_err(|e| e.to_string())?),
            _ => d.skip()?,
        }
    }
    d.space();
    if d.at < d.data.len() { return d.invalid("expected the end"); }
    let Some(msg) = msg else { return d.invalid("no `msg`") };
    if &*msg != "request" { return Ok(None); }
    Ok(Some(Request {
        method: method.unwrap_or_default(),
        path: path.unwrap_or_default(),
        status: status.unwrap_or(0),
        duration_ms: time.unwrap_or(0.0),
    }))
}

fn percentile(times: &[f64], p: f64) -> f64 {
    let mut sorted = times.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let at = p / 100.0 * (sorted.len() - 1) as f64;
    let (low, part) = (at as usize, at - at.floor());
    let high = (low + 1).min(sorted.len() - 1);
    sorted[low] + (sorted[high] - sorted[low]) * part
}

fn main() {
    let mut file = File::open(std::env::args().nth(1).expect("a file")).unwrap();
    let (mut reqs, mut skipped): (Vec<Request>, usize) = (Vec::new(), 0);
    let mut add = |line: &[u8]| {
        let line = std::str::from_utf8(line).unwrap();
        match parse_line(line) {
            Ok(Some(r)) => reqs.push(r),
            _ if !line.trim().is_empty() => skipped += 1,
            _ => {}
        }
    };
    let (mut waiting, mut block): (Vec<u8>, _) = (Vec::new(), vec![0u8; 65536]);
    loop {
        let n = file.read(&mut block).unwrap();
        if n == 0 { break; }
        waiting.extend_from_slice(&block[..n]);
        let mut from = 0;
        while let Some(len) = waiting[from..].iter().position(|b| *b == b'\n') {
            add(&waiting[from..from + len]);
            from += len + 1;
        }
        waiting.drain(..from);
    }
    if !waiting.is_empty() { add(&waiting); }
    let mut by_class: HashMap<String, i64> = HashMap::new();
    for r in &reqs { *by_class.entry(format!("{}xx", r.status / 100)).or_insert(0) += 1; }
    let times: Vec<f64> = reqs.iter().map(|r| r.duration_ms).collect();
    let errors = reqs.iter().filter(|r| r.status >= 500).count();
    let of = |c: &str| by_class.get(c).copied().unwrap_or(0);
    println!("requests  {}", reqs.len());
    println!("errors    {} ({:.1} %)", errors, 100.0 * errors as f64 / reqs.len() as f64);
    println!("statuses  2xx {} · 3xx {} · 4xx {} · 5xx {}", of("2xx"), of("3xx"), of("4xx"), of("5xx"));
    println!("time      p50 {:.1} ms · p95 {:.1} ms · p99 {:.1} ms",
        percentile(&times, 50.0), percentile(&times, 95.0), percentile(&times, 99.0));
    if skipped > 0 { eprintln!("warning: {skipped} lines were not request records"); }
}
