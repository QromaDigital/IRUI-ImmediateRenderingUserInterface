//! Frozen real-input RAM & output-equivalence benchmark for IRUI.
//!
//! Tracks exact heap allocations through a `#[global_allocator]` wrapper and
//! renders every damaged frame via `CpuRenderer::render_strips_in_with_sys`
//! into a reusable 8-row strip buffer, hashing every rendered pixel, scene
//! item (with resolved text rather than raw `InternId`) and the
//! full accessibility tree.
//! Each output digest covers the frame sequence. Allocation totals exclude
//! the temporary scene and accessibility data collected just for the digest.
//!
//! Run:
//!   cargo +stable-x86_64-pc-windows-msvc build --locked --release --no-default-features --example bench_ram
//!   .\target\release\examples\bench_ram.exe
//!   cargo +stable-x86_64-pc-windows-msvc build --locked --release --no-default-features --features shaped-text --example bench_ram
//!   .\target\release\examples\bench_ram.exe --shaped

use irui::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
#[cfg(feature = "shaped-text")]
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

struct TrackingAlloc;

static CUR_BYTES: AtomicUsize = AtomicUsize::new(0);
static PEAK_BYTES: AtomicUsize = AtomicUsize::new(0);
static TOTAL_ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);
static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    // Hashing the accessibility output creates temporary copies of its labels.
    // Those copies are benchmark instrumentation and do not escape the sample.
    static SAMPLING_OUTPUT: Cell<bool> = const { Cell::new(false) };
}

fn tracking() -> bool {
    !SAMPLING_OUTPUT.try_with(Cell::get).unwrap_or(false)
}

unsafe impl GlobalAlloc for TrackingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() && tracking() {
            let size = layout.size();
            let cur = CUR_BYTES.fetch_add(size, Ordering::Relaxed) + size;
            let mut peak = PEAK_BYTES.load(Ordering::Relaxed);
            while cur > peak {
                match PEAK_BYTES.compare_exchange_weak(
                    peak,
                    cur,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => break,
                    Err(actual) => peak = actual,
                }
            }
            TOTAL_ALLOC_BYTES.fetch_add(size, Ordering::Relaxed);
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        if tracking() {
            CUR_BYTES.fetch_sub(layout.size(), Ordering::Relaxed);
        }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() && tracking() {
            let old_size = layout.size();
            let cur = if new_size >= old_size {
                let diff = new_size - old_size;
                TOTAL_ALLOC_BYTES.fetch_add(diff, Ordering::Relaxed);
                CUR_BYTES.fetch_add(diff, Ordering::Relaxed) + diff
            } else {
                let diff = old_size - new_size;
                CUR_BYTES.fetch_sub(diff, Ordering::Relaxed) - diff
            };
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            let mut peak = PEAK_BYTES.load(Ordering::Relaxed);
            while cur > peak {
                match PEAK_BYTES.compare_exchange_weak(
                    peak,
                    cur,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => break,
                    Err(actual) => peak = actual,
                }
            }
        }
        new_ptr
    }
}

#[global_allocator]
static GLOBAL: TrackingAlloc = TrackingAlloc;

#[derive(Clone, Copy)]
struct MemSnap {
    cur: usize,
    peak: usize,
    total_alloc: usize,
    alloc_count: usize,
}

fn reset_mem() -> MemSnap {
    let cur = CUR_BYTES.load(Ordering::SeqCst);
    PEAK_BYTES.store(cur, Ordering::SeqCst);
    TOTAL_ALLOC_BYTES.store(0, Ordering::SeqCst);
    ALLOC_COUNT.store(0, Ordering::SeqCst);
    MemSnap {
        cur,
        peak: cur,
        total_alloc: 0,
        alloc_count: 0,
    }
}

