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

## Registers and machine code

| What goes wrong | What to do | Found by |
|---|---|---|
| Each value gets one place for its whole life. What is needed after a call is then read from memory at every use, more often than in a debug build | write it to memory once, when it is made, and read it again after a call only if something uses it before the next one | the measurements |
| A register loses its value in one of four ways: a call, a panic that lands in a cleanup block, a loop that gives way to another task, an interrupt | handle each one. The third and the fourth are easy to forget: no call is visible in the code | the programs of `link` with `TSOOTR_RELEASE=1`, and `release_builds` in `boot.rs` for interrupts. Tried with a planted mistake for each |
| The parameters of a block are passed through the stack. This made loops three times as slow as in a debug build | move them all at once, from place to place. When they go round in a circle, one waits in a free register of its own kind | test `moves_in_a_row` of `cg-fast` |
| A register belongs to a value and also passes an argument, so that an argument overwrites a value that a later one reads | no value has such a register for longer than a block. `r10` passes the fourth argument of a system call, so it is loaded last | test `arguments_of_a_system_call` of `cg-fast` |
| Two values share a register because their uses don't overlap, but one is written in a block where the other one is needed | the block that defines a value also counts as one where it has its register | test `the_block_that_makes_a_value` of `cg-fast` |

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
