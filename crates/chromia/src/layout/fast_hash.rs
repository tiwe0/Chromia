//! Zero-dependency fast non-cryptographic hashing (`FxHasher` / `FxBuildHasher`),
//! dense L1-cache-friendly bitsets (`DenseBitSet`), and WHATWG Infra §4.6 ASCII
//! whitespace tokenization for layout rule indexing and DOM/Taffy tables.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hasher};

const FX_SEED: u64 = 0x517c_c1b7_2722_0a95;

/// Fast non-cryptographic multiply-rotate hasher modeled on `rustc-hash`.
///
/// Safe for internal stylesheet/layout lookup tables where keys are bounded by
/// page CSS and DOM size; eliminates SipHash overhead on hot class/tag probes.
#[derive(Debug, Default, Clone)]
pub(crate) struct FxHasher {
    hash: u64,
}

impl FxHasher {
    #[inline]
    fn add_word(&mut self, word: u64) {
        self.hash = (self.hash.rotate_left(5) ^ word).wrapping_mul(FX_SEED);
    }
}

impl Hasher for FxHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut chunks = bytes.chunks_exact(8);
        for chunk in chunks.by_ref() {
            let word = u64::from_ne_bytes([
                chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
            ]);
            self.add_word(word);
        }
        let mut rem = chunks.remainder();
        if rem.len() >= 4 {
            let word = u32::from_ne_bytes([rem[0], rem[1], rem[2], rem[3]]);
            self.add_word(u64::from(word));
            rem = &rem[4..];
        }
        if rem.len() >= 2 {
            let word = u16::from_ne_bytes([rem[0], rem[1]]);
            self.add_word(u64::from(word));
            rem = &rem[2..];
        }
        if let Some(&b) = rem.first() {
            self.add_word(u64::from(b));
        }
    }

    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.add_word(u64::from(i));
    }

    #[inline]
    fn write_u16(&mut self, i: u16) {
        self.add_word(u64::from(i));
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.add_word(u64::from(i));
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.add_word(i);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.add_word(i as u64);
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.hash
    }
}

/// Deterministic [`BuildHasher`] producing [`FxHasher`] instances.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct FxBuildHasher;

impl BuildHasher for FxBuildHasher {
    type Hasher = FxHasher;

    #[inline]
    fn build_hasher(&self) -> FxHasher {
        FxHasher::default()
    }
}

pub(crate) type FastMap<K, V> = HashMap<K, V, FxBuildHasher>;
pub(crate) type FastSet<K> = HashSet<K, FxBuildHasher>;

/// Dense, reusable bitset indexed by small integer IDs (`NodeId`, `taffy::NodeId`).
///
/// 3,800 nodes occupy just 480 bytes in L1 cache and reset via a single
/// contiguous zero-fill without dropping heap capacity.
#[derive(Debug, Clone, Default)]
pub(crate) struct DenseBitSet {
    words: Vec<u64>,
}

impl DenseBitSet {
    /// Reset all bits to `0`, ensuring capacity for at least `bit_len` bits
    /// while reusing the existing allocation.
    #[inline]
    pub(crate) fn clear_zeroed(&mut self, bit_len: usize) {
        self.words.fill(0);
        let need = bit_len.div_ceil(64);
        if self.words.len() < need {
            self.words.resize(need, 0);
        }
    }

    /// Set bit `idx` and return `true` iff it was previously unset (matching
    /// `HashSet::insert`). Auto-grows cleanly when `idx` exceeds current width.
    #[inline]
    pub(crate) fn insert(&mut self, idx: usize) -> bool {
        let word = idx >> 6;
        if word >= self.words.len() {
            self.words.resize(word + 1, 0);
        }
        let mask = 1u64 << (idx & 63);
        let prev = self.words[word];
        self.words[word] = prev | mask;
        (prev & mask) == 0
    }

    /// Return `true` iff bit `idx` is set.
    #[inline]
    pub(crate) fn contains(&self, idx: usize) -> bool {
        let word = idx >> 6;
        word < self.words.len() && (self.words[word] & (1u64 << (idx & 63))) != 0
    }

