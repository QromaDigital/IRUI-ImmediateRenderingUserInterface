//! The check → download (resumable / delta-with-fallback) → verify → install
//! sequence. Transport is injected via [`Fetch`], so the entire lifecycle runs
//! deterministically in headless tests without a network.

use std::fs;
#[cfg(feature = "http")]
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use semver::Version;

#[cfg(feature = "delta")]
use crate::atomic::sha256_hex;
use crate::atomic::write_atomic;
use crate::channel::{decide_with_options, DecideOptions, Decision};
use crate::install::{installer_command, rollback_command, InstallError, InstallOrigin};
use crate::kept::{KeptInstallers, KeptStartup};
use crate::manifest::{parse_release, ArchiveManifest, Channel, Format, ManifestError, Release};
use crate::slots::{SlotError, Slots, Startup};
use crate::verify::{verify_artifact_with_any, verify_sha256, VerifyError};

/// Largest artifact the updater will download (1 GiB safety cap).
pub const MAX_ARTIFACT_BYTES: u64 = 1024 * 1024 * 1024;
/// Largest feed document accepted (1 MiB safety cap).
pub const MAX_FEED_BYTES: u64 = 1024 * 1024;

/// Progress notification delivered while downloading an update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DownloadProgress {
    /// Bytes downloaded so far (including any resumed prefix).
    pub downloaded_bytes: u64,
    /// Total expected bytes when reported by the server or delta metadata.
    pub total_bytes: Option<u64>,
}

/// Configuration for [`Updater`].
#[derive(Debug, Clone)]
pub struct UpdaterConfig {
    /// Trusted minisign public keys (base64 lines), compiled into the app.
    /// Supply more than one key during key rotation.
    pub public_keys: Vec<String>,
    /// Feed URL template with `{channel}` and `{target}`, e.g.
    /// `https://example.com/feed/{channel}/{target}.json`.
    pub endpoint: String,
    /// Subscribed release channel.
    pub channel: Channel,
    /// Currently running semantic version.
    pub current_version: Version,
    /// Target path swapped on self-contained updates: the running executable
    /// (`Exe`/`AppImage`), the `.app` bundle directory (`App`), or the bundle
    /// directory (`Archive`).
    pub executable: PathBuf,
    /// Optional Sparkle public key (`SUPublicEDKey`) for macOS appcasts.
    pub sparkle_public_key: Option<String>,
    /// Per-user folder keeping the last confirmed OS installer for rollback.
    pub installer_cache: Option<PathBuf>,
    /// Optional stable per-install identifier for deterministic staged rollouts.
    pub install_id: Option<String>,
    /// Whether to skip self-updates and report [`CheckOutcome::ManagedBySystem`]
    /// when `executable` lives under a system package manager path.
    pub respect_system_packages: bool,
    /// When `true`, enforces `expires_at` against the system clock (or a custom clock).
    pub enforce_expiry: bool,
    /// Optional override for the current UTC Unix timestamp (for deterministic tests).
    pub now_unix_secs: Option<u64>,
    /// Local emergency revocation list (in addition to feed-level revocations).
    pub revoked_versions: Vec<Version>,
    /// Optional runtime policy. None preserves channel-based selection.
    pub policy: Option<crate::policy::UpdatePolicy>,
    /// Periodic check interval; None disables automatic scheduling.
    pub check_interval_secs: Option<u64>,
    /// Optional per-user file preserving scheduled checks, backoff and snooze.
    /// Use a distinct path for each application/channel. None keeps state in memory.
    pub schedule_state_path: Option<PathBuf>,
    /// Delay after dismissing an optional update, in seconds.
    pub snooze_secs: u64,
    /// Historical release descriptors used to plan multi-hop delta downloads.
    /// Every hop and rebuilt artifact is verified against the normal trusted keys.
    pub delta_history: Vec<Release>,
}

impl UpdaterConfig {
    /// Creates a minimal configuration with safe defaults (`respect_system_packages = true`,
    /// `enforce_expiry = true`).
    pub fn new(
        public_keys: Vec<String>,
        endpoint: impl Into<String>,
        channel: Channel,
        current_version: Version,
        executable: impl Into<PathBuf>,
    ) -> Self {
        Self {
            public_keys,
            endpoint: endpoint.into(),
            channel,
            current_version,
            executable: executable.into(),
            sparkle_public_key: None,
            installer_cache: None,
            install_id: None,
            respect_system_packages: true,
            enforce_expiry: true,
            now_unix_secs: None,
            revoked_versions: Vec::new(),
            policy: None,
            check_interval_secs: None,
            schedule_state_path: None,
            snooze_secs: 3600,
            delta_history: Vec::new(),
        }
    }
}

/// Returns the `.app` bundle containing `exe` (`X.app/Contents/MacOS/x` → `X.app`), if any.
pub fn app_bundle_of(exe: &Path) -> Option<PathBuf> {
    exe.ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .map(PathBuf::from)
}

/// Target identifier matching cargo-packager (`windows-x86_64`, `linux-aarch64`, `macos-aarch64`).
pub fn current_target() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// Substitutes `{channel}` and `{target}` into `endpoint`.
pub fn feed_url(endpoint: &str, channel: Channel, target: &str) -> String {
    endpoint
        .replace("{channel}", channel.as_str())
        .replace("{target}", target)
}

