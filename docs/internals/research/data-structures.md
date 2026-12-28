# Review of the data structures

What the data structures of compiled programs and of the compiler cost, measured on 28 December 2026 after O2 and "better machine code".

> **Status.** Read and decided on 28 December 2026: changes 1, 2 and 3 of the [recommendations](#what-i-recommend) were built. The compiler in Rust keeps its allocator. Every candidate below was tried in a copy, or is marked as an estimate.

## The answer in short

1. **The data structures aren't the main problem.** In compiled programs, most of the distance to Rust is still in the machine code: values that go through memory, and divisions.
2. **The compiler gets about 20 % faster with another allocator**, without a change to any data structure. This is the largest gain that was found.
3. **The map can get 17 to 26 % faster** with two small changes, without a change in what it does. A compiler uses maps all the time, so this matters for stage H.
4. **Short texts inside a `Str` aren't worth it now**, although [`lir.md`](../specs/lir.md#layout-of-values) plans them.

## Compiled programs

### Common operations

Nanoseconds for each operation, best of five. The programs are `operations.tsr` and `operations.rs` in `crates/bench/programs`.

| Operation | Tsootr | Rust | |
|---|---|---|---|
| push a number, the list grows to 8 MB | 10.4 | 1.2 | 8 × |
| push a number, there is room | 7.3 | 1.2 | 6 × |
| push 100 numbers to a new list, for each | 6.1 | 2.4 | 2.5 × |
| a list of 2 numbers, made and destroyed | 14.6 | 9.0 | 1.6 × |
| a box, made and destroyed | 21.7 | 7.0 | 3 × |
| map: insert a number | 192 | 34 | 6 × |
| map: find a number | 67 | 19 | 4 × |
| map: find a name | 97 | 22 | 4 × |
| copy a text | 11.4 | 2.0 | 6 × |
| compare two names | 21 | 1.2 | 18 × |
| text of a number | 171 | 36 | 5 × |
| split a line in 8 texts | 386 | 128 | 3 × |
| remainder of a division by 10,000 | 8.0 | 1.0 | 8 × |
| 12 divisions by 10 | 91 | 7 | 13 × |

- **Divisions distort several rows.** The tests for maps, copies and names use one or two remainders to choose an item. Rust turns a division by a constant into a multiplication, and Tsootr doesn't. The text of a number of six digits needs 18 divisions, which is most of its time.
- **Requests for memory are fast.** A list of two numbers takes only 1.6 times as long as in Rust. The allocator keeps free blocks in a list for each size, and this design is good.

### How often programs ask for memory

| Program | Requests | Sizes of the blocks |
|---|---|---|
| `lexer`, `sums`, `waves` | 2 to 28 | |
| `chip8` | 1,894 | 65 % of 16 bytes |
| `tsidy` | 494,433 | all of 32 bytes |
| `logstat`, 40,000 lines | 761,374, about 19 for each line | 11 % of 32 bytes, 74 % of 64, 15 % larger |

### Sizes of types

| Type | Bytes now | With the free values of an address |
|---|---|---|
| `Str`, `Bytes`, `List<T>` | 24 | |
| `Map<K, V>` | 128 | |
| `Option<Int>` | 16 | 16 |
| `Option<Box<T>>` | 16 | 8 |
| `Option<Str>` | 32 | 24 |
| a node of a tree with two `Option<Box<Node>>`, an `Int32` and a `Byte` | 40 | 24 |

### The questions of the plan

**Does a `Str` need 24 bytes?** Yes. The owner is what makes a part of a text possible without a copy. Two of the three numbers aren't enough for that.

**Do short texts inside the 24 bytes pay off?** Not now. About 23 bytes would fit. With the 16 bytes in front of a text, those are the blocks of 32 bytes and some of those of 64. In `logstat` that is at least 11 % of the requests, and an unknown part of the 74 %. In return, every reader of a text would first ask where the text is, and moving a `Str` would change the address of its bytes. The lexer reads each byte through that address.

**How is the map with the keys of a compiler?** Correct, but slower than it has to be:

- it finds a place with a division, although the size of its table is a power of two;
- it looks up the number of an entry with a search, although this is only necessary after something was removed;
- it keeps four lists and a table, so a new entry writes to five places.

### Candidates that were tried

Nanoseconds for each operation:

| | now | A | B |
|---|---|---|---|
| map: insert a number | 194 | 144 | 126 |
| map: find a number | 70 | 54 | 51 |
| map: find a name | 98 | 81 | 74 |
| push a number, the list grows to 8 MB | 10.1 | 9.8 | 7.1 |
| push a struct of 24 bytes, the same | 22.1 | 22.3 | 11.5 |

- **A:** the map uses `&` instead of a division and searches only after a removal.
- **B:** A, and the map has no list of numbers until something is removed, and a list above 1 MB grows by moving its pages (`mremap`) instead of copying. The map of B was only for measuring: its `remove` doesn't work.

**None of the six measured programs gets faster with A or B.** They hardly use maps or lists of that size. The gain is for programs like a compiler, and there is no such program in Tsootr yet to prove it.

## The compiler

100,000 lines, debug build, about 1.8 to 2.3 s and 382 MB.

### Requests for memory

| Stage | Requests | Up to 64 bytes | Who asks most |
|---|---|---|---|
| parse and scopes | 0.1 million | 93 % | |
| types | 2.5 million | 80 % | many places, none above 6 % |
| lowering, ownership | 2.1 million | 76 % | many places, none above 9 % |
| collect | 1.6 million | 75 % | many places, none above 10 % |
| `lir` | 1.5 million | 77 % | `Cx::func`, 38 % |
| machine code | 0.8 million | 83 % | `func::compile`, 66 % |
| debug info | 0.1 million | 86 % | |

That is 8.7 million requests, or 87 for each line.

### Another allocator

| Allocator | Best of five | Memory |
|---|---|---|
| of the C library, as now | 2.00 s | 382 MB |
| free blocks in a list for each size | 1.53 s | 369 MB |

A second test never gave memory back. It wasn't faster than the C library (1.92 s against 1.80 s, measured at another time) and used 1,432 MB. So the gain comes from using blocks again quickly, not from fewer steps.

The allocator of compiled programs already works this way. **The compiler in Tsootr gets this without any work.**

### The questions of the plan

**Many small lists or one shared list?** The gain is smaller than expected. The allocator above saves about 0.4 s for 8.7 million requests, so one request costs around 50 ns with its `free`. If `func::compile` kept its lists from one function to the next, that would save up to 0.5 million of them: an estimate of 0.02 s, or 1 %. With the better allocator it would be less.

**`Vec<bool>` or sets of bits?** Not worth a change for speed. 38 places use `Vec<bool>`, most of them once for each function.

**Which structures are large?** An instruction of LIR has 48 bytes, an operation of SIR 64, a place in the source 32, and a type 4. A type is a number in a table, which is what the compiler in Tsootr needs too.

**What works in Tsootr, without stored borrows?** Numbers of places in a list, as `sir`, `lir` and the table of types already use. They need no change. Trees with `Box`, such as `Pat` in `types`, work too, but cost a request for each node and a copy of the whole tree for `clone`.

## What I recommend

| | Change | Gain | Risk |
|---|---|---|---|
| 1 | division by a constant becomes a multiplication, in the optimiser | up to 13 × for such a division; text of a number, times and dates, hashes | small: tests can compare with a real division for all limits |
| 2 | the map: `&` instead of a division, a search only after a removal | 17 to 26 % for maps | small: only `std/prelude/map.tsr`. The order of entries stays the same |
| 3 | lists above 1 MB grow by moving their pages | up to 2 × for large lists | small, but not for kernels, which have no `mremap` |
| 4 | an allocator with lists for each size in the compiler | about 20 % of the build time | needs `unsafe`, which the workspace forbids, or a dependency, of which there are none |
| 5 | an `Option` of an address needs no tag | trees up to 40 % smaller | medium: layout, `match`, constants, debugger and the interface to C |

**In this order: 1, 2, 3.** They belong to `std` and the optimiser, and stage H gains from all of them.

**4 is left out.** It gives up a rule of the workspace, and stage H replaces the compiler in Rust.

**5 can wait until H1**, when the first trees in Tsootr show how much it matters. It changes debug builds too.

**Leave out:** short texts inside a `Str`, shared lists for arguments, and sets of bits.

The rest of the distance to Rust is in the machine code: values that stay in registers across calls and in loops. That is the next question for the optimiser, and it is larger than everything on this page.

## What was built

Changes 1 to 3 are built. Nanoseconds for each operation, each number from one series on 28 December 2026:

| Operation | before | with 1 | with 1, 2 and 3 |
|---|---|---|---|
| text of a number | 183 | 58 | 59 |
| map: insert a number | 217 | 187 | 140 |
| map: find a number | 79 | 49 | 29 |
| map: find a name | 105 | 68 | 54 |
| push a number, the list grows to 8 MB | 10.4 | 10.7 | 8.2 |
| push a struct of 24 bytes, the same | 23 | 23 | 13 |

`lexer` takes 0.24 s instead of 0.34. The other measured programs hardly change. How the division works is in [the plan of the optimiser](../plans/optimiser.md#divisions-by-a-constant).

## What wasn't measured

- **Time by function.** The profiler `perf` isn't allowed on this computer. The table shows who asks for memory, and not who takes the time.
- **A compiler in Tsootr.** The gain of the map there is an expectation.
- **The search after a removal.** All maps in the tests only grow.
- The computer wasn't quiet all the time. Differences below 10 % say nothing here.
