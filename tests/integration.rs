mod common;
use common::{center, fi_click, fi_key, fi_text};
use irui::*;
use std::{cell::Cell, path::PathBuf, rc::Rc, time::Duration};

fn kind_rect<P: Program>(app: &App<P>, k: Kind) -> Rect {
    app.retained()
        .order
        .iter()
        .rev()
        .find_map(|id| {
            app.retained()
                .info
                .get(id)
                .filter(|(t, _)| *t == k)
                .and_then(|_| app.rect_of(*id))
        })
        .unwrap()
}
fn id_of_kind<P: Program>(app: &App<P>, k: Kind) -> NodeId {
    app.retained()
        .order
        .iter()
        .copied()
        .find(|id| app.retained().info.get(id).map(|(t, _)| *t) == Some(k))
        .unwrap()
}
fn click_text<P: Program>(app: &mut App<P>, t: &str) {
    let r = app.find_rect(t).unwrap();
    app.frame(&fi_click(center(r)));
}

struct Counter {
    count: i32,
    tick: Signal<u64>,
}
#[derive(Clone, PartialEq, Debug)]
enum Msg {
    Inc,
    Dec,
}
struct CounterApp;
impl Program for CounterApp {
    type Model = Counter;
    type Msg = Msg;
    fn update(m: &mut Counter, msg: Msg) -> Task<Self::Msg> {
        match msg {
            Msg::Inc => m.count += 1,
            Msg::Dec => m.count -= 1,
        }
        Task::none()
    }
    fn view(m: &mut Counter, ui: &mut Ui<'_, Msg>) {
        let t = m.tick.get();
        ui.column(
            Style::default()
                .bg(Color::from_hex(0x1a1a24))
                .padding_all(16.0)
                .gap(8.0)
                .grow(1.0),
            |ui| {
                ui.label(format!("count: {}", m.count));
                ui.label(format!("tick: {t}"));
                ui.row(Style::default().gap(8.0), |ui| {
                    ui.add(Button::new("-").on_press(Msg::Dec));
                    ui.add(Button::new("+").on_press(Msg::Inc));
                });
            },
        );
    }
}
fn counter_app(count: i32, w: f32, h: f32) -> App<CounterApp> {
    App::new(
        Counter {
            count,
            tick: Signal::new(0),
        },
        Size::new(w, h),
    )
}

#[test]
fn counter_flow_skip_signals_damage_pixels_flight_and_resize() {
    let inp = FrameInput::default();
    let mut app = counter_app(0, 400.0, 300.0);
    let s1 = app.frame(&inp);
    assert!(
        !s1.skipped
            && s1.nodes > 3
            && s1.items > 0
            && app.scene_texts().iter().any(|t| t == "count: 0")
    );
    let plus = app.find_rect("+").unwrap();
    assert!(plus.w > 0.0 && plus.h >= 30.0);
    click_text(&mut app, "+");
    app.frame(&inp);
    assert!(app.scene_texts().iter().any(|t| t == "count: 1"));
    click_text(&mut app, "-");
    app.frame(&inp);
    assert!(app.scene_texts().iter().any(|t| t == "count: 0"));
    app.dispatch(Msg::Inc);
    app.dispatch(Msg::Inc);
    assert!(!app.frame(&inp).skipped && app.scene_texts().iter().any(|t| t == "count: 2"));

    view_app!(ViewCounter, usize, |c, ui| {
        *c += 1;
        ui.label("unchanged");
    });
    let mut vc = App::<ViewCounter>::new(0, Size::new(200.0, 100.0));
    assert!(!vc.frame(&inp).skipped);
    for c in 2..=4 {
        assert!(vc.frame(&inp).skipped && vc.model == c);
    }

    let mut app = counter_app(5, 400.0, 300.0);
    app.frame(&inp);
    assert!(app.frame(&inp).skipped && app.stats.skipped_frames == 1);
    app.model.tick.set(7);
    assert!(!app.frame(&inp).skipped && app.scene_texts().iter().any(|t| t == "tick: 7"));
    app.model.tick.set(7);
    assert!(app.frame(&inp).skipped);
    let fl = app.flight_recorder();
    assert_eq!(fl.iter().map(|r| r.frame).collect::<Vec<_>>(), [1, 2, 3, 4]);
    assert!(
        !fl[0].skipped
            && fl[0].nodes > 0
            && fl[0].items > 0
            && fl[1].skipped
            && !fl[2].skipped
            && fl[2].damage_rects > 0
    );

    let mut app = counter_app(0, 400.0, 300.0);
    app.frame(&inp);
    app.dispatch(Msg::Inc);
    let s = app.frame(&inp);
    assert!(!s.skipped && s.damage_rects >= 1 && s.damage_area < 400.0 * 300.0 * 0.5);

    let mut app = counter_app(0, 120.0, 90.0);
    app.frame(&inp);
    assert_eq!(app.renderer.pixel(60, 45), Color::from_hex(0x1a1a24));
    let btn = app.find_rect("+").unwrap();
    assert_eq!(
        app.renderer
            .pixel((btn.x + 2.0) as u32, (btn.y + 2.0) as u32),
        Theme::dark().accent
    );

    let mut app = counter_app(0, 400.0, 300.0);
    app.frame(&inp);
    assert!(app.frame(&inp).skipped);
    app.resize(Size::new(420.0, 320.0));
    let f = app.frame(&inp);
    assert!(
        !f.skipped
            && f.damage_rects > 0
            && (app.renderer.w, app.renderer.h) == (420, 320)
            && app.find_rect("+").is_some()
    );
    let mut fresh = App::<CounterApp>::new(app.model, Size::new(420.0, 320.0));
    fresh.frame(&inp);
    assert_eq!(app.renderer.fb, fresh.renderer.fb);
}

