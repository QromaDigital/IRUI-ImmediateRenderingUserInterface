# Packaging and Auto-Updates

IRUI provides an opt-in, zero-cost-when-disabled packaging and auto-update stack
split across two workspace crates and three Cargo features:

- **`irui-autoupdate`** (opt-in features `autoupdate`, `autoupdate-http`,
  `autoupdate-delta` on `irui`): framework-independent signed updater with
  channels (`stable`/`beta`/`nightly`), staged rollouts, emergency revocation,
  freeze-attack expiry, pure-Rust bsdiff 4.x delta patching with automatic
  fallback to full download, resumable HTTP `Range` downloads, offline signed
  packages, multi-file `.tar.gz` bundles, system package manager detection, and
  crash-safe atomic rollback.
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
   any power-loss-interrupted swap or roll back an unconfirmed crashing release.
2. Confirm health after the first visible frame via
   `Application::on_first_frame` (hidden `accesskit-winit` init frames do not
   trigger confirmation).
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
| Power loss / antivirus lock mid-update | State files use `NamedTempFile` + `sync_all()` + Windows retry backoff; missing binaries with `.previous` restore automatically on next start. |
| System package manager conflict | Detects `/usr/bin`, `/nix/store`, `/snap/`, `/app/bin` (Flatpak), Homebrew Cellar, and `WindowsApps` (MSIX) and reports `CheckOutcome::ManagedBySystem`. |
| Committed signing secrets | `[package.metadata.irui-bundle]` refuses literal signing values; only `env:VARIABLE_NAME` parses. |
