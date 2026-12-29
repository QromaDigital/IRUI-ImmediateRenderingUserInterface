//! Update feed parsing and validation. Pure: no IO, so every rule is unit-testable.

use std::fmt;
use std::str::FromStr;

use semver::Version;
use serde::{Deserialize, Serialize};

/// Release channels, ordered from most to least conservative.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    /// Production releases for all users.
    Stable,
    /// Pre-release builds for early testers.
    Beta,
    /// Automated bleeding-edge builds.
    Nightly,
}

impl Channel {
    /// Every channel from most to least conservative.
    pub const ALL: [Channel; 3] = [Channel::Stable, Channel::Beta, Channel::Nightly];

    /// Lowercase wire name (`"stable"`, `"beta"`, or `"nightly"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Channel::Stable => "stable",
            Channel::Beta => "beta",
            Channel::Nightly => "nightly",
        }
    }
}

impl fmt::Display for Channel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Channel {
    type Err = ManifestError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Channel::ALL
            .into_iter()
            .find(|c| c.as_str() == s)
            .ok_or_else(|| ManifestError::UnknownChannel(s.to_owned()))
    }
}

/// How an artifact is installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    /// macOS `.app` bundle inside a `.tar.gz` archive.
    App,
    /// Linux self-contained `.AppImage` swapped in place.
    AppImage,
    /// Multi-file `.tar.gz` directory bundle (executable, shaders, assets, DLLs)
    /// with per-file SHA-256 verification and atomic directory swap.
    Archive,
    /// Windows NSIS installer.
    Nsis,
    /// Windows WiX `.msi` installer.
    Wix,
    /// Debian/Ubuntu `.deb` package.
    Deb,
    /// Fedora/RHEL/openSUSE `.rpm` package.
    Rpm,
    /// Self-contained portable executable swapped in place.
    Exe,
}

/// A binary delta patch that transforms one known base version into a release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeltaPatch {
    /// Source version this patch applies to.
    pub from_version: Version,
    /// Expected lowercase hex SHA-256 of the currently installed executable/file.
    pub from_sha256: String,
    /// HTTPS URL of the `.patch` artifact.
    pub url: String,
    /// Detached minisign signature over the `.patch` bytes.
    pub signature: String,
    /// Expected lowercase hex SHA-256 of the patched full artifact.
    pub target_sha256: String,
    /// Optional patch size in bytes (used for progress estimation).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

impl DeltaPatch {
    /// File name at the end of `url`, which the signed trusted comment must name.
    pub fn file_name(&self) -> &str {
        file_name_of_url(&self.url)
    }
}

/// Per-file integrity manifest embedded inside a [`Format::Archive`] `.tar.gz` bundle
/// at `irui-archive-manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveManifest {
    /// Semantic version of the archive contents.
    pub version: Version,
    /// Relative path to the main executable inside the extracted directory.
    pub entrypoint: String,
    /// Files included in the archive and their lowercase hex SHA-256 digests.
    pub files: Vec<ArchiveFileEntry>,
}

/// One file recorded in an [`ArchiveManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveFileEntry {
    /// Forward-slash relative path inside the bundle directory (no `..` or leading `/`).
    pub path: String,
    /// Expected lowercase hex SHA-256 digest of the file's bytes.
    pub sha256: String,
}

/// One release for one channel and target, as served by the feed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    /// Semantic version of the release.
    pub version: Version,
    /// Release channel this build belongs to.
    pub channel: Channel,
    /// Artifact format.
    pub format: Format,
    /// Always `https://`; anything else is rejected at parse time.
    pub url: String,
    /// The full text of the artifact's `.minisig` file (or Sparkle base64 Ed25519 signature).
    pub signature: String,
    /// Optional lowercase hex SHA-256 of the full artifact bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// Optional human-readable release notes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// Optional publication timestamp string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pub_date: Option<String>,
    /// Optional RFC 3339 UTC expiry timestamp (`YYYY-MM-DDTHH:MM:SSZ`) for freeze-attack protection.
    /// When present, it is bound into the signed minisign trusted comment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// Installs older than this cannot auto-update and must reinstall by hand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_version: Option<Version>,
    /// Optional staged-rollout percentage (`1..=100`). `None` or `Some(100)` means 100%.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollout_percent: Option<u8>,
    /// Emergency kill switch: if true, clients must never install this release.
    #[serde(default)]
    pub yanked: bool,
    /// Emergency revocation list: versions that clients must refuse even if cached or seen in another channel.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub revoked_versions: Vec<Version>,
    /// Optional binary delta patches from prior versions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deltas: Vec<DeltaPatch>,
}