#[test]
fn widgets_harness_snapshot_and_button_accessibility() {
    let inp = FrameInput::default();
    struct Widgets {
        agree: bool,
        volume: f64,
        name: String,
    }
    view_app!(WidgetApp, Widgets, |m, ui| {
        ui.column(
            Style::default().padding_all(12.0).gap(10.0).grow(1.0),
            |ui| {
                ui.checkbox(&mut m.agree, "agree");
                let (ch, v) = ui.slider(m.volume, Style::default().width(200.0));
                if ch {
                    m.volume = v;
                }
                ui.label(format!("volume: {:.2}", m.volume));
                ui.text_input(&mut m.name, "your name", Style::default());
                ui.label(format!(
                    "hello {}",
                    if m.name.is_empty() { "?" } else { &m.name }
                ));
            },
        );
    });
    let new_w = || Widgets {
        agree: false,
        volume: 0.25,
        name: String::new(),
    };
    let mut app = App::<WidgetApp>::new(new_w(), Size::new(300.0, 240.0));
    app.frame(&inp);
    assert!(app.scene_texts().iter().any(|t| t == "your name"));
    let r = app.find_rect("agree").unwrap();
    app.frame(&fi_click(Point::new(r.x + 5.0, r.y + 5.0)));
    assert!(app.model.agree);
    app.frame(&inp);
    assert!(app.model.agree);
    let sr = kind_rect(&app, Kind::Slider);
    app.frame(&FrameInput {
        mouse: Some(Point::new(sr.x + sr.w * 0.75, sr.y + sr.h / 2.0)),
        mouse_down: true,
        ..Default::default()
    });
    assert!((app.model.volume - 0.75).abs() < 0.02);
    app.frame(&inp);
    assert!(app.scene_texts().iter().any(|t| t == "volume: 0.75"));
    app.frame(&fi_text("ada"));
    assert_eq!(app.model.name, "ada");
    app.frame(&FrameInput {
        backspace: true,
        ..Default::default()
    });
    assert_eq!(app.model.name, "ad");

    let snap = app.arena_snapshot();
    assert!(!snap.is_empty() && snap[0].parent.is_none() && snap[0].kind == Kind::Container);
    assert_eq!(
        snap.iter().find(|n| n.kind == Kind::Checkbox).unwrap().text,
        "agree"
    );
    assert!(
        snap.iter()
            .all(|n| n.parent.is_none_or(|p| snap.iter().any(|m| m.id == p))
                && n.rect.w >= 0.0
                && n.rect.h >= 0.0)
            && snap.iter().any(|n| n.kind == Kind::Slider)
    );

    let mut h = TestHarness::<WidgetApp>::new(new_w(), Size::new(300.0, 240.0));
    assert_eq!(
        (
            h.find_all_access(AccessRole::CheckBox).len(),
            h.find_all_access(AccessRole::Slider).len()
        ),
        (1, 1)
    );
    assert!(
        h.find_access(AccessRole::CheckBox, "agree").is_some()
            && h.layout_snapshot().contains("agree")
    );
    let sr = kind_rect(&h.app, Kind::Slider);
    h.drag(
        Point::new(sr.x + sr.w * 0.25, sr.y + sr.h / 2.0),
        Point::new(sr.x + sr.w * 0.75, sr.y + sr.h / 2.0),
    );
    assert!((h.app.model.volume - 0.75).abs() < 0.02);
    let tr = kind_rect(&h.app, Kind::TextInput);
    h.click_at(Point::new(tr.x + 5.0, tr.y + 5.0));
    h.type_text("ada");
    assert!(
        h.focused_access().unwrap().role == AccessRole::TextInput
            && h.app.model.name == "ada"
            && h.a11y_snapshot().contains("[focused]")
    );

    // Disabled button accessibility, focus preservation, and role clicks
    #[derive(Default)]
    struct FormM {
        draft: String,
        second: String,
        level: f64,
        enabled: bool,
        saves: usize,
        cancels: usize,
    }
    view_app!(Form, FormM, |m, ui| {
        ui.text_input(&mut m.draft, "Name", Style::default());
        if ui
            .add(Button::new("Save").enabled(m.enabled).focusable(true))
            .clicked()
        {
            m.saves += 1;
        }
        if ui
            .add(Button::new("Cancel").enabled(true).focusable(true))
            .clicked()
        {
            m.cancels += 1;
        }
        ui.text_input(&mut m.second, "Other", Style::default());
        m.level = ui.slider(m.level, Style::default().size(120.0, 20.0)).1;
    });
    let form = |enabled, h| {
        TestHarness::<Form>::new(
            FormM {
                enabled,
                ..Default::default()
            },
            Size::new(300.0, h),
        )
    };
    let mut h = form(false, 160.0);
    let save = h.find_access(AccessRole::Button, "Save").unwrap();
    assert!(
        save.disabled
            && !save.focusable
            && !save.focused
            && h.click_text("Save")
            && !h.click_access(save.id)
    );
    h.frame(&FrameInput {
        access_click: Some(save.id),
        ..Default::default()
    });
    h.app.set_focus_by_id(Some(save.id));
    h.press(KeyAction::Enter);
    h.press(KeyAction::Space);
    assert_eq!((h.app.model.saves, h.app.model.cancels), (0, 0));
    h.press(KeyAction::Tab);
    assert!(h.find_access(AccessRole::Button, "Cancel").unwrap().focused);
    h.press(KeyAction::BackTab);
    assert!(
        h.find_access(AccessRole::TextInput, "Name")
            .unwrap()
            .focused
    );
    h.app.model.enabled = true;
    h.frame(&inp);
    let en = h.find_access(AccessRole::Button, "Save").unwrap();
    assert!(en.id == save.id && !en.disabled && en.focusable);
    h.press(KeyAction::Tab);
    assert!(h.find_access(AccessRole::Button, "Save").unwrap().focused);
    h.press(KeyAction::Enter);
    h.press(KeyAction::Space);
    assert!(
        h.click_access(save.id)
            && h.click_text("Save")
            && (h.app.model.saves, h.app.model.cancels) == (4, 0)
    );
    h.app.model.enabled = false;
    h.press(KeyAction::Enter);
    assert!(h.app.model.saves == 4 && !h.find_access(AccessRole::Button, "Save").unwrap().focused);

    let mut h = form(true, 240.0);
    assert!(h.click_role(AccessRole::TextInput, "Other"));
    let focused = h.focused_access().unwrap().id;
    h.app.model.enabled = false;
    assert!(
        h.click_text("Save") && (h.focused_access().unwrap().id, h.app.model.saves) == (focused, 0)
    );
    h.type_text("second field");
    assert_eq!(
        (h.app.model.second.as_str(), h.app.model.draft.is_empty()),
        ("second field", true)
    );
    let mut h = form(false, 240.0);
    assert!(h.click_role(AccessRole::TextInput, "Other"));
    h.type_text("only in the second field");
    assert!(
        h.app.model.second == "only in the second field"
            && h.app.model.draft.is_empty()
            && h.click_role(AccessRole::Slider, "")
            && h.app.model.level == 0.5
    );

    #[cfg(feature = "accesskit")]
    {
        use accesskit::{Action, NodeId, Role};
        let mut h = form(false, 160.0);
        let save = NodeId(h.find_access(AccessRole::Button, "Save").unwrap().id);
        for en in [false, true] {
            h.app.model.enabled = en;
            h.frame(&inp);
            for nodes in [
                build_accesskit_tree_update(&h.app).nodes,
                build_accesskit_tree(&h.app).0,
            ] {
                let (_, n) = nodes.iter().find(|(id, _)| *id == save).unwrap();
                assert_eq!(
                    (
                        n.role(),
                        n.label(),
                        n.is_disabled(),
                        n.supports_action(Action::Click),
                        n.supports_action(Action::Focus)
                    ),
                    (Role::Button, Some("Save"), !en, en, en)
                );
            }
        }
    }
}

