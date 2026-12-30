//! Editor search/bracket helpers (`W45`), fractional grid-track & flex-wrap
//! solvers (`W47`, `W48`), and task/event throttling (`D65`). Pure `no_std`.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::ops::Range;

/// Find all non-overlapping byte ranges matching `needle` in `haystack`.
/// When `case_sensitive` is `false`, performs ASCII case folding.
pub fn find_all_matches(haystack: &str, needle: &str, case_sensitive: bool) -> Vec<Range<usize>> {
    if needle.is_empty() {
        return Vec::new();
    }
    if case_sensitive {
        return haystack
            .match_indices(needle)
            .map(|(i, m)| i..i + m.len())
            .collect();
    }
    let h_lower = haystack.to_ascii_lowercase();
    let n_lower = needle.to_ascii_lowercase();
    h_lower
        .match_indices(&n_lower)
        .map(|(i, m)| i..i + m.len())
        .collect()
}

/// Replace all non-overlapping occurrences of `needle` with `replacement`.
/// Returns `(new_text, replacement_count)`.
pub fn replace_all(
    haystack: &str,
    needle: &str,
    replacement: &str,
    case_sensitive: bool,
) -> (String, usize) {
    let matches = find_all_matches(haystack, needle, case_sensitive);
    if matches.is_empty() {
        return (haystack.into(), 0);
    }
    let mut out = String::with_capacity(haystack.len());
    let mut last = 0;
    for r in &matches {
        out.push_str(&haystack[last..r.start]);
        out.push_str(replacement);
        last = r.end;
    }
    out.push_str(&haystack[last..]);
    (out, matches.len())
}

/// Return the byte index of the matching delimiter (`()`, `[]`, `{}`) for the
/// bracket at `byte_idx`, or `None` if not on a bracket or unmatched.
pub fn matching_bracket(text: &str, byte_idx: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let ch = *bytes.get(byte_idx)?;
    let (open, close, forward) = match ch {
        b'(' => (b'(', b')', true),
        b'[' => (b'[', b']', true),
        b'{' => (b'{', b'}', true),
        b')' => (b')', b'(', false),
        b']' => (b']', b'[', false),
        b'}' => (b'}', b'{', false),
        _ => return None,
    };
    let mut depth = 0usize;
    if forward {
        for (i, &b) in bytes.iter().enumerate().skip(byte_idx) {
            if b == open {
                depth += 1;
            } else if b == close {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
        }
    } else {
        for i in (0..=byte_idx).rev() {
            let b = bytes[i];
            if b == open {
                depth += 1;
            } else if b == close {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
        }
    }
    None
}

/// Grid track sizing specification (`W48`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TrackSize {
    /// Fixed pixel track.
    Px(f32),
    /// Percentage of total available space (`0.0..=100.0`).
    Percent(f32),
    /// Fractional share of leftover space after fixed/percent tracks and gaps.
    Fr(f32),
}

/// Resolve pixel sizes for `tracks` inside `available` space with `gap` between them.
pub fn resolve_tracks(tracks: &[TrackSize], available: f32, gap: f32) -> Vec<f32> {
    if tracks.is_empty() {
        return Vec::new();
    }
    let g = if gap.is_finite() { gap.max(0.0) } else { 0.0 };
    let total_gap = g * (tracks.len().saturating_sub(1) as f32);
    let avail = if available.is_finite() {
        available
    } else {
        0.0
    };
    let usable = (avail - total_gap).max(0.0);
    let mut out = vec![0.0f32; tracks.len()];
    let mut used = 0.0f32;
    let mut fr_sum = 0.0f32;
    for (i, &t) in tracks.iter().enumerate() {
        match t {
            TrackSize::Px(px) => {
                let v = if px.is_finite() { px.max(0.0) } else { 0.0 };
                out[i] = v;
                used += v;
            }
            TrackSize::Percent(pct) => {
                let v = if pct.is_finite() {
                    (pct.clamp(0.0, 100.0) / 100.0) * usable
                } else {
                    0.0
                };
                out[i] = v;
                used += v;
            }
            TrackSize::Fr(fr) => {
                if fr.is_finite() && fr > 0.0 {
                    fr_sum += fr;
                }
            }
        }
    }
    let remaining = (usable - used).max(0.0);
    if fr_sum > 0.0 {
        for (i, &t) in tracks.iter().enumerate() {
            if let TrackSize::Fr(fr) = t {
                if fr.is_finite() && fr > 0.0 {
                    out[i] = remaining * (fr / fr_sum);
                }
            }
        }
    }
    out
}

/// Partition items of widths `item_widths` into wrapped flex lines fitting `max_width` (`W47`).
/// Returns each line as a `Range<usize>` of item indices.
pub fn wrap_flex_items(item_widths: &[f32], max_width: f32, gap: f32) -> Vec<Range<usize>> {
    if item_widths.is_empty() {
        return Vec::new();
    }
    let g = gap.max(0.0);
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut used = 0.0f32;
    for (i, &w) in item_widths.iter().enumerate() {
        let w = w.max(0.0);
        let needed = if i == start { w } else { used + g + w };
        if i > start && needed > max_width {
            lines.push(start..i);
            start = i;
            used = w;
        } else {
            used = needed;
        }
    }
    lines.push(start..item_widths.len());
    lines
}

/// Simple leading-edge throttle gate (`D65`) limiting an action to at most once
/// every `min_interval_ms`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThrottleGate {
    min_interval_ms: u64,
    last_fired_ms: Option<u64>,
}

