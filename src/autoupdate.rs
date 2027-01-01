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

use crate::effect::{AbortHandle, Task};
pub use irui_autoupdate::policy::{ScheduleCheckpoint, UpdatePolicy, UpdateSchedule};

type PolicyError = Arc<Mutex<Option<String>>>;

fn load_schedule(
    config: &UpdaterConfig,
    update_required: bool,
) -> (Option<UpdateSchedule>, u64, PolicyError) {
    let mut schedule = config.check_interval_secs.map(UpdateSchedule::new);
    let error = Arc::new(Mutex::new(None));
    let mut snooze = 0;
    if let (Some(schedule), Some(path)) = (&mut schedule, &config.schedule_state_path) {
        match ScheduleCheckpoint::load(path) {
            Ok(Some(checkpoint)) => {
                snooze = checkpoint.restore(schedule);
                if update_required {
                    schedule.next_check_at = 0;
                    snooze = 0;
                }
            }
            Ok(None) => {}
            Err(failure) => set_policy_error(&error, failure),
        }
    }
    (schedule, snooze, error)
}

fn set_policy_error(slot: &PolicyError, failure: std::io::Error) {
    let message = format!("Update schedule could not be persisted or restored: {failure}");
    eprintln!("irui: {message}");
    *slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(message);
}

fn persist_schedule(
    schedule: &UpdateSchedule,
    snooze: u64,
    path: Option<&Path>,
    error: &PolicyError,
) {
    if let Some(path) = path {
        if let Err(failure) = ScheduleCheckpoint::new(schedule, snooze).save(path) {
            set_policy_error(error, failure);
        }
    }
}

