//! Pure release selection: channels, rollback blocklist, emergency revocation,
//! freeze-attack expiry, staged rollout bucketing, and `min_version` checks.

use std::collections::HashSet;

use semver::Version;

use crate::atomic::sha256_hex;
use crate::manifest::{Channel, Release};

/// Outcome of deciding whether to update.
#[derive(Debug, PartialEq, Eq)]
pub enum Decision<'a> {
    /// No eligible newer release exists.
    UpToDate,
    /// Install this release.
    Update(&'a Release),
    /// A newer release exists, but `current` is older than its `min_version`.
    ReinstallRequired(&'a Release),
}

/// Optional policy controls for [`decide_with_options`].
#[derive(Debug, Clone, Default)]
pub struct DecideOptions<'a> {
    /// Current UTC time in Unix seconds for enforcing `expires_at` (freeze protection).
    /// `None` disables expiry checking.
    pub now_unix_secs: Option<u64>,
    /// Stable per-installation identifier for deterministic staged-rollout bucketing.
    pub install_id: Option<&'a str>,
    /// When `true`, bypasses `rollout_percent` (for example when the user explicitly
    /// clicks "Check for updates now").
    pub ignore_rollout: bool,
    /// Extra versions revoked locally or by an external policy.
    pub revoked: &'a [Version],
}

/// Deterministic rollout bucket in `0..100` for an `(install_id, version)` pair.
///
/// The same machine always lands in the same bucket for a given release version,
/// so bumping `rollout_percent` from 10 to 50 monotonically expands the eligible cohort.
pub fn rollout_bucket(install_id: &str, version: &Version) -> u8 {
    let input = format!("irui-rollout-v1:{install_id}:{version}");
    let hex = sha256_hex(input.as_bytes());
    let head = u32::from_str_radix(&hex[..8], 16).unwrap_or(0);
    (head % 100) as u8
}

/// Chooses among `releases` for `subscribed` and every more conservative channel,
/// with default options (no expiry clock, full rollout).
pub fn decide<'a>(
    current: &Version,
    subscribed: Channel,
    releases: &'a [Release],
    blocked: &[Version],
) -> Decision<'a> {
    decide_with_options(
        current,
        subscribed,
        releases,
        blocked,
        &DecideOptions::default(),
    )
}

