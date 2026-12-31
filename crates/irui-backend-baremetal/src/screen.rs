//! A `no_std` frame loop for microcontrollers: build the UI immediate-mode,
//! lay it out, diff it against the last frame and repaint only what changed.
//!
//! [`Screen`] owns the retained state (node arena, layout cache, last frame's
//! rectangles and hashes). Each [`Screen::update`] runs your view closure with
//! a [`Ui`] builder and one optional [`Input`], then records which pixels
//! changed. [`Screen::paint`] streams just those pixels through a
//! [`StreamSurface`] to the display. When nothing changes, `update` returns
//! `false` and `paint` sends nothing, so an idle device can sleep.
//!
//! ```
//! use irui_backend_baremetal::screen::{Input, Screen};
//! use irui_backend_baremetal::stream::{StreamSurface, Strip};
//! use irui_core::core::{Align, Color, Point, Style};
//!
//! let mut count = 0;
//! let mut screen = Screen::new(240, 135);
//! let mut scratch = [0u32; 240 * 8];
//! let mut surface = StreamSurface::new(240, 135, Color::BLACK, &mut scratch).unwrap();
//! let mut view = |ui: &mut irui_backend_baremetal::screen::Ui<'_>, count: &mut i32| {
//!     ui.column(Style::default().padding_all(8.0).gap(6.0).align(Align::Start), |ui| {
//!         ui.label_fmt(Style::default(), format_args!("Count: {count}"));
//!         if ui.button("+1") {
//!             *count += 1;
//!         }
//!     });
//! };
//! screen.update(None, |ui| view(ui, &mut count));
//! let mut sent = 0;
//! screen.paint(&mut surface, &mut |s: &Strip<'_>| sent += s.width * s.height).unwrap();
//! assert_eq!(sent, 240 * 135); // first frame paints everything
//!
//! // Tap the button: only the label and the button repaint.
//! let r = screen.rect_of_text("+1").unwrap();
//! let tap = Point::new(r.x + r.w / 2.0, r.y + r.h / 2.0);
//! screen.update(Some(Input::PointerDown(tap)), |ui| view(ui, &mut count));
//! screen.update(Some(Input::PointerUp(tap)), |ui| view(ui, &mut count));
//! assert_eq!(count, 1);
//! let mut sent = 0;
//! screen.paint(&mut surface, &mut |s: &Strip<'_>| sent += s.width * s.height).unwrap();
//! assert!(sent < 240 * 135 / 4, "{sent}");
//! ```

use crate::stream::{StreamStats, StreamSurface, StripSink};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;
use core::panic::Location;
use irui_core::core::{
    fnv1a, mix_u64, Arena, Color, Edges, FastMap, InternId, Interner, NodeId, Point, Rect, Style,
    StyleTable, TextCache, TextSystem,
};
use irui_core::render::DisplayItem;
use irui_core::tree::{
    arrange_ex, build_scene_ex_vp, diff_with_slack, hash_subtree, Damage, Kind, LayoutCache, Node,
};

/// The root node's id.
pub const ROOT_ID: NodeId = 0xffff_ffff_ffff_fffe;
/// Border/fill colour that marks the widget with keyboard/button focus.
pub const FOCUS_COLOR: Color = Color::rgb(0xff, 0xe0, 0x80);
const ACCENT: u32 = 0x2e8bff;
/// Unchanged pixels a damage merge may resend. Zero: on an SPI panel a second
/// address window costs a few command bytes, far less than resending the
/// unchanged pixels between two regions (2 bytes each in RGB565).
const MERGE_SLACK: f32 = 0.0;

/// One input event. Touch panels send pointer events; boards with physical
/// buttons send focus events.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Input {
    /// Finger or stylus touched the screen. Clicks buttons and checkboxes.
    PointerDown(Point),
    /// Finger moved while touching. Drags sliders.
    PointerMove(Point),
    /// Finger lifted.
    PointerUp(Point),
    /// Move focus to the next focusable widget (wraps around).
    FocusNext,
    /// Move focus to the previous focusable widget (wraps around).
    FocusPrev,
    /// Press the focused button or toggle the focused checkbox.
    Activate,
    /// Nudge the focused slider by this fraction of its range.
    Adjust(f32),
}

/// What one [`Screen::paint`] call did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PaintStats {
    /// Display items in the scene that was painted.
    pub items: u32,
    /// Damage rectangles repainted.
    pub rects: u32,
    /// Strips and pixels sent to the display.
    pub stream: StreamStats,
}

#[derive(Default, Clone, Copy)]
struct PassInput {
    click: Option<Point>,
    drag: Option<Point>,
    activate: bool,
    adjust: f32,
}

