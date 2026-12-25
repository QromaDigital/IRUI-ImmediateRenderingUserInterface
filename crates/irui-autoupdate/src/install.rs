//! Platform installer commands, system-managed install detection, and safe relaunch.

use std::path::Path;
use std::process::Command;

use crate::manifest::Format;

/// Whether the running executable is user-managed (can self-update) or owned by
/// an external system package manager (such as apt, Homebrew, Nix, Snap, Flatpak, or MSIX).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallOrigin {
    /// Installed in a user-controlled location; self-updates are allowed.
    UserManaged,
    /// Installed by an external package manager; self-updates should defer to it.
    SystemManaged(&'static str),
}

impl InstallOrigin {
    /// Heuristically detects whether `executable` is managed by an external OS
    /// package manager or immutable store.
    pub fn detect(executable: &Path) -> Self {
        let normalized = executable.to_string_lossy().replace('\\', "/");
        if normalized.starts_with("/nix/store/") {
            return Self::SystemManaged("nix");
        }
        if normalized.starts_with("/snap/") {
            return Self::SystemManaged("snap");
        }
        if normalized.starts_with("/app/bin/") {
            return Self::SystemManaged("flatpak");
        }
        if normalized.starts_with("/opt/homebrew/Cellar/")
            || normalized.starts_with("/usr/local/Cellar/")
        {
            return Self::SystemManaged("homebrew");
        }
        if normalized.contains("/WindowsApps/") {
            return Self::SystemManaged("msix");
        }
        if normalized.starts_with("/usr/bin/") || normalized.starts_with("/usr/lib/") {
            return Self::SystemManaged("system-package-manager");
        }
        Self::UserManaged
    }
}

/// Errors building installer commands.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum InstallError {
    /// Format is installed via atomic slot swap, not an external installer.
    #[error("{0:?} updates are installed by swapping slots, not by running an installer")]
    UseSlots(Format),
    /// macOS `.app` updates are handled by the appcast/bundle-swap flow.
    #[error("{0:?} updates are handled by the macOS appcast flow, not this command")]
    MacOs(Format),
}

/// Builds the silent-install command for an OS installer format. Never call on unverified bytes.
pub fn installer_command(format: Format, installer: &Path) -> Result<Command, InstallError> {
    command(format, installer, false)
}

/// Like [`installer_command`], but allows downgrading to a kept, re-verified installer.
pub fn rollback_command(format: Format, installer: &Path) -> Result<Command, InstallError> {
    command(format, installer, true)
}

fn command(format: Format, installer: &Path, downgrade: bool) -> Result<Command, InstallError> {
    let mut cmd;
    match format {
        Format::Nsis => {
            cmd = Command::new(installer);
            // cargo-packager's NSIS script: /S silent, /NS no extra shortcuts, /R relaunch.
            cmd.args(["/S", "/NS", "/R"]);
        }
        Format::Wix => {
            cmd = Command::new("msiexec");
            // /passive shows progress and triggers elevation for per-machine MSIs.
            cmd.arg("/i")
                .arg(installer)
                .args(["/passive", "/norestart"]);
        }
        Format::Deb => {
            cmd = Command::new("pkexec");
            cmd.args(["apt-get", "install", "-y"]);
            if downgrade {
                cmd.arg("--allow-downgrades");
            }
            cmd.arg(installer);
        }
        Format::Rpm => {
            cmd = Command::new("pkexec");
            let verb = if downgrade { "downgrade" } else { "install" };
            cmd.args(["dnf", verb, "-y"]).arg(installer);
        }
        Format::AppImage | Format::Exe | Format::Archive => {
            return Err(InstallError::UseSlots(format))
        }
        Format::App => return Err(InstallError::MacOs(format)),
    }
    Ok(cmd)
}

/// True for Windows installers that replace files held open by the running process.
pub fn runs_after_app_exits(format: Format) -> bool {
    matches!(format, Format::Nsis | Format::Wix)
}

