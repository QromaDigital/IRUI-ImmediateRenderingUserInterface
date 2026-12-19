use irui_core::core::{char_advance, GlyphRef, Size, TextSystem};

pub struct Cantarell;

fn glyph(ch: char, px: f32) -> Option<GlyphRef<'static>> {
    const FONT: &[u8] = include_bytes!("cantarell.bin");
    const RECORD_SIZE: usize = 9;
    if !ch.is_ascii() || px != px as u8 as f32 {
        return None;
    }
    let (index, masks) = FONT[1..].split_at(usize::from(FONT[0]) * RECORD_SIZE);
    let (records, _) = index.as_chunks::<RECORD_SIZE>();
    let position = records
        .binary_search_by_key(&(px as u8, ch as u8), |entry| (entry[0], entry[1]))
        .ok()?;
    let [_, _, width, height, left, top, advance, low, high] = records[position];
    let start = usize::from(u16::from_le_bytes([low, high]));
    let len = usize::from(width) * usize::from(height);
    Some(GlyphRef {
        width: width.into(),
        height: height.into(),
        left: i32::from(left as i8),
        top: i32::from(top as i8),
        advance: advance.into(),
        alpha: &masks[start..start + len],
    })
}

impl TextSystem for Cantarell {
    fn measure(&self, text: &str, px: f32) -> Size {
        let mut size = Size::new(0.0, 0.0);
        for line in text.split('\n') {
            let width = line
                .chars()
                .map(|ch| glyph(ch, px).map_or_else(|| char_advance(ch, px), |mask| mask.advance))
                .sum();
            size.w = size.w.max(width);
            size.h += px * 1.25;
        }
        size
    }

    fn for_each_glyph(
        &self,
        text: &str,
        px: f32,
        emit: &mut dyn FnMut(char, Option<GlyphRef<'_>>),
    ) {
        for ch in text.chars() {
            emit(ch, glyph(ch, px));
        }
    }
}
