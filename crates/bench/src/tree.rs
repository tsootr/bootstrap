//! Generates a large, deterministic Tsootr source tree for benchmarks.
//!
//! The tree is a package: `tsootr.toml` and `src/` with one module per
//! directory. Each module imports up to two earlier modules, so the modules
//! form a graph without cycles, as in a real program. Every file is built from
//! the same template, which uses the common constructs of service code:
//! structs, enums, `impl` blocks, `match`, loops, failing functions and tests.
//!
//! `ownck/tests/corpus.rs` checks that a generated tree has no ownership
//! errors.

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::Path;

/// Files per module.
const FILES_PER_MODULE: usize = 4;

/// Writes a package of about `lines` lines into `dir`, replacing it. Its
/// program writes the number of its files that work, which is all of them.
/// Returns the number of lines written.
pub fn generate(dir: &Path, lines: usize) -> io::Result<usize> {
    if dir.exists() {
        fs::remove_dir_all(dir)?;
    }
    fs::create_dir_all(dir.join("src"))?;
    fs::write(
        dir.join("tsootr.toml"),
        "[package]\nname = \"benchtree\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    )?;

    let per_file = unit(0, 0, &[]).lines().count();
    let files = lines.div_ceil(per_file).max(1);
    let modules = files.div_ceil(FILES_PER_MODULE);
    let mut written = 0;
    for m in 0..modules {
        let mdir = dir.join("src").join(format!("m{m:04}"));
        fs::create_dir_all(&mdir)?;
        let deps: Vec<usize> = [m.checked_sub(1), m.checked_sub(7)]
            .into_iter()
            .flatten()
            .collect();
        for f in 0..FILES_PER_MODULE {
            let n = m * FILES_PER_MODULE + f;
            if n >= files {
                break;
            }
            // Only the first file of a module imports, so every import is used once.
            let text = unit(m, n, if f == 0 { &deps } else { &[] });
            written += text.lines().count();
            fs::write(mdir.join(format!("f{f}.tsr")), text)?;
        }
    }
    // `main` reaches every function of the package, so that all of it is
    // compiled.
    let mut main = String::new();
    for m in 0..modules {
        let _ = writeln!(main, "import ~/m{m:04};");
    }
    main.push_str("\nfn main() -> () with Std {\n    mut fine = 0;\n");
    for n in 0..files {
        let m = n / FILES_PER_MODULE;
        let _ = writeln!(main, "    if m{m:04}.use{n}() {{ fine += 1; }}");
    }
    main.push_str("    println(fine);\n}\n");
    written += main.lines().count();
    fs::write(dir.join("src/main.tsr"), main)?;
    Ok(written)
}

/// One file of module `m`, with items numbered `n`, importing modules `deps`.
fn unit(m: usize, n: usize, deps: &[usize]) -> String {
    let mut s = String::new();
    for d in deps {
        let _ = writeln!(s, "import ~/m{d:04};");
    }
    if !deps.is_empty() {
        s.push('\n');
    }
    // Every imported module is used, so the package has no unused import.
    let dep_call = if deps.is_empty() {
        "4".to_string()
    } else {
        deps.iter()
            .map(|d| format!("m{d:04}.score{}(4)", d * FILES_PER_MODULE))
            .collect::<Vec<_>>()
            .join(" + ")
    };
    let _ = write!(
        s,
        r#"/// A record of kind {n}, in module {m}.
@derive(Eq, Debug, Copy)
export opaque struct Item{n} {{
    pub id: Int,
    pub name: Str,
    score: Float,
    tags: List<Str>,
}}

/// What can happen to an `Item{n}`.
export enum Event{n} {{
    Created(id: Int),
    Renamed(id: Int, name: Str),
    Tagged(tag: Str),
    Deleted,
}}

/// Why an `Item{n}` can't be found.
@derive(Error, Debug)
export enum Missing{n} {{
    @{{ msg: "no item {{id}}" }}
    NoSuchId(id: Int),
    @{{ msg: "no items" }}
    Empty,
}}

impl Item{n} {{
    /// A new item with no tags.
    fn new(id: Int, own name: Str) -> Item{n} {{
        Item{n} {{ id, name, score: 0.0, tags: [] }}
    }}

    /// Changes the name.
    pub fn rename(mut self, own name: Str) -> () {{
        self.name = name;
    }}

    /// The score plus one point per tag.
    pub fn total(self) -> Float {{
        mut sum = self.score;
        for tag in self.tags {{
            if !tag.is_empty() {{
                sum += 1.0;
            }}
        }}
        sum
    }}
}}

/// Applies `event` to `item`, and says whether it still exists.
export fn apply{n}(mut item: Item{n}, own event: Event{n}) -> Bool {{
    match event {{
        .Created(id) => item.id == id,
        .Renamed(id, name) => {{
            if id != item.id {{
                return false;
            }}
            item.rename(name);
            true
        }}
        .Tagged(tag) => {{
            item.tags.push(tag);
            true
        }}
        .Deleted => false,
    }}
}}

/// The item with `id`.
export fn find{n}(items: List<Item{n}>, id: Int) -> Item{n} fails Missing{n} {{
    if items.is_empty() {{
        fail .Empty;
    }}
    for item in items {{
        if item.id == id {{
            return item.copy();
        }}
    }}
    fail .NoSuchId(id)
}}

/// A score from a number of points.
export fn score{n}(points: Int) -> Int {{
    mut total = 0;
    mut i = 0;
    while i < points {{
        total += i * 2 + 1;
        i += 1;
    }}
    total
}}

/// A short description of `item`.
export fn describe{n}(item: Item{n}) -> Str {{
    val points = {dep_call};
    "item {{item.id}} ({{item.name}}): {{points}} points"
}}

/// Calls everything above, and says whether it did what it should.
export fn use{n}() -> Bool {{
    mut item = Item{n}.new(1, "a");
    val renamed = apply{n}(&item, .Renamed(1, "b"));
    val tagged = apply{n}(&item, .Tagged("t"));
    val found = find{n}([item.copy()], 1) catch return false;
    val described = describe{n}(found).starts_with("item 1 (b): ");
    val same = found == item && found.total() == 1.0;
    renamed && tagged && described && same && score{n}(3) == 9
}}

test "apply{n} renames the item" {{
    mut item = Item{n}.new(1, "a");
    expect(apply{n}(&item, .Renamed(1, "b")));
    expect_eq(item.name, "b");
}}

test "find{n} fails on an empty list" {{
    expect_err(find{n}([], 1), .Empty);
}}
"#
    );
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_requested_size() {
        let dir = std::env::temp_dir().join(format!("tsootr-bench-gen-{}", std::process::id()));
        let lines = generate(&dir, 5_000).unwrap();
        assert!((5_000..6_500).contains(&lines), "{lines}");
        assert!(dir.join("src/m0000/f0.tsr").is_file());
        let f = fs::read_to_string(dir.join("src/m0008/f0.tsr")).unwrap();
        assert!(f.starts_with("import ~/m0007;\nimport ~/m0001;\n"));
        // Generation is deterministic.
        let again = fs::read_to_string(dir.join("src/m0003/f2.tsr")).unwrap();
        generate(&dir, 5_000).unwrap();
        assert_eq!(
            again,
            fs::read_to_string(dir.join("src/m0003/f2.tsr")).unwrap()
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The generated package has no errors, so every
    /// stage measures the work of a valid program.
    #[test]
    fn generated_package_checks() {
        let dir = std::env::temp_dir().join(format!("tsootr-bench-check-{}", std::process::id()));
        generate(&dir, 5_000).unwrap();
        let std_dir = base::folders::std();
        let mut db = db::Db::new();
        let mut sources = base::source::SourceMap::new();
        resolve::loader::load(&mut db, &mut sources, &dir, Some(&std_dir), &dir).unwrap();
        let diags = db.get::<resolve::PackageDiagnostics>(&0);
        let shown: Vec<String> = diags.iter().map(|d| d.render(&sources)).collect();
        assert!(diags.is_empty(), "{}", shown.join("\n"));
        let shown: Vec<String> = db
            .get::<types::PackageCheck>(&0)
            .iter()
            .map(|d| d.render(&sources))
            .collect();
        assert!(shown.is_empty(), "{}", shown.join("\n"));
        fs::remove_dir_all(&dir).unwrap();
    }
}
