//! Bare-metal button debounce and rotary-encoder acceleration helpers (`no_std`).
//!
//! All timestamps are caller-supplied milliseconds (`u64`) so these types work
//! identically on MCUs, simulators, and unit tests.

/// Edge debouncer for mechanical buttons and keypad switches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Debouncer {
    stable: bool,
    pending: bool,
    changed_at_ms: u64,
    debounce_ms: u64,
}

impl Debouncer {
    /// Create a debouncer starting in `initial` state with window `debounce_ms`.
    pub const fn new(initial: bool, debounce_ms: u64) -> Self {
        Self {
            stable: initial,
            pending: initial,
            changed_at_ms: 0,
            debounce_ms,
        }
    }

    /// Current debounced logical state.
    pub const fn state(&self) -> bool {
        self.stable
    }

    /// Feed a raw sample taken at `now_ms`. Returns `Some(new_state)` only when
    /// the debounced state transitions.
    pub fn update(&mut self, raw: bool, now_ms: u64) -> Option<bool> {
        if raw != self.pending {
            self.pending = raw;
            self.changed_at_ms = now_ms;
        }
        if raw != self.stable && now_ms.saturating_sub(self.changed_at_ms) >= self.debounce_ms {
            self.stable = raw;
            return Some(raw);
        }
        None
    }
}

/// Velocity-based step multiplier for rotary encoders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RotaryAccel {
    last_ms: Option<u64>,
    fast_ms: u64,
    medium_ms: u64,
    fast_mult: i32,
    medium_mult: i32,
}

impl Default for RotaryAccel {
    fn default() -> Self {
        Self {
            last_ms: None,
            fast_ms: 40,
            medium_ms: 120,
            fast_mult: 8,
            medium_mult: 3,
        }
    }
}

impl RotaryAccel {
    /// Create an accelerator with custom thresholds (in ms) and multipliers.
    pub const fn new(fast_ms: u64, medium_ms: u64, fast_mult: i32, medium_mult: i32) -> Self {
        Self {
            last_ms: None,
            fast_ms,
            medium_ms,
            fast_mult,
            medium_mult,
        }
    }

    /// Scale a raw encoder `delta` based on elapsed time since the previous tick.
    pub fn apply(&mut self, delta: i32, now_ms: u64) -> i32 {
        if delta == 0 {
            return 0;
        }
        let mult = match self.last_ms {
            Some(prev) => {
                let dt = now_ms.saturating_sub(prev);
                if dt <= self.fast_ms {
                    self.fast_mult
                } else if dt <= self.medium_ms {
                    self.medium_mult
                } else {
                    1
                }
            }
            None => 1,
        };
        self.last_ms = Some(now_ms);
        delta.saturating_mul(mult)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debouncer_filters_bounce_and_commits_stable_edge() {
        let mut d = Debouncer::new(false, 20);
        assert_eq!(d.update(true, 10), None);
        assert_eq!(d.update(false, 15), None); // bounce resets timer
        assert_eq!(d.update(true, 20), None);
        assert_eq!(d.update(true, 39), None); // only 19ms elapsed
        assert_eq!(d.update(true, 40), Some(true));
        assert!(d.state());
    }

    #[test]
    fn rotary_accel_scales_by_tick_interval() {
        let mut a = RotaryAccel::default();
        assert_eq!(a.apply(1, 0), 1);
        assert_eq!(a.apply(1, 200), 1); // slow
        assert_eq!(a.apply(1, 280), 3); // medium (80ms)
        assert_eq!(a.apply(-1, 300), -8); // fast (20ms)
    }

    #[test]
    fn zero_debounce_changes_immediately() {
        let mut d = Debouncer::new(false, 0);
        assert_eq!(d.update(true, 10), Some(true));
        assert_eq!(d.update(true, 10), None);
        assert_eq!(d.update(false, 11), Some(false));
    }

    #[test]
    fn encoder_samples_without_a_tick_do_not_change_the_interval() {
        let mut a = RotaryAccel::default();
        assert_eq!(a.apply(0, 0), 0);
        assert_eq!(a.apply(1, 1), 1);
        assert_eq!(a.apply(0, 198), 0);
        assert_eq!(a.apply(1, 200), 1);
    }
}
