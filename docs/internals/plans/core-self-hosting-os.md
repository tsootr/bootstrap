# Plan: a stable core, then a compiler and an operating system in Tsootr

This page says what comes next, and in which order. The first goal is a core language that no longer changes. Two larger goals build on it: a compiler written in Tsootr, and an operating system written in Tsootr. Finishing every module of the standard library is not a priority.

The [development plan](../specs/development-plan.md) records what has been built, phase by phase. Where the two pages disagree about the order, this one decides. Sizes (S, M, L, XL) mean the same on both.

> **Status.** Approved on 24 December 2026. Stage S has begun.

**Decided:**

1. The order is: close the gaps of the core, write an emulator as a test, boot a program without an operating system, freeze the core, then write the compiler in Tsootr.
2. A package may contain system code (addresses, processor instructions) when it declares it. Today only the standard library may.
3. The compiler gets an optimiser of its own before it gets LLVM.
4. The speed, memory and size budgets on every page are goals, not requirements. Missing one doesn't hold up a step or a stage: a stable core and a compiler written in Tsootr come first. The benchmark still runs, so that a large slowdown is seen.

## Where things stand

Counted in the code on 24 December 2026:

- Tsootr programs are checked, run on the interpreter, and compiled for Linux on x86-64. Tasks use all cores. Programs can call C, and use files, the network and HTTP/1.1. All 225 blocks of the documentation that the test compares give the same result interpreted and compiled.
- Of 500 blocks and fixtures of the documentation, 299 pass and 201 fail. 82 of these name a module of the standard library that doesn't exist, and 58 use code of such a block. Most of the others name a missing item of a module that exists.

## What the development plan leaves

| Phase | Left | What happens now |
|---|---|---|
| 2 and 3 | three exit criteria that wait for the standard library | they count for the core only, in stage S |
| 4, native code | steps 4.3, 4.6 and 4.7 aren't ticked, although most of what they name exists | each is reviewed: ticked, or its missing parts listed |
| 5, standard library | 27 modules, and parts of others | paused, except for what the stages below need |
| 6, release builds and platforms | LLVM, arm64, macOS, Windows, WebAssembly | the compiler's own optimiser comes first, as stage O. The rest is later |
| 7, incremental builds and tools | the saved database, `watch`, the language server, packages | packages in a local directory come first (S6). The rest is later |
| 8 and 9, test tools and GPU | everything | later |
| 10, self-hosting | everything | stage H |

## Stage S: a stable core

The *core* is the grammar, types, memory, errors, traits and generics, capabilities, contracts, tasks, code that runs during compilation, modules, tests, the prelude and `std/sync`.

