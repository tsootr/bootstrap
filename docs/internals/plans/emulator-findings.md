# What the emulator showed

The emulators of [stage G](core-self-hosting-os.md#stage-g-a-real-program-as-a-test) are the first real programs in Tsootr. This page lists what they found in the language, the compiler and the library. A mistake is corrected at once, with a test. Everything else is decided at the review of E5, or earlier when a step needs it.

## E0: CHIP-8

The [example project](https://github.com/tsootr/examples/tree/main/projects/chip8) has about 600 lines without its tests. It runs every instruction, passes the public test programs for instructions, flags, keys and the habits of the first machine, and agrees with an independent machine in Python on 4,000 random programs. It runs about 360,000 pictures per second when compiled; a game needs 60.

| | Kind | Finding | Decision |
|---|---|---|---|
| 1 | bug | `self.set(self.n)` was refused (`E0310`) when `set` changes `self`, even for a number. The reference says that plain values are copied | corrected, for fields, items and what a `subscript` lends |
| 2 | unclear message | `comptime.embed_str("…")`, a function that doesn't exist, was reported as a variant of an unknown enum | corrected: the message names the two functions |
| 3 | unclear message | `tsootr test .` said only "no tests to run". The argument is a filter for names, but `check`, `run` and `build` take a path there | corrected: the message names the filter |
| 4 | missing | A byte literal can't hold every byte: `b"\xE0"` isn't allowed. Tests write `Bytes.from([0xE0])` | corrected: `\xE0` in the literals of bytes. `b'\u{1F600}'`, which was accepted as a byte with the value 128512, is an error now |
| 5 | awkward | `self.add(self.name)` is refused when `name` is a `Str`, although copying a `Str` is cheap and happens implicitly elsewhere. A local variable helps | corrected: every type that is copied implicitly is copied there too |
| 6 | awkward | The formatter writes each number of a long table on a line of its own: 80 lines for 80 bytes. Rows of 5, as `[[Byte; 5]; 16]`, look good | corrected: a list of numbers fills its lines |
| 7 | awkward | In a call, a name can't stand for both the parameter and the variable, as it can in a struct literal: `.TooLarge(size: n, most: most)` | corrected: after a named argument, `most` is enough |

What worked well: `match` over parts of a number, errors with a message for each variant, bit operations, fixed-size arrays in a struct, tests with a table of cases, and the fake clock, with which a second of the program takes no time.
