//! Shaped editor replay. See docs/benchmarks for inputs and proof format.
use irui::text_doc::{end_of_insert, DocumentRevision};
use irui::*;
use std::borrow::Cow;
use std::cell::Cell;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::rc::Rc;
use std::time::{Duration, Instant};

const SAMPLES: usize = 24;
const VIEWPORT: Size = Size { w: 640.0, h: 240.0 };

struct Editor<Doc>(std::marker::PhantomData<Doc>);

impl<Doc: Document> Program for Editor<Doc> {
    type Model = TextView<Doc>;
    type Msg = ();

    fn update(_: &mut Self::Model, _: ()) -> Task<()> {
        Task::none()
    }

    fn view(model: &mut Self::Model, ui: &mut Ui<'_, ()>) {
        ui.text_view(model, Style::default().height(220.0));
    }
}

struct Timed<Doc> {
    doc: Doc,
    splice: Duration,
    range: Cell<Duration>,
}

impl<Doc: Document> Document for Timed<Doc> {
    fn revision(&self) -> DocumentRevision {
        self.doc.revision()
    }
    fn line_count(&self) -> usize {
        self.doc.line_count()
    }
    fn line(&self, index: usize) -> Cow<'_, str> {
        self.doc.line(index)
    }
    fn replace(&mut self, from: Pos, to: Pos, with: &str) -> bool {
        let start = Instant::now();
        let changed = self.doc.replace(from, to, with);
        self.splice += start.elapsed();
        changed
    }
    fn text_range(&self, from: Pos, to: Pos) -> String {
        let start = Instant::now();
        let text = self.doc.text_range(from, to);
        self.range.set(self.range.get() + start.elapsed());
        text
    }
}

fn open<Doc: Document>(doc: Doc, system: &Rc<CosmicTextSystem>) -> App<Editor<Doc>> {
    let mut app = App::new(TextView::editor(doc), VIEWPORT);
    app.set_text_system(system.clone());
    app.frame(&FrameInput::default());
    let editor = app
        .accessibility_tree()
        .into_iter()
        .find(|node| node.label.ends_with(" lines"))
        .unwrap();
    app.set_focus_by_id(Some(editor.id));
    app.frame(&FrameInput::default());
    assert!(app.ime_cursor_area().is_some());
    app
}

