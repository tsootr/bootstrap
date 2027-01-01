//! Programs with tasks, for the tests of the interpreter and of compiled
//! programs.

/// `n("a")` gives a value that writes `drop a` when it is destroyed.
const SHARED: &str = r#"
struct N(Str);
impl Drop for N with Stdio { fn drop(mut self) -> () { println("drop {self.0}"); } }
fn n(s: Str) -> N with Stdio => N(s.copy());

@derive(Error, Debug, Eq)
variant Bad { @{ msg: "odd {n}" } Odd(n: Int), @{ msg: "named {s}" } Named(s: Str) }
fn even(n: Int) -> Int fails Bad { if n % 2 == 1 { fail .Odd(n) } n }

/// Gives way to the other tasks.
fn turn() -> () { scope { spawn {} } }

/// Never ends by itself.
fn busy(name: Str) -> () with Stdio {
    val x = n(name);
    defer println("defer {name}");
    loop { turn(); }
}
"#;

/// The whole program for `body`: that of `main`, or several items with it.
/// An import comes first.
pub fn source(body: &str) -> String {
    let (imports, body) = match body.split_once("\n// ---\n") {
        Some((imports, body)) => (imports, body),
        None => ("", body),
    };
    match body.contains("fn main(") {
        true => format!("{imports}{SHARED}{body}"),
        false => format!("{imports}{SHARED}fn main() -> () {{\n{body}\n}}\n"),
    }
}

