# The bootstrap compiler

The Tsootr compiler and tools, written in Rust. This compiler builds the first compiler that is [written in Tsootr](https://github.com/tsootr/lang/blob/main/README.md), and is kept until two releases were built without it. The language is defined in the [language reference](https://github.com/tsootr/reference/blob/main/README.md), and the compiler's design is described in [docs/internals/specs/](docs/internals/specs/README.md), starting with the [compiler architecture](docs/internals/specs/compiler-architecture.md). The order of work is the [development plan](docs/internals/specs/development-plan.md).

## Building and testing

The examples, the tests for the rules, the documentation and [lang](https://github.com/tsootr/lang), which has the standard library, are repositories of their own, and submodules here. The compiler doesn't build without them:

```console
$ git clone --recurse-submodules https://github.com/tsootr/bootstrap
$ git submodule update --init    # in a clone that was made without them
```

Run these commands in the folder of the repository. The Rust version is pinned in `rust-toolchain.toml`.

```console
$ cargo build                                   # the tsootr binary: target/debug/tsootr
$ cargo run -- check examples/traits/eq.tsr  # check a file or a package
$ cargo test                                    # every test, including the documentation corpus
$ cargo clippy --all-targets -- -D warnings     # lints, as CI runs them
$ cargo run -p corpus --bin tsootr-corpus        # count and check the code blocks of docs/ and examples/
$ cargo run --release -p bench -- gen           # write a generated 100,000-line package
$ cargo run --release -p bench -- run           # time each stage on it and on the corpus
$ cargo run --release -p bench -- db            # time the query engine
$ TSOOTR_FUZZ_SECS=3600 cargo test --release -p syntax --test fuzz   # fuzz the parser for an hour
$ TSOOTR_FUZZ_SECS=600 cargo test --release -p resolve --test fuzz   # fuzz the tsootr.toml reader
$ TSOOTR_FUZZ_SECS=3600 cargo test -p testrun --test fuzz             # random programs, checked and run both ways
$ TSOOTR_BOOTS=1000 cargo test -p driver --test boot                  # boot a program 1,000 times in an emulator
```

The tests for debuggers and for programs without an operating system need `gdb` and `qemu-system-x86_64`.

Snapshot tests store their expected output under `crates/*/tests/snapshots/`. After an intended change, run `UPDATE_SNAPSHOTS=1 cargo test` and review the difference.

### Testing another standard library

The standard library is changed in a clone of `lang`, not in the submodule. `TSOOTR_STD` tells the tests, the build and the finished `tsootr` to use another folder:

```console
$ TSOOTR_STD=/path/to/lang/std cargo test
```

The pages come from the submodule. To test a commit with its pages, check it out there:

```console
$ git -C lang fetch /path/to/lang HEAD && git -C lang checkout FETCH_HEAD
```

## Folders

| Folder | Repository | What is in it |
|---|---|---|
| `crates/` | this one | the compiler and the tools |
| `lang/` | [lang](https://github.com/tsootr/lang) | the standard library, written in Tsootr, in `lang/std`, and its pages in `lang/docs/std`. The compiler in Tsootr there isn't used here |
| `examples/` | [examples](https://github.com/tsootr/examples) | example programs |
| `tests/` | [tests](https://github.com/tsootr/tests) | a test for each rule of the reference |
| `docs/book/`, `docs/reference/` | [book](https://github.com/tsootr/book), [reference](https://github.com/tsootr/reference) | the documentation of the language |
| [`docs/`](docs/README.md) | this one | how the compiler is built, the plan, the style guide |
| `tools/` | this one | `repos.sh` |

A change often touches several repositories. `tools/repos.sh` works on all of them: `status`, `branch`, `commit "text"` and `push`. Run `tools/repos.sh branch` before you change a file in a submodule, or the commit belongs to no branch. It leaves `lang/` alone, which only names the commit that this compiler uses.

## Crates

| Crate | Job |
|---|---|
| `base` | arrays addressed by index, hashing, the string interner, source files and positions, diagnostics |
| `syntax` | lexer, parser and lossless syntax tree |
| `fmt` | the formatter ([spec](docs/internals/specs/formatter.md)) |
| `db` | the incremental database: memoised queries, dependency tracking and stable content hashes |
| `resolve` | `tsootr.toml`, packages, module trees, the items and scope of each file, and the checks of imports |
| `types` | the intern pool of types, the built-in types, the signatures of declarations, the implementations of traits, and the checking of bodies: inference, local names, patterns, exhaustive `match`, methods of traits, failures and closures, capabilities, contracts, attributes and `comptime` parameters |
| `sir` | SIR, the intermediate code: definition, function headers, builder, checker, text form, and the lowering of checked bodies to it ([spec](docs/internals/specs/sir.md)) |
| `ownck` | the ownership pass: moves, copies, drops, initialisation and exclusivity ([spec](docs/internals/specs/sir.md#the-ownership-pass)) |
| `mono` | collects the functions and constants that a program uses, one for each list of type arguments |
| `lir` | LIR, the low-level intermediate code: layouts, lowering, text form and checker ([spec](docs/internals/specs/lir.md)) |
| `opt` | the optimiser of release builds ([design](docs/internals/plans/optimiser.md)) |
| `cg-fast` | the fast code generator for x86-64: instruction encoder and registers |
| `link` | writes a static ELF executable |
| `driver` | the `tsootr` binary, which carries the sources of the standard library |
| `corpus` | the documentation corpus and its checks |
| `bench` | the speed benchmarks |

The other crates of the [architecture](docs/internals/specs/compiler-architecture.md#parts-of-the-compiler) are created when their phase starts.

The standard library's sources are in `lang/std/`, one directory per module, and the `tsootr` binary contains them. The compiler finds the items it implements there by the attribute `@builtin` ([built-in types](https://github.com/tsootr/reference/blob/main/builtin-types.md#types-the-compiler-implements)).

The tests for the rules of the reference are in `tests/rules/`. The crate `testrun` runs them.

## Licence

[MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE), as you choose.
