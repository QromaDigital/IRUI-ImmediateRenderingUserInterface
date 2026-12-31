//! Rollback cache for OS installer formats (NSIS, MSI, `.deb`, `.rpm`).
//!
//! Keeps the verified installer of the last version that confirmed a healthy
//! start in a per-user folder, and re-verifies it before running a downgrade if
//! a newer version crashes before confirming.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use semver::Version;
use serde::{Deserialize, Serialize};

use crate::atomic::write_atomic;
use crate::manifest::Release;
use crate::slots::{io_err, lock_state, same_release, Pending, SlotError};

/// How many starts of a bad build try the rollback installer before giving up.
const ROLLBACK_ATTEMPTS: u32 = 3;

/// Persistent state stored in `<installer_cache>/state.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptState {
    /// Installer of the last confirmed good version (rollback target).
    pub confirmed: Option<Release>,
    /// Installer currently being tried.
    pub candidate: Option<Release>,
    /// Pending update awaiting health confirmation.
    pub pending: Option<Pending>,
    /// Versions rolled back on this machine; never offered again.
    #[serde(default)]
    pub blocked: Vec<Version>,
}

/// Startup outcome for kept installer rollback tracking.
#[derive(Debug, PartialEq, Eq)]
pub enum KeptStartup {
    /// No installer update in flight.
    Normal,
    /// Newly installed version launched for the first time; await confirmation.
    AwaitingConfirmation(Version),
    /// Re-verify and re-run `release` to roll back from `bad`.
    RollBack {
        /// Bad version that crashed before confirming.
        bad: Version,
        /// Kept good release to reinstall.
        release: Box<Release>,
    },
    /// Bad version was blocklisted, but no previous installer was cached.
    RollbackUnavailable {
        /// Bad version that crashed before confirming.
        bad: Version,
        /// Previous version the user must reinstall manually.
        previous: Version,
    },
}

/// Manages cached verified installers in a per-user directory.
pub struct KeptInstallers {
    dir: PathBuf,
}

impl KeptInstallers {
    /// Creates a cache rooted at `dir`.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn state_path(&self) -> PathBuf {
        self.dir.join("state.json")
    }

    fn lock_path(&self) -> PathBuf {
        self.dir.join("state.lock")
    }

    fn lock(&self) -> Result<fs::File, SlotError> {
        lock_state(&self.lock_path())
    }

    /// Path where `release`'s installer file is stored.
    pub fn installer_path(&self, release: &Release) -> PathBuf {
        self.dir
            .join(release.version.to_string())
            .join(release.file_name())
    }

    /// Reads the cache state, returning [`KeptState::default`] if absent.
    pub fn state(&self) -> Result<KeptState, SlotError> {
        let path = self.state_path();
        match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| SlotError::CorruptState(path)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(KeptState::default()),
            Err(e) => Err(io_err("read", &path)(e)),
        }
    }

    fn write_state(&self, state: &KeptState) -> Result<(), SlotError> {
        let path = self.state_path();
        let json = serde_json::to_vec_pretty(state).expect("KeptState always serializes");
        write_atomic(&path, &json).map_err(io_err("write", &path))
    }

    /// Stores **verified** installer bytes and marks `release` pending before execution.
    pub fn prepare(
        &self,
        release: &Release,
        bytes: &[u8],
        running: &Version,
    ) -> Result<PathBuf, SlotError> {
        fs::create_dir_all(&self.dir).map_err(io_err("create update cache", &self.dir))?;
        let _lock = self.lock()?;
        let mut state = self.state()?;
        let path = self.installer_path(release);
        write_atomic(&path, bytes).map_err(io_err("write", &path))?;
        let old = state.candidate.replace(release.clone());
        state.pending = Some(Pending {
            version: release.version.clone(),
            previous_version: running.clone(),
            unconfirmed_launches: 0,
        });
        self.write_state(&state)?;
        if let Some(old) = old.filter(|old| old.version != release.version) {
            self.forget(&old, &state);
        }
        Ok(path)
    }

    /// Drops an abandoned candidate when the installer failed to launch or apply.
    pub fn abandon(&self) -> Result<(), SlotError> {
        let _lock = self.lock()?;
        let mut state = self.state()?;
        state.pending = None;
        if let Some(c) = state.candidate.take() {
            self.forget(&c, &state);
        }
        self.write_state(&state)
    }

    fn forget(&self, release: &Release, state: &KeptState) {
        if !state
            .confirmed
            .as_ref()
            .is_some_and(|confirmed| confirmed.version == release.version)
        {
            let _ = fs::remove_dir_all(self.dir.join(release.version.to_string()));
        }
    }

    /// Call on every start with the currently running version.
    pub fn on_startup(&self, running: &Version) -> Result<KeptStartup, SlotError> {
        if !self.lock_path().exists() && !self.state_path().exists() {
            return Ok(KeptStartup::Normal);
        }
        let _lock = self.lock()?;
        let mut state = self.state()?;
        let Some(mut pending) = state.pending.take() else {
            return Ok(KeptStartup::Normal);
        };
        if !same_release(&pending.version, running) {
            if let Some(c) = state.candidate.take() {
                self.forget(&c, &state);
            }
            self.write_state(&state)?;
            return Ok(KeptStartup::Normal);
        }
        if pending.unconfirmed_launches == 0 {
            pending.unconfirmed_launches = 1;
            state.pending = Some(pending.clone());
            self.write_state(&state)?;
            return Ok(KeptStartup::AwaitingConfirmation(pending.version));
        }
        if !state.blocked.contains(&pending.version) {
            state.blocked.push(pending.version.clone());
        }
        if let Some(c) = state.candidate.take() {
            self.forget(&c, &state);
        }
        let target = state
            .confirmed
            .clone()
            .filter(|c| same_release(&c.version, &pending.previous_version))
            .filter(|_| pending.unconfirmed_launches <= ROLLBACK_ATTEMPTS);
        // The marker stays on disk while the rollback installer runs, so a
        // crash or a failed installer is retried on the next start. The
        // restored version clears it above.
        if target.is_some() {
            pending.unconfirmed_launches += 1;
            state.pending = Some(pending.clone());
        }
        self.write_state(&state)?;
        Ok(match target {
            Some(release) => KeptStartup::RollBack {
                bad: pending.version,
                release: Box::new(release),
            },
            None => KeptStartup::RollbackUnavailable {
                bad: pending.version,
                previous: pending.previous_version,
            },
        })
    }

    /// Promotes the verified candidate to the rollback target once healthy.
    /// Prefer [`KeptInstallers::confirm_version_healthy`].
    pub fn confirm_healthy(&self) -> Result<(), SlotError> {
        self.confirm_where(|_| true)
    }

    /// Like [`KeptInstallers::confirm_healthy`], but only when the pending
    /// update is `running`.
    pub fn confirm_version_healthy(&self, running: &Version) -> Result<(), SlotError> {
        self.confirm_where(|pending| same_release(pending, running))
    }

    fn confirm_where(&self, vouches: impl Fn(&Version) -> bool) -> Result<(), SlotError> {
        if !self.state_path().exists() {
            return Ok(());
        }
        let _lock = self.lock()?;
        let mut state = self.state()?;
        if !state.pending.as_ref().is_some_and(|p| vouches(&p.version)) {
            return Ok(());
        }
        state.pending = None;
        if let Some(candidate) = state.candidate.take() {
            if let Some(old) = state.confirmed.replace(candidate) {
                self.forget(&old, &state);
            }
        }
        self.write_state(&state)
    }
}

