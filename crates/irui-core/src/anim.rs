//! Zero-allocation animation primitives (Floem transitions/springs, Rosace
//! easing): a spring integrator and keyframe tracks over `f64`, intended to
//! be driven by `App::wake_in` at frame rate and read via `Signal`s.

use alloc::vec::Vec;

/// Coalesced delayed-repaint scheduler (`no_std`).
///
/// Multiple widgets can call [`Self::request_after_ms`] in the same frame; the
/// scheduler retains only the earliest pending deadline so the host loop sleeps
/// until the single soonest wakeup instead of polling.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RepaintScheduler {
    next_deadline_ms: Option<u64>,
}

impl RepaintScheduler {
    /// Create a scheduler with no pending wakeup.
    pub const fn new() -> Self {
        Self {
            next_deadline_ms: None,
        }
    }

    /// Schedule a repaint `delay_ms` after `now_ms`, coalescing to the earlier deadline.
    pub fn request_after_ms(&mut self, now_ms: u64, delay_ms: u64) {
        let deadline = now_ms.saturating_add(delay_ms);
        self.next_deadline_ms = Some(match self.next_deadline_ms {
            Some(existing) => existing.min(deadline),
            None => deadline,
        });
    }

    /// Next pending deadline in milliseconds, if any.
    pub fn deadline_ms(&self) -> Option<u64> {
        self.next_deadline_ms
    }

    /// Milliseconds remaining until the next deadline relative to `now_ms`.
    pub fn wait_ms(&self, now_ms: u64) -> Option<u64> {
        self.next_deadline_ms.map(|d| d.saturating_sub(now_ms))
    }

    /// Returns `true` and clears the pending deadline if it is due at `now_ms`.
    pub fn take_due(&mut self, now_ms: u64) -> bool {
        if self.next_deadline_ms.is_some_and(|d| now_ms >= d) {
            self.next_deadline_ms = None;
            true
        } else {
            false
        }
    }

    /// Clear any pending deadline.
    pub fn clear(&mut self) {
        self.next_deadline_ms = None;
    }
}

/// Damped spring toward a target: `a = (target - x) * stiffness - v * damping`.
#[derive(Debug, Clone, Copy)]
pub struct Spring {
    /// Current position.
    pub x: f64,
    /// Current velocity, in units per second.
    pub v: f64,
    /// Position the spring pulls toward. Change it to retarget mid-flight.
    pub target: f64,
    /// Pull per unit of distance from the target. Higher is snappier.
    pub stiffness: f64,
    /// Drag per unit of velocity. Higher settles with less overshoot.
    pub damping: f64,
}

impl Spring {
    /// A spring at rest at `x`, heading for `target`, with a lively default tuning (stiffness 90, damping 14).
    pub fn new(x: f64, target: f64) -> Self {
        Self {
            x,
            v: 0.0,
            target,
            stiffness: 90.0,
            damping: 14.0,
        }
    }
    /// A spring that reaches `target` as fast as possible without overshooting. `omega` is its natural frequency in radians per second.
    pub fn critically_damped(x: f64, target: f64, omega: f64) -> Self {
        Self {
            x,
            v: 0.0,
            target,
            stiffness: omega * omega,
            damping: 2.0 * omega,
        }
    }
    /// Semi-implicit Euler step; returns false when settled (|dx|,|dv| tiny).
    pub fn step(&mut self, dt: f64) -> bool {
        let a = (self.target - self.x) * self.stiffness - self.v * self.damping;
        self.v += a * dt;
        self.x += self.v * dt;
        self.recover();
        !self.is_settled()
    }
    /// A NaN or infinite input can never settle, which would keep the host
    /// waking forever: rest at the target (or zero) instead.
    fn recover(&mut self) {
        if !(self.x.is_finite() && self.v.is_finite() && self.target.is_finite()) {
            if !self.target.is_finite() {
                self.target = if self.x.is_finite() { self.x } else { 0.0 };
            }
            self.x = self.target;
            self.v = 0.0;
        }
    }
    /// Exact closed-form step over `dt` (damped-oscillator solution):
    /// frame-rate independent and unconditionally stable, unlike
    /// [`step`](Spring::step) whose Euler integration diverges when a
    /// frame hitch makes `dt` large. Returns false when settled.
    /// `stiffness <= 0` falls back to [`step`](Spring::step).
    /// std-only: exp/cos/sin are libm, like the OKLab conversions.
    #[cfg(feature = "std")]
    pub fn step_exact(&mut self, dt: f64) -> bool {
        (self.x, self.v) =
            SpringStep::new(self.stiffness, self.damping, dt).advance(self.x, self.v, self.target);
        self.recover();
        !self.is_settled()
    }
    /// Whether the spring is close enough to its target, and slow enough, to stop animating.
    pub fn is_settled(&self) -> bool {
        Self::at_rest(self.x, self.v, self.target)
    }
    /// Tests a position and velocity against the same thresholds as [`Self::is_settled`].
    pub fn at_rest(position: f64, velocity: f64, target: f64) -> bool {
        (position - target).abs() < 1e-4 && velocity.abs() < 1e-3
    }
}

