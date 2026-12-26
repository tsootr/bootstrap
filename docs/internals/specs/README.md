# Compiler specifications

How the Tsootr compiler is built: its internal design, as opposed to the language it accepts, which is defined in the [language reference](https://github.com/tsootr/reference/blob/main/README.md).

The specifications below describe the compiler's design. The code is in [`crates/`](../../../README.md#crates); the [development plan](development-plan.md) says which parts exist so far, and the [plan for a stable core](../plans/core-self-hosting-os.md) what comes next.

| Document | Contents |
|---|---|
| [Compiler architecture](compiler-architecture.md) | The stages of the compiler, its intermediate forms, how builds stay fast and binaries small, and how the compiler is split into parts |
| [SIR](sir.md) | The intermediate code between checking and code generation: functions, places, instructions, the two stages, and the rules its checker enforces |
| [LIR](lir.md) | The low-level code that machine code is made from: the layout of values, the calling convention, instructions and panics |
| [Development plan](development-plan.md) | The phases and steps in which the compiler and its tools are built, with the checks that end each phase |
| [Formatter](formatter.md) | The one layout `tsootr fmt` produces: spacing, line breaking, comments, imports, and how the formatter is checked |
| [Doc tests](doc-tests.md) | How `tsootr test --docs` checks the code blocks of the documentation: block kinds, page modules, fixtures, hidden lines, output |
| [Trial of the memory model](memory-model-trial.md) | What three programs showed about the memory rules: what works, what gets in the way, and a proposal for each problem (December 2026) |
| [Standard library audit](stdlib-audit.md) | Checks that every standard library feature can be written in Tsootr, without C, and lists the gaps found and how they were closed (December 2026) |
