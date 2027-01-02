# Release Pipeline Template (`D43`)

Use this example in a downstream app to build, package, and upload Windows
and Linux artifacts on tag pushes. Configure feed signing and delta generation
separately using the [updater guide](AUTOUPDATE.md). Configure
`[package.metadata.irui-bundle]` in the app's manifest before running the
workflow. The template installs `irui-bundle` from a pinned IRUI revision
that provides both the `doctor` and `package` commands.

If your manifest uses `certificate-thumbprint = "env:WINDOWS_CERT_THUMBPRINT"`
from the updater guide, set the `WINDOWS_CERT_THUMBPRINT` repository variable.
The packaging step passes it to both matrix jobs because this CLI version
resolves the setting on Linux as well as Windows. The thumbprint only identifies
the certificate. Add a Windows-only step before **Package artifacts** that
imports the matching certificate and its private key into the Windows runner's
certificate store. Supply the PFX and its password through repository secrets.
If you do not sign Windows installers, omit `certificate-thumbprint` from the
manifest and skip the import.

IRUI itself uses the repository's release and publish workflows. After a
release commit lands on `main`, a matching version tag starts package
verification and creates a release draft. Enable **Immutable releases** in
the repository settings before publishing the draft. Publishing the reviewed
GitHub release triggers the crates.io workflow, which rejects mutable releases.

```yaml
name: Release

on:
  push:
    tags:
      - "v*"

permissions:
  contents: write

jobs:
  release:
    strategy:
      matrix:
        include:
          - os: ubuntu-latest
            target: x86_64-unknown-linux-gnu
            formats: deb,rpm,appimage,archive
          - os: windows-latest
            target: x86_64-pc-windows-msvc
            formats: nsis,archive
    runs-on: ${{ matrix.os }}
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
        with:
          targets: ${{ matrix.target }}
      - run: cargo install --locked cargo-packager
      - run: cargo install --locked --git https://github.com/QromaDigital/IRUI-ImmediateRenderingUserInterface.git --rev 7b10dabe4b18851987d94757be2da309f1549939 irui-bundle
      - name: Check bundle readiness
        run: irui-bundle doctor
      - name: Package artifacts
        env:
          WINDOWS_CERT_THUMBPRINT: ${{ vars.WINDOWS_CERT_THUMBPRINT }}
        run: >
          irui-bundle package
          --target ${{ matrix.target }}
          --formats ${{ matrix.formats }}
      - name: Upload release artifacts
        uses: softprops/action-gh-release@v2
        with:
          files: target/irui-bundle/*
```

> Signing keys should be stored in repository secrets (`IRUI_BUNDLE_SECRET_KEY`
> and `IRUI_BUNDLE_KEY_PASSWORD`) and never committed to source control.
