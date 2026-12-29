//! `tsootr.toml`: its fields, and the checks of `https://github.com/tsootr/reference/blob/main/cli.md`
//! ("`tsootr.toml`"). Every problem is an `E1204` error at the place it was
//! written; checking goes on after a problem, so one run reports them all.

use crate::toml::{self, Entry, Item, Table, Value};
use base::diag::{Diagnostic, codes};
use base::source::{FileId, Span};
use db::stable_hash_fields;

/// The language editions this compiler knows.
pub const EDITIONS: &[&str] = &["2026"];

/// The contents of a `tsootr.toml`.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Manifest {
    /// `[package]`; absent in a workspace file that describes no package.
    pub package: Option<PackageInfo>,
    /// `[dependencies]` and `[dev-dependencies]`, in the order written.
    pub dependencies: Vec<Dependency>,
    pub bins: Vec<Bin>,
    pub build: Build,
    pub image: Image,
    pub gpu_targets: Vec<String>,
    /// `[interop] c = true`.
    pub interop_c: bool,
    /// `[interop] libs`: the names of C libraries.
    pub interop_libs: Vec<String>,
    /// `[system] code = true`.
    pub system_code: bool,
    /// `[system] allow`: the packages with system code that may be used,
    /// and where they are written.
    pub system_allow: Vec<(String, Span)>,
    /// `[lints]`: lint names and levels.
    pub lints: Vec<(String, LintLevel)>,
    /// `[workspace] members`, if the file has a `[workspace]` section.
    pub workspace: Option<Vec<(String, Span)>>,
}

/// `[package]`.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct PackageInfo {
    pub name: String,
    pub version: String,
    pub edition: String,
    pub license: Option<String>,
    pub description: Option<String>,
}

/// One entry of `[dependencies]` or `[dev-dependencies]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Dependency {
    /// The package's path, such as `github.com/acme/stripe`.
    pub name: String,
    /// The version requirement, such as `1.4`. A package in a directory may
    /// have none.
    pub requirement: Option<String>,
    /// The directory of the package, relative to this file.
    pub path: Option<String>,
    pub features: Vec<String>,
    /// From `[dev-dependencies]`: usable only by tests.
    pub dev: bool,
    /// Where the name is written.
    pub span: Span,
}

/// One `[[bin]]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Bin {
    pub name: String,
    /// Relative to the package directory, with `/` separators.
    pub main: String,
    /// Where `main` is written, for the error when the file is missing.
    pub main_span: Span,
}

/// `[build]`.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Build {
    pub targets: Vec<String>,
    pub std_features: Vec<String>,
    pub release_lto: Option<bool>,
    pub comptime_steps: Option<u64>,
}

/// `[image]`: where a program without an operating system is in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Image {
    /// Where it runs.
    pub address: u64,
    /// Where the loader puts it.
    pub load_address: u64,
    /// The size of its first stack.
    pub stack: u64,
}

impl Default for Image {
    fn default() -> Image {
        Image {
            address: 0x10_0000,
            load_address: 0x10_0000,
            stack: 0x1_0000,
        }
    }
}

impl Image {
    /// The start of the highest 2 GiB.
    pub const HIGH: u64 = 0xffff_ffff_8000_0000;
    /// The end of the lowest 2 GiB.
    pub const LOW_END: u64 = 0x8000_0000;
    /// The size of a page.
    pub const PAGE: u64 = 4096;
    /// The smallest stack: the runtime keeps a part of it for itself.
    pub const LEAST_STACK: u64 = 16384;
}

/// Whether the system can look for a library with this name: a file name,
/// without a directory.
fn is_library(name: &str) -> bool {
    let ok = |c: char| c.is_ascii_alphanumeric() || "._+-".contains(c);
    !name.is_empty() && name.chars().all(ok)
}

/// The level of a lint in `[lints]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LintLevel {
    Allow,
    Warn,
    Deny,
}

stable_hash_fields!(Manifest {
    package,
    dependencies,
    bins,
    build,
    image,
    gpu_targets,
    interop_c,
    interop_libs,
    system_code,
    system_allow,
    lints,
    workspace
});
stable_hash_fields!(PackageInfo {
    name,
    version,
    edition,
    license,
    description
});
stable_hash_fields!(Dependency {
    name,
    requirement,
    path,
    features,
    dev,
    span
});
stable_hash_fields!(Bin {
    name,
    main,
    main_span
});
stable_hash_fields!(Build {
    targets,
    std_features,
    release_lto,
    comptime_steps
});

