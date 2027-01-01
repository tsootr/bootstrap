use super::*;

/// The significant tokens as `KIND text`, separated by spaces, and the errors.
fn toks(src: &str) -> String {
    let l = lex(src);
    let mut parts = Vec::new();
    for i in 0..l.len() {
        let k = l.kind(i);
        if k.is_trivia() || k == EOF {
            continue;
        }
        let t = l.text(src, i);
        if k.text() == Some(t) {
            parts.push(t.to_string());
        } else {
            parts.push(format!("{k:?}({t})"));
        }
    }
    for e in &l.errors {
        parts.push(format!("!{}..{} {}", e.lo, e.hi, e.message));
    }
    parts.join(" ")
}

#[test]
fn lossless() {
    let src =
        "fn main() {\n    val x = \"a {b + 1:>4} c\"; // hi\n    /* x /* y */ */ r\"raw{\"\n}\n";
    let l = lex(src);
    let rebuilt: String = (0..l.len()).map(|i| l.text(src, i)).collect();
    assert_eq!(rebuilt, src);
    assert!(l.errors.is_empty(), "{:?}", l.errors);
    assert_eq!(l.kind(l.len() - 1), EOF);
}

#[test]
fn keywords_idents_and_punct() {
    assert_eq!(
        toks("export fn f(mut self) -> Self"),
        "export fn IDENT(f) ( mut self ) -> Self"
    );
    assert_eq!(
        toks("a ?? b?.c ..= .. +%= -% *% != =>"),
        "IDENT(a) ?? IDENT(b) ?. IDENT(c) ..= .. +%= -% *% != =>"
    );
    assert_eq!(toks("_ _x requires"), "_ IDENT(_x) IDENT(requires)");
    assert_eq!(
        toks("List<List<Int>>= x"),
        "IDENT(List) < IDENT(List) < IDENT(Int) > > = IDENT(x)"
    );
}

#[test]
fn numbers() {
    assert_eq!(
        toks("1 1_000 0xFF 0b1010 0o17 1.5 1e3 2.5e-3"),
        "INT(1) INT(1_000) INT(0xFF) INT(0b1010) INT(0o17) FLOAT(1.5) FLOAT(1e3) FLOAT(2.5e-3)"
    );
    assert_eq!(
        toks("10ms 5s 2m 1.5h 3ns 7d"),
        "DURATION(10ms) DURATION(5s) DURATION(2m) DURATION(1.5h) DURATION(3ns) DURATION(7d)"
    );
    assert_eq!(
        toks("t.0.1 1..2 x.abs() 1.abs()"),
        "IDENT(t) . INT(0) . INT(1) INT(1) .. INT(2) IDENT(x) . IDENT(abs) ( ) INT(1) . IDENT(abs) ( )"
    );
    assert_eq!(
        toks("10px"),
        "INT(10px) !2..4 unknown number suffix `px`: the units of a duration are \
         `ns`, `us`, `ms`, `s`, `m`, `h`, `d`"
    );
    assert_eq!(
        toks("10min"),
        "INT(10min) !2..5 unknown number suffix `min`: write `m`"
    );
}

