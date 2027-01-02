//! Compact string interner with open-addressing hash table and live-set compaction.

use crate::core::FastHasher;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::hash::Hasher;

/// Handle to a string stored in an [`Interner`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct InternId(pub u32);

#[inline(always)]
fn hash_str(s: &str) -> u64 {
    let b = s.as_bytes();
    let len = b.len();
    if len <= 8 {
        let mut buf = [0u8; 8];
        buf[..len].copy_from_slice(b);
        let w = u64::from_le_bytes(buf);
        let h = w.wrapping_mul(0x517c_c1b7_2722_0a95);
        return (h.rotate_left(5) ^ len as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    let mut h = FastHasher::default();
    h.write(b);
    h.write_usize(len);
    h.finish()
}

#[derive(Clone, Copy)]
struct InternEntry {
    hash: u64,
    start: u32,
    end: u32,
}

const _: () = assert!(core::mem::size_of::<InternEntry>() == 16);

/// Flat-buffer string interner with open-addressing hash table and sequential/
/// transition hit predictors: zero per-string heap allocations, O(1) empty-string
/// fast path, and zero-hash hits when views emit strings in stable order.
pub struct Interner {
    buf: String,
    entries: Vec<InternEntry>,
    /// Power-of-2 open-addressing table storing `id + 1` (0 = empty).
    table: Vec<u32>,
    /// Direct-mapped transition cache `(prev_id, next_id)` replacing per-entry `next_pred`.
    pred: [(u32, u32); 16],
    /// Last returned id for transition prediction.
    last_hit: u32,
    /// Last monotonically advancing id for sequential unique string prediction.
    last_seq: u32,
}

impl Default for Interner {
    fn default() -> Self {
        Self {
            buf: String::new(),
            entries: Vec::new(),
            table: vec![0; 64],
            pred: [(u32::MAX, 0); 16],
            last_hit: 0,
            last_seq: 0,
        }
    }
}

impl Interner {
    /// Bytes of interned text held. Every distinct string ever interned
    /// stays until the owner compacts or rebuilds the interner.
    #[inline]
    pub fn byte_len(&self) -> usize {
        self.buf.len()
    }

    /// An empty interner (pre-populated with `""` at [`InternId(0)`]).
    pub fn new() -> Self {
        let mut s = Self::default();
        s.get_or_intern("");
        s
    }

    #[inline(always)]
    fn eq_entry(&self, e: InternEntry, sb: &[u8]) -> bool {
        (e.end - e.start) as usize == sb.len()
            && &self.buf.as_bytes()[e.start as usize..e.end as usize] == sb
    }

    #[inline]
    fn probe(&self, sb: &[u8], h: u64) -> Result<u32, usize> {
        let mask = self.table.len() - 1;
        let mut slot = (h as usize) & mask;
        loop {
            let entry = self.table[slot];
            if entry == 0 {
                return Err(slot);
            }
            let id = (entry - 1) as usize;
            let e = self.entries[id];
            if e.hash == h && self.eq_entry(e, sb) {
                return Ok(id as u32);
            }
            slot = (slot + 1) & mask;
        }
    }

    #[inline]
    fn rehash(&mut self) {
        let cap = (self.table.len() * 2).max(64);
        let (mask, mut tbl) = (cap - 1, vec![0u32; cap]);
        for (id, e) in self.entries.iter().enumerate() {
            let mut slot = (e.hash as usize) & mask;
            while tbl[slot] != 0 {
                slot = (slot + 1) & mask;
            }
            tbl[slot] = id as u32 + 1;
        }
        self.table = tbl;
    }

    /// Precomputed content hash for `id` in O(1), invariant across compaction.
    #[inline(always)]
    #[doc(hidden)]
    pub fn hash_of(&self, id: InternId) -> u64 {
        self.entries
            .get(id.0 as usize)
            .map_or(0, |entry| entry.hash)
    }

    /// Find an existing string without changing insertion or prediction state.
    pub fn lookup(&self, text: &str) -> Option<InternId> {
        self.probe(text.as_bytes(), hash_str(text))
            .ok()
            .map(InternId)
    }

    /// The ID for `s`, storing it first if it is new.
    #[inline]
    pub fn get_or_intern(&mut self, s: &str) -> InternId {
        if s.is_empty() && self.entries.first().is_some_and(|e| e.start == e.end) {
            return InternId(0);
        }
        let sb = s.as_bytes();
        let prev = self.last_hit;
        if (prev as usize) < self.entries.len() {
            let (p_from, p_to) = self.pred[(prev as usize) & 15];
            if p_from == prev {
                let pred = p_to as usize;
                if pred < self.entries.len() && self.eq_entry(self.entries[pred], sb) {
                    self.last_hit = p_to;
                    return InternId(p_to);
                }
            }
        }
        let seq_next = self.last_seq as usize + 1;
        if seq_next < self.entries.len() && self.eq_entry(self.entries[seq_next], sb) {
            let id = seq_next as u32;
            self.pred[(prev as usize) & 15] = (prev, id);
            self.last_hit = id;
            self.last_seq = id;
            return InternId(id);
        }
        let h = hash_str(s);
        let slot = match self.probe(sb, h) {
            Ok(id) => {
                self.pred[(prev as usize) & 15] = (prev, id);
                self.last_hit = id;
                if id != 0 && (id > self.last_seq || id + 8 < self.last_seq) {
                    self.last_seq = id;
                }
                return InternId(id);
            }
            Err(slot) => slot,
        };
        let (id, start) = (self.entries.len() as u32, self.buf.len() as u32);
        self.buf.push_str(s);
        self.entries.push(InternEntry {
            hash: h,
            start,
            end: self.buf.len() as u32,
        });
        self.pred[(prev as usize) & 15] = (prev, id);
        if self.entries.len() * 2 >= self.table.len() {
            self.rehash();
        } else {
            self.table[slot] = id + 1;
        }
        self.last_hit = id;
        self.last_seq = id;
        InternId(id)
    }

    /// Rebuilds the interner keeping only entries marked `true` in `live`
    /// (plus slot `0` when it holds `""`), freeing dead bytes and oversized
    /// table allocations. Returns a map `old_id -> new_id` (`u32::MAX` = dead).
    #[doc(hidden)]
    pub fn compact_with_remap(&mut self, live: &[bool]) -> Vec<u32> {
        let len = self.entries.len();
        let keep_zero = self.entries.first().is_some_and(|e| e.start == e.end);
        let mut live_count = 0usize;
        let mut live_bytes = 0usize;
        for (i, e) in self.entries.iter().enumerate() {
            let is_live = (i == 0 && keep_zero) || live.get(i).copied().unwrap_or(false);
            if is_live {
                live_count += 1;
                live_bytes += (e.end - e.start) as usize;
            }
        }
        let mut table_cap = 64usize;
        let target = live_count.saturating_mul(2).max(64);
        while table_cap < target {
            table_cap <<= 1;
        }
        let mask = table_cap - 1;
        // Free the old hash table before allocating the compacted buffers.
        self.table = Vec::new();
        let mut buf = String::with_capacity(live_bytes);
        let mut entries = Vec::with_capacity(live_count);
        let mut table = vec![0u32; table_cap];
        let mut remap = vec![u32::MAX; len];
        let old_bytes = self.buf.as_bytes();
        for (i, e) in self.entries.iter().enumerate() {
            let is_live = (i == 0 && keep_zero) || live.get(i).copied().unwrap_or(false);
            if !is_live {
                continue;
            }
            let new_id = entries.len() as u32;
            remap[i] = new_id;
            let start = buf.len() as u32;
            let text = core::str::from_utf8(&old_bytes[e.start as usize..e.end as usize])
                .expect("interned buffer is valid UTF-8");
            buf.push_str(text);
            let end = buf.len() as u32;
            entries.push(InternEntry {
                hash: e.hash,
                start,
                end,
            });
            let mut slot = (e.hash as usize) & mask;
            while table[slot] != 0 {
                slot = (slot + 1) & mask;
            }
            table[slot] = new_id + 1;
        }
        *self = Self {
            buf,
            entries,
            table,
            pred: [(u32::MAX, 0); 16],
            last_hit: 0,
            last_seq: 0,
        };
        remap
    }

    /// The string for `id`. Panics if `id` came from another interner.
    #[inline(always)]
    pub fn resolve(&self, id: InternId) -> &str {
        let e = self.entries[id.0 as usize];
        &self.buf[e.start as usize..e.end as usize]
    }

    /// The ID for `s` if it has been interned.
    #[inline]
    pub fn find(&self, s: &str) -> Option<InternId> {
        if s.is_empty() && self.entries.first().is_some_and(|e| e.start == e.end) {
            return Some(InternId(0));
        }
        self.probe(s.as_bytes(), hash_str(s)).ok().map(InternId)
    }

    /// The ID `s` has, or would get if interned next.
    #[inline]
    pub fn peek_id(&self, s: &str) -> InternId {
        self.find(s).unwrap_or(InternId(self.entries.len() as u32))
    }

    /// Number of interned strings.
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether nothing has been interned.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Shrinks excess backing storage when capacity significantly exceeds live length.
    #[doc(hidden)]
    pub fn shrink_excess(&mut self) {
        if self.entries.capacity() > self.entries.len() + self.entries.len() / 4 + 8 {
            self.entries.shrink_to_fit();
        }
        if self.buf.capacity() > self.buf.len() + self.buf.len() / 4 + 64 {
            self.buf.shrink_to_fit();
        }
    }
}
