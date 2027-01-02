//! Widgets connecting the reusable core models to input, focus and layout.
use super::*;
use irui_core::creative_models::{KnobState, XyPadState};
use irui_core::data_view::TableSelection;
use irui_core::data_view::VariableHeightIndex;
use irui_core::dnd_schema::{DragPayload, DragSession, DropEffect, DropPosition};
use irui_core::kit_models::{GraphEdge, NodeGraph};
use irui_core::table_tree::ColumnLayout;

/// Persistent state for a model-backed frozen/reordered column table.
#[derive(Debug)]
pub struct ColumnTableState {
    rows: ScrollController,
    variable_rows: VariableScrollState,
    /// Horizontal pixel offset of non-frozen columns.
    pub horizontal_offset: f32,
    /// Multi-row selection, keyed by application row index.
    pub selection: TableSelection,
    /// Show keyboard-accessible reorder, hide and freeze controls.
    pub show_column_controls: bool,
}
impl Default for ColumnTableState {
    fn default() -> Self {
        Self {
            rows: ScrollController::new(44.0),
            variable_rows: VariableScrollState::default(),
            horizontal_offset: 0.0,
            selection: TableSelection::new(),
            show_column_controls: false,
        }
    }
}
use irui_core::schedule_models::{CalendarWeek, GanttTask};
use irui_core::tile_layout::{TileId, TileNode, TileTree};
use std::cell::Cell;

const DOCK_PANE_PAYLOAD: &str = "irui/dock-pane";

/// Persistent calendar selection and keyboard/pointer drag payload.
#[derive(Default, Debug)]
pub struct CalendarState {
    /// Selected event's stable insertion index.
    pub selected: Option<usize>,
    /// Drag session used to move events between days.
    pub drag: DragSession,
}

/// Dock rearrangement state. Detaching delegates creation to the caller before
/// removing a pane, so a failed OS-window creation does not lose user content.
#[derive(Default, Debug)]
pub struct DockState {
    /// Shared pointer/keyboard drag session.
    pub drag: DragSession,
    /// Last failed detach operation, displayed in the workspace.
    pub error: Option<String>,
}

/// Node-graph interaction state; edges are connected by selecting an output
/// then an input. Position controls also expose dragging to keyboard users.
#[derive(Default, Debug)]
pub struct NodeGraphState {
    /// Selected node identity.
    pub selected: Option<u64>,
    /// Output node waiting for an input selection.
    pub connecting: Option<u64>,
    /// Source output index for a pending connection.
    pub connecting_port: u16,
    /// Per-node input/output labels. Missing entries retain one input/output.
    pub ports: std::collections::BTreeMap<u64, NodePorts>,
    /// Most recent rejected connection, displayed beside the graph.
    pub error: Option<String>,
}

/// Named ports rendered and validated by the node-graph editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodePorts {
    /// Destination sockets, in stable port-index order.
    pub inputs: Vec<String>,
    /// Source sockets, in stable port-index order.
    pub outputs: Vec<String>,
}
impl Default for NodePorts {
    fn default() -> Self {
        Self {
            inputs: vec!["Input".into()],
            outputs: vec!["Output".into()],
        }
    }
}

fn finish_graph_connection(graph: &mut NodeGraph, state: &mut NodeGraphState, to: u64, port: u16) {
    let Some(from) = state.connecting.take() else {
        return;
    };
    let output = state
        .ports
        .get(&from)
        .cloned()
        .unwrap_or_default()
        .outputs
        .len()
        .min(256);
    let input = state
        .ports
        .get(&to)
        .cloned()
        .unwrap_or_default()
        .inputs
        .len()
        .min(256);
    if usize::from(state.connecting_port) >= output || usize::from(port) >= input {
        state.error = Some("Connection rejected: the selected port no longer exists".into());
        return;
    }
    let edge = GraphEdge {
        from_node: from,
        from_port: state.connecting_port,
        to_node: to,
        to_port: port,
    };
    if graph.edges.contains(&edge) {
        state.error = None;
        return;
    }
    state.error = (!graph.connect(edge))
        .then(|| "Connection rejected: choose two existing, different nodes".into());
}

#[derive(Clone)]
struct GraphVisual {
    nodes: Rc<std::cell::RefCell<Vec<(u64, Point)>>>,
    edges: Vec<GraphEdge>,
    ports: Vec<(u64, usize, usize)>,
    port_click: Rc<Cell<Option<(u64, u16, bool)>>>,
    selected: Rc<Cell<Option<u64>>>,
    drag_origin: Rc<Cell<Option<(u64, Point)>>>,
    foreground: Color,
    background: Color,
}
impl GraphVisual {
    fn port_counts(&self, id: u64) -> (usize, usize) {
        self.ports
            .iter()
            .find(|(key, _, _)| *key == id)
            .map_or((1, 1), |&(_, inputs, outputs)| (inputs, outputs))
    }