impl Release {
    /// File name at the end of `url`, which the signed trusted comment must name.
    pub fn file_name(&self) -> &str {
        file_name_of_url(&self.url)
    }

    /// Parsed UTC Unix timestamp of `expires_at`, if configured.
    pub fn expires_unix_secs(&self) -> Result<Option<u64>, ManifestError> {
        self.expires_at
            .as_deref()
            .map(parse_rfc3339_utc)
            .transpose()
    }
}

fn file_name_of_url(url: &str) -> &str {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    path.rsplit('/').next().unwrap_or(path)
}

/// Ensures the file name derived from a feed URL cannot escape its staging
/// directory or introduce invalid path characters on any OS.
pub(crate) fn validate_file_name(url: &str) -> Result<(), ManifestError> {
    let name = file_name_of_url(url);
    let lower = name.to_ascii_lowercase();
    let bad = name.is_empty()
        || name == "."
        || name == ".."
        || name.len() > 255
        || name
            .bytes()
            .any(|b| b < 0x20 || b == 0x7f || matches!(b, b'/' | b'\\' | b':'))
        || lower.contains("%2f")
        || lower.contains("%5c");
    if bad {
        return Err(ManifestError::InvalidFileName(name.to_owned()));
    }
    Ok(())
}

/// Errors produced while parsing or validating an update feed.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum ManifestError {
    /// The feed was not valid JSON/XML or was missing a required field.
    #[error("the update feed is not valid JSON or is missing a field: {0}")]
    Json(String),
    /// A version field was not valid semver.
    #[error("the update feed has version {0:?}, which is not a semantic version like 1.2.3")]
    Version(String),
    /// An unrecognized channel name was encountered.
    #[error("the update feed names channel {0:?}; expected stable, beta or nightly")]
    UnknownChannel(String),
    /// An artifact or delta URL did not use `https://`.
    #[error("the update URL {0:?} is not https; refusing to download over an insecure connection")]
    InsecureUrl(String),
    /// A release or delta had an empty signature.
    #[error("the update feed has an empty signature; unsigned updates are never installed")]
    MissingSignature,
    /// The feed's channel did not match the channel requested by the client.
    #[error("the update feed was fetched for channel {requested} but says it is for {found}")]
    ChannelMismatch {
        /// Channel the client requested.
        requested: Channel,
        /// Channel declared in the feed.
        found: Channel,
    },
    /// `expires_at` was not a valid RFC 3339 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
    #[error("the update feed has invalid RFC 3339 UTC timestamp {0:?}")]
    InvalidTimestamp(String),
    /// `rollout_percent` was outside `1..=100`.
    #[error("rollout_percent must be between 1 and 100, got {0}")]
    InvalidRolloutPercent(u8),
    /// A SHA-256 digest was not 64 hex characters.
    #[error("invalid SHA-256 hex digest {0:?}")]
    InvalidSha256(String),
    /// The file name extracted from a release or delta URL is empty or unsafe.
    #[error("the update URL yields an unsafe file name {0:?}")]
    InvalidFileName(String),
}

#[derive(Deserialize)]
struct RawDeltaPatch {
    from_version: String,
    from_sha256: String,
    url: String,
    signature: String,
    target_sha256: String,
    #[serde(default)]
    size: Option<u64>,
}

