# Doc tests: checking the examples in documentation

The code examples in the documentation are tested like code. `tsootr test --docs` compiles every example block of the Markdown pages it is given, runs the ones meant to run, and compares what they print with the `// Output:` lines written under them. An example that no longer compiles, or that prints something else, fails the build, so the documentation can't drift from the language.

The same rules apply to code blocks inside `///` doc comments in source files ([11](https://github.com/tsootr/book/blob/main/11-testing.md#doc-tests)), with the item the comment documents as the page.

## Running

```console
$ tsootr test --docs                 # every .md file under docs/ and examples/
$ tsootr test --docs docs/book       # one folder
$ tsootr test --docs lang/docs/std/json.md
$ tsootr test --docs src/slug.tsr    # the doc comments of a source file
```

The command prints a line for each page, and then what is wrong with each block that fails, with its line on the page. A fixture with errors is reported by itself, and so are the tests of a page's project. The exit code is 0 when everything passes, 1 when something fails, and 2 when the blocks couldn't be checked, for example because a path doesn't exist. `--json` prints one object per block instead ([cli](https://github.com/tsootr/reference/blob/main/cli.md#tsootr-test-flags)).

A block that uses code of its page that has errors fails too, and the report says so.

`tsootr ci` runs `tsootr test --docs` on the project's own documentation.

## Block kinds

The info string after ` ``` ` says what is checked:

| Info string | Compiled | Run | Passes when |
|---|---|---|---|
| `tsootr` | yes | yes | it compiles, runs without panicking or failing, and prints exactly its `// Output:` lines; its tests, if any, pass |
| `tsootr no_run` | yes | no | it compiles. For code that needs a network, a database, a GPU or time: servers, clients, long-running loops |
| `tsootr compile_fail E0301` | yes | no | it fails to compile, and one of the errors has the given code. Several codes can be listed |
| `tsootr fragment` | no | no | always. For signatures, syntax shapes and partial code with `…` |
| `tsootr file=src/links/store.tsr`, or another language with `file=` | with its project | with the project's tests | its lines appear unchanged in that file of the page's project ([below](#blocks-taken-from-a-project)) |
| any other language (`toml`, `console`, `text`, `ebnf`, …) | no | no | always |

A block without `// Output:` lines that prints nothing passes when it runs without failing. A block that prints and has no `// Output:` fails: printed output must be shown to the reader.

## How a page is compiled

The blocks of one page are compiled together, so an example can use what an earlier example on the page declared, as a reader expects.

1. **Page module.** The *items* (`struct`, `variant`, `trait`, `impl`, `fn`, `type`, `test`, `contract`, …) of every `tsootr`, `tsootr no_run` block of a page form one module, in page order. The `test` items of a `tsootr` block are run as part of the page's doc test, as `tsootr test` runs them ([11](https://github.com/tsootr/book/blob/main/11-testing.md)); those of a `no_run` block are only compiled. An import of one block is visible in every block of the page. A block that imports or declares the same name itself uses its own.
2. **`val` at the top of a block.** A top-level `val` is an item of the page module when an item of the page (a function, a type, another such `val`) refers to it, as `POLY` in a table built at compile time. The names that the item declares itself, such as its parameters, don't count. Otherwise it is a statement of its block, so two blocks can each declare their own `val total`. `mut` is always a statement: module-level items are `val` only. Its name may have the style of a constant or of a variable.
3. **Block statements.** The statements of a block that aren't items become the body of a function `fn block_N() -> () fails Error` of the page module, which holds `Std` ([12](https://github.com/tsootr/book/blob/main/12-capabilities.md#standard-capabilities)). `try` therefore works at the top level of an example. A `tsootr` block's function is called; a `tsootr no_run` block's function is only compiled.
4. **Complete programs.** A block that declares `fn main` is a complete program: it is compiled as its own module, made of the page module's items and the block's own items, and its `main` is run. Several complete programs on one page therefore don't clash with each other.
5. **`compile_fail` blocks** are compiled as a separate module that sees the page module's items, so the error is the one the example shows and not a missing name.
   When such a block imports a module of its own package, as in `import ~/users.{User};`, the page module takes that path: the page's items are the module `~/users`, and the block is in the root module. This is how a page shows what *another* module can't do. The package of a page is named `myapp`.
6. **Fixtures.** If `fixtures/<page>.tsr` exists next to the page (`docs/book/fixtures/06-memory.tsr` for `docs/book/06-memory.md`), its items are added to the page module, and its `fn setup() -> () fails Error` runs before the blocks. Fixtures declare the types and values that examples assume without showing (a `User` type, a `db` handle), so the examples stay short.
7. **Hidden lines.** A line of a block that starts with `# ` (or is exactly `#`) is compiled without the `# ` and not shown by `tsootr doc`. Use it for one or two lines of setup specific to a block. On GitHub and in plain Markdown viewers the line is visible, so prefer fixtures for anything longer.

Two blocks of one page may not declare the same item name, unless one of them is a complete program. The doc test reports the clash with both line numbers.

An import that nothing on the page uses is not an error in a doc test: a page's import block lists everything a module offers, and its examples use only part of it.

In a doc comment, the page module is the module of the source file, with the rest of its package. A source file outside any package is the page module by itself.

## Blocks taken from a project

The project chapters of the book ([20](https://github.com/tsootr/book/blob/main/20-project-link-shortener.md), [21](https://github.com/tsootr/book/blob/main/21-project-log-analyzer.md), [22](https://github.com/tsootr/book/blob/main/22-project-text-generation.md)) walk through a complete project kept in `examples/projects/`, showing one part of a file at a time. Such a page names its project once, in an HTML comment that Markdown viewers don't show:

```text
<!-- project: examples/projects/shorty -->
```

1. A block whose info string has `file=<path>` shows part of that file of the project. It can be in any language: ` ```tsootr file=src/links/store.tsr `, ` ```sql file=migrations/0001_create_links.sql `, ` ```toml file=tsootr.toml `. It passes when its lines appear in the file consecutively and unchanged.
2. A line that is exactly `// …` stands for lines left out. The parts it separates appear in the file in that order.
3. These blocks aren't compiled on their own, and they aren't part of the page module: the project is compiled instead. `tsootr test --docs` runs `tsootr test` in the project's directory once for the page, so the code the chapter shows is compiled, and its tests run.
4. `tsootr doc` shows the file's path above the block instead of the info string.

Other blocks of a project chapter (shell sessions, output) follow the ordinary rules.

## The environment of a run

Examples are run as tests, with reproducible capabilities:

| Capability | In a doc test |
|---|---|
| `Stdio` | `CaptureStdio`: captured and compared with `// Output:`; standard input is empty |
| `Clock` | `FakeClock` starting at `2026-01-01T00:00:00Z`. `sleep` takes no real time: a sleeping task resumes when every other task is waiting, and the clock then jumps to its wake-up time. Tasks that sleep therefore print in a fixed order |
| `Rand` | `SeededRand.new(0)` |
| `Fs` | `MemFs.new()`: an empty in-memory file system, so examples can create and read files |
| `Env` | an empty `MapEnv` |
| `Gpu` | `CpuGpu.new()`: kernels run on the CPU, with race checks ([gpu](https://github.com/tsootr/lang/blob/main/docs/std/gpu.md)) |
| `Net`, `Process` | unavailable: a call fails with an error naming the capability. Examples that need them are `no_run`, or provide a fake with `using` |
| `Log`, `Metrics` | discarded |

The fakes are those of [std/testing](https://github.com/tsootr/lang/blob/main/docs/std/testing.md#fakes).

Each block runs in a fresh environment, after the page's fixture `setup`.

A block has a budget of steps, so an example that never ends fails. `expect_snapshot` holds in a doc test, and stores nothing: a snapshot belongs to a file of a package.

## Output lines

- `// Output: text` after the last statement gives the whole output when it is one line.
- For several lines, write one `// Output:` line followed by `// ` lines, one per printed line:

```tsootr fragment
println("a");
println("b");
// Output:
// a
// b
```

- A comment `// Output:` placed after a statement, on the same line (`println(x) // Output: 3`), is not used; output is always written at the end of the block.
- Trailing spaces are ignored.

## Tests for the rules

The reference states the language in numbered rules. Each rule has a test, or a reason why it has none. The tests are in `tests/rules/`, on a page with the same name as the page of the reference. They use the block kinds above.

````text
## Moves

### 2. A use that needs ownership and is not the last use of the variable is an error … `9c1f03ab`

```tsootr compile_fail E0302
…
```
````

1. An entry is found by the heading of its section and the number of its rule. The word at the end of its heading is made from the text of the rule, without the targets of its links.
2. A rule without an entry, an entry without a rule, and an entry whose word doesn't fit the text fail the tests of the compiler. Who changes a rule has to look at its tests, and then writes the new word.
3. The blocks of an entry are compiled together, as those of a page are. Other entries don't see them.
4. A block that runs is also run as machine code, and must give the same result.
5. In place of blocks, an entry can have one of these lines:
   - `` Tested by `name` in `bootstrap/crates/…/file.rs`. `` names a test function in the repository `bootstrap`, for what a block can't show, such as the output of a command.
   - `Planned: …` says that the rule isn't built yet, and what it waits for.
   - `Not testable: …` says why no test can show it, such as a definition.
   - `No test yet.` is counted as open.
6. `cargo run -p corpus -- --rules` adds an entry for each new rule, and counts the rules of each kind.

[Kernels](https://github.com/tsootr/reference/blob/main/kernels.md) have no entries until the GPU is supported.

## Links

`cargo run -p corpus --bin tsootr-corpus`, and the tests of the compiler, look up the links of every page and source file:

1. A relative link on a page stays in its repository, and names a file that exists.
2. An address such as `https://github.com/tsootr/reference/blob/main/memory.md#moves` names a file that exists in the checkout of that repository. The network isn't needed.
3. A heading after `#` exists on the page.

Code blocks and stored results aren't searched for relative links.

## What `tsootr doc` shows

- Hidden lines are removed.
- The info string is replaced by a small label: "does not compile" for `compile_fail`, "not run" for `no_run`, and nothing for `tsootr` and `fragment`.
- Each `tsootr` block gets a "Run" button in the HTML output, which opens the example in the online playground with its hidden lines and fixture.

## Design rationale

- **Every example is checked, or marked as not checked.** Readers copy examples. An example that silently stopped compiling teaches the wrong thing, so the default kind is the strictest one, and every weaker kind is visible in the source of the page.
- **One module per page.** Examples on a page build on each other, as the text does. Compiling them together avoids repeating the same declarations in hidden lines, which makes the raw Markdown easier to read.
- **Project chapters show real files.** A walkthrough that copied code into the page would drift from the project as soon as either changed. Checking each block against the file, and testing the project itself, keeps both right without compiling the same code twice.
- **Fixtures instead of long hidden sections.** Hidden lines are invisible only in rendered documentation; in a plain Markdown viewer they clutter the example. A fixture file keeps the page readable everywhere.
- **Reproducible capabilities.** A fake clock and a seeded random generator make output stable, so `// Output:` can show real values (a date, a generated token) instead of placeholders.
- Prior art: documentation tests with hidden lines and `no_run`/`compile_fail` markers in several languages' tools ([design notes](../research/design-and-research.md#prior-art-behind-each-decision)).
