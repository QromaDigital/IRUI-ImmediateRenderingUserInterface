//! Date and colour pickers: a field that opens a popup.

use super::widgets::ChevronIcon;
use super::*;
use crate::widget::Button;
use std::fmt;

const MONTH_KEY: u64 = 0x4441_5445_4d4f;
const HSV_KEY: u64 = 0x434f_4c48_5356;
const CELL_W: f32 = 32.0;
const CELL_H: f32 = 28.0;
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const SWATCHES: [u32; 8] = [
    0x000000, 0xffffff, 0xe5484d, 0xf76b15, 0xffc53d, 0x30a46c, 0x0090ff, 0x8e4ec6,
];

/// A wall-clock time (`00:00:00` to `23:59:59`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Time {
    /// Hour (`0..=23`).
    pub hour: u8,
    /// Minute (`0..=59`).
    pub minute: u8,
    /// Second (`0..=59`).
    pub second: u8,
}

impl Time {
    /// A time, if every part is in range.
    pub const fn new(hour: u8, minute: u8, second: u8) -> Option<Self> {
        if hour < 24 && minute < 60 && second < 60 {
            Some(Self {
                hour,
                minute,
                second,
            })
        } else {
            None
        }
    }

    /// Seconds since midnight (`0..86400`).
    pub const fn to_seconds(self) -> u32 {
        (self.hour as u32) * 3600 + (self.minute as u32) * 60 + self.second as u32
    }

    /// Wraps a second count into `00:00:00..=23:59:59`.
    pub const fn from_seconds(secs: u32) -> Self {
        let s = secs % 86_400;
        Self {
            hour: (s / 3600) as u8,
            minute: ((s % 3600) / 60) as u8,
            second: (s % 60) as u8,
        }
    }
}

impl fmt::Display for Time {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}:{:02}", self.hour, self.minute, self.second)
    }
}

/// A calendar date from year 1 to 9999, shown as `YYYY-MM-DD`.
///
/// ```
/// use irui_frontends::ui::Date;
/// let day = Date::new(2024, 2, 28).unwrap();
/// assert_eq!(day.plus_days(1).to_string(), "2024-02-29");
/// assert_eq!(day.plus_months(12).to_string(), "2025-02-28");
/// assert_eq!(Date::new(2025, 2, 29), None);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    year: u16,
    month: u8,
    day: u8,
}

impl Default for Date {
    /// 1 January 1970.
    fn default() -> Self {
        Self {
            year: 1970,
            month: 1,
            day: 1,
        }
    }
}

