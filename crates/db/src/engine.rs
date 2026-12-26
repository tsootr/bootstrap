//! The query engine: memoised queries, dependency recording and revalidation.
//!
//! Each input and each query answer is a *node*. A node remembers:
//!
//! - `changed_at`: the revision in which its answer last changed;
//! - `verified_at`: the last revision in which it was known to be current;
//! - `deps`: the nodes it read the last time it ran, in order.
//!
//! Setting an input to a different value starts a new revision. A query that
//! is asked for in a later revision than its `verified_at` first brings its
//! dependencies up to date, one at a time in the order it read them. If none
//! of them changed after its own `verified_at`, its old answer is reused
//! without running it. Otherwise it runs again; if the new answer has the same
//! fingerprint as the old one, its `changed_at` stays where it was, so the
//! queries that read it don't run again either. This is what stops a change
//! that doesn't alter a module's interface at that module. Fingerprints are
//! made only then: a first build has nothing to compare.

use crate::stable_hash::{StableHash, fingerprint};
use base::hash::FastMap;
use base::idx::IndexVec;
use std::any::{Any, TypeId};
use std::cell::{Cell, RefCell};
use std::fmt::{self, Debug};
use std::hash::Hash;
use std::rc::Rc;

base::define_idx!(
    /// A node of the database: one input or one query answer.
    pub struct NodeId;
);

/// What a key of an input or a query must provide.
pub trait Key: Clone + Eq + Hash + Debug + StableHash + 'static {}
impl<T: Clone + Eq + Hash + Debug + StableHash + 'static> Key for T {}

/// What a value stored in the database must provide. Return large values in
/// an `Rc` or `Arc`: each read clones the value.
pub trait Value: Clone + Debug + StableHash + 'static {}
impl<T: Clone + Debug + StableHash + 'static> Value for T {}

/// A value set from outside the compiler, such as the text of a file.
///
/// ```
/// struct FileText;
/// impl db::Input for FileText {
///     type Key = String;
///     type Value = String;
///     const NAME: &'static str = "file_text";
/// }
/// ```
pub trait Input: 'static {
    /// What identifies one value of this input.
    type Key: Key;
    /// The value.
    type Value: Value;
    /// The name shown in logs and in cycle reports.
    const NAME: &'static str;
}

/// A function of other queries and inputs, whose answer is memoised.
///
/// `execute` must be deterministic: its answer may depend only on what it
/// reads through the [`Db`]. It must not read files, the clock or global
/// state, which the database can't see.
pub trait Query: 'static {
    /// The argument of the query.
    type Key: Key;
    /// The answer.
    type Value: Value;
    /// The name shown in logs and in cycle reports.
    const NAME: &'static str;
    /// Whether the answer may differ from view to view ([`Db::in_view`]). A
    /// query that says `false` may only ask queries that say it too, or
    /// choose the view itself.
    const VIEWS: bool = true;
    /// Computes the answer, reading other queries and inputs through `db`.
    fn execute(db: &Db, key: &Self::Key) -> Self::Value;
}

/// A point in the history of the inputs. It advances each time an input
/// changes.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Revision(u64);

/// Counters of what the database did, for tests and benchmarks.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Stats {
    /// Queries run.
    pub executed: u64,
    /// Answers reused after checking their dependencies.
    pub revalidated: u64,
    /// Answers returned that were already checked in this revision.
    pub hits: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    /// Never computed, or its computation panicked.
    Empty,
    /// Being computed; finding it again means a cycle.
    Running,
    /// Has an answer.
    Done,
}

#[derive(Debug)]
struct Node {
    table: u32,
    slot: u32,
    input: bool,
    state: State,
    verified_at: Revision,
    changed_at: Revision,
    deps: Rc<[NodeId]>,
}

/// The keys and values of one input or query, behind a type-erased interface
/// so that the engine can rerun a node without knowing its types.
trait Table {
    fn describe(&self, slot: u32) -> String;
    /// Runs the query for `slot` and stores its answer. Says whether it had
    /// the same answer before.
    fn execute(&self, db: &Db, slot: u32) -> bool;
    fn as_any(&self) -> &dyn Any;
}