/// Retained UI state for one display. See the [module docs](self).
pub struct Screen {
    w: u32,
    h: u32,
    clear: Color,
    arena: Arena<Node>,
    styles: StyleTable,
    interner: Interner,
    text: TextCache,
    layout: LayoutCache,
    retained: irui_core::tree::Retained,
    kinds: FastMap<NodeId, Kind>,
    new_rects: FastMap<NodeId, Rect>,
    new_hashes: FastMap<NodeId, u64>,
    new_kinds: FastMap<NodeId, Kind>,
    order: Vec<NodeId>,
    scene: Vec<DisplayItem>,
    damage: Damage,
    full_repaint: bool,
    root: usize,
    root_hash: Option<u64>,
    pointer: Option<Point>,
    pointer_down: bool,
    pressed: Option<NodeId>,
    focus: Option<NodeId>,
    focusables: Vec<NodeId>,
    loc_counts: FastMap<u64, u32>,
    stack: Vec<(usize, NodeId)>,
    fmt: String,
    interner_limit: usize,
    frames: u64,
    skipped: u64,
}

impl Screen {
    /// A screen of `w` x `h` pixels with IRUI's dark background.
    pub fn new(w: u32, h: u32) -> Self {
        Self {
            w,
            h,
            clear: irui_core::render::DEFAULT_CLEAR,
            arena: Arena::default(),
            styles: StyleTable::new(),
            interner: Interner::new(),
            text: TextCache::default(),
            layout: LayoutCache::default(),
            retained: irui_core::tree::Retained::default(),
            kinds: FastMap::default(),
            new_rects: FastMap::default(),
            new_hashes: FastMap::default(),
            new_kinds: FastMap::default(),
            order: Vec::new(),
            scene: Vec::new(),
            damage: Damage::default(),
            full_repaint: true,
            root: 0,
            root_hash: None,
            pointer: None,
            pointer_down: false,
            pressed: None,
            focus: None,
            focusables: Vec::new(),
            loc_counts: FastMap::default(),
            stack: Vec::new(),
            fmt: String::new(),
            interner_limit: 256,
            frames: 0,
            skipped: 0,
        }
    }
    /// A screen using the same custom font metrics and glyphs for layout and strip painting.
    pub fn with_text_system(w: u32, h: u32, system: Rc<dyn TextSystem>) -> Self {
        let mut screen = Self::new(w, h);
        screen.text.set_system(system);
        screen
    }
    /// Width and height in pixels.
    pub fn size(&self) -> (u32, u32) {
        (self.w, self.h)
    }
    /// The background colour. Pass the same colour to [`StreamSurface::new`].
    pub fn clear_color(&self) -> Color {
        self.clear
    }
    /// Cap the number of distinct strings kept between frames (default 256).
    /// Past the cap, unused strings are dropped after the next paint, so a
    /// label that counts forever does not leak memory.
    pub fn set_interner_limit(&mut self, limit: usize) {
        self.interner_limit = limit.max(16);
    }
    /// Strings currently interned.
    pub fn interned_strings(&self) -> usize {
        self.interner.len()
    }
    /// Damage waiting for the next [`Screen::paint`].
    pub fn pending_damage(&self) -> &[Rect] {
        &self.damage.rects
    }
    /// True when the next [`Screen::paint`] would send pixels.
    pub fn needs_paint(&self) -> bool {
        self.full_repaint || !self.damage.is_empty()
    }
    /// The widget that has focus, if any.
    pub fn focus(&self) -> Option<NodeId> {
        self.focus
    }
    /// Last layout rectangle of a node.
    pub fn rect_of(&self, id: NodeId) -> Option<Rect> {
        self.retained.rects.get(&id).copied()
    }
    /// Layout rectangle of the first widget whose text is `text`, for tests
    /// and scripted input.
    pub fn rect_of_text(&self, text: &str) -> Option<Rect> {
        let t = self.interner.find(text)?;
        let (_, n) = self.arena.iter_alive().find(|(_, n)| n.text == t)?;
        self.rect_of(n.id)
    }
    /// Frames run, and how many of them changed nothing.
    pub fn frame_counts(&self) -> (u64, u64) {
        (self.frames, self.skipped)
    }
    /// Text of every label, button and checkbox, in paint order. Handy for
    /// tests and serial-console debugging.
    pub fn texts(&self) -> Vec<&str> {
        self.arena
            .iter_alive()
            .filter(|(_, n)| n.text != InternId(0))
            .map(|(_, n)| self.interner.resolve(n.text))
            .collect()
    }

