//! `Ui::reactive` / `Ui::memo` skip view work for subtrees whose signals and
//! inputs did not change, without losing input, focus or accessibility.

mod common;
use common::{center, fi_click as click, fi_key, fi_text};
use irui::*;
use std::{cell::Cell, rc::Rc};

fn idle() -> FrameInput {
    FrameInput::default()
}

struct Rows {
    cells: Vec<Signal<u32>>,
    builds: Vec<Rc<Cell<u32>>>,
    clicks: u32,
}
impl Rows {
    fn new(n: usize) -> Self {
        Self {
            cells: (0..n).map(|_| Signal::new(0)).collect(),
            builds: (0..n).map(|_| Rc::new(Cell::new(0))).collect(),
            clicks: 0,
        }
    }
    fn builds(&self) -> Vec<u32> {
        self.builds.iter().map(|b| b.get()).collect()
    }
}

#[derive(Clone)]
enum RowMsg {
    Clicked(usize),
}
struct RowsApp;
impl Program for RowsApp {
    type Model = Rows;
    type Msg = RowMsg;
    fn update(m: &mut Rows, msg: RowMsg) -> Task<Self::Msg> {
        let RowMsg::Clicked(i) = msg;
        m.clicks += 1;
        m.cells[i].update(|v| *v += 100);
        Task::none()
    }
    fn view(m: &mut Rows, ui: &mut Ui<'_, RowMsg>) {
        ui.column(Style::default().gap(2.0), |ui| {
            for (i, (cell, builds)) in m.cells.iter().zip(&m.builds).enumerate() {
                ui.reactive(i as u64, |ui| {
                    builds.set(builds.get() + 1);
                    ui.row(Style::default().gap(4.0), |ui| {
                        ui.label(format!("row {i} = {}", cell.get()));
                        ui.add(Button::new(format!("bump {i}")).on_press(RowMsg::Clicked(i)));
                    });
                });
            }
        });
    }
}

#[test]
fn signal_change_rebuilds_only_the_regions_that_read_it() {
    let mut app = App::<RowsApp>::new(Rows::new(5), Size::new(400.0, 400.0));
    app.frame(&idle());
    assert_eq!(app.model.builds(), [1; 5]);
    assert_eq!((app.stats.memo_hits, app.stats.memo_misses), (0, 5));

    let s = app.frame(&idle());
    assert!(s.skipped, "nothing changed, so the frame is skipped");
    assert_eq!(app.model.builds(), [1; 5]);
    assert_eq!(app.stats.memo_hits, 5);

    app.model.cells[2].set(7);
    let s = app.frame(&idle());
    assert!(!s.skipped);
    assert_eq!(app.model.builds(), [1, 1, 2, 1, 1]);
    assert_eq!((app.stats.memo_hits, app.stats.memo_misses), (9, 6));
    let texts = app.scene_texts();
    assert!(texts.iter().any(|t| t == "row 2 = 7"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "row 4 = 0"), "{texts:?}");

    // Same value again is not a change.
    app.model.cells[2].set(7);
    app.frame(&idle());
    assert_eq!(app.model.builds(), [1, 1, 2, 1, 1]);
}

#[test]
fn clicks_reach_buttons_inside_reused_regions() {
    let mut app = App::<RowsApp>::new(Rows::new(3), Size::new(400.0, 300.0));
    app.frame(&idle());
    app.frame(&idle());
    let r = app.find_rect("bump 1").unwrap();
    app.frame(&click(center(r)));
    assert_eq!(app.model.clicks, 1);
    // Only the clicked row reran (input), then again for its signal change.
    assert_eq!(app.model.builds(), [1, 2, 1]);
    app.frame(&idle());
    assert_eq!(app.model.builds(), [1, 3, 1]);
    assert!(app.find_rect("row 1 = 100").is_some());

    // A click on empty space reruns nothing.
    app.frame(&click(Point::new(395.0, 295.0)));
    assert_eq!(app.model.builds(), [1, 3, 1]);
}

#[test]
fn expanding_a_cached_row_for_input_keeps_its_own_child_rects() {
    let mut app = App::<RowsApp>::new(Rows::new(6), Size::new(400.0, 300.0));
    app.frame(&idle());
    let button = app.find_rect("bump 0").unwrap();
    app.model.cells[5].set(1);
    app.frame(&idle());
    app.frame(&FrameInput {
        mouse: Some(center(button)),
        mouse_down: true,
        ..idle()
    });
    assert_eq!(app.find_rect("bump 0"), Some(button));
    assert_eq!(app.model.builds(), [2, 1, 1, 1, 1, 2]);
}

