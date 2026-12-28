# The optimiser

The design of stage O of [the core plan](core-self-hosting-os.md#stage-o-an-optimiser). It has the rules for `tsootr build --release` and the first step, O1, in detail. O2 to O5 are only outlined, because O1 decides their form.

> **Status.** Approved on 28 December 2026. The [order](#the-order) says what is built.

## What it costs today

A small lexer, which counts the words in 25 MB of text, on a computer with 12 threads:

| Program | Time |
|---|---|
| Tsootr | 1.5 to 1.7 s |
| Rust without optimisation | 0.3 s |
| Rust with optimisation, and with checks of overflow | 0.05 s |

So it takes about 30 times as long, and the limit of the stage is 2. Two reasons are visible in the machine code:

1. **Calls.** `text.len()`, `text[at]` and each small function of the program are calls, up to six for one letter. O2 removes them.
2. **Memory.** A variable is read from memory at each use, and a value that is used after a call is written there first. O1 removes the first part.

O1 alone will change little here, because no register keeps its value across a call. It comes first all the same: what O2 puts into a function only becomes fast when its variables are values, and O3 can only prove something about values.

In the code of three example projects (`logstat`, `chip8`, `gzip`), these are the reads and writes of a function's own memory:

| The variable | Share | Goes away with |
|---|---|---|
| is only read and written | 39 to 42 % | O1, part 2 |
| is also copied as a whole or in parts | 18 to 21 % | O1, part 4 |
| has its address passed to a function | 39 % | O2, for the calls that disappear |

## The rules of a release build

They are in the reference, on the page [The `tsootr` command](https://github.com/tsootr/reference/blob/main/cli.md#release-builds). The important one is the first: **a release build does the same as a debug build with `--contracts=none`.** It has the same output, the same panics with the same messages and backtraces, and the same order of destruction. This gives the optimiser no freedom that a program could notice, and it makes each optimisation testable by comparison.

Three consequences for the design:

- The errors of a program are found before the optimiser runs. So it can't make a program acceptable, or refuse one: `@no_alloc` looks at the code as it was written.
- A function that became part of its caller still has its line in a backtrace. So O2 needs a table of calls with several lines for one address.
- An overflow is never assumed not to happen. A check goes away only when it is proved that it can't fail.

## Where it is

A new crate, `opt`, changes LIR and gives LIR back. It runs after `link` has checked the program, and before machine code is made.

- **LIR and not SIR.** Copies, calls of the runtime and checks of bounds are visible only there. The [architecture](../specs/compiler-architecture.md) has the optimiser on SIR, for LLVM. That page is corrected with this step.
- `lir::verify` runs after each pass in a debug build of the compiler.
- `tsootr dump lir --release` prints the result.
- A debug build doesn't call `opt`, and its programs stay the same, byte for byte. This is tested by comparing the files before and after O1.

## O1: variables in registers

### 1. The flag, and tests three ways

`--release` works, with an optimiser that does nothing. The tests that compare the interpreter with the compiled program also compare the optimised one. It keeps the contracts there, so that all three do the same. This is done for the blocks of the documentation, the programs of `link` and the random programs. The frozen examples and the programs in QEMU are built with `--release`, and compared with what they write otherwise. So each later part is tested from its first line.

### 2. Slots become values

A slot is *simple* when it is only read and written, always at the same offset and with the same kind. Each read of a simple slot becomes the value that was written last. Where two ways with different values meet, the block gets a parameter.

- A block that `else`, `exit` or `unwind` names can't have parameters. If it needs one, each way into it gets a small block of its own, which passes the value on. These blocks run only when something fails, and lie at the end of the function.
- A cleanup block sees the values from the moment of the call. That is right, because a call can't change a simple slot.
- `guarded` calls work the same: the block where they land is a cleanup block.

### 3. Registers for a whole function

The debug build chooses registers while it reads the code, and forgets them at the end of each block. A release build looks at the whole function first (`cg-fast/src/regs.rs`):

- A value that several blocks use, or that a block has as a parameter, can have a register of its own. All others get one while the code is written, as in a debug build, from the registers that are left in the block. At least four are.
- A register belongs to a value in whole blocks, and only in those where it has to hold the value. So two values can share one if they are needed in different blocks.
- The values that save the most reads and writes of memory choose first. Each loop around one counts ten times, and what only a panic reaches counts nothing.
- `r12` to `r15` and `xmm8` to `xmm15` are used too. That makes 10 registers for whole numbers and 14 for floats, instead of 6 and 6. Up to 6 and 8 of them can belong to values, and none of these passes an argument.
- **No register keeps its value across a call, as today.** A value that is needed after a call is written to its home once, when it is made. After the call it is read again, but only if something uses it before the next call. A cleanup block reads what it needs when it starts, because a panic arrives with other registers.
- The arguments of a jump go straight to the places of the parameters. When they go round in a circle, one waits in a register that no value has.
- The entry of an interrupt saves the new registers, in a release build. The check for giving way in a loop saves the registers that belong to values before it calls the runtime, on its rare path.
- The number of steps for a function is limited, so a huge one can't make the compiler slow. Its other values stay in memory.
- C keeps `r12` to `r15` when Tsootr calls it, and never calls Tsootr back. Only the start of a thread by the C library needs a look.

The first design was a *linear scan* that gives each value one place for its whole life. A value that is needed after a call would then be read from memory at every use, and a function of today has many calls. A debug build reads it only once in each block. So a value can now have a register between two calls.

### 4. Structs in parts

A slot whose address isn't used, but which is copied, is split into its fields, and a copy becomes one copy for each field. The fields are then simple slots, and part 2 runs again. This is for values of at most 64 bytes, and only where every access names whole fields.

### What a debugger shows

A variable that is only in a register is shown as `<optimized out>`. Lines, backtraces and variables in memory work as in a debug build. Showing variables in registers is possible later: DWARF can describe it, and nothing here prevents it.

## O2 to O5, in short

| Step | What it needs from O1 |
|---|---|
| **O2** small functions become part of their callers | O1 runs again on the result. The backtrace needs several lines for one call |
| **O3** checks that can't fail | values with a known range, and comparisons that hold in a block |
| **O4** copies and counts that cancel out | the split structs of part 4 |
| **O5** code without an effect | the count of uses of each value. A small part of it comes with O1, or the constants of removed variables would stay |

## How it is measured

These programs are measured after each part, against the debug build and, where one exists, the same program in Rust with checks of overflow:

- the lexer above, and `logstat` with a log of a million lines. These two decide the exit criterion of the stage;
- `gzip` and a recorded game of `tsidy`, as programs that compute;
- the table of B8, measured again after O3;
- the time that `tsootr build --release` takes for 100,000 lines, and the size of the program.

A part that makes a program slower is corrected or left out. The results are written here.

After part 3, on 28 December 2026, the best of five runs in seconds. "Part 2" is a release build of the commit before:

| Program | Debug | Part 2 | Part 3 |
|---|---|---|---|
| the lexer | 1.58 | 1.71 | 1.19 |
| a loop that adds and compares | 0.82 | 2.61 | 0.75 |
| a loop with floats | 0.66 | 0.95 | 0.53 |
| a loop with many divisions, and one with floats | 2.87 | 3.03 | 2.49 |

**Part 2 alone was slower than a debug build.** The parameters of a block went through memory twice at every jump. This was missed at first, because only the lexer was measured, and only a few times. From now on, each part is measured with several programs and against the part before.

A release build of 105,000 generated lines takes 2.48 s, instead of 2.41 s after part 2. A debug build takes 2.31 s.

The loops read and write no memory any more. The rest of their time goes to the checks (O3), and to the choice of instructions: a comparison writes 0 or 1 to a register and the branch reads it, and each constant takes a register. No step of the stage covers this second part yet.

## The order

1. [x] the flag, `target/release`, no contracts, the warning for `todo()`, and the tests three ways. (S) Built, with an optimiser that changes nothing. A mistake that was put into it on purpose was found by the blocks of the documentation and by the programs of `link`.
2. [x] slots become values. (M) Built, in `crates/opt/src/slots.rs`, with a pass that removes unused values (`dead.rs`). The lexer reads and writes its slots at 42 % fewer places. It isn't faster before part 3, because a value that is used in several blocks still lives in the frame ([measurements](#how-it-is-measured)).
3. [x] registers for a whole function. (M) Built, in `crates/cg-fast/src/regs.rs`. Four mistakes that were put into it on purpose, one for each way a register can lose its value (a call, a panic, giving way, an interrupt), were found by the programs of `link` and by the kernel in QEMU.
4. [ ] structs in parts, and the measurements. (M)

Each part ends with the full suite, a report, and a commit after a yes.

## Decided

On 28 December 2026:

1. **Backtraces.** A release build has the same backtraces as a debug build. This costs a larger table once O2 is done.
2. **Contracts.** `--release` with `--contracts` is an error.
3. **Registers across calls.** No register survives a call. Such registers would make loops with calls faster, but a panic, a switch between tasks and the start of a thread would have to restore them. This is measured again after O2, which removes the calls that matter most.
4. **`tsootr run` and `tsootr test`** have no `--release`. The tests three ways cover the compiler, and a program can be built and started.
