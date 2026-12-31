//! Event-driven, signature-verified auto-updates for IRUI desktop apps
//! (feature `autoupdate`, with optional `autoupdate-http` and `autoupdate-delta`).
//!
//! Runs checks and downloads on background threads without an async runtime:
//!
//! - **Elm `Program` / [`application`](fn@crate::application) style:** hold an
//!   [`UpdateController`] in your model, forward [`UpdateMsg`] via
//!   [`UpdateController::update`], and render [`irui::kit::update_banner`](fn@crate::kit::update_banner).
//! - **Immediate-mode [`app`](crate::app) / [`ImmediateApp`](crate::ImmediateApp) style:**
//!   hold an [`ImmediateUpdater`] in your state; background threads write into
//!   a reactive [`Signal`](crate::Signal) that wakes the sleeping event loop only
//!   when status or download progress changes.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

#[cfg(feature = "autoupdate-http")]
pub use irui_autoupdate::HttpFetch;
pub use irui_autoupdate::{
    app_bundle_of, current_target, feed_url, relaunch, relaunch_command, ArchiveFileEntry,
    ArchiveManifest, Channel, CheckOutcome, DeltaPatch, DownloadProgress, Fetch, Format,
    InstallError, InstallOrigin, Installed, ManifestError, Pending, Release, SlotError, Slots,
    Startup, State, UpdateError, Updater, UpdaterConfig, VerifyError, Version,
};

use crate::effect::Task;
use crate::kit::update_banner::{UpdateBannerAction, UpdateBannerStatus};

/// High-level update lifecycle state shared by [`UpdateController`] and [`ImmediateUpdater`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum UpdateStatus {
    /// No check has run yet or the user dismissed the banner.
    #[default]
    Idle,
    /// Checking the update feed on a background thread.
    Checking,
    /// Running the latest eligible version.
    UpToDate,
    /// A newer signed release is available to install.
    Available(Release),
    /// A newer version exists, but this install is below `min_version`.
    ReinstallRequired(Release),
    /// A newer version exists, but the install is managed by an OS package manager.
    ManagedBySystem {
        /// Latest eligible release.
        release: Release,
        /// Detected package manager identifier.
        manager: &'static str,
    },
    /// Downloading and verifying an update artifact.
    Downloading {
        /// Target release.
        release: Release,
        /// Bytes downloaded so far.
        downloaded_bytes: u64,
        /// Total bytes when known.
        total_bytes: Option<u64>,
    },
    /// Swapping or running the installer.
    Installing(Release),
    /// Update applied; restart the app to switch to the new build.
    ReadyToRestart(Release),
    /// The previous release failed health confirmation and was rolled back.
    RolledBack(String),
    /// Checking or installing failed.
    Failed(String),
}

impl UpdateStatus {
    /// Converts this status into an [`UpdateBannerStatus`] for [`crate::kit::update_banner()`].
    pub fn to_banner_status(&self) -> UpdateBannerStatus {
        match self {
            Self::Idle => UpdateBannerStatus::Hidden,
            Self::Checking => UpdateBannerStatus::Checking,
            Self::UpToDate => UpdateBannerStatus::UpToDate,
            Self::Available(r) => UpdateBannerStatus::Available {
                version: r.version.to_string(),
                notes: r.notes.clone(),
            },
            Self::ReinstallRequired(r) => UpdateBannerStatus::ReinstallRequired {
                version: r.version.to_string(),
            },
            Self::ManagedBySystem { release, .. } => UpdateBannerStatus::ManagedBySystem {
                version: release.version.to_string(),
            },
            Self::Downloading {
                release,
                downloaded_bytes,
                total_bytes,
            } => UpdateBannerStatus::Downloading {
                version: release.version.to_string(),
                downloaded_bytes: *downloaded_bytes,
                total_bytes: *total_bytes,
            },
            Self::Installing(r) => UpdateBannerStatus::Installing {
                version: r.version.to_string(),
            },
            Self::ReadyToRestart(r) => UpdateBannerStatus::ReadyToRestart {
                version: r.version.to_string(),
            },
            Self::RolledBack(msg) => UpdateBannerStatus::RolledBack {
                message: msg.clone(),
            },
            Self::Failed(msg) => UpdateBannerStatus::Failed {
                message: msg.clone(),
            },
        }
    }
}

