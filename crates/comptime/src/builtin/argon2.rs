//! The memory of argon2id (RFC 9106), which would take the interpreter minutes:
//! `lang/std/crypto/raw/argon2.tsr`.

use super::Run;
use crate::value::Value;

/// The numbers in a block of 1 KiB.
const WORDS: usize = 128;

type Block = [u64; WORDS];

pub const TABLE: &[(&str, Run)] = &[("argon2_memory", |m, _, a| {
    let starts = m.bytes(&a[0])?.to_vec();
    let [quarter, passes, lanes] = [m.int(&a[1])?, m.int(&a[2])?, m.int(&a[3])?];
    let (quarter, lanes) = (quarter as usize, lanes as usize);
    m.make_room((quarter * lanes).checked_mul(4 * 8 * WORDS))?;
    let last = filled(&starts, quarter, passes as usize, lanes);
    let bytes: Vec<u8> = last.iter().flat_map(|w| w.to_le_bytes()).collect();
    Ok(Value::Bytes(bytes.into()))
})];

/// The sum of the last blocks of all lanes.
fn filled(starts: &[u8], quarter: usize, passes: usize, lanes: usize) -> Block {
    let length = 4 * quarter;
    let mut memory = vec![[0; WORDS]; length * lanes];
    for (i, b) in starts.as_chunks::<{ 8 * WORDS }>().0.iter().enumerate() {
        for (w, x) in memory[i / 2 * length + i % 2]
            .iter_mut()
            .zip(b.as_chunks().0)
        {
            *w = u64::from_le_bytes(*x);
        }
    }
    for (pass, slice, lane) in (0..passes)
        .flat_map(|p| (0..4).map(move |s| (p, s)))
        .flat_map(|(p, s)| (0..lanes).map(move |l| (p, s, l)))
    {
        // In the first half of the first pass, the places don't depend on the
        // password.
        let fixed = pass == 0 && slice < 2;
        let mut input = [0; WORDS];
        let what = [pass, lane, slice, memory.len(), passes, 2];
        for (to, from) in input.iter_mut().zip(what) {
            *to = from as u64;
        }
        let mut places = [0; WORDS];
        let first = if pass == 0 && slice == 0 { 2 } else { 0 };
        for index in first..quarter {
            if fixed && (index == first || index % WORDS == 0) {
                input[6] += 1;
                places = mixed(mixed(input));
            }
            let at = slice * quarter + index;
            let before = memory[lane * length + (at + length - 1) % length];
            let chosen = if fixed {
                places[index % WORDS]
            } else {
                before[0]
            };
            let other = match fixed && slice == 0 {
                true => lane,
                false => (chosen >> 32) as usize % lanes,
            };
            let finished = if pass == 0 {
                slice * quarter
            } else {
                length - quarter
            };
            let count = match other == lane {
                true => finished + index - 1,
                false => finished - usize::from(index == 0),
            };
            let x = chosen & 0xffff_ffff;
            let back = ((count as u64 * ((x * x) >> 32)) >> 32) as usize;
            let start = if pass == 0 { 0 } else { (slice + 1) * quarter };
            let chosen = memory[other * length + (start + count - 1 - back) % length];
            let new = mixed(sum(&before, &chosen));
            let to = &mut memory[lane * length + at];
            // Later passes keep what was there.
            *to = if pass == 0 { new } else { sum(to, &new) };
        }
    }
    (0..lanes).fold([0; WORDS], |x, lane| {
        sum(&x, &memory[lane * length + length - 1])
    })
}

fn sum(a: &Block, b: &Block) -> Block {
    std::array::from_fn(|i| a[i] ^ b[i])
}

/// The block after its rows and its columns were mixed, added to itself.
fn mixed(x: Block) -> Block {
    let mut y = x;
    for k in 0..8 {
        round(&mut y, |i| 16 * k + i);
    }
    for k in 0..8 {
        round(&mut y, |i| 2 * k + i / 2 * 16 + i % 2);
    }
    sum(&x, &y)
}

/// A round of BLAKE2b with products, on the 16 words at these places.
fn round(x: &mut Block, place: impl Fn(usize) -> usize) {
    for i in 0..8 {
        let turn = i / 4;
        let [a, b, c, d] = [0, 1, 2, 3].map(|row| place((i + row * turn) % 4 + 4 * row));
        for (r, s) in [(32, 24), (16, 63)] {
            x[a] = grown(x[a], x[b]);
            x[d] = (x[d] ^ x[a]).rotate_right(r);
            x[c] = grown(x[c], x[d]);
            x[b] = (x[b] ^ x[c]).rotate_right(s);
        }
    }
}

fn grown(a: u64, b: u64) -> u64 {
    let product = (a & 0xffff_ffff).wrapping_mul(b & 0xffff_ffff);
    a.wrapping_add(b).wrapping_add(product << 1)
}
