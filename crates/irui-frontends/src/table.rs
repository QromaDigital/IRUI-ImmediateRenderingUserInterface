//! Virtualized, sortable, resizable data table widget.
//!
//! Renders only the visible viewport rows each frame, so a 100,000-row table
//! stays instant and keeps IRUI's zero-idle skip gate intact.
//!
//! ```
//! # use irui_frontends::{table::*, ui::Ui};
//! # fn view(ui: &mut Ui<'_, ()>, state: &mut TableState, rows: &[(u32, &str)]) {
//! let resp = Table::new("items")
//!     .columns([
//!         Column::fixed(80.0).header("ID").sortable(true),
//!         Column::remainder().header("Name").sortable(true),
//!     ])
//!     .show(ui, state, rows.len(), |idx, row| {
//!         let (id, name) = rows[idx];
//!         row.cell(|ui| ui.label(id.to_string()));
//!         row.cell(|ui| ui.label(name));
//!     });
//! resp.row_context_menu(ui, |idx, ui| {
//!     if ui.menu_item(format!("Inspect row {idx}")) {}
//! });
//! # }
//! ```

use irui_core::core::{
    fnv1a, mix_u64, Align, CursorIcon, Edges, Justify, KeyAction, NodeId, Point, Style,
};
use irui_core::tree::Kind;

use crate::ui::{ScrollController, Ui};

const TABLE_SEED: u64 = 0x5441_424c_455f_4944;
const HEADER_SALT: u64 = 0x4845_4144_4552_0001;
const HEADER_CELL_SALT: u64 = 0x4843_454c_4c00_0002;
const RESIZE_SALT: u64 = 0x5245_5349_5a45_0003;
const BODY_ROW_SALT: u64 = 0x424f_4459_5257_0004;
const BODY_VP_SALT: u64 = 0x424f_4459_5650_0005;
const VTRACK_SALT: u64 = 0x5654_5241_434b_0006;
const ROW_SALT: u64 = 0x5452_4f57_0000_0007;

/// Sort direction for a [`Table`] column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortOrder {
    /// Smallest to largest (`A -> Z`, `0 -> 9`).
    Ascending,
    /// Largest to smallest (`Z -> A`, `9 -> 0`).
    Descending,
}

