//! `std/runtime/unicode.tsr` holds what the interpreter asks of the Rust
//! library: `UPDATE_SNAPSHOTS=1` writes the file.

mod common;

use std::fmt::Write;

/// Rows of the same width, each with a space or a newline after it, so that
/// compiled code can search them where they are.
fn table(out: &mut String, name: &str, about: &str, per_line: usize, rows: &[String]) {
    writeln!(out, "\n/// {about}\nval {name}: Str = r\"\"\"").unwrap();
    for line in rows.chunks(per_line) {
        writeln!(out, "{}", line.join(" ")).unwrap();
    }
    out.push_str("\"\"\";\n");
}

/// `aaaaabbbbb`: the characters from `a` to `b`.
fn ranges(is: impl Fn(char) -> bool) -> Vec<String> {
    let mut all: Vec<(u32, u32)> = Vec::new();
    for c in (128..=0x10ffff)
        .filter_map(char::from_u32)
        .filter(|c| is(*c))
    {
        match all.last_mut() {
            Some(last) if last.1 + 1 == c as u32 => last.1 += 1,
            _ => all.push((c as u32, c as u32)),
        }
    }
    all.iter().map(|(a, b)| format!("{a:05x}{b:05x}")).collect()
}

/// `aaaaabbbbbnccccc`: `a` becomes `c`, and so on for every `n`th character
/// up to `b`.
fn mapping(to: impl Fn(char) -> Option<char>) -> Vec<String> {
    let mut all: Vec<(u32, u32, u32, u32)> = Vec::new();
    for c in (128..=0x10ffff).filter_map(char::from_u32) {
        let Some(t) = to(c).filter(|t| *t != c) else {
            continue;
        };
        let (c, t) = (c as u32, t as u32);
        if let Some((a, b, step, first)) = all.last_mut() {
            let n = c - *b;
            if t.wrapping_sub(*first) == c - *a && (*step == n || a == b && n <= 2) {
                (*b, *step) = (c, n);
                continue;
            }
        }
        all.push((c, c, 1, t));
    }
    let row = |(a, b, n, t): &(u32, u32, u32, u32)| format!("{a:05x}{b:05x}{n}{t:05x}");
    all.iter().map(row).collect()
}

fn one(mut to: impl Iterator<Item = char>) -> Option<char> {
    match (to.next(), to.next()) {
        (Some(c), None) => Some(c),
        _ => None,
    }
}

#[test]
fn unicode_tables() {
    let mut out = String::from(
        "//! What Unicode says about characters from 128 on. A test of the compiler\n\
         //! writes this file (`crates/comptime/tests/unicode.rs`).\n",
    );
    let is_final = |s: String| s.to_lowercase().ends_with('ς');
    let cased = |c| is_final(format!("{c}Σ"));
    type Is<'a> = &'a dyn Fn(char) -> bool;
    let sets: [(&str, &str, Is<'_>); 6] = [
        ("ALPHABETIC", "The letters.", &char::is_alphabetic),
        (
            "NUMERIC",
            "The digits and other numbers.",
            &char::is_numeric,
        ),
        ("UPPER", "The letters in upper case.", &char::is_uppercase),
        ("LOWER", "The letters in lower case.", &char::is_lowercase),
        (
            "CASED",
            "What makes a `Σ` after it the end of a word.",
            &cased,
        ),
        (
            "IGNORED",
            "What can be between the last letter of a word and its end.",
            &|c| is_final(format!("A{c}Σ")) && !cased(c),
        ),
    ];
    for (name, about, is) in sets {
        table(&mut out, name, about, 8, &ranges(is));
    }
    let lower = mapping(|c| one(c.to_lowercase()));
    let about = "The lower case of characters.";
    table(&mut out, "TO_LOWER", about, 5, &lower);
    let upper = mapping(|c| one(c.to_uppercase()));
    let about = "The upper case of characters.";
    table(&mut out, "TO_UPPER", about, 5, &upper);
    // `aaaaabbbbbcccccddddd`: `a` becomes `b`, `c` and `d`.
    let long: Vec<String> = (128..=0x10ffff)
        .filter_map(char::from_u32)
        .filter(|c| c.to_uppercase().count() > 1)
        .map(|c| {
            let mut all: Vec<u32> = c.to_uppercase().map(|c| c as u32).collect();
            all.resize(3, 0);
            all.iter()
                .fold(format!("{:05x}", c as u32), |s, n| s + &format!("{n:05x}"))
        })
        .collect();
    let about = "The characters whose upper case is two or three characters.";
    table(&mut out, "LONG_UPPER", about, 4, &long);
    // Only one is longer in lower case.
    let long = |c: &char| c.to_lowercase().count() > 1;
    let all: Vec<char> = (0..=0x10ffff)
        .filter_map(char::from_u32)
        .filter(long)
        .collect();
    assert_eq!(all, ['\u{130}']);

    let path = common::std_dir().join("runtime/unicode.tsr");
    if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
        std::fs::write(&path, &out).unwrap();
    }
    assert!(std::fs::read_to_string(&path).unwrap() == out, "old tables");
}
