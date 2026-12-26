//! The results of tests, as text and as JSON.

use crate::docs::Checked;
use crate::{Outcome, Status};
use base::source::{SourceMap, Span};
use std::time::Duration;

/// `0.1 ms`.
fn millis(t: Duration) -> String {
    format!("{:.1} ms", t.as_secs_f64() * 1000.0)
}

fn place(sources: &SourceMap, at: Span) -> (String, u32) {
    let file = sources.file(at.file);
    (file.path.to_string(), file.line_col(at.lo).line)
}

/// The line about a test that ended. `width` is how much room its name has.
pub fn line(o: &Outcome, width: usize) -> String {
    let (mark, after) = match &o.status {
        Status::Passed => ('✓', millis(o.time)),
        Status::Failed => ('✗', millis(o.time)),
        Status::Flaky => ('~', format!("{}  flaky", millis(o.time))),
        Status::Skipped(why) => ('-', format!("skipped: {why}")),
    };
    format!("  {mark} {:width$}  {after}", o.name)
}

/// `text` with each line after the first one indented.
fn hanging(text: &str, indent: &str) -> String {
    text.lines()
        .collect::<Vec<_>>()
        .join(&format!("\n{indent}"))
}

/// Why a test failed; empty for one that didn't.
pub fn details(o: &Outcome, sources: &SourceMap) -> String {
    let then = match o.status {
        Status::Failed => "",
        Status::Flaky => " ── passed when it ran again",
        _ => return String::new(),
    };
    let (path, line) = place(sources, o.at);
    let mut out = format!("── {} ── {path}:{line}{then}\n", o.name);
    if let Some(input) = &o.input {
        match input.values.is_empty() {
            true => out.push_str("  fails for an input that has no `Debug`\n"),
            false => out.push_str("  fails for:\n"),
        }
        about(&input.values, &mut out);
    }
    for f in &o.failures {
        out.push_str(&format!("  {}", hanging(&f.what, "  ")));
        match f.at.map(|at| place(sources, at)) {
            Some((p, line)) if p == path => out.push_str(&format!("  (line {line})")),
            Some((p, line)) => out.push_str(&format!("  ({p}:{line})")),
            None => {}
        }
        out.push('\n');
        about(&f.about, &mut out);
    }
    if let Some(e) = &o.ended_by {
        out.push_str(&format!("  {}\n", hanging(e, "  ")));
    }
    if let Some(input) = &o.input {
        let (cases, seed) = o.cases;
        let mut line = format!("  input {} of {cases}", input.number);
        match input.steps {
            0 => {}
            1 => line.push_str(", made smaller in 1 step"),
            n => line.push_str(&format!(", made smaller in {n} steps")),
        }
        let mut flags = String::new();
        if seed != 0 {
            flags.push_str(&format!(" --seed {seed}"));
        }
        if o.cases_flag {
            flags.push_str(&format!(" --cases {cases}"));
        }
        if !flags.is_empty() {
            line.push_str(&format!("; to repeat it, use{flags}"));
        }
        out.push_str(&line);
        out.push('\n');
    }
    if !o.output.is_empty() {
        out.push_str(&format!("  output:\n    {}\n", hanging(&o.output, "    ")));
    }
    out
}

/// What is known about a failure, a line for each part. Values on several
/// lines are compared line by line.
fn about(parts: &[(String, String)], out: &mut String) {
    if let [(a, actual), (e, expected)] = parts
        && (a.as_str(), e.as_str()) == ("actual", "expected")
        && let Some((actual, expected)) = in_lines(actual, expected)
    {
        let text = compared_lines(&expected, &actual);
        for l in text.split('\n') {
            out.push_str(format!("    {l}").trim_end());
            out.push('\n');
        }
        return;
    }
    let width = parts.iter().map(|p| p.0.chars().count()).max();
    let width = width.unwrap_or(0) + 1;
    for (label, text) in parts {
        let label = format!("{label}:");
        if text.contains('\n') {
            out.push_str(&format!("    {label}\n      {}\n", hanging(text, "      ")));
        } else {
            out.push_str(&format!("    {label:width$} {text}\n"));
        }
    }
}

/// The lines in which two texts differ.
pub(crate) fn compared(expected: &str, actual: &str) -> String {
    let lines = |s: &str| s.split('\n').map(str::to_string).collect::<Vec<_>>();
    compared_lines(&lines(expected), &lines(actual))
}

