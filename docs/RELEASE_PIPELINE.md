# Release Pipeline Template (`D43`)

Use this example in a downstream app to build, package, and upload Windows
and Linux artifacts on tag pushes. Configure feed signing and delta generation
separately using the [updater guide](AUTOUPDATE.md).

IRUI itself uses the repository's release and publish workflows. After a
release commit lands on `main`, a matching version tag starts package
verification and creates a release draft. Publishing the reviewed GitHub
release triggers crates.io publication.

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
      - run: cargo build --release --manifest-path crates/irui-bundle/Cargo.toml
      - name: Check bundle readiness
        run: ./target/release/irui-bundle doctor
      - name: Package artifacts
        run: >
          ./target/release/irui-bundle package
          --target ${{ matrix.target }}
          --formats ${{ matrix.formats }}
      - name: Upload release artifacts
        uses: softprops/action-gh-release@v2
        with:
          files: target/irui-bundle/*
```

> Signing keys should be stored in repository secrets (`IRUI_BUNDLE_SECRET_KEY`
> and `IRUI_BUNDLE_KEY_PASSWORD`) and never committed to source control.
