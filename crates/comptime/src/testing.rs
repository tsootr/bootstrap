//! What a machine knows about the test it runs
//! (`https://github.com/tsootr/reference/blob/main/testing.md`). The crate `testrun` finds the tests and
//! reports what happened.

use crate::builtin::{Native, Run};
use crate::run::{Fault, Machine, Stop};
use crate::value::Value;
use base::source::Span;
use std::cell::RefCell;
use std::time::{Duration, Instant};
use types::Ty;

/// An assertion that didn't hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub at: Option<Span>,
    /// The assertion as it is written.
    pub what: String,
    /// What is known about it: a label and a text.
    pub about: Vec<(String, String)>,
    /// The text of a snapshot, which may be the stored one: whoever reads
    /// this compares them.
    pub snapshot: Option<String>,
}

/// How a row ended, or a test without a table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    /// Its last statement was reached.
    Done,
    /// It returned an error: the error and its causes.
    Error(String),
    Panic {
        message: String,
        trace: String,
    },
}

/// A row that ended.
#[derive(Clone, Debug)]
pub struct Row {
    pub name: String,
    pub time: Duration,
    pub failures: Vec<Failure>,
    pub end: End,
    /// For a property test that failed.
    pub input: Option<Input>,
}

/// The smallest input for which a property test fails.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Input {
    /// The name and the value of each variable.
    pub values: Vec<(String, String)>,
    /// Which input was the first to fail, from 1.
    pub number: i64,
    /// How many smaller ones were found after it.
    pub steps: i64,
}

/// How an input failed. A smaller one has to fail in the same way.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Way {
    Assertion(Option<Span>),
    Error,
    /// The place in the program where it panicked.
    Panic(String),
}

/// What is known about the property test that runs.
#[derive(Debug)]
pub struct Property {
    /// Where the test is.
    pub test: Span,
    /// The number that its inputs follow from.
    pub seed: i64,
    pub cases: u32,
    /// How the first input that failed did so.
    way: Option<Way>,
    /// What happened to the last input; `None` when it was left out.
    last: Option<Row>,
    /// The input that runs is the one to report.
    shown: Option<Input>,
    /// The report of a call in the test that broke a `requires` clause.
    pub refused: RefCell<Option<String>>,
}

impl Property {
    pub fn new(test: Span, seed: i64, cases: u32) -> Property {
        Property {
            test,
            seed,
            cases,
            way: None,
            last: None,
            shown: None,
            refused: RefCell::default(),
        }
    }

    /// The number for what happened to the last input, as
    /// `std/testing/property.tsr` names them.
    fn ended(&mut self) -> i128 {
        const LEFT_OUT: i128 = 0;
        const HELD: i128 = 1;
        const FAILED: i128 = 2;
        let Some(row) = self.last.take() else {
            return LEFT_OUT;
        };
        let way = match (&row.end, row.failures.first()) {
            (_, Some(f)) => Way::Assertion(f.at),
            (End::Done, None) => return HELD,
            (End::Error(_), None) => Way::Error,
            (End::Panic { trace, .. }, None) => {
                Way::Panic(trace.lines().next().unwrap_or_default().to_string())
            }
        };
        match self.way.get_or_insert_with(|| way.clone()) == &way {
            true => FAILED,
            false => HELD,
        }
    }
}

/// Whether to run the row with this name.
pub type Select = Box<dyn Fn(&str) -> bool>;

#[derive(Default)]
pub struct Testing {
    /// Those of the row that runs, or of the test.
    pub failures: Vec<Failure>,
    /// What is known about the assertion that is about to fail.
    about: Vec<(String, String)>,
    pub rows: Vec<Row>,
    /// The row that runs, and when it started.
    pub row: Option<(String, Instant)>,
    pub select: Option<Select>,
    /// How long the test, or a row, may take.
    pub timeout: Option<Duration>,
    /// For a property test.
    pub property: Option<Property>,
    /// Where a compiled test is.
    at: Option<Span>,
}

impl std::fmt::Debug for Testing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Testing({} rows)", self.rows.len())
    }
}

impl Testing {
    fn property(&mut self) -> Result<&mut Property, Stop> {
        let none = || Stop::Fault(Fault::Internal("no property test runs".into()));
        self.property.as_mut().ok_or_else(none)
    }