/// Errors produced by [`Updater`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum UpdateError {
    /// Network request failed or timed out.
    #[error("could not reach the update server at {url}: {message}")]
    Network {
        /// URL that failed.
        url: String,
        /// Underlying transport error message.
        message: String,
    },
    /// Feed parsing or validation failed.
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    /// Cryptographic or hash verification failed.
    #[error(transparent)]
    Verify(#[from] VerifyError),
    /// Slot swap or state tracking failed.
    #[error(transparent)]
    Slots(#[from] SlotError),
    /// Installer command construction failed.
    #[error(transparent)]
    Install(#[from] InstallError),
    /// Saving or reading a local update file failed.
    #[error("could not access update file {path}: {message}")]
    Save {
        /// File path.
        path: PathBuf,
        /// Underlying IO error text.
        message: String,
    },
    /// External installer exited unsuccessfully.
    #[error("the installer exited with {0}; the current version is unchanged")]
    InstallerFailed(String),
    /// Offline or manual install rejected because version is revoked, yanked, expired, or not newer.
    #[error("refusing update: {0}")]
    Rejected(String),
}

/// Transport abstraction for feeds and artifacts.
///
/// `Ok(None)` means the server returned no release for this URL (HTTP 204 or 404).
pub trait Fetch {
    /// Fetches an entire resource up to `max_bytes`.
    fn fetch(&self, url: &str, max_bytes: u64) -> Result<Option<Vec<u8>>, UpdateError>;

    /// Downloads `url` into `dest`, optionally resuming if `dest` already holds a
    /// partial prefix, and reporting progress to `on_progress`.
    ///
    /// The default implementation delegates to [`Fetch::fetch`], writes `dest`,
    /// and emits a single final progress notification. HTTP implementations
    /// override this to stream chunks and send `Range: bytes=<offset>-`.
    fn fetch_resumable(
        &self,
        url: &str,
        dest: &Path,
        max_bytes: u64,
        on_progress: &dyn Fn(DownloadProgress),
    ) -> Result<Option<Vec<u8>>, UpdateError> {
        let Some(bytes) = self.fetch(url, max_bytes)? else {
            return Ok(None);
        };
        let len = bytes.len() as u64;
        on_progress(DownloadProgress {
            downloaded_bytes: len,
            total_bytes: Some(len),
        });
        let _ = fs::remove_file(dest);
        Ok(Some(bytes))
    }
    /// Download with an optional rate cap. Transports must override this method
    /// to support limits; unsupported limits fail instead of being silently ignored.
    fn fetch_resumable_limited(
        &self,
        url: &str,
        dest: &Path,
        max_bytes: u64,
        limit_bps: Option<u64>,
        on_progress: &dyn Fn(DownloadProgress),
    ) -> Result<Option<Vec<u8>>, UpdateError> {
        if limit_bps.is_some() {
            return Err(UpdateError::Rejected(
                "transport does not support bandwidth limits".into(),
            ));
        }
        self.fetch_resumable(url, dest, max_bytes, on_progress)
    }
}

/// Outcome of [`Updater::check`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    /// Already running the latest eligible version.
    UpToDate,
    /// A newer signed release is available to install.
    Available(Release),
    /// A newer release exists, but the current version is below `min_version`.
    ReinstallRequired(Release),
    /// A newer release exists, but this executable is managed by an OS package manager.
    ManagedBySystem {
        /// Latest eligible release.
        release: Release,
        /// Detected package manager identifier (e.g. `"nix"`, `"snap"`, `"homebrew"`).
        manager: &'static str,
    },
}

/// Outcome of [`Updater::install`] / [`Updater::install_with_progress`] / [`Updater::install_offline`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Installed {
    /// Executable or bundle swapped in place; relaunch and call `confirm_healthy`.
    Swapped,
    /// External installer completed; restart the app.
    InstallerFinished,
    /// Windows installer spawned to run after app exits; exit cleanly now.
    InstallerStarted,
}

/// Coordinates startup rollback checks, feed checks, verified downloads (with
/// resumable transfers and optional delta patching), offline installs, and swaps.
pub struct Updater<F: Fetch> {
    /// Active configuration.
    pub config: UpdaterConfig,
    fetch: F,
}

impl<F: Fetch> Updater<F> {
    /// Creates a new updater with the given config and transport.
    pub fn new(config: UpdaterConfig, fetch: F) -> Self {
        Self { config, fetch }
    }

    fn kept(&self) -> Option<KeptInstallers> {
        self.config.installer_cache.clone().map(KeptInstallers::new)
    }

