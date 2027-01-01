//! The errors of the pass. Every marked line has one error, with the code
//! in the comment, and no other line has any.

mod common;

use base::assert_snapshot;

/// Compares the errors of `source` with the comments in it.
fn errors(source: &str) -> String {
    let (found, _) = common::own(source);
    let marked: Vec<(usize, &str)> = source
        .lines()
        .enumerate()
        .filter_map(|(i, l)| Some((i + 1, l.split_once("// E")?.1.trim())))
        .collect();
    let mut at: Vec<(usize, String)> = found
        .iter()
        .map(|d| {
            let code = d.split(['[', ']']).nth(1).unwrap_or_default();
            let place = d.lines().nth(1).unwrap_or_default();
            let line = place.split(':').nth(1).unwrap_or_default();
            (line.parse().unwrap_or(0), code[1..].to_string())
        })
        .collect();
    at.sort();
    let at: Vec<(usize, &str)> = at.iter().map(|(l, c)| (*l, c.as_str())).collect();
    let text = found.join("\n");
    assert_eq!(at, marked, "\n{text}");
    text
}

macro_rules! errors {
    ($($name:ident, $file:literal, $source:literal;)*) => {$(
        #[test]
        fn $name() {
            assert_snapshot!($file, errors($source));
        }
    )*};
}

