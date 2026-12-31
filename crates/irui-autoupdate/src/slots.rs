//! Same-volume swap of a self-contained executable (Windows portable `.exe`, Linux
//! `.AppImage`) or directory (macOS `.app` bundle, multi-file [`Format::Archive`](crate::manifest::Format::Archive)),
//! post-launch health confirmation, power-loss recovery, and automatic rollback.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use semver::Version;
use serde::{Deserialize, Serialize};

use crate::atomic::write_atomic;

/// Persistent slot-tracking state stored beside the installed target.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// Update currently awaiting a healthy startup confirmation.
    pub pending: Option<Pending>,
    /// Versions rolled back on this machine; never offered again.
    #[serde(default)]
    pub blocked: Vec<Version>,
}

/// Metadata for an update awaiting health confirmation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    /// Newly installed version.
    pub version: Version,
    /// Previously confirmed version.
    pub previous_version: Version,
    /// Number of launches started without calling `confirm_healthy`.
    pub unconfirmed_launches: u32,
}

/// Startup state reported by [`Slots::on_startup`] or `Updater::on_startup`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Startup {
    /// No update in flight.
    Normal,
    /// First start of a new version: call `confirm_healthy` once the UI renders.
    AwaitingConfirmation(Version),
    /// The new version started before and never confirmed, so the previous build
    /// is back in place. Relaunch the executable and exit.
    RolledBack {
        /// Version that failed to confirm and was blocklisted.
        bad: Version,
        /// Version restored in its place.
        restored: Version,
    },
    /// Installer formats on Windows: the previous version's installer was started
    /// to put it back. Exit now so the installer can replace files.
    RollbackStarted {
        /// Version that failed to confirm and was blocklisted.
        bad: Version,
        /// Version being reinstalled.
        restored: Version,
    },
    /// The bad version was blocklisted, but no previous installer was kept.
    RollbackUnavailable {
        /// Version that failed to confirm and was blocklisted.
        bad: Version,
        /// Prior version the user should reinstall manually.
        previous: Version,
    },
}

/// Errors manipulating update slots or state files.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SlotError {
    /// Filesystem operation failed.
    #[error("could not {action} {path}: {source}")]
    Io {
        /// Human-readable verb (e.g. `"read"`, `"write"`, `"rename"`).
        action: &'static str,
        /// Target path.
        path: PathBuf,
        /// Underlying OS error.
        #[source]
        source: io::Error,
    },
    /// State JSON was corrupt.
    #[error("the update state file {0} is corrupt; delete it to reset update tracking")]
    CorruptState(PathBuf),
    /// Rollback requested but `.previous` does not exist. No longer returned:
    /// startup reports [`Startup::RollbackUnavailable`] instead.
    #[error("cannot roll back: {0} is missing")]
    NothingToRollBackTo(PathBuf),
    /// A previous update still needs confirmation or rollback.
    #[error("version {0} is awaiting health confirmation")]
    PendingUpdate(Version),
    /// The operation failed and restoring the target or its state also failed.
    #[error("{operation}; recovery also failed: {recovery}")]
    RecoveryFailed {
        /// Original swap error.
        operation: Box<SlotError>,
        /// Error restoring the target or its update state.
        #[source]
        recovery: Box<SlotError>,
    },
}