#[test]
fn layout_grid_text_area_bindings_and_fixed_text() {
    let inp = FrameInput::default();
    view_app!(RowApp, (), |_, ui| {
        ui.row(
            Style::default().gap(10.0).size(300.0, 50.0).grow(1.0),
            |ui| {
                ui.spacer(Style::default().width(50.0));
                ui.spacer(Style::default().grow(1.0));
            },
        );
    });
    let mut app = App::<RowApp>::new((), Size::new(300.0, 50.0));
    app.frame(&inp);
    let rects: Vec<_> = app
        .retained()
        .order
        .iter()
        .filter_map(|id| app.rect_of(*id))
        .collect();
    assert!(
        rects.contains(&Rect::new(0.0, 0.0, 50.0, 50.0))
            && rects.contains(&Rect::new(60.0, 0.0, 240.0, 50.0))
    );

    view_app!(GridApp, (), |_, ui| {
        ui.grid(2, Style::default().gap(10.0).width(210.0), |ui| {
            for _ in 0..3 {
                ui.spacer(Style::default().height(20.0));
            }
        });
    });
    let mut app = App::<GridApp>::new((), Size::new(300.0, 200.0));
    app.frame(&inp);
    let mut cells: Vec<_> = app
        .retained()
        .order
        .iter()
        .filter_map(|id| app.rect_of(*id))
        .filter(|r| r.h == 20.0 && r.w > 50.0)
        .collect();
    cells.sort_by(|a, b| (a.y, a.x).partial_cmp(&(b.y, b.x)).unwrap());
    assert_eq!(
        (
            cells.len(),
            cells[0].x,
            cells[0].y,
            cells[1].x,
            cells[1].y,
            cells[2].x,
            cells[2].y
        ),
        (3, 0.0, 0.0, cells[0].w + 10.0, 0.0, 0.0, cells[0].h + 10.0)
    );

    view_app!(AreaApp, String, |buf, ui| {
        ui.column(Style::default().grow(1.0), |ui| {
            ui.text_area(buf, "type…", Style::default().height(80.0));
        });
    });
    let mut app = App::<AreaApp>::new(String::new(), Size::new(300.0, 200.0));
    app.frame(&inp);
    app.frame(&fi_text("alpha\nbeta"));
    assert!(
        app.model == "alpha\nbeta"
            && app.scene_texts().iter().any(|t| t == "alpha")
            && app.scene_texts().iter().any(|t| t == "beta")
    );
    app.frame(&FrameInput {
        paste: Some("XYZ".into()),
        ..Default::default()
    });
    assert!(app.model.ends_with("XYZ"));

    struct Bind {
        label: Signal<String>,
        vol: Signal<f64>,
        on: Signal<bool>,
    }
    view_app!(BindApp, Bind, |m, ui| {
        ui.column(Style::default().grow(1.0).gap(4.0), |ui| {
            ui.label_signal(&m.label);
            ui.checkbox_signal("enabled", &m.on);
            ui.slider_signal(&m.vol, Style::default().width(160.0));
            ui.label("static");
        });
    });
    let mut app = App::<BindApp>::new(
        Bind {
            label: Signal::new("initial".into()),
            vol: Signal::new(0.25),
            on: Signal::new(false),
        },
        Size::new(300.0, 200.0),
    );
    app.frame(&inp);
    assert!(app.scene_texts().iter().any(|t| t == "initial"));
    app.model.label.set("changed externally".into());
    app.model.on.set(true);
    assert!(
        !app.frame(&inp).skipped && app.scene_texts().iter().any(|t| t == "changed externally")
    );
    let r = app.find_rect("enabled").unwrap();
    app.frame(&fi_click(Point::new(r.x + 2.0, r.y + 2.0)));
    assert!(!app.model.on.peek());

    // Returning from Stretch to intrinsic width uses current text
    view_app!(FlexEd, (String, Align, bool), |(val, align, fixed), ui| {
        ui.row(Style::default(), |ui| {
            let s = Style::default().align(*align);
            ui.column(if *fixed { s.width(480.0) } else { s }, |ui| {
                ui.text_input(val, "Text", Style::default().height(52.0));
            });
        });
    });
    let vp = Size::new(600.0, 160.0);
    let r_of = |a: &App<FlexEd>| {
        a.accessibility_tree()
            .into_iter()
            .find(|n| n.focusable)
            .unwrap()
            .rect
    };
    let mut app = App::<FlexEd>::new(("small\ntext".into(), Align::Start, true), vp);
    app.frame(&inp);
    let small = r_of(&app).w;
    app.model.1 = Align::Stretch;
    app.frame(&inp);
    assert_eq!(r_of(&app).w, 480.0);
    app.model.0 = format!("{}\nmore", "long".repeat(12));
    app.frame(&inp);
    app.model.1 = Align::Start;
    app.frame(&inp);
    let mut fresh = App::<FlexEd>::new(app.model.clone(), vp);
    fresh.frame(&inp);
    assert!(r_of(&app).w > small && r_of(&app) == r_of(&fresh));
    app.model.2 = false;
    app.frame(&inp);
    let mut auto = App::<FlexEd>::new(app.model.clone(), vp);
    auto.frame(&inp);
    assert_eq!(r_of(&app), r_of(&auto));
}

#[cfg(not(feature = "taffy-layout"))]
#[test]
fn paint_change_on_fixed_size_label_does_not_remeasure() {
    view_app!(Demo, (&'static str, Style), |m, ui| {
        ui.label_styled(m.0, m.1.clone());
        ui.label_styled("Neighbor", Style::default().height(24.0));
    });
    let (vp, inp) = (Size::new(180., 80.), FrameInput::default());
    let mut app = App::<Demo>::new(
        (
            "Status",
            Style::default().size(120.0, 24.0).fg(Color::WHITE),
        ),
        vp,
    );
    app.frame(&inp);
    let (label, neighbor, before) = (
        app.find_rect("Status").unwrap(),
        app.find_rect("Neighbor").unwrap(),
        app.renderer.fb.clone(),
    );
    app.model.1 = app.model.1.clone().fg(Color::rgb(239, 81, 75));
    let s = app.frame(&inp);
    assert!(
        !s.skipped
            && s.layout_misses == 0
            && (app.find_rect("Status"), app.find_rect("Neighbor"))
                == (Some(label), Some(neighbor))
    );
    let changed: Vec<_> = before
        .iter()
        .zip(&app.renderer.fb)
        .enumerate()
        .filter(|(_, (a, b))| a != b)
        .map(|(i, _)| i)
        .collect();
    assert!(
        !changed.is_empty()
            && changed.into_iter().all(|i| {
                let (x, y) = ((i % 180) as f32, (i / 180) as f32);
                x >= label.x && x < label.right() && y >= label.y && y < label.bottom()
            })
    );
    let mut fresh = App::<Demo>::new(app.model.clone(), vp);
    fresh.frame(&inp);
    assert_eq!(app.renderer.fb, fresh.renderer.fb);
    app.model.1.width = Some(140.0);
    app.frame(&inp);
    assert_eq!(app.find_rect("Status").unwrap().w, 140.0);
    app.model.1.height = None;
    assert!(app.frame(&inp).layout_misses > 0);
    let auto_h = app.find_rect("Status").unwrap().h;
    (app.model.1.font_size, app.model.1.padding) = (18.0, Edges::all(4.0));
    assert!(app.frame(&inp).layout_misses > 0);
    let pad_h = app.find_rect("Status").unwrap().h;
    assert!(pad_h > auto_h);
    app.model.0 = "A longer set of words that wraps";
    assert!(
        app.frame(&inp).layout_misses > 0
            && app.find_rect(app.model.0).unwrap().h > pad_h
            && app.frame(&inp).skipped
    );
}