    fn now_unix_secs(&self) -> Option<u64> {
        if !self.config.enforce_expiry {
            return None;
        }
        self.config.now_unix_secs.or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()
                .map(|d| d.as_secs())
        })
    }

    /// Call on every startup before opening windows. Repairs interrupted swaps
    /// and rolls back any unconfirmed crashing version.
    pub fn on_startup(&self) -> Result<Startup, UpdateError> {
        let startup = self.slots().on_startup()?;
        let Some(kept) = self.kept() else {
            return Ok(startup);
        };
        if startup != Startup::Normal {
            return Ok(startup);
        }
        Ok(match kept.on_startup(&self.config.current_version)? {
            KeptStartup::Normal => Startup::Normal,
            KeptStartup::AwaitingConfirmation(v) => Startup::AwaitingConfirmation(v),
            KeptStartup::RollbackUnavailable { bad, previous } => {
                Startup::RollbackUnavailable { bad, previous }
            }
            KeptStartup::RollBack { bad, release } => {
                let path = kept.installer_path(&release);
                let bytes = fs::read(&path).map_err(|e| save_err(&path, e))?;
                verify_artifact_with_any(&self.config.public_keys, &release, &bytes)?;
                let mut command = rollback_command(release.format, &path)?;
                if crate::install::runs_after_app_exits(release.format) {
                    crate::install::spawn_after_exit(&command)
                        .map_err(|e| UpdateError::InstallerFailed(e.to_string()))?;
                    Startup::RollbackStarted {
                        bad,
                        restored: release.version,
                    }
                } else {
                    let status = command
                        .status()
                        .map_err(|e| UpdateError::InstallerFailed(e.to_string()))?;
                    if !status.success() {
                        return Err(UpdateError::InstallerFailed(status.to_string()));
                    }
                    Startup::RolledBack {
                        bad,
                        restored: release.version,
                    }
                }
            }
        })
    }

    /// Confirms the running build is healthy. Call once the first visible frame
    /// renders. A pending update is only confirmed when
    /// [`UpdaterConfig::current_version`] is the version it installed.
    pub fn confirm_healthy(&self) -> Result<(), UpdateError> {
        let running = &self.config.current_version;
        self.slots().confirm_version_healthy(running)?;
        if let Some(kept) = self.kept() {
            kept.confirm_version_healthy(running)?;
        }
        Ok(())
    }

    /// Returns the slot manager for `config.executable`.
    pub fn slots(&self) -> Slots {
        Slots::new(&self.config.executable)
    }

    /// Checks the subscribed channel (and every more conservative channel) for updates.
    pub fn check(&self) -> Result<CheckOutcome, UpdateError> {
        self.check_with_options(false)
    }

    /// Like [`Updater::check`], optionally bypassing staged rollout percentages
    /// when `ignore_rollout` is `true` (for example on manual "Check now" clicks).
    pub fn check_with_options(&self, ignore_rollout: bool) -> Result<CheckOutcome, UpdateError> {
        let target = current_target();
        let mut releases = Vec::new();
        for channel in Channel::ALL
            .into_iter()
            .filter(|c| *c <= self.config.channel)
        {
            let url = feed_url(&self.config.endpoint, channel, &target);
            if let Some(bytes) = self.fetch.fetch(&url, MAX_FEED_BYTES)? {
                let text = String::from_utf8_lossy(&bytes);
                if text.trim_start().starts_with('<') {
                    releases.extend(crate::appcast::parse_appcast(&text)?);
                    break;
                }
                releases.push(parse_release(&text, channel)?);
            }
        }
        // Preserve revocations from disallowed feeds when filtering candidates.
        let feed_revocations: Vec<_> = releases
            .iter()
            .flat_map(|release| release.revoked_versions.iter().cloned())
            .collect();
        if let Some(policy) = &self.config.policy {
            releases.retain(|release| policy.allows_version(&release.version));
        }
        let mut blocked = self.slots().state()?.blocked;
        blocked.extend(feed_revocations);
        if let Some(kept) = self.kept() {
            blocked.extend(kept.state()?.blocked);
        }
        let opts = DecideOptions {
            now_unix_secs: self.now_unix_secs(),
            install_id: self.config.install_id.as_deref(),
            ignore_rollout: ignore_rollout || self.update_required(),
            revoked: &self.config.revoked_versions,
        };
        let decision = decide_with_options(
            &self.config.current_version,
            self.config.channel,
            &releases,
            &blocked,
            &opts,
        );
        Ok(match decision {
            Decision::UpToDate => CheckOutcome::UpToDate,
            Decision::ReinstallRequired(r) => CheckOutcome::ReinstallRequired(r.clone()),
            Decision::Update(r) => {
                if self.config.respect_system_packages {
                    if let InstallOrigin::SystemManaged(manager) =
                        InstallOrigin::detect(&self.config.executable)
                    {
                        return Ok(CheckOutcome::ManagedBySystem {
                            release: r.clone(),
                            manager,
                        });
                    }
                }
                CheckOutcome::Available(r.clone())
            }
        })
    }

    /// Downloads (using a verified delta patch when available, with automatic full
    /// fallback), verifies, and installs `release`.
    pub fn install(&self, release: &Release) -> Result<Installed, UpdateError> {
        self.install_with_progress(release, &|_| {})
    }

    /// Like [`Updater::install`], reporting download progress to `on_progress`.
    pub fn install_with_progress(
        &self,
        release: &Release,
        on_progress: &dyn Fn(DownloadProgress),
    ) -> Result<Installed, UpdateError> {
        self.check_release_allowed(release)?;

        let bytes = match self.try_delta(release, on_progress) {
            Some(rebuilt) => rebuilt,
            None => {
                let part = self.slots().partial_path();
                let downloaded = self
                    .fetch
                    .fetch_resumable_limited(
                        &release.url,
                        &part,
                        MAX_ARTIFACT_BYTES,
                        self.config
                            .policy
                            .as_ref()
                            .and_then(|policy| policy.bandwidth_limit_bps),
                        on_progress,
                    )?
                    .ok_or_else(|| UpdateError::Network {
                        url: release.url.clone(),
                        message: "the server says the file does not exist".into(),
                    })?;
                let _ = fs::remove_file(&part);
                downloaded
            }
        };

        self.verify_and_apply(release, &bytes)
    }

    /// Installs an **offline** signed update from a local artifact file and
    /// release descriptor, enforcing the exact same cryptographic verification,
    /// version/channel binding, expiry, and revocation checks as online updates.
    pub fn install_offline(
        &self,
        release: &Release,
        artifact_path: &Path,
    ) -> Result<Installed, UpdateError> {
        self.check_release_allowed(release)?;
        let meta = fs::metadata(artifact_path).map_err(|e| save_err(artifact_path, e))?;
        if meta.len() > MAX_ARTIFACT_BYTES {
            return Err(UpdateError::Rejected(format!(
                "offline artifact exceeds {MAX_ARTIFACT_BYTES} byte limit"
            )));
        }
        let bytes = fs::read(artifact_path).map_err(|e| save_err(artifact_path, e))?;
        self.verify_and_apply(release, &bytes)
    }

    /// Whether application features should remain blocked until an update succeeds.
    /// Hosts must use this signal to gate their own workflows; the updater never exits
    /// or installs without an explicit application action.
    pub fn update_required(&self) -> bool {
        self.config
            .policy
            .as_ref()
            .is_some_and(|policy| policy.is_mandatory_for(&self.config.current_version))
    }

    fn check_release_allowed(&self, release: &Release) -> Result<(), UpdateError> {
        if self
            .config
            .policy
            .as_ref()
            .is_some_and(|policy| !policy.allows_version(&release.version))
        {
            return Err(UpdateError::Rejected(
                "prerelease updates are disabled by policy".into(),
            ));
        }
        if release.version <= self.config.current_version {
            return Err(UpdateError::Rejected(format!(
                "version {} is not newer than current {}",
                release.version, self.config.current_version
            )));
        }
        if release.yanked
            || self.config.revoked_versions.contains(&release.version)
            || release.revoked_versions.contains(&release.version)
        {
            return Err(UpdateError::Rejected(format!(
                "version {} has been revoked",
                release.version
            )));
        }
        if let (Some(now), Some(exp)) = (self.now_unix_secs(), release.expires_unix_secs()?) {
            if now > exp {
                return Err(UpdateError::Rejected(format!(
                    "feed for version {} expired at {}",
                    release.version,
                    release.expires_at.as_deref().unwrap_or_default()
                )));
            }
        }
        Ok(())
    }

    #[cfg(feature = "delta")]
    fn try_delta(
        &self,
        release: &Release,
        on_progress: &dyn Fn(DownloadProgress),
    ) -> Option<Vec<u8>> {
        if !matches!(release.format, Format::Exe | Format::AppImage) {
            return None;
        }
        let mut releases: Vec<&Release> = self
            .config
            .delta_history
            .iter()
            .filter(|candidate| {
                candidate.version < release.version
                    && candidate.channel <= self.config.channel
                    && candidate.format == release.format
            })
            .collect();
        releases.push(release);
        let mut patches = Vec::new();
        let mut owners = Vec::new();
        let mut edges = Vec::new();
        for owner in releases {
            // Apply expiry, revocation and policy checks to intermediate versions too.
            if release.revoked_versions.contains(&owner.version)
                || self.check_release_allowed(owner).is_err()
            {
                continue;
            }
            for patch in &owner.deltas {
                edges.push((
                    patch.from_version.clone(),
                    owner.version.clone(),
                    patches.len(),
                ));
                patches.push(patch.clone());
                owners.push(owner);
            }
        }
        let chain = crate::recovery::plan_delta_chain(
            &patches,
            &self.config.current_version,
            &edges,
            &release.version,
            None,
        );
        // Old feeds need not supply sizes; retain the direct-patch path.
        let chain = chain.or_else(|| {
            patches
                .iter()
                .zip(&owners)
                .find(|(patch, owner)| {
                    patch.from_version == self.config.current_version
                        && owner.version == release.version
                })
                .map(|(patch, _)| vec![patch])
        })?;
        let mut rebuilt = fs::read(&self.config.executable).ok()?;
        for patch in chain {
            let index = patches
                .iter()
                .position(|candidate| std::ptr::eq(candidate, patch))?;
            let owner = owners[index];
            if sha256_hex(&rebuilt) != patch.from_sha256 {
                return None;
            }
            let part = self.slots().patch_partial_path();
            // A partial file belongs to one URL; never resume another hop's prefix.
            if part.exists() {
                fs::remove_file(&part).ok()?;
            }
            let result = self.fetch.fetch_resumable_limited(
                &patch.url,
                &part,
                MAX_ARTIFACT_BYTES,
                self.config
                    .policy
                    .as_ref()
                    .and_then(|policy| policy.bandwidth_limit_bps),
                on_progress,
            );
            if part.exists() {
                fs::remove_file(&part).ok()?;
            }
            let bytes = result.ok()??;
            crate::verify::verify_delta_with_any(&self.config.public_keys, owner, patch, &bytes)
                .ok()?;
            rebuilt = crate::delta::apply_patch(&rebuilt, &bytes, MAX_ARTIFACT_BYTES).ok()?;
            verify_sha256(&rebuilt, &patch.target_sha256).ok()?;
            verify_artifact_with_any(&self.config.public_keys, owner, &rebuilt).ok()?;
        }
        verify_artifact_with_any(&self.config.public_keys, release, &rebuilt).ok()?;
        Some(rebuilt)
    }

    #[cfg(not(feature = "delta"))]
    fn try_delta(
        &self,
        _release: &Release,
        _on_progress: &dyn Fn(DownloadProgress),
    ) -> Option<Vec<u8>> {
        None
    }

    fn verify_and_apply(&self, release: &Release, bytes: &[u8]) -> Result<Installed, UpdateError> {
        if release.format == Format::App {
            let key = self
                .config
                .sparkle_public_key
                .as_deref()
                .ok_or(VerifyError::NoSparkleKey)?;
            crate::appcast::verify_ed_signature(key, &release.signature, bytes)?;
        } else {
            verify_artifact_with_any(&self.config.public_keys, release, bytes)?;
        }

        match release.format {
            Format::App => {
                let slots = self.slots();
                let staged = slots.staging_path();
                let app = extract_app(bytes, &staged)?;
                check_bundle_version(&app, &release.version)?;
                let swap = slots.swap_in(&app, &release.version, &self.config.current_version);
                let _ = fs::remove_dir_all(&staged);
                swap?;
                Ok(Installed::Swapped)
            }
            Format::Archive => {
                let slots = self.slots();
                let staged = slots.staging_path();
                extract_and_verify_archive(bytes, &staged, &release.version)?;
                let swap = slots.swap_in(&staged, &release.version, &self.config.current_version);
                if swap.is_err() {
                    let _ = fs::remove_dir_all(&staged);
                }
                swap?;
                Ok(Installed::Swapped)
            }
            Format::Exe | Format::AppImage => {
                let slots = self.slots();
                let staged = slots.staging_path();
                write_atomic(&staged, bytes).map_err(|e| save_err(&staged, e))?;
                #[cfg(unix)]
                make_executable(&staged)?;
                slots.swap_in(&staged, &release.version, &self.config.current_version)?;
                Ok(Installed::Swapped)
            }
            format => {
                let kept = self.kept();
                let path = match &kept {
                    Some(kept) => kept.prepare(release, bytes, &self.config.current_version)?,
                    None => {
                        let dir = std::env::temp_dir().join("irui-autoupdate");
                        fs::create_dir_all(&dir).map_err(|e| save_err(&dir, e))?;
                        let path = dir.join(release.file_name());
                        write_atomic(&path, bytes).map_err(|e| save_err(&path, e))?;
                        path
                    }
                };
                let mut command = installer_command(format, &path)?;
                let result = if crate::install::runs_after_app_exits(format) {
                    crate::install::spawn_after_exit(&command)
                        .map(|()| Installed::InstallerStarted)
                        .map_err(|e| UpdateError::InstallerFailed(e.to_string()))
                } else {
                    match command.status() {
                        Ok(s) if s.success() => Ok(Installed::InstallerFinished),
                        Ok(s) => Err(UpdateError::InstallerFailed(s.to_string())),
                        Err(e) => Err(UpdateError::InstallerFailed(e.to_string())),
                    }
                };
                if result.is_err() {
                    if let Some(kept) = &kept {
                        let _ = kept.abandon();
                    }
                }
                result
            }
        }
    }
}