impl From<&UpdateStatus> for UpdateBannerStatus {
    fn from(status: &UpdateStatus) -> Self {
        status.to_banner_status()
    }
}

/// Messages processed by [`UpdateController::update`].
#[derive(Debug, Clone)]
pub enum UpdateMsg {
    /// Start a background feed check (respecting staged rollout percentages).
    Check,
    /// Start a manual background feed check (bypassing staged rollout percentages).
    CheckNow,
    /// Internal result of a background check.
    Checked(Result<CheckOutcome, String>),
    /// Download, verify, and install the offered release.
    Install(Release),
    /// Install an offline signed package from a local file path.
    InstallOffline {
        /// Parsed release metadata matching the local artifact.
        release: Release,
        /// Path to the signed local artifact.
        artifact_path: PathBuf,
    },
    /// Internal result of a background install.
    Installed(Release, Result<Installed, String>),
    /// Relaunch the updated executable and request clean app exit.
    Restart,
    /// Hide the update banner until the next check.
    Dismiss,
}

#[derive(Default)]
struct SharedProgress {
    active: AtomicBool,
    downloaded: AtomicU64,
    total: AtomicU64,
}

impl SharedProgress {
    fn reset(&self) {
        self.active.store(true, Ordering::Release);
        self.downloaded.store(0, Ordering::Release);
        self.total.store(0, Ordering::Release);
    }
    fn record(&self, p: DownloadProgress) {
        self.downloaded.store(p.downloaded_bytes, Ordering::Release);
        self.total
            .store(p.total_bytes.unwrap_or(0), Ordering::Release);
    }
    fn finish(&self) {
        self.active.store(false, Ordering::Release);
    }
    fn snapshot(&self) -> Option<DownloadProgress> {
        if !self.active.load(Ordering::Acquire) {
            return None;
        }
        let downloaded_bytes = self.downloaded.load(Ordering::Acquire);
        let raw_total = self.total.load(Ordering::Acquire);
        Some(DownloadProgress {
            downloaded_bytes,
            total_bytes: (raw_total > 0).then_some(raw_total),
        })
    }
}

/// Elm [`Program`](crate::Program)-friendly auto-update controller backed by
/// [`Task::spawn_blocking`]. Zero idle cost and zero async-runtime dependencies.
pub struct UpdateController<F: Fetch + Send + Sync + 'static> {
    updater: Arc<Updater<F>>,
    status: UpdateStatus,
    progress: Arc<SharedProgress>,
    exit_requested: bool,
    // Tracked apart from `status`, which Dismiss can change mid-job.
    checking: bool,
    installing: bool,
}

