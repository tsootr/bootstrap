//! Finding fenced code blocks in Markdown and in `///` doc comments.

use crate::{Block, Kind};

/// The blocks of a Markdown page, and the project its
/// `<!-- project: path -->` comment names.
pub fn extract_page(text: &str) -> (Vec<Block>, Option<String>) {
    let lines: Vec<(u32, &str)> = text
        .lines()
        .enumerate()
        .map(|(i, l)| (i as u32 + 1, l))
        .collect();
    extract_blocks(&lines)
}

/// The blocks inside the `///` doc comments of a source file. Each run of
/// doc-comment lines is read as Markdown, with `///` and one space removed.
pub fn extract_doc_comment_blocks(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut run: Vec<(u32, &str)> = Vec::new();
    for (i, line) in text.lines().enumerate() {
        match line.trim_start().strip_prefix("///") {
            Some(rest) if !rest.starts_with('/') => {
                run.push((i as u32 + 1, rest.strip_prefix(' ').unwrap_or(rest)));
            }
            _ => {
                blocks.extend(extract_blocks(&run).0);
                run.clear();
            }
        }
    }
    blocks.extend(extract_blocks(&run).0);
    blocks
}

/// The blocks of numbered Markdown lines, and the project comment if any.
pub fn extract_blocks(lines: &[(u32, &str)]) -> (Vec<Block>, Option<String>) {
    let mut blocks = Vec::new();
    let mut project = None;
    let mut i = 0;
    while i < lines.len() {
        let (line_no, line) = lines[i];
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        let ticks = trimmed.bytes().take_while(|&b| b == b'`').count();
        if ticks < 3 {
            if let Some(p) = trimmed
                .strip_prefix("<!-- project:")
                .and_then(|r| r.trim_end().strip_suffix("-->"))
            {
                project = Some(p.trim().to_string());
            }
            i += 1;
            continue;
        }
        let info = trimmed[ticks..].trim().to_string();
        let mut body = Vec::new();
        i += 1;
        let mut closed = false;
        while i < lines.len() {
            let l = lines[i].1;
            let t = l.trim();
            if t.len() >= ticks && t.bytes().all(|b| b == b'`') {
                closed = true;
                i += 1;
                break;
            }
            // Remove up to the fence's own indentation.
            let strip = l.len() - l.trim_start().len();
            body.push(&l[strip.min(indent)..]);
            i += 1;
        }
        let mut block = make_block(line_no, &info, &body);
        if !closed {
            block.problems.push("code block is never closed".into());
        }
        blocks.push(block);
    }
    (blocks, project)
}

fn make_block(line: u32, info: &str, body: &[&str]) -> Block {
    let mut words = info.split_whitespace();
    let lang = words.next().unwrap_or("").to_string();
    let mut problems = Vec::new();
    let rest: Vec<&str> = words.collect();

    let file = rest.iter().find_map(|w| w.strip_prefix("file="));
    let kind = if let Some(f) = file {
        if f.is_empty() {
            problems.push("`file=` without a path".into());
        }
        Kind::ProjectFile(f.to_string())
    } else if lang == "tsootr" {
        match rest.first().copied() {
            None => Kind::Run,
            Some("no_run") => Kind::NoRun,
            Some("fragment") => Kind::Fragment,
            Some("compile_fail") => {
                let codes: Vec<String> = rest[1..].iter().map(|s| s.to_string()).collect();
                if codes.is_empty() {
                    problems.push("`compile_fail` without an error code".into());
                }
                Kind::CompileFail(codes)
            }
            Some(other) => {
                problems.push(format!("unknown `tsootr` block marker `{other}`"));
                Kind::Other
            }
        }
    } else {
        Kind::Other
    };
    if matches!(kind, Kind::Run | Kind::NoRun | Kind::Fragment) && rest.len() > 1 {
        problems.push(format!("unexpected words after `{}`", rest[0]));
    }
    if lang == "tsootr" && matches!(kind, Kind::Run) && !rest.is_empty() {
        problems.push(format!("unexpected words in `{info}`"));
    }

    let is_tsootr = lang == "tsootr";
    let mut source = String::new();
    for l in body {
        let l = if is_tsootr && kind.is_compiled() {
            if *l == "#" {
                ""
            } else {
                l.strip_prefix("# ").unwrap_or(l)
            }
        } else {
            l
        };
        source.push_str(l);
        source.push('\n');
    }

    let output = if is_tsootr {
        read_output(body, &mut problems)
    } else {
        None
    };
    Block {
        line,
        lang,
        info: info.to_string(),
        kind,
        source,
        output,
        problems,
    }
}

