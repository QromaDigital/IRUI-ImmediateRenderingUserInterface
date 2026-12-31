//! Ready-made auto-update status banner built on the public [`Ui`] API.
//!
//! Works with any app shape (`Program`, `ImmediateApp`, `ViewProgram`) and has
//! zero networking or cryptography dependencies: pass an [`UpdateBannerStatus`]
//! and react to the returned [`UpdateBannerAction`].
//!
//! When the `autoupdate` feature is enabled on the `irui` facade crate,
//! `UpdateStatus` converts directly into [`UpdateBannerStatus`].

use crate::ui::Ui;
use crate::widget::Button;
use irui_core::geom::{Align, Edges, Justify, Shadow, Style};

/// Visual state displayed by [`update_banner`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum UpdateBannerStatus {
    /// Banner is not shown (draws zero nodes).
    #[default]
    Hidden,
    /// Mandatory update state: shows its inner status without a Dismiss action.
    Required(Box<UpdateBannerStatus>),
    /// Checking an update feed in the background.
    Checking,
    /// Already running the latest version.
    UpToDate,
    /// A newer signed release is available to install.
    Available {
        /// Semantic version string (e.g. `"1.2.0"`).
        version: String,
        /// Optional release notes summary.
        notes: Option<String>,
    },
    /// Downloading and verifying an update artifact.
    Downloading {
        /// Version being downloaded.
        version: String,
        /// Bytes downloaded so far.
        downloaded_bytes: u64,
        /// Total bytes when known from the server or delta metadata.
        total_bytes: Option<u64>,
    },
    /// Applying the verified update on disk.
    Installing {
        /// Version being installed.
        version: String,
    },
    /// A newer version exists but is incompatible with in-place updates.
    ReinstallRequired {
        /// Version that requires a manual reinstall.
        version: String,
    },
    /// A newer version exists, but this install is managed by a system package manager.
    ManagedBySystem {
        /// Latest available version.
        version: String,
    },
    /// Update is staged/installed and waiting for the user to restart.
    ReadyToRestart {
        /// Installed version ready to launch.
        version: String,
    },
    /// The update is installed and a restart attempt failed.
    RestartFailed {
        /// Installed version ready to launch.
        version: String,
        /// Human-readable relaunch error.
        message: String,
    },
    /// The previous update failed health confirmation and was rolled back.
    RolledBack {
        /// Human-readable rollback summary.
        message: String,
    },
    /// Checking or installing failed.
    Failed {
        /// Human-readable error message.
        message: String,
    },
}

/// User action returned by [`update_banner`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateBannerAction {
    /// No button was pressed this frame.
    None,
    /// User clicked the **Install update** button.
    Install,
    /// User clicked the **Restart now** button.
    Restart,
    /// User clicked **Retry check** after a mandatory update failed.
    Retry,
    /// User clicked the **Dismiss** button.
    Dismiss,
}

