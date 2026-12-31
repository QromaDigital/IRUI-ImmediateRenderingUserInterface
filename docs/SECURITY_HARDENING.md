# Security Hardening Checklist & CI Templates

Operational hardening checklist complementing [SECURITY.md](../SECURITY.md)
(List 2 Section E & List 3 Section F).

## Supply-chain verification (`cargo-vet` / `cargo-deny`)

- Run `cargo deny check` in CI to audit advisories, licenses, and crate sources.
- Bootstrap `cargo-vet` for third-party dependency review:
  ```sh
  cargo install --locked cargo-vet
  cargo vet init
  cargo vet import google
  ```
- Pin third-party GitHub Actions to full 40-character commit SHAs rather than
  mutable version tags.

## Signing keys

- Never commit signing keys or passwords to source control.
- Pass secrets via environment variables (`env:NAME` in `Cargo.toml`).
- On Unix, store private key files with mode `0600` (enforced by
  `irui-bundle keygen` and `irui-bundle sparkle-keygen`).

## Loopback automation defence

- Keep `IRUI_AUTOMATION=1` disabled in production builds unless explicitly
  requested by the user.
- Require constant-time bearer-token authentication for any exposed local
  automation socket (`Automation::bind_with_token` / `IRUI_AUTOMATION_TOKEN`).
- Reject non-JSON first lines to mitigate browser DNS-rebinding / HTTP probes.

## Updater & archive safety

- Always verify Ed25519/minisign signatures, channel, file name, and expiry
  timestamps before staging or swapping binaries.
- Validate relative archive member paths against traversal, absolute prefixes,
  backslashes, NUL/control bytes, and encoded separators before extraction.