fn extract_app(bytes: &[u8], dir: &Path) -> Result<PathBuf, UpdateError> {
    let _ = fs::remove_dir_all(dir);
    fs::create_dir_all(dir).map_err(|e| save_err(dir, e))?;
    tar::Archive::new(flate2::read::GzDecoder::new(bytes))
        .unpack(dir)
        .map_err(|e| save_err(dir, e))?;
    let apps: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| save_err(dir, e))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "app") && p.is_dir())
        .collect();
    match apps.as_slice() {
        [app] => Ok(app.clone()),
        _ => Err(VerifyError::BundleLayout.into()),
    }
}

fn validate_relative_path(raw: &str) -> Result<PathBuf, VerifyError> {
    let p = Path::new(raw);
    if raw.is_empty() || p.is_absolute() {
        return Err(VerifyError::ArchiveManifest(format!(
            "invalid path {raw:?}"
        )));
    }
    let mut clean = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => clean.push(seg),
            _ => {
                return Err(VerifyError::ArchiveManifest(format!(
                    "disallowed path component in {raw:?}"
                )));
            }
        }
    }
    Ok(clean)
}

/// Unpacks a verified multi-file `.tar.gz` bundle into `dir`, reads
/// `irui-archive-manifest.json`, checks its version, and verifies every listed
/// file's SHA-256 digest before the directory is swapped into place.
fn extract_and_verify_archive(
    bytes: &[u8],
    dir: &Path,
    expected_version: &Version,
) -> Result<(), UpdateError> {
    let _ = fs::remove_dir_all(dir);
    fs::create_dir_all(dir).map_err(|e| save_err(dir, e))?;
    tar::Archive::new(flate2::read::GzDecoder::new(bytes))
        .unpack(dir)
        .map_err(|e| save_err(dir, e))?;
    let manifest_path = dir.join("irui-archive-manifest.json");
    let raw = fs::read_to_string(&manifest_path).map_err(|_| {
        VerifyError::ArchiveManifest("missing irui-archive-manifest.json".to_owned())
    })?;
    let manifest: ArchiveManifest = serde_json::from_str(&raw)
        .map_err(|e| VerifyError::ArchiveManifest(format!("malformed manifest: {e}")))?;
    if &manifest.version != expected_version {
        return Err(VerifyError::BundleVersion {
            expected: expected_version.to_string(),
            found: Some(manifest.version.to_string()),
        }
        .into());
    }
    let entry_rel = validate_relative_path(&manifest.entrypoint)?;
    let entry_path = dir.join(&entry_rel);
    if !entry_path.is_file() {
        return Err(VerifyError::ArchiveManifest(format!(
            "entrypoint {:?} is missing from archive",
            manifest.entrypoint
        ))
        .into());
    }
    for file in &manifest.files {
        let rel = validate_relative_path(&file.path)?;
        let full = dir.join(&rel);
        let content = fs::read(&full).map_err(|_| {
            VerifyError::ArchiveManifest(format!("listed file {:?} is missing", file.path))
        })?;
        verify_sha256(&content, &file.sha256)?;
    }
    #[cfg(unix)]
    make_executable(&entry_path)?;
    Ok(())
}

