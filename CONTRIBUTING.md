# Developing IRUI

Fork the repository, make your changes on a branch, and open a pull request
against `main`. Include the behavior you changed and the checks you ran.
Check [open issues](https://github.com/QromaDigital/IRUI-ImmediateRenderingUserInterface/issues)
for related work. Use [Discussions](https://github.com/QromaDigital/IRUI-ImmediateRenderingUserInterface/discussions)
for questions or to discuss a larger change before implementing it.
The [IRUI Maintainers](https://github.com/orgs/QromaDigital/teams/irui-maintainers)
review contributions and merge pull requests after the required checks pass.
See the [Code of Conduct](CODE_OF_CONDUCT.md) for community expectations.

## Local checks

Run `cargo test --locked -p irui-core` for a quick check of the core. For
other changes, test the affected crate with the features you changed.

The full checks also need Python 3.11+, Clippy, rustfmt, and both cross-check
targets. On Windows, replace `stable` with `stable-x86_64-pc-windows-msvc`
in the install command.

```sh
rustup toolchain install stable --profile minimal --component clippy,rustfmt --target wasm32-unknown-unknown,thumbv7em-none-eabi
python scripts/check.py
```

For a machine-readable report, run `python scripts/check.py --json-report report.json`
with a new output path. The exit status and console output are unchanged.
The report records each command and its exit code, including which checks did
not run after a failure. It reports command results, not individual test cases:
a passing command can contain skipped tests. `gpu_required` records whether
`IRUI_REQUIRE_GPU` was set; `separate_gpu_job` records the scheduling option.
Neither field certifies that a GPU test ran.

GitHub checks Linux feature combinations and runs the GTK and Windows GPU
suites. macOS jobs and AppKit cross-checks are disabled. The GPU job requires
an adapter for readback tests.
For all-feature checks on Linux, install the GTK4 development library
(`libgtk-4-dev` on Debian and Ubuntu).
[Testing](TESTING.md) covers headless tests and native smoke runs.
List in-tree path dependencies in the root manifest's `workspace.members`.
New workspace crates inherit the workspace license and include copies of
both root license files so Cargo ships both texts.

For a bug report, include a small reproduction, expected and actual
behavior, and enabled Cargo features. A headless screenshot from
`app.write_ppm` helps diagnose rendering defects.

Architectural decisions are recorded in [ADRs](docs/adr). Report
vulnerabilities using [the security policy](SECURITY.md).

## Releases and crates

1. Update the workspace crate versions, their internal dependency requirements,
   `Cargo.lock`, and [the changelog](CHANGELOG.md) in a pull request.
2. After CI passes and the pull request is merged, create an annotated
   `vMAJOR.MINOR.PATCH` tag on the release commit and push that tag. The
   [Release workflow](.github/workflows/release.yml) checks the tag and builds
   the workspace packages before creating a GitHub release draft. Review the
   notes and assets, then publish the draft.
3. Publishing the GitHub release starts the
   [crates.io workflow](.github/workflows/publish.yml) automatically.
   The workflow verifies the published tag and uses
   [Trusted Publishing](https://crates.io/docs/trusted-publishing) to upload
   the workspace crates through the tag-restricted `crates-io` environment.
   To retry a failed upload, run
   `gh workflow run publish.yml --ref vMAJOR.MINOR.PATCH`. The retry skips
   crate versions that are already on crates.io.
4. Run `gh workflow run published-consumer.yml -f version=MAJOR.MINOR.PATCH`
   after the registry upload succeeds. The workflow installs the released CLI
   from crates.io and builds and tests an `irui new demo` project on Windows
   and Linux.

For a brand-new workspace crate, a registry owner uploads its first version
with a local crates.io token, then registers this repository's `publish.yml`
workflow and the `crates-io` environment as its Trusted Publisher.

The registry archives resolve dependencies from crates.io. The source
checkout applies the pins in [Native dependency pins](docs/dependency-triage.md).
