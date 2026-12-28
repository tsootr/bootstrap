# The freeze: version 0.0.1

> **Status.** Stage F of the [plan](core-self-hosting-os.md#stage-f-the-freeze). The rules were accepted on 28 December 2026.

The freeze has one purpose: the compiler in Tsootr (stage H) is written against a language that stands still, and is compared with the one in Rust for a long time. The version is 0.0.1 and not 1.0, because nobody outside has used the language yet. So the core is frozen, but the promise is smaller than that of a 1.0.

## Rules

They are in the reference, on the page [Versions and stability](https://github.com/tsootr/reference/blob/main/versions.md). One more holds for the work here: until stage H is done, additions to the core wait too, unless the compiler in Tsootr can't be written without them.

## How it is kept

1. **The tests of the rules.** An entry in `tests/rules` for a page of the core only changes together with an entry in the change log. An addition adds tests, and changes none.
2. **Copies of the examples.** `tests/frozen/0.0.1/` gets a copy of the 8 projects and the 17 single files that compile today. CI checks and runs them, with their tests. `shorty`, `tinygen` and 12 single files stay out, because they need modules that don't exist yet.
3. **When a copy fails.** The copies use the standard library, which isn't frozen. If a change of `std` breaks one, the copy is corrected in the same commit, and the change log says so under *standard library*. If a change of the core breaks one, it is *broken*.
4. **The change log** is `CHANGELOG.md` in the repository of the reference.
5. **The tag** `v0.0.1` is set in all repositories, at the versions that the submodules of `bootstrap` name.

## Before the freeze

| What | State |
|---|---|
| a guard on a name in `catch`, for errors of several types: `catch { e if … => … }` | the check refuses it (`E0003`). It is the last form without a representation. Building it later is an addition, so it doesn't hold up the freeze |
| two builds in different folders give the same program | done in S8 and tested, but the exit criterion of stage S isn't ticked |
| the limits of B8 | accepted for now. [Measured again](kernel-building-blocks.md#measured-again-after-stage-o) after stage O, and the speed accepted |
| "draft 0.1" in the README of the reference, "version 0" in the grammar | both become 0.0.1 |
| "stable API" in the README of the standard library | contradicted the rules, and is corrected |
| "no operating-system kernels" under the non-goals of the reference | was true before stage B, and is corrected |

## Steps

- [x] **F1** The page *Versions and stability*, the notes on the pages outside the core, and the contradictions above. (S)
- [x] **F2** The version `0.0.1` in the compiler, and the change log. (S)
- [x] **F3** The copies in `tests/frozen`, and their test in CI. (M)
- [x] **F4** A last look through the rules of the core for what would be hard to change later. What it finds is reviewed before the tag. (M) Found, and decided on 28 December 2026:
  - A new method of `Str` or another built-in type can reach a program whose own trait has a method with that name. It counts as an addition all the same, and the change log names it. Otherwise these types could never grow.
  - A new lint that warns is an addition. One that is an error by default comes with an edition.
  - The names of the capabilities belong to the core, and their methods don't, except for `Clock`. `Log` and `Metrics` have no methods yet, and stage H needs `Command` in `Process`.
  - The compiler accepted `bench` and `fuzz` blocks without checking them. The lint `unchecked-block` says so now.
  - Seven rules, and some entries of the tables of built-in types, described what doesn't exist yet. They are marked *planned*.
- [x] **F5** The tag, after a yes. (S) `v0.0.1` was set in all seven repositories on 28 December 2026, after CI had passed.

## Decided

On 28 December 2026:

1. The core can still be broken before 1.0, but only for a mistake that can't be corrected otherwise, after a review and with an entry in the change log. Without this promise, stage H could have to follow a moving language.
2. The marks of system code belong to the core. The functions of `std/sys` don't.
3. Calling C doesn't belong to the core: only a few libraries were tried.
