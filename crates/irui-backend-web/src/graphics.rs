//! Bounded RGBA custom canvases around semantic browser frames.
use crate::{controls::BrowserFrame, put_uvarint, Cursor, DecodeError};
use alloc::{collections::BTreeSet, vec::Vec};
use irui_core::render::{MAX_PROJECTED_IMAGES, MAX_PROJECTED_PIXELS, MAX_PROJECTED_SIDE};

/// One custom widget's RGBA image in local logical pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CanvasImage {
    /// Stable Custom node identity.
    pub id: u64,
    /// Positive pixel width, at most 1024.
    pub width: u32,
    /// Positive pixel height, at most 1024.
    pub height: u32,
    /// Exactly width * height * 4 RGBA bytes.
    pub rgba: Vec<u8>,
}
/// Graphics-capable browser envelope. IRUG v1 contains one IRUF frame and
/// a complete image snapshot; removing an image removes its previous canvas.
#[derive(Clone, Debug, PartialEq)]
pub struct GraphicsFrame {
    /// Existing semantic arena frame.
    pub frame: BrowserFrame,
    /// Complete custom image snapshot, with at most 262144 pixels total.
    pub images: Vec<CanvasImage>,
}
impl GraphicsFrame {
    /// Encode an IRUG v1 envelope with the current password acknowledgement.
    pub fn encode(&self, ack: Option<u64>) -> Vec<u8> {
        let embedded = self.frame.encode_with_password_ack(ack);
        let mut out = b"IRUG\x01".to_vec();
        put_uvarint(&mut out, embedded.len() as u64);
        out.extend(embedded);
        put_uvarint(&mut out, self.images.len() as u64);
        for image in &self.images {
            out.extend(image.id.to_le_bytes());
            put_uvarint(&mut out, u64::from(image.width));
            put_uvarint(&mut out, u64::from(image.height));
            out.extend(&image.rgba);
        }
        out
    }
    /// Decode strictly, rejecting recursion, duplicates and oversized image budgets.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        if bytes.len() > 4 * 1024 * 1024 {
            return Err(DecodeError::InvalidData("graphics frame exceeds 4 MiB"));
        }
        let mut c = Cursor { bytes, pos: 0 };
        c.header(b"IRUG", &[1])?;
        let size = count(&mut c, 4 * 1024 * 1024)?;
        let inner = c.bytes(size)?;
        if !inner.starts_with(b"IRUF") {
            return Err(DecodeError::InvalidData(
                "graphics frame requires semantic frame",
            ));
        }
        let frame = BrowserFrame::decode(inner)?;
        let image_count = count(&mut c, MAX_PROJECTED_IMAGES)?;
        let mut images = Vec::with_capacity(image_count);
        let mut ids = BTreeSet::new();
        let mut pixels = 0usize;
        for _ in 0..image_count {
            let id = c.u64()?;
            let width = count(&mut c, MAX_PROJECTED_SIDE as usize)?;
            let height = count(&mut c, MAX_PROJECTED_SIDE as usize)?;
            pixels += width * height;
            if width == 0 || height == 0 || pixels > MAX_PROJECTED_PIXELS || !ids.insert(id) {
                return Err(DecodeError::InvalidData("invalid custom canvas"));
            }
            let rgba = c.bytes(width * height * 4)?.to_vec();
            images.push(CanvasImage {
                id,
                width: width as u32,
                height: height as u32,
                rgba,
            });
        }
        c.eof()?;
        Ok(Self { frame, images })
    }
}

fn count(c: &mut Cursor<'_>, limit: usize) -> Result<usize, DecodeError> {
    let count = c.uvarint()?;
    if count > limit as u64 {
        return Err(DecodeError::InvalidData("custom canvas budget exceeded"));
    }
    Ok(count as usize)
}

impl CanvasImage {
    /// Opaque BMP data URL for HTML-only consumers. No executable image format
    /// or arbitrary URL is transported by this projection.
    pub(crate) fn bmp_data_url(&self) -> alloc::string::String {
        use alloc::string::String;
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let stride = (self.width as usize * 3 + 3) & !3;
        let size = 54 + stride * self.height as usize;
        let mut bmp = alloc::vec![0u8; size];
        bmp[..2].copy_from_slice(b"BM");
        bmp[2..6].copy_from_slice(&(size as u32).to_le_bytes());
        bmp[10..14].copy_from_slice(&54u32.to_le_bytes());
        bmp[14..18].copy_from_slice(&40u32.to_le_bytes());
        bmp[18..22].copy_from_slice(&self.width.to_le_bytes());
        bmp[22..26].copy_from_slice(&(-(self.height as i32)).to_le_bytes());
        bmp[26..28].copy_from_slice(&1u16.to_le_bytes());
        bmp[28..30].copy_from_slice(&24u16.to_le_bytes());
        for y in 0..self.height as usize {
            for x in 0..self.width as usize {
                let source = (y * self.width as usize + x) * 4;
                let target = 54 + y * stride + x * 3;
                bmp[target..target + 3].copy_from_slice(&[
                    self.rgba[source + 2],
                    self.rgba[source + 1],
                    self.rgba[source],
                ]);
            }
        }
        let mut url = String::from("data:image/bmp;base64,");
        for chunk in bmp.chunks(3) {
            let value = (u32::from(chunk[0]) << 16)
                | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
                | u32::from(*chunk.get(2).unwrap_or(&0));
            url.push(TABLE[((value >> 18) & 63) as usize] as char);
            url.push(TABLE[((value >> 12) & 63) as usize] as char);
            url.push(if chunk.len() > 1 {
                TABLE[((value >> 6) & 63) as usize] as char
            } else {
                '='
            });
            url.push(if chunk.len() > 2 {
                TABLE[(value & 63) as usize] as char
            } else {
                '='
            });
        }
        url
    }
}
