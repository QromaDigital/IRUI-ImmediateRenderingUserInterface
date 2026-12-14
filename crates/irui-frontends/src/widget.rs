//! Widget builders for people coming from egui or Iced.
//!
//! IRUI's core widgets are methods on [`Ui`] (`ui.button("Save")`). This
//! module adds the builder shapes the two most popular Rust UI libraries use,
//! on top of those same methods, so code ports over with few changes:
//!
//! - **egui style**: build a widget value and hand it to [`Ui::add`], then
//!   ask the [`Response`] what happened.
//!
//!   ```
//!   # use irui_frontends::{ui::Ui, widget::*};
//!   # fn view(ui: &mut Ui<'_, ()>, age: &mut u32) {
//!   ui.add(Slider::new(age, 0..=120).text("age"));
//!   if ui.add(Button::new("Increment")).clicked() {
//!       *age += 1;
//!   }
//!   # }
//!   ```
//!
//! - **Iced style**: the lowercase helper functions take the current value and
//!   a message constructor, and queue that message for
//!   [`Program::update`](crate::ui::Program::update) when the user acts.
//!
//!   ```
//!   # use irui_frontends::{ui::Ui, widget::*};
//!   # #[derive(Clone)] enum Msg { Inc, Volume(f32), Name(String) }
//!   # struct State { volume: f32, name: String }
//!   # fn view(s: &State, ui: &mut Ui<'_, Msg>) {
//!   ui.add(button("+").on_press(Msg::Inc));
//!   ui.add(slider(0.0..=100.0, s.volume, Msg::Volume));
//!   ui.add(text_input("Your name", &s.name).on_input(Msg::Name));
//!   # }
//!   ```
//!
//! Both styles create exactly the same nodes as the `Ui` methods, so they mix
//! freely with them and with each other in one view.
//!
//! Differences worth knowing:
//!
//! - A [`Button`] with no `on_press` is **enabled** (egui behaviour), so an
//!   immediate-mode `if ui.add(Button::new("x")).clicked()` works. Use
//!   [`Button::enabled`]`(false)` or [`Button::on_press_maybe`]`(None)` to
//!   disable it, as Iced does when `on_press` is missing.
//! - Iced-style widgets are *controlled*: they show the value you pass and
//!   send a message with the new one. Nothing changes until `update` stores it.

use std::borrow::Cow;
use std::hash::{Hash, Hasher};
use std::ops::RangeInclusive;

use irui_core::core::{Direction, FastHasher, NodeId, Rect, Style};
use irui_core::tree::{AccessRole, Kind};

use crate::ui::{ScrollAreaState, Ui};

/// What happened to a widget this frame, returned by [`Ui::add`].
///
/// Like egui's `Response`, but plain `Copy` data: widgets report clicks, edits,
/// hover, and focus transitions, and attach tooltips or context menus via
/// [`on_hover_text`](Self::on_hover_text) and [`context_menu`](Self::context_menu).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Response {
    id: Option<NodeId>,
    clicked: bool,
    changed: bool,
    submitted: bool,
    right_clicked: bool,
    middle_clicked: bool,
    double_clicked: bool,
    hovered: bool,
    has_focus: bool,
    gained_focus: bool,
    lost_focus: bool,
}

impl Response {
    /// A response with the given flags. For custom [`Widget`] impls.
    pub fn new(clicked: bool, changed: bool) -> Self {
        Self {
            clicked,
            changed,
            ..Default::default()
        }
    }

    fn with_pointer<M>(mut self, ui: &Ui<'_, M>) -> Self {
        self.id = ui.last_node_id();
        self.right_clicked = ui.right_clicked_last();
        self.middle_clicked = ui.middle_clicked_last();
        self.double_clicked = ui.double_clicked_last();
        self.hovered = ui.hover_last();
        if let Some(id) = self.id {
            let (has, gained, lost) = ui.focus_state_for(id);
            self.has_focus = has;
            self.gained_focus = gained;
            self.lost_focus = lost;
        }
        self
    }

    /// The underlying node ID of the widget that produced this response.
    pub fn id(&self) -> Option<NodeId> {
        self.id
    }

    /// Last frame's laid-out rectangle for this widget, if available.
    pub fn rect<M>(&self, ui: &Ui<'_, M>) -> Option<Rect> {
        self.id.and_then(|id| ui.rect_of(id))
    }

    /// The pointer is currently over this widget (and not blocked by a modal
    /// or floating popup).
    pub fn hovered(&self) -> bool {
        self.hovered
    }

    /// This widget currently holds keyboard focus.
    pub fn has_focus(&self) -> bool {
        self.has_focus
    }

    /// This widget gained keyboard focus on this frame.
    pub fn gained_focus(&self) -> bool {
        self.gained_focus
    }

    /// This widget lost keyboard focus on this frame.
    pub fn lost_focus(&self) -> bool {
        self.lost_focus
    }

    /// Show a floating tooltip with `text` while this widget is hovered.
    pub fn on_hover_text<M>(self, ui: &mut Ui<'_, M>, text: impl AsRef<str>) -> Self {
        if let Some(id) = self.id {
            ui.tooltip_for(id, text.as_ref());
        }
        self
    }

