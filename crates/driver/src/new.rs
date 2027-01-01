//! `tsootr new`: a directory with a package that runs.

use resolve::manifest::valid_package_name;
use std::path::Path;
use std::process::ExitCode;

const PROGRAM: &str = r#"fn main() -> () {
    println("Hello, world!")
}
"#;

const LIBRARY: &str = r#"/// A greeting for `name`.
export fn greeting(name: Str) -> Str => "Hello, {name}!";

test "a greeting has the name" {
    expect_eq(greeting("world"), "Hello, world!");
}
"#;

/// `tsootr new <name> [--lib]`
pub fn run(args: &[String]) -> ExitCode {
    let mut names = Vec::new();
    let mut library = false;
    for a in args {
        match a.as_str() {
            "--lib" => library = true,
            "--service" => return wrong("`tsootr new --service` isn't built yet"),
            flag if flag.starts_with('-') => {
                return wrong(&format!("unknown flag `{flag}` for `tsootr new`"));
            }
            name => names.push(name),
        }
    }
    let [name] = names[..] else {
        return wrong("`tsootr new` needs one name, such as `tsootr new scores`");
    };
    if !valid_package_name(name) {
        eprintln!("error: `{name}` isn't a valid package name");
        eprintln!(
            "  help: use lowercase letters, digits, `_`, `-` and `.`, with `/` between segments, such as `github.com/acme/billing`"
        );
        return ExitCode::from(2);
    }
    // `github.com/acme/billing` is made in `billing`.
    let dir = name.rsplit('/').next().unwrap_or(name);
    match write(Path::new(dir), name, library) {
        Ok(()) => {
            println!("created the package `{name}` in `{dir}`");
            let first = if library { "test" } else { "run" };
            println!("  next: cd {dir}, and then tsootr {first}");
            ExitCode::SUCCESS
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            eprintln!("error: `{dir}` exists already");
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("error: cannot create `{dir}`: {e}");
            ExitCode::FAILURE
        }
    }
}

fn write(dir: &Path, name: &str, library: bool) -> std::io::Result<()> {
    // Fails when the directory exists: nothing is ever replaced.
    std::fs::create_dir(dir)?;
    std::fs::create_dir(dir.join("src"))?;
    let manifest =
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\n");
    std::fs::write(dir.join("tsootr.toml"), manifest)?;
    std::fs::write(dir.join(".gitignore"), "/target/\n")?;
    match library {
        true => std::fs::write(dir.join("src/lib.tsr"), LIBRARY),
        false => std::fs::write(dir.join("src/main.tsr"), PROGRAM),
    }
}

fn wrong(message: &str) -> ExitCode {
    eprintln!("error: {message}");
    ExitCode::from(2)
}