struct Slots<K, V> {
    index: FastMap<K, u32>,
    keys: Vec<K>,
    nodes: Vec<NodeId>,
    values: Vec<Option<V>>,
}

impl<K: Key, V: Value> Slots<K, V> {
    fn new() -> Self {
        Slots {
            index: FastMap::default(),
            keys: Vec::new(),
            nodes: Vec::new(),
            values: Vec::new(),
        }
    }
}

struct TypedTable<K, V, Q> {
    name: &'static str,
    view: u8,
    slots: RefCell<Slots<K, V>>,
    run: Option<fn(&Db, &K) -> V>,
    _kind: std::marker::PhantomData<Q>,
}

impl<K: Key, V: Value, Q: 'static> TypedTable<K, V, Q> {
    /// Finds the slot of `key`, creating it (and its node) if needed.
    fn slot(&self, key: &K, new_node: impl FnOnce(u32) -> NodeId) -> (u32, NodeId) {
        if let Some(&s) = self.slots.borrow().index.get(key) {
            return (s, self.slots.borrow().nodes[s as usize]);
        }
        let s = self.slots.borrow().keys.len() as u32;
        let node = new_node(s);
        let mut slots = self.slots.borrow_mut();
        slots.index.insert(key.clone(), s);
        slots.keys.push(key.clone());
        slots.nodes.push(node);
        slots.values.push(None);
        (s, node)
    }

    fn value(&self, slot: u32) -> Option<V> {
        self.slots.borrow().values[slot as usize].clone()
    }

    /// Stores a value, or that there is none. Says whether that was so
    /// before.
    fn replace(&self, slot: u32, value: Option<V>) -> bool {
        let old = &mut self.slots.borrow_mut().values[slot as usize];
        let same = match (&*old, &value) {
            (Some(old), Some(new)) => fingerprint(old) == fingerprint(new),
            (None, None) => true,
            _ => false,
        };
        *old = value;
        same
    }
}

impl<K: Key, V: Value, Q: 'static> Table for TypedTable<K, V, Q> {
    fn describe(&self, slot: u32) -> String {
        format!(
            "{}({:?})",
            self.name,
            self.slots.borrow().keys[slot as usize]
        )
    }

    fn execute(&self, db: &Db, slot: u32) -> bool {
        let run = self.run.expect("inputs are set, never executed");
        let key = self.slots.borrow().keys[slot as usize].clone();
        let value = db.in_view(self.view, || run(db, &key));
        self.replace(slot, Some(value))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Marks a query table, as opposed to an input table of the same types.
struct QueryKind<Q>(Q);
/// Marks an input table.
struct InputKind<I>(I);

type QueryTable<Q> = TypedTable<<Q as Query>::Key, <Q as Query>::Value, QueryKind<Q>>;
type InputTable<I> = TypedTable<<I as Input>::Key, <I as Input>::Value, InputKind<I>>;

struct Frame {
    node: NodeId,
    deps: Vec<NodeId>,
}

/// The database: every input, every memoised answer and the dependencies
/// between them.
///
/// It is single-threaded for now (it uses `RefCell`), and in memory only.
/// Phase 7 of the development plan stores answers and their fingerprints on
/// disk.
///
/// ```
/// use db::{Db, Input, Query};
///
/// struct Text;
/// impl Input for Text {
///     type Key = u32;
///     type Value = String;
///     const NAME: &'static str = "text";
/// }
///
/// struct Len;
/// impl Query for Len {
///     type Key = u32;
///     type Value = usize;
///     const NAME: &'static str = "len";
///     fn execute(db: &Db, key: &u32) -> usize {
///         db.input::<Text>(key).len()
///     }
/// }
///
/// let mut db = Db::new();
/// db.set::<Text>(1, "hello".into());
/// assert_eq!(db.get::<Len>(&1), 5);
/// db.set::<Text>(1, "hi".into());
/// assert_eq!(db.get::<Len>(&1), 2);
/// ```
pub struct Db {
    revision: Cell<Revision>,
    nodes: RefCell<IndexVec<NodeId, Node>>,
    tables: RefCell<Vec<Rc<dyn Table>>>,
    table_ids: RefCell<FastMap<(TypeId, u8), u32>>,
    stack: RefCell<Vec<Frame>>,
    stats: Cell<Stats>,
    log: RefCell<Option<Vec<String>>>,
    shared: RefCell<FastMap<(TypeId, u8), Rc<dyn Any>>>,
    view: Cell<u8>,
}

impl Debug for Db {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Db")
            .field("revision", &self.revision.get())
            .field("nodes", &self.nodes.borrow().len())
            .field("stats", &self.stats.get())
            .finish()
    }
}