impl<F: Fetch + Send + Sync + 'static> UpdateController<F> {
    /// Runs the startup rollback/repair check and constructs the controller.
    ///
    /// Call before opening windows. If the returned [`Startup`] is
    /// [`Startup::RolledBack`], call [`relaunch`] on `executable` and exit; if
    /// [`Startup::RollbackStarted`], exit immediately so the rollback installer
    /// can replace files.
    pub fn new(updater: Updater<F>) -> (Self, Result<Startup, UpdateError>) {
        let startup = updater.on_startup();
        let status = startup_to_status(&startup);
        let controller = Self {
            updater: Arc::new(updater),
            status,
            progress: Arc::default(),
            exit_requested: matches!(startup, Ok(Startup::RollbackStarted { .. })),
            checking: false,
            installing: false,
        };
        (controller, startup)
    }

    /// Current lifecycle status, folding in live download progress when active.
    pub fn status(&self) -> UpdateStatus {
        match &self.status {
            UpdateStatus::Installing(release) => match self.progress.snapshot() {
                Some(p) => UpdateStatus::Downloading {
                    release: release.clone(),
                    downloaded_bytes: p.downloaded_bytes,
                    total_bytes: p.total_bytes,
                },
                None => self.status.clone(),
            },
            other => other.clone(),
        }
    }

    /// Banner status ready to pass straight into [`crate::kit::update_banner()`].
    pub fn banner_status(&self) -> UpdateBannerStatus {
        self.status().to_banner_status()
    }

    /// True once the controller needs the host runner to close the window
    /// (for example after spawning a post-exit Windows installer or a relaunch).
    pub fn should_exit(&self) -> bool {
        self.exit_requested
    }

    /// Marks the running build healthy. Call once after the first visible frame renders.
    pub fn confirm_healthy(&mut self) {
        if let Err(e) = self.updater.confirm_healthy() {
            self.status = UpdateStatus::Failed(e.to_string());
        }
    }

    /// Converts a clicked [`UpdateBannerAction`] into the matching [`UpdateMsg`], if any.
    pub fn message_for_action(&self, action: UpdateBannerAction) -> Option<UpdateMsg> {
        match action {
            UpdateBannerAction::None => None,
            UpdateBannerAction::Dismiss => Some(UpdateMsg::Dismiss),
            UpdateBannerAction::Restart => Some(UpdateMsg::Restart),
            UpdateBannerAction::Install => match &self.status {
                UpdateStatus::Available(release) => Some(UpdateMsg::Install(release.clone())),
                _ => None,
            },
        }
    }

    /// Processes an [`UpdateMsg`] and returns the background [`Task`] to run.
    ///
    /// A check or install requested while one is already running is ignored.
    pub fn update(&mut self, msg: UpdateMsg) -> Task<UpdateMsg> {
        match msg {
            UpdateMsg::Check => self.spawn_check(false),
            UpdateMsg::CheckNow => self.spawn_check(true),
            UpdateMsg::Checked(res) => {
                self.checking = false;
                // A check that finishes late must not replace install progress.
                if self.installing {
                    return Task::none();
                }
                self.status = match res {
                    Ok(CheckOutcome::UpToDate) => UpdateStatus::UpToDate,
                    Ok(CheckOutcome::Available(r)) => UpdateStatus::Available(r),
                    Ok(CheckOutcome::ReinstallRequired(r)) => UpdateStatus::ReinstallRequired(r),
                    Ok(CheckOutcome::ManagedBySystem { release, manager }) => {
                        UpdateStatus::ManagedBySystem { release, manager }
                    }
                    Err(e) => UpdateStatus::Failed(e),
                };
                Task::none()
            }
            UpdateMsg::Install(release) => {
                if std::mem::replace(&mut self.installing, true) {
                    return Task::none();
                }
                self.status = UpdateStatus::Installing(release.clone());
                self.progress.reset();
                let updater = Arc::clone(&self.updater);
                let progress = Arc::clone(&self.progress);
                let r = release.clone();
                Task::spawn_blocking(
                    move || {
                        let out = guarded("install", || {
                            updater
                                .install_with_progress(&r, &|p| progress.record(p))
                                .map_err(|e| e.to_string())
                        });
                        progress.finish();
                        out
                    },
                    move |res| UpdateMsg::Installed(release, res),
                )
            }
            UpdateMsg::InstallOffline {
                release,
                artifact_path,
            } => {
                if std::mem::replace(&mut self.installing, true) {
                    return Task::none();
                }
                self.status = UpdateStatus::Installing(release.clone());
                let updater = Arc::clone(&self.updater);
                let r = release.clone();
                Task::spawn_blocking(
                    move || {
                        guarded("install", || {
                            updater
                                .install_offline(&r, &artifact_path)
                                .map_err(|e| e.to_string())
                        })
                    },
                    move |res| UpdateMsg::Installed(release, res),
                )
            }
            UpdateMsg::Installed(release, res) => {
                // An installer that runs after exit is still in progress.
                self.installing = matches!(res, Ok(Installed::InstallerStarted));
                match res {
                    Ok(Installed::Swapped | Installed::InstallerFinished) => {
                        self.status = UpdateStatus::ReadyToRestart(release);
                    }
                    Ok(Installed::InstallerStarted) => {
                        self.exit_requested = true;
                    }
                    Err(e) => {
                        self.status = UpdateStatus::Failed(e);
                    }
                }
                Task::none()
            }
            UpdateMsg::Restart => {
                match relaunch(&self.updater.config.executable) {
                    Ok(()) => self.exit_requested = true,
                    Err(e) => self.status = UpdateStatus::Failed(format!("relaunch failed: {e}")),
                }
                Task::none()
            }
            UpdateMsg::Dismiss => {
                self.status = UpdateStatus::Idle;
                Task::none()
            }
        }
    }

    fn spawn_check(&mut self, ignore_rollout: bool) -> Task<UpdateMsg> {
        if self.checking || self.installing {
            return Task::none();
        }
        self.checking = true;
        self.status = UpdateStatus::Checking;
        let updater = Arc::clone(&self.updater);
        Task::spawn_blocking(
            move || {
                guarded("check", || {
                    updater
                        .check_with_options(ignore_rollout)
                        .map_err(|e| e.to_string())
                })
            },
            UpdateMsg::Checked,
        )
    }

    /// Reference to the underlying [`Updater`].
    pub fn updater(&self) -> &Updater<F> {
        &self.updater
    }
}

