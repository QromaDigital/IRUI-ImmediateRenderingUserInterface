//! Replay a newline-delimited file inventory. See PERF.md for timed boundaries.
use irui::*;
use std::io::{self, Write};
use std::time::Instant;

enum Files {
    Invalidate(Vec<String>),
    Slide(Vec<String>, f32),
    Rename(Vec<Signal<String>>),
    Select(Vec<(String, bool)>),
}

impl ImmediateApp for Files {
    fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
        match self {
            Self::Invalidate(paths) => {
                for path in paths {
                    ui.label(path);
                }
            }
            Self::Slide(paths, inset) => {
                ui.column(Style::default().padding_all(*inset), |ui| {
                    for (index, path) in paths.iter().enumerate() {
                        ui.motion(index as u64 + 1, Spring::new(0.0, 0.0));
                        ui.label(path);
                    }
                });
            }
            Self::Rename(paths) => {
                for path in paths {
                    ui.label_signal(path);
                }
            }
            Self::Select(entries) => {
                for (path, selected) in entries {
                    ui.toggle(selected, path);
                }
            }
        }
    }
}

fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let input = args.next().expect("expected paths file");
    let mode = args
        .next()
        .expect("expected invalidate, slide, rename or select");
    let paths: Vec<_> = std::fs::read_to_string(input)?
        .lines()
        .map(str::to_owned)
        .collect();
    let count = paths.len();
    assert!(count > 0);
    let model = match mode.as_str() {
        "invalidate" => Files::Invalidate(paths),
        "slide" => Files::Slide(paths, 0.0),
        "rename" => Files::Rename(paths.into_iter().map(Signal::new).collect()),
        "select" => Files::Select(paths.into_iter().map(|path| (path, true)).collect()),
        _ => panic!("unknown workload"),
    };
    let mut harness = TestHarness::<Immediate<Files>>::new(model, Size::new(1024.0, 768.0));
    let ids: Vec<_> = if matches!(harness.app.model, Files::Invalidate(_)) {
        let nodes = harness.access_nodes();
        assert_eq!(nodes.len(), count);
        nodes.into_iter().map(|node| node.id).collect()
    } else {
        Vec::new()
    };
    let start = Instant::now();
    let mut snapshot = String::new();
    let mut stats = None;
    match &mut harness.app.model {
        Files::Invalidate(_) => {
            for id in ids {
                harness.app.request_repaint(id);
            }
        }
        Files::Slide(_, inset) => *inset = 24.0,
        Files::Rename(paths) => paths[0].set(format!("renamed/{}", paths[0].peek())),
        Files::Select(_) => snapshot = harness.a11y_snapshot(),
    }
    if mode != "select" {
        stats = Some(harness.frame(&FrameInput::default()));
    }
    let elapsed = start.elapsed();
    if let Some(frame) = stats {
        assert!(!frame.skipped && frame.damage_area > 0.0);
    } else {
        assert_eq!(snapshot.lines().count(), 2 * count);
    }
    println!("{mode}\t{count}\t{:.3}", elapsed.as_secs_f64() * 1000.0);
    if let Some(output) = args.next() {
        let mut proof = io::BufWriter::new(std::fs::File::create_new(output)?);
        let app = &harness.app;
        writeln!(proof, "{snapshot}{stats:?}\n{:?}", app.last_damage_rects())?;
        writeln!(proof, "{:?}\n{:?}", app.scene(), app.scene_texts())?;
        for node in harness.access_nodes() {
            writeln!(proof, "{node:?}")?;
        }
        for pixel in &app.renderer.fb {
            proof.write_all(&pixel.to_le_bytes())?;
        }
        proof.flush()?;
    }
    Ok(())
}