/// Coefficients for advancing any number of springs with the same tuning and time step.
#[cfg(feature = "std")]
pub struct SpringStep(Solution);

#[cfg(feature = "std")]
enum Solution {
    Euler {
        stiffness: f64,
        damping: f64,
        dt: f64,
    },
    Critical {
        omega: f64,
        decay: f64,
        dt: f64,
    },
    Under {
        frequency: f64,
        drag: f64,
        decay: f64,
        cos: f64,
        sin: f64,
    },
    Over {
        slow: f64,
        fast: f64,
        slow_decay: f64,
        fast_decay: f64,
    },
}

#[cfg(feature = "std")]
impl SpringStep {
    /// Prepares the solution used by [`Spring::step_exact`].
    pub fn new(stiffness: f64, damping: f64, dt: f64) -> Self {
        if stiffness <= 0.0 || dt <= 0.0 {
            return Self(Solution::Euler {
                stiffness,
                damping,
                dt,
            });
        }
        let omega = stiffness.sqrt();
        let zeta = damping / (2.0 * omega);
        Self(if (zeta - 1.0).abs() < 1e-9 {
            Solution::Critical {
                omega,
                decay: (-omega * dt).exp(),
                dt,
            }
        } else if zeta < 1.0 {
            let frequency = omega * (1.0 - zeta * zeta).sqrt();
            Solution::Under {
                frequency,
                drag: zeta * omega,
                decay: (-zeta * omega * dt).exp(),
                cos: (frequency * dt).cos(),
                sin: (frequency * dt).sin(),
            }
        } else {
            let fast = -omega * (zeta + (zeta * zeta - 1.0).sqrt());
            let slow = stiffness / fast;
            Solution::Over {
                slow,
                fast,
                slow_decay: (slow * dt).exp(),
                fast_decay: (fast * dt).exp(),
            }
        })
    }

    /// Returns the new position and velocity for one axis.
    #[inline]
    pub fn advance(&self, position: f64, velocity: f64, target: f64) -> (f64, f64) {
        let offset = position - target;
        match self.0 {
            Solution::Euler {
                stiffness,
                damping,
                dt,
            } => {
                let next = velocity + ((target - position) * stiffness - velocity * damping) * dt;
                (position + next * dt, next)
            }
            Solution::Critical { omega, decay, dt } => {
                let slope = velocity + omega * offset;
                (
                    target + decay * (offset + slope * dt),
                    decay * (velocity - omega * slope * dt),
                )
            }
            Solution::Under {
                frequency,
                drag,
                decay,
                cos,
                sin,
            } => {
                let amplitude = (velocity + drag * offset) / frequency;
                (
                    target + decay * (offset * cos + amplitude * sin),
                    decay * (velocity * cos - (offset * frequency + drag * amplitude) * sin),
                )
            }
            Solution::Over {
                slow,
                fast,
                slow_decay,
                fast_decay,
            } => {
                let first = (velocity - fast * offset) / (slow - fast);
                let second = offset - first;
                (
                    target + first * slow_decay + second * fast_decay,
                    first * slow * slow_decay + second * fast * fast_decay,
                )
            }
        }
    }
}

/// Easing curves that map linear progress `t` in 0..=1 to eased progress.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Easing {
    /// Constant speed.
    Linear,
    /// Starts slow and speeds up (quadratic).
    EaseIn,
    /// Starts fast and slows down (quadratic).
    EaseOut,
    /// Slow at both ends (quadratic).
    EaseInOut,
    /// Slow at both ends (cubic `3t² − 2t³`).
    Smoothstep,
}

impl Easing {
    /// Eased progress for `t`, clamped to 0..=1 first.
    pub fn apply(&self, t: f64) -> f64 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Self::Linear => t,
            Self::EaseIn => t * t,
            Self::EaseOut => 1.0 - (1.0 - t) * (1.0 - t),
            Self::EaseInOut if t < 0.5 => 2.0 * t * t,
            Self::EaseInOut => 1.0 - 2.0 * (1.0 - t) * (1.0 - t),
            Self::Smoothstep => t * t * (3.0 - 2.0 * t),
        }
    }
}

/// Keyframed scalar track: `(time_secs, value)` keys, eased between keys.
#[derive(Debug, Clone)]
pub struct Keyframes {
    /// `(time_secs, value)` pairs in ascending time order.
    pub keys: Vec<(f64, f64)>,
    /// Curve applied between each pair of keys.
    pub easing: Easing,
}