    /// Attach a right-click context menu to this widget. Use [`Ui::menu_item`]
    /// inside `f`; clicking an item, pressing Escape, or clicking outside
    /// closes the menu.
    pub fn context_menu<M>(self, ui: &mut Ui<'_, M>, f: impl FnOnce(&mut Ui<'_, M>)) -> Self {
        if let Some(id) = self.id {
            ui.context_menu_for(id, f);
        }
        self
    }

    /// The widget was activated this frame (mouse click, or Enter/Space while
    /// it has keyboard focus).
    pub fn clicked(&self) -> bool {
        self.clicked
    }

    /// The widget's value changed this frame (text edited, checkbox toggled,
    /// slider moved).
    pub fn changed(&self) -> bool {
        self.changed
    }

    /// Enter was pressed while this single-line text field held keyboard focus.
    pub fn submitted(&self) -> bool {
        self.submitted
    }

    /// The secondary (right) mouse button was pressed over the widget this frame.
    pub fn right_clicked(&self) -> bool {
        self.right_clicked
    }

    /// The middle mouse button was pressed over the widget this frame.
    pub fn middle_clicked(&self) -> bool {
        self.middle_clicked
    }

    /// The primary mouse button double-clicked (or multi-clicked) the widget this frame.
    pub fn double_clicked(&self) -> bool {
        self.double_clicked
    }

    /// Combines two responses, like egui's `Response | Response`.
    pub fn union(self, other: Response) -> Response {
        Response {
            id: self.id.or(other.id),
            clicked: self.clicked || other.clicked,
            changed: self.changed || other.changed,
            submitted: self.submitted || other.submitted,
            right_clicked: self.right_clicked || other.right_clicked,
            middle_clicked: self.middle_clicked || other.middle_clicked,
            double_clicked: self.double_clicked || other.double_clicked,
            hovered: self.hovered || other.hovered,
            has_focus: self.has_focus || other.has_focus,
            gained_focus: self.gained_focus || other.gained_focus,
            lost_focus: self.lost_focus || other.lost_focus,
        }
    }
}

impl std::ops::BitOr for Response {
    type Output = Response;
    fn bitor(self, rhs: Response) -> Response {
        self.union(rhs)
    }
}

/// Something that can be added to a [`Ui`] with [`Ui::add`].
///
/// Implement it for your own widget structs to get the same
/// `ui.add(MyWidget::new(..))` shape as the built-in builders. Mark the
/// method `#[track_caller]` so each call site gets its own widget identity.
pub trait Widget<M> {
    /// Adds the widget to `ui` and reports what happened.
    fn ui(self, ui: &mut Ui<'_, M>) -> Response;
}

impl<M> Ui<'_, M> {
    /// Adds a widget value built with this module's builders (or your own
    /// [`Widget`] impl), egui style: `ui.add(Button::new("Save")).clicked()`.
    #[track_caller]
    pub fn add(&mut self, widget: impl Widget<M>) -> Response {
        widget.ui(self)
    }

    #[track_caller]
    fn container_ret<R>(
        &mut self,
        dir: irui_core::geom::Direction,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let mut out = None;
        self.container(Style::default().direction(dir).gap(8.0), |ui| {
            out = Some(f(ui));
        });
        out.expect("container runs its closure")
    }

    /// Lays out the widgets added in `f` left to right and returns what `f`
    /// returns. Same as egui's `ui.horizontal`; see [`Ui::row`] to pass a
    /// [`Style`].
    #[track_caller]
    pub fn horizontal<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        self.container_ret(irui_core::geom::Direction::Row, f)
    }

    /// Lays out the widgets added in `f` top to bottom and returns what `f`
    /// returns. Same as egui's `ui.vertical`; see [`Ui::column`] to pass a
    /// [`Style`].
    #[track_caller]
    pub fn vertical<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        self.container_ret(irui_core::geom::Direction::Column, f)
    }

    /// A large label for section titles, like egui's `ui.heading`.
    #[track_caller]
    pub fn heading(&mut self, text: impl AsRef<str>) {
        self.label_styled(text.as_ref(), Style::default().font_size(20.0));
    }

    /// Empty space of `amount` logical pixels, like egui's `ui.add_space`.
    #[track_caller]
    pub fn add_space(&mut self, amount: f32) {
        self.spacer(Style::default().size(amount, amount));
    }

    /// A one-line text field editing `text`, like egui's
    /// `ui.text_edit_singleline`. Same as [`Ui::text_input`] with no
    /// placeholder.
    #[track_caller]
    pub fn text_edit_singleline(&mut self, text: &mut String) -> Response {
        self.add(TextEdit::singleline(text))
    }

    /// A multi-line text field editing `text`, like egui's
    /// `ui.text_edit_multiline`. Same as [`Ui::text_area`] with no
    /// placeholder.
    #[track_caller]
    pub fn text_edit_multiline(&mut self, text: &mut String) -> Response {
        self.add(TextEdit::multiline(text))
    }
}

pub(crate) enum ButtonFocus {
    None,
    Passive,
    Active,
}

/// A clickable button. egui: `Button::new("Save")`; Iced: [`button`]`("Save")`.
#[must_use = "add the button with `ui.add(..)`"]
pub struct Button<'a, M> {
    text: Cow<'a, str>,
    accessibility_label: Option<Cow<'a, str>>,
    style: Style,
    enabled: bool,
    focus: ButtonFocus,
    on_press: Option<M>,
}

impl<'a, M> Button<'a, M> {
    /// A button showing `text`. Enabled and keyboard-focusable via Tab by
    /// default (passive registration so it does not steal initial focus from
    /// text inputs).
    pub fn new(text: impl Into<Cow<'a, str>>) -> Self {
        Self {
            text: text.into(),
            accessibility_label: None,
            style: Style::default(),
            enabled: true,
            focus: ButtonFocus::Passive,
            on_press: None,
        }
    }