#[cfg(not(feature = "taffy-layout"))]
#[test]
fn hover_over_an_overflowing_cached_button_matches_a_fresh_frame() {
    view_app!(Overflow, usize, |tick, ui| {
        ui.label(format!("frame {tick}"));
        ui.memo(1, 0, |ui| {
            ui.column(Style::default().height(12.0), |ui| {
                ui.label("inside");
                ui.button("outside");
            });
        });
    });
    let viewport = Size::new(200.0, 120.0);
    let mut app = App::<Overflow>::new(0, viewport);
    app.frame(&idle());
    let point = center(app.find_rect("outside").unwrap());
    for mouse in [None, Some(point), None] {
        app.model += 1;
        let input = FrameInput { mouse, ..idle() };
        app.frame(&input);
        let mut fresh = App::<Overflow>::new(app.model, viewport);
        fresh.frame(&input);
        assert!(app.renderer.fb == fresh.renderer.fb, "pointer {mouse:?}");
    }
    assert_eq!(app.stats.memo_hits, 3);
}

#[test]
fn inspection_preserves_parentage_and_geometry_on_skips_and_region_replay() {
    view_app!(Options, (), |_, ui| {
        ui.label("header");
        for index in 0..32 {
            ui.reactive(index, |ui| {
                ui.column(Style::default(), |ui| {
                    let mut selected = true;
                    ui.toggle(&mut selected, format!("option {index}"));
                });
            });
        }
    });
    let mut harness = TestHarness::<Options>::new((), Size::new(480.0, 1000.0));
    let nodes = harness.access_nodes();
    let arena = harness.app.arena_snapshot();
    let layout = harness.layout_snapshot();
    let snapshot = harness.a11y_snapshot();
    assert_eq!(nodes.len(), 65);
    for [toggle, label] in nodes[1..].as_chunks::<2>().0 {
        assert!(toggle.focusable);
        assert_eq!(label.parent, Some(toggle.id));
    }
    assert!(snapshot.contains("\n  Text \"option 31\"\n"));
    for repaint in [false, true, false] {
        if repaint {
            harness.app.request_repaint(ROOT_ID);
        }
        assert_eq!(harness.frame(&idle()).skipped, !repaint);
        assert_eq!(harness.access_nodes(), nodes);
        assert_eq!(harness.app.arena_snapshot(), arena);
        assert_eq!(harness.layout_snapshot(), layout);
        assert_eq!(harness.a11y_snapshot(), snapshot);
    }
}