/// Run a background update job, reporting a panic as a failure instead of
/// leaving the status stuck or taking the UI thread down with it.
fn guarded<T>(what: &str, job: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(job))
        .unwrap_or_else(|_| Err(format!("the update {what} crashed")))
}

type WakeCallback = Arc<dyn Fn() + Send + Sync>;

/// Immediate-mode auto-updater safe to hold inside [`irui::app`](crate::app)
/// and [`ImmediateApp`](crate::ImmediateApp) state.
///
/// Background checks and downloads run on plain `std::thread`s without an async
/// runtime and write updates into a lock-protected status slot; attach an
/// optional wake callback via [`ImmediateUpdater::set_waker`] to wake a
/// sleeping host loop immediately when status or download progress changes.
pub struct ImmediateUpdater<F: Fetch + Send + Sync + 'static> {
    updater: Arc<Updater<F>>,
    status: Arc<Mutex<UpdateStatus>>,
    waker: Arc<Mutex<Option<WakeCallback>>>,
    exit_requested: Arc<AtomicBool>,
    checking: Arc<AtomicBool>,
    installing: Arc<AtomicBool>,
}

impl<F: Fetch + Send + Sync + 'static> ImmediateUpdater<F> {
    /// Runs startup rollback/repair checks and creates the immediate-mode handle.
    pub fn new(updater: Updater<F>) -> (Self, Result<Startup, UpdateError>) {
        let startup = updater.on_startup();
        let status = Arc::new(Mutex::new(startup_to_status(&startup)));
        let exit_requested = Arc::new(AtomicBool::new(matches!(
            startup,
            Ok(Startup::RollbackStarted { .. })
        )));
        (
            Self {
                updater: Arc::new(updater),
                status,
                waker: Arc::default(),
                exit_requested,
                checking: Arc::default(),
                installing: Arc::default(),
            },
            startup,
        )
    }

    /// Registers a thread-safe callback invoked whenever background work
    /// updates status or download progress (for example to wake a sleeping
    /// window event loop).
    pub fn set_waker(&self, waker: impl Fn() + Send + Sync + 'static) {
        *self
            .waker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::new(waker));
    }

    fn publish(
        status: &Mutex<UpdateStatus>,
        waker: &Mutex<Option<WakeCallback>>,
        next: UpdateStatus,
    ) {
        *status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = next;
        Self::wake(waker);
    }

    fn wake(waker: &Mutex<Option<WakeCallback>>) {
        if let Some(w) = waker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            w();
        }
    }

    /// Reads the current [`UpdateStatus`].
    pub fn status(&self) -> UpdateStatus {
        self.status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Banner status ready for [`crate::kit::update_banner()`].
    pub fn banner_status(&self) -> UpdateBannerStatus {
        self.status().to_banner_status()
    }

    /// True when the app should call `ui.request_exit()` / `app.request_exit()`.
    pub fn should_exit(&self) -> bool {
        self.exit_requested.load(Ordering::Acquire)
    }

    /// Marks the running build healthy after the first visible frame.
    pub fn confirm_healthy(&self) {
        if let Err(e) = self.updater.confirm_healthy() {
            Self::publish(
                &self.status,
                &self.waker,
                UpdateStatus::Failed(e.to_string()),
            );
        }
    }

    /// Starts a background update check. Ignored while a check or an install
    /// is already running.
    pub fn check(&self, ignore_rollout: bool) {
        if self.installing.load(Ordering::Acquire) || self.checking.swap(true, Ordering::AcqRel) {
            return;
        }
        Self::publish(&self.status, &self.waker, UpdateStatus::Checking);
        let checking = Arc::clone(&self.checking);
        let installing = Arc::clone(&self.installing);
        let updater = Arc::clone(&self.updater);
        let status = Arc::clone(&self.status);
        let waker = Arc::clone(&self.waker);
        std::thread::spawn(move || {
            let outcome = guarded("check", || {
                updater
                    .check_with_options(ignore_rollout)
                    .map_err(|e| e.to_string())
            });
            let next = match outcome {
                Ok(CheckOutcome::UpToDate) => UpdateStatus::UpToDate,
                Ok(CheckOutcome::Available(r)) => UpdateStatus::Available(r),
                Ok(CheckOutcome::ReinstallRequired(r)) => UpdateStatus::ReinstallRequired(r),
                Ok(CheckOutcome::ManagedBySystem { release, manager }) => {
                    UpdateStatus::ManagedBySystem { release, manager }
                }
                Err(e) => UpdateStatus::Failed(e),
            };
            checking.store(false, Ordering::Release);
            {
                // Decided under the status lock: an install that starts now
                // publishes after us.
                let mut current = status
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if installing.load(Ordering::Acquire) {
                    return;
                }
                *current = next;
            }
            Self::wake(&waker);
        });
    }

    /// Downloads, verifies, and installs `release` on a background thread.
    /// Ignored while another install is running.
    pub fn install(&self, release: Release) {
        if self.installing.swap(true, Ordering::AcqRel) {
            return;
        }
        let installing = Arc::clone(&self.installing);
        Self::publish(
            &self.status,
            &self.waker,
            UpdateStatus::Installing(release.clone()),
        );
        let updater = Arc::clone(&self.updater);
        let status = Arc::clone(&self.status);
        let waker = Arc::clone(&self.waker);
        let exit_flag = Arc::clone(&self.exit_requested);
        std::thread::spawn(move || {
            let progress_status = Arc::clone(&status);
            let progress_waker = Arc::clone(&waker);
            let progress_release = release.clone();
            let res = guarded("install", || {
                updater
                    .install_with_progress(&release, &move |p| {
                        Self::publish(
                            &progress_status,
                            &progress_waker,
                            UpdateStatus::Downloading {
                                release: progress_release.clone(),
                                downloaded_bytes: p.downloaded_bytes,
                                total_bytes: p.total_bytes,
                            },
                        );
                    })
                    .map_err(|e| e.to_string())
            });
            Self::finish_install(release, res, &status, &waker, &exit_flag, &installing);
        });
    }

    fn finish_install(
        release: Release,
        res: Result<Installed, String>,
        status: &Mutex<UpdateStatus>,
        waker: &Mutex<Option<WakeCallback>>,
        exit_flag: &AtomicBool,
        installing: &AtomicBool,
    ) {
        let next = match res {
            Ok(Installed::Swapped | Installed::InstallerFinished) => {
                installing.store(false, Ordering::Release);
                UpdateStatus::ReadyToRestart(release)
            }
            // Still installing until the app exits.
            Ok(Installed::InstallerStarted) => {
                exit_flag.store(true, Ordering::Release);
                UpdateStatus::Installing(release)
            }
            Err(e) => {
                installing.store(false, Ordering::Release);
                UpdateStatus::Failed(e)
            }
        };
        Self::publish(status, waker, next);
    }

    /// Installs an offline signed update from `artifact_path` on a background thread.
    pub fn install_offline(&self, release: Release, artifact_path: impl AsRef<Path>) {
        if self.installing.swap(true, Ordering::AcqRel) {
            return;
        }
        let installing = Arc::clone(&self.installing);
        let artifact_path = artifact_path.as_ref().to_path_buf();
        Self::publish(
            &self.status,
            &self.waker,
            UpdateStatus::Installing(release.clone()),
        );
        let updater = Arc::clone(&self.updater);
        let status = Arc::clone(&self.status);
        let waker = Arc::clone(&self.waker);
        let exit_flag = Arc::clone(&self.exit_requested);
        std::thread::spawn(move || {
            let res = guarded("install", || {
                updater
                    .install_offline(&release, &artifact_path)
                    .map_err(|e| e.to_string())
            });
            Self::finish_install(release, res, &status, &waker, &exit_flag, &installing);
        });
    }

    /// Applies a clicked [`UpdateBannerAction`] directly.
    pub fn handle_action(&self, action: UpdateBannerAction) {
        match action {
            UpdateBannerAction::None => {}
            UpdateBannerAction::Dismiss => {
                Self::publish(&self.status, &self.waker, UpdateStatus::Idle);
            }
            UpdateBannerAction::Install => {
                if let UpdateStatus::Available(r) = self.status() {
                    self.install(r);
                }
            }
            UpdateBannerAction::Restart => match relaunch(&self.updater.config.executable) {
                Ok(()) => self.exit_requested.store(true, Ordering::Release),
                Err(e) => Self::publish(
                    &self.status,
                    &self.waker,
                    UpdateStatus::Failed(format!("relaunch failed: {e}")),
                ),
            },
        }
    }
}