fn snap_mem() -> MemSnap {
    MemSnap {
        cur: CUR_BYTES.load(Ordering::SeqCst),
        peak: PEAK_BYTES.load(Ordering::SeqCst),
        total_alloc: TOTAL_ALLOC_BYTES.load(Ordering::SeqCst),
        alloc_count: ALLOC_COUNT.load(Ordering::SeqCst),
    }
}

struct Hasher64(u64);

impl Hasher64 {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    #[inline(always)]
    fn write_bytes(&mut self, bytes: &[u8]) {
        let mut h = self.0;
        for &b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        self.0 = h;
    }

    #[inline(always)]
    fn write_u8(&mut self, v: u8) {
        self.write_bytes(&[v]);
    }

    #[inline(always)]
    fn write_u32(&mut self, v: u32) {
        self.write_bytes(&v.to_le_bytes());
    }

    #[inline(always)]
    fn write_u64(&mut self, v: u64) {
        self.write_bytes(&v.to_le_bytes());
    }

    #[inline(always)]
    fn write_f32(&mut self, v: f32) {
        let bits = if v == 0.0 {
            0.0f32.to_bits()
        } else {
            v.to_bits()
        };
        self.write_u32(bits);
    }

    #[inline(always)]
    fn write_f64(&mut self, v: f64) {
        let bits = if v == 0.0 {
            0.0f64.to_bits()
        } else {
            v.to_bits()
        };
        self.write_u64(bits);
    }

    #[inline(always)]
    fn write_str(&mut self, s: &str) {
        self.write_u64(s.len() as u64);
        self.write_bytes(s.as_bytes());
    }

    #[inline(always)]
    fn write_color(&mut self, c: Color) {
        self.write_u32(c.to_argb());
    }

    #[inline(always)]
    fn write_rect(&mut self, r: Rect) {
        self.write_f32(r.x);
        self.write_f32(r.y);
        self.write_f32(r.w);
        self.write_f32(r.h);
    }