    /// Overrides the name exposed to screen readers and automation without
    /// changing the visible caption. For example, use
    /// `Button::new("×").accessibility_label("Close tab")`.
    /// If omitted, the visible caption is used.
    pub fn accessibility_label(mut self, label: impl Into<Cow<'a, str>>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    /// Queues `msg` for `update` when the button is pressed (Iced's
    /// `on_press`).
    pub fn on_press(mut self, msg: M) -> Self {
        self.on_press = Some(msg);
        self
    }

    /// Like [`on_press`](Self::on_press), but `None` disables the button, as
    /// in Iced.
    pub fn on_press_maybe(mut self, msg: Option<M>) -> Self {
        self.enabled = msg.is_some();
        self.on_press = msg;
        self
    }

    /// Enables or disables the button. A disabled button is greyed out and
    /// never reports a click.
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Explicitly opts into pointer and keyboard focus, or disables focus.
    /// The default button participates in Tab navigation and preserves the
    /// current keyboard focus when clicked.
    pub fn focusable(mut self, focusable: bool) -> Self {
        self.focus = if focusable {
            ButtonFocus::Active
        } else {
            ButtonFocus::None
        };
        self
    }

    /// Sets the button's [`Style`] (background colour, padding, size...).
    pub fn style(mut self, style: Style) -> Self {
        self.style = style;
        self
    }
}

impl<M> Widget<M> for Button<'_, M> {
    #[track_caller]
    fn ui(self, ui: &mut Ui<'_, M>) -> Response {
        let clicked = ui.button_impl(&self.text, self.enabled, self.focus, self.style);
        if clicked {
            if let Some(msg) = self.on_press {
                ui.pending.push(msg);
            }
        }
        let response = Response::new(clicked, false).with_pointer(ui);
        if let (Some(label), Some(id)) = (self.accessibility_label, response.id()) {
            ui.set_access(id, AccessRole::Button, label.into_owned());
        }
        response
    }
}

/// A text label. egui: `Label::new("Hi")`; Iced: [`text`]`("Hi")`.
#[must_use = "add the label with `ui.add(..)`"]
pub struct Label<'a> {
    text: Cow<'a, str>,
    style: Style,
}

impl<'a> Label<'a> {
    /// A label showing `text`.
    pub fn new(text: impl Into<Cow<'a, str>>) -> Self {
        Self {
            text: text.into(),
            style: Style::default(),
        }
    }

    /// Sets the text size in logical pixels (Iced's `text(..).size(..)`).
    pub fn size(mut self, size: f32) -> Self {
        self.style = self.style.font_size(size);
        self
    }

    /// Sets the label's [`Style`].
    pub fn style(mut self, style: Style) -> Self {
        self.style = style;
        self
    }
}

impl<M> Widget<M> for Label<'_> {
    #[track_caller]
    fn ui(self, ui: &mut Ui<'_, M>) -> Response {
        ui.label_styled(&self.text, self.style);
        Response::default().with_pointer(ui)
    }
}

/// Either a value the widget edits in place (egui) or a copy it reports
/// changes to (Iced).
enum Bound<'a, T> {
    Mut(&'a mut T),
    Value(T),
}

impl<T> Bound<'_, T> {
    fn as_mut(&mut self) -> &mut T {
        match self {
            Bound::Mut(v) => v,
            Bound::Value(v) => v,
        }
    }
}

impl<T: Clone> Bound<'_, T> {
    fn get(&self) -> T {
        match self {
            Bound::Mut(v) => (*v).clone(),
            Bound::Value(v) => v.clone(),
        }
    }
}

/// A checkbox. egui: `Checkbox::new(&mut checked, "Agree")`; Iced:
/// [`checkbox`]`(checked).label("Agree").on_toggle(Msg::Agree)`.
#[must_use = "add the checkbox with `ui.add(..)`"]
pub struct Checkbox<'a, M> {
    value: Bound<'a, bool>,
    label: Cow<'a, str>,
    style: Style,
    on_toggle: Option<Box<dyn Fn(bool) -> M + 'a>>,
}

impl<'a, M> Checkbox<'a, M> {
    fn with(value: Bound<'a, bool>, label: impl Into<Cow<'a, str>>) -> Self {
        Self {
            value,
            label: label.into(),
            style: Style::default(),
            on_toggle: None,
        }
    }

    /// A checkbox that flips `checked` in place when clicked (egui argument
    /// order: value first, then label).
    pub fn new(checked: &'a mut bool, label: impl Into<Cow<'a, str>>) -> Self {
        Self::with(Bound::Mut(checked), label)
    }

    /// Sets the text next to the box.
    pub fn label(mut self, label: impl Into<Cow<'a, str>>) -> Self {
        self.label = label.into();
        self
    }

    /// Queues `f(new_state)` for `update` when the box is toggled.
    pub fn on_toggle(mut self, f: impl Fn(bool) -> M + 'a) -> Self {
        self.on_toggle = Some(Box::new(f));
        self
    }

    /// Sets the checkbox's [`Style`].
    pub fn style(mut self, style: Style) -> Self {
        self.style = style;
        self
    }
}

impl<M> Widget<M> for Checkbox<'_, M> {
    #[track_caller]
    fn ui(mut self, ui: &mut Ui<'_, M>) -> Response {
        let v = self.value.as_mut();
        let changed = ui.checkbox_styled(v, &self.label, self.style);
        if changed {
            if let Some(f) = &self.on_toggle {
                ui.pending.push(f(*v));
            }
        }
        Response::new(changed, changed).with_pointer(ui)
    }
}

/// A number a [`Slider`] can edit: the primitive integer and float types.
pub trait SliderNumber: Copy + PartialOrd {
    /// Converts to `f64` for interpolation.
    fn to_f64(self) -> f64;
    /// Converts back, rounding integers to the nearest value.
    fn from_f64(v: f64) -> Self;
}