    fn node_height(inputs: usize, outputs: usize) -> f32 {
        (22.0 + inputs.max(outputs) as f32 * 14.0).max(44.0)
    }
}
impl CustomWidget for GraphVisual {
    fn measure(&self, _: Size) -> Size {
        Size::new(480.0, 280.0)
    }
    fn paint(&self, rect: Rect, out: &mut Vec<DisplayItem>) {
        out.push(DisplayItem::Rect {
            rect,
            color: self.background,
            radius: 0.0,
            border: Some(self.foreground),
        });
        out.push(DisplayItem::PushClip { rect });
        let nodes = self.nodes.borrow();
        for edge in &self.edges {
            if let (Some((_, a)), Some((_, b))) = (
                nodes.iter().find(|(id, _)| *id == edge.from_node),
                nodes.iter().find(|(id, _)| *id == edge.to_node),
            ) {
                out.push(DisplayItem::Line {
                    a: Point::new(
                        rect.x + a.x + 80.0,
                        rect.y + a.y + 22.0 + f32::from(edge.from_port) * 14.0,
                    ),
                    b: Point::new(
                        rect.x + b.x,
                        rect.y + b.y + 22.0 + f32::from(edge.to_port) * 14.0,
                    ),
                    width: 2.0,
                    color: self.foreground,
                });
            }
        }
        for &(id, position) in nodes.iter() {
            let (inputs, outputs) = self.port_counts(id);
            let height = Self::node_height(inputs, outputs);
            out.push(DisplayItem::Rect {
                rect: Rect::new(rect.x + position.x, rect.y + position.y, 80.0, height),
                color: self
                    .foreground
                    .with_alpha(if self.selected.get() == Some(id) {
                        180
                    } else {
                        80
                    }),
                radius: 4.0,
                border: Some(self.foreground),
            });
            for (count, x) in [(inputs, position.x), (outputs, position.x + 80.0)] {
                for port in 0..count {
                    out.push(DisplayItem::Rect {
                        rect: Rect::new(
                            rect.x + x - 4.0,
                            rect.y + position.y + 18.0 + port as f32 * 14.0,
                            8.0,
                            8.0,
                        ),
                        color: self.foreground,
                        radius: 4.0,
                        border: None,
                    });
                }
            }
        }
        out.push(DisplayItem::PopClip);
    }
    fn on_event(&self, rect: Rect, event: &WidgetEvent) -> bool {
        let Some(point) = event.mouse else {
            return false;
        };
        let local = Point::new(point.x - rect.x, point.y - rect.y);
        if event.clicked {
            let mut found = None;
            for &(id, position) in self.nodes.borrow().iter().rev() {
                let (inputs, outputs) = self.port_counts(id);
                for (count, x, output) in [
                    (inputs, position.x, false),
                    (outputs, position.x + 80.0, true),
                ] {
                    for port in 0..count {
                        if Rect::new(x - 6.0, position.y + 16.0 + port as f32 * 14.0, 12.0, 12.0)
                            .contains(local)
                        {
                            self.port_click.set(Some((id, port as u16, output)));
                            self.drag_origin.set(None);
                            return true;
                        }
                    }
                }
                let height = Self::node_height(inputs, outputs);
                if Rect::new(position.x, position.y, 80.0, height).contains(local) {
                    found = Some((id, position));
                    break;
                }
            }
            self.selected.set(found.map(|(id, _)| id));
            self.drag_origin
                .set(found.map(|(id, at)| (id, Point::new(local.x - at.x, local.y - at.y))));
        }
        if event.dragging {
            if let Some((id, grab)) = self.drag_origin.get() {
                if let Some((_, at)) = self
                    .nodes
                    .borrow_mut()
                    .iter_mut()
                    .find(|(key, _)| *key == id)
                {
                    let (inputs, outputs) = self.port_counts(id);
                    let height = Self::node_height(inputs, outputs);
                    *at = Point::new(
                        (local.x - grab.x).clamp(0.0, (rect.w - 80.0).max(0.0)),
                        (local.y - grab.y).clamp(0.0, (rect.h - height).max(0.0)),
                    );
                }
            }
        }
        if event.released {
            self.drag_origin.set(None);
        }
        event.clicked || event.dragging || event.released
    }
    fn damage_key(&self) -> u64 {
        let mut hash = self.selected.get().unwrap_or(0);
        for &(id, at) in self.nodes.borrow().iter() {
            hash = mix_u64(
                mix_u64(mix_u64(hash, id), u64::from(at.x.to_bits())),
                u64::from(at.y.to_bits()),
            );
        }
        for edge in &self.edges {
            hash = mix_u64(
                mix_u64(
                    mix_u64(mix_u64(hash, edge.from_node), edge.to_node),
                    u64::from(edge.from_port),
                ),
                u64::from(edge.to_port),
            );
        }
        for &(id, inputs, outputs) in &self.ports {
            hash = mix_u64(mix_u64(mix_u64(hash, id), inputs as u64), outputs as u64);
        }
        hash
    }
}

struct KnobVisual {
    state: Rc<Cell<KnobState>>,
    color: Color,
    track: Color,
}
impl CustomWidget for KnobVisual {
    fn measure(&self, _: Size) -> Size {
        Size::new(64.0, 64.0)
    }
    fn paint(&self, rect: Rect, out: &mut Vec<DisplayItem>) {
        let side = rect.w.min(rect.h);
        let center = Point::new(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
        out.push(DisplayItem::Rect {
            rect: Rect::new(center.x - side / 2.0, center.y - side / 2.0, side, side),
            color: self.track,
            radius: side / 2.0,
            border: Some(self.color),
        });
        let angle = (135.0 + self.state.get().value * 270.0).to_radians();
        out.push(DisplayItem::Line {
            a: center,
            b: Point::new(
                center.x + angle.cos() * side * 0.36,
                center.y + angle.sin() * side * 0.36,
            ),
            width: 3.0,
            color: self.color,
        });
    }
    fn on_event(&self, rect: Rect, event: &WidgetEvent) -> bool {
        if !(event.clicked || event.dragging) {
            return false;
        }
        let Some(point) = event.mouse else {
            return false;
        };
        let angle = (point.y - rect.y - rect.h / 2.0)
            .atan2(point.x - rect.x - rect.w / 2.0)
            .to_degrees();
        let angle = (angle - 135.0).rem_euclid(360.0);
        let mut state = self.state.get();
        state.value = if angle > 315.0 {
            0.0
        } else {
            (angle / 270.0).clamp(0.0, 1.0)
        };
        self.state.set(state);
        true
    }
    fn damage_key(&self) -> u64 {
        u64::from(self.state.get().value.to_bits())
    }
}

struct XyVisual {
    state: Rc<Cell<XyPadState>>,
    color: Color,
    track: Color,
}
impl CustomWidget for XyVisual {
    fn measure(&self, _: Size) -> Size {
        Size::new(160.0, 160.0)
    }
    fn paint(&self, rect: Rect, out: &mut Vec<DisplayItem>) {
        out.push(DisplayItem::Rect {
            rect,
            color: self.track,
            radius: 0.0,
            border: Some(self.color),
        });
        let state = self.state.get();
        let at = Point::new(rect.x + state.x * rect.w, rect.y + (1.0 - state.y) * rect.h);
        out.push(DisplayItem::Line {
            a: Point::new(at.x, rect.y),
            b: Point::new(at.x, rect.bottom()),
            width: 1.0,
            color: self.color,
        });
        out.push(DisplayItem::Line {
            a: Point::new(rect.x, at.y),
            b: Point::new(rect.right(), at.y),
            width: 1.0,
            color: self.color,
        });
    }
    fn on_event(&self, rect: Rect, event: &WidgetEvent) -> bool {
        if !(event.clicked || event.dragging) || rect.w <= 0.0 || rect.h <= 0.0 {
            return false;
        }
        let Some(point) = event.mouse else {
            return false;
        };
        let mut state = self.state.get();
        state.set(
            (point.x - rect.x) / rect.w,
            1.0 - (point.y - rect.y) / rect.h,
        );
        self.state.set(state);
        true
    }
    fn damage_key(&self) -> u64 {
        let state = self.state.get();
        u64::from(state.x.to_bits()) << 32 | u64::from(state.y.to_bits())
    }
}

/// Persistent pixel offset and requested row for variable-height virtual lists.
#[derive(Default, Debug)]
pub struct VariableScrollState {
    /// Current vertical offset in logical pixels.
    pub offset: f64,
    requested_row: Option<usize>,
    // Focusable descendants and whether they handle page keys, from the last build.
    child_focusables: Vec<(NodeId, bool)>,
}
impl VariableScrollState {
    /// Reveal a row on the next frame, using the index's current heights.
    pub fn scroll_to_row(&mut self, row: usize) {
        self.requested_row = Some(row);
    }
}

/// A completed typed drop. The app decides whether and how to mutate its data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypedDrop {
    /// Drag source identity.
    pub source: NodeId,
    /// Drop target identity.
    pub target: NodeId,
    /// Insertion position.
    pub position: DropPosition,
    /// Validated type tag and application payload.
    pub payload: DragPayload,
}