- [x] **S1 A test for every rule.** The [reference](https://github.com/tsootr/reference/blob/main/README.md) has 623 numbered rules. Each one gets a test, or is marked *planned*. A small tool lists the rules that have neither, and CI runs it. This step comes first, because it finds the gaps that nobody knows about. (L)
- [x] **S2 Known gaps.** (L)
  - Done: what the checker accepted and nothing could run is built, or refused with an error that says why ([SIR](../specs/sir.md#not-represented-yet)). Built: `for … in own` over an array, alternatives that give one name to different parts, `for mut` over other types, and `xs[1..]`. Refused: `using Std`, a method used as a value, nested functions that use the variables around them, open ranges as values, changing a part `xs[a..b]`, `context` on an error that isn't `Error`, and a guard on a `catch` arm for errors of several types.
  - Done: `match` on an array knows its length; `.copy()` on a function value is an error; `impl<T: Shape> Named for T` covers the trait type `Shape`; the bounds of a struct or an enum are checked where the type is only written; a literal in the range of an earlier arm is reported.
  - Done: the answers of `@derive(Problem)` have a base URI for `type`, and a request id from 500 on ([errors](https://github.com/tsootr/reference/blob/main/errors.md#http-responses), found by S1).
  - Done: the lints `pub-error-type` ([errors](https://github.com/tsootr/reference/blob/main/errors.md#error-types)) and `unnamed-literal-arg` ([functions](https://github.com/tsootr/reference/blob/main/functions.md#arguments)).
  - Done: `FakeClock` and `SeededRand` ([std/testing](https://github.com/tsootr/lang/blob/main/docs/std/testing.md#fakes), found by S1), with the methods of `Clock` and `Rand` and the functions of `rand`. `CaptureLog` and `FakeProcess` are marked *planned*: they come with `std/log` and `Command`, when the work on the standard library goes on.
  - Done: black-box tests in `tests/` ([modules](https://github.com/tsootr/reference/blob/main/modules.md#visibility), found by S1). The methods, functions, constants and subscripts of a type have a visibility: the check used to accept private ones everywhere.
  - Done: a `subscript` can lend what a pattern names, such as the value inside an `Option` ([memory](https://github.com/tsootr/reference/blob/main/memory.md#projections)), and a test that only copies ends its access. It can't lend a value of its own any more, and nothing changes a read-only argument or a shared value through it.
  - Done: `T.try_from(x)` and `x.truncate<T>()` between number types, and `comptime.embed_file` with `comptime.embed_bytes`.
- [x] **S3 Nothing is ignored without a word.** Attributes and lints work, or using them is an error that says they aren't built yet. A `with` clause on `main` still has no effect: `fn main() -> () with Fs` can print and read the environment. Step B9 changed that. (M)
- [x] **S4 Open questions of the language.** Each is decided, written in the reference and tested. (M)
  - Moving a variable that something keeps as an implementation of a capability is a panic, and the variable is still destroyed ([capabilities](https://github.com/tsootr/reference/blob/main/capabilities.md#providing-capabilities)).
  - A struct that keeps such an implementation can be taken apart ([capabilities](https://github.com/tsootr/reference/blob/main/capabilities.md#implementations-that-need-capabilities)).
  - After a panic everything is destroyed exactly once, and a second panic meanwhile ends the program at once ([memory](https://github.com/tsootr/reference/blob/main/memory.md#destruction)).
  - Destroying a value never uses up the stack, also in compiled programs.
  - There are no channels without a limit.
  - Literals of `Decimal` and `BigInt` don't belong to the core. They come with `std/math`.
- [x] **S5 Random programs for the checks.** Random programs test the back end, type checking and the ownership pass: no crash in an hour, and no accepted program that the later stages refuse. The unclear messages found by the [trial of the memory model](../specs/memory-model-trial.md#unclear-messages) are corrected. (M)
  - Done: `testrun/tests/fuzz.rs` changes the programs of the documentation and of the tests at random, and compares the interpreter with the compiled program. The last hour, about 300,000 programs, had no crash and no difference.
  - Done: each mistake that it found is corrected, with a test. The unclear messages of the trial are corrected too.
- [x] **R Several repositories.** The compilers `bootstrap` and `lang` share the standard library, the examples, the tests and the documentation, each in a repository of its own, as git submodules. Links between repositories are full addresses, and a check looks them up. Nothing changes in how the compiler works. (M)
- [x] **S6 Packages in a local directory.** Dependencies with a path work, for checking, running, building and testing. The C libraries, the embedded files and the tests of a dependency work too. Versions and downloads are later. (M)
- [x] **S7 CI.** One recorded run on GitHub passes. (S)
  - Done: the first run of the repository `bootstrap`, on 26 December 2026, in 13 minutes.
- [x] **S8 The same source gives the same program.** Two builds of one package in different folders give the same bytes, and a test compares them, also in CI. The files are named as seen from the package, always: there is no option. (S)

**Exit criteria:**
- [x] every rule of the core has a test that passes, or is marked *planned*;
- [ ] the list "Not represented yet" is empty;
- [x] no attribute and no setting is accepted without an effect. The clause of `main` was the last one, until B9;
- [x] two builds in different folders give the same program;
- [x] CI passes.

## Stage G: a real program as a test

An emulator is written in Tsootr, to find what is wrong or missing before the freeze: first CHIP-8, a very small machine, then the first Game Boy. Public test programs say whether it is right, so a mistake of the compiler is easy to tell from one of the emulator. CHIP-8 is an example project. The Game Boy gets a repository of its own.

E0 to E2 need no window, no C and no other package, so they can begin after R, before S6 is done. E3 begins after S6. S7 and S8 run in between. Stage B begins after the review of E5, and the freeze waits for the findings.

- [x] **E0 CHIP-8.** The machine with about 35 instructions, in `examples/projects/chip8`. It draws in the terminal and takes its keys from a recording. (S)
  - Done: it passes the public test programs, and comes with a small game of its own. [What it showed](emulator-findings.md) about Tsootr.
- [x] **E1 The processor of the Game Boy.** Instructions, memory, timers and interrupts. The public tests for single instructions pass. (M)
  - Done, in the repository [tsidy](https://github.com/tsootr/tsidy). [What it showed](emulator-findings.md#e1-the-processor-of-the-game-boy).
- [x] **E2 The picture.** Background, window and objects at 160×144. The public test picture is equal, point by point. (M)
  - Done. [What it showed](emulator-findings.md#e2-the-picture-of-the-game-boy).
- [x] **E3 Window and keys.** A package calls SDL3, which is written in C, and has a fake for tests. A game can be controlled. (M)
- [x] **E4 Sound and larger games.** Four sound channels, the common kinds of cartridges, and saved games. (M)
- [x] **E5 Finish.** One freely licensed game can be played from start to end. The findings are reviewed. (S)
  - Done: Tobu Tobu Girl is played to its ending. [What Tsootr learned](emulator-findings.md#what-tsootr-learned), and what the review decided.

Every test runs interpreted and compiled, with the same result. The goal is at least 60 pictures per second in a compiled program. No commercial game is used, and a foreign file is only added when its licence allows it.

The findings are kept in a list. A bug is corrected here first, with a test. A change of the language is decided like any other. The standard library gets nothing new for the emulator.

A larger project, the game engine AGES with the game Elatra, comes later. No stage waits for it.

## Stage B: a program that boots without an operating system

This stage comes before the freeze, because it decides rules of the language that are hard to add later. For each step the reference is written first, and reviewed.

- [x] **B1 System code in packages.** The rules are in [the system layer](https://github.com/tsootr/reference/blob/main/system-layer.md#system-code-in-packages). (L)
  - `[system]` in `tsootr.toml`, with `code` and `allow`.
  - `@system { … }` as a block, and `@system` functions that only such a block can call. The compiler checks every call by its declaration.
  - `Safety:` texts are required, and `tsootr audit --system` lists them.
  - The runtime and the standard library get the new marks. This is the first test of the rules.
  - A type that contains an address isn't `Send`, unless its author says so with `@system impl Send` ([the rule](https://github.com/tsootr/reference/blob/main/system-layer.md#addresses-and-tasks)).
  - The parts, one after the other: the permission (built), the marks (built), the rule about tasks (built), the marks in the runtime and the standard library (built), `tsootr audit --system` (built).
- [x] **B2 Memory layout.** `@repr(C)`, `@repr(packed)`, fields that share their place, and `offset_of`. `size_of` and `align_of` become constants of the compilation. A test compares sizes and offsets with those of a C compiler. (M)
- [x] **B3 Memory access.** `volatile_read` and `volatile_write`, for memory that a device reads or writes. Weaker orders for atomics, and fences: before, only the strongest order existed. `--sys-check` finds reads and writes outside a block of memory or after its release, with the line, and is on in the tests of packages with system code. (L)
  - The rules are in [the system layer](https://github.com/tsootr/reference/blob/main/system-layer.md#memory-access) and in [its tests](https://github.com/tsootr/reference/blob/main/system-layer.md#testing-system-code).
  - `sys.allocate`, `sys.free` and `sys.with_ptr` belong to this step: without them, a package has no blocks that can be checked.
  - First, a call may leave out a `comptime` parameter with a default. The rule allowed it, and the compiler refused it with `E0218`.
  - `full_list` in `std/runtime/memory.tsr` looked at the shared list once without the lock. This is now an atomic load.
- [x] **B4 A target without a system.** `tsootr build --target none-x64` makes a program with its own entry point, no system calls, and the load addresses that it asks for. The program supplies pages and says how a panic is reported. (L)
  - The rules are in [the system layer](https://github.com/tsootr/reference/blob/main/system-layer.md#programs-without-an-operating-system). There are no three libraries: what a program can use follows from the functions it supplies.
  - `std/runtime/bare.tsr` has the functions of the runtime that are different here.
  - The tests run these programs as Linux processes in `gdb`, up to the instruction that stops the processor. A trial in QEMU ran them at both ends of the address space, with a trap after each instruction that overwrites the memory below the stack pointer. It found a [mistake of the compiler](../compiler-mistakes.md). B7 made a test of this trial.
- [x] **B4a Unnecessary memory and copies in `std`.** Found by counting the calls of `allocate`, and fixed where it matters. (M)
  - Loops over bytes and characters, `char_indices` and `windows` made a list and copied it. They have iterators of their own now, which share the text and keep a position. For 4 MB: 190 instead of 690 ms (an index loop: 130), and no more memory. `loops_without_memory` in `crates/driver/tests/bare.rs` keeps it so: there, an allocation is an error of the build.
  - Allocations for 1000 calls: `write_byte`, `put_u16_le` and `Str.push` 6 or 7 instead of 1006, `put_u16_be` 7 instead of 3007, `u16_be` 0 instead of 999, `read_line` 0 instead of 2002. `to_upper` of 1000 characters: 1 instead of 1006. `eq_ignore_case` of ASCII texts: none instead of 26.
  - `BytesBuilder.with_capacity` and `StrBuilder.with_capacity` ignored their number.
  - `read_line` copied all waiting bytes for each new block. A line of 16 MB takes 0.4 instead of 3 s, and the time grows with the line, no longer with its square.
  - `map.iter()` copies once instead of twice.
  - `assert`, `todo` and `unreachable` with a message work without memory.
  - Left open: `list.iter()`, `map.keys()` and a loop over a set copy the items once. An iterator that borrows the list needs a decision about the language. `println` and `json.encode` of a number make one text each.
- [x] **B5 Processor instructions.** Ports, control registers, `rdmsr` and `wrmsr`, `cpuid`, `lgdt` and `lidt`, `invlpg`, `hlt`, `cli` and `sti`. Functions that an interrupt enters, which save every register, the ones for floats included. They don't rely on the stack check of tasks. (M)
  - The rules are in [the system layer](https://github.com/tsootr/reference/blob/main/system-layer.md#instructions-of-the-processor), also those for [interrupts](https://github.com/tsootr/reference/blob/main/system-layer.md#interrupts). `load_segments` and `load_task` were added: without them, a new table of segments has no effect, and interrupts have no stacks of their own.
  - `@interrupt` functions can't allocate. The check follows the calls, as for `@supplies`. B6 makes it available to every function.
  - The tests put interrupts into a process with `gdb`, at 120 single instructions. A trial in QEMU ran the same with all rights: 2,000 interrupts of the timer during a computation changed no result, and a page fault was reported and skipped. B7 made a test of it.
  - Left open: a text with `{…}` in `panic` allocates, so an interrupt function shows numbers itself. `swapgs`, `sysret`, `rdtsc` and `pause` don't exist yet.
- [x] **B6 No hidden allocation.** An attribute for functions that must not allocate. If such a function can reach an allocation, the error shows the path of calls to it. (M)
  - The attribute is `@no_alloc`, for every package and every target. The rules are in [memory](https://github.com/tsootr/reference/blob/main/memory.md#functions-that-dont-allocate).
  - The check follows the calls in the LIR, because the compiler adds some of them. It leaves out the blocks that only a panic or the report of a contract gets to.
  - Interrupt functions have the same check. It removed two mistakes of B5: a contract was refused in a program with memory, and a stored function that allocates wasn't noticed.
  - Left open: `tsootr check` doesn't find the error, only a program or a test that reaches the function. A function value from elsewhere is trusted, except in an interrupt. Memory that an interrupt function gives back isn't noticed, although the interrupted code may be in the allocator.
- [x] **B7 The boot test.** A program that boots in an emulator, writes to the serial port and exits. (M)
  - `crates/driver/tests/boot.rs` starts the programs of `tests/boot` in QEMU. `boot.S`, a small loader for these tests, turns on 64-bit mode and copies the program to its address.
  - One program computes while the timer interrupts it 2,000 times, and then makes a page fault, which is reported or skipped. It does the same below 2 GiB and in the highest 2 GiB.
  - Another one runs with a trap after every instruction, which overwrites the memory below the stack pointer.
  - A normal run boots a few times. A step of CI boots 1,000 times.
  - Left open: only QEMU was tried, no real computer. The loader is part of the tests, and a kernel brings its own.
- [x] **B8 Building blocks for a kernel.** Prototypes that hide system code behind ordinary functions, so that a kernel rarely needs marks ([the design](kernel-building-blocks.md)): (L)
  - a table whose entries are named by checked numbers, for run queues and linked structures;
  - a lock that lends its value for the length of a call, and a way to hold it while tasks are switched, which such a lock alone can't do;
  - a value that exists once in the program or once for each processor, lent with interrupts off;
  - typed registers of devices, and page tables;
  - a buffer that belongs to an operation until the device has confirmed the end.

  All of them are built, in the package `kernel` of the examples, and a small kernel that boots uses every part. Neither limit below is kept: 24 % is system code, and most parts take about twice as long before stage O. The [report](kernel-building-blocks.md#the-report-before-stage-o) was reviewed on 28 December 2026 and accepted for now. The speed was measured again after stage O.

  A trial with the timers of the runtime worked: written with such a table, they need no marks, and agree with a simple model for 6,000 random steps. It also showed two rough edges, which S2 removed: a `subscript` couldn't lend what is inside an `Option`, and `guard x[i] is some(n)` kept `x` borrowed even when `n` was only a number.
- [x] **B9 The rights of a program.** `main` can declare the capabilities it needs, and then holds no others. A `main` without a clause keeps every capability, as today. The compiler prints the capabilities of a whole program, and the packages that contain system code. A target can lack a capability, such as starting other programs; using it there is an error. (M)
  - The rules are in [capabilities](https://github.com/tsootr/reference/blob/main/capabilities.md#the-rights-of-a-program). `tsootr audit --caps` prints what a program uses.
  - Four ways round the capabilities were closed: any function could name `SystemFs` and the other implementations of the system, `impl Clock for T {}` gave the clock of the system, anything could call `main` and got all its capabilities, and a function around a nested one took over the capabilities and errors of that one.
  - The server of `std/http` took random numbers for the id of a failed request without `Rand`. `serve` requires it now.
  - Left open: the operating system doesn't enforce the capabilities; stage H decides about that.

**Exit criteria:**
- [x] in CI, the program boots 1,000 times in a row in QEMU, without any C. Each time it prints, handles a timer interrupt and exits;
- [x] a fault made on purpose prints a readable report;
- [x] a program that uses a capability its `main` doesn't declare is refused, and so is one that the target lacks;
- [ ] at most 15 % of the lines of the prototypes of B8 are system code, and they are at most 10 % slower than the same code with addresses. Missed, and accepted for now: 24 %, and most parts are slower. [Measured again](kernel-building-blocks.md#measured-again-after-stage-o) after stage O: the 10 % are only kept with much work on a value that is lent once, and the blocks alone take 1.5 to 6 times as long. This speed was accepted;
- [x] the result of B8 is reviewed. If most of a kernel would have to be system code, the language is reviewed before the freeze.

## Stage F: the freeze

The reference of the core becomes version 0.0.1 for the edition 2026 ([rules and steps](freeze.md)). From then on, the core changes only by additions that keep every program working, or with a new edition. A change log begins. The pages about modules of the standard library, GPU programming and SIMD say that they aren't part of the freeze.

**Exit criteria:**
- [ ] stages S and B are done;
- [x] the example projects are kept as they are at the freeze, and CI compiles these copies from then on.

## Stage O: an optimiser

Compiled programs keep every variable in memory today, and call every small function. A compiler written in Tsootr would be slow. `tsootr build --release` turns the optimiser on, and debug builds stay as fast as they are. Each step is measured, and the random programs compare its result with the interpreter. The [design](optimiser.md) has the rules and the parts of O1.

- [x] **O1** Variables in registers. (L)
- [x] **O2** Small functions become part of their callers. (M)
- [x] Review of the data structures, of compiled programs and of the compiler: measured first, then proposed in `research/data-structures.md`, and nothing is changed before that page was read. What is decided goes into the [notes](../self-hosting-notes.md), so that H1 starts with it. (M)
- [x] **O3** Checks of bounds and overflow that can't fail are removed, first those that the [reference](https://github.com/tsootr/reference/blob/main/expressions.md#indexing-and-bounds-checks) lists. Built for whole numbers whose limits follow from the function itself. (M)

**Moved to stage H** on 28 December 2026: the optimiser is good enough for now, and registers don't keep their values across calls. What is left is built when the compiler in Tsootr shows what it needs:

- [ ] **O4** Copies, and changes of reference counts, that cancel out are removed. (M)
- [ ] **O5** Code without an effect is removed. Values, reads and blocks that nothing uses go away already. (S)

**Exit criterion:**
- [x] `logstat` and a lexer written in Tsootr take at most twice the time of the same program in Rust, or the measured difference is accepted in a review. The lexer takes about twice as long. `logstat` takes 4 times as long as in Rust with the same steps, and 9 times as long as with `serde_json` ([measured](optimiser.md#against-rust)). Accepted for now on 28 December 2026, which closes stage O.

## Stage H: the compiler in Tsootr

The compiler has about 75,000 lines of Rust, without the test tools for the documentation and the benchmarks. It uses no `unsafe` code and no library from outside. This is what has to change:

| The Rust compiler uses | In Tsootr |
|---|---|
| structs that borrow (about 600 lines name such a borrow) | positions in a table, `Rc`, or a parameter |
| `RefCell` and `Cell` | `Cell<T>`, in few places |
| answers of any type in the query engine | a new design, such as one enum of all queries and answers |
| starting another program | `Command` of [std/os](https://github.com/tsootr/lang/blob/main/docs/std/os.md), which doesn't exist yet |
| files that can be executed | permissions in [std/fs](https://github.com/tsootr/lang/blob/main/docs/std/fs.md), which don't exist yet |
| deep recursion | a larger stack for one task, or loops |

The new compiler is designed again and not translated. It has to be easy to extend, and documented so well that a newcomer can learn from its source. Decided on 28 December 2026:

1. **The rules** of the language get numbers, one claim for each (`R0326`), in a registry that is the only place that states them. The reference explains them.
2. **`lang` owns the documents and the standard library**: the reference, the rules, the errors and the pages of the library in `lang/docs`, and its sources in `lang/std`. `bootstrap` has `lang` as a submodule. `bootstrap` stays on the versions that its submodules name. The [mapping](rule-mapping.md) says where each old paragraph went.
3. **A skeleton comes first**: a very small language goes through every stage to a program. It is reviewed before anything else is built.
4. **What a user sees is compared**, and not `tsootr dump`: accepted or refused, code and position of each error, formatted text, output and exit codes. Equal intermediate code would force the old design on the new compiler.

Each part starts with a short design, which is reviewed, and by reading its section of the [notes for the compiler in Tsootr](../self-hosting-notes.md), which has what was easy to get wrong in this one.

What this compiler taught about structure:

| Here | In Tsootr |
|---|---|
| `Checker` has 72 fields, many of them flags for what surrounds an expression | one value, passed down, says what surrounds it. Results are returned |
| lowering reads the syntax tree again, beside a table of facts | the checker returns a typed tree, and lowering sees nothing else |
| `_ =>` hides forms of the language that nobody handled | a `match` on a form has no `_` |
| types of the library are recognised by name in about 160 places | one table of known names |

The compiler won't be able to do everything for a long time. The shared repositories say what is right, and contain no mark for a compiler. What the compiler in Tsootr can't do yet is in its own file `not-yet.txt`:

```text
stage: check
tests/rules/concurrency.md#5   select isn't checked yet
examples/wire/                 needs derives
```

1. The first line says how far the compiler has come: `parse`, `format`, `resolve`, `check`, `lower`, `run` or `build`. Every program is tested up to this stage, and what a user sees is compared with the Rust compiler.
2. The other lines name what fails within that stage, with a reason.
3. A failure that isn't listed fails the tests. So does a listed test that passes, or that no longer exists.
4. Each compiler uses the versions of the shared repositories that its submodules name. A new test there changes nothing until the submodule moves.

- [x] **H0.1** The registry for one concern, memory. The form is reviewed before the rest follows. (S)
- [x] **H0.2** The registry for every concern, and a program that checks numbers, tests and links. (L)
- [x] **H0.3** `Command`, and permissions of files, in `std`. (M)
- [x] **H0.4** The skeleton, and its review. (L)
- [x] **H1** `base`, `diag` and `syntax`: the whole grammar. (L)
- [x] **H2** `fmt`. (S)
- [x] **H3** `package` and `names`. `query` comes when something needs an answer on demand. (L)
- [ ] **H4** `types`, `check` and `rules`, concern by concern. (XL)
- [ ] **H5** `lower` and `own`. (L)
- [ ] **H6** `collect`, `lir`, `opt`, `x64` and `link`. O4 and O5 are decided here. (L)
- [ ] **H7** `interpret`, `testrun` and the commands. (L)
  - The compiler finds the standard library beside itself: `bin/tsootr` and `std/` are in `<install_dir>/tsootr/<version>/`. `TSOOTR_STD` is stronger. This needs a function in `std/os` for the path of the running program, with links followed. Until then, `lang` needs `TSOOTR_STD`.

**Exit criteria:**
- [ ] the Rust compiler builds compiler A, A builds B, and B builds C. B and C are the same, byte for byte;
- [ ] every test passes with B: `not-yet.txt` says `stage: build`, and lists nothing.

A goal, which doesn't hold up the stage: B checks at least 150,000 lines per second on one core, with ownership.

Afterwards each release is built by the release before it. The Rust compiler is kept until two releases were built this way.

## What an operating system needs

The kernel, its system calls and its services are a project of their own, in another repository. Tsootr has to offer this:

| Need | Where it comes from |
|---|---|
| programs without a system and without C, with their own entry point and addresses | B4 |
| exact memory layout, access to devices, atomics, processor instructions | B2, B3, B5 |
| the certainty that a function doesn't allocate | B6 |
| system code outside the standard library, listed for review | B1 |
| state that several cores share, without stored borrows | B8 |
| the capabilities of a program, known before it starts. The system still has to enforce them itself | B9 |
| programs that can be built again and compared | S8 |
| fast programs | stage O. A server is also compared with one on Linux that is written in another language |
| a compiler that runs on the system | stage H. Building a program needs files, but starts no other program. Running its tests does |
| encrypted connections | TLS and cryptography in Tsootr: the first modules of the standard library after the freeze |
| memory that a device still writes after an operation was cancelled | the rule that [files over io_uring](../specs/lir.md#rings) follow: the operation keeps the memory until the device has confirmed the end |
| console and network of a virtual machine, and an HTTP service on them | a package after the freeze, on the *core* and *alloc* layers of the runtime |
| a second kind of processor, arm64 | after the first system works |

## Order

```text
S1 ─ S2 to S5 ─ R ─ S6 ─ E3 to E5 (review) ─ B1 to B9 ─ F ─ O1 to O3 ─ H0 (review) ─ H1 to H7
                    │ └─ S7, S8                         └─ a kernel can begin here
                    └─ E0 to E2
```

E0 to E2 can begin after R, beside S6.

Until the freeze, the standard library gets corrections, `Command` and file permissions, and nothing else. After it, TLS and cryptography can be written beside stages O and H, because they need no change of the language.

**The next slice** is S1, S3 and the 14 failures of the interpreter. The list that S1 gives then decides the size of S2.

## Risks

| Risk | Answer |
|---|---|
| S1 finds many more gaps than expected | its list is reviewed before S2 begins |
| the compiler or a kernel needs stored borrows after all | B8 and the skeleton of H0 try it early, B8 before the freeze |
| two compilers have to be kept alike during stage H | the language gets no new features between the freeze and H7 |
| the emulator takes time from the compiler | the review of E5, and findings count more than features of the emulator |
| the standard library stands still for long | a program that needs a module is a reason to review this order |