    /// The row that runs ends, or the test itself when it has no table.
    pub fn row_ends(&mut self, end: End) {
        let Some((name, start)) = self.row.take() else {
            return;
        };
        let failures = std::mem::take(&mut self.failures);
        let mut row = Row {
            name,
            time: start.elapsed(),
            end: end.unless_stopped(&failures),
            failures,
            input: None,
        };
        let Some(p) = &mut self.property else {
            self.rows.push(row);
            return;
        };
        let refused = p.refused.take();
        if let End::Panic { message, .. } = &row.end
            && refused.as_ref() == Some(message)
            && row.failures.is_empty()
        {
            return;
        }
        for f in &mut row.failures {
            if f.snapshot.take().is_some() {
                let why = "a property test has another text for each input";
                f.about = vec![("snapshot".into(), why.into())];
            }
        }
        let Some(input) = p.shown.take() else {
            p.last = Some(row);
            return;
        };
        if row.end == End::Done && row.failures.is_empty() {
            let why = "this input failed, and then passed: the test depends on more than its input";
            row.end = End::Error(why.into());
        }
        row.input = Some(input);
        self.rows.push(row);
    }
}

/// What the panic of an assertion that stops the test says. The assertion is
/// recorded before it, so the report leaves the panic out.
const STOPPED: &str = "the test stopped at an assertion";

impl End {
    /// The panic of a [recorded](Failure) assertion adds nothing to it.
    fn unless_stopped(self, failures: &[Failure]) -> End {
        match self {
            End::Panic { message, .. } if message == STOPPED && !failures.is_empty() => End::Done,
            end => end,
        }
    }
}

impl Machine<'_> {
    /// Records the assertion that the program is at.
    fn check_fails(&mut self, snapshot: Option<String>) {
        let at = self.in_program();
        let what = at.zip(self.sources).map(|(at, sources)| {
            let text = &sources.file(at.file).text;
            text[at.lo as usize..at.hi as usize].to_string()
        });
        let about = std::mem::take(&mut self.testing.about);
        self.testing.failures.push(Failure {
            at,
            what: what.unwrap_or_default(),
            about,
            snapshot,
        });
    }

    /// Gives the test, or its next row, all of its time.
    pub fn start_timeout(&mut self) {
        self.deadline = self.testing.timeout.map(|t| Instant::now() + t);
    }

    /// Runs the function `name` of the tests for a compiled test, which gave
    /// `texts`, and whose assertion is at `at`. Gives the answer for it.
    pub fn answer(&mut self, name: &str, texts: &[String], at: Option<Span>) -> Option<i64> {
        let run = TABLE.iter().find(|(n, _)| *n == name)?.1;
        let mut args: Vec<Value> = match name {
            "property_reports" | "property_gives_up" => {
                let numbers = texts.iter().map(|t| t.parse().ok().map(Value::Int));
                numbers.collect::<Option<_>>()?
            }
            _ => texts.iter().map(|t| Value::str(t.as_str())).collect(),
        };
        if name == "row_panics" {
            self.refused(texts.first()?);
        }
        let native = Native {
            func: None,
            name: name.into(),
            self_ty: Ty::ERROR,
            targs: Vec::new(),
            run,
        };
        self.testing.at = at;
        let answer = run(self, &native, &mut args);
        self.testing.at = None;
        match answer.ok()? {
            Value::Int(n) => i64::try_from(n).ok(),
            Value::Bool(b) => Some(b.into()),
            _ => Some(0),
        }
    }

    /// Notes that the test itself broke the `requires` clause that `message`
    /// is about: such an input is left out.
    fn refused(&mut self, message: &str) {
        let caller = message.lines().find_map(|l| {
            let at = l.strip_prefix("  caller:   ")?;
            at.strip_suffix("  <- blamed")
        });
        let at = caller.and_then(|at| self.span_at(at));
        if let (Some(at), Some(p)) = (at, &self.testing.property)
            && message.starts_with("contract violated: ")
            && p.test.contains(at)
        {
            *p.refused.borrow_mut() = Some(message.to_string());
        }
    }

    /// The place `src/main.tsr:2:5`, as a [line](Self::line) shows it.
    pub fn span_at(&self, place: &str) -> Option<Span> {
        let mut parts = place.rsplitn(3, ':');
        let col: usize = parts.next()?.parse().ok()?;
        let line: u32 = parts.next()?.parse().ok()?;
        let path = parts.next()?;
        let (id, file) = self.sources?.files().find(|(_, f)| *f.path == *path)?;
        if line == 0 || line as usize > file.line_count() {
            return None;
        }
        let start = file.line_start(line);
        let before = file.line_text(line).chars().take(col.checked_sub(1)?);
        let at = start + before.map(|c| c.len_utf8() as u32).sum::<u32>();
        Some(Span::new(id, at, at))
    }

    /// Where the program is, outside the standard library.
    fn in_program(&self) -> Option<Span> {
        if self.testing.at.is_some() {
            return self.testing.at;
        }
        let mut at = Some(self.cur);
        while let Some(f) = at.and_then(|i| self.frames.get(i as usize)) {
            if let Some(code) = &f.code
                && !code.std
                && let Some(i) = code.f.blocks[f.block].insts.get(f.at)
            {
                return Some(i.span);
            }
            at = f.parent;
        }
        None
    }
}

