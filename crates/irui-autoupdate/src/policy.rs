//! Scheduled check backoff (`D46`), mandatory update policy (`D47`), and
//! archive-extraction path validation (List 3 F).

use semver::Version;

/// Periodic update-check scheduler with exponential failure backoff and snooze.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateSchedule {
    /// Normal interval between successful checks, in seconds.
    pub interval_secs: u64,
    /// Maximum backoff interval after repeated failures, in seconds.
    pub max_backoff_secs: u64,
    /// Unix timestamp (seconds) of the next eligible check.
    pub next_check_at: u64,
    /// Consecutive failed check count.
    pub consecutive_failures: u32,
}

impl UpdateSchedule {
    /// Create a schedule checking every `interval_secs`.
    pub const fn new(interval_secs: u64) -> Self {
        let interval = if interval_secs == 0 {
            3600
        } else {
            interval_secs
        };
        Self {
            interval_secs: interval,
            max_backoff_secs: interval.saturating_mul(16),
            next_check_at: 0,
            consecutive_failures: 0,
        }
    }

    /// True when a check should run at `now_secs`.
    pub const fn is_due(&self, now_secs: u64) -> bool {
        now_secs >= self.next_check_at
    }

    /// Record a successful check and schedule the next one after `interval_secs`.
    pub fn record_success(&mut self, now_secs: u64) {
        self.consecutive_failures = 0;
        self.next_check_at = now_secs.saturating_add(self.interval_secs);
    }

    /// Record a failed check and back off exponentially up to `max_backoff_secs`.
    pub fn record_failure(&mut self, now_secs: u64) {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        let shift = self.consecutive_failures.min(20);
        let delay = self
            .interval_secs
            .saturating_mul(1u64 << shift)
            .min(self.max_backoff_secs);
        self.next_check_at = now_secs.saturating_add(delay);
    }

    /// Delay the next check by at least `duration_secs` from `now_secs`.
    pub fn snooze(&mut self, now_secs: u64, duration_secs: u64) {
        let target = now_secs.saturating_add(duration_secs);
        if target > self.next_check_at {
            self.next_check_at = target;
        }
    }
}

/// Versioned, bounded on-disk scheduling checkpoint. Configuration remains authoritative.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleCheckpoint {
    version: u8,
    next_check_at: u64,
    consecutive_failures: u32,
    snoozed_until: u64,
}
impl ScheduleCheckpoint {
    /// Capture runtime state without persisting update authority or policy configuration.
    pub fn new(schedule: &UpdateSchedule, snoozed_until: u64) -> Self {
        Self {
            version: 1,
            next_check_at: schedule.next_check_at,
            consecutive_failures: schedule.consecutive_failures,
            snoozed_until,
        }
    }
    /// Read at most 1 KiB. Missing files return None; malformed state is an error.
    pub fn load(path: &std::path::Path) -> std::io::Result<Option<Self>> {
        use std::io::Read;
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let mut bytes = Vec::new();
        file.take(1025).read_to_end(&mut bytes)?;
        if bytes.len() > 1024 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "update schedule exceeds 1 KiB",
            ));
        }
        let value: Self = serde_json::from_slice(&bytes)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        if value.version != 1 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "unsupported update schedule version",
            ));
        }
        // Both restored deadlines can determine the next timer delay.
        use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let deadline = value.next_check_at.max(value.snoozed_until);
        let delay = Duration::from_secs(deadline.saturating_sub(now_secs));
        // Windows condition variables reserve the maximum millisecond timeout for
        // an infinite wait, even when the Elm timer can represent the deadline.
        let infinite_wait_on_windows = cfg!(windows) && delay.as_millis() >= u128::from(u32::MAX);
        if infinite_wait_on_windows || Instant::now().checked_add(delay).is_none() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "update schedule deadline cannot be represented by the timer",
            ));
        }
        Ok(Some(value))
    }
    /// Restore deadlines and failure count into the application's current configuration.
    pub fn restore(&self, schedule: &mut UpdateSchedule) -> u64 {
        schedule.next_check_at = self.next_check_at.max(self.snoozed_until);
        schedule.consecutive_failures = self.consecutive_failures;
        self.snoozed_until
    }
    /// Atomically replace only the explicitly configured checkpoint file.
    pub fn save(&self, path: &std::path::Path) -> std::io::Result<()> {
        let bytes = serde_json::to_vec(self).map_err(std::io::Error::other)?;
        crate::atomic::write_atomic(path, &bytes)
    }
}

/// Policy flags controlling whether an update is mandatory, prerelease-allowed,
/// or bandwidth-capped.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpdatePolicy {
    /// Any installed version strictly below this floor must update before continuing.
    pub mandatory_below: Option<Version>,
    /// Allow installing semver prerelease builds (e.g. `1.2.0-beta.1`).
    pub allow_prerelease: bool,
    /// Optional download rate limit in bytes per second (`None` = unlimited).
    pub bandwidth_limit_bps: Option<u64>,
}

impl UpdatePolicy {
    /// True when `current` is strictly older than `mandatory_below`.
    pub fn is_mandatory_for(&self, current: &Version) -> bool {
        self.mandatory_below
            .as_ref()
            .is_some_and(|floor| current < floor)
    }

    /// True when `candidate` is allowed by this policy's prerelease setting.
    pub fn allows_version(&self, candidate: &Version) -> bool {
        self.allow_prerelease || candidate.pre.is_empty()
    }
}

