//! Golden-file snapshot tests for UI: text, layout, accessibility and
//! pixels, with no extra dependencies.
//!
//! A snapshot is a file checked into your repository next to the tests
//! (`tests/snapshots/<name>.snap`, or `.png` for pixels). The assertion
//! compares the current output with it:
//!
//! - **match**: the test passes;
//! - **mismatch**: the test fails with a line diff (text) or a count of
//!   differing pixels, and writes the new output beside the old one
//!   (`<name>.snap.new`, `<name>.new.png` plus a `<name>.diff.png` that marks
//!   changed pixels in red) for you to look at;
//! - **missing**: the test fails and writes the `.new` file, so a snapshot is
//!   never accepted without someone looking at it.
//!
//! Run with `IRUI_UPDATE_SNAPSHOTS=1` to accept every current output
//! (write or overwrite the snapshots), then review the change in your diff.
//!
//! ```no_run
//! use irui_frontends::extend::{Immediate, ImmediateApp, NoMsg};
//! use irui_frontends::snapshot::{SnapshotExt, Tolerance};
//! use irui_frontends::ui::{TestHarness, Ui};
//! use irui_core::geom::Size;
//!
//! struct Hello;
//! impl ImmediateApp for Hello {
//!     fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
//!         ui.label("Hello");
//!         ui.button("OK");
//!     }
//! }
//! let h = TestHarness::<Immediate<Hello>>::new(Hello, Size::new(200.0, 100.0));
//! h.assert_layout_snapshot("hello_layout");
//! h.assert_a11y_snapshot("hello_a11y");
//! h.assert_pixel_snapshot("hello", Tolerance::default());
//! ```
//!
//! Text snapshots normalise `\r\n` to `\n`, so a Windows checkout with
//! `core.autocrlf` compares equal. Pixel snapshots come from the CPU
//! renderer that every [`App`](crate::ui::App) carries; with the built-in
//! bitmap text they are identical on every OS. With shaped system fonts
//! (`shaped-text`) glyph pixels vary by machine: snapshot
//! layout and accessibility there, or raise the tolerance.
//!
//! The snapshot folder is `$IRUI_SNAPSHOT_DIR` if set, otherwise
//! `tests/snapshots` under the crate being tested (`CARGO_MANIFEST_DIR`).

use crate::ui::{Program, TestHarness};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// The folder snapshots are read from and written to.
pub fn snapshot_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("IRUI_SNAPSHOT_DIR") {
        return PathBuf::from(d);
    }
    let base = std::env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("tests").join("snapshots")
}

fn update_mode() -> bool {
    std::env::var("IRUI_UPDATE_SNAPSHOTS").is_ok_and(|v| !v.is_empty() && v != "0")
}

fn check_name(name: &str) {
    assert!(
        !name.is_empty()
            // `Path::join` replaces the whole directory with a rooted name.
            && !name.starts_with('/')
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/'))
            && !name.contains(".."),
        "snapshot name {name:?}: use letters, digits, '_', '-', '.' and '/'"
    );
}

fn write(path: &Path, bytes: &[u8]) {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).unwrap_or_else(|e| panic!("create {}: {e}", p.display()));
    }
    std::fs::write(path, bytes).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
}

fn normalize(s: &str) -> String {
    let s = s.replace("\r\n", "\n");
    if s.ends_with('\n') {
        s
    } else {
        s + "\n"
    }
}

