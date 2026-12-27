//! The lossless syntax tree.
//!
//! The tree is one array of elements in preorder. A node element stores how
//! many elements follow it inside the node; a token element stores the index
//! of its token. Every token of the source, whitespace and comments included,
//! appears exactly once, so the source text can be rebuilt from the tree.
//!
//! Whitespace and comments go to the innermost node that is open when they
//! appear, except that the doc comments (`///`) right before an item belong to
//! that item.

use crate::kind::SyntaxKind::{self, *};
use crate::lexer::Lexed;
use crate::parser::Event;
use std::fmt::Write as _;

/// A syntax error: a byte range and a message.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ParseError {
    pub lo: u32,
    pub hi: u32,
    pub message: String,
    /// What to write instead, for a construct of another language (`E0001`).
    pub instead: Option<String>,
}

#[derive(Clone, Copy, Debug)]
struct Elem {
    kind: SyntaxKind,
    /// For a node: the number of elements inside it. For a token: its index.
    data: u32,
}

/// The result of parsing a file.
#[derive(Debug)]
pub struct Parse {
    text: String,
    lexed: Lexed,
    elems: Vec<Elem>,
    pub errors: Vec<ParseError>,
}

/// A node of a [`Parse`].
#[derive(Clone, Copy)]
pub struct Node<'t> {
    tree: &'t Parse,
    idx: u32,
}

/// A token of a [`Parse`].
#[derive(Clone, Copy)]
pub struct Token<'t> {
    tree: &'t Parse,
    index: u32,
}

/// A node or a token.
#[derive(Clone, Copy)]
pub enum Element<'t> {
    Node(Node<'t>),
    Token(Token<'t>),
}

impl Parse {
    pub(crate) fn build(
        text: String,
        lexed: Lexed,
        events: Vec<Event>,
        mut errors: Vec<ParseError>,
    ) -> Parse {
        for e in &lexed.errors {
            errors.push(ParseError {
                lo: e.lo,
                hi: e.hi,
                message: e.message.clone(),
                instead: None,
            });
        }
        errors.sort_by_key(|e| (e.lo, e.hi));
        let mut b = Builder {
            lexed: &lexed,
            raw: 0,
            elems: Vec::with_capacity(lexed.len() * 2),
            open: Vec::new(),
        };
        b.run(events);
        let elems = b.elems;
        Parse {
            text,
            lexed,
            elems,
            errors,
        }
    }

    /// The source text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The root node, a `SOURCE_FILE`.
    pub fn root(&self) -> Node<'_> {
        Node { tree: self, idx: 0 }
    }

    /// The node with this [`id`](Node::id).
    pub fn node(&self, id: u32) -> Node<'_> {
        Node {
            tree: self,
            idx: id,
        }
    }

    /// The tree as nested lists of kinds and significant tokens, without
    /// whitespace or comments: `(FN_DECL fn main (PARAM_LIST ( )) …)`.
    /// One top-level item per line. For tests and `tsootr parse`.
    pub fn sexp(&self) -> String {
        let mut out = String::new();
        for child in self.root().children() {
            if let Element::Node(n) = child {
                sexp(n, &mut out);
                out.push('\n');
            }
        }
        out
    }

    /// The number of nodes and tokens in the tree.
    pub fn elem_count(&self) -> usize {
        self.elems.len()
    }

    /// An indented dump of the tree, one element per line, for tests.
    pub fn dump(&self) -> String {
        let mut out = String::new();
        dump(self.root(), 0, &mut out);
        out
    }
}

fn sexp(node: Node, out: &mut String) {
    let _ = write!(out, "({:?}", node.kind());
    for child in node.children() {
        match child {
            Element::Node(n) => {
                out.push(' ');
                sexp(n, out);
            }
            Element::Token(t) if !t.kind().is_trivia() && t.kind() != EOF => {
                out.push(' ');
                out.push_str(t.text());
            }
            Element::Token(_) => {}
        }
    }
    out.push(')');
}