stable_hash_fields!(Image {
    address,
    load_address,
    stack
});

impl db::StableHash for LintLevel {
    fn stable_hash(&self, h: &mut db::StableHasher) {
        h.write_u64(*self as u64);
    }
}

/// Reads a manifest. The diagnostics are empty when it is valid.
pub fn parse(text: &str, file: FileId) -> (Manifest, Vec<Diagnostic>) {
    let mut c = Checker {
        file,
        diags: Vec::new(),
    };
    let root = match toml::parse(text) {
        Ok(t) => t,
        Err(e) => {
            c.error(
                e.lo,
                e.hi,
                format!("`tsootr.toml` isn't valid TOML: {}", e.message),
            );
            return (Manifest::default(), c.diags);
        }
    };
    let m = c.manifest(&root);
    (m, c.diags)
}

struct Checker {
    file: FileId,
    diags: Vec<Diagnostic>,
}

const SECTIONS: &[&str] = &[
    "package",
    "dependencies",
    "dev-dependencies",
    "bin",
    "build",
    "image",
    "gpu",
    "interop",
    "system",
    "lints",
    "workspace",
];

impl Checker {
    fn span(&self, lo: u32, hi: u32) -> Span {
        Span::new(self.file, lo, hi)
    }

    fn error(&mut self, lo: u32, hi: u32, message: String) -> &mut Diagnostic {
        let span = self.span(lo, hi);
        self.diags
            .push(Diagnostic::error(codes::E1204, span, message));
        self.diags.last_mut().unwrap()
    }

    fn unknown(&mut self, e: &Entry, known: &[&str], place: &str) {
        let what = if place.is_empty() {
            format!("unknown section `[{}]`", e.key)
        } else {
            format!("unknown field `{}` in {place}", e.key)
        };
        let close = closest(&e.key, known.iter().copied());
        let d = self.error(e.key_lo, e.key_hi, what);
        if let Some(k) = close {
            d.help.push(format!("did you mean `{k}`?"));
        }
    }

    fn wrong_type(&mut self, item: &Item, expected: &str, field: &str) {
        self.error(
            item.lo,
            item.hi,
            format!(
                "`{field}` must be {expected}, not {}",
                item.value.type_name()
            ),
        );
    }

