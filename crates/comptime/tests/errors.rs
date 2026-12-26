//! `error_text` of `std/runtime` says what the interpreter takes from the
//! Rust library.

mod common;

use base::source::SourceMap;
use comptime::instance::Target;
use comptime::value::Value;
use comptime::{Ending, Machine};
use db::Db;
use resolve::loader;

#[test]
fn texts_of_errors() {
    let dir = std::env::temp_dir().join(format!("tsootr-errors-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("main.tsr");
    std::fs::write(&file, "fn main() -> () {}\n").unwrap();
    let (mut db, mut sources) = (Db::new(), SourceMap::new());
    comptime::install(&db);
    let std = common::std_dir();
    let std = loader::StdSource::Dir(&std);
    loader::load_file(&mut db, &mut sources, &file, std, &dir).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let mut out = common::Recorder::default();
    let mut m = Machine::new(&db, Some(&sources), &mut out);
    let Ok(Target::Code(code)) = m.runtime("error_text", &[]) else {
        panic!("no `error_text`");
    };
    let mut known = 0;
    for n in 1..134 {
        let Ending::Value(Value::Str(found)) = m.run(code.clone(), vec![Value::Int(n)]) else {
            panic!("no text for {n}");
        };
        if *found == *format!("system error {n}") {
            continue;
        }
        let expected = std::io::Error::from_raw_os_error(n as i32).to_string();
        let expected = expected.split(" (os error").next().unwrap().to_string();
        assert!(found.eq_ignore_ascii_case(&expected), "{n}: {found}");
        known += 1;
    }
    assert!(known > 40, "{known}");
}
