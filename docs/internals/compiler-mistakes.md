# Mistakes of the compiler

A corrected mistake gets a test. That test finds the same mistake again, but not the next one of its kind. So this page asks one more question about each mistake: **which check should have found it earlier?**

A row is finished when its last column names a new check, a new kind of test, or the reason why neither is worth its cost. Before that, similar places in the compiler are tried as well.

The page starts on 27 December 2026. Earlier mistakes are in the history of the repository, and those that the emulators showed are in [What the emulator showed](plans/emulator-findings.md).

| | Mistake | Stage | Found by | Should have been found by | What changed |
|---|---|---|---|---|---|
| 1 | A function that fails with `A, B`, used as a `fn(…) fails Error, A`, passed on a wrong error value | lowering to SIR | random programs | the check of SIR, which recognised it but ran only in some tests | A debug build of the compiler always checks SIR and LIR. The check also refuses a set of errors inside a `dyn` |
| 2 | `f(comptime comptime 6 - 2)` stopped the compiler when `f` uses the number as a length | types | random programs | a test with `comptime` inside `comptime` | A test of the rule. Lengths, defaults, lists and negative numbers were tried: all right |
| 3 | `x is some((a, a))` was accepted outside a condition | types | random programs | the tests of the rule, which had `match`, `for` and closures but no `is` | One test goes through 19 forms that declare names. Only those with an `is` outside a condition were wrong |
| 4 | In `p?.add([n(3)][0])`, the path for `none` destroyed a temporary value that only the other path makes | lowering to SIR | random programs | the check of SIR, as for 1 | As for 1, and a program with a temporary value in each form that may skip a part of itself. The other forms were right |
| 5 | A failed `require` was a call that gives `()`, although it never returns. No test showed a wrong behaviour | lowering to SIR | the check of SIR, on the first day it always ran | the same check: no test ran it on code in a `test` | As for 1 |
| 6 | The check of SIR refused `p.d + p.d` when `p.d` has an associated type that a bound says is `Int` | check of SIR | as for 5 | the same check, as for 5 | The check treats such a type here as everywhere else: it doesn't compare it |
| 7 | The type of `val A = [0; comptime 3 - 1]` kept a length without a value. `{A:?}` showed an internal form, and the program couldn't be compiled | types | the search for places similar to 2 | the tests of lengths, which had `comptime` only inside functions | A test of the rule with constants of several types |
| 8 | `return;` in a `subscript` that lends an `Option` returned `some(())` instead of `()`. No test showed a wrong behaviour | lowering to SIR | random programs, through the check that now always runs | the same check: no program had such a `return` | A program with it. `try` on an `Option` in a `subscript` was tried as well: right |
| 9 | Where a panic enters a cleanup block, the code set `rsp` to `rbp`, and then below the variables with a second instruction. A signal or an interrupt between the two overwrote the variables of the function | code generator | a trial in QEMU with a trap after every instruction | no test had a signal at a chosen instruction | One instruction does both. A test looks for the two in the code of a program. A scan of a whole program found no other place that uses memory below `rsp` |
| 10 | A value that can be one of several errors became an `Error` in one step, as in `val o: Error = e;`. SIR doesn't allow that: each type of the set needs its own way. Release compilers don't check it, and their programs were right | lowering to SIR | random programs, through the check of SIR | the same check: tests had such sets only in `catch e` and lent to a function | Both ways share their code. A program with sets as arguments, results, variables and items |
| 11 | The pattern `1..`, without an end, was accepted. The grammar requires both ends | parser | writing the registry of rules | the tests of the grammar, which had no range in a pattern without its end | An error, `E0002`, with a test for `..` and `..=` |
| 12 | `A = -2` gave a variant the number 2. The parser took any expression, and the first whole number in it counted: `1 + 2` was 1, and a constant was ignored | parser and types | writing the registry of rules | the tests of the rule, which had only `Low = 1` | A number with or without a minus, and an error for anything else. A test of the parser and one of the numbers. The tests of R0521 run such an enum |
| 13 | `println(if c { 1 } else { panic("a") })` was refused: the type `Never` of the call decided the type parameter before the other branch could | types | writing the registry of rules | the tests of `Never`, which had a known type around the `if` | `Never` decides a type only when nothing else does. A test with `if`, `match`, a list and a call that only panics |
| 14 | `-b` was accepted for a `UInt8`, which has no `Neg`, and panicked | types | writing the registry of rules | the tests of the operators, which had no operator that a built-in type lacks | `-x` asks for `Neg` for every type. A test with variables, closures and literals. The tests of R2215 have other operators that a type lacks |

## What the table shows

- **Five of the fourteen were wrong SIR** (1, 4, 5, 8, 10), and one was a mistake of the check itself (6). The check existed, but ran in too few places.
- **Eight were gaps in tests** (2, 3, 7, 10, 11, 12, 13, 14) that had one form of a rule and not the others. When a rule holds for several forms, its test goes through all of them.