impl SortOrder {
    /// Flips [`Ascending`](Self::Ascending) and [`Descending`](Self::Descending).
    pub fn toggle(self) -> Self {
        match self {
            Self::Ascending => Self::Descending,
            Self::Descending => Self::Ascending,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum ColumnSizing {
    Fixed(f32),
    Initial(f32),
    Remainder,
}

/// Column definition for [`Table`].
#[derive(Debug, Clone)]
pub struct Column {
    header: String,
    sizing: ColumnSizing,
    min_width: f32,
    max_width: f32,
    sortable: bool,
    resizable: bool,
}

impl Column {
    /// A fixed-width column in logical pixels (non-resizable by default).
    pub fn fixed(width: f32) -> Self {
        let w = if width.is_finite() {
            width.max(16.0)
        } else {
            80.0
        };
        Self {
            header: String::new(),
            sizing: ColumnSizing::Fixed(w),
            min_width: w.min(48.0),
            max_width: w.max(600.0),
            sortable: false,
            resizable: false,
        }
    }

    /// A column starting at `width` logical pixels, resizable by default
    /// (call [`.resizable(false)`](Self::resizable) to lock its width).
    pub fn initial(width: f32) -> Self {
        let w = if width.is_finite() {
            width.max(16.0)
        } else {
            100.0
        };
        Self {
            header: String::new(),
            sizing: ColumnSizing::Initial(w),
            min_width: 48.0_f32.min(w),
            max_width: 600.0_f32.max(w),
            sortable: false,
            resizable: true,
        }
    }

    /// A flexible column that shares all remaining horizontal width.
    pub fn remainder() -> Self {
        Self {
            header: String::new(),
            sizing: ColumnSizing::Remainder,
            min_width: 48.0,
            max_width: f32::INFINITY,
            sortable: false,
            resizable: false,
        }
    }

    /// Sets the column header label.
    pub fn header(mut self, label: impl AsRef<str>) -> Self {
        self.header = label.as_ref().to_owned();
        self
    }

    /// Sets the minimum width when resizing (raising `max_width` if needed so
    /// `min_width <= max_width` always holds).
    pub fn min_width(mut self, width: f32) -> Self {
        if width.is_finite() {
            self.min_width = width.max(16.0);
            self.max_width = self.max_width.max(self.min_width);
        }
        self
    }

    /// Sets the maximum width when resizing.
    pub fn max_width(mut self, width: f32) -> Self {
        if width.is_finite() {
            self.max_width = width.max(self.min_width);
        }
        self
    }

    /// Enables clicking the column header to toggle sort order.
    pub fn sortable(mut self, sortable: bool) -> Self {
        self.sortable = sortable;
        self
    }

    /// Enables or disables dragging the column header's right edge to resize
    /// (ignored on [`Column::remainder`] columns).
    pub fn resizable(mut self, resizable: bool) -> Self {
        self.resizable = resizable && !matches!(self.sizing, ColumnSizing::Remainder);
        self
    }

    fn clamp_width(&self, w: f32) -> f32 {
        let lo = if self.min_width.is_finite() {
            self.min_width.max(16.0)
        } else {
            16.0
        };
        let hi = if self.max_width.is_finite() {
            self.max_width.max(lo)
        } else {
            f32::INFINITY
        };
        let v = if w.is_finite() { w } else { lo };
        v.clamp(lo, hi)
    }
}

/// Persistent scroll, selection, sort, and column-width state for a [`Table`].
#[derive(Debug)]
pub struct TableState {
    scroll: ScrollController,
    selected: Option<usize>,
    sort: Option<(usize, SortOrder)>,
    column_widths: Vec<f32>,
}

impl Default for TableState {
    fn default() -> Self {
        Self::new()
    }
}

impl TableState {
    /// Creates an empty table state with the default 28px row height.
    pub fn new() -> Self {
        Self {
            scroll: ScrollController::new(28.0),
            selected: None,
            sort: None,
            column_widths: Vec::new(),
        }
    }

    /// Configures the initial row height in logical pixels.
    pub fn row_height(mut self, row_height: f32) -> Self {
        self.scroll.set_row_height(row_height);
        self
    }

    /// Currently selected row index, if any.
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    /// Sets the selected row index.
    pub fn select(&mut self, row: Option<usize>) {
        self.selected = row;
    }

    /// Active `(column_index, SortOrder)`, if any.
    pub fn sort(&self) -> Option<(usize, SortOrder)> {
        self.sort
    }

    /// Sets the active sort column and order.
    pub fn set_sort(&mut self, sort: Option<(usize, SortOrder)>) {
        self.sort = sort;
    }

    /// Requests that the next frame scroll to reveal `row`.
    pub fn scroll_to_row(&mut self, row: usize) {
        self.scroll.scroll_to_row(row);
    }

    /// Current logical widths of fixed/initial columns (0.0 for remainder columns).
    pub fn column_widths(&self) -> &[f32] {
        &self.column_widths
    }

    /// Index of the first currently visible row.
    pub fn first_visible_row(&self) -> usize {
        self.scroll.first_visible_row()
    }

    fn sync_columns(&mut self, columns: &[Column]) {
        if self.column_widths.len() != columns.len() {
            self.column_widths = columns
                .iter()
                .map(|c| match c.sizing {
                    ColumnSizing::Fixed(w) | ColumnSizing::Initial(w) => c.clamp_width(w),
                    ColumnSizing::Remainder => 0.0,
                })
                .collect();
        } else {
            for (w, c) in self.column_widths.iter_mut().zip(columns) {
                match c.sizing {
                    ColumnSizing::Fixed(fw) if !c.resizable => *w = c.clamp_width(fw),
                    ColumnSizing::Fixed(_) | ColumnSizing::Initial(_) => {
                        *w = c.clamp_width(*w);
                    }
                    ColumnSizing::Remainder => *w = 0.0,
                }
            }
        }
    }
}

/// Interaction summary returned by [`Table::show`] and [`Table::show_auto`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TableResponse {
    /// Underlying node ID of the table container.
    pub table_id: NodeId,
    /// Set to `Some((column, order))` on the frame a sortable header is clicked.
    pub sort_changed: Option<(usize, SortOrder)>,
    /// Row index clicked with the primary mouse button this frame.
    pub clicked_row: Option<usize>,
    /// Row index double-clicked this frame.
    pub double_clicked_row: Option<usize>,
    /// Row index right-clicked this frame.
    pub right_clicked_row: Option<usize>,
    /// True when the selected row changed this frame (click or keyboard).
    pub selection_changed: bool,
    right_click_anchor: Option<(u32, u32)>,
}

impl TableResponse {
    /// Attaches a row-scoped right-click context menu to this table.
    ///
    /// Right-clicking any row opens the menu at the pointer and remembers the
    /// target row index across frames until a [`Ui::menu_item`] is clicked,
    /// Escape is pressed, or a click lands outside the menu.
    pub fn row_context_menu<M>(
        self,
        ui: &mut Ui<'_, M>,
        f: impl FnOnce(usize, &mut Ui<'_, M>),
    ) -> Self {
        let mut just_opened = false;
        if let (Some(row), Some((ax, ay))) = (self.right_clicked_row, self.right_click_anchor) {
            ui.open_context_menu(
                self.table_id,
                Point::new(f32::from_bits(ax), f32::from_bits(ay)),
                Some(row),
            );
            just_opened = true;
        }
        ui.show_context_menu_for(self.table_id, just_opened, |row, ui| {
            if let Some(idx) = row {
                f(idx, ui);
            }
        });
        self
    }
}

/// Cell builder passed to the row closure inside [`Table::show`].
pub struct RowUi<'a, 'ui, M> {
    ui: &'a mut Ui<'ui, M>,
    columns: &'a [Column],
    widths: &'a [f32],
    col_idx: usize,
    row_height: f32,
}

impl<M> RowUi<'_, '_, M> {
    /// Renders the next column cell in this row, automatically sized and
    /// clipped to match the column header.
    #[track_caller]
    pub fn cell(&mut self, f: impl FnOnce(&mut Ui<'_, M>)) {
        let Some(col) = self.columns.get(self.col_idx) else {
            return;
        };
        let w = self.widths.get(self.col_idx).copied().unwrap_or(0.0);
        self.col_idx += 1;

        let mut s = Style::default()
            .row()
            .height(self.row_height)
            .align(Align::Center)
            .padding(Edges::symmetric(8.0, 0.0))
            .clip();
        s = match col.sizing {
            ColumnSizing::Remainder => s.width(0.0).grow(1.0),
            ColumnSizing::Fixed(_) | ColumnSizing::Initial(_) => s.width(w),
        };
        self.ui.container(s, f);
    }
}

/// A virtualized, sortable, resizable data table.
#[must_use = "call `.show(ui, &mut state, total_rows, ...)` to render the table"]
pub struct Table {
    id_key: u64,
    columns: Vec<Column>,
    row_height: f32,
    header_height: f32,
    explicit_height: Option<f32>,
    striped: bool,
    style: Option<Style>,
}

impl Table {
    /// Creates a new table identified by `id`.
    pub fn new(id: impl AsRef<str>) -> Self {
        Self {
            id_key: fnv1a(TABLE_SEED, id.as_ref().as_bytes()),
            columns: Vec::new(),
            row_height: 28.0,
            header_height: 32.0,
            explicit_height: None,
            striped: true,
            style: None,
        }
    }

    /// Sets the table's column definitions.
    pub fn columns(mut self, columns: impl Into<Vec<Column>>) -> Self {
        self.columns = columns.into();
        self
    }

    /// Sets the fixed height of every body row in logical pixels (default `28.0`).
    pub fn row_height(mut self, height: f32) -> Self {
        if height.is_finite() && height > 0.0 {
            self.row_height = height;
        }
        self
    }

    /// Sets the header bar height in logical pixels (default `32.0`).
    pub fn header_height(mut self, height: f32) -> Self {
        if height.is_finite() && height > 0.0 {
            self.header_height = height;
        }
        self
    }

    /// Fixes the table's total height (useful inside content-sized parents such
    /// as `window` or `collapsing`). Otherwise the table fills its parent's
    /// remaining space cleanly without overflowing sibling bars.
    pub fn height(mut self, height: f32) -> Self {
        if height.is_finite() && height >= 0.0 {
            self.explicit_height = Some(height);
        }
        self
    }

    /// Enables subtle alternating row backgrounds (default `true`).
    pub fn striped(mut self, striped: bool) -> Self {
        self.striped = striped;
        self
    }

    /// Overrides the outer container's base [`Style`].
    pub fn style(mut self, style: Style) -> Self {
        self.style = Some(style);
        self
    }

    /// Renders the table using auto-persisted internal [`TableState`] keyed by
    /// the table's scoped node identity (convenient for read-only tables).
    #[track_caller]
    pub fn show_auto<M>(
        self,
        ui: &mut Ui<'_, M>,
        total_rows: usize,
        render_row: impl FnMut(usize, &mut RowUi<'_, '_, M>),
    ) -> TableResponse {
        ui.key(self.id_key);
        let table_id = ui.node_id_peek(Kind::Container);
        let mut state = ui.ext.table_states.remove(&table_id).unwrap_or_default();
        let resp = self.show(ui, &mut state, total_rows, render_row);
        ui.ext.table_states.insert(table_id, state);
        resp
    }

    /// Renders the table with caller-owned [`TableState`]. Only visible rows
    /// invoke `render_row`.
    #[track_caller]
    pub fn show<M>(
        self,
        ui: &mut Ui<'_, M>,
        state: &mut TableState,
        total_rows: usize,
        mut render_row: impl FnMut(usize, &mut RowUi<'_, '_, M>),
    ) -> TableResponse {
        let t = *ui.theme();
        state.scroll.set_row_height(self.row_height);
        state.sync_columns(&self.columns);

        if total_rows == 0 {
            state.selected = None;
        } else if let Some(sel) = state.selected {
            if sel >= total_rows {
                state.selected = Some(total_rows - 1);
            }
        }

        ui.key(self.id_key);
        let table_id = ui.node_id_peek(Kind::Container);
        let header_key = mix_u64(self.id_key, HEADER_SALT);
        let body_row_key = mix_u64(self.id_key, BODY_ROW_SALT);
        let body_vp_key = mix_u64(self.id_key, BODY_VP_SALT);
        let vtrack_key = mix_u64(self.id_key, VTRACK_SALT);

        let header_id = child_keyed_id(table_id, header_key);
        let body_row_id = child_keyed_id(table_id, body_row_key);
        let body_vp_id = child_keyed_id(body_row_id, body_vp_key);
        let vtrack_id = child_keyed_id(body_row_id, vtrack_key);

        // Clear stale row context menu if `total_rows` shrank past the open row.
        if let Some(cm) = ui.ext.context_menu {
            if cm.target == table_id && cm.row.is_some_and(|r| r >= total_rows) {
                ui.ext.context_menu = None;
            }
        }

        let mut resp = TableResponse {
            table_id,
            sort_changed: None,
            clicked_row: None,
            double_clicked_row: None,
            right_clicked_row: None,
            selection_changed: false,
            right_click_anchor: None,
        };

        // Compute bounded body height and scrollbar geometry.
        let prev_body_h = ui.prev_rect(body_vp_id).map(|r| r.h);
        let fallback_h = self
            .explicit_height
            .map(|h| (h - self.header_height - 1.0).max(0.0))
            .unwrap_or_else(|| {
                let vp_h = ui.viewport().map_or(320.0, |v| v.h);
                (vp_h - self.header_height).clamp(0.0, self.row_height * 16.0)
            });
        let eff_body_h = prev_body_h.unwrap_or(fallback_h).max(0.0);
        let visible_rows = if self.row_height > 0.0 {
            ((eff_body_h / self.row_height).floor() as usize).min(total_rows)
        } else {
            0
        };
        let page = visible_rows.max(1);
        let show_vbar = total_rows > visible_rows && visible_rows > 0 && eff_body_h > 8.0;

        // Keyboard focus & Up/Down/PageUp/PageDown/Home/End navigation when focused.
        ui.register_page_key_consumer(table_id);
        let focused = ui.focus_register_passive(table_id);
        if focused && total_rows > 0 {
            let prev_sel = state.selected;
            match ui.input().key {
                Some(KeyAction::Down) => {
                    let next = state.selected.map_or(0, |s| (s + 1).min(total_rows - 1));
                    state.selected = Some(next);
                    state.scroll.scroll_to_row(next);
                }
                Some(KeyAction::Up) => {
                    let next = state.selected.map_or(0, |s| s.saturating_sub(1));
                    state.selected = Some(next);
                    state.scroll.scroll_to_row(next);
                }
                Some(KeyAction::PageDown) => {
                    if let Some(sel) = state.selected {
                        let next = (sel + page).min(total_rows - 1);
                        state.selected = Some(next);
                        state.scroll.scroll_to_row(next);
                    } else {
                        state.scroll.scroll_by(page as f32 * self.row_height);
                    }
                }
                Some(KeyAction::PageUp) => {
                    if let Some(sel) = state.selected {
                        let next = sel.saturating_sub(page);
                        state.selected = Some(next);
                        state.scroll.scroll_to_row(next);
                    } else {
                        state.scroll.scroll_by(-(page as f32 * self.row_height));
                    }
                }
                Some(KeyAction::Home) => {
                    state.selected = Some(0);
                    state.scroll.scroll_to_row(0);
                }
                Some(KeyAction::End) => {
                    let last = total_rows - 1;
                    state.selected = Some(last);
                    state.scroll.scroll_to_row(last);
                }
                _ => {}
            }
            if state.selected != prev_sel {
                resp.selection_changed = true;
            }
        }

        // Resolve column header resize drags & sortable header clicks BEFORE
        // building headers so sort indicators update on the exact click frame.
        for (i, col) in self.columns.iter().enumerate() {
            let cell_key = mix_u64(HEADER_CELL_SALT, i as u64);
            let cell_id = child_keyed_id(header_id, cell_key);
            let handle_key = mix_u64(RESIZE_SALT, i as u64);
            let handle_id = child_keyed_id(cell_id, handle_key);
            if col.resizable {
                let prev_handle = ui.prev_rect(handle_id);
                let prev_cell = ui.prev_rect(cell_id);
                if let (Some((m, _)), Some(cr)) =
                    (ui.pointer_drag(handle_id, prev_handle), prev_cell)
                {
                    let new_w = col.clamp_width(m.x - cr.x);
                    state.column_widths[i] = new_w;
                }
                ui.release_capture(handle_id);
            } else if *ui.capture == Some(handle_id) {
                *ui.capture = None;
            }

            if col.sortable && ui.activated(cell_id) && *ui.capture != Some(handle_id) {
                let next_order = match state.sort {
                    Some((c, ord)) if c == i => ord.toggle(),
                    _ => SortOrder::Ascending,
                };
                state.sort = Some((i, next_order));
                resp.sort_changed = Some((i, next_order));
            }
        }

        // Vertical scrollbar drag.
        if show_vbar && (ui.input().click_edge || ui.input().mouse_down) {
            let prev_vtrack = ui.prev_rect(vtrack_id);
            if let (Some((m, _)), Some(tr)) = (ui.pointer_drag(vtrack_id, prev_vtrack), prev_vtrack)
            {
                let ratio = (visible_rows as f32 / total_rows.max(1) as f32).clamp(0.0, 1.0);
                let thumb_h = (tr.h * ratio).clamp(24.0_f32.min(tr.h * 0.5), tr.h);
                let travel = (tr.h - thumb_h).max(1.0);
                let frac = ((m.y - tr.y - thumb_h * 0.5) / travel).clamp(0.0, 1.0);
                state
                    .scroll
                    .set_scroll_fraction(frac, total_rows, visible_rows);
            }
        }
        ui.release_capture(vtrack_id);

        let mut outer_style = self.style.unwrap_or_else(|| {
            Style::default()
                .bg(t.surface)
                .border(t.border)
                .radius(t.radius_md)
        });
        if let Some(h) = self.explicit_height {
            outer_style = outer_style.height(h).clip();
        } else {
            outer_style = ui.fill_style(outer_style);
        }

        let columns = &self.columns;
        let widths = &state.column_widths;
        let sort_state = state.sort;
        let row_height = self.row_height;
        let header_height = self.header_height;
        let striped = self.striped;

        ui.column(outer_style, |ui| {
            // Header row: resizable handles are embedded INSIDE each column's
            // width, and an 8px right spacer mirrors the vertical scrollbar
            // when visible so every header aligns pixel-for-pixel with body cells.
            ui.key(header_key);
            ui.row(
                Style::default()
                    .height(header_height)
                    .bg(t.surface_raised)
                    .align(Align::Stretch)
                    .clip(),
                |ui| {
                    for (i, col) in columns.iter().enumerate() {
                        let cell_key = mix_u64(HEADER_CELL_SALT, i as u64);
                        ui.key(cell_key);
                        let cell_id = ui.node_id_peek(Kind::Container);

                        let mut cell_style = Style::default()
                            .row()
                            .height(header_height)
                            .align(Align::Center)
                            .clip();
                        cell_style = match col.sizing {
                            ColumnSizing::Remainder => cell_style.width(0.0).grow(1.0),
                            ColumnSizing::Fixed(_) | ColumnSizing::Initial(_) => {
                                cell_style.width(widths[i])
                            }
                        };
                        if col.sortable {
                            cell_style = cell_style.cursor(CursorIcon::Pointer);
                        }

                        let indicator = match sort_state {
                            Some((c, SortOrder::Ascending)) if c == i => " ^",
                            Some((c, SortOrder::Descending)) if c == i => " v",
                            _ => "",
                        };
                        let label_text = if indicator.is_empty() {
                            std::borrow::Cow::Borrowed(col.header.as_str())
                        } else {
                            std::borrow::Cow::Owned(format!("{}{indicator}", col.header))
                        };

                        ui.container(cell_style, |ui| {
                            ui.row(
                                Style::default()
                                    .width(0.0)
                                    .grow(1.0)
                                    .height(header_height)
                                    .align(Align::Center)
                                    .padding(Edges::symmetric(8.0, 0.0))
                                    .clip(),
                                |ui| {
                                    ui.label_styled(
                                        label_text.as_ref(),
                                        Style::default().fg(t.text),
                                    );
                                },
                            );
                            if col.resizable {
                                let handle_key = mix_u64(RESIZE_SALT, i as u64);
                                let handle_id = child_keyed_id(cell_id, handle_key);
                                let dragging = *ui.capture == Some(handle_id);
                                let line_color = if dragging { t.accent } else { t.border };
                                ui.key(handle_key);
                                ui.row(
                                    Style::default()
                                        .width(6.0)
                                        .height(header_height)
                                        .justify(Justify::Center)
                                        .align(Align::Stretch)
                                        .cursor(CursorIcon::EwResize),
                                    |ui| {
                                        ui.spacer(Style::default().width(1.0).bg(line_color));
                                    },
                                );
                            }
                        });
                    }
                    if show_vbar {
                        ui.spacer(Style::default().size(8.0, header_height));
                    }
                },
            );

            ui.spacer(Style::default().height(1.0).bg(t.border));

            // Virtualized body + optional draggable vertical scrollbar.
            ui.key(body_row_key);
            ui.row(
                Style::default()
                    .height(0.0)
                    .grow(1.0)
                    .align(Align::Stretch)
                    .clip(),
                |ui| {
                    ui.key(body_vp_key);
                    ui.column(Style::default().width(0.0).grow(1.0).clip(), |ui| {
                        let wheel = ui.scroll_y();
                        let range =
                            state
                                .scroll
                                .resolve_visible_range(total_rows, visible_rows, wheel);
                        let selected_ref = &mut state.selected;
                        let has_mouse = ui.input().mouse.is_some();
                        let has_access_click = ui.input().access_click.is_some();
                        let stripe_bg = t.background.lerp(t.surface, 0.5);
                        let selected_bg = t.accent.with_alpha(55);
                        for row_idx in range {
                            let row_key = mix_u64(ROW_SALT, row_idx as u64);
                            ui.key(row_key);
                            let (hovered, clicked, double_clicked, right_clicked, row_prev) =
                                if has_mouse || has_access_click {
                                    let row_id = ui.node_id_peek(Kind::Container);
                                    let row_prev =
                                        has_mouse.then(|| ui.prev_rect(row_id)).flatten();
                                    let blocked = ui.blocked_by_modal();
                                    let hovered =
                                        !blocked && row_prev.is_some_and(|r| ui.hovered_rect(r));
                                    let clicked = !blocked
                                        && (ui.input().access_click == Some(row_id)
                                            || (ui.input().click_edge && hovered));
                                    let double_clicked = clicked && ui.input().click_count >= 2;
                                    let right_clicked =
                                        !blocked && ui.input().right_click && hovered;
                                    (hovered, clicked, double_clicked, right_clicked, row_prev)
                                } else {
                                    (false, false, false, false, None)
                                };

                            if clicked {
                                resp.clicked_row = Some(row_idx);
                                if *selected_ref != Some(row_idx) {
                                    *selected_ref = Some(row_idx);
                                    resp.selection_changed = true;
                                }
                            }
                            if double_clicked {
                                resp.double_clicked_row = Some(row_idx);
                            }
                            if right_clicked {
                                resp.right_clicked_row = Some(row_idx);
                                if *selected_ref != Some(row_idx) {
                                    *selected_ref = Some(row_idx);
                                    resp.selection_changed = true;
                                }
                                let anchor = ui
                                    .input()
                                    .mouse
                                    .or_else(|| row_prev.map(|r| Point::new(r.x, r.bottom())))
                                    .unwrap_or(Point::ZERO);
                                resp.right_click_anchor =
                                    Some((anchor.x.to_bits(), anchor.y.to_bits()));
                            }

                            let is_selected = *selected_ref == Some(row_idx);
                            let mut row_style = Style::default()
                                .height(row_height)
                                .align(Align::Center)
                                .clip();
                            if is_selected {
                                row_style = row_style.bg(selected_bg);
                            } else if hovered {
                                row_style = row_style.bg(t.surface_raised);
                            } else if striped && row_idx % 2 == 1 {
                                row_style = row_style.bg(stripe_bg);
                            }

                            let focusables_start = ui.focusables.len();
                            ui.row(row_style, |ui| {
                                let mut row_ui = RowUi {
                                    ui,
                                    columns,
                                    widths,
                                    col_idx: 0,
                                    row_height,
                                };
                                render_row(row_idx, &mut row_ui);
                            });
                            // Only focus the table container if clicking the
                            // row did not target a focusable child inside a cell.
                            if clicked {
                                let child_focused = ui.focus_target.is_some_and(|t| {
                                    ui.focusables[focusables_start..].contains(&t)
                                });
                                if !child_focused {
                                    *ui.focus = Some(table_id);
                                    ui.focus_target = Some(table_id);
                                }
                            }
                        }
                    });

                    if show_vbar {
                        let frac = state.scroll.scroll_fraction(total_rows, visible_rows);
                        let ratio =
                            (visible_rows as f32 / total_rows.max(1) as f32).clamp(0.0, 1.0);
                        let thumb_h =
                            (eff_body_h * ratio).clamp(24.0_f32.min(eff_body_h * 0.5), eff_body_h);
                        let travel = (eff_body_h - thumb_h).max(0.0);
                        let thumb_top = frac * travel;
                        ui.key(vtrack_key);
                        let track_style = Style::default()
                            .width(8.0)
                            .padding(Edges {
                                left: 1.0,
                                right: 1.0,
                                top: thumb_top,
                                bottom: 0.0,
                            })
                            .bg(t.track.with_alpha(90))
                            .cursor(CursorIcon::Pointer);
                        let thumb_color = if *ui.capture == Some(vtrack_id) {
                            t.accent
                        } else {
                            t.border_strong
                        };
                        ui.column(track_style, |ui| {
                            ui.spacer(
                                Style::default()
                                    .size(6.0, thumb_h)
                                    .radius(3.0)
                                    .bg(thumb_color),
                            );
                        });
                    }
                },
            );
        });

        resp
    }
}

fn child_keyed_id(parent_id: NodeId, key: u64) -> NodeId {
    mix_u64(
        mix_u64(parent_id, Kind::Container as u64 + 1),
        key ^ 0x4b45_795f,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effect::Task;
    use crate::panels::TopBottomPanel;
    use crate::ui::{FrameInput, Program, TestHarness};
    use crate::widget::TextEdit;
    use irui_core::core::Size;

    #[test]
    fn virtualized_table_sorts_resizes_scrolls_selects_and_opens_row_context_menu() {
        struct State {
            table: TableState,
            rows_built: usize,
            last_sort: Option<(usize, SortOrder)>,
            context_action_row: Option<usize>,
            total_rows: usize,
        }
        impl Default for State {
            fn default() -> Self {
                Self {
                    table: TableState::new(),
                    rows_built: 0,
                    last_sort: None,
                    context_action_row: None,
                    total_rows: 100_000,
                }
            }
        }
        struct TableProg;
        impl Program for TableProg {
            type Model = State;
            type Msg = ();
            fn update(_: &mut State, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(m: &mut State, ui: &mut Ui<'_, ()>) {
                m.rows_built = 0;
                let resp = Table::new("inventory")
                    .columns([
                        Column::initial(90.0)
                            .header("ID")
                            .min_width(60.0)
                            .max_width(220.0)
                            .sortable(true)
                            .resizable(true),
                        Column::remainder().header("Item").sortable(true),
                    ])
                    .row_height(28.0)
                    .show(ui, &mut m.table, m.total_rows, |idx, row| {
                        m.rows_built += 1;
                        row.cell(|ui| ui.label(format!("ID-{idx}")));
                        row.cell(|ui| ui.label(format!("Item {idx}")));
                    });
                if let Some(s) = resp.sort_changed {
                    m.last_sort = Some(s);
                }
                resp.row_context_menu(ui, |row_idx, ui| {
                    if ui.menu_item("Delete Row") {
                        m.context_action_row = Some(row_idx);
                    }
                });
                TopBottomPanel::bottom("footer")
                    .exact_height(26.0)
                    .show(ui, |ui| {
                        ui.label("Table Footer");
                    });
            }
        }

        let mut h = TestHarness::<TableProg>::new(State::default(), Size::new(500.0, 320.0));
        h.frame(&FrameInput::default());

        // Footer stays inside viewport and 100k rows only build a viewport slice.
        let footer = h.app.find_rect("Table Footer").expect("footer");
        assert!(footer.bottom() <= 320.5, "footer overflowed: {footer:?}");
        assert!(
            h.app.model.rows_built > 0 && h.app.model.rows_built <= 20,
            "expected ~9 visible rows, built {}",
            h.app.model.rows_built
        );

        // Header and body columns align pixel-for-pixel even with resizable col + scrollbar.
        let item_hdr = h.app.find_rect("Item").expect("Item header");
        let item_cell = h.app.find_rect("Item 0").expect("Item 0 cell");
        assert!(
            (item_hdr.x - item_cell.x).abs() < 1.0,
            "header/body misaligned: hdr={item_hdr:?}, cell={item_cell:?}"
        );

        // Sort header click toggles Ascending -> Descending on the exact click frame.
        assert!(h.click_text("ID"));
        assert_eq!(h.app.model.last_sort, Some((0, SortOrder::Ascending)));
        assert!(h.texts().iter().any(|t| t == "ID ^"));
        assert!(h.click_text("ID ^"));
        assert_eq!(h.app.model.last_sort, Some((0, SortOrder::Descending)));
        assert!(h.texts().iter().any(|t| t == "ID v"));

        // Column drag resize widens column 0 (handle sits on inner right edge of col 0).
        let w_before = h.app.model.table.column_widths()[0];
        let id_hdr = h.app.find_rect("ID v").expect("header");
        h.drag(
            Point::new(88.0, id_hdr.y + id_hdr.h * 0.5),
            Point::new(150.0, id_hdr.y + id_hdr.h * 0.5),
        );
        let w_after = h.app.model.table.column_widths()[0];
        assert!(
            w_after > w_before + 20.0,
            "column width should grow after drag: before={w_before}, after={w_after}"
        );

        // Row click selects; Down and PageDown advance selection.
        assert!(h.click_text("Item 2"));
        assert_eq!(h.app.model.table.selected(), Some(2));
        h.frame(&FrameInput {
            key: Some(KeyAction::Down),
            ..Default::default()
        });
        assert_eq!(h.app.model.table.selected(), Some(3));
        h.frame(&FrameInput {
            key: Some(KeyAction::PageDown),
            ..Default::default()
        });
        assert!(
            h.app.model.table.selected().unwrap() > 6,
            "PageDown should advance selection by one page, got {:?}",
            h.app.model.table.selected()
        );
        h.frame(&FrameInput {
            key: Some(KeyAction::Home),
            ..Default::default()
        });
        assert_eq!(h.app.model.table.selected(), Some(0));

        // Right-clicking row 1 selects it and opens row-scoped context menu across frames.
        assert!(h.right_click_text("Item 1"));
        assert_eq!(h.app.model.table.selected(), Some(1));
        assert!(h.texts().iter().any(|t| t == "Delete Row"));
        h.frame(&FrameInput {
            mouse: Some(Point::new(400.0, 200.0)),
            ..Default::default()
        });
        assert!(h.texts().iter().any(|t| t == "Delete Row"));
        assert!(h.click_text("Delete Row"));
        assert_eq!(h.app.model.context_action_row, Some(1));
        assert!(!h.texts().iter().any(|t| t == "Delete Row"));

        // Dragging vertical scrollbar moves far into the 100k dataset.
        h.drag(Point::new(495.0, 45.0), Point::new(495.0, 240.0));
        assert!(
            h.app.model.table.first_visible_row() > 10_000,
            "expected scrollbar drag to advance rows, got {}",
            h.app.model.table.first_visible_row()
        );

        // Shrinking total_rows clears any stale open row context menu cleanly.
        h.frame(&FrameInput {
            key: Some(KeyAction::Home),
            ..Default::default()
        });
        h.frame(&FrameInput::default());
        assert!(h.right_click_text("Item 2"));
        assert!(h.texts().iter().any(|t| t == "Delete Row"));
        h.app.model.total_rows = 1;
        h.frame(&FrameInput::default());
        assert!(!h.texts().iter().any(|t| t == "Delete Row"));

        // Steady idle frame hits the skip gate.
        h.frame(&FrameInput::default());
        let idle = h.frame(&FrameInput::default());
        assert!(idle.skipped);
    }

    #[test]
    fn table_handles_zero_rows_one_row_tiny_viewport_and_inverted_min_max() {
        struct EdgeProg;
        impl Program for EdgeProg {
            type Model = usize;
            type Msg = ();
            fn update(_: &mut usize, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(count: &mut usize, ui: &mut Ui<'_, ()>) {
                Table::new("edge")
                    .columns([
                        Column::fixed(80.0)
                            .header("A")
                            .max_width(100.0)
                            .min_width(200.0),
                        Column::remainder().header("B"),
                    ])
                    .show_auto(ui, *count, |i, row| {
                        row.cell(|ui| ui.label(i.to_string()));
                        row.cell(|ui| ui.label("ok"));
                    });
            }
        }

        for &(rows, vp) in &[
            (0_usize, Size::new(300.0, 200.0)),
            (1_usize, Size::new(300.0, 200.0)),
            (10_usize, Size::new(120.0, 16.0)),
        ] {
            let mut h = TestHarness::<EdgeProg>::new(rows, vp);
            h.frame(&FrameInput::default());
            let idle = h.frame(&FrameInput::default());
            assert!(idle.skipped);
        }
    }

    #[test]
    fn table_row_click_preserves_focus_on_cell_text_edit() {
        #[derive(Default)]
        struct State {
            table: TableState,
            cell_text: String,
        }
        struct CellProg;
        impl Program for CellProg {
            type Model = State;
            type Msg = ();
            fn update(_: &mut State, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(m: &mut State, ui: &mut Ui<'_, ()>) {
                Table::new("editable")
                    .columns([Column::remainder().header("Edit")])
                    .row_height(36.0)
                    .show(ui, &mut m.table, 1, |_, row| {
                        row.cell(|ui| {
                            ui.add(TextEdit::singleline(&mut m.cell_text).hint_text("Cell"));
                        });
                    });
            }
        }

        let mut h = TestHarness::<CellProg>::new(State::default(), Size::new(300.0, 140.0));
        h.frame(&FrameInput::default());
        let input = h.find_all_access(irui_core::tree::AccessRole::TextInput)[0].id;
        assert!(h.click_access(input));
        h.type_text("hi");
        assert_eq!(h.app.model.cell_text, "hi");
    }
}