    /// Clear bit `idx` if present.
    #[cfg(test)]
    #[inline]
    pub(crate) fn remove(&mut self, idx: usize) {
        let word = idx >> 6;
        if word < self.words.len() {
            self.words[word] &= !(1u64 << (idx & 63));
        }
    }
}

#[inline]
fn is_ascii_whitespace_byte(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\x0c' | b'\r')
}

/// Zero-UTF-8-decoding iterator splitting on WHATWG Infra §4.6 ASCII whitespace
/// (`' '`, `\t`, `\n`, `\x0c`, `\r`).
pub(crate) struct AsciiWhitespaceIter<'a> {
    rest: &'a str,
}

impl<'a> Iterator for AsciiWhitespaceIter<'a> {
    type Item = &'a str;

    #[inline]
    fn next(&mut self) -> Option<&'a str> {
        let bytes = self.rest.as_bytes();
        let start = bytes.iter().position(|&b| !is_ascii_whitespace_byte(b))?;
        let tail = &self.rest[start..];
        match tail
            .as_bytes()
            .iter()
            .position(|&b| is_ascii_whitespace_byte(b))
        {
            Some(len) => {
                let tok = &tail[..len];
                self.rest = &tail[len + 1..];
                Some(tok)
            }
            None => {
                self.rest = "";
                Some(tail)
            }
        }
    }
}

/// Split `s` on WHATWG Infra §4.6 ASCII whitespace (`' '`, `\t`, `\n`, `\x0c`, `\r`),
/// skipping empty runs and preserving non-ASCII characters (e.g. `\u{00A0}`).
#[inline]
pub(crate) fn split_ascii_whitespace(s: &str) -> AsciiWhitespaceIter<'_> {
    AsciiWhitespaceIter { rest: s }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash_str(s: &str) -> u64 {
        FxBuildHasher.hash_one(s)
    }

    #[test]
    fn fx_hasher_is_deterministic_and_distinguishes_keys() {
        assert_eq!(hash_str("r-1oszu61"), hash_str("r-1oszu61"));
        assert_ne!(hash_str("r-1oszu61"), hash_str("r-1oszu62"));
        assert_ne!(hash_str("a"), hash_str("b"));
        assert_ne!(hash_str("ab"), hash_str("ba"));
        assert_ne!(hash_str("abcdefgh"), hash_str("abcdefgi"));

        let mut unique = FastSet::default();
        for i in 0..500 {
            unique.insert(hash_str(&format!("tw-class-{i}")));
        }
        assert_eq!(unique.len(), 500, "expected 0 collisions across 500 keys");
    }

    #[test]
    fn dense_bitset_word_boundaries_and_reuse() {
        let mut bs = DenseBitSet::default();
        for &idx in &[0usize, 1, 63, 64, 65, 127, 128, 191, 192, 513] {
            assert!(!bs.contains(idx));
            assert!(bs.insert(idx), "first insert of {idx} must return true");
            assert!(!bs.insert(idx), "second insert of {idx} must return false");
            assert!(bs.contains(idx));
        }
        assert!(!bs.contains(62));
        assert!(!bs.contains(129));

        bs.remove(63);
        bs.remove(64);
        assert!(!bs.contains(63));
        assert!(!bs.contains(64));
        assert!(bs.contains(65));

        let cap_before = bs.words.capacity();
        bs.clear_zeroed(200);
        assert_eq!(bs.words.capacity(), cap_before);
        for &idx in &[0usize, 1, 65, 127, 128, 513] {
            assert!(!bs.contains(idx));
        }
    }

    #[test]
    fn split_ascii_whitespace_matches_whatwg_infra() {
        let tokens: Vec<&str> =
            split_ascii_whitespace(" \tfoo\n\x0cbar\r\n  baz\u{00A0}qux \x0c ").collect();
        assert_eq!(tokens, vec!["foo", "bar", "baz\u{00A0}qux"]);
        assert_eq!(split_ascii_whitespace("   \t\n\x0c\r  ").next(), None);
        assert_eq!(split_ascii_whitespace("").next(), None);
    }
}
