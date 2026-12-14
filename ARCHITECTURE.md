# IRUI architecture

IRUI runs an immediate-mode view when input, a signal, or a timer wakes the
host. It draws through a common scene on CPU and GPU. The
[project index](PROJECT_INDEX.md) credits the projects that informed the design.

## Design decisions

| Decision | Rationale |
| --- | --- |
| Run the view before deciding whether to lay out or paint | Immediate responses can run even when the rendered output is identical. [ADR 0001](docs/adr/0001-structural-hash-skip-gate.md) |
| Derive widget identity from its position or explicit key | Editable content and changing labels must preserve focus and pointer capture. [ADR 0002](docs/adr/0002-identity-excludes-dynamic-text.md) |
| Extend at the app, widget, and backend seams | IRUI shares its own semantics across frontends. [ADR 0003](docs/adr/0003-three-seams-not-semantic-adapters.md) |
| Cache layout by subtree and diff paint by node and rectangle | A changed label can move siblings without changing their own contents. [ADR 0004](docs/adr/0004-own-hash-diffing.md) |
| Return side effects from `update` as a `Task` and run them without an async runtime | Apps can do I/O and timers while an idle app still schedules no frames. [`effect.rs`](crates/irui-frontends/src/effect.rs) |
| Keep native controls, DOM and FFI above the core | Targets can own their platform dependencies while sharing the arena and scene contracts. [ADR 0006](docs/adr/0006-layers-above-core-host-dom-native-and-ffi.md) |

The frame ordering contract is defined on [`Program`](crates/irui-frontends/src/ui.rs).
The backend boundary is defined by [`IRUIBackend`](crates/irui-core/src/backend.rs).
See [the guide](GUIDE.md) for extending a UI and
[dependency triage](docs/dependency-triage.md)
for the reason behind native dependency pins.

## Frame updates and inspection

After the view and its messages run, [frame updates](crates/irui-frontends/src/ui/updates.rs)
apply bindings in registration order. `Signal::peek_ref` lets the interner read
text without cloning it or registering a dependency. Bindings and repaint
requests each walk the arena forward until an ID cannot be found in the
remaining nodes. Only then do they build a lookup table. Repaint requests stay
in order because merging damage rectangles depends on insertion order. A
moved or removed node still contributes its previous rectangle.

For a [column of signal labels](crates/irui-frontends/src/ui/signal_column.rs),
the built-in bitmap layout can update a single row in place. The view still
runs. Each call checks the source location, signal ID, order, style and signal
epoch while folding the measured leaf hashes into the new root hash. Only
one signal write since the last committed column qualifies. If its new text
measures to the same height, the other rows retain their positions. Scene
construction still covers the viewport and damage, including offscreen edits.
On divergence the builder restores the matched prefix and its bindings before
continuing normally, without invoking application code twice. Reflow, extra
writes, custom layouts and shaped text use the normal layout path.

With `taffy-layout`, an app keeps one [solver tree](crates/irui-layout/src/taffy_layout.rs)
for ordinary flow. The root, viewport, child and sibling links, widget kinds
and interned styles must still match. On a label edit, the solver rechecks
the measured size at every width it previously requested. A bitwise size
change, missing measurements or a full width history dirties the node and
its ancestors. Other text edits always dirty their node. Taffy still runs
and the frontend still walks its output in paint order. Scroll, floating
and custom widget layouts use fresh solves. A same-size resize invalidates
frame geometry and forces repaint but keeps the solver for revalidation.
A different viewport, text-system replacement or interner compaction drops it.

The [shaper](crates/irui-layout/src/shaping.rs) shares unscaled word glyphs
between measurement and drawing of printable ASCII. It uses Cosmic Text's
line-break boundaries, keeps trailing spaces as individual words and adjusts
cluster byte offsets for each occurrence. Cosmic Text still lays out the
line at the requested size. Breaks between punctuation characters can be
part of a programming ligature, so those ASCII lines use the ordinary shaper,
as do long tokens, wrapped measurement and controls. The ASCII layout pass
reuses scratch buffers, not positions. GPU draws prepare instances before
waiting for the surface, then upload dirty atlas regions only with a target.
On little-endian hosts the renderer borrows the packed instance array as
bytes. The layout has no padding, checked at compile time. Big-endian hosts
reverse each four-byte float for upload. Dirty ranges still compare bytes
against the last upload, including signed zeros and NaN payloads.

For long multilingual prefixes the shaper recomputes bidi levels for each
input. It reuses unscaled Cosmic Text spans by exact bytes, paragraph direction
and span direction, then sums word widths in layout order at the current size.
The per-font-system limit is 512 spans or 128 KiB of text keys, not a limit
on glyph storage. Multiple paragraphs, tabs and explicit bidi controls take
the full layout path. Caret and selection geometry share the editor's exact
prefix measurements with clipping. Painting still lays out the visible string.

On Windows, flat font directories are parsed in up to six batches. Merging
them in discovery order preserves font IDs and fallback order. Directories
with links or subdirectories, discovery errors and unsupported configurations
use Cosmic Text's normal scan. Both paths finish before the first measurement.

The [Lines editor](crates/irui-core/src/text_doc.rs) can reuse up to 1,024
cleared string buffers of at most 256 bytes each after a multiline deletion.
Undo still inserts the recorded bytes and updates the document index.
Capped logs do not collect these buffers.
The Rope editor can copy an undo range directly when the LF count matches
the number of crossed lines and there is no CR. The count rules out other
Unicode separators; checking CR separately catches CRLF. Otherwise it
normalizes line endings through the document's line iterator.

Motion state follows the key, not the arena position. Stable keys use a dense
array in registration order. When keys change, the index preserves surviving
positions and velocities and drops missing keys. Repeated keys share the first
template. Axes with the same tuning share the [exact spring coefficients](crates/irui-core/src/anim.rs),
not their targets or results. Every moving rectangle advances on each step.

Regions with bindings, motion or live focus need their children during replay.
Other eligible regions store a placeholder alongside their capture metadata
and write its slot directly into the frame's node-to-region map.

[Inspection](crates/irui-frontends/src/ui/inspect.rs) walks the frame and
expands those placeholders in child order. A committed arena can use its
rectangle array directly. After a skipped frame, the rebuilt arena can have
a different shape, so inspection matches retained rectangles by ID instead.
The accessibility walk carries the nearest accessible parent and its depth;
structural wrappers do not add indentation. The snapshot writer consumes this
walk directly rather than searching a second copy of the tree for each parent.