macro_rules! slider_number {
    (float: $($t:ty),*; int: $($i:ty),*) => {
        $(impl SliderNumber for $t {
            fn to_f64(self) -> f64 { self as f64 }
            fn from_f64(v: f64) -> Self { v as $t }
        })*
        $(impl SliderNumber for $i {
            fn to_f64(self) -> f64 { self as f64 }
            fn from_f64(v: f64) -> Self { v.round() as $i }
        })*
    };
}
slider_number!(float: f32, f64; int: i8, i16, i32, i64, isize, u8, u16, u32, u64, usize);

/// A horizontal slider over a range. egui:
/// `Slider::new(&mut age, 0..=120).text("age")`; Iced:
/// [`slider`]`(0.0..=100.0, volume, Msg::Volume).step(1.0)`.
#[must_use = "add the slider with `ui.add(..)`"]
pub struct Slider<'a, T, M> {
    value: Bound<'a, T>,
    range: RangeInclusive<T>,
    step: Option<f64>,
    text: Option<Cow<'a, str>>,
    style: Style,
    on_change: Option<Box<dyn Fn(T) -> M + 'a>>,
}

impl<'a, T: SliderNumber, M> Slider<'a, T, M> {
    fn with(value: Bound<'a, T>, range: RangeInclusive<T>) -> Self {
        Self {
            value,
            range,
            step: None,
            text: None,
            style: Style::default(),
            on_change: None,
        }
    }

    /// A slider that edits `value` in place within `range`.
    pub fn new(value: &'a mut T, range: RangeInclusive<T>) -> Self {
        Self::with(Bound::Mut(value), range)
    }

    /// Snaps the value to multiples of `step` from the start of the range.
    /// Integer sliders always land on whole numbers.
    pub fn step(mut self, step: impl Into<f64>) -> Self {
        let s = step.into();
        self.step = (s.is_finite() && s > 0.0).then_some(s);
        self
    }

    /// Shows `text` to the right of the slider, like egui's `Slider::text`.
    pub fn text(mut self, text: impl Into<Cow<'a, str>>) -> Self {
        self.text = Some(text.into());
        self
    }

    /// Queues `f(new_value)` for `update` when the user moves the slider.
    pub fn on_change(mut self, f: impl Fn(T) -> M + 'a) -> Self {
        self.on_change = Some(Box::new(f));
        self
    }

    /// Sets the slider's [`Style`] (for example its width).
    pub fn style(mut self, style: Style) -> Self {
        self.style = style;
        self
    }

    fn fraction(&self, v: T) -> f64 {
        let (lo, hi) = (self.range.start().to_f64(), self.range.end().to_f64());
        if hi > lo && lo.is_finite() && hi.is_finite() && v.to_f64().is_finite() {
            let span = hi - lo;
            let fraction = if span.is_finite() {
                (v.to_f64() - lo) / span
            } else {
                (v.to_f64() / 2.0 - lo / 2.0) / (hi / 2.0 - lo / 2.0)
            };
            fraction.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    fn value_at(&self, frac: f64) -> T {
        let (&start, &end) = (self.range.start(), self.range.end());
        let (lo, hi) = (start.to_f64(), end.to_f64());
        if !lo.is_finite() || !hi.is_finite() || end < start {
            return self.value.get();
        }
        if frac == 0.0 {
            return start;
        }
        if frac == 1.0 && self.step.is_none() {
            return end;
        }
        let mixed = lo * (1.0 - frac) + hi * frac;
        let snapped = self
            .step
            .map_or(mixed, |step| lo + ((mixed - lo) / step).round() * step);
        let value = T::from_f64(snapped.clamp(lo, hi));
        // Float rounding can land outside the original integer bounds.
        if value < start {
            start
        } else if value > end {
            end
        } else {
            value
        }
    }
}

impl<T: SliderNumber, M> Widget<M> for Slider<'_, T, M> {
    #[track_caller]
    fn ui(mut self, ui: &mut Ui<'_, M>) -> Response {
        let old = self.value.get();
        let text = self.text.take();
        let style = std::mem::take(&mut self.style);
        let frac = self.fraction(old);
        let (moved, new_frac) = match &text {
            Some(t) => {
                let mut out = (false, frac);
                ui.row(Style::default().gap(8.0), |ui| {
                    out = ui.slider(frac, style);
                    ui.label(t);
                });
                out
            }
            None => ui.slider(frac, style),
        };
        let next = moved.then(|| self.value_at(new_frac)).filter(|&v| v != old);
        if let Some(v) = next {
            *self.value.as_mut() = v;
            if let Some(f) = &self.on_change {
                ui.pending.push(f(v));
            }
        }
        Response::new(false, next.is_some()).with_pointer(ui)
    }
}

/// A text field. egui: `TextEdit::singleline(&mut name).hint_text("Name")`;
/// Iced: [`text_input`]`("Name", &name).on_input(Msg::Name)`.
#[must_use = "add the text field with `ui.add(..)`"]
pub struct TextEdit<'a, M> {
    value: Bound<'a, String>,
    hint: Cow<'a, str>,
    multiline: bool,
    style: Style,
    on_input: Option<Box<dyn Fn(String) -> M + 'a>>,
    on_submit: Option<M>,
}

impl<'a, M> TextEdit<'a, M> {
    fn with(value: Bound<'a, String>, multiline: bool) -> Self {
        Self {
            value,
            hint: Cow::Borrowed(""),
            multiline,
            style: Style::default(),
            on_input: None,
            on_submit: None,
        }
    }

    /// A one-line field editing `text` in place.
    pub fn singleline(text: &'a mut String) -> Self {
        Self::with(Bound::Mut(text), false)
    }

