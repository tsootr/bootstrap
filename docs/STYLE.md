# Documentation style guide

How the Tsootr documentation is written. Every page follows these rules; a change that breaks one should fix the rule or the page, not leave them disagreeing.

## Three kinds of pages

| Folder | Reader | Job | May assume |
|---|---|---|---|
| [book/](https://github.com/tsootr/book/blob/main/README.md) | someone learning Tsootr | teach, in order, with motivation and examples | only the earlier chapters |
| [reference/](https://github.com/tsootr/reference/blob/main/README.md) | someone checking an exact rule | state the rules completely and precisely | the book |
| [std/](https://github.com/tsootr/lang/blob/main/docs/std/README.md) | someone using a module | describe every type and function, with examples | the book up to chapter 9 |

[examples/](https://github.com/tsootr/examples/blob/main/README.md) holds complete programs, and [specs/](internals/specs/README.md) describes how the compiler is built, and [plans/](internals/plans/core-self-hosting-os.md) what is built next.

The book explains a rule and links to the reference for its exact statement: each chapter that has rules says under its opening which reference page holds them. The reference doesn't teach; it links to the book chapter that does. The book doesn't use capitalised normative words (**MUST**, **MAY**); in the reference, a numbered rule stated in the present tense ("is", "has", "can't") is the requirement.

## Self-contained

The docs assume no knowledge of any other programming language. Every term is defined where it first appears, or in the [glossary](https://github.com/tsootr/reference/blob/main/glossary.md). A reader who knows only Tsootr must be able to follow every page.

Comparisons with other languages appear only in "Design rationale" sections and in [design notes](internals/research/design-and-research.md), and nothing else depends on them. "Tsootr's version of interfaces" is not allowed outside those places; "a named set of methods that a type can implement" is.

## Voice

- Address the reader as "you". Use the present tense: "`push` adds an item", not "`push` will add".
- Short sentences, one idea each. Prefer a list to a long sentence with many commas.
- Plain words over jargon. When a technical term is the right word, define it the first time: "a *closure* (a function without a name, written inside an expression)".
- Don't write "simply", "just", "obviously", "easy" or "of course". What is easy for the writer isn't for every reader.
- Say what something does before saying how it works.
- Headings in sentence case: "Creating a project", not "Creating A Project".
- Numbers: "O(1)" only where cost matters; otherwise say "cheap" or "takes the same time whatever the size".

## Book chapters

Every chapter has the same shape:

1. **Title:** `# N. Topic`.
2. **Opening,** before the first heading: one or two paragraphs that name the problem the chapter solves and what the reader will be able to do after it. No code yet.
3. **Sections,** one concept each, in an order where each builds on the last:
   - a small example first, as short as it can be while still being realistic;
   - the explanation of what it does and why;
   - the common mistakes, with the compiler's error for each (as a `compile_fail` block);
   - a link to the reference for the exact rule and to the std page for the full API.
4. **Design rationale,** last: why Tsootr works this way. This is where comparisons with other languages may appear.

A chapter uses only what earlier chapters taught. When it can't avoid a later idea, it says so in one sentence with a link: "tasks are taught in [chapter 13](https://github.com/tsootr/book/blob/main/13-concurrency.md)".

## Code blocks

Every code example should be something a reader can run. Once the compiler exists, `tsootr test --docs` compiles and runs the blocks of every page, so examples can't silently go out of date.

| Fence | Use it for | Checked |
|---|---|---|
| ` ```tsootr ` | examples that run: statements, declarations, tests, or a complete program with `main` | compiled and run; `// Output:` must match what it prints |
| ` ```tsootr no_run ` | examples that need a network, a database, a GPU or real time: servers, clients | compiled only |
| ` ```tsootr compile_fail E0301 ` | code that the compiler must reject, to show a mistake | must fail with that error code |
| ` ```tsootr fragment ` | signatures, syntax shapes, partial code with `…` | not compiled |
| ` ```toml `, ` ```console `, ` ```text `, ` ```ebnf ` | configuration, shell sessions (lines starting with `$ `), plain output, grammar | not compiled |

The exact rules (how the blocks of a page share declarations, fixtures, the capabilities examples run with) are in the [doc test specification](internals/specs/doc-tests.md).

- **Prefer the strictest kind.** Use `tsootr` when the example can run, `no_run` when it can only compile, and `fragment` only when it can't compile at all.
- **Page context.** Blocks on one page are compiled together: a later example can use a type or function declared in an earlier one. Shared setup the reader doesn't need to see goes in a fixture file, `fixtures/<page>.tsr` next to the page.
- **Hidden lines.** A line that starts with `# ` (hash and space) in a `tsootr` block is compiled but not shown by `tsootr doc`. Use it for one or two lines of setup that would distract from the point: `# import std/json;`. Plain Markdown viewers still show it, so anything longer belongs in the fixture.
- **Output.** When a block prints something, show it at the end of the block: `// Output: 79.0` for one line, or `// Output:` followed by one `// ` line per printed line. A block's output is part of what it teaches. Comments such as `// 95` next to an expression explain a value; they are not checked.
- **No placeholders in checked blocks.** `…` and `...` are allowed only in `fragment` blocks. If an example needs a helper, write it, or put it in the fixture.
- **Errors shown as errors.** Instead of `find(42); // ERROR: …` inside a working example, write a separate `compile_fail` block whose comment shows the message.
- **Size.** A book example fits on one screen (about 25 lines). Longer programs go to `examples/`, with a link.
- **Formatting.** Code is formatted as `tsootr fmt` would format it.

## Project chapters

The last part of the book builds complete programs. A project chapter follows the book chapter shape, with these differences:

- The project lives in `examples/projects/<name>/`, complete, with its tests. The chapter names it once with `<!-- project: examples/projects/<name> -->` under the opening, and links to it.
- Code blocks are parts of the project's files, written ` ```tsootr file=src/… `. They are checked against the files ([doc tests](internals/specs/doc-tests.md#blocks-taken-from-a-project)), so change the file first, then copy the part into the chapter.
- The chapter opens with "What you will build" (the commands or requests, and a console session), then follows the order in which a person would write the program: data and errors first, then storage or input, then the interface, then startup, tests and deployment.
- Each section explains decisions, not only code: why this module boundary, why this status code, what happens when two requests arrive at once.
- It ends with "Where to go next" (changes a reader can make, each with the module it touches) before the design rationale.

## Standard library pages

Every page of the standard library has these parts, in this order. Parts that don't apply are left out, never left empty.

1. `# Title: \`std/module\``, then one sentence on what the module is for.
2. The `import` line.
3. A motivating example: the most common task, complete and runnable.
4. `Guide:` a link to the book chapter that introduces the module.
5. **Which function to use** (optional): a table from task to function, when there are several ways.
6. **One section per type or group of functions:** a short explanation, a summary table (`| Signature | Description |`), then an example for each item whose behaviour isn't obvious from its name and signature.
7. **Errors:** the error types, with their cases and messages.
8. **Testing:** the fakes and test helpers the module offers.
9. **See also:** related modules and chapters.
10. **Design rationale:** why the module works this way.

Table rules:

- Every row has a description. "Returns the length" for `len` is better than an empty cell; one row may cover a few obvious functions (`fn len(self) -> Int`, `fn is_empty(self) -> Bool`).
- Signatures are written exactly as they are declared, including `fails` and `with` clauses.
- A behaviour that can surprise (a panic, a copy, a blocking call) is said in the description, not only in prose elsewhere.

Example rules:

- Examples run in the doc-test environment ([specs](internals/specs/doc-tests.md#the-environment-of-a-run)): an in-memory file system, a fake clock, no network. Use the module's own in-memory implementation (`Redis.in_memory()`, `Smtp.memory()`, `sqlite.open(":memory:")`, `FakeNet`) rather than marking an example `no_run`; keep `no_run` for code that needs a real server or a terminal.
- Application types that several examples share (a `User`, a `Todos` capability) go in `std/fixtures/<page>.tsr`, and the page says so once, before the first example that uses them.
- An `// Output:` line relies only on formats defined in [how values are shown](https://github.com/tsootr/reference/blob/main/builtin-types.md#how-values-are-shown), or on a format the page itself documents (a log formatter, a table). A new format is added to the reference before an example uses it.
- A declaration of the module's own types (an error variant, a struct the module returns) is a `tsootr fragment` block whose first line is `// declared in std/<module>`, so it isn't compiled as a second definition.

## Reference pages

- Each rule is stated once, in a numbered list, completely: what is allowed, what is an error, and the error code.
- A page opens with one sentence saying what it covers and which book chapter explains it.
- Every error code used in the docs has an entry in [diagnostics](https://github.com/tsootr/reference/blob/main/diagnostics.md), with its message, the rule it enforces and a link to an example.
- Examples are short and illustrate one rule each.
- Link to the book chapter that explains the rule.

## Links

- Book chapters are linked with their two-digit number as the label: `[06](06-memory.md)`, or "[chapter 6](https://github.com/tsootr/book/blob/main/06-memory.md)" in a sentence (from inside `book/`, without the folder).
- Reference and std pages are linked with their name: `[runtime](https://github.com/tsootr/reference/blob/main/runtime.md)`, `[json](https://github.com/tsootr/lang/blob/main/docs/std/json.md)`.
- Link to the most specific heading that answers the question (`06-memory.md#parameter-conventions`), not only to the page.
- Every std page links to its guide chapter, and the book links to the std page of each module it introduces.
- `book`, `reference`, `lang` (with the pages of the standard library), `examples` and `tests` are repositories of their own. A link to a file of the same repository is relative. A file of another one has its full address: `https://github.com/tsootr/reference/blob/main/memory.md#moves`, or `https://github.com/tsootr/examples/tree/main/projects/shorty` for a folder. The same holds for comments in source files.
- The link checker must pass: `cargo run -p corpus --bin tsootr-corpus`. It looks up every relative link, every such address and every heading they name.

## Glossary and terms

- One word per concept, used everywhere: "capability", not sometimes "effect" and sometimes "capability".
- A new term goes in the [glossary](https://github.com/tsootr/reference/blob/main/glossary.md) when it is used on more than one page.