#[test]
fn motion_context_derived_wrap_and_executor() {
    let inp = FrameInput::default();
    view_app!(MotionApp, bool, |wide, ui| {
        ui.column(Style::default().grow(1.0), |ui| {
            ui.motion(1, Spring::critically_damped(0.0, 0.0, 6.0));
            ui.spacer(Style::default().size(if *wide { 120.0 } else { 40.0 }, 20.0));
            ui.label("below");
        });
    });
    let mut app = App::<MotionApp>::new(false, Size::new(300.0, 160.0));
    let bar_w = |a: &App<MotionApp>| a.retained().rects.values().find(|r| r.h == 20.0).unwrap().w;
    app.frame(&inp);
    assert_eq!(bar_w(&app), 40.0);
    app.wake_in(Duration::from_secs(60));
    let timer = app.wake_deadline().unwrap();
    app.model = true;
    app.frame(&inp);
    assert!(app.wake_deadline().unwrap() < timer && bar_w(&app) > 40.0 && bar_w(&app) < 120.0);
    for _ in 0..240 {
        app.frame(&inp);
    }
    assert!((bar_w(&app) - 120.0).abs() < 1.0 && app.wake_deadline() == Some(timer));

    struct Theme(u32);
    view_app!(CtxApp, Signal<i32>, |count, ui| {
        let (accent, c) = (ui.context::<Theme>().map_or(0, |t| t.0), count.clone());
        ui.column(Style::default().grow(1.0), |ui| {
            ui.label(format!("accent={accent}"));
            ui.label_derived(move || format!("derived {}", c.peek()));
        });
    });
    let mut app = App::<CtxApp>::new(Signal::new(1), Size::new(300.0, 160.0));
    app.set_context(Theme(7));
    app.frame(&inp);
    assert!(
        app.scene_texts().iter().any(|t| t == "accent=7")
            && app.scene_texts().iter().any(|t| t == "derived 1")
    );
    app.model.set(2);
    assert!(!app.frame(&inp).skipped && app.scene_texts().iter().any(|t| t == "derived 2"));
    app.request_repaint(id_of_kind(&app, Kind::Label));
    assert!(app.frame(&inp).damage_rects >= 1 && !app.last_damage_rects().is_empty());

    view_app!(WrapApp, Signal<String>, |sig, ui| {
        let t = sig.get();
        ui.column(Style::default().grow(1.0).width(120.0), |ui| {
            ui.label(&t);
            ui.label("after");
        });
    });
    let mut app = App::<WrapApp>::new(Signal::new("OK".into()), Size::new(300.0, 200.0));
    app.frame(&inp);
    let y0 = app.find_rect("after").unwrap().y;
    app.model.set("alpha beta gamma delta epsilon zeta".into());
    assert!(
        !app.frame(&inp).skipped
            && app.find_rect("after").unwrap().y > y0 + 10.0
            && app.scene_texts().iter().any(|t| t.contains("alpha"))
    );

    view_app!(ExecApp, Signal<i32>, |n, ui| {
        ui.label(format!("n={}", n.get()));
    });
    let mut app = App::<ExecApp>::new(Signal::new(0), Size::new(200.0, 100.0));
    app.frame(&inp);
    let sig = app.model.clone();
    app.spawn_task("count-to-3", move || {
        let v = sig.peek() + 1;
        sig.set(v);
        v >= 3
    });
    app.frame(&inp);
    assert_eq!(app.model.peek(), 1);
    app.frame(&inp);
    app.frame(&inp);
    assert_eq!((app.model.peek(), app.executor().active_count()), (3, 0));
    assert!(
        app.executor().completed_names() == ["count-to-3"]
            && app.scene_texts().iter().any(|t| t == "n=3")
    );
}