/// A compact line diff (`-` expected, `+` actual) with up to two lines of
/// context around each change, capped at 200 lines.
pub fn line_diff(expected: &str, actual: &str) -> String {
    let (a, b): (Vec<&str>, Vec<&str>) = (expected.lines().collect(), actual.lines().collect());
    // LCS table; snapshots are small (hundreds of lines). A table this large
    // is not worth building, so past it the two sides are listed in full.
    const MAX_CELLS: usize = 4_000_000;
    let (n, m) = (a.len(), b.len());
    let small = (n + 1).saturating_mul(m + 1) <= MAX_CELLS;
    let mut l = vec![0u32; if small { (n + 1) * (m + 1) } else { 0 }];
    for i in (0..if small { n } else { 0 }).rev() {
        for j in (0..m).rev() {
            l[i * (m + 1) + j] = if a[i] == b[j] {
                l[(i + 1) * (m + 1) + j + 1] + 1
            } else {
                l[(i + 1) * (m + 1) + j].max(l[i * (m + 1) + j + 1])
            };
        }
    }
    let mut ops: Vec<(char, &str)> = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        if i < n && j < m && a[i] == b[j] {
            ops.push((' ', a[i]));
            i += 1;
            j += 1;
        } else if j < m && (i == n || (small && l[i * (m + 1) + j + 1] >= l[(i + 1) * (m + 1) + j]))
        {
            ops.push(('+', b[j]));
            j += 1;
        } else {
            ops.push(('-', a[i]));
            i += 1;
        }
    }
    let near = |k: usize| {
        ops[k.saturating_sub(2)..(k + 3).min(ops.len())]
            .iter()
            .any(|(c, _)| *c != ' ')
    };
    let mut out = String::new();
    let (mut lines, mut skipped) = (0, false);
    for (k, (c, t)) in ops.iter().enumerate() {
        if !near(k) {
            skipped = true;
            continue;
        }
        if skipped {
            out.push_str("   ...\n");
            skipped = false;
        }
        let _ = writeln!(out, " {c} {t}");
        lines += 1;
        if lines == 200 {
            out.push_str("   ... (diff truncated)\n");
            break;
        }
    }
    out
}

/// Compare `actual` with the text snapshot `name` (see the module docs).
#[track_caller]
pub fn assert_snapshot(name: &str, actual: &str) {
    assert_snapshot_in(&snapshot_dir(), update_mode(), name, actual);
}

#[track_caller]
fn assert_snapshot_in(dir: &Path, update: bool, name: &str, actual: &str) {
    check_name(name);
    let path = dir.join(format!("{name}.snap"));
    let new_path = dir.join(format!("{name}.snap.new"));
    let actual = normalize(actual);
    if update {
        write(&path, actual.as_bytes());
        let _ = std::fs::remove_file(&new_path);
        return;
    }
    match std::fs::read_to_string(&path) {
        Ok(expected) if normalize(&expected) == actual => {
            let _ = std::fs::remove_file(&new_path);
        }
        Ok(expected) => {
            write(&new_path, actual.as_bytes());
            panic!(
                "snapshot `{name}` changed ({}):\n{}\nnew output written to {}; \
                 rerun with IRUI_UPDATE_SNAPSHOTS=1 to accept it",
                path.display(),
                line_diff(&normalize(&expected), &actual),
                new_path.display()
            );
        }
        Err(_) => {
            write(&new_path, actual.as_bytes());
            panic!(
                "snapshot `{name}` does not exist yet; review {} and rename it to {}, \
                 or rerun with IRUI_UPDATE_SNAPSHOTS=1",
                new_path.display(),
                path.display()
            );
        }
    }
}

/// How different two images may be and still match. Default is an exact match.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tolerance {
    /// Largest per-channel difference (0-255) that still counts as equal.
    pub channel: u8,
    /// How many pixels may exceed `channel` before the snapshot fails.
    pub pixels: usize,
}

/// An RGBA8 image, row-major, as stored in pixel snapshots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `width * height * 4` bytes, RGBA.
    pub rgba: Vec<u8>,
}

/// Why [`Image::from_png`] rejected a file: not a PNG, or a PNG that
/// [`Image::to_png`] did not write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PngError(String);

impl std::fmt::Display for PngError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PngError {}