fn guarded_content<M, R>(
    ui: &mut crate::Ui<'_, M>,
    required: bool,
    content: impl FnOnce(&mut crate::Ui<'_, M>) -> R,
) -> Option<R> {
    if required {
        ui.label("An update is required before you can continue. Use the update controls to install or check again.");
        None
    } else {
        Some(content(ui))
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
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
    /// Start periodic checks using the configured interval. Forward the returned
    /// task like other updater messages; it schedules one deadline at a time.
    StartSchedule,
    /// Internal scheduled check identified by its timer generation.
    ScheduledCheck(u64),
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
    restart_error: Option<String>,
    progress: Arc<SharedProgress>,
    exit_requested: bool,
    // Tracked apart from `status`, which Dismiss can change mid-job.
    checking: bool,
    installing: bool,
    schedule: Option<UpdateSchedule>,
    schedule_started: bool,
    schedule_timer: Option<(u64, AbortHandle)>,
    timer_generation: u64,
    check_dismissed: bool,
    snoozed_until: u64,
    policy_error: PolicyError,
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
        let (schedule, snoozed_until, policy_error) =
            load_schedule(&updater.config, updater.update_required());
        let controller = Self {
            updater: Arc::new(updater),
            status,
            restart_error: None,
            progress: Arc::default(),
            exit_requested: matches!(startup, Ok(Startup::RollbackStarted { .. })),
            checking: false,
            installing: false,
            schedule,
            schedule_started: false,
            schedule_timer: None,
            timer_generation: 0,
            check_dismissed: false,
            snoozed_until,
            policy_error,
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
        let status = banner_with_restart_error(&self.status(), self.restart_error.as_deref());
        if self.update_required() {
            UpdateBannerStatus::Required(Box::new(status))
        } else {
            status
        }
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
            UpdateBannerAction::Retry => Some(UpdateMsg::CheckNow),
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
            UpdateMsg::StartSchedule => {
                if self.schedule_started || self.schedule.is_none() {
                    return Task::none();
                }
                self.schedule_started = true;
                self.next_scheduled_check()
            }
            UpdateMsg::ScheduledCheck(generation) => {
                if generation != self.timer_generation || self.schedule_timer.take().is_none() {
                    return Task::none();
                }
                let Some(schedule) = &self.schedule else {
                    return Task::none();
                };
                let now = now_secs();
                if !schedule.is_due(now) {
                    return self.next_scheduled_check();
                }
                if matches!(self.status, UpdateStatus::ReadyToRestart(_)) {
                    return Task::none();
                }
                if self.checking || self.installing {
                    return self.schedule_check_at(now.saturating_add(1));
                }
                self.spawn_check(false)
            }
            UpdateMsg::Check => self.spawn_check(false),
            UpdateMsg::CheckNow => self.spawn_check(true),
            UpdateMsg::Checked(res) => {
                self.checking = false;
                if let Some(schedule) = &mut self.schedule {
                    record_check(schedule, self.snoozed_until, res.is_ok());
                    persist_schedule(
                        schedule,
                        self.snoozed_until,
                        self.updater.config.schedule_state_path.as_deref(),
                        &self.policy_error,
                    );
                }
                if !self.check_dismissed
                    && !self.installing
                    && !matches!(self.status, UpdateStatus::ReadyToRestart(_))
                {
                    self.status = check_status(res);
                }
                self.next_scheduled_check()
            }
            UpdateMsg::Install(release) => {
                if matches!(self.status, UpdateStatus::ReadyToRestart(_))
                    || std::mem::replace(&mut self.installing, true)
                {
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
                if matches!(self.status, UpdateStatus::ReadyToRestart(_))
                    || std::mem::replace(&mut self.installing, true)
                {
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
                self.next_scheduled_check()
            }
            UpdateMsg::Restart => {
                match relaunch(&self.updater.config.executable) {
                    Ok(()) => {
                        self.exit_requested = true;
                        self.restart_error = None;
                    }
                    Err(e) => record_restart_failure(&mut self.status, &mut self.restart_error, e),
                }
                Task::none()
            }
            UpdateMsg::Dismiss => {
                if self.updater.update_required()
                    || matches!(self.status, UpdateStatus::ReadyToRestart(_))
                {
                    return Task::none();
                }
                if let Some(schedule) = &mut self.schedule {
                    self.snoozed_until = now_secs().saturating_add(self.updater.config.snooze_secs);
                    schedule.snooze(now_secs(), self.updater.config.snooze_secs);
                    persist_schedule(
                        schedule,
                        self.snoozed_until,
                        self.updater.config.schedule_state_path.as_deref(),
                        &self.policy_error,
                    );
                }
                self.check_dismissed = self.checking;
                self.status = UpdateStatus::Idle;
                self.next_scheduled_check()
            }
        }
    }

    /// Whether the application must block normal operation until updated.
    pub fn update_required(&self) -> bool {
        self.updater.update_required()
    }

    /// Render application content only when the mandatory-version policy permits it.
    /// Keep update banners/actions outside this closure so recovery stays available.
    pub fn guard<M, R>(
        &self,
        ui: &mut crate::Ui<'_, M>,
        content: impl FnOnce(&mut crate::Ui<'_, M>) -> R,
    ) -> Option<R> {
        guarded_content(ui, self.update_required(), content)
    }

    /// Last checkpoint I/O/format error, retained independently of install status.
    pub fn policy_error(&self) -> Option<String> {
        self.policy_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn next_scheduled_check(&mut self) -> Task<UpdateMsg> {
        if !self.schedule_started {
            return Task::none();
        }
        if matches!(self.status, UpdateStatus::ReadyToRestart(_)) || self.exit_requested {
            if let Some((_, handle)) = self.schedule_timer.take() {
                handle.abort();
            }
            return Task::none();
        }
        self.schedule
            .as_ref()
            .map(|schedule| schedule.next_check_at)
            .map_or_else(Task::none, |deadline| self.schedule_check_at(deadline))
    }

    fn schedule_check_at(&mut self, deadline: u64) -> Task<UpdateMsg> {
        if self
            .schedule_timer
            .as_ref()
            .is_some_and(|(at, _)| *at == deadline)
        {
            return Task::none();
        }
        if let Some((_, handle)) = self.schedule_timer.take() {
            handle.abort();
        }
        self.timer_generation = self.timer_generation.wrapping_add(1);
        let (task, handle) = Task::after(
            std::time::Duration::from_secs(deadline.saturating_sub(now_secs())),
            UpdateMsg::ScheduledCheck(self.timer_generation),
        )
        .abortable();
        self.schedule_timer = Some((deadline, handle));
        task
    }

    fn spawn_check(&mut self, ignore_rollout: bool) -> Task<UpdateMsg> {
        if self.checking
            || self.installing
            || matches!(self.status, UpdateStatus::ReadyToRestart(_))
        {
            return Task::none();
        }
        self.checking = true;
        self.check_dismissed = false;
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

fn record_check(schedule: &mut UpdateSchedule, snoozed_until: u64, success: bool) {
    let now = now_secs();
    if success {
        schedule.record_success(now);
    } else {
        schedule.record_failure(now);
    }
    schedule.next_check_at = schedule.next_check_at.max(snoozed_until);
}

fn check_status(result: Result<CheckOutcome, String>) -> UpdateStatus {
    match result {
        Ok(CheckOutcome::UpToDate) => UpdateStatus::UpToDate,
        Ok(CheckOutcome::Available(release)) => UpdateStatus::Available(release),
        Ok(CheckOutcome::ReinstallRequired(release)) => UpdateStatus::ReinstallRequired(release),
        Ok(CheckOutcome::ManagedBySystem { release, manager }) => {
            UpdateStatus::ManagedBySystem { release, manager }
        }
        Err(error) => UpdateStatus::Failed(error),
    }
}

fn record_restart_failure(
    status: &mut UpdateStatus,
    restart_error: &mut Option<String>,
    error: std::io::Error,
) {
    let message = format!("Relaunch failed: {error}");
    if matches!(status, UpdateStatus::ReadyToRestart(_)) {
        *restart_error = Some(message);
    } else {
        *status = UpdateStatus::Failed(message);
    }
}

fn banner_with_restart_error(status: &UpdateStatus, error: Option<&str>) -> UpdateBannerStatus {
    if let (UpdateStatus::ReadyToRestart(release), Some(message)) = (status, error) {
        UpdateBannerStatus::RestartFailed {
            version: release.version.to_string(),
            message: message.to_owned(),
        }
    } else {
        status.to_banner_status()
    }
}

type WakeCallback = Arc<dyn Fn() + Send + Sync>;

struct ScheduledState {
    path: Option<PathBuf>,
    policy_error: PolicyError,
    schedule: UpdateSchedule,
    stopped: bool,
    snoozed_until: u64,
}

type ScheduledChecks = Arc<(Mutex<ScheduledState>, std::sync::Condvar)>;

struct ImmediateState {
    status: UpdateStatus,
    restart_error: Option<String>,
    checking: bool,
    check_dismissed: bool,
}

impl ImmediateState {
    fn begin_check(&mut self, installing: &AtomicBool) -> bool {
        if self.checking
            || installing.load(Ordering::Acquire)
            || matches!(self.status, UpdateStatus::ReadyToRestart(_))
        {
            return false;
        }
        self.checking = true;
        self.check_dismissed = false;
        self.status = UpdateStatus::Checking;
        true
    }
}

/// Immediate-mode auto-updater safe to hold inside [`irui::app`](crate::app)
/// and [`ImmediateApp`](crate::ImmediateApp) state.
///
/// Background checks and downloads run on plain `std::thread`s without an async
/// runtime and write updates into a lock-protected status slot; attach an
/// optional wake callback via [`ImmediateUpdater::set_waker`] to wake a
/// sleeping host loop immediately when status or download progress changes.
pub struct ImmediateUpdater<F: Fetch + Send + Sync + 'static> {
    updater: Arc<Updater<F>>,
    status: Arc<Mutex<ImmediateState>>,
    waker: Arc<Mutex<Option<WakeCallback>>>,
    exit_requested: Arc<AtomicBool>,
    installing: Arc<AtomicBool>,
    schedule: Option<ScheduledChecks>,
    policy_error: PolicyError,
}

impl<F: Fetch + Send + Sync + 'static> ImmediateUpdater<F> {
    /// Runs startup rollback/repair checks and creates the immediate-mode handle.
    pub fn new(updater: Updater<F>) -> (Self, Result<Startup, UpdateError>) {
        let startup = updater.on_startup();
        let status = Arc::new(Mutex::new(ImmediateState {
            status: startup_to_status(&startup),
            restart_error: None,
            checking: false,
            check_dismissed: false,
        }));
        let exit_requested = Arc::new(AtomicBool::new(matches!(
            startup,
            Ok(Startup::RollbackStarted { .. })
        )));
        let (restored, snoozed_until, policy_error) =
            load_schedule(&updater.config, updater.update_required());
        let schedule = restored.map(|schedule| {
            Arc::new((
                Mutex::new(ScheduledState {
                    schedule,
                    stopped: false,
                    snoozed_until,
                    path: updater.config.schedule_state_path.clone(),
                    policy_error: policy_error.clone(),
                }),
                std::sync::Condvar::new(),
            ))
        });
        let handle = Self {
            updater: Arc::new(updater),
            status,
            waker: Arc::default(),
            exit_requested,
            installing: Arc::default(),
            schedule,
            policy_error,
        };
        handle.start_schedule();
        (handle, startup)
    }

    fn start_schedule(&self) {
        let Some(schedule) = self.schedule.clone() else {
            return;
        };
        let updater = self.updater.clone();
        let status = self.status.clone();
        let waker = self.waker.clone();
        let installing = self.installing.clone();
        std::thread::spawn(move || loop {
            let (state, changed) = &*schedule;
            let guard = state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.stopped {
                break;
            }
            let wait = guard.schedule.next_check_at.saturating_sub(now_secs());
            let mut current = status
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if matches!(current.status, UpdateStatus::ReadyToRestart(_)) {
                drop(current);
                let wait = wait.max(guard.schedule.interval_secs);
                let _ = changed
                    .wait_timeout(guard, std::time::Duration::from_secs(wait))
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                continue;
            }
            if wait > 0 || !current.begin_check(&installing) {
                drop(current);
                let _ = changed
                    .wait_timeout(guard, std::time::Duration::from_secs(wait.max(1)))
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                continue;
            }
            drop(current);
            drop(guard);
            Self::wake(&waker);
            let result = guarded("scheduled check", || {
                updater.check().map_err(|e| e.to_string())
            });
            Self::finish_check(Some(&schedule), &status, &installing, result);
            Self::wake(&waker);
        });
    }

    /// Whether normal application operation must wait for an update.
    pub fn update_required(&self) -> bool {
        self.updater.update_required()
    }

    /// Render application content only when the mandatory-version policy permits it.
    /// Keep update banners/actions outside this closure so recovery stays available.
    pub fn guard<M, R>(
        &self,
        ui: &mut crate::Ui<'_, M>,
        content: impl FnOnce(&mut crate::Ui<'_, M>) -> R,
    ) -> Option<R> {
        guarded_content(ui, self.update_required(), content)
    }

    /// Last checkpoint I/O/format error, retained independently of install status.
    pub fn policy_error(&self) -> Option<String> {
        self.policy_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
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
        status: &Mutex<ImmediateState>,
        waker: &Mutex<Option<WakeCallback>>,
        next: UpdateStatus,
    ) {
        status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .status = next;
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
            .status
            .clone()
    }

    /// Banner status ready for [`crate::kit::update_banner()`].
    pub fn banner_status(&self) -> UpdateBannerStatus {
        let status = {
            let current = self
                .status
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            banner_with_restart_error(&current.status, current.restart_error.as_deref())
        };
        if self.update_required() {
            UpdateBannerStatus::Required(Box::new(status))
        } else {
            status
        }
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
        if !self
            .status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .begin_check(&self.installing)
        {
            return;
        }
        Self::wake(&self.waker);
        let installing = Arc::clone(&self.installing);
        let updater = Arc::clone(&self.updater);
        let status = Arc::clone(&self.status);
        let waker = Arc::clone(&self.waker);
        let schedule = self.schedule.clone();
        std::thread::spawn(move || {
            let outcome = guarded("check", || {
                updater
                    .check_with_options(ignore_rollout)
                    .map_err(|e| e.to_string())
            });
            Self::finish_check(schedule.as_ref(), &status, &installing, outcome);
            Self::wake(&waker);
        });
    }

    fn finish_check(
        schedule: Option<&ScheduledChecks>,
        status: &Mutex<ImmediateState>,
        installing: &AtomicBool,
        result: Result<CheckOutcome, String>,
    ) {
        // Take the schedule lock first, as the scheduler and Dismiss do.
        let mut scheduled = schedule.map(|schedule| {
            schedule
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        if let Some(state) = scheduled.as_deref_mut().filter(|state| !state.stopped) {
            let snoozed_until = state.snoozed_until;
            record_check(&mut state.schedule, snoozed_until, result.is_ok());
            persist_schedule(
                &state.schedule,
                state.snoozed_until,
                state.path.as_deref(),
                &state.policy_error,
            );
        }
        let mut current = status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !scheduled.as_ref().is_some_and(|state| state.stopped)
            && !current.check_dismissed
            && !installing.load(Ordering::Acquire)
            && !matches!(current.status, UpdateStatus::ReadyToRestart(_))
        {
            current.status = check_status(result);
        }
        current.checking = false;
        if let Some(schedule) = schedule {
            schedule.1.notify_all();
        }
    }

    /// Downloads, verifies, and installs `release` on a background thread.
    /// Ignored while another install is running.
    pub fn install(&self, release: Release) {
        if !self.begin_install(&release) {
            return;
        }
        let installing = Arc::clone(&self.installing);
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

    fn begin_install(&self, release: &Release) -> bool {
        {
            let mut current = self
                .status
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if matches!(current.status, UpdateStatus::ReadyToRestart(_))
                || self.installing.swap(true, Ordering::AcqRel)
            {
                return false;
            }
            current.status = UpdateStatus::Installing(release.clone());
        }
        Self::wake(&self.waker);
        true
    }

    fn finish_install(
        release: Release,
        res: Result<Installed, String>,
        status: &Mutex<ImmediateState>,
        waker: &Mutex<Option<WakeCallback>>,
        exit_flag: &AtomicBool,
        installing: &AtomicBool,
    ) {
        let still_installing = matches!(res, Ok(Installed::InstallerStarted));
        let next = match res {
            Ok(Installed::Swapped | Installed::InstallerFinished) => {
                UpdateStatus::ReadyToRestart(release)
            }
            // Still installing until the app exits.
            Ok(Installed::InstallerStarted) => {
                exit_flag.store(true, Ordering::Release);
                UpdateStatus::Installing(release)
            }
            Err(e) => UpdateStatus::Failed(e),
        };
        {
            let mut current = status
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            current.status = next;
            installing.store(still_installing, Ordering::Release);
        }
        Self::wake(waker);
    }

    /// Installs an offline signed update from `artifact_path` on a background thread.
    pub fn install_offline(&self, release: Release, artifact_path: impl AsRef<Path>) {
        if !self.begin_install(&release) {
            return;
        }
        let installing = Arc::clone(&self.installing);
        let artifact_path = artifact_path.as_ref().to_path_buf();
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
            UpdateBannerAction::Retry => self.check(true),
            UpdateBannerAction::Dismiss => {
                if self.update_required() {
                    return;
                }
                {
                    let mut scheduled = self.schedule.as_ref().map(|schedule| {
                        schedule
                            .0
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                    });
                    let mut current = self
                        .status
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if matches!(current.status, UpdateStatus::ReadyToRestart(_)) {
                        return;
                    }
                    if let Some(state) = &mut scheduled {
                        let now = now_secs();
                        let snooze = self.updater.config.snooze_secs;
                        state.snoozed_until = now.saturating_add(snooze);
                        state.schedule.snooze(now, snooze);
                        persist_schedule(
                            &state.schedule,
                            state.snoozed_until,
                            state.path.as_deref(),
                            &state.policy_error,
                        );
                    }
                    current.check_dismissed = current.checking;
                    current.status = UpdateStatus::Idle;
                    if let Some(schedule) = &self.schedule {
                        schedule.1.notify_all();
                    }
                }
                Self::wake(&self.waker);
            }
            UpdateBannerAction::Install => {
                if let UpdateStatus::Available(r) = self.status() {
                    self.install(r);
                }
            }
            UpdateBannerAction::Restart => {
                let result = relaunch(&self.updater.config.executable);
                {
                    let mut current = self
                        .status
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let ImmediateState {
                        status,
                        restart_error,
                        ..
                    } = &mut *current;
                    match result {
                        Ok(()) => {
                            self.exit_requested.store(true, Ordering::Release);
                            *restart_error = None;
                        }
                        Err(e) => record_restart_failure(status, restart_error, e),
                    }
                }
                Self::wake(&self.waker);
            }
        }
    }
}

impl<F: Fetch + Send + Sync + 'static> Drop for ImmediateUpdater<F> {
    fn drop(&mut self) {
        if let Some(schedule) = &self.schedule {
            schedule
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .stopped = true;
            schedule.1.notify_all();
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
    #[test]
    fn schedules_survive_controller_restart_and_errors_remain_observable() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = UpdaterConfig::new(
            vec![],
            "https://example.com/feed",
            Channel::Stable,
            Version::new(1, 0, 0),
            dir.path().join("app"),
        );
        cfg.check_interval_secs = Some(60);
        cfg.snooze_secs = 600;
        cfg.schedule_state_path = Some(dir.path().join("schedule.json"));
        let (mut first, _) =
            UpdateController::new(Updater::new(cfg.clone(), StaticFetch(HashMap::new())));
        let _ = first.update(UpdateMsg::Dismiss);
        let _ = first.update(UpdateMsg::Checked(Err("offline".into())));
        let expected = first.schedule.clone();
        let snooze = first.snoozed_until;
        drop(first);
        let (second, _) =
            UpdateController::new(Updater::new(cfg.clone(), StaticFetch(HashMap::new())));
        assert_eq!(second.schedule, expected);
        assert_eq!(second.snoozed_until, snooze);
        let (immediate, _) =
            ImmediateUpdater::new(Updater::new(cfg.clone(), StaticFetch(HashMap::new())));
        {
            let schedule = immediate.schedule.as_ref().unwrap().0.lock().unwrap();
            assert_eq!(Some(schedule.schedule.clone()), expected);
            assert_eq!(schedule.snoozed_until, snooze);
        }
        immediate.handle_action(UpdateBannerAction::Dismiss);
        let checkpoint = ScheduleCheckpoint::load(cfg.schedule_state_path.as_ref().unwrap())
            .unwrap()
            .unwrap();
        let mut restored = UpdateSchedule::new(120);
        assert!(checkpoint.restore(&mut restored) >= snooze);
        assert_eq!(restored.interval_secs, 120);
        drop(immediate);
        drop(second);
        std::fs::write(cfg.schedule_state_path.as_ref().unwrap(), b"invalid").unwrap();
        let (broken, _) =
            UpdateController::new(Updater::new(cfg.clone(), StaticFetch(HashMap::new())));
        assert!(broken.policy_error().unwrap().contains("schedule"));
        let blocked_path = dir.path().join("blocked-schedule.json");
        cfg.schedule_state_path = Some(blocked_path.clone());
        let (mut unwritable, _) =
            UpdateController::new(Updater::new(cfg, StaticFetch(HashMap::new())));
        assert!(unwritable.policy_error().is_none());
        // Loading the missing path succeeds; saving cannot replace a directory.
        std::fs::create_dir(&blocked_path).unwrap();
        let _ = unwritable.update(UpdateMsg::Dismiss);
        assert!(unwritable.policy_error().is_some());
    }

    #[test]
    fn mandatory_startup_checks_ignore_the_restored_deadline_and_snooze() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = UpdaterConfig::new(
            vec![],
            "https://example.com/feed",
            Channel::Stable,
            Version::new(1, 0, 0),
            dir.path().join("app"),
        );
        cfg.check_interval_secs = Some(60);
        cfg.policy = Some(UpdatePolicy {
            mandatory_below: Some(Version::new(2, 0, 0)),
            ..Default::default()
        });
        let path = dir.path().join("schedule.json");
        let now = now_secs();
        let mut saved = UpdateSchedule::new(60);
        saved.record_failure(now);
        ScheduleCheckpoint::new(&saved, now + 3600)
            .save(&path)
            .unwrap();
        cfg.schedule_state_path = Some(path);

        let (mut controller, _) =
            UpdateController::new(Updater::new(cfg, StaticFetch(HashMap::new())));
        assert!(controller.policy_error().is_none());
        let schedule = controller.schedule.as_ref().unwrap();
        assert!(schedule.is_due(now_secs()));
        assert_eq!(schedule.consecutive_failures, saved.consecutive_failures);
        assert_eq!(controller.snoozed_until, 0);
        assert!(!controller.update(UpdateMsg::StartSchedule).is_none());
        assert_eq!(controller.schedule_timer.as_ref().unwrap().0, 0);
    }

    #[test]
    fn mandatory_guard_omits_normal_controls_and_retains_update_actions() {
        struct Guarded;
        impl Program for Guarded {
            type Model = UpdateController<StaticFetch>;
            type Msg = UpdateMsg;
            fn update(model: &mut Self::Model, msg: UpdateMsg) -> Task<UpdateMsg> {
                model.update(msg)
            }
            fn view(model: &mut Self::Model, ui: &mut Ui<'_, UpdateMsg>) {
                model.guard(ui, |ui| {
                    ui.button("Normal action");
                });
                ui.button("Check for update");
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = UpdaterConfig::new(
            vec![],
            "https://example.com/feed",
            Channel::Stable,
            Version::new(1, 0, 0),
            dir.path().join("app"),
        );
        cfg.policy = Some(UpdatePolicy {
            mandatory_below: Some(Version::new(2, 0, 0)),
            ..Default::default()
        });
        let (controller, _) = UpdateController::new(Updater::new(cfg, StaticFetch(HashMap::new())));
        let mut harness = TestHarness::<Guarded>::new(controller, Size::new(640.0, 240.0));
        assert!(!harness.click_text("Normal action"));
        assert!(harness.click_text("Check for update"));
        assert!(harness
            .texts()
            .iter()
            .any(|text| text.contains("required before")));
        let mut cfg = harness.app.model.updater.config.clone();
        cfg.current_version = Version::new(2, 0, 0);
        harness.app.model.updater = Arc::new(Updater::new(cfg, StaticFetch(HashMap::new())));
        harness.frame(&FrameInput::default());
        assert!(harness.click_text("Normal action"));
    }

    #[test]
    fn scheduled_controller_respects_snooze_and_offers_mandatory_retry() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = UpdaterConfig::new(
            vec![],
            "https://example.com/feed",
            Channel::Stable,
            Version::new(1, 0, 0),
            dir.path().join("app"),
        );
        cfg.check_interval_secs = Some(60);
        cfg.snooze_secs = 600;
        let (mut controller, _) =
            UpdateController::new(Updater::new(cfg, StaticFetch(HashMap::new())));
        assert!(!controller.update(UpdateMsg::StartSchedule).is_none());
        assert!(controller.update(UpdateMsg::StartSchedule).is_none());
        let _ = controller.update(UpdateMsg::CheckNow);
        let _ = controller.update(UpdateMsg::Dismiss);
        let deadline = controller.schedule.as_ref().unwrap().next_check_at;
        assert!(deadline >= now_secs() + 599);
        let _ = controller.update(UpdateMsg::Checked(Err("offline".into())));
        assert_eq!(controller.status(), UpdateStatus::Idle);
        assert!(controller.schedule.as_ref().unwrap().next_check_at >= deadline);
        assert_eq!(
            controller.schedule.as_ref().unwrap().consecutive_failures,
            1
        );
        controller.updater = Arc::new({
            let mut cfg = controller.updater.config.clone();
            cfg.policy = Some(UpdatePolicy {
                mandatory_below: Some(Version::new(2, 0, 0)),
                ..Default::default()
            });
            Updater::new(cfg, StaticFetch(HashMap::new()))
        });
        controller.status = UpdateStatus::Failed("mandatory".into());
        let _ = controller.update(UpdateMsg::Dismiss);
        assert_eq!(controller.status, UpdateStatus::Failed("mandatory".into()));
        let mut harness = TestHarness::<ElmDemo>::new(controller, Size::new(640.0, 240.0));
        assert!(!harness.click_text("Dismiss"));
        assert!(harness.click_text("Retry check"));
        let deadline = Instant::now() + Duration::from_secs(3);
        while harness.app.model.status() != UpdateStatus::UpToDate && Instant::now() < deadline {
            harness.app.run_effects();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(harness.app.model.status(), UpdateStatus::UpToDate);
        assert!(harness.app.model.update_required());

        let mut cfg = harness.app.model.updater.config.clone();
        cfg.check_interval_secs = None;
        let (handle, _) = ImmediateUpdater::new(Updater::new(cfg, StaticFetch(HashMap::new())));
        handle.status.lock().unwrap().status = UpdateStatus::Failed("offline".into());
        handle.handle_action(UpdateBannerAction::Retry);
        let deadline = Instant::now() + Duration::from_secs(3);
        while handle.status() == UpdateStatus::Checking && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(handle.status(), UpdateStatus::UpToDate);
        assert!(handle.update_required());
    }

    #[test]
    fn manual_recovery_replaces_the_elm_backoff_timer() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = UpdaterConfig::new(
            vec![],
            "https://example.com/feed",
            Channel::Stable,
            Version::new(1, 0, 0),
            dir.path().join("app"),
        );
        cfg.check_interval_secs = Some(60);
        let (mut controller, _) =
            UpdateController::new(Updater::new(cfg, StaticFetch(HashMap::new())));
        controller.schedule.as_mut().unwrap().next_check_at = now_secs() + 960;
        let _ = controller.update(UpdateMsg::StartSchedule);
        let old_generation = controller.timer_generation;
        let (old_deadline, old_handle) = controller.schedule_timer.clone().unwrap();

        let _ = controller.update(UpdateMsg::CheckNow);
        assert!(!controller
            .update(UpdateMsg::Checked(Ok(CheckOutcome::UpToDate)))
            .is_none());
        assert!(old_handle.is_aborted());
        assert!(controller.schedule_timer.as_ref().unwrap().0 < old_deadline);
        assert!(controller
            .update(UpdateMsg::ScheduledCheck(old_generation))
            .is_none());
        assert!(controller.schedule_timer.is_some());
    }

    #[test]
    fn completed_install_survives_late_checks_and_relaunch_failure() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = UpdaterConfig::new(
            vec![],
            "https://example.com/feed",
            Channel::Stable,
            Version::new(1, 0, 0),
            dir.path().join("app"),
        );
        cfg.check_interval_secs = Some(60);
        let (mut controller, _) =
            UpdateController::new(Updater::new(cfg.clone(), StaticFetch(HashMap::new())));
        let release = irui_autoupdate::parse_release(
            r#"{
            "version": "2.0.0", "channel": "stable", "format": "exe",
            "url": "https://example.com/app.exe", "signature": "unused"
        }"#,
            Channel::Stable,
        )
        .unwrap();
        let _ = controller.update(UpdateMsg::StartSchedule);
        let generation = controller.timer_generation;
        assert!(!controller
            .update(UpdateMsg::ScheduledCheck(generation))
            .is_none());

        let _ = controller.update(UpdateMsg::Installed(
            release.clone(),
            Ok(Installed::Swapped),
        ));
        let _ = controller.update(UpdateMsg::Checked(Ok(CheckOutcome::UpToDate)));
        let _ = controller.update(UpdateMsg::Restart); // The executable does not exist.
        let _ = controller.update(UpdateMsg::Checked(Ok(CheckOutcome::UpToDate)));
        assert_eq!(
            controller.status(),
            UpdateStatus::ReadyToRestart(release.clone())
        );
        assert!(matches!(
            controller.banner_status(),
            UpdateBannerStatus::RestartFailed { .. }
        ));
        assert!(!controller.should_exit());
        assert!(controller.schedule_timer.is_none());
        assert!(controller.update(UpdateMsg::CheckNow).is_none());

        cfg.check_interval_secs = None;
        let (immediate, _) = ImmediateUpdater::new(Updater::new(cfg, StaticFetch(HashMap::new())));
        ImmediateUpdater::<StaticFetch>::finish_install(
            release.clone(),
            Ok(Installed::Swapped),
            &immediate.status,
            &immediate.waker,
            &immediate.exit_requested,
            &immediate.installing,
        );
        immediate.handle_action(UpdateBannerAction::Restart);
        immediate.check(true);
        assert_eq!(immediate.status(), UpdateStatus::ReadyToRestart(release));
        assert!(matches!(
            immediate.banner_status(),
            UpdateBannerStatus::RestartFailed { .. }
        ));
        assert!(!immediate.should_exit());
    }

    #[test]
    fn immediate_scheduler_runs_without_polling_and_stops_on_drop() {
        struct CountFetch(
            Arc<std::sync::atomic::AtomicUsize>,
            Mutex<std::sync::mpsc::Receiver<()>>,
        );
        impl Fetch for CountFetch {
            fn fetch(&self, _: &str, _: u64) -> Result<Option<Vec<u8>>, UpdateError> {
                if self.0.fetch_add(1, Ordering::AcqRel) > 0 {
                    self.1
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(30))
                        .unwrap();
                }
                Ok(None)
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = UpdaterConfig::new(
            vec![],
            "https://example.com/feed",
            Channel::Stable,
            Version::new(1, 0, 0),
            dir.path().join("app"),
        );
        cfg.check_interval_secs = Some(3600);
        let path = dir.path().join("schedule.json");
        cfg.schedule_state_path = Some(path.clone());
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (release_check, wait_for_release) = std::sync::mpsc::channel();
        let (handle, _) = ImmediateUpdater::new(Updater::new(
            cfg,
            CountFetch(hits.clone(), Mutex::new(wait_for_release)),
        ));
        let (wake, wakes) = std::sync::mpsc::channel();
        handle.set_waker(move || {
            let _ = wake.send(());
        });
        let wait_until = |ready: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(30);
            while !ready() {
                wakes
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .expect("updater did not publish completion before the test deadline");
            }
        };
        wait_until(&|| handle.status() == UpdateStatus::UpToDate);
        assert_eq!(handle.status(), UpdateStatus::UpToDate);
        assert_eq!(hits.load(Ordering::Acquire), 1);
        let schedule = handle.schedule.as_ref().unwrap().clone();
        let old_deadline = {
            let mut state = schedule.0.lock().unwrap();
            state.schedule.record_failure(now_secs());
            state.schedule.next_check_at
        };
        handle.check(true);
        handle.handle_action(UpdateBannerAction::Dismiss);
        release_check.send(()).unwrap();
        wait_until(&|| !handle.status.lock().unwrap().checking);
        assert!(!handle.status.lock().unwrap().checking);
        assert_eq!(hits.load(Ordering::Acquire), 2);
        assert_eq!(handle.status(), UpdateStatus::Idle);
        {
            let state = schedule.0.lock().unwrap();
            assert!(state.snoozed_until > now_secs());
            assert!(state.schedule.next_check_at >= state.snoozed_until);
            assert!(state.schedule.next_check_at < old_deadline);
            assert_eq!(state.schedule.consecutive_failures, 0);
        }
        // Let another owner write the checkpoint before the old check completes.
        handle.check(true);
        let status = handle.status.clone();
        drop(handle);
        assert!(schedule.0.lock().unwrap().stopped);
        let replacement = ScheduleCheckpoint::new(&UpdateSchedule::new(60), now_secs() + 60);
        replacement.save(&path).unwrap();
        release_check.send(()).unwrap();
        wait_until(&|| !status.lock().unwrap().checking);
        assert!(!status.lock().unwrap().checking);
        assert_eq!(hits.load(Ordering::Acquire), 3);
        assert_eq!(ScheduleCheckpoint::load(&path).unwrap(), Some(replacement));
    }
}