    /// Run `view` with one input (or none) and record what changed.
    ///
    /// Returns `true` when something on screen changed and a
    /// [`Screen::paint`] is due. Feed every queued input through its own
    /// `update` call, then paint once.
    pub fn update(&mut self, input: Option<Input>, view: impl FnOnce(&mut Ui<'_>)) -> bool {
        self.frames += 1;
        let pass = self.apply_input(input);
        self.arena.reset();
        self.styles.clear();
        self.root = self.arena.alloc(Node::new(ROOT_ID, Kind::Container));
        self.loc_counts.clear();
        self.focusables.clear();
        self.stack.clear();
        self.stack.push((self.root, ROOT_ID));
        let mut ui = Ui {
            screen: self,
            pass,
            focused_idx: None,
        };
        view(&mut ui);
        let focused_idx = ui.focused_idx;
        if let Some(idx) = focused_idx {
            let (kind, sid) = {
                let n = self.arena.get(idx);
                (n.kind, n.style)
            };
            let mut st = self.styles.get(sid).clone();
            match kind {
                Kind::Checkbox => st.fg = FOCUS_COLOR,
                Kind::Slider => st.bg = Some(FOCUS_COLOR),
                _ => st.border = Some(FOCUS_COLOR),
            }
            self.arena.get_mut(idx).style = self.styles.intern(st);
        }
        if self.focus.is_some_and(|f| !self.focusables.contains(&f)) {
            self.focus = None;
        }

        let pressed = self.pointer_down.then_some(()).and(self.pressed_at());
        let pressed_changed = pressed != self.pressed;
        let root_hash = hash_subtree(&mut self.arena, &self.styles, self.root);
        if self.root_hash == Some(root_hash) && !pressed_changed {
            self.skipped += 1;
            return self.needs_paint();
        }
        self.root_hash = Some(root_hash);
        self.layout_and_diff();
        if pressed_changed {
            for id in [self.pressed, pressed].into_iter().flatten() {
                if let Some(&r) = self.retained.rects.get(&id) {
                    self.damage.add_with_slack(r, MERGE_SLACK);
                }
            }
            self.pressed = pressed;
        }
        self.needs_paint()
    }

    fn apply_input(&mut self, input: Option<Input>) -> PassInput {
        let mut pass = PassInput::default();
        match input {
            Some(Input::PointerDown(p)) => {
                (self.pointer, self.pointer_down) = (Some(p), true);
                (pass.click, pass.drag) = (Some(p), Some(p));
            }
            Some(Input::PointerMove(p)) => {
                self.pointer = Some(p);
                pass.drag = self.pointer_down.then_some(p);
            }
            Some(Input::PointerUp(p)) => (self.pointer, self.pointer_down) = (Some(p), false),
            Some(Input::FocusNext) => self.move_focus(1),
            Some(Input::FocusPrev) => self.move_focus(-1),
            Some(Input::Activate) => pass.activate = true,
            Some(Input::Adjust(d)) if d.is_finite() => pass.adjust = d,
            _ => {}
        }
        pass
    }

    fn move_focus(&mut self, step: isize) {
        let n = self.focusables.len() as isize;
        if n == 0 {
            return;
        }
        let at = self
            .focus
            .and_then(|f| self.focusables.iter().position(|&x| x == f));
        let next = match at {
            Some(i) => (i as isize + step).rem_euclid(n),
            None if step > 0 => 0,
            None => n - 1,
        };
        self.focus = Some(self.focusables[next as usize]);
    }

    fn pressed_at(&self) -> Option<NodeId> {
        let p = self.pointer?;
        self.order
            .iter()
            .rev()
            .find(|id| {
                self.kinds.get(id) == Some(&Kind::Button)
                    && self.retained.rects.get(id).is_some_and(|r| r.contains(p))
            })
            .copied()
    }

    fn layout_and_diff(&mut self) {
        self.new_rects.clear();
        self.new_hashes.clear();
        self.new_kinds.clear();
        self.order.clear();
        let vp = Rect::new(0.0, 0.0, self.w as f32, self.h as f32);
        arrange_ex(
            &self.arena,
            &self.styles,
            &self.interner,
            &mut self.text,
            &mut self.layout,
            self.root,
            vp,
            &mut self.new_rects,
            &mut self.order,
            None,
        );
        for (_, n) in self.arena.iter_alive() {
            self.new_hashes.insert(n.id, n.own_hash);
            self.new_kinds.insert(n.id, n.kind);
        }
        let d = diff_with_slack(
            &self.retained,
            &self.new_rects,
            &self.new_hashes,
            MERGE_SLACK,
        );
        // A slider's knob overhangs its rect by 8 px at either end.
        for (id, &k) in &self.new_kinds {
            if k == Kind::Slider && self.retained.hashes.get(id) != self.new_hashes.get(id) {
                for r in [self.retained.rects.get(id), self.new_rects.get(id)]
                    .into_iter()
                    .flatten()
                {
                    self.damage.add_with_slack(r.inflate(8.0), MERGE_SLACK);
                }
            }
        }
        for r in d.rects {
            self.damage.add_with_slack(r, MERGE_SLACK);
        }
        core::mem::swap(&mut self.retained.rects, &mut self.new_rects);
        core::mem::swap(&mut self.retained.hashes, &mut self.new_hashes);
        core::mem::swap(&mut self.kinds, &mut self.new_kinds);
    }

    /// Paint pending damage through `surface` into `sink`, then clear it.
    ///
    /// Returns `Ok(None)` without touching the display when nothing changed.
    pub fn paint<S: StripSink>(
        &mut self,
        surface: &mut StreamSurface<'_>,
        sink: &mut S,
    ) -> Result<Option<PaintStats>, S::Error> {
        if !self.needs_paint() || self.root_hash.is_none() {
            return Ok(None);
        }
        let vp = Rect::new(0.0, 0.0, self.w as f32, self.h as f32);
        self.scene.clear();
        let hover = self.pointer.filter(|_| self.pointer_down);
        build_scene_ex_vp(
            &self.arena,
            &self.styles,
            self.root,
            &self.retained.rects,
            &mut self.interner,
            &mut self.text,
            hover,
            &mut self.scene,
            None,
            vp,
        );
        // Top-to-bottom order: deterministic across targets (the damage set
        // comes from map iteration) and follows the panel's scan direction.
        self.damage
            .rects
            .sort_unstable_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
        let full = [vp];
        let rects: &[Rect] = if self.full_repaint {
            &full
        } else {
            &self.damage.rects
        };
        let stats = PaintStats {
            items: self.scene.len() as u32,
            rects: rects.len() as u32,
            stream: surface.render_with_sys(
                &self.scene,
                &self.interner,
                rects,
                self.text.system(),
                sink,
            )?,
        };
        self.damage.clear();
        self.full_repaint = false;
        if self.interner.len() > self.interner_limit {
            self.compact_interner();
        }
        Ok(Some(stats))
    }

    /// Mark the whole screen for repainting, for example after the display
    /// was reset or woke from sleep.
    pub fn invalidate(&mut self) {
        self.full_repaint = true;
    }

    /// The scene built by the last [`Screen::paint`].
    pub fn scene(&self) -> &[DisplayItem] {
        &self.scene
    }

    /// The string table the scene's text items refer to.
    pub fn interner(&self) -> &Interner {
        &self.interner
    }

    fn compact_interner(&mut self) {
        let mut fresh = Interner::new();
        for i in 0..self.arena.alive() {
            let n = self.arena.get_mut(i);
            n.text = fresh.get_or_intern(self.interner.resolve(n.text));
        }
        self.interner = fresh;
        self.text.clear();
        self.scene.clear();
        self.root_hash = Some(hash_subtree(&mut self.arena, &self.styles, self.root));
        self.retained.hashes.clear();
        for (_, n) in self.arena.iter_alive() {
            self.retained.hashes.insert(n.id, n.own_hash);
        }
    }
}

/// The immediate-mode builder passed to [`Screen::update`]'s view closure.
///
/// Widget identity comes from the call site (`#[track_caller]`) plus how
/// many times that site ran under the same parent, so loops work without
/// explicit keys.
pub struct Ui<'s> {
    screen: &'s mut Screen,
    pass: PassInput,
    focused_idx: Option<usize>,
}