fn compared_lines(expected: &[String], actual: &[String]) -> String {
    let mut out = "- expected, + actual".to_string();
    for (mark, line) in difference(expected, actual) {
        out.push('\n');
        out.push_str(format!("{mark} {line}").trim_end());
    }
    out
}

/// The content of a string whose `Debug` form is `text`.
pub(crate) fn string(text: &str) -> Option<String> {
    let inside = text.strip_prefix('"')?.strip_suffix('"')?;
    let mut escaped = false;
    for c in inside.chars() {
        match c {
            '"' if !escaped => return None,
            _ => escaped = c == '\\' && !escaped,
        }
    }
    (!escaped).then(|| syntax::literal::text(text))
}

/// Two values as lists of lines, when one of them has several. A string is
/// shown as its text.
fn in_lines(a: &str, b: &str) -> Option<(Vec<String>, Vec<String>)> {
    let lines = |s: &str| s.split('\n').map(str::to_string).collect::<Vec<_>>();
    let (a, b) = match (string(a), string(b)) {
        (Some(a), Some(b)) => (a, b),
        _ => (a.to_string(), b.to_string()),
    };
    (a.contains('\n') || b.contains('\n')).then(|| (lines(&a), lines(&b)))
}

/// How many lines around a change are shown.
const AROUND: usize = 3;

