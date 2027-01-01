//! The links between the files of the repositories of Tsootr
//! (`docs/internals/specs/doc-tests.md`, links).
//!
//! A relative link stays in its repository. A file of another one has its
//! full address, `https://github.com/tsootr/reference/blob/main/memory.md`,
//! which is looked up in the folder of that repository, without the network.

use crate::{Problem, STD_PAGES};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::{fs, io};

pub(crate) const HOST: &str = "https://github.com/tsootr/";

/// The repositories, and the folder of each. Those without a folder can't be
/// looked up. `std-docs` is an address that the older `reference` uses.
const FOLDERS: [(&str, &str); 6] = [
    ("book", "docs/book"),
    ("reference", "docs/reference"),
    ("lang", "lang"),
    ("std-docs", STD_PAGES),
    ("examples", "examples"),
    ("tests", "tests"),
];
const OTHERS: [&str; 3] = ["ages", "editors", "tsootr"];

/// What has no text of its own, and `lang`, which checks its links itself.
const SKIPPED: [&str; 7] = [
    ".git",
    "node_modules",
    "private",
    "snapshots",
    "target",
    "ages",
    "lang",
];

/// The repository of a file, whose path is relative to the root.
fn repository(path: &Path) -> &'static str {
    let mut all = FOLDERS.iter();
    all.find(|f| path.starts_with(f.1))
        .map_or("bootstrap", |f| f.0)
}

/// Checks every link of the files below `root`.
pub fn problems(root: &Path) -> io::Result<Vec<Problem>> {
    let mut files = Vec::new();
    walk(root, &mut files)?;
    files.sort();
    let mut pages = Pages::default();
    let mut out = Vec::new();
    for path in files {
        let text = fs::read_to_string(&path)?;
        let file = path.strip_prefix(root).unwrap_or(&path);
        // The pages of the older reference don't change any more, also when
        // another repository gives a page a new name.
        if file.starts_with(crate::rules::REFERENCE) {
            continue;
        }
        let mut report = |line: u32, message: String| {
            out.push(Problem {
                file: file.to_path_buf(),
                line,
                message,
            });
        };
        let mut fence = false;
        let is_page = file.extension().is_some_and(|e| e == "md");
        for (line, n) in text.lines().zip(1..) {
            for address in addresses(line) {
                if let Err(e) = look_up(root, address, &mut pages) {
                    report(n, format!("`{HOST}{address}`: {e}"));
                }
            }
            fence ^= line.trim_start().starts_with("```");
            if !is_page || fence {
                continue;
            }
            for link in relative_links(line) {
                if let Err(e) = follow(root, file, link, &mut pages) {
                    report(n, format!("`{link}`: {e}"));
                }
            }
        }
    }
    Ok(out)
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let end = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if path.is_dir() {
            if !SKIPPED.contains(&name) {
                walk(&path, out)?;
            }
        } else if ["md", "rs", "tsr", "toml", "yml", "sh"].contains(&end) {
            out.push(path);
        }
    }
    Ok(())
}

/// What follows [`HOST`] in each address of the line. The host alone, and a
/// repository without more, name no file.
fn addresses(line: &str) -> impl Iterator<Item = &str> {
    let ends = |c: char| c.is_whitespace() || "()<>\"'`|,;{}".contains(c);
    let rest = line.split(HOST).skip(1);
    let all = rest.map(move |r| r.split(ends).next().unwrap_or(""));
    all.map(|a| a.trim_end_matches(['.', ':', '/']))
        .filter(|a| a.contains('/'))
}

/// The targets of the Markdown links of a line that name a file here.
fn relative_links(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    // The parts of a line with an odd number are code.
    for text in line.split('`').step_by(2) {
        for rest in text.split("](").skip(1) {
            let Some((target, _)) = rest.split_once(')') else {
                continue;
            };
            if !target.contains(':') && !target.is_empty() {
                out.push(target);
            }
        }
    }
    out
}

fn look_up(root: &Path, address: &str, pages: &mut Pages) -> Result<(), String> {
    let (repo, rest) = address.split_once('/').unwrap_or((address, ""));
    let (rest, heading) = split(rest);
    let mut parts = rest.splitn(3, '/');
    let (kind, branch) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let rest = parts.next().unwrap_or("");
    if !["blob", "tree"].contains(&kind) || branch != "main" {
        return Err(
            "the address of a file has `/blob/main/`, that of a folder `/tree/main/`".into(),
        );
    }
    if OTHERS.contains(&repo) {
        return Ok(());
    }
    let folder = FOLDERS.iter().find(|f| f.0 == repo).map(|f| f.1);
    let path = match (folder, repo) {
        (Some(f), _) => root.join(f).join(rest),
        (None, "bootstrap") => root.join(rest),
        _ => return Err("there is no such repository".into()),
    };
    if !path.exists() {
        return Err("there is no such file".into());
    }
    if path.is_dir() != (kind == "tree") {
        return Err("`blob` is for files, and `tree` for folders".into());
    }
    pages.has(&path, heading)
}