    #[inline(always)]
    fn write_point(&mut self, p: Point) {
        self.write_f32(p.x);
        self.write_f32(p.y);
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

struct WorkloadDigest {
    pixel: Hasher64,
    scene: Hasher64,
    a11y: Hasher64,
}

impl WorkloadDigest {
    fn new() -> Self {
        Self {
            pixel: Hasher64::new(),
            scene: Hasher64::new(),
            a11y: Hasher64::new(),
        }
    }

    fn record<P: Program>(&mut self, app: &App<P>, pixel_hash: u64, skipped: bool) {
        // A skipped frame reuses the previous output. Record its position
        // without allocating or visiting an unchanged accessibility tree.
        for hash in [&mut self.pixel, &mut self.scene, &mut self.a11y] {
            hash.write_u8(u8::from(skipped));
        }
        if !skipped {
            let (scene, a11y) = SAMPLING_OUTPUT.with(|sampling| {
                let previous = sampling.replace(true);
                let outputs = hash_frame_outputs(app);
                sampling.set(previous);
                outputs
            });
            self.pixel.write_u64(pixel_hash);
            self.scene.write_u64(scene);
            self.a11y.write_u64(a11y);
        }
    }

    fn finish(&self) -> (u64, u64, u64) {
        (self.pixel.finish(), self.scene.finish(), self.a11y.finish())
    }
}

struct StripRasterDevice {
    w: u32,
    h: u32,
    clear: Color,
    scratch: Vec<u32>,
    #[cfg(feature = "shaped-text")]
    sys: Option<Rc<dyn TextSystem>>,
    last_pixel_hash: u64,
    digest: WorkloadDigest,
    frames_drawn: u64,
}

impl StripRasterDevice {
    fn new(w: u32, h: u32, clear: Color) -> Self {
        let rows = 8u32.min(h.max(1));
        Self {
            w,
            h,
            clear,
            scratch: vec![0u32; (w as usize) * (rows as usize)],
            #[cfg(feature = "shaped-text")]
            sys: None,
            last_pixel_hash: 0,
            digest: WorkloadDigest::new(),
            frames_drawn: 0,
        }
    }

    #[cfg(feature = "shaped-text")]
    fn with_text_system(mut self, sys: Rc<dyn TextSystem>) -> Self {
        self.sys = Some(sys);
        self
    }

    fn frame<P: Program>(&mut self, app: &mut App<P>, input: &FrameInput) -> FrameStats {
        let stats = app.frame_with(input, self);
        self.digest.record(app, self.last_pixel_hash, stats.skipped);
        stats
    }

    fn hash_scene_pixels(&mut self, items: &[DisplayItem], inr: &Interner) -> u64 {
        let mut h = Hasher64::new();
        let w = self.w as usize;
        #[cfg(feature = "shaped-text")]
        let sys_ref: Option<&dyn TextSystem> = self.sys.as_deref();
        #[cfg(not(feature = "shaped-text"))]
        let sys_ref: Option<&dyn TextSystem> = None;
        let ok = CpuRenderer::render_strips_in_with_sys(
            self.w,
            self.h,
            (0, 0, self.w, self.h),
            self.clear,
            items,
            inr,
            sys_ref,
            &mut self.scratch,
            |_first_row, strip| {
                debug_assert_eq!(strip.len() % w, 0);
                for &px in strip {
                    h.write_u32(px);
                }
            },
        );
        assert!(ok, "render_strips failed");
        h.finish()
    }
}

impl GpuDevice for StripRasterDevice {
    fn set_clear(&mut self, color: Color) {
        self.clear = color;
    }

    fn draw(&mut self, _batches: &[Batch], items: &[DisplayItem], interner: &Interner) {
        self.last_pixel_hash = self.hash_scene_pixels(items, interner);
        self.frames_drawn += 1;
    }
}

fn hash_fb(fb: &[u32]) -> u64 {
    let mut h = Hasher64::new();
    for &px in fb {
        h.write_u32(px);
    }
    h.finish()
}

fn hash_frame_outputs<P: Program>(app: &App<P>) -> (u64, u64) {
    let inr = app.interner();
    let mut sh = Hasher64::new();
    for item in app.scene() {
        match item {
            DisplayItem::Rect {
                rect,
                color,
                radius,
                border,
            } => {
                sh.write_u8(1);
                sh.write_rect(*rect);
                sh.write_color(*color);
                sh.write_f32(*radius);
                sh.write_u8(u8::from(border.is_some()));
                if let Some(b) = border {
                    sh.write_color(*b);
                }
            }
            DisplayItem::Text(t) => {
                sh.write_u8(2);
                sh.write_point(t.origin);
                sh.write_str(inr.resolve(t.text));
                sh.write_f32(t.size);
                sh.write_color(t.color);
                sh.write_u8(u8::from(t.bold));
                sh.write_u8(u8::from(t.italic));
            }
            DisplayItem::Image {
                rect,
                path,
                radius,
                opacity,
            } => {
                sh.write_u8(3);
                sh.write_rect(*rect);
                sh.write_str(inr.resolve(*path));
                sh.write_f32(*radius);
                sh.write_u8(*opacity);
            }
            DisplayItem::Border {
                rect,
                color,
                radius,
                width,
            } => {
                sh.write_u8(4);
                sh.write_rect(*rect);
                sh.write_color(*color);
                sh.write_f32(*radius);
                sh.write_f32(*width);
            }
            DisplayItem::Shadow {
                rect,
                radius,
                blur,
                color,
            } => {
                sh.write_u8(5);
                sh.write_rect(*rect);
                sh.write_f32(*radius);
                sh.write_f32(*blur);
                sh.write_color(*color);
            }
            DisplayItem::Line { a, b, width, color } => {
                sh.write_u8(6);
                sh.write_point(*a);
                sh.write_point(*b);
                sh.write_f32(*width);
                sh.write_color(*color);
            }
            DisplayItem::PushClip { rect } => {
                sh.write_u8(7);
                sh.write_rect(*rect);
            }
            DisplayItem::PopClip => {
                sh.write_u8(8);
            }
        }
    }
    let scene_hash = sh.finish();

    let mut ah = Hasher64::new();
    for n in app.accessibility_tree() {
        ah.write_u64(n.id);
        ah.write_u8(u8::from(n.parent.is_some()));
        if let Some(parent) = n.parent {
            ah.write_u64(parent);
        }
        ah.write_u8(u8::from(n.value_range.is_some()));
        if let Some((min, max, step)) = n.value_range {
            ah.write_f64(min);
            ah.write_f64(max);
            ah.write_f64(step);
        }
        ah.write_u8(n.role as u8);
        ah.write_str(&n.label);
        ah.write_rect(n.rect);
        ah.write_u8(u8::from(n.focused));
        ah.write_u8(u8::from(n.disabled));
        ah.write_u8(u8::from(n.focusable));
        ah.write_u8(match n.checked {
            None => 0,
            Some(false) => 1,
            Some(true) => 2,
        });
        ah.write_u8(u8::from(n.checked_mixed));
        if let Some(v) = n.value {
            ah.write_u8(1);
            ah.write_f64(v);
        } else {
            ah.write_u8(0);
        }
        ah.write_u8(match n.expanded {
            None => 0,
            Some(false) => 1,
            Some(true) => 2,
        });
        ah.write_u8(match n.selected {
            None => 0,
            Some(false) => 1,
            Some(true) => 2,
        });
        ah.write_u8(u8::from(n.invalid));
        ah.write_u8(u8::from(n.required));
        ah.write_u8(n.live as u8);
    }
    (scene_hash, ah.finish())
}

#[allow(clippy::too_many_arguments)]
fn report_workload(
    name: &str,
    base: MemSnap,
    end: MemSnap,
    elapsed_ms: f64,
    pixel_hash: u64,
    scene_hash: u64,
    a11y_hash: u64,
    extra: &str,
) {
    let peak_delta = end.peak.saturating_sub(base.cur);
    let steady_delta = end.cur.saturating_sub(base.cur);
    println!(
        "workload={name}\tpeak_delta={peak_delta}\tsteady_delta={steady_delta}\tpeak_abs={}\tcur_abs={}\ttotal_alloc={}\tallocs={}\tms={elapsed_ms:.2}\tpixel={pixel_hash:016x}\tscene={scene_hash:016x}\ta11y={a11y_hash:016x}{extra}",
        end.peak, end.cur, end.total_alloc, end.alloc_count
    );
}

// ---------------------------------------------------------------------------
// 1. dashboard_churn: 40 styled labels + 10 buttons/widgets, dynamic text & colors
// ---------------------------------------------------------------------------
struct DashboardChurn {
    tick: usize,
}
impl ImmediateApp for DashboardChurn {
    fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
        ui.column(Style::default().padding_all(8.0).gap(2.0), |ui| {
            for row in 0..40 {
                let color = Color::from_hex((self.tick * 40 + row) as u32 & 0x00ff_ffff);
                ui.label_styled(
                    format!(
                        "event {}: service {row:02} polled the status endpoint and updated the local cache",
                        self.tick
                    ),
                    Style::default().fg(color),
                );
            }
            ui.row(Style::default().gap(4.0), |ui| {
                for b in 0..10 {
                    ui.button(format!("btn-{b}"));
                }
            });
        });
    }
}

fn run_dashboard_churn(
    frames: usize,
    #[cfg(feature = "shaped-text")] sys: Option<Rc<dyn TextSystem>>,
) {
    let mut dev = StripRasterDevice::new(900, 700, Color::rgb(20, 20, 26));
    #[cfg(feature = "shaped-text")]
    if let Some(ref s) = sys {
        dev = dev.with_text_system(s.clone());
    }
    let base = reset_mem();
    let t0 = Instant::now();
    let mut app =
        App::<Immediate<DashboardChurn>>::new(DashboardChurn { tick: 0 }, Size::new(900.0, 700.0));
    app.set_cpu_render(false);
    #[cfg(feature = "shaped-text")]
    if let Some(s) = sys {
        app.set_text_system(s);
    }
    let input = FrameInput::default();
    for _ in 0..frames {
        app.model.tick += 1;
        let stats = dev.frame(&mut app, &input);
        assert!(!stats.skipped);
    }
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let end = snap_mem();
    let (px, sc, aa) = dev.digest.finish();
    let extra = format!(
        "\tcompactions={}\tinterned={}",
        app.stats.interner_compactions,
        app.interner().len()
    );
    report_workload(
        if cfg!(feature = "shaped-text") && dev.sys_is_some() {
            "dashboard_churn_shaped"
        } else {
            "dashboard_churn"
        },
        base,
        end,
        elapsed_ms,
        px,
        sc,
        aa,
        &extra,
    );
}

// ---------------------------------------------------------------------------
// 2. virtual_table_scroll: 100,000 logical rows, 5,000 distinct target rows
// ---------------------------------------------------------------------------
struct TableModel {
    table: TableState,
    labels: Vec<String>,
}
impl ImmediateApp for TableModel {
    fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
        CentralPanel::default().show(ui, |ui| {
            Table::new("ram-bench")
                .columns([
                    Column::fixed(120.0).header("Service"),
                    Column::remainder().header("Status"),
                ])
                .show(ui, &mut self.table, self.labels.len(), |idx, row| {
                    row.cell(|ui| ui.label(&self.labels[idx]));
                    row.cell(|ui| ui.label("Ready"));
                });
        });
    }
}

