# Tsootr documentation

The name Tsootr comes from the Malagasy word *tsotra*, "simple" or "smooth". It is pronounced roughly "TSOO-tr".

> **Status.** The compiler is being built: it checks, runs and formats programs, and builds them for Linux on x86-64. A large part of the standard library is still missing, so many examples don't run yet ([development plan](internals/specs/development-plan.md)).

| If you want to… | Read |
|---|---|
| learn the language, in order | [the book](https://github.com/tsootr/book/blob/main/README.md), starting with [Getting started](https://github.com/tsootr/book/blob/main/01-getting-started.md) |
| look up an exact rule: syntax, keywords, built-in types, runtime behaviour, a `tsootr` command | [the language reference](https://github.com/tsootr/reference/blob/main/README.md) |
| look up a module, type or function | [the standard library](https://github.com/tsootr/lang/blob/main/docs/std/README.md) |
| build a whole program, step by step | the project chapters: [a web service](https://github.com/tsootr/book/blob/main/20-project-link-shortener.md), [a command-line tool](https://github.com/tsootr/book/blob/main/21-project-log-analyzer.md), [a GPU inference service](https://github.com/tsootr/book/blob/main/22-project-text-generation.md) |
| see complete programs | [examples](https://github.com/tsootr/examples/blob/main/README.md) |
| read how the compiler is built | [compiler specifications](internals/specs/README.md) |
| see what is built next | [the plan for a stable core](internals/plans/core-self-hosting-os.md) |
| write or edit these docs | [the style guide](STYLE.md) |

The source code of the compiler and tools is in `crates/`, and that of the standard library in `lang/std/`. The [README of the repository](../README.md) lists every folder, and the [front page of Tsootr](https://github.com/tsootr/tsootr/blob/main/README.md) every repository.