impl Keyframes {
    /// A track over `keys` with linear easing.
    pub fn new(keys: Vec<(f64, f64)>) -> Self {
        Self {
            keys,
            easing: Easing::Linear,
        }
    }
    /// This track with a different easing curve.
    pub fn with_easing(mut self, easing: Easing) -> Self {
        self.easing = easing;
        self
    }
    /// The value at time `t` seconds. Before the first key it holds the first value; after the last, the last value. An empty track gives 0.
    pub fn value_at(&self, t: f64) -> f64 {
        let Some(&(t0, v0)) = self.keys.first() else {
            return 0.0;
        };
        if t <= t0 {
            return v0;
        }
        for w in self.keys.windows(2) {
            let ((t0, v0), (t1, v1)) = (w[0], w[1]);
            if t <= t1 {
                let f = if t1 > t0 { (t - t0) / (t1 - t0) } else { 1.0 };
                return v0 + (v1 - v0) * self.easing.apply(f);
            }
        }
        self.keys.last().unwrap().1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(target: f64, stiffness: f64, damping: f64) -> Spring {
        Spring {
            x: 0.0,
            v: 0.0,
            target,
            stiffness,
            damping,
        }
    }

    #[test]
    fn spring_recovers_from_non_finite_values() {
        let mut s = mk(f64::NAN, 120.0, 4.0);
        assert!(!s.step(1.0 / 60.0) && s.x.is_finite() && s.target.is_finite());
        s.target = 1.0;
        assert!((0..1000).any(|_| !s.step(1.0 / 60.0)));
    }

    #[test]
    fn spring_and_keyframes() {
        let mut s = Spring::critically_damped(0.0, 100.0, 8.0);
        assert!((0..600).any(|_| !s.step(1.0 / 60.0)) && (s.x - 100.0).abs() < 0.01);
        let mut u = mk(1.0, 120.0, 4.0);
        assert!(
            (0..300).fold(0.0f64, |m, _| {
                u.step(1.0 / 60.0);
                m.max(u.x)
            }) > 1.05
        );
        let lin = Keyframes::new(vec![(0.0, 0.0), (1.0, 10.0)]);
        assert_eq!((lin.value_at(0.5), lin.value_at(2.0)), (5.0, 10.0));
        let e = lin.with_easing(Easing::Smoothstep);
        assert!((e.value_at(0.5) - 5.0).abs() < 1e-9 && e.value_at(0.25) < 2.5);
    }

    #[cfg(feature = "std")]
    #[test]
    fn exact_spring_regimes() {
        let (mut e, mut ex) = (
            Spring::critically_damped(0.0, 100.0, 8.0),
            Spring::critically_damped(0.0, 100.0, 8.0),
        );
        for _ in 0..600 {
            e.step(1.0 / 60.0);
            ex.step_exact(1.0 / 60.0);
        }
        assert!((ex.x - e.x).abs() < 1.0 && (ex.x - 100.0).abs() < 0.01);

        let (mut ex, mut e) = (
            Spring::critically_damped(0.0, 100.0, 8.0),
            Spring::critically_damped(0.0, 100.0, 8.0),
        );
        let settled = (0..40).any(|_| {
            let d = !ex.step_exact(0.25);
            assert!(ex.x <= 100.0 + 1e-9);
            d
        });
        for _ in 0..200 {
            e.step(0.25);
        }
        assert!(settled && !e.is_settled() && e.x.abs() > 150.0);

        let (mut whole, mut split) = (mk(1.0, 120.0, 4.0), mk(1.0, 120.0, 4.0));
        whole.step_exact(0.3);
        for _ in 0..6 {
            split.step_exact(0.05);
        }
        assert!((whole.x - split.x).abs() < 1e-9 && (whole.v - split.v).abs() < 1e-9);
        let mut s = mk(1.0, 120.0, 4.0);
        assert!(
            (0..300).fold(0.0f64, |m, _| {
                s.step_exact(1.0 / 60.0);
                m.max(s.x)
            }) > 1.05
        );

        let mut over = mk(10.0, 50.0, 40.0);
        for _ in 0..600 {
            if !over.step_exact(1.0 / 60.0) {
                break;
            }
        }
        assert!(over.is_settled() && (over.x - 10.0).abs() < 0.01);

        let mut slow = mk(1.0, 1.0, 1e16);
        slow.step_exact(1e16);
        assert!((slow.x - (1.0 - (-1.0f64).exp())).abs() < 1e-12);
    }

    #[test]
    fn repaint_scheduler_coalesces_earliest_deadline() {
        let mut sched = RepaintScheduler::new();
        assert_eq!(sched.deadline_ms(), None);
        assert!(!sched.take_due(100));

        sched.request_after_ms(100, 500);
        sched.request_after_ms(100, 120);
        sched.request_after_ms(150, 400);
        assert_eq!(sched.deadline_ms(), Some(220));
        assert_eq!(sched.wait_ms(150), Some(70));
        assert!(!sched.take_due(219));
        assert_eq!(sched.deadline_ms(), Some(220));
        assert!(sched.take_due(220));
        assert_eq!(sched.deadline_ms(), None);

        sched.request_after_ms(u64::MAX - 5, 100);
        assert_eq!(sched.deadline_ms(), Some(u64::MAX));
        sched.clear();
        assert_eq!(sched.deadline_ms(), None);
    }
}