fn run_virtual_table_scroll() {
    let labels: Vec<String> = (0..100_000).map(|id| format!("svc-{id:05}")).collect();
    let mut dev = StripRasterDevice::new(640, 420, Color::rgb(20, 20, 26));
    let base = reset_mem();
    let t0 = Instant::now();
    let mut app = App::<Immediate<TableModel>>::new(
        TableModel {
            table: TableState::new(),
            labels,
        },
        Size::new(640.0, 420.0),
    );
    app.set_cpu_render(false);
    let input = FrameInput::default();
    for frame in 0..5_000usize {
        let target = (frame * 19) % 100_000;
        app.model.table.scroll_to_row(target);
        let stats = dev.frame(&mut app, &input);
        assert!(!stats.skipped);
    }
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let end = snap_mem();
    let (px, sc, aa) = dev.digest.finish();
    let extra = format!(
        "\tcompactions={}\tinterned={}",
        app.stats.interner_compactions,
        app.interner().len()
    );
    report_workload(
        "virtual_table_scroll",
        base,
        end,
        elapsed_ms,
        px,
        sc,
        aa,
        &extra,
    );
}

// ---------------------------------------------------------------------------
// 3. multi_regime_app: 303-node interactive app (idle, tick, hover, churn)
// ---------------------------------------------------------------------------
struct MultiRegime {
    tick: Signal<u64>,
    churn: bool,
}
impl ImmediateApp for MultiRegime {
    fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
        let t = self.tick.get();
        ui.column(
            Style::default()
                .bg(Color::from_hex(0x16161e))
                .padding_all(10.0)
                .gap(4.0)
                .grow(1.0),
            |ui| {
                ui.label(format!("frame tick {t}"));
                for i in 0..60 {
                    let lbl = if self.churn {
                        format!("row {i} value {}", t * 1000 + i as u64)
                    } else {
                        format!("row {i}")
                    };
                    ui.row(Style::default().gap(6.0), |ui| {
                        ui.label(&lbl);
                        ui.button("open");
                        ui.label("ready");
                        ui.spacer(Style::default().grow(1.0));
                    });
                }
            },
        );
    }
}

