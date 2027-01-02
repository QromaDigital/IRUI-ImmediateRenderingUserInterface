# IRUI benchmark results

[Download the workbook](irui-0.2.0-benchmarks.xlsx). The cross-framework fixture sources are in [IRUI-compare-bench](https://github.com/QromaDigital/IRUI-compare-bench).

## Running the expanded suite

```sh
python scripts/benchmark.py 5 all
python scripts/benchmark.py 1 bench_workloads --profile bitmap --long-churn
```

The harness builds stripped release examples once per feature profile and
rotates the launch order across trials. The default matrix covers bitmap
text, shaped text with rope and grapheme editing, and that same shaped profile
with Taffy layout. Use `--profile default` to measure the default desktop
feature set. The document fixture uses `Lines` when `rope` is disabled, so
its bitmap-to-shaped comparison also changes document storage. Raw timing
records, p50/p95/p99/max, peak process RSS, executable sizes and toolchain
metadata go into `target/perf-runs/`. RSS and size apply to the whole process
and executable respectively. The first-paint case begins inside `main` and
includes application and font setup.

The added workloads cover a clipped dashboard with a wrapped multilingual
paragraph, pointer movement across buttons, wheel input over the clipped
content, viewport resizing, 120 spring targets, a 100,000-line editor and
10,000 frames of unique text churn. Taffy comparisons measure the whole
application frame with each solver and the same shaped-text configuration.

```sh
cargo run --locked --release --example bench_workloads --features window,shaped-text -- --gpu
cargo run --locked --release --example bench_native --features window,shaped-text -- --large
cargo run --locked --release --example bench_native --features softbuffer,shaped-text -- --cpu --large
```

The offscreen wgpu cases report application-frame and device-draw timings
when the adapter exposes timestamps. Native runs measure the interval between
successive views in the event loop, including wake scheduling and the previous
frame's submit and present calls. Each completed frame requests the next wake
immediately. The Xvfb PR job rotates base and candidate over both redraw workloads on a software X11
display. For the real-window Windows framework comparison, see the measured
cadence and renderer differences below.

### File inventory replay (2026-12-13)

[bench_files](../../examples/bench_files.rs) builds an unvirtualized 1024 × 768
bitmap UI from 83,901 sorted, registry-relative Rust source paths. Timings
include the edit and next CPU frame, or the entire accessibility snapshot
for `select`. Reading the file, building the initial UI, collecting repaint
IDs and serializing proof data are outside the timer. Each run starts a new
process. Build both revisions with the same example using
`cargo build --locked --release --no-default-features --example bench_files`;
run `target/release/examples/bench_files <paths.txt> <mode> [new-output-file]`.

Windows Ryzen 5 2600, Rust 1.99.0 `x86_64-pc-windows-gnullvm`, fat LTO.
Five trials alternate binary order and rotate the starting workload. Gains
use the **original** median for `3edf813`, not the slower baseline rerun
in the new pairs. The total is the median of the five per-trial sums.

| Mode | Frozen baseline (ms) | Baseline rerun (ms) | Updated (ms) | Updated range (ms) | Speedup |
| --- | ---: | ---: | ---: | ---: | ---: |
| `rename` | 46.415 | 53.542 | 0.407 | 0.385–0.510 | 114.04× |
| `slide` | 2,176.202 | 2,463.873 | 19.532 | 16.561–27.730 | 111.42× |
| `invalidate` | 3,024.420 | 4,923.932 | 17.215 | 14.686–18.764 | 175.69× |
| `select` | 17,222.990 | 24,144.850 | 69.577 | 58.190–111.003 | 247.54× |
| One of each | 22,468.337 | 31,589.522 | 107.957 | 89.822–158.007 | 208.12× |

The input SHA-256 was `4e573e02d9103871c84f695ae584cf44f421c9365830f3d834fd297ff97cdda0`;
the example SHA-256 was `7e34ebc6ecbf276dff79ae22ac8d88a59d0b78ac28eb738e5866584f8b7f08a3`.
An untimed, shared-process comparison linked both versions to give unkeyed
nodes the same source addresses. All 191,395,654 bytes matched, including
IDs, parents, statistics, damage, scenes, resolved text, accessibility and pixels.
Standalone outputs also matched the frozen recordings after mapping only the
address-dependent IDs one-to-one and checking parent links.

These are stress-case medians, not a guarantee for every frame or backend.
In three alternating control trials, median p50 for 2,000 moving labels fell
from 1,516.1 to 182.5 µs. Changing one of 2,000 reactive rows rose from 127.3
to 132.5 µs. See [frame updates](../../ARCHITECTURE.md#frame-updates-and-inspection)
for the conditions that allow incremental layout.

### Shaped editor replay (2026-12-13)

[bench_text_view](../../examples/bench_text_view.rs) uses the checkout **after**
the file inventory work above as its baseline, not stock `3edf813`. The driver,
input bytes and first output recording were frozen before the editor changes.
Windows, Ryzen 5 2600, Rust 1.99.0 `x86_64-pc-windows-gnullvm`, fat LTO, same
installed fonts. Build each version with the same example:

```sh
cargo build --locked --release --no-default-features --features shaped-text,grapheme,rope --example bench_text_view
```

Run `<binary> <hello.txt> <Cargo.lock> proof.bin` from a **fresh directory**
per process. Capture stdout; the program also creates `lines.json` and
`rope.json` traces. Omit `proof.bin` for startup alone. SHA-256 inputs:

- `sample/hello.txt` from cosmic-text `8195b1160ea3aaa7c0fd1b079158de808dc027fb`: `0dca2ba1ce4b5de21a1a6802099610dc0932b771dbf8056822e0551413631ea3`
- IRUI `Cargo.lock`: `1109d24dcaffc69e2dfe6b2b787b6a14c541eb6fefd9e65104ab1b0417bde185`
- Driver: `4c4b3011f955c1888132f8adbb5ff04a688712beee16ce464b3c2b5e0c2859da`

Starting at the end of 14,230 UTF-8 bytes of translations joined with spaces,
extend the selection left 24 times. Separately, at line 500, column 0 of the
LF-normalized lockfile, type `a`, undo, paste the first 1,000 lines (25,159
bytes), select and delete the paste, undo, redo, undo and undo the paste.
Repeat the cycle 24 times per storage backend. Each measurement includes the
input and next 640 x 240 CPU frame, not input construction or proof I/O.
The last stdout column is elapsed nanoseconds. Order: new/old, old/new,
new/old. Take nearest-rank p50/p95 per operation per run (sorted samples
12 and 23 of 24), then the median of each percentile across the three runs.

| Input to frame | Lines before p50/p95 | Lines after | Rope before p50/p95 | Rope after |
| --- | ---: | ---: | ---: | ---: |
| Long selection (ms) | 820.64 / 884.22 | 15.58 / 19.07 | 820.44 / 862.46 | 15.40 / 16.84 |
| Type (µs) | 269.6 / 448.3 | 63.9 / 99.8 | 287.6 / 443.2 | 73.0 / 158.3 |
| Paste (µs) | 601.7 / 900.9 | 358.2 / 714.1 | 584.5 / 713.7 | 312.3 / 434.3 |
| Delete (µs) | 409.5 / 581.3 | 183.7 / 273.8 | 747.7 / 1017.0 | 183.0 / 267.8 |
| Undo delete (µs) | 974.8 / 1166.2 | 711.4 / 777.0 | 957.8 / 1162.8 | 659.0 / 984.6 |
| Redo delete (µs) | 406.2 / 567.2 | 155.4 / 195.7 | 724.6 / 956.6 | 155.6 / 242.8 |
| Undo paste (µs) | 406.4 / 569.5 | 156.1 / 277.3 | 725.4 / 1017.5 | 163.0 / 279.2 |

The first selection **is included**, but p95 misses the slowest of 24. Median
first steps were 819.4 → 252.4 ms (Lines) and 827.5 → 238.1 ms (Rope).
Stable text systems reuse exact measurements of identical fragments at one
font size, bounded by 2 MiB of keys or 2,048 entries per text cache. Changing
the system clears it. A new prefix still goes through the shaper: summing
character advances would change kerning and bidirectional text. Neither the
selection, clipped line, frame nor pixels are memoized by this optimization.

All six `proof.bin` files compared byte-for-byte equal to the original
313,820,294-byte recording (SHA-256
`ce9e2ded4efe61e881ef8c127b464e5997bf1ec12839e688daf9a8fa2c9c4577`).
Compare with `cmp` or `fc.exe /b` on the same host. Each of 432 snapshots
includes full document bytes, caret, anchor, first visible line, IME rectangle,
visible text and every pixel after the action, including undo and redo.
Horizontal scrolling is checked through the visible result, not a private field.

#### Where edit time went

The first five timing columns on edit rows measure a separate document replay:
edit, payload allocation, `replace` (including internal allocations and offsets),
history range read, and remaining edit work including history and cursor updates.
Both documents must agree after every edit. The paint estimate is from the end
of `Device draw (CPU)` to the end of `Frame`, including bookkeeping. These
are separate measurements, not additive components of one frame.

| Paste stage (µs, p50/p95) | Lines before | Lines after | Rope before | Rope after |
| --- | ---: | ---: | ---: | ---: |
| Payload copy | 3.1 / 4.1 | 3.4 / 5.3 | 3.0 / 4.1 | 3.1 / 7.8 |
| Replace | 73.9 / 115.3 | 77.4 / 129.8 | 23.6 / 29.3 | 23.1 / 31.9 |
| Remaining edit | 25.5 / 31.6 | 10.9 / 14.9 | 29.5 / 33.1 | 13.2 / 19.1 |
| Paint estimate | 139 / 202 | 141 / 225 | 148 / 174 | 142 / 217 |

An instrumented copy counted one `Lines` prefix rebuild per paste and four
per delete (p95 at most 0.3 µs total each, near timer resolution). In two
isolated document replays without painting, paste `record_edit` including
cursor and redo maintenance cost 20–23 µs at p50 for Lines and 15–28 µs for
Rope. These allocator-sensitive diagnostics are not subtractions from the
frame benchmark. Ropey's internal index updates remain part of its splice. Streaming directly
into chunks slowed Lines paste splicing, so the original batcher stays. The
main deletion win was reading the removed text for undo: Lines 37.5 / 52.3 →
23.0 / 39.5 µs, Rope 347.3 / 469.3 → 27.8 / 46.6 µs. The rope reads one
slice for ordinary LF ranges and preserves normalized line breaks otherwise.
Not every stage improved: direct Lines undo-delete rose from 68.8 to 72.9 µs
at p50, despite the faster frame.

#### Startup and other probes

Across 20 fresh processes per version, constructor including font discovery
was 81.0 / 101.2 → 79.9 / 84.4 ms. From constructor start, first headless
frame was 166.0 / 195.0 → 135.0 / 139.1 ms and the second frame with populated
shaped text was 224.7 / 254.8 → 136.4 / 140.6 ms. These are not cold OS
caches, native first interaction or display latency. Font discovery stays
synchronous; postponing it could change first-frame metrics and fallback.

Separate 3840 x 2160 probe: 2,000 buttons labeled from nonempty lockfile lines,
three warmups and 24 measurements per stage, three runs per version. Standard
Base64 encoding alone fell from 46.02 / 52.05 to 27.37 / 29.87 ms. All
24,883,200 RGB and 33,177,600 encoded bytes matched the original; the encoded
bytes also matched Python's `base64.b64encode`. This excludes JSON and transport.

| Other stages (ms, p50/p95) | Measured | Scope |
| --- | ---: | --- |
| Forced frame without raster | 0.29 / 0.48 | Includes view and scene preparation |
| Full raster | 8.06 / 8.95 | CPU renderer, full damage |
| Masked copy | 5.07 / 5.47 | RAM destination, not a native surface |
| Screenshot | 33.45 / 37.39 | Repaint and RGB conversion, before encoding |
| Accessibility tree / with JSON | 0.11 / 0.12 and 4.94 / 6.46 | Full query, no transport |
| Arena snapshot | 0.41 / 0.48 | Input to projection, not native control updates |
| Web diff / full HTML | 0.30 / 0.40 and 1.62 / 1.71 | Separate generation paths |
| Change one label / pointer motion | 0.25 / 0.39 and 1.06 / 1.41 | Default layout |
| Same actions with Taffy | 4.85 / 5.64 and 4.55 / 5.16 | One exploratory run, not a solver-only timing |

An instrumented MSVC release copy of `bench_workloads` on a GTX 1070 used
24 warmups and 240 frames per case. Offscreen dashboard instance building
took 59.9 / 94.9 µs vs serialization 2.1 / 3.3 µs. With 40 changing text rows
these were 4,148 / 4,901 and 10.8 / 17.8 µs respectively, with zero atlas
pressure resets. On a hidden Windows surface, dashboard acquisition took
3.84 / 8.89 ms and the present call 0.13 / 0.16 ms. These are CPU spans,
not device timestamps. The paired follow-up below isolates the effects of
changing shaped-run preparation and Taffy invalidation, not shaders.

Dashboard pointer sweeps took 24.0 / 27.1 µs and clipped wheel scrolling
894.8 / 1,000.6 µs. In a separate 10,000-frame shaped CPU churn trace, 24
frames compacted interned data, 196 cleared the shaped-run cache, and none
cleared raster keys or images. Only four of the slowest 100 frames cleared
shaped runs; none compacted interned data. The resets don't explain most tails.

For 24 one-row scrolls of lockfile labels in an 80 x 24 terminal, coalescing
adjacent same-style writes in a diagnostic reduced p50/p95 bytes from
20,384 / 23,121 to 1,662 / 1,832. At a **simulated** 115,200 baud (10 bits
per byte), that is 1.77 / 2.01 s vs 0.145 / 0.159 s. Decoded writes and final
cursor/style matched this trace. This was a simulation; the December 14
follow-up tests the actual backend. No physical terminal, embedded panel transfer or live
native-control update was measured. No UTF validator appeared in the measured
editor path that justified a replacement.

### Taffy layout and GPU text churn (2026-12-13)

The baseline includes the editor changes above. Before editing the solver or
shaper, we rebuilt and ran both original release probes, saved their binaries
and captured separate untimed reference replays. The input remained the
114,272-byte `Cargo.lock` identified above, **not** the updated build lock.
The only build-lock change adds a direct edge to the same `unicode-linebreak`
already used by Cosmic Text. No benchmark code, features, sample counts or
timed boundaries changed. Driver SHA-256:

- Taffy: `0324ea32a37aeaa560ef1791661fc3fe23a71c44a0178e17fadbb90f298754d8`
- GPU: `a33f613bade4e6c0c00c07bc946aabf35eeae854feedd3cef4e02ca5aff7b17c`

Windows, Ryzen 5 2600, fat LTO, one codegen unit. Four fresh processes per
version per probe, in order AB, BA, AB, BA (A = saved baseline). Values are
the median of each run's nearest-rank percentiles, in ms. Ratios use unrounded
medians. No builds or readbacks ran during the timed comparisons.

| Workload | Before p50 / p95 | After p50 / p95 | p50 speedup |
| --- | ---: | ---: | ---: |
| Taffy: one changing label | 4.489 / 5.158 | 0.190 / 0.238 | 23.61× |
| Taffy: pointer movement | 5.505 / 6.503 | 0.981 / 1.242 | 5.61× |
| Taffy: forced frame without raster | 3.923 / 4.696 | 3.170 / 3.641 | 1.24× |
| Offscreen churn: frame submission | 8.401 / 9.701 | 0.897 / 1.188 | 9.37× |
| Offscreen churn: build instances | 4.237 / 5.239 | 0.569 / 0.781 | 7.45× |
| Hidden surface churn: frame submission | 8.563 / 10.093 | 5.228 / 10.284 | 1.64× |
| Hidden surface churn: build instances | 4.203 / 5.227 | 0.604 / 0.856 | 6.96× |

The GNULLVM probe runs Taffy 0.16.1 over 2,000 unvirtualized buttons from
the first nonempty lockfile lines, at 3840 × 2160, with three warmups and
24 samples per stage. The first two rows include the view, layout, diff and
damage-scoped CPU paint. The third forces `resize` even at the same size,
which discarded the retained tree in this revision. The normal path
rechecks changed labels against the solver's previous width requests and
walks the resulting geometry every time. See [reuse rules](../../ARCHITECTURE.md#frame-updates-and-inspection).

The MSVC probe uses wgpu 31.0.1 on a GTX 1070 at 900 × 700. It runs dashboard
updates, 40 changing event rows, full redraws and a virtual table, with 24
warmups and 240 measured `frame_with` submissions per case. The churn rows
change text and color every frame. Word shapes are shared, not final strings,
positions, instances or rendered frames. All submissions were checked.
Offscreen serialization took 16.0 / 25.5 → 8.5 / 14.9 µs. Atlas upload p95
was 0.1 µs, with no pressure resets in either version.

**The hidden surface p95 did not improve.** The CPU spent 0.063 / 0.081 →
3.878 / 8.927 ms acquiring the next surface texture. The present call itself
took 0.135 / 0.194 → 0.124 / 0.167 ms. These spans are not GPU execution or
display latency. Neither workload reached 100×.

**Output check.** Separate replays compared all 83 Taffy states (56 CPU
framebuffers plus 27 no-raster frames) and all 1,056 offscreen GPU readbacks,
including warmups and controls. All 1,857,945,600 CPU and 2,661,120,000 GPU
pixel bytes matched directly. The arena, scene, resolved text and damage also
matched after mapping unkeyed node IDs and parent references one-to-one for
each entire replay. Raw IDs differ because `location_hash` includes the
compiled file-string address. The 4K RGB and Base64 files matched the original
in every timed run. The 432-state Lines/Rope editor replay matched the original
313,820,294 bytes without normalization. No hidden-surface pixels were read.

#### Reproduce the layout and GPU probes

Use the [probe patch](layout-gpu-replay.patch) from the revision being built
(`50fa4b2` for the December 13 results). It copies the workload and renderer
sources into `target/layout-replay/` and instruments only those copies. Use a
fresh directory for each revision. From the checkout root in Git Bash:

```sh
git apply docs/benchmarks/layout-gpu-replay.patch
git show 3edf813:Cargo.lock > target/layout-replay/Cargo.lock
for probe in probe device; do
    cp Cargo.lock "target/layout-replay/$probe/Cargo.lock"
    cargo tree --manifest-path "target/layout-replay/$probe/Cargo.toml" --depth 0
done
cd target/layout-replay
cargo +stable-x86_64-pc-windows-gnullvm build --locked --release --manifest-path probe/Cargo.toml --features taffy --bins
cargo +stable-x86_64-pc-windows-msvc build --locked --release --manifest-path device/Cargo.toml --bins
probe/target/release/view-probe.exe timed
device/target/release/device-probe.exe --gpu
device/target/release/device-probe.exe --gpu --surface
```

`cargo tree` trims the checkout's lockfile to each standalone build. The
working directory's `Cargo.lock` is **input data** and must stay unchanged.
For the untimed checks, run `PROOF=layout.bin probe/target/release/layout-proof.exe proof`
and `PROOF=device.bin device/target/release/device-proof.exe --gpu` separately.
Use new output names: the recorders append to the files. Each frame contains
two little-endian `u64` length-prefixed blocks: scene metadata, then pixels.
Compare pixels as raw bytes, not through the node ID mapping.

### Frozen regression reruns (2026-12-14)

Before changing code, we saved and ran the release binaries from `50fa4b2`
(previous PR). The follow-up uses the same Windows machine, drivers, inputs,
features and timing boundaries as above. Keep the `3edf813` lockfile as input,
not the lockfile used for compilation. Each arm uses a separate executable.
Values are p50 / p95, lower is better. We report medians of per-process
nearest ranks unless noted. These are workload measurements, not CI thresholds.

For `bench_reactive` and `bench_text_view`, run follow-up, previous PR,
previous PR, follow-up six times (12 fresh processes per arm per example).
Changing one of 2,000 reactive rows dropped from **132.45 / 148.60 to
111.30 / 126.60 Âµs**, below the original 127.3 Âµs median. Most siblings are
unchanged lazy containers. They now check the measured slot before reading
generic style data and use direct placement for simple stretched columns.
Idle p50 moved from 54.10 to 54.25 Âµs and all-row p50 from 2,878 to 2,900 Âµs.

| Editor | Lines previous PR | Lines follow-up | Rope previous PR | Rope follow-up |
| --- | ---: | ---: | ---: | ---: |
| First long selection (ms) | 241.55 / 325.46 | 21.84 / 34.46 | 231.18 / 294.28 | 17.82 / 18.72 |
| All long selections (ms) | 13.855 / 16.045 | 1.495 / 1.815 | 13.236 / 15.160 | 1.305 / 1.570 |
| Type (Âµs) | 68.75 / 104.45 | 25.30 / 56.85 | 69.45 / 118.20 | 32.25 / 62.30 |
| Paste (Âµs) | 513.95 / 603.30 | 232.70 / 344.40 | 469.50 / 553.05 | 230.85 / 352.50 |
| Delete (Âµs) | 178.90 / 271.50 | 163.25 / 248.20 | 181.95 / 267.20 | 182.15 / 287.90 |
| Undo delete (Âµs) | 360.70 / 488.10 | 190.25 / 252.25 | 318.75 / 409.75 | 185.50 / 259.65 |
| Direct undo delete, no frame (Âµs) | 73.35 / 92.85 | 35.10 / 47.35 | 23.60 / 32.40 | 24.35 / 33.85 |

First-step values use the median and nearest-rank p95 (maximum) across 12
processes. Lines runs first; Rope shares that process's font system. New
prefixes still resolve bidi and shape changed spans. Scene construction used
to remeasure the same editor prefixes for the two selection edges and caret.
Sharing exact measurements with clipping cut median typing time from scene
start to CPU draw from 43.5 to 3 Âµs (Lines) and 39.75 to 3 Âµs (Rope).
Reusing cleared Lines buffers cut the undo splice itself from 72.2 to 34.1 Âµs.
All 24 editor files matched the original 432 states byte-for-byte, including
text, selection, undo, IME, scrolling as rendered and every pixel.

Not every control improved. Rope delete p95 rose, and Rope undo-paste p50
moved from 159.5 to 162.1 Âµs. Paste was particularly variable: the same
previous-PR binary measured 274.65 Âµs (Lines) and 231.75 Âµs (Rope) at p50
in the earlier series. Don't infer a stable 2Ã— paste gain from the final pair.

For startup we used those 12 launches and two startup-only runs after each
of the first four launches per arm (20 processes each). Windows font parsing
now runs in parallel without deferring discovery or changing face order.
These are fresh processes, not cold OS caches or native presentation times.

| From constructor start (ms) | Previous PR | Follow-up |
| --- | ---: | ---: |
| Constructor including font discovery | 79.021 / 103.586 | 37.018 / 45.965 |
| First headless frame | 133.548 / 185.315 | 83.459 / 107.584 |
| Populated shaped frame | 134.941 / 187.185 | 84.900 / 109.201 |

The 4K layout probe ran in the same AB, BA, AB, BA order as December 13.
Each forced redraw still invalidates frame geometry, runs Taffy and walks the
output. A same-size resize no longer destroys the solver. A single pass checks
structure and refreshes changed text. Screenshot capture still repaints and
converts every pixel. Large Base64 outputs use pairs of characters and up to
four workers; the capture and encoding rows are separate timings.

| 4K probe (ms) | Previous PR | Follow-up |
| --- | ---: | ---: |
| Taffy, one changed label | 0.204 / 0.309 | 0.179 / 0.231 |
| Taffy, pointer movement | 0.967 / 1.478 | 0.804 / 1.104 |
| Taffy, forced frame without raster | 3.299 / 3.993 | 0.233 / 0.254 |
| RGB screenshot | 34.229 / 42.667 | 29.887 / 33.207 |
| Base64 | 25.685 / 28.429 | 7.933 / 8.605 |

The GPU probe rotated **ABC, CBA, BCA, ACB** separately for offscreen and
hidden surfaces. A is the saved pre-GPU-optimization binary, B the previous
PR and C the follow-up. The instrumented renderer moves the build and upload
timers with their respective operations. All cases submit the same frames.

| Text churn (ms) | Original rerun | Previous PR | Follow-up |
| --- | ---: | ---: | ---: |
| Offscreen submission | 8.444 / 9.616 | 0.884 / 1.234 | 0.822 / 1.123 |
| Offscreen instance build | 4.303 / 5.016 | 0.548 / 0.788 | 0.491 / 0.650 |
| Hidden submission | 8.827 / 10.479 | 5.215 / 10.211 | 5.110 / 10.150 |
| Hidden instance build | 4.351 / 5.361 | 0.595 / 0.897 | 0.507 / 0.710 |
| Surface acquisition | 0.062 / 0.083 | 3.888 / 8.951 | 3.952 / 9.008 |
| Present call | 0.132 / 0.196 | 0.123 / 0.162 | 0.123 / 0.172 |

Preparing instances before acquiring the texture reduces time holding it.
Reusing layout scratch space reduces CPU work. The faster producer still waits
for FIFO surface availability; no atlas pressure resets were observed. Hidden
p95 was 10.141â€“10.173 ms versus 10.190â€“10.322 ms for the previous PR. That
beats both comparison arms here, **not** the historical 10.093 ms. We did not
change present mode or queue depth. This is not a display-latency measurement.

The terminal backend now emits one positioning/style sequence per contiguous
changed run within each row. Across the same 24 scrolls, actual p50 / p95
traffic fell from 20,384 / 23,121 to 1,662 / 1,832 bytes. Decoding the initial
frame and all scrolls gave identical cell writes, colors and final cursor/style.
The byte stream intentionally differs. No physical transfer was timed.

**Output checks.** All 536 reactive frames matched `3edf813` in a shared
process (skip decisions, node counts, damage, scenes, resolved text and pixels).
All four file workloads, 83 Taffy states and 1,056 offscreen GPU frames matched
their original recordings using the ID mapping above. All 1,857,945,600 CPU
and 2,661,120,000 GPU pixel bytes matched directly. Every 4K RGB and Base64
capture matched; the encoding also matched Python's standard encoder. No
hidden-window readback was performed.

#### Rope delete and GPU submission tails (2026-12-14)

These paired reruns compare `28cfd13` (A) with the next changes (B), not
the best times from separate runs. Inputs, drivers, timing scopes and
nearest-rank aggregation are unchanged. Values are p50 / p95.

| Rope, BAAB six times (µs) | A | B | Lower B p95 |
| --- | ---: | ---: | ---: |
| Copy and normalize undo text | 27.45 / 44.40 | 8.85 / 14.30 | 12/12 |
| Direct delete, no frame | 37.80 / 57.55 | 19.10 / 32.45 | 12/12 |
| Delete including frame | 184.90 / 268.00 | 143.30 / 221.65 | 7/12 |
| Undo delete including frame | 195.10 / 277.65 | 179.00 / 257.60 | 7/12 |

Splicing took only 6.0 / 9.1 µs in A. B counts LF bytes with Ropey's
`str_indices` dependency instead of decoding every character, checking for
CR separately. The CPU renderer also avoids a redundant clear when an opaque
square-cornered fill and opaque border cover the damage. The median time from
draw start to frame end fell from 124 to 103 µs across 288 deletes per arm.
Pooling all 288 samples instead of taking the median of the 12 p95s gives
334.3 → 313.8 µs for the whole frame. Frame tails remain variable: Rope paste
p95 rose from 344.85 to 362.55 µs and Lines selection p95 from 1.902 to
2.085 ms. All 24 recordings matched the original 432 editor states byte for byte.
The 83 layout states, 1,857,945,600 CPU pixel bytes, 4K RGB screenshot and
Base64 encoding also matched the original using the comparison rules above.

| GPU text churn, ABBA twice per mode | A | B | Lower B p95 |
| --- | ---: | ---: | ---: |
| Offscreen submission (ms) | 0.8112 / 1.0945 | 0.7990 / 1.0755 | 3/4 |
| Hidden submission (ms) | 5.1006 / 10.1684 | 5.0834 / 10.1627 | 2/4 |
| Hidden instance serialization (µs) | 24.60 / 43.60 | 0.05 / 0.10 | 4/4 |
| Surface acquisition (ms) | 3.8850 / 8.9669 | 3.9409 / 9.0311 | 0/4 |

B borrows the instance bytes directly on this machine. The serialization
timer is now near clock resolution; it excludes buffer comparison and upload
in both versions. The time saved on the CPU did **not** translate to a clear
hidden-window win. Mean submission time was 6.938 ms in both arms, with FIFO
and queue depth two unchanged. Acquisition took longer, not less. Neither
arm beat the historical 10.093 ms p95. Moving serialization before acquisition
in a separate trial also missed it (10.175 → 10.130 ms). No atlas resets
occurred. All 1,056 offscreen scenes and readbacks matched the original using
the same ID mapping and direct pixel comparison. No hidden surface was read back.

#### Opt-in Mailbox presentation (2026-12-14)

We reran the hidden `--gpu --surface` probe above on the GTX 1070 (Vulkan).
Use the same release binary with `IRUI_PRESENT_MODE` unset (A) or launch it
with `IRUI_PRESENT_MODE=mailbox` (B). Both requested a maximum frame latency
of two. The probe logged the selected mode at creation, outside the timer:
FIFO for A and Mailbox for B. On a surface without Mailbox, B uses FIFO too.

| Text churn, ABBA twice (median p50 / p95, ms) | FIFO | Mailbox |
| --- | ---: | ---: |
| Hidden submission | 5.067 / 10.147 | 1.978 / 2.681 |
| Surface acquisition | 4.030 / 9.061 | 0.028 / 0.040 |
| Present call | 0.120 / 0.157 | 1.104 / 1.648 |

All four Mailbox p95s beat the historical 10.093 ms. The present call took
longer, but the reduction in acquisition waits more than offset it. This is
a **presentation policy change**, not a FIFO speedup or a measurement of
display latency. Mailbox can replace a pending frame before it reaches the
display. Neither mode skipped rendering or submission. In separate untimed
runs with `COPY_SRC` enabled, all 1,056 pre-present BGRA frames per mode
matched the saved FIFO reference byte for byte.

### Windows optimization preflight

The bitmap base was `de68615`. The candidate included the reactive, table,
software presentation and clip changes. This was an exploratory Windows run
with three rotated trials per case on a Ryzen 5 2600. Other builds were active
during collection. Units are µs per sample. [Raw matrix](windows-optimization-matrix.csv)

| Bitmap workload | Base p50 | Candidate p50 | Base p95 | Candidate p95 |
| --- | ---: | ---: | ---: | ---: |
| 60-row local damage | 51.2 | 41.6 | 74.7 | 62.1 |
| 60-row full CPU repaint | 197.2 | 182.8 | 305.3 | 284.7 |
| Scroll through 100,000 logical table rows | 244.0 | 175.3 | 320.9 | 239.8 |
| Local update in a clipped dashboard | 3,132.0 | 2,428.2 | 3,654.4 | 2,954.6 |
| All 2,000 reactive rows change | 6,643.0 | 5,161.6 | 8,520.1 | 7,703.6 |

The original shaped preflight exposed remaining costs. Updating all reactive rows took
158.8 ms p50 with reactive tracking and 131.9 ms with plain rebuilds.
In the same shaped profile, the mixed-script dashboard took 4.05 ms p50,
pointer input over buttons took 0.73 ms, and wheel scrolling in the rope
editor took 1.96 ms. With Taffy enabled, the 60-row local update rose from
0.10 ms to 1.12 ms p50 and virtual table scrolling rose from 0.16 ms to
0.37 ms. These timings include the whole CPU frame around the solver.
[Dedicated all-row rerun](#shaped-reactive-before-and-after)

A separate 10,000-frame bitmap churn run on `d75c290` measured 0.590 ms p50,
0.837 ms p95, 1.200 ms p99, and a 2.751 ms maximum. It recorded 24 interner
compactions, 20.34 MiB peak process RSS and a 642.5 KiB stripped executable.

### Shaped reactive before and after

The Windows CPU fixture updated all 2,000 shaped-text rows per frame. Six
paired trials alternated the launch order of `ba2052c` and `63937e8`. Each
binary used the same Rust 1.99 Windows GNU release profile with
`shaped-text,grapheme,rope`. The measured binaries exclude the window backend.
Values below are medians of the process percentiles. [Trial data](windows-shaped-reactive-before-after.tsv)

| Workload | Before p50 | After p50 | Before p95 | After p95 |
| --- | ---: | ---: | ---: | ---: |
| Reactive, all rows change | 95.93 ms | 47.24 ms | 103.68 ms | 52.62 ms |
| Plain, all rows change | 98.20 ms | 48.99 ms | 104.68 ms | 54.14 ms |
| Reactive, one row changes | 0.47 ms | 0.28 ms | 0.72 ms | 0.41 ms |

Damage bounds previously pulled offscreen rows into the CPU scene. Limiting
scene construction to the paintable viewport cut all-row reactive p50 by
50.8%. The paired before runs put reactive and plain p50 within 3% of each
other. The regression test checks that offscreen text stays out of the CPU
scene and that pixels match a fresh render.

### Measuring shaped text without positioning glyphs

Six paired Windows release trials used the shaped headless reactive fixture
on main (`9ed82dd`) and the candidate. For unwrapped printable ASCII,
the candidate measures the full Cosmic Text shape from its word advances
without producing positioned glyphs. Kerning and ligatures still come from
shaping the complete string. The parity test compares the size to a full
layout with both the pinned and published Cosmic Text versions.
[Trial data](windows-shaped-width.tsv)

| Workload | Main p50 / p95 | Candidate p50 / p95 |
| --- | ---: | ---: |
| One reactive row | 0.195 / 0.238 ms | 0.194 / 0.276 ms |
| All 2,000 reactive rows | 47.380 / 53.516 ms | 45.039 / 50.321 ms |
| All 2,000 plain rows | 47.420 / 54.564 ms | 46.892 / 52.322 ms |

The all-row reactive p50 fell by 4.9%. Single-row medians were within
1 µs, and its p95 increased in this run.

### Single-row reactive follow-up

The unchanged `bench_reactive` fixture ran on Windows with the same
`--no-default-features --features shaped-text` release configuration for
all three builds. Each trial ran the full fixture on logical CPU 10, and
the six trials used every launch order once. Values are medians of the
per-process percentiles over 200 measured single-row frames.
[Trial data](windows-shaped-single-row.tsv)

| Build | Single-row p50 | Single-row p95 |
| --- | ---: | ---: |
| Main (`9ed82dd`) | 0.286 ms | 0.593 ms |
| Shaped-width candidate | 0.327 ms | 1.085 ms |
| With memo and layout reuse | 0.188 ms | 0.318 ms |

Six more pairs alternated main and the final build with normal Windows
scheduling. The same-run single-row results were 0.267 ms p50 and
0.497 ms p95 on main, and 0.200 ms p50 and 0.321 ms p95 with the fix.
The absolute p95 was higher than the earlier 0.238 ms main reading.

Frame traces put most of the time before pixel drawing. The optimized
frame reuses prepared memoized nodes, matching column measurements, and
the retained arena and rects for damage comparison. The damage regression
covers both a moved memoized region and a change to its contents.

### Windows shaped-text framework rerun

The 900 × 700 fixture changes a tick label above 60 static rows. These are
medians of five release processes with thin LTO on Windows 11, a Ryzen 5
2600 and Rust 1.99.0 GNU. Each process warms up for 50 frames and measures
five 500-frame batches. The local IRUI build used `default-features = false`
with `shaped-text` and installed `CosmicTextSystem` on the app before its
first frame. The rerun kept the Iced draw-list reset and verifies nonempty
Slint damage on every tick. [Raw trials](windows-shaped-frameworks.csv)

| Framework and timed work | Median (µs) | Process range (µs) |
| --- | ---: | ---: |
| IRUI with shaped text, CPU damage paint | 81.7 | 79.6–107.5 |
| IRUI with shaped text, forced full CPU repaint | 237.6 | 224.2–315.9 |
| IRUI with shaped text, unchanged wakeup | 21.1 | 20.6–31.5 |
| egui 0.38.0, layout through tessellation | 304.3 | 293.9–416.2 |
| Iced 0.14, widget tree construction | 38.5 | 37.7–52.3 |
| Iced 0.14 with tiny-skia 0.14.1, forced full CPU repaint | 2,458.3 | 2,440.9–3,007.3 |
| Slint 1.19.1, software paint to a reused buffer | 262.2 | 254.7–350.1 |

The Iced and IRUI full-repaint rows both cover the viewport with shaped text.
The libraries use different font and glyph rasterization paths. The egui and
Slint rows record their own output paths, and these headless results exclude
window presentation. The fixture uses the view and timing code from
[comparison PR #1](https://github.com/QromaDigital/IRUI-compare-bench/pull/1).

### Windows offscreen wgpu on a GTX 1070

One shaped-text release process collected 240 frames per 900 × 700 case after
24 warm-up frames. GPU timestamps were available. The application column
includes view, layout, preparation, submission and any timestamp readback
wait in the timed call. The device column covers the render pass.
[Raw timings](windows-wgpu-offscreen.tsv)

| Workload | Application p50 | Device draw p50 | Application p95 |
| --- | ---: | ---: | ---: |
| Dashboard update | 2,215.1 µs | 25.6 µs | 2,823.8 µs |
| Full redraw | 2,189.8 µs | 45.0 µs | 2,811.3 µs |
| Virtual table scroll | 1,513.8 µs | 76.8 µs | 2,059.9 µs |

### Windows wgpu window cadence

On the same Windows machine, five rotating native-window trials measured
600 view-to-view intervals after 300 warm-up frames. The medians of the
small-update trials were 5.10 ms p50 and 10.19 ms p95. Alternating the full
window background gave 5.10 ms p50 and 10.18 ms p95. The graphics surface's
presentation pacing is part of these intervals. [Trial data](windows-wgpu-native.tsv)

### Windows native GPU framework comparison

Three rotating trials per framework and workload used the same GTX 1070 and
primary monitor. Each process recorded 600 frame-start intervals after 300
warm-up frames at a 900 × 700 logical window size. The table reports the
median of each process statistic. IRUI scrolls its virtual `Table`. The
comparison apps build a moving range of 26 visible rows from the same logical
dataset. [Fixture and commands](native-gpu/README.md) · [Trial data](windows-native-gpu-frameworks.tsv)

| Framework | One label p50 / p95 | Full redraw p50 / p95 | Table scroll p50 / p95 | Table peak working set | Stripped executable |
| --- | ---: | ---: | ---: | ---: | ---: |
| IRUI wgpu 31 | 5.12 / 10.16 ms | 5.16 / 10.19 ms | 5.07 / 10.14 ms | 136.5 MiB | 7.33 MiB |
| eframe 0.38 wgpu 30 | 5.11 / 10.15 ms | 5.10 / 10.16 ms | 5.11 / 10.18 ms | 168.7 MiB | 10.99 MiB |
| Iced 0.14 wgpu 27 | 5.14 / 10.20 ms | 5.09 / 10.17 ms | 5.10 / 10.15 ms | 147.3 MiB | 8.27 MiB |
| GPUI `0.3.16` Direct3D 11 | 4.97 / 6.06 ms | 5.00 / 6.09 ms | 4.98 / 6.09 ms | 52.2 MiB | 9.01 MiB |

The wgpu apps had similar frame cadence. GPUI had shorter callback intervals
and the lowest working set. IRUI produced the smallest stripped executable
and used less memory than the other wgpu apps. These intervals include each
framework's pacing and submission behavior. GPUI uses DWM scheduling and a
zero-sync-interval Direct3D present. IRUI defaults to FIFO presentation. The
measurement does not resolve device-only draw or display scanout latency.
The GNU release builds used Rust 1.99 for the wgpu apps and 1.100.1 for GPUI.
IRUI used fat LTO. The comparison executables used thin LTO. GPUI's GNU
linker warned about duplicate Windows manifests and the binary ran all trials.

### Linux Xvfb base and candidate redraws

This Ubuntu hosted run used the same 900 × 700 native software fixture on
the base (`de68615`) and candidate (`b0e23a2`). Each of six paired trials
per workload recorded 600 unpaced view intervals after 300 warm-up frames.
The numbers are medians across trials. [Trial data](linux-xvfb-optimization-cadence.tsv)

| Workload | Base p50 | Candidate p50 | Base p95 | Candidate p95 |
| --- | ---: | ---: | ---: | ---: |
| One-label update | 70.9 µs | 68.4 µs | 89.4 µs | 92.9 µs |
| Alternating window background | 428.6 µs | 429.5 µs | 448.3 µs | 519.7 µs |

Large-redraw p95 rose 15.9%. This result covers the complete candidate and
cannot isolate the cost of the software presentation change. The earlier
1 ms paced fixture hit its timer ceiling on both builds.
[GitHub Actions run](https://github.com/QromaDigital/IRUI-ImmediateRenderingUserInterface/actions/runs/48754450967)

### Linux full-redraw follow-up

The final Xvfb run compared `de68615` (main), `ba2052c` (before), and
`1b20bf1` (after) on one runner. The application and Xvfb were pinned to
separate logical CPUs. Each build ran 12 rotated trials per workload, with
600 measured intervals per trial. The table reports median process percentiles.
[Run](https://github.com/QromaDigital/IRUI-ImmediateRenderingUserInterface/actions/runs/48766387165) · [Trial data](linux-xvfb-redraw-before-after.tsv) · [Revisions](linux-xvfb-redraw-before-after-revisions.tsv)

| Workload | Main p50 / p95 | Before p50 / p95 | After p50 / p95 |
| --- | ---: | ---: | ---: |
| One-label update | 44.03 / 49.02 µs | 43.96 / 49.21 µs | 44.00 / 48.93 µs |
| Alternating window background | 614.22 / 639.76 µs | 610.84 / 636.28 µs | 612.59 / 637.50 µs |

The final full-redraw p95 was within 0.4% of main and the before build. The historical 15.9%
gap above was absent in the matched reruns. An experimental AVX2 copy gave
329.34 µs before and 330.12 µs after on its host. The final revision uses the
portable copy path. [AVX2 experiment](https://github.com/QromaDigital/IRUI-ImmediateRenderingUserInterface/actions/runs/48765572180)

## Windows 60-row framework comparison

The 900 × 700 fixture builds 60 rows and changes one label each frame. The
Windows 11 run used a Ryzen 5 2600 and Rust 1.99.0 with the Windows GNU target,
release profile and thin LTO. Each process reports the median of five
500-frame batches. The table reports the median and range across five
processes. [Raw trials](windows-frameworks.csv)

| Framework and timed scope | Median | Range |
| --- | ---: | ---: |
| IRUI 0.2.0 candidate, view through CPU paint of damaged pixels | 44.6 µs | 43.5–51.9 µs |
| IRUI 0.2.0 candidate, forced full-window CPU repaint | 177.9 µs | 175.5–196.1 µs |
| IRUI 0.2.0 candidate, unchanged wakeup | 28.3 µs | 27.1–30.1 µs |
| egui 0.38.0, layout, shapes and tessellation | 392.7 µs | 381.6–405.9 µs |
| Iced 0.14, widget tree construction | 37.1 µs | 36.3–40.1 µs |
| Iced 0.14 with tiny-skia 0.14.1, forced full-window CPU repaint | 2,522.2 µs | 2,504.7–2,787.5 µs |

In this fixture, Iced's forced repaint took 14.18× as long as IRUI's forced
repaint. We checked that IRUI's repaint covered the whole viewport and that
100 Iced frames from the reused renderer matched fresh renders byte for byte.
The Iced driver uses its shaped text stack and rebuilds the view while retaining
its widget tree. IRUI uses its built-in bitmap font. The forced-repaint result
describes this headless fixture and these text paths.

The egui stage took 8.80× as long as the IRUI small-damage frame. IRUI includes
partial CPU rasterization and egui stops at triangle meshes. Window
presentation and GPU drawing are outside the timed scope.

The rerun uses the IRUI, egui and Iced stages from
[comparison PR #1 at `5cade75`](https://github.com/QromaDigital/IRUI-compare-bench/pull/1)
with the [draw-list patch](iced-draw-list-reset.patch). The IRUI dependency
points at the 0.2.0 candidate (`de68615`) with its default features disabled.
The IRUI `Program::update` returns `Task::none()` for the 0.2 API, and the
Iced forced paint uses the same 50 warm-up frames and five 500-frame batches
as the other stages.

## IRUI 0.2 Windows headless

Measured on 2026-12-11 with the 0.2.0 candidate based on `de68615`, Windows 11
(build 26200), a Ryzen 5 2600 and Rust 1.99.0 (`x86_64-pc-windows-gnullvm`).
Release profile, fat LTO, `--no-default-features`, the built-in bitmap font
and the CPU framebuffer. Each executable ran in five separate processes,
with the launch order rotated by one position on each trial. Values are the
median of the reported per-process statistic. The [raw trials](windows-headless.csv)
and workbook include min–max ranges.

| Workload | Per-run statistic | Result |
| --- | --- | ---: |
| 60 rows, rebuild an unchanged tree | Mean | 27.3 µs |
| 60 rows, change one label | Mean | 45.1 µs |
| 60 rows, change every row | Mean | 194.6 µs |
| 10,003 nodes, unvirtualized, unchanged | Mean | 1,111.5 µs |
| 10,003 nodes, unvirtualized, one change | Mean | 1,651.1 µs |

The unchanged 60-row fixture skipped all 2,020 attempts, including 20 warm-up
frames. The timing includes the app's view rebuild and hash. A sleeping
window avoids making those frame calls in the first place.

### Virtual table scale

The two-column fixture uses prebuilt labels and a 640 × 420 viewport. Each
sample jumps to a different row and times the frame through CPU paint. Each
process warms up for 48 frames and measures 480. Every measured frame asserts
that the target row is rendered and the number of built rows stays bounded.
The harness times viewport rendering. Sorting and filtering costs depend
on the app's data model.

| Logical rows | Median p50 | Median p95 | Peak rows built |
| ---: | ---: | ---: | ---: |
| 1,000 | 188.3 µs | 267.3 µs | 13 |
| 10,000 | 188.7 µs | 279.1 µs | 13 |
| 100,000 | 189.2 µs | 273.8 µs | 13 |

### Reactive rows

Same 2,000-row view and 600 × 1,000 framebuffer, with and without
`Ui::reactive`. Each process measures 200 unchanged frames, 200 single-row
changes and 20 all-row changes, after five warm-ups for each case.

| Workload | Plain p50 | Reactive p50 |
| --- | ---: | ---: |
| Unchanged | 1,055.3 µs | 76.8 µs |
| One row changes | 1,337.4 µs | 172.1 µs |
| Every row changes | 3,322.8 µs | 4,019.4 µs |

Reactive rows saved work when a small share of the view changed. Updating
the entire dataset took about 21% longer with reactive tracking enabled.

Reproduce the four benchmarks by building once and running each compiled
example in turn. Keep hardware and build settings fixed across trials.

```sh
cargo build --locked --release --no-default-features --example bench --example bench_large --example bench_reactive --example bench_table
```

## Linux Xvfb idle and pointer input

On 2026-12-09 the same 60-row app ran in a 900 × 700 Xvfb window on a
four-core cloud Xeon with Rust 1.97. The median of three trials is shown
as a percentage of one CPU core.

| Workload | IRUI | egui (eframe) | Iced |
| --- | ---: | ---: | ---: |
| Untouched for 10 seconds | 0.00% | 0.00% | 0.00% |
| Pointer over empty space at 60 Hz | 0.5% | 151% | 0.7% |

The egui run used Mesa software OpenGL because the host had no GPU. Its
CPU result includes software rasterization and is specific to this setup.

A separate headless run of the fixture measured 38 µs for an IRUI frame
with local damage, 437 µs for a forced full CPU repaint, and 13 µs for an
unchanged wakeup. egui measured 175 µs through tessellation. Those rows
time different stages of the rendering pipelines.

The [original window setup and measurements](https://github.com/QromaDigital/IRUI-compare-bench/pull/1)
use a separate runner from the corrected Iced headless benchmark.

## Linux native presentation: damage-only surface copy

Six rotated trials each of stock IRUI (`4cfce66`), the damage-only
copy candidate, and standalone Iced. Same 900×700, 60-row changing-tick
window, 300 warm-up and 600 measured frames per run. Standalone Rust
1.100.1 release binaries, same software X11 virtual display over
loopback, app pinned to one logical CPU. Values are the medians of the
per-run statistics, with min–max in parentheses. This is runtime frame
cadence, not monitor latency.

| App | p50 interval, ms | p95 interval, ms | Peak app RSS, MiB |
|---|---:|---:|---:|
| IRUI stock | 1.731 (1.707–1.761) | 2.117 (2.075–2.436) | 10.53 (10.39–10.56) |
| IRUI damage-only copy | 1.413 (1.233–1.444) | 1.849 (1.805–2.055) | 10.62 (10.60–10.72) |
| Iced 0.14 tiny-skia | 1.536 (1.495–1.593) | 2.015 (1.939–2.128) | 11.04 (10.99–11.10) |

The candidate was faster than both baselines on p50 in all six rotations.
Median present-call elapsed time fell from 1.428 ms (1.395–1.449) to
1.099 ms (0.918–1.140); median render time stayed at 0.267 ms
(stock 0.266–0.272, candidate 0.265–0.270). An untimed X11 capture of the same final
frame matched byte for byte; all measured IRUI redraws presented.
Only age-one buffers reuse undamaged pixels. Unknown/older buffers still
receive a full copy, and resizing or failed submission forces full
presentation. Failed presentations schedule a delayed retry even when the window is idle.
This is a small-damage software-window benchmark, not
an all-workload, all-platform, or physical-GPU claim.

### Large redraws, same native runtime

The same window now alternated the background of the dashboard every
frame. Consecutive captures differed across 91.3% of window pixels.
Six paired runs alternated launch order, with the same display, build
settings and frame counts as above. This is IRUI versus IRUI;
the Iced numbers above are for the small-update workload only.

| App | p50 interval, ms | p95 interval, ms | Peak app RSS, MiB |
|---|---:|---:|---:|
| IRUI stock | 2.174 (2.166–2.205) | 2.590 (2.557–2.975) | 10.69 (10.55–10.77) |
| IRUI damage-only copy | 2.172 (2.151–2.183) | 2.664 (2.591–3.243) | 10.62 (10.57–10.67) |

Each of the two alternating frames matched stock pixel for pixel in
separate X11 captures. Both builds presented all 900 frames in every run.

## Linux comparison: headless 60-row workload

Three pinned release process runs of `compare-bench` on the same type of
cloud host, 900×700. Each value is the range of process medians.
The benchmark checks that Slint really paints nonempty damage on every tick.

| Framework and timed scope | µs/frame |
|---|---:|
| IRUI: view, layout, damage and CPU paint | 98.4–103.0 |
| IRUI: unchanged view, skipping layout and paint | 46.0–54.4 |
| egui 0.38: layout, shapes and tessellation; no GPU draw | 234.7–262.3 |
| Slint 1.19: software paint to a buffer; no presentation | 202.4–205.1 |
| Iced 0.14: view construction only; no layout or paint | 15.9–16.8 |

IRUI was faster than these egui and Slint timings for this workload.
The paths time different stages. Earlier hand-driven Iced repaint timings
were invalidated because the benchmark accumulated drawing commands between
frames. The separate real-window measurements above still apply.

## Earlier Windows headless comparison

The older comparison keeps Iced 0.14's Cosmic Text 0.15 API through a local
source patch using HarfRust 0.12 and fontdb 0.24. Slint's image dependencies
use the patched Image source shared with the GPUI benchmark and the upstream
GIF revision that uses Weezl 0.2. The lockfile selects typed-index-collections
3.2.3, the latest compatible release before its optional Bincode dependency.
The figures below were recorded before these dependency changes.

Program: tick label + 60 rows of (label, button, label, spacer), 900×700,
tick changes every frame. Median of 5 runs × 500 frames, repeated 4×.
What each timing includes differs — read the middle column:

| Framework | Includes | µs/frame (range) |
|---|---|---|
| **IRUI** | view + hash + layout + diff + scene + CPU paint | 269–329 |
| **IRUI (idle)** | view + hash (layout/paint skipped) | 26–39 |
| egui 0.38 | layout + shapes + tessellation (excl. GPU upload/draw) | 271–359 |
| Iced 0.14 | view-tree construction only (lower bound; layout/paint excl.) | 38–48 |
| Slint 1.19 | software-renderer whole frame (MinimalSoftwareWindow @900×700, excl. present; tick property changes every frame) | 215–416 (latest clean runs ~224) |

## Iced draw-list correction

The [benchmark patch](iced-draw-list-reset.patch) applies to
[comparison PR #1](https://github.com/QromaDigital/IRUI-compare-bench/pull/1)
at `5cade75`. It clears Iced's draw commands before recording the current
frame while retaining the widget tree. The regression compares 100 reused
frames with fresh renders byte for byte. The harness compares the corrected
Iced full repaint with IRUI's forced full-window repaint.

```sh
cargo test --locked --release iced_reused_renderer_matches_fresh_frames
```
## RAM churn and output parity after PR #335

The Windows MSVC release rerun used the same `bench_ram` source and
`shaped-text` feature on the pre-merge baseline (`e546803`) and the
post-merge follow-up checkout. Run the executable both with and without
`--shaped`. The benchmark measures allocator activity and hashes the
sequence of pixel, scene, and accessibility outputs.

| Workload | Peak heap delta, before → after | Pixel digest | Scene digest | Accessibility digest |
| --- | ---: | --- | --- | --- |
| Dashboard churn | 10,512,854 B → 53,214 B | Matches | Differs | Differs |
| Virtual table scroll | 9,486,262 B → 51,208 B | Matches | Matches | Differs |
| Multi-regime | 8,456,194 B → 84,582 B | Matches | Matches | Differs |
| Reactive list | 17,139,990 B → 4,055,025 B | Matches | Matches | Differs |
| Retained framebuffer churn | 13,032,854 B → 2,573,214 B | Matches | Differs | Differs |
| Large inventory | 22,595,038 B → 14,907,838 B | Matches | Matches | Differs |
| Shaped dashboard churn | 17,706,446 B → 159,625 B | Matches | Matches | Differs |
| Shaped multi-regime | 2,529,801 B → 102,926 B | Matches | Matches | Differs |

These are heap deltas within the benchmark, and the retained-framebuffer row
includes the framebuffer. The PPM and inventory snapshot hashes also matched.
The accessibility digest includes node identities and parent links. The runs
establish pixel equivalence for these traces. Scene and accessibility parity
require a frame-level comparison to identify the differing fields.