impl Image {
    /// Build from ARGB `u32` pixels (the CPU renderer's framebuffer format).
    pub fn from_argb(width: u32, height: u32, argb: &[u32]) -> Self {
        assert_eq!(argb.len(), (width * height) as usize, "pixel count");
        let mut rgba = Vec::with_capacity(argb.len() * 4);
        for &p in argb {
            rgba.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8, 0xff]);
        }
        Self {
            width,
            height,
            rgba,
        }
    }

    /// Encode as PNG (8-bit RGBA, run-length compressed), viewable in any
    /// image viewer and in GitHub's image diff.
    pub fn to_png(&self) -> Vec<u8> {
        png::encode(self)
    }

    /// Decode a PNG written by [`to_png`](Self::to_png). PNGs re-saved by
    /// other tools (dynamic Huffman, other filters) are rejected: re-create
    /// such a snapshot with `IRUI_UPDATE_SNAPSHOTS=1`.
    pub fn from_png(bytes: &[u8]) -> Result<Self, PngError> {
        png::decode(bytes).map_err(PngError)
    }

    fn pixel_pairs<'a>(
        &'a self,
        other: &'a Image,
    ) -> impl Iterator<Item = (&'a [u8; 4], &'a [u8; 4])> {
        self.rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(other.rgba.as_chunks::<4>().0.iter())
    }

    fn pixel_differs(a: &[u8; 4], b: &[u8; 4], channel: u8) -> bool {
        a.iter().zip(b).any(|(x, y)| x.abs_diff(*y) > channel)
    }

    /// Count pixels whose largest channel difference exceeds `channel`;
    /// `None` when the sizes differ.
    pub fn diff_count(&self, other: &Image, channel: u8) -> Option<usize> {
        ((self.width, self.height) == (other.width, other.height)).then(|| {
            self.pixel_pairs(other)
                .filter(|(a, b)| Self::pixel_differs(a, b, channel))
                .count()
        })
    }

    /// Detailed pixel difference statistics between `self` and `other`, or
    /// `None` when the sizes differ.
    pub fn pixel_diff(&self, other: &Image, channel: u8) -> Option<PixelDiff> {
        if (self.width, self.height) != (other.width, other.height) {
            return None;
        }
        let total_pixels = (self.width as usize).saturating_mul(self.height as usize);
        let mut changed_pixels = 0usize;
        let mut max_delta = 0u8;
        let mut sum_delta = 0u64;
        for (a, b) in self.pixel_pairs(other) {
            let dr = a[0].abs_diff(b[0]);
            let dg = a[1].abs_diff(b[1]);
            let db = a[2].abs_diff(b[2]);
            let da = a[3].abs_diff(b[3]);
            let px_max = dr.max(dg).max(db).max(da);
            if px_max > max_delta {
                max_delta = px_max;
            }
            sum_delta += dr as u64 + dg as u64 + db as u64 + da as u64;
            if px_max > channel {
                changed_pixels += 1;
            }
        }
        let denom = (total_pixels as f64) * 4.0;
        let mean_delta = if denom > 0.0 {
            sum_delta as f64 / denom
        } else {
            0.0
        };
        Some(PixelDiff {
            total_pixels,
            changed_pixels,
            max_delta,
            mean_delta,
        })
    }

    /// A diff image: changed pixels red, unchanged ones dimmed.
    pub fn diff_image(&self, other: &Image, channel: u8) -> Image {
        let mut rgba = Vec::with_capacity(self.rgba.len());
        for (a, b) in self.pixel_pairs(other) {
            if Self::pixel_differs(a, b, channel) {
                rgba.extend_from_slice(&[255, 0, 0, 255]);
            } else {
                rgba.extend_from_slice(&[a[0] / 3, a[1] / 3, a[2] / 3, 255]);
            }
        }
        Image {
            width: self.width,
            height: self.height,
            rgba,
        }
    }
}

/// Summary of differences between two same-sized [`Image`]s.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PixelDiff {
    /// Total number of pixels compared (`width * height`).
    pub total_pixels: usize,
    /// Number of pixels exceeding the per-channel threshold.
    pub changed_pixels: usize,
    /// Largest single-channel absolute difference across the image (`0..=255`).
    pub max_delta: u8,
    /// Mean absolute difference per RGBA channel (`0.0..=255.0`).
    pub mean_delta: f64,
}

impl PixelDiff {
    /// Fraction of pixels that exceeded the threshold (`0.0..=1.0`).
    pub fn changed_ratio(&self) -> f64 {
        if self.total_pixels == 0 {
            0.0
        } else {
            self.changed_pixels as f64 / self.total_pixels as f64
        }
    }

    /// True when no more than `allowed_pixels` exceeded the channel threshold
    /// passed to [`Image::pixel_diff`].
    pub fn within_pixels(&self, allowed_pixels: usize) -> bool {
        self.changed_pixels <= allowed_pixels
    }
}

/// Return snapshot files (`.snap` / `.png`, ignoring `.new` / `.diff.png`) in
/// `dir` whose stem is not in `expected_names`.
pub fn list_obsolete_snapshots(
    dir: &Path,
    expected_names: &[&str],
) -> std::io::Result<Vec<PathBuf>> {
    let mut obsolete = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type()?.is_file() {
            continue;
        }
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if fname.ends_with(".diff.png")
            || fname.ends_with(".new.png")
            || fname.ends_with(".snap.new")
        {
            continue;
        }
        let stem = if let Some(s) = fname.strip_suffix(".snap") {
            s
        } else if let Some(s) = fname.strip_suffix(".png") {
            s
        } else {
            continue;
        };
        if !expected_names.contains(&stem) {
            obsolete.push(path);
        }
    }
    obsolete.sort();
    Ok(obsolete)
}

