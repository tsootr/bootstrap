//! The names of the prelude, which every file can use without an import
//! (`https://github.com/tsootr/lang/blob/main/docs/std/prelude.md`).
//!
//! The list is fixed by the edition (`https://github.com/tsootr/reference/blob/main/modules.md`, editions),
//! so it is written here; the declarations are in the standard library's
//! module `std/prelude`, except for the few names [`home`] places elsewhere.
//! A file's own declarations and imports hide them:
//! [`FileScope::lookup`](crate::imports::FileScope::lookup) consults this
//! list last.

/// Every name of the prelude, sorted.
pub const NAMES: &[&str] = &[
    "Add",
    "BFloat16",
    "Bool",
    "Byte",
    "Bytes",
    "BytesBuilder",
    "Case",
    "Char",
    "CheckedPtr",
    "Clock",
    "Closed",
    "Code",
    "Contains",
    "Copy",
    "Debug",
    "Default",
    "Div",
    "Drop",
    "Duration",
    "Env",
    "Eq",
    "Error",
    "F8E4M3",
    "F8E5M2",
    "Field",
    "Float",
    "Float16",
    "Float32",
    "From",
    "Fs",
    "Full",
    "Hash",
    "Hasher",
    "Impl",
    "Index",
    "Instant",
    "Int",
    "Int128",
    "Int16",
    "Int32",
    "Int64",
    "Int8",
    "Iter",
    "Iterable",
    "Iterator",
    "List",
    "Log",
    "Map",
    "Metrics",
    "Mul",
    "Neg",
    "Net",
    "Never",
    "Option",
    "Ord",
    "Ordering",
    "Parse",
    "ParseBoolError",
    "ParseFloatError",
    "ParseIntError",
    "Path",
    "Plain",
    "Process",
    "Rand",
    "Range",
    "Receiver",
    "Rem",
    "Result",
    "Send",
    "Sender",
    "Set",
    "SharedPtr",
    "Show",
    "SinglePtr",
    "Spawner",
    "Std",
    "Stdio",
    "Str",
    "StrBuilder",
    "Sub",
    "SyncSharedPtr",
    "Task",
    "TaskPanicked",
    "Time",
    "TimedOut",
    "TryFrom",
    "Type",
    "TypeKind",
    "UInt",
    "UInt128",
    "UInt16",
    "UInt32",
    "UInt64",
    "UInt8",
    "Utf8Error",
    "WeakPtr",
    "assert",
    "channel",
    "check_cancel",
    "discard",
    "env",
    "eprintln",
    "fs",
    "ident",
    "isolate",
    "log",
    "max",
    "min",
    "net",
    "panic",
    "print",
    "println",
    "rand",
    "sleep",
    "todo",
    "unreachable",
];

/// The module of the standard library that declares the prelude name
/// `name`, or a standard capability that has to be imported.
pub fn home(name: &str) -> &'static str {
    match name {
        "Env" | "Process" | "Rand" => "os",
        "Fs" | "Path" => "fs",
        "Hasher" => "hash",
        "Net" => "net",
        "Programs" => "process",
        "Stdio" => "io",
        _ => "prelude",
    }
}

/// The module of the standard library that the lowercase prelude name `name`
/// stands for.
pub fn module(name: &str) -> Option<&'static str> {
    Some(match name {
        "env" => "os/env",
        "fs" => "fs",
        "log" => "log",
        "net" => "net",
        "rand" => "os/rand",
        _ => return None,
    })
}

/// Whether `name` is a prelude name.
pub fn contains(name: &str) -> bool {
    NAMES.binary_search(&name).is_ok()
}

/// The standard library modules that the prelude provides under their own
/// name, so that `import std/log;` binds the same module and is never
/// reported as unused (`https://github.com/tsootr/reference/blob/main/modules.md`, imports, rule 12).
pub const MODULES: &[&str] = &["std/fs", "std/log", "std/net", "std/os/env", "std/os/rand"];

#[cfg(test)]
mod tests {
    #[test]
    fn sorted() {
        assert!(super::NAMES.windows(2).all(|w| w[0] < w[1]));
    }
}