fn run_multi_regime_app(
    idle_n: usize,
    tick_n: usize,
    hover_n: usize,
    churn_n: usize,
    #[cfg(feature = "shaped-text")] sys: Option<Rc<dyn TextSystem>>,
) {
    let mut dev = StripRasterDevice::new(900, 700, Color::rgb(20, 20, 26));
    #[cfg(feature = "shaped-text")]
    if let Some(ref s) = sys {
        dev = dev.with_text_system(s.clone());
    }
    let base = reset_mem();
    let t0 = Instant::now();
    let mut app = App::<Immediate<MultiRegime>>::new(
        MultiRegime {
            tick: Signal::new(0),
            churn: false,
        },
        Size::new(900.0, 700.0),
    );
    app.set_cpu_render(false);
    #[cfg(feature = "shaped-text")]
    if let Some(s) = sys {
        app.set_text_system(s);
    }
    let input = FrameInput::default();
    dev.frame(&mut app, &input);
    for _ in 0..idle_n {
        assert!(dev.frame(&mut app, &input).skipped);
    }
    let mut tick = 0u64;
    for _ in 0..tick_n {
        tick += 1;
        app.model.tick.set(tick);
        assert!(!dev.frame(&mut app, &input).skipped);
    }
    let hover_points: Vec<Point> = app
        .accessibility_tree()
        .into_iter()
        .filter(|n| n.role == AccessRole::Button)
        .map(|n| Point::new(n.rect.x + n.rect.w * 0.5, n.rect.y + n.rect.h * 0.5))
        .collect();
    assert!(!hover_points.is_empty());
    for i in 0..hover_n {
        dev.frame(
            &mut app,
            &FrameInput {
                mouse: Some(hover_points[i % hover_points.len()]),
                ..Default::default()
            },
        );
    }
    app.model.churn = true;
    for _ in 0..churn_n {
        tick += 1;
        app.model.tick.set(tick);
        assert!(!dev.frame(&mut app, &input).skipped);
    }
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let end = snap_mem();
    let (px, sc, aa) = dev.digest.finish();
    let extra = format!(
        "\tcompactions={}\tinterned={}",
        app.stats.interner_compactions,
        app.interner().len()
    );
    report_workload(
        if cfg!(feature = "shaped-text") && dev.sys_is_some() {
            "multi_regime_app_shaped"
        } else {
            "multi_regime_app"
        },
        base,
        end,
        elapsed_ms,
        px,
        sc,
        aa,
        &extra,
    );
}

