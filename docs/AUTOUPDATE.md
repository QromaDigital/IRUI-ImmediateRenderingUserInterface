# Packaging and Auto-Updates

IRUI provides an opt-in, zero-cost-when-disabled packaging and auto-update stack
split across two workspace crates and three Cargo features:

- **`irui-autoupdate`** (opt-in features `autoupdate`, `autoupdate-http`,
  `autoupdate-delta` on `irui`): framework-independent signed updater with
  channels (`stable`/`beta`/`nightly`), staged rollouts, emergency revocation,
  freeze-attack expiry, pure-Rust bsdiff 4.x delta patching with automatic
  fallback to full download, resumable HTTP `Range` downloads, offline signed
  packages, multi-file `.tar.gz` bundles, system package manager detection, and
  automatic rollback after a failed startup.
- **`irui-bundle`** (`crates/irui-bundle`): CLI that reads
  `[package.metadata.irui-bundle]`, drives
  [`cargo-packager`](https://github.com/crabnebula-dev/cargo-packager) (NSIS,
  WiX, `.deb`, `.AppImage`, `.app`/`.dmg`, no WebView2), builds `.rpm` and
  multi-file `.tar.gz` update archives directly, generates signed delta patches,
  signs feeds and macOS Sparkle `appcast.xml`, and verifies artifacts offline.
- **`irui::kit::update_banner`**: theme-aware update status bar with progress
  display and Install / Restart / Dismiss actions, always available in
  `irui::kit` with zero extra dependencies.

`irui-core` remains 100% dependency-free and `no_std`, and default features on
`irui` do not enable any updater, networking, or cryptography dependencies.

## Quick start

Scaffold an updatable app:

```sh
irui new my-app --updatable
```

Generate a minisign keypair and put the printed public key into `Cargo.toml`:

```sh
cargo install --path crates/irui-bundle
IRUI_BUNDLE_KEY_PASSWORD=... irui-bundle keygen --out ~/.irui-keys
```

```toml
[package.metadata.irui-bundle]
identifier = "com.example.my-app"
product-name = "My App"
icons = ["icons/icon.png"]
formats = ["nsis", "deb", "rpm", "appimage", "app", "dmg"]

[package.metadata.irui-bundle.update]
pubkey = "RWQ..."
endpoint = "https://example.com/feed/{channel}/{target}.json"
channels = ["stable", "beta", "nightly"]

[package.metadata.irui-bundle.windows]
installer-mode = "per-user"
# Signing secrets must use `env:NAME`; literal values are rejected.
certificate-thumbprint = "env:WINDOWS_CERT_THUMBPRINT"
```

Package, optionally create a delta patch, and sign the release:

```sh
irui-bundle package --formats nsis,rpm
irui-bundle delta --from dist/app-1.0.0.exe --to dist/app-1.1.0.exe \
  --from-version 1.0.0 --to-version 1.1.0 --channel stable \
  --url https://example.com/dl/app-1.0.0-to-1.1.0.patch \
  --out dist/app-1.0.0-to-1.1.0.patch --json-out dist/delta.json
irui-bundle sign --artifact target/irui-bundle/my-app_1.1.0_x64-setup.exe \
  --channel stable --format nsis \
  --url https://example.com/dl/my-app_1.1.0_x64-setup.exe \
  --expires-at 2027-06-01T00:00:00Z --rollout-percent 25 \
  --delta-json dist/delta.json --feed-dir public/feed
```

## Integrating in an IRUI app

IRUI runs update checks and downloads on background threads without an async
runtime (`Task::spawn_blocking` for Elm `Program` apps via
`irui::autoupdate::UpdateController`, or `std::thread` + `Signal` for immediate
apps via `irui::autoupdate::ImmediateUpdater`). Idle apps still use 0% CPU.

1. Run `UpdateController::new(updater)` **before** opening the window to repair
   an interrupted update or roll back an unconfirmed crashing release. If an
   interruption between renames leaves the launch path missing, an external
   launcher or recovery process must restore the `.previous` slot before the
   app can start.
2. On the winit window runners, confirm health via `Application::on_first_frame`.
   The hook runs after the first successful surface presentation. Hidden
   `accesskit-winit` initialization and failed presentation attempts leave
   confirmation pending.
3. Render `irui::kit::update_banner` and call `ui.request_exit()` when
   `controller.should_exit()` becomes `true` (so Windows NSIS/WiX installers or
   relaunched binaries can replace files cleanly).

