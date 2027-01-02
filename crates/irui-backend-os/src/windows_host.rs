//! Win32 native host (feature `windows`, Windows targets only).
//!
//! [`Win32Host`] projects an IRUI tree onto real Win32 controls (BUTTON,
//! EDIT, trackbar, progress bar, STATIC), so the app gets the platform's
//! look, keyboard handling and UI Automation accessibility for free.
//! [`run`] and [`Win32App`] add the message loop: native control events
//! become [`FrameInput`]s, the window is per-monitor DPI aware (v2), and the
//! thread sleeps in `MsgWaitForMultipleObjectsEx` until input, a wakeup or
//! the app's next deadline.
//!
//! ```no_run
//! use irui_backend_os::windows_host;
//! use irui_core::core::Size;
//! use irui_frontends::extend::{Immediate, ImmediateApp, NoMsg};
//! use irui_frontends::ui::Ui;
//!
//! struct Counter(i32);
//! impl ImmediateApp for Counter {
//!     fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
//!         ui.label(format!("Clicked {} times", self.0));
//!         if ui.button("Click me") {
//!             self.0 += 1;
//!         }
//!     }
//! }
//! windows_host::run::<Immediate<Counter>>(Counter(0), "Counter", Size::new(320.0, 160.0))
//!     .unwrap();
//! ```

use crate::{
    relative_rect, validate_menu, ControlEvents, HostError, NativeHost, Projector, MAX_PENDING,
};
use irui_core::core::{
    register_wakeup_guard, Color, FastMap, NodeId, Point, Rect, Size, WakeupGuard,
};
use irui_core::render::ImageData;
use irui_core::tree::{AccessNode, AccessRole, Kind, NodeSnapshot};
use irui_frontends::ui::{AccessValue, App, FrameInput, Program, PLACEHOLDER_FG};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    GetLastError, SetLastError, HWND, LPARAM, LRESULT, RECT, WIN32_ERROR, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontIndirectW, DeleteObject, EndPaint, InvalidateRect, StretchDIBits,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HFONT, HGDIOBJ, LOGFONTW, PAINTSTRUCT,
    SRCCOPY,
};
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForWindow, SetProcessDpiAwarenessContext,
    SystemParametersInfoForDpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateMenu, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, DispatchMessageW, GetAncestor, GetClientRect, GetMenu, GetWindowTextLengthW,
    GetWindowTextW, IsChild, IsDialogMessageW, MoveWindow, MsgWaitForMultipleObjectsEx,
    PeekMessageW, PostMessageW, RegisterClassW, SendMessageW, SetMenu, SetWindowPos,
    SetWindowTextW, ShowWindow, TranslateMessage, BN_CLICKED, EN_CHANGE, GA_ROOT, HMENU, MF_POPUP,
    MF_STRING, MSG, MWMO_INPUTAVAILABLE, NONCLIENTMETRICSW, PM_REMOVE, QS_ALLINPUT,
    SPI_GETNONCLIENTMETRICS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SW_SHOW, WINDOW_STYLE,
    WM_APP, WM_CLOSE, WM_COMMAND, WM_DPICHANGED, WM_KEYDOWN, WM_QUIT, WM_SETFONT, WM_SIZE,
    WNDCLASSW, WS_CHILD, WS_EX_CONTROLPARENT, WS_OVERLAPPEDWINDOW, WS_TABSTOP, WS_VISIBLE,
};

const CLASS_NAME: &str = "IRUIProjectorWindow";
const BS_MULTILINE: u32 = 0x0000_2000;
const BS_AUTOCHECKBOX: u32 = 0x0000_0003;
const BS_AUTO3STATE: usize = 6;
const BS_RADIOBUTTON: usize = 4;
const BS_AUTOCHECKBOX_STYLE: usize = BS_AUTOCHECKBOX as usize;
const BM_SETSTYLE: u32 = 0x00F4;
const BST_INDETERMINATE: usize = 2;
const ES_AUTOHSCROLL: u32 = 0x0080;
const EM_SETPASSWORDCHAR: u32 = 0x00CC;
const EM_GETPASSWORDCHAR: u32 = 0x00D2;
const PASSWORD_CHARACTER: usize = 0x2022;
const TBM_GETPOS: u32 = 0x0400;
const TBM_GETRANGEMAX: u32 = 0x0402;
const TBM_SETRANGE: u32 = 0x0401;
const TBM_SETRANGEMAX: u32 = 0x0408;
const TBM_SETLINESIZE: u32 = 0x0417;
const TBM_SETPAGESIZE: u32 = 0x0415;
const DEFAULT_TRACKBAR_POSITIONS: isize = 100;
const TBM_SETPOS: u32 = 0x0405;
const PBM_SETPOS: u32 = 0x0402;
const BM_GETCHECK: u32 = 0x00F0;
const BM_SETCHECK: u32 = 0x00F1;
const WM_HSCROLL: u32 = 0x0114;
const VK_TAB: usize = 0x09;
/// Posted to a root window to wake its message loop (see [`Win32App`]).
const WM_IRUI_WAKE: u32 = WM_APP + 0x1D1;
const USER_DEFAULT_DPI: u32 = 96;

/// Trackbar positions are indices into the installed step grid. When the
/// grid exceeds Win32's integer range, coarsen it in whole numeric steps.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TrackbarScale {
    steps: f64,
    maximum: isize,
}

impl Default for TrackbarScale {
    fn default() -> Self {
        Self {
            steps: DEFAULT_TRACKBAR_POSITIONS as f64,
            maximum: DEFAULT_TRACKBAR_POSITIONS,
        }
    }
}

impl TrackbarScale {
    fn new(range: crate::NumericRange, step: f64) -> Self {
        if !step.is_finite() || step <= 0.0 {
            return Self::default();
        }
        let width = range.max - range.min;
        let count = |increment: f64| {
            if width.is_finite() {
                width / increment
            } else {
                (range.max * 0.5 - range.min * 0.5) / (increment * 0.5)
            }
        };
        let magnitude = range.min.abs().max(range.max.abs());
        let spacing = magnitude - magnitude.next_down();
        // If the grid is finer than the spacing between representable
        // values, spread fewer positions evenly across both endpoints.
        let mut steps = if step < spacing {
            count(spacing).floor().max(1.0)
        } else {
            count(step)
        };
        let limit = f64::from(i32::MAX);
        let mut increment = step;
        if steps > limit {
            // Divide by a scaled step first: the original step count can overflow.
            let stride = count(step * limit).ceil().max((spacing / step).ceil());
            let coarse = step * stride;
            // If the stride itself is not representable, fall back to evenly
            // spaced positions as for a grid finer than floating-point spacing.
            if coarse.is_finite() {
                increment = coarse;
                steps = count(increment);
            }
        }
        let steps = if width == 0.0 {
            0.0
        } else {
            steps.clamp(f64::MIN_POSITIVE, limit)
        };
        let whole_steps = steps.floor();
        // Cancel rounding noise from the bounds, step, and division before
        // ceil adds an extra position. Also collapse an endpoint that the
        // whole step already reaches at this magnitude.
        let bounds_error = (4.0 * f64::EPSILON * magnitude) / increment;
        // Measure rounding in step units, but never absorb a meaningful
        // fraction of a step even when the bounds are far from zero.
        let tolerance = (4.0 * f64::EPSILON * steps).max(bounds_error).min(1e-5);
        let steps = if whole_steps > 0.0
            && (steps - whole_steps <= tolerance
                || increment.mul_add(whole_steps, range.min) >= range.max)
        {
            whole_steps
        } else {
            steps
        };
        Self {
            steps,
            maximum: (steps.ceil() as isize).max(1),
        }
    }

    fn position(self, normalized: f64) -> isize {
        if self.steps == 0.0 {
            return 0;
        }
        // The last step can be shorter than half a step. Rounding alone
        // would project an exact upper bound onto the penultimate position.
        if normalized >= 1.0 {
            return self.maximum;
        }
        (normalized.max(0.0) * self.steps).round() as isize
    }

    fn normalize(self, position: isize) -> f64 {
        if self.steps == 0.0 {
            return 0.0;
        }
        // Convert the grid index to a fraction of the span, clamping the
        // final position to the upper endpoint even when its step is shorter.
        (position.max(0) as f64 / self.steps).min(1.0)
    }
}

#[cfg(test)]
#[test]
fn capped_trackbar_uses_whole_numeric_steps_and_keeps_the_endpoint() {
    for width in [2_147_483_648.0, 2_147_483_649.0] {
        let scale = TrackbarScale::new(
            crate::NumericRange {
                min: 0.0,
                max: width,
            },
            1.0,
        );
        let midpoint = 1_073_741_824.0;
        let position = scale.position(midpoint / width);
        let previous = scale.normalize(position - 1) * width;
        assert_eq!(previous, midpoint - 2.0);
        assert_eq!(scale.position(previous.round() / width), position - 1);
        assert_eq!(
            scale.normalize(scale.maximum - 1) * width,
            width - if width % 2.0 == 0.0 { 2.0 } else { 1.0 }
        );
        assert_eq!(scale.normalize(scale.position(1.0)), 1.0);
    }
}

struct UnattachedMenu(HMENU);
impl Drop for UnattachedMenu {
    fn drop(&mut self) {
        // SAFETY: owns an unattached HMENU created by CreateMenu/CreatePopupMenu.
        let _ = unsafe { DestroyMenu(self.0) };
    }
}

thread_local! {
    static INPUT: RefCell<FastMap<usize, ControlEvents>> = RefCell::default();
    static CANVASES: RefCell<FastMap<usize, Canvas>> = RefCell::default();
    static CANVAS_ACCESS: RefCell<FastMap<usize, CanvasAccess>> = RefCell::default();
}

struct CanvasAccess {
    adapter: accesskit_windows::Adapter,
    node: AccessNode,
    scale: f32,
}

struct InitialCanvasTree(Option<accesskit::TreeUpdate>);
impl accesskit::ActivationHandler for InitialCanvasTree {
    fn request_initial_tree(&mut self) -> Option<accesskit::TreeUpdate> {
        self.0.take()
    }
}

pub(crate) type NativeInputQueue = Arc<Mutex<VecDeque<ControlInput>>>;

struct CanvasActionSender {
    queue: NativeInputQueue,
    root: usize,
}

impl accesskit::ActionHandler for CanvasActionSender {
    fn do_action(&mut self, request: accesskit::ActionRequest) {
        {
            let mut queue = self.queue.lock().expect("native input queue poisoned");
            if queue.len() >= MAX_PENDING {
                return;
            }
            queue.push_back(ControlInput::CanvasAction(request));
        }
        waker(HWND(self.root as *mut _))();
    }
}

fn canvas_can_focus(hwnd: HWND) -> bool {
    CANVAS_ACCESS.with(|states| {
        states
            .borrow()
            .get(&(hwnd.0 as usize))
            .is_some_and(|state| state.node.focusable && !state.node.disabled)
    })
}

fn focus_canvas(hwnd: HWND) {
    // SAFETY: caller has validated the live canvas on its UI thread.
    let result = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(hwnd)) };
    if let Err(error) = result {
        // SAFETY: queries focus on this window's owning thread.
        if unsafe { GetFocus() } != hwnd {
            eprintln!("irui-backend-os: focusing accessible canvas failed: {error}");
        }
    }
}

fn canvas_tree(node: &AccessNode, scale: f32, initial: bool) -> accesskit::TreeUpdate {
    use accesskit::{Action, Node, NodeId, Role, TreeId, TreeInfo, TreeUpdate};
    let id = NodeId(node.id);
    let mut slider = Node::new(Role::Slider);
    slider.set_label(node.label.clone());
    slider.set_bounds(accesskit::Rect {
        x0: 0.0,
        y0: 0.0,
        x1: f64::from(node.rect.w * scale),
        y1: f64::from(node.rect.h * scale),
    });
    if let (Some(value), Some((minimum, maximum, step))) = (node.value, node.value_range) {
        slider.set_numeric_value(value);
        slider.set_min_numeric_value(minimum);
        slider.set_max_numeric_value(maximum);
        slider.set_numeric_value_step(step);
        if !node.disabled && minimum < maximum {
            slider.add_action(Action::SetValue);
            slider.add_action(Action::Increment);
            slider.add_action(Action::Decrement);
        }
    }
    if node.disabled {
        slider.set_disabled();
    } else if node.focusable {
        slider.add_action(Action::Focus);
    }
    TreeUpdate {
        nodes: vec![(id, slider)],
        tree: initial.then(|| TreeInfo::new(id)),
        tree_id: TreeId::ROOT,
        focus: id,
    }
}