// ---------------------------------------------------------------------------
// 4. reactive_list: 2,000 Ui::reactive rows (8,002 nodes)
// ---------------------------------------------------------------------------
struct ReactiveList {
    cells: Vec<Signal<u32>>,
}
impl ImmediateApp for ReactiveList {
    fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
        ui.column(Style::default(), |ui| {
            for (i, c) in self.cells.iter().enumerate() {
                ui.reactive(i as u64, |ui| {
                    let v = c.get();
                    ui.row(Style::default().gap(6.0), |ui| {
                        ui.label(format!("row {i}: value {v}"));
                        ui.progress(f64::from(v % 100) / 100.0, Style::default().width(80.0));
                        ui.button(format!("bump {i}"));
                    });
                });
            }
        });
    }
}

fn run_reactive_list() {
    let cells: Vec<Signal<u32>> = (0..2_000).map(|_| Signal::new(0)).collect();
    let mut dev = StripRasterDevice::new(600, 1000, Color::rgb(20, 20, 26));
    let base = reset_mem();
    let t0 = Instant::now();
    let mut app =
        App::<Immediate<ReactiveList>>::new(ReactiveList { cells }, Size::new(600.0, 1000.0));
    app.set_cpu_render(false);
    let input = FrameInput::default();
    dev.frame(&mut app, &input);
    for _ in 0..50 {
        assert!(dev.frame(&mut app, &input).skipped);
    }
    let mut tick = 0u32;
    for _ in 0..100 {
        tick += 1;
        app.model.cells[(tick as usize * 7) % 2_000].set(tick);
        assert!(!dev.frame(&mut app, &input).skipped);
    }
    for _ in 0..60 {
        tick += 1;
        for c in &app.model.cells {
            c.set(tick);
        }
        assert!(!dev.frame(&mut app, &input).skipped);
    }
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let end = snap_mem();
    let (px, sc, aa) = dev.digest.finish();
    let extra = format!(
        "\tcompactions={}\tinterned={}",
        app.stats.interner_compactions,
        app.interner().len()
    );
    report_workload("reactive_list", base, end, elapsed_ms, px, sc, aa, &extra);
}