fn check_bundle_version(app: &Path, expected: &Version) -> Result<(), UpdateError> {
    let plist = fs::read_to_string(app.join("Contents").join("Info.plist")).unwrap_or_default();
    let found = crate::appcast::bundle_short_version(&plist);
    if found.as_deref() == Some(expected.to_string().as_str()) {
        Ok(())
    } else {
        Err(VerifyError::BundleVersion {
            expected: expected.to_string(),
            found,
        }
        .into())
    }
}

fn save_err(path: &Path, e: std::io::Error) -> UpdateError {
    UpdateError::Save {
        path: path.to_path_buf(),
        message: e.to_string(),
    }
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<(), UpdateError> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(|e| save_err(path, e))
}

/// Configuration for [`HttpFetch`].
#[cfg(feature = "http")]
#[derive(Debug, Clone)]
pub struct HttpFetchConfig {
    /// Global request timeout before adding bandwidth pacing time. Defaults to
    /// 300 seconds. Capped downloads add enough time to pace the maximum
    /// allowed bytes at the configured rate. Connection, response headers and
    /// individual transport reads still use this timeout as their limit.
    pub timeout: std::time::Duration,
    /// Extra HTTP headers sent only to `header_origin`.
    pub headers: Vec<(String, String)>,
    /// HTTPS origin allowed to receive `headers`, e.g. `https://updates.example`.
    /// Required when headers are configured. Requests carrying headers do not follow redirects.
    pub header_origin: Option<String>,
    /// Optional HTTP/HTTPS proxy URL (for example `http://proxy.internal:8080`).
    pub proxy: Option<String>,
}

