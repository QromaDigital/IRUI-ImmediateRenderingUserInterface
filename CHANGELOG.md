# Changelog

Notable changes to IRUI, following [Keep a Changelog](https://keepachangelog.com/).

## [Unreleased]

### Fixed

- Rich paragraphs wrap using styled glyph advances. Virtualized editors
  honor emphasis and measure the caret with the same text attributes.
- LiveView projects multiline editor values into textareas and preserves
  line breaks through scene updates. Dialogs and tab panels expose their
  accessibility roles.
- Reading a CPU pixel before the initial paint returns the clear color.
  Terminal sessions enable and restore bracketed paste.

### Added

- Column tables can combine frozen and reorderable columns with indexed
  row heights.
- Applications can replay exact developer-tools traces against their own
  initialized app through `irui::recorder::replay_input_trace`.

## [1.0.0] — 2027-01-02

### Added

- GTK, AppKit and UIKit native-control runners now connect Program/App input,
  focus, resize, effects and deadlines to the platform event loop. Native
  application builders dispatch by platform; idle apps block on OS wakeups.

- Existing docking, variable-height lists, typed drag/drop, column layouts,
  calendar/Gantt, knob/XY and node-graph models now have live frontend widgets
  consuming input, focus and accessibility with model-owned state.

- Optional `qr` feature encodes real content and renders reusable QR symbols
  with quiet zones, accessible descriptions and content-based damage tracking.

- `MultiWindowApp` connects `WindowManager` to real OS windows with independent
  app/input/accessibility state, dynamic window commands, shared signals and
  close interception. Optional per-window automation exercises the real surfaces.

- Updater controllers apply scheduled checks, optional snooze and mandatory
  update dismissal policy. Downloads consume bandwidth limits and can execute
  verified multi-hop delta plans from configured historical releases.

- App-integrated developer tools automatically draw inspector and paint-flash
  overlays, trace real memo dependencies, record opt-in input and run watched
  asset reload callbacks. Disabled tools add no polling or animation deadlines.

- `irui::web::WebApp` connects normalized browser events to a shared app with
  authorized, bounded session queues and full-snapshot recovery for slow clients.
- LiveView's browser client decodes binary patches, forwards input, and performs
  reconnect/resync handshakes while preserving focus, selection and IME text.
- Wire v3 carries text styles; Rust and browser projectors emit alignment,
  emphasis, decoration, wrapping, line-height and overflow CSS. v1/v2 still decode.
- A same-origin WebSocket example and real Chromium regression cover shared
  input, reconnect, keyboard activation, composition and text styling.

### Fixed

- Automatic window fallback now switches the existing application to CPU
  presentation after GPU loss or repeated surface failures. Model, input,
  accessibility and effect state survive the transition; minimized windows
  remain asleep. Presentation errors are returned to the caller.

- Rich labels apply all span emphasis/decorations, wrap across styled runs and
  explicit newlines, and expose inline links as keyboard-operable Link nodes.
  `rich_label_wrapped` accepts an explicit width for nested layouts.
- CPU and GPU scene text now renders synthetic bold and oblique emphasis with
  unchanged text advances. `TextItem` literals must add `bold` and `italic`
  (both false for normal text). Styling participates in ink-damage invalidation.


- Tri-state checkboxes export the CheckBox role and mixed state to AccessKit
  and automation. Numeric drag controls export their actual range and step;
  native accessibility increment, decrement and set-value actions update them.
- `App::set_edit_history_retention` connects `HiddenEditCache` to text fields.
  The default still drops hidden field state; `KeepFrames` and `KeepAlways`
  preserve cursor and undo state when a field with a stable key returns.
- `AccessNode` adds `checked_mixed` and `value_range`; manual struct literals
  must supply these fields (`false` and `None` for non-applicable nodes).

### Security

- The automation port closes a connection whose first line is not JSON, so a
  web page can no longer send commands to an app with automation turned on.
- Optional bearer-token authentication for loopback automation via
  `Automation::bind_with_token` and `IRUI_AUTOMATION_TOKEN` (verified in
  constant time).
- HTML nested deeper than 256 elements is an error instead of a stack
  overflow, and a failing CSS descendant selector no longer takes exponential
  time.
- `Image::from_png` checks chunk checksums and refuses images over 256 MB
  before allocating.
- A NaN style value no longer grows the style table every frame, and two
  styles with colliding hashes stay separate. A spring fed NaN or infinity
  comes to rest.
- LiveView refuses a patch that would form a cycle or a tree deeper than 256.
- The automation endpoint serves 16 connections, closes one that stalls
  mid-request or mid-reply, and cannot hold the event loop with a stream of
  requests.

### Changed

- Radio buttons are Tab stops; Space or Enter selects them.
- With a tab focused, Left, Right, Home and End move between tabs. With a
  drop-down focused, Up, Down, Home and End change the choice.
- A focused checkbox, radio button or slider is drawn in the focus colour.
- Open menu buttons support Up, Down, Home and End navigation across enabled
  menu items, and focused tabs and drop-downs support case-insensitive
  typeahead.

### Changed

- The accessibility tree says whether a checkbox or radio button is ticked and
  how far a slider or progress bar is filled, for screen readers and for agents
  using the automation port. `AccessNode` has two new fields, `checked` and
  `value`, so code that builds one by hand needs them.
- Expanded accessibility roles (`CheckBox`, `RadioButton`, `Switch`,
  `ComboBox`, `Tab`, `Menu`, `MenuItem`, `Dialog`, `Heading`, `Link`, `List`,
  `Tree`, `Table`) and state export (`expanded`, `selected`, `invalid`,
  `required`, `live`) to AccessKit and automation JSON.
- Exported AccessKit actions for sliders (`Increment`, `Decrement`, `SetValue`),
  text inputs (`SetValue`), expandable controls (`Expand`, `Collapse`), and
  lists (`ScrollUp`, `ScrollDown`).

### Changed

- `irui-core`: `TextCache` and `LayoutCache` now use two-generation bounded
  eviction instead of clearing every cached entry on overflow, keeping hot
  strings and subtrees warm when a ticking label or clock fills the cache.

### Changed

- CI: expanded the `feature-combinations` job to check per-crate
  `--no-default-features` and individual optional feature sets across `irui`,
  `irui-core`, `irui-layout`, and `irui-autoupdate`.
- `deny.toml`: removed the stale `RUSTSEC-2026-0724` advisory ignore entry.

### Added

- `date_picker` with a `Date` type, and `color_picker`.

- `irui-core`: added `batch_signals`, `untracked`, and memoized `Computed<T>` derived
  signals. `batch_signals` coalesces signal wakeup callbacks to fire at most once when
  the outermost batch exits.
- `irui-core`: added drop-guarded `Effect` (re-runs automatically when tracked
  signals change, with re-entrancy protection).
- `irui-frontends`: added `Task::debounce`, `Task::retry_blocking`, and
  `Task::timeout`.

### Added

- `irui-core`: `register_wakeup_guard` returns a `WakeupGuard` that unregisters
  a signal waker on drop so closed windows stop receiving notifications.
- `irui-core`: `Style::fg_explicit` tracks when `Style::fg(...)` was called, so
  themes preserve an explicit `Style::DEFAULT_FG` instead of treating it as unset.

- `date_picker` with a `Date` type, `time_picker` with a `Time` type,
  `duration_picker`, and `color_picker` with RGB numeric fields.
- Form widgets: password fields, number inputs, a form-field wrapper with help
  and error text, a spinner, and disabled states. A masked password cannot be
  copied or cut.
- Additional form and button widgets: `Ui::search_field` (clear on `×` or
  Escape, submit on Enter), `Ui::tri_checkbox` (`CheckState::Indeterminate`),
  `Ui::button_variant` (`ButtonVariant::Primary`/`Secondary`/`Ghost`/`Danger`),
  and `Ui::icon_button` (mandatory accessibility label).

- Added `Ui::battery_indicator`, `Ui::signal_strength`, and `Ui::sparkline`.

- Label text styles: `Style::text_align`, `underline`, `strikethrough` and
  `ellipsis` (one line ending in `...`), and the CSS properties `text-align`,
  `text-decoration` and `text-overflow` in the HTML frontend. `Style` has a new
  `text` field, so a `Style { .. }` literal without `..Style::default()` no
  longer compiles. LiveView also sends text styles.
- Additional label text style options on `TextStyle`: `Style::max_lines`,
  `no_wrap`, `line_height`, `bold` and `italic`.

- `App::remove_image` forgets a registered image. The GPU backend frees its
  texture; before, textures stayed for the life of the window.

- The `irui` package now has `html`, `web`, `baremetal`, `appkit`, `gtk` and
  `uikit` features, so those parts no longer need their own crates listed. With
  all features on Linux, linking needs libgtk-4.


- `irui-autoupdate`: `HttpFetchConfig` and `HttpFetch::with_config` let callers
  set request timeouts, extra headers (e.g. `Authorization`), and an HTTP/HTTPS
  proxy. Appcast parsing now reads optional `sparkle:expiresAt`/`irui:expiresAt`,
  `sparkle:rolloutPercent`/`irui:rolloutPercent`, and `irui:minVersion`.

- `irui-frontends`: `Ui::map` renders a child view with its own sub-message type
  and maps queued messages into the parent's message type (Elm `Element::map`).

- MCP: exposed `irui_hover` and `irui_paste` (backed by existing automation
  commands), added `match: "contains"` (case-insensitive substring) and
  `match: "fuzzy"` (scored via `irui_core::fuzzy`) to `irui_find` and
  `irui_wait_for`, added `state: "idle"` to `irui_wait_for`, and added
  `max_depth`/`offset`/`limit` filtering to `irui_tree`.
- Automation and MCP: added `button` (`left`/`right`/`middle`), `count`
  (`1..=3`), and `shift`/`word` modifiers to `click`/`irui_click`, `shift`/`word`
  modifiers (plus `Up`/`Down`) to `key`/`irui_key`, and the `drag`/`irui_drag`
  command/tool.
- MCP: added optional `rect: [x, y, w, h]` cropping to `irui_screenshot` and
  added `irui_diff` for semantic accessibility-tree diffs.
- Automation and MCP: added `resize`/`irui_resize` and `theme`/`irui_set_theme`
  for live viewport and theme control.
- MCP: added `irui_batch` tool to validate (`dry_run`) and execute up to 64
  automation steps in order.
- MCP: added `irui_diagnostics` one-call diagnostic bundle tool.

### Added

- `persist::Store::save_versioned` and `Store::load_versioned` for JSON schema
  versioning, legacy/older migration hooks, and rejecting newer schemas.

- Typed GPU presentation options: `PresentPreference`, `SurfaceOptions`, and
  `WgpuRenderer::for_surface_with_options`, plus `present_mode()`.
- Coalescing multi-range GPU instance buffer diffing with
  `WgpuRenderer::last_frame_stats()` (`GpuFrameStats`).
- GPU device-loss tracking (`WgpuRenderer::is_device_lost()`), `Suboptimal`
  surface reconfiguration, and `surface_reconfigures` counter.
- Dynamic glyph atlas diagnostics (`AtlasStats`, `WgpuRenderer::atlas_stats()`)
  including eviction counts and row utilization.

- Web LiveView reconnect/resync handshake: `ApplyOutcome`,
  `LiveView::apply_patch_resync`, `apply_wire_resync`, `replace_snapshot`,
  `resync_request`, and `ResyncRequest` wire encode/decode.
- Faithful LiveView CSS emission (`border-radius`, `border`, `padding`,
  `font-size`) and ARIA semantics (`role="progressbar"`, `aria-checked`,
  `aria-valuemin`/`max`/`now`, `alt=""`).

- Bare-metal `format` module: native/big-endian RGB565 strip packing
  (`pack_strip_rgb565`, `pack_strip_rgb565_be`), RGB332, 4-bit grayscale, 1-bit
  monochrome (threshold and 4×4 Bayer ordered dither), and transport-aware
  damage merging (`TransportCost`, `merge_damage_for_transport`).

- Thread-safe external-store bridge `SharedSignal<T>` (`irui-core`, feature
  `std`) with non-cloning `with()`, `set_if_changed()`, version polling, and
  wakeup callback registration.
- Coalesced delayed-repaint scheduler `RepaintScheduler` (`irui-core`,
  `no_std`).

- `irui-frontends::paint_flash::DebugOverlayController` connecting
  `PaintFlashOverlay` and `FrameHistory` (stacked on `#245`).

- Scene-level `PaintFlashOverlay` (Chrome DevTools-style fading damage
  highlights) and bounded `FrameHistory` / `FrameSample` profiler ring in
  `irui-core` (`no_std`).

- `SessionRecorder` and `RecordedStep` in `irui-frontends::recorder` for
  exporting interaction sessions to `irui inspect --trace` JSON, Rust
  `TestHarness` tests, and Maestro-style YAML flows.

- `irui-bundle` support for `resources` and `external-binaries` sidecar
  configuration (`D37`).
- `irui-autoupdate::recovery` with interrupted-swap recovery
  (`inspect_swap_target`, `execute_recovery`) and lowest-byte multi-version
  delta chain planning (`plan_delta_chain`) (`D45`, `D48`).

- `Ui::rich_label` (`irui-frontends`) rendering `RichText` spans and clickable
  inline hyperlink spans (`W42`).

- `RichText`, `TextSpan`, and `SpanStyle` rich-text span model plus
  Unicode-safe `truncate_end` and `truncate_middle` helpers in `irui-core`
  (`no_std`, `W42`, `W44`).

- Integration test `crates/irui-core/tests/damage_and_soak.rs` verifying
  overlapping damage-superset parity against full redraw, determinism, and
  500-frame idle invariance.

- Headless interaction primitives in `irui-core::state_machine` (`no_std`):
  `DismissableLayerStack`, `PressState` / `PressSource`, and
  `OperatorRegistry` with macro recording.

- `irui-core::tile_layout` (`no_std`): n-ary `TileTree` docking layout model,
  `NineSlice` image slicing, and `ArenaBudget` static memory precomputation.

- `irui-core::audit` (`no_std`): axe/Lighthouse-style scored `AuditReport`,
  case-insensitive wildcard `match_glob` (`D18`), and MCP `ToolAnnotation`
  presets (`D22`).

- `irui-autoupdate::policy`: `UpdateSchedule` (periodic checks, exponential
  backoff, snooze), `UpdatePolicy` (mandatory version floor, prerelease gate,
  bandwidth limit), and `validate_archive_entry_path` extraction-escape guard
  (`D46`, `D47`).

- `irui-core::data_view` (`no_std`): `TableSelection` (single/toggle/range/all,
  `W36`), Fenwick-tree `VariableHeightIndex` (`W40`), `PlotBounds` + `nice_ticks`
  (N29), and `simulate_cvd` colour-vision deficiency preview.

- Integration test `crates/irui-backend-web/tests/wire_compat.rs`: frozen v1
  compatibility, full `Kind`/`Align`/`Justify`/`Direction` round-trips,
  every-prefix truncation sweep, and all `ClientKey` variants.

- `irui-core::dnd_schema` (`no_std`): typed `DragPayload` / `DragSession` with
  insertion indicators (`W41`), plus schema-driven `FieldRule` /
  `validate_field` validation (List 4 #59 / `W9`).

- GPU damage-scoped scissor rendering via `WgpuRenderer::draw_offscreen_damage`
  (`P50`) using `LoadOp::Load` and clipped scissor passes.
- GPU fallback policy types (`FallbackPolicy`, `RecoveryDecision`,
  `decide_gpu_recovery`) for automatic CPU fallback on device loss (`P53`).

- Browser incremental LiveView client `crates/irui-backend-web/js/irui_liveview.js`
  preserving focus, selection, scroll offsets, and IME composition with
  reconnecting WebSocket backoff (`P2`, `P3`, `P5`).
- `irui-backend-web::session` (`no_std`): `SessionStore`, `SessionEntry` with
  constant-time auth & coalescing backpressure queue (`P10`), and
  `StringDictionary` interning (`P12`).

- `irui-frontends::devtools`: toggleable `InspectorState` box-model overlay
  (`D1`), `SignalGraph` dependency DOT exporter (`D3`), and zero-dep
  `ReloadTracker` mtime watcher (`D4`, `D5`).

- MCP stdio server (`src/bin/irui/mcp.rs`) now supports `resources/list`,
  `resources/read` (`irui://version`, `irui://features`, `irui://stats`),
  `prompts/list`, and `prompts/get` (`audit_ui`, `smoke_counter`) (`D22`).

- `irui-bundle package` cross-compile flags (`--target`, `--profile`,
  `--features`, `--bin`), `irui-bundle doctor` command, Unix `0600` signing-key
  permissions, `docs/bundle-schema.json`, and `docs/RELEASE_PIPELINE.md` (`D40`,
  `D43`, `D44`).

- Documentation guides: `docs/FEATURE_TIERS.md` (`P30`),
  `docs/PERFETTO_RECIPES.md` (List 4 #103), `docs/RENDERDOC_WGPU.md` (List 4
  #104), and `docs/APG_CHECKLIST.md` (List 4 #93).

- `irui-core::editor_layout` (`no_std`): `find_all_matches`, `replace_all`,
  `matching_bracket` (`W45`), `TrackSize`/`resolve_tracks` (`W48`),
  `wrap_flex_items` (`W47`), and `ThrottleGate` (`D65`).

- `irui-core::table_tree` (`no_std`): `ColumnConfig`/`ColumnLayout` (frozen,
  hidden, reorder, column virtualization), `TreeModelState`, and `GlyphRangeSet`
  for embedded font subsetting (`W37`, `W38`, `W39`, `P42`).

- `irui-core::kit_models` (`no_std`): `DateRange`, `KanbanBoard`, `LogBuffer`,
  `NodeGraph`, `SignaturePad`, `parse_markdown` (`MarkdownBlock`), and
  `matches_css_selector`.

- Bare-metal `screen::Ui` widgets (`P41`): `radio`, `tabs`, and `banner`.

- `irui-core::creative_models` (`no_std`): `KnobState`, `XyPadState`,
  `format_hex_row`, `CanvasCamera` (`zoom_at`), and `StorySpec`.

- `irui-frontends::stubs`: `ClipboardStub`, `FileDialogStub` (`D17`), and
  bounded `DiagnosticLog` ring for MCP introspection (`D21`).

- Integration test `crates/irui-core/tests/ime_and_layout_corpus.rs` covering
  IME preedit/commit/cancel and multi-script UTF-8 wrap safety.

- `docs/SECURITY_HARDENING.md`: supply-chain (`cargo-vet`, `cargo-deny`,
  SHA-pinned Actions), signing-key, loopback DNS-rebinding, and archive
  extraction hardening checklist.

- Integration test `crates/irui-autoupdate/tests/fault_matrix.rs` covering
  malformed/wrong-channel feeds, invalid RFC-3339 timestamps, SHA-256
  tampering, and unknown channels.

- `book.toml` and `docs/SUMMARY.md` mdBook site configuration with search
  enabled (`D52`).

- `irui-backend-baremetal::panel_sinks` (`no_std`): `encode_sharp_row_lsb`
  (Sharp Memory LCD), `pack_hub75_bitplane` (HUB75 LED matrix), and
  fixed-capacity `StaticArena<T, N>` (`P40`).

- Interactive `irui` CLI parity subcommands (`D9`): `click`, `focus`, `hover`,
  `scroll`, `type`, `paste`, and `key` with `--attach <addr>`.

- `irui-core::schedule_models` (`no_std`): `GanttTask`, `CalendarWeek` /
  `CalendarEvent`, and `QrBuffer`.

- `examples/flagship_workbench.rs` (`D51`): headless workbench example with
  tabs, search filter, task checklist, progress bar, dark/light theme PPM
  output, and idle-frame assertion.

- Bare-metal `screen::Ui::scroll_list` and `screen::Ui::dialog` widgets
  (`P41`).

- `docs/MERGE_ORDER.md` (safe merge sequence for `#139`–`#281`) and
  `docs/NATIVE_OS_BACKENDS.md` (`irui-backend-os` platform/CI matrix).

- `irui-core::window` (`no_std`): canonical multi-window API shape
  (`WindowId`, `WindowConfig`, `WindowEntry`, `CloseDecision`, `WindowManager`)
  (`D70`, `P20`).

- `irui-core::edit_cache` (`no_std`): `EditHistoryRetention`
  (`DropImmediately`, `KeepFrames`, `KeepAlways`) and `HiddenEditCache<T>` so
  hidden text fields can opt into preserving undo history without breaking the
  legacy default (`A13`).

- `docs/adr/0005-text-engine-strategy.md`: documents keeping `cosmic-text` as
  default and evaluating `parley` + `fontique` behind an optional feature.

- MCP tool `irui_wait_for`: wait until a widget is present, absent, focused or
  enabled, or check it without waiting (`timeout_ms: 0`).

- Added `Ui::searchable_combo_box` (filterable dropdown), `Ui::multi_select`
  (checkbox dropdown), `Ui::slider_stepped` (step snapping + value label), and
  `Ui::confirm_dialog` (modal confirm/cancel with Escape support and
  destructive styling).

- Added `Ui::skeleton`, `Ui::badge`, `Ui::chip`, `Ui::breadcrumb`,
  `Ui::pagination`, `Ui::rating`, `Ui::card`, `Ui::labeled_frame`, and
  `Ui::status_bar`.

- Added `Ui::range_slider`, `Ui::accordion`, `Ui::list_tile`, `Ui::callout`,
  `Ui::description_list`, `Ui::wizard_steps`, and `Ui::text_counter`.

- Added `Ui::avatar`, `Ui::otp_input`, `Ui::relative_time_label`,
  `Ui::autosave_status`, and `Ui::confirm_action_button`.

### Fixed

- `irui-core`: dropping the last clone of a `Signal` recycles its version-table
  slot with a bumped version (ABA-safe), keeping the table bounded to live signals.

### Changed

- `Theme::toggled` keeps custom corner radii, spacing, font sizes and text on
  accent, not only a custom accent.
- Cached `Ui::memo` regions rerun after a theme change, when they make a
  floating subtree, and a key used twice gives two node ids.
- A NaN slider or progress value draws as zero instead of repainting every
  frame, and a number field with a reversed range no longer panics.
- A panic inside `track` no longer leaves dependency recording on.

### Fixed

- A button no longer stays highlighted after the pointer leaves, when a layout
  change had moved it under a still pointer.

- A click on a drop-down or popup that covers part of a dialog or another
  floating panel no longer also presses the control underneath, or moves the
  keyboard to a text field under it.
- Overlapping controls inside the same layer now arbitrate clicks in reverse
  paint order, respecting container clips and active modals, so a single click
  only activates or focuses the topmost control under the pointer.

### Fixed

- A deeply nested view no longer overflows the stack and closes the app.
  Containers past 100 levels are laid out flat in the 100th.

- `irui-autoupdate`: feed and appcast URLs whose file name is empty, `.`, `..`,
  or contains path separators/control characters are now rejected with
  `ManifestError::InvalidFileName`. Resumed HTTP 206 downloads verify that
  `Content-Range` starts at the existing partial length before appending.





- Updated `zbus` (`5.19.0 -> 5.19.2`), `zbus_macros` (`5.19.2`), `zvariant`
  (`5.15.1 -> 5.15.2`), and `zvariant_utils` (`4.2.1`) in `Cargo.lock` to clear
  RUSTSEC-2026-0740 and RUSTSEC-2026-0741 in `cargo-deny`.

- GPU windows open through OpenGL on Linux, on X11 and Wayland, when no Vulkan
  driver is installed. Before, they failed with "no suitable GPU adapter".
- The terminal backend shows non-ASCII text instead of `?`, gives wide
  characters two cells, keeps the background behind text, repaints after a
  failed write, and handles Up/Down, function keys, Ctrl and Alt shortcuts,
  selection with Shift, the wheel, and right and middle clicks.
- Automation and MCP accept the `Up` and `Down` keys.
- A window that loses focus no longer keeps a held mouse button or modifier,
  a second `resumed` event no longer panics, and a GPU frame dropped by a
  lost or outdated surface is drawn again without waiting for input.
- Held `Enter` key repeat now inserts newlines in multiline text fields while
  still ignoring auto-repeat for button activation and form submission
  (`FrameInput::key_repeat`).
- Opening a GPU window on a machine with no graphics driver returns the new
  `GpuError::NoGraphicsDriver`, which says what to install, instead of an empty
  `CreateSurface` error.
- Updates: a delta patch that writes past its declared size is refused before
  it is applied. An older copy of the app left open can no longer mark a new
  version healthy, so `current_version` must match the version in the feed.
  Start-up recovery and rollback survive being interrupted, and two copies
  starting at once take turns. Feed items for another operating system or an
  unsupported OS version are skipped.
- `irui-bundle` refuses to pack symlinks to folders or outside the app, and
  file names that are not UTF-8.
- A second check or install while one is running is ignored, and a panic
  inside one is reported as a failed update.
- Saving persisted state restores a file that was changed or deleted behind
  the app's back.

## [0.2.3] — 2026-12-26

### Added

- Layout and accessibility lints: `App::audit_ui` and `TestHarness::audit_ui`
  (`AuditIssue`, `AuditKind`, `AuditSeverity`) report missing labels, duplicate
  interactive labels, tiny targets (< 24×24), zero-size controls, and viewport
  overflow.
- `TestHarness` helpers: `double_click`, `right_click`, `middle_click`,
  `scroll`, `resize`, `set_theme`, and `assert_a11y_clean`.

- Testing-Library-style query and assertion helpers on `TestHarness`:
  `get_by_role`, `try_get_by_role`, `get_by_label`, `try_get_by_label`,
  `expect_text`, and `expect_absent` with explicit ambiguity and missing-node
  error messages.

- Complete index of all 33 examples in `examples/README.md`.

- CLI `irui completions <bash|zsh|fish|powershell>` subcommand generating
  zero-dependency shell completions.

- Metamorphic A -> B -> A round-trip tests in `tests/metamorphic.rs` verifying
  pixel and accessibility-tree identity across theme, resize, and state changes.

- `WindowOptions` builder (`min_size`, `max_size`, `position`, `resizable`,
  `decorations`, `maximized`, `always_on_top`, `fullscreen`, `apply_to`) in
  `irui_frontends::winit_input`.

- Added `docs/TROUBLESHOOTING.md` (feature decision tree and common errors)
  and `docs/BEST_PRACTICES.md` (accessibility, theming, i18n/RTL, performance,
  and automation security guides).

- `irui-core` (`no_std`, zero `unsafe`): added `Rect::checked_pixel_area`,
  `Rect::sanitized`, `Style::fill_portion`, `zeroize_bytes`, `zeroize_string`,
  and `Lens<S, T>`.

- `ImageFit` (`Fill`, `Contain`, `Cover`, `compute_rect`) and
  `Ui::image_with_alt` for accessible image descriptions.

- Accessibility preferences `A11yPrefs` (`reduced_motion`, `high_contrast`,
  `text_scale`, `scaled_font_size`) and focus helpers `Ui::request_focus_last`
  and `Ui::focus_clear`.

- Built-in frame profiler snapshot `FrameProfile` (`skip_rate`,
  `layout_hit_rate`) and `App::frame_profile()`.

- Opt-in signed auto-updates through the `autoupdate`, `autoupdate-http` and
  `autoupdate-delta` features and the new `irui-autoupdate` crate: release
  channels, staged rollouts, delta downloads and rollback after a failed startup.
  See [Packaging and auto-updates](docs/AUTOUPDATE.md).
- `Theme::from_seed` generates a contrast-checked light or dark theme from a
  single brand accent color, and `StateColors` / `Theme::state_colors` /
  `Theme::pressed` expose complete resting/hover/pressed/disabled color sets.

- `irui_core::keymap` adds `KeyBinding`, `ShortcutRegistry`, `ShortcutEntry`,
  and `ShortcutConflict` with scope-aware conflict detection and hint formatting.
- The new `irui-bundle` CLI packages installers, creates delta patches and
  signs update feeds. `irui new my-app --updatable` scaffolds an updatable app.
- `irui::kit::update_banner` shows update progress with Install, Restart and
  Dismiss actions.
- `Application::on_first_frame` runs after the first successful presentation,
  and `ui.request_exit()` closes the app from a view.
- `Screen::with_text_system` lets a bare-metal screen draw with a custom font.

### Changed

- The bare-metal backend sends nearby changed regions as separate display
  windows. With its new antialiased font, the thermostat demo sends 8,232
  pixels for a temperature update, down from 9,212.

### Fixed

- Automation and MCP clicks fail with "changed since it was read" when a list
  reorders and the node ID now belongs to another row.

## [0.2.2] — 2026-12-14

### Added

- Use `Button::accessibility_label` to give an icon button a descriptive name
  for screen readers and automation without changing its visible caption.

## [0.2.1] — 2026-12-14

### Added

- Find widgets by exact accessibility label and optional role with
  `irui tree --label` or the `irui_find` MCP tool. Matches include node IDs and ancestry.
- Perfetto frame spans report what triggered the frame and which phases ran.
- A standalone browser LiveView counter demonstrates binary events and scene patches.
- Set `IRUI_PRESENT_MODE=mailbox` to opt into Mailbox on supported GPU surfaces.
  FIFO remains the default and fallback.

### Changed

- Reduce work in large reactive lists, accessibility snapshots, editor undo
  and selection, Taffy layout, GPU uploads, screenshots and terminal redraws.
- Start the README and guide with the windowed counter.

## [0.2.0] — 2026-12-12

### Upgrading from 0.1

- `Ui::checkbox` and `Ui::checkbox_styled` take the value first, as in egui:
  `ui.checkbox(&mut on, "Label")`. The compiler flags every old call with a type
  error. Swap the first two arguments to fix it.
- `button_styled`, `button_enabled`, `button_enabled_styled`, `button_msg` and
  `button_msg_styled` are deprecated in favour of the `Button` builder. They still
  work and are removed in 0.3. Replace them as follows:
  - `ui.button_msg(t, msg)` → `ui.add(Button::new(t).on_press(msg))`
  - `ui.button_styled(t, s)` → `ui.add(Button::new(t).style(s)).clicked()`
  - `ui.button_enabled(t, en)` → `ui.add(Button::new(t).enabled(en).focusable(true)).clicked()`
  - add `.style(s)` for the `_styled` variants.
  `ui.button(t)` stays as the short form.
- `Ui::toggle` also takes the value first: `ui.toggle(&mut on, "Wi-Fi")`.
- `Program::update` returns `Task<Msg>`. Return `Task::none()` when there is no
  follow-up work (see the effects entry below).
- Exhaustive `FrameInput` literals need the new input fields. Use
  `..FrameInput::default()` for fields your host does not provide.
- Exhaustive matches on `KeyAction` and `ClientKey` need to handle the new
  navigation keys.
- The quad renderer uses wgpu 31. Replace `VelloDevice` with `WgpuRenderer`
  for GPU rendering or `VelloCpuDevice` for software rendering. Use built-in
  or Taffy layout in place of `kasuari-layout` and `shaped-text` in place
  of `parley-text`.

### Added

- `irui::app` runs a stateful view closure and `irui::immediate` wraps an
  `ImmediateApp`. App builders configure the title, size, theme and subscriptions,
  and can build a headless `TestHarness` from the same view.
- `TopBottomPanel`, `SidePanel`, `CentralPanel` and `SplitPane` compose desktop
  layouts with resizable dividers. `ScrollArea` keeps its own scroll state and
  supports draggable horizontal and vertical scrollbars.
- `Table` builds the visible rows of a large dataset and supports sortable headers,
  resizable columns, keyboard navigation, row selection and row context menus.
  Widget responses expose focus, hover and bounds, and can open context menus.
- `irui new` scaffolds immediate, Elm, dashboard and TUI apps with headless
  tests. `irui doctor` checks the Rust toolchain, features and GPU adapter.
  `inspect`, `tree` and `screenshot` can attach to a running app.
- The [Studio example](examples/studio.rs) combines these APIs in a 10,000-row
  service inspector with sorting, filtering and a theme toggle.
- The CPU and wgpu renderers draw registered RGBA8 images, rounded borders,
  vector lines and drop shadows. `Style::clip()` clips descendant painting
  to the container's rectangular bounds.
- Desktop input supports keyboard shortcuts, function keys, multi-click
  selection and pixel-level scrolling.
- The native Win32 host (`irui::run_native`) starts the automation endpoint
  when `IRUI_AUTOMATION` is set and the `automation` feature is on, so
  `irui mcp --attach` can drive native-control apps too.
  `Win32App::enable_automation` binds it to a chosen address.
- Side effects in the Elm-style app model: `Program::update` returns a
  `Task` (`none`, `done`, `after`, `perform` for futures,
  `spawn_blocking` for blocking work, `batch`, `map`, `abortable`), and the new
  `Program::subscription` declares recurring messages with
  `Subscription::every`. Effects need no async runtime dependency; the window
  and terminal runners wake for finished work and timers, and an app with
  nothing in flight still sleeps. See `examples/effects.rs`.
- `App::set_waker`, `App::run_effects`, `App::settle`,
  `App::effects_in_flight` and `App::subscriptions_running` for custom hosts
  and tests.
- `automation` feature: run an app with `IRUI_AUTOMATION=1` and it serves a
  loopback JSON-lines endpoint to click, type, press keys, scroll, focus, read
  the accessibility tree and frame counters, and take screenshots. The winit
  runners start it automatically; other hosts call `Automation::poll_with`.
- The MCP server attaches to such an app (`irui mcp --attach ADDR` or the
  `irui_attach` tool) with new `irui_tree`, `irui_click`, `irui_type`,
  `irui_key`, `irui_scroll`, `irui_focus`, `irui_screenshot` (PNG) and
  `irui_stats` tools. Unattached, the same tools drive the built-in counter.
- Idle-cost tests (`tests/idle.rs`) and a real-window check
  (`scripts/idle_e2e.py`, run in CI under Xvfb): untouched windows render 0
  frames and use no measurable CPU; pointer motion that changes nothing paints nothing.
- `cargo add irui` now opens a real window: the `window` and `accesskit-winit`
  features are on by default, and the README quickstart runs a clickable
  counter with `irui::run` (`examples/quickstart.rs`). Use
  `default-features = false` for headless, terminal or embedded builds.
- HiDPI: windows follow the platform scale factor. Layout, input and the
  accessibility tree stay in logical pixels while drawing happens at physical
  resolution. `App::set_scale_factor`, `App::scale_factor` and
  `irui_core::render::scale_items_into` expose this to custom hosts.
- The Win32 host is complete: `irui::run_native` (feature `win32`) and
  `irui_backend_os::windows_host::{run, Win32App}` run a message loop that
  turns native button, checkbox, text field and slider events into frames,
  follows per-monitor DPI (v2) with the system message font, resizes with the
  window, and wakes on signals and timers. See `examples/win32_native.rs`.
- `FrameInput::access_value` sets a text field's or slider's value from a
  native control or an assistive technology.
- App kit ([docs/APP_KIT.md](docs/APP_KIT.md), `examples/app_kit.rs`):
  - `irui::snapshot`: golden-file snapshot tests for text, layout,
    accessibility and pixels (dependency-free PNG with a diff image),
    accepted with `IRUI_UPDATE_SNAPSHOTS=1`.
  - `History<T>`: undo/redo for any model, with grouped edits and a step limit.
  - `irui::fuzzy` and `kit::CommandPalette`: smart-case fuzzy ranking and a
    palette widget.
  - `kit::Toasts`: notifications that wake the app only when one expires.
  - `kit::tree_view` / `TreeState`: expandable tree with keyboard navigation.
  - `irui::i18n`: message catalogs with `{name}` arguments, CLDR plural
    rules, locale fallback, RTL detection and missing-key reports.
  - `irui::persist` (feature `persist`): atomic JSON state files in the
    platform config folder that skip unchanged writes.
- `Ui::input()` exposes the frame's raw input to widgets outside `ui.rs`.
- Migration guides for egui and Iced users (`docs/migrating/`) with side-by-side
  code, and the ports `examples/from_egui.rs` and `examples/from_iced.rs`.
- egui- and Iced-shaped widget builders in `irui::widget`: `ui.add(Button::new("Save")).clicked()`,
  `Slider::new(&mut age, 0..=120).text("age")` over any integer or float range,
  `Checkbox::new(&mut on, "Label")`, `TextEdit::singleline(&mut s).hint_text(..)`,
  and Iced's `button("+").on_press(Msg)`, `text(..)`, `checkbox(v).label(..).on_toggle(..)`,
  `slider(range, v, Msg::Changed)` and `text_input(placeholder, &v).on_input(..)`.
  `ui.add` returns a `Response` with `clicked()` and `changed()`. Your own widgets
  can implement `Widget`. All of these build the same nodes as the existing `Ui` methods.
- egui-named `Ui` helpers: `horizontal`, `vertical`, `heading`, `add_space`,
  `text_edit_singleline`, `text_edit_multiline`.
- `irui::application(boot, update, view)`: an Iced-style app from plain functions,
  with `.title(..)`, `.window_size(..)`, `.run()` (feature `window`), `.into_app()`
  and `.into_harness()`.
- Standard conversions: `Point`/`Size` from `(f32, f32)` and `[f32; 2]` (and back),
  `Default` for `Point`, `Size` and `Rect`, `Edges` from `f32`, `[h, v]` and
  `[top, right, bottom, left]`, `Color` from `[u8; 3]`, `[u8; 4]` and `(u8, u8, u8)`.
- The prelude now also exports `ImmediateApp`, `Immediate`, `NoMsg` and the widget
  builder types.
- Bare-metal frame loop (`irui_backend_baremetal::screen`): a `no_std`
  immediate-mode builder with touch and button-focus input, layout and
  damage tracking, and framebuffer-free strip streaming
  (`irui_backend_baremetal::stream`) to any display, including
  `embedded-graphics` drivers.
- Embedded demo in `embedded/`: STM32F411 + ST7789 firmware, a desktop
  simulator, and a QEMU Cortex-M4 run that CI checks against the simulator.
- `CpuRenderer::render_strips_in` renders strips for one pixel rectangle.
- Declared a minimum supported Rust version of 1.96 (`rust-version` in every
  workspace crate), with a CI job that checks the workspace on that toolchain.
- Text fields are now full editors: a drawn caret, selection (Shift+arrows,
  click, drag, Shift+click), word movement and deletion, select all, copy, cut,
  paste, and undo/redo with typing merged per word. `text_area` and
  `text_editor` take Enter and Up/Down. Long single-line text scrolls to keep
  the caret visible. The engine is `irui::text_edit::EditState`, usable on its own.
- `Ui::text_view`: a virtualized editor and log viewer over any
  `text_doc::Document` (the built-in `Lines`, optionally capped as a log
  that drops its oldest lines, or `RopeEditor` with the `rope` feature). Only
  visible rows become nodes, so a 1,000,000-line document costs the same per
  frame as a short one. Line numbers,
  follow-tail, wheel/Page/arrow navigation, multi-line selection, copy, and for
  editors typing with auto-indent and undo/redo. Long lines are windowed
  around the caret.
- `App` rebuilds its string interner after 32 MiB of interned text
  (`Stats::interner_compactions`); before, every distinct string ever shown
  stayed in memory.
- `TestHarness` can drive text fields: `press_with`, `backspace`, `command`,
  `paste`, `ime_preedit`, `ime_commit`.
- docs.rs builds every crate with all features and labels each feature-gated
  item with the feature it needs. CI builds the docs the same way.
- `irui::prelude`: one curated import for apps (`use irui::prelude::*`) with the
  app model, styling, geometry, signals and the test harness. The crate-root
  glob still works.
- A [stability policy](docs/STABILITY.md): what counts as public API and what
  patch and minor releases may change. Pull requests get an advisory
  cargo-semver-checks report; release tags fail if the version bump is too small.
- CI checks dependencies with cargo-deny (advisories, licenses, sources) and runs
  the tests without the repository's `[patch.crates-io]` pins, so crates.io users
  get the same results. Dependabot proposes Cargo and GitHub Actions updates weekly.
- `Ui::reactive(key, |ui| ..)` builds a subtree that reruns only when a signal it
  read with `Signal::get` changed, or when input reaches a widget inside it. Other
  frames reuse the previous nodes without calling the closure.
  `examples/bench_reactive.rs` compares it with rebuilding every row.
- `report_deps` adds recorded signal reads to the enclosing `track` scope.
- `App::memo_cache` and the `MemoCache` type expose the cached regions.

### Changed

- Reactive subtrees and virtualized tables reuse more layout and input work.
  The CPU renderer narrows repaint bounds when the clip commands stay stable,
  and the software window runner presents large redraws as a full surface.
- Escape reaches the app as input. Use platform window controls to close a
  desktop window and Ctrl+C to exit a terminal app.
- Desktop defaults enable shaped system fonts, clipboard support and
  grapheme-aware editing. Headless apps can use the built-in bitmap font.
- The wgpu renderer uploads only changed instances when their count stays
  fixed. The GPU window, terminal and Win32 native runners skip redundant
  CPU rasterization. `App::write_ppm` rasterizes on demand in those runners.
- **Breaking:** `Program::update` now returns `Task<Self::Msg>`. Existing
  apps add `-> Task<Msg>` to the signature and end `update` with
  `Task::none()`.
- `App::dispatch` starts the task `update` returns.
- Window sizes passed to `run`, `run_windowed` and `run_windowed_cpu` are
  logical pixels; `WinitBackend::on_resize` receives the physical surface size.
- `Ui::checkbox(value, label)` and `Ui::checkbox_styled(value, label, style)`
  take egui's argument order (breaking; see "Upgrading from 0.1").
- `Button`, `Checkbox`, `Label`, `Slider`, `TextEdit`, `Response` and `Widget` are
  also exported from the crate root.
- `Ui::memo` also reruns when a signal read inside it changes, and it keeps clicks,
  keyboard input, focus, accessibility labels, signal bindings and motions working
  inside reused subtrees. Before, a reused subtree dropped them. Cached subtrees that
  no frame uses are dropped at the end of the frame.
- `Ui::new` takes one `&mut MemoCache` in place of the template map and the two
  hit and miss counters.
- **Breaking:** GPU and native-host APIs return typed errors instead of `String`.
  `WgpuRenderer` and `FallbackDevice` use `irui_backend_gpu::GpuError`;
  the Win32, AppKit, GTK and UIKit hosts use `irui_backend_os::HostError`. Both
  are `#[non_exhaustive]` and implement `std::error::Error`.
- **Breaking:** `irui::html::parse` returns `HtmlError`, which carries the message
  and the byte offset, instead of `String`.
- **Breaking:** `irui::snapshot::Image::from_png` returns `PngError`, and the Win32
  `Win32App::new`, `Win32App::run` and `run_native` return `HostError`, instead of `String`.
- `run_windowed` and `run_windowed_cpu` return the window or surface setup
  error instead of printing it and returning `Ok(())`.
- The framework comparison benchmarks and their patched third-party crates moved to
  [IRUI-compare-bench](https://github.com/QromaDigital/IRUI-compare-bench). The glyph atlas packing benchmark stays in `bench/glyph-atlas`.

### Deprecated

- `Ui::button_styled`, `button_enabled`, `button_enabled_styled`, `button_msg` and
  `button_msg_styled`, replaced by `ui.add(Button::new(..))`. Removal is planned for 0.3.

### Fixed

- A click in a windowed app now shows its result immediately. The view could
  read state before the click handler changed it, and the window kept showing
  the old value until the next input.
- The Win32 host no longer shows a text field's placeholder as its text.
- With `accesskit-winit`, the first frame was painted while the window was
  hidden and the visible window stayed blank until the first input.
- IME input works in winit windows. While a text field has focus, the
  candidate window follows the caret and composition replaces the selection.
  Key input goes to the IME while it is open.
- Copy and cut now reach the OS clipboard with the `clipboard` feature.

### Removed

- Removed the `vello`, `kasuari-layout` and `parley-text` features and their
  public adapters. Removed the bare-metal `eval_scanline` module and
  `fontdue` feature, plus the GPU evaluation features `etagere` and
  `glyphon-eval`.
- The experimental `persistent-arena` feature, with `build_scene_persistent` and
  `PrevScene`. It saved 5 to 8% of scene building at best, and it reused stale
  items for containers holding a hovered button, so hover highlights never
  appeared. `Ui::reactive` and `Ui::memo` skip the view work instead.

## [0.1.1] — 2026-12-09

### Fixed

- Cargo packages declare `MIT OR Apache-2.0` and include both license texts.
- Updated the workspace and benchmark lockfiles to Serde 1.0.230.

### Changed

- Publishing a GitHub release automatically uploads the workspace crates through crates.io Trusted Publishing.
- The README quickstart and CLI examples use the published crates.

## [0.1.0] — 2026-12-09

### Removed

- Legacy compatibility aliases. Use the advertised `irui_*` MCP tools,
  `IRUI_SMOKE_SECONDS` for window smoke tests, and the `IruiWake` event type.

### Fixed

- IME preedit and commits follow the focused text field when click or Tab
  changes focus in the same frame. Multiline text areas display composition
  before it is committed.
- Clicking a button that became disabled since the last frame preserves the
  current keyboard focus.

- `Color::lerp_oklch` from or to a grey (white, black, any neutral) no longer
  swings through an unrelated hue: white→blue passed through green and
  white→red through orange, because a grey's hue is `atan2` of rounding noise.
  A grey now takes the other colour's hue, as CSS Color 4 does. Its alpha also
  rounds like `Color::lerp` (127 → 128 at the midpoint of 0→255).
- `TextEditor` no longer panics when the app shortens or clears its public
  `text` behind the cursor (for example a chat box cleared after send):
  Backspace, Delete, the arrows, Home and End sliced past the end. Every edit
  now starts from a cursor clamped into the text and onto a character boundary.
  IME previews tolerate stale byte offsets, and rope-backed edits handle multibyte text.

### Added

- GPU vello backend (feature `vello`): `VelloDevice` encodes the scene as a
  `vello::Scene` (kurbo shapes incl. rounded rects; vector glyph outlines
  via the new `TextSystem::glyph_outline` default method, implemented by
  cosmic-text) and renders to an offscreen wgpu texture; `for_surface`
  presents live windows via intermediate texture + `TextureBlitter`
  (vello's compute fine stage can't bind surface textures directly).
- tiny-skia CPU backend (feature `tiny-skia`): `TinySkiaDevice` with
  damage-scoped repaint (`render_damage` copies only damaged rows).
- `ui-events-winit` bridge (feature `ui-events-winit`): both winit runners
  reduce winit pointer events through `WindowEventReducer` into
  `UiEventsInput`; keyboard/IME stay on the direct path.
- kittest-style `TestHarness` accessibility queries: `find_access`,
  `click_access`, `click_role`, `a11y_snapshot`.

### Changed

- wgpu quad pipeline is now instanced (Glacex pattern): one shared unit
  quad + per-instance rect/color/uv/radius-kind expanded in the shader
  (one instance per quad instead of six expanded vertices).
- wgpu unified on 30 (downgraded from 31; vello 0.12 pins wgpu 30 and no
  wgpu-31 vello is released): one wgpu major in the tree, `VelloDevice`
  can share the quad pipeline's device via `new_with`. Only descriptor
  fields differed. The repository caps concurrent Cargo jobs at two to
  accommodate Windows builders with limited paging space.

- Upgraded wgpu 26 → 31 (Surface `CurrentSurfaceTexture` enum, explicit
  `Queue::present`, new descriptor fields, `QueueDep` timestamp period);
  GPU timestamp profiling added (`enable_profiling`/`last_gpu_us`,
  measured 10.24µs for the smoke scene on GTX 1070).
- AccessKit is now fed live in the wgpu runner via `accesskit_winit`
  (initial tree + per-frame `TreeUpdate`s, Click/Focus actions mapped to
  clicks/focus) behind feature `accesskit-winit`.

### Earlier development

- `compare-bench/`: same-program (tick + 60 rows) frame-cost comparison.
  IRUI, egui, Iced, and Slint have separate paths for the workload.
- Executor-lite (`Executor`, `App::spawn_task` stepped per frame),
  signal bindings + derived labels, keyboard focus model with Tab
  cycling, call-site widget identity, view-build memoization (`ui.motion`
  springs, `ui.memo`), generational arena handles, `geom.rs` extraction
  and the `bench_large` example for 10,000-node workloads.
- Blit blueprint adoption (ADR 0005): frame-to-frame rect motion springs
  (`ui.motion`), typed ambient context (`set_context`/`Ui::context`),
  derived text bindings (`label_derived`), external repaint requests,
  softbuffer damage-scoped present, terminal cell-diff present.
- Ecosystem breadth (M5): spring/easing/keyframe animation (`anim.rs`),
  ANSI terminal backend (`TerminalDevice`), equal-track grid layout
  (`ui.grid`) + full taffy backend (feature `taffy-layout`),
  uniform-grid spatial hit-testing (`SpatialIndex`),
  multi-line `text_area`/`text_editor` with cursor editing, IME
  composition/commit handling, clipboard paste (feature `clipboard`),
  rope-backed editor buffer (feature `rope`, ropey),
  AccessKit node conversion + live `accessibility_tree()` (feature
  `accesskit`), zero-GPU softbuffer window path (feature `softbuffer`),
  signal-bound retained widgets, keyboard focus model, and view-build
  memoization (`ui.memo`).
- Added the guide, testing instructions, contribution and security policies,
  and architecture decision records.
- Added the optional CLI and read-only MCP demo tools, with version and
  compiled-feature reporting.

## [M4] — 2026-12-06 — Execution-model hardening

### Fixed / changed (external architecture review)

- Signal wakeups: `register_wakeup` fires only on real value changes;
  `App::wake_in` schedules timer wakeups; winit runner sleeps in
  `Wait`/`WaitUntil` and wakes via a `IruiWake` user-event.
- Widget identity excludes dynamic display text (typing/label toggles no
  longer mint new ids); added `ui.key(k)` and `ui.scope(name, ..)`
  (keyed transparent container) for sibling-insertion stability.
- `CustomWidget` protocols: `damage_key()` repaint requests mixed into
  node own-hash, pointer capture (drag events outside rect until release),
  `accessibility()` hook collected via `App::accessibility()`.
- Documented ordering contract (msgs drain after the whole view; hit-test
  against last frame's rects) with regression tests; damage-propagation
  regression test for height-driven sibling reflow.
- 26 tests green across default/`window`/`shaped-text` feature sets.

## [M3] — 2026-12-06 — Real text shaping (`shaped-text`)

- `CosmicTextSystem` (cosmic-text 0.19 + swash): real measurement
  (proportional advances, font fallback) and glyph rasterization,
  installed via `App::set_text_system`; CPU renderer blits shaped
  coverage, wgpu atlas rebuilds from shaped glyphs (95-glyph ASCII atlas
  verified in `gpu_smoke`). Built-in 5×7 bitmap remains the fallback.

## [M2] — 2026-12-06 — Real window + GPU backend (`window`)

- `WgpuRenderer` over the batched scene (SDF rounded rects, glyph atlas,
  sRGB-linearized colours) + winit runner (`run_windowed`, `FrameInput`
  from OS events, `IRUI_SMOKE_SECONDS` auto-exit smoke mode).
- `gpu_smoke`: offscreen readback matches CPU pixels exactly on GTX 1070.
  `windowed` example verified by live run + desktop screenshot.

## [M1] — 2026-12-06 — Widgets & interactions

- Button/checkbox/slider/text-input/image widgets, hover states,
  virtualised lists (100k rows render a viewport of nodes).
- Integration tests drive simulated input (clicks/drags/typing) and assert
  model state, scene contents, damage area and framebuffer pixels.

## [M0] — 2026-12-06 — Unified headless core

- GPUI+CPUI+egui+Iced+Slint synthesis: Elm `Program`, immediate `Ui`,
  reactive `Signal`s, arena element tree, flex layout with structural-hash
  cache, own-hash diff/damage, pooled scene, CPU software rasterizer,
  frame-skip on identical view output, FM-style `FastMap` internals.
- Extension seams: `ImmediateApp`, `ViewProgram`, `CustomWidget`,
  `TextSystem`, `GpuDevice`.
