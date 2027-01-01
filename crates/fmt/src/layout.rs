//! From the syntax tree to a layout document, by the rules of
//! `docs/internals/specs/formatter.md`.
//!
//! Most nodes are laid out by [`Layout::generic`]: their tokens in order,
//! spaced by [`space`], with any bracketed list among their children laid
//! out by [`Layout::list`]. Blocks, function signatures, operator chains,
//! method chains and the file itself have their own functions.

use crate::doc::{Doc, concat, group, indent};
use syntax::SyntaxKind::{self, *};
use syntax::{Element, Node, Token};

/// A token already emitted, as far as spacing is concerned.
#[derive(Clone, Copy)]
struct Tok {
    kind: SyntaxKind,
    parent: SyntaxKind,
}

#[derive(Clone)]
struct Comment<'t> {
    text: &'t str,
    /// A `//` comment, which ends its line.
    line: bool,
    /// A `///` comment.
    doc: bool,
    /// Nothing but spaces before it on its line.
    starts_line: bool,
    /// Nothing behind it on its line either. A `/* … */` before code stays there.
    own_line: bool,
    blank_before: bool,
}

/// A significant child of a node, with the comments around it.
#[derive(Clone)]
struct Piece<'t> {
    elem: Element<'t>,
    /// A blank line before the piece (before its leading comments, if any).
    blank_before: bool,
    /// A blank line between the leading comments and the element.
    elem_blank: bool,
    leading: Vec<Comment<'t>>,
    trailing: Vec<Comment<'t>>,
}

impl Piece<'_> {
    fn kind(&self) -> SyntaxKind {
        match self.elem {
            Element::Node(n) => n.kind(),
            Element::Token(t) => t.kind(),
        }
    }

    fn has_comments(&self) -> bool {
        !self.leading.is_empty() || !self.trailing.is_empty()
    }
}

/// The pieces of a list, with each comment at the part it is about. The one in
/// `f(/* why */ a)` is about the `a`, and so is one that follows a comma at the start
/// of a line, because the comma moves up to the part before it.
fn beside_their_parts<'t>(ps: &[Piece<'t>]) -> Vec<Piece<'t>> {
    let mut ps = ps.to_vec();
    for i in 0..ps.len().saturating_sub(2) {
        let is_comma = ps[i].kind() == COMMA;
        let starts_line = is_comma
            && (ps[i - 1].trailing.iter().any(|c| c.line)
                || ps[i].leading.iter().any(|c| c.line || c.own_line));
        // A `///` before the comma comes to stand above the next part, and no blank
        // line is behind documentation.
        let last = ps[i].trailing.last().or(ps[i].leading.last());
        if is_comma && last.is_some_and(|c| c.doc) {
            ps[i + 1].blank_before = false;
        }
        if (i == 0 || starts_line) && !ps[i].trailing.iter().any(|c| c.line) {
            let mut moved = std::mem::take(&mut ps[i].trailing);
            if !moved.is_empty() && ps[i + 1].leading.is_empty() {
                ps[i + 1].elem_blank = ps[i + 1].blank_before;
            }
            moved.append(&mut ps[i + 1].leading);
            ps[i + 1].leading = moved;
        }
    }
    ps
}

pub(crate) struct Layout<'t> {
    src: &'t str,
    last: Option<Tok>,
}

fn is_comment(k: SyntaxKind) -> bool {
    matches!(k, COMMENT | BLOCK_COMMENT | DOC_COMMENT | INNER_DOC_COMMENT)
}

fn is_item(k: SyntaxKind) -> bool {
    matches!(
        k,
        FN_DECL
            | STRUCT_DECL
            | ENUM_DECL
            | TRAIT_DECL
            | IMPL_DECL
            | TYPE_ALIAS
            | CONST_DECL
            | CONTRACT_DECL
            | DERIVE_DECL
            | TEST_DECL
            | TEST_GROUP
            | BENCH_DECL
            | FUZZ_DECL
            | SUBSCRIPT_DECL
            | ASSOC_TYPE
    )
}

fn is_postfix(k: SyntaxKind) -> bool {
    matches!(
        k,
        FIELD_EXPR | OPT_FIELD_EXPR | CALL_EXPR | INDEX_EXPR | GENERIC_EXPR
    )
}

/// Kinds of expression that end with a block: no `;` as a statement, no `,`
/// as an arm.
fn ends_with_block(n: Node) -> bool {
    match n.kind() {
        BLOCK | IF_EXPR | MATCH_EXPR | LOOP_EXPR | FOR_EXPR | WHILE_EXPR | SCOPE_EXPR
        | SELECT_EXPR | USING_EXPR | SYSTEM_EXPR | QUOTE_EXPR | MEASURE_EXPR => true,
        SPAWN_EXPR => n.child_nodes().last().is_some_and(|c| c.kind() == BLOCK),
        _ => false,
    }
}

impl<'t> Layout<'t> {
    pub(crate) fn new(src: &'t str) -> Self {
        Layout { src, last: None }
    }

    fn own_line(&self, lo: usize) -> bool {
        let before = &self.src[..lo];
        let start = before.rfind('\n').map_or(0, |i| i + 1);
        before[start..].trim().is_empty()
    }

