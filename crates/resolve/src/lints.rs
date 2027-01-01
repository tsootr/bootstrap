//! The lints: their names, and the level that each has in a package
//! (`https://github.com/tsootr/reference/blob/main/cli.md`, lints).
//!
//! Every stage gives what a lint finds as a warning. [`apply`] runs at the
//! end and decides what becomes of it, so that no stage stops because of a
//! lint.

use crate::manifest::LintLevel;
use crate::package::PackageManifest;
use base::diag::{DiagId, Diagnostic, Severity};
use db::{Db, Input};

/// A lint that the documentation describes.
#[derive(Debug)]
pub struct Lint {
    pub name: &'static str,
    default: LintLevel,
    /// Whether the compiler has it.
    pub built: bool,
}

const fn lint(name: &'static str, default: LintLevel, built: bool) -> Lint {
    Lint {
        name,
        default,
        built,
    }
}

pub const COMMITTED_ONLY: &str = "committed-only";
pub const DEPRECATED: &str = "deprecated";
pub const LARGE_PLAIN: &str = "large-plain";
pub const NEEDLESS_CATCH: &str = "needless-catch";
pub const NEEDLESS_ERRDEFER: &str = "needless-errdefer";
pub const NEEDLESS_TRY: &str = "needless-try";
pub const PREFER_VAL: &str = "prefer-val";
pub const EXPORT_ERROR_TYPE: &str = "export-error-type";
pub const UNCHECKED_BLOCK: &str = "unchecked-block";
pub const UNFLUSHED_WRITER: &str = "unflushed-writer";
pub const UNNAMED_LITERAL_ARG: &str = "unnamed-literal-arg";
pub const UNREAD_VARIABLE: &str = "unread-variable";
pub const UNUSED_LABEL: &str = "unused-label";

/// Every lint of the documentation.
pub const LINTS: &[Lint] = &[
    lint(UNREAD_VARIABLE, LintLevel::Warn, true),
    lint(DEPRECATED, LintLevel::Warn, true),
    lint(UNUSED_LABEL, LintLevel::Warn, true),
    lint(PREFER_VAL, LintLevel::Warn, true),
    lint(NEEDLESS_CATCH, LintLevel::Warn, true),
    lint(NEEDLESS_TRY, LintLevel::Warn, true),
    lint(NEEDLESS_ERRDEFER, LintLevel::Warn, true),
    lint(LARGE_PLAIN, LintLevel::Deny, true),
    // `Deny` on a computer that sets `CI`.
    lint(COMMITTED_ONLY, LintLevel::Allow, true),
    lint(UNCHECKED_BLOCK, LintLevel::Warn, true),
    lint("dead-store", LintLevel::Warn, false),
    lint("panic-on-absence", LintLevel::Warn, false),
    lint(UNFLUSHED_WRITER, LintLevel::Warn, true),
    lint(UNNAMED_LITERAL_ARG, LintLevel::Warn, true),
    lint("lock-across-io", LintLevel::Warn, false),
    lint(EXPORT_ERROR_TYPE, LintLevel::Warn, true),
    lint("float-money", LintLevel::Warn, false),
    lint("gpu-unproven-write", LintLevel::Warn, false),
    lint("secret-branch", LintLevel::Warn, false),
    lint("raw-archive", LintLevel::Warn, false),
    lint("raw-html", LintLevel::Warn, false),
    lint("raw-xml", LintLevel::Warn, false),
    lint("shadowed-trait-method", LintLevel::Warn, false),
    lint("ambiguous-angle", LintLevel::Warn, false),
    lint("missing-docs", LintLevel::Allow, false),
];

/// Input: whether this runs in continuous integration. Its key is `()`; not
/// set means no.
#[derive(Debug)]
pub struct OnCi;
impl Input for OnCi {
    type Key = ();
    type Value = bool;
    const NAME: &'static str = "on_ci";
}

/// The level of a lint in the local package `n`.
pub fn level(db: &Db, n: u32, name: &str) -> LintLevel {
    let package = db.get::<PackageManifest>(&n);
    let mut set = package.manifest.lints.iter().rev();
    if let Some((_, level)) = set.find(|(l, _)| l == name) {
        return *level;
    }
    if name == COMMITTED_ONLY && db.try_input::<OnCi>(&()) == Some(true) {
        return LintLevel::Deny;
    }
    let known = LINTS.iter().find(|l| l.name == name);
    known.map_or(LintLevel::Warn, |l| l.default)
}

/// Gives each finding of a lint the level that the package `n` has for it.
pub fn apply(db: &Db, n: u32, found: &[Diagnostic]) -> Vec<Diagnostic> {
    let one = |d: &Diagnostic| {
        let mut d = d.clone();
        if let Some(DiagId::Lint(name)) = d.id {
            d.severity = match level(db, n, name) {
                LintLevel::Allow => return None,
                LintLevel::Warn => Severity::Warning,
                LintLevel::Deny => Severity::Error,
            };
        }
        Some(d)
    };
    found.iter().filter_map(one).collect()
}