fn replay<Doc: Document>(
    name: &str,
    create: impl Fn(&str) -> Doc,
    text: impl Fn(&Doc) -> String,
    system: &Rc<CosmicTextSystem>,
    long: &str,
    source: &str,
    proof: &mut impl Write,
) {
    let paste = source.lines().take(1000).collect::<Vec<_>>().join("\n");
    assert_eq!(paste.lines().count(), 1000);
    let at = Pos::new(500, 0);
    let end = end_of_insert(at, &paste);
    let mut app = open(create(long), system);
    app.model.set_cursor(Pos::new(0, long.len()));
    for step in 0..SAMPLES {
        let input = FrameInput {
            key: Some(KeyAction::Left),
            mods: KeyMods {
                shift: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let start = Instant::now();
        app.frame(&input);
        let elapsed = start.elapsed();
        println!("{name} select {step} {}", elapsed.as_nanos());
        assert_eq!(text(&app.model.doc), long);
        snapshot(&app, long, proof);
    }

    let mut view = TextView::editor(Timed {
        doc: create(source),
        splice: Duration::ZERO,
        range: Cell::default(),
    });
    let mut app = open(create(source), system);
    app.enable_perfetto_trace();
    for step in 0..SAMPLES {
        app.model.set_cursor(at);
        view.set_cursor(at);
        for operation in [
            "type",
            "untyped",
            "paste",
            "delete",
            "undo_delete",
            "redo_delete",
            "restore",
            "undo_paste",
        ] {
            if operation == "delete" {
                view.edit.set_cursor(&view.doc, at, true);
                app.model.edit.set_cursor(&app.model.doc, at, true);
            }
            let start = Instant::now();
            let payload = if operation == "paste" {
                paste.clone()
            } else {
                String::new()
            };
            let allocation = start.elapsed();
            let start = Instant::now();
            let changed = match operation {
                "type" => view.edit.insert(&mut view.doc, "a"),
                "paste" => view.edit.paste(&mut view.doc, &payload),
                "delete" => view
                    .edit
                    .delete(&mut view.doc, false, &text_edit::CharSegmenter),
                "redo_delete" => view.edit.redo(&mut view.doc),
                _ => view.edit.undo(&mut view.doc),
            };
            let edit = start.elapsed();
            assert!(changed);
            let splice = std::mem::take(&mut view.doc.splice);
            let range = view.doc.range.take();
            let mut input = FrameInput::default();
            match operation {
                "type" => input.text = "a".to_owned(),
                "paste" => input.paste = Some(payload),
                "delete" => input.key = Some(KeyAction::Delete),
                "redo_delete" => input.command = Some(EditCommand::Redo),
                _ => input.command = Some(EditCommand::Undo),
            }
            let start = Instant::now();
            app.frame(&input);
            let frame = start.elapsed();
            println!(
                "{name} {operation} {step} {} {} {} {} {} {}",
                edit.as_nanos(),
                allocation.as_nanos(),
                splice.as_nanos(),
                range.as_nanos(),
                edit.saturating_sub(splice + range).as_nanos(),
                frame.as_nanos()
            );
            let actual = text(&app.model.doc);
            assert_eq!(actual, text(&view.doc.doc));
            assert_eq!(app.model.edit.selection(), view.edit.selection());
            if operation == "paste" {
                assert_eq!(app.model.edit.cursor(), end);
            }
            if matches!(
                operation,
                "delete" | "redo_delete" | "undo_paste" | "untyped"
            ) {
                assert_eq!(actual, source);
            }
            snapshot(&app, &actual, proof);
        }
    }
    app.write_perfetto_trace(File::create_new(format!("{name}.json")).unwrap())
        .unwrap();
}

fn snapshot<Doc: Document>(app: &App<Editor<Doc>>, text: &str, proof: &mut impl Write) {
    let view = &app.model;
    writeln!(
        proof,
        "{:?} {:?} {} {:?} {:?} {}",
        view.edit.cursor(),
        view.edit.anchor(),
        view.first_visible_line(),
        app.ime_cursor_area(),
        app.scene_texts(),
        text.len()
    )
    .unwrap();
    proof.write_all(text.as_bytes()).unwrap();
    assert_eq!(app.renderer.fb.len(), (VIEWPORT.w * VIEWPORT.h) as usize);
    for pixel in &app.renderer.fb {
        proof.write_all(&pixel.to_le_bytes()).unwrap();
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let long = fs::read_to_string(args.next().unwrap())
        .unwrap()
        .lines()
        .collect::<Vec<_>>()
        .join(" ");
    let source = fs::read_to_string(args.next().unwrap())
        .unwrap()
        .as_str()
        .replace("\r\n", "\n");
    let start = Instant::now();
    let system = Rc::new(CosmicTextSystem::new());
    let constructor = start.elapsed();
    let mut app = App::<Editor<Lines>>::new(TextView::editor(Lines::from_text(&long)), VIEWPORT);
    app.set_text_system(system.clone());
    app.frame(&FrameInput::default());
    let first = start.elapsed();
    app.frame(&FrameInput::default());
    let visible = start.elapsed();
    assert!(app.scene_texts().iter().any(|label| label.len() > 8));
    println!(
        "startup {} {} {}",
        constructor.as_nanos(),
        first.as_nanos(),
        visible.as_nanos()
    );
    if let Some(path) = args.next() {
        let mut proof = BufWriter::new(File::create_new(path).unwrap());
        replay(
            "lines",
            Lines::from_text,
            Lines::text,
            &system,
            &long,
            &source,
            &mut proof,
        );
        replay(
            "rope",
            |input| RopeEditor::new(input.to_owned()),
            RopeEditor::text,
            &system,
            &long,
            &source,
            &mut proof,
        );
        proof.flush().unwrap();
    }
}