    fn table<'t>(&mut self, e: &'t Entry, field: &str) -> Option<&'t Table> {
        match &e.item.value {
            Value::Table(t) => Some(t),
            _ => {
                self.wrong_type(&e.item, "a table", field);
                None
            }
        }
    }

    fn string(&mut self, item: &Item, field: &str) -> Option<String> {
        match &item.value {
            Value::Str(s) => Some(s.clone()),
            _ => {
                self.wrong_type(item, "a string", field);
                None
            }
        }
    }

    fn bool(&mut self, item: &Item, field: &str) -> Option<bool> {
        match item.value {
            Value::Bool(b) => Some(b),
            _ => {
                self.wrong_type(item, "`true` or `false`", field);
                None
            }
        }
    }

    fn strings(&mut self, item: &Item, field: &str) -> Vec<String> {
        let all = self.placed_strings(item, field).into_iter();
        all.map(|s| s.0).collect()
    }

    /// The strings of a list, each with its place.
    fn placed_strings(&mut self, item: &Item, field: &str) -> Vec<(String, Span)> {
        match &item.value {
            Value::Array(items) => items
                .iter()
                .filter_map(|i| {
                    let text = self.string(i, &format!("every item of `{field}`"))?;
                    Some((text, self.span(i.lo, i.hi)))
                })
                .collect(),
            _ => {
                self.wrong_type(item, "a list of strings", field);
                Vec::new()
            }
        }
    }

    fn manifest(&mut self, root: &Table) -> Manifest {
        let mut m = Manifest::default();
        for e in &root.entries {
            match e.key.as_str() {
                "package" => m.package = self.table(e, "package").map(|t| self.package(t, e)),
                "dependencies" | "dev-dependencies" => {
                    let dev = e.key == "dev-dependencies";
                    if let Some(t) = self.table(e, &e.key) {
                        for d in &t.entries {
                            if let Some(dep) = self.dependency(d, dev) {
                                m.dependencies.push(dep);
                            }
                        }
                    }
                }
                "bin" => self.bins(e, &mut m.bins),
                "build" => {
                    if let Some(t) = self.table(e, "build") {
                        m.build = self.build(t);
                    }
                }
                "image" => {
                    if let Some(t) = self.table(e, "image") {
                        m.image = self.image(t);
                    }
                }
                "gpu" => {
                    if let Some(t) = self.table(e, "gpu") {
                        for f in &t.entries {
                            match f.key.as_str() {
                                "targets" => m.gpu_targets = self.strings(&f.item, "targets"),
                                _ => self.unknown(f, &["targets"], "`[gpu]`"),
                            }
                        }
                    }
                }
                "interop" => {
                    if let Some(t) = self.table(e, "interop") {
                        for f in &t.entries {
                            match f.key.as_str() {
                                "c" => m.interop_c = self.bool(&f.item, "c").unwrap_or(false),
                                "libs" => m.interop_libs = self.strings(&f.item, "libs"),
                                _ => self.unknown(f, &["c", "libs"], "`[interop]`"),
                            }
                        }
                        let libs = t.entries.iter().find(|f| f.key == "libs");
                        if let Some(f) = libs.filter(|_| !m.interop_c) {
                            let msg = "`libs` needs `c = true` next to it";
                            self.error(f.key_lo, f.key_hi, msg.into());
                        } else if let Some(f) = libs
                            && let Some(l) = m.interop_libs.iter().find(|l| !is_library(l))
                        {
                            let msg = format!("`{l}` isn't the name of a library file");
                            self.error(f.item.lo, f.item.hi, msg)
                                .help
                                .push("a name looks like `libz.so.1`".into());
                        }
                    }
                }
                "system" => {
                    if let Some(t) = self.table(e, "system") {
                        for f in &t.entries {
                            match f.key.as_str() {
                                "code" => {
                                    m.system_code = self.bool(&f.item, "code").unwrap_or(false);
                                }
                                "allow" => {
                                    let names = self.strings(&f.item, "allow");
                                    if let Value::Array(items) = &f.item.value
                                        && items.len() == names.len()
                                    {
                                        let spans = items.iter().map(|i| self.span(i.lo, i.hi));
                                        m.system_allow = names.into_iter().zip(spans).collect();
                                    }
                                }
                                _ => self.unknown(f, &["code", "allow"], "`[system]`"),
                            }
                        }
                    }
                }
                "lints" => {
                    if let Some(t) = self.table(e, "lints") {
                        for f in &t.entries {
                            let level = match &f.item.value {
                                Value::Str(s) if s == "allow" => Some(LintLevel::Allow),
                                Value::Str(s) if s == "warn" => Some(LintLevel::Warn),
                                Value::Str(s) if s == "deny" => Some(LintLevel::Deny),
                                _ => {
                                    self.error(
                                        f.item.lo,
                                        f.item.hi,
                                        format!(
                                            "the level of lint `{}` must be \"allow\", \"warn\" or \"deny\"",
                                            f.key
                                        ),
                                    );
                                    None
                                }
                            };
                            let lints = crate::lints::LINTS;
                            match lints.iter().find(|l| l.name == f.key) {
                                Some(l) if l.built => {}
                                Some(l) => {
                                    let msg = format!("the lint `{}` isn't built yet", l.name);
                                    let span = self.span(f.key_lo, f.key_hi);
                                    self.diags.push(Diagnostic::error(codes::E0003, span, msg));
                                    continue;
                                }
                                None => {
                                    let names = lints.iter().map(|l| l.name);
                                    let close = closest(&f.key, names);
                                    let msg = format!("there is no lint `{}`", f.key);
                                    let d = self.error(f.key_lo, f.key_hi, msg);
                                    if let Some(k) = close {
                                        d.help.push(format!("did you mean `{k}`?"));
                                    }
                                    continue;
                                }
                            }
                            if let Some(l) = level {
                                m.lints.push((f.key.clone(), l));
                            }
                        }
                    }
                }
                "workspace" => {
                    if let Some(t) = self.table(e, "workspace") {
                        let mut members = Vec::new();
                        for f in &t.entries {
                            match f.key.as_str() {
                                "members" => {
                                    members = self.placed_strings(&f.item, "members");
                                }
                                _ => self.unknown(f, &["members"], "`[workspace]`"),
                            }
                        }
                        m.workspace = Some(members);
                    }
                }
                _ => self.unknown(e, SECTIONS, ""),
            }
        }
        // A section that isn't a table is reported already.
        let written = |key: &str| root.entries.iter().any(|e| e.key == key);
        if !written("package") && !written("workspace") {
            let d = self.error(0, 0, "`tsootr.toml` has no `[package]` section".into());
            d.help
                .push("add `[package]` with `name`, `version` and `edition`".into());
        }
        m
    }

    fn package(&mut self, t: &Table, header: &Entry) -> PackageInfo {
        let mut p = PackageInfo::default();
        let mut seen = [false; 3];
        for f in &t.entries {
            let field = f.key.as_str();
            match field {
                "name" => {
                    seen[0] = true;
                    if let Some(s) = self.string(&f.item, field) {
                        if !valid_package_name(&s) {
                            let d = self.error(
                                f.item.lo,
                                f.item.hi,
                                format!("`{s}` isn't a valid package name"),
                            );
                            d.help.push(
                                "use lowercase letters, digits, `_`, `-` and `.`, with `/` between segments, such as `github.com/acme/billing`".into(),
                            );
                        }
                        p.name = s;
                    }
                }
                "version" => {
                    seen[1] = true;
                    if let Some(s) = self.string(&f.item, field) {
                        if !valid_version(&s, 3, 3) {
                            self.error(
                                f.item.lo,
                                f.item.hi,
                                format!("version `{s}` must be written `MAJOR.MINOR.PATCH`, such as `0.1.0`"),
                            );
                        }
                        p.version = s;
                    }
                }
                "edition" => {
                    seen[2] = true;
                    if let Some(s) = self.string(&f.item, field) {
                        if !EDITIONS.contains(&s.as_str()) {
                            let d =
                                self.error(f.item.lo, f.item.hi, format!("unknown edition `{s}`"));
                            d.help
                                .push(format!("the editions are: {}", EDITIONS.join(", ")));
                        }
                        p.edition = s;
                    }
                }
                "license" => p.license = self.string(&f.item, field),
                "description" => p.description = self.string(&f.item, field),
                _ => self.unknown(
                    f,
                    &["name", "version", "edition", "license", "description"],
                    "`[package]`",
                ),
            }
        }
        for (i, field) in ["name", "version", "edition"].into_iter().enumerate() {
            if !seen[i] {
                self.error(
                    header.key_lo,
                    header.key_hi,
                    format!("`[package]` has no `{field}`"),
                );
            }
        }
        p
    }

    fn dependency(&mut self, e: &Entry, dev: bool) -> Option<Dependency> {
        if !valid_package_name(&e.key) {
            self.error(
                e.key_lo,
                e.key_hi,
                format!("`{}` isn't a valid package name", e.key),
            );
        }
        let (requirement, path, features, at) = match &e.item.value {
            Value::Str(s) => (Some(s.clone()), None, Vec::new(), (e.item.lo, e.item.hi)),
            Value::Table(t) => {
                let before = self.diags.len();
                let (mut version, mut path) = (None, None);
                let mut at = (e.item.lo, e.item.hi);
                let mut features = Vec::new();
                for f in &t.entries {
                    match f.key.as_str() {
                        "version" => {
                            version = self.string(&f.item, "version");
                            at = (f.item.lo, f.item.hi);
                        }
                        "path" => path = self.string(&f.item, "path"),
                        "features" => features = self.strings(&f.item, "features"),
                        _ => self.unknown(
                            f,
                            &["version", "path", "features"],
                            &format!("dependency `{}`", e.key),
                        ),
                    }
                }
                if version.is_none() && path.is_none() {
                    // A field with a mistake is reported already.
                    if self.diags.len() > before {
                        return None;
                    }
                    self.error(
                        e.item.lo,
                        e.item.hi,
                        format!("dependency `{}` has no `version` and no `path`", e.key),
                    );
                    return None;
                }
                (version, path, features, at)
            }
            _ => {
                self.wrong_type(&e.item, "a version string or a table", &e.key);
                return None;
            }
        };
        if let Some(r) = requirement.as_ref().filter(|r| !valid_version(r, 1, 3)) {
            let msg = format!("`{r}` isn't a version requirement such as `1.4`");
            self.error(at.0, at.1, msg);
        }
        Some(Dependency {
            name: e.key.clone(),
            requirement,
            path,
            features,
            dev,
            span: self.span(e.key_lo, e.key_hi),
        })
    }

    fn bins(&mut self, e: &Entry, out: &mut Vec<Bin>) {
        let Value::Array(items) = &e.item.value else {
            let d = self.error(e.key_lo, e.key_hi, "`bin` must be written `[[bin]]`".into());
            d.help
                .push("each binary has its own `[[bin]]` section".into());
            return;
        };
        for item in items {
            let Value::Table(t) = &item.value else {
                self.wrong_type(item, "a table", "bin");
                continue;
            };
            let (mut name, mut main) = (None, None);
            for f in &t.entries {
                match f.key.as_str() {
                    "name" => name = self.string(&f.item, "name"),
                    "main" => {
                        main = self
                            .string(&f.item, "main")
                            .map(|s| (s, self.span(f.item.lo, f.item.hi)))
                    }
                    _ => self.unknown(f, &["name", "main"], "`[[bin]]`"),
                }
            }
            for field in ["name", "main"] {
                if !t.entries.iter().any(|f| f.key == field) {
                    self.error(item.lo, item.hi, format!("`[[bin]]` has no `{field}`"));
                }
            }
            if let Some(name) = &name {
                let known = |c: char| c.is_ascii_alphanumeric() || "_-.".contains(c);
                let why = if out.iter().any(|b| b.name == *name) {
                    Some(format!("two binaries have the name `{name}`"))
                } else if name.is_empty() || name.starts_with('.') || !name.chars().all(known) {
                    Some(format!("`{name}` can't be the name of a binary"))
                } else {
                    None
                };
                if let Some(why) = why {
                    self.error(item.lo, item.hi, why);
                    continue;
                }
            }
            if let (Some(name), Some((main, main_span))) = (name, main) {
                out.push(Bin {
                    name,
                    main,
                    main_span,
                });
            }
        }
    }

    fn image(&mut self, t: &Table) -> Image {
        let mut image = Image::default();
        let (mut address, mut load_address) = (None, None);
        for f in &t.entries {
            match f.key.as_str() {
                "address" => {
                    address = self.address(&f.item, "address");
                    if let Some(n) = address
                        && (Image::LOW_END..Image::HIGH).contains(&n)
                    {
                        let msg = "the program has to be below 2 GiB or in the highest 2 GiB";
                        self.error(f.item.lo, f.item.hi, msg.into())
                            .help
                            .push("the highest 2 GiB begin at `0xffffffff80000000`".into());
                    }
                }
                "load_address" => load_address = self.address(&f.item, "load_address"),
                "stack" => match f.item.value {
                    Value::Int(n)
                        if n >= Image::LEAST_STACK as i64
                            && (n as u64).is_multiple_of(Image::PAGE) =>
                    {
                        image.stack = n as u64;
                    }
                    Value::Int(n) => {
                        let least = Image::LEAST_STACK;
                        let msg = format!(
                            "`stack` must be a multiple of 4096, and at least {least}, not {n}"
                        );
                        self.error(f.item.lo, f.item.hi, msg);
                    }
                    _ => self.wrong_type(&f.item, "a positive integer", "stack"),
                },
                _ => self.unknown(f, &["address", "load_address", "stack"], "`[image]`"),
            }
        }
        image.address = address.unwrap_or(image.address);
        image.load_address = load_address.unwrap_or(image.address);
        image
    }

    /// An address as a text such as `"0x100000"`. TOML has no whole numbers
    /// above 2^63.
    fn address(&mut self, item: &Item, field: &str) -> Option<u64> {
        let text = self.string(item, field)?;
        let digits = text.strip_prefix("0x").unwrap_or_default();
        let only_digits = digits.bytes().all(|b| b.is_ascii_hexdigit());
        let found = match only_digits {
            true => u64::from_str_radix(digits, 16).ok(),
            false => None,
        };
        let Some(n) = found else {
            let msg = format!("`{text}` isn't an address such as `0x100000`");
            self.error(item.lo, item.hi, msg);
            return None;
        };
        if n % Image::PAGE != 0 {
            let msg = format!("`{field}` must be a multiple of 4096 (`0x1000`)");
            self.error(item.lo, item.hi, msg);
            return None;
        }
        Some(n)
    }

    fn build(&mut self, t: &Table) -> Build {
        let mut b = Build::default();
        for f in &t.entries {
            match f.key.as_str() {
                "targets" => b.targets = self.strings(&f.item, "targets"),
                "std_features" => b.std_features = self.strings(&f.item, "std_features"),
                "comptime_steps" => match f.item.value {
                    Value::Int(n) if n > 0 => b.comptime_steps = Some(n as u64),
                    Value::Int(n) => {
                        self.error(
                            f.item.lo,
                            f.item.hi,
                            format!("`comptime_steps` must be a positive integer, not {n}"),
                        );
                    }
                    _ => self.wrong_type(&f.item, "a positive integer", "comptime_steps"),
                },
                "release" => {
                    if let Some(r) = self.table(f, "release") {
                        for g in &r.entries {
                            match g.key.as_str() {
                                "lto" => b.release_lto = self.bool(&g.item, "release.lto"),
                                _ => self.unknown(g, &["lto"], "`[build.release]`"),
                            }
                        }
                    }
                }
                _ => self.unknown(
                    f,
                    &["targets", "std_features", "release", "comptime_steps"],
                    "`[build]`",
                ),
            }
        }
        b
    }
}