/// Compare `actual` with the pixel snapshot `name` (`<name>.png`).
#[track_caller]
pub fn assert_image_snapshot(name: &str, actual: &Image, tol: Tolerance) {
    assert_image_snapshot_in(&snapshot_dir(), update_mode(), name, actual, tol);
}

#[track_caller]
fn assert_image_snapshot_in(dir: &Path, update: bool, name: &str, actual: &Image, tol: Tolerance) {
    check_name(name);
    let (path, new_path, diff_path) = (
        dir.join(format!("{name}.png")),
        dir.join(format!("{name}.new.png")),
        dir.join(format!("{name}.diff.png")),
    );
    let clean = || {
        let _ = std::fs::remove_file(&new_path);
        let _ = std::fs::remove_file(&diff_path);
    };
    if update {
        write(&path, &actual.to_png());
        clean();
        return;
    }
    let expected = match std::fs::read(&path) {
        Ok(b) => Image::from_png(&b)
            .unwrap_or_else(|e| panic!("snapshot `{name}` ({}): {e}", path.display())),
        Err(_) => {
            write(&new_path, &actual.to_png());
            panic!(
                "pixel snapshot `{name}` does not exist yet; review {} and rename it to {}, \
                 or rerun with IRUI_UPDATE_SNAPSHOTS=1",
                new_path.display(),
                path.display()
            );
        }
    };
    match expected.diff_count(actual, tol.channel) {
        Some(n) if n <= tol.pixels => clean(),
        Some(n) => {
            write(&new_path, &actual.to_png());
            write(
                &diff_path,
                &expected.diff_image(actual, tol.channel).to_png(),
            );
            panic!(
                "pixel snapshot `{name}`: {n} pixels differ (allowed {}); see {} and {}; \
                 rerun with IRUI_UPDATE_SNAPSHOTS=1 to accept",
                tol.pixels,
                new_path.display(),
                diff_path.display()
            );
        }
        None => {
            write(&new_path, &actual.to_png());
            panic!(
                "pixel snapshot `{name}`: size changed from {}x{} to {}x{}; see {}",
                expected.width,
                expected.height,
                actual.width,
                actual.height,
                new_path.display()
            );
        }
    }
}

/// Snapshot assertions on a [`TestHarness`].
pub trait SnapshotExt {
    /// The visible texts, one per line, in scene order.
    fn assert_text_snapshot(&self, name: &str);
    /// The layout tree with kinds, rects and texts
    /// ([`App::debug_tree`](crate::ui::App::debug_tree)).
    fn assert_layout_snapshot(&self, name: &str);
    /// The accessibility tree: roles, labels, focus and disabled state.
    fn assert_a11y_snapshot(&self, name: &str);
    /// The CPU-rendered frame.
    fn assert_pixel_snapshot(&self, name: &str, tol: Tolerance);
    /// The CPU-rendered frame as an [`Image`].
    fn screenshot(&self) -> Image;
}

impl<P: Program> SnapshotExt for TestHarness<P> {
    #[track_caller]
    fn assert_text_snapshot(&self, name: &str) {
        assert_snapshot(name, &self.texts().join("\n"));
    }
    #[track_caller]
    fn assert_layout_snapshot(&self, name: &str) {
        assert_snapshot(name, &self.layout_snapshot());
    }
    #[track_caller]
    fn assert_a11y_snapshot(&self, name: &str) {
        assert_snapshot(name, &self.a11y_snapshot());
    }
    #[track_caller]
    fn assert_pixel_snapshot(&self, name: &str, tol: Tolerance) {
        assert_image_snapshot(name, &self.screenshot(), tol);
    }
    fn screenshot(&self) -> Image {
        let r = &self.app.renderer;
        Image::from_argb(r.w, r.h, &r.fb)
    }
}

/// Minimal PNG writer/reader for snapshot files: RGBA8, per-row Sub/Up
/// filters, and a run-length deflate stream (fixed Huffman, distance-1
/// matches). Flat UI images compress about 50x; the reader also accepts
/// stored blocks.
mod png {
    use super::Image;