/// Renders an accessible, theme-aware update status bar and returns any action
/// clicked this frame.
///
/// Draws nothing (zero nodes, zero layout cost) when `status` is
/// [`UpdateBannerStatus::Hidden`].
pub fn update_banner<M>(ui: &mut Ui<'_, M>, status: &UpdateBannerStatus) -> UpdateBannerAction {
    let mut status = status;
    let mut is_required = false;
    while let UpdateBannerStatus::Required(inner) = status {
        status = inner;
        is_required = true;
    }
    if matches!(status, UpdateBannerStatus::Hidden) {
        return UpdateBannerAction::None;
    }

    let theme = *ui.theme();
    let (message, notes, accent, show_install, show_restart, show_dismiss, progress) = match status
    {
        UpdateBannerStatus::Hidden | UpdateBannerStatus::Required(_) => unreachable!(),
        UpdateBannerStatus::Checking => (
            "Checking for updates...".to_owned(),
            None,
            theme.accent,
            false,
            false,
            false,
            None,
        ),
        UpdateBannerStatus::UpToDate => (
            "You are running the latest version.".to_owned(),
            None,
            theme.success,
            false,
            false,
            true,
            None,
        ),
        UpdateBannerStatus::Available { version, notes } => (
            format!("Version {version} is available."),
            notes.as_deref(),
            theme.accent,
            true,
            false,
            true,
            None,
        ),
        UpdateBannerStatus::Downloading {
            version,
            downloaded_bytes,
            total_bytes,
        } => {
            let (msg, frac) = match total_bytes {
                Some(total) if *total > 0 => {
                    let f = (*downloaded_bytes as f64 / *total as f64).clamp(0.0, 1.0);
                    (
                        format!("Downloading version {version} ({:.0}%)...", f * 100.0),
                        Some(f),
                    )
                }
                _ => (
                    format!(
                        "Downloading version {version} ({} KiB)...",
                        downloaded_bytes / 1024
                    ),
                    None,
                ),
            };
            (msg, None, theme.accent, false, false, false, frac)
        }
        UpdateBannerStatus::Installing { version } => (
            format!("Installing version {version}..."),
            None,
            theme.accent,
            false,
            false,
            false,
            None,
        ),
        UpdateBannerStatus::ReinstallRequired { version } => (
            format!("Version {version} requires a fresh download from the website."),
            None,
            theme.warning,
            false,
            false,
            true,
            None,
        ),
        UpdateBannerStatus::ManagedBySystem { version } => (
            format!("Version {version} is available through your system package manager."),
            None,
            theme.accent,
            false,
            false,
            true,
            None,
        ),
        UpdateBannerStatus::ReadyToRestart { version } => (
            format!("Version {version} is ready. Restart to finish updating."),
            None,
            theme.success,
            false,
            true,
            false,
            None,
        ),
        UpdateBannerStatus::RestartFailed { version, message } => (
            format!("Version {version} is ready. Restart to finish updating."),
            Some(message.as_str()),
            theme.danger,
            false,
            true,
            false,
            None,
        ),
        UpdateBannerStatus::RolledBack { message } => (
            message.clone(),
            None,
            theme.warning,
            false,
            false,
            true,
            None,
        ),
        UpdateBannerStatus::Failed { message } => (
            format!("Update failed: {message}"),
            None,
            theme.danger,
            false,
            false,
            true,
            None,
        ),
    };

    let show_retry = is_required && matches!(status, UpdateBannerStatus::Failed { .. });
    let show_dismiss = show_dismiss && !is_required;
    let mut action = UpdateBannerAction::None;
    let container_style = Style::default()
        .bg(theme.surface_raised)
        .border(accent)
        .radius(theme.radius_md)
        .shadow(Shadow::soft())
        .padding(Edges::symmetric(12.0, 8.0))
        .gap(6.0);

    ui.scope("irui-update-banner", |ui| {
        ui.column(container_style, |ui| {
            ui.row(
                Style::default()
                    .align(Align::Center)
                    .justify(Justify::SpaceBetween)
                    .gap(8.0),
                |ui| {
                    ui.row(Style::default().align(Align::Center).gap(8.0), |ui| {
                        ui.spacer(Style::default().size(4.0, 16.0).radius(2.0).bg(accent));
                        ui.label_styled(&message, Style::default().fg(theme.text));
                    });
                    ui.row(Style::default().align(Align::Center).gap(6.0), |ui| {
                        if show_install
                            && ui
                                .add(Button::new("Install update").focusable(true))
                                .clicked()
                        {
                            action = UpdateBannerAction::Install;
                        }
                        if show_restart
                            && ui.add(Button::new("Restart now").focusable(true)).clicked()
                        {
                            action = UpdateBannerAction::Restart;
                        }
                        if show_retry
                            && ui.add(Button::new("Retry check").focusable(true)).clicked()
                        {
                            action = UpdateBannerAction::Retry;
                        }
                        if show_dismiss && ui.add(Button::new("Dismiss").focusable(true)).clicked()
                        {
                            action = UpdateBannerAction::Dismiss;
                        }
                    });
                },
            );
            if let Some(notes) = notes.filter(|n| !n.trim().is_empty()) {
                ui.label_styled(notes, Style::default().fg(theme.text_muted).font_size(12.0));
            }
            if let Some(frac) = progress {
                ui.progress(
                    frac,
                    Style::default()
                        .size(220.0, 6.0)
                        .radius(3.0)
                        .bg(theme.surface)
                        .fg(accent),
                );
            }
        });
    });

    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extend::{Immediate, ImmediateApp, NoMsg};
    use crate::ui::TestHarness;
    use irui_core::geom::Size;

    struct BannerApp {
        status: UpdateBannerStatus,
        last_action: UpdateBannerAction,
    }

    impl ImmediateApp for BannerApp {
        fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
            let act = update_banner(ui, &self.status);
            if act != UpdateBannerAction::None {
                self.last_action = act;
            }
        }
    }

    #[test]
    fn hidden_status_renders_no_labels() {
        let h = TestHarness::<Immediate<BannerApp>>::new(
            BannerApp {
                status: UpdateBannerStatus::Hidden,
                last_action: UpdateBannerAction::None,
            },
            Size::new(600.0, 120.0),
        );
        assert!(h.texts().is_empty());
    }

    #[test]
    fn available_banner_install_and_dismiss_actions_work() {
        let mut h = TestHarness::<Immediate<BannerApp>>::new(
            BannerApp {
                status: UpdateBannerStatus::Available {
                    version: "1.4.0".into(),
                    notes: Some("Faster layout".into()),
                },
                last_action: UpdateBannerAction::None,
            },
            Size::new(600.0, 120.0),
        );
        assert!(h.texts().iter().any(|t| t.contains("1.4.0")));
        assert!(h.texts().iter().any(|t| t.contains("Faster layout")));
        assert!(h.click_text("Install update"));
        assert_eq!(h.app.model.last_action, UpdateBannerAction::Install);
        assert!(h.click_text("Dismiss"));
        assert_eq!(h.app.model.last_action, UpdateBannerAction::Dismiss);
    }

    #[test]
    fn downloading_and_ready_to_restart_render_and_trigger_restart() {
        let mut h = TestHarness::<Immediate<BannerApp>>::new(
            BannerApp {
                status: UpdateBannerStatus::Downloading {
                    version: "1.4.0".into(),
                    downloaded_bytes: 500,
                    total_bytes: Some(1000),
                },
                last_action: UpdateBannerAction::None,
            },
            Size::new(600.0, 120.0),
        );
        assert!(h.texts().iter().any(|t| t.contains("50%")));

        h.app.model.status = UpdateBannerStatus::ReadyToRestart {
            version: "1.4.0".into(),
        };
        h.frame(&crate::ui::FrameInput::default());
        assert!(!h.click_text("Dismiss"));
        assert!(h.click_text("Restart now"));
        assert_eq!(h.app.model.last_action, UpdateBannerAction::Restart);

        h.app.model.last_action = UpdateBannerAction::None;
        h.app.model.status = UpdateBannerStatus::RestartFailed {
            version: "1.4.0".into(),
            message: "Relaunch failed".into(),
        };
        h.frame(&crate::ui::FrameInput::default());
        assert!(h.texts().iter().any(|t| t.contains("Relaunch failed")));
        assert!(!h.click_text("Install update"));
        assert!(!h.click_text("Dismiss"));
        assert!(h.click_text("Restart now"));
        assert_eq!(h.app.model.last_action, UpdateBannerAction::Restart);
    }
}
