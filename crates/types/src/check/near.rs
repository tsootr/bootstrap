//! The method that somebody probably means who writes one that a type
//! doesn't have.

use super::Checker;
use crate::ty::Ty;

/// Names that other languages use for a method, and ours. The first one that
/// the type has is proposed.
const ELSEWHERE: &[(&str, &[&str])] = &[
    ("add", &["push", "insert"]),
    ("append", &["push", "push_str", "extend", "write"]),
    ("charAt", &["chars"]),
    ("char_at", &["chars"]),
    ("concat", &["extend", "push_str"]),
    ("containsKey", &["contains_key"]),
    ("count", &["len"]),
    ("delete", &["remove"]),
    ("each", &["iter"]),
    ("forEach", &["iter"]),
    ("for_each", &["iter"]),
    ("has", &["contains_key", "contains"]),
    ("includes", &["contains"]),
    ("indexOf", &["find", "index_of"]),
    ("index", &["index_of", "find"]),
    ("into_iter", &["iter"]),
    ("isEmpty", &["is_empty"]),
    ("is_alnum", &["is_alphanumeric"]),
    ("is_alpha", &["is_alphabetic"]),
    ("is_digit", &["is_numeric"]),
    ("is_lower", &["is_lowercase"]),
    ("is_space", &["is_whitespace"]),
    ("is_upper", &["is_uppercase"]),
    ("length", &["len"]),
    ("lower", &["to_lower"]),
    ("push", &["write_byte"]),
    ("push_back", &["push"]),
    ("put_u8", &["write_byte"]),
    ("reduce", &["fold"]),
    ("size", &["len"]),
    ("strip", &["trim"]),
    ("substr", &["slice"]),
    ("substring", &["slice"]),
    ("toString", &["to_str"]),
    ("to_lowercase", &["to_lower"]),
    ("to_owned", &["clone"]),
    ("to_string", &["to_str"]),
    ("to_uppercase", &["to_upper"]),
    ("unwrap_or", &["or"]),
    ("upper", &["to_upper"]),
    ("write_u8", &["write_byte"]),
];

impl Checker<'_> {
    /// A method of `ty` that is written almost like `name`, or that other
    /// languages call `name`.
    pub(crate) fn near_method(&mut self, ty: Ty, name: &str) -> Option<String> {
        let ours = ELSEWHERE.iter().find(|e| e.0 == name);
        for other in ours.map_or(&[][..], |e| e.1) {
            if self.has_method(ty, other) {
                return Some(other.to_string());
            }
        }
        let names = self.method_names(ty);
        let near = resolve::manifest::closest(name, names.iter().map(|n| &**n))?;
        self.has_method(ty, near).then(|| near.to_string())
    }
}
