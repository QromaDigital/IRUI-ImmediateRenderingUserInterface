# Accessibility, Theming, i18n, Performance, and Automation Security Guides

## Accessibility

- Give every interactive control a concise, unique label. Use `Ui::icon_button(icon, a11y_label)` for icon-only controls so the accessible name is mandatory.
- Run `TestHarness::audit_ui()` in tests to catch missing labels, duplicate interactive labels, tiny click targets (< 24×24 logical px), zero-size controls, and viewport overflow.
- Verify keyboard-only operation with `Tab` / `BackTab`, arrow keys, `Home` / `End`, `Enter` / `Space`, and `Escape`.
- Use real roles and states (`CheckBox`, `Switch`, `ComboBox`, `Tab`, `Menu`, `MenuItem`, `expanded`, `selected`, `invalid`, `required`, `live`).
- `Ui::map` shares focus, pointer routing, and accessibility states with its parent, including through nested child views. Mark required or invalid fields inside the child view as usual.

## Theming

- Derive styles from `Theme` tokens (`t.surface`, `t.surface_raised`, `t.accent`, `t.on_accent`, `t.text`, `t.text_muted`, `t.border`, `t.danger`, `t.focus`) rather than hard-coded RGB values.
- Test both `Theme::dark()` and `Theme::light()`, and verify round-trips return identical pixels (see `tests/metamorphic.rs`).

## Internationalization and RTL

- Keep user-visible strings in translation catalogs (`irui_core::i18n`) with plural rules instead of concatenating English fragments.
- Enable the `shaped-text` feature for complex scripts, ligatures, and bidirectional layout.
- Leave room in horizontal layouts for longer translated strings.

## Performance tuning

- Keep `irui-core` dependency-free and `no_std`. Heavy features belong behind Cargo features or in kit crates.
- Keep idle frames at **0 repainted pixels** (`stats.skipped == true`). Only allocate or mutate signals when state genuinely changes.
- Virtualize large lists and tables (`Table` / virtual scroll) so only the visible slice is built each frame.
- Use `Ui::memo` / `Ui::reactive` for expensive subtrees whose inputs change independently from the rest of the window.
- Batch multiple signal writes with `batch_signals` so wakeups coalesce to a single notification.

## Automation security

- Loopback automation (`IRUI_AUTOMATION=1`) binds only to `127.0.0.1` / `::1` and closes non-JSON first lines before reading a request body.
- Set `IRUI_AUTOMATION_TOKEN` to require constant-time bearer-token authentication on every automation request.
- Keep automation disabled in production builds unless explicitly opted into by the user.
- Enforce bounded request sizes (64 KiB), connection caps (16 concurrent), and read/write/reply timeouts (10 s).
