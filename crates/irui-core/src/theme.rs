//! Light and dark themes built from design tokens.
//!
//! A [`Theme`] is a flat set of named colors and metrics ("design tokens")
//! that widgets read instead of hard-coded values. [`Theme::dark`] keeps the
//! colors IRUI has always drawn with, except two that failed contrast checks
//! (the accent and the input outline); [`Theme::light`] is its light
//! counterpart. Both pass WCAG AA contrast for body text, muted text and
//! text on the accent color (see the tests).
//!
//! [`Theme::resolve`] fills in the parts of a [`Style`] the caller left
//! unset, so a style that sets its own colors always wins over the theme.
//! The `Ui` in `irui-frontends` calls it for every widget it creates.
//!
//! ```
//! use irui_core::theme::Theme;
//! use irui_core::tree::Kind;
//! use irui_core::geom::{Color, Style};
//!
//! let light = Theme::light();
//! // An unstyled label takes the theme's text color...
//! assert_eq!(light.resolve(Kind::Label, Style::default()).fg, light.text);
//! // ...but a color the caller chose is kept.
//! let red = Color::rgb(200, 0, 0);
//! assert_eq!(light.resolve(Kind::Label, Style::default().fg(red)).fg, red);
//! ```

use crate::geom::{Color, Style};
use crate::tree::Kind;

/// Which family a [`Theme`] belongs to. Widgets use it for the few choices
/// that a color token alone can't express, such as which way to shade hover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    /// Light text on dark surfaces.
    #[default]
    Dark,
    /// Dark text on light surfaces.
    Light,
}

/// Optional per-interaction style overrides for a widget.
///
/// Precedence in [`Self::resolve`] is: `disabled` > `pressed` > `hover` >
/// `focused` > `normal`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WidgetStateStyle {
    /// Resting style.
    pub normal: Style,
    /// Override used when hovered.
    pub hover: Option<Style>,
    /// Override used when pressed / active.
    pub pressed: Option<Style>,
    /// Override used when keyboard-focused.
    pub focused: Option<Style>,
    /// Override used when disabled.
    pub disabled: Option<Style>,
}

impl WidgetStateStyle {
    /// Create a state style set with `normal` and no overrides.
    pub const fn new(normal: Style) -> Self {
        Self {
            normal,
            hover: None,
            pressed: None,
            focused: None,
            disabled: None,
        }
    }

    /// Resolve the active [`Style`] for the given interaction flags.
    pub fn resolve(&self, hovered: bool, pressed: bool, focused: bool, disabled: bool) -> &Style {
        if disabled {
            if let Some(ref s) = self.disabled {
                return s;
            }
        }
        if pressed {
            if let Some(ref s) = self.pressed {
                return s;
            }
        }
        if hovered {
            if let Some(ref s) = self.hover {
                return s;
            }
        }
        if focused {
            if let Some(ref s) = self.focused {
                return s;
            }
        }
        &self.normal
    }
}

/// Responsive width class derived from the logical viewport width.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Breakpoint {
    /// Phone / narrow pane (`< 600` logical pixels).
    Compact,
    /// Tablet / split pane (`600..960`).
    Medium,
    /// Standard desktop window (`960..1440`).
    Expanded,
    /// Wide desktop / ultrawide (`>= 1440`).
    Large,
}

impl Breakpoint {
    /// Classify a logical viewport `width` into a responsive breakpoint.
    /// NaN widths use the compact breakpoint.
    pub const fn from_width(width: f32) -> Self {
        if width.is_nan() || width < 600.0 {
            Self::Compact
        } else if width < 960.0 {
            Self::Medium
        } else if width < 1440.0 {
            Self::Expanded
        } else {
            Self::Large
        }
    }
}

/// Spacing density preset for compact toolbars vs touch-friendly layouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Density {
    /// Tighter spacing and padding (`0.75x`).
    Compact,
    /// Default spacing (`1.0x`).
    #[default]
    Regular,
    /// Roomier touch-friendly spacing (`1.25x`).
    Comfortable,
}