/// Chooses the highest eligible release, enforcing:
///
/// 1. Channel ordering (`Stable < Beta < Nightly`) — switching from `Beta` back
///    to `Stable` never downgrades; it waits until `Stable` surpasses `current`.
/// 2. Local rollback blocklist (`blocked`).
/// 3. Emergency release revocation (`release.yanked` and the union of all
///    `revoked_versions` across feeds + `options.revoked`).
/// 4. Freeze-attack expiry (`release.expires_at < now_unix_secs`).
/// 5. Staged rollout cohorts (`rollout_percent`).
/// 6. Minimum version compatibility (`min_version` → [`Decision::ReinstallRequired`]).
pub fn decide_with_options<'a>(
    current: &Version,
    subscribed: Channel,
    releases: &'a [Release],
    blocked: &[Version],
    options: &DecideOptions<'_>,
) -> Decision<'a> {
    let mut revoked: HashSet<&Version> = options.revoked.iter().collect();
    for r in releases {
        for v in &r.revoked_versions {
            revoked.insert(v);
        }
    }

    let best = releases
        .iter()
        .filter(|r| r.channel <= subscribed)
        .filter(|r| r.version > *current)
        .filter(|r| !r.yanked)
        .filter(|r| !blocked.contains(&r.version))
        .filter(|r| !revoked.contains(&r.version))
        .filter(|r| match (options.now_unix_secs, r.expires_unix_secs()) {
            (Some(now), Ok(Some(exp))) => now <= exp,
            (_, Err(_)) => false,
            _ => true,
        })
        .filter(|r| {
            if options.ignore_rollout {
                return true;
            }
            match r.rollout_percent {
                None | Some(100) => true,
                Some(pct) => {
                    let id = options.install_id.unwrap_or("anonymous");
                    rollout_bucket(id, &r.version) < pct
                }
            }
        })
        .max_by(|a, b| a.version.cmp(&b.version));

    match best {
        None => Decision::UpToDate,
        Some(r) if r.min_version.as_ref().is_some_and(|min| current < min) => {
            Decision::ReinstallRequired(r)
        }
        Some(r) => Decision::Update(r),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::Format;

    fn rel(channel: Channel, v: &str) -> Release {
        Release {
            version: Version::parse(v).unwrap(),
            channel,
            format: Format::Nsis,
            url: format!("https://x/{v}.exe"),
            signature: "s".into(),
            sha256: None,
            notes: None,
            pub_date: None,
            expires_at: None,
            min_version: None,
            rollout_percent: None,
            yanked: false,
            revoked_versions: vec![],
            deltas: vec![],
        }
    }

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    #[test]
    fn stable_beta_and_non_downgrading_channel_switch() {
        let rs = [
            rel(Channel::Stable, "1.1.0"),
            rel(Channel::Beta, "1.2.0-beta.1"),
            rel(Channel::Nightly, "1.3.0"),
        ];
        assert_eq!(
            decide(&v("1.0.0"), Channel::Stable, &rs, &[]),
            Decision::Update(&rs[0])
        );
        assert_eq!(
            decide(&v("1.4.0-beta.1"), Channel::Stable, &rs, &[]),
            Decision::UpToDate
        );
    }

    #[test]
    fn yanked_and_revoked_versions_are_skipped() {
        let mut r1 = rel(Channel::Stable, "1.1.0");
        r1.revoked_versions = vec![v("1.2.0")];
        let r2 = rel(Channel::Stable, "1.2.0");
        let mut r3 = rel(Channel::Stable, "1.3.0");
        r3.yanked = true;
        let rs = [r1, r2, r3];
        assert_eq!(
            decide(&v("1.0.0"), Channel::Stable, &rs, &[]),
            Decision::Update(&rs[0])
        );
    }

    #[test]
    fn expired_feed_is_rejected_to_prevent_freeze_attack() {
        let mut r = rel(Channel::Stable, "1.1.0");
        r.expires_at = Some("2026-01-01T00:00:00Z".into());
        let rs = [r];
        let expired = DecideOptions {
            now_unix_secs: Some(1_800_000_000),
            ..Default::default()
        };
        assert_eq!(
            decide_with_options(&v("1.0.0"), Channel::Stable, &rs, &[], &expired),
            Decision::UpToDate
        );
        let fresh = DecideOptions {
            now_unix_secs: Some(1_700_000_000),
            ..Default::default()
        };
        assert_eq!(
            decide_with_options(&v("1.0.0"), Channel::Stable, &rs, &[], &fresh),
            Decision::Update(&rs[0])
        );
    }

    #[test]
    fn staged_rollout_is_deterministic_and_monotonic() {
        let mut r = rel(Channel::Stable, "2.0.0");
        let bucket = rollout_bucket("machine-abc", &r.version);
        r.rollout_percent = Some(bucket.max(1));
        let rs = [r.clone()];
        let opts = DecideOptions {
            install_id: Some("machine-abc"),
            ..Default::default()
        };
        if bucket > 0 {
            assert_eq!(
                decide_with_options(&v("1.0.0"), Channel::Stable, &rs, &[], &opts),
                Decision::UpToDate
            );
        }
        let mut wider = r;
        wider.rollout_percent = Some((bucket + 1).min(100));
        assert_eq!(
            decide_with_options(&v("1.0.0"), Channel::Stable, &[wider], &[], &opts),
            Decision::Update(&Release {
                rollout_percent: Some((bucket + 1).min(100)),
                ..rel(Channel::Stable, "2.0.0")
            })
        );
    }
}