/// The lines of `old` that are left out and those of `new` that are added,
/// with some of the lines around them.
fn difference(old: &[String], new: &[String]) -> Vec<(char, String)> {
    // What both start and end with needs no table.
    let same = |(a, b): &(&String, &String)| a == b;
    let head = old.iter().zip(new).take_while(same).count();
    let tail = old[head..].iter().rev().zip(new[head..].iter().rev());
    let tail = tail.take_while(same).count();
    let (a, b) = (&old[head..old.len() - tail], &new[head..new.len() - tail]);
    let mut all: Vec<(char, &String)> = old[..head].iter().map(|l| (' ', l)).collect();
    if a.len() * b.len() > 4_000_000 {
        all.extend(a.iter().map(|l| ('-', l)));
        all.extend(b.iter().map(|l| ('+', l)));
    } else {
        // The longest list of lines in both, from each pair of positions.
        let width = b.len() + 1;
        let mut longest = vec![0u32; (a.len() + 1) * width];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                longest[i * width + j] = match a[i] == b[j] {
                    true => longest[(i + 1) * width + j + 1] + 1,
                    false => longest[(i + 1) * width + j].max(longest[i * width + j + 1]),
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < a.len() || j < b.len() {
            if i < a.len() && j < b.len() && a[i] == b[j] {
                all.push((' ', &a[i]));
                (i, j) = (i + 1, j + 1);
            } else if j == b.len()
                || i < a.len() && longest[(i + 1) * width + j] >= longest[i * width + j + 1]
            {
                all.push(('-', &a[i]));
                i += 1;
            } else {
                all.push(('+', &b[j]));
                j += 1;
            }
        }
    }
    all.extend(old[old.len() - tail..].iter().map(|l| (' ', l)));
    let changed: Vec<usize> = (0..all.len()).filter(|i| all[*i].0 != ' ').collect();
    let near = |i: usize| changed.iter().any(|c| c.abs_diff(i) <= AROUND);
    let mut out = Vec::new();
    let mut hidden = false;
    for (i, (mark, line)) in all.iter().enumerate() {
        if near(i) {
            hidden = false;
            out.push((*mark, line.to_string()));
        } else if !std::mem::replace(&mut hidden, true) {
            out.push((' ', "…".to_string()));
        }
    }
    out
}

/// `1 passed, 1 failed (0.3 ms)`.
pub fn summary(all: &[Outcome], time: Duration) -> String {
    let count = |is: fn(&Status) -> bool| all.iter().filter(|o| is(&o.status)).count();
    let mut out = format!("{} passed", count(|s| *s == Status::Passed));
    for (n, what) in [
        (count(|s| *s == Status::Failed), "failed"),
        (count(|s| *s == Status::Flaky), "flaky"),
        (count(|s| matches!(s, Status::Skipped(_))), "skipped"),
    ] {
        if n > 0 {
            out.push_str(&format!(", {n} {what}"));
        }
    }
    format!("{out} ({})", millis(time))
}

/// The outcome as one line of JSON (`https://github.com/tsootr/reference/blob/main/cli.md`, `tsootr test`
/// flags).
pub fn json(o: &Outcome, sources: &SourceMap) -> String {
    let text = |s: &str| {
        let mut out = String::new();
        base::diag::json::string(&mut out, s);
        out
    };
    let or_null = |s: Option<&str>| s.map_or("null".to_string(), text);
    let (status, reason) = match &o.status {
        Status::Passed => ("passed", None),
        Status::Failed => ("failed", None),
        Status::Flaky => ("flaky", None),
        Status::Skipped(why) => ("skipped", Some(why.as_str())),
    };
    let failures = o.failures.iter().map(|f| {
        let at = f.at.map(|at| place(sources, at));
        let line = at.as_ref().map_or("null".to_string(), |a| a.1.to_string());
        let values = f.about.iter();
        let values = values.map(|(l, t)| format!("{{\"label\":{},\"text\":{}}}", text(l), text(t)));
        format!(
            "{{\"assertion\":{},\"file\":{},\"line\":{line},\"values\":[{}]}}",
            text(&f.what),
            or_null(at.as_ref().map(|a| a.0.as_str())),
            values.collect::<Vec<_>>().join(",")
        )
    });
    let input = o.input.as_ref().map_or("null".to_string(), |i| {
        let values = i.values.iter();
        let values = values.map(|(l, t)| format!("{{\"label\":{},\"text\":{}}}", text(l), text(t)));
        format!(
            "{{\"values\":[{}],\"number\":{},\"steps\":{},\"seed\":{}}}",
            values.collect::<Vec<_>>().join(","),
            i.number,
            i.steps,
            o.cases.1
        )
    });
    let (file, line) = place(sources, o.at);
    format!(
        "{{\"name\":{},\"file\":{},\"line\":{line},\"status\":\"{status}\",\"time_ms\":{:.3},\
         \"failures\":[{}],\"ended_by\":{},\"input\":{input},\"reason\":{},\"output\":{}}}",
        text(&o.name),
        text(&file),
        o.time.as_secs_f64() * 1000.0,
        failures.collect::<Vec<_>>().join(","),
        or_null(o.ended_by.as_deref()),
        or_null(reason),
        text(&o.output)
    )
}

/// The line about a page of documentation.
pub fn page(blocks: &[Checked]) -> String {
    let Some(first) = blocks.first() else {
        return String::new();
    };
    let failed = blocks.iter().filter(|b| !b.failures.is_empty()).count();
    let n = blocks.len();
    let many = if n == 1 { "" } else { "s" };
    match failed {
        0 => format!("  ✓ {}  {n} block{many}\n", first.path),
        _ => format!("  ✗ {}  {failed} of {n} block{many} failed\n", first.path),
    }
}

/// Why a block of documentation fails; empty for one that doesn't.
pub fn block_details(b: &Checked) -> String {
    if b.failures.is_empty() {
        return String::new();
    }
    let mut out = format!("── {}:{}\n", b.path, b.line);
    for f in &b.failures {
        out.push_str(&format!("  {}\n", hanging(f, "  ")));
    }
    out
}

/// `12 blocks passed, 1 failed (0.3 ms)`.
pub fn docs_summary(all: &[Checked], time: Duration) -> String {
    let failed = all.iter().filter(|b| !b.failures.is_empty()).count();
    let passed = all.len() - failed;
    let mut out = format!(
        "{passed} block{} passed",
        if passed == 1 { "" } else { "s" }
    );
    if failed > 0 {
        out.push_str(&format!(", {failed} failed"));
    }
    format!("{out} ({})", millis(time))
}

/// What happened to a block, as one line of JSON.
pub fn block_json(b: &Checked) -> String {
    let text = |s: &str| {
        let mut out = String::new();
        base::diag::json::string(&mut out, s);
        out
    };
    let status = if b.failures.is_empty() {
        "passed"
    } else {
        "failed"
    };
    let failures: Vec<String> = b.failures.iter().map(|f| text(f)).collect();
    format!(
        "{{\"file\":{},\"line\":{},\"status\":\"{status}\",\"time_ms\":{:.3},\"failures\":[{}]}}",
        text(&b.path),
        b.line,
        b.time.as_secs_f64() * 1000.0,
        failures.join(",")
    )
}