impl Density {
    /// Multiplier applied to spacing tokens.
    pub const fn factor(self) -> f32 {
        match self {
            Self::Compact => 0.75,
            Self::Regular => 1.0,
            Self::Comfortable => 1.25,
        }
    }
}

/// Hardware safe-area insets (notches, rounded corners, home indicators).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SafeAreaInsets {
    /// Top inset in logical pixels.
    pub top: f32,
    /// Right inset in logical pixels.
    pub right: f32,
    /// Bottom inset in logical pixels.
    pub bottom: f32,
    /// Left inset in logical pixels.
    pub left: f32,
}

impl SafeAreaInsets {
    /// No insets on any edge.
    pub const ZERO: Self = Self {
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
        left: 0.0,
    };

    /// Convert to layout [`Edges`](crate::geom::Edges).
    pub const fn to_edges(self) -> crate::geom::Edges {
        crate::geom::Edges {
            top: self.top,
            right: self.right,
            bottom: self.bottom,
            left: self.left,
        }
    }
}

/// Interaction colors for a widget derived from a base color and a [`Theme`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateColors {
    /// Resting color.
    pub normal: Color,
    /// Hovered color.
    pub hover: Color,
    /// Pressed or active color.
    pub pressed: Color,
    /// Disabled color.
    pub disabled: Color,
}

/// Design tokens for colors, corner radii, spacing and type sizes.
///
/// Every field is public so an app can start from [`Theme::dark`] or
/// [`Theme::light`] and change only its brand color:
///
/// ```
/// use irui_core::theme::Theme;
/// use irui_core::geom::Color;
/// let brand = Theme { accent: Color::rgb(0x7c, 0x3a, 0xed), ..Theme::light() };
/// assert_eq!(brand.background, Theme::light().background);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    /// Light or dark family.
    pub mode: ThemeMode,
    /// Window background, behind everything.
    pub background: Color,
    /// Panels, windows and cards that sit on the background.
    pub surface: Color,
    /// Popups, menus and tooltips that float above surfaces.
    pub surface_raised: Color,
    /// Text fields and other inputs.
    pub field: Color,
    /// Unchecked checkbox and radio fill.
    pub control: Color,
    /// Hairlines, separators and panel outlines.
    pub border: Color,
    /// Input outlines and other borders that must be seen at a glance.
    pub border_strong: Color,
    /// Body text.
    pub text: Color,
    /// Secondary text: placeholders, hints and captions.
    pub text_muted: Color,
    /// Primary action color: buttons, selection, slider fill.
    pub accent: Color,
    /// Text and icons drawn on top of `accent`.
    pub on_accent: Color,
    /// Unfilled part of sliders, progress bars and switches.
    pub track: Color,
    /// Keyboard focus outline.
    pub focus: Color,
    /// Color that disabled widgets fade toward.
    pub disabled: Color,
    /// Destructive actions and errors. Usable as a button fill: `on_accent`
    /// text on it passes WCAG AA.
    pub danger: Color,
    /// Success states.
    pub success: Color,
    /// Warnings.
    pub warning: Color,
    /// Dimming layer behind modal dialogs.
    pub scrim: Color,
    /// Small corner radius: checkboxes, tags.
    pub radius_sm: f32,
    /// Default corner radius: buttons, inputs.
    pub radius_md: f32,
    /// Large corner radius: windows, cards, popups.
    pub radius_lg: f32,
    /// Tight gap between related items.
    pub space_sm: f32,
    /// Default gap and padding.
    pub space_md: f32,
    /// Gap between groups.
    pub space_lg: f32,
    /// Captions and tooltips.
    pub font_size_sm: f32,
    /// Body text.
    pub font_size: f32,
    /// Window and section titles.
    pub font_size_lg: f32,
}

impl Default for Theme {
    fn default() -> Self {
        Self::dark()
    }
}