#[test]
fn strings_and_values() {
    assert_eq!(toks(r#""plain""#), r#"STRING("plain")"#);
    assert_eq!(
        toks(r#""a {x} b {f(y: 1)} c""#),
        r#"STR_HEAD("a {) IDENT(x) STR_MID(} b {) IDENT(f) ( IDENT(y) : INT(1) ) STR_TAIL(} c")"#
    );
    assert_eq!(
        toks(r#""{n:.2}""#),
        r#"STR_HEAD("{) IDENT(n) FMT_SPEC(:.2) STR_TAIL(}")"#
    );
    assert_eq!(
        toks(r#""{m["k"]} {"inner {y}"}""#),
        r#"STR_HEAD("{) IDENT(m) [ STRING("k") ] STR_MID(} {) STR_HEAD("inner {) IDENT(y) STR_TAIL(}") STR_TAIL(}")"#
    );
    assert_eq!(
        toks(r#""\{literal\} \u{1F600} \n""#),
        r#"STRING("\{literal\} \u{1F600} \n")"#
    );
    assert_eq!(
        toks(r#""{{x}} {{{y}}}""#),
        r#"STR_HEAD("{{x}} {{{) IDENT(y) STR_TAIL(}}}")"#
    );
    assert_eq!(
        toks(r#"re"^[A-Z]{3}-\d+$" re"""\s{x}""""#),
        r#"IDENT(re) STRING("^[A-Z]{3}-\d+$") IDENT(re) STRING("""\s{x}""")"#
    );
    assert_eq!(
        toks(r#"sql"select {id}""#),
        r#"IDENT(sql) STR_HEAD("select {) IDENT(id) STR_TAIL(}")"#
    );
}

#[test]
fn triple_and_raw_strings() {
    let src = "\"\"\"\n    a \"quoted\" {x}\n    \"\"\"";
    assert_eq!(
        toks(src),
        "STR_HEAD(\"\"\"\n    a \"quoted\" {) IDENT(x) STR_TAIL(}\n    \"\"\")"
    );
    assert_eq!(
        toks(r#"r"a\b{c}" r"""x"y""""#),
        r#"STRING(r"a\b{c}") STRING(r"""x"y""")"#
    );
}

#[test]
fn chars() {
    assert_eq!(
        toks(r"'a' '\n' '\u{e9}' 'é'"),
        r"CHAR('a') CHAR('\n') CHAR('\u{e9}') CHAR('é')"
    );
    assert!(toks("'ab'").contains("holds one character"));
}

#[test]
fn byte_literals() {
    assert_eq!(
        toks(r#"b'a' b'\n' b"GET {x}\r\n" by"#),
        r#"BYTE(b'a') BYTE(b'\n') BYTES(b"GET {x}\r\n") IDENT(by)"#
    );
    assert!(toks("b\"é\"").contains("ASCII"));
}

#[test]
fn comments() {
    let l = lex("/// doc\n//! inner\n// plain\n//// not doc\n/* a /* nested */ b */");
    let kinds: Vec<_> = l
        .kinds()
        .iter()
        .copied()
        .filter(|k| *k != WHITESPACE)
        .collect();
    assert_eq!(
        kinds,
        [
            DOC_COMMENT,
            INNER_DOC_COMMENT,
            COMMENT,
            COMMENT,
            BLOCK_COMMENT,
            EOF
        ]
    );
    assert!(l.errors.is_empty());
}

#[test]
fn errors() {
    assert_eq!(
        toks("a # b"),
        "IDENT(a) ERROR(#) IDENT(b) !2..3 `#` is not part of Tsootr syntax"
    );
    assert!(toks("\"abc\nx").contains("never closed on this line"));
    assert!(toks("\"a } b\"").contains("a literal `}` in a string is written `}}`"));
    assert!(toks("\"bad \\q\"").contains("unknown escape `\\q`"));
    assert!(toks(r#""\xE9""#).contains("is for bytes"));
    assert!(toks(r#"b"\xG0""#).contains("two hexadecimal digits"));
    assert!(toks(r"b'\u{e9}'").contains("one ASCII character"));
    assert_eq!(
        toks(r#"b"\xE9" b'\xff'"#),
        r#"BYTES(b"\xE9") BYTE(b'\xff')"#
    );
    assert_eq!(toks("\u{feff}val x"), "val IDENT(x)");
    assert!(!lex("val \u{feff}x").errors.is_empty());
    assert!(toks("/* open").contains("never closed"));
    assert!(toks("\"{x").contains("never closed"));
    assert!(toks("café").contains("ASCII"));
}

#[test]
fn every_punctuation_token_lexes_to_its_kind() {
    for &(text, kind) in crate::kind::PUNCT {
        let l = lex(text);
        assert_eq!((l.len(), l.kind(0)), (2, kind), "`{text}`");
    }
}

#[test]
fn every_keyword_lexes_to_its_kind() {
    for word in ["val", "fn", "yield", "Self", "self", "none", "parallel"] {
        let l = lex(word);
        assert_eq!(l.kind(0), SyntaxKind::keyword(word).unwrap());
        assert_eq!(l.kind(0).text(), Some(word));
    }
}