#[test]
fn editor_ime_focus_direct_ui_and_memo() {
    let inp = FrameInput::default();
    view_app!(EdApp, TextEditor, |ed, ui| {
        ui.column(Style::default().grow(1.0), |ui| {
            ui.text_editor(ed, "type", Style::default().height(60.0));
        });
    });
    let mut app = App::<EdApp>::new(TextEditor::new("hello".into()), Size::new(300.0, 160.0));
    app.frame(&inp);
    app.frame(&fi_key(KeyAction::Left));
    app.frame(&fi_key(KeyAction::Left));
    app.frame(&fi_text("X"));
    assert_eq!(app.model.text, "helXlo");
    app.frame(&FrameInput {
        ime_composition: Some("仕".into()),
        ..Default::default()
    });
    assert_eq!(app.model.text, "helXlo");
    app.frame(&FrameInput {
        ime_commit: Some("仕".into()),
        ..Default::default()
    });
    assert!(app.model.text.contains('仕'));
    app.frame(&fi_key(KeyAction::Home));
    app.frame(&fi_key(KeyAction::Delete));
    assert!(!app.model.text.starts_with('h'));
    app.model = TextEditor {
        text: "é!".into(),
        cursor: 1,
    };
    app.frame(&FrameInput {
        ime_composition: Some("X".into()),
        ..Default::default()
    });
    assert!(app.scene_texts().iter().any(|s| s == "Xé!"));

    view_app!(ImeForm, (TextEditor, String), |m, ui| {
        ui.key(1);
        ui.text_editor(&mut m.0, "first", Style::default());
        ui.key(2);
        ui.text_area(&mut m.1, "second", Style::default());
    });
    let mut app = App::<ImeForm>::new(
        (TextEditor::new("aé".into()), String::new()),
        Size::new(240.0, 160.0),
    );
    app.model.0.cursor = 1;
    app.frame(&inp);
    let comp = FrameInput {
        ime_composition: Some("水".into()),
        ..Default::default()
    };
    app.frame(&comp);
    assert!(
        app.find_rect("a水é").is_some()
            && app.find_rect("second").is_some()
            && app.model.0
                == TextEditor {
                    text: "aé".into(),
                    cursor: 1
                }
    );
    app.frame(&FrameInput {
        key: Some(KeyAction::Tab),
        ..comp
    });
    let sec = app.find_rect("水").unwrap();
    assert!(app.find_rect("aé").is_some() && app.model.1.is_empty());
    app.frame(&FrameInput {
        key: Some(KeyAction::BackTab),
        mouse: Some(Point::new(sec.x + sec.w / 2.0, sec.y + sec.h / 2.0)),
        click_edge: true,
        ime_commit: Some("水".into()),
        ..Default::default()
    });
    assert_eq!(
        (app.model.0.text.as_str(), app.model.1.as_str()),
        ("aé", "水")
    );

    let (mut arena, mut interner, mut prev, mut focus, mut focusables, mut a, mut b) = (
        Arena::default(),
        Interner::new(),
        FastMap::default(),
        None,
        Vec::new(),
        String::new(),
        String::new(),
    );
    for fi in [
        inp.clone(),
        FrameInput {
            mouse: Some(Point::new(75.0, 10.0)),
            click_edge: true,
            ime_commit: Some("水".into()),
            ..Default::default()
        },
    ] {
        arena.reset();
        let root = arena.alloc(Node::new(1, Kind::Container));
        let (mut styles, mut carets, mut scrolls, mut c, mut acc, mut cap, mut bd, mut mo, mut mt) = (
            StyleTable::new(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            None,
            vec![],
            vec![],
            MemoCache::default(),
        );
        let mut ui = Ui::<()>::new(
            &mut arena,
            &mut styles,
            &mut carets,
            &mut scrolls,
            &mut interner,
            &prev,
            &fi,
            &mut c,
            &mut acc,
            &mut cap,
            &mut bd,
            &mut mo,
            &None,
            &mut focus,
            &mut focusables,
            &mut mt,
            root,
        );
        ui.key(1);
        ui.text_input(&mut a, "", Style::default());
        ui.key(2);
        ui.text_input(&mut b, "", Style::default());
        if !fi.click_edge {
            for (i, id) in focusables.iter().enumerate() {
                prev.insert(*id, Rect::new(i as f32 * 50.0, 0.0, 50.0, 20.0));
            }
        }
    }
    assert_eq!(
        (a.as_str(), b.as_str(), focusables.len(), focus),
        ("", "水", 2, Some(focusables[1]))
    );

    arena.reset();
    let root = arena.alloc(Node::new(ROOT_ID, Kind::Container));
    Ui::<NoMsg>::new(
        &mut arena,
        &mut StyleTable::new(),
        &mut Default::default(),
        &mut Default::default(),
        &mut interner,
        &Default::default(),
        &inp,
        &mut Default::default(),
        &mut Default::default(),
        &mut None,
        &mut vec![],
        &mut vec![],
        &None,
        &mut None,
        &mut vec![],
        &mut Default::default(),
        root,
    )
    .label_fmt(format_args!("direct {}", 42));
    assert!(arena.alive() == 2 && interner.find("direct 42").is_some());

    view_app!(TwoFields, (String, String), |m, ui| {
        ui.column(Style::default().grow(1.0).gap(4.0), |ui| {
            ui.text_input(&mut m.0, "A", Style::default());
            ui.text_input(&mut m.1, "B", Style::default());
        });
    });
    let mut app = App::<TwoFields>::new((String::new(), String::new()), Size::new(300.0, 160.0));
    app.frame(&inp);
    app.frame(&fi_text("1"));
    assert_eq!((app.model.0.as_str(), app.model.1.as_str()), ("1", ""));
    let rb = app.find_rect("B").unwrap();
    app.frame(&fi_click(Point::new(rb.x + 3.0, rb.y + 3.0)));
    app.frame(&fi_text("2"));
    assert_eq!((app.model.0.as_str(), app.model.1.as_str()), ("1", "2"));
    app.frame(&fi_key(KeyAction::Tab));
    app.frame(&fi_text("3"));
    assert!(
        (app.model.0.as_str(), app.model.1.as_str()) == ("13", "2")
            && app
                .accessibility_tree()
                .iter()
                .any(|n| n.focused && n.role == AccessRole::TextInput)
    );

    view_app!(MemoApp, (u64, u32), |m, ui| {
        let (mut builds, inputs) = (0u32, m.0);
        ui.column(Style::default().grow(1.0), |ui| {
            ui.memo(7, inputs, |ui| {
                builds += 1;
                ui.label("memoized subtree");
            });
            ui.label("tail");
        });
        m.1 = builds;
    });
    let mut app = App::<MemoApp>::new((1, 0), Size::new(300.0, 160.0));
    app.frame(&inp);
    assert_eq!((app.model.1, app.stats.memo_misses), (1, 1));
    app.frame(&inp);
    assert!(
        (app.model.1, app.stats.memo_hits) == (0, 1)
            && app.scene_texts().iter().any(|t| t == "memoized subtree")
    );
    app.model.0 = 2;
    app.frame(&inp);
    assert_eq!(app.model.1, 1);
}

#[test]
fn harness_window_custom_widget_and_virtual_list() {
    #[derive(Clone)]
    enum M7 {
        Inc,
    }
    struct WinApp;
    impl Program for WinApp {
        type Model = (i32, String);
        type Msg = M7;
        fn update(m: &mut Self::Model, _: M7) -> Task<Self::Msg> {
            m.0 += 1;
            Task::none()
        }
        fn view(m: &mut Self::Model, ui: &mut Ui<'_, M7>) {
            ui.window("Harness Window", Style::default(), |ui| {
                ui.label(format!("n={}", m.0));
                ui.add(Button::new("inc").on_press(M7::Inc));
                ui.text_input(&mut m.1, "name", Style::default());
            });
        }
    }
    let mut h = TestHarness::<WinApp>::new((0, String::new()), Size::new(300.0, 200.0));
    assert!(
        h.texts().iter().any(|t| t == "Harness Window")
            && h.click_text("inc")
            && h.app.model.0 == 1
    );
    h.type_text("ada");
    let dump = h.app.debug_tree();
    assert!(h.app.model.1 == "ada" && dump.contains("Harness Window") && dump.contains("Button"));
    let node = h.find_access(AccessRole::Button, "inc").unwrap();
    assert!(
        h.click_access(node.id)
            && h.app.model.0 == 2
            && h.click_role(AccessRole::Button, "inc")
            && h.app.model.0 == 3
            && !h.click_role(AccessRole::Button, "missing")
    );
    let snap = h.a11y_snapshot();
    assert!(snap.contains("Button \"inc\"") && snap.contains("Text \"n=3\""));
    #[cfg(feature = "accesskit")]
    {
        let upd = build_accesskit_tree_update(&h.app);
        assert!(
            upd.tree.is_some()
                && upd.nodes.len() >= 3
                && upd.nodes[0].1.role() == accesskit::Role::Window
                && upd.nodes.iter().any(|(id, _)| *id == upd.focus)
        );
        assert!(upd.nodes[0].1.transform().is_none());
        h.app.set_scale_factor(2.0);
        let upd = build_accesskit_tree_update(&h.app);
        assert_eq!(
            upd.nodes[0].1.transform(),
            Some(&accesskit::Affine::scale(2.0))
        );
        h.app.set_scale_factor(1.0);
    }

    struct Dial {
        on: Cell<bool>,
        outside: Rc<Cell<bool>>,
    }
    impl CustomWidget for Dial {
        fn measure(&self, _: Size) -> Size {
            Size::new(48.0, 48.0)
        }
        fn paint(&self, rect: Rect, out: &mut Vec<DisplayItem>) {
            out.push(DisplayItem::Rect {
                rect,
                color: Color::from_hex(if self.on.get() { 0x22cc66 } else { 0xcc3344 }),
                radius: 8.0,
                border: None,
            });
        }
        fn on_event(&self, rect: Rect, ev: &WidgetEvent) -> bool {
            if ev.clicked {
                self.on.set(!self.on.get());
                true
            } else if ev.dragging && ev.mouse.is_some_and(|m| !rect.contains(m)) {
                self.outside.set(true);
                true
            } else {
                false
            }
        }
        fn damage_key(&self) -> u64 {
            self.on.get() as u64
        }
        fn accessibility(&self) -> Option<AccessInfo> {
            Some(AccessInfo {
                role: AccessRole::Button,
                label: "dial".into(),
            })
        }
    }
    view_app!(DialApp, (bool, Rc<Cell<bool>>), |m, ui| {
        ui.column(Style::default().grow(1.0).gap(6.0), |ui| {
            ui.label(if m.0 { "dial on" } else { "dial off" });
            if ui.custom(
                Box::new(Dial {
                    on: Cell::new(m.0),
                    outside: m.1.clone(),
                }),
                Style::default(),
            ) {
                m.0 = !m.0;
            }
        });
    });
    let inp = FrameInput::default();
    let mut app = App::<DialApp>::new((false, Rc::new(Cell::new(false))), Size::new(200.0, 160.0));
    app.frame(&inp);
    let has = |a: &App<DialApp>, hex| {
        a.scene()
            .iter()
            .any(|i| matches!(i, DisplayItem::Rect { color, .. } if *color == Color::from_hex(hex)))
    };
    let dr = app
        .scene()
        .iter()
        .find_map(|i| match i {
            DisplayItem::Rect { rect, color, .. } if *color == Color::from_hex(0xcc3344) => {
                Some(*rect)
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(dr.h, 48.0);
    app.frame(&fi_click(Point::new(dr.x + 4.0, dr.y + 4.0)));
    assert!(
        app.model.0
            && has(&app, 0x22cc66)
            && app
                .accessibility()
                .values()
                .any(|a| a.label == "dial" && a.role == AccessRole::Button)
    );
    app.frame(&FrameInput {
        mouse: Some(Point::new(dr.x + 4.0, dr.y + 4.0)),
        click_edge: true,
        mouse_down: true,
        ..Default::default()
    });
    app.frame(&FrameInput {
        mouse: Some(Point::new(dr.x + 500.0, dr.y + 4.0)),
        mouse_down: true,
        ..Default::default()
    });
    assert!(app.model.1.get());
    app.frame(&inp);
    app.model.0 = true;
    app.frame(&inp);
    assert!(has(&app, 0x22cc66));
    app.model.0 = false;
    app.frame(&inp);
    assert!(has(&app, 0xcc3344));

    view_app!(VListApp, f32, |scroll, ui| {
        ui.column(Style::default().grow(1.0), |ui| {
            ui.virtual_list(100_000, 20.0, *scroll, 200.0, |ui, i| {
                ui.label_styled(format!("row {i}"), Style::default().height(20.0));
            });
        });
    });
    let mut app = App::<VListApp>::new(500_000.0, Size::new(400.0, 200.0));
    let s = app.frame(&inp);
    let texts = app.scene_texts();
    assert!(
        s.nodes < 40
            && texts.iter().any(|t| t == "row 25000")
            && !texts.iter().any(|t| t == "row 0")
            && (499_999.0..500_021.0).contains(&app.find_rect("row 25000").unwrap().y)
    );
}

#[test]
fn identity_damage_ordering_seams_progress_and_incremental() {
    let inp = FrameInput::default();
    view_app!(IdApp, (String, &'static str, bool, String), |m, ui| {
        ui.column(Style::default().grow(1.0).gap(4.0), |ui| {
            if m.2 {
                ui.label("banner");
            }
            ui.label(&m.0);
            ui.button(m.1);
            ui.scope("form", |ui| {
                ui.text_input(&mut m.3, "name", Style::default());
            });
        });
    });
    let mut app = App::<IdApp>::new(
        ("OK".into(), "Connect", false, String::new()),
        Size::new(300.0, 200.0),
    );
    app.frame(&inp);
    let (btn_id, in_id) = (
        id_of_kind(&app, Kind::Button),
        id_of_kind(&app, Kind::TextInput),
    );
    (app.model.0, app.model.1) = ("Confirm Operation".into(), "Disconnect");
    app.frame(&inp);
    assert_eq!(
        (
            id_of_kind(&app, Kind::Button),
            id_of_kind(&app, Kind::TextInput)
        ),
        (btn_id, in_id)
    );
    app.model.2 = true;
    app.frame(&inp);
    assert_eq!(
        (
            id_of_kind(&app, Kind::Button),
            id_of_kind(&app, Kind::TextInput)
        ),
        (btn_id, in_id)
    );

    view_app!(KeyApp, bool, |shift, ui| {
        ui.column(Style::default().grow(1.0), |ui| {
            if *shift {
                ui.label("inserted");
            }
            ui.key(42);
            ui.button("target");
        });
    });
    let mut app = App::<KeyApp>::new(false, Size::new(200.0, 120.0));
    app.frame(&inp);
    let id = id_of_kind(&app, Kind::Button);
    app.model = true;
    app.frame(&inp);
    assert_eq!(id_of_kind(&app, Kind::Button), id);

    view_app!(GrowApp, Signal<bool>, |long, ui| {
        let l = long.get();
        ui.column(Style::default().grow(1.0), |ui| {
            ui.label_styled(
                if l { "Confirm Operation" } else { "OK" },
                Style::default().font_size(if l { 28.0 } else { 14.0 }),
            );
            ui.label("below");
        });
    });
    let mut app = App::<GrowApp>::new(Signal::new(false), Size::new(400.0, 200.0));
    app.frame(&inp);
    let b0 = app.find_rect("below").unwrap();
    app.model.set(true);
    let s = app.frame(&inp);
    let (b1, l1) = (
        app.find_rect("below").unwrap(),
        app.find_rect("Confirm Operation").unwrap(),
    );
    assert!(
        !s.skipped
            && s.damage_rects >= 1
            && b1.y > b0.y
            && s.damage_area >= b1.union(l1).area() * 0.99
    );
    let mut fresh = App::<GrowApp>::new(Signal::new(true), Size::new(400.0, 200.0));
    fresh.frame(&inp);
    assert_eq!(app.renderer.fb, fresh.renderer.fb);

    #[derive(Clone)]
    enum OMsg {
        Save,
    }
    struct OrderApp;
    impl Program for OrderApp {
        type Model = (String, String);
        type Msg = OMsg;
        fn update(m: &mut Self::Model, _: OMsg) -> Task<Self::Msg> {
            m.1 = m.0.clone();
            Task::none()
        }
        fn view(m: &mut Self::Model, ui: &mut Ui<'_, OMsg>) {
            ui.column(Style::default().grow(1.0).gap(4.0), |ui| {
                ui.add(Button::new("save").on_press(OMsg::Save));
                ui.text_input(&mut m.0, "name", Style::default());
            });
        }
    }
    let mut app = App::<OrderApp>::new((String::new(), String::new()), Size::new(300.0, 160.0));
    app.frame(&inp);
    let sv = app.find_rect("save").unwrap();
    app.frame(&FrameInput {
        mouse: Some(Point::new(sv.x + 3.0, sv.y + 3.0)),
        click_edge: true,
        text: "x".into(),
        ..Default::default()
    });
    assert_eq!((app.model.0.as_str(), app.model.1.as_str()), ("x", "x"));

    struct FakeDialog;
    impl FileDialog for FakeDialog {
        fn open_file(&self, t: &str) -> Option<PathBuf> {
            assert_eq!(t, "Pick a file");
            Some("picked.txt".into())
        }
        fn save_file(&self, _: &str) -> Option<PathBuf> {
            None
        }
        fn open_folder(&self, _: &str) -> Option<PathBuf> {
            Some("some/folder".into())
        }
    }
    let mut app = counter_app(0, 400.0, 300.0);
    assert_eq!(app.pick_open_file("Pick a file"), None);
    app.set_file_dialog(Box::new(FakeDialog));
    assert_eq!(
        (
            app.pick_open_file("Pick a file"),
            app.pick_save_file("Save"),
            app.pick_folder("Folder")
        ),
        (Some("picked.txt".into()), None, Some("some/folder".into()))
    );
    let _ = irui::render::TerminalDevice::new(Vec::<u8>::new(), 1, 1);

    view_app!(ProgApp, f64, |f, ui| {
        ui.column(Style::default(), |ui| {
            ui.progress(*f, Style::default().width(200.0));
        });
    });
    let mut app = App::<ProgApp>::new(0.25, Size::new(300.0, 100.0));
    app.frame(&inp);
    let r = kind_rect(&app, Kind::Progress);
    let cy = r.y + r.h / 2.0;
    let px = |a: &App<ProgApp>, x: f32| a.renderer.fb[(cy as usize) * 300 + x as usize];
    assert_eq!(
        (r.h, px(&app, r.x + 4.0), px(&app, r.x + r.w - 4.0)),
        (
            12.0,
            Theme::dark().accent.to_argb(),
            Color::from_hex(0x3c3c48).to_argb()
        )
    );
    let sk = app.stats.skipped_frames;
    app.model = 1.0;
    app.frame(&inp);
    assert_eq!(
        (app.stats.skipped_frames, px(&app, r.x + r.w - 4.0)),
        (sk, Theme::dark().accent.to_argb())
    );
    app.frame(&inp);
    assert_eq!(app.stats.skipped_frames, sk + 1);

    view_app!(DynApp, (u64, bool), |m, ui| {
        ui.column(
            Style::default()
                .bg(Color::from_hex(0x16161e))
                .padding_all(8.0)
                .gap(4.0)
                .grow(1.0),
            |ui| {
                ui.label(format!("tick {}", m.0));
                if m.1 {
                    ui.label("banner");
                }
                for i in 0..4 {
                    ui.row(Style::default().gap(6.0), |ui| {
                        ui.label(format!("row {i}"));
                        ui.button("go");
                    });
                }
            },
        );
    });
    let vp = Size::new(260.0, 200.0);
    let mut app = App::<DynApp>::new((0, false), vp);
    app.frame(&inp);
    assert!(!app.hit_test(Point::new(10.0, 10.0)).is_empty());
    app.model.0 = 21;
    app.frame(&inp);
    app.model.0 = 42;
    let s = app.frame(&inp);
    assert!(!s.skipped && s.damage_rects >= 1);
    let mut f1 = App::<DynApp>::new((42, false), vp);
    f1.frame(&inp);
    assert_eq!(app.renderer.fb, f1.renderer.fb);
    app.model.1 = true;
    app.frame(&inp);
    app.model = (99, false);
    app.frame(&inp);
    let mut f2 = App::<DynApp>::new((99, false), vp);
    f2.frame(&inp);
    assert_eq!(app.renderer.fb, f2.renderer.fb);

    view_app!(FmtApp, u64, |m, ui| {
        ui.column(Style::default().gap(4.0).grow(1.0), |ui| {
            ui.label_fmt(format_args!("tick {}", *m));
            ui.label_fmt_styled(
                format_args!("val {}", *m * 2),
                Style::default().fg(Color::WHITE),
            );
        });
    });
    view_app!(StrApp, u64, |m, ui| {
        ui.column(Style::default().gap(4.0).grow(1.0), |ui| {
            ui.label(format!("tick {}", *m));
            ui.label_styled(format!("val {}", *m * 2), Style::default().fg(Color::WHITE));
        });
    });
    let (mut a, mut b) = (
        App::<FmtApp>::new(7, Size::new(200.0, 80.0)),
        App::<StrApp>::new(7, Size::new(200.0, 80.0)),
    );
    a.frame(&inp);
    b.frame(&inp);
    assert_eq!(
        (a.scene_texts(), &a.renderer.fb),
        (b.scene_texts(), &b.renderer.fb)
    );
}

#[cfg(feature = "svg-icons")]
#[test]
fn svg_icons_alpha_damage_aspect_validation_and_no_image_refs() {
    use irui::svg::{SvgIcon, SvgIconError};
    const ICON: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><rect x="0" y="0" width="4" height="8" fill="red" fill-opacity="0.5"/><rect x="4" y="0" width="4" height="4" fill="blue"/></svg>"#;
    view_app!(Fixture, SvgIcon, |icon, ui| {
        ui.column(Style::default().size(8.0, 8.0).bg(Color::WHITE), |ui| {
            _ = ui.custom(Box::new(icon.clone()), Style::default());
        });
    });
    let (icon, inp) = (SvgIcon::new(ICON, 8, 8).unwrap(), FrameInput::default());
    let mut app = App::<Fixture>::new(icon.clone(), Size::new(8.0, 8.0));
    app.frame(&inp);
    let a = app.renderer.pixel(1, 1);
    assert!(
        a.r == 255
            && a.g.abs_diff(127) <= 1
            && a.g == a.b
            && (app.renderer.pixel(5, 1), app.renderer.pixel(5, 5))
                == (Color::rgb(0, 0, 255), Color::WHITE)
    );
    let first = app.renderer.fb.clone();
    app.model = icon;
    app.frame(&inp);
    assert!(app.renderer.fb == first && app.last_damage_rects().is_empty());
    app.model = SvgIcon::new(&ICON.replace("blue", "lime"), 8, 8).unwrap();
    app.frame(&inp);
    assert_eq!(
        (app.renderer.pixel(5, 1), app.renderer.pixel(1, 1)),
        (Color::rgb(0, 255, 0), a)
    );
    app.model = SvgIcon::new(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"/>"#,
        8,
        8,
    )
    .unwrap();
    app.frame(&inp);
    assert_eq!(
        (app.renderer.pixel(5, 1), app.renderer.pixel(1, 1)),
        (Color::WHITE, Color::WHITE)
    );

    let mut scene = Vec::new();
    SvgIcon::new(ICON, 16, 8)
        .unwrap()
        .paint(Rect::new(0.0, 0.0, 16.0, 8.0), &mut scene);
    assert!(
        scene.len() == 12
            && matches!(scene[0], DisplayItem::Rect { rect, color, .. } if rect == Rect::new(4.0, 0.0, 4.0, 1.0) && color == Color::rgba(255, 0, 0, 128))
    );
    for w in [0, 65, u32::MAX] {
        assert!(matches!(
            SvgIcon::new(ICON, w, 8),
            Err(SvgIconError::InvalidSize)
        ));
    }
    assert!(matches!(
        SvgIcon::new(&" ".repeat(65_537), 8, 8),
        Err(SvgIconError::SourceTooLarge)
    ));
    assert!(matches!(
        SvgIcon::new("<not-svg/>", 8, 8),
        Err(SvgIconError::Parse(_))
    ));
    scene.clear();
    SvgIcon::new(concat!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><image width="8" height="8" href="file:///private.png"/><image width="8" height="8" href="data:image/svg+xml,"#, "%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20viewBox='0%200%201%201'%3E%3Crect%20width='1'%20height='1'%20fill='red'/%3E%3C/svg%3E\"/></svg>"), 8, 8).unwrap().paint(Rect::new(0.0, 0.0, 8.0, 8.0), &mut scene);
    assert!(scene.is_empty());
}

#[cfg(feature = "mcp")]
#[test]
fn perfetto_trace_separates_phases_and_bounds_retained_frames() {
    use serde_json::{json, Value};
    let mut app = counter_app(0, 80.0, 80.0);
    let mut buf = Vec::new();
    assert!(
        app.write_perfetto_trace(&mut buf).unwrap_err().kind() == std::io::ErrorKind::InvalidInput
            && buf.is_empty()
    );
    let events = |a: &App<CounterApp>| {
        let mut b = Vec::new();
        a.write_perfetto_trace(&mut b).unwrap();
        serde_json::from_slice::<Value>(&b).unwrap()["traceEvents"]
            .as_array()
            .unwrap()
            .clone()
    };
    app.enable_perfetto_trace();
    assert!(events(&app).is_empty());
    app.frame(&FrameInput::default());
    app.frame(&fi_key(KeyAction::Home));
    assert!(app.frame(&FrameInput::default()).skipped);
    let cap = events(&app);
    let phases = |f| cap.iter().filter(move |e| e["args"]["frame"] == f);
    // A key can run layout without causing a draw. A skipped frame does neither.
    for (frame, layout, paint) in [(1, true, true), (2, true, false), (3, false, false)] {
        let mut spans = phases(frame);
        let args = &spans.next().unwrap()["args"];
        assert_eq!(args["wake"], "host");
        assert_eq!(args["layout_ran"], layout);
        assert_eq!(args["paint_ran"], paint);
        assert!(spans.all(|span| span["args"].get("wake").is_none()));
    }
    assert_eq!(
        phases(1)
            .map(|e| e["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "Frame",
            "Layout + damage",
            "Scene + batching",
            "Device draw (CPU)"
        ]
    );
    assert_eq!(
        phases(2)
            .map(|e| e["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["Frame", "Layout + damage"]
    );
    assert_eq!(
        (
            phases(3).count(),
            &phases(3).next().unwrap()["args"]["skipped"]
        ),
        (1, &json!(true))
    );
    for f in 1..=3 {
        let mut g = phases(f);
        let p = g.next().unwrap();
        let (s, e) = (
            p["ts"].as_u64().unwrap(),
            p["ts"].as_u64().unwrap() + p["dur"].as_u64().unwrap(),
        );
        for ev in g {
            let ts = ev["ts"].as_u64().unwrap();
            assert!(ev["ph"] == "X" && ts >= s && ts + ev["dur"].as_u64().unwrap() <= e);
        }
    }
    for _ in 0..260 {
        app.frame(&FrameInput::default());
    }
    let cap = events(&app);
    assert_eq!(
        (
            cap.len(),
            &cap[0]["args"]["frame"],
            &cap.last().unwrap()["args"]["frame"]
        ),
        (256, &json!(8), &json!(263))
    );
    app.enable_perfetto_trace();
    assert!(events(&app).is_empty());
}

#[cfg(not(feature = "taffy-layout"))]
view_app!(OverlappingColumn, bool, |changed, ui| {
    ui.column(Style::default(), |ui| {
        ui.spacer(Style::default().height(50.0));
        ui.column(Style::default().height(40.0).gap(-30.0), |ui| {
            ui.spacer(Style::default().height(5.0));
            ui.label(if *changed { "updated" } else { "initial" });
        });
    });
});

#[cfg(not(feature = "taffy-layout"))]
#[test]
fn a_later_column_child_can_paint_above_an_offscreen_sibling() {
    let mut app = App::<OverlappingColumn>::new(false, Size::new(160.0, 40.0));
    app.frame(&FrameInput::default());
    assert!(app.scene_texts().iter().any(|text| text == "initial"));

    // On this frame the damage is limited to the label. Its earlier sibling
    // is below both the viewport and the damaged area.
    app.model = true;
    app.frame(&FrameInput::default());
    let label_rect = app.find_rect("updated").unwrap();
    assert!(label_rect.y < 40.0 && label_rect.bottom() < 50.0);
    assert!(app.scene_texts().iter().any(|text| text == "updated"));
}

view_app!(PpmSnapshot, (), |_, ui| ui.label("capture"));

#[test]
fn ppm_snapshot_preserves_pixels_with_cpu_rendering_disabled() {
    let mut app = App::<PpmSnapshot>::new((), Size::new(120.0, 60.0));
    app.set_scale_factor(2.0);
    app.frame(&FrameInput::default());
    let dir = tempfile::tempdir().unwrap();
    let expected = dir.path().join("reference.ppm");
    let actual = dir.path().join("external.ppm");
    app.write_ppm(expected.to_str().unwrap()).unwrap();

    app.set_cpu_render(false);
    app.frame(&FrameInput::default());
    app.write_ppm(actual.to_str().unwrap()).unwrap();

    assert!(app.renderer.fb.is_empty());
    assert_eq!(
        std::fs::read(actual).unwrap(),
        std::fs::read(expected).unwrap()
    );
}