impl Theme {
    /// Content hash covering every theme token (for compact memo keying).
    #[doc(hidden)]
    pub fn hash(&self) -> u64 {
        let mut h = crate::core::mix_u64(0x9e37_79b9_7f4a_7c15, self.mode as u64);
        for c in [
            self.background,
            self.surface,
            self.surface_raised,
            self.field,
            self.control,
            self.border,
            self.border_strong,
            self.text,
            self.text_muted,
            self.accent,
            self.on_accent,
            self.track,
            self.focus,
            self.disabled,
            self.danger,
            self.success,
            self.warning,
            self.scrim,
        ] {
            h = crate::core::mix_u64(h, c.to_argb() as u64);
        }
        for v in [
            self.radius_sm,
            self.radius_md,
            self.radius_lg,
            self.space_sm,
            self.space_md,
            self.space_lg,
            self.font_size_sm,
            self.font_size,
            self.font_size_lg,
        ] {
            let bits = if v == 0.0 { 0 } else { v.to_bits() };
            h = crate::core::mix_u64(h, bits as u64);
        }
        h
    }

    /// The dark theme, and the default. Its colors match what IRUI drew
    /// before themes existed, apart from a darker accent and a brighter
    /// input outline that now pass WCAG AA.
    pub const fn dark() -> Self {
        Self {
            mode: ThemeMode::Dark,
            background: Color::from_hex(0x14141a),
            surface: Color::from_hex(0x1e1e28),
            surface_raised: Color::from_hex(0x2a2a36),
            field: Color::from_hex(0x1b1b22),
            control: Color::from_hex(0x2a2a33),
            border: Color::from_hex(0x3c3c48),
            // Was 0x55555f, which is only 2.3:1 against the field (WCAG
            // 1.4.11 asks for 3:1).
            border_strong: Color::from_hex(0x6b6b76),
            text: Color::from_hex(0xe6e6eb),
            text_muted: Color::from_hex(0x8a8a95),
            // Was 0x2e8bff, which gives white button text only 3.4:1.
            accent: Color::from_hex(0x1f6feb),
            on_accent: Color::WHITE,
            track: Color::from_hex(0x3c3c48),
            focus: Color::from_hex(0xffe080),
            disabled: Color::from_hex(0x4a4a4a),
            danger: Color::from_hex(0xdc3545),
            success: Color::from_hex(0x4cc38a),
            warning: Color::from_hex(0xf5b94a),
            scrim: Color::rgba(0, 0, 0, 140),
            radius_sm: 4.0,
            radius_md: 6.0,
            radius_lg: 8.0,
            space_sm: 4.0,
            space_md: 8.0,
            space_lg: 16.0,
            font_size_sm: 12.0,
            font_size: 14.0,
            font_size_lg: 16.0,
        }
    }

    /// The light theme: the same tokens tuned for dark text on light
    /// surfaces.
    pub const fn light() -> Self {
        Self {
            mode: ThemeMode::Light,
            background: Color::from_hex(0xf4f5f7),
            surface: Color::from_hex(0xffffff),
            surface_raised: Color::from_hex(0xffffff),
            field: Color::from_hex(0xffffff),
            control: Color::from_hex(0xffffff),
            border: Color::from_hex(0xd9dce1),
            border_strong: Color::from_hex(0x868d98),
            text: Color::from_hex(0x1d2026),
            text_muted: Color::from_hex(0x5c636e),
            accent: Color::from_hex(0x1f6feb),
            on_accent: Color::WHITE,
            track: Color::from_hex(0xd0d4da),
            focus: Color::from_hex(0xb35f00),
            disabled: Color::from_hex(0xc8ccd2),
            danger: Color::from_hex(0xc62828),
            success: Color::from_hex(0x1b7f4c),
            warning: Color::from_hex(0x9a5b00),
            scrim: Color::rgba(15, 18, 24, 110),
            ..Self::dark()
        }
    }

