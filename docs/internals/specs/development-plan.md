# Development plan

This page lists the order in which the Tsootr compiler and its tools are built: phases, the steps inside each phase, and how to tell that a phase is done. The design being built is described in the [compiler architecture](compiler-architecture.md); the language it accepts is defined in the [language reference](https://github.com/tsootr/reference/blob/main/README.md).

> **Status.** Phases 0 and 1 are done; phase 2 is done except for one criterion that waits for the standard library; phase 3 waits for the standard library too, and phase 5 has begun. Tick a step's box, and an exit criterion's box, in the same change that completes it.
>
> **What comes next** is in the [plan for a stable core](../plans/core-self-hosting-os.md): the core language first, then a program without an operating system, a freeze, an optimiser and self-hosting. Work on the standard library is paused, and the rest of phases 6 to 9 follows later.

| Phase | State |
|---|---|
| 0. Groundwork | done: every step and every exit criterion passes locally. The result of the CI workflow on GitHub hasn't been recorded here |
| 1. Syntax and formatter | done: every step and every exit criterion |
| 2. Names and types | in progress: every step done; one exit criterion waits for the standard library |
| 3. SIR, ownership and the interpreter | in progress: every step done; two exit criteria wait for the standard library |
| 4. Native code | in progress: every program that the interpreter runs is compiled, and tasks run on all cores |
| 5. Standard library | in progress: the modules that `logstat` needs, 5.1 to 5.12, run on the interpreter |
| 6 to 9 | not started; most of it comes after the [freeze of the core](../plans/core-self-hosting-os.md#stage-f-the-freeze) |
| 10. Self-hosting | not started; planned as [stage H](../plans/core-self-hosting-os.md#stage-h-the-compiler-in-tsootr) |

## How to read the plan

- **Phases** are done mostly in order. Each one ends with *exit criteria*: checks that a command can run, such as "every block of the documentation parses". A phase is done when its exit criteria pass, not when its steps are ticked.
- **Steps** have a number, a size and the crate (the part of the compiler, see [parts of the compiler](compiler-architecture.md#parts-of-the-compiler)) they mostly touch.
- **Sizes** compare steps with each other. They are not promises:

  | Size | Roughly |
  |---|---|
  | S | a few days |
  | M | about a week |
  | L | several weeks |
  | XL | a month or more |

- **Detail decreases with distance.** Phases 0 to 5 are broken into concrete steps. Phases 6 to 10 are listed in outline, and get steps when the work before them is nearly done.

## Rules for every phase

1. Continuous integration (CI) runs `cargo fmt --check`, `cargo clippy` and every test on each change.
2. Every new stage of the compiler gets a speed benchmark, and every stage that reads source text or bytes gets a fuzz test (random input that must never crash or hang the compiler).
3. Diagnostics and intermediate-code dumps are tested with *snapshots*: the expected output is stored in a file, and a change to it shows up as a difference to review.
4. When a phase shows that a language rule doesn't work, the [reference](https://github.com/tsootr/reference/blob/main/README.md) is changed first, and the compiler follows. The book and the standard library pages are updated in the same change.
5. The documentation itself is the main test suite. `tsootr-corpus` counts it; at the time of writing it holds:
   - 358 `tsootr` blocks, 21 `tsootr no_run` blocks and 22 `compile_fail` blocks, compiled on their own ([doc tests](doc-tests.md));
   - 46 `file=` blocks, checked against the files of their project;
   - 147 `fragment` blocks, which aren't compiled;
   - 3 example projects (`shorty`, `logstat`, `tinygen`) and 29 other example files: 53 source files, about 4,600 lines in all;
   - 16 fixtures and 50 pages of the standard library.

## Order of the phases

This was the order at the start. The [plan for a stable core](../plans/core-self-hosting-os.md#order) has the one that is followed now.

```text
0 groundwork
└─ 1 syntax and formatter
   └─ 2 names and types
      └─ 3 SIR, ownership, interpreter
         ├─ 4 native code on Linux x86-64 ─┬─ 6 release builds, other platforms
         │                                 └─ 7 incremental builds and tools
         └─ 5 standard library (alongside 4 and 6)
                                              8 test tools   (after 4 and 7)
                                              9 GPU          (after 4 and 5)
                                             10 self-hosting (last)
```

## Phase 0: groundwork (M)

The skeleton every later phase builds on.

- [x] **0.1** Cargo workspace, with the Rust toolchain version pinned. Only `base`, `syntax` and `driver` exist at first; every other crate is created when its phase starts. (S)
- [x] **0.2** CI on Linux: format, lint, tests, the corpus check and a benchmark smoke test, in `.github/workflows/ci.yml`. macOS and Windows join in phase 6. (S)
- [x] **0.3** `base`: arrays addressed by index, arenas, the string interner, source files and positions. (S)
- [x] **0.4** `base`: diagnostics, with the codes of [diagnostics](https://github.com/tsootr/reference/blob/main/diagnostics.md), text and JSON output, fix-it suggestions and snapshot tests. The list of codes is generated from that page, and `tsootr explain` prints its entries. (M)
- [x] **0.5** Corpus extractor (`corpus` crate, `tsootr-corpus` command): a test tool that reads `docs/` and `examples/` by the rules of [doc tests](doc-tests.md) (block kinds, hidden lines, `file=` blocks, page modules) and lists every block with the result it expects. Every later phase tests against this list. (M)
- [x] **0.6** Benchmark harness (`bench` crate, `tsootr-bench` command): a generated source tree of 100,000 lines plus the corpus, with the time of each stage recorded. (S)

**Exit criteria:**
- [x] format, lints and tests pass, as the CI workflow runs them (locally; the workflow on GitHub runs the same commands);
- [x] the extractor finds the block counts listed under [rules for every phase](#rules-for-every-phase).

## Phase 1: syntax and formatter (L)

Read every Tsootr source file into a syntax tree, and print it back in the standard format.

- [x] **1.1** `syntax`: lexer for the whole lexical grammar of [grammar](https://github.com/tsootr/reference/blob/main/grammar.md): numbers, strings with `{…}` values, template-literal tags, comments and doc comments. (M)
- [x] **1.2** `syntax`: parser for items: `fn`, `struct`, `enum`, `trait`, `impl`, `contract`, `test`, `derive`, `val`, imports and attributes. (M)
- [x] **1.3** `syntax`: parser for types, patterns, statements and expressions, including operator precedence, the rule that decides whether `<` starts type arguments, statement terminators, closures, `scope`, `spawn`, `match` and `select`. (L)
- [x] **1.4** `syntax`: lossless tree and error recovery. Each mistake produces one diagnostic, and parsing continues after it. (M)
- [x] **1.5** `driver`: `tsootr parse <file> --tree`, which prints the tree, for debugging the parser. (S)
- [x] **1.6** Every compiled block of the corpus and every `.tsr` file parses. Each ambiguity found in the grammar is fixed in [grammar](https://github.com/tsootr/reference/blob/main/grammar.md). (M)
- [x] **1.7** Fuzz tests for the lexer and the parser. (S)
- [x] **1.8** `fmt`: the formatting rules, written first as a new page `internals/specs/formatter.md`, then `tsootr fmt` and `tsootr fmt --check`. (L)

**Exit criteria:**
- [x] every compiled block of the corpus parses without error;
- [x] formatting a file twice gives the same text as formatting it once, and the tree before and after formatting is the same apart from spacing and comments;
- [x] an hour of fuzzing finds no crash (110 million generated inputs, December 2026);
- [x] lexing and parsing together run at more than one million lines per second (4.1 million on the generated 100,000 lines, 1.5 million on the corpus);
- [x] the grammar is declared frozen as version 0 ([grammar](https://github.com/tsootr/reference/blob/main/grammar.md)).

## Phase 2: names and types, `tsootr check` (XL)

Find every name and every type error, without running anything.

- [x] **2.1** `db`: the query engine, in memory only, built so that phase 7 can save it to disk ([the incremental database](compiler-architecture.md#the-incremental-database)). (M) Answers are compared by a stable 128-bit fingerprint; `tsootr-bench db` measures it (20,000 files: 60,000 nodes run in 15 ms, revalidated after an edit in 1.3 ms).
- [x] **2.2** `resolve`: read `tsootr.toml`, find modules from directories, resolve `~` and `std/` paths. Dependencies on other packages wait for phase 7. (S) The fields of `tsootr.toml` are now in the reference ([cli](https://github.com/tsootr/reference/blob/main/cli.md#tsootrtoml)), with errors `E1204`–`E1206`; import path segments may contain `.` and `-` ([grammar](https://github.com/tsootr/reference/blob/main/grammar.md#changes-since-version-0)).
- [x] **2.3** `resolve`: item trees and module interfaces; imports, unused imports, import cycles, visibility (`E1201`, `E1202`) and hiding of prelude names ([modules](https://github.com/tsootr/reference/blob/main/modules.md)). (M) New errors `E1207`–`E1211`. Until names are resolved in bodies (2.5), an import counts as used when its name appears anywhere in the file; the prelude is a list in `resolve` until its declarations exist (2.4).
- [x] **2.4** `types`: the intern pool and the built-in types. First declarations of the standard library in `std/`: the prelude, `Option`, `Result`, the number types, `Str`, `List`, `Map` and the core traits. (M) The signatures of every item and `impl` block are lowered to types (new errors `E0124`, `E0216`; `@builtin` and `E1901`). Language changes, reference first: defaults for trait parameters and associated types, keywords as names of functions and fields, and the variant `none` (grammar, changes 2 and 3); `Int64`, `UInt64` and `Byte` are aliases. Methods of `Str`, `List` and `Map` that need memory are `@builtin` until the system layer exists (phase 5); `Bytes`, `StrBuilder`, `Set`, iterators, capabilities and the printing functions come with the steps that use them.
- [x] **2.5** `types`, part 1: literals, bindings, functions, structs, enums, exhaustive `match`, the operators of `Option`. (L) Bodies are checked with inference variables and unification; `match` is checked by pattern usefulness, which gives a missing case to show. New errors `E0202`–`E0210`, and `E1203` for `@open`. Language changes, reference first: `a?.b` doesn't nest `Option`s; derives have their own namespace; `@builtin` methods may be in trait implementations, and `Str.contains` comes from `Contains<Str>` and `Contains<Char>`. Calls of trait methods, failures and closures get the error type until 2.6, so they report nothing. A test in `types` checks the documentation corpus by an approximation of the page modules of [doc tests](doc-tests.md) (step 3.8): every error left is a name of the standard library that doesn't exist yet, and the `compile_fail` blocks of this step's errors fail with their code. Checking bodies runs at 750k lines/s; parsing, scopes, signatures and bodies together at 460k lines/s.
- [x] **2.6** `types`, part 2: `fails`, `try`, `catch`, error sets and `From`; generics and bounds; traits, coherence and method resolution; traits as types; operator traits; closures. (XL) A program-wide index holds every `impl` and `@derive`. It gives the impl checks (new errors `E0604`–`E0608`) and a solver that answers yes, no or not yet, so a requirement can wait until inference knows more. Function types carry their error set; failing calls are tracked until a `try` or `catch` handles them (new errors `E0702` and `E0703`). Language changes, reference first: the implementations of the built-in types are listed; `@derive(Error)` also implements `Show`; `ParseBoolError` is in the prelude; `Result.of` is declared. The corpus check now counts methods that std doesn't declare yet as gaps of the standard library, like missing names. Iterator adapters, `Map.values` and the test intrinsics wait for the steps that write them. The checker found four documentation mistakes: `.copy()` on types without `Copy`, and `to_str()` on enums that implement `Show`. Checking bodies runs at about 580k lines/s.
- [x] **2.7** `types`: capabilities (`with`, `using`), contract bodies, attributes (`E1301`), compile-time parameters (`E0410`). (M) A function holds the capabilities of its `with` clause, `main` and doc examples hold `Std`, and `using` adds capabilities for a block; calling code that needs one more is `E1001`. Contracts are checked as functions returning `Bool`, with `requires`, `ensures` (`result`, `old`) and struct invariants; their restrictions are new errors `E1701`–`E1704`. Attributes are checked against the list the compiler reads and the `attrs` clauses of derives; the standard derives have a built-in list until they are written. New error `E0411` for the types of `comptime` parameters. Language changes, reference first: the standard capabilities are declared as capability traits in the prelude, and the print functions take any `T: Show` and need `Stdio`; `@derive` applies to traits; an attribute written twice is `E1301`; clauses follow the restrictions on contract bodies. The checker found nine documentation mistakes: missing `with` clauses and `using` blocks, a test file that didn't import its capability, a trait contract calling undeclared methods, and a derive reading attributes it doesn't declare. Checking bodies runs at about 720k lines/s.
- [x] **2.8** `driver`: `tsootr check` and `tsootr check --format json`. (S) It checks a package, a workspace or a single file ([cli](https://github.com/tsootr/reference/blob/main/cli.md#tsootr-check)); the binary carries the sources of the standard library. A syntax error hides the errors of names and types it could cause. The corpus check now covers the 29 example files outside the projects, and `compile_fail` blocks that show another module ([doc tests](doc-tests.md#how-a-page-is-compiled)). That found two mistakes of the checker, now fixed: `.A | .B` arms of `catch` were ignored, and a struct with a private field could be built in another module; and mistakes in seven example files and two pages. Not done: the lints of `[lints]`, which no step covers yet; removing unused imports in `tsootr fmt`; black-box tests in `tests/`. Settled before step 3.4: an `impl` declares a capability that its trait doesn't mention with its own `with` clause, and the value keeps the implementation it was created with ([capabilities](https://github.com/tsootr/reference/blob/main/capabilities.md#implementations-that-need-capabilities)); new error `E1002`.

**Exit criteria:**
- [x] every `compile_fail` block whose code is a name or type error fails with that code (ownership and task errors, `E03xx` and `E09xx`, wait for phase 3);
- [ ] every other compiled block, and every example, checks with no error. The errors left are modules, names and methods that the standard library doesn't declare yet; a test fails on any other error;
- [x] checking runs at more than 300,000 lines per second (460,000 on the generated 100,000 lines, from parsing to bodies).

## Phase 3: SIR, ownership and the interpreter (XL)

Check ownership, and run programs for the first time, on the interpreter. This phase is also the test of the memory model on real code.

- [x] **3.1** `sir`: definition, builder, checker and printer (`tsootr dump sir`). (M) The form is described in [SIR](sir.md): values in SSA form, variables as storage, and two stages, raw before the ownership pass and owned after it. The checker verifies types, that every value is defined on every path to its use, and, in the owned stage, that every owned value is used up exactly once and every variable is dropped. `tsootr dump sir` prints the headers of functions until 3.2 lowers their bodies. Gaps found for later steps: the values of `comptime` parameters have no form in SIR (3.5); the 64-byte limit of `@derive(Plain)` (`large-plain`) needs type layouts, and no step covers it yet; `Option.map`, `Result.map`, `fold` and similar methods own a value but lend it to their closure, so `opt.map(fn(x) => x)` moves out of a borrow, and a constructor, which takes its fields `own`, can't be passed to them: their types probably need `fn(own T)` (3.3). Fixed with this step, in the checker: function types record the conventions of their parameters, and a function or closure must have the same ones; `&` is checked at every call (new error `E0211`; `E0120` for a place that can't change); an assignment that is the body of a closure or an arm is checked; `@derive(Plain)` requires plain fields (new error `E0609`) and `@derive(Show)` an enum without data (`E0603`); `Option<T>` is `Plain` when `T` is.
- [x] **3.2** `sir`: lowering from the checked tree: control flow, `match` as decision trees, `fails` as tagged returns, `defer` and `errdefer`, closures, parameter conventions, projections and `subscript`. (L) The checker records what it finds in the query `BodyFacts`, which only lowering asks for, and the crate `sir` turns that into raw SIR ([lowering](sir.md#lowering)). `tsootr dump sir` prints the bodies. A test lowers and verifies every body of the standard library, and the bodies of the documentation and examples that check without errors, and records what is unsupported, by reason; the list is in [SIR](sir.md#not-represented-yet). Lowering runs at about 410k lines/s, after recording at about 415k lines/s. Reference first: the order of evaluation is written down, and what the value of `break name value` may start with. New error `E0212` for `yield`: the bodies of `subscript` weren't checked before. Fixed in the checker: `break name value` is parsed; capture lists are checked; a module-level `val` without a type has the type of its value. Gaps for later steps: a `val` without a type in an `impl` block still has none; an escaping closure that assigns to a variable it captured must be reported (3.3); function types drop a `with` clause (the step that adds HTTP handlers) and `extern` (phase 4).
- [x] **3.3** `ownck`: moves on last use (`E0301`, `E0302`), initialisation before use, drop insertion (with drop flags where control flow needs them), exclusivity (`E0310`, `E0311`) ([memory](https://github.com/tsootr/reference/blob/main/memory.md)). (L) The crate `ownck` turns raw SIR into owned SIR ([the ownership pass](sir.md#the-ownership-pass)); `tsootr check` reports its errors when the types are right, and `tsootr dump sir` prints its result. Tests verify every body of the standard library, of the documentation that lowers and of a generated package, and the `compile_fail` blocks of chapter 6. Rules, reference first: `E0302` when a copy is possible and `E0301` when not; new errors `E0303` (moving out of something borrowed), `E0304` (initialisation) and `E0305` (an escaping closure that changes a captured variable); when a `match` moves; when a temporary is destroyed; a `mut` parameter that was moved out of gets its new value before anything that can panic; `Plain` includes `Copy`. A function that borrows its parameter is accepted where a `fn(own T)` is expected. The methods of `Option`, `Result` and iterators take `fn(own T)`, and methods that give an item out of a borrowed collection require `T: Copy`. Bodies are checked once: `BodyFacts` shares the result of the checker. On the generated 100,000 lines, type checking runs at about 320k lines/s and the full check at about 200k. Gaps for later steps: `for … in own` over an array; a panic while the rest of a partly moved value is destroyed; code in cleanup blocks isn't checked for exclusivity.
- [x] **3.4** `comptime`: the interpreter: values, heap, drops, panics and unwinding, `isolate`. The core of the standard library is provided as temporary built-in functions. (L) The crate `comptime` runs owned SIR ([running SIR](sir.md#running-sir), [its design](compiler-architecture.md#the-sir-interpreter)), and `tsootr run` uses it until phase 4. Bodies without a source, such as those of derives, are generated as SIR (`sir::glue`). The prelude now has what book chapters 1 to 9 use, written in Tsootr over few built-in functions; a test requires code for each of them. Rule, reference first: a `Box`, `Rc` or `Arc` is read through wherever its value is only read ([memory](https://github.com/tsootr/reference/blob/main/memory.md)). Tests run small programs with a leak check, and every documentation block and example that checks without errors: 167 blocks run, and all 57 with an `// Output:` print it. The interpreter runs about 26 million instructions per second. Running programs found mistakes in earlier steps, now corrected: `>=` was lowered as `>`; a function called through the name of a tuple struct (`Celsius.from(f)`), or one that doesn't exist (`Int.nosuch()`), was ignored without an error, and so was every path that starts with `Self` (`Self.MAX`); an associated type of a type not known yet matched anything. Left out: other modules of the standard library, which some blocks of chapters 1 to 9 need (`std/math`, `Time`, `Bytes`, …). Settled after the step, reference first: `Map.entry` returned a borrow of the map, which no type can hold, so `Map` has `update`, `upsert`, `or_insert` and `or_insert_with` instead; closures that run at once may fail, and those of lazy adapters can't, because `next` can't fail; a bound may say what an associated type is, `Iterator<Item = T>` ([grammar](https://github.com/tsootr/reference/blob/main/grammar.md#changes-since-version-0)), which `chain` uses. `extend`, `Set.of` and `Map.of` move their items out of a collection, and `flat_map` takes lists: going through `Iterable` would copy every item. To reconsider with the programs of 3.9: types that hold a borrow, and iterators that fail
- [x] **3.5** `comptime`: compile-time code: module-level `val`s, compile-time parameters and `comptime assert`, `if comptime`, the step budget, reflection, derives and `quote`, and `tsootr expand` ([attributes](https://github.com/tsootr/reference/blob/main/attributes.md)). (XL) `tsootr check` computes every module-level `val`, every `comptime` expression in a function without type parameters, and the asserts of each call with known values (`E1302` to `E1305`); how it works is in [the architecture](compiler-architecture.md#the-sir-interpreter). Code over arrays of any length runs as well. Reflection: types as values, `TypeKind`, `Field` and `Variant` (`std/prelude/reflect.tsr`), and `comptime fn`, which only compile-time code may call (`E1307`). Derives written in Tsootr run in the interpreter, and the `impl` blocks they return are checked like written code; [the architecture](compiler-architecture.md#the-sir-interpreter) describes the generated files and the two views of the program. `tsootr expand` prints them, and equivalent code for the derives of the compiler. Left: attributes with several or named values, such as `@data(rename: "x", skip)`, which the derives of phase 5 need. `comptime.embed_file` waits for the type `Bytes` (phase 5). The value of a `comptime` expression passed directly to a `comptime` parameter isn't known to the type checker, so in `val a: [Int; 4] = fill(comptime four());` the lengths don't match; a module-level `val` with the same value works. In `examples/libs/crc32c.tsr` the tables are computed, but the library runs only once `Bytes` exists, and its tests need `expect` and `expect_eq` (3.8).
- [x] **3.6** Concurrency on the interpreter: `scope`, `spawn`, channels, `select` and timeouts on a deterministic single-threaded scheduler; capture and `Send` checks (`E0901`, `E0902`, `E0903`) ([concurrency](https://github.com/tsootr/reference/blob/main/concurrency.md)). (L) How tasks take turns, wait and end is in [the architecture](compiler-architecture.md#the-sir-interpreter), and what they are in SIR in [its reference](sir.md#lowering). Rules, reference first: a cancelled task unwinds like a panic, and no `catch` sees it; a scope fails only with the errors of tasks that aren't surely joined; the body of a task, of a `timeout` and of an iteration of `parallel for` is a body of its own; `timeout` and `after` need `Clock`; an operation in a `select` that can fail is marked with `try` or `catch` (`E0904` for anything else). Channels, `Time`, `Instant` and `std/sync` (`Mutex` and `Atomic`) are written in Tsootr over few built-in functions. In tests the clock jumps to the next timer; `tsootr run` really waits. A program in which every task waits for another one ends with a report of where each of them waits. Running these programs found mistakes in earlier steps, now corrected: `catch {}` was refused; the name of a type alone in a `catch` arm caught every error; a qualified variant with fields in a `catch` arm lost its variables; `Sub` and `Sub<Duration>` on one type counted as the same trait; a type parameter whose bound requires `Plain` wasn't plain; a `Duration` could not be scaled, and printed as `1500ms` instead of `1.5s`. Left: the rest of `std/sync`, `spawn_blocking`, `channel.broadcast`, unbounded channels, parallel iterators, calendar types and the text of a `Time` (phase 5); lints for tasks; stopping on SIGTERM; other orders of tasks for `@deterministic` tests (3.8).
- [x] **3.7** Contracts checked while the program runs, with the blamed party in the report ([contracts](https://github.com/tsootr/reference/blob/main/contracts.md#checking)). (M) A function with clauses gets a second function around it, which calls it and checks ([SIR](sir.md#checked-calls)). `tsootr run --contracts=all|pub|none` says which clauses are checked. Rules, reference first: `old(…)` copies only plain values by itself; an invariant is checked after every `mut self` method, also when it fails with an error; clauses change nothing (`E1701`); the clauses of a trait apply however a method is called. Settled after the step, reference first: the argument of a `mut` parameter is never converted, and that of a default parameter is borrowed also when it is ([memory](https://github.com/tsootr/reference/blob/main/memory.md#parameter-conventions)); the name of a trait is a type, without the word `dyn` of version 0; `Iterator<Item = Int>` says what an associated type is, a method called on a value of a trait type gives its `Self` as that type, and a trait type satisfies a bound only when generic code can call its methods ([types](https://github.com/tsootr/reference/blob/main/types.md#dynamic-dispatch)); `Error` requires `Debug` ([errors](https://github.com/tsootr/reference/blob/main/errors.md#error-types)); the derives of the compiler check the fields of the type ([built-in types](https://github.com/tsootr/reference/blob/main/builtin-types.md#how-values-are-shown)); an `impl` needs the traits that its trait requires, and associated types support only what their bounds give, and are equal to another type only when a bound says so; the methods of an `impl` have the signatures of the trait ([types](https://github.com/tsootr/reference/blob/main/types.md#generics)); a `Box`, `Rc` or `Arc` is read as a trait type of the value inside ([memory](https://github.com/tsootr/reference/blob/main/memory.md#reading-through-box-rc-and-arc)); and the type checker no longer lets a trait type match any type, which had hidden missing implementations. A trait declares constants, with or without a value, and `T.LIMIT` reads the one of the type ([types](https://github.com/tsootr/reference/blob/main/types.md#traits)). Left: `violates(…)` and `--contracts-coverage`; contracts in `tsootr doc` and the language server; `@validate`; a clause that changes a `Cell` through a shared handle isn't refused.
- [x] **3.8** `testrun`: `test` blocks, `tsootr test`, and `tsootr test --docs` by the rules of [doc tests](doc-tests.md). (M) The rules are in [tests](https://github.com/tsootr/reference/blob/main/testing.md), written first. Each test runs on an interpreter of its own, and each row of a table is a test. `expect` and `require` show the parts of their condition; the second argument of `expect_err` and `expect_match` is a pattern, which the parser knows by these two names ([grammar](https://github.com/tsootr/reference/blob/main/grammar.md#changes-since-version-0)). The other assertions are written in Tsootr, in `std/prelude/testing.tsr`. Also done: groups, the attributes of tests, snapshots, and `--json`. `tsootr test --docs` makes a package of each page, and the compiler's own test uses the same code: the snapshot `documentation.snap` in `testrun` lists each block that fails, with the reason, and gets shorter as the library grows. Rules settled on the way, reference first: an error converts to a set that has its type, and an error set implements `Error`, `Show`, `Debug` and `Eq` when its members do ([errors](https://github.com/tsootr/reference/blob/main/errors.md)). Left: the fakes of `std/testing`, so a test can't call `sleep` yet (phase 5); `--explore`, `--coverage`, `--mutate`, `--leaks`, `-j`, `tsootr fuzz` and `tsootr bench` (phase 8); `@derive(Fake)`, `expect_equivalent` and `expect_image_eq`. Doc tests hold only the clock and the captured output of the environment that their rules describe, until the fakes exist.
- [x] **3.8b** Property tests: `test "…" for (x: T) in any`, `gen`, `Arbitrary`, shrinking, and `requires` as a filter of the inputs ([11](https://github.com/tsootr/book/blob/main/11-testing.md)). (M) The rules are in [tests](https://github.com/tsootr/reference/blob/main/testing.md#property-tests), written first: the inputs depend only on the name of the test and the seed, and only a call written in the test leaves an input out when it breaks a `requires`. A generator, `Gen<T>`, builds a value from numbers that it draws from a `Source`, where 0 is the simplest choice. The runner makes an input smaller by changing these numbers and building the value again, so no type needs code for it, and a smaller input always fits its generator. All of this is written in Tsootr, in `std/testing`, over a few built-in functions that say how an input ended. `@derive(Arbitrary)` is the first derive of the standard library written in Tsootr; it is known without an import, and its own code doesn't show in errors and backtraces. `gen` is a module, `import std/testing/gen;`. In `examples/projects/ledger`, the first property tests found two overflows, with the lowest amount and with long numbers, now corrected. Also corrected: a method of `Ord` on a float literal, `2.5.max(1.0)`, passed the check and failed when it ran. Left: `gen.matching` (needs `std/regex`); `Arbitrary` for types that don't exist yet, such as `Bytes` and `Decimal`; infinities and NaN are never generated.
- [x] **3.9** Try the memory model on three realistic programs: a service with create, read, update and delete operations, a concurrent web crawler and a command-line tool. Record every place where the rules get in the way, and decide for each whether the language changes ([design and research](../research/design-and-research.md#suggested-next-steps)). (L) Done with three packages in `examples/projects`: `ledger`, `tasks` and `crawler`, with a simulated outside world. The [trial page](memory-model-trial.md) lists what they showed. Six changes of the language were proposed, accepted and carried out, reference first: `Str` is copied implicitly, like `Rc` and `Arc`; the entry of a map is matched and changed in place; `&place is pattern` works like `match &place`; function types are `Send`, and a closure is checked where it is kept; the parameters of a closure can be patterns; a closure needs `mut` only to change its argument. The programs call `.copy()` 12 times instead of 56. Left: the missing pieces and unclear messages listed on that page.

**Exit criteria:**
- [x] every `compile_fail` block fails with its codes;
- [x] on one core, type checking runs at more than 300,000 lines per second and the full check, with ownership, at more than 150,000;
- [ ] every `tsootr` block that needs no network, GPU or real time runs on the interpreter and prints its `// Output:` lines;
- [ ] the tests of the example projects pass;
- [x] the list of problems found in 3.9 has been reviewed, and the reference updated where needed.

## Phase 4: native code on Linux x86-64 (XL)

Produce real static binaries, with the runtime written in Tsootr.

- [x] **4.1** `mono`: whole-program collection from the roots, and one copy of each generic per list of type arguments. (M) It asks the interpreter which body a call runs, so both agree ([LIR](lir.md#from-sir-to-lir)).
- [x] **4.2** `lir`: layouts, the System V calling convention, preemption checks, stack switching around foreign calls. (L) Done: every program that the interpreter runs is compiled, and compiled programs call C ([calling C](https://github.com/tsootr/reference/blob/main/interop.md)). Callbacks from C aren't part of it.
- [ ] **4.3** `cg-fast` for x86-64: instruction encoder, register allocation in the same pass, calls, checked arithmetic. (XL) So far: everything that LIR has. A test compares each instruction with what `objdump` reads.
- [x] **4.4** `obj`: ELF object files, line tables for debuggers, unwinding tables. (M) Every debug build has them, together with the variables and their types, and a script with which `gdb` writes values as Tsootr does ([LIR](lir.md#debuggers), [debugging](https://github.com/tsootr/reference/blob/main/cli.md#debugging)). They change no machine code and no measurable part of the build time. The file of `logstat` grows from 892 to 1,162 kB, and has 817 kB with `--strip`. `tsootr build --emit=obj` writes an object file, and the tests run every sample program also as `ld` links it. Left: `lldb`, and Tsootr expressions in the debugger.
- [x] **4.5** `link`: a static ELF linker. (M) `tsootr build` writes a static executable directly from the code in memory, without object files. For 100,000 lines this takes 8 ms, so the incremental linker waits for the code cache of phase 7.
- [ ] **4.6** The runtime in system Tsootr ([runtime](https://github.com/tsootr/reference/blob/main/runtime.md), [system layer](https://github.com/tsootr/reference/blob/main/system-layer.md)), in this order:
  1. entry point and system calls;
  2. page allocator, then the size-class allocator;
  3. panics and unwinding;
  4. task stacks and switching between tasks;
  5. one worker thread, then several workers that take tasks from each other;
  6. epoll, then io_uring; timers.

  So far: the entry point, system calls, an allocator with a list of free blocks for each size, output, panics that unwind, with backtraces, tasks on several workers that take tasks from each other, timers, and [sockets](lir.md#sockets) with epoll. A task that waits for a file or the standard input doesn't stop the others. With two or more workers, the kernel does the calls for files over [io_uring](lir.md#rings), without helper threads. Sockets stay with epoll, because io_uring made the HTTP server no faster ([why](lir.md#design-rationale)).

  (XL)
- [ ] **4.7** Replace the interpreter's temporary built-in functions with standard-library code written in Tsootr. (L) A built-in function gets a body for compiled programs, and the interpreter keeps its own code ([system layer](https://github.com/tsootr/reference/blob/main/system-layer.md#values-as-bytes)). So far: the built-in functions of the prelude, with its clocks, tasks and channels, and those of `std/sync`. The functions of floats, such as `sin` and `ln`, are ordinary Tsootr that the interpreter runs too. Their results are less than one unit in the last digit away from the exact ones: the largest error found was 0.82 units, in about 1,900,000 results.
- [x] **4.8** Differential testing: every runnable block runs both on the interpreter and as native code, and the two outputs must be identical. (S) The test exists. Its snapshot `native` lists the blocks that end alike and counts what the others need; all of the 215 blocks that run end alike. The example projects `ledger`, `logstat`, `tasks` and `crawler` are compared too, and so are random programs with tasks, and with floats of every size that are changed through a `subscript`. Other random programs run on 1 to 12 workers, and must write the same lines in any order.

**Exit criteria:**
- [x] a static hello world builds and runs; its size is recorded as the first size budget: 17,736 bytes without unwinding, and 33,336 bytes with it. With the stack check it has 44,328 bytes. Now it has 72,624 bytes, and 51,832 with `--strip`. A program without tasks doesn't contain the scheduler;
- [x] every block that passed on the interpreter passes as native code;
- [x] a full debug build of the 100,000-line benchmark takes a few seconds, the starting point for phase 7: 1.5 s on one core, with 346 MB of memory. The check is half of it. The program of the benchmark calls every function, so all of them are compiled. The [budgets](compiler-architecture.md#budgets) keep it so.

## Phase 5: standard library (XL, alongside phases 4 and 6)

Write the modules of [the standard library](https://github.com/tsootr/lang/blob/main/docs/std/README.md) in Tsootr, in the order their dependencies allow, following the [standard library audit](stdlib-audit.md):

1. text and collections;
2. `io`, `fs`, `os`, `time`;
3. `task`, `sync`;
4. `net`, `tls`, `http`;
5. `json` and the derives `Data`, `Wire` and `Row`, driven by tables of fields ([small binaries](compiler-architecture.md#small-binaries));
6. `sql`, `log`, `config`;
7. the remaining modules.

The first modules are the ones that `examples/projects/logstat` needs. They run on the interpreter, before native code exists, so that phase 4 has real programs to compare with:

- [x] **5.1** A literal takes the expected type when that type implements `From` for it: `fs.read("a.txt")` ([types](https://github.com/tsootr/reference/blob/main/types.md)). (S)
- [x] **5.2** `Bytes` and `BytesBuilder`. (S)
- [x] **5.3** The methods of `Stdio`, and [io](https://github.com/tsootr/lang/blob/main/docs/std/io.md). A `Reader` gives lines with `while try r.read_line() is some(line)`, because an iterator can't fail. (M)
- [x] **5.4** [fs](https://github.com/tsootr/lang/blob/main/docs/std/fs.md) and `Path`, on the real disk. (M) Left: `glob` and `temp_dir`.
- [x] **5.5** The fakes `CaptureStdio`, `MemFs` and `MapEnv` ([testing](https://github.com/tsootr/lang/blob/main/docs/std/testing.md#fakes)). One set of tests runs on `MemFs` and on the real disk. (S)
- [x] **5.6** `std/math/stats`. (S)
- [x] **5.7** Attributes with several values, and reflection of doc comments and default values. (M)
- [x] **5.8** `@derive(Data)`, which knows no format, and [json](https://github.com/tsootr/lang/blob/main/docs/std/json.md). (L) Left: `json.stream` and `json.writer`; `Data` for `Bytes`, `Time`, `Duration` and types that don't exist yet.
- [x] **5.9** `Env`, `Process.exit` and [cli](https://github.com/tsootr/lang/blob/main/docs/std/cli.md). (M) Left: completions, `@cli(secret)`, `Parse` for `Duration`.
- [x] **5.10** Template literals: the trait `TemplateFormat` of [std/template](https://github.com/tsootr/lang/blob/main/docs/std/template.md), whose `parse` runs during compilation. (M) Code that runs during compilation is now checked in the copies of generic functions too.
- [x] **5.11** [term](https://github.com/tsootr/lang/blob/main/docs/std/term.md): styles, `term"…"`, tables, terminal detection. (M) Importing a module now puts its traits in scope for method calls ([types](https://github.com/tsootr/reference/blob/main/types.md#method-resolution)). Left: progress bars, prompts, links, the width of wide characters.
- [x] **5.12** `logstat` passes its tests and runs on real files; its output is in the snapshot `programs.snap` of `testrun`. (S) On the interpreter it reads about 1,000 lines per second.
- [x] **5.13** [net](https://github.com/tsootr/lang/blob/main/docs/std/net.md): addresses, TCP, UDP, resolving names, and `FakeNet`. (L) `respond` and `requests` of `FakeNet` came with the client of 5.14. Later: `upgrade_tls`, together with [tls](https://github.com/tsootr/lang/blob/main/docs/std/tls.md).
- [x] **5.14** [http](https://github.com/tsootr/lang/blob/main/docs/std/http.md), the first part: HTTP/1.1 without TLS, with `Server`, `Router`, `Request`, `Response`, `TestClient` and the client. (L) A test sends 50 correct and broken requests to a server that runs on the interpreter and compiled, and compares the answers. `os.next_signal` came with it. Another test runs the client against this server and against one that answers wrongly, late or not at all. The example [notes](https://github.com/tsootr/examples/tree/main/projects/notes) is a service with a command line that uses the client; a test talks to it with `curl` as well. Measured with unoptimised code on a laptop with 6 cores, which also ran the load generator (`oha`, 64 connections): about 10,500 requests per second with one worker, 23,000 with six, in less than 4 MB of memory. A client that sends one request after the other gets about 5,500 answers per second. The network adds about 1 KB to a program that doesn't use it (59,520 bytes for hello world with `--strip`) and 3.5 KB to one with tasks. The client refuses `https://` until `std/tls` exists. Left: `uri`, `ext`, `form`, `multipart`, `stream_with`, `static_files`, `Response.html`, the typed inputs `Query`, `Form`, `Path` and `Header`, the base URI and the request id of problems, `TSOOTR_SHUTDOWN_GRACE`, and `os.signals`. The server writes its errors to the standard error stream until `std/log` exists. Later: HTTP/2, TLS and `tls(cfg)` of the client, sessions, CSRF protection, Server-Sent Events, WebSockets, uploads, and the middleware that needs `std/log`, `std/metrics` or `std/compress`.

**Exit criteria:**
- [ ] `shorty`, `logstat` and every `no_run` block build;
- [ ] `shorty` serves HTTP requests in an integration test.

## Phase 6: release builds and other platforms (L, outline)

- `cg-llvm`, the release back end.
- SIR optimisations: inlining, merging identical functions, sharing generic copies.
- `--release` and `--release=small`, with size budgets for the three reference programs.
- arm64 in `cg-fast`.
- macOS (Mach-O, `libSystem`), Windows (COFF, `kernel32`), `wasm32-wasi`.

## Phase 7: incremental builds and tools (L, outline)

- The database saved to disk; interface and body hashes; a code cache per function; the incremental linker; the resident process; `tsootr watch`.
- `tsootr lsp`, `query`, `context`, `doc`, `repl` and `fix`.
- Packages: `add`, `update`, minimal version selection, `tsootr.lock`, `vendor`, `audit`.

**Exit criteria:**
- [ ] after editing one function body, rebuilding the 100,000-line benchmark takes less than one second.

## Phase 8: test tools (M to L, outline)

- Exploring task interleavings in deterministic tests, `tsootr fuzz`, `tsootr bench`, coverage, `--mutate`, `tsootr equiv`, `--leaks`, `tsootr wire check`, `--sys-check` ([cli](https://github.com/tsootr/reference/blob/main/cli.md)).

## Phase 9: GPU (XL, outline)

- KIR, the kernel subset and the uniformity checks ([kernels](https://github.com/tsootr/reference/blob/main/kernels.md)).
- `CpuGpu`, which is ordinary Tsootr and runs in every test.
- SPIR-V with Vulkan, then Metal, then PTX and AMDGPU, then WGSL with `wasm32-web`, then AscendNPU IR.

## Phase 10: self-hosting (XL, outline)

The steps are in [stage H](../plans/core-self-hosting-os.md#stage-h-the-compiler-in-tsootr).

- Rewrite the crates in Tsootr one at a time, in dependency order.
- The Rust compiler stays the reference: both compilers must give the same results on the corpus until the Tsootr compiler compiles itself.