    const SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    const LBASE: [u16; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LEXTRA: [u8; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const DBASE: [u16; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const DEXTRA: [u8; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];

    fn crc32(parts: &[&[u8]]) -> u32 {
        let mut c = 0xffff_ffffu32;
        for p in parts {
            for &b in *p {
                c ^= b as u32;
                for _ in 0..8 {
                    c = if c & 1 != 0 {
                        0xedb8_8320 ^ (c >> 1)
                    } else {
                        c >> 1
                    };
                }
            }
        }
        !c
    }

    fn adler32(data: &[u8]) -> u32 {
        let (mut a, mut b) = (1u32, 0u32);
        for chunk in data.chunks(5552) {
            for &x in chunk {
                a += x as u32;
                b += a;
            }
            a %= 65521;
            b %= 65521;
        }
        (b << 16) | a
    }

    fn chunk(out: &mut Vec<u8>, ty: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(ty);
        out.extend_from_slice(data);
        out.extend_from_slice(&crc32(&[ty, data]).to_be_bytes());
    }

    struct BitWriter {
        out: Vec<u8>,
        acc: u64,
        n: u32,
    }
    impl BitWriter {
        fn bits(&mut self, v: u32, n: u32) {
            self.acc |= (v as u64) << self.n;
            self.n += n;
            while self.n >= 8 {
                self.out.push(self.acc as u8);
                self.acc >>= 8;
                self.n -= 8;
            }
        }
        /// A Huffman code, most significant bit first.
        fn code(&mut self, code: u32, len: u32) {
            self.bits(code.reverse_bits() >> (32 - len), len);
        }
        fn lit(&mut self, sym: u32) {
            match sym {
                0..=143 => self.code(0x30 + sym, 8),
                144..=255 => self.code(0x190 + sym - 144, 9),
                256..=279 => self.code(sym - 256, 7),
                _ => self.code(0xc0 + sym - 280, 8),
            }
        }
        fn run(&mut self, len: usize) {
            let i = LBASE.iter().rposition(|&b| b as usize <= len).unwrap();
            self.lit(257 + i as u32);
            self.bits((len - LBASE[i] as usize) as u32, LEXTRA[i] as u32);
            self.code(0, 5); // distance 1
        }
        fn finish(mut self) -> Vec<u8> {
            if self.n > 0 {
                self.out.push(self.acc as u8);
            }
            self.out
        }
    }

    fn deflate_rle(data: &[u8]) -> Vec<u8> {
        let mut w = BitWriter {
            out: Vec::new(),
            acc: 0,
            n: 0,
        };
        w.bits(0b011, 3); // final block, fixed Huffman
        let mut i = 0;
        while i < data.len() {
            let b = data[i];
            w.lit(b as u32);
            let mut j = i + 1;
            while j < data.len() && data[j] == b {
                j += 1;
            }
            let mut run = j - i - 1;
            while run >= 3 {
                let take = run.min(258);
                // Never leave a tail of 1-2 that could have joined this match.
                let take = if run - take > 0 && run - take < 3 {
                    take - 3
                } else {
                    take
                };
                w.run(take);
                run -= take;
            }
            for _ in 0..run {
                w.lit(b as u32);
            }
            i = j;
        }
        w.lit(256);
        w.finish()
    }

    pub(super) fn encode(img: &Image) -> Vec<u8> {
        let stride = img.width as usize * 4;
        let mut raw = Vec::with_capacity((stride + 1) * img.height as usize);
        let mut prev: Option<&[u8]> = None;
        for y in 0..img.height as usize {
            let row = &img.rgba[y * stride..(y + 1) * stride];
            if prev == Some(row) {
                raw.push(2); // Up: an identical row filters to zeros
                raw.extend(std::iter::repeat_n(0, stride));
            } else {
                raw.push(1); // Sub: flat colour filters to zeros
                for (k, &v) in row.iter().enumerate() {
                    raw.push(v.wrapping_sub(if k >= 4 { row[k - 4] } else { 0 }));
                }
            }
            prev = Some(row);
        }
        let mut z = vec![0x78, 0x01];
        z.extend(deflate_rle(&raw));
        z.extend_from_slice(&adler32(&raw).to_be_bytes());
        let mut out = SIG.to_vec();
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&img.width.to_be_bytes());
        ihdr.extend_from_slice(&img.height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        chunk(&mut out, b"IHDR", &ihdr);
        chunk(&mut out, b"IDAT", &z);
        chunk(&mut out, b"IEND", &[]);
        out
    }

    struct BitReader<'a> {
        data: &'a [u8],
        pos: usize,
    }
    impl BitReader<'_> {
        fn bit(&mut self) -> Result<u32, String> {
            let byte = *self.data.get(self.pos / 8).ok_or("truncated deflate")?;
            let b = (byte >> (self.pos % 8)) & 1;
            self.pos += 1;
            Ok(b as u32)
        }
        fn bits(&mut self, n: u32) -> Result<u32, String> {
            (0..n).try_fold(0, |v, i| Ok(v | (self.bit()? << i)))
        }
        fn code(&mut self, n: u32) -> Result<u32, String> {
            (0..n).try_fold(0, |v, _| Ok((v << 1) | self.bit()?))
        }
        fn fixed_lit(&mut self) -> Result<u32, String> {
            let c = self.code(7)?;
            if c <= 0x17 {
                return Ok(c + 256);
            }
            let c = (c << 1) | self.bit()?;
            match c {
                0x30..=0xbf => Ok(c - 0x30),
                0xc0..=0xc7 => Ok(c - 0xc0 + 280),
                _ => Ok(((c << 1) | self.bit()?) - 0x190 + 144),
            }
        }
    }

    /// Largest decoded image accepted: 16384 x 4096 RGBA.
    const MAX_RAW_BYTES: usize = 256 * 1024 * 1024 + 4096;

    /// Inflate stored and fixed-Huffman blocks (what snapshot files use),
    /// refusing to produce more than `limit` bytes.
    fn inflate(z: &[u8], limit: usize) -> Result<Vec<u8>, String> {
        let mut r = BitReader { data: z, pos: 0 };
        let mut out = Vec::new();
        loop {
            let last = r.bits(1)?;
            match r.bits(2)? {
                0 => {
                    r.pos = r.pos.div_ceil(8) * 8;
                    let p = r.pos / 8;
                    let hdr = z.get(p..p + 4).ok_or("truncated deflate")?;
                    let len = u16::from_le_bytes([hdr[0], hdr[1]]) as usize;
                    if out.len().saturating_add(len) > limit {
                        return Err("more data than the image size".into());
                    }
                    out.extend_from_slice(z.get(p + 4..p + 4 + len).ok_or("truncated deflate")?);
                    r.pos = (p + 4 + len) * 8;
                }
                1 => loop {
                    let sym = r.fixed_lit()?;
                    match sym {
                        0..=255 => out.push(sym as u8),
                        256 => break,
                        257..=285 => {
                            let i = (sym - 257) as usize;
                            let len = LBASE[i] as usize + r.bits(LEXTRA[i] as u32)? as usize;
                            let d = r.code(5)? as usize;
                            let (base, extra) = (*DBASE.get(d).ok_or("bad distance")?, DEXTRA[d]);
                            let dist = base as usize + r.bits(extra as u32)? as usize;
                            if dist > out.len() {
                                return Err("bad distance".into());
                            }
                            if out.len() + len > limit {
                                return Err("more data than the image size".into());
                            }
                            for _ in 0..len {
                                out.push(out[out.len() - dist]);
                            }
                        }
                        _ => return Err("bad length code".into()),
                    }
                },
                _ => return Err("dynamic Huffman blocks are not supported".into()),
            }
            if last == 1 {
                return Ok(out);
            }
        }
    }

    pub(super) fn decode(bytes: &[u8]) -> Result<Image, String> {
        let bad = |m: &str| format!("not an IRUI snapshot PNG: {m}");
        let rest = bytes
            .strip_prefix(&SIG[..])
            .ok_or_else(|| bad("signature"))?;
        let (mut pos, mut size, mut z) = (0usize, None, Vec::new());
        while pos + 12 <= rest.len() {
            let len = u32::from_be_bytes(rest[pos..pos + 4].try_into().unwrap()) as usize;
            let ty = &rest[pos + 4..pos + 8];
            let data = rest
                .get(pos + 8..pos + 8 + len)
                .ok_or_else(|| bad("truncated chunk"))?;
            let stored = rest
                .get(pos + 8 + len..pos + 12 + len)
                .ok_or_else(|| bad("truncated chunk"))?;
            if stored != crc32(&[ty, data]).to_be_bytes() {
                return Err(bad("chunk checksum mismatch"));
            }
            match ty {
                b"IHDR" => {
                    if data.len() != 13 || data[8..] != [8, 6, 0, 0, 0] {
                        return Err(bad("expected 8-bit RGBA, no interlace"));
                    }
                    let w = u32::from_be_bytes(data[0..4].try_into().unwrap());
                    let h = u32::from_be_bytes(data[4..8].try_into().unwrap());
                    size = Some((w, h));
                }
                b"IDAT" => z.extend_from_slice(data),
                b"IEND" => break,
                _ => {}
            }
            pos += 12 + len;
        }
        let (w, h) = size.ok_or_else(|| bad("no IHDR"))?;
        if z.len() < 6 {
            return Err(bad("no image data"));
        }
        let stride = (w as usize)
            .checked_mul(4)
            .ok_or_else(|| bad("image size"))?;
        let expected = (stride + 1)
            .checked_mul(h as usize)
            .filter(|&n| n <= MAX_RAW_BYTES)
            .ok_or_else(|| bad("image too large"))?;
        let raw = inflate(&z[2..], expected).map_err(|e| bad(&e))?;
        if raw.len() != expected {
            return Err(bad("image data size"));
        }
        let mut rgba: Vec<u8> = Vec::with_capacity(stride * h as usize);
        for (y, row) in raw.chunks_exact(stride + 1).enumerate() {
            let start = rgba.len();
            for (k, &v) in row[1..].iter().enumerate() {
                let left = if k >= 4 { rgba[start + k - 4] } else { 0 };
                let up = if y > 0 { rgba[start + k - stride] } else { 0 };
                rgba.push(match row[0] {
                    0 => v,
                    1 => v.wrapping_add(left),
                    2 => v.wrapping_add(up),
                    _ => return Err(bad("unsupported row filter")),
                });
            }
        }
        Ok(Image {
            width: w,
            height: h,
            rgba,
        })
    }

    #[cfg(test)]
    #[test]
    fn a_huge_header_is_refused_before_allocating() {
        let mut png = SIG.to_vec();
        let mut ihdr = [0xff; 8].to_vec();
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        chunk(&mut png, b"IHDR", &ihdr);
        chunk(&mut png, b"IDAT", &[0x78, 0x01, 1, 0, 0, 0xff, 0xff]);
        let error = decode(&png).unwrap_err();
        assert!(error.contains("too large"), "{error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extend::{Immediate, ImmediateApp, NoMsg};
    use crate::ui::Ui;
    use irui_core::geom::Size;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("irui-snap-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    struct Hello(bool);
    impl ImmediateApp for Hello {
        fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
            ui.label(if self.0 { "Hello" } else { "Goodbye" });
            ui.button("OK");
        }
    }

    fn texts<P: Program>(h: &TestHarness<P>) -> String {
        h.texts().join("\n")
    }

    fn panics(f: impl FnOnce()) -> String {
        let e = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).expect_err("should fail");
        e.downcast_ref::<String>().cloned().unwrap_or_default()
    }

    #[test]
    fn text_snapshot_lifecycle() {
        let dir = temp_dir("text");
        let h = TestHarness::<Immediate<Hello>>::new(Hello(true), Size::new(200.0, 80.0));
        // Missing: fails and writes .new.
        let msg = panics(|| assert_snapshot_in(&dir, false, "ui/hello", &texts(&h)));
        assert!(msg.contains("does not exist"), "{msg}");
        assert!(dir.join("ui/hello.snap.new").exists());
        // Update mode accepts and removes the .new file.
        assert_snapshot_in(&dir, true, "ui/hello", &texts(&h));
        assert!(!dir.join("ui/hello.snap.new").exists());
        assert_eq!(
            std::fs::read_to_string(dir.join("ui/hello.snap")).unwrap(),
            "Hello\nOK\n"
        );
        // CRLF checkouts still match.
        std::fs::write(dir.join("ui/hello.snap"), "Hello\r\nOK\r\n").unwrap();
        assert_snapshot_in(&dir, false, "ui/hello", &texts(&h));
        // A change fails with a diff.
        let h2 = TestHarness::<Immediate<Hello>>::new(Hello(false), Size::new(200.0, 80.0));
        let msg = panics(|| assert_snapshot_in(&dir, false, "ui/hello", &texts(&h2)));
        assert!(
            msg.contains(" - Hello") && msg.contains(" + Goodbye"),
            "{msg}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn layout_and_a11y_snapshots() {
        let dir = temp_dir("tree");
        let h = TestHarness::<Immediate<Hello>>::new(Hello(true), Size::new(200.0, 80.0));
        for update in [true, false] {
            assert_snapshot_in(&dir, update, "layout", &h.layout_snapshot());
            assert_snapshot_in(&dir, update, "a11y", &h.a11y_snapshot());
        }
        let a11y = std::fs::read_to_string(dir.join("a11y.snap")).unwrap();
        assert!(a11y.contains("Button \"OK\""), "{a11y}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pixel_snapshot_detects_change_and_writes_diff() {
        let dir = temp_dir("px");
        let h = TestHarness::<Immediate<Hello>>::new(Hello(true), Size::new(120.0, 60.0));
        let exact = Tolerance::default();
        assert_image_snapshot_in(&dir, true, "px", &h.screenshot(), exact);
        assert_image_snapshot_in(&dir, false, "px", &h.screenshot(), exact);
        let h2 = TestHarness::<Immediate<Hello>>::new(Hello(false), Size::new(120.0, 60.0));
        let msg = panics(|| assert_image_snapshot_in(&dir, false, "px", &h2.screenshot(), exact));
        assert!(msg.contains("pixels differ"), "{msg}");
        let diff = Image::from_png(&std::fs::read(dir.join("px.diff.png")).unwrap()).unwrap();
        assert!(diff.rgba.as_chunks::<4>().0.contains(&[255, 0, 0, 255]));
        // A generous tolerance accepts it.
        let loose = Tolerance {
            channel: 0,
            pixels: usize::MAX,
        };
        assert_image_snapshot_in(&dir, false, "px", &h2.screenshot(), loose);
        assert!(!dir.join("px.diff.png").exists(), "a pass cleans up");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn png_roundtrip_and_rejects() {
        let img = Image::from_argb(3, 2, &[0xff10_2030, 0, 0xffff_ffff, 1, 2, 3]);
        let back = Image::from_png(&img.to_png()).unwrap();
        assert_eq!(back, img);
        // Large enough for several stored blocks.
        let big = Image {
            width: 200,
            height: 200,
            rgba: (0..160_000).map(|i| i as u8).collect(),
        };
        assert_eq!(Image::from_png(&big.to_png()).unwrap(), big);
        let empty = Image {
            width: 0,
            height: 0,
            rgba: vec![],
        };
        assert_eq!(Image::from_png(&empty.to_png()).unwrap(), empty);
        assert!(Image::from_png(b"nope").is_err());
        assert_eq!(img.diff_count(&big, 0), None);
    }

    #[test]
    fn png_with_a_bad_checksum_or_size_is_refused() {
        let good = Image::from_argb(1, 1, &[0xff10_2030]).to_png();
        let mut bad = good.clone();
        // The last byte of IHDR's CRC: signature 8, length 4, type 4, data 13.
        bad[32] ^= 1;
        assert!(Image::from_png(&bad).is_err());
    }

    #[test]
    fn diff_shows_context() {
        let d = line_diff("a\nb\nc\nd\ne\nf\ng\n", "a\nb\nc\nX\ne\nf\ng\n");
        assert!(
            d.contains(" - d") && d.contains(" + X") && d.contains("   b") && !d.contains("   a")
        );
    }

    #[test]
    #[should_panic(expected = "snapshot name")]
    fn bad_names_rejected() {
        assert_snapshot("../escape", "x");
    }

    #[test]
    fn pixel_diff_and_obsolete_detection() {
        let a = Image::from_argb(2, 1, &[0xff00_0000, 0xffff_ffff]);
        let b = Image::from_argb(2, 1, &[0xff00_0010, 0xffff_ffff]);
        let d = a.pixel_diff(&b, 4).unwrap();
        assert_eq!(d.total_pixels, 2);
        assert_eq!(d.changed_pixels, 1);
        assert_eq!(d.max_delta, 16);
        assert!((d.changed_ratio() - 0.5).abs() < 1e-9);
        assert_eq!(a.diff_count(&b, 4), Some(d.changed_pixels));
        assert!(d.within_pixels(1));
        assert!(!d.within_pixels(0));

        let dir = std::env::temp_dir().join(format!("irui-snap-obsolete-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("keep.snap"), "ok").unwrap();
        std::fs::write(dir.join("old.png"), "x").unwrap();
        std::fs::write(dir.join("old.diff.png"), "x").unwrap();
        let obs = list_obsolete_snapshots(&dir, &["keep"]).unwrap();
        assert_eq!(obs, vec![dir.join("old.png")]);
        let error = list_obsolete_snapshots(&dir.join("missing"), &[]).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        for name in ["keep.snap", "old.png", "old.diff.png"] {
            std::fs::remove_file(dir.join(name)).unwrap();
        }
        std::fs::remove_dir(dir).unwrap();
    }
}