fn remove_path(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

/// Exclusive lock held while update state is read and rewritten, so a second
/// app instance or a recovery launcher cannot interleave. Released on drop.
pub(crate) fn lock_state(path: &Path) -> Result<fs::File, SlotError> {
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .map_err(io_err("open update lock", path))?;
    file.lock().map_err(io_err("acquire update lock", path))?;
    Ok(file)
}

/// Whether two versions are the same release, ignoring build metadata.
pub(crate) fn same_release(a: &Version, b: &Version) -> bool {
    (a.major, a.minor, a.patch, &a.pre) == (b.major, b.minor, b.patch, &b.pre)
}

pub(crate) fn io_err(action: &'static str, path: &Path) -> impl FnOnce(io::Error) -> SlotError {
    let path = path.to_path_buf();
    move |source| SlotError::Io {
        action,
        path,
        source,
    }
}

/// Manages same-volume atomic slots (`<target>`, `<target>.previous`,
/// `<target>.rejected`, `<target>.download`, `<target>.update-state.json`).
pub struct Slots {
    executable: PathBuf,
}

impl Slots {
    /// Creates a slot manager for `executable` (a file or a `.app`/bundle directory).
    pub fn new(executable: impl Into<PathBuf>) -> Self {
        Self {
            executable: executable.into(),
        }
    }

    /// Path of the active executable or bundle directory.
    pub fn executable(&self) -> &Path {
        &self.executable
    }

    fn sibling(&self, suffix: &str) -> PathBuf {
        let mut name = self
            .executable
            .file_name()
            .unwrap_or_default()
            .to_os_string();
        name.push(suffix);
        self.executable.with_file_name(name)
    }

    /// Backup slot holding the previous good build.
    pub fn previous_path(&self) -> PathBuf {
        self.sibling(".previous")
    }

    fn rejected_path(&self) -> PathBuf {
        self.sibling(".rejected")
    }

    fn state_path(&self) -> PathBuf {
        self.sibling(".update-state.json")
    }

    fn lock_path(&self) -> PathBuf {
        self.sibling(".update-lock")
    }

    fn lock(&self) -> Result<fs::File, SlotError> {
        lock_state(&self.lock_path())
    }

    /// Sibling staging path on the same volume so swaps are atomic renames.
    pub fn staging_path(&self) -> PathBuf {
        self.sibling(".download")
    }

    /// Sibling partial-download path for resumable HTTP Range transfers.
    pub fn partial_path(&self) -> PathBuf {
        self.sibling(".part")
    }

    #[cfg(feature = "delta")]
    pub(crate) fn patch_partial_path(&self) -> PathBuf {
        self.sibling(".patch.part")
    }

    /// Reads the current slot state, returning [`State::default`] if absent.
    pub fn state(&self) -> Result<State, SlotError> {
        let path = self.state_path();
        match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| SlotError::CorruptState(path)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(State::default()),
            Err(e) => Err(io_err("read", &path)(e)),
        }
    }

    fn write_state(&self, state: &State) -> Result<(), SlotError> {
        let path = self.state_path();
        let json = serde_json::to_vec_pretty(state).expect("State always serializes");
        write_atomic(&path, &json).map_err(io_err("write", &path))
    }

    /// Swaps an already **verified** staged file or directory into place.
    ///
    /// Writes the pending marker before moving the current build. A failed
    /// replacement attempts to restore the launch path and clear the marker
    /// before returning. A pending update keeps its previous build until
    /// confirmation or rollback. If the process is interrupted between renames,
    /// a separate recovery process can restore `.previous` via [`Slots::on_startup`].
    pub fn swap_in(&self, staged: &Path, new: &Version, old: &Version) -> Result<(), SlotError> {
        let _lock = self.lock()?;
        let state = self.state()?;
        if let Some(pending) = &state.pending {
            return Err(SlotError::PendingUpdate(pending.version.clone()));
        }
        let _ = remove_path(&self.rejected_path());
        let previous = self.previous_path();
        match remove_path(&previous) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_err("remove", &previous)(e)),
        }
        let mut pending_state = state.clone();
        pending_state.pending = Some(Pending {
            version: new.clone(),
            previous_version: old.clone(),
            unconfirmed_launches: 0,
        });
        self.write_state(&pending_state)?;
        if let Err(operation) = self.replace_target(staged, &previous) {
            if !matches!(operation, SlotError::RecoveryFailed { .. }) {
                // If the launch path was restored, there is no new build to confirm.
                if let Err(recovery) = self.write_state(&state) {
                    return Err(SlotError::RecoveryFailed {
                        operation: Box::new(operation),
                        recovery: Box::new(recovery),
                    });
                }
            }
            return Err(operation);
        }
        Ok(())
    }

    fn replace_target(&self, replacement: &Path, backup: &Path) -> Result<(), SlotError> {
        fs::rename(&self.executable, backup).map_err(io_err("move aside", &self.executable))?;
        if let Err(error) = fs::rename(replacement, &self.executable) {
            let operation = io_err("move into place", replacement)(error);
            return match fs::rename(backup, &self.executable) {
                Ok(()) => Err(operation),
                Err(error) => Err(SlotError::RecoveryFailed {
                    operation: Box::new(operation),
                    recovery: Box::new(io_err("restore from", backup)(error)),
                }),
            };
        }
        Ok(())
    }

    /// Call on every launch before opening windows. Repairs mid-swap crashes
    /// and rolls back builds that failed to confirm health.
    pub fn on_startup(&self) -> Result<Startup, SlotError> {
        // An app that never updated has nothing to repair and gets no lock file.
        if !self.lock_path().exists()
            && !self.state_path().exists()
            && !self.previous_path().exists()
        {
            return Ok(Startup::Normal);
        }
        let _lock = self.lock()?;
        // Power loss between the two renames of `swap_in` or of a rollback:
        // restore `.previous`.
        if !self.executable.exists() && self.previous_path().exists() {
            fs::rename(self.previous_path(), &self.executable)
                .map_err(io_err("restore", &self.executable))?;
            let mut state = self.state()?;
            // A build that had already launched was being rolled back.
            if let Some(pending) = state.pending.take() {
                if pending.unconfirmed_launches > 0 && !state.blocked.contains(&pending.version) {
                    state.blocked.push(pending.version);
                }
            }
            self.write_state(&state)?;
            return Ok(Startup::Normal);
        }
        let mut state = self.state()?;
        let Some(pending) = state.pending.as_mut() else {
            return Ok(Startup::Normal);
        };
        if pending.unconfirmed_launches == 0 {
            pending.unconfirmed_launches = 1;
            let version = pending.version.clone();
            self.write_state(&state)?;
            return Ok(Startup::AwaitingConfirmation(version));
        }
        self.roll_back()
    }

    /// Marks the pending update as healthy. Call once the first visible frame
    /// renders. Prefer [`Slots::confirm_version_healthy`], which cannot be
    /// called on behalf of a build other than the running one.
    pub fn confirm_healthy(&self) -> Result<(), SlotError> {
        self.confirm_where(|_| true)
    }

    /// Marks the pending update as healthy only when it is `running`. An older
    /// instance still open during an update must not vouch for a build that
    /// never started.
    pub fn confirm_version_healthy(&self, running: &Version) -> Result<(), SlotError> {
        self.confirm_where(|pending| same_release(pending, running))
    }

    fn confirm_where(&self, vouches: impl Fn(&Version) -> bool) -> Result<(), SlotError> {
        if !self.state_path().exists() {
            return Ok(());
        }
        let _lock = self.lock()?;
        let mut state = self.state()?;
        if state.pending.as_ref().is_some_and(|p| vouches(&p.version)) {
            state.pending = None;
            self.write_state(&state)?;
        }
        Ok(())
    }

    fn roll_back(&self) -> Result<Startup, SlotError> {
        let mut state = self.state()?;
        let Some(pending) = state.pending.take() else {
            return Ok(Startup::Normal);
        };
        let previous = self.previous_path();
        let rejected = self.rejected_path();
        let restored = if previous.exists() {
            let _ = remove_path(&rejected);
            self.replace_target(&previous, &rejected)?;
            true
        } else {
            // `.rejected` means an earlier rollback swapped the builds and
            // stopped before recording it. Otherwise there is nothing to
            // restore, which must be recorded once rather than fail forever.
            rejected.exists()
        };
        if !state.blocked.contains(&pending.version) {
            state.blocked.push(pending.version.clone());
        }
        self.write_state(&state)?;
        let _ = remove_path(&rejected);
        Ok(if restored {
            Startup::RolledBack {
                bad: pending.version,
                restored: pending.previous_version,
            }
        } else {
            Startup::RollbackUnavailable {
                bad: pending.version,
                previous: pending.previous_version,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(minor: u64) -> Version {
        Version::new(1, minor, 0)
    }

    /// An installed `app` updated from 1.0.0 to 1.1.0 and started once.
    fn updated() -> (tempfile::TempDir, Slots) {
        let dir = tempfile::tempdir().unwrap();
        let slots = Slots::new(dir.path().join("app"));
        fs::write(slots.executable(), "old").unwrap();
        fs::write(slots.staging_path(), "new").unwrap();
        slots.swap_in(&slots.staging_path(), &v(1), &v(0)).unwrap();
        slots.on_startup().unwrap();
        (dir, slots)
    }

    fn rolled_back() -> Startup {
        Startup::RolledBack {
            bad: v(1),
            restored: v(0),
        }
    }

    #[test]
    fn only_the_new_version_can_confirm_it() {
        let (_dir, slots) = updated();
        slots.confirm_version_healthy(&v(0)).unwrap();
        assert!(slots.state().unwrap().pending.is_some(), "old instance");
        slots.confirm_version_healthy(&v(1)).unwrap();
        assert!(slots.state().unwrap().pending.is_none());
    }

    #[test]
    fn a_rollback_interrupted_between_renames_finishes_and_blocks() {
        let (_dir, slots) = updated();
        fs::rename(slots.executable(), slots.rejected_path()).unwrap();
        assert_eq!(slots.on_startup().unwrap(), Startup::Normal);
        assert_eq!(fs::read_to_string(slots.executable()).unwrap(), "old");
        assert_eq!(slots.state().unwrap().blocked, [v(1)]);
    }

    #[test]
    fn a_rollback_interrupted_before_recording_is_recorded_once() {
        let (_dir, slots) = updated();
        fs::rename(slots.executable(), slots.rejected_path()).unwrap();
        fs::rename(slots.previous_path(), slots.executable()).unwrap();
        assert_eq!(slots.on_startup().unwrap(), rolled_back());
        assert_eq!(slots.state().unwrap().blocked, [v(1)]);
        assert_eq!(slots.on_startup().unwrap(), Startup::Normal);
    }

    #[test]
    fn a_missing_previous_build_is_reported_once() {
        let (_dir, slots) = updated();
        fs::remove_file(slots.previous_path()).unwrap();
        assert!(matches!(
            slots.on_startup().unwrap(),
            Startup::RollbackUnavailable { .. }
        ));
        assert_eq!(slots.on_startup().unwrap(), Startup::Normal);
    }

    #[test]
    fn an_app_that_never_updated_gets_no_extra_files() {
        let dir = tempfile::tempdir().unwrap();
        let slots = Slots::new(dir.path().join("app"));
        fs::write(slots.executable(), "v1").unwrap();
        assert_eq!(slots.on_startup().unwrap(), Startup::Normal);
        slots.confirm_version_healthy(&v(0)).unwrap();
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn swap_preserves_installed_build_when_lock_cannot_be_opened() {
        let dir = tempfile::tempdir().unwrap();
        let slots = Slots::new(dir.path().join("app"));
        fs::write(slots.executable(), "old").unwrap();
        fs::write(slots.staging_path(), "new").unwrap();
        fs::create_dir(slots.lock_path()).unwrap();

        let result = slots.swap_in(&slots.staging_path(), &v(1), &v(0));
        assert!(matches!(result, Err(SlotError::Io { .. })));
        assert_eq!(fs::read_to_string(slots.executable()).unwrap(), "old");
        assert_eq!(fs::read_to_string(slots.staging_path()).unwrap(), "new");
        assert!(!slots.state_path().exists());
    }
}