// ---------------------------------------------------------------------------
// 5. retained_fb_churn: 40 styled labels, 5,000 frames via App::frame() + PPM
// ---------------------------------------------------------------------------
fn run_retained_fb_churn() {
    let mut strip = StripRasterDevice::new(900, 700, Color::rgb(20, 20, 26));
    let base = reset_mem();
    let t0 = Instant::now();
    let mut app =
        App::<Immediate<DashboardChurn>>::new(DashboardChurn { tick: 0 }, Size::new(900.0, 700.0));
    let input = FrameInput::default();
    let mut digest = WorkloadDigest::new();
    for _ in 0..5_000 {
        app.model.tick += 1;
        let stats = app.frame(&input);
        assert!(!stats.skipped);
        digest.record(&app, hash_fb(&app.renderer.fb), stats.skipped);
    }
    let fb_hash = hash_fb(&app.renderer.fb);
    let strip_hash = strip.hash_scene_pixels(app.scene(), app.interner());
    assert_eq!(fb_hash, strip_hash, "retained fb must match strip raster");
    let end = snap_mem();
    let fb_bytes = 900 * 700 * 4;
    let peak_delta = end.peak.saturating_sub(base.cur);
    let non_fb_peak = peak_delta.saturating_sub(fb_bytes);
    let (px, sc, aa) = digest.finish();

    // Also measure streamed PPM write with CPU framebuffer disabled.
    let tmp = std::env::temp_dir().join(format!("irui_bench_ram_{}.ppm", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    app.set_cpu_render(false);
    let ppm_base = reset_mem();
    app.write_ppm(tmp.to_str().unwrap()).expect("write_ppm");
    let ppm_end = snap_mem();
    let ppm_bytes = std::fs::read(&tmp).expect("read ppm");
    let _ = std::fs::remove_file(&tmp);
    let mut ph = Hasher64::new();
    ph.write_bytes(&ppm_bytes);
    let ppm_hash = ph.finish();
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let extra = format!(
        "\tnon_fb_peak={non_fb_peak}\tppm_peak_delta={}\tppm_hash={ppm_hash:016x}\tcompactions={}\tinterned={}",
        ppm_end.peak.saturating_sub(ppm_base.cur),
        app.stats.interner_compactions,
        app.interner().len()
    );
    report_workload(
        "retained_fb_churn",
        base,
        end,
        elapsed_ms,
        px,
        sc,
        aa,
        &extra,
    );
}

// ---------------------------------------------------------------------------
// 6. large_inventory: 10,000 unvirtualized toggle/label rows
// ---------------------------------------------------------------------------
struct LargeInventory {
    entries: Vec<(String, bool)>,
}
impl ImmediateApp for LargeInventory {
    fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
        ui.column(Style::default(), |ui| {
            for (path, selected) in &mut self.entries {
                ui.toggle(selected, path);
            }
        });
    }
}

fn run_large_inventory() {
    let entries: Vec<(String, bool)> = (0..10_000)
        .map(|i| {
            (
                format!("crates/pkg-{:03}/src/module_{:04}.rs", i / 100, i),
                i % 2 == 0,
            )
        })
        .collect();
    let mut dev = StripRasterDevice::new(1024, 768, Color::rgb(20, 20, 26));
    let base = reset_mem();
    let t0 = Instant::now();
    let mut h = TestHarness::<Immediate<LargeInventory>>::new(
        LargeInventory { entries },
        Size::new(1024.0, 768.0),
    );
    h.app.set_cpu_render(false);
    let input = FrameInput::default();
    dev.frame(&mut h.app, &input);
    let snap1 = h.a11y_snapshot();
    h.app.model.entries[0].0 = "crates/pkg-000/src/renamed_0000.rs".to_owned();
    dev.frame(&mut h.app, &input);
    let snap2 = h.a11y_snapshot();
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let end = snap_mem();
    let (px, sc, aa) = dev.digest.finish();
    let mut sh = Hasher64::new();
    sh.write_str(&snap1);
    sh.write_str(&snap2);
    let extra = format!(
        "\tsnap_hash={:016x}\tcompactions={}\tinterned={}",
        sh.finish(),
        h.app.stats.interner_compactions,
        h.app.interner().len()
    );
    report_workload("large_inventory", base, end, elapsed_ms, px, sc, aa, &extra);
}

impl StripRasterDevice {
    fn sys_is_some(&self) -> bool {
        #[cfg(feature = "shaped-text")]
        {
            self.sys.is_some()
        }
        #[cfg(not(feature = "shaped-text"))]
        {
            false
        }
    }
}

fn main() {
    let shaped = std::env::args().any(|a| a == "--shaped");
    if shaped {
        #[cfg(feature = "shaped-text")]
        {
            let sys: Rc<dyn TextSystem> = Rc::new(CosmicTextSystem::new());
            run_dashboard_churn(2_000, Some(sys.clone()));
            run_multi_regime_app(50, 200, 50, 200, Some(sys));
            return;
        }
        #[cfg(not(feature = "shaped-text"))]
        panic!("--shaped requires the shaped-text feature");
    }

    run_dashboard_churn(
        10_000,
        #[cfg(feature = "shaped-text")]
        None,
    );
    run_virtual_table_scroll();
    run_multi_regime_app(
        200,
        500,
        100,
        1_000,
        #[cfg(feature = "shaped-text")]
        None,
    );
    run_reactive_list();
    run_retained_fb_churn();
    run_large_inventory();
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DigestProbe(bool);
    impl ImmediateApp for DigestProbe {
        fn ui(&mut self, ui: &mut Ui<'_, NoMsg>) {
            ui.label(if self.0 { "intermediate" } else { "final" });
        }
    }

    #[test]
    fn workload_digest_distinguishes_intermediate_output_with_the_same_final_frame() {
        let run = |intermediate| {
            let mut app = App::<Immediate<DigestProbe>>::new(
                DigestProbe(intermediate),
                Size::new(128.0, 32.0),
            );
            let mut dev = StripRasterDevice::new(128, 32, Color::BLACK);
            app.set_cpu_render(false);
            let input = FrameInput::default();
            dev.frame(&mut app, &input);
            app.model.0 = false;
            // An input event keeps this frame observable even when the text did not change.
            let stats = dev.frame(
                &mut app,
                &FrameInput {
                    mouse: Some(Point::new(1.0, 1.0)),
                    click_edge: true,
                    ..input
                },
            );
            assert!(!stats.skipped);
            let final_frame = (dev.last_pixel_hash, hash_frame_outputs(&app));
            (dev.digest.finish(), final_frame)
        };
        let ((pixel_a, scene_a, a11y_a), final_a) = run(true);
        let ((pixel_b, scene_b, a11y_b), final_b) = run(false);
        assert_eq!(final_a, final_b);
        assert_ne!(pixel_a, pixel_b);
        assert_ne!(scene_a, scene_b);
        assert_ne!(a11y_a, a11y_b);
    }
}