fn follow(root: &Path, file: &Path, link: &str, pages: &mut Pages) -> Result<(), String> {
    let (target, heading) = split(link);
    if target.is_empty() {
        return pages.has(&root.join(file), heading);
    }
    let path = normal(&file.parent().unwrap_or(Path::new("")).join(target));
    let Some(path) = path.filter(|p| root.join(p).exists()) else {
        return Err("there is no such file".into());
    };
    let (from, to) = (repository(file), repository(&path));
    if from != to {
        return Err(format!(
            "it leaves the repository `{from}`: write the address of the file in `{to}`"
        ));
    }
    pages.has(&root.join(path), heading)
}

fn split(link: &str) -> (&str, Option<&str>) {
    match link.split_once('#') {
        Some((a, b)) => (a, Some(b)),
        None => (link, None),
    }
}

/// The path without `.` and `..`; `None` when it leaves the root.
fn normal(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::CurDir => {}
            c => out.push(c),
        }
    }
    Some(out)
}

/// The headings of the pages that links name.
#[derive(Default)]
struct Pages(HashMap<PathBuf, Vec<String>>);

impl Pages {
    fn has(&mut self, path: &Path, heading: Option<&str>) -> Result<(), String> {
        let Some(heading) = heading else {
            return Ok(());
        };
        if path.extension().is_none_or(|e| e != "md") {
            return Ok(());
        }
        let all = self.0.entry(path.to_path_buf()).or_insert_with(|| {
            let text = fs::read_to_string(path).unwrap_or_default();
            headings(&text)
        });
        match all.iter().any(|h| h == heading) {
            true => Ok(()),
            false => Err(format!("the page has no heading `#{heading}`")),
        }
    }
}

/// The names that GitHub gives to the headings of a page.
fn headings(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut fence = false;
    for line in text.lines() {
        fence ^= line.trim_start().starts_with("```");
        let title = line.trim_start_matches('#');
        if fence || title.len() == line.len() || !title.starts_with(' ') {
            continue;
        }
        let name = crate::rules::without_targets(title.trim()).to_lowercase();
        let kept = name
            .chars()
            .filter(|c| c.is_alphanumeric() || " -_".contains(*c));
        let name: String = kept.map(|c| if c == ' ' { '-' } else { c }).collect();
        let mut unique = name.clone();
        let mut n = 0;
        while out.contains(&unique) {
            n += 1;
            unique = format!("{name}-{n}");
        }
        out.push(unique);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_headings() {
        let page = "# A `b` & c\n```\n# no\n```\n## [Link](x.md) it\n## Twice\n## Twice\n#none\n";
        assert_eq!(headings(page), ["a-b--c", "link-it", "twice", "twice-1"]);
    }

    #[test]
    fn wrong_links() {
        let root = std::env::temp_dir().join(format!("tsootr-links-{}", std::process::id()));
        let page = format!(
            "# Page\n[a](other.md) [b](other.md#there) [c](#page) `[d](no.md)`\n\
             [e](no.md)\n[f](other.md#no)\n[g](../../lang/a.tsr)\n[h](../../../../x)\n\
             {HOST}lang/blob/main/a.tsr, {HOST}lang/tree/main/a.tsr\n{HOST}lang/blob/main/b.tsr\n\
             {HOST}book/blob/main/other.md#there\n{HOST}nothing/blob/main/a\n{HOST}lang/a.tsr\n\
             {HOST}tsootr/blob/main/README.md and {HOST}lang\n"
        );
        for (name, text) in [
            ("docs/book/page.md", page.as_str()),
            ("docs/book/other.md", "## There\n"),
            ("lang/a.tsr", ""),
        ] {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let found = problems(&root).unwrap();
        fs::remove_dir_all(&root).unwrap();
        let found: Vec<String> = found
            .iter()
            .map(|p| format!("{} {}", p.line, p.message.rsplit_once("`: ").unwrap().1))
            .collect();
        assert_eq!(
            found,
            [
                "3 there is no such file",
                "4 the page has no heading `#no`",
                "5 write the address of the file in `lang`",
                "6 there is no such file",
                "7 `blob` is for files, and `tree` for folders",
                "8 there is no such file",
                "10 there is no such repository",
                "11 the address of a file has `/blob/main/`, that of a folder `/tree/main/`",
            ]
        );
    }
}