/// Segments of lowercase ASCII letters, digits, `_`, `-` and `.`, separated by
/// `/`; a segment starts with a letter or a digit.
pub fn valid_package_name(s: &str) -> bool {
    !s.is_empty()
        && s.split('/').all(|seg| {
            seg.bytes()
                .next()
                .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                && seg.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.')
                })
        })
}

/// `min` to `max` dot-separated numbers.
fn valid_version(s: &str, min: usize, max: usize) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    (min..=max).contains(&parts.len())
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether the version `found` is enough for `requirement`: `1.4` accepts
/// `1.4.0` and every later `1.x.y`.
pub fn accepts(requirement: &str, found: &str) -> bool {
    let parts = |s: &str| {
        let mut all: Vec<u64> = s.split('.').filter_map(|p| p.parse().ok()).collect();
        all.resize(3, 0);
        all
    };
    let (wanted, found) = (parts(requirement), parts(found));
    wanted[0] == found[0] && found >= wanted
}

/// The candidate closest to `word`, if it is a likely typo: at most a third of
/// its letters differ.
pub fn closest<'a>(word: &str, candidates: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let limit = (word.chars().count() / 3).max(1);
    candidates
        .map(|c| (distance(word, c), c))
        .filter(|(d, _)| *d <= limit)
        .min_by_key(|(d, _)| *d)
        .map(|(_, c)| c)
}

