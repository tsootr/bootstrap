//! Behaviour of the query engine: what runs again after a change, and what
//! doesn't.

use db::{Db, Input, Query};
use std::panic::{AssertUnwindSafe, catch_unwind};

/// The text of a file, by file number.
struct Text;
impl Input for Text {
    type Key = u32;
    type Value = String;
    const NAME: &'static str = "text";
}

/// The number of words of a file.
struct Words;
impl Query for Words {
    type Key = u32;
    type Value = usize;
    const NAME: &'static str = "words";
    fn execute(db: &Db, key: &u32) -> usize {
        db.input::<Text>(key).split_whitespace().count()
    }
}

/// Whether a file has an even number of words: an answer that often stays
/// the same when the text changes.
struct Even;
impl Query for Even {
    type Key = u32;
    type Value = bool;
    const NAME: &'static str = "even";
    fn execute(db: &Db, key: &u32) -> bool {
        db.get::<Words>(key).is_multiple_of(2)
    }
}

/// How many of files 0..n have an even number of words.
struct EvenCount;
impl Query for EvenCount {
    type Key = u32;
    type Value = usize;
    const NAME: &'static str = "even_count";
    fn execute(db: &Db, n: &u32) -> usize {
        (0..*n).filter(|i| db.get::<Even>(i)).count()
    }
}

fn db_with(texts: &[&str]) -> Db {
    let mut db = Db::new();
    for (i, t) in texts.iter().enumerate() {
        db.set::<Text>(i as u32, t.to_string());
    }
    db.set_logging(true);
    db
}

#[test]
fn answers_are_memoised() {
    let mut db = db_with(&["a b", "c"]);
    assert_eq!(db.get::<EvenCount>(&2), 1);
    assert_eq!(
        db.take_log(),
        [
            "words(0)",
            "even(0)",
            "words(1)",
            "even(1)",
            "even_count(2)"
        ]
    );
    assert_eq!(db.get::<EvenCount>(&2), 1);
    assert!(db.take_log().is_empty());
}

#[test]
fn unchanged_answer_stops_propagation() {
    let mut db = db_with(&["a b", "c"]);
    db.get::<EvenCount>(&2);
    db.take_log();

    // Two words become four: `words(0)` changes, `even(0)` doesn't, so
    // `even_count` is reused.
    db.set::<Text>(0, "a b c d".into());
    assert_eq!(db.get::<EvenCount>(&2), 1);
    assert_eq!(db.take_log(), ["words(0)", "even(0)"]);

    // One word becomes two: everything on the path runs.
    db.set::<Text>(1, "c d".into());
    assert_eq!(db.get::<EvenCount>(&2), 2);
    assert_eq!(db.take_log(), ["words(1)", "even(1)", "even_count(2)"]);
}

#[test]
fn unrelated_change_runs_nothing() {
    let mut db = db_with(&["a b", "c", "x"]);
    db.get::<EvenCount>(&2);
    db.take_log();
    db.set::<Text>(2, "x y z".into());
    assert_eq!(db.get::<EvenCount>(&2), 1);
    assert!(db.take_log().is_empty());
    assert!(db.stats().revalidated > 0);
}

#[test]
fn setting_the_same_value_keeps_the_revision() {
    let mut db = db_with(&["a"]);
    let rev = db.revision();
    db.set::<Text>(0, "a".into());
    assert_eq!(db.revision(), rev);
    db.set::<Text>(0, "b".into());
    assert!(db.revision() > rev);
}

/// Reads file 1 only when file 0 says so: dependencies differ between runs.
struct Follow;
impl Query for Follow {
    type Key = ();
    type Value = String;
    const NAME: &'static str = "follow";
    fn execute(db: &Db, _: &()) -> String {
        let first = db.input::<Text>(&0);
        if first == "follow" {
            db.input::<Text>(&1)
        } else {
            first
        }
    }
}

#[test]
fn dependencies_are_those_of_the_last_run() {
    let mut db = db_with(&["stay", "one"]);
    assert_eq!(db.get::<Follow>(&()), "stay");
    db.set::<Text>(1, "two".into());
    assert_eq!(db.get::<Follow>(&()), "stay");
    db.take_log();
    assert!(db.take_log().is_empty());

    db.set::<Text>(0, "follow".into());
    assert_eq!(db.get::<Follow>(&()), "two");
    db.set::<Text>(1, "three".into());
    assert_eq!(db.get::<Follow>(&()), "three");
}

/// `Ping(n)` reads `Ping(n - 1)`, and `Ping(0)` reads `Ping(limit)`, where
/// the limit is the number of words of file 0: a cycle.
struct Ping;
impl Query for Ping {
    type Key = u32;
    type Value = u32;
    const NAME: &'static str = "ping";
    fn execute(db: &Db, n: &u32) -> u32 {
        if *n == 0 {
            let limit = db.get::<Words>(&0) as u32;
            if limit == 0 {
                0
            } else {
                db.get::<Ping>(&limit)
            }
        } else {
            db.get::<Ping>(&(n - 1)) + 1
        }
    }
}

#[test]
fn cycles_are_reported_and_recoverable() {
    let mut db = db_with(&["a"]);
    let err = catch_unwind(AssertUnwindSafe(|| db.get::<Ping>(&1))).unwrap_err();
    let msg = err.downcast_ref::<String>().unwrap();
    assert_eq!(msg, "query cycle: ping(1) -> ping(0) -> ping(1)");

    // After the panic the database is usable, and the nodes are recomputed.
    db.set::<Text>(0, "".into());
    assert_eq!(db.get::<Ping>(&1), 1);
}

