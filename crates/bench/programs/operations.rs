use std::{collections::HashMap, hint::black_box as bb, rc::Rc, time::Instant};
#[derive(Clone)]
struct Tok {
    _k: i64,
    _s: i64,
    _l: i64,
}
fn timed(name: &str, n: i64, mut f: impl FnMut() -> i64) {
    let (mut best, mut out) = (f64::MAX, 0);
    for _ in 0..5 {
        let s = Instant::now();
        out = f();
        best = best.min(s.elapsed().as_nanos() as f64);
    }
    println!("{name:<28} {:>8.2} ns   {out}", best / n as f64);
}
fn main() {
    let n = 1_000_000i64;
    timed("push a number", n, || {
        let mut xs = vec![];
        for i in 0..n {
            xs.push(bb(i));
        }
        xs.len() as i64
    });
    let xs: Vec<i64> = (0..n).map(|i| (i * 7919) % 1_000_003).collect();
    timed("sum a list", n, || {
        let mut s = 0i64;
        for x in &xs {
            s = s.checked_add(*x).unwrap();
        }
        s
    });
    timed("sum by index", n, || {
        let mut s = 0i64;
        for i in 0..bb(xs.len()) {
            s = s.checked_add(xs[i]).unwrap();
        }
        s
    });
    timed("push a struct of 24 bytes", n, || {
        let mut t = vec![];
        for i in 0..n {
            t.push(bb(Tok {
                _k: i,
                _s: i,
                _l: 1,
            }));
        }
        t.len() as i64
    });
    timed("push, room is there", n, || {
        let mut xs = Vec::with_capacity(n as usize);
        for i in 0..n {
            xs.push(bb(i));
        }
        xs.len() as i64
    });
    timed("push 100, 10,000 times", n, || {
        let mut s = 0;
        for _ in 0..10_000 {
            let mut xs = vec![];
            for i in 0..100 {
                xs.push(bb(i));
            }
            s += xs.len() as i64;
        }
        s
    });
    timed("a list of 2 numbers", n, || {
        let mut s = 0;
        for i in 0..n {
            let a = bb(vec![i, i + 1]);
            s += a[(i & 1) as usize];
        }
        s
    });
    timed("push to an empty list", n, || {
        let mut s = 0;
        for i in 0..n {
            let mut a = vec![];
            a.push(i);
            s += bb(a).len() as i64;
        }
        s
    });
    timed("a box", n, || {
        let mut s = 0;
        for i in 0..n {
            let b = bb(Box::new(i));
            s += *b;
        }
        s
    });
    let nums: HashMap<i64, i64> = (0..100_000).map(|i| (i * 17, i)).collect();
    timed("map: insert a number", 100_000, || {
        let mut m = HashMap::new();
        for i in 0..100_000i64 {
            m.insert(i * 17, i);
        }
        m.len() as i64
    });
    timed("map: find a number", n, || {
        let mut s = 0;
        for i in 0..n {
            s += nums.get(&((i % 100_000) * 17)).copied().unwrap_or(0);
        }
        s
    });
    let names: Vec<Rc<str>> = (0..10_000).map(|i| format!("name_{i}").into()).collect();
    let ids: HashMap<Rc<str>, i64> = names.iter().cloned().zip(0..).collect();
    timed("map: find a name", n, || {
        let mut s = 0;
        for i in 0..n {
            s += ids.get(&names[(i % 10_000) as usize]).copied().unwrap_or(0);
        }
        s
    });
    timed("text of a number", n, || {
        let mut s = 0;
        for i in 0..n {
            s += bb(format!("{i}")).len() as i64;
        }
        s
    });
    timed("copy a text", n, || {
        let mut s = 0;
        for i in 0..n {
            let t = bb(names[(i % 10_000) as usize].clone());
            s += t.len() as i64;
        }
        s
    });
    timed("compare two names", n, || {
        let mut s = 0;
        for i in 0..n {
            if names[(i % 10_000) as usize] == names[((i * 7) % 10_000) as usize] {
                s += 1;
            }
        }
        s
    });
    let line = "alpha beta gamma delta epsilon zeta eta theta";
    timed("split a line in 8", 100_000, || {
        let mut s = 0;
        for _ in 0..100_000 {
            s += bb(line).split(' ').map(|p| bb(p.to_string())).count() as i64;
        }
        s
    });
    timed("divide by 10, 6 times", n, || {
        let mut s = 0;
        for i in 0..n {
            let mut left = bb(i);
            for _ in 0..6 {
                s += left % 10;
                left /= 10;
            }
        }
        s
    });
    timed("remainder by 10,000", n, || {
        let mut s = 0;
        for i in 0..n {
            s += bb(i) % 10_000;
        }
        s
    });
}
