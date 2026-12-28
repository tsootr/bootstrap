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

A slot of at most 64 bytes whose address nobody uses is split into its fields, before part 2 (`crates/opt/src/parts.rs`). The fields are then simple slots.

- The parts of a slot are what the program reads and writes there. A copy between two slots gives both the same parts. What a copy names, but no read or write, is split into the largest pieces that fit.
- A copy becomes one read and one write for each part. It leaves out the parts that nothing writes, such as the space between two fields, and those that nothing reads afterwards.
- A slot stays in memory when an access or a copy names only a piece of a part, or two accesses read the same bytes as different kinds.

### What a debugger shows

A variable that is only in a register is shown as `<optimized out>`. Lines, backtraces and variables in memory work as in a debug build. Showing variables in registers is possible later: DWARF can describe it, and nothing here prevents it.

## O2: small functions become part of their callers

> **Status.** Approved on 28 December 2026. The [order of O2](#the-order-of-o2) says what is built.

One `text[at]` of the lexer costs six calls: `index`, `len`, `text_of`, `check_index`, `text_of` again and `byte_at`. That makes about 17 calls for each byte of text.

A new pass, `crates/opt/src/inline.rs`, runs before those of O1. It goes from the innermost functions outwards: `text_of` is already a part of `len` when `len` becomes a part of `index`.

### Which calls

A direct call of a function that is small, not counting the blocks that only a panic reaches, or that is called at one place only. The limits are chosen by measuring. These calls stay:

- those of a function that can call itself, also through others;
- `guarded` calls, and the call of `isolate`;
- those of a function that asks for its own frame or goes on in another one, such as `start_panic`;
- those of a function with a cleanup block, from one with a scope. When the scope is stopped, the runtime looks for its frame before it runs a cleanup block there, and that of the function comes before the scope;
- those of a function that reports a broken contract: the report counts the frames to find out who is to blame;
- those of a function that looks at the limit of the stack, from one that doesn't. The runtime has only the room below the limit;
- those in a block that always ends in a panic: they run once, and the code would make the function too large to be copied itself;
- those of a function of the runtime with a loop, from one that looks at the limit. There, every turn of a loop can give way to another task, and the runtime may hold a lock;
- in a kernel, those of a function that reads or writes through an address. A page fault there reports the calls that lead to it. In a process, such a fault ends the program without a report.

### How

1. The values, the slots and the blocks of the function are copied. A parameter becomes the argument, and `return` a jump to the rest of the block, which gets the result as a parameter.
2. An address that is known to be a slot of the same function is replaced by the slot. `text_of` writes its result through an address, so without this the result would stay in memory.
3. A call in the copy gets the cleanup block of the call that was replaced, unless it has one of its own.
4. A cleanup block ends with a call of the runtime, which looks for the next frame. In the copy it jumps to the cleanup block of the call that was replaced instead, if there is one: the runtime would step over it.

### Backtraces

They stay the same, line by line.

- A call in the standard library has no line. In the copy it gets that of the call that was replaced.
- A call that has a line needs both. The entry in the table of calls then names a text that is followed by the next one, and the runtime writes one line for each. The second highest bit of the length says that another line follows, from the next multiple of 8 bytes on. The limit of 100 lines counts them as before.
- A function whose calls have a hidden line, which only reports about contracts use, isn't copied.

### What a debugger shows

Lines are right, but a function that became part of another has no frame of its own, and its variables aren't shown.

### The order of O2

1. [x] functions without calls that can't panic, and addresses that are known. (S) `inline.rs` copies them, with at most 40 instructions, 24 blocks and 256 bytes of memory for now. `join.rs` joins the blocks and finds the addresses. Afterwards, functions that nothing calls any more are left out.
2. [x] functions with calls, cleanup blocks and backtraces. (M) What only a panic reaches has a limit of its own, 80 instructions.
3. [x] the limits, and the measurements. (S) After them: whether registers across calls and better instructions are worth a step.

After part 1, best of five, in seconds:

| Program | debug | O1 | O2, part 1 |
|---|---|---|---|
| `lexer` | 1.62 | 1.09 | 0.69 |
| `sums` | 0.84 | 0.94 | 0.77 |
| `waves` | 0.74 | 0.54 | 0.54 |
| `logstat`, 40,000 lines | 1.05 | 0.77 | 0.53 |
| `chip8` | 0.15 | 0.09 | 0.09 |
| `tsidy` | 0.76 | 0.57 | 0.49 |

The files of `lexer`, `logstat` and `tsidy` are 6 to 13 % smaller than after O1.

After part 2, best of four, in seconds:

| Program | debug | O2, part 1 | O2, part 2 |
|---|---|---|---|
| `lexer` | 1.46 | 0.61 | 0.54 |
| `sums` | 0.75 | 0.70 | 0.69 |
| `waves` | 0.61 | 0.49 | 0.49 |
| `logstat`, 40,000 lines | 1.28 | 0.47 | 0.38 |
| `chip8` | 0.13 | 0.08 | 0.08 |
| `tsidy` | 0.68 | 0.44 | 0.34 |

The files of `lexer`, `logstat` and `tsidy` are 23 to 27 % larger than after part 1.

### The limits

| Limit | Value | What the measurement says |
|---|---|---|
| Instructions of a function, without what only a panic reaches | 40 | with 20 and 30, `tsidy` is 15 to 20 % slower. With 80, the programs are 10 to 25 % larger and not faster |
| Instructions that only a panic reaches | 80 | values from 20 to 80 give the same programs |
| Instructions of a function that only one call leads to | 100 | the programs are 1 to 2 % smaller. Higher limits hardly change them |

After part 3, best of five, in seconds:

| Program | debug | O2, part 2 | O2, part 3 |
|---|---|---|---|
| `lexer` | 1.73 | 0.56 | 0.48 |
| `sums` | 0.74 | 0.69 | 0.95 |
| `waves` | 0.61 | 0.56 | 0.53 |
| `logstat`, 40,000 lines | 1.15 | 0.41 | 0.40 |
| `chip8` | 0.13 | 0.09 | 0.08 |
| `tsidy` | 0.91 | 0.40 | 0.38 |

The loop of `sums` has the same instructions in both columns. It is a part of `main` now, at another address, and that alone costs up to a third. So a difference in one such program says nothing about a change of the optimiser.

`tsidy` has 1.29 MB, against 1.30 MB of a debug build and 1.15 MB after O1. A program of 105,000 lines takes 2.6 s to build, against 2.4 s for a debug build.

**A correction.** After part 3, the code for the text of a panic was still copied into `index`, which was then too large for its callers. Without that, best of five, in seconds: `lexer` 0.42 instead of 0.49, `logstat` 0.33 instead of 0.40, `tsidy` 0.33 instead of 0.38. The programs are 11 to 14 % larger, because more calls are replaced. 40 instructions are still the best limit.

### What is left

The kinds of instructions in the machine code of `lexer`, `logstat` and `tsidy`, counted in the file and not by how often they run:

| Kind | Share |
|---|---|
| Writes to the frame, and reads from it | 30 to 34 % |
| Moves between registers | 8 to 9 % |
| A comparison that becomes a `Bool` first, and is tested again for the branch | 7 to 9 % |
| Calls | 5 to 6 % |
| A constant that gets a register of its own | 2 % |

Many of the writes to the frame are for the arguments of a call: a value is written to the frame, and read from there into the register of the argument.

Each part adds what it learned to the [notes for the compiler in Tsootr](../self-hosting-notes.md).

## Better machine code

> **Status.** Approved on 28 December 2026. It is built part by part, before the review of the data structures.

After O2, the hottest loop of the lexer has no call left, but it takes 0.42 s against 0.05 s in Rust. The [kinds of instructions](#what-is-left) say where a part of that goes. This step changes only how `cg-fast` writes a release build, and debug builds stay the same, byte for byte. It comes before O3, because O3 removes checks, and only then is it visible what a check that stays costs.

### 1. Comparisons and constants (S)

`if a < b` takes five instructions today: compare, write 0 or 1, extend it to a register, test it, jump. Two are enough: compare and jump.

- This is done when the `Bool` is used once, by the branch or the `exit` that comes next. In between there may only be instructions that keep the flags of the processor.
- Comparisons of floats stay as they are, because a value that isn't a number needs two jumps.
- A constant that fits in 32 bits becomes a part of the instruction that uses it, for adding, subtracting, multiplying, comparing, the operations on bits, and writing to memory. Then it needs no register.
- Any other instruction makes the constant where it needs it. So a constant never has a home in the frame, nor a register for the whole function.

**Built.** Best of five, in seconds:

| Program | debug | O2 | with this part |
|---|---|---|---|
| `lexer` | 1.47 | 0.41 | 0.37 |
| `sums` | 0.75 | 0.95 | 0.62 |
| `waves` | 0.62 | 0.52 | 0.51 |
| `logstat`, 40,000 lines | 1.06 | 0.34 | 0.26 |
| `chip8` | 0.15 | 0.07 | 0.06 |
| `tsidy` | 0.79 | 0.32 | 0.27 |

The programs are 8 to 9 % smaller.

### 2. Arguments of calls (S)

Every argument is written to the frame, and read from there into its register. It is moved directly instead, all arguments of a call at the same time, with the code that already does this for the parameters of blocks (`in_a_row` in `regs.rs`). A value goes to the frame only if something needs it after the call or in a cleanup block. Floats still go through the frame: a circle of moves waits in `xmm0`, which passes an argument itself.

**Built.** Best of five, in seconds:

| Program | debug | part 1 | part 2 |
|---|---|---|---|
| `lexer` | 1.54 | 0.36 | 0.32 |
| `sums` | 0.76 | 0.57 | 0.56 |
| `waves` | 0.64 | 0.52 | 0.52 |
| `logstat`, 40,000 lines | 0.95 | 0.26 | 0.24 |
| `chip8` | 0.13 | 0.05 | 0.06 |
| `tsidy` | 0.69 | 0.23 | 0.23 |

The programs are 8 to 10 % smaller than after part 1. Writes to the frame and reads from it are 16 to 23 % of the instructions, instead of 30 to 34 % after O2.

### 3. The start of loops (S)

The loop of `sums` takes 0.69 or 0.95 s with the same instructions, only by its address. The first block of a loop starts at a multiple of 32 bytes, and what is skipped before it are instructions without an effect. This is kept only if it makes the measurements steadier and no program slower. The cost is a larger program.

**Tried, and left out.** Each program was built with its code at four addresses, with and without this. After parts 1 and 2, `sums` takes 0.57 to 0.61 s at all of them, so the address hardly matters any more. With it, `sums` takes 0.62 to 0.70 s, and no program is faster.

### What isn't part of it

- **Registers that survive a call.** A panic, a switch between tasks, the start of a thread and an interrupt would have to restore them. O2 removed the calls from the loops that matter most, and part 2 removes many of the writes around the other calls. It is decided after the measurements of this step.
- **Values that are loaded and not used.** They belong to O5. In a kernel such a read can matter to a device.

### What can go wrong

| Mistake | How it is found |
|---|---|
| An instruction between the comparison and the jump changes the flags, such as `xor` for the constant 0 | a test in `cg-fast` for each instruction that may come between, and the programs of `link` |
| An argument overwrites the register that another one is still in | the tests of `in_a_row`, and a new one with arguments in a circle |
| A cleanup block reads a value that was never written to the frame | the programs with panics, three ways, and a planted mistake |
| A signed constant of 32 bits is extended wrongly | a test with the smallest and largest constants for each size |

### Measured

The programs of O2, before and after each part. A part that makes no program faster is left out. The exit criterion needs a lexer in 0.10 s, and this step alone won't reach it: O3 removes the checks, and the [review of the data structures](core-self-hosting-os.md#stage-o-an-optimiser) looks at what a value costs.

## Divisions by a constant

The first change of the [review of the data structures](../research/data-structures.md#what-i-recommend).

- `opt::checks` removes the checks for a divisor of 0 and for a result that doesn't fit, when the divisor is a constant that needs none.
- `cg-fast::divide` finds the product and the shift that give the same quotient. A power of two needs only a shift. The rest is the number less the quotient times the divisor.

Nanoseconds, before and after:

| Operation | before | after |
|---|---|---|
| 12 divisions by 10 | 98 | 22 |
| text of a number | 183 | 58 |
| map: find a number (the test has one remainder) | 79 | 46 |
| remainder by 10,000 | 8.6 | 2.5 |

`lexer` takes 0.24 s instead of 0.34. The other programs stay the same, and all get 1 to 3 % smaller.

## Shorter loops

> **Status.** Approved on 28 December 2026. It is built part by part.

**Registers that survive a call were the next idea. The measurements speak against starting with them.** These are the instructions that ran, sampled with `crates/bench/programs/profile.py` on 28 December 2026. The lexer's were counted over 60,000 instructions from the start of its loop:

| | `lexer` | `logstat` | `chip8` | `tsidy` |
|---|---|---|---|---|
| reads and writes of the frame | 1 % | 17 % | 18 % | 7 % |
| calls and returns | almost none | 6 % | 9 % | 7 % |
| moves from register to register | 18 % | 21 % | 25 % | 21 % |
| jumps | 26 % | 16 % | 14 % | 17 % |

Registers across calls can save only a part of the first row. In the lexer, two other things cost much more:

- **15 % make a boolean and test it again.** `is_letter(b)` puts 1 in a register, jumps to a common block, and tests the register, although the way there already says which side comes next.
- **14 % read the header of the text.** Each access reads all three numbers of the `Bytes` again, and needs one or two.

### 1. Jumps that know their way (S)

When a block only branches on its parameter, and a `goto` passes it a constant, the `goto` leads directly to the right side. The pass `jumps` of `opt` runs after `slots`. A block can also compute a little before it branches, if the answer is known.

If the answer isn't known, the question moves to the end of the way, next to its comparison, where it needs no boolean. A block stays when something else uses one of its values.

**Built.** Best of five, in seconds: `lexer` 0.18 instead of 0.25, `chip8` 0.05 instead of 0.06. The others stay the same.

### 2. Reads that aren't needed (M)

- A read from memory whose result nothing uses goes away.
- A second read of the same address takes the value of the first one, if no write and no call comes between them on any way.
- Neither happens in a kernel, where a read can matter to a device, nor for atomic and volatile accesses.

**Built: only the first point.** `lexer` takes 0.17 s instead of 0.19, the others stay the same. An atomic or volatile read looked like any other in LIR, so it became an instruction of its own, `load now`.

**Tried, and left out for now: the second point.** It removed the repeated reads of the header, but no program got faster, because such a read costs almost nothing. It is tried again with part 4, which can use that two lengths are the same value.

### 3. Fewer moves (S)

An operator computes in the register of its result, instead of in `rax` with a move afterwards. A value whose last use is a parameter of the next block gets the register of that parameter, if it is free.

**Built: only for floats.** `+`, `-`, `*` and `/` compute in the register of their result, unless that still holds the right side. `waves` takes 0.34 s instead of 0.54, the others stay the same. Before, every result went through `xmm0`.

**Tried, and left out:** the same for whole numbers with a check, which made nothing faster and `sums` slower (0.67 s instead of 0.59), and the register of the parameter, which made nothing faster. A move between two registers for whole numbers costs almost nothing.

### 4. Checks that can't fail (M)

This is a part of O3. A `Byte` turned into an `Int` is never below 0 nor above 255. An index that starts at 0 and only grows, with a check for overflow, is never below 0. Inside `while at < text.len()`, the upper limit holds too, once part 2 knows that both lengths are the same value.

**Built.** `lexer` takes 0.10 to 0.11 s instead of 0.17, the others stay the same. The programs have 6 to 11 % fewer jumps, and building `tsidy` takes about 3 % longer. The pass `limits` finds the smallest and the largest number that each value can be, and which conditions hold on every way to a place. A check whose answer follows from that goes away. So does a check for overflow, for example that of `at + 1` below `len`.

Reads that repeat were tried again with it, and still made nothing faster. They stay left out.

What is left in the loop of the lexer is mostly the comparison of each letter, and a check that the address of an element fits in 64 bits, which can't fail for a list.

### After that: registers across calls

**Decided on 28 December 2026:** not now. The optimiser is good enough until stage H.

It is decided with a new profile. It needs an entry in the tables for panics for each such register, and care with tasks, threads and interrupts. `logstat` and `chip8` would gain the most from it.

### What can go wrong

| Danger | What prevents it |
|---|---|
| A jump leaves out a block that also does something | only blocks without instructions, apart from constants |
| A value is used where it is no longer defined on every way | `lir::verify` after each pass, in all tests |
| A read is left out although a write through another address changed the memory | only reads without a use are left out |
| A loop reads what another thread changes, and never sees it | atomic and volatile reads are an instruction of their own, which no pass touches |
| A check goes away that could fail | 3,000 random functions on small numbers, each with every input, before and after the pass; the limits of all eight kinds, three ways; the fuzzer |
| The debugger shows a wrong line or value | the tests of the debugger with release builds |

### How it is built

Each part ends as before: tests, planted mistakes, notes for stage H, measurements, the full suite, and a push. A part that makes no program faster is left out.

**Goal:** the lexer at most twice as slow as in Rust, which is 0.10 s. It took 0.24 s before, and takes 0.10 to 0.11 s after the four parts.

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
- `chip8`, `tsidy`, and two loops without calls, as programs that compute;
- the table of B8, measured again after O3;
- the time that `tsootr build --release` takes for 100,000 lines, and the size of the program.

A part that makes a program slower is corrected or left out. The results are written here.

On 28 December 2026, the best of four runs in seconds, with the versions in turns. "Part 2" is a release build of the commit after that part, and so on:

| Program | Debug | Part 2 | Part 3 | Part 4 |
|---|---|---|---|---|
| the lexer | 1.56 | 1.51 | 1.16 | 1.05 |
| `sums`, a loop that adds and compares | 0.81 | 2.56 | 0.75 | 0.91 |
| `waves`, a loop with floats | 0.65 | 0.93 | 0.53 | 0.53 |
| `logstat`, 40,000 lines | 1.00 | 0.93 | 0.78 | 0.77 |
| `chip8`, a recorded game | 0.14 | 0.12 | 0.10 | 0.09 |
| `tsidy`, the start of Tobu Tobu Girl | 0.74 | 0.70 | 0.59 | 0.56 |
| size of `tsidy` in KB | 1305 | 1277 | 1230 | 1151 |

- The lexer takes 0.05 s in Rust, so it is still about 20 times as slow. O2 has to bring most of the rest.
- `logstat` read a log of a million lines in 20 s instead of 36 s, in one run each.
- `sums` has the same instructions after part 3 and part 4, but at another address. That alone makes it 15 % slower. Smaller differences than this say nothing about one program.
- `gzip` isn't in the table, because a C library does its work.
- A build of 105,000 generated lines takes 2.3 s for debug and 2.4 s for release.

The first three programs are in `crates/bench/programs`.

**Part 2 alone was slower than a debug build.** The parameters of a block went through memory twice at every jump. This was missed at first, because only the lexer was measured, and only a few times. From now on, each part is measured with several programs and against the part before.

The loops read and write no memory any more. The rest of their time goes to the checks (O3), and to the choice of instructions: a comparison writes 0 or 1 to a register and the branch reads it, and each constant takes a register. No step of the stage covers this second part yet.

### Against Rust

Measured on 28 December 2026, after "Shorter loops". The time of the processor in seconds, best of 15 and of 8, in turns. All versions print the same, and both in Rust check for overflow.

| Program | Tsootr | Rust, the same steps | Rust with `serde_json` |
|---|---|---|---|
| `lexer`, 25 MB | 0.10 to 0.11 | 0.05 | |
| `logstat summary`, 6 MB | 0.204 | 0.049 | 0.023 |
| `logstat summary`, 50 MB | 1.737 | 0.390 | 0.178 |

[`logstat.rs`](../../../crates/bench/programs/logstat.rs) reads its input in blocks, decodes JSON key by key and sorts for each percentile, like the standard library of Tsootr. So the factor of 4 isn't explained by the design of the decoder. The rest is the machine code and smaller differences in the library, such as how it sorts. How much each of them takes wasn't measured. The version with `serde_json` is what a program in Rust would usually do. It isn't in this repository, because it needs a library.

The time of `logstat` is spread over many functions, and none takes more than 9 %. No single change would bring most of it. The difference was accepted for now on 28 December 2026.

## The order

1. [x] the flag, `target/release`, no contracts, the warning for `todo()`, and the tests three ways. (S) Built, with an optimiser that changes nothing. A mistake that was put into it on purpose was found by the blocks of the documentation and by the programs of `link`.
2. [x] slots become values. (M) Built, in `crates/opt/src/slots.rs`, with a pass that removes unused values (`dead.rs`). The lexer reads and writes its slots at 42 % fewer places. It isn't faster before part 3, because a value that is used in several blocks still lives in the frame ([measurements](#how-it-is-measured)).
3. [x] registers for a whole function. (M) Built, in `crates/cg-fast/src/regs.rs`. Four mistakes that were put into it on purpose, one for each way a register can lose its value (a call, a panic, giving way, an interrupt), were found by the programs of `link` and by the kernel in QEMU.
4. [x] structs in parts, and the measurements. (M) Built, in `crates/opt/src/parts.rs`. Four mistakes that were put into it on purpose were found, one of them only by a test that was added for it.

Each part ends with the full suite, a report, and a commit after a yes.

## Decided

On 28 December 2026:

1. **Backtraces.** A release build has the same backtraces as a debug build. This costs a larger table once O2 is done.
2. **Contracts.** `--release` with `--contracts` is an error.
3. **Registers across calls.** No register survives a call. Such registers would make loops with calls faster, but a panic, a switch between tasks and the start of a thread would have to restore them. This is measured again after O2, which removes the calls that matter most.
4. **`tsootr run` and `tsootr test`** have no `--release`. The tests three ways cover the compiler, and a program can be built and started.