errors! {
    never_reached, "errors_never_reached", r#"
struct Paper { id: Int }
struct Two { n: Int, f: Paper }
fn eat(own f: Paper) -> Int => f.id;
fn literal(own f: Paper) -> Int {
    val g = f;
    val p = Two {
        n: f.id, // E0301
        f: { return 3; },
    };
    1
}
fn operator(own f: Paper) -> Int {
    val g = f;
    f.id + { return 3; } // E0301
}
fn list(own f: Paper) -> List<Int> {
    val g = f;
    [
        f.id, // E0301
        panic("no"),
    ]
}
fn borrowed(f: Paper) -> Two {
    Two {
        f, // E0303
        n: { return Two { n: 1, f: Paper { id: 1 } }; },
    }
}
fn compound(own f: Paper) -> () {
    mut a = f;
    a.id // E0301
        += eat(a);
}
fn discarded(own f: Paper, c: Bool) -> () {
    val g = f;
    f;
    { f }
    if c { f } else { g };
    _ = g;
}
"#;
    kept, "errors_kept", r#"
struct Router { routes: List<fn(Int) -> Int> }
impl Router { fn add(mut self, own f: fn(Int) -> Int) -> () { self.routes.push(f); } }
struct Button { on: fn() -> Int }
fn lent(f: fn() -> Int) -> () {
    scope { spawn f(); } // E0902
}
fn owned(own f: fn() -> Int) -> () { scope { spawn f(); spawn f(); } }
fn run(f: fn() -> ()) -> () { f(); }
fn call(f: fn() -> Int) -> Int { f() }
fn deeper(f: fn() -> Int) -> () {
    run(fn() {
        scope { spawn f(); } // E0902
    });
}
fn owned_deeper(own f: fn() -> Int) -> () { run(fn() { scope { spawn f(); } }); }
fn generic<T: Send>(x: T) -> () {}
fn passed_on(f: fn() -> Int) -> () {
    generic(f); // E0902
}
fn returned(own r: SharedPtr<Int>) -> fn() -> Int {
    fn() => r.count() // E0902
}
fn stored(own r: SharedPtr<Int>, own t: Router) -> () {
    t.add(fn(n) => n + r.count()); // E0902
    val b = Button { on: fn() => r.count() }; // E0902
    val fs = [fn() => 1, fn() => r.count()]; // E0902
    val o = some(fn() => r.count()); // E0902
}
fn through_variables(own r: SharedPtr<Int>, c: Bool) -> () {
    mut f = fn() => 1;
    if c { f = fn() => r.count(); } // E0902
    val g = f;
    val b = Button { on: g };
    val h = if c { fn() => 1 } else { fn() => r.count() }; // E0902
    generic(h);
}
fn from_inside(own r: SharedPtr<Int>) -> () {
    mut f = fn() => 1;
    run(fn() { f = fn() => r.count(); }); // E0902
}
fn nested(own r: SharedPtr<Int>) -> () {
    val f = fn() => r.count();
    val g = fn() => f() + 1;
    scope { spawn g(); } // E0902
}
fn fine(own r: SharedPtr<Int>, own a: SyncSharedPtr<Int>, own t: Router) -> Int {
    val f = fn() => r.count();
    val g = f;
    t.add(fn(n) => n + a.count());
    scope { for h in t.routes { spawn h(1); } }
    [1, 2].map(fn(n) => n + r.count()).len() + call(g) + call(fn() => g())
}
"#;
    functions, "errors_functions", r#"
@derive(Error, Debug) variant Bad { @{ msg: "oops" } Oops }
struct Button { on: fn() -> Int }
fn run(f: fn() -> Int fails Bad) -> () {}
fn run_and(mut g: fn() -> Int, f: fn() -> Int fails Bad) -> () {}
fn take_fn(own f: fn() -> Int fails Bad) -> () {}
fn lent(f: fn() -> Int) -> () { run(f); run(f); }
fn field(own b: Button) -> Button { run(b.on); b }
fn changed_fn(own k: Str) -> () {
    mut f: fn() -> Int = fn() => k.len();
    run(f);
    run_and(&f, f); // E0310
    run_and(&f, fn() => f()); // E0310
}
fn given_fn(own k: Str) -> () {
    val f: fn() -> Int = fn() => k.len();
    take_fn(f);
    run(f); // E0301
}
fn not_owned_fn(f: fn() -> Int) -> () {
    take_fn(f); // E0303
}
"#;
    conversions, "errors_conversions", r#"
trait Named { fn name(self) -> Str; }
impl Named for File { fn name(self) -> Str => self.name.copy(); }
struct Local { r: SharedPtr<Int> }
impl Show for Local { fn show(self) -> Str => "local"; }
impl Debug for Local { fn debug(self) -> Str => "Local"; }
impl Error for Local {}
fn see(x: Named) -> () {}
fn maybe(x: Option<File>) -> () {}
fn lent(x: Named, mut y: File) -> () {}
fn take(own x: Named) -> () {}
fn failed(x: Error) -> () {}
fn failed_maybe(x: Option<Error>) -> () {}
fn borrowed(own f: File) -> File { see(f); maybe(f); f }
fn passed_on(f: File) -> () { see(f); maybe(f); }
fn changed(own f: File) -> () {
    mut g = f;
    lent(g, &g); // E0310
}
fn given(own f: File) -> () {
    take(f);
    log(f.name); // E0301
}
fn not_owned(f: File) -> () {
    take(f); // E0303
}
fn not_send(l: Local) -> () {
    failed(l); // E0902
    failed_maybe(l); // E0902
}
"#;
    through_wrappers, "errors_wrappers", r#"
struct User { name: Str, tags: List<Str> }
impl User { fn give(own self) -> List<Str> => self.tags; }
variant Tree { Leaf(List<Str>), Node(SinglePtr<Tree>, SinglePtr<Tree>) }
fn save_all(own xs: List<Str>) -> () {}
fn a(own x: SinglePtr<User>, own r: SharedPtr<User>) -> List<Str> {
    save_all(r.tags); // E0303
    save_all(x.tags); // E0303
    save(r.name);
    save(x.name);
    x.give() // E0303
}
fn b(own t: SinglePtr<Tree>) -> List<Str> => match t { .Leaf(s) => s, _ => [] }; // E0303
fn c(own x: SinglePtr<User>) -> List<Str> => x.into_inner().give();
fn d(own r: SharedPtr<User>) -> (SharedPtr<User>, SharedPtr<User>) => (r, r);
"#;
    moves, "errors_moves", r#"
fn after_move(own f: File) -> () {
    keep(f);
    log(f.name); // E0301
}
struct Team { names: List<Str> }
fn save_all(own xs: List<Str>) -> () {}
fn could_copy(own xs: List<Str>) -> Int {
    save_all(xs); // E0302
    xs.len()
}
fn in_field(own xs: List<Str>) -> Int {
    val t = Team { names: xs }; // E0302
    xs.len() + t.names.len()
}
fn texts(own s: Str, o: Option<Str>, t: (Str, Int)) -> (Option<Str>, (Str, Int)) {
    save(s);
    log(s);
    (o, t)
}
fn one_branch(own f: File, c: Bool) -> () {
    if c { keep(f); }
    keep(f); // E0301
}
fn loops(own f: File) -> () {
    for i in 0..2 {
        keep(f); // E0301
    }
}
fn loops_copy(own xs: List<Str>) -> () {
    while xs.len() > 0 {
        save_all(xs); // E0302
    }
}
fn left_the_loop(own f: File) -> () {
    for i in 0..2 { keep(f); return; }
}
fn twice(own f: File) -> (File, File) {
    (f, f) // E0301
}
fn part(own p: Pair) -> Pair {
    keep(p.left);
    p // E0301
}
fn other_part(own p: Pair) -> File { keep(p.left); p.right }
fn deferred(own f: File) -> () {
    defer log(f.name); // E0301
    keep(f);
}
fn lend_first(mut xs: List<Str>, own f: fn() -> Int) -> Int => xs.len() + f();
fn same_call(own xs: List<Str>) -> Int {
    mut ys = xs;
    lend_first(&ys, fn() => ys.len()) // E0302
}
fn swapped(own f: fn() -> Int, mut xs: List<Str>) -> Int => xs.len() + f();
fn same_call_after(own xs: List<Str>) -> Int {
    mut ys = xs;
    swapped(fn() => ys.len(), &ys) // E0302
}
fn lend_and_take(a: File, own b: File) -> () { keep(b); }
fn same_call_moved(own f: File) -> () {
    lend_and_take(f, f); // E0301
}
fn deferred_after_a_change(own f: File, own g: File) -> () {
    defer log(f.name);
    val old = f;
    f = g;
    keep(old);
}
"#;
    owners, "errors_owners", r#"
val TITLES: List<Str> = ["t"];
struct Team { names: List<Str>, lead: Str }
impl Drop for Team { fn drop(mut self) -> () {} }
fn parameter(f: File) -> () {
    keep(f); // E0303
}
fn field(t: Pair) -> File {
    t.left // E0303
}
fn list_field(t: Team) -> List<Str> {
    t.names // E0303
}
fn element(fs: List<List<Str>>) -> List<Str> {
    fs[0] // E0303
}
fn texts(f: File, xs: List<Str>, t: Team) -> List<Str> { [f.name, xs[0], t.lead] }
fn owned_element(own fs: List<File>) -> File {
    fs[0] // E0303
}
fn loop_variable(fs: List<File>) -> () {
    for f in fs {
        keep(f); // E0303
    }
}
fn owned_loop(own fs: List<File>) -> () { for f in own fs { keep(f); } }
fn pattern(o: Option<File>) -> () {
    if o is some(f) {
        keep(f); // E0303
    }
}
fn module() -> List<Str> {
    TITLES // E0303
}
fn from_guard(own t: Team) -> List<Str> {
    t.names // E0303
}
fn run(f: fn() -> ()) -> () { f(); }
fn captured(own f: File) -> () {
    run(fn() => keep(f)); // E0303
}
fn not_refilled(mut f: File) -> () {
    keep(f); // E0303
}
fn refilled(mut f: File) -> File { val old = f; f = File { name: "" }; old }
fn refilled_too_late(mut f: File) -> () {
    val old = f; // E0303
    f = file("b");
    keep(old);
}
fn refilled_first(mut f: File) -> () {
    val old = f;
    f = File { name: "" };
    keep(old);
    keep(f); // E0303
}
"#;
    assignment, "errors_assignment", r#"
fn never() -> Int {
    val x: Int;
    x // E0304
}
fn one_way(c: Bool) -> Int {
    val x: Int;
    if c { x = 1; }
    x // E0304
}
fn all_ways(c: Bool) -> Int { val x: Int; if c { x = 1; } else { x = 2; } x }
fn again(c: Bool) -> Int {
    val x: Int;
    x = 1;
    if c {
        x = 2; // E0304
    }
    x
}
fn in_loop() -> () {
    val x: Int;
    for i in 0..3 {
        x = i; // E0304
    }
}
fn can_change() -> Int { mut x: Int; x = 1; x = 2; x }
fn owned() -> () {
    val f: File;
    log(f.name); // E0304
}
"#;
    escaping, "errors_escaping", r#"
fn stays(own f: fn() -> ()) -> () { f(); }
fn runs(f: fn() -> ()) -> () { f(); }
fn changes() -> Int {
    mut n = 0;
    stays(fn() => n += 1); // E0305
    runs(fn() => n += 1);
    n
}
fn calls_mut() -> () {
    mut f = file("a");
    stays(fn() => fill(&f)); // E0305
}
"#;
    matched_in_place, "errors_matched_in_place", r#"
fn change(mut o: Option<File>) -> () {
    guard &o is some(mut f) else { return; }
    f.name = "a";
    o = none; // E0310
    f.name = "b";
}
fn done(mut o: Option<File>) -> () {
    guard &o is some(mut f) else { return; }
    f.name = "a";
    o = none;
    if &o is some(mut g) && g.name == "" { g.name = "b"; } else { o = none; }
}
fn gives(mut o: Option<File>) -> () {
    if &o is some(mut f) { keep(f); } // E0303
}
fn other_field(mut p: Pair, mut o: Option<Int>) -> () {
    while &o is some(mut n) { n += 1; p.n = n; }
}
"#;
    guards, "errors_guards", r#"
fn eat(own f: File) -> Bool => true;
fn make() -> Option<File> => none;
fn moves(own o: Option<File>) -> () {
    match o { some(f) if eat(f) => {}, _ => {} } // E0303
}
fn part_of_it(own o: Option<Pair>) -> () {
    match o { some(p) if p is Pair { left, .. } && eat(left) => {}, _ => {} } // E0303
}
fn looks(own o: Option<File>) -> () {
    match o { some(f) if f.name == "a" => keep(f), some(f) => keep(f), none => {} }
}
fn its_own(n: Int) -> () {
    match n { 1 if make() is some(f) && eat(f) => {}, _ => {} }
}
"#;
    entries, "errors_entries", r#"
@derive(Copy)
struct Item { xs: List<Int>, n: Int }
fn give(m: Map<Str, Item>) -> Option<Item> {
    if m["a"] is some(i) { return i; } // E0303
    m["a"]
}
fn read(mut m: Map<Str, File>) -> () {
    if m["a"] is some(f) {
        m["b"] = file("b"); // E0310
        log(f.name);
    }
    if m["a"] is some(f2) { log(f2.name); m.clear(); }
}
fn changed(mut m: Map<Str, File>) -> () {
    guard &m["a"] is some(mut f) else { return; }
    _ = m.remove("a"); // E0310
    f.name = "x";
    if m["b"] is some(mut g) { g.name = "y"; } // E0303
}
"#;
    exclusive, "errors_exclusive", r#"
fn grows() -> () {
    mut xs = [1, 2, 3];
    for x in xs {
        xs.push(x); // E0310
    }
}
fn reads(xs: List<Int>) -> Int { mut n = 0; for x in xs { n += xs.len(); } n }
fn reads_while_changing(mut xs: List<Int>) -> () {
    for mut x in xs {
        x += xs.len(); // E0310
    }
}
fn moves(own xs: List<File>) -> () {
    for x in xs {
        discard(xs); // E0310
        return;
    }
}
fn assigned() -> () {
    mut xs = [1];
    for x in xs {
        xs = [2]; // E0310
    }
}
fn same_twice(own f: File) -> () {
    both(&f, &f); // E0311
}
fn same_read(own f: File) -> () {
    mixed(&f, f); // E0310
}
fn fields(own p: Pair) -> () { both(&p.left, &p.right); }
fn elements(own fs: List<File>) -> () {
    both(&fs[0], &fs[1]); // E0311
}
fn matched(own o: Option<File>) -> () {
    match o {
        some(f) => {
            o = none; // E0310
            log(f.name);
        },
        none => {},
    }
}
fn matched_done(own o: Option<File>) -> () {
    match o { some(f) => { log(f.name); o = none; }, none => {} }
}
fn runs(mut f: File, g: fn() -> ()) -> () { g(); }
fn closure(own f: File) -> () {
    runs(&f, fn() => log(f.name)); // E0310
}
fn method(mut names: List<Str>) -> () { names.push("{names.len()}"); }
"#;

    task_borrows, "errors_task_borrows", r#"
struct Counts { a: Int, b: Int }
fn add(mut n: Int) -> () { n += 1; }
fn show(n: Int) -> () {}

fn two(mut total: Int) -> () {
    scope {
        spawn { total += 1; }
        spawn { total += 1; } // E0901
    }
}
fn one_reads(mut total: Int) -> () {
    scope {
        spawn show(total);
        spawn add(&total); // E0901
    }
    scope {
        spawn add(&total);
        spawn show(total); // E0901
    }
}
fn both_read(total: Int) -> () { scope { spawn show(total); spawn show(total); } }
fn one_after_the_other(mut total: Int) -> () {
    scope { spawn add(&total); }
    total += 1;
    scope { spawn add(&total); }
    show(total);
}
fn in_a_loop(mut total: Int) -> () {
    scope {
        for i in 0..3 {
            spawn add(&total); // E0901
        }
    }
    for i in 0..3 {
        scope { spawn add(&total); }
    }
}
fn in_a_branch(mut total: Int, c: Bool) -> () {
    scope {
        if c { spawn add(&total); }
        show(total); // E0310
    }
    scope {
        if c { spawn add(&total); } else { spawn add(&total); }
    }
}
fn the_block(mut total: Int, mut fs: List<File>) -> () {
    scope {
        spawn show(total);
        show(total);
        total += 1; // E0310
        val t = spawn fs.len();
        t.join();
        fs.clear(); // E0310
    }
    scope {
        defer show(total); // E0310
        spawn add(&total);
    }
}
fn later_in_the_loop(mut total: Int) -> () {
    scope {
        for i in 0..3 {
            show(total); // E0310
            spawn add(&total); // E0901
        }
    }
}
fn items(mut fs: List<File>) -> () {
    scope { for mut f in fs { spawn fill(&f); } }
    scope { for f in fs { spawn look(f); spawn look(f); } }
    scope {
        for mut f in fs {
            spawn fill(&f);
            spawn fill(&f); // E0901
        }
    }
    scope {
        for mut f in fs { spawn fill(&f); }
        fs.len(); // E0310
    }
    scope {
        for i in 0..2 {
            for mut f in fs { spawn fill(&f); } // E0310
        }
    }
}
fn items_of_items(mut all: List<List<File>>) -> () {
    scope { for mut fs in all { for mut f in fs { spawn fill(&f); } } }
}
fn matched(mut p: Pair) -> () {
    scope {
        match p { Pair { left, right, n } => { spawn look(left); spawn look(right); } }
        fill(&p.left); // E0310
    }
}
fn moved(own f: File) -> () {
    scope {
        spawn look(f);
        keep(f); // E0310
    }
}
fn taken(own f: File) -> () {
    scope {
        spawn keep(f);
        look(f); // E0301
    }
}
fn nested(mut total: Int) -> () {
    scope as outer {
        scope { outer.spawn show(1); spawn add(&total); }
        show(total);
        scope { spawn add(&total); }
        total += 1;
    }
}
"#;

    ranges, "errors_ranges", r#"
fn twice(own r: Range<Int>) -> () {
    for n in r.copy() { _ = n; }
    for n in r { _ = n; } // E0302
    for n in r { _ = n; }
}
fn lent(r: Range<Int>) -> () {
    for n in r { _ = n; } // E0303
}
"#;

    task_gifts, "errors_task_gifts", r#"
fn grow(mut f: File) -> () { f.name = "x"; }
fn seen(own f: File) -> () {
    scope { spawn { look(f); keep(f); } }
    look(f); // E0301
}
fn element(own fs: List<File>) -> () {
    scope { spawn keep(fs[0]); } // E0303
    fs.len();
}
fn names(mut fs: List<File>) -> () {
    match &fs {
        [mut a, mut b] => scope { spawn grow(&a); spawn grow(&b); },
        [mut a, ..] => scope { spawn grow(&a); spawn grow(&a); }, // E0901
        _ => {}
    }
}
fn chain(own f: File) -> () {
    scope {
        val n = (0..3).filter(fn(i) => look(f)).count();
        spawn { try open("a"); };
    } catch { _ => grow(&f) };
}
fn chain_in_use(own f: File) -> () {
    scope {
        for i in (0..3).filter(fn(i) => look(f)) {
            grow(&f); // E0310
            spawn { try open("a"); };
        }
    } catch { _ => {} };
}
"#;
    parallel_loops, "errors_parallel", r#"
struct Two { a: List<Int>, b: List<Int> }
fn show(n: Int) -> () {}
fn right(mut out: List<Int>, mut t: Two, xs: List<Int>) -> () {
    parallel for i in 0..3 { out[i] = xs[i] + out[i]; }
    parallel for i, x in xs.enumerate() { t.a[i] = x; t.b[i] = x; }
    parallel for mut x in out { x += xs.len(); }
}
fn wrong(mut out: List<Int>, mut m: Map<Int, Int>, mut t: Two, own r: SharedPtr<Int>) -> () {
    mut n = 0;
    parallel for i in 0..3 { n += i; } // E0901
    parallel for i in 0..3 { out[0] = i; } // E0901
    parallel for i in 0..3 { out[i] = out[i + 1]; } // E0901
    parallel for i in 0..3 { out[i] = out.len(); } // E0901
    parallel for i in 0..3 { out.push(i); } // E0901
    parallel for i in 0..3 { m[i] = i; } // E0901
    parallel for i, x in [0, 0].enumerate() { out[x] = i; } // E0901
    parallel for i in 0..3 { t.a[i] = t.b.len(); } // E0901
    parallel for i in [0, 0] { out[i] = 1; } // E0901
    parallel for i in 0..3 { show(r); } // E0902
}
"#;
    contracts, "errors_contracts", r#"
struct Acc { n: Int, items: List<Int> }
fn take(own xs: List<Int>) -> Bool => true;
fn right(own xs: List<Int>, own n: Int, mut a: Acc) -> List<Int>
    requires xs.len() > n
    ensures result.len() == old(xs.len()), n > 0, old(a.items.copy()).len() == a.items.len()
{ xs }
fn moves(own xs: List<Int>) -> List<Int> requires take(xs) // E0303
    ensures take(result) { xs } // E0303
fn old_place(mut a: Acc) -> () ensures old(a.items).len() == 1 {} // E0303
fn given(own xs: List<Int>) -> List<Int> ensures xs.len() == 1 { xs } // E0301
trait T { fn f(self, own xs: List<Int>) -> () ensures xs.is_empty(); } // E0301
contract eats(xs: List<Int>) = take(xs); // E0303
struct Own { xs: List<Int>, invariant take(xs), } // E0303
impl Acc {
    contract p(self) = self.q(); // E1703
    contract q(self) = helper(self); // E1703
    contract alone(self) = self.n > 0;
}
contract helper(a: Acc) = a.p(); // E1703
"#;
    waiting, "errors_waiting", r#"
fn show(n: Int) -> () {}
fn eat(own f: File) -> () {}
fn send(own f: File, tx: Sender<File>, rx: Receiver<File>) -> () with Clock {
    select { _ = tx.send(f) catch {} => {}, after(1s) => eat(f) } // E0301
}
fn sent(own f: File, tx: Sender<File>) -> () {
    select { _ = tx.send(f) catch {} => {}, default => {} }
    eat(f); // E0301
}
fn timeouts(own f: File, own r: SharedPtr<Int>) -> () with Clock {
    mut n = 1;
    timeout(1s) { n += 1; look(f); val m = r; } catch {};
    show(n);
    timeout(1s) { eat(f); } catch {};
    look(f); // E0301
    timeout(1s) { spawn { show(r); } } catch {}; // E0902
}
fn races(own r: SharedPtr<Int>, own f: File) -> () {
    race { spawn { look(f); }; spawn { look(f); } };
    mut n = 0;
    race { spawn { n += 1; }; spawn show(n) }; // E0901
    race { spawn { val x = r; } }; // E0902
}
"#;
    task_captures, "errors_task_captures", r#"
struct Session { user: SharedPtr<File>, n: Int }
struct Deep { session: Session }
variant Shared { One(SharedPtr<Int>), None }
fn run<T>(own x: T) -> () {}
fn show(n: Int) -> () {}

fn copies(s: Spawner) -> () {
    scope {
        mut n = 1;
        spawn { n += 1; } // E0305
        spawn show(n);
        mut fs = List<File>.new();
        spawn { fs.clear(); }
    }
    mut m = 1;
    s.spawn { m += 1; } // E0305
}
fn handles(own r: SharedPtr<File>, own c: CheckedPtr<Int>, s: Session, own d: Deep, own a: SyncSharedPtr<File>) -> () {
    scope {
        spawn look(r); // E0902
        spawn c.replace(1); // E0902
        spawn show(s.n); // E0902
        spawn show(d.session.n); // E0902
        spawn look(a);
    }
}
fn save_all(own xs: List<Str>) -> () {}
fn owned(s: Spawner, f: File, xs: List<List<Str>>, ts: List<Str>) -> () {
    s.spawn look(f); // E0303
    scope {
        for (i, x) in xs.enumerate() { spawn save_all(x); } // E0303
        for (i, x) in own xs.enumerate() { spawn save_all(x); }
        for (i, t) in ts.enumerate() { spawn save(t); }
    }
}
fn more(own r: SharedPtr<CheckedPtr<Int>>, own xs: List<SharedPtr<File>>, own e: Shared) -> () {
    scope {
        spawn run(r); // E0902
        spawn xs.len(); // E0902
        spawn run(e); // E0902
        val t = spawn { SharedPtr.new(1) }; // E0902
    }
}
fn generic<T, U: Send>(own a: T, own b: U) -> () {
    scope {
        spawn run(a); // E0902
        spawn run(b);
    }
}
fn functions(f: fn() -> Int, own r: SharedPtr<Int>) -> () {
    val n = 2;
    val g = fn() => n + 1;
    val h = fn() => n + r.count();
    scope {
        spawn f(); // E0902
        spawn g();
        spawn h(); // E0902
    }
}
"#;

    task_handles, "errors_task_handles", r#"
fn show(n: Int) -> () {}
fn start(s: Spawner) -> () {
    s.spawn start(s);
    scope as t {
        t.spawn start(s);
        s.spawn start(t); // E0903
    }
}
fn two(a: Spawner, b: Spawner) -> () {
    a.spawn start(b); // E0903
}
fn nested() -> () {
    scope as outer {
        val t = spawn 1;
        scope as inner {
            inner.spawn start(outer);
            outer.spawn start(inner); // E0903
            val u = spawn 2;
            outer.spawn { show(u.join()); }; // E0903
            inner.spawn { show(t.join()); }
        }
    }
}
fn siblings() -> () {
    scope {
        val t = spawn 1;
        spawn { show(t.join()); }
    }
}
fn closures() -> () {
    scope as s {
        val f = fn() => start(s); // E0903
        f();
        [1, 2].map(fn(n) => { s.spawn show(n); n });
    }
}
fn same<T>(own x: T) -> T => x;
fn made_by_a_call() -> () {
    scope as s {
        scope {
            val t = same(spawn 1);
            s.spawn { show(t.join()); }; // E0903
        }
        val u = same(spawn 2);
        s.spawn { show(u.join()); };
    }
}
"#;
    yields, "errors_yields", r#"
struct M { d: Int, l: List<Int> }
impl M {
    subscript(self, i: Int) -> Int { if i > 0 { yield self.d } } // E0212
    subscript(self, i: Str, j: Int) -> Int { } // E0212
    subscript(self, i: Bool, j: Int, k: Int) -> Int {
        while i { yield self.d; } // E0212
        yield self.l[0]; // E0212
    }
    subscript(self, i: Float, j: Int, k: Int, l: Int) -> Int { if i > 1.0 { yield self.d } else { panic("no") } }
    subscript(self, i: Char, j: Int, k: Int, l: Int, m: Int) -> Int {
        loop { if i == 'a' { break; } }
        match self.l.len() { 0 => { yield self.d; }, _ => { yield self.l[0]; } }
    }
}
"#;
    lent_parts, "errors_lent_parts", r#"
struct N { n: Int }
struct S { slot: Option<Int>, m: Map<Str, Int>, r: SharedPtr<N> }
impl S {
    subscript(self, i: Int) -> Int { if self.slot is some(n) { yield n; } else { panic("") } }
    subscript(self, i: Int, j: Int) -> Int {
        match self.m.len() + j { n => { yield n; } } // E0212
    }
}
struct Other { s: S }
impl Other {
    subscript(self, a: N) -> N { yield a; }
    subscript(self, a: Option<N>, b: List<Int>, i: Int, j: Int, k: Int, l: Int) -> Int {
        if a is some(n) { yield n.n; } else { yield b[i]; }
    }
    subscript(self, a: Int, b: Int) -> Int { val mine = N { n: a }; yield self[mine].n; } // E0212
    subscript(self, a: N, b: Int, c: Int) -> N { yield self[a]; }
    subscript(self, a: Int, b: Int, c: Int, d: Int) -> Int { yield self.s.r.n; }
    subscript(self, own a: N, b: Int, c: Int, d: Int, e: Int) -> N { yield a; }
}
fn change(mut o: Other, n: N) -> Int {
    o[n].n = 1; // E0120
    o[n, 1, 2].n = 1; // E0120
    o[1, 2, 3, 4] = 1; // E0120
    o[N { n: 1 }, 1, 2, 3, 4].n = 1;
    o[n].n + o[1, 2, 3, 4]
}
struct Q { xs: List<Option<Int>>, ys: List<Option<Str>> }
impl Q {
    subscript(self, i: Int) -> Option<Int> { yield self.xs[i]; }
    subscript(self, i: Int, j: Int) -> Option<Str> { yield self.ys[i]; }
}
fn tests(mut q: Q) -> () {
    guard q[0] is some(n) else { return; }
    q.xs.push(some(n));
    match q[0] { some(k) if k > 1 => { q.xs.push(some(k)); } _ => { q.xs.clear(); } }
    match q[0, 1] { some(s) => { q.ys.clear(); s.len(); } none => q.ys.clear() } // E0310
}
"#;
    tail_calls, "errors_tail_calls", r#"
@tailrec
fn sum(n: Int) -> Int => if n == 0 { 0 } else { n + sum(n - 1) }; // E0412
@tailrec
fn none_at_all(n: Int) -> Int => n; // E0412
@tailrec
fn each(xs: List<Int>, n: Int) -> () { for x in xs { if x > n { return each(xs, x); } } }
@tailrec
fn borrow(xs: List<Int>) -> Int { if xs.len() > 9 { 1 } else { borrow([1]) } } // E0412
@tailrec
fn change(mut x: Int, n: Int) -> () { mut y = 1; if n > 0 { change(&y, n - 1); } } // E0412
@tailrec
fn after(n: Int) -> () { if n > 0 { after(n - 1); nothing(); } } // E0412
@tailrec
fn deferred(n: Int) -> () { defer nothing(); if n > 0 { deferred(n - 1); } } // E0412
@tailrec
fn poly<T: Copy>(x: T, n: Int) -> Int { if n == 0 { 0 } else { poly([x.copy()], n - 1) } } // E0412
@tailrec
fn inside(n: Int) -> Int { val f = fn() => inside(n - 1); if n == 0 { 0 } else { f() } } // E0412
@tailrec
fn kept(n: Int) -> Int requires n >= 0 { if n == 0 { 0 } else { kept(n - 1) } } // E0412
@tailrec
fn drops(n: Int) -> Int { if n > 0 { drops(n - 1); } 5 } // E0412
@tailrec
fn caught(n: Int) -> Int fails Error { if n == 0 { 0 } else { caught(n - 1) catch { _ => 3 } } } // E0412
trait T1 { @tailrec fn m(self, n: Int) -> Int { if n == 0 { 0 } else { self.m(n - 1) } } } // E0412
@tailrec
fn scoped(n: Int) -> () { scope { if n > 0 { scoped(n - 1); } } } // E0412
@tailrec
fn matched(xs: List<Int>, o: Option<Str>, n: Int) -> Int { match o { some(s) => if n == 0 { s.len() } else { matched(xs, some(s), n - 1) }, none => 0 } }
fn nothing() -> () {}
"#;

    tables, "errors_tables", r#"
fn eat(own xs: List<Int>) -> () { discard(xs); }
test "a table" for xs in [[1], [2]] { eat(xs); } // E0303
fn closure(xs: List<Int>) -> () { val f = fn() => eat(xs); f(); } // E0303
"#;

    closures, "errors_closures", r#"
@derive(Copy) struct Big { items: List<Int>, n: Int }
struct Hard { file: List<Int>, n: Int }
fn direct(b: Big) -> Int { val plus = fn(x: Int) => b.n + x + b.n; plus(1) + b.items.len() } // E0303
fn owned(own b: Big) -> Int { val plus = fn(x: Int) => "{b.n + x}"; plus(1).len() + b.items.len() } // E0302
fn all(b: Big) -> Int { val plus = fn(x: Int) => b.items.len() + b.n + x; plus(1) } // E0303
fn hard(b: Hard) -> Int { val plus = fn(x: Int) => b.n + x; plus(1) } // E0303
fn moved(own b: Hard) -> Int {
    val plus = fn(x: Int) => b.n + x;
    plus(1) + b.file.len() // E0301
}
fn run_first(f: fn() -> Int, mut xs: List<Int>) -> () { f(); xs.clear(); }
fn beside(own xs: List<Int>) -> () {
    mut ys = xs;
    run_first(fn() =>
        ys.len(),
        &ys); // E0310
}
fn listed(own xs: List<Int>) -> Int {
    val f = fn[xs]() => // E0302
        xs.len();
    f() + xs.len()
}
"#;

    changed_in_patterns, "errors_changed_in_patterns", r#"
struct Hard { n: Int }
struct M { hard: Option<Hard>, list: Option<List<Int>> }
impl M {
    fn test(mut self) -> () { if self.hard is some(mut c) { c.n = 1; } } // E0303
    fn arm(mut self) -> () {
        match self.list {
            some(mut c) => c.push(2), // E0303
            none => {}
        }
    }
    fn guarded(mut self) -> () { guard self.list is some(mut c) else { return; } c.push(1); } // E0303
    fn lent(mut self) -> () { if &self.list is some(mut c) { c.push(1); } }
    fn only_read(self) -> () { if self.list is some(mut c) { c.push(1); } } // E0303
    fn unchanged(mut self) -> () {
        match self.list {
            some(c) => discard(c), // E0303
            none => {}
        }
    }
}
fn local(own o: Option<List<Int>>) -> Int {
    mut p = o;
    if p is some(mut c) { c.push(1); }
    p = none;
    if p is some(mut c) { c.push(1); } // E0302
    if p is some(d) { d.len() } else { 0 }
}
fn hard(own o: Option<Hard>) -> Bool {
    mut p = o;
    if p is some(mut c) { c.n = 1; }
    p.is_some() // E0301
}
"#;
}