pub const TABLE: &[(&str, Run)] = &[
    ("note_text", |m, _, a| {
        let about = (m.text(&a[0])?.to_string(), m.text(&a[1])?.to_string());
        m.testing.about.push(about);
        Ok(Value::Unit)
    }),
    ("check_fails", |m, _, _| {
        m.check_fails(None);
        Ok(Value::Unit)
    }),
    ("check_snapshot", |m, _, a| {
        let text = m.text(&a[0])?.to_string();
        m.check_fails(Some(text));
        Ok(Value::Unit)
    }),
    ("row_starts", |m, _, a| {
        let name = m.text(&a[0])?.to_string();
        let runs = m.testing.select.as_ref().is_none_or(|s| s(&name));
        if runs {
            match m.testing.property {
                // The time is for all the inputs together.
                Some(_) => m.output.forget(),
                None => m.start_timeout(),
            }
            m.testing.row = Some((name, Instant::now()));
        }
        Ok(Value::Bool(runs))
    }),
    ("row_passes", |m, _, _| {
        m.testing.row_ends(End::Done);
        Ok(Value::Unit)
    }),
    ("row_fails", |m, _, a| {
        let error = m.text(&a[0])?.to_string();
        m.testing.row_ends(End::Error(error));
        Ok(Value::Unit)
    }),
    ("row_panics", |m, _, a| {
        let message = m.text(&a[0])?.to_string();
        let trace = m.text(&a[1])?.to_string();
        m.testing.row_ends(End::Panic { message, trace });
        Ok(Value::Unit)
    }),
    ("property_seed", |m, _, _| {
        Ok(Value::Int(m.testing.property()?.seed.into()))
    }),
    ("property_cases", |m, _, _| {
        Ok(Value::Int(m.testing.property()?.cases.into()))
    }),
    ("case_ended", |m, _, _| {
        Ok(Value::Int(m.testing.property()?.ended()))
    }),
    ("property_reports", |m, _, a| {
        let number = m.int(&a[0])? as i64;
        let steps = m.int(&a[1])? as i64;
        m.testing.property()?.shown = Some(Input {
            values: Vec::new(),
            number,
            steps,
        });
        Ok(Value::Unit)
    }),
    ("property_gives_up", |m, _, a| {
        let (used, left_out) = (m.int(&a[0])?, m.int(&a[1])?);
        let why = format!(
            "the test tried too little: it ran for {used} inputs, and `where`, `filter` or \
             `requires` left out {left_out}\n\
             generate the inputs so that more of them fit, for example with `gen.range`"
        );
        m.testing.rows.push(Row {
            name: String::new(),
            time: Duration::ZERO,
            failures: Vec::new(),
            end: End::Error(why),
            input: None,
        });
        Ok(Value::Unit)
    }),
    ("input_shows", |m, _, _| {
        Ok(Value::Bool(m.testing.property()?.shown.is_some()))
    }),
    ("input_is", |m, _, a| {
        let value = (m.text(&a[0])?.to_string(), m.text(&a[1])?.to_string());
        if let Some(input) = &mut m.testing.property()?.shown {
            input.values.push(value);
        }
        Ok(Value::Unit)
    }),
];
