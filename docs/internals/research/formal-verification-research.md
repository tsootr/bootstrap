# Research: formal verification (December 2026)

> **Status: research only.** This page explores how a tool could look for failures in Tsootr programs, and how it could prove contracts. Nothing here is part of the language, and there is no plan to add it. The syntax shown is a sketch and doesn't parse with [grammar](https://github.com/tsootr/reference/blob/main/grammar.md) version 0. Like the other [design notes](design-and-research.md), this page compares Tsootr with other languages.

*Formal verification* means proving, before a program runs, that a property holds for every possible input: not for the inputs a test happens to try, but for all of them. The properties are usually written as contracts: "this function never panics", "the result is sorted", "money is neither created nor destroyed".

Tsootr already has contracts ([16](https://github.com/tsootr/book/blob/main/16-contracts.md)). Today they are checked while the program runs, and the test tools use them as oracles. This page asks what a tool could find out about a program beyond the tests that people write. There are two ways to put that question:

- **Can this go wrong?** A tool looks for an input that makes the program panic or break a contract.
- **Is this always right?** A tool proves that no such input exists.

The first question is easier, needs no change to the language, and is useful from the first day. So this page answers it first: [look for failures](#look-for-failures-first), and prove only where a guarantee is worth its cost. The larger part of the page is about the second question, because that is where the language would have to change.

Two reasons make the question worth asking now:

- **Code written with AI tools.** A proof doesn't care who wrote the code. If the specification is right and the proof goes through, the code is right, however it was produced.
- **Tsootr got the hard parts by accident.** Its memory model, its error model and its contracts were designed for other reasons, but they are exactly what makes verification tractable. Most of this page is about that.

## Terms used on this page

| Term | Meaning |
|---|---|
| specification | the contracts that say what a function should do |
| verification condition | a logical formula that is true exactly when a function meets its specification. The verifier builds one per function |
| SMT solver | a program that decides whether such a formula can be false, for formulas over integers, arrays and similar theories. Z3 and cvc5 are the common ones |
| counterexample | input values that make a verification condition false: a concrete case where the code breaks its contract |
| loop invariant | a condition that holds before a loop and after every iteration. The verifier needs one to reason about a loop without running it |
| ghost code | code that exists only for the proof: variables and statements that the verifier reads and the compiler removes |
| lemma | a proven fact, stated once and used in other proofs |
| model | a mathematical description of a type for the verifier, such as "a `List<T>` is a finite sequence of `T`" |
| path | one way through the code: which branches are taken, and how often each loop runs |
| symbolic execution | running code with unknown values instead of real ones. Each path gives a formula, and a solver finds an input that takes the path |
| modular verification | proving each function on its own, using only the contracts (not the bodies) of the functions it calls |

## What Tsootr already has

### Contracts are already specifications

The specification language exists and is already restricted the way a verifier needs ([contracts](https://github.com/tsootr/reference/blob/main/contracts.md#restrictions-on-contract-bodies)):

- contract bodies are pure: no `with` clause, no `mut` or `own` parameters, no `fails`, no recursion;
- `requires`, `ensures`, `old(…)`, `result` and type `invariant`s cover pre- and postconditions and object invariants;
- contracts on trait methods follow *behavioural subtyping*: an implementation may add `ensures` but not `requires`. This is the rule a modular verifier needs, and Tsootr already enforces it;
- blame is already defined: a broken `requires` blames the caller, a broken `ensures` blames the function. A failed proof would blame the same party.

In most verification-oriented languages, the specification language is the first thing users have to learn. In Tsootr, it's already taught in chapter 16.

### No aliasing: functions are pure functions of their arguments

This is the most important point. Verifiers for languages with pointers or shared references spend most of their effort on one question: *can these two names refer to the same memory?* Answering it takes separation logic, permission systems or region annotations, and that is where most of the user's annotation burden comes from.

Tsootr has no pointers, and its borrows can't be stored or returned ([memory](https://github.com/tsootr/reference/blob/main/memory.md)). Under the law of exclusivity, a value borrowed with `mut` is reachable through one name only, and the compiler rejects passing the same variable to two `mut` parameters ([E0311](https://github.com/tsootr/reference/blob/main/diagnostics.md#e0311)). As a result, every function can be read as a **pure mathematical function** from its arguments to its result and the final values of its `mut` parameters:

```tsootr fragment
fn transfer(mut from: Account, mut to: Account, amount: Money) -> () fails TransferError
// is, for the verifier:
//   transfer : (Account, Account, Money) -> Result<((), Account, Account), TransferError>
```

The verifier never asks whether `from` and `to` overlap: the language already proved they don't. Research tools for Rust reach the same point by translating safe Rust into functional code (Aeneas, Creusot). Tsootr needs less machinery to get there, because its borrows are second-class: there are no references in data structures, and no "backward functions" are needed to put a borrowed value back.

Shared mutable state exists only in a few explicit types: `Cell`, `Mutex`, `RwLock`, `Atomic`, reached through `Rc` or `Arc` ([std/sync](https://github.com/tsootr/lang/blob/main/docs/std/sync.md)). The verifier knows from the types alone where heap reasoning is needed, and everywhere else it isn't.

### A closed list of panics

The operations that can panic are listed in one place ([errors](https://github.com/tsootr/reference/blob/main/errors.md#panics)):

- an index out of bounds;
- integer overflow;
- integer division by zero;
- `panic(…)`, `unreachable()`, `todo()`;
- a failed `assert`;
- a contract violation.

There are no null dereferences, no uninitialised reads and no undefined behaviour in safe code. "This function can't panic" is therefore a precise, checkable property with a short list of proof obligations: a bounds check at each index, an overflow check at each arithmetic operation, and so on.

### Errors and effects are visible

- **Errors are return values.** A `fails` error is a tagged return, not an exception ([errors](https://github.com/tsootr/reference/blob/main/errors.md)). The verifier sees two exits per call, success and failure, each with its own postcondition. There are no hidden jumps.
- **Effects are in the signature.** A function without `with` can't touch the outside world ([capabilities](https://github.com/tsootr/reference/blob/main/capabilities.md)). The verifier knows which functions are pure enough to use inside specifications, and that a call to `Clock.now()` returns an arbitrary value constrained only by the contract of `Clock.now`.
- **No unsafe code outside the system layer.** Only the standard library's system layer can break the language's guarantees ([system layer](https://github.com/tsootr/reference/blob/main/system-layer.md)). Packages that ask for it are [planned](https://github.com/tsootr/reference/blob/main/system-layer.md#system-code-in-packages); the list of what system code has to leave true is what a verifier would assume about them. It is the one place where the verifier has to trust contracts instead of proving them.

### A compiler stage to verify

The compiler's intermediate form, SIR ([compiler architecture](../specs/compiler-architecture.md#sir-the-tsootr-intermediate-representation)), already has what a verifier works on: one assignment per variable, explicit moves, copies and drops, and failures as tagged returns. A verifier would read SIR after the ownership checker, when every move and borrow is known to be valid.

### What is hard

Not everything fits. In order of difficulty:

| Area | Why it is hard |
|---|---|
| tasks, channels, `Mutex`, `Arc` | concurrent interleavings and shared state. Data-race freedom helps (see [concurrency](#concurrency)) but doesn't remove the problem |
| floating point | rounding makes most algebraic laws false; solvers support it, slowly |
| `Str` and Unicode | text is a sequence of bytes that must be valid UTF-8, and many functions (`split`, `to_lower`) have complicated specifications |
| closures and trait types | a call through a closure or on a value of a trait type has no fixed contract unless its type carries one |
| unbounded loops and recursion | each needs an invariant, and proving termination needs a measure |
| the standard library | every type used in a specification needs a model, and every function a contract |

## Look for failures first

Both questions lead to the same machinery. To prove something, an SMT solver searches for a counterexample and finds none. What differs is what we demand when nothing is found. A proof must cover every input, so everything that the solver doesn't know has to be explained to it: what a loop keeps true, what a list is, what a called function promises. A search may stop at a limit and say so.

| | Look for a failure | Prove that there is none |
|---|---|---|
| loops | run up to a limit | need an invariant |
| called functions | their real bodies are run | need contracts that say enough |
| the standard library | its real code; only system functions need a model | every type needs a model |
| the solver answers "unknown" | this path isn't covered, and the report says so | the proof fails, and somebody has to act |
| false alarms | none: every finding is run again | possible: a missing invariant looks like a mistake |
| a finding | an input that shows the mistake | the same |
| no finding | "no failure found up to this limit" | a guarantee |

There is a theory for the first column, too. O'Hearn's *Incorrectness Logic* (2020) turns the usual logic around: it describes results that a program certainly can reach, not all those that it might reach. What is proven wrong in this way is wrong. Pulse-X (2022), a tool built on such a logic, found 15 new bugs in OpenSSL, which were confirmed and corrected.

### What counts as a failure

- **A panic** needs no contract. The [closed list of panics](#a-closed-list-of-panics) says what to look for in any function: an index out of bounds, an overflow, a division by zero.
- **A broken contract**: a `requires` that a caller doesn't meet, an `ensures` or an invariant that doesn't hold.
- **A wrong result** can only be found if something says what is right: a contract, a test, or a second version of the function. KLEE compared two versions of the same command line tools in this way, and `tsootr equiv` asks the same question.

### How a search would work

1. **Random inputs, guided by coverage.** An input that reaches new code is kept and changed further. This needs no solver.
2. **Symbolic execution.** Random inputs rarely get past a test such as `if x == 10`: one 32-bit number in about four billion does. A solver reads the condition and finds the value at once. SAGE (2008) did this for programs that read files, and found more than 30 new bugs in large Windows applications.
3. **Every finding is run again** on the interpreter. If the program doesn't fail there, the mistake is in the tool, and the finding isn't shown.
4. **The input is made smaller** as long as the program still fails, and is then written as a test.

Tsootr helps here for the same reasons as with proofs. Without aliasing, an unknown value has one name. Without a `with` clause, a function depends only on its arguments. For a function with one, the search chooses what the clock, the network or a random number gives, as a test does with a fake.

### What it can't do

- **It guarantees nothing beyond its limit.** A mistake that needs six rounds of a loop isn't found with a limit of five. The report says "no failure found up to 5 rounds", and never "verified". The exception is a function of which every path was covered within the limit: for that one, the search is a proof.
- **The number of paths** grows with every branch. A search covers small functions well and large programs in parts.
- **The order of tasks** is another unknown. A first version runs tasks in one order.
- **Floating point and long texts** are hard for solvers here as well. Such a path is covered with random values only.

### Evidence

- **KLEE** (2008) ran 452 applications with symbolic execution and found 56 serious bugs. Three of those in the GNU Coreutils had been missed for more than 15 years, in programs with a large test suite.
- **Kani**, a tool for Rust that explores every execution up to a limit, runs on the Rust standard library and on AWS projects. Its ASE 2026 paper reports bugs that testing and fuzzing had missed.
- **This compiler.** The tests of the rules of the reference passed, and random programs still found mistakes. [Mistakes of the compiler](../compiler-mistakes.md) lists five that they found in one day. None of them needed a proof to be found; they needed an input that nobody had thought of.

## Levels of assurance

Verification doesn't have to be all or nothing. An Ada subset with proof tools, SPARK, defines adoption levels that teams climb one at a time (AdaCore and Thales, *Implementation Guidance for the Adoption of SPARK*). The same ladder, mapped onto Tsootr:

| Level | What is proven | What the programmer writes |
|---|---|---|
| **0, today** | nothing; contracts are checked while running and used by property tests | contracts |
| **searched** | nothing; no failure was found up to a stated limit | nothing more. Contracts make more failures visible |
| **1, no panics** | none of the panics in the closed list can happen | loop invariants for some loops; `requires` clauses that rule out bad inputs |
| **2, contracts hold** | every `requires` is met at every call site, every `ensures` and every invariant holds. Their run-time checks can be removed | the same, plus invariants strong enough to imply the `ensures` |
| **3, full correctness** | the specification describes the complete behaviour, and it is proven | ghost code, lemmas, models of the data |

A search is the default for all code. Level 1 is the realistic target where a guarantee matters, as it is for SPARK users. It needs few annotations and catches real bugs (an off-by-one index, an overflow on a large input). Level 2 is where Tsootr's existing contracts pay off. Level 3 is for a few libraries where the cost is justified, such as parsers, money arithmetic or a rate limiter.

## The sketch: what would change in the language

A search for failures needs none of this. The additions below are the smallest set that the proofs of levels 1 to 3 need. Each one is a contextual word in a specific position (like `requires` today), so every program accepted by grammar version 0 would still parse.

### Loop invariants and termination

A verifier can't run a loop to see what it does. It needs to be told what stays true:

```tsootr fragment
fn sum(xs: List<Int>) -> Int
    requires xs.iter().all(fn(x) => 0 <= x && x <= 1_000_000), xs.len() <= 1_000_000
    ensures  result >= 0
{
    mut total = 0;
    for i in 0..xs.len()
        invariant 0 <= total, total <= i * 1_000_000
    {
        total += xs[i];             // proven: no overflow, index in bounds
    }
    total
}
```

- `invariant clauses` after a `for` or `while` head: the clauses hold before the first iteration and after each one.
- `decreases expr` on a `while` loop or a recursive function: an integer that decreases at each step and stays at or above zero, which proves termination. `for` over a range or a collection terminates without one.

### Ghost code

Some proofs need values that the program doesn't compute, such as the original contents of a list being sorted in place:

```tsootr fragment
fn sort_in_place(mut xs: List<Int>) -> ()
    ensures sorted(xs), xs.is_permutation_of(old(xs))
{
    ghost val original = xs.copy();     // exists only for the proof
    …
}
```

- `ghost val`, `ghost mut` and `ghost { … }` declare code that the verifier reads and the compiler removes.
- Ghost code can read the program's values but can't change them, and the program can't read ghost values. The compiler checks both directions, so removing ghost code never changes behaviour (the same argument that already lets Tsootr compile contracts out).

### Lemmas

```tsootr fragment
lemma sum_of_bounded(xs: List<Int>, bound: Int)
    requires xs.iter().all(fn(x) => 0 <= x && x <= bound)
    ensures  xs.iter().sum() <= xs.len() * bound
{ … }                                   // proof: ghost code, or nothing when the solver finds it alone
```

A `lemma` is a ghost function with no result: its `ensures` is the fact it proves, and calling it adds that fact where it is called. Most level 1 and level 2 proofs need none.

### Quantifiers without new syntax

Chapter 16 decided against a `forall` syntax and uses iterator methods instead ([open questions](https://github.com/tsootr/book/blob/main/16-contracts.md#open-questions)). That choice survives: inside a contract, `xs.iter().all(fn(x) => p(x))` and `(0..n).all(fn(i) => p(i))` would get a logical meaning, "for every element", that the verifier translates to a quantifier. The same text then means the same thing in three places: a run-time check, a property-test oracle and a proof obligation.

### Failure paths

Today `ensures` holds only on success. Proofs about transactional code need the other half, which chapter 16 lists as an open question:

```tsootr fragment
fn withdraw(mut self, amount: Int) -> ()
    fails    InsufficientFunds
    ensures  self.balance == old(self.balance) - amount
    ensures  err: self.balance == old(self.balance)     // on failure, nothing changed
```

With verification, `ensures err:` moves from "nice to have" to necessary.

### Models of the standard library

Specifications talk about `List`, `Map` and `Int`, so the verifier needs to know what they are:

| Type | Model |
|---|---|
| `Int`, `Int32`, … | a mathematical integer, with the range of the type as an obligation at each operation |
| `List<T>` | a finite sequence of `T`; `len`, indexing, `push` and slicing are defined on it |
| `Map<K, V>` | a finite map |
| `Set<T>` | a finite set |
| `Option<T>`, `Result<T, E>`, enums, structs | algebraic data types, which solvers support directly |
| `Str` | a sequence of bytes that is valid UTF-8 |

The standard library would attach models and contracts with attributes (`@model`), and mark the functions whose contracts are trusted instead of proven (`@trusted`): the system layer and calls to foreign functions. Writing these models is the largest single job in the sketch.

### Functions usable in specifications

Contracts can already call functions without a `with` clause. A verifier needs a little more: the function must also be deterministic and terminating, so that it is a mathematical function. The rule would become: a function can be used in a specification if it has no `with`, no `mut` or `own` parameters, no `fails`, and either no loops and no recursion, or a proof of termination. Floating-point functions would be excluded at first.

### Changes to existing features

- **Checking modes.** A proven clause needs no run-time check. A mode such as `tsootr build --contracts=unproven` would check only the clauses that `tsootr verify` couldn't prove. Builds stay correct if verification isn't run: the clause is then checked as today.
- **Diagnostics.** A new range, `E20xx`, for verification ([diagnostics](https://github.com/tsootr/reference/blob/main/diagnostics.md#code-ranges)). A failed proof reports like a contract violation, at compile time, with a counterexample:

  ```text
  error[E2001]: `ensures` of `sum` may not hold
    --> src/stats.tsr:3:14
     |
   3 |     ensures  result >= 0
     |              ^^^^^^^^^^^ fails for this input
     |
     = counterexample: xs = [-1]
     = note: the `requires` clause allows negative items
     = help: `tsootr verify --emit-test` writes this case as a test
  ```

- **Counterexamples become tests.** `tsootr verify --emit-test` turns a counterexample into a `test` block, so the failure is kept and replayed by `tsootr test`. This connects verification to the testing tools that already exist.

## Example: `transfer`, proven

The `transfer` function of chapter 16 is the best illustration, because almost nothing needs to be added:

```tsootr fragment
fn transfer(mut from: Account, mut to: Account, amount: Money) -> ()
    fails    TransferError
    requires valid_transfer(from, to, amount)
    requires from.balance >= amount.cents      else "insufficient funds"
    ensures  from.solvent(), to.solvent()
    ensures  from.balance + to.balance == old(from.balance + to.balance)
{
    from.balance -= amount.cents;
    to.balance += amount.cents;
}
```

What the verifier proves, and what it uses:

1. **No overflow** on `from.balance -= amount.cents`: from the second `requires`, the result is at least 0. On `to.balance += amount.cents`, the verifier needs a bound on balances, which a type invariant on `Account` (`balance <= MAX_BALANCE`) would provide. This is a real finding: the code as written can overflow.
2. **`from.solvent()`** follows from the second `requires`. **`to.solvent()`** follows from `Account`'s invariant and `amount.cents >= 0` (from `valid_transfer`).
3. **Conservation of money** is arithmetic: subtracting from one balance and adding to the other leaves the sum unchanged.
4. **`from` and `to` are different accounts.** A verifier for a language with references would need a `requires from != to`, and the proof of conservation would fail without it: if both names pointed to one account, the sum would change. In Tsootr, `transfer(&a, &a, m)` is already a compile error ([E0311](https://github.com/tsootr/reference/blob/main/diagnostics.md#e0311)), so the verifier gets the fact for free.

The only change the verifier asks for is the bound in point 1, and it finds the reason by itself.

## Example: binary search

```tsootr fragment
fn find(xs: List<Int>, target: Int) -> Option<Int>
    requires sorted(xs)
    ensures  match result {
                 some(i) => 0 <= i && i < xs.len() && xs[i] == target,
                 none => !xs.iter().any(fn(x) => x == target),
             }
{
    mut lo = 0;
    mut hi = xs.len();
    while lo < hi
        invariant 0 <= lo, lo <= hi, hi <= xs.len()
        invariant (0..lo).all(fn(k) => xs[k] < target)
        invariant (hi..xs.len()).all(fn(k) => xs[k] > target)
        decreases hi - lo
    {
        val mid = lo + (hi - lo) / 2;   // written this way, `lo + hi` can't overflow
        if xs[mid] == target { return some(mid); }
        if xs[mid] < target { lo = mid + 1; } else { hi = mid; }
    }
    none
}
```

- **Level 1** needs only the first invariant: it proves `xs[mid]` is in bounds and the arithmetic can't overflow.
- **Level 2** adds the two `all` invariants, which carry the meaning of "everything left of `lo` is too small, everything right of `hi` too big". Together with `sorted`, they imply the `ensures`.
- Writing `(lo + hi) / 2` instead would fail at level 1, with a counterexample near `Int`'s maximum: the classic binary search bug, found without a test.

## How it would fit the compiler

A new crate, `verify`, alongside the others of the [architecture](../specs/compiler-architecture.md#parts-of-the-compiler):

```text
SIR (after ownership checking)
  → verification IR: SIR with contracts, invariants and ghost code attached
  → verification conditions, one per function (weakest preconditions)
  → SMT-LIB text → solver (Z3 or cvc5, as a separate process)
  → proven / counterexample / unknown
  → counterexample replayed on the SIR interpreter, to confirm it and produce a test
```

- **Modular and parallel.** Each function is proven on its own, using only its callees' contracts, so functions are verified in parallel, like code generation.
- **Incremental.** The query database ([architecture](../specs/compiler-architecture.md#the-incremental-database)) caches each result by the function's body hash and its callees' interface hashes. Contracts already belong to the interface, so changing a body re-verifies only that function, and changing a contract re-verifies its callers.
- **Deterministic.** Solvers can succeed on one machine and time out on another. The verifier would limit each query by a resource count (a solver option), not by time, so that a proof that passes in CI passes everywhere.
- **Out of the build.** `tsootr build` never waits for a solver. `tsootr verify` is a separate command, run in CI and in the editor on the function being edited.

## Interaction with other features

- **Generics.** A generic function is verified once, against its bounds and the contracts of the trait methods it calls, not once per type it is used with.
- **Traits and capabilities.** Calls to trait methods use the trait's contracts. For capabilities, this means production code and test fakes are verified against the same specification, which strengthens the guarantee chapter 16 already gives.
- **Closures.** A call through a closure has no known contract. A first version would verify closures only where they are inlined into iterator methods (`map`, `filter`, `all`), and treat other calls as unknown.
- **`comptime` and derives.** Code generated by derives and `quote` is verified after expansion, like the code a person writes.
- **GPU kernels.** Kernels are proven race-free today only for common write patterns ([known risks](design-and-research.md#known-risks-and-open-questions), item 6). A kernel is a pure function of its thread index, so proving that two threads never write the same element is a verification condition that this machinery handles. It would close that gap.
- **The system layer** is trusted: its contracts are assumed, never proven.

### Concurrency

Verifying concurrent code is a research field of its own, and a first version would leave it out. One property makes a later step smaller than usual: Tsootr programs have no data races ([concurrency](https://github.com/tsootr/reference/blob/main/concurrency.md)). Between two synchronisation points (a channel operation, taking a `Mutex`), a task's code is sequential and can be verified as such. The remaining question is what holds at the synchronisation points, and a type invariant on the contents of a `Mutex` ("always true when the lock is free") is the usual answer.

## Verification and AI tools

The interest in verification has grown with AI-generated code. Benchmarks of 2025–2026 show what matters:

- **Proof automation matters more than proof power.** In the *vericoding* benchmark (2025), off-the-shelf models produced verified programs from formal specifications for 82 % of the Dafny tasks, 44 % of the Verus tasks (verified Rust) and 27 % of the Lean tasks. Dafny relies on an SMT solver and lets proofs be written in the same syntax as the program. AlgoVeri (2026) reports the same pattern: in Dafny, models work on the logic; in Verus and Lean, they get stuck on syntax and on the proof system. The sketch on this page follows Dafny's style for that reason.
- **A verified program is only as good as its specification.** The vericoding authors found about 9 % of the specifications that passed to be too weak on manual inspection. *Verified but Vacuous* (2026) and VerusEval (2026) study how generated specifications pass the verifier while saying little. A proof that `ensures true` holds is worthless.

Tsootr's existing tools are a partial answer to the second point:

- contracts are still checked while running, and used as oracles by property tests and fuzzing, so a specification is exercised as well as proven;
- mutation testing (`tsootr test --mutate`, [11](https://github.com/tsootr/book/blob/main/11-testing.md#coverage-mutation-testing-and-leak-checks)) reports code changes that no contract and no test notices, which is a direct measure of a weak specification;
- the natural division of labour is that people review the specifications, which are short, and tools write the loop invariants and proofs, which are long.

These numbers come from models available in 2025 and early 2026; newer ones may do better, and the benchmarks measure generation from a given specification, not the writing of the specification itself.

## Costs and risks

The search shares some of these costs: it needs the solver, and floating point and text are hard for it. The concepts, the models of the library, the brittle proofs and the changes to the grammar belong to proofs only. A risk of its own is that a search is mistaken for a proof, which is why its report always names the limit.

- **Concepts.** Tsootr's first principle is "as few concepts as possible" ([reference](https://github.com/tsootr/reference/blob/main/README.md)). The sketch adds `invariant` and `decreases` on loops, ghost code, lemmas and models. They are confined to specifications and invisible to code that doesn't use them, but they are still things to learn.
- **The solver.** An SMT solver is a large external program, against the goal of one self-contained toolchain. Proofs can also be brittle: a change in an unrelated part of a function, or a new solver version, can make a proof fail. This is the most common complaint of verification users.
- **The standard library.** Every type needs a model and every function a contract. For a library as large as Tsootr's ([std](https://github.com/tsootr/lang/blob/main/docs/std/README.md)), this is years of work, and the models must stay in step with the code.
- **Floating point and text.** Both are common in services and hard for solvers. A first version would treat them as opaque values.
- **Error messages.** "Couldn't prove" is a worse message than "fails for this input". Counterexamples help, but a solver that returns *unknown* gives the user nothing to act on.
- **The grammar.** Version 0 is frozen. Every addition above is a deliberate language change, made in the reference first.

## Conclusion

**Conclusion:** formal verification fits Tsootr unusually well, because the memory model removes aliasing, the main source of difficulty, and contracts already provide the specification language. But a proof is the second step. A tool that looks for failures gives most of the benefit first, with no annotations and no change to the language. Both should be separate tools that use the existing contracts, not a change to the type system.

| Idea | Decision, if it were added |
|---|---|
| looking for failures up to a limit, without annotations (`tsootr verify --bounded`) | adopted, and first |
| `tsootr verify`: proofs of levels 1 (no panics) and 2 (contracts hold), modular, SMT-based | adopted, as the second step |
| loop `invariant`, `decreases`, `ghost`, `lemma`, `ensures err:` | adopted, as contextual words in specification positions |
| logical meaning for `all`/`any` in contracts | adopted, instead of a `forall` syntax |
| models of the standard library (`@model`, `@trusted`) | adopted, and the largest job |
| proven clauses removed from builds (`--contracts=unproven`) | adopted |
| counterexamples written as tests (`--emit-test`) | adopted |
| dependent types (types that contain values, like `List<Int, n>`) | rejected: they move the proof into every signature and every type error |
| a proof assistant (Lean, Coq) as the tool users write proofs in | rejected: a second language to learn, and the benchmarks above show models do worse with it |
| separation logic or permissions in user annotations | not needed: exclusivity already provides what they would express |
| refinement types in signatures (`amount: Int where positive`) | rejected, as in chapter 16 (open question 2): it blurs types and contracts |
| verification of concurrent code | left out of a first version |

**A staged path, if it ever happens:**

1. `tsootr fuzz`: random inputs guided by coverage, with panics and contracts as the failures to look for. No solver and no change to the language;
2. symbolic execution on SIR with a limit for loops, and the interpreter to run each finding again. No change to the language;
3. proofs of level 1, for integers and lists, with loop invariants;
4. proofs of level 2, with models for the core collections and `ensures err:`, then ghost code and lemmas, for a few libraries where the guarantee is worth it.

Each stage is useful without the next.

## Prior art

| Tool | Language | Approach | What Tsootr would take from it |
|---|---|---|---|
| Dafny | its own | SMT solver, ghost code in the program's syntax | the overall style: automatic proof, `ghost`, `lemma`, `decreases` |
| SPARK | a subset of Ada | SMT solvers through Why3; levels of adoption | the ladder of assurance levels; level 1 as the default target |
| Verus | Rust | SMT solver; specification, proof and executable modes | modular proof, ghost code erased after checking |
| Creusot | Rust | translation to Why3 as functional code | reading mutation as pure functions |
| Aeneas | Rust | translation of safe Rust to pure functions in Lean | the same idea, simpler in Tsootr because borrows are second-class |
| Prusti | Rust | permissions in the Viper verifier, hidden from users | confirmation that ownership can replace user-written permissions |
| Kani | Rust | bounded model checking | `--bounded`: counterexamples with no annotations |
| KLEE, SAGE | C, and x86 programs | symbolic execution | a solver finds the inputs that random ones miss |
| Pulse-X | C | incorrectness logic | report only what certainly can fail |
| Eiffel, Racket | their own | contracts checked while running, with blame | already in Tsootr |

## References

- K. R. M. Leino, *Dafny: An Automatic Program Verifier for Functional Correctness* (2010), and the Dafny reference manual: <https://dafny.org>
- AdaCore and Thales, *Implementation Guidance for the Adoption of SPARK*: <https://www.adacore.com/uploads/books/pdf/Spark-Guidance-1.2-web.pdf>
- A. Lattuada et al., *Verus: Verifying Rust Programs using Linear Ghost Types* (OOPSLA 2023): <https://arxiv.org/abs/2303.05491>
- S. Ho, J. Protzenko, *Aeneas: Rust Verification by Functional Translation* (ICFP 2022): <https://arxiv.org/abs/2206.07185>
- X. Denis, J.-H. Jourdan, C. Marché, *Creusot: a Foundry for the Deductive Verification of Rust Programs* (2022)
- V. Astrauskas et al., *Prusti* and the Viper verification infrastructure: <https://www.pm.inf.ethz.ch/research/prusti.html>
- *Kani: A Model Checker for Rust* (ASE 2026 Industry Showcase): <https://arxiv.org/abs/2607.01504>
- P. W. O'Hearn, *Incorrectness Logic* (POPL 2020): <https://doi.org/10.1145/3371078>
- *Pulse-X*, in *Finding Real Bugs in Big Programs with Incorrectness Logic* (OOPSLA 2022): <https://discovery.ucl.ac.uk/id/eprint/10146384/1/3527325.pdf>
- *KLEE: Unassisted and Automatic Generation of High-Coverage Tests for Complex Systems Programs* (OSDI 2008): <https://www.usenix.org/legacy/event/osdi08/tech/full_papers/cadar/cadar_html/index.html>
- P. Godefroid, M. Y. Levin, D. Molnar, *Automated Whitebox Fuzz Testing* (NDSS 2008), about SAGE: <https://www.ndss-symposium.org/wp-content/uploads/2017/09/Automated-Whitebox-Fuzz-Testing-paper-Patrice-Godefroid.pdf>
- *A benchmark for vericoding: formally verified program synthesis* (2025): <https://arxiv.org/abs/2509.22908>
- *AlgoVeri: An Aligned Benchmark for Verified Code Generation on Classical Algorithms* (2026): <https://arxiv.org/abs/2602.09464>
- *Verified but Vacuous: Three Failure Surfaces of LLM-Driven Verified Code Generation* (2026): <https://arxiv.org/abs/2611.05590>
- *VerusEval: Evaluating LLM-Generated Verus Specifications Beyond Verifier Acceptance* (2026): <https://arxiv.org/abs/2610.26464>
- *AutoVerus: Automated Proof Generation for Rust Code* (2024): <https://arxiv.org/abs/2409.13082>