struct Canvas {
    id: NodeId,
    image: ImageData,
    origin: Point,
    scale: f32,
    held_position: Option<Point>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

unsafe fn send(h: HWND, msg: u32, w: usize, l: isize) -> isize {
    SendMessageW(h, msg, Some(WPARAM(w)), Some(LPARAM(l))).0
}

fn read_edit(hwnd: HWND) -> Option<String> {
    // SAFETY: `hwnd` is a live window handle; `buf` is sized to `len + 1` UTF-16 units.
    unsafe {
        SetLastError(WIN32_ERROR(0));
        let len = GetWindowTextLengthW(hwnd);
        if len == 0 && GetLastError() != WIN32_ERROR(0) {
            return None;
        }
        let mut buf = vec![0; len as usize + 1];
        SetLastError(WIN32_ERROR(0));
        let read = GetWindowTextW(hwnd, &mut buf);
        if read == 0 && GetLastError() != WIN32_ERROR(0) {
            return None;
        }
        String::from_utf16(&buf[..read as usize]).ok()
    }
}

#[derive(Debug)]
pub(crate) enum ControlInput {
    CanvasAction(accesskit::ActionRequest),
    Click(NodeId),
    Edit(NodeId, String),
    Slider(NodeId, f64),
    Pointer(NodeId, Point, bool, bool),
}

impl ControlInput {
    pub(super) fn id(&self) -> NodeId {
        match self {
            Self::CanvasAction(request) => request.target_node.0,
            Self::Click(id) | Self::Edit(id, _) | Self::Slider(id, _) | Self::Pointer(id, ..) => {
                *id
            }
        }
    }

    fn queue(self, input: &mut ControlEvents) {
        let mut queue = input
            .win32_input
            .lock()
            .expect("native input queue poisoned");
        // Coalesce consecutive values only. A click in between can observe either value.
        if matches!(self, Self::Pointer(_, _, false, true))
            && queue.back().is_some_and(
                |event| matches!(event, Self::Pointer(id, _, false, true) if *id == self.id()),
            )
        {
            queue.pop_back();
        }
        if !matches!(
            self,
            Self::Click(_) | Self::Pointer(..) | Self::CanvasAction(_)
        ) && queue.back().is_some_and(|event| {
            event.id() == self.id()
                && core::mem::discriminant(event) == core::mem::discriminant(&self)
        }) {
            queue.pop_back();
        }
        if matches!(self, Self::Pointer(_, _, false, false)) && queue.len() >= MAX_PENDING {
            let index = queue
                .iter()
                .rposition(|event| !matches!(event, Self::Pointer(_, _, false, false)))
                .unwrap_or(0);
            queue.remove(index);
        }
        if queue.len() < MAX_PENDING {
            queue.push_back(self);
        }
    }
}

fn register_class_once() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    // SAFETY: runs once; `class` is NUL-terminated and outlives RegisterClassW.
    ONCE.call_once(|| unsafe {
        let class = wide(CLASS_NAME);
        RegisterClassW(&WNDCLASSW {
            lpszClassName: PCWSTR(class.as_ptr()),
            lpfnWndProc: Some(def_wndproc),
            ..Default::default()
        });
        let icc = windows::Win32::UI::Controls::INITCOMMONCONTROLSEX {
            dwSize: core::mem::size_of::<windows::Win32::UI::Controls::INITCOMMONCONTROLSEX>()
                as u32,
            dwICC: windows::Win32::UI::Controls::ICC_BAR_CLASSES,
        };
        let _ = windows::Win32::UI::Controls::InitCommonControlsEx(&icc);
    });
}

thread_local! {
    static FOCUSING_CHECKABLE: Cell<usize> = const { Cell::new(0) };
}

