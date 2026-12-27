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

## E1: the processor of the Game Boy

[Tsidy](https://github.com/tsootr/tsidy) has a repository of its own. Its processor agrees with 500,000 public tests of single instructions, also about every access to the memory. It passes Blargg's tests for instructions and timing, and 51 of the 75 tests of Mooneye; the others need later steps, or are for other models. The machine runs over five times as fast as a Game Boy.

The compiler made no mistake in this step. What was found:

| | Kind | Finding | Decision |
|---|---|---|---|
| 8 | unclear message | A pattern for a struct with positional fields, `Cycle(a, b, c)`, is refused with "this pattern matches a variant `Cycle`, not `Cycle`" | corrected, together with 9 |
| 9 | missing | There is no such pattern: the grammar has only variants there. `.0`, `.1` and a tuple help | corrected: `Rgb(r, _, b)` and `Rgb(0, ..)` are patterns, wherever a pattern is allowed |
| 10 | unclear message | The lint `unnamed-literal-arg` suggests `half: half`, where `half` is enough since finding 7 | corrected |
| 11 | slow | `[9, 3, 5, 7][n]` makes a list on the heap each time. In the timer, that took almost two thirds of the time of the whole machine. A constant array helps | corrected: indexing a list literal makes no list |
| 12 | slow | `json.decode` reads about 2.4 MB in a second | improved to about 4 MB (all files in 40 s instead of 68 s): numbers and keys are read with less work, and texts are compared eight bytes at a time. The rest is in many small calls, which need the optimised build (`--release`) |
| 13 | missing | `MemFs.with_files` takes only text, not `Bytes`. `fs.write` helps | corrected |
| 14 | unclear message | Two programs of a package in one folder: "`main` is declared twice". Nothing says that each needs a folder of its own | corrected: the message says so |

## E2: the picture of the Game Boy

The screen of [Tsidy](https://github.com/tsootr/tsidy) draws the background, the window and the objects.

| Test programs | Result |
|---|---|
| `dmg-acid2`, a test picture | equal in all 23,040 points |
| Mooneye, `acceptance/ppu`: the timing of the screen | 12 of 12 |
| Mooneye, `acceptance`, in total | 63 of 75, 51 before |
| Blargg | 18 of 18, with `halt_bug`, which only writes to the screen |

A compiled Tsidy draws about 285 pictures in a second. The Game Boy draws 60.

The compiler made no mistake in this step. What was found:

| | Kind | Finding | Decision |
|---|---|---|---|
| 15 | unclear message | `val wants = fn(bit: Int) => self.wanted >> bit & 1 == 1;` reads one byte, but a closure in a variable owns what it uses. The help says to write `self.copy()`, which copies the whole screen. It could say to put the field into a variable first | corrected: the help says to write `val wanted = self.wanted;` before the closure |
| 16 | unclear message | `BytesBuilder` has `write_byte`, but `put_u16_le` for larger numbers. The error for `write_u8` or `push` suggests no other name | corrected: the help proposes `write_byte` |

## E3: window and keys

Tsidy has a command `play`. The window comes from a package of its own, `sdl`, which calls the C library SDL3 without any C code: 23 functions, and memory of C whose bytes SDL itself copies. Tests use a fake screen and a fake clock, so that they need no computer screen. With both, a test plays a game with exact times.

The first try ran at 22 pictures in a second instead of 60. The reason wasn't in Tsidy:

| | Kind | Finding | Decision |
|---|---|---|---|
| 17 | slow | In a compiled program, each `write` of a `BytesBuilder` and each `push_str` copied everything that was there already. `append` shared the text for a moment, and so it always looked shared | corrected: Tsidy needs about 6 ms for a picture instead of 36, and 80,000 writes take 5 ms instead of 480 |
| 18 | slow | `text += part` was compiled as `text = text + part`, with a new copy each time, although the page about `Str` says that it is the same as `push_str` | corrected for `Str` and `Bytes`: 80,000 additions take 5 ms instead of 186 |
| 19 | slow | `remove` of a `Map` or a `Set` made the whole table again for each key | corrected: 4,000 removals take 6 ms instead of 2,400 |
| 20 | unclear message | `const MAX: Int = 1;` gave only "expected an item", and pointed at the line before | corrected: the message says to write `val` |
| 21 | unclear message | When `expect_err` gets a value without `Debug`, the report didn't say that the call had succeeded | corrected: it names the type of the value |
| 22 | bug | A function that uses a constant couldn't run when it had already run inside `comptime`: "the value of `TWO` isn't loaded". Random programs found it after the change of 19 | corrected |

Findings 17 to 19 weren't seen before because the interpreter doesn't have them, and no test measured how the time grows with the size. There is one now.

## E4: sound and larger games

Tsidy plays the four sound channels, runs the common cartridges and keeps saved games. The package `sdl` has sound, too, with a fake speaker for tests.

| Test programs | Result |
|---|---|
| Blargg, `dmg_sound` | 12 of 12 |
| Mooneye, `emulator-only`: the chips MBC1, MBC2 and MBC5 | 28 of 28 |
| Mooneye, `acceptance` | 65 of 75, 63 before. Nine of the others are for other models |

With the sound, `play` still shows 59.8 pictures in a second, and 80 to 100 thousandths of a second of sound wait for the speaker.

| | Kind | Finding | Decision |
|---|---|---|---|
| 23 | unclear message | For `self.clock is some(mut c)`, the help said to write `self.clock.copy()`. Then only the copy changes. In a `match`, the proposed edit even replaced the whole arm | corrected: the help says to write `&self.clock`, and the edit does it |
| 24 | unclear message | `Sdl.open(…)`, where two traits have `open`, gave a second error that there is no `open` | corrected: only the first one is left |
| 25 | missing | `clamp` for `Float` and `Float32` is on the page, but wasn't in the library | corrected |
| 26 | bug | `clamp` doesn't panic when the lower limit is above the upper one, although the page says so | corrected |
| 27 | awkward | A closure given to a method of an iterator can't use a borrowed list: `(1..xs.len()).filter(fn(i) => xs[i] > 0)` needs `xs.copy()`. The iterator keeps the closure, so this follows from the rules. The same call on a list works | a loop helps; a question about the language, for the review after E5 |

## E5: a game from start to end

The game is [Tobu Tobu Girl](https://github.com/SimonLarsen/tobutobugirl) by Tangram Games: free, for the first Game Boy, with music, saved scores and an ending. Tsidy plays it from the first logo to the ending after its third level, in about three and a half minutes. A fourth level, a bonus that opens after the ending, wasn't won. The keys are in a recording, `tests/tobu` in [Tsidy](https://github.com/tsootr/tsidy), so that the game is a test, and anyone can watch it.

A small program in Tsootr found the keys. It uses Tsidy as a package, copies the whole machine, tries random keys on 24 copies at a time in a `parallel for`, and goes on with the best. It kept about nine processor cores busy for almost half an hour, and nothing went wrong in the compiled program.

For new users there is a first game, `examples/apples` in [sdl](https://github.com/tsootr/sdl): apples that fall, a basket, a window and three tests, in about 100 lines.

| | Kind | Finding | Decision |
|---|---|---|---|
| 28 | missing | `tsootr new`, with which the book begins, didn't exist | corrected: it makes a program, or a library with `--lib`. `--service` comes later |

## What Tsootr learned

The emulators, the package for windows and the first game found 28 points:

| Kind | Number | Corrected |
|---|---|---|
| bug | 3 | 3 |
| missing | 5 | 5 |
| slow | 5 | 4, and `json.decode` in part |
| unclear message | 11 | 11 |
| awkward | 4 | 3 |

**What worked well**
- The compiler generated no wrong code for Tsidy. The three bugs were a correct program that was refused (1), a constant that couldn't be found (22), and a check that the library didn't make (26).
- Capabilities. The machine is plain computation, so the same keys always give the same game. Tests play whole games with a fake screen, a fake speaker and a fake clock.
- Values. A copy of the whole machine is one word, `.copy()`, and no part of it is shared by mistake. That made the search for the keys possible.
- C without C code. The package `sdl` calls 28 C functions and no line of C.

**What was hard**
- To change a value inside an `Option` or a list: `if &self.x is some(mut c)` is easy to forget (23).
- Speed is only visible in compiled programs with much data. Three of the five slow points were in code whose tests all passed (17 to 19).
- Messages. Almost half of the points are errors that were right, but didn't say what to do.

**Open questions for the review**
1. Closures in a chain of iterators can't use a borrowed list (27). Should a chain that is consumed in place be allowed to borrow?
2. The optimised build, `--release`, comes with the compiler in Tsootr. Without it, Tsidy needs about 7 of the 16.7 ms of a picture. Is that enough until then?
3. The pages show commands that don't exist yet, such as `tsootr watch`, `tsootr bench` and `tsootr new --service`. The reference marks many missing parts as *planned*, but not these. Should they be marked there, and in the book?
