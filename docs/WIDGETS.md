# Widgets

Every built-in widget, how finished it is, and where to see it.
`cargo run --example widgets` opens the gallery. Add
`--no-default-features` to write `target/widgets-dark.ppm`
and `target/widgets-light.ppm` headlessly.

![Widget gallery, dark theme](images/widgets-dark.png)
![Widget gallery, light theme](images/widgets-light.png)

| Widget | Status | `Ui` method | Notes |
| --- | --- | --- | --- |
| Label | Stable | `label`, `label_styled`, `label_fmt` | Wraps to its box |
| Button | Stable | `button`, `ui.add(Button::new(..).enabled(..).focusable(..).on_press(..))` | Keyboard focus, disabled state (every input widget has an `*_enabled` variant) |
| Checkbox | Stable | `checkbox`, `checkbox_signal` | Keyboard Space/Enter; `*_enabled` variants disable |
| Text input / area | Stable | `text_input`, `text_area`, `text_editor` | IME preview; `*_enabled` variants disable |
| Password field | New | `password_input`, `password_input_shown` | Bullets in scene and a11y tree; reveal is your call |
| Form field | New | `form_field`, `required_error` | Label, required `*`, help/error text |
| Number input / drag value | New | `number_input`, `drag_value` | Stepper + typing, or scrub/arrows; snapped to step grid |
| Slider | Stable | `slider`, `slider_signal` | Arrow/Home/End/Page keys when focused; `slider_enabled` |
| Progress bar | Stable | `progress` | |
| Spinner / indeterminate progress | New | `spinner`, `progress_indeterminate` | Caller advances `phase`; idle still sleeps |
| Virtual list | Stable | `virtual_list`, `virtual_scroll` | 100k+ keyed rows |
| Window panel | Stable | `window` | Titled surface |
| Tooltip | New | `tooltip` | Shows under the widget made just before it |
| Combo box | New | `combo_box` | Floating list; closes on outside click |
| Date picker | New | `date_picker`, `Date` | Month calendar; arrows and Page keys on the field; English names, Monday first |
| Colour picker | New | `color_picker` | Preset swatches, hue/saturation/brightness/opacity sliders, hex entry |
| Menu | New | `menu_button`, `menu_item` | Item click closes the menu |
| Tabs | New | `tabs` | Segmented bar |
| Radio button | New | `radio`, `radio_value` | |
| Toggle switch | New | `toggle` | Mouse and keyboard (Space/Enter) |
| Separator | New | `separator` | Horizontal in a column, vertical in a row |
| Collapsing section | New | `collapsing` | Remembers open state |
| Modal dialog | New | `modal` | Named dialog with modal semantics and scoped focus |
| Tabs and panel | New | `tabs`, `tabs_with_panel` | Named selected panel and keyboard navigation |
| Drag and drop | New | `drag_source`, `drop_target`, `dragging` | Ghost follows the pointer |
| Floating layer | New | `floating` | Building block for popups |
| Tree view | New | `kit::tree_view` | Keyboard navigation; walks your data through a callback |
| Scroll area | Stable | `ScrollArea::vertical/horizontal/both`, `ui.scroll_area` | Auto-persisted state, 2D draggable scrollbars |
| Layout panels | New | `TopBottomPanel`, `SidePanel`, `CentralPanel`, `SplitPane` | Bounded desktop shells with resizable dividers |
| Data table | New | `Table`, `Column`, `TableState` | Virtualized 100k+ rows, header sorting, column resizing, row context menus |
| Context menu | New | `ui.context_menu`, `Response::context_menu`, `TableResponse::row_context_menu` | Right-click popup; closes on item click, Escape, or outside click |
| Date and color pickers | Planned | | |
| Toasts | New | `kit::Toasts`, `kit::show_toasts` | Expire on their own |
| Command palette | New | `kit::CommandPalette` | |

"New" widgets have unit tests in `crates/irui-frontends/src/ui/widgets.rs`
and are exercised in `examples/todo.rs`, `examples/widgets.rs`, and
`examples/app_kit.rs`; their APIs may still evolve before 1.0.

## Themes

`Theme::dark()` (the default) and `Theme::light()` hold every color, radius,
spacing and font size widgets use. Switch with `ui.set_theme(...)` at the top
of `view`, or `app.set_theme(...)`; the whole window repaints once. A style
you set yourself always wins over the theme. To brand an app, change one
token:

```rust,ignore
ui.set_theme(Theme { accent: Color::rgb(0x7c, 0x3a, 0xed), ..Theme::light() });
```

Both themes are tested for WCAG AA contrast (text 4.5:1, controls 3:1).
