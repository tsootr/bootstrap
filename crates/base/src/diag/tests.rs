use super::codes::*;
use super::*;
use crate::assert_snapshot;
use crate::source::{SourceMap, Span};

/// The example of chapter 17 of the book.
fn moved_names() -> (SourceMap, Diagnostic) {
    let mut map = SourceMap::new();
    let text = "fn make_team(names: List<Str>) -> Team {\n    \
                // …\n    \
                val team = Team { names }\n    \
                println(\"{names}\")\n    \
                team\n}\n";
    let f = map.add("src/team.tsr", text);
    let at = |needle: &str, nth: usize| {
        let lo = text.match_indices(needle).nth(nth).unwrap().0 as u32;
        Span::new(f, lo, lo + needle.len() as u32)
    };
    let moved = at("names", 1);
    let later = at("names", 2);
    let d = Diagnostic::error(E0302, moved, "`names` is used later (line 4)")
        .label("moved here")
        .secondary(later, "used later here")
        .help("write `names.copy()` to keep an independent copy")
        .fix("copy explicitly", moved, "names: names.copy()");
    (map, d)
}

#[test]
fn render_book_example() {
    let (map, d) = moved_names();
    assert_snapshot!("render_book_example", d.render(&map));
}

#[test]
fn json_book_example() {
    let (map, d) = moved_names();
    assert_snapshot!("json_book_example", d.to_json(&map) + "\n");
}

#[test]
fn render_two_files_tabs_and_no_span() {
    let mut map = SourceMap::new();
    let a = map.add("src/a.tsr", "import ~/b;\n");
    let b_text = "\tpub fn f() {}\n".repeat(12);
    let b = map.add("src/b.tsr", b_text.clone());
    let lo = map.file(b).line_start(12) + 1;
    let d = Diagnostic::warning("unused-import", Span::new(a, 7, 10), "`~/b` is not used")
        .label("imported here")
        .secondary(Span::new(b, lo, lo + 3), "declared here")
        .note("imports that nothing uses are errors in a package build")
        .fix("remove the import", Span::new(a, 0, 11), "");
    let none = Diagnostic::new(Severity::Error, None, None, "no `tsootr.toml` found")
        .help("run `tsootr new` to create a project");
    let out = d.render(&map) + "\n" + &none.render(&map);
    assert_snapshot!("render_two_files", out);
}

#[test]
fn json_escapes() {
    let mut map = SourceMap::new();
    let f = map.add("x.tsr", "x");
    let d = Diagnostic::error(
        E0001,
        Span::new(f, 0, 1),
        "quote \" back \\ tab \t nl \n ctl \u{1}",
    );
    let json = d.to_json(&map);
    assert!(
        json.contains(r#""message":"quote \" back \\ tab \t nl \n ctl \u0001""#),
        "{json}"
    );
}

#[test]
fn registry_matches_reference() {
    assert!(
        Code::all().len() >= 25,
        "diagnostics.md lists too few codes"
    );
    assert_eq!(Code::parse("e0301"), Some(E0301));
    assert_eq!(Code::parse("E9999"), None);
    assert_eq!(E0301.info().area, "Memory");
    assert!(
        E0301
            .info()
            .summary
            .starts_with("A variable is used after its value was moved")
    );
    let codes: Vec<_> = Code::all().map(|c| c.as_str()).collect();
    let mut sorted = codes.clone();
    sorted.sort();
    assert_eq!(codes, sorted);
}