/// Default per-user folder for kept installers:
/// - `IRUI_UPDATE_DIR/<app_id>` when the environment variable is set (tests/portable)
/// - `%LOCALAPPDATA%\<app_id>\updates` on Windows
/// - `~/Library/Caches/<app_id>/updates` on macOS
/// - `$XDG_STATE_HOME/<app_id>/updates` (or `~/.local/state/<app_id>/updates`) elsewhere
pub fn default_dir(app_id: &str) -> Option<PathBuf> {
    if let Some(override_dir) = std::env::var_os("IRUI_UPDATE_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(override_dir).join(app_id));
    }
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| Path::new(&h).join("Library").join("Caches"))
    } else {
        std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".local/state")))
    };
    base.map(|b| b.join(app_id).join("updates"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rollback_matches_the_confirmed_release_ignoring_build_metadata() {
        let scratch = tempfile::tempdir().unwrap();
        let kept = KeptInstallers::new(scratch.path().join("updates"));
        let release = |version: &str| -> Release {
            serde_json::from_value(serde_json::json!({
                "version": version, "channel": "stable", "format": "nsis",
                "url": "https://example.test/update.exe", "signature": "fixture"
            }))
            .unwrap()
        };
        let confirmed = release("1.1.0");
        let running = Version::parse("1.1.0+build").unwrap();
        let path = kept
            .prepare(&confirmed, b"old installer", &Version::new(1, 0, 0))
            .unwrap();
        kept.confirm_version_healthy(&running).unwrap();
        let broken = release("1.2.0");
        kept.prepare(&broken, b"broken installer", &running)
            .unwrap();
        assert!(matches!(
            kept.on_startup(&broken.version).unwrap(),
            KeptStartup::AwaitingConfirmation(_)
        ));
        assert!(matches!(
            kept.on_startup(&broken.version).unwrap(),
            KeptStartup::RollBack { release, .. } if release.version == confirmed.version
        ));
        assert_eq!(fs::read(path).unwrap(), b"old installer");
    }

    #[test]
    fn preparing_a_release_again_preserves_the_staged_installer() {
        let scratch = tempfile::tempdir().unwrap();
        let kept = KeptInstallers::new(scratch.path().join("updates"));
        let release: Release = serde_json::from_value(serde_json::json!({
            "version": "2.0.0",
            "channel": "stable",
            "format": "nsis",
            "url": "https://example.test/update.exe",
            "signature": "fixture"
        }))
        .unwrap();
        let running = Version::new(1, 0, 0);

        let path = kept.prepare(&release, b"fixture bytes", &running).unwrap();
        assert_eq!(
            kept.prepare(&release, b"fixture bytes", &running).unwrap(),
            path
        );
        assert_eq!(fs::read(path).unwrap(), b"fixture bytes");
    }
}
