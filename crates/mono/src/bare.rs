//! What takes the place of functions of `std/runtime` in a program without an
//! operating system (`std/runtime/bare.tsr`).

/// The functions that have another one, whose name begins with `bare_`.
const REPLACED: &[(&str, &str)] = &[
    ("at_limit", "bare_at_limit"),
    ("bad_range", "bare_bad_range"),
    ("begin_cleanup", "bare_begin_cleanup"),
    ("broken_contract", "bare_broken_contract"),
    ("caught", "bare_caught"),
    ("check_panicked", "bare_check_panicked"),
    ("chunk_for", "bare_chunk_for"),
    ("clause_panicked", "bare_clause_panicked"),
    ("cleanups", "bare_cleanups"),
    ("end_cleanup", "bare_end_cleanup"),
    ("give_pages", "bare_give_pages"),
    ("go_on", "bare_go_on"),
    ("lock", "bare_lock"),
    ("move_pages", "bare_move_pages"),
    ("no_result", "bare_no_result"),
    ("pages", "bare_pages"),
    ("panic_int", "bare_panic_int"),
    ("panic_ints", "bare_panic_ints"),
    ("panic_uint", "bare_panic_uint"),
    ("panic_uints", "bare_panic_uints"),
    ("panic_with", "bare_panic_with"),
    ("start_panic", "bare_start_panic"),
    ("start_program", "bare_start_program"),
    ("stop", "bare_stop"),
    ("unlock", "bare_unlock"),
];

/// The function that takes the place of `name` of `std/runtime`.
pub fn replaced(name: &str) -> Option<&'static str> {
    let found = REPLACED.iter().find(|r| r.0 == name);
    found.map(|r| r.1)
}