#[cfg(feature = "http")]
impl Default for HttpFetchConfig {
    fn default() -> Self {
        Self {
            timeout: std::time::Duration::from_secs(300),
            headers: Vec::new(),
            header_origin: None,
            proxy: None,
        }
    }
}

/// HTTPS transport with timeouts, size caps, progress callbacks, and HTTP `Range`
/// resumable downloads (feature `http`).
#[cfg(feature = "http")]
pub struct HttpFetch {
    agent: ureq::Agent,
    timeout: std::time::Duration,
    headers: Vec<(String, String)>,
    header_origin: Option<(String, u16)>,
}

#[cfg(feature = "http")]
fn https_origin(uri: &ureq::http::Uri) -> Option<(String, u16)> {
    let authority = uri.authority()?;
    if uri.scheme_str() != Some("https") || authority.as_str().contains('@') {
        return None;
    }
    let host = authority.host();
    let port = match &authority.as_str()[host.len()..] {
        "" => 443,
        suffix => suffix.strip_prefix(':')?.parse().ok()?,
    };
    Some((host.to_ascii_lowercase(), port))
}

#[cfg(feature = "http")]
impl HttpFetch {
    /// Builds an [`HttpFetch`] from `config`, validating the proxy and the
    /// required HTTPS origin for custom headers.
    pub fn with_config(config: HttpFetchConfig) -> Result<Self, UpdateError> {
        let tls = ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::NativeTls)
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build();
        let mut builder = ureq::Agent::config_builder()
            .https_only(true)
            .tls_config(tls)
            .timeout_global(Some(config.timeout))
            .http_status_as_error(false);
        if let Some(ref proxy_url) = config.proxy {
            let proxy = ureq::Proxy::new(proxy_url).map_err(|_| UpdateError::Network {
                url: "<proxy>".into(),
                message: "invalid proxy URL".into(),
            })?;
            builder = builder.proxy(Some(proxy));
        }
        let header_origin = if config.headers.is_empty() {
            None
        } else {
            let origin = config.header_origin.as_deref().unwrap_or_default();
            Some(
                origin
                    .parse::<ureq::http::Uri>()
                    .ok()
                    .filter(|uri| uri.path() == "/" && uri.query().is_none())
                    .and_then(|uri| https_origin(&uri))
                    .ok_or_else(|| UpdateError::Network {
                        url: "<header origin>".into(),
                        message: "custom headers require an explicit HTTPS origin".into(),
                    })?,
            )
        };
        Ok(Self {
            agent: builder.build().new_agent(),
            timeout: config.timeout,
            headers: config.headers,
            header_origin,
        })
    }

    fn request(&self, url: &str) -> ureq::RequestBuilder<ureq::typestate::WithoutBody> {
        let mut req = self.agent.get(url);
        if self.header_origin.is_some()
            && url.parse().ok().and_then(|uri| https_origin(&uri)) == self.header_origin
        {
            // Custom header names may carry credentials too; redirect handling
            // cannot safely assume only Authorization needs to be stripped.
            req = req.config().max_redirects(0).build();
            for (name, value) in &self.headers {
                req = req.header(name.as_str(), value.as_str());
            }
        }
        req
    }
}