/// The number of single-character insertions, deletions, substitutions and
/// swaps of neighbours that turn `a` into `b`.
fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev2 = vec![0; b.len() + 1];
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                cur[j] = cur[j].min(prev2[j - 2] + 1);
            }
        }
        prev2 = std::mem::replace(&mut prev, cur);
    }
    prev[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_versions() {
        assert!(valid_package_name("github.com/my-org/postgres"));
        assert!(valid_package_name("stripe/v2"));
        assert!(!valid_package_name("MyApp"));
        assert!(!valid_package_name("a//b"));
        assert!(!valid_package_name("-a"));
        assert!(valid_version("1.4", 1, 3));
        assert!(!valid_version("1.4", 3, 3));
        assert!(!valid_version("1.x", 1, 3));
        assert!(accepts("1.4", "1.4.0") && accepts("1.4", "1.10.2") && accepts("2", "2.0.1"));
        assert!(!accepts("1.4", "1.3.9") && !accepts("1.4", "2.4.0") && !accepts("1.4.2", "1.4.1"));
    }

    /// A field with a wrong value isn't missing as well.
    #[test]
    fn one_mistake_one_error() {
        let package = "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2026\"\n";
        for text in [
            "package = 3\n".to_string(),
            format!("{package}[dependencies]\n\"b/c\" = {{ version = 3 }}\n"),
            format!("{package}[[bin]]\nname = 3\nmain = \"src/main.tsr\"\n"),
        ] {
            let mut sources = base::source::SourceMap::new();
            let file = sources.add("tsootr.toml", &text);
            assert_eq!(parse(&text, file).1.len(), 1, "{text}");
        }
    }

    #[test]
    fn typos() {
        assert_eq!(
            closest("editon", ["name", "edition"].into_iter()),
            Some("edition")
        );
        assert_eq!(closest("lisence", ["license"].into_iter()), Some("license"));
        assert_eq!(closest("zzz", ["name"].into_iter()), None);
        assert_eq!(distance("ab", "ba"), 1);
    }
}
