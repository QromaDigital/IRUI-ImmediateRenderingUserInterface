//! Shared with the standalone atlas packing benchmark.

pub(super) const BITMAP_ATLAS_H: u32 = 7;
pub(super) const RESERVED_ROWS: u32 = BITMAP_ATLAS_H + 1;
pub(super) const ATLAS_SIZE: [u32; 2] = [1024, 1024];
pub(super) const MAX_ATLAS_DIM: u32 = 4096;
pub(super) const MAX_GLYPH_PX: u32 = 128;
pub(super) const MAX_ENTRIES: usize = 4096;

pub(super) struct Shelf {
    x: u32,
    y: u32,
    height: u32,
}

impl Default for Shelf {
    fn default() -> Self {
        Self {
            x: 0,
            y: RESERVED_ROWS,
            height: 0,
        }
    }
}

impl Shelf {
    pub(super) fn used_rows(&self) -> u32 {
        (self.y + self.height).saturating_sub(RESERVED_ROWS)
    }

    pub(super) fn allocate(
        &mut self,
        atlas_size: [u32; 2],
        width: u32,
        height: u32,
    ) -> Option<[u32; 2]> {
        // A trailing row and column keep neighbouring masks independent.
        let (w, h) = (width + 1, height + 1);
        let [tw, th] = atlas_size;
        let new_row = self.x + w > tw;
        let x = if new_row { 0 } else { self.x };
        let y = if new_row {
            self.y + self.height
        } else {
            self.y
        };
        if w > tw || y + h > th {
            return None;
        }
        self.x = x + w;
        self.y = y;
        self.height = if new_row { h } else { self.height.max(h) };
        Some([x, y])
    }
}