#[test]
#[should_panic(expected = "input `text(7)` read before it was set")]
fn unset_input_panics() {
    let db = Db::new();
    db.get::<Words>(&7);
}

/// Reads file 9, which may not exist.
struct Maybe;
impl Query for Maybe {
    type Key = ();
    type Value = Option<String>;
    const NAME: &'static str = "maybe";
    fn execute(db: &Db, _: &()) -> Option<String> {
        db.try_input::<Text>(&9)
    }
}

#[test]
fn missing_inputs_are_tracked() {
    let mut db = db_with(&[]);
    assert_eq!(db.get::<Maybe>(&()), None);
    db.set::<Text>(9, "here".into());
    assert_eq!(db.get::<Maybe>(&()), Some("here".into()));
    let rev = db.revision();
    db.remove::<Text>(9);
    assert!(db.revision() > rev);
    assert_eq!(db.get::<Maybe>(&()), None);
    // Removing what isn't there changes nothing.
    let rev = db.revision();
    db.remove::<Text>(9);
    db.remove::<Text>(10);
    assert_eq!(db.revision(), rev);
}

/// A query over many files whose answer is a list: checks values that are
/// not plain numbers.
struct AllWords;
impl Query for AllWords {
    type Key = u32;
    type Value = std::rc::Rc<Vec<String>>;
    const NAME: &'static str = "all_words";
    fn execute(db: &Db, n: &u32) -> Self::Value {
        let mut out = Vec::new();
        for i in 0..*n {
            out.extend(db.input::<Text>(&i).split_whitespace().map(String::from));
        }
        out.into()
    }
}

#[test]
fn compound_values() {
    let mut db = db_with(&["a b", "c"]);
    assert_eq!(*db.get::<AllWords>(&2), ["a", "b", "c"]);
    db.set::<Text>(1, "c d".into());
    assert_eq!(*db.get::<AllWords>(&2), ["a", "b", "c", "d"]);
}

// ----- randomised comparison with recomputing from scratch -----

/// A small graph of queries over `INPUTS` inputs. Query `k` combines, with an
/// operation chosen by `k`, some inputs and some queries of lower number; the
/// choice of what it reads can depend on values, so dependencies change.
const INPUTS: u32 = 8;
const QUERIES: u32 = 40;

struct Num;
impl Input for Num {
    type Key = u32;
    type Value = i64;
    const NAME: &'static str = "num";
}

struct Node;
impl Query for Node {
    type Key = u32;
    type Value = i64;
    const NAME: &'static str = "node";
    fn execute(db: &Db, k: &u32) -> i64 {
        node_value(*k, &mut |i| db.input::<Num>(&i), &mut |q| {
            db.get::<Node>(&q)
        })
    }
}

/// The definition of query `k`, shared by the database and the reference.
fn node_value(k: u32, input: &mut dyn FnMut(u32) -> i64, query: &mut dyn FnMut(u32) -> i64) -> i64 {
    let a = input(k % INPUTS);
    if k < 4 {
        return a;
    }
    let x = query((k * 7 + 3) % k);
    let y = query((k * 13 + 5) % k);
    match k % 4 {
        0 => a + x,
        1 => (x - y).signum(), // often unchanged: tests early cutoff
        2 => {
            if a % 2 == 0 {
                x
            } else {
                y
            }
        } // reads depend on a value
        _ => (a + x + y).rem_euclid(3), // small range: often unchanged
    }
}

fn reference(nums: &[i64], k: u32) -> i64 {
    node_value(k, &mut |i| nums[i as usize], &mut |q| reference(nums, q))
}

/// A deterministic pseudo-random sequence (xorshift), so failures reproduce.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

#[test]
fn incremental_matches_from_scratch() {
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    for _round in 0..20 {
        let mut db = Db::new();
        let mut nums: Vec<i64> = (0..INPUTS).map(|_| (rng.next() % 10) as i64).collect();
        for (i, &n) in nums.iter().enumerate() {
            db.set::<Num>(i as u32, n);
        }
        for _step in 0..50 {
            let i = (rng.next() % INPUTS as u64) as usize;
            nums[i] = (rng.next() % 10) as i64;
            db.set::<Num>(i as u32, nums[i]);
            // Ask for a random subset, in random order.
            for _ in 0..10 {
                let k = (rng.next() % QUERIES as u64) as u32;
                assert_eq!(db.get::<Node>(&k), reference(&nums, k), "node({k})");
            }
        }
    }
}

#[test]
fn incremental_runs_less_than_from_scratch() {
    let mut db = Db::new();
    for i in 0..INPUTS {
        db.set::<Num>(i, i as i64);
    }
    for k in 0..QUERIES {
        db.get::<Node>(&k);
    }
    let cold = db.stats().executed;
    db.set::<Num>(5, 105);
    for k in 0..QUERIES {
        db.get::<Node>(&k);
    }
    let warm = db.stats().executed - cold;
    assert!(warm < cold, "one change reran {warm} of {cold} queries");
}

#[test]
fn shared_values_are_one_per_type() {
    #[derive(Default)]
    struct Pool(std::cell::RefCell<Vec<u32>>);
    let db = Db::new();
    db.shared::<Pool>().0.borrow_mut().push(7);
    assert_eq!(*db.shared::<Pool>().0.borrow(), [7]);
    assert_eq!(db.shared::<String>().len(), 0);
    // Another database has its own.
    assert!(Db::new().shared::<Pool>().0.borrow().is_empty());
}
