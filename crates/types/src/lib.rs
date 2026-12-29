//! Types: the intern pool, the built-in types, and the signatures of
//! declarations (`https://github.com/tsootr/reference/blob/main/types.md`,
//! `https://github.com/tsootr/reference/blob/main/builtin-types.md`).
//!
//! - [`ty`]: [`Ty`], [`TyKind`] and the pool that stores each type once.
//! - [`builtins`]: the names the compiler knows in the standard library, and
//!   the checks of `@builtin` (`E1901`).
//! - [`lower`]: from written types to [`Ty`] (`E0124`, `E0201`, `E0216`).
//! - [`signature`]: the signatures of items and `impl` blocks.
//!
//! - [`fnref`]: the names of functions and other bodies.
//! - [`shape`]: the fields, variants and copying of a type, for the stages
//!   after checking.
//! - [`traits`]: the implementations of traits in the program, and the
//!   rules they follow.
//! - [`format`]: the format specifiers in strings (`E0217`).
//! - `lengths`: names that can't be the length in a type.
//! - `members`: the names declared twice in one type, `impl` or list of
//!   type parameters (`E1210`),
//!   and default values in an `impl` of a trait (`E0605`).
//! - [`infer`]: inference variables and unification.
//! - [`check`]: the types of the expressions and patterns of a body, and
//!   the exhaustiveness of `match`.
//! - [`body`]: the queries that check every body of a file and gather the
//!   errors of a package.

pub mod attrs;
pub mod audit;
pub mod body;
mod bounds;
pub mod builtins;
pub mod check;
pub mod concrete;
pub mod derives;
pub mod embed;
pub mod equal;
mod exposed;
mod fails;
pub mod fnref;
pub mod format;
mod imports;
pub mod infer;
pub mod interop;
mod interrupts;
pub mod later;
pub mod layout;
mod lengths;
pub mod lints;
pub mod lower;
mod members;
mod names;
pub mod no_alloc;
pub mod repr;
pub mod shape;
pub mod signature;
pub mod supplies;
pub mod system;
pub mod tests;
pub mod traits;
pub mod ty;
pub mod uses;
pub mod written;

pub use body::{
    BodiesHold, BodyFacts, CheckDiagnostics, CheckFile, ConstTy, PackageCheck, check_length,
    check_one,
};
pub use builtins::BuiltinChecks;
pub use check::BodyResult;
pub use check::facts::{Body, CallFact, Def, Facts, FnUse, Inserted, TemplateFact, TryFact};
pub use fnref::{FnRef, ImplKey};
pub use lower::{Expect, ItemGenerics, Lower};
pub use signature::{
    FnSig, Generic, Impl, Impls, ItemSignature, ModuleImpls, SigKind, Signature, TypeDiagnostics,
};
pub use traits::CapturedCaps;
pub use ty::{ConstVal, Convention, ItemRef, Scalar, Ty, TyKind, TyPool, display, pool};
