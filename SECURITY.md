# Security policy — IRUI

## Supported versions

IRUI is pre-1.0 (`0.2.x`). Only the latest commit on the default
branch receives fixes; older milestone snapshots do not.

## Reporting a vulnerability

Use [GitHub private vulnerability reporting](https://github.com/QromaDigital/IRUI-ImmediateRenderingUserInterface/security/advisories/new)
to share reports with the maintainers.

Include: affected feature (`window`/`shaped-text`/core), a minimal
reproduction if you have one, and impact (memory safety, crash, data
exposure). UI frameworks' main risks are panics/aborts reachable from
untrusted input (text shaping, image paths) — crashes on crafted input
count as security-relevant reports here.

## Scope notes

- `FrameInput` and interner inputs are treated as untrusted.
- The optional crates parse data that may come from outside the program:
  HTML and CSS, PNG images, LiveView messages, update feeds, manifests and
  patches, and requests on the automation socket. A crash, hang or unbounded
  memory use from crafted input in any of them is in scope.
