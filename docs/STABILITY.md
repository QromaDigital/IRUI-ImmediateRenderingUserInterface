# Stability and versioning

IRUI follows [Semantic Versioning](https://semver.org/) as Cargo applies it. This page says what counts as the public API, what a release
of each kind may change, and how CI holds us to it.

## Version numbers

All workspace crates (`irui` and every `irui-*` crate) share one version and
are released together. Depend on the same version of each.

| Release | Example | May contain |
|---------|---------|-------------|
| Patch | 1.0.0 → 1.0.1 | Bug fixes, docs, performance work |
| Minor | 1.0.x → 1.1.0 | New features and deprecations that do not break callers |
| Major | 1.x → 2.0.0 | Breaking changes, listed under **Changed** or **Removed** in the [changelog](../CHANGELOG.md) |

`irui = "1.0"` picks up later 1.x releases and never picks up 2.0.

## What is public API

Covered by these rules:

- Every item you can name from `irui`, `irui::prelude` and the `irui-*` crates.
- Each Cargo feature listed in the README, and what it enables.
- The minimum supported Rust version (see the README).
- The `irui` CLI's flags and the MCP server's tool names and argument shapes.
- The web backend's wire format. Its version byte changes whenever the format
  does, and decoders keep reading the previous version for at least one minor release.

Not covered, and free to change in any release:

- Items marked `#[doc(hidden)]` or named with a leading `__` (macro support).
- Exact pixel output, glyph positions and timing. Visual changes are noted in
  the changelog, but they are not breaking.
- Debug output (`Debug` impls, `debug_tree`, trace files), and the text of
  error messages. Match on error variants, not on their `Display` text.

## Rules we follow

- Public error enums are `#[non_exhaustive]`, so adding a variant is not
  breaking. Match them with a wildcard arm.
- Public dependencies are part of the API. IRUI exposes types from `wgpu`,
  `winit` and `accesskit`, so moving to a new major version of one of those
  is a breaking change and waits for a major release.
- Raising the minimum supported Rust version happens only in a minor release,
  and the changelog says so.
- Where practical, an item is `#[deprecated]` for one minor release, with a
  note naming its replacement, before a major release removes it.

## How CI checks it

[cargo-semver-checks](https://github.com/obi1kenobi/cargo-semver-checks)
compares the public API of every crate against a baseline:

- **Pull requests** compare against `main`. A breaking change is reported in
  the job summary so reviewers see it, but it does not fail the PR, because
  the next release may be a major one.
- **Release tags** compare against the last version on crates.io and fail if
  the new version number is too small for the changes, for example a breaking
  change tagged as a patch release.

To run the release check yourself:

```sh
cargo install --locked cargo-semver-checks
cargo semver-checks --workspace
```
