//! The file of a program for `none-x64`, as a loader reads it.

#![allow(dead_code, reason = "each test uses a part")]

use std::path::Path;

/// A part of the file that is loaded.
#[derive(Debug)]
pub struct Segment {
    pub flags: u32,
    pub address: u64,
    pub load_address: u64,
    /// The size in memory. What the file doesn't have is 0.
    pub size: u64,
    pub bytes: Vec<u8>,
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

pub fn segments(file: &Path) -> Vec<Segment> {
    let bytes = std::fs::read(file).unwrap();
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let all = (0..usize::from(bytes[56])).map(|n| 64 + 56 * n);
    all.filter(|at| u32_at(*at) == 1)
        .map(|at| {
            let from = u64_at(&bytes, at + 8) as usize;
            let len = u64_at(&bytes, at + 32) as usize;
            Segment {
                flags: u32_at(at + 4),
                address: u64_at(&bytes, at + 16),
                load_address: u64_at(&bytes, at + 24),
                size: u64_at(&bytes, at + 40),
                bytes: bytes[from..from + len].to_vec(),
            }
        })
        .collect()
}

/// The address of the first instruction.
pub fn entry(file: &Path) -> u64 {
    u64_at(&std::fs::read(file).unwrap(), 24)
}
