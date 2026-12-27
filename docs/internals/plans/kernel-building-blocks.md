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

The type is the name: a program has one `Once<ReadyQueue>`.

```tsootr fragment
Once<ReadyQueue>.lend(fn(mut q) { q.tasks.add(task); });
```

- `lend` turns interrupts off, takes the lock, lends the value, and undoes both, also after a panic.
- To use the same value inside its own `lend` is a panic, not a program that stands still.
- `hold()` gives a `Held<T>` that owns the lock. It can be moved to another function, or stored until the next task runs. That is the way to keep a lock while tasks are switched. Its `drop` gives the lock back.
- `start(value)` puts the first value in. Before that, `lend` panics.

A closure can't give away what it captured, because it could run twice. So a value moves into the lent one through an `Option` and `take()`. That is clumsy, and I want to count how often it happens.

## 4. Registers

A device is a `@repr(C)` struct of registers. Each has a type that says what is allowed: `ReadOnly32`, `WriteOnly32` or `Register32`, and the same for 8, 16 and 64 bits. `get` and `set` are volatile. One `@system` line per device says at which address it is, and everything after it is ordinary code. Ports of the processor get the same form.

## 5. Page tables

- `Frame` owns a page of physical memory. It can't be copied.
- `space.map(at, frame, rights)` takes the `Frame`, and `space.unmap(at)` gives it back, after the processor has forgotten the old address.
- Only the lower half of the addresses can be mapped this way, so ordinary code can't take the kernel's own memory away.
- Physical and virtual addresses are different types.

## 6. A buffer that belongs to an operation

`device.start(buffer)` takes the buffer and gives a `Transfer`. Only `finish`, after the device has confirmed the end, gives it back. When a `Transfer` is destroyed too early, its buffer goes to a list in the driver, and stays there until the device has confirmed. The files over io_uring follow the same rule.

## Where it lives, and how it is tested

1. A package `kernel` in the repository `examples`, for `none-x64`. CI builds it and runs its tests. It isn't part of `std`, and isn't promised to anybody.
2. The parts without instructions of the processor are tested on Linux with random steps against a simple model, and with `--sys-check`.
3. A small program boots in QEMU and uses all of them: two tasks that take turns, the timer, the serial port as registers, a page that is mapped and unmapped, and a buffer that an interrupt finishes.

## How the two limits are measured

- **At most 15 % system code:** the lines inside `@system` blocks and functions, divided by all lines without comments and empty lines. Tests don't count. The program that boots is counted separately, because it shows what a kernel looks like.
- **At most 10 % slower:** each part does the same work as a version with addresses, built by the same compiler, on the same computer, in turns. The best of several runs counts. The table is the hard case, because it checks the length and the age: the trial was 11 % slower. Stage O can remove some of these checks, but the result before that is the one that is written down.

If a limit isn't kept, the report says so, and the review decides.

## What is left out

- **Several processors.** The target has one. The locks use an atomic number from the start, but only a second processor would test them.
- **Values once for each processor.** With one processor, they are the same as `Once`.
- **A real device with its own memory access.** The boot test simulates its end with an interrupt.

## The order

1. `lend_at`, with its rule in the reference and `--sys-check` (small). Built.
2. the table and the queue (small). Built.
3. `Once`, `Held` and the switch between tasks (medium)
4. registers and page tables (medium)
5. the buffer, the program that boots, the measurements and the report (medium)

Each step ends with tests and a commit.
