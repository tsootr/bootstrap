# Building blocks for a kernel

The design of step B8 of [the core plan](core-self-hosting-os.md). The [order](#the-order) at the end says what is built. The question behind it: can a kernel be mostly ordinary code, or does the language need stored borrows after all?

Small trials of parts 1 to 4 and 6 ran on Linux. Part 5 was only thought through.

## 1. One addition to `std/sys`

No function lends a value that is at an address. `read` moves it out and `write` moves it back, which `Mutex` does too. The trial changed two numbers in a table of 22 KB:

| How | Time for one access |
|---|---|
| move the value out and back | 2,914 ns |
| lend it where it is | 25 ns |
| the same with bare addresses, without checks | 23 ns |

So every other part needs this function, whose rule is in [the system layer](https://github.com/tsootr/reference/blob/main/system-layer.md#memory-access):

```tsootr fragment
/// Lends the value at `at` to `f`, where it is.
///
/// Safety: there is a valid `T` at `at`, and nothing else uses it until `f` ends.
@system
pub fn lend_at<T, R, E: Error>(at: PtrMut<T>, f: fn(mut T) -> R fails E) -> R fails E;
```

`f` borrows the value like every `mut` parameter, so it can't keep or destroy it. If `f` panics, the value stays where it is. The language itself doesn't change.

## 2. A table with checked numbers

`Table<T, N>` has room for `N` entries and needs no memory of its own. `add` gives an `Id<T>`, a number that is copied freely. `table[id]` lends the entry. Queues and linked structures store an `Id` where C has an address.

- An `Id` has a type, so the number of a task isn't one of a page.
- It contains the age of its place. After `remove`, an old `Id` is noticed: `table[id]` panics, `table.has(id)` is `false`, and `table.remove(id)` gives `none`. A function that gives the entry or `none` would have to store a borrow, so there is none.
- No system code, and no memory from the heap. For this, `[none; N]` now works for every type ([expressions](https://github.com/tsootr/reference/blob/main/expressions.md#arrays-of-one-value)).
- `Queue<T, N>` keeps entries in the order in which they were added, such as the tasks that are ready. An entry can leave it from the middle.

One turn takes the first task out of the queue, changes it, and adds it at the end. The fastest of three runs, before stage O:

| Work in one turn | Addresses | Table, one lookup | Table, a lookup for each addition |
|---|---|---|---|
| none | 21 ns | 74 ns | 74 ns |
| 20 additions | 59 ns | 112 ns | 329 ns |
| 200 additions | 417 ns | 463 ns | 2,606 ns |

So the limit of 10 % isn't kept here. An entry should be looked up once and then lent, not looked up for each access.

## 3. A value that exists once, and its lock

The type is the name: a program has one `Once<ReadyQueue>`, and `impl Single for ReadyQueue {}` says so. The type is `Send`: an `Rc` that is copied out of it could be counted wrongly when a task is interrupted.

```tsootr fragment
Once<ReadyQueue>.lend(fn(mut q) { q.tasks.add(task); });
```

- `lend` turns interrupts off, takes the lock, lends the value, and undoes both, also after a panic.
- To use the same value inside its own `lend` is a panic, not a program that stands still.
- `hold()` gives a `Held<T>` that owns the lock. It can be moved to another function, or stored until the next task runs. That is the way to keep a lock while tasks are switched. Its `drop` gives the lock back.
- `start(value)` puts the first value in. Before that, `lend` panics.
- Several locks can be held at the same time and given back in any order. Interrupts come back with the last one, if they were on before the first.
- `Single` names the processor, so a test on Linux uses a pretended one that notes whether interrupts are on.

A closure can't give away what it captured, because it could run twice. So a value moves into the lent one through an `Option` and `take()`. That is clumsy, and I want to count how often it happens.

### The switch between tasks

A `Flow<T>` is code with a stack of its own. It belongs to the value `T` that says who runs next.

```tsootr fragment
mut lock = Once<Tasks>.hold();
val next = lock.lend(fn(mut t) => t.next());
lock = next.switch(lock);
```

- `switch` takes the lock, and returns with it when something switches back. The flow that goes on has it meanwhile. So a switch without the lock doesn't compile, and nothing changes the tasks while nobody runs.
- A new flow gets the lock as its argument. `finish(lock)` ends the running flow, and its place can be used again.
- A new flow starts with interrupts as they were for the one who added it. Only a kernel knows when its table of interrupts is ready, so ordinary code never turns them on.
- A flow that ended, that runs already, or a second lock that is held is a panic.
- A program has flows of one value. With two, neither would know which stack runs, so `add` panics.
- The timer uses the same function, so a task can be interrupted in the middle of a computation.
- Each flow has a stack of 32 KiB. An overflow is found and reported.

Two things stay with the author of a kernel. What a flow still owns when it calls `finish` isn't destroyed. And a `drop` or `defer` that runs because of a panic must not switch, because the runtime keeps one list of panics for the whole program.

The package also has to write the three numbers at `sys.stack_limit()`, which the reference describes. A function in `std/sys` that says which stack is used now would be better.

## 4. Registers

A device is a `@repr(C)` struct of registers. Each has a type that says what is allowed: `ReadOnly32`, `WriteOnly32` or `Register32`, and the same for 8, 16 and 64 bits. `get` and `set` are volatile. One `@system` line per device, `Device<Uart>.at(address)`, says where it is, and everything after it is ordinary code. Ports of the processor are `Port8`, `Port16` and `Port32`, made in the same way.

Reading can change a device, so `get` needs a `mut` register too. A struct with `@repr(C)` can't have type parameters, so the package has 12 types of registers that differ only in their size and rights.

## 5. Page tables

- `Frame` owns a page of physical memory. It can't be copied.
- `space.map(at, frame, rights)` takes the `Frame`, and `space.unmap(at)` gives it back, after the processor has forgotten the old address.
- Only the lower half of the addresses can be mapped this way, so ordinary code can't take the kernel's own memory away.
- The space has the tables in between. It gives them back when it is destroyed, with every page that is still mapped. If the processor uses the space at that moment, it goes back to the kernel's own table first.
- The first `@system` call says what a kernel promises: it is in the upper half, with a window to all physical memory. A program in the lower half can't use this.
- Addresses are plain numbers. Two types for physical and virtual ones, as planned, weren't needed: ordinary code gets a physical address only from `frame.address()`, and no function that it can call takes one.
- `Machine` stands for the processor, as `Cpu` does for the locks. A test on Linux pretends one, and looks addresses up in the tables itself.

## 6. A buffer that belongs to an operation

`Transfer.start(page, tell)` takes a page and gives a `Transfer`. `tell` gets the physical address and a number, and starts the device. Only `finish`, after the device has confirmed the end, gives the page back. Before that, it gives the `Transfer` back.

- `start` and `confirm` are `@system`: their callers answer for what the device does. Waiting, finishing and leaving are ordinary code.
- When a `Transfer` is destroyed too early, its page stays in the table of the device until `confirm`, and is free then.
- An interrupt can call `confirm`. A second one for the same number changes nothing, because the number is that of a table entry with an age.
- The files over io_uring follow the same rule.

This table has 32 entries that own a page. It showed that an array of more than 16 values with something to destroy needed the heap. Such an array is now destroyed in a loop, for every program. That is also three times as fast: 1.3 instead of 4.2 µs for an array of 40.

## Where it lives, and how it is tested

1. A package `kernel` in the repository `examples`, for `none-x64`. CI builds it and runs its tests. It isn't part of `std`, and isn't promised to anybody.
2. The parts without instructions of the processor are tested on Linux with random steps against a simple model, and with `--sys-check`.
3. A small program boots in QEMU and uses all of them: two tasks that take turns, the timer, the serial port as registers, a page that is mapped and unmapped, and a buffer that an interrupt finishes.

## How the two limits are measured

- **At most 15 % system code:** the lines inside `@system` blocks and functions, divided by all lines without comments and empty lines. Tests don't count. The program that boots is counted separately, because it shows what a kernel looks like.
- **At most 10 % slower:** each part does the same work as a version with addresses, built by the same compiler, on the same computer, in turns. The best of several runs counts. The table is the hard case, because it checks the length and the age: the trial was 11 % slower. Stage O can remove some of these checks, but the result before that is the one that is written down.

If a limit isn't kept, the report says so, and the review decides.

## The report before stage O

**Neither limit is kept.** 171 of the 699 lines are system code, 24 % instead of 15 %. `tsootr audit --system` counts them. The table has none. Most of it is in the switch of flows, the page tables and the lock, which are small and don't grow with a kernel. The small kernel that boots with all parts isn't in this number.

All parts but the table with much work are more than 10 % slower. This is before stage O, so every small function is a call:

| Part | Block | Addresses |
|---|---|---|
| table, a turn without work | 74 ns | 21 ns |
| table, a turn with 200 additions | 463 ns | 417 ns |
| the one value, without work | 109 ns | 28 ns |
| the one value, with 200 additions | 500 ns | 444 ns |
| 100 reads and 100 writes of registers | 2,240 ns | 1,120 ns |
| a new page, mapped, unmapped, given back | 1,680 ns | 1,050 ns |
| a page to a device and back | 1,980 ns | 1,000 ns |
| to another flow and back | 360 ns | 40 ns |

The last line is from the bare machine, with the processor's own help for emulators. The others are from Linux, with a pretended processor for both versions. The version with addresses checks nothing, and its flows don't choose who is next.

### Measured again, after stage O

On 28 December 2026, with release builds, which have no checks of contracts. The best of five rounds, in nanoseconds. Debug builds of the same day still give the numbers above for the blocks, up to 20 %.

| Part | Block before | Block now | Addresses now | Block against addresses |
|---|---|---|---|---|
| table, a turn without work, one lookup | 74 | 19 | 5 | 4.1 times |
| table, a turn with 20 additions, one lookup | 112 | 44 | 29 | 1.5 times |
| table, a turn with 200 additions, one lookup | 463 | 253 | 248 | the same |
| table, 200 additions, a lookup for each | 2,606 | 1,074 | 248 | 4.3 times |
| the one value, without work | 109 | 26 | 4 | 6.3 times |
| the one value, with 20 additions | | 39 | 30 | 1.3 times |
| the one value, with 200 additions | 500 | 245 | 280 | the same |
| 100 reads and 100 writes of registers | 2,240 | 149 | 98 | 1.5 times |
| a new page, mapped, unmapped, given back | 1,680 | 647 | 354 | 1.8 times |
| a page to a device and back | 1,980 | 744 | 342 | 2.2 times |
| to another flow and back | 360 | 191 | 33 | 5.7 times |

1. **Every block takes at most 55 % of its time before**, and the registers 7 %.
2. **The limit of 10 % is kept only where a value is lent once for much work**, as with 200 additions. The work itself costs nothing more than with addresses: for the one value, both loops are the same 14 instructions, and only their place in memory makes the difference in the table.
3. **It isn't kept for the blocks alone.** They check what the version with addresses doesn't: the age of a number, the state of a lock, and whether a flow can go on. The table costs about 15 ns for each turn, the one value 22 ns for each `lend`, and a switch and back about 160 ns.
4. **The share of system code** is the same, because the package hasn't changed.

**Accepted on 28 December 2026:** the speed stays as it is. The costs are fixed and small, and the checks are the reason for these blocks. A kernel can still use addresses where it needs more.

The loop of the table with addresses calculated an address again for each addition. That was unfair, also in the first report, and is corrected here. The programs are kept now: [`crates/bench/programs/kernel`](../../../crates/bench/programs/kernel) for all parts but the last, and the test `speed_of_a_switch` in `crates/driver/tests/boot.rs`, which only runs on request.

### What the work showed about the language

1. **Ordinary code was enough** for tables, queues, tasks, the driver of the pretended disk, and everything that uses these parts. The `@system` lines of the small kernel start the machine, end an interrupt, and play the disk.
2. A value moves into a lent one through an `Option` and `take()`, because a closure can't give away what it captured. This happened once in the package.
3. A function in `std/sys` should set the stack in use. The switch has to save and write three numbers at `sys.stack_limit()`. The first version forgot the third, the count of the `drop`s that run: on a busy computer, 4 of 10 boots of the small kernel failed, and CI hadn't noticed. The boot test runs more emulators than there are processors now.
4. A panic during a switch isn't safe: the runtime has one list of panics for the whole program.
5. A struct with `@repr(C)` can't have type parameters. So there are 12 types of registers that differ only in size and rights.
6. The help for a value that isn't `Send` says to write `impl Send`, which ordinary code can't.

## What is left out

- **Several processors.** The target has one. The locks use an atomic number from the start, but only a second processor would test them.
- **Values once for each processor.** With one processor, they are the same as `Once`.
- **A real device with its own memory access.** The boot test simulates its end with an interrupt.

## The order

1. `lend_at`, with its rule in the reference and `--sys-check` (small). Built.
2. the table and the queue (small). Built.
3. `Once`, `Held` and the switch between tasks (medium). Built.
4. registers and page tables (medium). Built.
5. the buffer, the program that boots, the measurements and the report (medium). Built. The report was accepted for now on 28 December 2026. The speed was [measured again](#measured-again-after-stage-o) after stage O, on the same day.

Each step ends with tests and a commit.