unsafe extern "system" fn checkable_focus_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    subclass_id: usize,
    _: usize,
) -> LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::WM_NCDESTROY;

    if msg == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(hwnd, Some(checkable_focus_proc), subclass_id);
    }
    if msg == windows::Win32::UI::WindowsAndMessaging::WM_SETFOCUS {
        // A radio can synchronously notify its parent during native focus handling.
        // Keep its normal focus processing, but do not deliver that notification as a click.
        return FOCUSING_CHECKABLE.with(|focusing| {
            let previous = focusing.replace(hwnd.0 as usize);
            let result = DefSubclassProc(hwnd, msg, wparam, lparam);
            focusing.set(previous);
            result
        });
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn def_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{WM_GETOBJECT, WM_KILLFOCUS, WM_SETFOCUS};
    if msg == WM_GETOBJECT {
        let result = CANVAS_ACCESS.with(|states| {
            let mut states = states.borrow_mut();
            let state = states.get_mut(&(hwnd.0 as usize))?;
            state.adapter.handle_wm_getobject(
                windows_accesskit::Win32::Foundation::WPARAM(wparam.0),
                windows_accesskit::Win32::Foundation::LPARAM(lparam.0),
                &mut InitialCanvasTree(Some(canvas_tree(&state.node, state.scale, true))),
            )
        });
        if let Some(result) = result {
            let result: windows_accesskit::Win32::Foundation::LRESULT = result.into();
            return LRESULT(result.0);
        }
    }
    if matches!(msg, WM_SETFOCUS | WM_KILLFOCUS) {
        let events = CANVAS_ACCESS.with(|states| {
            states
                .borrow_mut()
                .get_mut(&(hwnd.0 as usize))?
                .adapter
                .update_window_focus_state(msg == WM_SETFOCUS)
        });
        if let Some(events) = events {
            events.raise();
        }
    }
    if msg == WM_KEYDOWN {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            VK_DOWN, VK_END, VK_HOME, VK_LEFT, VK_RIGHT, VK_UP,
        };
        let request = CANVAS_ACCESS.with(|states| {
            use accesskit::{Action, ActionData, ActionRequest, NodeId, TreeId};
            let states = states.borrow();
            let node = &states.get(&(hwnd.0 as usize))?.node;
            let (minimum, maximum, _) = node.value_range?;
            if !node.focusable || node.disabled || minimum >= maximum {
                return None;
            }
            let (action, data) = match wparam.0 as u16 {
                key if key == VK_LEFT.0 || key == VK_DOWN.0 => (Action::Decrement, None),
                key if key == VK_UP.0 || key == VK_RIGHT.0 => (Action::Increment, None),
                key if key == VK_HOME.0 => {
                    (Action::SetValue, Some(ActionData::NumericValue(minimum)))
                }
                key if key == VK_END.0 => {
                    (Action::SetValue, Some(ActionData::NumericValue(maximum)))
                }
                _ => return None,
            };
            Some(ActionRequest {
                action,
                target_tree: TreeId::ROOT,
                target_node: NodeId(node.id),
                data,
            })
        });
        if let Some(request) = request {
            // SAFETY: hwnd is the live child receiving its keyboard message.
            let root = unsafe { GetAncestor(hwnd, GA_ROOT) }.0 as usize;
            INPUT.with(|input| {
                if let Some(input) = input.borrow_mut().get_mut(&root) {
                    ControlInput::CanvasAction(request).queue(input);
                }
            });
            return LRESULT(0);
        }
    }
    if msg == windows::Win32::UI::WindowsAndMessaging::WM_PAINT {
        let painted = CANVASES.with(|canvases| {
            let canvases = canvases.borrow();
            let Some(canvas) = canvases.get(&(hwnd.0 as usize)) else {
                return false;
            };
            let mut paint = PAINTSTRUCT::default();
            // SAFETY: BeginPaint/EndPaint pair owns this live canvas's paint DC; bitmap storage lives through StretchDIBits.
            unsafe {
                let dc = BeginPaint(hwnd, &mut paint);
                let mut bounds = RECT::default();
                let _ = GetClientRect(hwnd, &mut bounds);
                let info = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: core::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: canvas.image.width() as i32,
                        biHeight: -(canvas.image.height() as i32),
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let bgra: Vec<u8> = canvas
                    .image
                    .rgba()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|pixel| [pixel[2], pixel[1], pixel[0], 255])
                    .collect();
                StretchDIBits(
                    dc,
                    0,
                    0,
                    bounds.right,
                    bounds.bottom,
                    0,
                    0,
                    canvas.image.width() as i32,
                    canvas.image.height() as i32,
                    Some(bgra.as_ptr().cast()),
                    &info,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
                let _ = EndPaint(hwnd, &paint);
            }
            true
        });
        if painted {
            return LRESULT(0);
        }
    }
    if msg == 0x0215 {
        // WM_CAPTURECHANGED
        let held = CANVASES.with(|canvases| {
            let mut canvases = canvases.borrow_mut();
            let canvas = canvases.get_mut(&(hwnd.0 as usize))?;
            Some((canvas.id, canvas.held_position.take()?))
        });
        if let Some((id, position)) = held {
            // SAFETY: hwnd is the live child receiving the capture change.
            let root = unsafe { GetAncestor(hwnd, GA_ROOT) }.0 as usize;
            INPUT.with(|input| {
                if let Some(input) = input.borrow_mut().get_mut(&root) {
                    ControlInput::Pointer(id, position, false, false).queue(input);
                }
            });
        }
    }
    if matches!(msg, 0x0200..=0x0202) {
        let canvas = CANVASES.with(|canvases| {
            canvases
                .borrow()
                .get(&(hwnd.0 as usize))
                .map(|canvas| (canvas.id, canvas.origin, canvas.scale))
        });
        if let Some((id, origin, scale)) = canvas {
            let down = msg == 0x0201 || (msg == 0x0200 && wparam.0 & 1 != 0);
            if msg != 0x0200 || down {
                let x = (lparam.0 as u16 as i16) as f32 / scale;
                let y = ((lparam.0 >> 16) as u16 as i16) as f32 / scale;
                let position = Point::new(origin.x + x, origin.y + y);
                let deliver = CANVASES.with(|canvases| {
                    let mut canvases = canvases.borrow_mut();
                    let Some(canvas) = canvases.get_mut(&(hwnd.0 as usize)) else {
                        return false;
                    };
                    let deliver = msg == 0x0201 || canvas.held_position.is_some();
                    canvas.held_position = (deliver && down).then_some(position);
                    deliver
                });
                if !deliver {
                    return LRESULT(0);
                }
                // SAFETY: hwnd is a live custom child receiving this window message.
                let root = unsafe { GetAncestor(hwnd, GA_ROOT) }.0 as usize;
                INPUT.with(|input| {
                    if let Some(input) = input.borrow_mut().get_mut(&root) {
                        ControlInput::Pointer(id, position, msg == 0x0201, down).queue(input);
                    }
                });
                // SAFETY: the live custom window receives primary pointer capture until release.
                unsafe {
                    if msg == 0x0201 {
                        windows::Win32::UI::Input::KeyboardAndMouse::SetCapture(hwnd);
                        use windows::Win32::UI::WindowsAndMessaging::{
                            GetWindowLongPtrW, GWL_STYLE,
                        };
                        if GetWindowLongPtrW(hwnd, GWL_STYLE) & WS_TABSTOP.0 as isize != 0 {
                            focus_canvas(hwnd);
                        }
                    }
                    if msg == 0x0202 {
                        let _ = windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture();
                    }
                }
                return LRESULT(0);
            }
        }
    }
    let code = (wparam.0 >> 16) as u16 as u32;
    let route = |root: usize, f: &dyn Fn(&mut ControlEvents)| {
        INPUT.with(|m| m.borrow_mut().get_mut(&root).map(f).is_some())
    };
    let me = hwnd.0 as usize;
    match msg {
        // Keep the window alive until the host drops; the loop sees the flag.
        WM_CLOSE if route(me, &|i| i.close_requested = true) => return LRESULT(0),
        WM_IRUI_WAKE if route(me, &|i| i.woke = true) => return LRESULT(0),
        WM_SIZE => {
            route(me, &|i| i.resized = true);
        }
        WM_DPICHANGED if lparam.0 != 0 && route(me, &|i| i.resized = true) => {
            // Move to the rectangle Windows suggests for the new DPI.
            let r = *(lparam.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                None,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            return LRESULT(0);
        }
        _ => {}
    }
    if msg == WM_COMMAND && code == 0 && lparam.0 == 0 {
        route(hwnd.0 as usize, &|i| i.push_menu_id(wparam.0 as u16));
    } else if msg == WM_COMMAND && matches!(code, BN_CLICKED | EN_CHANGE) && lparam.0 != 0 {
        let child = lparam.0 as usize;
        let root = GetAncestor(hwnd, GA_ROOT).0 as usize;
        if code == BN_CLICKED {
            if FOCUSING_CHECKABLE.with(|focusing| focusing.get() == child) {
                return LRESULT(0);
            }
            route(root, &|i| {
                if let Some(&id) = i.buttons.get(&child) {
                    ControlInput::Click(id).queue(i);
                }
            });
        } else {
            // GetWindowText sends a message. Read before borrowing INPUT.
            let text = read_edit(HWND(lparam.0 as *mut core::ffi::c_void));
            if let Some(text) = text {
                INPUT.with(|m| {
                    if let Some(input) = m.borrow_mut().get_mut(&root) {
                        if let Some(edit) = input.edits.get(&child).filter(|e| e.bound) {
                            ControlInput::Edit(edit.id, text).queue(input);
                        }
                    }
                });
            }
        }
    } else if msg == WM_HSCROLL && lparam.0 != 0 {
        let child = lparam.0 as usize;
        let hwnd = HWND(lparam.0 as *mut core::ffi::c_void);
        let position = send(hwnd, TBM_GETPOS, 0, 0);
        route(GetAncestor(hwnd, GA_ROOT).0 as usize, &|i| {
            if let Some(&id) = i.sliders.get(&child) {
                let scale = i
                    .win32_slider_scales
                    .get(&child)
                    .copied()
                    .unwrap_or_default();
                ControlInput::Slider(id, scale.normalize(position)).queue(i);
            }
        });
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn kind_class(kind: Kind) -> (&'static str, u32) {
    match kind {
        Kind::Container | Kind::Custom => (CLASS_NAME, 0),
        Kind::Label | Kind::Image => ("STATIC", 0),
        Kind::Button => ("BUTTON", BS_MULTILINE),
        Kind::Checkbox => ("BUTTON", BS_AUTOCHECKBOX),
        Kind::TextInput => ("EDIT", ES_AUTOHSCROLL),
        Kind::Slider => ("msctls_trackbar32", 0),
        Kind::Progress => ("msctls_progress32", 0),
    }
}

#[derive(Clone, Copy, PartialEq)]
struct ControlTypography {
    size: f32,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
}

struct OwnedFont(HFONT);

impl OwnedFont {
    fn new(spec: &LOGFONTW) -> Option<Self> {
        // SAFETY: spec is initialized and lives through the call.
        let font = unsafe { CreateFontIndirectW(spec) };
        (!font.is_invalid()).then_some(Self(font))
    }
}

impl Drop for OwnedFont {
    fn drop(&mut self) {
        // SAFETY: each owned font is dropped after it is detached or its HWND is destroyed.
        unsafe {
            let _ = DeleteObject(HGDIOBJ(self.0 .0));
        }
    }
}

/// Live Win32 widget tree owned by one top-level window.
pub struct Win32Host {
    custom_nodes: FastMap<NodeId, ()>,
    root: HWND,
    menu: Option<HMENU>,
    map: FastMap<NodeId, HWND>,
    origins: FastMap<NodeId, (f32, f32)>,
    /// Last projected bounds in parent-relative logical coordinates.
    logical_bounds: FastMap<NodeId, Rect>,
    /// Physical pixels per logical pixel; node rects are scaled by it.
    scale: f32,
    font_template: LOGFONTW,
    font: Option<OwnedFont>,
    control_fonts: FastMap<NodeId, (ControlTypography, OwnedFont)>,
}

impl Win32Host {
    /// Creates and shows a top-level window of `width` × `height` to host native controls.
    pub fn new(title: &str, width: u32, height: u32) -> Result<Self, HostError> {
        enable_dpi_awareness();
        register_class_once();
        let (class, name) = (wide(CLASS_NAME), wide(title));
        // SAFETY: NUL-terminated UTF-16 buffers outlive CreateWindowExW; class registered above.
        let root = unsafe {
            CreateWindowExW(
                Default::default(),
                PCWSTR(class.as_ptr()),
                PCWSTR(name.as_ptr()),
                WS_OVERLAPPEDWINDOW,
                100,
                100,
                width as i32,
                height as i32,
                None,
                None,
                None,
                None,
            )
        }?;
        // SAFETY: `root` was just created and is owned by this host.
        unsafe {
            let _ = ShowWindow(root, SW_SHOW);
        }
        INPUT.with(|m| {
            m.borrow_mut()
                .insert(root.0 as usize, ControlEvents::default())
        });
        Ok(Self {
            custom_nodes: FastMap::default(),
            root,
            menu: None,
            map: FastMap::default(),
            origins: FastMap::default(),
            logical_bounds: FastMap::default(),
            scale: 1.0,
            font_template: LOGFONTW::default(),
            font: None,
            control_fonts: FastMap::default(),
        })
    }

    /// The top-level window.
    pub fn root(&self) -> HWND {
        self.root
    }

    /// Physical pixels per logical pixel (`dpi / 96`).
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// Rescale existing controls and refresh their fonts for the window's DPI.
    /// If the logical viewport changed, reproject to apply the new layout.
    pub fn set_dpi(&mut self, dpi: u32) {
        let dpi = if dpi == 0 { USER_DEFAULT_DPI } else { dpi };
        let scale = dpi as f32 / USER_DEFAULT_DPI as f32;
        let scale_changed = self.scale != scale;
        self.scale = scale;
        let mut m = NONCLIENTMETRICSW {
            cbSize: core::mem::size_of::<NONCLIENTMETRICSW>() as u32,
            ..Default::default()
        };
        // SAFETY: `m` is a correctly sized NONCLIENTMETRICSW that outlives the call.
        let metrics = unsafe {
            SystemParametersInfoForDpi(
                SPI_GETNONCLIENTMETRICS.0,
                m.cbSize,
                Some(&mut m as *mut _ as *mut core::ffi::c_void),
                0,
                dpi,
            )
        };
        if let Err(error) = metrics {
            eprintln!("irui-backend-os: reading system font failed: {error}");
        } else {
            self.font_template = m.lfMessageFont;
        }
        let font = OwnedFont::new(&self.font_template);
        let old_default = core::mem::replace(&mut self.font, font);
        let old_controls = core::mem::take(&mut self.control_fonts);
        for (&id, &hwnd) in &self.map {
            if scale_changed {
                let [x, y, w, h] = Self::physical_rect(self.logical_bounds[&id], scale);
                // SAFETY: hwnd is a live child owned by the host. MoveWindow can paint
                // synchronously, so the canvas map must not be borrowed here.
                if unsafe { MoveWindow(hwnd, x, y, w, h, true) }.is_ok() {
                    CANVASES.with(|canvases| {
                        if let Some(canvas) = canvases.borrow_mut().get_mut(&(hwnd.0 as usize)) {
                            canvas.scale = scale;
                        }
                    });
                }
            }
            Self::send_font(hwnd, self.font.as_ref());
            if let Some((typography, _)) = old_controls.get(&id) {
                if let Some(font) = self.make_control_font(*typography) {
                    Self::send_font(hwnd, Some(&font));
                    self.control_fonts.insert(id, (*typography, font));
                }
            }
        }
        drop((old_default, old_controls));
    }

    fn send_font(hwnd: HWND, font: Option<&OwnedFont>) {
        let handle = font.map_or(0, |font| font.0 .0 as usize);
        // SAFETY: hwnd is a live child and the caller retains the selected font.
        unsafe { send(hwnd, WM_SETFONT, handle, 1) };
    }

    fn make_control_font(&self, typography: ControlTypography) -> Option<OwnedFont> {
        let mut spec = self.font_template;
        spec.lfHeight = -(typography.size * self.scale)
            .round()
            .clamp(1.0, i16::MAX as f32) as i32;
        spec.lfWeight = if typography.bold { 700 } else { 400 };
        spec.lfItalic = typography.italic.into();
        spec.lfUnderline = typography.underline.into();
        spec.lfStrikeOut = typography.strike.into();
        let font = OwnedFont::new(&spec);
        if font.is_none() {
            eprintln!("irui-backend-os: creating control font failed");
        }
        font
    }

    fn apply_node_font(&mut self, hwnd: HWND, node: &NodeSnapshot) {
        if !matches!(
            node.kind,
            Kind::Label | Kind::Button | Kind::Checkbox | Kind::TextInput
        ) {
            return;
        }
        let text = node.style.text;
        let typography = ControlTypography {
            size: if node.style.font_size.is_finite() && node.style.font_size > 0.0 {
                node.style.font_size
            } else {
                irui_core::core::Style::default().font_size
            },
            bold: text.bold,
            italic: text.italic,
            underline: text.underline,
            strike: text.strikethrough,
        };
        if self
            .control_fonts
            .get(&node.id)
            .is_some_and(|(current, _)| *current == typography)
        {
            return;
        }
        if let Some(font) = self.make_control_font(typography) {
            Self::send_font(hwnd, Some(&font));
            self.control_fonts.insert(node.id, (typography, font));
        }
    }

    /// The client area in physical pixels.
    pub fn client_size(&self) -> (u32, u32) {
        let mut r = RECT::default();
        // SAFETY: the host owns `root`; `r` outlives the call.
        let _ = unsafe { GetClientRect(self.root, &mut r) };
        (
            (r.right - r.left).max(0) as u32,
            (r.bottom - r.top).max(0) as u32,
        )
    }

    /// Resize the window so its client area is `size` logical pixels.
    pub fn set_client_size(&mut self, size: Size) {
        let mut r = RECT {
            left: 0,
            top: 0,
            right: (size.w * self.scale).round() as i32,
            bottom: (size.h * self.scale).round() as i32,
        };
        // SAFETY: the host owns `root`; `r` outlives both calls.
        unsafe {
            let menu = !GetMenu(self.root).is_invalid();
            // Windows sizes the non-client area at the window's actual DPI.
            let dpi = GetDpiForWindow(self.root);
            let _ = AdjustWindowRectExForDpi(
                &mut r,
                WS_OVERLAPPEDWINDOW,
                menu,
                Default::default(),
                dpi,
            );
            let _ = SetWindowPos(
                self.root,
                None,
                0,
                0,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    fn physical_rect(r: Rect, s: f32) -> [i32; 4] {
        let (x, y) = ((r.x * s).round(), (r.y * s).round());
        [
            x as i32,
            y as i32,
            ((r.right() * s).round() - x).max(0.0) as i32,
            ((r.bottom() * s).round() - y).max(0.0) as i32,
        ]
    }

    /// The native control projected for `id`, if any.
    pub fn hwnd_of(&self, id: NodeId) -> Option<HWND> {
        self.map.get(&id).copied()
    }
    /// Take the oldest pending Win32 button-class activation (push button or
    /// checkbox) after dispatching messages. Feed the ID into `access_click`.
    /// The queue keeps the first 64 pending clicks when full.
    pub fn next_button_click(&mut self) -> Option<NodeId> {
        match self.take_control_input(|event| matches!(event, ControlInput::Click(_)))? {
            ControlInput::Click(id) => Some(id),
            _ => unreachable!("filtered for clicks"),
        }
    }
    /// Take the oldest menu command after message dispatch. Only this host's
    /// registered native menu IDs are returned. The queue keeps the first 64
    /// pending commands when full; accelerators and child controls are separate.
    pub fn next_menu_command(&mut self) -> Option<u16> {
        self.with_input(|i| i.next_menu())
    }

    /// Report this host's focused projected control on the owning UI thread.
    /// No focus, foreign windows, and unmapped HWNDs return `None`.
    pub fn focused_node(&self) -> Option<NodeId> {
        // SAFETY: GetFocus queries the calling thread's focused window.
        let h = unsafe { GetFocus() };
        if h.is_invalid()
            // SAFETY: The host owns root and h is the window handle returned by GetFocus.
            || !unsafe { IsChild(self.root, h) }.as_bool()
        {
            return None;
        }
        self.map.iter().find_map(|(&id, &w)| (w == h).then_some(id))
    }

    /// Offer queued messages to the host before TranslateMessage/DispatchMessage.
    /// If this returns true, do not translate or dispatch that message again.
    /// Tab order follows native child creation order.
    pub fn handle_tab(&self, message: &MSG) -> bool {
        if message.message != WM_KEYDOWN || message.wParam.0 != VK_TAB {
            return false;
        }
        // SAFETY: `message` is valid and `self.root` stays alive for the host's lifetime.
        unsafe {
            (message.hwnd == self.root || IsChild(self.root, message.hwnd).as_bool())
                && IsDialogMessageW(self.root, message).as_bool()
        }
    }

    /// Install one native menu group. The labels must be nonempty and NUL-free,
    /// and the 1–64 command IDs must be distinct and nonzero. Call before laying
    /// out controls: the menu changes the client area.
    pub fn install_menu(&mut self, title: &str, commands: &[(u16, &str)]) -> Result<(), HostError> {
        if self.with_input(|i| Some(!i.menu_installed)) != Some(true)
            // SAFETY: The host owns root and GetMenu only reads its menu handle.
            || !unsafe { GetMenu(self.root) }.is_invalid()
        {
            return Err(HostError::MenuAlreadyInstalled);
        }
        self.update_menu(title, commands)
    }

    /// Replace the host's menu group. Queued commands from the previous group
    /// are dropped after a successful replacement.
    pub fn replace_menu(&mut self, title: &str, commands: &[(u16, &str)]) -> Result<(), HostError> {
        // SAFETY: the root is this host's top-level window.
        if self.menu != Some(unsafe { GetMenu(self.root) }) {
            return Err(HostError::Runtime("no host-owned menu to replace".into()));
        }
        self.update_menu(title, commands)
    }

    fn update_menu(&mut self, title: &str, commands: &[(u16, &str)]) -> Result<(), HostError> {
        validate_menu(title, commands)?;
        // SAFETY: UnattachedMenu owns handles until Win32 takes ownership via AppendMenuW/SetMenu.
        let bar = UnattachedMenu(unsafe { CreateMenu() }?);
        // SAFETY: CreatePopupMenu takes no arguments and the guard owns the new handle.
        let popup = UnattachedMenu(unsafe { CreatePopupMenu() }?);
        for &(id, label) in commands {
            let w = wide(label);
            // SAFETY: The guard owns popup and w is NUL-terminated for the duration of the call.
            unsafe { AppendMenuW(popup.0, MF_STRING, usize::from(id), PCWSTR(w.as_ptr())) }?;
        }
        let wt = wide(title);
        // SAFETY: Both menus are live and wt is NUL-terminated. On success, bar owns popup.
        unsafe { AppendMenuW(bar.0, MF_POPUP, popup.0 .0 as usize, PCWSTR(wt.as_ptr())) }?;
        core::mem::forget(popup);
        // SAFETY: root is owned by the host and bar is live. On success, root owns bar.
        unsafe { SetMenu(self.root, Some(bar.0)) }?;
        if let Some(old) = self.menu.replace(bar.0) {
            // SAFETY: SetMenu detached our previous menu without destroying it.
            if let Err(error) = unsafe { DestroyMenu(old) } {
                eprintln!("irui-backend-os: releasing the replaced menu failed: {error}");
            }
        }
        core::mem::forget(bar);
        self.with_input_mut(|i| {
            i.menu_pending.clear();
            i.menu_installed = true;
            i.menu_ids = commands.iter().map(|&(id, _)| id).collect();
        });
        Ok(())
    }

    /// Bind an EDIT control to its raw app value, not its snapshot display
    /// text (which may contain a placeholder or preview). Call after the first
    /// snapshot and again when the app changes the value. Echoing the current
    /// value leaves the native caret and selection alone; a different value
    /// replaces the contents and any pending edit for this control.
    pub fn set_text_input_value(&mut self, id: NodeId, value: &str) -> Result<(), HostError> {
        let hwnd = self.hwnd_of(id).ok_or(HostError::UnknownNode(id))?;
        if value.contains('\0') {
            return Err(HostError::NulInText);
        }
        let key = hwnd.0 as usize;
        let same = read_edit(hwnd).as_deref() == Some(value);
        let was_bound = self
            .with_input(|i| {
                let was = core::mem::replace(&mut i.edits.get_mut(&key)?.bound, same);
                if same {
                    i.bind_edit(key, id);
                }
                Some(was)
            })
            .ok_or(HostError::NotTextInput(id))?;
        if same {
            return Ok(());
        }
        let text = wide(value);
        // SAFETY: `hwnd` is a projected child of this host and `text` is NUL-terminated.
        let res = unsafe { SetWindowTextW(hwnd, PCWSTR(text.as_ptr())) };
        self.with_input_mut(|i| {
            if res.is_ok() {
                i.bind_edit(key, id);
            } else if let Some(e) = i.edits.get_mut(&key) {
                e.bound = was_bound;
            }
        });
        res.map_err(HostError::from)
    }

    /// Drain the latest native value for one changed bound EDIT control.
    /// Forward the value to the app model by node ID before syncing it back.
    /// Consecutive edits to the same control coalesce. Win32 owns its caret and selection.
    pub fn next_text_edit(&mut self) -> Option<(NodeId, String)> {
        match self.take_control_input(|event| matches!(event, ControlInput::Edit(..)))? {
            ControlInput::Edit(id, text) => Some((id, text)),
            _ => unreachable!("filtered for edits"),
        }
    }

    /// Drain the next native value (0..1) of a changed trackbar.
    /// Consecutive changes to the same control coalesce.
    pub fn next_slider_value(&mut self) -> Option<(NodeId, f64)> {
        match self.take_control_input(|event| matches!(event, ControlInput::Slider(..)))? {
            ControlInput::Slider(id, value) => Some((id, value)),
            _ => unreachable!("filtered for sliders"),
        }
    }

    fn take_control_input(&self, matches: impl Fn(&ControlInput) -> bool) -> Option<ControlInput> {
        self.with_input(|input| {
            let mut queue = input
                .win32_input
                .lock()
                .expect("native input queue poisoned");
            let index = queue.iter().position(&matches)?;
            queue.remove(index)
        })
    }

    fn with_input<T>(&self, f: impl FnOnce(&mut ControlEvents) -> Option<T>) -> Option<T> {
        INPUT.with(|m| f(m.borrow_mut().get_mut(&(self.root.0 as usize))?))
    }

    fn with_input_mut(&self, f: impl FnOnce(&mut ControlEvents)) {
        self.with_input(|i| {
            f(i);
            Some(())
        });
    }

    fn slider_position(&self, hwnd: HWND, value: f64) -> isize {
        self.with_input(|input| input.win32_slider_scales.get(&(hwnd.0 as usize)).copied())
            .unwrap_or_default()
            .position(value)
    }

    fn sync_slider_range(&self, hwnd: HWND, node: &AccessNode) {
        let Some((value, bounds)) = node.value.zip(node.value_range) else {
            return;
        };
        let range = crate::NumericRange::from(bounds);
        let scale = TrackbarScale::new(range, bounds.2);
        self.with_input_mut(|input| {
            input.win32_slider_scales.insert(hwnd.0 as usize, scale);
        });
        // SAFETY: hwnd is a live trackbar. These messages carry only integer parameters.
        unsafe {
            if send(hwnd, TBM_GETRANGEMAX, 0, 0) != scale.maximum {
                send(hwnd, TBM_SETRANGEMAX, 1, scale.maximum);
            }
            send(hwnd, TBM_SETLINESIZE, 0, 1);
            send(hwnd, TBM_SETPAGESIZE, 0, 10.min(scale.maximum));
            let expected = scale.position(range.normalize(value));
            if send(hwnd, TBM_GETPOS, 0, 0) != expected {
                send(hwnd, TBM_SETPOS, 1, expected);
            }
        }
    }

    fn apply_value(&self, hwnd: HWND, node: &NodeSnapshot) {
        let pos = (node.value.clamp(0.0, 1.0) * 100.0) as usize;
        // SAFETY: `hwnd` is a projected child; control messages pass integer values only.
        unsafe {
            match node.kind {
                Kind::Checkbox => {
                    send(hwnd, BM_SETCHECK, node.checked as usize, 0);
                }
                Kind::Slider => {
                    send(hwnd, TBM_SETPOS, 1, self.slider_position(hwnd, node.value));
                }
                Kind::Progress => {
                    send(hwnd, PBM_SETPOS, pos, 0);
                }
                _ => {}
            }
        }
    }

    fn apply_state(&self, hwnd: HWND, node: &NodeSnapshot, bounds: Rect) {
        let [x, y, w, h] = Self::physical_rect(bounds, self.scale);
        let bound = node.kind == Kind::TextInput
            && self.with_input(|i| Some(i.is_bound_edit(hwnd.0 as usize))) == Some(true);
        // SAFETY: `hwnd` is a projected child; UTF-16 buffers outlive calls.
        unsafe {
            let _ = MoveWindow(hwnd, x, y, w, h, true);
            if matches!(
                node.kind,
                Kind::Label | Kind::Button | Kind::Checkbox | Kind::TextInput
            ) && !bound
            {
                let text = wide(text_value(node));
                let _ = SetWindowTextW(hwnd, PCWSTR(text.as_ptr()));
            }
        }
        self.apply_value(hwnd, node);
    }
}

impl NativeHost for Win32Host {
    fn reconcile_value(&mut self, node: &NodeSnapshot) {
        let Some(hwnd) = self.hwnd_of(node.id) else {
            return;
        };
        let (message, expected) = match node.kind {
            Kind::Checkbox => (BM_GETCHECK, isize::from(node.checked)),
            Kind::Slider => (TBM_GETPOS, self.slider_position(hwnd, node.value)),
            _ => return,
        };
        // SAFETY: hwnd is a live projected control of the corresponding kind.
        if unsafe { send(hwnd, message, 0, 0) } != expected {
            self.apply_value(hwnd, node);
        }
    }

    fn set_control_state(&mut self, node: &irui_core::tree::AccessNode) {
        let Some(hwnd) = self.hwnd_of(node.id) else {
            return;
        };
        if self.with_input(|input| Some(input.sliders.contains_key(&(hwnd.0 as usize))))
            == Some(true)
        {
            self.sync_slider_range(hwnd, node);
        }
        if self.custom_nodes.contains_key(&node.id) {
            let key = hwnd.0 as usize;
            if node.role == AccessRole::Slider && node.value_range.is_some() {
                let scale = self.scale;
                let exists = CANVAS_ACCESS.with(|states| states.borrow().contains_key(&key));
                if !exists {
                    let Some(queue) = self.with_input(|input| Some(input.win32_input.clone()))
                    else {
                        return;
                    };
                    let adapter = accesskit_windows::Adapter::new(
                        windows_accesskit::Win32::Foundation::HWND(hwnd.0),
                        // SAFETY: called on the owner thread of this live HWND.
                        unsafe { GetFocus() == hwnd },
                        CanvasActionSender {
                            queue,
                            root: self.root.0 as usize,
                        },
                    );
                    CANVAS_ACCESS.with(|states| {
                        states.borrow_mut().insert(
                            key,
                            CanvasAccess {
                                adapter,
                                node: node.clone(),
                                scale,
                            },
                        );
                    });
                } else {
                    let events = CANVAS_ACCESS.with(|states| {
                        let mut states = states.borrow_mut();
                        let state = states.get_mut(&key)?;
                        if state.node == *node && state.scale == scale {
                            return None;
                        }
                        state.node = node.clone();
                        state.scale = scale;
                        state
                            .adapter
                            .update_if_active(|| canvas_tree(node, scale, false))
                    });
                    if let Some(events) = events {
                        events.raise();
                    }
                }
            } else {
                CANVAS_ACCESS.with(|states| states.borrow_mut().remove(&key));
            }
        }
        // SAFETY: the host owns the live HWND; styles and control messages carry integers.
        unsafe {
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(hwnd, !node.disabled);
            let mut style = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::GWL_STYLE,
            );
            if node.focusable && !node.disabled {
                style |= WS_TABSTOP.0 as isize;
            } else {
                style &= !(WS_TABSTOP.0 as isize);
            }
            // Radio selection is driven by the model. BS_RADIOBUTTON also
            // avoids native auto-grouping across distinct IRUI groups.
            let current = style as usize & 0xF;
            if matches!(
                current,
                BS_AUTOCHECKBOX_STYLE | BS_AUTO3STATE | BS_RADIOBUTTON
            ) {
                let button_style = if node.role == AccessRole::RadioButton {
                    BS_RADIOBUTTON
                } else {
                    BS_AUTO3STATE
                };
                if current != button_style {
                    send(hwnd, BM_SETSTYLE, button_style, 1);
                    style = (style & !0xF) | button_style as isize;
                }
                send(
                    hwnd,
                    BM_SETCHECK,
                    if node.checked_mixed && button_style != BS_RADIOBUTTON {
                        BST_INDETERMINATE
                    } else {
                        usize::from(node.checked.unwrap_or(false))
                    },
                    0,
                );
            }
            windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::GWL_STYLE,
                style,
            );
        }
    }

    fn set_custom_image(&mut self, id: NodeId, image: &ImageData) -> Result<(), HostError> {
        let hwnd = self
            .hwnd_of(id)
            .ok_or_else(|| HostError::Runtime("custom HWND is absent".into()))?;
        let (x, y) = self.origins.get(&id).copied().unwrap_or_default();
        CANVASES.with(|canvases| {
            let mut canvases = canvases.borrow_mut();
            let held_position = canvases
                .get(&(hwnd.0 as usize))
                .and_then(|canvas| canvas.held_position);
            canvases.insert(
                hwnd.0 as usize,
                Canvas {
                    id,
                    image: image.clone(),
                    origin: Point::new(x, y),
                    scale: self.scale,
                    held_position,
                },
            );
        });
        // SAFETY: host owns this HWND; WM_PAINT reads an owned bounded bitmap.
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        Ok(())
    }
    fn upsert(&mut self, node: &NodeSnapshot) {
        self.origins.insert(node.id, (node.rect.x, node.rect.y));
        let bounds = relative_rect(&self.origins, node);
        if let Some(hwnd) = self.map.get(&node.id).copied() {
            if node.kind == Kind::Custom {
                CANVASES.with(|canvases| {
                    if let Some(canvas) = canvases.borrow_mut().get_mut(&(hwnd.0 as usize)) {
                        canvas.origin = Point::new(node.rect.x, node.rect.y);
                    }
                });
            }
            self.apply_node_font(hwnd, node);
            self.logical_bounds.insert(node.id, bounds);
            self.apply_state(hwnd, node, bounds);
            return;
        }
        let parent = node
            .parent
            .and_then(|p| self.map.get(&p).copied())
            .unwrap_or(self.root);
        let (class_name, extra) = kind_class(node.kind);
        let (class, text) = (wide(class_name), wide(text_value(node)));
        let mut style = WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | extra);
        if matches!(
            node.kind,
            Kind::Button | Kind::Checkbox | Kind::TextInput | Kind::Slider
        ) {
            style |= WS_TABSTOP;
        }
        let ex = if matches!(node.kind, Kind::Container | Kind::Custom) {
            WS_EX_CONTROLPARENT
        } else {
            Default::default()
        };
        let [x, y, w, h] = Self::physical_rect(bounds, self.scale);
        // SAFETY: NUL-terminated UTF-16 buffers outlive CreateWindowExW; `parent` is live.
        let hwnd = unsafe {
            CreateWindowExW(
                ex,
                PCWSTR(class.as_ptr()),
                PCWSTR(text.as_ptr()),
                style,
                x,
                y,
                w,
                h,
                Some(parent),
                None,
                None,
                None,
            )
        };
        match hwnd {
            Ok(h) => {
                self.map.insert(node.id, h);
                self.logical_bounds.insert(node.id, bounds);
                Self::send_font(h, self.font.as_ref());
                self.apply_node_font(h, node);
                self.with_input_mut(|i| i.register(h.0 as usize, node.kind, node.id));
                if node.kind == Kind::Checkbox {
                    // SAFETY: the new button belongs to this thread, and the callback
                    // removes itself when Windows destroys the button.
                    if !unsafe { SetWindowSubclass(h, Some(checkable_focus_proc), 0, 0).as_bool() }
                    {
                        eprintln!("irui-backend-os: cannot install checkable focus filter");
                    }
                }
                if node.kind == Kind::Slider {
                    // SAFETY: `h` is a newly created trackbar control.
                    unsafe { send(h, TBM_SETRANGE, 1, DEFAULT_TRACKBAR_POSITIONS << 16) };
                }
                self.apply_value(h, node);
                if node.kind == Kind::Custom {
                    self.custom_nodes.insert(node.id, ());
                }
            }
            Err(e) => eprintln!("irui-backend-os: create {:?} failed: {e}", node.kind),
        }
    }

    fn remove(&mut self, id: NodeId) {
        self.origins.remove(&id);
        self.logical_bounds.remove(&id);
        self.custom_nodes.remove(&id);
        if let Some(hwnd) = self.map.remove(&id) {
            CANVASES.with(|canvases| canvases.borrow_mut().remove(&(hwnd.0 as usize)));
            CANVAS_ACCESS.with(|states| states.borrow_mut().remove(&(hwnd.0 as usize)));
            self.with_input_mut(|i| i.remove(hwnd.0 as usize, id));
            // SAFETY: `hwnd` was removed from host map and queues before destruction.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            self.control_fonts.remove(&id);
        }
    }
}

impl Drop for Win32Host {
    fn drop(&mut self) {
        CANVASES.with(|canvases| {
            let mut canvases = canvases.borrow_mut();
            for hwnd in self.map.values() {
                canvases.remove(&(hwnd.0 as usize));
            }
        });
        CANVAS_ACCESS.with(|states| {
            let mut states = states.borrow_mut();
            for hwnd in self.map.values() {
                states.remove(&(hwnd.0 as usize));
            }
        });
        INPUT.with(|m| m.borrow_mut().remove(&(self.root.0 as usize)));
        // SAFETY: host owns `root` and removed its input state above; the
        // font is deleted after the controls using it are destroyed.
        unsafe {
            let _ = DestroyWindow(self.root);
        }
    }
}

/// The text a control should show: an empty text field's placeholder (drawn
/// in [`PLACEHOLDER_FG`]) is not a value, so a native EDIT shows nothing.
fn text_value(node: &NodeSnapshot) -> &str {
    if node.kind == Kind::TextInput && node.style.fg == Color::from_hex(PLACEHOLDER_FG) {
        ""
    } else {
        &node.text
    }
}

/// Opt the process into per-monitor DPI awareness (v2) once, so windows get
/// `WM_DPICHANGED` and real pixel sizes instead of bitmap-stretched output.
/// Has no effect if the process already chose a mode (for example in its
/// manifest).
pub fn enable_dpi_awareness() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    // SAFETY: takes a constant awareness context and no pointers.
    ONCE.call_once(|| unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    });
}