/// The expected output of a block: a `// Output: text` line, or a
/// `// Output:` line followed by `// ` lines. Nothing but blank lines may follow.
fn read_output(body: &[&str], problems: &mut Vec<String>) -> Option<Vec<String>> {
    let start = body
        .iter()
        .position(|l| l.trim_start().starts_with("// Output:"))?;
    let first = body[start].trim_start()["// Output:".len()..].trim();
    let mut out = Vec::new();
    let mut end = start + 1;
    if !first.is_empty() {
        out.push(first.to_string());
    } else {
        while end < body.len() {
            let l = body[end].trim_start();
            if l == "//" {
                out.push(String::new());
            } else if let Some(text) = l.strip_prefix("// ") {
                out.push(text.trim_end().to_string());
            } else {
                break;
            }
            end += 1;
        }
    }
    if body[end..].iter().any(|l| !l.trim().is_empty()) {
        problems.push("`// Output:` must come after the last statement of the block".into());
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocks(md: &str) -> Vec<Block> {
        extract_page(md).0
    }

    #[test]
    fn kinds_and_hidden_lines() {
        let md = "text\n```tsootr\n# val x = 1;\n#\nprintln(\"{x}\");\n// Output: 1\n```\n\
                  ```tsootr compile_fail E0301 E0302\nx\n```\n```tsootr fragment\nfn f();\n```\n\
                  ```toml\na = 1\n```\n";
        let b = blocks(md);
        assert_eq!(b.len(), 4);
        assert_eq!(b[0].kind, Kind::Run);
        assert_eq!(b[0].line, 2);
        assert_eq!(
            b[0].source,
            "val x = 1;\n\nprintln(\"{x}\");\n// Output: 1\n"
        );
        assert_eq!(b[0].output, Some(vec!["1".to_string()]));
        assert_eq!(
            b[1].kind,
            Kind::CompileFail(vec!["E0301".into(), "E0302".into()])
        );
        assert_eq!(b[2].kind, Kind::Fragment);
        assert_eq!(b[3].kind, Kind::Other);
        assert!(b.iter().all(|b| b.problems.is_empty()));
    }

    #[test]
    fn multi_line_output_and_misplaced_output() {
        let b = blocks("```tsootr\nprintln(\"a\");\n// Output:\n// a\n//\n// b\n```\n");
        assert_eq!(b[0].output, Some(vec!["a".into(), "".into(), "b".into()]));
        let b = blocks("```tsootr\n// Output: 1\nprintln(\"1\");\n```\n");
        assert_eq!(b[0].problems.len(), 1);
    }

    #[test]
    fn indented_fence_and_project() {
        let md = "<!-- project: examples/projects/shorty -->\n1. Item:\n   ```tsootr no_run\n   fn main() {\n       run();\n   }\n   ```\n";
        let (b, project) = extract_page(md);
        assert_eq!(project.as_deref(), Some("examples/projects/shorty"));
        assert_eq!(b[0].kind, Kind::NoRun);
        assert_eq!(b[0].source, "fn main() {\n    run();\n}\n");
    }

    #[test]
    fn project_comment_inside_fence_is_ignored() {
        let (_, project) = extract_page("```text\n<!-- project: x -->\n```\n");
        assert_eq!(project, None);
    }

    #[test]
    fn bad_markers() {
        let b = blocks("```tsootr norun\nx\n```\n```tsootr compile_fail\nx\n```\n```tsootr\nx\n");
        assert_eq!(b[0].problems.len(), 1);
        assert_eq!(b[1].problems.len(), 1);
        assert_eq!(b[2].problems, ["code block is never closed"]);
    }

    #[test]
    fn file_blocks() {
        let b = blocks("```sql file=migrations/1.sql\nselect 1;\n```\n");
        assert_eq!(b[0].kind, Kind::ProjectFile("migrations/1.sql".into()));
    }

    #[test]
    fn doc_comments() {
        let src = "/// Adds.\n///\n/// ```tsootr\n/// println(\"{add(1, 2)}\");\n/// // Output: 3\n/// ```\nfn add(a: Int, b: Int) -> Int { a + b }\n//// not a doc comment\n";
        let b = extract_doc_comment_blocks(src);
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].line, 3);
        assert_eq!(b[0].output, Some(vec!["3".into()]));
    }

    #[test]
    fn appears_in_file() {
        let file = "a\nb\nc\nd\ne\n";
        assert!(crate::appears_in("b\nc\n", file).is_ok());
        assert!(crate::appears_in("a\n// …\nd\ne\n", file).is_ok());
        assert!(crate::appears_in("b\nd\n", file).is_err());
        assert!(crate::appears_in("d\n// …\na\n", file).is_err());
    }
}
