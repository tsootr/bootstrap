# Notes for the compiler in Tsootr

[Stage H](plans/core-self-hosting-os.md#stage-h-the-compiler-in-tsootr) writes this compiler again, in Tsootr. This page has what is easy to get wrong, so that it isn't learned twice: traps in the design, and rules that no type and no check enforces.

- **Each part H1 to H7 starts by reading its section here.** Each step of stage O ends by adding to it.
- An entry says what goes wrong, what to do instead, and which test finds it. "No test" means that one is still missing: the new compiler needs it too.
- Mistakes that were in the compiler and were corrected are in [Mistakes of the compiler](compiler-mistakes.md). What real programs showed about the language is in [What the emulator showed](plans/emulator-findings.md) and in the [trial of the memory model](specs/memory-model-trial.md). They aren't repeated here.

## Read these first

| Part | Where |
|---|---|
| H1, H2: `base`, `syntax`, `fmt` | the [trial of the memory model](specs/memory-model-trial.md): which ownership errors three programs ran into, and what helped. None of them has a syntax tree, so H1 is the first trial of one |
| H4: `types` | mistakes 2, 3, 6 and 7 of the compiler. When a rule holds for several forms, its test goes through all of them |
| H5: `sir`, `ownck` | mistakes 1, 4, 5 and 8. The checks of SIR and LIR run in every debug build of the compiler, from the first day |
| H6: `lir`, `cg-fast`, `link` | mistake 9, and the sections below |

## LIR

| What goes wrong | What to do | Found by |
|---|---|---|
| A block that `else`, `exit` or `unwind` names gets parameters, but nothing can pass them | give each such way a small block of its own, which ends with a `goto` | `lir::verify`; test `exits_with_other_values` of `opt` |
| A pass adds or removes instructions, and the places in the source, which count instructions, name others | change a block only through `retain` and `replace` of `opt`, which move the places | tests `places` and `places_of_copies` of `opt` |
| Atomic and volatile reads look like any other read. A pass removes one, or uses an earlier one again, and a loop that waits for another thread never ends | they are an instruction of their own, `load now`, from the start | reading, before the pass was written; test `reads_without_a_use` of `opt` |

## The optimiser

| What goes wrong | What to do | Found by |
|---|---|---|
| A slot is split although a copy names only half a field | leave such a slot in memory | test `half_a_field` of `opt`, added after a planted mistake that no test found |
| The copy of a struct also copies the space between its fields, and fields that nobody reads | note for each part whether something writes it and something reads it | test `a_pair` of `opt` |
| An access through the address of a slot keeps the slot in memory, so a function that became part of its caller gains little | replace a known address by its slot | tests `a_result_in_memory` and `an_address_in_a_variable` of `opt` |
| A cleanup block that was copied into the caller ends by asking the runtime for the next frame. The runtime steps over the cleanup block of the caller | jump to that block instead | test `calls_in_a_copy` of `opt` |
| A function that asks for its own frame, or reports a broken contract, becomes part of its caller. Such a report counts frames, and blames the wrong place | such functions stay calls | test `frames_that_stay` of `opt` |
| A call in a copied function stands for two calls, but a backtrace shows one line | the line names the next one. Everything that reads the length of a line has to leave out the two highest bits: the runtime, that of a kernel, and `PanicReport.lines` in `std/sys` | tests `calls_in_a_copy` of `opt` and `panics_in_copies` of `link` |
| A function with a cleanup block becomes part of one with a scope. When the scope is stopped, the runtime finds the frame of the scope too early | it stays a call | test `frames_that_stay` of `opt` |
| A function that looks at the limit of the stack becomes part of one that doesn't, which has only the room below the limit | it stays a call | test `calls_that_stay` of `opt` |
| A loop of the runtime becomes part of a function that looks at the limit. There it can give way to another task, while it holds a lock | it stays a call | test `calls_that_stay` of `opt` |
| A page fault in a kernel reports the calls that lead to it. A function that became part of its caller is missing there | in a kernel, a function that reads or writes through an address stays a call | tests `release_builds` of the kernel and `a_function_that_can_fault` of `opt` |
| A block is joined with the only `goto` that leads to it, although an `exit` leads there too | count every way, not only those at the end of a block | test `blocks_that_stay` of `opt` |
| The code that makes the text of a panic becomes part of a small function such as `index`. Then `index` is too large to become a part of its callers, and every byte of a text costs a call | nothing is copied into a block that always ends in a panic, also when the panic is in a function that never returns | the machine code of the lexer, and the test `code_for_a_panic` of `opt` |
| Something is added to the first block. A debugger takes its end for the start of the body, and shows the line of the declaration for all of it | the first block has only the parameters | test `a_release_build` of the debugger |
| Two constants are compared with all 64 bits, although their kind has fewer. The upper bits can be anything | cut both to the size of the kind, with the sign that the comparison has | test `known_comparisons` of `opt` |
| A jump leaves out a block, but something later uses a value of that block, or a debugger finds a variable by it | leave out only blocks whose values nothing else uses | tests `an_answer_that_stays` of `opt` |
| Blocks lead to each other in a circle, and a jump that follows them never ends | follow only a few | test `a_circle` of `opt` |
| A comparison of two known floats is answered with their bits, which have another order | leave floats alone | test `floats_that_are_compared` of `opt` |
| A condition is used in a block that another way leads to as well. There it doesn't have to hold | use it only where every way comes from it. An instruction that can leave a block splits it into two places | test `limits_of_random_functions` of `opt` |
| `a < b` without a sign says nothing about the numbers with a sign, unless both are at least 0 | keep the sign with each condition | the same test |
| The limits of a variable of a loop move by 1 each round, and the search never ends | after a few moves, the limit is that of the kind | the same test |
| A comparison is almost right, and tests made by hand don't ask for the one number where it is wrong | run small random functions with every input, before and after the pass, and compare every value with its limits | planted mistakes: this found all but one, for which no function with another result is known |

## Registers and machine code

| What goes wrong | What to do | Found by |
|---|---|---|
| Each value gets one place for its whole life. What is needed after a call is then read from memory at every use, more often than in a debug build | write it to memory once, when it is made, and read it again after a call only if something uses it before the next one | the measurements |
| A register loses its value in one of four ways: a call, a panic that lands in a cleanup block, a loop that gives way to another task, an interrupt | handle each one. The third and the fourth are easy to forget: no call is visible in the code | the programs of `link` with `TSOOTR_RELEASE=1`, and `release_builds` in `boot.rs` for interrupts. Tried with a planted mistake for each |
| The parameters of a block are passed through the stack. This made loops three times as slow as in a debug build | move them all at once, from place to place. When they go round in a circle, one waits in a free register of its own kind | test `moves_in_a_row` of `cg-fast` |
| A register belongs to a value and also passes an argument, so that an argument overwrites a value that a later one reads | no value has such a register for longer than a block. `r10` passes the fourth argument of a system call, so it is loaded last | test `arguments_of_a_system_call` of `cg-fast` |
| Two values share a register because their uses don't overlap, but one is written in a block where the other one is needed | the block that defines a value also counts as one where it has its register | test `the_block_that_makes_a_value` of `cg-fast` |
| A comparison leaves its result in the flags, and something between it and the branch changes them. Even making the constant 0 does, because that is an `xor` | only a comparison right before the branch, whose result nothing else uses | test `a_comparison_and_its_branch` of `cg-fast` |
| The operands of a comparison are exchanged, so that the constant is the second one | "less" becomes "greater", and not "greater or equal" | tests `a_comparison_with_a_constant` of `cg-fast` and `constants_at_the_limits` of `link` |
| A constant is a part of an instruction, which extends its sign: 200 in one byte is -56, and 4294967295 doesn't fit in an instruction on 8 bytes | look at the size of the instruction, not only at the number | test `constants_at_the_limits` of `link` |
| An argument goes to a register that still holds another argument | all arguments move at the same time, like the parameters of a block. The address of the function is one of the moves | program `arguments_in_a_circle` of `link` |
| A circle of floats waits in `xmm0`, which passes the first float | floats go through the frame before a call, or wait somewhere else | reading; no test, because floats don't move directly |
| Before a call, only what is needed later is written to the frame. A value that the call uses twice counts twice | compare the uses that are left with those of the call | program `arguments_in_a_circle` of `link` |
| A division by a constant becomes a product, and a few quotients are wrong | the constant is a little too large, and there is a limit for how much. Test the multiples of each divisor and the numbers next to them, up to the largest one | test `quotients` of `cg-fast`, and `divisions_by_constants` of `link` |
| A division rounds towards 0, and a shift rounds down | add something to a number below 0 first, or 1 to the result | test `divisions_by_constants` of `link` |
| All results of floats go through one register, and a loop over them is a third slower | compute in the register of the result, unless it still holds the right side: `x - y` can get the register of `y` | measuring `waves`; test program `floats_in_place` |
| Fewer instructions aren't always faster: whole numbers with a check, computed in place, made `sums` 14 % slower | measure each change alone, with several programs in turns | measuring; no test |

## Runtime and library

| What goes wrong | What to do | Found by |
|---|---|---|
| The pages of a list move to another address (`mremap`), but a kernel has no system for that, and with `--sys-check` the old block has to wait | each function that asks the system for memory needs a version for kernels and one for the checker | tests `memory_from_the_program` of `bare.rs` and `lists_that_grow` of `memory.rs` |
| A map takes the number of an entry for its place. This is only right until something was removed | search for the place from the first removal on, until the table is made again | the programs of `link` |

## Tests

| What goes wrong | What to do |
|---|---|
| All tests pass, but none reaches the new code | plant one mistake for each rule of a new pass. If no test finds one, add a test first |
| A test writes over the file of a program that still runs: "Text file busy" in CI, never here | remove the file, and write a new one |
| Two builds are compared although something may differ, such as the depth of a recursion | leave out exactly that number, and not the whole test |

## Measuring

1. Measure several programs of different kinds. After part 2 of O1 only the lexer was measured, and nobody noticed that loops without calls had become three times as slow.
2. Compare with a debug build **and** with the step before, built from its commit.
3. Run the versions in turns, at least four times, and take the best. Nothing else runs meanwhile.
4. The same instructions at another address took up to 35 % longer. A smaller difference in one program says nothing.
5. Read the machine code of a loop before explaining a number, and after a step that should have changed it. After O2 a call was left in the hottest loop of the lexer, and the numbers looked good anyway.
6. A test with a limit of time fails when the computer has too much to do. `cancelled_calls` of `link` did so while three suites ran at once. Compare with the version before, in turns, under the same load.
7. `profile.py` follows 700 instructions from each of 40 places, so one long loop there counts far too much: it gave the allocator 41 % of `logstat`, and a copy 20 % of `chip8`. Use it only for the kinds of instructions. Several hundred single samples over many runs gave 3 % for both.