/// A thread-safe callback that wakes `root`'s message loop.
fn waker(root: HWND) -> impl Fn() + Copy + Send + Sync + 'static {
    let root = root.0 as isize;
    move || {
        // SAFETY: PostMessageW only queues integers; a destroyed window
        // makes it fail harmlessly.
        let _ = unsafe {
            PostMessageW(
                Some(HWND(root as *mut core::ffi::c_void)),
                WM_IRUI_WAKE,
                WPARAM(0),
                LPARAM(0),
            )
        };
    }
}

/// An IRUI [`App`] running in a native Win32 window: the [`Projector`]
/// mirrors each frame onto Win32 controls and the message loop turns control
/// events back into frames.
///
/// Native controls report clicks (buttons, checkboxes), text edits and
/// slider moves. Custom widgets use bounded raster canvases with captured
/// pointer gestures. Use the `window` runner (`irui::run`) for complete scene
/// styling and custom-widget accessibility.
pub struct Win32App<P: Program> {
    _wakeup_guard: WakeupGuard,
    /// The running app; its model and stats are public.
    pub app: App<P>,
    projector: Projector<Win32Host>,
    native_focus: Option<NodeId>,
    pointer_input: FrameInput,
    pointer_owner: Option<NodeId>,
    error: Option<HostError>,
    /// Loopback endpoint for tests and AI agents (`IRUI_AUTOMATION=1`).
    #[cfg(feature = "automation")]
    automation: Option<irui_frontends::automation::Automation>,
}