#[cfg(feature = "http")]
impl Default for HttpFetch {
    fn default() -> Self {
        Self::with_config(HttpFetchConfig::default()).expect("default HttpFetchConfig is valid")
    }
}

#[cfg(feature = "http")]
fn content_range_starts_at(header: &str, expected_start: u64) -> bool {
    let Some(rest) = header.trim().strip_prefix("bytes ") else {
        return false;
    };
    let Some((range_part, _total)) = rest.split_once('/') else {
        return false;
    };
    let Some((start, _end)) = range_part.split_once('-') else {
        return false;
    };
    start.trim().parse::<u64>().ok() == Some(expected_start)
}

#[cfg(feature = "http")]
impl Fetch for HttpFetch {
    fn fetch(&self, url: &str, max_bytes: u64) -> Result<Option<Vec<u8>>, UpdateError> {
        let network = |message: String| UpdateError::Network {
            url: url.to_owned(),
            message,
        };
        let mut response = self
            .request(url)
            .call()
            .map_err(|e| network(e.to_string()))?;
        match response.status().as_u16() {
            204 | 404 => return Ok(None),
            200 => {}
            other => return Err(network(format!("HTTP status {other}"))),
        }
        response
            .body_mut()
            .with_config()
            .limit(max_bytes)
            .read_to_vec()
            .map(Some)
            .map_err(|e| network(e.to_string()))
    }

    fn fetch_resumable(
        &self,
        url: &str,
        dest: &Path,
        max_bytes: u64,
        on_progress: &dyn Fn(DownloadProgress),
    ) -> Result<Option<Vec<u8>>, UpdateError> {
        self.fetch_resumable_limited(url, dest, max_bytes, None, on_progress)
    }

    fn fetch_resumable_limited(
        &self,
        url: &str,
        dest: &Path,
        max_bytes: u64,
        limit_bps: Option<u64>,
        on_progress: &dyn Fn(DownloadProgress),
    ) -> Result<Option<Vec<u8>>, UpdateError> {
        if limit_bps == Some(0) {
            return Err(UpdateError::Rejected(
                "bandwidth limit must be positive".into(),
            ));
        }
        let network = |message: String| UpdateError::Network {
            url: url.to_owned(),
            message,
        };
        let existing_len = fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
        let request = || {
            let req = self.request(url);
            match limit_bps {
                Some(rate) => {
                    // ureq counts time between body reads against the global deadline.
                    // Budget for a full transfer even when a Range request is ignored.
                    let pacing = std::time::Duration::from_secs(max_bytes.div_ceil(rate));
                    req.config()
                        .timeout_global(Some(self.timeout.saturating_add(pacing)))
                        .timeout_connect(Some(self.timeout))
                        .timeout_recv_response(Some(self.timeout))
                        .timeout_per_read(Some(self.timeout))
                        .build()
                }
                None => req,
            }
        };
        let mut req = request();
        if existing_len > 0 && existing_len < max_bytes {
            req = req.header("Range", &format!("bytes={existing_len}-"));
        }
        let mut response = req.call().map_err(|e| network(e.to_string()))?;
        let status = response.status().as_u16();
        let (mut downloaded, resuming) = match status {
            204 | 404 => return Ok(None),
            206 if existing_len > 0 => {
                let valid_range = response
                    .headers()
                    .get("content-range")
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|cr| content_range_starts_at(cr, existing_len));
                if valid_range {
                    (existing_len, true)
                } else {
                    // Server returned an unexpected Content-Range; restart cleanly from byte 0.
                    let _ = fs::remove_file(dest);
                    response = request().call().map_err(|e| network(e.to_string()))?;
                    match response.status().as_u16() {
                        204 | 404 => return Ok(None),
                        200 => (0u64, false),
                        other => return Err(network(format!("HTTP status {other}"))),
                    }
                }
            }
            200 => (0u64, false),
            416 => {
                // Stale partial file; restart from byte 0.
                let _ = fs::remove_file(dest);
                response = request().call().map_err(|e| network(e.to_string()))?;
                match response.status().as_u16() {
                    204 | 404 => return Ok(None),
                    200 => (0u64, false),
                    other => return Err(network(format!("HTTP status {other}"))),
                }
            }
            other => return Err(network(format!("HTTP status {other}"))),
        };
        let content_len = response
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok());
        let total_bytes = content_len.map(|c| if resuming { downloaded + c } else { c });

        let mut file = if resuming {
            fs::OpenOptions::new()
                .append(true)
                .open(dest)
                .map_err(|e| save_err(dest, e))?
        } else {
            if let Some(parent) = dest.parent() {
                let _ = fs::create_dir_all(parent);
            }
            fs::File::create(dest).map_err(|e| save_err(dest, e))?
        };

        let started = std::time::Instant::now();
        let resumed_bytes = downloaded;
        let mut reader = response.body_mut().as_reader();
        let mut buf = [0u8; 32 * 1024];
        loop {
            let chunk_size = limit_bps.map_or(buf.len(), |rate| {
                (rate / 10).clamp(1, buf.len() as u64) as usize
            });
            let n = reader
                .read(&mut buf[..chunk_size])
                .map_err(|e| network(e.to_string()))?;
            if n == 0 {
                break;
            }
            downloaded = downloaded.saturating_add(n as u64);
            if downloaded > max_bytes {
                let _ = fs::remove_file(dest);
                return Err(network(format!(
                    "download exceeded {max_bytes} byte safety limit"
                )));
            }
            file.write_all(&buf[..n]).map_err(|e| save_err(dest, e))?;
            if let Some(rate) = limit_bps {
                let budget = std::time::Duration::from_secs_f64(
                    (downloaded - resumed_bytes) as f64 / rate as f64,
                );
                if let Some(wait) = budget.checked_sub(started.elapsed()) {
                    std::thread::sleep(wait);
                }
            }
            on_progress(DownloadProgress {
                downloaded_bytes: downloaded,
                total_bytes,
            });
        }
        file.sync_all().map_err(|e| save_err(dest, e))?;
        drop(file);
        let bytes = fs::read(dest).map_err(|e| save_err(dest, e))?;
        Ok(Some(bytes))
    }
}