/// Reason an archive member path was rejected before extraction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnsafePathReason {
    /// Empty path.
    Empty,
    /// Contains a NUL or ASCII control character.
    ControlChar,
    /// Starts with `/` or `\`, or contains a Windows drive prefix like `C:`.
    Absolute,
    /// Contains a `..` parent-directory traversal component.
    ParentTraversal,
    /// Contains a backslash separator (ambiguous across OSes).
    Backslash,
    /// Contains a percent-encoded slash (`%2f` or `%5c`).
    EncodedSeparator,
}

/// Validate that a relative archive member path cannot escape its extraction root.
///
/// Note: callers extracting archives must separately reject symlink, hardlink,
/// and special device entries and verify canonicalized destination paths.
pub fn validate_archive_entry_path(rel_path: &str) -> Result<(), UnsafePathReason> {
    if rel_path.is_empty() {
        return Err(UnsafePathReason::Empty);
    }
    if rel_path.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(UnsafePathReason::ControlChar);
    }
    if rel_path.contains('\\') {
        return Err(UnsafePathReason::Backslash);
    }
    let lower = rel_path.to_ascii_lowercase();
    if lower.contains("%2f") || lower.contains("%5c") || lower.contains("%2e") {
        return Err(UnsafePathReason::EncodedSeparator);
    }
    if rel_path.starts_with('/') {
        return Err(UnsafePathReason::Absolute);
    }
    // Reject Windows drive-letter prefixes and alternate data streams (`foo:bar`).
    if rel_path.contains(':') {
        return Err(UnsafePathReason::Absolute);
    }
    for segment in rel_path.split('/') {
        if segment == ".." {
            return Err(UnsafePathReason::ParentTraversal);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoints_reject_unknown_versions_unknown_fields_and_large_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("schedule");
        assert!(ScheduleCheckpoint::load(&path).unwrap().is_none());
        for data in [br#"{"version":2,"next_check_at":0,"consecutive_failures":0,"snoozed_until":0}"#.as_slice(), br#"{"version":1,"next_check_at":0,"consecutive_failures":0,"snoozed_until":0,"extra":true}"#.as_slice(), &[b' ';1025]] {
            std::fs::write(&path, data).unwrap();
            assert!(ScheduleCheckpoint::load(&path).is_err());
        }
    }

    #[test]
    fn checkpoints_reject_unrepresentable_check_and_snooze_deadlines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("schedule");
        for (next_check_at, snoozed_until) in [(u64::MAX, 0), (0, u64::MAX)] {
            let mut schedule = UpdateSchedule::new(60);
            schedule.next_check_at = next_check_at;
            ScheduleCheckpoint::new(&schedule, snoozed_until)
                .save(&path)
                .unwrap();
            assert_eq!(
                ScheduleCheckpoint::load(&path).unwrap_err().kind(),
                std::io::ErrorKind::InvalidData
            );
        }
    }

    #[test]
    fn schedule_backs_off_resets_and_snoozes() {
        let mut s = UpdateSchedule::new(60);
        assert!(s.is_due(0));

        s.record_failure(100);
        assert_eq!(s.next_check_at, 100 + 120);
        s.record_failure(220);
        assert_eq!(s.next_check_at, 220 + 240);
        assert!(!s.is_due(400));

        s.snooze(400, 300);
        assert_eq!(s.next_check_at, 700);

        s.record_success(700);
        assert_eq!(s.consecutive_failures, 0);
        assert_eq!(s.next_check_at, 760);
    }

    #[test]
    fn policy_checks_mandatory_floor_and_prereleases() {
        let policy = UpdatePolicy {
            mandatory_below: Some(Version::parse("2.0.0").unwrap()),
            allow_prerelease: false,
            bandwidth_limit_bps: Some(512 * 1024),
        };
        assert!(policy.is_mandatory_for(&Version::parse("1.9.9").unwrap()));
        assert!(!policy.is_mandatory_for(&Version::parse("2.0.0").unwrap()));
        assert!(!policy.allows_version(&Version::parse("2.1.0-rc.1").unwrap()));
        assert!(policy.allows_version(&Version::parse("2.1.0").unwrap()));
    }

    #[test]
    fn archive_path_validator_blocks_escapes() {
        assert_eq!(validate_archive_entry_path("bin/irui"), Ok(()));
        assert_eq!(validate_archive_entry_path("assets/logo.png"), Ok(()));
        assert_eq!(
            validate_archive_entry_path(""),
            Err(UnsafePathReason::Empty)
        );
        assert_eq!(
            validate_archive_entry_path("/etc/passwd"),
            Err(UnsafePathReason::Absolute)
        );
        assert_eq!(
            validate_archive_entry_path("C:foo.exe"),
            Err(UnsafePathReason::Absolute)
        );
        assert_eq!(
            validate_archive_entry_path("a/../../b"),
            Err(UnsafePathReason::ParentTraversal)
        );
        assert_eq!(
            validate_archive_entry_path("a\\b"),
            Err(UnsafePathReason::Backslash)
        );
        assert_eq!(
            validate_archive_entry_path("a%2F..%2Fb"),
            Err(UnsafePathReason::EncodedSeparator)
        );
        assert_eq!(
            validate_archive_entry_path("%2e%2e/secret"),
            Err(UnsafePathReason::EncodedSeparator)
        );
        assert_eq!(
            validate_archive_entry_path("foo.exe:stream"),
            Err(UnsafePathReason::Absolute)
        );
        assert_eq!(
            validate_archive_entry_path("a\0b"),
            Err(UnsafePathReason::ControlChar)
        );
    }
}
