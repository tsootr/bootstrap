//! Chains of iterators (`https://github.com/tsootr/reference/blob/main/functions.md`,
//! closures in a chain).
//!
//! In a chain that is used up where it is written, nothing keeps a closure
//! longer than the expression, so it borrows what it uses. This finds the
//! closures of such a chain before the chain is lowered.

use super::expr::strip;
use super::*;
use crate::ir::{ADAPTERS, iterator_method};

impl<'t> Lowerer<'_, 't> {
    /// `n` is a call. When it uses up a chain, its closures may borrow.
    pub(super) fn used_up(&mut self, n: Node<'t>) {
        if let Some((name, Some(of))) = self.on_iterator(n)
            && !ADAPTERS.contains(&&*name)
        {
            self.in_chain(of);
        }
    }

    /// Marks the closures of the chain `n`, which is used up in place.
    pub(super) fn in_chain(&mut self, n: Node<'t>) {
        let mut n = strip(n);
        while let Some((name, of)) = self.on_iterator(n)
            && ADAPTERS.contains(&&*name)
        {
            for a in self.arg_nodes(n) {
                let a = strip(a);
                match a.kind() {
                    K::CLOSURE => {
                        self.chained.insert(a.id());
                    }
                    // `zip` and `chain` take another iterator.
                    _ if matches!(&*name, "zip" | "chain") => self.in_chain(a),
                    _ => {}
                }
            }
            let Some(of) = of else { return };
            n = strip(of);
        }
    }

    /// The method of `Iterator` that `n` calls, and the receiver.
    fn on_iterator(&self, n: Node<'t>) -> Option<(Rc<str>, Option<Node<'t>>)> {
        if n.kind() != K::CALL_EXPR {
            return None;
        }
        let call = self.facts.call(n)?;
        let Def::Fn(u) = &call.callee else {
            return None;
        };
        let name = iterator_method(&u.func)?.clone();
        call.recv?;
        let f = exprs(n).first().copied()?;
        let f = match f.kind() {
            K::GENERIC_EXPR => exprs(f).first().copied()?,
            _ => f,
        };
        Some((name, exprs(f).first().copied()))
    }
}