    fn blank_before(&self, lo: usize) -> bool {
        self.src[..lo]
            .bytes()
            .rev()
            .take_while(u8::is_ascii_whitespace)
            .filter(|&b| b == b'\n')
            .count()
            >= 2
    }

    /// The significant children of `n`, and the comments after the last one.
    fn pieces(&self, n: Node<'t>) -> (Vec<Piece<'t>>, Vec<Comment<'t>>) {
        let mut out: Vec<Piece> = Vec::new();
        let mut leading: Vec<Comment> = Vec::new();
        for child in n.children() {
            match child {
                Element::Token(t) if t.kind() == WHITESPACE || t.kind() == EOF => {}
                Element::Token(t) if is_comment(t.kind()) => {
                    let (lo, hi) = (t.range().0 as usize, t.range().1 as usize);
                    let behind = self.src[hi..].split('\n').next().unwrap_or("");
                    let starts_line = self.own_line(lo);
                    let c = Comment {
                        text: t.text().trim_end(),
                        line: t.kind() != BLOCK_COMMENT,
                        doc: t.kind() == DOC_COMMENT,
                        starts_line,
                        own_line: starts_line && behind.trim().is_empty(),
                        blank_before: self.blank_before(lo),
                    };
                    match out.last_mut() {
                        Some(p) if !c.starts_line && leading.is_empty() => p.trailing.push(c),
                        _ => leading.push(c),
                    }
                }
                el => {
                    let lo = match el {
                        Element::Node(c) => c.range().0,
                        Element::Token(t) => t.range().0,
                    } as usize;
                    let blank = self.blank_before(lo);
                    out.push(Piece {
                        elem: el,
                        blank_before: leading.first().map_or(blank, |c| c.blank_before),
                        elem_blank: blank && !leading.is_empty(),
                        leading: std::mem::take(&mut leading),
                        trailing: Vec::new(),
                    });
                }
            }
        }
        (out, leading)
    }

    // ----- Emitting tokens and comments -----

    fn tok(&mut self, out: &mut Vec<Doc>, t: Token, parent: SyntaxKind, first: bool) {
        let cur = Tok {
            kind: t.kind(),
            parent,
        };
        if let Some(a) = self.last
            && space(a, cur, first)
        {
            out.push(Doc::Space);
        }
        out.push(Doc::Text(t.text().to_string()));
        self.last = Some(cur);
    }

    /// Text produced by the formatter itself, such as an added comma.
    fn raw(&mut self, out: &mut Vec<Doc>, text: &str, kind: SyntaxKind) {
        out.push(Doc::Text(text.to_string()));
        self.last = Some(Tok {
            kind,
            parent: ERROR_NODE,
        });
    }

    fn comments(&mut self, out: &mut Vec<Doc>, cs: &[Comment], keep_blanks: bool) {
        for (i, c) in cs.iter().enumerate() {
            if keep_blanks && i > 0 && c.blank_before {
                out.push(Doc::Newlines(2));
                self.last = None;
            }
            if c.own_line {
                out.push(Doc::OwnLine(c.text.to_string()));
                self.last = None;
            } else if c.line {
                out.push(Doc::Trailing(c.text.to_string()));
                self.last = None;
            } else {
                if self.last.is_some() {
                    out.push(Doc::Space);
                }
                out.push(Doc::Text(c.text.to_string()));
                self.last = Some(Tok {
                    kind: BLOCK_COMMENT,
                    parent: ERROR_NODE,
                });
            }
        }
    }

    fn elem(&mut self, out: &mut Vec<Doc>, el: Element<'t>, parent: SyntaxKind, first: bool) {
        match el {
            Element::Token(t) => self.tok(out, t, parent, first),
            Element::Node(n) => {
                let d = self.node(n, parent);
                out.push(d);
            }
        }
    }

    /// A piece with its comments; `keep_blanks` keeps blank lines between
    /// its leading comments and before the element (vertical layouts).
    fn piece(
        &mut self,
        out: &mut Vec<Doc>,
        p: &Piece<'t>,
        parent: SyntaxKind,
        first: bool,
        keep_blanks: bool,
    ) {
        self.comments(out, &p.leading, keep_blanks);
        if keep_blanks && p.elem_blank {
            out.push(Doc::Newlines(2));
            self.last = None;
        }
        self.elem(out, p.elem, parent, first);
        self.comments(out, &p.trailing, false);
    }

    // ----- Nodes -----

    pub(crate) fn node(&mut self, n: Node<'t>, parent: SyntaxKind) -> Doc {
        let mut out = Vec::new();
        match n.kind() {
            SOURCE_FILE => self.file(n, &mut out),
            STRING_EXPR | QUOTE_EXPR => self.verbatim(n, &mut out),
            BLOCK | ITEM_LIST | MATCH_ARMS | CATCH_ARMS | SELECT_EXPR | TEST_GROUP => {
                self.vertical(n, parent, &mut out)
            }
            FN_DECL => self.fn_decl(n, &mut out),
            // An `if`/`else` chain is one group: its blocks are all flat or
            // all broken.
            IF_EXPR if parent != IF_EXPR => {
                self.generic(n, &mut out);
                return group(out);
            }
            BIN_EXPR => self.binary(n, &mut out),
            OR_PAT => self.alternatives(n, &mut out),
            k if is_postfix(k) => self.chain(n, &mut out),
            _ => self.generic(n, &mut out),
        }
        concat(out)
    }