    /// A multi-line field editing `text` in place.
    pub fn multiline(text: &'a mut String) -> Self {
        Self::with(Bound::Mut(text), true)
    }

    /// Grey text shown while the field is empty (Iced calls it the
    /// placeholder).
    pub fn hint_text(mut self, hint: impl Into<Cow<'a, str>>) -> Self {
        self.hint = hint.into();
        self
    }

    /// Queues `f(new_text)` for `update` on every edit.
    pub fn on_input(mut self, f: impl Fn(String) -> M + 'a) -> Self {
        self.on_input = Some(Box::new(f));
        self
    }

    /// Queues `msg` for `update` when Enter is pressed while this single-line
    /// field has keyboard focus.
    pub fn on_submit(mut self, msg: M) -> Self {
        self.on_submit = Some(msg);
        self
    }

    /// Sets the field's [`Style`].
    pub fn style(mut self, style: Style) -> Self {
        self.style = style;
        self
    }
}

impl<M> Widget<M> for TextEdit<'_, M> {
    #[track_caller]
    fn ui(mut self, ui: &mut Ui<'_, M>) -> Response {
        let buf = self.value.as_mut();
        let changed = if self.multiline {
            ui.text_area(buf, &self.hint, self.style)
        } else {
            ui.text_input(buf, &self.hint, self.style)
        };
        if changed {
            if let Some(f) = &self.on_input {
                ui.pending.push(f(buf.clone()));
            }
        }
        let submitted = !self.multiline && ui.last_submitted();
        if submitted {
            if let Some(msg) = self.on_submit {
                ui.pending.push(msg);
            }
        }
        let mut resp = Response::new(false, changed).with_pointer(ui);
        resp.submitted = submitted;
        resp
    }
}

/// Iced's `button`: a [`Button`] showing `text`.
pub fn button<'a, M>(text: impl Into<Cow<'a, str>>) -> Button<'a, M> {
    Button::new(text)
}

/// Iced's `text`: a [`Label`] showing anything that implements `Display`.
pub fn text<'a>(content: impl std::fmt::Display) -> Label<'a> {
    Label::new(content.to_string())
}

/// Iced's `checkbox`: shows `is_checked`; add `.label(..)` and
/// `.on_toggle(..)`. The value you pass is not changed in place.
pub fn checkbox<'a, M>(is_checked: bool) -> Checkbox<'a, M> {
    Checkbox::with(Bound::Value(is_checked), "")
}

/// Iced's `slider`: shows `value` within `range` and queues `on_change(new)`
/// when the user moves it.
pub fn slider<'a, T: SliderNumber, M>(
    range: RangeInclusive<T>,
    value: T,
    on_change: impl Fn(T) -> M + 'a,
) -> Slider<'a, T, M> {
    Slider::with(Bound::Value(value), range).on_change(on_change)
}

/// Iced's `text_input`: shows `value` (or `placeholder` while empty); add
/// `.on_input(Msg::Changed)` to receive edits.
pub fn text_input<'a, M>(placeholder: &'a str, value: &str) -> TextEdit<'a, M> {
    TextEdit::with(Bound::Value(value.to_owned()), false).hint_text(placeholder)
}

/// Output returned by [`ScrollArea::show`], combining your closure's return
/// value with the scroll area's current [`ScrollAreaState`].
#[derive(Debug, Clone, Copy)]
pub struct ScrollAreaOutput<R> {
    /// Value returned by the inner closure.
    pub inner: R,
    /// Current scroll offset and measured viewport/content sizes.
    pub state: ScrollAreaState,
}

/// An auto-persisted smooth scrollable container, modeled after
/// `egui::ScrollArea`.
///
/// By default it fills the remaining space along its parent's main axis
/// without pushing sibling bars or panels off-screen. Inside a content-sized
/// container (such as a `window` or `collapsing` section), call
/// [`max_height`](Self::max_height) or [`max_width`](Self::max_width).
///
/// ```
/// # use irui_frontends::{ui::Ui, widget::ScrollArea};
/// # fn view(ui: &mut Ui<'_, ()>) {
/// ScrollArea::vertical().show(ui, |ui| {
///     for i in 0..50 {
///         ui.label(format!("Row {i}"));
///     }
/// });
/// # }
/// ```
#[must_use = "call `.show(ui, |ui| ...)` to render the scroll area"]
pub struct ScrollArea {
    enable_x: bool,
    enable_y: bool,
    id_salt: Option<u64>,
    max_width: Option<f32>,
    max_height: Option<f32>,
    style: Style,
}

impl ScrollArea {
    /// A vertically scrollable container (column layout by default).
    pub fn vertical() -> Self {
        Self {
            enable_x: false,
            enable_y: true,
            id_salt: None,
            max_width: None,
            max_height: None,
            style: Style::default(),
        }
    }

    /// A horizontally scrollable container (row layout by default).
    pub fn horizontal() -> Self {
        Self {
            enable_x: true,
            enable_y: false,
            id_salt: None,
            max_width: None,
            max_height: None,
            style: Style::default().row(),
        }
    }

    /// A container scrollable along both axes.
    pub fn both() -> Self {
        Self {
            enable_x: true,
            enable_y: true,
            id_salt: None,
            max_width: None,
            max_height: None,
            style: Style::default(),
        }
    }

    /// Disambiguates this scroll area's persisted state when built in a loop
    /// or conditional branch.
    pub fn id_salt(mut self, salt: impl Hash) -> Self {
        let mut h = FastHasher::default();
        salt.hash(&mut h);
        self.id_salt = Some(h.finish());
        self
    }

    /// Bounds the scroll area's height in logical pixels.
    pub fn max_height(mut self, height: f32) -> Self {
        self.max_height = Some(height.max(0.0));
        self
    }