impl Default for Db {
    fn default() -> Self {
        Self::new()
    }
}

impl Db {
    /// An empty database.
    pub fn new() -> Self {
        Db {
            revision: Cell::new(Revision(1)),
            nodes: RefCell::new(IndexVec::new()),
            tables: RefCell::new(Vec::new()),
            table_ids: RefCell::new(FastMap::default()),
            stack: RefCell::new(Vec::new()),
            stats: Cell::new(Stats::default()),
            log: RefCell::new(None),
            shared: RefCell::new(FastMap::default()),
            view: Cell::new(0),
        }
    }

    /// The database's one value of type `T`, created on first use.
    ///
    /// For tables that only grow and give the same answer to the same
    /// question whenever it is asked, such as an intern pool: queries may
    /// read and extend them without recording a dependency, because nothing
    /// they read ever changes.
    pub fn shared<T: Default + 'static>(&self) -> Rc<T> {
        self.shared_in(0)
    }

    /// Like [`shared`](Self::shared), with one value for each view.
    pub fn shared_here<T: Default + 'static>(&self) -> Rc<T> {
        self.shared_in(self.view.get())
    }

    fn shared_in<T: Default + 'static>(&self, view: u8) -> Rc<T> {
        let mut map = self.shared.borrow_mut();
        let any = map
            .entry((TypeId::of::<T>(), view))
            .or_insert_with(|| Rc::new(T::default()) as Rc<dyn Any>)
            .clone();
        drop(map);
        any.downcast::<T>()
            .unwrap_or_else(|_| unreachable!("one value per type"))
    }

    /// Runs `f` in the view number `view`.
    ///
    /// A program can be looked at in several ways, such as with and without
    /// the code that derives generate. Each view has its own answers to the
    /// queries whose [`Query::VIEWS`] is true, and reads the same inputs. The
    /// first view has the number 0.
    pub fn in_view<R>(&self, view: u8, f: impl FnOnce() -> R) -> R {
        struct Back<'a>(&'a Cell<u8>, u8);
        impl Drop for Back<'_> {
            fn drop(&mut self) {
                self.0.set(self.1);
            }
        }
        let _back = Back(&self.view, self.view.replace(view));
        f()
    }

    /// The number of the current view.
    pub fn view(&self) -> u8 {
        self.view.get()
    }

    /// The current revision.
    pub fn revision(&self) -> Revision {
        self.revision.get()
    }

    /// What the database has done so far.
    pub fn stats(&self) -> Stats {
        self.stats.get()
    }

    /// Starts or stops recording each query run, for tests.
    pub fn set_logging(&mut self, on: bool) {
        *self.log.get_mut() = on.then(Vec::new);
    }

    /// The queries run since the last call, as `name(key)`, in the order
    /// they finished.
    pub fn take_log(&mut self) -> Vec<String> {
        self.log
            .get_mut()
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    /// Sets an input. If its value changed, this starts a new revision.
    ///
    /// Taking `&mut self` ensures inputs never change while a query runs.
    pub fn set<I: Input>(&mut self, key: I::Key, value: I::Value) {
        self.store::<I>(key, Some(value));
    }

    /// Removes an input, as if it had never been set. Queries that read it
    /// with [`try_input`](Self::try_input) see `None` from now on.
    pub fn remove<I: Input>(&mut self, key: I::Key) {
        self.store::<I>(key, None);
    }

    fn store<I: Input>(&mut self, key: I::Key, value: Option<I::Value>) {
        let (ti, rc) = self.input_table::<I>();
        let table = downcast::<InputTable<I>>(&*rc);
        let (slot, node) = table.slot(&key, |s| self.new_node(ti, s, true));
        if table.replace(slot, value) {
            return;
        }
        let n = &mut self.nodes.get_mut()[node];
        let rev = Revision(self.revision.get().0 + 1);
        self.revision.set(rev);
        n.state = State::Done;
        n.changed_at = rev;
        n.verified_at = rev;
    }

    /// Reads an input, recording the read when called from a query.
    ///
    /// Panics if the input isn't set: the driver sets every input a query
    /// reads this way before asking for it. Use [`try_input`](Self::try_input)
    /// for inputs that may be missing, such as a directory that may not exist.
    pub fn input<I: Input>(&self, key: &I::Key) -> I::Value {
        match self.try_input::<I>(key) {
            Some(v) => v,
            None => panic!("input `{}({key:?})` read before it was set", I::NAME),
        }
    }

    /// Reads an input that may not be set. The read is recorded either way,
    /// so a query that saw `None` runs again once the input is set.
    pub fn try_input<I: Input>(&self, key: &I::Key) -> Option<I::Value> {
        let (ti, rc) = self.input_table::<I>();
        let table = downcast::<InputTable<I>>(&*rc);
        let (slot, node) = table.slot(key, |s| {
            let n = self.new_node(ti, s, true);
            self.nodes.borrow_mut()[n].state = State::Done;
            n
        });
        self.record(node);
        table.value(slot)
    }

    fn input_table<I: Input>(&self) -> (u32, Rc<dyn Table>) {
        self.table::<InputTable<I>>(0, || TypedTable {
            name: I::NAME,
            view: 0,
            slots: RefCell::new(Slots::new()),
            run: None,
            _kind: std::marker::PhantomData,
        })
    }

    /// Answers a query, from memory when its answer is still valid.
    pub fn get<Q: Query>(&self, key: &Q::Key) -> Q::Value {
        let view = if Q::VIEWS { self.view.get() } else { 0 };
        let (ti, rc) = self.table::<QueryTable<Q>>(view, || TypedTable {
            name: Q::NAME,
            view,
            slots: RefCell::new(Slots::new()),
            run: Some(Q::execute),
            _kind: std::marker::PhantomData,
        });
        let table = downcast::<QueryTable<Q>>(&*rc);
        let (slot, node) = table.slot(key, |s| self.new_node(ti, s, false));
        self.record(node);
        self.ensure_fresh(node);
        table
            .value(slot)
            .expect("a query that finished has an answer")
    }

    fn table<T: Table + 'static>(
        &self,
        view: u8,
        make: impl FnOnce() -> T,
    ) -> (u32, Rc<dyn Table>) {
        let id = (TypeId::of::<T>(), view);
        if let Some(&i) = self.table_ids.borrow().get(&id) {
            return (i, self.tables.borrow()[i as usize].clone());
        }
        let rc: Rc<dyn Table> = Rc::new(make());
        let mut tables = self.tables.borrow_mut();
        let i = tables.len() as u32;
        tables.push(rc.clone());
        self.table_ids.borrow_mut().insert(id, i);
        (i, rc)
    }

    fn new_node(&self, table: u32, slot: u32, input: bool) -> NodeId {
        self.nodes.borrow_mut().push(Node {
            table,
            slot,
            input,
            state: State::Empty,
            verified_at: Revision(0),
            changed_at: Revision(0),
            deps: Rc::from([]),
        })
    }

    /// Adds `node` to the dependencies of the query that is running, if any.
    fn record(&self, node: NodeId) {
        if let Some(frame) = self.stack.borrow_mut().last_mut()
            && frame.deps.last() != Some(&node)
        {
            frame.deps.push(node);
        }
    }

    fn bump(&self, f: impl FnOnce(&mut Stats)) {
        let mut s = self.stats.get();
        f(&mut s);
        self.stats.set(s);
    }

    /// Makes the answer of `node` current: reuses it, or runs the query.
    fn ensure_fresh(&self, node: NodeId) {
        let rev = self.revision.get();
        let (state, verified_at, input) = {
            let nodes = self.nodes.borrow();
            let n = &nodes[node];
            (n.state, n.verified_at, n.input)
        };
        match state {
            State::Running => self.cycle(node),
            State::Done if input || verified_at == rev => {
                self.bump(|s| s.hits += 1);
                return;
            }
            State::Done => {
                if self.deps_unchanged(node, verified_at) {
                    self.nodes.borrow_mut()[node].verified_at = rev;
                    self.bump(|s| s.revalidated += 1);
                    return;
                }
            }
            State::Empty => {}
        }
        self.execute(node);
    }

    /// Brings each dependency up to date, in the order they were read, and
    /// reports whether none changed after `verified_at`.
    fn deps_unchanged(&self, node: NodeId, verified_at: Revision) -> bool {
        let deps = self.nodes.borrow()[node].deps.clone();
        for &d in deps.iter() {
            self.ensure_fresh(d);
            if self.nodes.borrow()[d].changed_at > verified_at {
                return false;
            }
        }
        true
    }

    fn execute(&self, node: NodeId) {
        let (table, slot) = {
            let mut nodes = self.nodes.borrow_mut();
            let n = &mut nodes[node];
            n.state = State::Running;
            (n.table, n.slot)
        };
        self.stack.borrow_mut().push(Frame {
            node,
            deps: Vec::new(),
        });
        let mut guard = Unwind {
            db: self,
            node,
            armed: true,
        };
        let rc = self.tables.borrow()[table as usize].clone();
        let same = rc.execute(self, slot);
        guard.armed = false;

        let frame = self.stack.borrow_mut().pop().expect("frame pushed above");
        let rev = self.revision.get();
        {
            let mut nodes = self.nodes.borrow_mut();
            let n = &mut nodes[node];
            if !same {
                n.changed_at = rev;
            }
            n.verified_at = rev;
            n.state = State::Done;
            n.deps = frame.deps.into();
        }
        self.bump(|s| s.executed += 1);
        if let Some(log) = self.log.borrow_mut().as_mut() {
            log.push(rc.describe(slot));
        }
    }

    fn describe(&self, node: NodeId) -> String {
        let (table, slot) = {
            let nodes = self.nodes.borrow();
            (nodes[node].table, nodes[node].slot)
        };
        let rc = self.tables.borrow()[table as usize].clone();
        rc.describe(slot)
    }

    fn cycle(&self, node: NodeId) -> ! {
        let running: Vec<NodeId> = self.stack.borrow().iter().map(|f| f.node).collect();
        let start = running.iter().position(|&n| n == node).unwrap_or(0);
        let mut chain: Vec<String> = running[start..].iter().map(|&n| self.describe(n)).collect();
        chain.push(self.describe(node));
        panic!("query cycle: {}", chain.join(" -> "));
    }
}

/// Restores the database when a query panics, so that the node can be
/// computed again later instead of being reported as a cycle.
struct Unwind<'a> {
    db: &'a Db,
    node: NodeId,
    armed: bool,
}

impl Drop for Unwind<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Ok(mut stack) = self.db.stack.try_borrow_mut() {
            stack.pop();
        }
        if let Ok(mut nodes) = self.db.nodes.try_borrow_mut() {
            nodes[self.node].state = State::Empty;
        }
    }
}

fn downcast<T: 'static>(table: &dyn Table) -> &T {
    table
        .as_any()
        .downcast_ref::<T>()
        .expect("table registered under its own type")
}