/// Starts `command` after this process exits (waiting on the current PID on Windows
/// so NSIS/MSI installers do not race the app's own shutdown).
pub fn spawn_after_exit(command: &Command) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let script = wait_then_run_script(std::process::id(), command);
        Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map(drop)
    }
    #[cfg(not(windows))]
    {
        Command::new(command.get_program())
            .args(command.get_args())
            .spawn()
            .map(drop)
    }
}

/// Builds the relaunch command for `target`.
///
/// On macOS `.app` bundle directories, uses `open -n <X.app>` instead of attempting
/// to `exec` a directory.
pub fn relaunch_command(target: &Path) -> Command {
    if target.extension().is_some_and(|e| e == "app") {
        let mut cmd = Command::new("open");
        cmd.arg("-n").arg(target);
        cmd
    } else {
        Command::new(target)
    }
}

/// Spawns a fresh instance of `target` (handling macOS `.app` bundles properly).
pub fn relaunch(target: &Path) -> std::io::Result<()> {
    relaunch_command(target).spawn().map(drop)
}

#[cfg(any(windows, test))]
fn wait_then_run_script(pid: u32, command: &Command) -> String {
    let quote = |s: &std::ffi::OsStr| format!("'{}'", s.to_string_lossy().replace('\'', "''"));
    let words: Vec<String> = std::iter::once(command.get_program())
        .chain(command.get_args())
        .map(quote)
        .collect();
    format!(
        "Wait-Process -Id {pid} -Timeout 60 -ErrorAction SilentlyContinue; & {}",
        words.join(" ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(cmd: &Command) -> Vec<String> {
        std::iter::once(cmd.get_program())
            .chain(cmd.get_args())
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn builds_silent_and_rollback_installer_commands() {
        let p = Path::new("x");
        assert_eq!(
            args(&installer_command(Format::Nsis, p).unwrap()),
            ["x", "/S", "/NS", "/R"]
        );
        assert_eq!(
            args(&installer_command(Format::Wix, p).unwrap()),
            ["msiexec", "/i", "x", "/passive", "/norestart"]
        );
        assert!(
            args(&rollback_command(Format::Deb, p).unwrap()).contains(&"--allow-downgrades".into())
        );
        assert_eq!(
            args(&rollback_command(Format::Rpm, p).unwrap())[..3],
            ["pkexec", "dnf", "downgrade"]
        );
    }

    #[test]
    fn detects_system_managed_install_origins() {
        assert_eq!(
            InstallOrigin::detect(Path::new("/nix/store/abc-app/bin/app")),
            InstallOrigin::SystemManaged("nix")
        );
        assert_eq!(
            InstallOrigin::detect(Path::new("/snap/my-app/current/bin/app")),
            InstallOrigin::SystemManaged("snap")
        );
        assert_eq!(
            InstallOrigin::detect(Path::new("/usr/bin/my-app")),
            InstallOrigin::SystemManaged("system-package-manager")
        );
        assert_eq!(
            InstallOrigin::detect(Path::new(r"C:\Program Files\WindowsApps\App\app.exe")),
            InstallOrigin::SystemManaged("msix")
        );
        assert_eq!(
            InstallOrigin::detect(Path::new(r"C:\Users\alice\AppData\Local\MyApp\app.exe")),
            InstallOrigin::UserManaged
        );
    }

    #[test]
    fn relaunch_command_uses_open_for_macos_app_bundles() {
        let cmd = relaunch_command(Path::new("/Applications/Demo.app"));
        assert_eq!(args(&cmd), ["open", "-n", "/Applications/Demo.app"]);
        let exe = relaunch_command(Path::new("/tmp/demo"));
        assert_eq!(args(&exe), ["/tmp/demo"]);
    }

    #[test]
    fn powershell_waiter_escapes_single_quotes() {
        let cmd = installer_command(Format::Nsis, Path::new(r"C:\Users\O'Neil\setup.exe")).unwrap();
        assert_eq!(
            wait_then_run_script(42, &cmd),
            r"Wait-Process -Id 42 -Timeout 60 -ErrorAction SilentlyContinue; & 'C:\Users\O''Neil\setup.exe' '/S' '/NS' '/R'"
        );
    }
}