#[derive(Deserialize)]
struct RawRelease {
    version: String,
    channel: Channel,
    format: Format,
    url: String,
    signature: String,
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    pub_date: Option<String>,
    #[serde(default)]
    expires_at: Option<String>,
    #[serde(default)]
    min_version: Option<String>,
    #[serde(default)]
    rollout_percent: Option<u8>,
    #[serde(default)]
    yanked: bool,
    #[serde(default)]
    revoked_versions: Vec<String>,
    #[serde(default)]
    deltas: Vec<RawDeltaPatch>,
}

fn parse_version(raw: &str) -> Result<Version, ManifestError> {
    let trimmed = raw.strip_prefix('v').unwrap_or(raw);
    Version::parse(trimmed).map_err(|_| ManifestError::Version(raw.to_owned()))
}

fn validate_sha256(raw: &str) -> Result<String, ManifestError> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(trimmed)
    } else {
        Err(ManifestError::InvalidSha256(raw.to_owned()))
    }
}

/// Parses a minimal RFC 3339 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ`) into Unix
/// seconds since `1970-01-01T00:00:00Z`. Pure, dependency-free.
pub fn parse_rfc3339_utc(raw: &str) -> Result<u64, ManifestError> {
    let err = || ManifestError::InvalidTimestamp(raw.to_owned());
    let b = raw.as_bytes();
    if b.len() != 20
        || b[4] != b'-'
        || b[7] != b'-'
        || (b[10] != b'T' && b[10] != b't')
        || b[13] != b':'
        || b[16] != b':'
        || (b[19] != b'Z' && b[19] != b'z')
    {
        return Err(err());
    }
    let year: i64 = raw[0..4].parse().map_err(|_| err())?;
    let month: u32 = raw[5..7].parse().map_err(|_| err())?;
    let day: u32 = raw[8..10].parse().map_err(|_| err())?;
    let hour: u64 = raw[11..13].parse().map_err(|_| err())?;
    let minute: u64 = raw[14..16].parse().map_err(|_| err())?;
    let second: u64 = raw[17..19].parse().map_err(|_| err())?;

    if year < 1970 || !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
        return Err(err());
    }
    let is_leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap => 29,
        2 => 28,
        _ => return Err(err()),
    };
    if day < 1 || day > max_day {
        return Err(err());
    }

    // Howard Hinnant's civil-from-days inverse (days since 1970-01-01).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + (day as u64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + (doe as i64) - 719_468;
    if days < 0 {
        return Err(err());
    }
    Ok((days as u64) * 86_400 + hour * 3600 + minute * 60 + second)
}

