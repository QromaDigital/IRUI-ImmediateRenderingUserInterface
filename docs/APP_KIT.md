# App kit

Building blocks most real apps need, all optional, all headless-testable.
Each keeps its state in a plain struct you own, so it works with `Program`,
`ImmediateApp` and `ViewProgram` alike. Run
`cargo run --locked --example app_kit` (or `-- pl` for Polish) to see them
together.

| Piece | Module | Needs |
| --- | --- | --- |
| Undo/redo of any model | `irui::history` | nothing (`no_std`) |
| Fuzzy matching | `irui::fuzzy` | nothing (`no_std`) |
| Translations, plurals, RTL detection | `irui::i18n` | nothing (`no_std`) |
| Toasts | `irui::kit::toast` | nothing |
| Command palette | `irui::kit::palette` | nothing |
| Tree view | `irui::kit::tree_view` | nothing |
| Update banner | `irui::kit::update_banner` | nothing (pairs with `autoupdate`) |
| Snapshot tests | `irui::snapshot` | nothing |
| Saved settings / state | `irui::persist` | feature `persist` (serde) |

## Undo and redo

```rust
use irui::History;

let mut history = History::new(200);
// Records the old value only if the closure changed something.
history.edit(&mut model.doc, |doc| doc.rename(id, "new name"));
// Typing into one field undoes as one step:
history.edit_grouped(&mut model.doc, field_id, |doc| doc.title.push(c));
history.undo(&mut model.doc);
history.redo(&mut model.doc);
```

Snapshots are clones, which suits forms, settings and small documents. For
large text use the editor's own edit log.

## Command palette and fuzzy matching

`CommandPalette::show(ui, &names)` draws the palette while it is open and
returns the chosen index. While open it takes typed text, Backspace, Enter
and PageUp/PageDown. `irui::fuzzy_filter(query, &items)` is the same ranking
on its own: word starts, camelCase humps and consecutive letters score
higher; matching is smart-case; results carry matched character indices
for highlighting.

## Toasts

```rust
model.toasts.success("Saved");
model.toasts.error("Disk full"); // errors stay until dismissed
// in view:
irui::kit::show_toasts(ui, &mut model.toasts);
// in Program::after_frame, so the app sleeps until the next expiry:
let next = app.model.toasts.next_deadline();
irui::kit::wake_at(app, next);
```

A toast costs one frame to appear and one to disappear; nothing runs while
it is on screen.

## Tree view

`TreeState` remembers expanded and selected ids; your data stays where it
is. `state.rows(&roots, |id| children_of(id))` lists the visible rows and
`tree_view(ui, &mut state, &rows, |id| name_of(id))` draws them and returns
`TreeEvent::Selected` / `Toggled`. Right/Left expand, collapse and move
between parent and child; Home/End/PageUp/PageDown move the selection;
Enter/Space toggle. For very large trees, feed the rows to
`Ui::virtual_scroll`.

## Translations

Catalogs are small text files, one per locale:

```text
greeting = Hello, {name}!
unread[one] = {count} unread message
unread[other] = {count} unread messages
```

```rust
use irui::{Arg, Catalog, Localizer};

let mut l = Localizer::new(&irui::i18n::env_locale().unwrap_or("en".into()));
l.add(Catalog::parse("en", include_str!("../i18n/en.txt"))?);
l.add(Catalog::parse("de", include_str!("../i18n/de.txt"))?);
ui.label(&l.tr("unread", &[("count", Arg::from(n))]));
```

Lookups fall back `de-AT` → `de` → `en`. Plural variants follow the CLDR
rules for the major languages (English, French, German, Spanish, Russian,
Polish, Czech, Arabic, Hebrew, Japanese and others; see `plural_category`).
A missing key renders as the key; `Localizer::missing()` lists them, so a
test that renders every screen can assert nothing is untranslated, and
`untranslated("de")` lists what a translator still has to do.
`Localizer::is_rtl()` tells you when to mirror a layout.

## Snapshot tests

See [Testing](../TESTING.md#snapshot-tests).

## Saved state

```rust
// Cargo.toml: irui = { version = "...", features = ["persist"] }
use irui::persist::Store;

let mut store = Store::new("my-app")?;              // platform config folder
let mut settings: Settings = store.load_or_default("settings")?;
// After each update; writes only when the JSON changed, atomically.
store.save("settings", &settings)?;
```

If a file no longer parses, `load_or_default` keeps its bytes in
`settings.json.bad` or a numbered backup, then uses the default. Existing
backups are preserved. The original stays in place until the next save;
read and backup failures are returned to the caller. `IRUI_CONFIG_DIR`
overrides the folder for tests and portable installs.
