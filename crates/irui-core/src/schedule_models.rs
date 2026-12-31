//! Pure `no_std` scheduling and matrix helpers (List 3 Section B):
//! [`GanttTask`], [`CalendarWeek`], and [`QrBuffer`]. Zero dependencies.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// One horizontal task bar on a Gantt timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct GanttTask {
    /// Stable task identifier.
    pub id: u64,
    /// Display label.
    pub label: String,
    /// Inclusive start day/unit.
    pub start: f32,
    /// Duration in days/units (`>= 0.0`).
    pub duration: f32,
    /// Completion fraction in `[0.0, 1.0]`.
    pub progress: f32,
}

impl GanttTask {
    /// End coordinate (`start + duration`).
    pub fn end(&self) -> f32 {
        self.start + self.duration.max(0.0)
    }

    /// True when this task overlaps `other` in time.
    pub fn overlaps(&self, other: &Self) -> bool {
        self.start < other.end() && other.start < self.end()
    }
}

/// One event placed in a day/hour slot inside [`CalendarWeek`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalendarEvent {
    /// Day index (`0..7`, Monday = 0).
    pub day: u8,
    /// Start minute from midnight (`0..1440`).
    pub start_min: u16,
    /// Duration in minutes.
    pub duration_min: u16,
    /// Event title.
    pub title: String,
}

/// 7-day calendar scheduler model sorted by start time per day.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CalendarWeek {
    events: Vec<CalendarEvent>,
}

impl CalendarWeek {
    /// Create an empty week schedule.
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert an event if `day < 7`, `start_min < 1440`, `duration_min > 0`,
    /// and `start_min + duration_min <= 1440`.
    pub fn add(&mut self, event: CalendarEvent) -> bool {
        if event.day >= 7 || event.start_min >= 1440 || event.duration_min == 0 {
            return false;
        }
        let Some(end) = event.start_min.checked_add(event.duration_min) else {
            return false;
        };
        if end > 1440 {
            return false;
        }
        self.events.push(event);
        true
    }

    /// Events in stable insertion order; their indices identify them in widgets.
    pub fn events(&self) -> &[CalendarEvent] {
        &self.events
    }

    /// Move an existing event without changing its duration or identity.
    pub fn move_event(&mut self, index: usize, day: u8, start_min: u16) -> bool {
        let Some(event) = self.events.get_mut(index) else {
            return false;
        };
        if day >= 7
            || start_min >= 1440
            || start_min
                .checked_add(event.duration_min)
                .is_none_or(|end| end > 1440)
        {
            return false;
        }
        event.day = day;
        event.start_min = start_min;
        true
    }

    /// Return all events on `day` sorted by start time.
    pub fn events_for_day(&self, day: u8) -> Vec<&CalendarEvent> {
        let mut out: Vec<&CalendarEvent> = self.events.iter().filter(|e| e.day == day).collect();
        out.sort_by_key(|e| e.start_min);
        out
    }
}

/// Square bit-grid buffer for rendering QR/matrix symbols without pulling in
/// an encoder dependency.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QrBuffer {
    size: usize,
    modules: Vec<bool>,
}

impl QrBuffer {
    /// Allocate a blank `size × size` module grid.
    ///
    /// Panics if `size * size` overflows `usize`.
    pub fn new(size: usize) -> Self {
        let len = size.checked_mul(size).expect("QrBuffer size overflow");
        Self {
            size,
            modules: vec![false; len],
        }
    }

    /// Grid width/height in modules.
    pub fn size(&self) -> usize {
        self.size
    }

    /// Set module `(x, y)` dark (`true`) or light (`false`).
    pub fn set(&mut self, x: usize, y: usize, dark: bool) {
        if x < self.size && y < self.size {
            self.modules[y * self.size + x] = dark;
        }
    }

    /// Read module `(x, y)`.
    pub fn get(&self, x: usize, y: usize) -> bool {
        if x < self.size && y < self.size {
            self.modules[y * self.size + x]
        } else {
            false
        }
    }

    /// Count of dark modules set.
    pub fn dark_count(&self) -> usize {
        self.modules.iter().filter(|&&m| m).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gantt_calendar_and_qr_buffer() {
        let a = GanttTask {
            id: 1,
            label: "Design".into(),
            start: 0.0,
            duration: 4.0,
            progress: 1.0,
        };
        let b = GanttTask {
            id: 2,
            label: "Build".into(),
            start: 3.0,
            duration: 5.0,
            progress: 0.5,
        };
        let c = GanttTask {
            id: 3,
            label: "Ship".into(),
            start: 8.0,
            duration: 2.0,
            progress: 0.0,
        };
        assert!(a.overlaps(&b));
        assert!(!b.overlaps(&c));

        let mut week = CalendarWeek::new();
        assert!(week.add(CalendarEvent {
            day: 1,
            start_min: 600,
            duration_min: 60,
            title: "Review".into(),
        }));
        assert!(week.add(CalendarEvent {
            day: 1,
            start_min: 540,
            duration_min: 30,
            title: "Standup".into(),
        }));
        assert!(!week.add(CalendarEvent {
            day: 7,
            start_min: 0,
            duration_min: 30,
            title: "Invalid".into(),
        }));
        assert!(!week.add(CalendarEvent {
            day: 1,
            start_min: 1440,
            duration_min: 10,
            title: "Late".into(),
        }));
        assert!(!week.add(CalendarEvent {
            day: 1,
            start_min: 1430,
            duration_min: 20,
            title: "PastMidnight".into(),
        }));
        let tuesday = week.events_for_day(1);
        assert_eq!(tuesday.len(), 2);
        assert_eq!(tuesday[0].title, "Standup");

        let mut qr = QrBuffer::new(21);
        qr.set(0, 0, true);
        qr.set(20, 20, true);
        qr.set(21, 0, true);
        assert!(qr.get(0, 0) && qr.get(20, 20) && !qr.get(21, 0));
        assert_eq!(qr.dark_count(), 2);
    }
}