fn dump(node: Node, depth: usize, out: &mut String) {
    let (lo, hi) = node.range();
    let _ = writeln!(
        out,
        "{:indent$}{:?}@{lo}..{hi}",
        "",
        node.kind(),
        indent = depth * 2
    );
    for child in node.children() {
        match child {
            Element::Node(n) => dump(n, depth + 1, out),
            Element::Token(t) => {
                let (lo, hi) = t.range();
                let _ = writeln!(
                    out,
                    "{:indent$}{:?}@{lo}..{hi} {:?}",
                    "",
                    t.kind(),
                    t.text(),
                    indent = (depth + 1) * 2
                );
            }
        }
    }
}

impl<'t> Node<'t> {
    /// The position of the node in its tree: the same for the same text.
    pub fn id(self) -> u32 {
        self.idx
    }

    pub fn kind(self) -> SyntaxKind {
        self.tree.elems[self.idx as usize].kind
    }

    fn size(self) -> u32 {
        self.tree.elems[self.idx as usize].data
    }

    /// The children, nodes and tokens, in order.
    pub fn children(self) -> impl Iterator<Item = Element<'t>> + 't {
        let tree = self.tree;
        let end = self.idx + 1 + self.size();
        let mut i = self.idx + 1;
        std::iter::from_fn(move || {
            if i >= end {
                return None;
            }
            let e = tree.elems[i as usize];
            let el = if e.kind.is_token() {
                i += 1;
                Element::Token(Token {
                    tree,
                    index: e.data,
                })
            } else {
                let n = Node { tree, idx: i };
                i += 1 + e.data;
                Element::Node(n)
            };
            Some(el)
        })
    }

    /// The child nodes.
    pub fn child_nodes(self) -> impl Iterator<Item = Node<'t>> + 't {
        self.children().filter_map(|c| match c {
            Element::Node(n) => Some(n),
            Element::Token(_) => None,
        })
    }

    /// The node and every node inside it, each before those it contains.
    pub fn all_nodes(self) -> impl Iterator<Item = Node<'t>> + 't {
        let tree = self.tree;
        let range = self.idx..self.idx + 1 + self.size();
        range
            .filter(|i| !tree.elems[*i as usize].kind.is_token())
            .map(|idx| Node { tree, idx })
    }

    /// The nodes that contain this one, from the root of the tree on.
    pub fn around(self) -> Vec<Node<'t>> {
        let mut all = Vec::new();
        let mut at = Node {
            tree: self.tree,
            idx: 0,
        };
        while at.idx != self.idx {
            all.push(at);
            let inside = |n: &Node| n.idx <= self.idx && self.idx <= n.idx + n.size();
            match at.child_nodes().find(inside) {
                Some(n) => at = n,
                None => break,
            }
        }
        all
    }

    /// Every token inside the node, in order.
    pub fn tokens(self) -> impl DoubleEndedIterator<Item = Token<'t>> + 't {
        let tree = self.tree;
        let range = self.idx as usize + 1..(self.idx + 1 + self.size()) as usize;
        tree.elems[range]
            .iter()
            .filter(|e| e.kind.is_token())
            .map(move |e| Token {
                tree,
                index: e.data,
            })
    }

    /// The byte range the node covers. An empty node covers an empty range
    /// where it would be.
    pub fn range(self) -> (u32, u32) {
        let mut toks = self.tokens();
        match toks.next() {
            Some(first) => {
                let last = self.tokens().next_back().unwrap();
                (first.range().0, last.range().1)
            }
            None => {
                // The position of the next token after the node, if any.
                let after = self.tree.elems[(self.idx + 1 + self.size()) as usize..]
                    .iter()
                    .find(|e| e.kind.is_token())
                    .map(|e| self.tree.lexed.range(e.data as usize).0)
                    .unwrap_or(self.tree.text.len() as u32);
                (after, after)
            }
        }
    }

    /// The source text of the node.
    pub fn text(self) -> &'t str {
        let (lo, hi) = self.range();
        &self.tree.text[lo as usize..hi as usize]
    }
}

