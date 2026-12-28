//! Divisions by a constant, without the slow instruction for a division.
//!
//! Every number has 64 bits here; a smaller one is extended first. The quotient
//! is the upper half of a product, shifted: `x * times / 2^64 / 2^shift`, where
//! `times` is a little more than `2^(64 + shift) / divisor`. How much more is
//! allowed so that no `x` gives a wrong quotient is in Granlund and Montgomery,
//! *Division by Invariant Integers using Multiplication* (1994).

/// How to divide by a number.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Way {
    /// It is this power of two.
    Shift(u32),
    /// With the upper half `h` of `x * times`: `h >> shift`.
    High { times: u64, shift: u32 },
    /// `times` has 65 bits. For a number without a sign, the lower 64 are here,
    /// and the quotient is `(h + (x - h) / 2) >> shift`. For one with a sign,
    /// the product is that of a negative number, and the quotient is
    /// `(h + x) >> shift`. The sum can't overflow.
    More { times: u64, shift: u32 },
}

/// For numbers without a sign. `by` isn't 0.
pub fn unsigned(by: u64) -> Way {
    if by.is_power_of_two() {
        return Way::Shift(by.trailing_zeros());
    }
    for shift in 0..=by.ilog2() {
        let whole = 1u128 << (64 + shift);
        let times = whole / by as u128 + 1;
        if times < 1 << 64 && times * by as u128 - whole <= 1 << shift {
            let times = times as u64;
            return Way::High { times, shift };
        }
    }
    // `2^64 * 2^(shift + 1) / by`, less the `2^64` that doesn't fit.
    let shift = by.ilog2();
    let rest = (1u128 << (shift + 1)) - by as u128;
    let times = ((rest << 64) / by as u128) as u64 + 1;
    Way::More { times, shift }
}

/// For numbers with a sign, by the absolute value of the divisor. The product
/// has a sign too. For an `x` below 0, the result is one too small.
pub fn signed(by: u64) -> Way {
    if by.is_power_of_two() {
        return Way::Shift(by.trailing_zeros());
    }
    let mut shift = 0;
    loop {
        let whole = 1u128 << (64 + shift);
        let times = whole / by as u128 + 1;
        // The last shift, `by.ilog2()`, always suffices.
        if times * by as u128 - whole <= 2 << shift {
            let times = times as u64;
            return match times >> 63 {
                0 => Way::High { times, shift },
                _ => Way::More { times, shift },
            };
        }
        shift += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the machine code does, as a formula.
    fn divide_unsigned(x: u64, by: u64) -> u64 {
        let high = |times: u64| ((x as u128 * times as u128) >> 64) as u64;
        match unsigned(by) {
            Way::Shift(n) => x >> n,
            Way::High { times, shift } => high(times) >> shift,
            Way::More { times, shift } => {
                let h = high(times);
                (h + ((x - h) >> 1)) >> shift
            }
        }
    }

    fn divide_signed(x: i64, by: i64) -> i64 {
        let high = |times: u64| ((x as i128 * times as i64 as i128) >> 64) as i64;
        let q = match signed(by.unsigned_abs()) {
            Way::Shift(0) => x,
            Way::Shift(n) => (x.wrapping_add(((x >> 63) as u64 >> (64 - n)) as i64)) >> n,
            Way::High { times, shift } => (high(times) >> shift) - (x >> 63),
            Way::More { times, shift } => ((high(times) + x) >> shift) - (x >> 63),
        };
        if by < 0 { q.wrapping_neg() } else { q }
    }

    /// Small numbers, those around each power of two, and some between.
    fn numbers() -> Vec<u64> {
        let mut all: Vec<u64> = (0..70).collect();
        for n in 0..64 {
            all.extend((0..5).map(|k| (1u64 << n).wrapping_add(k).wrapping_sub(2)));
        }
        let mut x = 1u64;
        for n in 0..64 {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            all.push(x >> (n % 64));
        }
        all.extend([
            1_000,
            10_000,
            1_000_003,
            1_000_000_007,
            11400714819323198485,
        ]);
        all.extend(all.clone().iter().map(|n| n.wrapping_neg()));
        all.sort_unstable();
        all.dedup();
        all
    }

    #[test]
    fn quotients() {
        let all = numbers();
        for &by in all.iter().filter(|n| **n != 0) {
            // The multiples of the divisor, and the numbers next to them, are
            // where a quotient changes.
            let near = [
                1,
                2,
                3,
                1000,
                u64::MAX / by,
                u64::MAX / by / 2,
                (1 << 63) / by,
            ]
            .into_iter()
            .flat_map(|k| (0..3).map(move |d| k.wrapping_mul(by).wrapping_add(d).wrapping_sub(1)));
            for x in all.iter().copied().chain(near) {
                assert_eq!(divide_unsigned(x, by), x / by, "{x} / {by}");
                for (x, by) in [
                    (x as i64, by as i64),
                    ((x as i64).wrapping_neg(), by as i64),
                ] {
                    if (x, by) != (i64::MIN, -1) {
                        assert_eq!(divide_signed(x, by), x / by, "{x} / {by}");
                    }
                }
            }
        }
    }
}
