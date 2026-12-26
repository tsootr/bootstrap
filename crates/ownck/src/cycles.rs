//! Contracts that call themselves through a method (`E1703`). The checker
//! finds the other ones: it knows names, but not yet which method a call
//! calls.

use base::diag::{Diagnostic, codes};
use db::Db;
use resolve::{Modules, Pkg};
use sir::declare::{contract_name, is_contract};
use sir::{Callee, FnRef, Function, LowerFile, Lowered, Op};

/// The errors of the contracts among `bodies`, the raw bodies of a file.
pub fn check(db: &Db, bodies: &[(FnRef, Lowered)], out: &mut Vec<Diagnostic>) {
    for (id, body) in bodies {
        let Ok(f) = body else { continue };
        if matches!(id, FnRef::Checked(_) | FnRef::Why(_)) || !is_contract(db, id) {
            continue;
        }
        // Depth-first, with the path that led to each contract.
        let mut found = Vec::new();
        called(db, f, &mut found);
        let mut stack: Vec<(FnRef, Vec<FnRef>)> =
            found.into_iter().map(|c| (c, Vec::new())).collect();
        let mut seen: Vec<FnRef> = Vec::new();
        while let Some((c, path)) = stack.pop() {
            if c == *id {
                let name = contract_name(db, id);
                let via: Vec<String> = path
                    .iter()
                    .map(|p| format!("`{}`", contract_name(db, p)))
                    .collect();
                let through = match via.is_empty() {
                    true => String::new(),
                    false => format!(" through {}", via.join(", ")),
                };
                let msg = format!("the contract `{name}` calls itself{through}");
                out.push(Diagnostic::error(codes::E1703, f.span, msg));
                break;
            }
            if seen.contains(&c) || seen.len() > 256 {
                continue;
            }
            seen.push(c.clone());
            let mut next = Vec::new();
            with_body(db, &c, bodies, &mut |f| called(db, f, &mut next));
            for n in next {
                let mut p = path.clone();
                p.push(c.clone());
                stack.push((n, p));
            }
        }
    }
}

/// The contracts that `f` and its closures call.
fn called(db: &Db, f: &Function, out: &mut Vec<FnRef>) {
    for i in f.blocks.iter().flat_map(|b| &b.insts) {
        if let Op::Call(callee, _) = i.op.inner()
            && let Callee::Fn { func, .. } = &**callee
            && !out.contains(func)
            && is_contract(db, func)
        {
            out.push(func.clone());
        }
    }
    f.closures.iter().for_each(|c| called(db, c, out));
}

/// Calls `look` with the raw body of `func`, from `here` or another file.
pub fn with_body(
    db: &Db,
    func: &FnRef,
    here: &[(FnRef, Lowered)],
    look: &mut dyn FnMut(&Function),
) {
    let mut find = |all: &[(FnRef, Lowered)]| {
        let body = all.iter().find(|b| b.0 == *func);
        if let Some((_, Ok(f))) = body {
            look(f);
        }
        body.is_some()
    };
    if find(here) {
        return;
    }
    let (pkg, module) = match func {
        FnRef::Item(i) | FnRef::TraitMethod { trait_: i, .. } => (i.pkg, i.module),
        FnRef::Method { imp, .. } | FnRef::Subscript { imp, .. } => (imp.pkg, imp.module),
        _ => return,
    };
    if pkg == Pkg::Std {
        return;
    }
    let modules = db.get::<Modules>(&pkg);
    let Some(m) = modules.modules.get(module as usize) else {
        return;
    };
    let mut files = m.files.iter().chain(&m.test_files);
    files.any(|f| find(&db.get::<LowerFile>(f).0));
}