#[test]
fn accessibility_survives_reuse() {
    let mut app = App::<RowsApp>::new(Rows::new(3), Size::new(400.0, 300.0));
    app.frame(&idle());
    let built = app.accessibility_tree();
    app.model.cells[0].set(1);
    app.frame(&idle());
    let reused = app.accessibility_tree();
    let labels = |t: &[AccessNode]| {
        t.iter()
            .filter(|n| n.role == AccessRole::Button)
            .map(|n| n.label.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(labels(&built), labels(&reused));
    assert_eq!(labels(&reused).len(), 3);
    // An accessibility click lands on a button in a reused region.
    let id = reused
        .iter()
        .find(|n| n.label == "bump 2")
        .map(|n| n.id)
        .unwrap();
    app.frame(&FrameInput {
        access_click: Some(id),
        ..Default::default()
    });
    assert_eq!(app.model.clicks, 1);
}

struct Form {
    name: TextEditor,
    other: TextEditor,
    builds: Rc<Cell<u32>>,
}
view_app!(FormApp, Form, |m, ui| {
    ui.column(Style::default().gap(4.0), |ui| {
        ui.text_editor(&mut m.other, "other", Style::default().width(200.0));
        let b = &m.builds;
        let name = &mut m.name;
        ui.reactive(1, |ui| {
            b.set(b.get() + 1);
            ui.text_editor(name, "name", Style::default().width(200.0));
        });
    });
});

#[test]
fn keyboard_and_focus_reach_reused_regions() {
    let mut app = App::<FormApp>::new(
        Form {
            name: TextEditor::default(),
            other: TextEditor::default(),
            builds: Rc::new(Cell::new(0)),
        },
        Size::new(300.0, 200.0),
    );
    app.frame(&idle());
    app.frame(&idle());
    let b0 = app.model.builds.get();
    // Focus sits on the first editor; typing there does not touch the region.
    app.frame(&fi_text("a"));
    assert_eq!(
        (app.model.other.text.as_str(), app.model.builds.get()),
        ("a", b0)
    );
    // Tab moves focus into the region, which must rebuild to take it.
    app.frame(&fi_key(KeyAction::Tab));
    assert!(app.model.builds.get() > b0);
    app.frame(&fi_text("z"));
    assert_eq!(app.model.name.text, "z");
    assert_eq!(app.model.other.text, "a");
}

struct Nested {
    outer: Signal<u32>,
    inner: [Signal<u32>; 2],
    builds: [Rc<Cell<u32>>; 3],
}
view_app!(NestedApp, Nested, |m, ui| {
    let m = &*m;
    ui.reactive(10, |ui| {
        m.builds[0].set(m.builds[0].get() + 1);
        ui.label(format!("outer {}", m.outer.get()));
        for i in 0..2 {
            ui.reactive(i, |ui| {
                m.builds[i as usize + 1].set(m.builds[i as usize + 1].get() + 1);
                ui.label(format!("inner {i} {}", m.inner[i as usize].get()));
            });
        }
    });
});

#[test]
fn nested_regions_skip_and_rebuild_independently() {
    let mut app = App::<NestedApp>::new(
        Nested {
            outer: Signal::new(0),
            inner: [Signal::new(0), Signal::new(0)],
            builds: Default::default(),
        },
        Size::new(300.0, 200.0),
    );
    let builds = |a: &App<NestedApp>| a.model.builds.each_ref().map(|b| b.get());
    app.frame(&idle());
    assert_eq!(builds(&app), [1, 1, 1]);
    for _ in 0..3 {
        app.frame(&idle());
    }
    assert_eq!(builds(&app), [1, 1, 1]);
    assert_eq!(app.memo_cache().len(), 3, "inner regions stay cached");

    app.model.inner[1].set(5);
    app.frame(&idle());
    assert_eq!(builds(&app), [2, 1, 2]);
    assert!(app.scene_texts().iter().any(|t| t == "inner 1 5"));

    app.model.outer.set(1);
    app.frame(&idle());
    assert_eq!(builds(&app), [3, 1, 2]);
    assert!(app.scene_texts().iter().any(|t| t == "outer 1"));
    app.model.inner[0].set(7);
    app.frame(&idle());
    assert_eq!(builds(&app), [4, 2, 2]);
    assert!(app.scene_texts().iter().any(|t| t == "inner 0 7"));
}

struct Toggle {
    show: bool,
    inputs: u64,
    builds: Rc<Cell<u32>>,
    bound: Signal<String>,
}
view_app!(ToggleApp, Toggle, |m, ui| {
    if m.show {
        let (b, bound) = (&m.builds, &m.bound);
        ui.memo(3, m.inputs, |ui| {
            b.set(b.get() + 1);
            ui.label_signal(bound);
            ui.label(format!("size {:?}", ui.viewport().map(|v| v.w)));
        });
    }
});

#[test]
fn inputs_viewport_bindings_and_pruning() {
    let mut app = App::<ToggleApp>::new(
        Toggle {
            show: true,
            inputs: 1,
            builds: Rc::new(Cell::new(0)),
            bound: Signal::new("first".into()),
        },
        Size::new(300.0, 200.0),
    );
    app.frame(&idle());
    app.frame(&idle());
    assert_eq!(app.model.builds.get(), 1);
    // `label_signal` peeks, so the region is reused but the binding still
    // updates the retained label.
    app.model.bound.set("second".into());
    app.frame(&idle());
    assert_eq!(app.model.builds.get(), 1);
    assert!(app.scene_texts().iter().any(|t| t == "second"));
    app.model.inputs = 2;
    app.frame(&idle());
    assert_eq!(app.model.builds.get(), 2);
    app.resize(Size::new(320.0, 200.0));
    app.frame(&idle());
    assert_eq!(app.model.builds.get(), 3);
    assert!(app.scene_texts().iter().any(|t| t == "size Some(320.0)"));
    app.model.show = false;
    app.frame(&idle());
    assert!(app.memo_cache().is_empty(), "unused regions are dropped");
}

view_app!(RemovingRegions, usize, |phase, ui| {
    ui.label(format!("phase {}", *phase));
    if *phase < 2 {
        ui.memo(1, 0, |ui| ui.label("removed"));
    }
    ui.memo(2, 0, |ui| ui.label("kept"));
});

#[test]
fn removing_a_cached_region_preserves_pointer_hits_and_remaining_rects() {
    let mut app = App::<RemovingRegions>::new(0, Size::new(400.0, 300.0));
    app.frame(&idle());
    app.model = 1;
    app.frame(&idle());
    assert_eq!(app.stats.memo_hits, 2);
    assert!(app.find_rect("removed").is_some());

    app.model = 2;
    app.frame(&FrameInput {
        mouse: Some(Point::new(399.0, 299.0)),
        ..Default::default()
    });
    assert!(app.find_rect("removed").is_none());
    let kept = app.find_rect("kept").unwrap();
    let kept_id = app
        .arena_snapshot()
        .iter()
        .find(|node| node.text == "kept")
        .unwrap()
        .id;
    assert!(app.hit_test(center(kept)).contains(&kept_id));
}

view_app!(FloatingBeforeMemo, (), |_, ui| {
    ui.floating(Point::new(110.0, 20.0), Style::default(), |ui| {
        ui.label("floating");
    });
    ui.memo(1, 0, |ui| ui.label("cached in flow"));
});

#[test]
fn a_memo_can_capture_after_an_earlier_floating_sibling() {
    let mut app = App::<FloatingBeforeMemo>::new((), Size::new(250.0, 100.0));
    app.frame(&idle());
    app.frame(&idle());
    assert_eq!(app.stats.memo_hits, 1);
    assert!(app.find_rect("cached in flow").is_some());
    assert!(app.find_rect("floating").is_some());
}

struct MultiSigDynamic {
    a: Signal<u32>,
    b: Signal<u32>,
    multi_child: Signal<bool>,
    builds: Rc<Cell<u32>>,
}
view_app!(MultiSigDynamicApp, MultiSigDynamic, |m, ui| {
    let m = &*m;
    ui.column(Style::default(), |ui| {
        ui.reactive(42, |ui| {
            m.builds.set(m.builds.get() + 1);
            let va = m.a.get();
            let vb = m.b.get();
            if m.multi_child.get() {
                ui.label(format!("a={va}"));
                ui.label(format!("b={vb}"));
            } else {
                ui.row(Style::default().gap(4.0), |ui| {
                    ui.label(format!("pair={va}:{vb}"));
                });
            }
        });
    });
});

#[test]
fn reactive_tracks_multiple_signals_and_shape_changes() {
    let mut app = App::<MultiSigDynamicApp>::new(
        MultiSigDynamic {
            a: Signal::new(1),
            b: Signal::new(2),
            multi_child: Signal::new(false),
            builds: Rc::new(Cell::new(0)),
        },
        Size::new(300.0, 150.0),
    );
    app.frame(&idle());
    assert_eq!(app.model.builds.get(), 1);
    assert!(app.scene_texts().iter().any(|t| t == "pair=1:2"));

    // Idle reuses the unwrapped container.
    let s = app.frame(&idle());
    assert!(s.skipped && app.model.builds.get() == 1);

    // Changing the second signal invalidates the multi-dep region.
    app.model.b.set(9);
    app.frame(&idle());
    assert_eq!(app.model.builds.get(), 2);
    assert!(app.scene_texts().iter().any(|t| t == "pair=1:9"));

    // Dynamically switching from single container to multiple sibling children
    // falls back to wrapped capture cleanly and still caches on idle.
    app.model.multi_child.set(true);
    app.frame(&idle());
    assert_eq!(app.model.builds.get(), 3);
    assert!(app.scene_texts().iter().any(|t| t == "a=1"));
    assert!(app.scene_texts().iter().any(|t| t == "b=9"));
    let s = app.frame(&idle());
    assert!(s.skipped && app.model.builds.get() == 3);
}

struct EmptyRegion;
impl Program for EmptyRegion {
    type Model = ();
    type Msg = ();

    fn update(_: &mut (), _: ()) -> Task<()> {
        Task::none()
    }

    fn view(_: &mut (), ui: &mut Ui<'_, ()>) {
        ui.label("before");
        ui.memo(1, 0, |_| {});
        ui.label("after");
    }
}

#[test]
fn empty_memo_after_a_sibling_is_reused() {
    let mut app = App::<EmptyRegion>::new((), Size::new(200.0, 100.0));
    app.frame(&idle());
    assert!(app.frame(&idle()).skipped);
    assert_eq!(app.stats.memo_hits, 1);
    assert!(app.find_rect("after").is_some());
}

#[cfg(feature = "shaped-text")]
#[test]
fn changing_all_shaped_rows_keeps_offscreen_text_out_of_the_cpu_scene() {
    let viewport = Size::new(350.0, 140.0);
    let text = Rc::new(CosmicTextSystem::new());
    let mut incremental = App::<RowsApp>::new(Rows::new(150), viewport);
    let mut reference = App::<RowsApp>::new(Rows::new(150), viewport);
    incremental.set_text_system(text.clone());
    reference.set_text_system(text);
    incremental.frame(&idle());

    for cell in incremental.model.cells.iter().chain(&reference.model.cells) {
        cell.set(7);
    }
    incremental.frame(&idle());
    reference.frame(&idle());

    let text = incremental.scene_texts();
    assert!(text.iter().any(|row| row == "row 0 = 7"));
    assert!(!text.iter().any(|row| row == "row 149 = 7"));
    assert_eq!(incremental.renderer.fb, reference.renderer.fb);
    assert!(incremental.frame(&idle()).skipped);
}
