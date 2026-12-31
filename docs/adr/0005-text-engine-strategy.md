# ADR 0005: Text Engine Strategy (`cosmic-text` vs Parley)

- **Status:** Accepted (2026-12-30)
- **Context:** `handoff.md` asks whether to adopt a large new text engine
  dependency such as `parley` + `fontique` + `harfrust` + `skrifa`.

## Decision

1. **Keep `cosmic-text` as the default `shaped-text` engine** in `irui-layout`.
   It already ships shaping, bidi, system font fallback, and swash glyph
   rasterization, with automated coverage on Windows and Linux.
2. **Keep `irui-core` completely dependency-free and `#![no_std]`.** Text
   engines always live behind optional features in `irui-layout`, never in core.
3. **Evaluate `parley` + `fontique` as an optional `parley-text` feature**
   *after* the current PR stack lands on `main`, behind the existing
   `TextSystem` trait seam.

## Triggers to promote Parley to default

- Demonstrated rich-text span/inline-box or color-emoji gaps unfixable in
  `cosmic-text`.
- Removal of the `[patch.crates-io]` `cosmic-text` pin proves blocked upstream.
- Binary size, shaping latency, and cross-platform CI parity match or beat
  `cosmic-text`.

## Consequences

- Zero churn while `#139`–`#283` merge.
- No speculative new heavy dependencies or licence-audit overhead today.
- Clear, reversible upgrade path via `TextSystem` when needed.
