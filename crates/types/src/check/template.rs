//! Template literals, such as `term"…"` (`https://github.com/tsootr/reference/blob/main/attributes.md`,
//! template literals).

use super::Checker;
use super::expr::exprs;
use super::facts::{Inserted, TemplateFact};
use super::solve::Answer;
use crate::lower::{Found, item_in, std_item};
use crate::ty::{Ty, TyKind};
use base::diag::{Diagnostic, codes};
use base::source::Span;
use resolve::ItemKind;
use syntax::{Element, Node, SyntaxKind as K};

/// A template literal whose values are looked at when their types are known.
pub(crate) struct Template {
    node: u32,
    format: Ty,
    slots: Vec<Slot>,
}

struct Slot {
    ty: Ty,
    spec: String,
    span: Span,
}

/// The tag of a template literal, such as `sql` in `sql"…"`.
pub(super) fn tag(node: Node<'_>) -> Option<syntax::Token<'_>> {
    node.children().find_map(|c| match c {
        Element::Token(t) if t.kind() == K::IDENT && t.text() != "r" => Some(t),
        _ => None,
    })
}

impl Checker<'_> {
    pub(super) fn template(&mut self, node: Node, tag: syntax::Token) -> Ty {
        let Some(format) = self.format_named(tag) else {
            return Ty::ERROR;
        };
        let mut slots = Vec::new();
        for i in node.child_nodes().filter(|n| n.kind() == K::INTERP) {
            let spec = self.format_spec(i);
            let Some(e) = exprs(i).first().copied() else {
                continue;
            };
            let ty = self.expr(e, None);
            if let Some((spec, at)) = spec {
                self.specs.push((ty, spec, at));
            }
            slots.push(Slot {
                ty,
                spec: crate::format::written(i).into(),
                span: self.span(e),
            });
        }
        let Some(item) = std_item(self.db, "template", "TemplateFormat") else {
            return Ty::ERROR;
        };
        let trait_ = self.intern(TyKind::Trait(item, [].into()));
        if self.implements(format, trait_) == Answer::No {
            let note = format!(
                "the tag of a template literal names a type that implements `TemplateFormat`: \
                 `{}\"…\"`",
                tag.text()
            );
            self.require(format, trait_, self.token_span(tag), Some(note));
            return Ty::ERROR;
        }
        self.templates.push(Template {
            node: node.id(),
            format,
            slots,
        });
        self.of_format(format, "Output")
    }

    fn of_format(&mut self, format: Ty, name: &str) -> Ty {
        let ty = self.intern(TyKind::Assoc(format, name.into()));
        self.normalize(ty)
    }

    /// The type that a tag names: itself, or the item of that name in the
    /// module that it names. `None` when an error was reported, or belongs
    /// somewhere else.
    fn format_named(&mut self, tag: syntax::Token) -> Option<Ty> {
        let name = tag.text();
        let span = self.token_span(tag);
        let item = match self.lower.find(name) {
            Some(Found::Item(item, kind)) => Some((item, kind)),
            Some(Found::Module(Some((pkg, m)))) => {
                let found = item_in(self.db, pkg, m, name);
                if let Some((item, _)) = &found {
                    self.check_item_visible(item, span);
                }
                found
            }
            Some(Found::Module(None) | Found::Silent) => return None,
            Some(Found::Param | Found::SelfTy) | None => None,
        };
        match item {
            Some((item, ItemKind::Struct | ItemKind::Enum)) => Some(self.item_ty(&item)),
            _ => {
                let d = Diagnostic::error(
                    codes::E0124,
                    span,
                    format!("no template format `{name}` in scope"),
                )
                .note(
                    "the tag of a template literal is a type that implements `TemplateFormat`, \
                     or a module that declares one under its own name",
                );
                self.push(d);
                None
            }
        }
    }

    /// Finds out how the values of the template literals become values of
    /// their formats.
    pub(super) fn check_templates(&mut self) {
        for t in std::mem::take(&mut self.templates) {
            let value = self.of_format(t.format, "Value");
            let slots: Vec<_> = t.slots.iter().map(|s| self.inserted(s, value)).collect();
            let fact = TemplateFact {
                format: t.format,
                plan: self.of_format(t.format, "Plan"),
                value,
                slots,
            };
            if let Some(f) = &mut self.facts {
                f.templates.push((t.node, fact));
            }
        }
    }

    /// How a value becomes one of the type `want`: as it is, through `From`,
    /// or as text.
    fn inserted(&mut self, s: &Slot, want: Ty) -> Inserted {
        let ty = self.normalize(s.ty);
        if self.opaque(ty) || self.opaque(want) {
            return Inserted::Same;
        }
        let str_ = self.lang_ty("Str", &[]);
        if s.spec.is_empty() {
            let as_is = match self.infer.resolve(ty) == self.infer.resolve(want) {
                true => Some(Inserted::Same),
                false if self.takes(want, ty) == Answer::Yes => Some(Inserted::Converted),
                false => None,
            };
            if let Some(how) = as_is {
                self.require_copy(ty, s.span, "a template literal copies its values");
                return how;
            }
        }
        // A format that takes no text takes only the types it names.
        if self.takes(want, str_) != Answer::Yes {
            let from = if s.spec.is_empty() { ty } else { str_ };
            if let Some(trait_) = self.lang_trait("From", &[from]) {
                let note = "every value of a template literal becomes a value of its format";
                self.require(want, trait_, s.span, Some(note.into()));
            }
            return Inserted::Text;
        }
        self.interpolated(ty, crate::format::is_debug(&s.spec), s.span);
        Inserted::Text
    }
}