/// The groups, and in each the programs by their name.
pub const GROUPS: &[(&str, &[(&str, &str)])] = &[
    (
        "scopes",
        &[
            (
                "the block runs first, then the tasks in order",
                r#"
    scope {
        spawn println("one");
        spawn { println("two"); turn(); println("two again"); }
        spawn println("three");
        println("block");
    }
    println("end");"#,
            ),
            (
                "results",
                r#"
    val a = [1, 2];
    val total = scope {
        val x = spawn a.len();
        val y = spawn { turn(); a[1] };
        x.join() * 10 + y.join()
    };
    println("{total}");"#,
            ),
            (
                "a result that nobody asks for is destroyed",
                r#"
    scope { spawn n("lost"); println("block"); }
    println("end");"#,
            ),
            (
                "values that move into a task, and borrows",
                r#"
    val mine = n("mine");
    val gift = n("gift");
    mut log = ["a"];
    scope {
        spawn { val g = gift; println("{g.0} and {mine.0}"); }
        spawn log.push("b");
        val inner = n("inner");
        spawn println("{inner.0}");
        println("block");
    }
    println("{log} {mine.0}");"#,
            ),
            (
                "the items of a loop",
                r#"
    mut xs = [[1], [2, 3], []];
    scope { for mut x in xs { spawn x.push(9); } }
    scope { for (i, x) in own xs.enumerate() { spawn println("{i}: {x}"); } }"#,
            ),
            (
                "a task that never waits gives way",
                r#"
    val done = SharedPtr.new(0);
    scope {
        spawn { mut i = 0; while i < 5000 { i += 1; } println("long"); }
        spawn println("short");
    }"#,
            ),
            (
                "leaving a scope early waits",
                r#"
fn f(c: Int) -> Int with Stdio {
    val a = n("a");
    for i in 0..3 {
        val b = n("b{i}");
        scope {
            spawn { turn(); println("task {i}"); }
            if c == 0 { continue }
            if c == 1 { break }
            if c == 2 { return 7 }
        }
        println("not reached");
    }
    0
}
fn main() -> () { println("= {f(0)}"); println("= {f(1)}"); println("= {f(2)}"); }"#,
            ),
            (
                "a spawner",
                r#"
fn walk(s: Spawner, n: Int) -> () with Stdio {
    println("node {n}");
    if n < 4 { s.spawn walk(s, 2 * n); s.spawn walk(s, 2 * n + 1); }
}
fn main() -> () {
    scope as s { walk(s, 1); println("block"); }
    println("end");
}"#,
            ),
            (
                "is_done and cancel",
                r#"
    scope {
        val t = spawn busy("t");
        val u = spawn 5;
        turn();
        turn();
        println("{t.is_done()} {u.is_done()}");
        t.cancel();
        println("cancelled");
    }
    println("end");"#,
            ),
        ],
    ),
    (
        "failures",
        &[
            (
                "an error stops the other tasks and the block",
                r#"
fn f(k: Int) -> Int fails Bad with Stdio {
    val a = n("a");
    scope {
        val b = n("b");
        spawn busy("other");
        spawn { try even(k); }
        for i in 0..4 { turn(); }
        println("the block ends");
        if k == 2 { fail .Odd(0) }
    }
    println("not reached");
    k
}
fn main() -> () {
    f(3) catch e { println("{e:?}"); 0 };
    f(2) catch e { println("{e:?}"); 0 };
}"#,
            ),
            (
                "a catch after the scope",
                r#"
    val x = scope { spawn { try even(1); } 5 } catch e { println("{e:?}"); 6 };
    println("{x}");
    val y = scope { spawn { try even(2); } 5 } catch e { println("{e:?}"); 6 };
    println("{y}");"#,
            ),
            (
                "only the first error counts",
                r#"
    scope {
        spawn { turn(); fail Bad.Named(s: "second".copy()) }
        spawn { fail Bad.Named(s: "first".copy()) }
        spawn { defer { _ = 1; } fail Bad.Named(s: "third".copy()) }
    } catch e { println("{e:?}"); };"#,
            ),
            (
                "the error of a joined task goes to its join",
                r#"
fn f(a: Int, b: Int) -> Int fails Bad with Stdio {
    scope {
        val x = spawn even(a);
        val y = spawn { turn(); try even(b) };
        val first = x.join() catch { _ => { println("caught"); 100 } };
        first + try y.join()
    }
}
fn main() -> () {
    println("{f(2, 4) catch -1}");
    println("{f(1, 4) catch -1}");
    println("{f(1, 5) catch -1}");
}"#,
            ),
            (
                "scopes in scopes",
                r#"
fn f() -> () fails Bad with Stdio {
    val a = n("a");
    scope {
        val b = n("b");
        spawn busy("outer task");
        scope {
            val c = n("c");
            spawn busy("inner task");
            spawn { turn(); try even(9); }
            loop { turn(); }
        }
    }
}
fn g() -> () fails Bad with Stdio {
    scope {
        spawn { turn(); try even(7); }
        scope { spawn busy("inner"); val d = n("d"); loop { turn(); } }
    }
}
fn deep(k: Int) -> () with Stdio {
    val x = n("deep {k}");
    if k == 0 { busy("deepest"); } else { deep(k - 1); }
}
fn h() -> () fails Bad with Stdio {
    scope { spawn { turn(); try even(5); } deep(2); }
}
fn main() -> () {
    f() catch e { println("{e:?}"); };
    g() catch e { println("{e:?}"); };
    h() catch e { println("{e:?}"); };
}"#,
            ),
            (
                "a panic goes on from the scope",
                r#"
fn main() -> () {
    val a = n("a");
    defer println("defer main");
    scope {
        spawn busy("other");
        spawn { panic("boom"); }
        val b = n("b");
        loop { turn(); }
    }
}"#,
            ),
            (
                "isolate stops a panic, and no cancellation",
                r#"
fn main() -> () {
    val r = isolate(fn() => { scope { spawn { panic("boom"); } loop { turn(); } } 1 });
    match r { .ok(x) => println("{x}"), .err(e) => println("stopped: {e.message}") }
    scope {
        val t = spawn { _ = isolate(fn() => busy("in isolate")); println("not reached"); };
        turn();
        t.cancel();
    }
    println("end");
}"#,
            ),
            (
                "a cancelled task stops at its first output",
                r#"
fn main() -> () {
    scope {
        val t = spawn { val x = n("x"); defer println("defer"); println("not reached {x.0}"); };
        t.cancel();
        println("cancelled");
    }
    println("end");
}"#,
            ),
            (
                "cleaning up waits as usual",
                r#"
fn f() -> () with Stdio {
    defer { scope { spawn { turn(); println("cleaned up"); } } }
    busy("f");
}
fn main() -> () {
    scope { val t = spawn f(); turn(); t.cancel(); println("cancelled"); }
    println("end");
}"#,
            ),
            (
                "a panic while cleaning up",
                r#"
fn main() -> () {
    scope {
        val t = spawn { defer { panic("second"); } busy("t"); };
        turn();
        t.cancel();
    }
}"#,
            ),
        ],
    ),
    (
        "time",
        &[
            (
                "the clock moves only when every task waits",
                r#"
    val start = Instant.now();
    scope {
        spawn { sleep(20ms); println("b at {start.elapsed()}"); }
        spawn { sleep(10ms); println("a at {start.elapsed()}"); sleep(1h); println("c at {start.elapsed()}"); }
        spawn { sleep(20ms); println("b2 at {start.elapsed()}"); }
        sleep(0s);
        sleep(-1s);
        println("block at {start.elapsed()}");
    }
    val t = Time.from_unix(10);
    println("{t + 90s - t} {t - 3s < t} {(t - 3s) - t} {Time.now() - Time.now()}");"#,
            ),
            (
                "timeouts",
                r#"
    println("{timeout(1s) { sleep(1ms); "in time" } catch { _ => "late" }}");
    println("{timeout(1s) { val x = n("x"); defer println("defer"); sleep(2s); "in time" } catch { e => "{e}" }}");
    val inner = timeout(1s) { timeout(1h) { sleep(2h); 1 } catch { _ => 2 } } catch { _ => 3 };
    val outer = timeout(1h) { timeout(1s) { sleep(2h); 1 } catch { _ => 2 } } catch { _ => 3 };
    println("{inner} {outer}");
    val failed = timeout(1s) { try even(3) } catch { Bad.Odd(n) => n, TimedOut => 0, _ => 1 };
    println("{failed}");
    timeout(1s) { spawn { sleep(2s); println("never"); }; spawn { sleep(1ms); println("task"); }; }
        catch { _ => println("tasks of the block stopped") };
    val zero = timeout(0s) { 1 } catch { _ => 0 };
    println("zero {zero}");"#,
            ),
            (
                "a timeout borrows, moves, and isn't another task for `Send`",
                r#"
    val shared = SharedPtr.new(5);
    mut count = 0;
    val moved = n("moved");
    val five = timeout(1s) { count += 1; val m = moved; println("in"); shared.copy() } catch { _ => return };
    println("{count} {five}");
    val r = timeout(1s) { return 7; } catch { _ => 0 };
    println("{r}");"#,
            ),
            (
                "a panic in a timeout",
                r#"
    val x = n("x");
    _ = timeout(1s) { sleep(1ms); panic("inside"); 1 } catch 0;"#,
            ),
            (
                "a race",
                r#"
    val won = race {
        spawn { val x = n("slow"); sleep(3ms); n("result slow") };
        spawn { sleep(1ms); n("result fast") }
    };
    println("won {won.0}");
    val second = race { spawn { sleep(1ms); try even(1) }; spawn { sleep(2ms); 20 } } catch { _ => -1 };
    println("{second}");
    val none_won = race { spawn { sleep(2ms); try even(1) }; spawn { sleep(1ms); try even(3) } }
        catch { .Odd(n) => n, _ => 0 };
    println("first failure {none_won}");
    race { spawn println("unit"); spawn { sleep(1ms); println("never"); } };"#,
            ),
            (
                "a panic in a race",
                r#"
    race { spawn { defer println("stopped"); sleep(1h); }; spawn panic("lost") };"#,
            ),
            (
                "stopping a computation",
                r#"
    val steps = timeout(0s) { mut k = 0; while k >= 0 { check_cancel(); k += 1; } k } catch { _ => -1 };
    println("{steps}");"#,
            ),
        ],
    ),
    (
        "channels",
        &[
            (
                "a full channel",
                r#"
    val (tx, rx) = channel<Int>(capacity: 2);
    scope {
        spawn { for i in 0..4 { tx.send(i) catch {}; println("sent {i}"); } tx.close(); }
        spawn { for x in rx { println("got {x}"); } println("closed"); }
    }"#,
            ),
            (
                "handing over",
                r#"
    val (tx, rx) = channel<Str>(capacity: 0);
    scope {
        spawn { tx.send("a") catch {}; println("a taken"); tx.send("b") catch {}; println("b taken"); }
        sleep(1ms);
        println("receiving");
        println("{rx.recv():?}");
        sleep(1ms);
        println("{rx.try_recv():?} {rx.try_recv():?}");
        _ = tx.try_send("c") catch { Full => println("nobody waits"), _ => {} };
    }"#,
            ),
            (
                "several senders and the last one closes",
                r#"
    val (tx, rx) = channel<Int>(capacity: 1);
    scope {
        for i in 0..3 { val mine = tx.copy(); spawn { mine.send(i) catch {}; val last = mine; } }
        val first = tx;
        spawn { val gone = first; }
        for x in rx { println("got {x}"); }
    }
    println("done");"#,
            ),
            (
                "what is left in a channel",
                r#"
    val (tx, rx) = channel<N>(capacity: 2);
    tx.send(n("one")) catch {};
    tx.send(n("two")) catch {};
    tx.try_send(n("four")) catch { Closed => println("closed"), Full => println("full") };
    tx.close();
    tx.send(n("three")) catch { e => println("{e}") };
    println("{rx.len()}");
    if rx.recv() is some(x) { println("took {x.0}"); }
    println("end");"#,
            ),
            (
                "a receiver that is gone",
                r#"
    val (tx, rx) = channel<Int>(capacity: 0);
    scope {
        spawn { tx.send(1) catch { e => println("{e}") }; }
        spawn { val gone = rx; sleep(1ms); }
    }"#,
            ),
            ("a negative capacity", r#"_ = channel<Int>(capacity: -1);"#),
        ],
    ),
    (
        "select",
        &[
            (
                "the first that is ready",
                r#"
    val (tx, rx) = channel<Int>(capacity: 1);
    val (stop, stopped) = channel<()>(capacity: 0);
    scope {
        spawn { tx.send(1) catch {}; sleep(5ms); tx.send(2) catch {}; sleep(1ms); stop.send(()) catch {}; }
        loop {
            select {
                x = rx.recv() => println("got {x ?? break}"),
                _ = stopped.recv() => break,
                after(2ms) => println("idle"),
            }
        }
    }
    println("end");"#,
            ),
            (
                "sending, with a value that isn't sent",
                r#"
    val (tx, rx) = channel<N>(capacity: 1);
    for i in 0..2 {
        select {
            _ = tx.send(n("v{i}")) catch {} => println("sent {i}"),
            default => println("full {i}"),
        }
    }
    println("end");"#,
            ),
            (
                "errors of an arm",
                r#"
fn send(tx: Sender<Int>) -> Str fails Closed { select { _ = try tx.send(1) => "sent" } }
fn main() -> () {
    val (tx, rx) = channel<Int>(capacity: 1);
    println(send(tx) catch { _ => "closed" });
    tx.close();
    println(send(tx) catch { _ => "closed" });
    println(select { x = rx.recv() => "{x:?}" });
    println(select { x = rx.recv() => "{x:?}" });
}"#,
            ),
            (
                "a rendezvous between two selects",
                r#"
    val (tx, rx) = channel<Int>(capacity: 0);
    scope {
        spawn { select { _ = tx.send(7) catch {} => println("sent") } }
        spawn { select { x = rx.recv() => println("got {x:?}") } }
    }"#,
            ),
            (
                "the choice is fair, and the same in each run",
                r#"
    val (a_tx, a) = channel<Int>(capacity: 100);
    val (b_tx, b) = channel<Int>(capacity: 100);
    for i in 0..100 { a_tx.send(i) catch {}; b_tx.send(i) catch {}; }
    mut left = 0;
    for _ in 0..100 { select { _ = a.recv() => { left += 1; }, _ = b.recv() => {} } }
    println("{left > 30 && left < 70}");"#,
            ),
            (
                "a select that is cancelled",
                r#"
    val (tx, rx) = channel<N>(capacity: 0);
    _ = timeout(1ms) { select { _ = tx.send(n("kept")) catch {} => 1 } } catch { _ => 0 };
    println("end");"#,
            ),
            (
                "a closed channel doesn't keep a waiting sender out",
                r#"
    val (a, from_a) = channel<Int>(capacity: 0);
    val (b, from_b) = channel<Int>(capacity: 0);
    b.close();
    mut got = 0;
    mut closed = 0;
    scope {
        spawn { for i in 0..20 { a.send(i) catch {}; } }
        while got < 20 {
            select {
                x = from_a.recv() => { got += 1; if (x ?? 0) % 10 == 9 { println(x ?? 0); } },
                _ = from_b.recv() => { closed += 1; turn(); },
            }
        }
    }
    println(closed > 5 && closed < 60);"#,
            ),
        ],
    ),
    (
        "parallel_for",
        &[
            (
                "each pass changes its own item",
                r#"
struct Grid { cells: List<Int>, w: Int }
fn main() -> () {
    val xs = [1, 2, 3];
    mut out = [0, 0, 0];
    parallel for i, x in xs.enumerate() { out[i] = x * x; }
    println("{out}");
    mut g = Grid { cells: [1, 2, 3], w: 2 };
    parallel for i in 0..3 { g.cells[i] += i; if i == 1 { return; } g.cells[i] *= 10; }
    println("{g.cells} {g.w}");
    mut words = ["a", "b"];
    parallel for mut w in words { turn(); w += "!"; }
    println("{words}");
    mut rows = [[1, 2], [3, 4]];
    for k in 0..2 { parallel for i in 0..rows.len() { for mut c in rows[i] { c *= 2; } } }
    println("{rows}");
}"#,
            ),
            (
                "the passes run at the same time",
                r#"
    val start = Instant.now();
    parallel(chunk: 1, workers: 2) for i in 1..=3 { println("start {i}"); sleep(10ms * i); println("end {i}"); }
    println("{start.elapsed()}");"#,
            ),
            (
                "items that move into the passes",
                r#"
    val all = [n("a"), n("b")];
    parallel for x in own all { val mine = x; println("has {mine.0}"); }
    println("end");"#,
            ),
            (
                "an error cancels the others",
                r#"
fn work() -> () fails Bad with Clock, Stdio {
    parallel for i in 0..3 {
        defer println("leaves {i}");
        sleep(1ms * (3 - i));
        _ = try even(i);
    }
    println("never");
}
fn main() -> () { work() catch { e => println("{e:?}") }; }"#,
            ),
            (
                "a panic",
                r#"parallel for i in 0..2 { if i == 1 { panic("pass {i}"); } }"#,
            ),
        ],
    ),
    (
        "sync",
        &[
            (
                "one task at a time has the lock",
                r#"import std/sync.{Mutex};
// ---
    val m = Mutex.new(0);
    scope {
        for i in 0..3 {
            spawn m.lock(fn(mut x) => { println("{i} in"); turn(); x += 1; println("{i} out"); });
        }
        turn();
        println("{m.try_lock(fn(mut x) => x):?}");
    }
    println("{m.try_lock(fn(mut x) => x):?} {m.into_inner()}");"#,
            ),
            (
                "the lock comes back after an error, a panic and a cancellation",
                r#"import std/sync.{Mutex};
// ---
fn main() -> () {
    val m = Mutex.new(n("value"));
    m.lock(fn(mut x) => { _ = try even(1); }) catch { e => println("{e:?}") };
    println("{isolate(fn() => { m.lock(fn(mut x) => { panic("inside"); }); }).is_err()}");
    _ = timeout(1ms) { m.lock(fn(mut x) => sleep(1h)); 1 } catch { _ => 0 };
    println("{m.lock(fn(mut x) => x.0.len())}");
}"#,
            ),
            (
                "locking twice",
                r#"import std/sync.{Mutex};
// ---
    val m = Mutex.new(1);
    println("{m.try_lock(fn(mut a) => m.try_lock(fn(mut b) => a + b)):?}");"#,
            ),
            (
                "atomics",
                r#"import std/sync.{Atomic};
// ---
    val total = SyncSharedPtr.new(Atomic<Int>.new(0));
    parallel for i in 1..=100 { total.add(i); }
    println("{total.load()} {total.sub(50)} {total.swap(7)} {total.load()}");
    println("{total.compare_swap(7, 8)} {total.compare_swap(7, 9)}");
    val flag = Atomic.new(false);
    flag.store(true);
    println("{flag.load()}");
    val small = Atomic<UInt8>.new(0);
    _ = small.sub(1);"#,
            ),
        ],
    ),
];