    /// Bounds the scroll area's width in logical pixels.
    pub fn max_width(mut self, width: f32) -> Self {
        self.max_width = Some(width.max(0.0));
        self
    }

    /// Sets inner layout and surface styling (padding, gap, direction, bg).
    pub fn style(mut self, style: Style) -> Self {
        self.style = style;
        self
    }

    fn resolve_style<M>(&self, ui: &Ui<'_, M>) -> Style {
        let mut s = self.style.clone();
        if let Some(h) = self.max_height {
            s = s.height(h);
        }
        if let Some(w) = self.max_width {
            s = s.width(w);
        }
        let parent_dir = ui.parent_direction();
        let needs_fill = match parent_dir {
            Direction::Column => self.enable_y && s.height.is_none(),
            Direction::Row => (self.enable_x || self.enable_y) && s.width.is_none(),
        };
        if needs_fill {
            s = ui.fill_style(s);
        }
        s
    }

    /// Renders the scroll area, automatically persisting its scroll position
    /// between frames keyed by widget identity.
    #[track_caller]
    pub fn show<M, R>(
        self,
        ui: &mut Ui<'_, M>,
        f: impl FnOnce(&mut Ui<'_, M>) -> R,
    ) -> ScrollAreaOutput<R> {
        if let Some(salt) = self.id_salt {
            ui.key(salt);
        }
        let id = ui.node_id_peek(Kind::Container);
        let mut state = ui.ext.scroll_areas.get(&id).copied().unwrap_or_default();
        let style = self.resolve_style(ui);
        let inner = ui.scroll_area_impl(&mut state, style, self.enable_x, self.enable_y, f);
        ui.ext.scroll_areas.insert(id, state);
        ScrollAreaOutput { inner, state }
    }

    /// Renders the scroll area using caller-owned [`ScrollAreaState`] (for
    /// programmatic scrolling such as `state.scroll_to_top()`).
    #[track_caller]
    pub fn show_with_state<M, R>(
        self,
        ui: &mut Ui<'_, M>,
        state: &mut ScrollAreaState,
        f: impl FnOnce(&mut Ui<'_, M>) -> R,
    ) -> R {
        if let Some(salt) = self.id_salt {
            ui.key(salt);
        }
        let style = self.resolve_style(ui);
        ui.scroll_area_impl(state, style, self.enable_x, self.enable_y, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effect::Task;
    use crate::ui::{FrameInput, Program, TestHarness};
    use irui_core::core::{Point, Size};

    #[derive(Default)]
    struct Egui {
        name: String,
        age: u32,
        agree: bool,
        clicks: u32,
    }
    struct EguiApp;
    impl Program for EguiApp {
        type Model = Egui;
        type Msg = ();
        fn update(_: &mut Egui, _: ()) -> Task<()> {
            Task::none()
        }
        fn view(m: &mut Egui, ui: &mut Ui<'_, ()>) {
            ui.heading("Hello");
            ui.horizontal(|ui| {
                ui.label("Your name: ");
                ui.text_edit_singleline(&mut m.name);
            });
            ui.add(
                Slider::new(&mut m.age, 0..=120)
                    .text("age")
                    .style(Style::default().width(120.0)),
            );
            ui.add(Checkbox::new(&mut m.agree, "Agree"));
            if ui.add(Button::new("Increment")).clicked() {
                m.clicks += 1;
            }
            ui.add_space(4.0);
            ui.add(Label::new(format!("age {}", m.age)));
        }
    }

    #[test]
    fn slider_values_stay_inside_large_integer_bounds() {
        let min = (1_u64 << 53) + 1;
        let max = min + 2;
        let mut value = min;
        let slider = Slider::<_, ()>::new(&mut value, min..=max);
        assert_eq!(slider.value_at(0.0), min);
        assert_eq!(slider.value_at(1.0), max);
        for frac in [0.05, 0.5, 0.95] {
            assert!((min..=max).contains(&slider.value_at(frac)));
        }
    }

    #[test]
    fn egui_shapes_edit_in_place() {
        let mut h = TestHarness::<EguiApp>::new(
            Egui {
                age: 42,
                ..Default::default()
            },
            Size::new(400.0, 300.0),
        );
        h.frame(&FrameInput::default());
        assert!(h.texts().iter().any(|t| t == "Hello"));
        assert!(h.click_text("Increment"));
        h.frame(&FrameInput::default());
        assert_eq!(h.app.model.clicks, 1);
        assert!(h.click_text("Agree"));
        assert!(h.app.model.agree);
        let field = h.find_all_access(AccessRole::TextInput)[0].id;
        assert!(h.click_access(field));
        h.type_text("Ann");
        assert_eq!(h.app.model.name, "Ann");
        // Drag across the slider: the far right end is 120.
        let r = h.find_all_access(AccessRole::Slider)[0].rect;
        h.drag(
            Point::new(r.x + 1.0, r.y + r.h / 2.0),
            Point::new(r.x + r.w, r.y + r.h / 2.0),
        );
        assert_eq!(h.app.model.age, 120);
    }

    #[derive(Clone, Debug, PartialEq)]
    enum Msg {
        Inc,
        Volume(f32),
        Name(String),
        Agree(bool),
    }
    #[derive(Default)]
    struct Iced {
        count: i32,
        volume: f32,
        name: String,
        agree: bool,
        log: Vec<Msg>,
    }
    struct IcedApp;
    impl Program for IcedApp {
        type Model = Iced;
        type Msg = Msg;
        fn update(m: &mut Iced, msg: Msg) -> Task<Msg> {
            m.log.push(msg.clone());
            match msg {
                Msg::Inc => m.count += 1,
                Msg::Volume(v) => m.volume = v,
                Msg::Name(n) => m.name = n,
                Msg::Agree(a) => m.agree = a,
            }
            Task::none()
        }
        fn view(m: &mut Iced, ui: &mut Ui<'_, Msg>) {
            let m = &*m;
            ui.add(text(m.count).size(24.0));
            ui.add(button("+").on_press(Msg::Inc));
            ui.add(button("disabled").on_press_maybe(None));
            ui.add(checkbox(m.agree).label("Agree").on_toggle(Msg::Agree));
            ui.add(text_input("Your name", &m.name).on_input(Msg::Name));
            ui.add(
                slider(0.0..=100.0, m.volume, Msg::Volume)
                    .step(10.0)
                    .style(Style::default().width(100.0)),
            );
        }
    }

    #[test]
    fn iced_shapes_send_messages() {
        let mut h = TestHarness::<IcedApp>::new(Iced::default(), Size::new(400.0, 300.0));
        h.frame(&FrameInput::default());
        assert!(h.click_text("+"));
        assert_eq!(h.app.model.count, 1);
        assert!(h.texts().iter().any(|t| t == "1"));
        assert!(h.click_text("disabled"));
        assert_eq!(h.app.model.log, vec![Msg::Inc]);
        assert!(h.click_text("Agree"));
        assert!(h.app.model.agree);
        let field = h.find_all_access(AccessRole::TextInput)[0].id;
        assert!(h.click_access(field));
        h.type_text("Bo");
        assert_eq!(h.app.model.name, "Bo");
        let r = h.find_all_access(AccessRole::Slider)[0].rect;
        h.drag(
            Point::new(r.x, r.y + r.h / 2.0),
            Point::new(r.x + r.w * 0.52, r.y + r.h / 2.0),
        );
        assert_eq!(h.app.model.volume, 50.0);
    }

    #[test]
    fn button_accessibility_label_changes_without_repaint() {
        use crate::extend::{Immediate, ImmediateApp, NoMsg};

        struct NamedButton(Option<&'static str>, usize);
        impl ImmediateApp for NamedButton {
            fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
                let mut button = Button::new("×");
                if let Some(label) = self.0 {
                    button = button.accessibility_label(label);
                }
                if ui.add(button).clicked() {
                    self.1 += 1;
                }
                ui.add(Button::new("Cancel"));
            }
        }

        let mut h = TestHarness::<Immediate<NamedButton>>::new(
            NamedButton(Some("Close tab"), 0),
            Size::new(240.0, 100.0),
        );
        h.frame(&FrameInput::default());
        let id = h.find_access(AccessRole::Button, "Close tab").unwrap().id;
        assert!(h.find_access(AccessRole::Button, "Cancel").is_some());
        assert_eq!(h.texts(), ["×", "Cancel"]);
        #[cfg(feature = "accesskit")]
        {
            let kit = crate::extend::build_accesskit_tree_update(&h.app);
            let node = &kit.nodes.iter().find(|(key, _)| key.0 == id).unwrap().1;
            assert_eq!(node.label(), Some("Close tab"));
        }

        h.app.model.0 = Some("Close panel");
        assert!(h.app.frame(&FrameInput::default()).skipped);
        assert!(h.find_access(AccessRole::Button, "Close tab").is_none());
        assert_eq!(
            h.find_access(AccessRole::Button, "Close panel").unwrap().id,
            id
        );
        assert!(h.click_role(AccessRole::Button, "Close panel"));
        assert_eq!(h.app.model.1, 1);

        h.app.model.0 = None;
        h.frame(&FrameInput::default());
        assert!(h.find_access(AccessRole::Button, "Close panel").is_none());
        assert_eq!(h.find_access(AccessRole::Button, "×").unwrap().id, id);
        assert_eq!(h.texts(), ["×", "Cancel"]);
    }

    #[test]
    fn response_union() {
        let r = Response::new(true, false) | Response::new(false, true);
        assert!(r.clicked() && r.changed());
    }

    #[test]
    fn as_ref_str_and_response_hover_focus_tooltip_context_menu() {
        #[derive(Default)]
        struct State {
            first: String,
            second: String,
            tab: usize,
            checked: bool,
            hovered_btn: bool,
            has_rect: bool,
            first_focus: (bool, bool, bool),
            action_count: u32,
        }
        struct AppProg;
        impl Program for AppProg {
            type Model = State;
            type Msg = ();
            fn update(_: &mut State, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(m: &mut State, ui: &mut Ui<'_, ()>) {
                ui.column(Style::default().padding_all(12.0).gap(8.0), |ui| {
                    ui.heading(format!("Header {}", m.action_count));
                    ui.label(format!("Actions: {}", m.action_count));
                    let tabs = vec!["One".to_owned(), "Two".to_owned()];
                    ui.tabs(&mut m.tab, &tabs);
                    ui.checkbox(&mut m.checked, format!("Check {}", m.tab));
                    let r1 = ui.add(TextEdit::singleline(&mut m.first).hint_text("First"));
                    m.first_focus = (r1.has_focus(), r1.gained_focus(), r1.lost_focus());
                    let _r2 = ui.add(TextEdit::singleline(&mut m.second).hint_text("Second"));
                    let btn = ui
                        .add(Button::new("Inspect"))
                        .on_hover_text(ui, "Hover tip")
                        .context_menu(ui, |ui| {
                            if ui.menu_item("Run Action") {
                                m.action_count += 1;
                            }
                        });
                    m.hovered_btn = btn.hovered();
                    m.has_rect = btn.rect(ui).is_some();
                });
            }
        }

        let mut h = TestHarness::<AppProg>::new(State::default(), Size::new(400.0, 320.0));
        assert!(h.texts().iter().any(|t| t == "Header 0"));
        assert!(h.texts().iter().any(|t| t == "Actions: 0"));

        // Focus transition: First input gained focus on initial frame, then loses it on Tab.
        let inputs = h.find_all_access(AccessRole::TextInput);
        assert_eq!(inputs.len(), 2);
        assert!(h.app.model.first_focus.0);
        h.frame(&FrameInput {
            key: Some(irui_core::core::KeyAction::Tab),
            ..Default::default()
        });
        assert!(!h.app.model.first_focus.0);
        assert!(
            h.app.model.first_focus.2,
            "first input should report lost_focus"
        );
        h.frame(&FrameInput {
            key: Some(irui_core::core::KeyAction::BackTab),
            ..Default::default()
        });
        assert!(h.app.model.first_focus.0);
        assert!(
            h.app.model.first_focus.1,
            "first input should report gained_focus"
        );

        // Hover + tooltip + rect query.
        let btn_rect = h.app.find_rect("Inspect").unwrap();
        let btn_center = Point::new(btn_rect.x + btn_rect.w * 0.5, btn_rect.y + btn_rect.h * 0.5);
        h.frame(&FrameInput {
            mouse: Some(btn_center),
            ..Default::default()
        });
        assert!(h.app.model.hovered_btn);
        assert!(h.app.model.has_rect);
        assert!(h.texts().iter().any(|t| t == "Hover tip"));

        // Right-click opens context menu and stays open across pointer moves.
        assert!(h.right_click_text("Inspect"));
        assert!(h.texts().iter().any(|t| t == "Run Action"));
        h.frame(&FrameInput {
            mouse: Some(Point::new(350.0, 280.0)),
            ..Default::default()
        });
        assert!(h.texts().iter().any(|t| t == "Run Action"));

        // Clicking menu_item runs action and closes context menu.
        assert!(h.click_text("Run Action"));
        assert_eq!(h.app.model.action_count, 1);
        assert!(!h.texts().iter().any(|t| t == "Run Action"));

        // Re-open and close with Escape.
        assert!(h.right_click_text("Inspect"));
        assert!(h.texts().iter().any(|t| t == "Run Action"));
        h.frame(&FrameInput {
            key: Some(irui_core::core::KeyAction::Escape),
            ..Default::default()
        });
        assert!(!h.texts().iter().any(|t| t == "Run Action"));

        // Re-open and close by clicking outside.
        assert!(h.right_click_text("Inspect"));
        assert!(h.texts().iter().any(|t| t == "Run Action"));
        h.click_at(Point::new(390.0, 310.0));
        assert!(!h.texts().iter().any(|t| t == "Run Action"));
    }

    #[test]
    fn scroll_area_builder_auto_persists_stays_bounded_and_scrolls_2d() {
        #[derive(Default)]
        struct State {
            v_state: ScrollAreaState,
            h_state: ScrollAreaState,
        }
        struct ScrollProg;
        impl Program for ScrollProg {
            type Model = State;
            type Msg = ();
            fn update(_: &mut State, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(m: &mut State, ui: &mut Ui<'_, ()>) {
                ui.fill_column(|ui| {
                    ui.label("Top Bar");
                    let out = ScrollArea::vertical().show(ui, |ui| {
                        for i in 0..30 {
                            ui.label(format!("Item {i}"));
                        }
                    });
                    m.v_state = out.state;
                    let hout = ScrollArea::horizontal().max_height(48.0).show(ui, |ui| {
                        for i in 0..12 {
                            ui.spacer(Style::default().size(60.0, 20.0));
                            ui.label(format!("Col {i}"));
                        }
                    });
                    m.h_state = hout.state;
                    ui.label("Bottom Bar");
                });
            }
        }

        let mut h = TestHarness::<ScrollProg>::new(State::default(), Size::new(300.0, 260.0));
        // Settle frame so measured viewport/content sizes are reported back.
        h.frame(&FrameInput::default());
        let footer = h.app.find_rect("Bottom Bar").expect("footer present");
        assert!(
            footer.bottom() <= 260.5,
            "footer must stay inside viewport, got {footer:?}"
        );
        assert!(
            h.app.model.v_state.content_size.h > h.app.model.v_state.viewport_size.h,
            "vertical scroll area should overflow its bounded viewport: {:?}",
            h.app.model.v_state
        );
        assert!(
            h.app.model.h_state.content_size.w > h.app.model.h_state.viewport_size.w,
            "horizontal scroll area should overflow horizontally: {:?}",
            h.app.model.h_state
        );

        // Wheel scroll vertically and verify auto-persisted offset survives next idle frame.
        h.frame(&FrameInput {
            mouse: Some(Point::new(100.0, 80.0)),
            scroll_y: 80.0,
            ..Default::default()
        });
        assert!(h.app.model.v_state.offset_y > 0.0);
        let saved_y = h.app.model.v_state.offset_y;
        h.frame(&FrameInput::default());
        assert_eq!(h.app.model.v_state.offset_y, saved_y);

        // Drag the horizontal scrollbar track (near the bottom of the horizontal scroll area).
        let h_area_top = footer.y - 48.0;
        let hbar_y = footer.y - 4.0;
        assert!(hbar_y > h_area_top);
        h.drag(Point::new(20.0, hbar_y), Point::new(220.0, hbar_y));
        assert!(
            h.app.model.h_state.offset_x > 0.0,
            "dragging horizontal scrollbar should scroll horizontally"
        );

        // Steady idle frame hits the skip gate.
        h.frame(&FrameInput::default());
        let idle = h.frame(&FrameInput::default());
        assert!(idle.skipped);
    }
}