impl<M> Ui<'_, M> {
    /// Virtualized table using ColumnLayout's stable column IDs, hidden/order
    /// state and frozen pinning. Horizontal scrolling affects only unpinned
    /// cells; headers use the same geometry. Cell callbacks receive original
    /// column identities even after a reorder.
    #[track_caller]
    #[allow(clippy::too_many_arguments)]
    pub fn column_table(
        &mut self,
        columns: &mut ColumnLayout,
        state: &mut ColumnTableState,
        total_rows: usize,
        size: Size,
        row_key: impl Fn(usize) -> u64,
        cell: impl FnMut(&mut Self, usize, &str),
    ) {
        self.column_table_inner(columns, state, total_rows, None, size, row_key, cell);
    }

    /// A column table with frozen/reorderable columns and indexed row heights.
    #[track_caller]
    pub fn column_table_variable(
        &mut self,
        columns: &mut ColumnLayout,
        state: &mut ColumnTableState,
        heights: &VariableHeightIndex,
        size: Size,
        row_key: impl Fn(usize) -> u64,
        cell: impl FnMut(&mut Self, usize, &str),
    ) {
        self.column_table_inner(
            columns,
            state,
            heights.len(),
            Some(heights),
            size,
            row_key,
            cell,
        );
    }

    #[track_caller]
    #[allow(clippy::too_many_arguments)]
    fn column_table_inner(
        &mut self,
        columns: &mut ColumnLayout,
        state: &mut ColumnTableState,
        total_rows: usize,
        heights: Option<&VariableHeightIndex>,
        size: Size,
        row_key: impl Fn(usize) -> u64,
        mut cell: impl FnMut(&mut Self, usize, &str),
    ) {
        if !size.w.is_finite() || !size.h.is_finite() || size.w <= 0.0 || size.h <= 44.0 {
            return;
        }
        if self.button("Columns") {
            state.show_column_controls = !state.show_column_controls;
        }
        if state.show_column_controls {
            let current = columns.columns().to_vec();
            for (index, column) in current.iter().enumerate() {
                self.scope(&column.id, |ui| {
                    ui.row(Style::default().height(44.0), |ui| {
                        ui.label(&column.id);
                        let mut visible = !column.hidden;
                        if ui.checkbox(&mut visible, "Visible") {
                            columns.set_hidden(&column.id, !visible);
                        }
                        let mut frozen = column.frozen;
                        if ui.checkbox(&mut frozen, "Frozen") {
                            columns.set_frozen(&column.id, frozen);
                        }
                        if ui
                            .add(
                                crate::widget::Button::new("Move left")
                                    .enabled(index > 0)
                                    .focusable(true),
                            )
                            .clicked()
                        {
                            columns.move_column(index, index - 1);
                        }
                        if ui
                            .add(
                                crate::widget::Button::new("Move right")
                                    .enabled(index + 1 < current.len())
                                    .focusable(true),
                            )
                            .clicked()
                        {
                            columns.move_column(index, index + 1);
                        }
                    });
                });
            }
        }
        let root = self.node_id_peek(Kind::Container);
        let frozen_width: f32 = columns
            .columns()
            .iter()
            .filter(|column| column.frozen && !column.hidden)
            .map(|column| column.width.max(0.0))
            .sum();
        let scroll_width = (size.w - frozen_width.min(size.w)).max(0.0);
        let max_offset = (columns.scrollable_width() - scroll_width).max(0.0);
        if !state.horizontal_offset.is_finite() {
            state.horizontal_offset = 0.0;
        }
        state.horizontal_offset =
            (state.horizontal_offset + self.scroll_x_over(root)).clamp(0.0, max_offset);
        let visible = columns.visible_indices(state.horizontal_offset, scroll_width);
        let frozen: Vec<_> = visible
            .iter()
            .filter_map(|&index| columns.columns().get(index))
            .filter(|column| column.frozen)
            .cloned()
            .collect();
        let scrollable: Vec<_> = visible
            .iter()
            .filter_map(|&index| columns.columns().get(index))
            .filter(|column| !column.frozen)
            .cloned()
            .collect();
        let leading: f32 = columns
            .columns()
            .iter()
            .filter(|column| !column.hidden && !column.frozen)
            .take_while(|column| scrollable.first().is_none_or(|first| first.id != column.id))
            .map(|column| column.width.max(0.0))
            .sum();
        let offset = state.horizontal_offset;
        self.column(Style::default().size(size.w, size.h).clip(), |ui| {
            let table = ui.stack.last().expect("table root").parent_id;
            ui.set_access(table, AccessRole::Table, "Column table");
            const HEADER_HEIGHT: f32 = 44.0;
            ui.column_table_row(
                &frozen,
                &scrollable,
                frozen_width.min(size.w),
                scroll_width,
                leading,
                offset,
                HEADER_HEIGHT,
                |ui, column| ui.label(column),
            );
            let mut render_row = |ui: &mut Self, row| {
                let row_id = ui.stack.last().expect("row root").parent_id;
                if ui.activated(row_id) {
                    if ui.input.mods.shift {
                        state.selection.select_range_to(row, false);
                    } else if ui.input.mods.word {
                        state.selection.toggle(row);
                    } else {
                        state.selection.select_single(row);
                    }
                }
                ui.column_table_row(
                    &frozen,
                    &scrollable,
                    frozen_width.min(size.w),
                    scroll_width,
                    leading,
                    offset,
                    heights.map_or(HEADER_HEIGHT, |index| index.height(row)),
                    |ui, column| cell(ui, row, column),
                );
            };
            let height = size.h - HEADER_HEIGHT;
            if let Some(heights) = heights {
                ui.variable_scroll(
                    &mut state.variable_rows,
                    heights,
                    height,
                    row_key,
                    render_row,
                );
            } else {
                ui.virtual_scroll(
                    &mut state.rows,
                    total_rows,
                    height,
                    row_key,
                    |_| None,
                    |ui, row, _| render_row(ui, row),
                );
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn column_table_row(
        &mut self,
        frozen: &[irui_core::table_tree::ColumnConfig],
        scrollable: &[irui_core::table_tree::ColumnConfig],
        frozen_width: f32,
        scroll_width: f32,
        leading: f32,
        offset: f32,
        height: f32,
        mut cell: impl FnMut(&mut Self, &str),
    ) {
        self.row(Style::default().height(height).clip(), |ui| {
            ui.row(
                Style::default()
                    .size(frozen_width, height)
                    .clip()
                    .bg(ui.theme().surface),
                |ui| {
                    for column in frozen {
                        ui.key(fnv1a(0, column.id.as_bytes()));
                        ui.container(
                            Style::default().size(column.width.max(0.0), height).clip(),
                            |ui| cell(ui, &column.id),
                        );
                    }
                },
            );
            let index = ui.push_node(
                Kind::Container,
                "",
                Style::default().row().size(scroll_width, height).clip(),
                0.0,
                false,
            );
            let id = ui.arena.get(index).id;
            ui.scroll_offsets.insert(id, Point::new(offset, 0.0));
            let clip = ui.prev_rect(id);
            if let Some(rect) = clip {
                let effective = ui
                    .ext
                    .active_clip()
                    .map_or(rect, |parent| parent.intersect(rect));
                ui.ext.clip_stack.push(effective);
            }
            ui.push_frame(index);
            if leading > 0.0 {
                ui.spacer(Style::default().width(leading));
            }
            for column in scrollable {
                ui.key(fnv1a(0, column.id.as_bytes()));
                ui.container(
                    Style::default().size(column.width.max(0.0), height).clip(),
                    |ui| cell(ui, &column.id),
                );
            }
            ui.stack.pop();
            if clip.is_some() {
                ui.ext.clip_stack.pop();
            }
        });
    }
    /// Seven-day schedule with event selection, typed move-to-day targets and
    /// accessible start-time editing. Moving preserves the event duration.
    #[track_caller]
    pub fn calendar_week(
        &mut self,
        week: &mut CalendarWeek,
        state: &mut CalendarState,
        style: Style,
    ) -> bool {
        let before = week.clone();
        self.row(style.gap(self.theme().space_sm), |ui| {
            for day in 0..7u8 {
                ui.key(u64::from(day));
                ui.column(Style::default().grow(1.0).clip(), |ui| {
                    ui.heading(
                        [
                            "Monday",
                            "Tuesday",
                            "Wednesday",
                            "Thursday",
                            "Friday",
                            "Saturday",
                            "Sunday",
                        ][day as usize],
                    );
                    let mut events: Vec<_> = week
                        .events()
                        .iter()
                        .enumerate()
                        .filter(|(_, event)| event.day == day)
                        .map(|(index, event)| (index, event.clone()))
                        .collect();
                    events.sort_by_key(|(_, event)| event.start_min);
                    for (index, event) in events {
                        ui.key(index as u64);
                        ui.typed_drag_source(
                            &mut state.drag,
                            DragPayload::new("irui/calendar-event", index.to_string())
                                .with_label(&event.title),
                            Style::default().height(44.0),
                            |ui| {
                                if ui.button(format!(
                                    "{:02}:{:02} {}",
                                    event.start_min / 60,
                                    event.start_min % 60,
                                    event.title
                                )) {
                                    state.selected = Some(index);
                                }
                            },
                        );
                    }
                    if let Some(drop) = ui.typed_drop_target(
                        &mut state.drag,
                        &["irui/calendar-event"],
                        &format!("day {}", day + 1),
                        Style::default().height(44.0),
                        |ui| ui.label("Move event here"),
                    ) {
                        if let Ok(index) = drop.payload.data.parse::<usize>() {
                            if let Some(event) = week.events().get(index) {
                                week.move_event(index, day, event.start_min);
                            }
                        }
                    }
                });
            }
        });
        if let Some((index, event)) = state.selected.and_then(|index| {
            week.events()
                .get(index)
                .cloned()
                .map(|event| (index, event))
        }) {
            self.label(format!("Selected: {}", event.title));
            let mut minutes = f64::from(event.start_min);
            self.drag_value(
                &mut minutes,
                0.0,
                f64::from(1440 - event.duration_min),
                5.0,
                " min",
                Style::default().height(44.0),
            );
            week.move_event(index, event.day, minutes as u16);
        } else {
            state.selected = None;
        }
        before != *week
    }

    /// Timeline rows using task start/duration/progress, with labelled numeric
    /// controls and pointer-adjustable progress. The app retains task identity.
    #[track_caller]
    pub fn gantt(&mut self, tasks: &mut [GanttTask], start: f32, end: f32, style: Style) -> bool {
        let mut changed = false;
        if !start.is_finite() || !end.is_finite() || end <= start {
            return false;
        }
        self.column(style, |ui| {
            for task in tasks {
                let before = task.clone();
                ui.key(task.id);
                ui.column(Style::default().gap(ui.theme().space_sm), |ui| {
                    ui.label(&task.label);
                    ui.row(Style::default().height(44.0), |ui| {
                        let lead = ((task.start - start) / (end - start)).clamp(0.0, 1.0);
                        let width = (task.duration.max(0.0) / (end - start)).clamp(0.0, 1.0 - lead);
                        if lead > 0.0 {
                            ui.spacer(Style::default().grow(lead));
                        }
                        ui.column(
                            Style::default()
                                .grow(width.max(0.001))
                                .bg(ui.theme().accent.with_alpha(60)),
                            |ui| {
                                let (_, value) = ui.slider(
                                    f64::from(task.progress.clamp(0.0, 1.0)),
                                    Style::default().height(44.0),
                                );
                                task.progress = value as f32;
                                if let Some(id) = ui.last_node_id() {
                                    ui.set_access(
                                        id,
                                        AccessRole::Slider,
                                        format!("{} progress", task.label),
                                    );
                                }
                            },
                        );
                        let tail = (1.0 - lead - width).max(0.0);
                        if tail > 0.0 {
                            ui.spacer(Style::default().grow(tail));
                        }
                    });
                    ui.scope("start", |ui| {
                        ui.label("Start");
                        let mut value = f64::from(task.start);
                        ui.drag_value(
                            &mut value,
                            f64::from(start),
                            f64::from(end),
                            1.0,
                            "",
                            Style::default().height(44.0),
                        );
                        task.start = value as f32;
                    });
                    ui.scope("duration", |ui| {
                        ui.label("Duration");
                        let mut value = f64::from(task.duration);
                        ui.drag_value(
                            &mut value,
                            0.0,
                            f64::from((end - task.start).max(0.0)),
                            1.0,
                            "",
                            Style::default().height(44.0),
                        );
                        task.duration = value as f32;
                    });
                });
                changed |= before != *task;
            }
        });
        changed
    }

    /// A live node canvas plus keyboard-accessible selection, connection and
    /// position controls. Named ports support pointer sockets and keyboard connection buttons.
    #[track_caller]
    pub fn node_graph(
        &mut self,
        graph: &mut NodeGraph,
        state: &mut NodeGraphState,
        style: Style,
    ) -> bool {
        let before = graph.clone();
        // Pointer drag state is retained by widget identity rather than a temporary widget.
        let id = self.node_id_peek(Kind::Custom);
        let nodes = Rc::new(std::cell::RefCell::new(
            graph.nodes.iter().map(|node| (node.id, node.pos)).collect(),
        ));
        let selected = Rc::new(Cell::new(state.selected));
        let origin = Rc::new(Cell::new(self.ext.graph_drags.get(&id).copied()));
        let theme = *self.theme();
        let port_click = Rc::new(Cell::new(None));
        self.custom(
            Box::new(GraphVisual {
                nodes: nodes.clone(),
                selected: selected.clone(),
                drag_origin: origin.clone(),
                edges: graph.edges.clone(),
                ports: graph
                    .nodes
                    .iter()
                    .map(|node| {
                        let ports = state.ports.get(&node.id).cloned().unwrap_or_default();
                        (
                            node.id,
                            ports.inputs.len().min(256),
                            ports.outputs.len().min(256),
                        )
                    })
                    .collect(),
                port_click: port_click.clone(),
                foreground: theme.accent,
                background: theme.surface,
            }),
            style,
        );
        if let Some(origin) = origin.get() {
            self.ext.graph_drags.insert(id, origin);
        } else {
            self.ext.graph_drags.remove(&id);
        }
        state.selected = selected.get();
        for (node, (_, at)) in graph.nodes.iter_mut().zip(nodes.borrow().iter()) {
            node.pos = *at;
        }
        if let Some((node, port, output)) = port_click.get() {
            if output {
                state.connecting = Some(node);
                state.connecting_port = port;
                state.error = None;
            } else {
                finish_graph_connection(graph, state, node, port);
            }
        }
        for node in graph.nodes.clone() {
            self.scope(&format!("node-{}", node.id), |ui| {
                if ui
                    .add(crate::widget::Button::new(&node.title).focusable(true))
                    .clicked()
                {
                    state.selected = Some(node.id);
                }
                let ports = state.ports.get(&node.id).cloned().unwrap_or_default();
                for (index, label) in ports.outputs.iter().take(256).enumerate() {
                    let label = if ports.outputs.len() == 1 && label == "Output" {
                        format!("Output {}", node.title)
                    } else {
                        format!("Output {} / {}", node.title, label)
                    };
                    if ui
                        .add(crate::widget::Button::new(label).focusable(true))
                        .clicked()
                    {
                        state.connecting = Some(node.id);
                        state.connecting_port = index as u16;
                        state.error = None;
                    }
                }
                for (index, label) in ports.inputs.iter().take(256).enumerate() {
                    let label = if ports.inputs.len() == 1 && label == "Input" {
                        format!("Input {}", node.title)
                    } else {
                        format!("Input {} / {}", node.title, label)
                    };
                    if ui
                        .add(
                            crate::widget::Button::new(label)
                                .enabled(state.connecting.is_some())
                                .focusable(true),
                        )
                        .clicked()
                    {
                        finish_graph_connection(graph, state, node.id, index as u16);
                    }
                }
            });
        }
        for edge in graph.edges.clone() {
            self.scope(
                &format!(
                    "edge-{}-{}-{}-{}",
                    edge.from_node, edge.from_port, edge.to_node, edge.to_port
                ),
                |ui| {
                    if ui
                        .add(
                            crate::widget::Button::new(format!(
                                "Disconnect {}:{} to {}:{}",
                                edge.from_node, edge.from_port, edge.to_node, edge.to_port
                            ))
                            .focusable(true),
                        )
                        .clicked()
                    {
                        graph.edges.retain(|candidate| *candidate != edge);
                    }
                },
            );
        }
        if let Some(error) = &state.error {
            self.label(error);
        }
        if let Some(node) = graph
            .nodes
            .iter_mut()
            .find(|node| Some(node.id) == state.selected)
        {
            for (label, coordinate) in [("Node X", &mut node.pos.x), ("Node Y", &mut node.pos.y)] {
                self.scope(label, |ui| {
                    ui.label(label);
                    let mut number = f64::from(*coordinate);
                    ui.drag_value(
                        &mut number,
                        0.0,
                        100_000.0,
                        1.0,
                        "",
                        Style::default().height(44.0),
                    );
                    *coordinate = number as f32;
                });
            }
        }
        if self.input.key == Some(KeyAction::Escape) {
            state.connecting = None;
        }
        before != *graph
    }
    /// Rotary domain control with pointer angle, arrow/Home/End keys and native
    /// numeric accessibility. Values remain in the model's normalized 0–1 range.
    #[track_caller]
    pub fn knob(&mut self, label: &str, state: &mut KnobState, style: Style) -> bool {
        let before = *state;
        let id = self.node_id_peek(Kind::Custom);
        let focus = self.focus_register_passive(id);
        let mut next = if state.value.is_finite() {
            state.value.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if let Some((target, AccessValue::Number(value))) = self.input.access_value {
            let span = f64::from(state.max) - f64::from(state.min);
            if target == id && value.is_finite() && span > 0.0 && !self.blocked_by_modal() {
                next = ((value - f64::from(state.min)) / span).clamp(0.0, 1.0) as f32;
            }
        }
        if focus {
            next = match self.input.key {
                Some(KeyAction::Up | KeyAction::Right) => (next + 0.01).min(1.0),
                Some(KeyAction::Down | KeyAction::Left) => (next - 0.01).max(0.0),
                Some(KeyAction::Home) => 0.0,
                Some(KeyAction::End) => 1.0,
                _ => next,
            };
        }
        state.value = next;
        let value = Rc::new(Cell::new(*state));
        let theme = *self.theme();
        self.custom(
            Box::new(KnobVisual {
                state: value.clone(),
                color: if focus { theme.accent } else { theme.text },
                track: theme.track,
            }),
            style,
        );
        *state = value.get();
        self.set_access(id, AccessRole::Slider, label);
        if state.min.is_finite() && state.max.is_finite() && state.max >= state.min {
            self.access_numeric.insert(
                id,
                (
                    f64::from(state.scaled()),
                    f64::from(state.min),
                    f64::from(state.max),
                    (f64::from(state.max) - f64::from(state.min)) / 100.0,
                ),
            );
        }
        before != *state
    }

    /// Pointer-controlled XY surface with labelled numeric controls for both
    /// axes, giving keyboard and assistive-technology users the same values.
    #[track_caller]
    pub fn xy_pad(&mut self, label: &str, state: &mut XyPadState, style: Style) -> bool {
        let before = *state;
        self.scope(label, |ui| {
            ui.label(label);
            let value = Rc::new(Cell::new(*state));
            let theme = *ui.theme();
            ui.custom(
                Box::new(XyVisual {
                    state: value.clone(),
                    color: theme.accent,
                    track: theme.track,
                }),
                style,
            );
            *state = value.get();
            for (name, axis) in [("X", &mut state.x), ("Y", &mut state.y)] {
                ui.scope(name, |ui| {
                    ui.label(name);
                    let mut number = f64::from(*axis);
                    ui.drag_value(
                        &mut number,
                        0.0,
                        1.0,
                        0.01,
                        "",
                        Style::default().height(44.0),
                    );
                    if let Some(id) = ui.last_node_id() {
                        ui.set_access(id, AccessRole::Slider, format!("{label} {name}"));
                    }
                    *axis = number as f32;
                });
            }
        });
        before != *state
    }
    /// Render only the rows intersecting a variable-height viewport. Row heights
    /// come from `index`; call set_height when measured or application data changes.
    /// Stable row keys preserve control identity while scrolling or reordering.
    #[track_caller]
    pub fn variable_scroll(
        &mut self,
        state: &mut VariableScrollState,
        index: &VariableHeightIndex,
        height: f32,
        row_key: impl Fn(usize) -> u64,
        mut render_row: impl FnMut(&mut Self, usize),
    ) {
        let height = if height.is_finite() {
            height.max(0.0)
        } else {
            0.0
        };
        let idx = self.push_node(
            Kind::Container,
            "",
            Style::default().height(height).clip(),
            0.0,
            false,
        );
        let id = self.arena.get(idx).id;
        self.push_frame(idx);
        let max = (index.total_height() - f64::from(height)).max(0.0);
        if !state.offset.is_finite() {
            state.offset = 0.0;
        }
        state.offset = (state.offset + f64::from(self.scroll_y())).clamp(0.0, max);
        let focused = self.focus_register_passive(id);
        self.set_access(id, AccessRole::List, "Variable height list");
        self.register_page_key_consumer(id);
        if max > 0.0 {
            self.access_state
                .entry(id)
                .or_default()
                .set_scrollable(true);
        }
        let focused_child = state
            .child_focusables
            .iter()
            .find(|&&(child, _)| self.focus_target == Some(child))
            .filter(|_| !self.blocked_by_modal());
        let page_list = focused || focused_child.is_some_and(|&(_, handles_page)| !handles_page);
        let delta = match self.input.access_value {
            Some((target, AccessValue::Scroll { forward, page }))
                if target == id && !self.blocked_by_modal() =>
            {
                let amount = if page {
                    f64::from(height)
                } else {
                    f64::from(index.height(index.row_at_offset(state.offset)))
                };
                if forward {
                    amount
                } else {
                    -amount
                }
            }
            _ => match self.input.key {
                Some(KeyAction::PageDown) if page_list => f64::from(height),
                Some(KeyAction::PageUp) if page_list => -f64::from(height),
                Some(KeyAction::Home) if focused => -state.offset,
                Some(KeyAction::End) if focused => max - state.offset,
                _ => 0.0,
            },
        };
        state.offset = (state.offset + delta).clamp(0.0, max);
        if let Some(row) = state.requested_row.take().filter(|_| !index.is_empty()) {
            let row = row.min(index.len() - 1);
            let top = index.offset_of(row);
            let bottom = index.offset_of(row + 1);
            if top < state.offset {
                state.offset = top;
            } else if bottom > state.offset + f64::from(height) {
                state.offset = (bottom - f64::from(height)).max(top.min(state.offset));
            }
            state.offset = state.offset.clamp(0.0, max);
        }
        self.scroll_offsets
            .insert(id, Point::new(0.0, state.offset as f32));
        let clip = self.prev_rect(id).unwrap_or(Rect::new(
            0.0,
            0.0,
            self.viewport().map_or(0.0, |v| v.w),
            height,
        ));
        self.ext.clip_stack.push(clip);
        let visible = index.visible_range(state.offset, f64::from(height));
        let focus_start = self.focusables.len();
        if visible.start > 0 {
            self.spacer(Style::default().height(index.offset_of(visible.start) as f32));
        }
        let mut row = visible.start;
        let mut rendered = 0;
        while row < visible.end && rendered < 4096 {
            if index.height(row) == 0.0 {
                let offset = index.offset_of(row);
                if offset >= index.total_height() {
                    break;
                }
                row = index.row_at_offset(offset).max(row + 1);
                continue;
            }
            self.key(row_key(row));
            self.column(Style::default().height(index.height(row)).clip(), |ui| {
                render_row(ui, row)
            });
            row += 1;
            rendered += 1;
        }
        let child_focusables = &self.focusables[focus_start..];
        if focused_child.is_some()
            && self
                .focus
                .is_some_and(|child| !child_focusables.contains(&child))
        {
            *self.focus = Some(id);
        }
        state.child_focusables.clear();
        state
            .child_focusables
            .extend(child_focusables.iter().map(|&child| {
                let handles_page = self
                    .access_state
                    .get(&child)
                    .is_some_and(|state| state.handles_page_keys());
                (child, handles_page)
            }));
        let remaining = index.total_height() - index.offset_of(row);
        if remaining > 0.0 {
            self.spacer(Style::default().height(remaining as f32));
        }
        self.ext.clip_stack.pop();
        self.stack.pop();
    }

    /// Render a tile tree as live panes, tabs and proportional splits. Split
    /// handles use SplitPane pointer capture plus labelled numeric keyboard controls.
    /// Invalid cycles or trees deeper than 64 are ignored.
    #[track_caller]
    pub fn dock_tree(
        &mut self,
        tree: &mut TileTree,
        style: Style,
        mut pane: impl for<'ui> FnMut(&mut Ui<'ui, M>, TileId, &str),
    ) {
        self.container(style, |ui| {
            if let Some(root) = tree.root() {
                ui.dock_node(tree, root, 0, &mut 4096, &mut pane);
            }
        });
    }

    /// A dock tree with draggable pane tabs, before/after/group drop targets and
    /// focusable detach controls. The host callback opens the detached tree in
    /// an OS window; returning Err keeps the original pane in place.
    #[track_caller]
    pub fn dock_workspace(
        &mut self,
        tree: &mut TileTree,
        state: &mut DockState,
        style: Style,
        mut detach: impl FnMut(TileTree) -> Result<(), String>,
        pane: impl for<'ui> FnMut(&mut Ui<'ui, M>, TileId, &str),
    ) {
        self.dock_workspace_impl(
            tree,
            state,
            style,
            |window| detach(window).map(|()| true),
            pane,
        );
    }

    /// Like [Self::dock_workspace], but a successful callback only queues the
    /// detach. Once the host confirms creation, remove the pane from the source
    /// with [TileTree::detach_pane] using the returned window tree's root ID.
    /// On failure, leave the source tree intact and set [DockState::error].
    #[track_caller]
    pub fn dock_workspace_deferred(
        &mut self,
        tree: &mut TileTree,
        state: &mut DockState,
        style: Style,
        mut detach: impl FnMut(TileTree) -> Result<(), String>,
        pane: impl for<'ui> FnMut(&mut Ui<'ui, M>, TileId, &str),
    ) {
        self.dock_workspace_impl(
            tree,
            state,
            style,
            |window| detach(window).map(|()| false),
            pane,
        );
    }

    #[track_caller]
    fn dock_workspace_impl(
        &mut self,
        tree: &mut TileTree,
        state: &mut DockState,
        style: Style,
        mut detach: impl FnMut(TileTree) -> Result<bool, String>,
        pane: impl for<'ui> FnMut(&mut Ui<'ui, M>, TileId, &str),
    ) {
        // A deferred detach can remove the source between frames.
        self.cancel_missing_dock_drag(tree, &mut state.drag);
        let panes: Vec<_> = tree
            .nodes()
            .filter_map(|(id, node)| match node {
                TileNode::Pane { title } => Some((id, title.clone())),
                _ => None,
            })
            .collect();
        let groups: Vec<_> = tree
            .nodes()
            .filter_map(|(id, node)| matches!(node, TileNode::Tabs { .. }).then_some(id))
            .collect();
        for (id, title) in panes {
            self.scope(&format!("dock-pane-{}", id.0), |ui| {
                ui.typed_drag_source(
                    &mut state.drag,
                    DragPayload::new(DOCK_PANE_PAYLOAD, id.0.to_string())
                        .with_label(format!("pane {title}")),
                    Style::default().height(44.0),
                    |ui| {
                        ui.label(&title);
                    },
                );
                for (after, label) in [
                    (false, format!("Before {title}")),
                    (true, format!("After {title}")),
                ] {
                    if let Some(drop) = ui.typed_drop_target(
                        &mut state.drag,
                        &[DOCK_PANE_PAYLOAD],
                        &label,
                        Style::default(),
                        |_| {},
                    ) {
                        match drop.payload.data.parse::<u32>() {
                            Ok(source) if tree.move_pane(TileId(source), id, after) => {
                                state.error = None
                            }
                            _ => {
                                state.error =
                                    Some("Cannot move that pane to this tab position".into())
                            }
                        }
                    }
                }
                if ui
                    .add(crate::widget::Button::new(format!("Undock {title}")).focusable(true))
                    .clicked()
                {
                    let mut detached = tree.clone();
                    if let Some(window) = detached.detach_pane(id) {
                        match detach(window) {
                            Ok(remove_now) => {
                                if remove_now {
                                    *tree = detached;
                                    ui.cancel_missing_dock_drag(tree, &mut state.drag);
                                }
                                state.error = None;
                            }
                            Err(error) => state.error = Some(error),
                        }
                    }
                }
            });
        }
        for group in groups {
            self.scope(&format!("dock-group-{}", group.0), |ui| {
                if let Some(drop) = ui.typed_drop_target(
                    &mut state.drag,
                    &[DOCK_PANE_PAYLOAD],
                    &format!("Tab group {}", group.0),
                    Style::default(),
                    |_| {},
                ) {
                    match drop.payload.data.parse::<u32>() {
                        Ok(source) if tree.move_pane(TileId(source), group, true) => {
                            state.error = None
                        }
                        _ => state.error = Some("Cannot move that pane to this group".into()),
                    }
                }
            });
        }
        if let Some(error) = &state.error {
            self.label(error);
        }
        self.dock_tree(tree, style, pane);
    }

    fn cancel_missing_dock_drag(&mut self, tree: &TileTree, drag: &mut DragSession) {
        let Some(pane) = drag
            .payload
            .as_ref()
            .filter(|payload| payload.type_tag == DOCK_PANE_PAYLOAD)
            .and_then(|payload| payload.data.parse::<u32>().ok())
        else {
            return;
        };
        if matches!(tree.get(TileId(pane)), Some(TileNode::Pane { .. })) {
            return;
        }
        if let Some(source) = drag.source {
            self.ext.typed_keyboard.remove(&source);
            if self
                .ext
                .drag
                .is_some_and(|pointer_drag| pointer_drag.source == source)
            {
                self.ext.drag = None;
            }
        }
        drag.cancel();
    }

    fn dock_node(
        &mut self,
        tree: &mut TileTree,
        id: TileId,
        depth: usize,
        budget: &mut usize,
        pane: &mut dyn for<'ui> FnMut(&mut Ui<'ui, M>, TileId, &str),
    ) {
        if depth >= 64 || *budget == 0 {
            return;
        }
        *budget -= 1;
        let Some(node) = tree.get(id).cloned() else {
            return;
        };
        self.key(u64::from(id.0));
        match node {
            TileNode::Pane { title } => {
                self.column(Style::default().grow(1.0).clip(), |ui| pane(ui, id, &title))
            }
            TileNode::Tabs {
                children,
                mut active,
            } => {
                if children.is_empty() {
                    return;
                }
                active = active.min(children.len() - 1);
                self.column(Style::default().grow(1.0).clip(), |ui| {
                    let labels: Vec<_> = children
                        .iter()
                        .map(|child| match tree.get(*child) {
                            Some(TileNode::Pane { title }) => title.clone(),
                            _ => format!("Pane {}", child.0),
                        })
                        .collect();
                    ui.tabs(&mut active, &labels);
                    tree.set_active_tab(id, active);
                    ui.dock_node(tree, children[active], depth + 1, budget, pane);
                });
            }
            TileNode::Linear {
                direction,
                children,
                shares,
            } => {
                self.dock_split(tree, id, direction, &children, &shares, depth, budget, pane);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn dock_split(
        &mut self,
        tree: &mut TileTree,
        parent: TileId,
        direction: Direction,
        children: &[TileId],
        shares: &[f32],
        depth: usize,
        budget: &mut usize,
        pane: &mut dyn for<'ui> FnMut(&mut Ui<'ui, M>, TileId, &str),
    ) {
        if depth >= 64 {
            return;
        }
        let Some((&first, rest)) = children.split_first() else {
            return;
        };
        if rest.is_empty() {
            self.dock_node(tree, first, depth + 1, budget, pane);
            return;
        }
        let weight = |index: usize| {
            shares
                .get(index)
                .copied()
                .filter(|share| share.is_finite() && *share > 0.0)
                .unwrap_or(1.0)
        };
        let total: f64 = (0..children.len())
            .map(|index| f64::from(weight(index)))
            .sum();
        let split = if direction == Direction::Row {
            crate::panels::SplitPane::horizontal(format!("dock-{}-{}", parent.0, first.0))
        } else {
            crate::panels::SplitPane::vertical(format!("dock-{}-{}", parent.0, first.0))
        };
        let mut ratio = (f64::from(weight(0)) / total) as f32;
        let mut state = (tree, budget, pane);
        let mut changed = false;
        self.column(Style::default().grow(1.0).clip(), |ui| {
            let (edited, value) = ui.slider(f64::from(ratio), Style::default().height(44.0));
            if edited {
                ratio = (value as f32).clamp(0.1, 0.9);
                changed = true;
            }
            if let Some(id) = ui.last_node_id() {
                ui.set_access(
                    id,
                    AccessRole::Slider,
                    format!("Dock split {} {}", parent.0, first.0),
                );
            }
            changed |= split.default_ratio(ratio).show_with_ratio_mut(
                ui,
                &mut ratio,
                &mut state,
                |(tree, budget, pane), ui| ui.dock_node(tree, first, depth + 1, budget, *pane),
                |(tree, budget, pane), ui| {
                    ui.dock_split(
                        tree,
                        parent,
                        direction,
                        rest,
                        shares.get(1..).unwrap_or(&[]),
                        depth + 1,
                        budget,
                        *pane,
                    )
                },
            );
        });
        if !changed {
            return;
        }
        if let Some(TileNode::Linear {
            children: all_children,
            shares: all_shares,
            ..
        }) = state.0.get_mut(parent)
        {
            let first_index = all_children
                .iter()
                .position(|child| *child == first)
                .unwrap_or(0);
            if all_shares.len() != all_children.len() {
                all_shares.resize(all_children.len(), 1.0);
            }
            // Normalize the complete group only after input. This preserves
            // preceding sibling proportions when a nested split is adjusted.
            let normalized: Vec<f64> = all_shares
                .iter()
                .map(|share| {
                    if share.is_finite() && *share > 0.0 {
                        f64::from(*share)
                    } else {
                        1.0
                    }
                })
                .collect();
            let total: f64 = normalized.iter().sum();
            let group: f64 = normalized[first_index..].iter().sum::<f64>() / total;
            let remainder: f64 = normalized[first_index + 1..].iter().sum();
            for (index, share) in all_shares.iter_mut().enumerate() {
                *share = if index < first_index {
                    (normalized[index] / total) as f32
                } else if index == first_index {
                    (group * f64::from(ratio)) as f32
                } else if remainder > 0.0 {
                    (group * f64::from(1.0 - ratio) * normalized[index] / remainder) as f32
                } else {
                    0.0
                };
            }
        }
    }

    /// Typed drag source sharing the existing pointer ghost/capture behavior.
    /// Enter/Space on its labelled button starts a keyboard drag; Escape cancels.
    #[track_caller]
    pub fn typed_drag_source(
        &mut self,
        session: &mut DragSession,
        payload: DragPayload,
        style: Style,
        content: impl FnOnce(&mut Self),
    ) -> bool {
        let id = self.node_id_peek(Kind::Container);
        let active = self.drag_source(id, style, content);
        if active && session.source != Some(id) {
            session.begin(id, payload.clone());
            self.ext.typed_keyboard.remove(&id);
        }
        if session.source == Some(id)
            && !active
            && self.ext.drag.is_none()
            && !self.ext.typed_keyboard.get(&id).copied().unwrap_or(false)
        {
            session.cancel();
        }
        let label = payload.label.as_deref().unwrap_or(&payload.type_tag);
        if self
            .add(crate::widget::Button::new(format!("Pick up {label}")).focusable(true))
            .clicked()
        {
            session.begin(id, payload);
            self.ext.typed_keyboard.clear();
            self.ext.typed_keyboard.insert(id, true);
        }
        if self.input.key == Some(KeyAction::Escape) {
            session.cancel();
        }
        active || session.source == Some(id)
    }

    /// Accept matching typed payloads, by pointer release or keyboard activation.
    /// The caller receives the payload and decides how to mutate its model.
    #[track_caller]
    pub fn typed_drop_target(
        &mut self,
        session: &mut DragSession,
        accepted: &[&str],
        label: &str,
        style: Style,
        content: impl FnOnce(&mut Self),
    ) -> Option<TypedDrop> {
        let id = self.node_id_peek(Kind::Container);
        let eligible = session
            .payload
            .as_ref()
            .is_some_and(|payload| payload.matches_any(accepted));
        let dropped = self.drop_target(style, content).is_some();
        let control = self.add(
            crate::widget::Button::new(format!("Drop on {label}"))
                .enabled(eligible)
                .focusable(true),
        );
        let over_control = control
            .id()
            .is_some_and(|id| self.pointer_in_drop_region(id));
        let over = eligible && (over_control || self.pointer_in_drop_region(id));
        let dropped_on_control = over_control
            && self.dragging().is_some()
            && self.released()
            && control.id().is_some_and(|id| self.click_winner == Some(id));
        if over || control.clicked() {
            session.set_hover(id, DropPosition::Inside, DropEffect::Move);
        }
        if eligible && (dropped || dropped_on_control || control.clicked()) {
            return session
                .complete()
                .map(|(source, target, position, payload)| TypedDrop {
                    source,
                    target,
                    position,
                    payload,
                });
        }
        if session.target == Some(id) && !over {
            session.target = None;
            session.position = None;
            session.effect = DropEffect::None;
        }
        if self.input.key == Some(KeyAction::Escape) {
            session.cancel();
        }
        None
    }
}

#[cfg(test)]
mod graph_visual_tests {
    use super::*;

    const CANVAS: Rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 240.0,
        h: 180.0,
    };

    fn graph_visual(nodes: Vec<(u64, Point)>, ports: Vec<(u64, usize, usize)>) -> GraphVisual {
        GraphVisual {
            nodes: Rc::new(std::cell::RefCell::new(nodes)),
            edges: Vec::new(),
            ports,
            port_click: Rc::new(Cell::new(None)),
            selected: Rc::new(Cell::new(None)),
            drag_origin: Rc::new(Cell::new(None)),
            foreground: Color::BLACK,
            background: Color::WHITE,
        }
    }

    fn click(graph: &GraphVisual, x: f32, y: f32) {
        assert!(graph.on_event(
            CANVAS,
            &WidgetEvent {
                mouse: Some(Point::new(x, y)),
                clicked: true,
                dragging: false,
                released: false,
            },
        ));
    }

    #[test]
    fn tall_node_can_be_selected_and_dragged_without_clipping_its_ports() {
        let graph = graph_visual(vec![(1, Point::new(10.0, 10.0))], vec![(1, 1, 6)]);
        click(&graph, 50.0, 80.0);
        assert_eq!(graph.selected.get(), Some(1));
        assert!(graph.on_event(
            CANVAS,
            &WidgetEvent {
                mouse: Some(Point::new(50.0, 179.0)),
                clicked: false,
                dragging: true,
                released: false,
            },
        ));
        assert_eq!(graph.nodes.borrow()[0].1, Point::new(10.0, 74.0));
        click(&graph, 90.0, 166.0);
        assert_eq!(graph.port_click.get(), Some((1, 5, true)));
    }

    #[test]
    fn front_body_blocks_rear_socket_but_front_socket_still_wins() {
        let graph = graph_visual(
            vec![(1, Point::new(10.0, 10.0)), (2, Point::new(70.0, 10.0))],
            Vec::new(),
        );
        click(&graph, 90.0, 32.0);
        assert_eq!(graph.selected.get(), Some(2));
        assert_eq!(graph.port_click.get(), None);

        click(&graph, 71.0, 32.0);
        assert_eq!(graph.port_click.get(), Some((2, 0, false)));
    }
}