impl Ui<'_> {
    /// Screen width and height in pixels.
    pub fn size(&self) -> (f32, f32) {
        (self.screen.w as f32, self.screen.h as f32)
    }
    /// Style the root node, for example to set padding or a background.
    pub fn root_style(&mut self, style: Style) {
        let r = self.screen.root;
        let sid = self.screen.styles.intern(style);
        self.screen.arena.get_mut(r).style = sid;
    }
    /// A container laid out by `style` (column by default).
    #[track_caller]
    pub fn container(&mut self, style: Style, f: impl FnOnce(&mut Self)) {
        let idx = self.push(Kind::Container, "", style);
        let id = self.screen.arena.get(idx).id;
        self.screen.stack.push((idx, id));
        f(self);
        self.screen.stack.pop();
    }
    /// Children stacked top to bottom.
    #[track_caller]
    pub fn column(&mut self, style: Style, f: impl FnOnce(&mut Self)) {
        self.container(style.direction(irui_core::core::Direction::Column), f);
    }
    /// Children side by side.
    #[track_caller]
    pub fn row(&mut self, style: Style, f: impl FnOnce(&mut Self)) {
        self.container(style.direction(irui_core::core::Direction::Row), f);
    }
    /// Empty space; give it `grow`, `width` or `height`.
    #[track_caller]
    pub fn spacer(&mut self, style: Style) {
        self.push(Kind::Container, "", style);
    }
    /// A line of text.
    #[track_caller]
    pub fn label(&mut self, text: &str) {
        self.push(Kind::Label, text, Style::default());
    }
    /// A line of text with a style (colour, font size, padding).
    #[track_caller]
    pub fn label_styled(&mut self, text: &str, style: Style) {
        self.push(Kind::Label, text, style);
    }
    /// A formatted label, without allocating a new `String` per frame:
    /// `ui.label_fmt(style, format_args!("{temp:.1} C"))`.
    #[track_caller]
    pub fn label_fmt(&mut self, style: Style, args: core::fmt::Arguments<'_>) {
        let mut buf = core::mem::take(&mut self.screen.fmt);
        buf.clear();
        let _ = buf.write_fmt(args);
        self.push(Kind::Label, &buf, style);
        self.screen.fmt = buf;
    }
    /// A button. Returns `true` on the frame it is tapped or activated.
    #[track_caller]
    pub fn button(&mut self, text: &str) -> bool {
        self.button_styled(text, Style::default())
    }
    /// A styled button; `bg` sets its colour.
    #[track_caller]
    pub fn button_styled(&mut self, text: &str, mut style: Style) -> bool {
        if style.padding == Edges::ZERO {
            style.padding = Edges::symmetric(14.0, 7.0);
        }
        let bg = style.bg.unwrap_or(Color::from_hex(ACCENT));
        let radius = style.radius.max(6.0);
        style = style.fg(Color::WHITE).bg(bg).radius(radius);
        let idx = self.push(Kind::Button, text, style);
        self.focusable(idx) || self.tapped(idx)
    }
    /// A checkbox bound to `value`. Returns `true` when it toggled.
    #[track_caller]
    pub fn checkbox(&mut self, text: &str, value: &mut bool) -> bool {
        let idx = self.push(Kind::Checkbox, text, Style::default());
        let hit = self.focusable(idx) || self.tapped(idx);
        if hit {
            *value = !*value;
        }
        self.screen.arena.get_mut(idx).checked = *value;
        hit
    }
    /// A horizontal slider over `0.0..=1.0` bound to `value`. Drag it, or
    /// focus it and send [`Input::Adjust`]. Returns `true` when it moved.
    #[track_caller]
    pub fn slider(&mut self, value: &mut f32, mut style: Style) -> bool {
        style.bg.get_or_insert(Color::from_hex(ACCENT));
        let idx = self.push(Kind::Slider, "", style);
        let id = self.screen.arena.get(idx).id;
        self.focusable(idx);
        let mut v = value.clamp(0.0, 1.0);
        if let (Some(r), Some(p)) = (self.screen.retained.rects.get(&id), self.pass.drag) {
            if r.inflate(6.0).contains(p) {
                v = ((p.x - r.x) / r.w.max(1.0)).clamp(0.0, 1.0);
            }
        }
        if self.screen.focus == Some(id) && self.pass.adjust != 0.0 {
            v = (v + self.pass.adjust).clamp(0.0, 1.0);
        }
        let changed = v != *value;
        *value = v;
        self.screen.arena.get_mut(idx).value = f64::from(v);
        changed
    }
    /// A progress bar filled to `fraction` (`0.0..=1.0`).
    #[track_caller]
    pub fn progress(&mut self, fraction: f32, style: Style) {
        let idx = self.push(Kind::Progress, "", style);
        self.screen.arena.get_mut(idx).value = f64::from(fraction.clamp(0.0, 1.0));
    }
    /// A compact windowed list (`P41`) showing up to `visible_rows` items
    /// starting at `offset`. Updates `*selected` and returns `true` when changed.
    #[track_caller]
    pub fn scroll_list(
        &mut self,
        items: &[&str],
        offset: usize,
        visible_rows: usize,
        selected: &mut usize,
    ) -> bool {
        let mut changed = false;
        let end = offset.saturating_add(visible_rows).min(items.len());
        let start = offset.min(end);
        self.column(Style::default().gap(2.0), |ui| {
            for (idx_rel, &label) in items[start..end].iter().enumerate() {
                let row_idx = start + idx_rel;
                let is_sel = row_idx == *selected;
                let style = Style::default()
                    .padding(Edges::symmetric(8.0, 4.0))
                    .radius(4.0)
                    .fg(Color::WHITE)
                    .bg(if is_sel {
                        Color::from_hex(ACCENT)
                    } else {
                        Color::rgb(0x20, 0x24, 0x2e)
                    });
                let node_idx = ui.push(Kind::Button, label, style);
                if (ui.focusable(node_idx) || ui.tapped(node_idx)) && *selected != row_idx {
                    *selected = row_idx;
                    changed = true;
                }
            }
        });
        changed
    }
    /// A compact inline dialog panel (`P41`) with title, message, and confirm
    /// button. Returns `true` when confirmed.
    #[track_caller]
    pub fn dialog(&mut self, title: &str, message: &str, ok_label: &str) -> bool {
        let mut confirmed = false;
        let box_style = Style::default()
            .padding_all(8.0)
            .gap(6.0)
            .radius(6.0)
            .bg(Color::rgb(0x1e, 0x22, 0x2c))
            .border(Color::from_hex(ACCENT));
        self.column(box_style, |ui| {
            ui.label_styled(title, Style::default().fg(FOCUS_COLOR));
            ui.label_styled(message, Style::default().fg(Color::WHITE));
            if ui.button(ok_label) {
                confirmed = true;
            }
        });
        confirmed
    }
    /// A single radio option (`P41`). Returns `true` on the frame it is selected.
    #[track_caller]
    pub fn radio(&mut self, text: &str, selected: bool) -> bool {
        let mut buf = core::mem::take(&mut self.screen.fmt);
        buf.clear();
        buf.push_str(if selected { "(*) " } else { "( ) " });
        buf.push_str(text);
        let style = Style::default()
            .padding(Edges::symmetric(10.0, 5.0))
            .radius(6.0)
            .fg(Color::WHITE)
            .bg(if selected {
                Color::from_hex(ACCENT)
            } else {
                Color::rgb(0x28, 0x2c, 0x38)
            });
        let idx = self.push(Kind::Button, &buf, style);
        self.screen.fmt = buf;
        self.focusable(idx) || self.tapped(idx)
    }
    /// A horizontal tab bar (`P41`). Updates `*active` and returns `true` when changed.
    #[track_caller]
    pub fn tabs(&mut self, labels: &[&str], active: &mut usize) -> bool {
        let mut changed = false;
        self.row(Style::default().gap(4.0), |ui| {
            for (i, &label) in labels.iter().enumerate() {
                let selected = i == *active;
                let style = Style::default()
                    .padding(Edges::symmetric(10.0, 5.0))
                    .radius(4.0)
                    .fg(Color::WHITE)
                    .bg(if selected {
                        Color::from_hex(ACCENT)
                    } else {
                        Color::rgb(0x22, 0x26, 0x30)
                    });
                let idx = ui.push(Kind::Button, label, style);
                if (ui.focusable(idx) || ui.tapped(idx)) && *active != i {
                    *active = i;
                    changed = true;
                }
            }
        });
        changed
    }
    /// A subtle status/dialog banner container with a single message line (`P41`).
    #[track_caller]
    pub fn banner(&mut self, text: &str, accent: Color) {
        let style = Style::default()
            .padding(Edges::symmetric(10.0, 6.0))
            .radius(6.0)
            .fg(Color::WHITE)
            .bg(Color::rgb(0x1f, 0x23, 0x2d))
            .border(accent);
        self.push(Kind::Label, text, style);
    }

    /// Register a focusable widget; true when it is focused and activated.
    fn focusable(&mut self, idx: usize) -> bool {
        let id = self.screen.arena.get(idx).id;
        self.screen.focusables.push(id);
        let focused = self.screen.focus == Some(id);
        if focused {
            self.focused_idx = Some(idx);
        }
        focused && self.pass.activate
    }

    fn tapped(&self, idx: usize) -> bool {
        let id = self.screen.arena.get(idx).id;
        match (self.pass.click, self.screen.retained.rects.get(&id)) {
            (Some(p), Some(r)) => r.contains(p),
            _ => false,
        }
    }

    #[track_caller]
    fn push(&mut self, kind: Kind, text: &str, style: Style) -> usize {
        let loc = Location::caller();
        let (parent_idx, parent_id) = *self.screen.stack.last().expect("root frame");
        let site = mix_u64(
            fnv1a(0xcbf2_9ce4_8422_2325, loc.file().as_bytes()),
            (u64::from(loc.line()) << 32) | u64::from(loc.column()),
        );
        let key = mix_u64(parent_id, site);
        let count = self.screen.loc_counts.entry(key).or_insert(0);
        let id = mix_u64(mix_u64(key, u64::from(*count)), kind as u64);
        *count += 1;
        let mut node = Node::new(id, kind);
        node.text = self.screen.interner.get_or_intern(text);
        node.style = self.screen.styles.intern(style);
        let idx = self.screen.arena.alloc(node);
        irui_core::tree::link_child(&mut self.screen.arena, &self.screen.styles, parent_idx, idx);
        idx
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::Strip;
    use alloc::vec;

    #[derive(Default)]
    struct Model {
        count: i32,
        on: bool,
        level: f32,
    }

    fn view(ui: &mut Ui<'_>, m: &mut Model) {
        ui.column(Style::default().padding_all(8.0).gap(6.0), |ui| {
            ui.label_fmt(Style::default(), format_args!("Count: {}", m.count));
            ui.row(Style::default().gap(6.0), |ui| {
                if ui.button("-") {
                    m.count -= 1;
                }
                if ui.button("+") {
                    m.count += 1;
                }
            });
            ui.checkbox("Fan", &mut m.on);
            ui.slider(&mut m.level, Style::default());
            ui.progress(m.level, Style::default().width(160.0));
        });
    }

    struct Fb {
        w: u32,
        px: Vec<u32>,
        sent: u64,
    }
    impl StripSink for Fb {
        type Error = core::convert::Infallible;
        fn write_strip(&mut self, s: &Strip<'_>) -> Result<(), Self::Error> {
            for (i, row) in s.rows().enumerate() {
                let at = (s.y as usize + i) * self.w as usize + s.x as usize;
                self.px[at..at + row.len()].copy_from_slice(row);
            }
            self.sent += u64::from(s.width * s.height);
            Ok(())
        }
    }

    fn rig(w: u32, h: u32) -> (Screen, Vec<u32>, Fb) {
        let fb = Fb {
            w,
            px: vec![0; (w * h) as usize],
            sent: 0,
        };
        (Screen::new(w, h), vec![0u32; w as usize * 4], fb)
    }

    fn center(s: &Screen, text: &str) -> Point {
        let r = s.rect_of_text(text).unwrap();
        Point::new(r.x + r.w / 2.0, r.y + r.h / 2.0)
    }

    /// Render the scene from scratch for comparison with the streamed one.
    fn reference(s: &Screen, w: u32, h: u32) -> Vec<u32> {
        let mut r = irui_core::render::CpuRenderer::new(w, h, s.clear_color());
        let mut d = Damage::default();
        d.add(Rect::new(0.0, 0.0, w as f32, h as f32));
        r.render(s.scene(), s.interner(), &d);
        r.fb
    }

    #[test]
    fn styles_are_reused_across_bare_metal_frames() {
        let (mut screen, _, _) = rig(80, 60);
        for red in 0..16 {
            screen.update(None, |ui| {
                ui.label_styled("color", Style::default().fg(Color::rgb(red, 0, 0)));
            });
            assert_eq!(screen.styles.len(), 2);
        }
    }

    #[test]
    fn taps_repaint_only_damage_and_match_full_render() {
        let (w, h) = (200, 160);
        let (mut s, mut scratch, mut fb) = rig(w, h);
        let mut surf = StreamSurface::new(w, h, s.clear_color(), &mut scratch).unwrap();
        let mut m = Model::default();
        assert!(s.update(None, |ui| view(ui, &mut m)));
        let st = s.paint(&mut surf, &mut fb).unwrap().unwrap();
        assert_eq!(st.stream.pixels, u64::from(w * h));
        assert_eq!(fb.px, reference(&s, w, h));

        // Idle: nothing changes, nothing is sent.
        assert!(!s.update(None, |ui| view(ui, &mut m)));
        assert_eq!(s.paint(&mut surf, &mut fb).unwrap(), None);
        assert_eq!(s.frame_counts().1, 1);

        // Tap "+": the press highlights the button, the count changes.
        let plus = center(&s, "+");
        assert!(s.update(Some(Input::PointerDown(plus)), |ui| view(ui, &mut m)));
        assert_eq!(m.count, 1);
        let before = fb.sent;
        s.paint(&mut surf, &mut fb).unwrap().unwrap();
        let partial = fb.sent - before;
        assert!(partial > 0 && partial < u64::from(w * h) / 3, "{partial}");
        assert_eq!(fb.px, reference(&s, w, h));
        assert!(s.update(Some(Input::PointerUp(plus)), |ui| view(ui, &mut m)));
        s.paint(&mut surf, &mut fb).unwrap().unwrap();
        assert_eq!(fb.px, reference(&s, w, h));
        assert_eq!(m.count, 1);
        assert!(s.texts().contains(&"Count: 1"));

        // Checkbox toggles on tap.
        let fan = center(&s, "Fan");
        s.update(Some(Input::PointerDown(fan)), |ui| view(ui, &mut m));
        s.update(Some(Input::PointerUp(fan)), |ui| view(ui, &mut m));
        assert!(m.on);
        s.paint(&mut surf, &mut fb).unwrap().unwrap();
        assert_eq!(fb.px, reference(&s, w, h));
    }

    #[test]
    fn nearby_changes_stream_as_separate_windows() {
        let (w, h) = (200, 160);
        let (mut s, mut scratch, mut fb) = rig(w, h);
        let mut surf = StreamSurface::new(w, h, s.clear_color(), &mut scratch).unwrap();
        // Narrow labels close together: the desktop rule would merge the two
        // readings into one window that resends "Set point" between them.
        let narrow = Style::default().width(60.0);
        let readings = |ui: &mut Ui<'_>, t: i32| {
            ui.column(Style::default().padding_all(8.0).gap(8.0), |ui| {
                ui.label_fmt(narrow.clone(), format_args!("Temp {t}"));
                ui.label_styled("Set point", narrow.clone());
                ui.label_fmt(narrow.clone(), format_args!("Hum {t}"));
            });
        };
        s.update(None, |ui| readings(ui, 10));
        s.paint(&mut surf, &mut fb).unwrap();

        s.update(None, |ui| readings(ui, 11));
        let changed = s.pending_damage().to_vec();
        assert_eq!(changed.len(), 2, "{changed:?}");
        let before = fb.sent;
        let st = s.paint(&mut surf, &mut fb).unwrap().unwrap();
        assert_eq!(st.rects, 2);
        // Only the two labels' pixels go out, not the unchanged label between them.
        let windows: u64 = changed
            .iter()
            .map(|r| {
                let (_, _, w, h) = crate::stream::pixel_area(*r, 200, 160).unwrap();
                u64::from(w * h)
            })
            .sum();
        assert_eq!(fb.sent - before, windows);
        assert_eq!(fb.px, reference(&s, w, h));
    }

    #[test]
    fn focus_navigation_and_slider_drag() {
        let (w, h) = (200, 160);
        let (mut s, mut scratch, mut fb) = rig(w, h);
        let mut surf = StreamSurface::new(w, h, s.clear_color(), &mut scratch).unwrap();
        let mut m = Model::default();
        s.update(None, |ui| view(ui, &mut m));
        s.paint(&mut surf, &mut fb).unwrap();

        // Buttons: "-", "+", checkbox, slider. Next twice lands on "+".
        s.update(Some(Input::FocusNext), |ui| view(ui, &mut m));
        s.update(Some(Input::FocusNext), |ui| view(ui, &mut m));
        s.update(Some(Input::Activate), |ui| view(ui, &mut m));
        assert_eq!(m.count, 1);
        s.update(Some(Input::FocusPrev), |ui| view(ui, &mut m));
        s.update(Some(Input::Activate), |ui| view(ui, &mut m));
        assert_eq!(m.count, 0);
        // Wrap backwards to the slider and nudge it.
        s.update(Some(Input::FocusPrev), |ui| view(ui, &mut m));
        s.update(Some(Input::Adjust(0.25)), |ui| view(ui, &mut m));
        assert_eq!(m.level, 0.25);
        s.paint(&mut surf, &mut fb).unwrap().unwrap();
        assert_eq!(fb.px, reference(&s, w, h));
        assert!(fb.px.contains(&FOCUS_COLOR.to_argb()));

        // Drag the slider to its right end.
        let id = s.focus().unwrap();
        let r = s.rect_of(id).unwrap();
        let (a, b) = (
            Point::new(r.x + 1.0, r.y + r.h / 2.0),
            Point::new(r.right() + 3.0, r.y + r.h / 2.0),
        );
        s.update(Some(Input::PointerDown(a)), |ui| view(ui, &mut m));
        s.update(Some(Input::PointerMove(b)), |ui| view(ui, &mut m));
        s.update(Some(Input::PointerUp(b)), |ui| view(ui, &mut m));
        assert_eq!(m.level, 1.0);
        s.paint(&mut surf, &mut fb).unwrap().unwrap();
        assert_eq!(fb.px, reference(&s, w, h));
    }

    #[test]
    fn interner_stays_bounded() {
        let (w, h) = (120, 60);
        let (mut s, mut scratch, mut fb) = rig(w, h);
        s.set_interner_limit(32);
        let mut surf = StreamSurface::new(w, h, s.clear_color(), &mut scratch).unwrap();
        let tick =
            |ui: &mut Ui<'_>, n: u32| ui.label_fmt(Style::default(), format_args!("tick {n}"));
        let mut n = 0u32;
        for _ in 0..500 {
            n += 1;
            s.update(None, |ui| tick(ui, n));
            s.paint(&mut surf, &mut fb).unwrap();
        }
        assert!(s.interned_strings() <= 33, "{}", s.interned_strings());
        // After a compaction the unchanged frame still diffs as identical.
        assert!(!s.update(None, |ui| tick(ui, n)));
        assert_eq!(fb.px, reference(&s, w, h));
    }

    #[test]
    fn scroll_list_and_dialog_interact_cleanly() {
        let (w, h) = (240, 140);
        let (mut s, mut scratch, mut fb) = rig(w, h);
        let mut surf = StreamSurface::new(w, h, s.clear_color(), &mut scratch).unwrap();
        let items = ["Alpha", "Beta", "Gamma", "Delta"];
        let mut selected = 0usize;
        let mut ok_clicked = false;
        let draw = |ui: &mut Ui<'_>, selected: &mut usize, ok: &mut bool| {
            ui.column(Style::default().padding_all(6.0).gap(6.0), |ui| {
                ui.scroll_list(&items, 1, 2, selected);
                if ui.dialog("Alert", "Save?", "OK") {
                    *ok = true;
                }
            });
        };
        assert!(s.update(None, |ui| draw(ui, &mut selected, &mut ok_clicked)));
        s.paint(&mut surf, &mut fb).unwrap();
        let texts = s.texts();
        assert!(texts.contains(&"Beta") && texts.contains(&"Gamma"));
        assert!(!texts.contains(&"Alpha") && !texts.contains(&"Delta"));

        let gamma = center(&s, "Gamma");
        s.update(Some(Input::PointerDown(gamma)), |ui| {
            draw(ui, &mut selected, &mut ok_clicked)
        });
        assert_eq!(selected, 2);

        let ok = center(&s, "OK");
        s.update(Some(Input::PointerDown(ok)), |ui| {
            draw(ui, &mut selected, &mut ok_clicked)
        });
        assert!(ok_clicked);
    }

    #[test]
    fn radio_tabs_and_banner_render_and_switch_selection() {
        let (w, h) = (240, 120);
        let (mut s, mut scratch, mut fb) = rig(w, h);
        let mut surf = StreamSurface::new(w, h, s.clear_color(), &mut scratch).unwrap();
        let mut active = 0usize;
        let mut choice = 0u8;
        let draw = |ui: &mut Ui<'_>, active: &mut usize, choice: &mut u8| {
            ui.column(Style::default().padding_all(6.0).gap(6.0), |ui| {
                ui.tabs(&["Overview", "Logs"], active);
                if ui.radio("Fast", *choice == 0) {
                    *choice = 0;
                }
                if ui.radio("Safe", *choice == 1) {
                    *choice = 1;
                }
                ui.banner("Ready", Color::from_hex(ACCENT));
            });
        };
        assert!(s.update(None, |ui| draw(ui, &mut active, &mut choice)));
        s.paint(&mut surf, &mut fb).unwrap();
        assert!(s.texts().contains(&"Ready"));

        let logs = center(&s, "Logs");
        assert!(s.update(Some(Input::PointerDown(logs)), |ui| draw(
            ui,
            &mut active,
            &mut choice
        )));
        assert_eq!(active, 1);

        let safe = center(&s, "( ) Safe");
        assert!(s.update(Some(Input::PointerDown(safe)), |ui| draw(
            ui,
            &mut active,
            &mut choice
        )));
        assert_eq!(choice, 1);
    }
}
