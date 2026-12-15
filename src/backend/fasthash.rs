//! A small, fast hasher for the back end's tables of integers (M18).
//!
//! The standard library's default hasher is chosen to resist crafted
//! keys, which costs about ten times as much per lookup as this one. The
//! keys here are register numbers and positions the compiler produced
//! itself, so collisions an attacker could pick are not a concern, and the
//! output never depends on a table's iteration order.
//!
//! M39 moved the optimiser's maps (constfold, simplify, branch, gvn,
//! mem2reg, sra, loadelim) and the BIR reader's name tables onto it: the
//! move took about 4% off the time to compile sqlite3.c at -O1.
//!
//! Each word is mixed in with a rotate, an xor and a multiplication by the
//! odd constant 2^64 divided by the golden ratio (Knuth, TAOCP vol. 3,
//! 6.4, multiplicative hashing).

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

const GOLDEN: u64 = 0x9e37_79b9_7f4a_7c15;

#[derive(Default, Clone, Copy)]
pub struct FastHasher(u64);

impl FastHasher {
    #[inline]
    fn mix(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(GOLDEN);
    }
}

impl Hasher for FastHasher {
    #[inline]
    fn finish(&self) -> u64 {
        // The high bits are the best mixed; fold them down so the low
        // bits that a table indexes by are good too.
        self.0 ^ (self.0 >> 32)
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut chunks = bytes.chunks_exact(8);
        for c in &mut chunks {
            self.mix(u64::from_le_bytes(c.try_into().expect("8 bytes")));
        }
        let rest = chunks.remainder();
        if !rest.is_empty() {
            let mut buf = [0u8; 8];
            buf[..rest.len()].copy_from_slice(rest);
            self.mix(u64::from_le_bytes(buf));
        }
    }

    #[inline]
    fn write_u8(&mut self, n: u8) {
        self.mix(u64::from(n));
    }

    #[inline]
    fn write_u32(&mut self, n: u32) {
        self.mix(u64::from(n));
    }

    #[inline]
    fn write_u64(&mut self, n: u64) {
        self.mix(n);
    }

    #[inline]
    fn write_usize(&mut self, n: usize) {
        self.mix(n as u64);
    }
}

pub type FastBuild = BuildHasherDefault<FastHasher>;
pub type FastMap<K, V> = HashMap<K, V, FastBuild>;
pub type FastSet<K> = HashSet<K, FastBuild>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn behaves_like_a_map() {
        let mut m: FastMap<(u32, u32), u32> = FastMap::default();
        for i in 0..1000u32 {
            m.insert((i, i * 7), i);
        }
        assert_eq!(m.len(), 1000);
        assert_eq!(m[&(10, 70)], 10);
        assert!(!m.contains_key(&(10, 71)));
        let mut s: FastSet<String> = FastSet::default();
        assert!(s.insert("a".to_string()));
        assert!(!s.insert("a".to_string()));
        assert!(s.contains("a"));
    }

    #[test]
    fn spreads_small_keys() {
        use std::hash::BuildHasher;
        let b = FastBuild::default();
        let hashes: HashSet<u64> = (0..4096u32).map(|i| b.hash_one(i) & 0xfff).collect();
        // Sequential keys should land in many different low-bit buckets.
        assert!(hashes.len() > 2000, "{}", hashes.len());
    }
}