impl<P: Program> Win32App<P> {
    /// Open a window titled `title` whose client area is `size` logical
    /// pixels, run the first frame and project it.
    pub fn new(model: P::Model, title: &str, size: Size) -> Result<Self, HostError> {
        let mut host = Win32Host::new(title, size.w as u32, size.h as u32)?;
        // SAFETY: the host owns `root`.
        host.set_dpi(unsafe { GetDpiForWindow(host.root) });
        host.set_client_size(size);
        let wake = waker(host.root);
        let wakeup_guard = register_wakeup_guard(wake);
        let mut me = Self {
            _wakeup_guard: wakeup_guard,
            app: App::new(model, size),
            projector: Projector::new(host, (size.w, size.h)),
            native_focus: None,
            pointer_input: FrameInput::default(),
            pointer_owner: None,
            error: None,
            #[cfg(feature = "automation")]
            automation: match irui_frontends::automation::Automation::from_env(wake) {
                Some(Ok(a)) => Some(a),
                Some(Err(e)) => {
                    eprintln!("irui automation: {e}");
                    None
                }
                None => None,
            },
        };
        me.app.set_cpu_render(false);
        me.app.collect_native_text_bindings();
        me.app.set_waker(wake);
        me.sync_size();
        me.app.frame(&FrameInput::default());
        me.project()?;
        me.projector.host().with_input_mut(|i| i.resized = false);
        Ok(me)
    }

    /// Start the loopback automation endpoint on `addr` (for example
    /// `"127.0.0.1:0"`) and return the bound address. [`Win32App::new`]
    /// already starts it when `IRUI_AUTOMATION` is set; this is for hosts and
    /// tests that choose the address themselves. Requests are answered on
    /// the UI thread inside [`Win32App::pump`].
    #[cfg(feature = "automation")]
    pub fn enable_automation(
        &mut self,
        addr: impl std::net::ToSocketAddrs,
    ) -> std::io::Result<std::net::SocketAddr> {
        let wake = waker(self.projector.host().root);
        let auto = irui_frontends::automation::Automation::bind(addr, wake)?;
        let bound = auto.local_addr();
        self.automation = Some(auto);
        Ok(bound)
    }

    /// The projected native host.
    pub fn host(&mut self) -> &mut Win32Host {
        self.projector.host()
    }

    /// Retrieve a projection failure after `pump` returns false. Normal window
    /// close and application exit requests leave this empty.
    pub fn take_error(&mut self) -> Option<HostError> {
        self.error.take()
    }

    /// Run until the window is closed.
    pub fn run(mut self) -> Result<(), HostError> {
        while self.pump(true) {}
        self.error.take().map_or(Ok(()), Err)
    }