impl core::fmt::Display for Date {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

fn days_in_month(year: u16, month: u8) -> u8 {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    match month {
        2 => 28 + leap as u8,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

impl Date {
    /// The date, or `None` if there is no such day.
    pub fn new(year: u16, month: u8, day: u8) -> Option<Self> {
        ((1..=9999).contains(&year)
            && (1..=12).contains(&month)
            && (1..=days_in_month(year, month)).contains(&day))
        .then_some(Self { year, month, day })
    }

    /// The year, 1 to 9999.
    pub fn year(self) -> u16 {
        self.year
    }

    /// The month, 1 to 12.
    pub fn month(self) -> u8 {
        self.month
    }

    /// The day of the month, from 1.
    pub fn day(self) -> u8 {
        self.day
    }

    /// Day of the week, 0 for Monday.
    pub fn weekday(self) -> u8 {
        // 1970-01-01 was a Thursday.
        (self.days() + 3).rem_euclid(7) as u8
    }

    /// The date `n` days later (earlier if negative), stopping at the ends
    /// of the supported years.
    pub fn plus_days(self, n: i64) -> Self {
        let first = Self::new(1, 1, 1).map_or(0, Self::days);
        let last = Self::new(9999, 12, 31).map_or(0, Self::days);
        Self::from_days(self.days().saturating_add(n).clamp(first, last))
    }

    /// The same day `n` months later, or the last day of that month if it is
    /// shorter.
    pub fn plus_months(self, n: i32) -> Self {
        let month = self.month_index().saturating_add(n as i64);
        Self::in_month(month, self.day)
    }

    fn month_index(self) -> i64 {
        self.year as i64 * 12 + self.month as i64 - 1
    }

    fn in_month(index: i64, day: u8) -> Self {
        let index = index.clamp(12, 9999 * 12 + 11);
        let (year, month) = ((index / 12) as u16, (index % 12) as u8 + 1);
        Self {
            year,
            month,
            day: day.min(days_in_month(year, month)),
        }
    }

    // The two conversions are Howard Hinnant's public-domain civil calendar
    // algorithms, counting days from 1970-01-01.
    fn days(self) -> i64 {
        let y = self.year as i64 - (self.month <= 2) as i64;
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let m = self.month as i64;
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + self.day as i64 - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    fn from_days(days: i64) -> Self {
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = (doy - (153 * mp + 2) / 5 + 1) as u8;
        let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u8;
        let year = (yoe + era * 400 + (month <= 2) as i64) as u16;
        Self { year, month, day }
    }
}

/// Hue, saturation and value, each in sixteen bits, so that a colour survives
/// the trip there and back and a grey keeps the hue it was given.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Hsv([u16; 3]);

impl Hsv {
    fn of(c: Color) -> Self {
        let [r, g, b] = [c.r, c.g, c.b].map(|v| v as f32 / 255.0);
        let max = r.max(g).max(b);
        let span = max - r.min(g).min(b);
        let sixth = if span == 0.0 {
            0.0
        } else if max == r {
            ((g - b) / span).rem_euclid(6.0)
        } else if max == g {
            (b - r) / span + 2.0
        } else {
            (r - g) / span + 4.0
        };
        let sat = if max == 0.0 { 0.0 } else { span / max };
        Self([sixth / 6.0, sat, max].map(Self::store))
    }

    fn store(v: f32) -> u16 {
        (v.clamp(0.0, 1.0) * 65535.0).round() as u16
    }

    fn part(self, i: usize) -> f64 {
        self.0[i] as f64 / 65535.0
    }

    fn color(self, alpha: u8) -> Color {
        let [h, s, v] = self.0.map(|v| v as f32 / 65535.0);
        let channel = |n: f32| {
            let k = (n + h * 6.0) % 6.0;
            let f = v - v * s * k.min(4.0 - k).clamp(0.0, 1.0);
            (f * 255.0).round() as u8
        };
        Color::rgba(channel(5.0), channel(3.0), channel(1.0), alpha)
    }

    fn pack(self) -> u64 {
        self.0
            .iter()
            .fold(0, |packed, &part| (packed << 16) | part as u64)
    }

    fn unpack(packed: u64) -> Self {
        Self([32, 16, 0].map(|shift| (packed >> shift) as u16))
    }
}

fn hex_text(c: Color) -> String {
    let mut s = format!("#{:02X}{:02X}{:02X}", c.r, c.g, c.b);
    if c.a != 255 {
        s.push_str(&format!("{:02X}", c.a));
    }
    s
}

/// `#RRGGBB` or `#RRGGBBAA`, with or without the `#`. Six digits keep
/// `alpha`.
fn parse_hex(text: &str, alpha: u8) -> Option<Color> {
    let digits = text.trim().trim_start_matches('#');
    if !matches!(digits.len(), 6 | 8) || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&digits[i..i + 2], 16).ok();
    let alpha = if digits.len() == 8 { byte(6)? } else { alpha };
    Some(Color::rgba(byte(0)?, byte(2)?, byte(4)?, alpha))
}

impl<'a, M> Ui<'a, M> {
    /// The field both pickers open from. `preview` draws before the text.
    #[track_caller]
    fn picker_field(
        &mut self,
        id: NodeId,
        text: &str,
        open: bool,
        preview: impl FnOnce(&mut Self),
    ) {
        let t = self.ext.theme;
        let style = Style::default()
            .row()
            .align(Align::Center)
            .gap(t.space_md)
            .padding(Edges::symmetric(10.0, 6.0))
            .radius(t.radius_md)
            .bg(t.field)
            .border(if open || *self.focus == Some(id) {
                t.focus.lerp(t.accent, 0.5)
            } else {
                t.border_strong
            });
        self.container(style, |ui| {
            preview(ui);
            ui.label_styled(text, Style::default().grow(1.0).fg(t.text));
            ui.custom(
                Box::new(ChevronIcon {
                    down: true,
                    color: t.text_muted,
                }),
                Style::default(),
            );
        });
        self.set_access(id, AccessRole::Button, text);
    }

    /// A field showing `date` that opens a month calendar. While the field
    /// has focus, Left and Right move by a day, Up and Down by a week, and
    /// PageUp and PageDown by a month. Returns true when the date changed.
    ///
    /// ```
    /// # use irui_frontends::ui::{Date, Ui};
    /// # fn view(ui: &mut Ui<'_, ()>, due: &mut Date) {
    /// ui.date_picker(due);
    /// # }
    /// ```
    #[track_caller]
    pub fn date_picker(&mut self, date: &mut Date) -> bool {
        let t = self.ext.theme;
        let id = self.node_id_peek(Kind::Container);
        self.register_page_key_consumer(id);
        let was_open = self.mem(id) == 1;
        let mut open = self.popup_state(id);
        let mut changed = false;
        if self.focus_target == Some(id) && !self.blocked_by_modal() {
            let to = match self.input.key {
                Some(KeyAction::Left) => date.plus_days(-1),
                Some(KeyAction::Right) => date.plus_days(1),
                Some(KeyAction::Up) => date.plus_days(-7),
                Some(KeyAction::Down) => date.plus_days(7),
                Some(KeyAction::PageUp) => date.plus_months(-1),
                Some(KeyAction::PageDown) => date.plus_months(1),
                _ => *date,
            };
            changed = *date != to;
            *date = to;
        }
        // The month on show, which the header buttons move without picking.
        let month_key = mix_u64(id, MONTH_KEY);
        let mut month = if open && was_open && !changed {
            self.mem(month_key) as i64
        } else {
            date.month_index()
        };
        self.picker_field(id, &date.to_string(), open, |_| {});
        self.popup_below(id, &mut open, 7.0 * CELL_W + 24.0, |ui, open| {
            let cell = Style::default()
                .row()
                .size(CELL_W, CELL_H)
                .align(Align::Center)
                .justify(Justify::Center);
            let header = Style::default().row().align(Align::Center);
            ui.container(header, |ui| {
                for (text, name, step) in [("<", "Previous month", -1), (">", "Next month", 1)] {
                    if step == 1 {
                        let first = Date::in_month(month, 1);
                        let title = format!("{} {}", MONTHS[first.month as usize - 1], first.year);
                        let middle = Style::default().row().grow(1.0).justify(Justify::Center);
                        ui.container(middle, |ui| ui.label(&title));
                    }
                    let style = ui.item_style(false).size(CELL_W, CELL_H);
                    ui.key(step as u64);
                    if ui.add(Button::new(text).style(style)).clicked() {
                        month = Date::in_month(month + step, 1).month_index();
                    }
                    if let Some(button) = ui.last_node_id() {
                        ui.set_access(button, AccessRole::Button, name);
                    }
                }
            });
            ui.row(Style::default(), |ui| {
                for name in ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"] {
                    ui.container(cell.clone(), |ui| {
                        ui.label_styled(name, Style::default().fg(t.text_muted));
                    });
                }
            });
            let first = Date::in_month(month, 1);
            let lead = first.weekday() as i64;
            let days = days_in_month(first.year, first.month) as i64;
            for week in 0..(lead + days + 6) / 7 {
                ui.key(month as u64 * 8 + week as u64);
                ui.row(Style::default(), |ui| {
                    for column in 0..7 {
                        let day = week * 7 + column - lead + 1;
                        if !(1..=days).contains(&day) {
                            ui.spacer(cell.clone());
                            continue;
                        }
                        let this = Date {
                            day: day as u8,
                            ..first
                        };
                        let style = ui
                            .item_style(this == *date)
                            .size(CELL_W, CELL_H)
                            .padding(Edges::all(2.0))
                            .justify(Justify::Center);
                        if ui.add(Button::new(day.to_string()).style(style)).clicked() {
                            changed |= *date != this;
                            *date = this;
                            *open = false;
                        }
                    }
                });
            }
        });
        self.set_mem(month_key, month as u64);
        changed
    }

    /// A field showing `color` as a swatch and `#RRGGBB` that opens preset
    /// swatches, hue, saturation, brightness and opacity sliders, and a hex
    /// entry. Returns true when the colour changed.
    ///
    /// ```
    /// # use irui_frontends::ui::Ui;
    /// # fn view(ui: &mut Ui<'_, ()>, tint: &mut irui_core::geom::Color) {
    /// ui.color_picker(tint);
    /// # }
    /// ```
    #[track_caller]
    pub fn color_picker(&mut self, color: &mut Color) -> bool {
        let t = self.ext.theme;
        let id = self.node_id_peek(Kind::Container);
        let mut open = self.popup_state(id);
        let shown = *color;
        self.picker_field(id, &hex_text(shown), open, |ui| {
            let swatch = Style::default()
                .size(16.0, 16.0)
                .radius(4.0)
                .bg(shown)
                .border(t.border_strong);
            ui.spacer(swatch);
        });
        let mut changed = false;
        let hsv_key = mix_u64(id, HSV_KEY);
        let kept = Hsv::unpack(self.mem(hsv_key));
        let mut hsv = if kept.color(color.a) == *color {
            kept
        } else {
            Hsv::of(*color)
        };
        // Sliders do not stretch by themselves; give them the popup's width.
        let outer = self.prev_rect(id).map_or(240.0, |r| r.w.max(240.0));
        // A handle reaches past the end of its track, so inset the tracks.
        let inset = Style::default().padding(Edges::symmetric(8.0, 0.0));
        let track = Style::default().width(outer - 2.0 * t.space_sm - 16.0);
        self.popup_below(id, &mut open, 240.0, |ui, _| {
            let mut to = *color;
            ui.row(Style::default().gap(4.0), |ui| {
                for (i, rgb) in SWATCHES.into_iter().enumerate() {
                    let preset = Color::from_hex(rgb).with_alpha(color.a);
                    let style = Style::default()
                        .size(22.0, 22.0)
                        .padding(Edges::all(2.0))
                        .bg(preset)
                        .border(t.border_strong);
                    ui.key(i as u64);
                    if ui.add(Button::new("").style(style)).clicked() {
                        to = preset;
                        hsv = Hsv::of(preset);
                    }
                    if let Some(button) = ui.last_node_id() {
                        ui.set_access(button, AccessRole::Button, hex_text(preset));
                    }
                }
            });
            for (i, name) in ["Hue", "Saturation", "Brightness"].into_iter().enumerate() {
                ui.label(name);
                ui.key(i as u64);
                let (mut moved, mut v) = (false, 0.0);
                ui.container(inset.clone(), |ui| {
                    (moved, v) = ui.slider(hsv.part(i), track.clone());
                });
                if moved {
                    hsv.0[i] = Hsv::store(v as f32);
                    to = hsv.color(to.a);
                }
            }
            ui.label("Opacity");
            ui.key(3);
            let (mut moved, mut v) = (false, 0.0);
            ui.container(inset.clone(), |ui| {
                (moved, v) = ui.slider(to.a as f64 / 255.0, track.clone());
            });
            if moved {
                to.a = (v * 255.0).round() as u8;
            }
            // RGB numeric fields kept in sync with HSV and hex.
            ui.row(Style::default().gap(6.0), |ui| {
                for (idx, (ch_name, cur)) in [("R", to.r), ("G", to.g), ("B", to.b)]
                    .into_iter()
                    .enumerate()
                {
                    let mut val = cur as f64;
                    ui.key(10 + idx as u64);
                    ui.container(Style::default().gap(2.0).width(64.0), |ui| {
                        ui.label(ch_name);
                        if ui.number_input(&mut val, 0.0, 255.0, 1.0, "", Style::default()) {
                            let byte = val.round().clamp(0.0, 255.0) as u8;
                            match idx {
                                0 => to.r = byte,
                                1 => to.g = byte,
                                _ => to.b = byte,
                            }
                            hsv = Hsv::of(to);
                        }
                    });
                }
            });
            // Keyed, so the id peeked here is the one `text_input` gets.
            ui.key(0);
            let entry = ui.node_id_peek(Kind::TextInput);
            let stored = ui.ext.number_buffers.remove(&entry);
            // Keep what is being typed, unless a swatch or slider has since
            // moved the colour away from it.
            let mut text = stored
                .filter(|_| *ui.focus == Some(entry))
                .filter(|text| parse_hex(text, to.a).is_none_or(|c| c == to))
                .unwrap_or_else(|| hex_text(to));
            if ui.text_input(&mut text, "#RRGGBB", Style::default()) {
                if let Some(typed) = parse_hex(&text, to.a) {
                    to = typed;
                    hsv = Hsv::of(typed);
                }
            }
            ui.ext.number_buffers.insert(entry, text);
            changed = to != *color;
            *color = to;
        });
        self.set_mem(hsv_key, hsv.pack());
        changed
    }

    /// A field showing `time` as `HH:MM:SS` that opens an hour/minute/second
    /// stepper popup. Returns `true` when the time changed.
    #[track_caller]
    pub fn time_picker(&mut self, time: &mut Time) -> bool {
        let id = self.node_id_peek(Kind::Container);
        let mut open = self.popup_state(id);
        let display = time.to_string();
        self.picker_field(id, &display, open, |_| {});
        let mut changed = false;
        self.popup_below(id, &mut open, 240.0, |ui, _| {
            let mut h = time.hour as f64;
            let mut m = time.minute as f64;
            let mut s = time.second as f64;
            ui.row(Style::default().gap(6.0), |ui| {
                for (idx, (name, val, max)) in [
                    ("Hour", &mut h, 23.0),
                    ("Min", &mut m, 59.0),
                    ("Sec", &mut s, 59.0),
                ]
                .into_iter()
                .enumerate()
                {
                    ui.key(idx as u64);
                    ui.container(Style::default().gap(2.0).width(68.0), |ui| {
                        ui.label(name);
                        if ui.number_input(val, 0.0, max, 1.0, "", Style::default()) {
                            changed = true;
                        }
                    });
                }
            });
            if changed {
                *time = Time::new(
                    h.round().clamp(0.0, 23.0) as u8,
                    m.round().clamp(0.0, 59.0) as u8,
                    s.round().clamp(0.0, 59.0) as u8,
                )
                .unwrap_or(*time);
            }
        });
        changed
    }

    /// A field showing a duration in seconds as `HH:MM:SS` that opens an
    /// hour/minute/second stepper popup. Returns `true` when the duration changed.
    #[track_caller]
    pub fn duration_picker(&mut self, seconds: &mut u64) -> bool {
        let id = self.node_id_peek(Kind::Container);
        let mut open = self.popup_state(id);
        let mut h = (*seconds / 3600) as f64;
        let mut m = ((*seconds % 3600) / 60) as f64;
        let mut s = (*seconds % 60) as f64;
        let display = format!("{:02}:{:02}:{:02}", h as u64, m as u64, s as u64);
        self.picker_field(id, &display, open, |_| {});
        let mut changed = false;
        self.popup_below(id, &mut open, 240.0, |ui, _| {
            ui.row(Style::default().gap(6.0), |ui| {
                for (idx, (name, val, max)) in [
                    ("Hours", &mut h, 999.0),
                    ("Min", &mut m, 59.0),
                    ("Sec", &mut s, 59.0),
                ]
                .into_iter()
                .enumerate()
                {
                    ui.key(idx as u64);
                    ui.container(Style::default().gap(2.0).width(68.0), |ui| {
                        ui.label(name);
                        if ui.number_input(val, 0.0, max, 1.0, "", Style::default()) {
                            changed = true;
                        }
                    });
                }
            });
            if changed {
                *seconds = (h.round().max(0.0) as u64) * 3600
                    + (m.round().clamp(0.0, 59.0) as u64) * 60
                    + (s.round().clamp(0.0, 59.0) as u64);
            }
        });
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_count_days_both_ways() {
        let mut day = Date::new(1, 1, 1).unwrap();
        assert_eq!(day.weekday(), 0);
        for _ in 0..(400 * 366) {
            let next = day.plus_days(1);
            assert!(next > day, "{day}");
            assert_eq!(next.weekday(), (day.weekday() + 1) % 7);
            assert_eq!(Date::new(next.year, next.month, next.day), Some(next));
            assert_eq!(next.plus_days(-1), day);
            day = next;
        }
        assert_eq!(Date::new(2026, 12, 29).unwrap().weekday(), 1);
        let end = Date::new(9999, 12, 31).unwrap();
        assert_eq!(end.plus_days(i64::MAX), end);
        assert_eq!(end.plus_months(i32::MAX).to_string(), "9999-12-31");
    }

    #[test]
    fn every_colour_survives_the_trip_through_hsv() {
        for r in (0..=255).step_by(5) {
            for g in (0..=255).step_by(5) {
                for b in (0..=255).step_by(5) {
                    let c = Color::rgba(r, g, b, 200);
                    assert_eq!(Hsv::unpack(Hsv::of(c).pack()).color(200), c);
                }
            }
        }
        assert_eq!(parse_hex(" #0a0B0c ", 9), Some(Color::rgba(10, 11, 12, 9)));
        assert_eq!(parse_hex("0a0b0c0d", 9), Some(Color::rgba(10, 11, 12, 13)));
        assert_eq!(parse_hex("#12345", 9), None);
        assert_eq!(parse_hex("#1234é", 9), None);
    }

    #[test]
    fn time_round_trips_and_validates_bounds() {
        assert_eq!(Time::new(24, 0, 0), None);
        assert_eq!(Time::new(12, 60, 0), None);
        assert_eq!(Time::new(12, 0, 60), None);
        let t = Time::new(9, 5, 7).unwrap();
        assert_eq!(t.to_string(), "09:05:07");
        assert_eq!(Time::from_seconds(t.to_seconds()), t);
        assert_eq!(Time::from_seconds(86_400 + 61), Time::new(0, 1, 1).unwrap());
    }

    #[test]
    fn pickers_render_color_time_and_duration() {
        use crate::effect::Task;
        use crate::ui::{Program, TestHarness};
        struct State {
            color: Color,
            time: Time,
            duration: u64,
        }
        struct Demo;
        impl Program for Demo {
            type Model = State;
            type Msg = ();
            fn update(_: &mut State, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(m: &mut State, ui: &mut Ui<'_, ()>) {
                ui.color_picker(&mut m.color);
                ui.time_picker(&mut m.time);
                ui.duration_picker(&mut m.duration);
            }
        }
        let h = TestHarness::<Demo>::new(
            State {
                color: Color::rgb(0x11, 0x22, 0x33),
                time: Time::new(14, 30, 0).unwrap(),
                duration: 3665,
            },
            Size::new(400.0, 300.0),
        );
        let texts = h.texts();
        assert!(texts.iter().any(|t| t.contains("14:30:00")));
        assert!(texts.iter().any(|t| t.contains("01:01:05")));
    }
}