    /// The theme for `mode`.
    pub const fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Dark => Self::dark(),
            ThemeMode::Light => Self::light(),
        }
    }

    /// Build a theme seeded from a brand `accent` color and `mode`.
    ///
    /// Surfaces receive a subtle tint from `accent`, `on_accent` is chosen to
    /// maximize contrast against `accent`, and `focus` is derived from `accent`
    /// while falling back to the base mode's focus color if contrast against
    /// `background` would drop below 3:1.
    pub fn from_seed(accent: Color, mode: ThemeMode) -> Self {
        let mut t = Self::for_mode(mode);
        let tint = match mode {
            ThemeMode::Dark => 0.04,
            ThemeMode::Light => 0.02,
        };
        t.background = t.background.lerp(accent, tint);
        t.surface = t.surface.lerp(accent, tint * 0.75);
        t.surface_raised = t.surface_raised.lerp(accent, tint);
        t.accent = accent;
        let dark_ink = Color::from_hex(0x111318);
        t.on_accent = if contrast_ratio(Color::WHITE, accent) >= contrast_ratio(dark_ink, accent) {
            Color::WHITE
        } else {
            dark_ink
        };
        let seeded_focus = match mode {
            ThemeMode::Dark => accent.lerp(Color::WHITE, 0.35),
            ThemeMode::Light => accent.lerp(Color::BLACK, 0.25),
        };
        t.focus = if contrast_ratio(seeded_focus, t.background) >= 3.0 {
            seeded_focus
        } else {
            Self::for_mode(mode).focus
        };
        t
    }

    /// True for [`ThemeMode::Dark`].
    pub fn is_dark(&self) -> bool {
        self.mode == ThemeMode::Dark
    }

    /// Return a copy of this theme with spacing tokens scaled by `density`.
    pub fn with_density(&self, density: Density) -> Self {
        let f = density.factor();
        Self {
            space_sm: self.space_sm * f,
            space_md: self.space_md * f,
            space_lg: self.space_lg * f,
            ..*self
        }
    }

    /// The same theme in the other mode, keeping a custom accent, text on
    /// accent, corner radii, spacing and font sizes. Colours that differ
    /// between light and dark take the new mode's values.
    /// Handy for a light/dark toggle.
    pub fn toggled(&self) -> Self {
        let mode = match self.mode {
            ThemeMode::Dark => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::Dark,
        };
        let from = Self::for_mode(self.mode);
        let mut next = Self::for_mode(mode);
        macro_rules! keep {
            ($($token:ident),*) => {
                $(if self.$token != from.$token {
                    next.$token = self.$token;
                })*
            };
        }
        keep!(accent, on_accent, radius_sm, radius_md, radius_lg);
        keep!(
            space_sm,
            space_md,
            space_lg,
            font_size_sm,
            font_size,
            font_size_lg
        );
        next
    }

    /// Hover shade of `c`: lighter on dark themes, darker on light ones.
    pub fn hover(&self, c: Color) -> Color {
        match self.mode {
            ThemeMode::Dark => c.lerp(Color::WHITE, 0.18),
            ThemeMode::Light => c.lerp(Color::BLACK, 0.12),
        }
    }

    /// Pressed shade of `c`, visibly distinct from [`Self::hover`] and `c`.
    pub fn pressed(&self, c: Color) -> Color {
        match self.mode {
            ThemeMode::Dark => c.lerp(Color::BLACK, 0.16),
            ThemeMode::Light => c.lerp(Color::BLACK, 0.24),
        }
    }

    /// Complete resting/hover/pressed/disabled color set for `base`.
    pub fn state_colors(&self, base: Color) -> StateColors {
        StateColors {
            normal: base,
            hover: self.hover(base),
            pressed: self.pressed(base),
            disabled: self.disabled_fill(base),
        }
    }

    /// Faded version of `c` for a disabled widget.
    pub fn disabled_fill(&self, c: Color) -> Color {
        c.lerp(self.disabled, 0.85)
    }

    /// Linearly interpolate every color and metric token between `self` and
    /// `other` by `t` (clamped to `0.0..=1.0`), switching `mode` at `0.5`.
    pub fn lerp(&self, other: &Self, t: f32) -> Self {
        let t = if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
        let lf = |a: f32, b: f32| a + (b - a) * t;
        Self {
            mode: if t < 0.5 { self.mode } else { other.mode },
            background: self.background.lerp(other.background, t),
            surface: self.surface.lerp(other.surface, t),
            surface_raised: self.surface_raised.lerp(other.surface_raised, t),
            field: self.field.lerp(other.field, t),
            control: self.control.lerp(other.control, t),
            border: self.border.lerp(other.border, t),
            border_strong: self.border_strong.lerp(other.border_strong, t),
            text: self.text.lerp(other.text, t),
            text_muted: self.text_muted.lerp(other.text_muted, t),
            accent: self.accent.lerp(other.accent, t),
            on_accent: self.on_accent.lerp(other.on_accent, t),
            track: self.track.lerp(other.track, t),
            focus: self.focus.lerp(other.focus, t),
            disabled: self.disabled.lerp(other.disabled, t),
            danger: self.danger.lerp(other.danger, t),
            success: self.success.lerp(other.success, t),
            warning: self.warning.lerp(other.warning, t),
            scrim: self.scrim.lerp(other.scrim, t),
            radius_sm: lf(self.radius_sm, other.radius_sm),
            radius_md: lf(self.radius_md, other.radius_md),
            radius_lg: lf(self.radius_lg, other.radius_lg),
            space_sm: lf(self.space_sm, other.space_sm),
            space_md: lf(self.space_md, other.space_md),
            space_lg: lf(self.space_lg, other.space_lg),
            font_size_sm: lf(self.font_size_sm, other.font_size_sm),
            font_size: lf(self.font_size, other.font_size),
            font_size_lg: lf(self.font_size_lg, other.font_size_lg),
        }
    }

    /// Fill in what `style` leaves unset for a widget of `kind`.
    ///
    /// Only "unset" values change: `bg`/`border` that are `None`, and an
    /// `fg` still equal to [`Style::DEFAULT_FG`] unless set via [`Style::fg`].
    /// Layout fields are never touched. Sliders and progress bars read
    /// `border` as their track color.
    #[inline]
    pub fn resolve(&self, kind: Kind, mut s: Style) -> Style {
        if !s.fg_explicit && s.fg == Style::DEFAULT_FG {
            s.fg = if kind == Kind::Button {
                self.on_accent
            } else {
                self.text
            };
        }
        match kind {
            Kind::Container | Kind::Label | Kind::Image | Kind::Custom => {}
            Kind::Button => {
                s.bg.get_or_insert(self.accent);
            }
            Kind::TextInput => {
                s.bg.get_or_insert(self.field);
                s.border.get_or_insert(self.border_strong);
            }
            Kind::Checkbox => {
                s.bg.get_or_insert(self.control);
                s.border.get_or_insert(self.accent);
            }
            Kind::Slider | Kind::Progress => {
                s.bg.get_or_insert(self.accent);
                s.border.get_or_insert(self.track);
            }
        }
        s
    }
}