/// Parses a feed document fetched for `requested` channel and validates every field.
pub fn parse_release(json: &str, requested: Channel) -> Result<Release, ManifestError> {
    let raw: RawRelease =
        serde_json::from_str(json).map_err(|e| ManifestError::Json(e.to_string()))?;
    if raw.channel != requested {
        return Err(ManifestError::ChannelMismatch {
            requested,
            found: raw.channel,
        });
    }
    if !raw.url.starts_with("https://") {
        return Err(ManifestError::InsecureUrl(raw.url));
    }
    validate_file_name(&raw.url)?;
    if raw.signature.trim().is_empty() {
        return Err(ManifestError::MissingSignature);
    }
    if let Some(pct) = raw.rollout_percent {
        if !(1..=100).contains(&pct) {
            return Err(ManifestError::InvalidRolloutPercent(pct));
        }
    }
    if let Some(ts) = &raw.expires_at {
        let _ = parse_rfc3339_utc(ts)?;
    }
    let sha256 = raw.sha256.as_deref().map(validate_sha256).transpose()?;
    let revoked_versions = raw
        .revoked_versions
        .iter()
        .map(|s| parse_version(s))
        .collect::<Result<Vec<_>, _>>()?;
    let mut deltas = Vec::with_capacity(raw.deltas.len());
    for d in raw.deltas {
        if !d.url.starts_with("https://") {
            return Err(ManifestError::InsecureUrl(d.url));
        }
        validate_file_name(&d.url)?;
        if d.signature.trim().is_empty() {
            return Err(ManifestError::MissingSignature);
        }
        deltas.push(DeltaPatch {
            from_version: parse_version(&d.from_version)?,
            from_sha256: validate_sha256(&d.from_sha256)?,
            url: d.url,
            signature: d.signature,
            target_sha256: validate_sha256(&d.target_sha256)?,
            size: d.size,
        });
    }

    Ok(Release {
        version: parse_version(&raw.version)?,
        channel: raw.channel,
        format: raw.format,
        url: raw.url,
        signature: raw.signature,
        sha256,
        notes: raw.notes,
        pub_date: raw.pub_date,
        expires_at: raw.expires_at,
        min_version: raw.min_version.as_deref().map(parse_version).transpose()?,
        rollout_percent: raw.rollout_percent,
        yanked: raw.yanked,
        revoked_versions,
        deltas,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(channel: &str, url: &str, signature: &str, version: &str) -> String {
        serde_json::json!({
            "version": version,
            "channel": channel,
            "format": "nsis",
            "url": url,
            "signature": signature,
            "min_version": "1.0.0",
            "expires_at": "2027-01-15T12:30:00Z",
            "rollout_percent": 25
        })
        .to_string()
    }

    const URL: &str = "https://example.com/dl/demo-1.4.0-setup.exe?x=1";

    #[test]
    fn parses_valid_feed_with_expiry_and_rollout() {
        let release = parse_release(&feed("beta", URL, "sig", "v1.4.0"), Channel::Beta).unwrap();
        assert_eq!(release.version, Version::new(1, 4, 0));
        assert_eq!(release.format, Format::Nsis);
        assert_eq!(release.min_version, Some(Version::new(1, 0, 0)));
        assert_eq!(release.rollout_percent, Some(25));
        assert_eq!(release.file_name(), "demo-1.4.0-setup.exe");
        assert!(release.expires_unix_secs().unwrap().is_some());
    }

    #[test]
    fn rfc3339_utc_parser_matches_known_unix_timestamps() {
        assert_eq!(parse_rfc3339_utc("1970-01-01T00:00:00Z").unwrap(), 0);
        assert_eq!(
            parse_rfc3339_utc("2024-02-29T23:59:59Z").unwrap(),
            1_709_251_199
        );
        assert!(parse_rfc3339_utc("2025-02-29T00:00:00Z").is_err());
        assert!(parse_rfc3339_utc("not-a-date").is_err());
    }

    #[test]
    fn rejects_invalid_rollout_and_channel_mismatch() {
        let bad_rollout = feed("stable", URL, "sig", "1.4.0").replace("25", "0");
        assert_eq!(
            parse_release(&bad_rollout, Channel::Stable),
            Err(ManifestError::InvalidRolloutPercent(0))
        );
        let err =
            parse_release(&feed("nightly", URL, "sig", "1.4.0"), Channel::Stable).unwrap_err();
        assert_eq!(
            err,
            ManifestError::ChannelMismatch {
                requested: Channel::Stable,
                found: Channel::Nightly
            }
        );
    }

    #[test]
    fn rejects_http_url_and_blank_signature() {
        assert!(matches!(
            parse_release(
                &feed("stable", "http://x/a.exe", "sig", "1.4.0"),
                Channel::Stable
            ),
            Err(ManifestError::InsecureUrl(_))
        ));
        assert_eq!(
            parse_release(&feed("stable", URL, "  ", "1.4.0"), Channel::Stable),
            Err(ManifestError::MissingSignature)
        );
    }

    #[test]
    fn rejects_unsafe_file_names_in_urls() {
        for bad in [
            "https://x/dl/",
            "https://x/dl/..",
            "https://x/dl/.",
            "https://x/dl/a%2fb.exe",
            "https://x/dl/a%5Cb.exe",
            "https://x/dl/C:evil.exe",
            "https://x/dl/sub\\evil.exe",
        ] {
            let err =
                parse_release(&feed("stable", bad, "sig", "1.4.0"), Channel::Stable).unwrap_err();
            assert!(
                matches!(err, ManifestError::InvalidFileName(_)),
                "expected InvalidFileName for {bad}, got {err:?}"
            );
        }
    }
}
