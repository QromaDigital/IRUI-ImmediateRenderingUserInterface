//! Headless-testable IRUI auto-update demo (feature `autoupdate`).
//!
//! Demonstrates `UpdateController`, `irui::kit::update_banner`, `on_first_frame`
//! health confirmation, and `Ui::request_exit` using an in-memory mock transport
//! so it runs deterministically with zero network access.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use irui::autoupdate::{
    current_target, Channel, Fetch, Startup, UpdateController, UpdateError, UpdateMsg, Updater,
    UpdaterConfig,
};
use irui::kit::update_banner;
use irui::prelude::*;

struct MockServer(HashMap<String, Vec<u8>>);

impl Fetch for MockServer {
    fn fetch(&self, url: &str, _max_bytes: u64) -> Result<Option<Vec<u8>>, UpdateError> {
        Ok(self.0.get(url).cloned())
    }
}

struct DemoState {
    updates: UpdateController<MockServer>,
    healthy_confirmed: bool,
    has_schedule_started: std::cell::Cell<bool>,
}

fn update(state: &mut DemoState, msg: UpdateMsg) -> Task<UpdateMsg> {
    state.updates.update(msg)
}

fn view(state: &DemoState, ui: &mut Ui<'_, UpdateMsg>) {
    if !state.has_schedule_started.replace(true) {
        ui.pending.push(UpdateMsg::StartSchedule);
    }
    CentralPanel::default().show(ui, |ui| {
        ui.heading("IRUI Auto-Update Demo");
        ui.label(format!(
            "Installed version: {} (healthy confirmed: {})",
            state.updates.updater().config.current_version,
            state.healthy_confirmed
        ));
        let banner = state.updates.banner_status();
        let action = update_banner(ui, &banner);
        if let Some(msg) = state.updates.message_for_action(action) {
            ui.pending.push(msg);
        }
        if ui
            .add(Button::new("Check for updates").focusable(true))
            .clicked()
        {
            ui.pending.push(UpdateMsg::CheckNow);
        }
        state.updates.guard(ui, |ui| {
            ui.label("Normal application content is available.");
        });
        if let Some(error) = state.updates.policy_error() {
            ui.label(error);
        }
        if state.updates.should_exit() {
            ui.request_exit();
        }
    });
}

fn build_demo(exe: &std::path::Path) -> (DemoState, Startup) {
    let target = current_target();
    let feed = r#"{
        "version": "1.2.0",
        "channel": "stable",
        "format": "exe",
        "url": "https://updates.example.com/demo-1.2.0.exe",
        "signature": "untrusted comment: demo\nRWQdemo\ntrusted comment: demo\ndemo",
        "notes": "Faster layout caching and crash-safe updates"
    }"#
    .to_owned();
    let mut files = HashMap::new();
    files.insert(
        format!("https://updates.example.com/feed/stable/{target}.json"),
        feed.into_bytes(),
    );
    let mut cfg = UpdaterConfig::new(
        vec!["RWQdemo".into()],
        "https://updates.example.com/feed/{channel}/{target}.json",
        Channel::Stable,
        "1.0.0".parse().expect("valid semver"),
        exe,
    );
    cfg.check_interval_secs = Some(3600);
    cfg.schedule_state_path = Some(exe.with_extension("schedule.json"));
    let (updates, startup) = UpdateController::new(Updater::new(cfg, MockServer(files)));
    (
        DemoState {
            updates,
            healthy_confirmed: false,
            has_schedule_started: std::cell::Cell::new(false),
        },
        startup.expect("startup check succeeds"),
    )
}

fn main() {
    let dir = std::env::temp_dir().join("irui-autoupdate-demo");
    let _ = std::fs::create_dir_all(&dir);
    let exe = dir.join("demo.exe");
    let _ = std::fs::write(&exe, b"v1.0.0");

    let (state, startup) = build_demo(&exe);
    println!("Startup state: {startup:?}");

    let mut h = irui::application(move || state, update, view)
        .title("IRUI Auto-Update Demo")
        .window_size((640.0, 260.0))
        .on_first_frame(|s| {
            s.updates.confirm_healthy();
            s.healthy_confirmed = true;
        })
        .into_harness();

    assert!(h.app.model.state().healthy_confirmed);
    assert!(h.click_text("Check for updates"));
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(5) {
        h.app.run_effects();
        h.frame(&FrameInput::default());
        if h.texts().iter().any(|t| t.contains("1.2.0")) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    println!("Banner texts: {:?}", h.texts());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_confirms_health_and_shows_available_update_banner() {
        let dir = std::env::temp_dir().join(format!("irui-demo-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let exe = dir.join("demo.exe");
        std::fs::write(&exe, b"v1.0.0").unwrap();
        let (state, startup) = build_demo(&exe);
        assert_eq!(startup, Startup::Normal);

        let mut h = irui::application(move || state, update, view)
            .on_first_frame(|s| {
                s.updates.confirm_healthy();
                s.healthy_confirmed = true;
            })
            .into_harness();
        assert!(h.app.model.state().healthy_confirmed);
        assert!(h.click_text("Check for updates"));

        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(5) {
            h.app.run_effects();
            h.frame(&FrameInput::default());
            if h.texts().iter().any(|t| t.contains("1.2.0")) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(h.texts().iter().any(|t| t.contains("1.2.0")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