    /// Handle pending window messages and run the frames they call for.
    /// With `wait`, first sleep until a message arrives or the app's next
    /// deadline ([`App::wake_deadline`]) passes. Returns `false` once the
    /// window has been closed.
    pub fn pump(&mut self, wait: bool) -> bool {
        if wait {
            let timeout = match self.app.wake_deadline() {
                None => u32::MAX, // INFINITE
                Some(t) => t
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .min(u32::MAX as u128 - 1) as u32,
            };
            if timeout > 0 {
                // SAFETY: waits on the thread's message queue only.
                unsafe {
                    MsgWaitForMultipleObjectsEx(None, timeout, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                }
            }
        }
        let mut msg = MSG::default();
        // SAFETY: `msg` outlives each call; messages are for this thread.
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            if msg.message == WM_QUIT {
                return false;
            }
            if !self.projector.host().handle_tab(&msg) {
                // SAFETY: `msg` was filled in by PeekMessageW.
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
        let host = self.projector.host();
        let (closed, resized, woke) = host
            .with_input(|i| {
                Some((
                    i.close_requested,
                    core::mem::take(&mut i.resized),
                    core::mem::take(&mut i.woke),
                ))
            })
            .unwrap_or((true, false, false));
        if closed {
            return false;
        }
        let inputs = host
            .with_input(|input| {
                Some(core::mem::take(
                    &mut *input
                        .win32_input
                        .lock()
                        .expect("native input queue poisoned"),
                ))
            })
            .unwrap_or_default();
        let focus = host.focused_node();
        let focus_changed = core::mem::replace(&mut self.native_focus, focus) != focus;
        if focus_changed {
            self.app.queue_native_focus(focus);
        }
        if resized {
            self.sync_size();
        }
        let due = self
            .app
            .wake_deadline()
            .is_some_and(|t| t <= Instant::now());
        // A frame can change a raw binding without changing the displayed
        // snapshot (for example, two passwords with the same length).
        let mut framed = false;
        if inputs.is_empty() && (resized || focus_changed || woke || due) {
            self.app.frame(&self.pointer_input);
            framed = true;
        }
        for event in inputs {
            let mut input = self.pointer_input.clone();
            match event {
                ControlInput::CanvasAction(request) => {
                    if request.action == accesskit::Action::Focus {
                        let id = request.target_node.0;
                        let host = self.projector.host();
                        if let Some(hwnd) = host.hwnd_of(id).filter(|&hwnd| canvas_can_focus(hwnd))
                        {
                            focus_canvas(hwnd);
                            let focus = host.focused_node();
                            self.native_focus = focus;
                            self.app.queue_native_focus(focus);
                        }
                    } else if let Some(value) =
                        irui_frontends::extend::accesskit_widget_action(&self.app, request)
                    {
                        input.access_value = Some(value);
                    } else {
                        continue;
                    }
                }
                ControlInput::Click(id) => input.access_click = Some(id),
                ControlInput::Edit(id, text) => {
                    input.access_value = Some((id, AccessValue::Text(text)))
                }
                ControlInput::Slider(id, value) => {
                    input.access_value = Some((
                        id,
                        AccessValue::Number(crate::native_app::numeric_value(
                            &self.projector,
                            id,
                            value,
                        )),
                    ))
                }
                ControlInput::Pointer(id, position, pressed, down) => {
                    if !pressed && self.pointer_owner != Some(id) {
                        continue;
                    }
                    self.pointer_owner = down.then_some(id);
                    input.mouse = Some(position);
                    input.click_edge = pressed;
                    input.mouse_down = down;
                    self.pointer_input = FrameInput {
                        mouse: Some(position),
                        mouse_down: down,
                        ..Default::default()
                    };
                }
            }
            self.app.frame(&input);
            framed = true;
        }
        #[cfg(feature = "automation")]
        if let Some(automation) = &self.automation {
            automation.poll_with(&mut self.app, |app, input| {
                app.frame(input);
                framed = true;
            });
        }
        if framed {
            if let Err(error) = self.project() {
                eprintln!("irui: native graphics projection failed: {error}");
                self.error = Some(error);
                return false;
            }
        }
        !self.app.exit_requested()
    }

    /// Match the app's logical viewport and the host's scale to the window.
    fn sync_size(&mut self) {
        let host = self.projector.host();
        // SAFETY: the host owns `root`.
        let dpi = unsafe { GetDpiForWindow(host.root) };
        if (dpi as f32 / USER_DEFAULT_DPI as f32 - host.scale).abs() > f32::EPSILON {
            host.set_dpi(dpi);
        }
        let (s, (w, h)) = (host.scale, host.client_size());
        if w > 0 && h > 0 {
            let logical = Size::new(w as f32 / s, h as f32 / s);
            if logical != self.app.viewport {
                self.app.resize(logical);
            }
        }
    }

    fn project(&mut self) -> Result<(), HostError> {
        let snap = self.app.arena_snapshot();
        self.projector
            .apply_accessible_snapshot(&snap, &self.app.accessibility_tree());
        if let Some(id) = self.pointer_owner.filter(|id| {
            !self
                .projector
                .state()
                .get(id)
                .is_some_and(|node| node.kind == Kind::Custom)
        }) {
            self.pointer_owner = None;
            self.pointer_input = FrameInput::default();
            self.app.cancel_pointer_capture(id);
        }
        for n in snap.iter().filter(|n| n.kind == Kind::TextInput) {
            let Some((value, masked)) = self.app.native_text_binding(n.id) else {
                continue;
            };
            if let Some(hwnd) = self.projector.host().hwnd_of(n.id) {
                let character = if masked { PASSWORD_CHARACTER } else { 0 };
                // SAFETY: hwnd is this host's EDIT; these messages use integer values.
                unsafe {
                    if send(hwnd, EM_GETPASSWORDCHAR, 0, 0) as usize != character {
                        send(hwnd, EM_SETPASSWORDCHAR, character, 0);
                    }
                }
            }
            if let Err(error) = self.projector.host().set_text_input_value(n.id, value) {
                eprintln!("Win32 could not synchronize text input {}: {error}", n.id);
            }
        }
        for (id, image) in self
            .app
            .projected_images_where(|id| {
                self.projector
                    .state()
                    .get(&id)
                    .is_some_and(|node| node.kind == Kind::Custom)
            })
            .map_err(|error| HostError::Runtime(error.into()))?
        {
            self.projector.install_image(id, image)?;
        }
        Ok(())
    }
}

/// Run `P` in a native Win32 window until it is closed. `size` is the
/// client area in logical pixels; the window follows the monitor's DPI.
pub fn run<P: Program>(model: P::Model, title: &str, size: Size) -> Result<(), HostError> {
    Win32App::<P>::new(model, title, size)?.run()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{test_snap as s, Projector, MAX_PENDING};
    use irui_core::core::{Size, Style};
    use irui_frontends::effect::Task;
    use irui_frontends::ui::{FrameInput, Program, TestHarness, Ui};
    use windows::Win32::UI::Controls::{EM_GETSEL, EM_REPLACESEL, EM_SETSEL};
    use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetMenuItemCount, GetMenuItemID, GetSubMenu, GetWindowRect, IsWindow, BM_CLICK, WM_CHAR,
        WM_GETFONT,
    };

    // Showing another test window can deactivate the window whose focus is
    // being checked. Keep every native window alive under the same lock.
    static WINDOW_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn custom_canvas_paints_real_pixels_and_pointer_drags_reach_the_model() {
        use irui_core::creative_models::KnobState;
        use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
        let _window_lock = WINDOW_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        struct Knob;
        impl Program for Knob {
            type Model = KnobState;
            type Msg = ();
            fn update(_: &mut KnobState, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(model: &mut KnobState, ui: &mut Ui<'_, ()>) {
                ui.knob("Gain", model, Style::default().size(64.0, 64.0));
            }
        }
        let mut native = Win32App::<Knob>::new(
            KnobState::new(0.0, 1.0, 0.5),
            "custom graphics",
            Size::new(180.0, 180.0),
        )
        .unwrap();
        let (id, image) = native.app.projected_images().unwrap().remove(0);
        let hwnd = native.host().hwnd_of(id).unwrap();
        // SAFETY: HWND is owned by the live native app; paint and DC use stay on this test's UI thread.
        unsafe {
            send(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::WM_PAINT,
                0,
                0,
            );
            let dc = GetDC(Some(hwnd));
            let mut bounds = RECT::default();
            GetClientRect(hwnd, &mut bounds).unwrap();
            let pixel = GetPixel(dc, bounds.right / 2, bounds.bottom / 2).0;
            let _ = ReleaseDC(Some(hwnd), dc);
            let expected = &image.rgba()[(32 * 64 + 32) * 4..][..3];
            assert_eq!(
                pixel,
                u32::from(expected[0])
                    | (u32::from(expected[1]) << 8)
                    | (u32::from(expected[2]) << 16)
            );
            send(hwnd, 0x0201, 1, (4 << 16) | 32);
            for x in 33..61 {
                send(hwnd, 0x0200, 1, (32 << 16) | x);
            }
            send(hwnd, 0x0202, 0, (32 << 16) | 60);
        }
        assert!(native.pump(false));
        assert_ne!(native.app.model.value, 0.5);
        // SAFETY: the test owns this live custom child on the UI thread.
        unsafe {
            send(hwnd, 0x0201, 1, (32 << 16) | 32);
        }
        native.pump(false);
        assert!(native.pointer_input.mouse_down);
        // SAFETY: simulate capture transfer before the button-up reaches this child.
        unsafe {
            send(hwnd, 0x0215, 0, 0);
        }
        native.pump(false);
        assert!(!native.pointer_input.mouse_down);
        assert!(native.error.is_none());

        use windows::Win32::System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
            COINIT_MULTITHREADED,
        };
        use windows::Win32::UI::Accessibility::{
            CUIAutomation, IUIAutomation, IUIAutomationRangeValuePattern, UIA_RangeValuePatternId,
        };
        let child = hwnd.0 as usize;
        let reader = std::thread::spawn(move || {
            // SAFETY: the reader uses its own COM apartment. The UI thread pumps until it
            // completes, keeping the native child and its UI Automation provider alive.
            unsafe {
                CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
                {
                    let automation: IUIAutomation =
                        CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).unwrap();
                    let element = automation.ElementFromHandle(HWND(child as *mut _)).unwrap();
                    assert_eq!(
                        String::from_utf16_lossy(&element.CurrentName().unwrap()),
                        "Gain"
                    );
                    let range: IUIAutomationRangeValuePattern = element
                        .GetCurrentPatternAs(UIA_RangeValuePatternId)
                        .unwrap();
                    assert_eq!(range.CurrentMinimum().unwrap(), 0.0);
                    assert_eq!(range.CurrentMaximum().unwrap(), 1.0);
                    range.SetValue(0.25).unwrap();
                }
                CoUninitialize();
            }
        });
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while !reader.is_finished() {
            assert!(Instant::now() < deadline, "UI Automation query stalled");
            native.pump(false);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        reader.join().unwrap();
        native.pump(false);
        assert_eq!(native.app.model.value, 0.25);
        // SAFETY: the test posts keyboard input to its live canvas and pumps on the UI thread.
        unsafe {
            let _ = SetFocus(Some(hwnd));
            PostMessageW(
                Some(hwnd),
                WM_KEYDOWN,
                WPARAM(
                    windows::Win32::UI::Input::KeyboardAndMouse::VK_RIGHT
                        .0
                        .into(),
                ),
                LPARAM(0),
            )
            .unwrap();
        }
        native.pump(false);
        assert!((native.app.model.value - 0.26).abs() < 0.000_01);

        let mut moved = native
            .app
            .arena_snapshot()
            .into_iter()
            .find(|node| node.id == id)
            .unwrap();
        moved.rect.x += 13.0;
        moved.rect.y += 17.0;
        native.host().upsert(&moved);
        native.host().set_dpi(144);
        CANVASES.with(|canvases| {
            let canvases = canvases.borrow();
            let canvas = &canvases[&(hwnd.0 as usize)];
            assert_eq!(canvas.origin, Point::new(moved.rect.x, moved.rect.y));
            assert_eq!(canvas.scale, 1.5);
        });
    }

    #[test]
    fn canvas_keys_reach_the_owning_window_and_keep_event_order() {
        use irui_core::creative_models::KnobState;
        use windows::Win32::UI::Input::KeyboardAndMouse::VK_RIGHT;
        let _window_lock = WINDOW_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        struct Knob;
        impl Program for Knob {
            type Model = KnobState;
            type Msg = ();
            fn update(_: &mut KnobState, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(model: &mut KnobState, ui: &mut Ui<'_, ()>) {
                ui.knob("Gain", model, Style::default().size(64.0, 64.0));
                if ui.button("Reset") {
                    model.value = 0.0;
                }
            }
        }
        let size = Size::new(180.0, 180.0);
        let initial = KnobState::new(0.0, 1.0, 0.5);
        let mut first = Win32App::<Knob>::new(initial, "first", size).unwrap();
        let mut second = Win32App::<Knob>::new(initial, "second", size).unwrap();
        let tree = second.app.accessibility_tree();
        let id = |label: &str| tree.iter().find(|node| node.label == label).unwrap().id;
        let knob = second.host().hwnd_of(id("Gain")).unwrap();
        let button = second.host().hwnd_of(id("Reset")).unwrap();
        // SAFETY: both HWNDs are controls owned by the second app on this UI thread.
        unsafe {
            PostMessageW(Some(knob), WM_KEYDOWN, WPARAM(VK_RIGHT.0.into()), LPARAM(0)).unwrap();
        }
        assert!(first.pump(false));
        assert_eq!(first.app.model.value, 0.5);
        assert!(second.pump(false));
        assert!((second.app.model.value - 0.51).abs() < 0.000_01);
        // SAFETY: both messages target the second app's live controls.
        unsafe {
            PostMessageW(Some(knob), WM_KEYDOWN, WPARAM(VK_RIGHT.0.into()), LPARAM(0)).unwrap();
            PostMessageW(Some(button), BM_CLICK, WPARAM(0), LPARAM(0)).unwrap();
        }
        assert!(second.pump(false));
        assert_eq!(second.app.model.value, 0.0);
    }

    #[test]
    fn radio_focus_does_not_activate_and_click_activates_once() {
        let _window_lock = WINDOW_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        struct Choices;
        impl Program for Choices {
            type Model = (bool, u32);
            type Msg = ();
            fn update(_: &mut Self::Model, _: ()) -> Task<()> {
                Task::none()
            }
            fn view((selected, activations): &mut Self::Model, ui: &mut Ui<'_, ()>) {
                ui.radio_value(selected, false, "First");
                if ui.radio("Second", *selected) {
                    *selected = true;
                    *activations += 1;
                }
            }
        }
        let mut w =
            Win32App::<Choices>::new((false, 0), "Radio focus", Size::new(240.0, 120.0)).unwrap();
        let tree = w.app.accessibility_tree();
        let id = |label| tree.iter().find(|n| n.label == label).unwrap().id;
        let first = w.host().hwnd_of(id("First")).unwrap();
        let second = w.host().hwnd_of(id("Second")).unwrap();
        // SAFETY: both HWNDs are live controls on this UI thread.
        unsafe {
            let _ = SetFocus(Some(first));
            let _ = SetFocus(Some(second));
            assert_eq!(GetFocus(), second);
        }
        assert!(w.pump(false));
        assert_eq!(w.app.model, (false, 0));
        // SAFETY: these HWNDs still belong to the same host.
        unsafe {
            let _ = SetFocus(Some(first));
            send(second, BM_CLICK, 0, 0);
        }
        assert!(w.pump(false));
        assert_eq!(w.app.model, (true, 1));
        assert!(w.pump(false));
        assert_eq!(w.app.model, (true, 1));
    }

    #[test]
    fn native_checkbox_edit_and_slider_bridge() {
        let _window_lock = WINDOW_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        struct BoolForm;
        impl Program for BoolForm {
            type Model = bool;
            type Msg = ();
            fn update(_: &mut bool, _: ()) -> Task<Self::Msg> {
                Task::none()
            }
            fn view(c: &mut bool, ui: &mut Ui<'_, ()>) {
                ui.checkbox(c, "Remember");
            }
        }
        let mut app = TestHarness::<BoolForm>::new(false, Size::new(320.0, 200.0));
        let tree = app.app.arena_snapshot();
        let id = tree.iter().find(|n| n.kind == Kind::Checkbox).unwrap().id;
        let mut p = Projector::new(Win32Host::new("cb", 320, 200).unwrap(), (320.0, 200.0));
        p.apply_snapshot(&tree);
        let hwnd = p.host().hwnd_of(id).unwrap();
        let checked = || unsafe { send(hwnd, BM_GETCHECK, 0, 0) != 0 };
        assert!(!checked());
        for want in [true, false] {
            unsafe { send(hwnd, BM_CLICK, 0, 0) };
            let act = p.host().next_button_click();
            assert_eq!(act, Some(id));
            app.frame(&FrameInput {
                access_click: act,
                ..Default::default()
            });
            p.apply_snapshot(&app.app.arena_snapshot());
            assert_eq!(
                (app.app.model, checked(), p.host().next_button_click()),
                (want, want, None)
            );
        }

        struct StrForm;
        impl Program for StrForm {
            type Model = String;
            type Msg = String;
            fn update(m: &mut String, v: String) -> Task<Self::Msg> {
                *m = v;
                Task::none()
            }
            fn view(m: &mut String, ui: &mut Ui<'_, String>) {
                ui.text_input(m, "Placeholder", Style::default());
            }
        }
        let mut eapp = TestHarness::<StrForm>::new(String::new(), Size::new(320.0, 200.0));
        let etree = eapp.app.arena_snapshot();
        let mut field = etree
            .iter()
            .find(|n| n.kind == Kind::TextInput)
            .unwrap()
            .clone();
        let eid = field.id;
        let mut ep = Projector::new(Win32Host::new("ed", 320, 200).unwrap(), (320.0, 200.0));
        ep.apply_snapshot(&etree);
        let ehwnd = ep.host().hwnd_of(eid).unwrap();
        // The placeholder is not a value: the native EDIT starts empty.
        assert_eq!(read_edit(ehwnd).unwrap_or_default(), "");
        ep.host().set_text_input_value(eid, "AB").unwrap();
        assert!(ep.host().set_text_input_value(eid, "a\0b").is_err());
        let sel = || unsafe { send(ehwnd, EM_GETSEL, 0, 0) };
        unsafe {
            let _ = SetFocus(Some(ehwnd));
            send(ehwnd, EM_SETSEL, 1, 2);
        }
        assert_eq!((sel(), ep.host().focused_node()), (0x0002_0001, Some(eid)));
        field.rect.w += 8.0;
        let upd: Vec<_> = etree
            .into_iter()
            .map(|n| if n.id == eid { field.clone() } else { n })
            .collect();
        ep.apply_snapshot(&upd);
        ep.host().set_text_input_value(eid, "AB").unwrap();
        assert_eq!(
            (
                read_edit(ehwnd).unwrap_or_default(),
                sel(),
                ep.host().next_text_edit()
            ),
            ("AB".into(), 0x0002_0001, None)
        );
        let u16s = wide("é🙂");
        unsafe {
            send(ehwnd, EM_REPLACESEL, 1, u16s.as_ptr() as isize);
            send(ehwnd, WM_CHAR, b'!' as usize, 1);
        }
        let (cid, val) = ep.host().next_text_edit().unwrap();
        assert_eq!(
            (cid, val.as_str(), ep.host().next_text_edit()),
            (eid, "Aé🙂!", None)
        );
        eapp.app.dispatch(val);
        eapp.frame(&FrameInput::default());
        ep.apply_snapshot(&eapp.app.arena_snapshot());
        ep.host()
            .set_text_input_value(eid, &eapp.app.model)
            .unwrap();
        assert_eq!((sel(), ep.host().next_text_edit()), (0x0005_0005, None));
        unsafe { send(ehwnd, WM_CHAR, b'?' as usize, 1) };
        ep.apply_snapshot(&[]);
        assert_eq!(ep.host().next_text_edit(), None);

        struct Vol;
        impl Program for Vol {
            type Model = f64;
            type Msg = f64;
            fn update(m: &mut f64, v: f64) -> Task<Self::Msg> {
                *m = v;
                Task::none()
            }
            fn view(m: &mut f64, ui: &mut Ui<'_, f64>) {
                let (ch, v) = ui.slider(*m, Style::default().width(200.0).height(20.0));
                if ch {
                    *m = v;
                }
            }
        }
        let mut sapp = TestHarness::<Vol>::new(0.25, Size::new(320.0, 200.0));
        let stree = sapp.app.arena_snapshot();
        let sid = stree.iter().find(|n| n.kind == Kind::Slider).unwrap().id;
        let mut sp = Projector::new(Win32Host::new("sl", 320, 200).unwrap(), (320.0, 200.0));
        sp.apply_snapshot(&stree);
        let shwnd = sp.host().hwnd_of(sid).unwrap();
        assert_eq!(unsafe { send(shwnd, TBM_GETPOS, 0, 0) }, 25);
        unsafe {
            send(shwnd, TBM_SETPOS, 1, 80);
            send(sp.host().root, WM_HSCROLL, 5, shwnd.0 as isize);
        }
        let (scid, sval) = sp.host().next_slider_value().unwrap();
        assert_eq!(
            (scid, sval, sp.host().next_slider_value()),
            (sid, 0.8, None)
        );
        sapp.app.dispatch(sval);
        sapp.frame(&FrameInput::default());
        sp.apply_snapshot(&sapp.app.arena_snapshot());
        assert_eq!(
            (
                unsafe { send(shwnd, TBM_GETPOS, 0, 0) },
                sp.host().next_slider_value()
            ),
            (80, None)
        );
    }

    #[test]
    fn win32_app_loop_drives_the_program_from_native_controls() {
        let _window_lock = WINDOW_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        #[derive(Default)]
        struct M {
            count: i32,
            name: String,
            volume: f64,
            checked: bool,
        }
        struct Form;
        impl Program for Form {
            type Model = M;
            type Msg = ();
            fn update(_: &mut M, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(m: &mut M, ui: &mut Ui<'_, ()>) {
                ui.label(format!("Count {}", m.count));
                if ui.button("Add") {
                    m.count += 1;
                }
                ui.text_input(&mut m.name, "Name", Style::default().width(160.0));
                if ui.button("Clear") {
                    m.name.clear();
                }
                ui.checkbox(&mut m.checked, "Check");
                let (ch, v) = ui.slider(m.volume, Style::default().width(160.0).height(20.0));
                if ch {
                    m.volume = v;
                }
            }
        }
        let mut w = Win32App::<Form>::new(M::default(), "loop", Size::new(320.0, 240.0)).unwrap();
        let snap = w.app.arena_snapshot();
        let id = |k: Kind, t: &str| {
            snap.iter()
                .find(|n| n.kind == k && (t.is_empty() || n.text == t))
                .unwrap()
                .id
        };
        let (label, add, clear) = (
            id(Kind::Label, "Count 0"),
            id(Kind::Button, "Add"),
            id(Kind::Button, "Clear"),
        );
        let (edit, slider) = (id(Kind::TextInput, ""), id(Kind::Slider, ""));
        let h = |w: &mut Win32App<Form>, id| w.host().hwnd_of(id).unwrap();
        let (lh, eh, sh) = (h(&mut w, label), h(&mut w, edit), h(&mut w, slider));
        assert_eq!(read_edit(eh).unwrap_or_default(), "");

        // A native click runs the handler and the settle frame shows it.
        unsafe { send(h(&mut w, add), BM_CLICK, 0, 0) };
        assert!(w.pump(false) && w.pump(false));
        assert_eq!(w.app.model.count, 1);
        assert_eq!(read_edit(lh).unwrap_or_default(), "Count 1");

        // Typing in the EDIT updates the model, and is not overwritten.
        let ann = wide("Ann");
        unsafe {
            let _ = SetWindowTextW(eh, PCWSTR(ann.as_ptr()));
        }
        assert!(w.pump(false) && w.pump(false));
        assert_eq!(
            (w.app.model.name.as_str(), read_edit(eh).unwrap_or_default()),
            ("Ann", "Ann".into())
        );
        // A change made by the program reaches the EDIT.
        unsafe { send(h(&mut w, clear), BM_CLICK, 0, 0) };
        assert!(w.pump(false) && w.pump(false));
        assert_eq!(
            (w.app.model.name.as_str(), read_edit(eh).unwrap_or_default()),
            ("", String::new())
        );

        // An edit and Clear delivered before one pump still happen in that order.
        unsafe {
            SetWindowTextW(eh, PCWSTR(ann.as_ptr())).unwrap();
            send(h(&mut w, clear), BM_CLICK, 0, 0);
        }
        assert!(w.pump(false));
        assert_eq!(w.app.model.name, "");
        assert!(w.pump(false));
        assert_eq!(read_edit(eh).unwrap(), "");

        // Moving the native trackbar sets the slider value.
        unsafe {
            send(sh, TBM_SETPOS, 1, 80);
            send(w.host().root, WM_HSCROLL, 5, sh.0 as isize);
        }
        assert!(w.pump(false));
        assert_eq!(w.app.model.volume, 0.8);

        // Each native position must survive projection, including positions
        // whose normalized value multiplies back to just below the integer.
        for position in 28..=59 {
            unsafe {
                send(sh, TBM_SETPOS, 1, position);
                send(w.host().root, WM_HSCROLL, 1, sh.0 as isize);
            }
            assert!(w.pump(false));
            assert_eq!(w.app.model.volume, position as f64 / 100.0);
            assert_eq!(unsafe { send(sh, TBM_GETPOS, 0, 0) }, position);
        }

        // The host does not present overlays or intercept F12. If the app
        // enables inspection itself, suppressed actions still restore controls.
        w.app.enable_devtools();
        unsafe {
            let f12 = WPARAM(usize::from(
                windows::Win32::UI::Input::KeyboardAndMouse::VK_F12.0,
            ));
            PostMessageW(Some(sh), WM_KEYDOWN, f12, LPARAM(0)).unwrap();
        }
        assert!(w.pump(false));
        assert!(!w.app.devtools().unwrap().inspector.enabled);
        w.app.enable_devtools().inspector.toggle();
        let checkbox = id(Kind::Checkbox, "");
        let ch = h(&mut w, checkbox);
        unsafe {
            send(ch, BM_CLICK, 0, 0);
            send(sh, TBM_SETPOS, 1, 30);
            send(w.host().root, WM_HSCROLL, 5, sh.0 as isize);
        }
        assert!(w.pump(false));
        assert!(!w.app.model.checked);
        assert_eq!(unsafe { send(ch, BM_GETCHECK, 0, 0) }, 0);
        assert_eq!(w.app.model.volume, 0.59);
        assert_eq!(w.app.devtools().unwrap().inspector.selected, Some(slider));
        assert_eq!(unsafe { send(sh, TBM_GETPOS, 0, 0) }, 59);
        w.app.disable_devtools();

        // Resizing the window resizes the app's logical viewport.
        w.host().set_client_size(Size::new(400.0, 300.0));
        assert!(w.pump(false));
        let vp = w.app.viewport;
        assert!(
            (vp.w - 400.0).abs() < 1.0 && (vp.h - 300.0).abs() < 1.0,
            "{vp:?}"
        );

        // A posted wakeup runs a frame without input.
        let frames = w.app.stats.frames;
        unsafe {
            PostMessageW(Some(w.host().root), WM_IRUI_WAKE, WPARAM(0), LPARAM(0)).unwrap();
        }
        assert!(w.pump(false));
        assert_eq!(w.app.stats.frames, frames + 1);
        // Idle: nothing pending runs no frame.
        assert!(w.pump(false));
        assert_eq!(w.app.stats.frames, frames + 1);

        // Closing ends the loop but leaves the window to the host's Drop.
        unsafe { send(w.host().root, WM_CLOSE, 0, 0) };
        assert!(!w.pump(false));
        assert!(unsafe { IsWindow(Some(w.host().root)) }.as_bool());
    }

    struct TextFields;
    impl Program for TextFields {
        type Model = (String, String);
        type Msg = ();
        fn update(_: &mut Self::Model, _: ()) -> Task<()> {
            Task::none()
        }
        fn view(model: &mut Self::Model, ui: &mut Ui<'_, ()>) {
            ui.text_input(&mut model.0, "First", Style::default());
            ui.password_input(&mut model.1, "Second", Style::default());
            ui.button("Done");
        }
    }

    #[test]
    fn native_focus_outside_app_ring_leaves_both_text_fields_unfocused() {
        let _window_lock = WINDOW_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut w = Win32App::<TextFields>::new(
            (String::new(), String::new()),
            "focus",
            Size::new(240.0, 120.0),
        )
        .unwrap();
        let fields = w.app.accessibility_tree();
        let second = fields.iter().find(|n| n.label == "Second").unwrap();
        let button = fields.iter().find(|n| n.label == "Done").unwrap();
        assert!(!button.focusable);
        let edit = w.host().hwnd_of(second.id).unwrap();
        let done = w.host().hwnd_of(button.id).unwrap();

        for (target, expected) in [(Some(done), Some(button.id)), (None, None)] {
            let _ = unsafe { SetFocus(Some(edit)) };
            assert_eq!(w.host().focused_node(), Some(second.id));
            assert!(w.pump(false));
            assert!(w
                .app
                .accessibility_tree()
                .iter()
                .any(|n| n.id == second.id && n.focused));

            let _ = unsafe { SetFocus(target) };
            assert!(w.pump(false));
            assert_eq!(w.host().focused_node(), expected);
            assert!(!w.app.accessibility_tree().iter().any(|n| n.focused));
        }
    }

    #[test]
    fn skipped_wake_frame_synchronizes_the_raw_password() {
        let _window_lock = WINDOW_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut w = Win32App::<TextFields>::new(
            (String::new(), "abc".into()),
            "password",
            Size::new(240.0, 120.0),
        )
        .unwrap();
        let second = w
            .app
            .accessibility_tree()
            .into_iter()
            .find(|n| n.role == irui_core::tree::AccessRole::TextInput && n.label == "•••")
            .unwrap();
        let edit = w.host().hwnd_of(second.id).unwrap();
        assert!(w.pump(false));
        assert_eq!(read_edit(edit).as_deref(), Some("abc"));

        let skipped = w.app.stats.skipped_frames;
        w.app.model.1 = "xyz".into();
        w.app.wake_in(std::time::Duration::ZERO);
        assert!(w.pump(false));
        assert_eq!(w.app.stats.skipped_frames, skipped + 1);
        assert_eq!(read_edit(edit).as_deref(), Some("xyz"));
    }

    #[cfg(feature = "automation")]
    #[test]
    fn automation_focus_survives_until_a_separate_typing_pump() {
        use std::io::{BufRead, BufReader, Write};
        use std::time::Duration;

        let _window_lock = WINDOW_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut w = Win32App::<TextFields>::new(
            (String::new(), String::new()),
            "automation focus",
            Size::new(240.0, 120.0),
        )
        .unwrap();
        let fields = w.app.accessibility_tree();
        let id = |name| fields.iter().find(|n| n.label == name).unwrap().id;
        let first = w.host().hwnd_of(id("First")).unwrap();
        let second = w.host().hwnd_of(id("Second")).unwrap();
        let _ = unsafe { SetFocus(Some(first)) };
        assert!(w.pump(false));
        assert_eq!(w.host().focused_node(), Some(id("First")));

        let addr = w.enable_automation("127.0.0.1:0").unwrap();
        let request = |w: &mut Win32App<TextFields>, command: String| {
            let client = std::thread::spawn(move || -> std::io::Result<String> {
                let mut stream = std::net::TcpStream::connect(addr)?;
                stream.set_read_timeout(Some(Duration::from_secs(5)))?;
                stream.write_all(command.as_bytes())?;
                let mut reply = String::new();
                BufReader::new(stream).read_line(&mut reply)?;
                Ok(reply)
            });
            while !client.is_finished() {
                assert!(w.pump(false));
                std::thread::sleep(Duration::from_millis(1));
            }
            let reply = client.join().unwrap().unwrap();
            assert!(reply.contains("\"ok\":true"), "{reply}");
        };

        request(
            &mut w,
            format!("{{\"cmd\":\"focus\",\"node\":\"{}\"}}\n", id("Second")),
        );
        request(&mut w, "{\"cmd\":\"type\",\"text\":\"abc\"}\n".into());
        assert_eq!(read_edit(first).as_deref(), Some(""));
        assert_eq!(read_edit(second).as_deref(), Some("abc"));
    }

    #[cfg(feature = "automation")]
    #[test]
    fn automation_endpoint_drives_the_native_window() {
        use std::io::{BufRead, BufReader, Write};
        let _window_lock = WINDOW_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        struct Count;
        impl Program for Count {
            type Model = i32;
            type Msg = ();
            fn update(_: &mut i32, _: ()) -> Task<()> {
                Task::none()
            }
            fn view(n: &mut i32, ui: &mut Ui<'_, ()>) {
                ui.label(format!("Count {n}"));
                if ui.button("Add") {
                    *n += 1;
                }
            }
        }
        let mut w = Win32App::<Count>::new(0, "auto", Size::new(240.0, 120.0)).unwrap();
        let addr = w.enable_automation("127.0.0.1:0").unwrap();
        let wake = waker(w.host().root());
        let (send, receive) = std::sync::mpsc::channel();
        let client = std::thread::spawn(move || {
            let click = || -> std::io::Result<String> {
                let mut stream = std::net::TcpStream::connect(addr)?;
                stream.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
                stream.write_all(b"{\"cmd\":\"click\",\"label\":\"Add\",\"id\":1}\n")?;
                let mut line = String::new();
                BufReader::new(stream).read_line(&mut line)?;
                Ok(line)
            };
            send.send(click()).unwrap();
            wake();
        });
        let reply = loop {
            match receive.try_recv() {
                Ok(reply) => break reply.unwrap(),
                Err(std::sync::mpsc::TryRecvError::Empty) => assert!(w.pump(true)),
                Err(error) => panic!("automation test client stopped: {error}"),
            }
        };
        client.join().unwrap();
        assert!(reply.contains("\"ok\":true"), "{reply}");
        assert_eq!(w.app.model, 1);
        // The window shows what the agent did.
        w.pump(false);
        let snap = w.app.arena_snapshot();
        let label = snap.iter().find(|n| n.kind == Kind::Label).unwrap();
        let lh = w.host().hwnd_of(label.id).unwrap();
        assert_eq!(read_edit(lh).unwrap_or_default(), "Count 1");
        drop(w);
        assert!(irui_frontends::automation::Automation::bind(addr, || {}).is_ok());
    }

    #[test]
    fn dpi_resizes_unchanged_canvas_and_preserves_pointer_mapping() {
        let _window_lock = WINDOW_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let host = Win32Host::new("canvas DPI", 400, 400).unwrap();
        let mut p = Projector::new(host, (400.0, 400.0));
        let snapshot = [
            s(1, None, Kind::Container, "", [10.0, 20.0, 100.0, 100.0]),
            s(2, Some(1), Kind::Custom, "", [15.0, 30.0, 64.0, 64.0]),
        ];
        p.apply_snapshot(&snapshot);
        let image = ImageData::new(1, 1, vec![0, 0, 0, 255]).unwrap();
        p.install_image(2, image.clone()).unwrap();
        let parent = p.host().hwnd_of(1).unwrap();
        let canvas = p.host().hwnd_of(2).unwrap();
        let window_rect = |hwnd| {
            let mut rect = RECT::default();
            // SAFETY: both HWNDs belong to the live projector.
            unsafe { GetWindowRect(hwnd, &mut rect).unwrap() };
            rect
        };
        let before = window_rect(canvas);
        assert_eq!(
            (before.right - before.left, before.bottom - before.top),
            (64, 64)
        );

        p.host().set_dpi(192);
        p.apply_snapshot(&snapshot);
        assert_eq!(p.host().hwnd_of(2), Some(canvas));
        let after = window_rect(canvas);
        let parent_rect = window_rect(parent);
        assert_eq!(parent_rect.right - parent_rect.left, 200);
        assert_eq!(
            (after.right - after.left, after.bottom - after.top),
            (128, 128)
        );
        assert_eq!(
            (after.left - parent_rect.left, after.top - parent_rect.top),
            (10, 20)
        );
        CANVASES.with(|canvases| {
            assert!(canvases.borrow()[&(canvas.0 as usize)]
                .image
                .shares_pixels(&image));
        });

        let x = (after.right - after.left) / 2;
        let y = (after.bottom - after.top) / 2;
        let center = (y << 16) | x;
        // SAFETY: canvas is a live HWND owned by this UI thread; messages carry client coordinates.
        unsafe {
            send(canvas, 0x0201, 1, center as isize);
            send(canvas, 0x0202, 0, center as isize);
        }
        let press = p
            .host()
            .take_control_input(|event| matches!(event, ControlInput::Pointer(2, _, true, true)));
        assert!(
            matches!(press, Some(ControlInput::Pointer(2, position, true, true))
            if position == Point::new(47.0, 62.0))
        );
    }

    #[test]
    fn dpi_scales_native_controls_and_fonts() {
        let _window_lock = WINDOW_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut host = Win32Host::new("dpi", 320, 200).unwrap();
        host.set_dpi(192);
        assert_eq!(host.scale(), 2.0);
        let mut p = Projector::new(host, (320.0, 200.0));
        let mut button = s(1, None, Kind::Button, "Wide", [10.0, 10.0, 50.0, 20.0]);
        button.style = button
            .style
            .font_size(18.0)
            .bold()
            .italic()
            .underline()
            .strikethrough();
        p.apply_snapshot(&[button.clone()]);
        let b = p.host().hwnd_of(1).unwrap();
        let mut r = RECT::default();
        unsafe { GetWindowRect(b, &mut r).unwrap() };
        assert_eq!((r.right - r.left, r.bottom - r.top), (100, 40));
        let font_of = |hwnd| {
            use windows::Win32::Graphics::Gdi::GetObjectW;
            let mut spec = LOGFONTW::default();
            // SAFETY: the control owns the selected font, and spec is writable LOGFONTW storage.
            unsafe {
                let handle = HGDIOBJ(send(hwnd, WM_GETFONT, 0, 0) as *mut _);
                let size = core::mem::size_of::<LOGFONTW>() as i32;
                assert_eq!(
                    GetObjectW(handle, size, Some((&mut spec as *mut LOGFONTW).cast())),
                    size
                );
            }
            spec
        };
        let spec = font_of(b);
        assert_eq!((spec.lfHeight, spec.lfWeight), (-36, 700));
        assert_eq!(
            (spec.lfItalic, spec.lfUnderline, spec.lfStrikeOut),
            (1, 1, 1)
        );
        p.host().set_dpi(96);
        assert_eq!(font_of(b).lfHeight, -18);
        button.style = irui_core::core::Style::default().font_size(22.0);
        p.apply_snapshot(&[button]);
        let spec = font_of(b);
        assert_eq!((spec.lfHeight, spec.lfWeight), (-22, 400));
        assert_eq!(
            (spec.lfItalic, spec.lfUnderline, spec.lfStrikeOut),
            (0, 0, 0)
        );
        p.host().set_client_size(Size::new(200.0, 100.0));
        assert_eq!(p.host().client_size(), (200, 100));
    }

    #[test]
    fn menu_tab_progress_and_scaling() {
        let _window_lock = WINDOW_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut host = Win32Host::new("menu", 320, 200).unwrap();
        let mut other = Win32Host::new("other", 320, 200).unwrap();
        assert!(host.install_menu("F", &[(7, "A"), (7, "B")]).is_err());
        host.install_menu("&File", &[(7, "Open"), (9, "Exit")])
            .unwrap();
        other.install_menu("&O", &[(42, "D")]).unwrap();
        assert!(host.install_menu("Dup", &[(1, "X")]).is_err());
        let bar = unsafe { GetMenu(host.root) };
        let sub = unsafe { GetSubMenu(bar, 0) };
        assert_eq!(
            unsafe {
                (
                    GetMenuItemCount(Some(bar)),
                    GetMenuItemCount(Some(sub)),
                    GetMenuItemID(sub, 0),
                    GetMenuItemID(sub, 1),
                )
            },
            (1, 2, 7, 9)
        );
        let cmd = |h, id: u16, code: u32| unsafe {
            send(h, WM_COMMAND, ((code as usize) << 16) | usize::from(id), 0)
        };
        cmd(host.root, 7, 1);
        cmd(host.root, 42, 0);
        cmd(other.root, 7, 0);
        assert_eq!(
            (host.next_menu_command(), other.next_menu_command()),
            (None, None)
        );
        cmd(host.root, 9, 0);
        for _ in 0..MAX_PENDING {
            cmd(host.root, 7, 0);
        }
        assert_eq!(host.next_menu_command(), Some(9));
        for _ in 1..MAX_PENDING {
            assert_eq!(host.next_menu_command(), Some(7));
        }
        assert_eq!(host.next_menu_command(), None);

        host.with_input_mut(|input| input.push_menu_id(9));
        assert!(host
            .replace_menu("File", &[(22, "New"), (22, "Duplicate")])
            .is_err());
        assert_eq!(host.next_menu_command(), Some(9));

        host.with_input_mut(|input| input.push_menu_id(9));
        host.replace_menu("File", &[(22, "New")]).unwrap();
        assert_eq!(host.next_menu_command(), None);
        host.with_input_mut(|input| {
            input.push_menu_id(9);
            input.push_menu_id(22);
        });
        assert_eq!(host.next_menu_command(), Some(22));
        assert_eq!(host.next_menu_command(), None);

        let r = [8.0, 8.0, 100.0, 20.0];
        host.upsert(&s(1, None, Kind::Button, "First", r));
        host.upsert(&s(2, None, Kind::Container, "", [8.0, 40.0, 240.0, 100.0]));
        host.upsert(&s(3, Some(2), Kind::Button, "Dis", r));
        host.upsert(&s(4, Some(2), Kind::TextInput, "Nested", r));
        let (b1, e4) = (host.hwnd_of(1).unwrap(), host.hwnd_of(4).unwrap());
        unsafe {
            let _ = EnableWindow(host.hwnd_of(3).unwrap(), false);
            let _ = SetFocus(Some(b1));
        }
        let mut tab = MSG {
            hwnd: b1,
            message: WM_KEYDOWN,
            wParam: WPARAM(VK_TAB),
            ..Default::default()
        };
        assert!(host.handle_tab(&tab) && host.focused_node() == Some(4));
        tab.hwnd = e4;
        assert!(host.handle_tab(&tab) && host.focused_node() == Some(1));

        let mut p = Projector::new(Win32Host::new("scale", 360, 240).unwrap(), (360.0, 240.0));
        for (sc, exp) in [(1.0, [20, 16, 96, 24]), (1.5, [30, 24, 144, 36])] {
            let mut nodes = [
                s(
                    1,
                    None,
                    Kind::Container,
                    "",
                    [16.0 * sc, 12.0 * sc, 160.0 * sc, 80.0 * sc],
                ),
                s(
                    2,
                    Some(1),
                    Kind::Progress,
                    "",
                    [36.0 * sc, 28.0 * sc, 96.0 * sc, 24.0 * sc],
                ),
            ];
            nodes[1].value = 0.75;
            p.apply_snapshot(&nodes);
            let (mut pr, mut cr) = (RECT::default(), RECT::default());
            unsafe {
                GetWindowRect(p.host().hwnd_of(1).unwrap(), &mut pr).unwrap();
                GetWindowRect(p.host().hwnd_of(2).unwrap(), &mut cr).unwrap();
            }
            assert_eq!(
                [
                    cr.left - pr.left,
                    cr.top - pr.top,
                    cr.right - cr.left,
                    cr.bottom - cr.top
                ],
                exp
            );
        }
    }
}