fn startup_to_status(startup: &Result<Startup, UpdateError>) -> UpdateStatus {
    match startup {
        Ok(Startup::RolledBack { bad, restored }) => UpdateStatus::RolledBack(format!(
            "Version {bad} did not start correctly, so {restored} was restored."
        )),
        Ok(Startup::RollbackUnavailable { bad, previous }) => UpdateStatus::Failed(format!(
            "Version {bad} did not start correctly, and {previous} could not be restored automatically. Reinstall {previous}."
        )),
        Err(e) => UpdateStatus::Failed(e.to_string()),
        Ok(_) => UpdateStatus::Idle,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::Size;
    use crate::kit::update_banner::update_banner;
    use crate::ui::{FrameInput, Program, TestHarness, Ui};
    use crate::widget::Button;
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    struct StaticFetch(HashMap<String, Vec<u8>>);
    impl Fetch for StaticFetch {
        fn fetch(&self, url: &str, _max: u64) -> Result<Option<Vec<u8>>, UpdateError> {
            Ok(self.0.get(url).cloned())
        }
    }

    struct ElmDemo;
    impl Program for ElmDemo {
        type Model = UpdateController<StaticFetch>;
        type Msg = UpdateMsg;

        fn update(model: &mut Self::Model, msg: Self::Msg) -> Task<Self::Msg> {
            model.update(msg)
        }

        fn view(model: &mut Self::Model, ui: &mut Ui<'_, Self::Msg>) {
            let status = model.banner_status();
            let action = update_banner(ui, &status);
            if let Some(msg) = model.message_for_action(action) {
                ui.pending.push(msg);
            }
            if ui.add(Button::new("Check").focusable(true)).clicked() {
                ui.pending.push(UpdateMsg::Check);
            }
            if model.should_exit() {
                ui.request_exit();
            }
        }
    }

    #[test]
    fn elm_controller_checks_and_displays_banner_in_test_harness() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("app.exe");
        std::fs::write(&exe, b"v1").unwrap();

        let target = current_target();
        let feed_url_str = format!("https://example.com/feed/stable/{target}.json");
        let feed = r#"{
            "version": "1.2.0",
            "channel": "stable",
            "format": "exe",
            "url": "https://example.com/dl/app-1.2.0.exe",
            "signature": "untrusted comment: test\nRWQfake\ntrusted comment: test\nfake",
            "notes": "Bug fixes"
        }"#
        .to_owned();
        let mut files = HashMap::new();
        files.insert(feed_url_str, feed.into_bytes());

        let cfg = UpdaterConfig::new(
            vec!["RWQfake".into()],
            "https://example.com/feed/{channel}/{target}.json",
            Channel::Stable,
            Version::new(1, 0, 0),
            &exe,
        );
        let (ctrl, startup) = UpdateController::new(Updater::new(cfg, StaticFetch(files)));
        assert_eq!(startup.unwrap(), Startup::Normal);

        let mut h = TestHarness::<ElmDemo>::new(ctrl, Size::new(640.0, 200.0));
        assert!(h.click_text("Check"));
        let start = Instant::now();
        while !matches!(h.app.model.status(), UpdateStatus::Available(_))
            && start.elapsed() < Duration::from_secs(5)
        {
            h.app.run_effects();
            std::thread::sleep(Duration::from_millis(5));
        }
        h.frame(&FrameInput::default());
        assert!(h.texts().iter().any(|t| t.contains("1.2.0")));
        assert!(h.texts().iter().any(|t| t.contains("Bug fixes")));

        assert!(h.click_text("Dismiss"));
        h.frame(&FrameInput::default());
        assert_eq!(h.app.model.status(), UpdateStatus::Idle);
    }
}
