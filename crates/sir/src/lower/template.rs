//! Template literals, such as `term"…"`: a plan that is computed during
//! compilation, and a call of `build` with it and the values.

use super::{Lowerer, exprs};
use crate::ir::{Arg, Const, Op, ValueId};
use syntax::{Node, SyntaxKind as K, literal};
use types::{Inserted, TemplateFact, Ty};

impl<'t> Lowerer<'_, 't> {
    pub(super) fn template(&mut self, n: Node<'t>, t: &TemplateFact) -> ValueId {
        let ty = self.ty(n);
        let values: Vec<Node> = n.child_nodes().filter(|c| c.kind() == K::INTERP).collect();
        let plan = self.compute_with(n, t.plan, false, |l| l.plan(n, t, &values));
        let mut items = Vec::new();
        for (i, how) in values.iter().zip(&t.slots) {
            items.push(self.inserted(*i, *how, t.value));
        }
        self.at(n);
        let list = self.prelude_ty("List", &[t.value]);
        let list = self.b.push_value(Op::Make(items), list);
        let args = vec![Arg::Lend(plan), Arg::Own(list)];
        self.format_call("build", &[t.format], args, ty)
    }

    /// The call of `parse` with the text and what is known of the values.
    fn plan(&mut self, n: Node<'t>, t: &TemplateFact, values: &[Node<'t>]) -> ValueId {
        let str_ty = self.prelude_ty("Str", &[]);
        let slot_ty = types::lower::std_item(self.db, "template", "Slot");
        let slot_ty = slot_ty.map_or(Ty::ERROR, |i| {
            self.pool.intern(types::TyKind::Adt(i, [].into()))
        });
        let mut text = String::new();
        let mut slots = Vec::new();
        for (i, piece) in literal::pieces(n).iter().enumerate() {
            text.push_str(piece);
            let Some(v) = values.get(i) else {
                continue;
            };
            let of = exprs(*v).first().map_or(Ty::ERROR, |e| self.ty(*e));
            let at = self.b.constant(Const::Int(text.len() as i128), Ty::INT);
            let spec = Const::Str(types::format::written(*v).into());
            let spec = self.b.constant(spec, str_ty);
            let args = vec![Arg::Lend(at), Arg::Lend(spec)];
            slots.push(self.format_call("slot", &[of], args, slot_ty));
        }
        let text = self.b.constant(Const::Str(text.into()), str_ty);
        let list = self.prelude_ty("List", &[slot_ty]);
        let slots = self.b.push_value(Op::Make(slots), list);
        let mut args = vec![Arg::Lend(text), Arg::Lend(slots)];
        for k in [self.file.as_u32(), n.id()] {
            let v = self.b.constant(Const::Int(k.into()), Ty::INT);
            args.push(Arg::Lend(v));
        }
        self.format_call("plan", &[t.format], args, t.plan)
    }

    fn inserted(&mut self, n: Node<'t>, how: Inserted, want: Ty) -> ValueId {
        let Some(e) = exprs(n).first().copied() else {
            return self.b.unit();
        };
        let ty = self.ty(e);
        let (name, targs, a) = match how {
            Inserted::Same => ("same", vec![ty], self.lend(e, ty)),
            Inserted::Converted => ("converted", vec![want, ty], self.lend(e, ty)),
            Inserted::Text => {
                let str_ty = self.prelude_ty("Str", &[]);
                let text = self.shown(n, str_ty);
                ("from_text", vec![want], Arg::Lend(text))
            }
        };
        self.at(e);
        self.format_call(name, &targs, vec![a], want)
    }

    /// A call of a function of `std/template`.
    fn format_call(&mut self, name: &str, targs: &[Ty], args: Vec<Arg>, ty: Ty) -> ValueId {
        match types::lower::std_item(self.db, "template", name) {
            Some(item) => self.item_call(item, targs, args, ty),
            None => self.b.unit(),
        }
    }
}