#[cfg(all(test, feature = "http"))]
mod http_tests {
    use super::*;

    #[test]
    fn validates_content_range_and_http_fetch_config() {
        assert!(content_range_starts_at("bytes 1024-2047/4096", 1024));
        assert!(!content_range_starts_at("bytes 0-2047/4096", 1024));
        assert!(!content_range_starts_at("items 1024-2047/4096", 1024));
        assert!(!content_range_starts_at("bytes */4096", 1024));

        let ok = HttpFetch::with_config(HttpFetchConfig {
            timeout: std::time::Duration::from_secs(15),
            headers: vec![("User-Agent".into(), "irui-test/1.0".into())],
            header_origin: Some("https://updates.example".into()),
            proxy: None,
        })
        .unwrap();
        assert!(ok
            .request("https://UPDATES.example:443/feed")
            .headers_ref()
            .unwrap()
            .contains_key("user-agent"));
        for url in [
            "https://cdn.example/artifact",
            "https://updates.example:444/feed",
        ] {
            assert!(!ok
                .request(url)
                .headers_ref()
                .unwrap()
                .contains_key("user-agent"));
        }
        assert!(HttpFetch::with_config(HttpFetchConfig {
            headers: vec![("Authorization".into(), "fixture".into())],
            ..HttpFetchConfig::default()
        })
        .is_err());

        let bad_proxy = HttpFetch::with_config(HttpFetchConfig {
            proxy: Some("https://fixture-user:fixture-secret@bad host:80".into()),
            ..HttpFetchConfig::default()
        });
        let Err(error) = bad_proxy else {
            panic!("malformed proxy accepted")
        };
        assert!(error.to_string().contains("<proxy>"));
        assert!(!error.to_string().contains("fixture-secret"));
    }
    #[test]
    fn capped_downloads_time_out_on_stalled_headers_and_body() {
        use std::io::{Read, Write};
        use std::time::Duration;

        for stall_body in [false, true] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let (release, wait_for_release) = std::sync::mpsc::channel();
            let server = std::thread::spawn(move || {
                let (mut connection, _) = listener.accept().unwrap();
                connection
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                assert!(connection.read(&mut [0; 4096]).unwrap() > 0);
                if stall_body {
                    connection
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\na")
                        .unwrap();
                }
                if wait_for_release
                    .recv_timeout(Duration::from_secs(3))
                    .is_err()
                {
                    // Without the phase timeout, allow the paced download to succeed.
                    let tail: &[u8] = if stall_body {
                        b"b"
                    } else {
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nab"
                    };
                    let _ = connection.write_all(tail);
                }
            });
            let fetch = HttpFetch {
                timeout: Duration::from_millis(500),
                // Loopback fixture only; the production transport remains HTTPS-only.
                agent: ureq::Agent::config_builder()
                    .https_only(false)
                    .build()
                    .new_agent(),
                ..HttpFetch::default()
            };
            let directory = tempfile::tempdir().unwrap();
            let result = fetch.fetch_resumable_limited(
                &format!("http://{address}/artifact"),
                &directory.path().join("part"),
                8192,
                Some(1024),
                &|_| {},
            );
            let _ = release.send(());
            server.join().unwrap();
            assert!(matches!(result, Err(UpdateError::Network { message, .. })
                if message.to_lowercase().contains("timeout")));
        }
    }

    #[cfg(feature = "http")]
    #[test]
    fn http_download_obeys_rate_cap_and_reports_streaming_progress() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut connection, _) = listener.accept().unwrap();
            connection
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let mut request = [0; 4096];
            assert!(connection.read(&mut request).unwrap() > 0);
            connection
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 200\r\nConnection: close\r\n\r\n")
                .unwrap();
            connection.write_all(&[42; 200]).unwrap();
        });
        let directory = tempfile::tempdir().unwrap();
        let samples = std::cell::RefCell::new(Vec::new());
        let start = std::time::Instant::now();
        // Only this loopback fixture permits HTTP; production remains HTTPS-only.
        let fetch = HttpFetch {
            agent: ureq::Agent::config_builder()
                .https_only(false)
                .build()
                .new_agent(),
            ..HttpFetch::default()
        };
        let bytes = fetch
            .fetch_resumable_limited(
                &format!("http://{address}/artifact"),
                &directory.path().join("part"),
                1024,
                Some(1000),
                &|progress| samples.borrow_mut().push(progress.downloaded_bytes),
            )
            .unwrap()
            .unwrap();
        assert_eq!(bytes, vec![42; 200]);
        assert!(start.elapsed() >= std::time::Duration::from_millis(190));
        assert_eq!(samples.into_inner(), vec![100, 200]);
        server.join().unwrap();
    }
}
