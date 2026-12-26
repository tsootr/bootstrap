# Trial of the memory model

Step 3.9 of the [development plan](development-plan.md): three programs, written to find out where the rules of [memory](https://github.com/tsootr/reference/blob/main/memory.md) help and where they get in the way (December 2026). Each part was first written the way that seemed natural after reading the book. When the compiler refused it, the refused code was noted before looking for a way around it.

The first six language problems below were reviewed, and the six proposals accepted and carried out. The text of each still describes the language as it was during the trial.

## The programs

| | [ledger](https://github.com/tsootr/examples/tree/main/projects/ledger) | [tasks](https://github.com/tsootr/examples/tree/main/projects/tasks) | [crawler](https://github.com/tsootr/examples/tree/main/projects/crawler) |
|---|---|---|---|
| What it is | a command-line tool that reads a file of transactions | a service: router, handlers, store, several clients | workers that visit a simulated site |
| Lines of code, of tests | 443, 135 | 372, 117 | 308, 116 |
| Ownership errors in the first version | 15 | 24 | 23 |
| Calls of `.copy()` at the end | 15 | 18 | 23 |
| The same, after the accepted changes | 0 | 5 | 7 |
| `Rc`, `Arc` or `Box` | 0 | 0 | 0 |
| `Mutex` | 0 | 1 | 1 |

The outside world (files, network, command line) is simulated in Tsootr, through capabilities. Speed wasn't measured.

## What worked well

- **No program needed `Rc`, `Arc` or `Box`.** Tasks borrow what the scope around them owns: the workers of the crawler use the channels, the options and the site without any wrapper.
- **Errors carry their own repair.** The fix that the compiler proposes solved nearly every ownership error, often all of a file at once.
- **Parsers don't need borrowed text.** A slice of a `Str` shares the buffer, so the cursor of `ledger` and the link finder of `crawler` keep their text and give out pieces of it.
- **Capabilities made the tests short.** A test gives a program its files, its site and its clock with `using`. An empty `impl Clock` is enough for a test in which hours pass at once.
- **Cancellation needed no code.** When a site refuses visits, one worker fails, and the scope ends the others in the middle of a slow request.
- **A refused change can't leave half of it behind.** In the store of `tasks`, computing the new value before changing the tables was also the shortest version.

## Language problems

In the order of what they cost. "Met" counts the places in the three programs where the natural version was refused.

### 1. Copies of texts have to be written

Met 50 times. Of the 56 calls of `.copy()`, 35 copy a `Str`, 4 an `Option<Str>`, and 11 a small struct or error made of texts, such as an address. The other 6 copy a task or a list.

```tsootr fragment
["balance", file] => .Balance(file: file.copy()),
_ => fail .BadValue(name: "id", text: text.copy()),
rows.push([t.date.copy(), t.payee.copy(), p.account.copy(), "{p.amount}", "{sum}"]);
```

No refusal pointed at a mistake. The rule makes costs visible, but copying a `Str` costs nearly nothing: both share the buffer until one of them changes. `Rc` and `Arc`, whose copies cost the same, are already copied without a word ([memory](https://github.com/tsootr/reference/blob/main/memory.md#plain-types-and-copies), rule 5).

**Proposal.** Rule 5 also covers `Str`, and an `Option` or a tuple made of `Str`, `Rc`, `Arc` and `Plain` types. The last use still moves. This removes 39 of the 56 calls. A struct of texts keeps its `.copy()`; allowing `@derive(Plain)` for such structs would remove 11 more, but `Plain` also means "only bits", which atomics rely on, so it would need another name.

**Cost.** Two costs become invisible: counting a reference, and copying the whole text when a shared one is changed, as in `mut b = a; b += "x";`. `List`, `Map` and `Set` share their buffers too, but programs change them in place far more often, so their copies stay written.

**Decided:** accepted for `Str`, and done. Structs of texts wait.

### 2. One value of a map can't be used in place

Met 5 times: 4 in `ledger` and `crawler` for reading, 1 in `tasks` for changing.

```tsootr fragment
match self.pages[url.path] ?? fail .NotFound { … }                  // E0604: `Answer` isn't `Copy`
guard &t.tasks[id] is some(mut task) else { fail .NotFound(id: id); }   // E0211
```

`map[key]` gives a copy of the value, and none at all when the type isn't `Copy`. The tree of accounts in `ledger` is therefore a list that is searched by name. The page of the site derives `Copy` for no other reason. The store of `tasks` copies a task out, changes it and puts it back. The reference disagrees with itself: it also calls `v[key]` a projection, and [chapter 14](https://github.com/tsootr/book/blob/main/14-building-a-web-service.md) writes `self.items[id]?.copy()`, which only makes sense in place.

**Proposal.** Where the value of `map[key]` is only looked at, it is borrowed: in `match m[k] { some(v) => … }`, `m[k] is some(v)` and `m[k]?.field`. `match &m[k] { some(mut v) => …, none => … }` changes it in place, as it does for a variable. The map counts as borrowed until the arm ends. Anywhere else, `m[k]` still gives a copy.

**Cost.** The rule for a `match` on a variable now holds for a map. The compiler needs a place that may be absent. No program that is valid today changes its meaning.

**Decided:** accepted, and done. `m[k]?.method()` borrows too. `m[k]?.field` still copies when the field has a type that isn't copied implicitly, such as a list, because it has to be given away; so does a name for the whole `Option`, as in `match m[k] { o => … }`. The cost is a little larger than written above: a value that a pattern found can't be given away without `.copy()`, as with a variable (`E0303`), and the map can't change while the value is used (`E0310`).

### 3. `is` can't change a value in place

Met twice, in `ledger` and `tasks`.

```tsootr fragment
guard self.open is some(open) else { fail … }
open.drafts.push(draft);        // E0120: `open` is a `val`; "declare it with `mut open`"
```

The advice leads to more errors, because `some(mut open)` then moves the value out. `match &self.open { some(mut open) => …, none => … }` works, but nothing points to it, and it puts the rest of the function inside an arm.

**Proposal.** `&place is pattern` works like `match &place`, in `if`, `while` and `guard`. After a `guard`, the place stays borrowed until the last use of the name, as it does already when the pattern only reads. The help of `E0120` proposes this form.

**Cost.** One more place where `&` may be written.

**Decided:** accepted, and done.

### 4. A table of functions can't be used by other tasks

Met once, in `tasks`, but every service with a router will meet it.

```tsootr fragment
struct Route { method: Method, path: List<Str>, handler: fn(Request, List<Str>) -> Response fails … }

spawn { web.handle(router, line) }      // E0902: `handler` isn't `Send`
```

The type of a function doesn't say what the closure captured, so it is never `Send`, although these handlers capture nothing. In `tasks`, each client builds a router of its own. A trait that requires `Send` works, but then each handler needs a struct and an `impl`.

**Proposal.** A function type is `Send`, and a closure converts to one only when all its captures are `Send`. This is how `Error` works already. A closure given directly to a parameter that doesn't keep it is excepted, so `xs.map(fn(x) => …)` may use an `Rc` as today.

**Cost.** A program that keeps closures with an `Rc` or a `Cell` inside, such as the callbacks of a window, has to use a trait or an `Arc`. The alternative is a second kind of function type, written differently, which everybody then has to choose from.

**Decided:** accepted, and done. A closure in a local variable isn't kept yet, so it may hold an `Rc`. A parameter without `own` may have been given such a closure, so it can't be used in a task.

### 5. The parameter of a closure can't be a pattern

Met 4 times, in `ledger` and `crawler`.

```tsootr fragment
self.broken.map(fn((url, e)) => …)      // E0002: expected a name, found `(`
```

A `for` loop takes the pair apart. A closure over the same items needs `p.0` and `p.1`, or becomes a loop.

**Proposal.** In a closure, a parameter may be a pattern that matches every value, as in `val`.

**Cost.** Grammar only.

**Decided:** accepted, and done.

### 6. A closure that only reads must say that it changes

Met 4 times, at every lock that only reads.

```tsootr fragment
self.tables.lock(fn(t) => t.tasks[id])      // E0201: write `mut t`
```

`mut` is there to show that a closure changes its argument, and here it says so wrongly.

**Proposal.** A closure without `mut` is accepted where the type says `fn(mut T) -> R`. The same already holds where the type says `own`.

**Cost.** Forgetting `mut` is still an error, reported at the assignment inside the closure (`E0120`) instead of at the parameter.

**Decided:** accepted, and done.

### 7. Smaller ones, where the rule should stay

| Problem | Met | Why it should stay |
|---|---|---|
| A name can't be declared again: `val (path, _) = path.split_once("#") …` (`E0123`) | 3 | Another name was found each time, and the rule prevents a real kind of mistake |
| Walking down a tree in a loop, `node = &node.children[name]`, is impossible | 1 | Recursion does it, in about as many lines. A variable that holds a borrow would change the whole model |
| `find`, `filter` and `iter` of a `List` need `T: Copy`, also to look only | 1 | A result that borrows can't be returned. `position` and an index work. Point 1 makes it rarer |
| The closure given to `lock` runs once, but can't take what the function owns | 1 | A second kind of closure would be needed to save a few copies |
| `Error` doesn't tell which error it holds, so a handler that `fails Error` can't choose a status | 1 | Naming the errors gave better code. To look at again with `std/http` |
| Tasks can't be kept in a list, so a computed number of them can't be joined for their results | 1 | A channel or `parallel for` does it |

### Tried on purpose

| Question from an earlier step | Result |
|---|---|
| Types that hold a borrow | No program needed one. Slices of `Str` cover the parsers |
| Iterators whose `next` can fail | No program needed one. `while (try rows.next()) is some(row) { … }` works with an ordinary method |
| Changing two fields of a struct, one inside a closure: `t.tasks.update(id, fn(mut v) => t.log.push(v.n))` | Refused (`E0310`): the closure borrows all of `t`. Capturing only the fields it uses would be more precise. No program met it, so it can wait |

## Missing pieces

Parts that the reference or the book describes, or that a reader would expect, and that no rule forbids:

- `text[n..]` and `text[..n]`: a range without a start or an end passes the check, and the interpreter refuses it (met 3 times).
- A nested function that uses the variables around it, and a method used as a value, `names.map(Str.to_upper)`. For the second, the error shows a wrong type, `fn() -> Str`.
- `channel<T>(capacity: unbounded)`. It was taken out of the language later: every channel has a limit.
- `sorted` on an iterator, without `to_list()` first. `Map.sorted_by_key()` takes no function, unlike the method of `List` with the same name.
- `.copy()` on a function value: the reference allows it when the captures are `Copy`, and the interpreter refuses it.
- `expect_err` could give the error, as `expect_some` gives the value.

## Unclear messages

All are corrected, each with a test:

- `for i, cell in row`, without `.enumerate()`: the message was "this pattern matches a tuple, not `Str`", with an error for each use of the names. It proposes `.enumerate()` now, and is the only error.
- `m[key] = title`, where the values are `Option<Str>`: the message was "expected `Option<Option<Str>>`". It proposes `some(…)` now.
- A struct literal at the head of a block, such as `if P { a: 1 } == p { … }`: the message was "expected `;`, found `:`". It asks for parentheses now. `using Clock = TestClock {}, …` needs none.
- In a test with a table, `E0303` said "the closure captured it", and there is no closure in the source. It says "this block only borrows it" now.
- `is_digit` proposes `is_numeric`, like other names that are common elsewhere, and a misspelled method proposes the one that it resembles. `1min` proposes `1m`, and `1px` lists the units.

## Mistakes found in the compiler

All are corrected, each with a test:

- `mut ys = &xs` moved `xs` without a word. `&` outside its places is now an error (`E0211`).
- `match &x` changed `x` also when it was a `val` or a parameter without `mut` (`E0120`), and accepted the result of a call (`E0211`).
- An arm of `catch` that names an error outside the set was taken for every error, and gave wrong results. It is an error now (`E0201`), and `e @ IoError` works.
- A field that doesn't exist was accepted on numbers, texts, enums and functions, and stopped the program when it ran (`E0204`, `E0218`).
- `map[key]` without `Copy` stopped the interpreter (`E0604`).
- A loop over a map copied the whole map; `for mut (key, value) in map` didn't exist.
- An arm that several patterns lead to couldn't name items of a list.
- `_ = xs[3]` didn't panic.
- An error whose parts were moved out by an arm was reported as not destroyed.
- For a method written like a field, `map.keys`, the message advised a change to the standard library.
