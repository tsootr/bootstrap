# LIR

LIR is the *low-level intermediate code* of the compiler: the form a program has when every decision about the machine is taken, and before machine code is written. It knows sizes, addresses and calling conventions, and it no longer knows structs, enums or ownership. Every code generator reads it. This page describes the layout of values, the calling convention, the instructions and the tables for panics. Where LIR fits is in the [architecture](compiler-architecture.md#lir-the-low-level-form); the code is in the crate `lir`.

`tsootr dump lir [path]` prints the LIR of a program, and with `--release` what the [optimiser](../plans/optimiser.md) makes of it. The text is for people and for tests; no tool reads it back.

> **Status.** Every program that the interpreter runs also runs natively, and prints the same. Capabilities that don't exist yet, such as the network, are missing in both. Sections marked *planned* describe a design that has no code yet.

## From SIR to LIR

1. Collection starts at `main` and follows the calls. It gives each function once for each list of types it is used with. The crate `mono` does this. It asks the [interpreter](compiler-architecture.md#the-sir-interpreter) which body a call runs, so compiled and interpreted programs agree on every method, every `comptime` argument and every contract check.
2. A block that can't run, because `if comptime` selects another one, is left out, and so is what only it calls.
3. Each function becomes one LIR function. A value of a scalar type becomes a LIR value. A value of any other type lives in memory, in a *slot* of the function, and code works with its address.
4. Every variable has a slot, scalars too. The [optimiser](../plans/optimiser.md) of release builds turns slots into values.

## Layout of values

The layout of a type is its size, its alignment and the offset of each part. A program can't observe it, except for structs with `@repr` ([types](https://github.com/tsootr/reference/blob/main/types.md#layout)).

| Type | Layout |
|---|---|
| scalars | the size in [built-in types](https://github.com/tsootr/reference/blob/main/builtin-types.md#scalars), aligned to that size. `Bool` is 0 or 1 |
| `Int128`, `UInt128` | 16 bytes, aligned to 16: the lower half, then the upper one |
| `()`, `Never` | no bytes, alignment 1 |
| struct, tuple | the fields ordered by falling alignment; fields with the same alignment keep their order. The size is rounded up to a multiple of the largest alignment |
| struct with `@repr(C)`, `@repr(packed)` or `@repr(C, overlay)` | what the language fixes. `types::layout` computes it, because the checker needs it for constants |
| `[T; N]` | the elements, one after the other |
| enum, `Option`, `Result`, error set | the number of the variant, in the smallest unsigned integer that holds it, then the fields of the variant, laid out like a struct from the first offset that suits the alignment of the whole enum |
| `Str` | 24 bytes: the address of the text, its length in bytes, and the address of the *owner*, the counted memory that holds the text. The owner is 0 for text that is part of the program. Storing short texts inside the 24 bytes comes later (*planned*) |
| `Bytes` | like `Str` |
| `List<T>` | 24 bytes: the address of the items, their number, and the number of items there is room for. The room is 0 for items that are part of the program |
| `SinglePtr<T>` | the address of the value |
| `SharedPtr<T>`, `SyncSharedPtr<T>`, `WeakPtr<T>`, `CheckedPtr<T>` | the address of the value. The 32 bytes in front of it hold how often a `CheckedPtr` is in use, the number of handles that keep the value, and the number of `WeakPtr` handles |
| function value | 16 bytes: the address of the code, and the address of what the closure captured, or 0. That memory starts with the address of the function that destroys it, or 0 |
| value of a trait type | 16 bytes: the address of the value, and the address of the [table of its type](#calls-through-a-trait-type) |
| `Result<T, Never>` | the same as `T` |

## Functions, blocks and values

1. A function has parameters, slots, values and blocks. Execution starts at `b0`.
2. A value (`v0`, `v1`, …) has a *kind*: `i8`, `i16`, `i32`, `i64`, `f32` or `f64`. It is defined once and never changes. Whether an integer has a sign is a property of the instruction, not of the value. A float of 8 or 16 bits is an `i8` or `i16` with its bits: every operator turns it into an `f64` first, and rounds the result once (`grow_float` and `shrink_float` in `std/runtime`).
3. An address is an `i64`. An instruction that uses memory names a place: `[s0 + 8]` is 8 bytes after the start of the slot `s0`, and `[v3]` is where the address in `v3` points.
4. A block can have parameters, and a jump gives a value for each, as in [SIR](sir.md#functions-and-blocks).
5. A value is used only where it is defined on every path from the start.

A block is *rare* when only a panic or the report of a contract gets there. `link` uses this for functions with `@no_alloc` and for those that an interrupt enters: it follows the calls of all other blocks, and none of a function of the runtime that never returns, because that begins a panic. The printed form doesn't show it.

## Instructions

| Instruction | Meaning |
|---|---|
| `const n` | a constant; for a float, its bits |
| `address [s0 + n]` | the address of a place |
| `data d`, `static s`, `func f`, `calls` | the address of constant data, of memory that exists once and starts with zeros, of a function, or of the [table of calls](#panics) |
| `add`, `sub`, `mul`, `div.f` | floats |
| `add`, `sub`, `mul`, `and`, `or`, `xor`, `shl`, `shr.s`, `shr.u` | whole numbers, wrapping around. The amount of a shift is smaller than the number of bits |
| `div.s`, `div.u`, `rem.s`, `rem.u` | whole numbers. The code before them makes sure that the divisor isn't 0 and that the result fits |
| `add.s a, b else b3`, … | `add`, `sub` or `mul`, with or without sign (`.s`, `.u`). If the result doesn't fit, execution goes on in the block after `else` |
| `eq`, `ne`, `lt.s`, `lt.u`, `le.s`, … | a comparison, giving an `i8` that is 0 or 1. With NaN, only `ne` gives 1 |
| `extend.s`, `extend.u`, `truncate` | the same number in a larger kind, or its low bits in a smaller one |
| `int.to.float`, `float.to.int`, `float` | from an `i64` with a sign to a float, back towards zero, and between the two float kinds. The code before `float.to.int` makes sure that the result fits |
| `load [a]`, `store [a], v` | reads or writes memory |
| `load now [a]` | the same read, for an atomic or a volatile access: no pass removes it, moves it, or uses an earlier result instead |
| `copy [to], [from], n` | copies `n` bytes between places that don't overlap |
| `move [to], [from], n` | copies as many bytes as the value `n` says, from the first one on |
| `exit v to b3` | goes to `b3` if `v` is 1, and goes on otherwise |
| `call f(…)`, `call v(…)` | calls a function, or the code at an address. `unwind b3` names the cleanup block for a panic during the call, `guarded` marks a call that can [stop with its scope](#tasks), `catches` marks the call of `isolate`, and `line 4` the constant data with the line of a backtrace |
| `frame` | the address of the frame of this function |
| `root` | the square root of a float |
| `syscall n(…)` | a Linux system call |
| `fence` | reads and writes before it happen before those after it |

| End | Meaning |
|---|---|
| `goto b(…)` | goes to a block |
| `branch v ? a : b` | goes to `a` when `v` is 1, and to `b` when it is 0 |
| `return`, `return v` | leaves the function |
| `land f, b` | leaves the function, and goes on in the cleanup block at the address `b` of the active function whose frame is at `f` |
| `unreachable` | never reached; the processor stops the program if it is |

A block that `else` or `exit` names has no parameters. Such blocks report a panic and never come back, so the common path has no jumps over them.

## Calling convention

1. Whole numbers and addresses are passed in `rdi`, `rsi`, `rdx`, `rcx`, `r8`, `r9`, floats in `xmm0` to `xmm7`, and the rest on the stack, from left to right. The result is in `rax` or `xmm0`. This is the C convention of Linux (System V) for scalars.
2. A value of a type without bytes isn't passed.
3. A parameter gets a scalar as it is, unless it is `mut`. A `mut` parameter gets the address of the variable.
4. A parameter of any other type gets an address. A default parameter only reads there. An `own` parameter takes over what is there, and the caller doesn't use that memory again.
5. A result that isn't a scalar is written to an address that the caller passes in front of the other arguments.
6. The code of a function value gets the address of what the closure captured, after the address for the result and in front of the arguments. The code of a function that isn't a closure ignores it.
7. A program without `using` passes nothing for the capabilities of a function: each capability has the implementation of the system, and that one has no fields. A program with `using` passes one address, the [context](#capabilities), after the address for the result. Only functions that can need it get it.
8. No register keeps its value across a call, except `rsp` and `rbp`. Leaving a function during a panic then has no registers to restore.
9. `rbp` holds the address of the frame of the function, so the frames form a chain that a backtrace can follow.
10. The stack pointer is a multiple of 16 before each call.

## The stack check

1. A function starts by comparing the stack pointer with a number in the memory of its thread, the *limit*. When the stack pointer is below it, the function calls `at_limit` of the runtime before it makes its frame. The registers with the arguments are kept, so the function can go on afterwards.
2. `at_limit` reports `stack overflow` with a backtrace, and ends the program with exit code 134. Below the limit there is room for the functions of the runtime.
3. A function that calls nothing and has a small frame has no check, because the room below the limit is enough for it. The functions of `std/runtime` have none either.
4. The stack of `main` is the one the system gives to the program. Its limit is at three quarters of the size that the system allows.

## Closures

1. A closure is a function of its own. The address of what it captured is one of its parameters, and it reads each capture through that address.
2. A captured variable that the closure only reads is stored as its address. A scalar that nobody changes is stored as its value, and so is what the closure owns.
3. What was captured is on the heap when the closure owns all of it. Only such a closure can leave the function that made it. In every other case it is in a slot of that function, and making the closure costs no allocation.

## Calls through a trait type

1. Each type whose values are used through a trait type has one table: its size, the address of the function that destroys a value, or 0, and then the addresses of its methods. The methods have the same numbers in every table of the program.
2. The method in a table always gets the address of the value, even when the value is a scalar. A method with `own self` moves the value out and gives back its memory.
3. A set of error types isn't in a table. A value of a trait type that is made from a set holds the member of the set.
4. A trait method that is called on a set calls the method of the member. The compiler writes that function, and the interpreter runs the same one.

## Projections

A `subscript` becomes a function that runs up to the `yield` and returns the address of the place it lends. Its parameters are always addresses, also for a value that fits a register, because the place can be a part of any of them.

If something is left to do after the `yield`, there are two functions:

1. The first one allocates memory for its variables, instead of using the stack. At the `yield` it stores the number of that `yield` there, with the values that are needed later. The caller passes the address of a place, where it finds this memory afterwards.
2. The second one, `{end f}`, gets this memory, goes on after the `yield` and frees the memory at its end. `end_access` calls it. Because a cleanup block also ends the accesses that are open, it runs after a panic, too.

Both functions free the memory when they panic themselves.

Nothing is left when the code after the `yield` only destroys values that need no action, or ends the access to another `subscript` for which the same holds. Such a `subscript` allocates nothing. A program with `using` blocks always gets the second function, because an implementation can end there.

An index in the place of a `yield` is checked before the `yield`, by an access of its own that has a cleanup block.

## Capabilities

The implementations that `using` provides are found at run time, because closures and values can keep them. Everything in this section is left out of a program without `using`.

1. The *context* of a function is the address of its innermost *link*, or 0. A link has the number of a capability, the address of an *implementation*, and the address of the next link. It is in a slot of the function with the `using` block. An implementation of 0 stands for the one of the system.
2. A call through a capability follows the links to the first one with its number. It calls the method through the table of the type, as for a trait type. Without such a link it calls the function of the system directly. A capability that no `using` in the program provides is always called directly.
3. An implementation is on the heap: the address of the value, the address of the table of its type, and the number of its keepers. The variable that has the value is one of the keepers. Its value moves to the heap when the `using` block starts, so its address stays the same when a task uses it longer than the function runs. When the variable ends while there are other keepers, the last one destroys the value.
4. A value with nothing to destroy is copied to the heap for the block.
5. A closure whose function needs the context gets links of its own, in front of what it captured: one for each capability that its code requires, to the implementation that is current where the closure is created. A value of a type whose `impl` names capabilities has the address of an implementation for each, after its fields.
6. A method that uses the capabilities of its `self` starts by making links from them. With `own self` or `mut self` it also keeps them until it ends, because it can destroy `self`.
7. The value in `using C = value` can be one that the function only borrowed, such as a parameter. If something still keeps it at the end of the block, the program panics, because the value belongs to another function. If other tasks exist, this panic ends the program at once: cleaning up would destroy a value that a task may be using.
8. When the value in `using C = value` has a trait type, the table of the implementation is one for the trait type itself. Its methods get the address of the trait-typed value, and call the method in the table that this value names.

## Tasks

`std/runtime/tasks.tsr` has the scheduler. Tasks run on several [workers](#workers). A task runs until it waits or [gives way](#giving-way), and then its worker goes on with the task that has been ready the longest. The interpreter uses the same order, so a program with one worker prints the same.

1. A program without tasks contains no scheduler. The first scope makes the record of the task that runs `main`.
2. A task has a stack of 1 MiB. The system provides its pages when they are first used, and stacks are used again. Below the [limit](#the-stack-check) 128 KiB are left.
3. `switch_stack` goes on with another stack. It writes the address of its own frame to the record of the task, and returns from the frame of the other one. No other register has to be saved, because none keeps its value across a call.
4. What a task captures is on the heap, because the function that starts it goes on first. Its body destroys what it owns, and the runtime gives back the memory.
5. The compiler passes `run_task` of the runtime for the types of the task. That function runs the body and moves the result to the heap, where `join` finds it. A result that nobody asks for is destroyed at the end of the scope.
6. The types of the errors that a function's tasks can have are numbered. `end_scope` gives the number of the first error, and the function turns that error into one of its own set.
7. Each task has its own list of panics. A task that is stopped unwinds like one that panics, with a mark that says why. `isolate` doesn't stop such a panic.
8. A call in the block of a scope whose tasks can fail is *guarded*. When one of them failed, the call lands in a block of its own. This block asks the runtime whether the block of the scope is what stops. Then the function goes on with the end of the scope, and otherwise it cleans up. The table of calls marks these calls, because only they and the end of a scope after a panic can stop.
9. A task that sleeps, or waits for a `timeout`, is in a heap ordered by the time when it goes on. With the same time, the task that waited first is first. The scheduler looks at the clock when no task can run or a task has to give way, and otherwise after every 32 turns. When no task can run, the whole program sleeps until the first of these times.
10. A program where every task waits for another one ends with a report of where each of them waits, and exit code 1.

### Workers

`std/runtime/workers.tsr` has the threads that run tasks, the *workers*. Each has a queue of the tasks that can run, and a stack of its own, on which it looks for work.

1. One lock protects everything about tasks, scopes, channels and timers. A worker keeps the lock while it switches to another task, and the next task gives it back. So a task goes on only when the stack that it left is free.
2. A function of the runtime gives the lock back before it runs code of the program, such as a `drop`, and before it panics.
3. What belongs to the running task is in the [memory of the thread](https://github.com/tsootr/reference/blob/main/system-layer.md#processor-and-kernel-built-ins): the limit of its stack and its newest panic. The switch exchanges both.
4. A program starts with one worker. It gets another one when a task waits for a turn, no worker looks for work or sleeps, and there are fewer than `TSOOTR_WORKERS` says. Without that variable there is at most one for each core that the process may use.
5. A task that can go on joins the queue of the worker that woke it. A worker without tasks of its own looks for a short while whether any wait for a turn. If one still does after that moment, it takes the first one from another queue. Only one worker looks at a time; the others sleep.
6. One of the sleeping workers, the *keeper*, wakes up when the first timer is due. While every worker is busy, each looks at the timers between two tasks.
7. When all workers sleep, there is no timer, and no task waits for a [call of the system](#files) or a [socket](#sockets), no task can ever go on. The program ends with the report of a deadlock.
8. A program that ends, for whatever reason, ends all its threads at once. The texts of two `println` are never mixed, because each stream has a lock.

The examples in this documentation, and the tests that compare compiled programs with the interpreter, run with one worker. The order in which tasks run is then the same each time.

### Giving way

A task that runs for more than 10 to 20 ms gives way to the others.

1. The first task of a program starts a thread, which looks at each worker every 10 ms. If the worker still runs the same task as the last time, and any task waits for its turn or for a time, the thread sets the [limit](#the-stack-check) of the stack to the highest address. The next check of the limit then calls the runtime, which puts the task behind the others. Before that, the worker takes tasks from the longest queue until its own is as long. Otherwise a task that never waits would keep a worker for itself, while the others share the rest.
2. In a program with tasks, each loop checks the limit too. A program without tasks has no such checks, and no thread.
3. The functions of the runtime have no checks, so they are never interrupted. When one of them calls a function of the prelude while it has the lock, the task gives way after the lock is given back.
4. The thread sleeps while the program does, or when no task has waited for 100 ms.
5. The interpreter counts steps instead. A program that depends on when its tasks give way can print something else there.

## Channels

`std/runtime/channels.tsr` has the same rules as the interpreter.

1. The record of a channel has its capacity, how many ends and iterators there are, whether it is closed, and two lists: the tasks that wait for a value, and those that wait for room. The last end or iterator gives it back.
2. The values are in the list that both ends share. Taking the first one only moves the start of the list. The values move back when the memory is full and more than half of it is unused, so a value moves a bounded number of times.
3. With the capacity 0, a `send` goes on once a task waits in `recv`. A `try_recv` gives a waiting sender one turn to hand over its value. If another worker runs that sender, the `try_recv` waits until it is done, without the lock.
4. `select` looks at each of its operations. When none can go on, the task waits in the lists of all of them, and in the timers for its earliest `after`. When several can, a random number chooses. A `recv` counts as well when a task waits to hand over a value; when it is chosen, that task gets a turn first. The numbers are the same in every run. The task is *promised* the operation that was chosen: until it does it, no other task can take that value or that room.
5. `Mutex` is a channel with room for one value. Each change of an `Atomic` is one instruction of the processor, `cmpxchg` or `cmpxchg16b`, which is repeated when another thread was faster.

## Destroying values

1. Collection finds what destroying a value of each type runs: nothing, a function of `std/runtime`, or the `drop` of the type and then its parts in the order of their declaration.
2. A type of the last kind gets a function `{drop T}`, whose parameter is the address of the value. When a `drop` in it panics, its cleanup blocks destroy the parts that are left. The items of an array with more than 16 are destroyed in a loop, and when one panics, a second loop destroys those after it.
3. A store over an old value writes the new one first, and then destroys the old one.
4. A type is *deep* when a value of it can have another one inside, at any depth: a node with a box for the next one, a value of a trait type, or a closure. Its `{drop T}` first compares the frame with the end of the stack. With more than 256 KiB left, it goes on as above, so an ordinary value costs one comparison more.
5. With less, a list on the heap says what is left to do, and a loop does it (`std/runtime/steps.tsr`). A step destroys a value, gives back memory, or ends a hold on a shared value or an implementation. The step for a deep type runs the `drop` of the type and adds a step for each part, so the order is the same and the stack stays short. When a `drop` panics, the cleanup block of the loop does the other steps.
6. The list takes 32 bytes for each level of the value, in blocks of 4 KiB, until the level is destroyed.
7. The function in the table of a trait type, and the one in front of what a closure captured, get the list as a second argument, or 0.

## The runtime

The module `std/runtime` has the code that every program needs: the allocator, texts, lists, shared values, numbers as text, panics, and output. It is written in Tsootr, in the [system layer](https://github.com/tsootr/reference/blob/main/system-layer.md). A built-in function of the standard library has a body over these functions, and compiled programs run that body. The compiler itself provides only the functions of `std/sys`, the operators of the number types and the start of the program. A program contains only the functions that it can call.

A number of 128 bits is never in a register: it lives in memory like a struct, and the runtime does its arithmetic with the two halves.

A float is shown with whole numbers of any size, so that every digit is exact. The tables of what Unicode says about characters come from the Rust library that the interpreter uses, and a test compares the two.

The allocator rounds a size up to a power of two, from 16 bytes to 1 MiB, and keeps a list of free blocks for each. Each thread has lists of its own. A full list goes to a list of lists for all threads, and a thread without free blocks takes one from there before it asks the system for memory. Only that step needs a lock. Larger blocks get pages of their own, which go back to the system when they are freed. The size is passed to `free`, so a block has no header. An allocator with finer sizes replaces it later ([runtime](https://github.com/tsootr/reference/blob/main/runtime.md#allocator)).

Several values can have the memory of a `Str`, a `Bytes`, a `SyncSharedPtr` or an implementation, in different tasks. The number of these values changes with one instruction, `lock xadd`. A program without tasks leaves out the `lock`, which is the expensive part.

### The checks of system code

`--sys-check` ([the system layer](https://github.com/tsootr/reference/blob/main/system-layer.md#testing-system-code)) works in compiled programs only, because the interpreter has no addresses. `std/runtime/check.tsr` does the work, and its functions are in a program only with this option.

1. Each 8 bytes of memory have one byte of *notes*, at `2^44 + address / 8`. It is 0 when all 8 bytes may be used, 1 to 7 when only the first ones may, and another number when none may, which says why. The program reserves the addresses for all notes at its start, and the system provides a page of them when it is first used. So memory from elsewhere is allowed without any work.
2. The compiler calls `checked_access` before `read_at`, `write_at`, `copy_bytes`, and the volatile and atomic operations. Functions whose names begin with `checked_` are left out: they are the check itself.
3. Calls of `allocate` and `free` in the runtime, and of `lend_at`, `with_ptr`, `mark_free` and `mark_used` in `std/sys`, go to functions of the same purpose in `check.tsr`. A block gets 48 bytes before it, for its size and address, and at least 32 behind it. `with_ptr` moves the value into a block of its own, and back at the end.
4. `static_of` gets 32 bytes behind its memory.
5. A block that was given back goes to the end of a list. Blocks leave the list when those in it have more than 16 MB together.
6. A program that allocates a lot takes about three times as long.

## The start of a program

1. The system starts a program with the number of its arguments on the stack. After it come the addresses of the arguments, a 0, the addresses of the environment variables, and another 0. The first argument is the program name.
2. The first function of the program is `{entry}`. It gives the address of its frame to the runtime, which finds the arguments behind it and remembers where they are. A program that never looks at them pays only for this.
3. Then `{entry}` calls `main`, with the list of arguments if `main` has a parameter. When `main` returns an error, it writes the report. It ends the program with the [exit code](https://github.com/tsootr/reference/blob/main/runtime.md#exit-codes).

### Programs without an operating system

A program for `none-x64` has the same LIR, with these differences:

1. `mono` replaces some functions of `std/runtime` by those of `std/runtime/bare.tsr`, whose names begin with `bare_`. `sys.more_pages` and `sys.show_panic` become the functions of the program with `@supplies`.
2. The program starts with `lea rsp, [rip + …]` and goes to its own stack, which is static memory. `rdi` keeps the number of the loader.
3. There are no threads, so the memory of the thread is static memory too, and no code uses `gs`.
4. The table of calls has 32-bit addresses. In the highest 2 GiB, they are distances from the start of these 2 GiB.
5. The lines of a backtrace begin with two spaces, as in a report, because nothing copies them.
6. A long chain of values is destroyed with a list on the heap in the lower half of the stack, not in its last 256 KB. The functions with `@supplies` never use such a list.
7. `link` looks at all functions that the program can reach from its start, and reports what the target lacks.
8. An instruction that a process can't use, such as `rdmsr`, is the LIR instruction `special`. Its operands go to the registers that the processor expects.
9. `sys.interrupt_entry(f)` is the address of the code `{interrupt f}`, which the code generator writes once for each such function. It pushes 0 if the processor gave no error code, and then begins like every function: `push rbp`, `mov rbp, rsp`. It saves the registers that compiled code uses, and the rules for floats: ten registers and eight for floats, and in a release build 14 and 16. It sets the limit of the stack to 0, calls `f`, puts everything back, and ends with `iretq`.
10. In its frame, the error code is where another frame has the address to return to, and what the processor saved is above it. So a walk through the frames has to know such a frame: the table of calls marks the call of `f` as guarded, but without a cleanup block. No other call has this. A panic that gets there is reported at once, and the report goes on with the interrupted code, whose frame `rbp` had.
11. The report of a contract asks when it runs whether it shows values: only if the limit of the stack isn't 0. The entry of an interrupt sets it to 0, and an interrupt can't make the text. A program without memory never shows them.

## Files

`std/runtime/files.tsr` has the system calls for files, and `SystemFs` and `SystemFile` of `std/fs` turn their results into `Metadata` and `FsError`. A call for a file can take long, and the thread that makes it stops until it ends. `std/runtime/calls.tsr` sees to it that only the task waits.

1. While a program has one task, its thread makes the call itself.
2. Otherwise a *helper* does it, a thread that runs no tasks. The task waits as for a channel, and the helper puts it back into the queue of its worker. There are at most 64 helpers. They start when they are needed, and sleep between calls.
3. A read first asks the system for data that is there already, such as from a file in memory. Only when there is none does a helper wait for it.
4. A helper waits for input and for a sign of the task at the same time. A task that has to stop gives this sign, and the helper ends without reading. Any other call that has begun is finished.
5. A `println` is written by the worker when the text has at most 4 KiB, the stream takes it without waiting, and no other task is writing. Otherwise a helper writes it.
6. Closing a file is quick, and no task stops there, so the worker does it.
7. The worker first tries to open a file itself, in a way that fails when the system would have to read a directory from the disk (`openat2` with `RESOLVE_CACHED`). This isn't done for a new file. Something else than a file or a directory, such as a pipe, goes to a helper, because opening it can wait for another program. What the system knows about a file that is open is in memory, so the worker asks for it.

A program that is compared with the interpreter runs at a fixed time and has no helpers. The interpreter has one thread, so there all tasks wait for a call.

### Rings

In a program with two or more workers, the kernel does the calls that would go to a helper. `TSOOTR_IO=uring` chooses this for one worker too, and `TSOOTR_IO=epoll` chooses the helpers. Two queues lie in memory that a program and the kernel share, the *ring* of `io_uring`: one for orders, and one for results (`std/runtime/rings.tsr`).

1. Each worker has a ring of its own, and makes it for its first call.
2. A task writes its order to the ring of its worker and tells the kernel. Then it waits as for a helper. The memory that the order names belongs to the task, which goes on only after the result is there. So the kernel never writes to memory that has another use.
3. The [poller](#sockets) hears about results as it hears about sockets. Whoever looks at a ring takes all its results, and holds the lock for tasks.
4. A task that has to stop while it waits for input asks the kernel to end this order, and still waits for its result. Any other order is finished.
5. A few calls still go to the helpers: the entries of a directory, input and output of the program, and C functions.
6. Without `io_uring` in the kernel, or when it is forbidden as in many containers, all calls go to the helpers.

## Sockets

`std/runtime/sockets.tsr` has the system calls for sockets, and `SystemNet` of `std/net` turns their results into connections and `NetError`. A socket never lets a thread wait.

1. A function of a socket makes its system call at once. Only when the system says that there is nothing to read, or no room to write, does the task wait. The first time, the socket is added to the `epoll` file of the program. From then on the system reports each change.
2. Each socket counts its reports. The task looks at this number before its system call, and again with the lock before it waits. If a report came in between, it tries again instead.
3. A worker without work sleeps until one of the sockets is ready: it is the *poller*. The other workers without work sleep as before. A number that is written to a special file, the bell, wakes the poller for other work. When the poller goes on with a task, it wakes another sleeping worker, which becomes the poller.
4. While no worker sleeps, a worker looks at the sockets when it has no task left, and after every 32 turns. The thread that lets long tasks [give way](#giving-way) counts a task that waits for a socket as one that waits for a turn, unless there is a poller.
5. After a read that didn't fill its buffer, the next read waits for a report first, which saves a system call.
6. The memory of a closed socket is only used again for another socket. A report that comes too late then wakes a task without reason, and the task tries again and waits.
7. While a program has one task, its thread waits for the socket itself.
8. The first time that a task waits for a socket, the program raises its limit for open files as far as the user allows. Many systems start a program with a limit of 1,024, for programs with an older way to wait.

At a fixed time, the clock moves on to the next timer only when nothing came from the network for 20 ms. The interpreter never waits in a system call for a socket either: it tries again, and sleeps for 200 µs in between when no task can run.

## Signals

`std/runtime/signals.tsr` lets tasks wait for signals. The system can call the function for a signal, its *handler*, at any point of the program, also while a worker holds a lock. So the handler does almost nothing.

1. The handler is the code `{signal}`. It writes the number of the signal to one end of a pair of sockets and returns. It changes no memory of the program, and it uses only the registers that the system saves and restores.
2. The first task that waits for a signal makes the pair of sockets. For each new signal it asks the system to call the handler. Until then, the system does what it does for every program: it ends it.
3. The task reads the other end like any [socket](#sockets), and notes in one number which signals have come. When its own isn't among them, it wakes the other tasks that wait, and waits again.
4. The pair has room for hundreds of signals. When it is full, because no task has read them, the next signal is lost, whatever its kind.

## Other programs

`std/runtime/programs.tsr` starts them, and `SystemPrograms` of `std/os` turns the results into a `Child` and `ProcessError`.

1. The new process shares the memory of this program until it becomes the other one, so nothing is copied, however much memory there is. The thread that starts it waits so long. Other threads go on.
2. The process runs on a stack of its own, but with the memory of the thread that waits. So `become_other` calls only functions of the runtime, which don't look at the [limit](#the-stack-check) of the stack, and it neither allocates nor frees. Between the moment when the thread notes what to start and the end of its wait, there are only system calls: a task that [gives way](#giving-way) there would let another one overwrite the note.
3. Signals are blocked from before the start until the process has given up the handlers of this program. Otherwise a handler would run in the wrong process. A signal that this program ignores stays ignored.
4. An error of the process, such as "no such file", goes back through the shared memory.
5. This side of each pipe, and the process itself, are awaited like [sockets](#sockets). The process has a file that can be read when it has ended.
6. A write to a pipe that nobody reads sends a signal, which would end this program. The thread blocks it during the write and takes it back.
7. The interpreter uses the standard library of Rust, and tries again as it does for sockets.

## Terminals

A stream is a terminal when the system knows terminal settings for it. The size is that of standard output, or 80 columns and 24 rows when the terminal doesn't know it. The variables that say how many colours there are ([std/term](https://github.com/tsootr/lang/blob/main/docs/std/term.md#terminal-detection)) are read each time.

## Clocks

A compiled program asks the system for the time: the real-time clock for `Time.now()`, and the monotonic one for `Instant.now()`. Linux maps a small library into every program, whose functions can answer without a system call. The first question looks for the one that reads a clock (`std/runtime/image.tsr`). The code `{call_here}` calls it on the stack of the task, which has room for it below the limit of the stack check. Without such a function, a system call does it. The examples in this documentation run at a fixed time, so that they always print the same. When the compiler compiles one of them to compare it with the interpreter, the program starts by setting that time. It stands still while a task runs, and moves on to the next timer when every task waits. `tsootr build` never does this.

## Calling C

The [rules](https://github.com/tsootr/reference/blob/main/interop.md) for programs are in the reference. The declaration of a C function has no body, so the compiler writes a function around it, with the parameters and the result of the declaration (`crates/lir/src/interop.rs`). Contracts, default values and function values work with it as with any other function.

1. The function around it turns each argument into numbers. A `Str` or a `Bytes` becomes its address and its length, a `CStr` or a `Handle` its first eight bytes, and `none` the address 0. It writes them to one block of its memory, in the places that the calling convention of C gives them: six whole numbers, eight floats, and what goes on the stack.
2. The code `{call_c}` gets the address of this block, the function, and the end of a stack. It goes to that stack, loads the registers from the block, calls the function, and writes both registers for results to the block.
3. Each thread has a stack of 8 MiB for C, which takes up memory only where it is used, and pages below it that nobody may use. `c_stack` of `std/runtime/interop.tsr` makes it at the first call. One is enough for a thread: while C runs, nothing else does.
4. Every thread finds its own memory through the register `gs`. The C library uses `fs` for the same purpose.
5. The C library also needs memory of its own for each thread. In a program that calls C, the workers and the helpers are therefore started by `pthread_create`, and begin with the code `{c_thread}`. The watch thread never calls C, and starts as in every program.
6. A call with `@blocking` goes to a helper thread, like a [call for a file](#files), as long as other tasks exist. The block with the arguments stays on the stack of the task that waits.

A program that can call a C function is linked differently (`crates/link/src/executable.rs`). It names the loader of the system, the libraries, and the functions. The loader maps the libraries, writes the address of each function to a table, and starts the program where it always starts. Without a C function, nothing of this is in the file.

A library can have several versions of a function under one name. The loader gives a program that doesn't name a version the oldest one. So the program asks the library for each function again when it starts (`dlsym`), which gives the current version, and then makes the table read-only. An object file leaves both to the other linker.

The program ends with `exit` of the C library, which writes what is left in its buffers and lets the libraries clean up.

### Compiled tests

The interpreter can't call C. So `tsootr run` compiles a program that can reach a C function, and then becomes that program. `tsootr test` compiles each test that can reach one, and runs it as a process of its own (`crates/testrun/src/compiled.rs`). All other tests stay with the interpreter.

1. The functions that assertions, tables and property tests are made of, such as `check_fails` and `row_starts`, have one implementation, in `tsootr test`. The interpreter calls it directly. A compiled test sends the name and the arguments through a socket and waits for the answer (`std/runtime/tests.tsr`). So both ways choose the same rows and inputs, and write the same report.
2. The socket is the standard input of the process. The test moves it to another number at its start, and reads an empty input after that.
3. A failed assertion is sent with the line that a backtrace would show, from which `tsootr test` finds its source.
4. A panic, an error, a deadlock and a stack overflow go through the socket too, instead of to the standard error. When the process ends without a message, a C function has ended it, and the test fails with the exit code or the signal.
5. A test has one worker, like the interpreter. For a test with the real clock, `TSOOTR_WORKERS` can say otherwise.

## Debuggers

1. Each block of LIR says where its instructions come from: from which instruction on, which place in the source, and which variables have a value there. The instructions themselves have no place, and the text of `tsootr dump lir` leaves it out.
2. The code generator turns this into a list of offsets in the machine code, each with its place. The start of a function, up to the point where its parameters are in the frame, belongs to its declaration. The functions that the compiler makes, such as `{drop T}`, belong to no place.
3. The list never changes the machine code, and neither does anything else in this section.
4. `tsootr build` writes the list as a line table in the format DWARF 5, together with the name, place and code of each function. A debugger such as `gdb` can then stop at `main.tsr:12` and go on line by line. The files are named as seen from the package, and the directory of the build is left empty, so that the same source gives the same bytes everywhere. These sections aren't loaded when the program runs.
5. What happens at the end of a block, such as destroying its variables, has the line of the closing brace. Code that a derive generated has the line of the derive.
6. The functions of `std/runtime` and `std/sys` have names but no lines, so the command `step` goes over them. The other modules of the standard library have lines. Their source is inside the compiler, so a debugger shows the number of the line without its text.
7. A function also lists its variables, with their types and the way to the address of each one. The way starts at a slot or at an LIR value, and goes on with an offset, with an address in memory, or with the item of a list. The name of a pattern or a loop has the way to the part of the value that it stands for. A way can only use an LIR value that is in the frame all the time: a parameter, or a value used in more than one block.
8. A variable has a value from the instruction that stores it to the one that moves or destroys it, if that is so on every path. Elsewhere a debugger shows `<optimized out>`, and not what is left in memory.
9. The types are described by their [layout](#layout-of-values). An enum has a part `tag` with the name of the variant, and a part with the name of that variant. The fields of a tuple and of a variant are `_0`, `_1`, …, because a debugger can't read an expression such as `pair.0`.
10. A table says how to find the caller of a function at each instruction. Between the first two instructions of a function and its end, the caller is found by `rbp`. This is also so in a cleanup block, which starts with only `rbp` set. The functions at the start of a stack, `run_task` of the runtime for one, have no caller, so the list of calls of a task ends there. The table is for debuggers only: a [panic](#panics) follows the chain of frames.
11. The section `.debug_gdb_scripts` holds a small script in Python (`crates/link/src/dwarf/show.py`), with which `gdb` writes values as Tsootr does: `[some(1.5), none]` and `Named("n", true)`. It reads the parts of a value by the names that the description of its type gives them. `gdb` runs the script only when the user allows it for the program.
12. `tsootr build --strip` leaves out all these sections and the names of functions. The lines of a backtrace stay, because they are data of the program.

## Object files

1. `tsootr build --emit=obj` writes an ELF object file. It has the same machine code and data as the executable, with a list of the places that need an address: the distance to another place (`R_X86_64_PC32`), an address of 64 bits (`R_X86_64_64`), or one of 32 bits (`R_X86_64_32`, in the [table of calls](#panics) and between the sections for a debugger).
2. `_start` is the only global symbol. The functions of the program are local symbols, so they can't clash with those of another object file.
3. The compiler doesn't use object files for its own executables. It writes these directly, which saves a second pass over the code.

## Panics

1. The program contains a table of its calls. For each call that a panic can pass through, it has three numbers of 32 bits: the address after the call, the address of the cleanup block, and the address of the text for the backtrace. 31 bits are enough for an address, because a program is loaded below 2 GiB. The highest bit of the second number marks a [guarded](#tasks) call. 0 stands for "none". The entries are sorted by the first number, so the runtime searches them quickly. The text starts with its length in 64 bits. The highest bit of the length marks a line of the standard library, which only reports about contracts show. The next one says that another line follows, at the next multiple of 8 bytes: in a release build, a call can be in a function that became part of its caller.
2. A panic calls `start_panic` of the runtime with its message. The runtime follows the chain of frames from there, and writes a line of the backtrace for each call it finds in the table.
3. Then it goes through the frames again, from the inside out. For a call with a cleanup block it ends with `land`: this sets `rbp` to that frame and jumps to the block, which computes `rsp` from the size of the frame.
4. A cleanup block runs the `defer` actions and destroys the values that are left at that call, in the order that [SIR](sir.md) says. Its last call goes back to the runtime, which looks for the next frame.
5. `isolate` ends the search. Its call has a landing place of its own, and the result is `err` with the message and the backtrace.
6. The report about a broken contract says where the function was called. The runtime takes that from the table too: it is the first line that a caller has. A call inside a clause of the standard library has a line that only these reports use. When a call inside a clause panics, its cleanup block is one that first calls `clause_panicked`: this makes the message of the panic a report about the clause (R1747). Then the block goes on where the panic would without the clause.
7. If no frame is left, the runtime writes `panic: `, the message and the backtrace to standard error, and the program ends with exit code 101.
8. A second panic can start while a cleanup block runs. It is an ordinary panic as long as an `isolate` inside that block stops it. The runtime looks for one before it cleans up anything: the highest bit of the third number in the table marks the call of `isolate`. If the frame that is cleaning up comes first, the runtime writes both reports, and the program ends with exit code 134.

A program that doesn't panic pays for this only with the size of the table and of the cleanup blocks.

## The checker

`lir::verify` checks that each value is defined before it is used, on every path, that kinds fit, and that jumps give each block its parameters. What it reports is a mistake in the compiler. A debug build of the compiler runs it on every program before it makes machine code, and stops at the first mistake. A release build doesn't.

## Not represented yet

Nothing that the interpreter runs is missing. What neither of them can run yet is in the list of [SIR](sir.md#not-represented-yet). If the lowering meets something it doesn't know, `tsootr build` names it instead of writing a program.

## Design rationale

- **Registers saved by the caller only.** A code generator that reads a function once has little use for registers that survive a call. A release build looks at whole functions, but every such register would need an entry in the tables for panics. LLVM can use its own convention inside a release build.
- **A frame pointer in every function** costs one register, and makes backtraces, profilers and the search for cleanup blocks independent of tables that describe the stack at each instruction.
- **Everything but scalars in memory** keeps the fast code generator small. The cost is copies that a release build removes.
- **A jump on overflow, not a trap instruction.** A panic has a message, runs `defer` actions and can be stopped by `isolate`, so it must be an ordinary call at a known place.
- **One lock for all tasks.** Waking a task, ending a scope and choosing in a `select` each touch several records at once. With one lock no order of locks can be wrong, and a program with one worker pays for one lock instead of several. Tasks that compute don't need it. The cost shows in programs that do little else than pass values between tasks: more workers don't make them faster, and can make them slower. Finer locks can replace it later without a change to any program.
- **Files over io_uring.** `epoll` and helpers work on every Linux system, also where io_uring is switched off, such as in many containers. So they are always there. Otherwise io_uring is the default from two workers on. On 24 December 2026, 16 tasks read, looked up and wrote small files in memory, on a computer with 6 cores:

  | Workers | Calls per second with io_uring | CPU time for each call |
  |---|---|---|
  | 1 | 4 to 22 % fewer | 14 to 23 % less |
  | 2 | 12 to 20 % more | 42 to 52 % less |
  | 6 | 91 to 105 % more | 40 to 49 % less |
  | 12 | 63 to 77 % more | 22 to 26 % less |

  A helper has to wake up for a call, and then the worker of the task. With one worker, the helpers are a second thread that does part of the work at the same time. Reads of files that a disk has and that are in memory need neither way, and take equally long.
- **Sockets stay with epoll.** An experiment received over io_uring and told the kernel about many reads with one call: 364 calls instead of 11,600. The HTTP server still needed 13 % more CPU time for a small request with one worker, and 5 % more with six. Only about a tenth of its time is spent in the system, and most of that sends the response. Each waiting read would also need memory of its own, which 10,000 quiet connections don't need with `epoll`.
- **The worker without work waits for the sockets.** A thread that does nothing else would have to hand each report to a worker, which costs two switches between threads for each request.
- **Threads for file calls.** They work for every kind of file and on every Linux. Data that is in memory needs no helper.
- **Asking the interpreter for the bodies** gives one answer to the question of what a call runs. Two implementations of method lookup, contracts and `comptime` arguments would drift apart.