See [examples/autoupdate_demo.rs](../examples/autoupdate_demo.rs) for a
complete headless-testable example.

## Security model

| Threat | Defence |
| --- | --- |
| Compromised CDN / mirror / TLS | Minisign Ed25519 signature over exact bytes + optional SHA-256 against compiled-in `public_keys` (multi-key rotation supported). Legacy non-prehashed signatures are rejected. |
| Downgrade / version replay (`GHSA-p8c6-29q6-cqw7`) | `version`, `channel`, `file`, and optional `expires` are bound into the signed minisign trusted comment; version must be strictly greater. |
| Channel confusion | Channel is verified in both the feed JSON and the signed trusted comment. Switching from `beta` back to `stable` never downgrades. |
| Freeze attacks | Optional `expires_at` (RFC 3339 UTC) is bound into the signed trusted comment and enforced against the clock. |
| Broken release in the wild | `yanked: true` and `revoked_versions` immediately block distribution; crashing builds roll back automatically after an unconfirmed launch and are locally blocklisted. |
| Corrupted delta patch | Deltas are minisign-verified, size-capped, SHA-256-checked, and the reconstructed full binary is verified against the full minisign signature; any failure falls back to a full download. |
| Error or power loss mid-update | State files use `NamedTempFile` + `sync_all()` + Windows retry backoff. If replacing the target returns an error, the updater attempts to restore the previous build immediately. A recovery process can restore `.previous` if an interruption leaves the launch path missing. |
| System package manager conflict | Detects `/usr/bin`, `/nix/store`, `/snap/`, `/app/bin` (Flatpak), Homebrew Cellar, and `WindowsApps` (MSIX) and reports `CheckOutcome::ManagedBySystem`. |
| Committed signing secrets | `[package.metadata.irui-bundle]` refuses literal signing values; only `env:VARIABLE_NAME` parses. |

## Scheduling and download policy

Set `UpdaterConfig::policy` to an `UpdatePolicy` to filter prereleases during
feed selection and reject disallowed manual/offline installs. A configured
`mandatory_below` bypasses staged rollout while checking. Both controllers expose
`update_required()` for application workflow gating and refuse Dismiss while
below the mandatory floor; they never install or exit without an app action.
An unavailable mandatory release remains a blocked application decision, even
when no eligible feed candidate exists.

Set `check_interval_secs = Some(3600)` to enable periodic checks. Immediate-mode
controllers start their sleeping scheduler at construction and stop it on Drop.
Elm applications send `UpdateMsg::StartSchedule` once and forward its returned
`Task` through the normal update loop. Only one deadline is outstanding; success
resets the interval and failure backs off. Dismiss snoozes optional checks for
`UpdaterConfig::snooze_secs`, including a check already in flight. Scheduling is
in-memory by default. Set `schedule_state_path` to an application-owned per-user
file to restore deadlines, failure backoff and snooze after restart. The versioned
checkpoint is bounded to 1 KiB and replaced atomically; interval, signing keys and
mandatory policy always come from current configuration. Use a separate file per
application/channel and a single updater owner. Checkpoint failures are logged and
retained in `policy_error()` without hiding an available update or rollback error.
Automatic scheduling must still be enabled with `check_interval_secs` (and
`StartSchedule` for Elm). `None` preserves manual checks.

Both controllers provide `guard(ui, |ui| { ... })`: the normal application view
runs only when `update_required()` is false, so pointer, keyboard, accessibility
and automation actions cannot reach gated controls. Keep the update banner,
check/install actions and exit controls outside the closure. The guard displays
an explanation while blocked and never installs automatically. Also enforce the
same policy in non-UI commands/background jobs with `update_required()`; a UI
closure does not intercept application business logic. The demo wires the guard,
checkpoint path and checkpoint-error display.

`bandwidth_limit_bps` is consumed by both full and delta artifact downloads.
The HTTPS transport limits streaming chunks against elapsed time, excluding a
resumed prefix; zero is an error. Custom transports implement
`Fetch::fetch_resumable_limited` or explicitly reject a requested limit. A
transport that cannot throttle never silently ignores the setting.

Supply historical release descriptors in `UpdaterConfig::delta_history` to
allow the existing lowest-byte planner to select multi-version hops. Each hop
checks its source hash, patch signature, rebuilt hash and full release signature
before proceeding. Any failure falls back to the full artifact, which still
passes normal verification. Old descriptors with no patch size retain direct
patch support. Intermediate artifacts are never installed. History must belong
to the same platform as the configured updater.