fn relative_luminance(c: Color) -> f32 {
    #[cfg(feature = "std")]
    use crate::geom::srgb_to_linear as ch;
    #[cfg(not(feature = "std"))]
    fn ch(v: u8) -> f32 {
        let x = v as f32 / 255.0;
        if x <= 0.04045 {
            x / 12.92
        } else {
            // Smooth no_std approximation of ((x + 0.055) / 1.055)^2.4.
            let t = (x + 0.055) / 1.055;
            t * t * (0.6 + 0.4 * t)
        }
    }
    0.2126 * ch(c.r) + 0.7152 * ch(c.g) + 0.0722 * ch(c.b)
}

fn contrast_ratio(a: Color, b: Color) -> f32 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    fn contrast(a: Color, b: Color) -> f32 {
        contrast_ratio(a, b)
    }

    #[test]
    fn both_themes_meet_wcag_aa_for_text() {
        for t in [Theme::dark(), Theme::light()] {
            for (fg, bg, what) in [
                (t.text, t.background, "text on background"),
                (t.text, t.surface, "text on surface"),
                (t.text, t.surface_raised, "text on raised surface"),
                (t.text, t.field, "text in a field"),
                (t.text_muted, t.surface, "muted text on surface"),
                (t.text_muted, t.field, "placeholder in a field"),
                (t.on_accent, t.accent, "text on accent"),
                (t.on_accent, t.danger, "text on danger"),
            ] {
                let r = contrast(fg, bg);
                assert!(r >= 4.5, "{:?} {what}: {r:.2}", t.mode);
            }
            // Non-text UI parts (WCAG 1.4.11) need 3:1.
            for (fg, bg, what) in [
                (t.accent, t.background, "accent on background"),
                (t.border_strong, t.field, "input outline"),
                (t.focus, t.background, "focus ring"),
            ] {
                let r = contrast(fg, bg);
                assert!(r >= 3.0, "{:?} {what}: {r:.2}", t.mode);
            }
        }
    }

    #[test]
    fn dark_matches_legacy_colors() {
        let t = Theme::dark();
        assert_eq!(t.text, Style::DEFAULT_FG);
        assert_eq!(t.background, Color::from_hex(0x14141a));
    }

    #[test]
    fn resolve_keeps_caller_choices() {
        let t = Theme::light();
        let red = Color::rgb(255, 0, 0);
        let s = t.resolve(Kind::Button, Style::default().bg(red).fg(red));
        assert_eq!((s.bg, s.fg), (Some(red), red));
        let s = t.resolve(Kind::Button, Style::default());
        assert_eq!((s.bg, s.fg), (Some(t.accent), t.on_accent));
        let explicit_default = t.resolve(Kind::Label, Style::default().fg(Style::DEFAULT_FG));
        assert_eq!(explicit_default.fg, Style::DEFAULT_FG);
        assert_ne!(
            t.resolve(Kind::Label, Style::default()).fg,
            Style::DEFAULT_FG
        );
        let s = t.resolve(Kind::TextInput, Style::default());
        assert_eq!((s.bg, s.border), (Some(t.field), Some(t.border_strong)));
        let s = t.resolve(Kind::Slider, Style::default());
        assert_eq!((s.bg, s.border), (Some(t.accent), Some(t.track)));
        assert_eq!(t.resolve(Kind::Container, Style::default()).bg, None);
    }

    #[test]
    fn toggled_flips_mode_and_keeps_custom_accent() {
        let purple = Color::rgb(0x7c, 0x3a, 0xed);
        let t = Theme {
            accent: purple,
            ..Theme::dark()
        }
        .toggled();
        assert_eq!((t.mode, t.accent), (ThemeMode::Light, purple));
        let custom = Theme {
            radius_md: 0.0,
            font_size: 18.0,
            ..Theme::dark()
        }
        .toggled();
        assert_eq!((custom.radius_md, custom.font_size), (0.0, 18.0));
        assert_eq!(custom.background, Theme::light().background);
        assert_eq!(Theme::light().toggled(), Theme::dark());
    }

    #[test]
    fn theme_lerp_endpoints_and_midpoint() {
        let d = Theme::dark();
        let l = Theme::light();
        assert_eq!(d.lerp(&l, 0.0), d);
        assert_eq!(d.lerp(&l, 1.0), l);
        let mid = d.lerp(&l, 0.5);
        assert_eq!(mid.mode, ThemeMode::Light);
        assert_ne!(mid.background, d.background);
        assert_ne!(mid.background, l.background);
    }

    #[test]
    fn widget_state_style_precedence() {
        let normal = Style::default().bg(Color::from_hex(0x111111));
        let hover = Style::default().bg(Color::from_hex(0x222222));
        let pressed = Style::default().bg(Color::from_hex(0x333333));
        let focused = Style::default().bg(Color::from_hex(0x444444));
        let disabled = Style::default().bg(Color::from_hex(0x555555));
        let s = WidgetStateStyle {
            normal: normal.clone(),
            hover: Some(hover.clone()),
            pressed: Some(pressed.clone()),
            focused: Some(focused.clone()),
            disabled: Some(disabled.clone()),
        };
        assert_eq!(s.resolve(false, false, false, false), &normal);
        assert_eq!(s.resolve(false, false, true, false), &focused);
        assert_eq!(s.resolve(true, false, true, false), &hover);
        assert_eq!(s.resolve(true, true, true, false), &pressed);
        assert_eq!(s.resolve(true, true, true, true), &disabled);
    }

    #[test]
    fn breakpoints_density_and_safe_area() {
        assert_eq!(Breakpoint::from_width(400.0), Breakpoint::Compact);
        assert_eq!(Breakpoint::from_width(720.0), Breakpoint::Medium);
        assert_eq!(Breakpoint::from_width(1280.0), Breakpoint::Expanded);
        assert_eq!(Breakpoint::from_width(1920.0), Breakpoint::Large);

        let base = Theme::dark();
        let compact = base.with_density(Density::Compact);
        let comfy = base.with_density(Density::Comfortable);
        assert!(compact.space_md < base.space_md);
        assert!(comfy.space_md > base.space_md);

        let insets = SafeAreaInsets {
            top: 24.0,
            right: 0.0,
            bottom: 34.0,
            left: 0.0,
        };
        let e = insets.to_edges();
        assert_eq!((e.top, e.bottom), (24.0, 34.0));
    }

    #[test]
    fn breakpoint_boundaries_and_non_finite_widths() {
        const NAN_BREAKPOINT: Breakpoint = Breakpoint::from_width(f32::NAN);
        assert_eq!(NAN_BREAKPOINT, Breakpoint::Compact);
        for (width, expected) in [
            (f32::NEG_INFINITY, Breakpoint::Compact),
            (-1.0, Breakpoint::Compact),
            (0.0, Breakpoint::Compact),
            (599.0, Breakpoint::Compact),
            (600.0, Breakpoint::Medium),
            (959.0, Breakpoint::Medium),
            (960.0, Breakpoint::Expanded),
            (1439.0, Breakpoint::Expanded),
            (1440.0, Breakpoint::Large),
            (f32::INFINITY, Breakpoint::Large),
        ] {
            assert_eq!(Breakpoint::from_width(width), expected, "width: {width}");
        }
    }

    #[test]
    fn from_seed_picks_readable_on_accent_and_focus() {
        let seeds = [
            Color::from_hex(0x1f6feb),
            Color::from_hex(0xf5c518),
            Color::from_hex(0x7c3aed),
            Color::from_hex(0x10b981),
            Color::from_hex(0x111111),
            Color::from_hex(0xf8f9fa),
        ];
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            for seed in seeds {
                let t = Theme::from_seed(seed, mode);
                assert_eq!(t.mode, mode);
                assert_eq!(t.accent, seed);
                assert!(
                    contrast(t.on_accent, t.accent) >= 4.5,
                    "{mode:?} seed {seed:?}: on_accent contrast too low"
                );
                assert!(
                    contrast(t.focus, t.background) >= 3.0,
                    "{mode:?} seed {seed:?}: focus contrast too low"
                );
                assert!(
                    contrast(t.text, t.surface) >= 4.5,
                    "{mode:?} seed {seed:?}: text on surface contrast too low"
                );
            }
        }
        // Bright yellow seed should select dark ink.
        let yellow = Theme::from_seed(Color::from_hex(0xf5c518), ThemeMode::Dark);
        assert_eq!(yellow.on_accent, Color::from_hex(0x111318));
    }

    #[test]
    fn state_colors_are_distinct() {
        for t in [Theme::dark(), Theme::light()] {
            let sc = t.state_colors(t.accent);
            assert_eq!(sc.normal, t.accent);
            assert_ne!(sc.hover, sc.normal);
            assert_ne!(sc.pressed, sc.normal);
            assert_ne!(sc.pressed, sc.hover);
            assert_ne!(sc.disabled, sc.normal);
        }
    }
}
