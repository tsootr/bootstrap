//! How a run ended, as text for the person who started it.

use crate::run::{Fault, Machine, Panic, Why};

/// A panic, with a line for each function that was active.
pub fn panic_text(m: &Machine<'_>, p: &Panic) -> String {
    let what = match p.why {
        Why::Panic => "panic",
        _ => "stopped",
    };
    let mut out = format!("{what}: {}\n", p.message);
    for l in &p.trace {
        out.push_str(&format!("  {}\n", m.line(l)));
    }
    out
}

/// What ended the run without unwinding, and the exit code.
pub fn fault_text(m: &Machine<'_>, f: Fault) -> (String, u8) {
    match f {
        Fault::StackOverflow(trace) => {
            let mut out = "error: stack overflow\n".to_string();
            // The same few functions fill the rest.
            for l in trace.iter().take(20) {
                out.push_str(&format!("  {}\n", m.line(l)));
            }
            if trace.len() > 20 {
                out.push_str(&format!("  … and {} more\n", trace.len() - 20));
            }
            (out, 134)
        }
        Fault::Aborted(second, first) => {
            let text = format!(
                "{}{}error: a panic while another panic was cleaning up\n",
                panic_text(m, &first),
                panic_text(m, &second)
            );
            (text, 134)
        }
        Fault::Unsupported(what, span) => {
            let mut out = format!("error: the interpreter doesn't support this yet: {what}\n");
            if let (Some(s), Some(sources)) = (span, m.sources) {
                let file = sources.file(s.file);
                let at = file.line_col(s.lo);
                out.push_str(&format!("  at {}:{}:{}\n", file.path, at.line, at.col));
            }
            (out, 1)
        }
        Fault::Comptime(Some(d)) => (format!("error[E1302]: {}\n", d.message), 1),
        Fault::Constant | Fault::Comptime(None) => ("error: a constant has no value\n".into(), 1),
        Fault::Deadlock(waiting) => {
            let mut out = "error: deadlock: every task waits for another one\n".to_string();
            for (line, what) in waiting {
                let at = line.map_or_else(|| "in the standard library".into(), |l| m.line(&l));
                out.push_str(&format!("  {at}: {what}\n"));
            }
            (out, 1)
        }
        Fault::Exit(code) => (String::new(), code),
        Fault::Timeout => ("error: it took longer than its `@timeout`\n".into(), 1),
        Fault::Budget => ("error: the program ran too long\n".into(), 1),
        Fault::Internal(what) => (
            format!("error: a mistake in the interpreter: {what}\n"),
            134,
        ),
    }
}
