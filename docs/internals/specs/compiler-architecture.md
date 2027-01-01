# Compiler architecture

This page describes how the Tsootr compiler is built: the stages a program goes through, the data each stage keeps, and how the compiler is split into parts. The design has three goals:

- **fast builds**, so that changing a function and rebuilding takes well under a second, even in a large service;
- **small binaries**, so that a program carries only the code it uses;
- **separate parts**, so that the formatter, the language server and each code generator can be built, tested and replaced on their own.

The language the compiler accepts is defined in the [language reference](https://github.com/tsootr/reference/blob/main/README.md). Where this page and the reference disagree, the reference is right and this page is the one to fix.

> **Status.** The compiler is being built to this design, in Rust; the [development plan](development-plan.md) says which parts exist. Once the language is stable, it will be rewritten in Tsootr.

## Principles

1. **Data is stored in flat arrays.**
   - Tokens, syntax trees and intermediate code live in arrays.
   - One item refers to another by its position in an array (a 32-bit *index*), not by a memory address.
   - Each build has one *intern pool*: a table that stores every type, constant and name exactly once. Two types are equal when their indices are equal, so comparing them is comparing two numbers.
   - Each stage reads the output of the previous stage and writes a new structure. No stage changes the data of an earlier one.
2. **Most work stays inside one function.**
   - A borrow can't outlive the call that created it, and every function signature is written out in full.
   - So the ownership check, the insertion of `drop` calls, optimisation and code generation each need only one function and the signatures it calls.
   - These steps run in parallel, one function per job, and their results are cached per function.
3. **A module's interface is kept apart from its function bodies.**
   - The *interface* of a module is everything other modules can see: its public signatures and types, trait implementations and constants. Its content is summarised by a hash.
   - The bodies of generic functions, `@inline` functions and functions called at compile time have a hash of their own, the *body hash*. Only the code that uses those bodies depends on it.
   - Editing the body of an ordinary function therefore recompiles only that function, never the modules that call it.
4. **One front end serves every tool.** `build`, `check`, `lsp`, `query`, `fmt`, `doc`, `expand` and `test --docs` ([cli](https://github.com/tsootr/reference/blob/main/cli.md)) share the same parser, checker and incremental database. A rule is implemented once, and every tool agrees with the compiler.
5. **Speed and size are measured.**
   - A benchmark set runs in continuous integration. It records the lines per second of each stage and the size of three reference programs: hello world, a command-line tool and an HTTP service.
   - The budgets are goals. A change that misses one doesn't fail the build, but a large slowdown is looked into.

## Pipeline

```text
source files
  → lex → parse (lossless syntax tree)
  → item tree and module interface
  → resolve: packages, imports, names, visibility
  → type check: inference, traits, method resolution
  → compile-time code and derives (run by the SIR interpreter)
  → build SIR
  → ownership and exclusivity, drops, captures and Send, capabilities, contracts
  → collect the whole program: what is reachable, which generic copies are needed
  → LIR: layouts and calling conventions fixed
  → optimise LIR (release): variables in registers, inlining, merging identical functions, removing dead code
  → fast back end (debug) | LLVM (release) | GPU and NPU back ends
  → object files → linker → binary
```

### Syntax

- The lexer turns text into tokens, stored as parallel arrays of kinds and offsets.
- The parser is written by hand, as one recursive function per construct. Nesting is limited to 200 levels: deeper code gets an error instead of overflowing the compiler's stack.
- It recovers from errors: one missing `;` produces one diagnostic, and the rest of the file is still parsed.
- The tree it builds is *lossless*: it keeps comments and spacing, so the original text can be rebuilt from it exactly. The formatter and the language server work on this tree.

### Names and types

- Items of a module may appear in any order ([modules](https://github.com/tsootr/reference/blob/main/modules.md#modules)). The compiler first lists the items of each module (the *item tree*) without looking inside bodies, then resolves names.
- Imports can't form a cycle, so modules form a graph without cycles. Modules whose dependencies are checked are checked in parallel.
- The type checker works on one function body at a time, against the signatures it uses. Types, trait implementations and constants all live in the intern pool.

### SIR: the Tsootr intermediate representation

SIR is the form most of the compiler works on. It is in *SSA form* (static single assignment: every value is assigned exactly once, so the flow of data is explicit) and it shows what the source leaves implicit:

- every `move`, `copy` and `drop` is an explicit instruction;
- each parameter carries its convention: default, `mut` or `own` ([memory](https://github.com/tsootr/reference/blob/main/memory.md#parameter-conventions));
- a failing function returns a tagged result (success or error) like any other value. Errors never unwind the stack; only panics do ([errors](https://github.com/tsootr/reference/blob/main/errors.md));
- `defer` and `errdefer` actions are copied onto every exit path they apply to.

Its exact form is described in [SIR](sir.md).

The [ownership pass](sir.md#the-ownership-pass) works on SIR, one function at a time. It turns last uses into moves, inserts drops, and checks exclusivity, task captures and `Send`.

The checks of [contracts](https://github.com/tsootr/reference/blob/main/contracts.md#checking) are functions of their own, which lowering writes around the functions that have clauses ([SIR](sir.md#checked-calls)). The `--contracts` mode only decides whether a call goes to the checking function, so the errors of a program don't depend on it.

### The SIR interpreter

One interpreter executes SIR directly. It has three uses:

- **Compile-time code.** It runs `comptime` expressions, module-level `val` initialisers, derives and the `parse` step of template literals ([attributes](https://github.com/tsootr/reference/blob/main/attributes.md)). It counts steps against the budget of `tsootr.toml`, has no input or output apart from `comptime.embed_file`, and reads types through the intern pool for reflection.
- **Constants.** A query computes the value of each module-level `val` once. The value may be needed while its own file is still being checked, as the length in `[Int; SIZE]`, so the query checks only the items that the value runs, one by one, and not whole files. The type checker can't call the interpreter, which is built on top of it. The interpreter therefore hands in a function that computes a constant when the database is created. A list of the constants being computed finds those that need themselves (`E1305`).
- **Values in types.** A length, or the argument of a `comptime` parameter, is a type argument like any other, so each value gives its own copy of a function. `tsootr check` follows the calls whose compile-time arguments are known, and reports a failed `comptime assert` at the call. It follows only the branch that `if comptime` selects.
- **An early prototype.** It runs Tsootr programs before any code generator exists, so the memory model can be tried on real programs.
- **Tests without a back end.** `tsootr test` and `tsootr test --docs` can run on it during development of the compiler.

Running compile-time code on the same SIR as the compiled program means both follow exactly the same rules ([running SIR](sir.md#running-sir)).

The interpreter is built from these parts:

- **An explicit list of frames.** The loop over the instructions never calls itself. A panic can then leave frame by frame, the depth has a limit (50,000 calls), and a task can be put aside while another one runs.
- **Values without addresses.** A variable lives in its frame. The value inside a `SharedPtr`, a `SyncSharedPtr` or a `CheckedPtr` lives in a table with the number of its strong and weak handles. Tests check that the table is empty at the end.
- **Destroying from a list of work.** A frame without code destroys a value and then its parts, so a long chain of boxes needs no deep recursion.
- **Tasks that take turns.** One task runs at a time. It gives way when it waits, and after 10,000 instructions, to the task that has been ready the longest. A program therefore always runs in the same order. The frames of all tasks are in one list, so a task can borrow a variable of another one.
- **Waiting is running again.** An instruction that has to wait changes nothing. When its task wakes up, it runs again from the start. The task keeps the moment at which the instruction began to wait, so that a time limit isn't counted again.
- **Two clocks.** In tests and during compilation, the clock stands still while a task runs. When every task waits, it jumps to the next timer, so a `sleep(1h)` takes no time. `tsootr run` uses the clock of the system and really waits. When every task waits and there is no timer, the program ends with a deadlock report that lists what each task waits for.
- **Channels in two parts.** The values of a channel are in a list written in Tsootr, so whether a `Sender` is `Send` follows from the type of its values. The scheduler keeps the capacity, the number of senders and whether the channel is closed.
- **A choice that repeats.** When several arms of a `select` are ready, a generator with a fixed start picks one, so each run makes the same choices.
- **Cancelling is unwinding.** A cancelled task leaves its frames as after a panic, so `defer` actions and `drop` run. When a task of a scope fails, the block of the scope is left in the same way, but only up to the function with the scope ([SIR](sir.md#lowering)).
- **Few built-in functions.** They never call back into the program. Whatever takes a closure, or uses a trait of its items, such as `sort_by` or all of `Map`, is written in Tsootr in `std`. The native back end needs the same few functions.

A derive returns syntax. That syntax goes through resolution and type checking like written code. Its result is cached by the derive and the interface hash of the type it was applied to, so a derive runs again only when the type's declaration changes.

How derives written in Tsootr fit into the queries:

- **Generated files.** Each use of a derive gives one file with `impl` blocks. It has a number like any other file, but no path. Parsing, the index of implementations, type checking, SIR and the ownership pass treat it like a written file. Its scope holds the names of the module of the derive, then those of the module of the type.
- **Origins.** A generated file keeps, for each piece of its text, the place in the derive that gave it. An error in generated code is shown at `@derive(…)`, with a second mark in the derive. A type that was inserted is kept as a type, so a name that means something else there can't change it.
- **Two views.** Running a derive needs the implementations of the program, and the implementations need the results of the derives. The database therefore has two views of the program: one without generated files, in which derives run, and the complete one. A query that depends on generated files has a result in each view. The queries about names, imports and syntax have one result for both. A program that uses no derive written in Tsootr never computes the first view.
- **The hook.** The interpreter is built on top of the type checker, so it hands in the function that runs the derives of a file, as it does for constants.

### Whole-program collection

Before generating any machine code, the compiler walks SIR from the *roots* of the build: `main`, the tests being run, and the runtime's entry points.

- Only functions reachable from a root are compiled. This applies to the runtime and the standard library too.
- Each generic function is copied once for each list of type arguments it is used with (*monomorphisation*, [types](https://github.com/tsootr/reference/blob/main/types.md#generics)). Identical copies are shared across the whole build.

### LIR: the low-level form

LIR is SIR with every decision about the machine taken:

- the size, alignment and field order of every type;
- the calling convention of every function;
- explicit preemption checks at loop back-edges and function entry ([runtime](https://github.com/tsootr/reference/blob/main/runtime.md#scheduler));
- a switch to the worker's own stack around each call into a C library ([system layer](https://github.com/tsootr/reference/blob/main/system-layer.md#calling-functions-of-the-operating-system-and-of-drivers)).

Every back end reads LIR. Its exact form is described in [LIR](lir.md).

### Back ends

| Back end | Used for | Output |
|---|---|---|
| fast back end | debug builds, `run`, `test`, `repl` | x86-64 and arm64 machine code |
| LLVM | release builds | machine code for every supported target, and wasm |
| GPU and NPU back ends | `@kernel` and `@tile_kernel` functions | SPIR-V, Metal, PTX, AMDGPU code, WGSL, AscendNPU IR |

- **The fast back end** reads each function once, from start to end, and emits machine code directly. It assigns registers in the same pass. Its goal is to compile 10 to 20 times faster than LLVM without optimisation, with code that runs about as fast. Its output is cached per function.
- **LLVM** optimises across functions and modules for the release build.
- **Kernels** are lowered from SIR to a separate kernel form (KIR), which checks the kernel subset and the uniformity rules ([kernels](https://github.com/tsootr/reference/blob/main/kernels.md)) before one emitter per target writes the device code. SPIR-V and Metal come first, then PTX and AMDGPU, then WGSL and AscendNPU IR.

Every back end implements the same interface over LIR. Adding a target means adding one part; nothing before LIR changes.

### Object files and linking

- The compiler writes object files itself: ELF first, then Mach-O, COFF and wasm. The ELF ones exist ([object files](lir.md#object-files)).
- For debug builds it has its own linker, which links *incrementally*: when a function changes, its new code is patched into the existing output, and the rest of the output is reused.
- Release builds use the system linker or LLD at first.

## Fast builds

| Technique | Effect |
|---|---|
| no header files, no text inclusion | each source file is read and parsed once per build |
| modules form a graph without cycles | modules are checked in parallel, in dependency order |
| interface and body hashes | editing a function body recompiles that function only |
| work per function after type checking | ownership, optimisation and code generation run in parallel |
| incremental database | each result is recomputed only when something it read changed |
| on-disk cache | results survive between runs and are shared by a workspace |
| fast back end and incremental linker | debug code generation and linking scale with the size of the change |
| resident process | `tsootr lsp` and `tsootr watch` keep the database in memory, and the command line uses it when it is running |
| shared generics (`--fast-generics`) | in debug builds, one copy of a generic receives the trait methods it needs as a table, instead of being copied per type ([09](https://github.com/tsootr/book/blob/main/09-traits-and-generics.md#monomorphisation)) |

### The incremental database

Every result the compiler computes, from "the tokens of this file" to "the machine code of this function", is the answer to a *query*. The database records which other answers each query read.

When an input changes, the database marks the queries that read it as possibly stale. Before recomputing one of them, it first checks the queries it read. If all their answers are unchanged, the old answer is reused without running the query. So a change that doesn't alter a module's interface stops at that module.

Answers are keyed by hashes of their content and stored under `target/cache/`.

### Budgets

`tsootr-bench io` builds a server and a program that uses files, with one or more compilers in turn. It prints the CPU time of the program for each request and each call: that varies less than the number of requests per second.

`tsootr-bench gen` writes a package of 100,000 lines whose `main` reaches every function. `tsootr-bench run` measures each stage, and `tsootr-bench build` a whole build. A full debug build has these budgets, which are goals, on one core of the computer that the compiler is developed on:

| Program | Time | Memory | Measured on 24 December 2026 |
|---|---|---|---|
| hello world | 0.2 s | 50 MB | 0.13 s, 36 MB |
| `examples/projects/logstat` | 0.5 s | 100 MB | 0.3 s, 66 MB |
| 100,000 lines: check | 1 s | 200 MB | 0.8 s, 156 MB |
| 100,000 lines: build | 2 s | 400 MB | 1.5 s, 346 MB |

Continuous integration builds 10,000 lines, and prints the time and the memory. The time varies with the speed of its computers. The memory of a build is almost the same everywhere. `tsootr-bench build` takes the limits `--seconds` and `--megabytes`, for a check by hand.

Hello world is in the table because its cost is that of every build: checking and compiling the parts of the standard library that each program uses.

## Small binaries

| Technique | Effect |
|---|---|
| whole-program reachability on SIR | unused functions, including unused parts of the runtime and the standard library, are never compiled |
| shared generic copies | identical copies of a generic are emitted once; copies whose code depends only on the size and alignment of `T`, not on `T` itself, are shared |
| merging identical functions | two functions with the same SIR hash become one |
| out-of-line failure paths | bounds-check failures, overflow, contract violations and panic messages call a few shared functions with a constant description, instead of repeating the code at every check |
| destruction code per layout | the code that drops a value is generated once per memory layout, not once per type |
| errors as return values | `fails` needs no exception tables; unwinding tables exist only for panics, and `--panic=abort` removes them ([runtime](https://github.com/tsootr/reference/blob/main/runtime.md#panics)) |
| no type information at run time | reflection exists only at compile time ([attributes](https://github.com/tsootr/reference/blob/main/attributes.md#reflection)) |
| no C library on Linux | binaries are static and contain only Tsootr code ([system layer](https://github.com/tsootr/reference/blob/main/system-layer.md#per-platform)) |
| debug information in a separate file | the binary itself carries no debug information |
| `--release=small` | optimises for size, with optimisation across modules |

**A rule for the standard derives.** `Data`, `Wire` and `Row` generate a table describing the fields of a type, read by one shared generic function, instead of unrolled code for every field. Code size per derived type is part of the benchmark set.

## Parts of the compiler

The compiler is a Rust workspace. Each part is a crate (a Rust library) with one job:

| Crate | Job |
|---|---|
| `base` | arrays addressed by index, the intern pool, source positions, diagnostics as text and JSON with the codes of [diagnostics](https://github.com/tsootr/reference/blob/main/diagnostics.md) |
| `syntax` | lexer, parser, lossless syntax tree |
| `fmt` | the formatter |
| `db` | the incremental database, hashing, the on-disk cache |
| `resolve` | packages and `tsootr.lock`, modules, names, visibility |
| `types` | type checking, inference, traits and coherence, method resolution |
| `sir` | SIR: definition, builder, checker, printer |
| `ownck` | ownership, exclusivity, drops, captures, `Send`, capabilities, contract insertion |
| `comptime` | the SIR interpreter, reflection, derives, template literals |
| `mono` | whole-program collection, generic copies |
| `lir` | layouts, calling conventions, lowering from SIR |
| `opt` | the [optimiser](../plans/optimiser.md) of release builds, from LIR to LIR: variables in registers, inlining, merging, dead code removal |
| `cg-fast` | the fast back end for x86-64 and arm64 |
| `cg-llvm` | the LLVM back end |
| `cg-gpu` | KIR and the GPU and NPU emitters |
| `obj`, `link` | object file writers and the incremental linker |
| `driver` | the `tsootr` binary and its commands |
| `lsp`, `query`, `doc`, `testrun` | the tools built on the shared database |
| `corpus`, `bench` | development tools: the documentation corpus and its checks (`tsootr-corpus`), and the speed benchmarks (`tsootr-bench`) |

- A crate depends only on crates above it in this table, so dependencies never form a cycle.
- The standard library and the runtime are Tsootr source files compiled by the same pipeline. The system layer is accepted only in them ([system layer](https://github.com/tsootr/reference/blob/main/system-layer.md)).

## Order of work

The compiler is built in phases, each usable on its own: syntax and formatter first, then name and type checking, then SIR with the interpreter, then native code on Linux x86-64, followed by the standard library, release builds and other platforms, incremental builds and tools, GPU back ends and finally self-hosting. The steps, their sizes and the checks that end each phase are in the [development plan](development-plan.md).

## Risks

1. **Unwinding in the fast back end.** A panic unwinds by default, so the fast back end must produce unwinding tables from the start, not as a later addition.
2. **Cooperation with the runtime.** Preemption checks and the stack switch around C calls are emitted by every back end, and they must match what the scheduler expects exactly.
3. **Sharing generic copies.** Two copies may share code only if they also agree on dropping, layout and `Send`. A mistake here is a memory error, so the rule is checked by the SIR checker.
4. **Size of the linker work.** If the incremental linker falls behind, debug builds use LLD until it catches up.
5. **Self-hosting.** Rewriting the compiler in Tsootr is a second large project. The parts are kept small and separate so they can be moved one at a time.

## Design rationale

- **Flat arrays and indices** follow the Carbon toolchain, whose parse tree is a vector of 12-byte nodes processed in one pass, and Zig's self-hosted compiler and its intern pool. Both report large speedups over compilers built from trees of separately allocated objects ([Carbon toolchain](https://docs.carbon-lang.dev/toolchain/docs/), [Carbon SemIR talk](https://llvm.org/devmtg/2024-04/slides/LightningTalks/Smith-Carbons-high-level-semanticIR.pdf)).
- **The front end matters as much as the back end.** Swapping LLVM for Cranelift in rustc makes incremental builds of a large project only about 5 % faster, because most of the time is spent before code generation ([Rust project goal, 2026](https://rust-lang.github.io/rust-project-goals/2026/improve-cg_clif-performance.html)). Tsootr's language rules help the front end: no header files, no cycles between modules, signatures written out in full, borrows that stay inside a function, and no macros that run before type checking.
- **An own fast back end instead of Cranelift.** TPDE, a single-pass back end, compiles 8 to 24 times faster than LLVM without optimisation, with comparable run speed ([TPDE paper](https://arxiv.org/abs/2505.22610)). Zig's own x86-64 back end, the default for debug builds since version 0.15, compiles 5 to 20 times faster than LLVM ([Zig devlog](https://ziglang.org/devlog/2025/)). Cranelift is a general-purpose optimiser, and it was rejected because its gains over LLVM in rustc are small.
- **An own linker** follows Zig and Go. Linking is a large part of an incremental rebuild, and patching changed functions into the previous output avoids relinking everything.
- **Queries with re-validation** follow rustc's query system and the Salsa library. The difference is that Tsootr's interface hashes are coarse and computed per module, which keeps the number of tracked dependencies small.
- **Rust for the first compiler** was chosen for its libraries (LLVM bindings, object file writers, LSP servers) and memory safety. Self-hosting is postponed until the language is stable, so that changes to the language don't need two compilers.
- **One interpreter for compile-time code and prototyping** follows Zig, where `comptime` is evaluated on the compiler's own intermediate code, so compile-time and run-time behaviour can't drift apart.
- **Prior art for the language features** themselves is in [design and research](../research/design-and-research.md#prior-art-behind-each-decision).
