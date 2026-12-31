//! Specialized embedded display encoders and fixed-capacity stack buffer
//! helpers (`P40`, Sharp Memory LCD, HUB75 LED matrix). Pure `no_std`.

/// Encode a single row of ARGB pixels into Sharp Memory LCD wire format:
/// `[gate_line_1based, packed_lsb_bytes..., 0x00_trailer]`.
///
/// Pixels with luma >= `threshold` are emitted as `1` (white/reflective),
/// bit 0 = leftmost pixel in each byte. Returns total bytes written.
pub fn encode_sharp_row_lsb(line_0based: u8, row: &[u32], threshold: u8, out: &mut [u8]) -> usize {
    let data_bytes = row.len().div_ceil(8);
    let total = 1 + data_bytes + 1;
    if out.len() < total {
        return 0;
    }
    out[0] = line_0based.saturating_add(1);
    for (byte_idx, group) in row.chunks(8).enumerate() {
        let mut b = 0u8;
        for (bit, &px) in group.iter().enumerate() {
            let r = (px >> 16) & 0xff;
            let g = (px >> 8) & 0xff;
            let bl = px & 0xff;
            let luma = ((r * 77 + g * 150 + bl * 29) >> 8) as u8;
            if luma >= threshold {
                b |= 1 << bit;
            }
        }
        out[1 + byte_idx] = b;
    }
    out[1 + data_bytes] = 0x00;
    total
}

/// Extract one HUB75 BCM bit-plane (`plane` in `0..8`) for a top/bottom row pair.
///
/// Each output byte encodes `(r1, g1, b1, r2, g2, b2)` in bits `0..=5`.
/// Returns number of pixel columns written.
pub fn pack_hub75_bitplane(top_row: &[u32], bot_row: &[u32], plane: u8, out: &mut [u8]) -> usize {
    let mask = 1u8 << (plane & 7);
    let count = top_row.len().min(bot_row.len()).min(out.len());
    for i in 0..count {
        let t = top_row[i];
        let b = bot_row[i];
        let mut v = 0u8;
        if (((t >> 16) & 0xff) as u8) & mask != 0 {
            v |= 1 << 0;
        }
        if (((t >> 8) & 0xff) as u8) & mask != 0 {
            v |= 1 << 1;
        }
        if ((t & 0xff) as u8) & mask != 0 {
            v |= 1 << 2;
        }
        if (((b >> 16) & 0xff) as u8) & mask != 0 {
            v |= 1 << 3;
        }
        if (((b >> 8) & 0xff) as u8) & mask != 0 {
            v |= 1 << 4;
        }
        if ((b & 0xff) as u8) & mask != 0 {
            v |= 1 << 5;
        }
        out[i] = v;
    }
    count
}

/// Fixed-capacity allocation-free LIFO scratch arena (`P40`).
#[derive(Clone, Debug)]
pub struct StaticArena<T, const N: usize> {
    storage: [T; N],
    len: usize,
}

impl<T: Copy + Default, const N: usize> Default for StaticArena<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Copy + Default, const N: usize> StaticArena<T, N> {
    /// Create an empty fixed-capacity arena on the stack or in static RAM.
    pub fn new() -> Self {
        Self {
            storage: [T::default(); N],
            len: 0,
        }
    }

    /// Push a value, returning its slot index or `None` if full.
    pub fn push(&mut self, value: T) -> Option<usize> {
        if self.len >= N {
            return None;
        }
        let idx = self.len;
        self.storage[idx] = value;
        self.len += 1;
        Some(idx)
    }

    /// Slice of live entries.
    pub fn as_slice(&self) -> &[T] {
        &self.storage[..self.len]
    }

    /// Number of live entries.
    pub fn len(&self) -> usize {
        self.len
    }

    /// True when empty.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Fixed maximum capacity `N`.
    pub const fn capacity(&self) -> usize {
        N
    }

    /// Reset length to zero without releasing memory.
    pub fn clear(&mut self) {
        self.len = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sharp_row_and_hub75_bitplane_pack_accurately() {
        let row = [
            0xffff_ffff,
            0xff00_0000,
            0xffff_ffff,
            0xff00_0000,
            0xff00_0000,
            0xff00_0000,
            0xff00_0000,
            0xffff_ffff,
        ];
        let mut out = [0u8; 3];
        assert_eq!(encode_sharp_row_lsb(4, &row, 128, &mut out), 3);
        assert_eq!(out, [5, 0b1000_0101, 0x00]);
        assert_eq!(encode_sharp_row_lsb(4, &row, 128, &mut [0u8; 2]), 0);

        let top = [0xffff_0000, 0xff00_ff00];
        let bot = [0xff00_00ff, 0xffff_ffff];
        let mut plane = [0u8; 2];
        assert_eq!(pack_hub75_bitplane(&top, &bot, 7, &mut plane), 2);
        // col 0: r1=1 (bit0), b2=1 (bit5) -> 0b10_0001
        assert_eq!(plane[0], 0b10_0001);
        // col 1: g1=1 (bit1), r2=g2=b2=1 (bits3..5) -> 0b11_1010
        assert_eq!(plane[1], 0b11_1010);
    }

    #[test]
    fn static_arena_enforces_capacity_and_resets() {
        let mut arena: StaticArena<u32, 3> = StaticArena::new();
        assert_eq!(arena.capacity(), 3);
        assert_eq!(arena.push(10), Some(0));
        assert_eq!(arena.push(20), Some(1));
        assert_eq!(arena.push(30), Some(2));
        assert_eq!(arena.push(40), None);
        assert_eq!(arena.as_slice(), &[10, 20, 30]);
        arena.clear();
        assert!(arena.is_empty());
    }
}
