# SIR

SIR is the *intermediate code* of the compiler: the form a program has after it was checked and before machine code is made from it. The ownership check, the interpreter, the optimiser and every code generator read it. This page describes its parts and its rules. Where it fits in the compiler is in the [architecture](compiler-architecture.md#sir-the-tsootr-intermediate-representation); the code is in the crate `sir`.

`tsootr dump sir [path]` prints the owned SIR of a program in the text form used below, and `tsootr dump sir --raw` the raw SIR ([stages](#functions-and-blocks)). The text is for people and for tests; no tool reads it back.

## An example

```tsootr fragment
fn count_to(limit: Int) -> Int {
    mut i = 0;
    while i < limit { i += 1; }
    i
}
```

```text
fn ~.count_to(limit: Int) -> Int [owned] {
    mut i: Int
bb0:
    v0 = const 0 : Int
    live i
    store.init i, v0
    goto bb1
bb1:
    v1 = load.copy i : Int
    v2 = load.copy limit : Int
    v3 = lt v1, v2 : Bool
    branch v3 ? bb3 : bb2
bb2:
    v8 = const () : ()
    v9 = load.copy i : Int
    dead i
    return v9
bb3:
    v4 = const 1 : Int
    v5 = load.copy i : Int
    v6 = add v5, v4 : Int
    store.init i, v6
    v7 = const () : ()
    goto bb1
}
```

## Functions and blocks

1. A function has a header (its type parameters, parameters, result, error set and capabilities), *locals*, *values* and *blocks*.
2. A block is a list of instructions that run one after the other, followed by one *end*, which says where to go next. Execution starts at `bb0`, and nothing jumps back to it.
3. A block can have parameters. A jump gives a value for each: `goto bb3(v1)`. This is how a value that depends on the path, such as the result of an `if`, reaches the code after it.
4. The closures written in a function are functions of their own, kept with it and numbered. The first parameters of a closure are what it captures. An `own` capture belongs to the closure for as long as the closure exists, and each call of the body only borrows it.
5. A generic function has one SIR function, whose types name its type parameters. Copies for concrete types are made later.

Some functions have no name in the program. They are written with braces:

| Name | Function |
|---|---|
| `f.{closure 0}` | a closure written in `f` |
| `f.{default by}` | the default value of the parameter `by` of `f`, or of a field of a struct. A call that leaves the argument out calls it |
| `T.subscript#0`, `T.mut subscript#0` | one `subscript` gives two functions: the first lends for reading, the second for changing |
| `{test at 1384}` | a test, by its position in the file |

A function is in one of three stages:

| Stage | Meaning |
|---|---|
| declared | only the header: a trait method without a body, or a function the compiler implements |
| raw | written by lowering from the checked program. It doesn't say yet when a value is copied, moved or dropped |
| owned | written by the ownership pass. Every copy, move and drop is an instruction |

A method of an `impl` with a `with` clause takes capabilities from its value. Its header shows them after those of the caller: `with Stdio from self`. When such a method starts, the implementations that `self` keeps become the current ones, until it returns or panics.

## Values

1. A value (`v0`, `v1`, …) is defined once, by an instruction or as a parameter of a block, and never changes.
2. A value is used only where it is defined on every path from the start of the function.
3. In the owned stage, a value whose type isn't plain is *used up* exactly once on every path: moved into a place, a call, a larger value or the result of the function, or destroyed by `drop`.
4. An *access* is a value that stands for a borrow which lasts longer than one instruction, such as the borrow of a list by a `for` loop. It is closed exactly once on every path, by `end_access`.

## Locals and places

1. A local is storage: a parameter, a variable of the program, or a temporary (`_4`). When two variables have the same name, the later ones are written with their number: `x#5`.
2. A local that isn't a parameter exists from `live x` to `dead x`. At `dead`, its scope in the source ends.
   In the owned stage, a name of a pattern or a loop is no storage any more. The list of locals says what it stands for, `val x: Str is *v3[v5]`, and the code uses that place itself. Its `live` and `dead` stay, because a [debugger](lir.md#debuggers) needs to know where the name has a meaning.
3. A *place* names storage or a part of it. It starts at a local, at an access (`*v3`) or at a module-level `val`, and goes on with fields (`user.name`), fields of a variant (`shape.(Circle).0`) elements of an array or a list (`cells[v2]`), and the value inside a `SinglePtr`, `SharedPtr` or `SyncSharedPtr` (`expr.*`). An index outside the array or list panics.
4. A place that starts at a default parameter, at a read access or at a module-level `val` is read only. So is one that goes through a `SharedPtr` or a `SyncSharedPtr`. Nothing can be moved out of a place that goes through `.*`.

## Instructions

| Instruction | Meaning |
|---|---|
| `const` | a constant |
| `add a, b`, `lt a, b`, `neg a`, … | an operator on scalars. Overflow and division by zero panic |
| `wrapadd a, b`, `wrapsub a, b`, `wrapmul a, b` | arithmetic that wraps around and never panics |
| `convert v` | a conversion between number types. Panics when the value doesn't fit |
| `live x`, `dead x` | a local starts and stops existing |
| `bind x = p`, `bind mut x = p` | makes `x` a name for a part of a value, as a pattern or a `for` loop does. Raw stage: the ownership pass makes it a borrow, a copy or a move |
| `load.use p` | the value of a place. Raw stage: the ownership pass makes it a copy or a move |
| `load.copy p`, `load.move p` | the value of a place, which keeps it (types that are copied implicitly) or is left without one |
| `store.any p, v` | gives a place a value. Raw stage |
| `store.init p, v`, `store.replace p, v` | gives a value to a place that has none, or drops the old value after writing the new one. A plain value needs no drop, so a place of a plain type is always written with `store.init` |
| `drop p`, `drop v` | destroys the value of a place, or a value |
| `letgo p` | lets go of the implementations that the value in `p` keeps, after its parts were moved out or destroyed one by one |
| `tag p` | the number of the variant that a place holds |
| `make (…)`, `make (some) (…)` | builds a struct, tuple, array or list, or a variant of an enum. `make (…) with Stdio` also stores the current implementation of `Stdio` in the value; the type decides which capabilities a value keeps |
| `repeat v` | an array with the same value in every element: a plain one, or a variant without fields, such as `none` |
| `concat (…)` | a string made of the given strings |
| `widen v` | an error, or a set of errors, as a member of a larger error set |
| `dyn v` | a value as a value of a trait type, such as `Shape` |
| `closure n […]` | the closure number `n`, with what it captures |
| `comptime n` | the value of `comptime e`, whose code is the closure number `n`. It captures nothing, and it runs once for each copy of the function, during compilation. A template literal computes its plan this way, and calls `build` of `std/template` with the plan and its values |
| `call f(…)` | a call |
| `access p`, `access mut p` | opens an access to a place |
| `project f(…)` | runs a `subscript` up to its `yield`, and gives access to the place it yields |
| `provide C = p` | makes the value of a place the implementation of capability `C` until the access is closed |
| `end_access v` | closes an access |
| `scope` | opens a scope for tasks. The result is its `Spawner` |
| `spawn v n […]` | starts the closure number `n` as a task of the scope `v`, with what it captures as its arguments. The result is its `Task`. In `spawn.joined`, its errors go to a `join` that surely runs. `spawn.inside` starts the block of a `timeout`, whose captures don't have to be `Send`. `spawn.each(k)` starts an iteration of a `parallel for`; its argument number `k`, if there is one, is the loop index |
| `end_scope v`, `end_scope.cancel v` | waits until every task of the scope has ended, after cancelling them in the second form. The result is `()`, or, where tasks can fail, a `Result` with the first error that no `join` took. A panic of a task goes on from here |
| `cleans_up true`, `cleans_up false` | the body of a `drop` or an action of a `defer` begins, or ends. No cancellation stops the task between the two. A panic that leaves them doesn't run the second one: the place that catches the panic goes back to the state it had |
| `violated.requires v` | panics because of a contract. `v` is the text of the report, to which the back end adds the places and who is blamed. `violated.ensures` and `violated.invariant` do the same for the other clauses |
| `guarded i` | runs `i`, a call or an `end_scope`, in the block of a scope whose tasks can fail. The result is an `Option`: `none` when `i` was stopped because one of them did |

A call says for each argument how it is passed: `own v` gives a value away, `v` or `read p` lends a value or a place to a default parameter, `read p as T` lends a place as a value of the type `T` that it converts to, a trait type or an `Option`, without copying or moving it, and `&p` lends a place to a `mut` parameter. What a call calls is a function, a method of a trait for a given type, a method of the current implementation of a capability (`current Log.info`), or a function value (`value v2`, or `value f` for one that stays in its place and is borrowed for the call). A method called on a value of a trait type returns its `Self` as the type of the value behind it; the call makes the `dyn` value that its result type asks for, also inside an `Option`.

| End | Meaning |
|---|---|
| `goto` | goes to a block |
| `branch v ? a : b` | goes to `a` when the `Bool` is true, and to `b` otherwise |
| `switch v { 1 => a, _ => b }` | chooses by an integer or a character |
| `switch variant v { (ok) => a, (err) => b }` | takes an enum apart. The block of a case gets the fields of its variant as parameters; the block of `_` gets the whole value |
| `return v` | leaves the function |
| `yield p then b` | in a `subscript`: gives the caller access to a place, and goes on when the caller closes it |
| `resume` | in a cleanup block: goes on unwinding |
| `unreachable` | never reached, such as after a call that returns `Never` |

## Failures

A function `-> T fails E` returns a `Result<T, E>`. When `E` has several types, it is an *error set*, which SIR treats as an enum with one variant per type. `fail` builds the variant `err` and returns it, `try` and `catch` are a `switch variant` on the result of the call, and an error passed on to a function with more error types goes through `widen` or `From`.

## Panics

1. An instruction that can panic may name a *cleanup block*, written `cleanup bb6`. If it panics, that block runs: it does the `defer` actions and drops the values that exist at that point, and ends with `resume`.
2. The values an instruction uses up are gone when its cleanup block runs: the function that was called owned them. Its result doesn't exist.
3. An instruction without a cleanup block leaves the function at once when it panics.
4. Normal blocks and cleanup blocks don't jump to each other.

## Lowering

Lowering turns a checked body into raw SIR. It reads the types, called functions and conversions that the checker recorded, and works nothing out a second time. The rules below say what it writes where the reference leaves a choice.

1. Parts of an expression are evaluated in the order the [reference](https://github.com/tsootr/reference/blob/main/expressions.md#order-of-evaluation) gives.
2. A `match` becomes a *decision tree*: a path tests each part of the matched value at most once. When a guard is false, the path goes on with the arms that can still match. Alternatives with the same body share its block.
3. Every way out of a scope undoes it in reverse order of the source: it runs a `defer` action, or ends a local, whichever came last. The actions are copied to each way out. `errdefer` actions are copied only to the ways that leave with an error; going to a `catch` is one of them.
4. While a scope has a `defer` action, an open access or a provided capability, its instructions that can panic name a cleanup block that takes care of it.
5. A closure passed directly to a parameter that isn't `own` borrows what it uses: `read x`, or `&x` when it changes it. So does a closure of a chain of iterators that is used up in place, with `read x` only. Any other closure captures values (`own v`).
6. A `for` loop over a list or an array counts an index and keeps an access open until the loop ends. `for x in own xs` moves the list or map into an iterator that owns the items and gives them away from front to back; the items it still has are destroyed when the loop ends.
7. A function used as a value becomes a closure that calls it.

8. A temporary value that a call borrows is destroyed after that call. The value that a `match`, an `is` test or a `for` loop looks at is kept until the last of the code that can use its parts.

A body with a part that lowering doesn't know yet isn't lowered at all. `tsootr dump sir` prints its header and the reason.

Tasks add these rules:

1. An open `scope` is undone like a `defer` action. A way out by an error or a panic runs `end_scope.cancel`, and any other one `end_scope`. The error of an `end_scope` goes where an error of the code around the scope would go.
2. In the block of a scope whose tasks can fail, calls are `guarded`. On `none`, the function leaves the block and ends the scope, which gives the error.
3. `timeout(d) { … }` is a scope with one task, which runs the block as a scope of its own. The function calls `Task.within`, which joins the task or, after `d`, cancels it and fails with `TimedOut`.
4. `race { … }` is a scope that calls `Spawner.first` for the number of the task that won, and joins that task.
5. `select` evaluates its channels, values and durations into locals, calls `select_wait` for the number of the arm that is ready, and runs that arm. Its operation doesn't wait any more, because no other task runs in between.
6. `parallel for` evaluates what it goes through, opens a scope, and starts a task for each item. The ownership pass lets several iterations borrow the same list exclusively when the body reaches it only through the loop index.
7. The captures of a task are the parameters of its body: `read` and `mut` ones are borrowed until the `end_scope`, and `own` ones are moved or copied.

### Tail calls

In a function with `@tailrec`, each call of the function to itself becomes a jump. This happens in raw SIR, before the ownership pass:

1. From the call, every path must reach a `return` of its result. On the way only `dead` and the end of a borrow may stand, and a `switch variant` whose cases put the same result together again, as `try` does.
2. The variables end, the parameters get their new values with `store.any`, and the block ends with a `goto` to the start.
3. A parameter that isn't `own` can't be assigned. It gets a local, which starts with the value of the parameter and is used in its place.

The ownership pass then treats the jump like the one at the end of a loop: it destroys what the variables hold, and what the parameters held before.

### Checked calls

A function with `requires` or `ensures` clauses, and a `mut self` method of a type with an invariant, gets a second function around it, called `checked f`:

1. It evaluates the `requires` clauses. If every clause is checked (`const all_checks`), it goes on with the `old(…)` expressions.
2. It calls `direct f`, the function itself.
3. If every clause is checked, it checks the invariant of `self`, and, when the call succeeded, the `ensures` clauses.

A clause that doesn't hold goes to code that makes the text of the report and ends with `violated.requires`, `violated.ensures` or `violated.invariant`. For a clause that is a call of a contract `c`, the text comes from `why c`, a second form of the contract that evaluates its clauses again and describes the first one that fails.

An invariant is a function `invariant S`, which borrows the value. It is called after each `make` of the type.

A call names the function `f`. The back end decides what it runs: `checked f` if there is something to check in the current mode, and `f` otherwise. For the implementation of a method of a trait with clauses, that is first `checked` of the method of the trait, whose `direct` call goes to the implementation, with checks of its own if it has any. A panic inside a clause becomes a violation of that clause; a function lists the clauses it evaluates for this purpose.

## The ownership pass

The pass turns raw SIR into owned SIR and reports the ownership errors of [memory](https://github.com/tsootr/reference/blob/main/memory.md). It looks at one function at a time, together with its closures. A function with an ownership error keeps its raw form.

It follows *paths*: a variable, and the fields of it that the function names on their own. An element of a collection stands for the whole collection.

1. **Last uses.** Going backwards, it finds which paths are used later. A `load.use` becomes `load.copy` for a plain type, and for `Str`, `SharedPtr`, `SyncSharedPtr` and what is made of them, and `load.move` at the last use of a path that the function owns. Anything else is an error (`E0301`, `E0302`, `E0303`).
2. **Names.** A `bind` disappears: every use of the name becomes a use of the place it stands for. The part is moved out where the program needs to own it.
3. **Initialisation.** Going forwards, it finds which paths hold a value. A `store.any` becomes `store.init` or `store.replace`. A variable used without a value, or a `val` assigned twice, is an error (`E0304`).
4. **Accesses.** It compares every read, change and move with the accesses that are open and with the other arguments of the same call (`E0310`, `E0311`). What a closure borrows goes with it: through the adapters of `Iterator` and into the variable of a `for` loop, until the chain is used up.
5. **Drops.** It drops what a variable still holds before its `dead`, a parameter before `return`, and a value that nothing uses up. When only parts of a variable were moved out, it drops the other parts one by one.
6. **Flags.** A variable, or a part, that holds a value on some paths only gets a flag: a `Bool` local that is set when the value arrives and cleared when it leaves. The drop is made only if the flag is set.
7. **Lending.** A `subscript` runs one `yield` on every path to its `return` (`E0212`).
8. **Panics.** Every instruction that can panic gets a cleanup block that drops what is held at that point, in the same order as the `defer` actions that lowering wrote.

A move out of a variable that a `using` names gets a cleanup block too, because it panics while something keeps the value. The variable still has its value there.

## Generated bodies

Some implementations have no source: those of `Eq`, `Ord`, `Hash`, `Show`, `Debug`, `Copy` and `Default` for tuples and arrays, and those that `@derive` gives to structs and enums, `Error` included. `sir::glue` writes a SIR body for each of them, for one concrete type. It goes through the checker and the ownership pass like any other body. The bodies for arrays only call a function of the prelude, such as `array_show`, which has a loop, so their size doesn't depend on the length. Derives written in Tsootr are for libraries: the core derives stay in the compiler, because most types use them and generating them this way costs almost nothing. `tsootr expand` prints Tsootr code for them, which the compiler doesn't use (`comptime::shown`). A test compiles that code and compares its behaviour with the bodies written here.

## Running SIR

The interpreter (the crate `comptime`) runs owned SIR. What an instruction means is defined here for every back end, not only for the interpreter:

1. A local holds a value or nothing. Reading, moving or dropping a local that holds nothing is a mistake of the compiler, and the interpreter stops with an internal error.
2. An access is a path: a local, a shared cell or a value being destroyed, then the parts to follow. It is never a memory address.
3. `drop` calls the `drop` method of the type, then destroys the parts in declaration order. The items of a list go from front to back.
4. A panic runs the cleanup block of the current instruction, then goes on in the caller. It stops at `isolate`, or ends the program. A second panic while a cleanup block runs aborts the program.
5. Generic code runs with the type arguments of the call. The function that a trait method stands for is looked up for the concrete type.
6. A function that can fail returns its value or its error. Generic code expects this form also when the error set is `Never`.

## The checker

`sir::verify` checks a function against these rules: everything a function names exists, types and conventions fit, instructions belong to the stage, and the rules for values and locals hold on every path. What it reports is a mistake in the compiler, not in the program being compiled.

It is not the ownership check. In the owned stage it follows each local and the parts moved out of it, and accepts one that holds a value on some paths only, which the ownership pass handles with a flag. It doesn't look for overlapping accesses.

A debug build of the compiler checks every body of a program twice, before and after the ownership pass, and stops at the first mistake: `a mistake in the compiler: wrong SIR of …`. A release build doesn't. Two kinds of bodies are left out: those with a type error, whose SIR is made only to find more errors, and those of the standard library, which tests check. [Mistakes of the compiler](../compiler-mistakes.md) says what this check found.

## Not represented yet

Every body that the check accepts has a representation. One form of the language is refused by the check, because it has no step yet: a guard on a name for errors of several types, `catch { e if … => … }` (`E0003`).

## Design rationale

- **Variables stay storage.** A form in which every variable is split into values is good for optimising, but the ownership rules are about variables: which one was moved, which one is borrowed, where its scope ends. Keeping variables as locals lets the ownership pass report errors in the terms of the program. Values that never had a name are plain SSA values. The optimiser can split the locals later.
- **Block parameters instead of phi instructions.** A parameter has one place where it is defined and gets its value from the jump, so no instruction depends on the order of the incoming paths. Swift's SIL, Cranelift and MLIR made the same choice.
- **Two stages, one form.** The same data structure before and after the ownership pass means one printer, one builder and one checker. The words `use` and `any` make it visible that a decision is still open.
- **Used up exactly once.** Checking this for every owned value finds a forgotten or doubled `drop` in the compiler as soon as it is made, before it becomes a leak or a crash in a program. Swift's ownership SSA has the same rule.
- **Cleanup blocks** follow the intermediate form of the Rust compiler, MIR. Naming the block on the instruction, instead of ending the block at every call, keeps blocks long and the common path easy to read.