impl ThrottleGate {
    /// Create a gate allowing execution at most once per `min_interval_ms`.
    pub const fn new(min_interval_ms: u64) -> Self {
        Self {
            min_interval_ms,
            last_fired_ms: None,
        }
    }

    /// Returns `true` and records `now_ms` when the action is allowed to run.
    pub fn allow(&mut self, now_ms: u64) -> bool {
        match self.last_fired_ms {
            None => {
                self.last_fired_ms = Some(now_ms);
                true
            }
            Some(last) if now_ms.saturating_sub(last) >= self.min_interval_ms => {
                self.last_fired_ms = Some(now_ms);
                true
            }
            Some(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_replace_and_bracket_matching() {
        let hits = find_all_matches("Foo bar foo BAZ", "foo", false);
        assert_eq!(hits, vec![0..3, 8..11]);
        assert_eq!(
            replace_all("Foo bar foo", "foo", "qux", false),
            ("qux bar qux".into(), 2)
        );
        let code = "fn f(a: [i32; 2]) { a[0] }";
        assert_eq!(matching_bracket(code, 4), Some(16));
        assert_eq!(matching_bracket(code, 16), Some(4));
        assert_eq!(matching_bracket(code, 8), Some(15));
        assert_eq!(matching_bracket(code, 0), None);
    }

    #[test]
    fn track_solver_flex_wrap_and_throttle_gate() {
        let sizes = resolve_tracks(
            &[TrackSize::Px(100.0), TrackSize::Fr(1.0), TrackSize::Fr(2.0)],
            420.0,
            10.0,
        );
        // usable = 420 - 20 = 400; remaining = 300 -> 100, 100, 200.
        assert_eq!(sizes, vec![100.0, 100.0, 200.0]);
        let bad = resolve_tracks(
            &[
                TrackSize::Px(f32::INFINITY),
                TrackSize::Percent(f32::NAN),
                TrackSize::Percent(50.0),
                TrackSize::Fr(1.0),
            ],
            200.0,
            0.0,
        );
        assert_eq!(bad, vec![0.0, 0.0, 100.0, 100.0]);

        let lines = wrap_flex_items(&[40.0, 40.0, 40.0, 90.0], 100.0, 10.0);
        assert_eq!(lines, vec![0..2, 2..3, 3..4]);

        let mut gate = ThrottleGate::new(50);
        assert!(gate.allow(100));
        assert!(!gate.allow(120));
        assert!(gate.allow(150));
    }
}