impl<'t> Token<'t> {
    pub fn kind(self) -> SyntaxKind {
        self.tree.lexed.kind(self.index as usize)
    }

    pub fn range(self) -> (u32, u32) {
        self.tree.lexed.range(self.index as usize)
    }

    pub fn text(self) -> &'t str {
        self.tree.lexed.text(&self.tree.text, self.index as usize)
    }
}

impl std::fmt::Debug for Node<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (lo, hi) = self.range();
        write!(f, "{:?}@{lo}..{hi}", self.kind())
    }
}

impl std::fmt::Debug for Token<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (lo, hi) = self.range();
        write!(f, "{:?}@{lo}..{hi} {:?}", self.kind(), self.text())
    }
}

impl std::fmt::Debug for Element<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Element::Node(n) => n.fmt(f),
            Element::Token(t) => t.fmt(f),
        }
    }
}

/// Nodes that take the doc comments written right before them.
fn takes_doc_comments(kind: SyntaxKind) -> bool {
    matches!(
        kind,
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
            | FIELD
            | VARIANT
            | ASSOC_TYPE
            | SUBSCRIPT_DECL
    )
}

struct Builder<'a> {
    lexed: &'a Lexed,
    /// The next raw token (significant or not) to place.
    raw: usize,
    elems: Vec<Elem>,
    /// Open nodes: their element index.
    open: Vec<usize>,
}

impl Builder<'_> {
    fn run(&mut self, mut events: Vec<Event>) {
        let mut parents = Vec::new();
        for i in 0..events.len() {
            match std::mem::replace(&mut events[i], Event::Tombstone) {
                Event::Start {
                    kind,
                    forward_parent,
                } => {
                    // Collect this node and the nodes that `precede` put around it,
                    // then open them outermost first.
                    parents.clear();
                    parents.push(kind);
                    let mut fp = forward_parent;
                    let mut j = i;
                    while let Some(d) = fp {
                        j += d as usize;
                        fp = match std::mem::replace(&mut events[j], Event::Tombstone) {
                            Event::Start {
                                kind,
                                forward_parent,
                            } => {
                                parents.push(kind);
                                forward_parent
                            }
                            _ => unreachable!(),
                        };
                    }
                    for k in parents.drain(..).rev() {
                        self.start(k);
                    }
                }
                Event::Finish => self.finish(),
                Event::Token => self.token(),
                Event::Tombstone => {}
            }
        }
    }

    fn is_trivia(&self, i: usize) -> bool {
        self.lexed.kind(i).is_trivia()
    }

    fn push_raw(&mut self, i: usize) {
        self.elems.push(Elem {
            kind: self.lexed.kind(i),
            data: i as u32,
        });
    }

    fn start(&mut self, kind: SyntaxKind) {
        if !self.open.is_empty() {
            // Trivia before the node goes to the parent, except a final run of
            // doc comments for nodes that take them.
            let mut end = self.raw;
            while end < self.lexed.len() && self.is_trivia(end) {
                end += 1;
            }
            let mut split = end;
            if takes_doc_comments(kind) {
                let mut k = end;
                while k > self.raw {
                    let kk = self.lexed.kind(k - 1);
                    if kk == DOC_COMMENT {
                        split = k - 1;
                    } else if kk != WHITESPACE {
                        break;
                    }
                    k -= 1;
                }
            }
            while self.raw < split {
                self.push_raw(self.raw);
                self.raw += 1;
            }
        }
        self.open.push(self.elems.len());
        self.elems.push(Elem { kind, data: 0 });
    }

    fn finish(&mut self) {
        if self.open.len() == 1 {
            // The root takes every remaining token, `EOF` included.
            while self.raw < self.lexed.len() {
                self.push_raw(self.raw);
                self.raw += 1;
            }
        }
        let i = self.open.pop().unwrap();
        self.elems[i].data = (self.elems.len() - i - 1) as u32;
    }

    fn token(&mut self) {
        while self.is_trivia(self.raw) {
            self.push_raw(self.raw);
            self.raw += 1;
        }
        self.push_raw(self.raw);
        self.raw += 1;
    }
}