    fn generic(&mut self, n: Node<'t>, out: &mut Vec<Doc>) {
        let (ps, dangling) = self.pieces(n);
        self.seq(n.kind(), &ps, out, true);
        self.comments(out, &dangling, false);
    }

    /// Pieces in order, with any bracketed list among them laid out as a list.
    fn seq(&mut self, kind: SyntaxKind, ps: &[Piece<'t>], out: &mut Vec<Doc>, mut first: bool) {
        let mut i = 0;
        while i < ps.len() {
            if let Some(j) = matching(ps, i, kind) {
                self.list(kind, &ps[i..=j], out, first);
                first = false;
                i = j + 1;
                continue;
            }
            let p = &ps[i];
            self.piece(out, p, kind, first, false);
            first = false;
            if p.kind() == ATTRIBUTE_BLOCK || (is_item(kind) && p.kind() == ATTRIBUTE) {
                out.push(Doc::Newlines(1));
                self.last = None;
            }
            i += 1;
        }
    }

    /// Strings and `quote` bodies, as written.
    fn verbatim(&mut self, n: Node<'t>, out: &mut Vec<Doc>) {
        let first = n
            .tokens()
            .find(|t| !t.kind().is_trivia())
            .map_or(STRING, |t| t.kind());
        if let Some(a) = self.last
            && space(
                a,
                Tok {
                    kind: first,
                    parent: n.kind(),
                },
                true,
            )
        {
            out.push(Doc::Space);
        }
        out.push(Doc::Text(n.text().to_string()));
        let last = if n.kind() == QUOTE_EXPR {
            R_BRACE
        } else {
            STRING
        };
        self.last = Some(Tok {
            kind: last,
            parent: n.kind(),
        });
    }

    // ----- Lists -----

    fn list(&mut self, parent: SyntaxKind, ps: &[Piece<'t>], out: &mut Vec<Doc>, first: bool) {
        let ps = beside_their_parts(ps);
        let (open, close) = (&ps[0], &ps[ps.len() - 1]);
        let open_kind = open.kind();
        self.comments(out, &open.leading, false);
        self.elem(out, open.elem, parent, first);

        // Split the inside into items at the commas.
        struct Item<'a, 't> {
            pieces: Vec<&'a Piece<'t>>,
            comma: Option<&'a Piece<'t>>,
        }
        let mut items: Vec<Item> = Vec::new();
        let mut cur: Vec<&Piece> = Vec::new();
        let mut trailing_comma = false;
        for p in &ps[1..ps.len() - 1] {
            if p.kind() == COMMA {
                items.push(Item {
                    pieces: std::mem::take(&mut cur),
                    comma: Some(p),
                });
                trailing_comma = true;
            } else {
                cur.push(p);
                trailing_comma = false;
            }
        }
        if !cur.is_empty() {
            items.push(Item {
                pieces: cur,
                comma: None,
            });
        }
        items.retain(|it| !it.pieces.is_empty() || it.comma.is_some_and(|c| c.has_comments()));

        let comments = open.trailing.len()
            + close.leading.len()
            + items
                .iter()
                .map(|it| {
                    it.pieces.iter().filter(|p| p.has_comments()).count()
                        + it.comma.map_or(0, |c| c.leading.len() + c.trailing.len())
                })
                .sum::<usize>();

        if items.is_empty() && comments == 0 {
            self.last = None;
            self.piece(out, close, parent, false, false);
            return;
        }

        // The names of an import list are sorted.
        if parent == IMPORT_LIST && comments == 0 {
            items.sort_by_cached_key(|it| {
                let text: String = it.pieces.iter().map(|p| elem_text(p.elem)).collect();
                (text.to_lowercase(), text)
            });
        }

        let n_items = items.len();
        let single_semi = n_items == 1 && items[0].pieces.iter().any(|p| p.kind() == SEMI);
        let only_colon =
            n_items == 1 && items[0].pieces.len() == 1 && items[0].pieces[0].kind() == COLON;
        let keep_comma = open_kind == L_PAREN
            && n_items == 1
            && matches!(parent, PAREN_EXPR | TUPLE_EXPR | TUPLE_TYPE | TUPLE_PAT);
        let last_comma = if keep_comma {
            if trailing_comma { "," } else { "" }
        } else if single_semi || only_colon || parent == VISIBILITY {
            ""
        } else {
            "if-broken"
        };

        // Hugging: the last argument is broken instead of the list.
        let hug = parent == ARG_LIST
            && open_kind == L_PAREN
            && comments == 0
            && items.last().is_some_and(|it| {
                it.pieces.len() == 1 && huggable(it.pieces[0].elem, n_items == 1)
            });
        if hug {
            for (i, it) in items.iter().enumerate() {
                self.last = None;
                for p in &it.pieces {
                    self.piece(out, p, parent, false, false);
                }
                if i + 1 < n_items {
                    self.raw(out, ",", COMMA);
                    out.push(Doc::Space);
                }
            }
            self.last = None;
            self.piece(out, close, parent, false, false);
            return;
        }

        let pad = || {
            if open_kind == L_BRACE && parent != IMPORT_LIST {
                Doc::Line
            } else {
                Doc::Soft
            }
        };
        // A table of numbers fills its lines.
        let numbers = parent == LIST_EXPR
            && items.iter().all(|it| {
                let mut elems = it.pieces.iter().map(|p| p.elem);
                elems.all(is_number)
            });
        let mut force = false;
        let mut inner: Vec<Doc> = Vec::new();
        self.last = None;
        self.comments(&mut inner, &open.trailing, false);
        inner.push(pad());
        for (i, it) in items.iter().enumerate() {
            if i > 0 {
                if it.pieces.first().is_some_and(|p| p.blank_before) {
                    inner.push(Doc::Newlines(2));
                    force = true;
                } else if numbers {
                    inner.push(Doc::Fill);
                } else {
                    inner.push(Doc::Line);
                }
            }
            self.last = None;
            let last_trailing = it.pieces.last().map(|p| &p.trailing);
            for (k, p) in it.pieces.iter().enumerate() {
                // A blank line stays between two items, and not inside one.
                self.comments(&mut inner, &p.leading, k == 0);
                if k == 0 && p.elem_blank {
                    inner.push(Doc::Newlines(2));
                    self.last = None;
                }
                self.elem(&mut inner, p.elem, parent, k == 0);
                if k + 1 < it.pieces.len() {
                    self.comments(&mut inner, &p.trailing, false);
                }
            }
            if i + 1 < n_items {
                self.raw(&mut inner, ",", COMMA);
            } else if last_comma == "if-broken" {
                inner.push(Doc::IfBreak(",".into()));
            } else if !last_comma.is_empty() {
                self.raw(&mut inner, ",", COMMA);
            }
            if let Some(t) = last_trailing {
                self.comments(&mut inner, t, false);
            }
            if let Some(c) = it.comma {
                self.comments(&mut inner, &c.leading, false);
                self.comments(&mut inner, &c.trailing, false);
            }
            // A struct or variant body with an invariant or with attributes on
            // its members is always broken.
            let has_attr = |p: &&Piece| matches!(p.elem, Element::Node(m) if m.child_nodes().any(|c| matches!(c.kind(), ATTRIBUTE | ATTRIBUTE_BLOCK)));
            if it.pieces.iter().any(|p| p.kind() == INVARIANT)
                || (matches!(parent, FIELD_LIST | VARIANT_LIST) && it.pieces.iter().any(has_attr))
            {
                force = true;
            }
        }
        if !close.leading.is_empty() {
            if !items.is_empty() {
                inner.push(Doc::Line);
            }
            self.last = None;
            self.comments(&mut inner, &close.leading, true);
        }
        let mut g = vec![indent(inner), pad()];
        if force {
            g.push(Doc::BreakParent);
        }
        self.last = None;
        self.elem(&mut g, close.elem, parent, false);
        out.push(group(g));
        self.comments(out, &close.trailing, false);
    }

    // ----- Vertical layouts: blocks, item lists, arms -----

    fn vertical(&mut self, n: Node<'t>, parent: SyntaxKind, out: &mut Vec<Doc>) {
        let kind = n.kind();
        let (ps, dangling) = self.pieces(n);
        let Some(open) = ps.iter().position(|p| p.kind() == L_BRACE) else {
            return self.generic(n, out);
        };
        let close = ps
            .iter()
            .rposition(|p| p.kind() == R_BRACE)
            .filter(|&c| c > open);
        let Some(close) = close else {
            return self.generic(n, out);
        };
        self.seq(kind, &ps[..open], out, true);
        self.piece_no_trailing(out, &ps[open], kind, open == 0);

        // The elements; commas and stray `;` are attached to the element before.
        let arms = matches!(kind, MATCH_ARMS | CATCH_ARMS | SELECT_EXPR);
        let mut elems: Vec<(&Piece, Vec<&Piece>)> = Vec::new();
        for p in &ps[open + 1..close] {
            match (p.kind(), elems.last_mut()) {
                (COMMA | SEMI, Some((_, glued))) => glued.push(p),
                _ => elems.push((p, Vec::new())),
            }
        }
        let open_trailing = &ps[open].trailing;
        let dangling_inner = &ps[close].leading;
        let no_comments = open_trailing.is_empty()
            && dangling_inner.is_empty()
            && elems
                .iter()
                .all(|(p, g)| !p.has_comments() && g.iter().all(|q| !q.has_comments()));

        if elems.is_empty() && no_comments {
            self.last = None;
            self.piece(out, &ps[close], kind, false, false);
            return self.comments(out, &dangling, false);
        }

        let flat_ok = matches!(kind, BLOCK | CATCH_ARMS)
            && no_comments
            && elems.len() == 1
            && !matches!(
                parent,
                FN_DECL | TEST_DECL | BENCH_DECL | FUZZ_DECL | DERIVE_DECL | SUBSCRIPT_DECL
            );

        let mut inner = Vec::new();
        self.comments(&mut inner, open_trailing, false);
        for (i, (p, glued)) in elems.iter().enumerate() {
            inner.push(if flat_ok {
                Doc::Line
            } else if i > 0 && p.blank_before {
                Doc::Newlines(2)
            } else {
                Doc::Newlines(1)
            });
            self.last = None;
            self.comments(&mut inner, &p.leading, true);
            if p.elem_blank {
                inner.push(Doc::Newlines(2));
            }
            self.elem(&mut inner, p.elem, kind, false);
            let mut comments: Vec<&Comment> = p.trailing.iter().collect();
            for q in glued {
                comments.extend(q.leading.iter());
                if q.kind() == SEMI {
                    self.elem(&mut inner, q.elem, kind, false);
                }
                comments.extend(q.trailing.iter());
            }
            if arms && let Element::Node(arm) = p.elem {
                let body = arm.child_nodes().last();
                if body.is_some_and(ends_with_block) {
                } else if flat_ok {
                    inner.push(Doc::IfBreak(",".into()));
                } else {
                    self.raw(&mut inner, ",", COMMA);
                }
            }
            for c in comments {
                self.comments(&mut inner, std::slice::from_ref(c), false);
            }
        }
        if !dangling_inner.is_empty() {
            let blank = dangling_inner[0].blank_before && !elems.is_empty();
            inner.push(Doc::Newlines(if blank { 2 } else { 1 }));
            self.last = None;
            self.comments(&mut inner, dangling_inner, true);
        }
        let mut v = vec![indent(inner)];
        v.push(if flat_ok { Doc::Line } else { Doc::Newlines(1) });
        self.last = None;
        self.elem(&mut v, ps[close].elem, kind, false);
        self.comments(&mut v, &ps[close].trailing, false);
        // The blocks of an `if` chain break with the chain's group.
        out.push(if flat_ok && parent != IF_EXPR {
            group(v)
        } else {
            concat(v)
        });
        self.seq(kind, &ps[close + 1..], out, false);
        self.comments(out, &dangling, false);
    }

    fn piece_no_trailing(
        &mut self,
        out: &mut Vec<Doc>,
        p: &Piece<'t>,
        parent: SyntaxKind,
        first: bool,
    ) {
        self.comments(out, &p.leading, false);
        self.elem(out, p.elem, parent, first);
    }

    // ----- The file -----

    fn file(&mut self, n: Node<'t>, out: &mut Vec<Doc>) {
        let (ps, dangling) = self.pieces(n);
        let imports = ps.iter().take_while(|p| p.kind() == IMPORT).count();
        let mut any = false;
        if imports > 0 {
            // Comments above the first import stay at the top of the file.
            self.comments(out, &ps[0].leading, true);
            if !ps[0].leading.is_empty() {
                out.push(Doc::Newlines(if ps[0].elem_blank { 2 } else { 1 }));
            }
            let mut sorted: Vec<&Piece> = ps[..imports].iter().collect();
            sorted.sort_by_cached_key(|p| import_key(p.elem));
            let mut group_of_last = None;
            for (i, p) in sorted.iter().enumerate() {
                let g = import_key(p.elem).0;
                if i > 0 {
                    out.push(Doc::Newlines(if group_of_last == Some(g) { 1 } else { 2 }));
                }
                group_of_last = Some(g);
                self.last = None;
                if !std::ptr::eq(*p, &ps[0]) {
                    self.comments(out, &p.leading, false);
                    if !p.leading.is_empty() {
                        out.push(Doc::Newlines(1));
                        self.last = None;
                    }
                }
                self.elem(out, p.elem, SOURCE_FILE, false);
                self.comments(out, &p.trailing, false);
            }
            any = true;
        }
        for (i, p) in ps.iter().enumerate().skip(imports) {
            if any {
                let blank = (i == imports && imports > 0) || p.blank_before;
                out.push(Doc::Newlines(if blank { 2 } else { 1 }));
            }
            self.last = None;
            self.piece(out, p, SOURCE_FILE, false, true);
            any = true;
        }
        if !dangling.is_empty() {
            if any {
                out.push(Doc::Newlines(if dangling[0].blank_before { 2 } else { 1 }));
                self.last = None;
            }
            self.comments(out, &dangling, true);
        }
    }

    // ----- Function signatures -----

    fn fn_decl(&mut self, n: Node<'t>, out: &mut Vec<Doc>) {
        let (ps, dangling) = self.pieces(n);
        let is_clause = |p: &Piece| {
            matches!(
                p.kind(),
                FAILS_CLAUSE | WITH_CLAUSE | WHERE_CLAUSE | CONTRACT_CLAUSES
            )
        };
        let Some(first_clause) = ps.iter().position(is_clause) else {
            self.seq(FN_DECL, &ps, out, true);
            return self.comments(out, &dangling, false);
        };
        let end = ps[first_clause..]
            .iter()
            .position(|p| !is_clause(p))
            .map_or(ps.len(), |k| first_clause + k);
        let clauses = &ps[first_clause..end];
        let pad = clauses
            .iter()
            .map(|p| clause_word(p.elem).len())
            .max()
            .unwrap_or(0);
        let force = clauses
            .iter()
            .any(|p| matches!(p.kind(), WHERE_CLAUSE | CONTRACT_CLAUSES));

        // Attributes go before the group, each on its own line, and so does `export`.
        let attrs = ps[..first_clause]
            .iter()
            .take_while(|p| matches!(p.kind(), ATTRIBUTE | ATTRIBUTE_BLOCK | VISIBILITY))
            .count();
        self.seq(FN_DECL, &ps[..attrs], out, true);
        // Doc comments before the `fn` stay outside the group.
        if let Some(p) = ps.get(attrs) {
            self.comments(out, &p.leading, false);
        }

        let mut g = Vec::new();
        for (k, p) in ps[attrs..first_clause].iter().enumerate() {
            if k > 0 {
                self.comments(&mut g, &p.leading, false);
            }
            self.elem(&mut g, p.elem, FN_DECL, attrs == 0 && k == 0);
            self.comments(&mut g, &p.trailing, false);
        }
        let mut ind = Vec::new();
        for p in clauses {
            ind.push(Doc::Line);
            self.last = None;
            self.comments(&mut ind, &p.leading, false);
            if let Element::Node(c) = p.elem {
                self.clause(c, pad, &mut ind);
            }
            self.comments(&mut ind, &p.trailing, false);
        }
        let body = ps.get(end);
        g.push(indent(ind));
        if body.is_some_and(|b| b.kind() == BLOCK) {
            g.push(Doc::Line);
        }
        if force {
            g.push(Doc::BreakParent);
        }
        out.push(group(g));
        if let Some(b) = body {
            if b.kind() == BLOCK {
                self.last = None;
            }
            self.piece(out, b, FN_DECL, false, false);
        }
        let rest = if body.is_some() { end + 1 } else { end };
        self.seq(FN_DECL, &ps[rest.min(ps.len())..], out, false);
        self.comments(out, &dangling, false);
    }

    /// `fails E1, E2`, with the word padded when the signature is broken.
    fn clause(&mut self, c: Node<'t>, pad: usize, out: &mut Vec<Doc>) {
        let (ps, dangling) = self.pieces(c);
        if let Some(word) = ps.first() {
            self.comments(out, &word.leading, false);
            self.elem(out, word.elem, c.kind(), true);
            let len = elem_text(word.elem).len();
            if pad > len && !word.trailing.iter().any(|c| c.line) {
                out.push(Doc::IfBreak(" ".repeat(pad - len)));
            }
            self.comments(out, &word.trailing, false);
        }
        self.seq(c.kind(), ps.get(1..).unwrap_or(&[]), out, false);
        self.comments(out, &dangling, false);
    }

    // ----- Operator chains -----

    fn binary(&mut self, n: Node<'t>, out: &mut Vec<Doc>) {
        let mut parts: Vec<Part> = Vec::new();
        if !self.collect_binary(n, level(n), &mut parts) {
            return self.generic(n, out);
        }
        let mut first = Vec::new();
        let mut rest = Vec::new();
        for part in parts {
            match part {
                Part::Operand(o) if first.is_empty() => {
                    let d = self.node(o, BIN_EXPR);
                    first.push(d);
                }
                Part::Operand(o) => {
                    self.last = None;
                    let d = self.node(o, BIN_EXPR);
                    rest.push(d);
                }
                Part::Op(op) => {
                    rest.push(Doc::Line);
                    rest.push(Doc::Text(op));
                    rest.push(Doc::Space);
                }
            }
        }
        first.push(indent(rest));
        out.push(group(first));
    }

    /// `A | B | C`: a line can end before each `|`.
    fn alternatives(&mut self, n: Node<'t>, out: &mut Vec<Doc>) {
        let (ps, dangling) = self.pieces(n);
        if !dangling.is_empty() || ps.iter().any(Piece::has_comments) {
            return self.generic(n, out);
        }
        let mut g = Vec::new();
        let mut rest = Vec::new();
        for (i, p) in ps.iter().enumerate() {
            if i == 0 {
                self.elem(&mut g, p.elem, OR_PAT, true);
            } else if p.kind() == PIPE {
                rest.extend([Doc::Line, Doc::Text("|".into()), Doc::Space]);
                self.last = None;
            } else {
                self.elem(&mut rest, p.elem, OR_PAT, false);
            }
        }
        g.push(indent(rest));
        out.push(group(g));
    }

    /// Flattens a chain of operators of one level; `false` when it has
    /// comments or errors, which the generic layout handles.
    fn collect_binary(&self, n: Node<'t>, lvl: u8, parts: &mut Vec<Part<'t>>) -> bool {
        let (ps, dangling) = self.pieces(n);
        if !dangling.is_empty() || ps.iter().any(Piece::has_comments) || ps.len() < 3 {
            return false;
        }
        let (Element::Node(lhs), Element::Node(rhs)) = (ps[0].elem, ps[ps.len() - 1].elem) else {
            return false;
        };
        let op: String = ps[1..ps.len() - 1]
            .iter()
            .map(|p| elem_text(p.elem))
            .collect();
        if lhs.kind() == BIN_EXPR && level(lhs) == lvl && lvl != 1 {
            if !self.collect_binary(lhs, lvl, parts) {
                return false;
            }
        } else {
            parts.push(Part::Operand(lhs));
        }
        parts.push(Part::Op(op));
        if rhs.kind() == BIN_EXPR && level(rhs) == lvl && lvl == 1 {
            self.collect_binary(rhs, lvl, parts)
        } else {
            parts.push(Part::Operand(rhs));
            true
        }
    }

    /// Method chains: `a.b().c().d()` breaks before each `.` when it has at
    /// least three calls and doesn't fit.
    fn chain(&mut self, n: Node<'t>, out: &mut Vec<Doc>) {
        let mut suffix: Vec<(Piece<'t>, SyntaxKind)> = Vec::new();
        let mut cur = n;
        let head = loop {
            let (mut ps, dangling) = self.pieces(cur);
            if !dangling.is_empty() || ps.is_empty() || ps.iter().any(Piece::has_comments) {
                return self.generic(n, out);
            }
            let rest: Vec<(Piece, SyntaxKind)> = ps.drain(1..).map(|p| (p, cur.kind())).collect();
            suffix.splice(0..0, rest);
            match ps.pop().unwrap() {
                Piece {
                    elem: Element::Node(c),
                    ..
                } if is_postfix(c.kind()) => cur = c,
                p @ Piece {
                    elem: Element::Node(_),
                    ..
                } => break (p, cur.kind()),
                _ => return self.generic(n, out),
            }
        };
        // Segments start at each `.` or `?.`.
        let mut segments: Vec<Vec<(Piece, SyntaxKind)>> = vec![Vec::new()];
        for s in suffix {
            if matches!(s.0.kind(), DOT | QUESTION_DOT) {
                segments.push(Vec::new());
            }
            segments.last_mut().unwrap().push(s);
        }
        let is_call = |seg: &Vec<(Piece, SyntaxKind)>| {
            seg.iter()
                .any(|(p, parent)| *parent == CALL_EXPR && p.kind() == ARG_LIST)
        };
        let mut head_part: Vec<(Piece, SyntaxKind)> = vec![head];
        let mut segs = segments.into_iter().peekable();
        head_part.extend(segs.next().unwrap());
        while segs.peek().is_some_and(|s| !is_call(s)) {
            head_part.extend(segs.next().unwrap());
        }
        // A short or capitalised name keeps its first call: `Router.new()`.
        if head_part.len() == 1 && segs.peek().is_some() {
            let name = elem_text(head_part[0].0.elem);
            let short = name.chars().count() <= 4 || name.starts_with(char::is_uppercase);
            if short && matches!(head_part[0].0.kind(), NAME_REF | SELF_TYPE) {
                head_part.extend(segs.next().unwrap());
            }
        }
        let mut calls: Vec<Vec<(Piece, SyntaxKind)>> = Vec::new();
        for seg in segs {
            match calls.last_mut() {
                Some(last) if !is_call(&seg) => last.extend(seg),
                // A field behind the first line's call stays there too.
                None if !is_call(&seg) => head_part.extend(seg),
                _ => calls.push(seg),
            }
        }

        let mut g = Vec::new();
        for (i, (p, parent)) in head_part.iter().enumerate() {
            self.piece(&mut g, p, *parent, i == 0, false);
        }
        if calls.len() >= 3 {
            let mut ind = Vec::new();
            for seg in &calls {
                ind.push(Doc::Soft);
                self.last = None;
                for (p, parent) in seg {
                    self.piece(&mut ind, p, *parent, false, false);
                }
            }
            g.push(indent(ind));
            out.push(group(g));
        } else {
            for seg in &calls {
                for (p, parent) in seg {
                    self.piece(&mut g, p, *parent, false, false);
                }
            }
            out.extend(g);
        }
    }
}

enum Part<'t> {
    Operand(Node<'t>),
    Op(String),
}

/// The precedence level of the operator of a binary expression.
fn level(n: Node) -> u8 {
    let mut tokens = n.children().filter_map(|c| match c {
        Element::Token(t) if !t.kind().is_trivia() => Some(t.kind()),
        _ => None,
    });
    while let Some(t) = tokens.next() {
        match t {
            QUESTION2 => return 1,
            PIPE2 => return 2,
            AMP2 => return 3,
            GT if tokens.next() == Some(GT) => return 9,
            EQ2 | NEQ | LT | LTEQ | GT | IN_KW => return 4,
            PLUS | MINUS | PLUSPERCENT | MINUSPERCENT => return 10,
            STAR | SLASH | PERCENT | STARPERCENT => return 11,
            PIPE => return 6,
            CARET => return 7,
            AMP => return 8,
            SHL => return 9,
            _ => {}
        }
    }
    0
}

fn elem_text(e: Element) -> String {
    match e {
        Element::Token(t) => t.text().to_string(),
        Element::Node(n) => n
            .tokens()
            .filter(|t| !t.kind().is_trivia())
            .map(|t| t.text())
            .collect(),
    }
}

/// The word of a signature clause: `fails`, `with`, `where`, `requires` or
/// `ensures`.
fn clause_word(e: Element) -> String {
    match e {
        Element::Node(n) => n
            .tokens()
            .find(|t| !t.kind().is_trivia())
            .map_or(String::new(), |t| t.text().to_string()),
        Element::Token(t) => t.text().to_string(),
    }
}

/// The sort key of an import: its group (standard library, other packages,
/// the current package), then its text.
fn import_key(e: Element) -> (u8, String, String) {
    let Element::Node(n) = e else {
        return (1, String::new(), String::new());
    };
    let (mut path, mut rest) = (String::new(), String::new());
    for c in n.children() {
        match c {
            Element::Node(p) if p.kind() == IMPORT_PATH => path = elem_text(c),
            Element::Node(list) if list.kind() == IMPORT_LIST => {
                // The names in the order the formatter gives them.
                let mut names: Vec<String> = list
                    .child_nodes()
                    .map(|i| elem_text(Element::Node(i)))
                    .collect();
                names.sort_by_cached_key(|n| (n.to_lowercase(), n.clone()));
                rest.push_str(&names.join(","));
            }
            Element::Token(t) if t.kind() == IMPORT_KW || t.kind().is_trivia() => {}
            c => rest.push_str(&elem_text(c)),
        }
    }
    let group = if path == "std" || path.starts_with("std/") {
        0
    } else if path.starts_with('~') {
        2
    } else {
        1
    };
    // A module sorts before its submodules, a plain import before a list.
    let rest = if rest == ";" { String::new() } else { rest };
    (group, path.replace('/', "\u{0}"), rest)
}

/// Whether an item of a list is a number or a byte, such as `-1` or `b'a'`.
fn is_number(e: Element) -> bool {
    match e {
        Element::Token(t) => matches!(t.kind(), INT | FLOAT | BYTE | MINUS),
        Element::Node(n) => {
            matches!(n.kind(), LITERAL | PREFIX_EXPR)
                && n.children().all(|c| match c {
                    Element::Token(t) if t.kind().is_trivia() => true,
                    c => is_number(c),
                })
        }
    }
}

/// Whether an argument can carry the line breaks of its list (hugging).
fn huggable(e: Element, only: bool) -> bool {
    let Element::Node(n) = e else { return false };
    let n = match n.kind() {
        ARG => match n.child_nodes().last() {
            Some(inner) => inner,
            None => return false,
        },
        _ => n,
    };
    match n.kind() {
        CLOSURE => n.child_nodes().last().is_some_and(|b| b.kind() == BLOCK),
        STRING_EXPR => n.text().contains('\n'),
        STRUCT_LIT | LIST_EXPR | MAP_EXPR | CALL_EXPR => only,
        _ => false,
    }
}

/// When the piece at `i` opens a bracketed list whose closing bracket is
/// also a child of the node, the index of that bracket.
fn matching(ps: &[Piece], i: usize, parent: SyntaxKind) -> Option<usize> {
    let open = ps[i].kind();
    let close = match open {
        L_PAREN => R_PAREN,
        L_BRACK => R_BRACK,
        L_BRACE => R_BRACE,
        LT if matches!(parent, TYPE_ARGS | GENERIC_PARAMS) => GT,
        _ => return None,
    };
    let mut depth = 0;
    for (j, p) in ps.iter().enumerate().skip(i) {
        let k = p.kind();
        if k == open {
            depth += 1;
        } else if k == close {
            depth -= 1;
            if depth == 0 {
                return Some(j);
            }
        }
    }
    None
}

/// Whether one space goes between the tokens `a` and `b`. `b_first` says
/// whether `b` is the first token of its node.
fn space(a: Tok, b: Tok, b_first: bool) -> bool {
    let generic = |k: SyntaxKind| matches!(k, TYPE_ARGS | GENERIC_PARAMS);
    // The name of a function or behind a `.` can be a keyword: `child.spawn()`.
    let named = matches!(a.parent, FN_DECL | FIELD_EXPR | OPT_FIELD_EXPR);
    // After `a`.
    match a.kind {
        L_PAREN | L_BRACK | DOT | QUESTION_DOT => return false,
        AT if matches!(a.parent, ATTRIBUTE | ATTRIBUTE_BLOCK | SYSTEM_EXPR) => return false,
        MINUS if matches!(a.parent, PREFIX_EXPR | LITERAL_PAT | RANGE_PAT) => return false,
        AMP | BANG | TILDE if matches!(a.parent, PREFIX_EXPR | MATCH_EXPR) => return false,
        DOT2 | DOT2EQ => return false,
        TILDE | SLASH | MINUS if a.parent == IMPORT_PATH => return false,
        LT if generic(a.parent) => return false,
        GT if generic(a.parent) => {
            return !matches!(
                b.kind,
                L_PAREN | DOT | QUESTION_DOT | COMMA | R_PAREN | R_BRACK | GT | SEMI | COLON
            );
        }
        // `>=`, `>>` and `>>=`.
        GT if matches!(a.parent, BIN_EXPR | ASSIGN_STMT)
            && matches!(b.kind, GT | EQ)
            && b.parent == a.parent =>
        {
            return false;
        }
        _ => {}
    }
    // Before `b`.
    match b.kind {
        COMMA | SEMI | R_PAREN | R_BRACK | QUESTION_DOT | COLON => false,
        // `comptime.embed_file(…)` has the form of a case.
        DOT => matches!(b.parent, VARIANT_EXPR | VARIANT_PAT) && b_first && a.kind != COMPTIME_KW,
        DOT2 | DOT2EQ => b_first,
        SLASH | MINUS if b.parent == IMPORT_PATH => false,
        LT | GT if generic(b.parent) => false,
        L_PAREN => {
            !(matches!(
                a.kind,
                IDENT
                    | R_PAREN
                    | R_BRACK
                    | FN_KW
                    | SELF_KW
                    | SELF_TYPE_KW
                    | EXPORT_KW
                    | STRING
                    | PARALLEL_KW
            ) || (a.kind == GT && generic(a.parent))
                || a.parent == ATTRIBUTE
                || named)
        }
        L_BRACK => {
            !(named
                || matches!(a.kind, IDENT | R_PAREN | R_BRACK | FN_KW | SELF_KW | STRING)
                || (a.kind == GT && generic(a.parent)))
        }
        _ => true,
    }
}
