import test from "node:test";
import assert from "node:assert/strict";
import { decodePatch, applyPatch, sceneHtml, encodeEvent, encodeResync } from "./irui_wire.js";
import { IruiLiveViewClient } from "./irui_liveview.js";

function fixture(version = 3, seq = 1n) {
  const bytes = [...new TextEncoder().encode("IRUI"), version, version === 1 ? 0 : 2];
  const integer = (value, size) => { value = BigInt(value); for (let i = 0; i < size; i++) { bytes.push(Number(value & 255n)); value >>= 8n; } };
  const float = (value, size) => { const data = new Uint8Array(size), view = new DataView(data.buffer); if (size === 4) view.setFloat32(0, value, true); else view.setFloat64(0, value, true); bytes.push(...data); };
  if (version !== 1) integer(seq, 8);
  bytes.push(0, 0, 2); // no damage/removals, two nodes
  for (let index = 0; index < 2; index++) {
    integer(9007199254740992n + BigInt(index), 8);
    integer((1n << 64n) - 1n, 8);
    bytes.push(index, 1); // sibling, label kind
    const text = new TextEncoder().encode(index ? "日本語" : "<script>unsafe</script>");
    bytes.push(text.length, ...text);
    [0, index * 20, 200, 20].forEach(value => float(value, 4));
    float(0, 8); bytes.push(0, 1, 0, 0); // checked, direction, align, justify
    [16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0].forEach(value => float(value, 4));
    bytes.push(0, 0, 255, 255, 255, 255, 0, 0, 0); // no dimensions, white, no background/border/grid
    if (version >= 3) { bytes.push(0xcc); integer(2, 2); integer(150, 2); }
    if (version >= 4) bytes.push(index === 0 ? 1 : 0);
  }
  return new Uint8Array(bytes);
}

function browserFrame(controls, version = 1) {
  const bytes = [...new TextEncoder().encode("IRUF"), version];
  if (version >= 3) bytes.push(0);
  const integer = (value, size) => { value = BigInt(value); for (let i = 0; i < size; i++) { bytes.push(Number(value & 255n)); value >>= 8n; } };
  const variable = value => { do { bytes.push((value & 127) | (value >= 128 ? 128 : 0)); value >>>= 7; } while (value); };
  const text = value => { const encoded = new TextEncoder().encode(value); variable(encoded.length); bytes.push(...encoded); };
  const number = value => { const encoded = new Uint8Array(8); new DataView(encoded.buffer).setFloat64(0, value, true); bytes.push(...encoded); };
  const patch = fixture(); variable(patch.length); bytes.push(...patch); variable(controls.length);
  for (const control of controls) {
    integer(control.id, 8); bytes.push(control.role); text(control.label); integer(control.flags, 2);
    if (version >= 5) {
      bytes.push(control.modalOwner == null ? 0 : 1);
      if (control.modalOwner != null) integer(control.modalOwner, 8);
    }
    bytes.push(control.checked == null ? 0 : 1); if (control.checked != null) bytes.push(Number(control.checked));
    bytes.push(control.value == null ? 0 : 1); if (control.value != null) number(control.value);
    bytes.push(control.range ? 1 : 0); if (control.range) control.range.forEach(number);
    bytes.push(control.text == null ? 0 : 1); if (control.text != null) text(control.text);
  }
  return new Uint8Array(bytes);
}

test("semantic frames preserve mixed controls and actual numeric domains", () => {
  const controls = [
    { id: "9007199254740992", role: 1, label: "Mixed", flags: 6, checked: false },
    { id: "9007199254740993", role: 14, label: "Amount", flags: 2, value: 45, range: [10, 100, 5] },
  ];
  const frame = browserFrame(controls), patch = decodePatch(frame);
  const html = sceneHtml(applyPatch(new Map(), patch));
  for (const attribute of ['role="checkbox"', 'aria-checked="mixed"', 'type="number"', 'min="10"', 'max="100"', 'step="5"', 'value="45"']) assert.ok(html.includes(attribute), attribute);
  for (let end = 4; end < frame.length; end++) assert.throws(() => decodePatch(frame.subarray(0, end)));
  assert.throws(() => decodePatch(browserFrame([{ ...controls[0], range: [100, 10, 5] }])));
  assert.throws(() => decodePatch(browserFrame([controls[0], controls[0]])));
  assert.throws(() => decodePatch(browserFrame([{ ...controls[0], role: 15, flags: 8, text: "must not travel" }])));
});

test("only explicit modal dialogs own floating layers", () => {
  const id = "9007199254740992";
  const dialog = { id, role: 8, label: "Dialog", flags: 0 };
  const html = (controls, version) => sceneHtml(applyPatch(new Map(), decodePatch(browserFrame(controls, version))));
  assert.match(html([dialog], 4), /role="dialog"/);
  assert.doesNotMatch(html([dialog], 4), /aria-modal/);
  const projected = html([
    { ...dialog, flags: 32768 },
    { id: "9007199254740993", role: 18, label: "", flags: 0, modalOwner: id },
  ], 5);
  assert.match(projected, /aria-modal="true"/);
  assert.ok(projected.includes(`data-irui-modal-owner="${id}"`));
  assert.throws(() => html([{ ...dialog, role: 0, flags: 32768 }], 5), /Invalid control flags/);
});

test("password projection is empty and disabled metadata updates transactionally", () => {
  const patch = decodePatch(fixture());
  const password = { ...patch.upserts[0], kind: 3, text: "•••••••" };
  const initial = applyPatch(new Map(), { ...patch, upserts: [password, patch.upserts[1]], controls: [
    { id: password.id, role: "textbox", label: "Password", flags: 8, text: null },
    { id: patch.upserts[1].id, role: "button", label: "Disabled", flags: 1 },
  ] });
  const html = sceneHtml(initial);
  assert.ok(html.includes('type="password" value=""'));
  assert.ok(html.includes('aria-disabled="true" disabled'));
  assert.ok(!html.includes("•••••••"));
  const next = applyPatch(initial, { ...patch, upserts: [], controls: [] });
  assert.equal(initial.get(password.id).control.flags, 8);
  assert.equal(next.get(password.id).control, null);
});

test("all wire versions preserve adjacent u64 IDs and UTF-8", () => {
  for (const version of [1, 2, 3, 4]) {
    const patch = decodePatch(fixture(version));
    assert.equal(patch.upserts[0].id, "9007199254740992");
    assert.equal(patch.upserts[1].id, "9007199254740993");
    assert.equal(patch.upserts[1].text, "日本語");
    assert.equal(patch.upserts[0].style.textFlags, version >= 3 ? 0xcc : 0);
    assert.equal(patch.upserts[0].style.clip, version >= 4);
    assert.equal(patch.upserts[1].style.clip, false);
    assert.equal(applyPatch(new Map(), patch).size, 2);
  }
});

test("truncations, trailing bytes and oversized counts fail explicitly", () => {
  const bytes = fixture(4);
  for (let end = 0; end < bytes.length; end++) assert.throws(() => decodePatch(bytes.subarray(0, end)));
  assert.throws(() => decodePatch(new Uint8Array([...bytes, 0])));
  bytes[bytes.length - 1] = 2;
  assert.throws(() => decodePatch(bytes));
  assert.throws(() => decodePatch(new Uint8Array(4 * 1024 * 1024 + 1)));
});

test("sequence and cycle rejection leave the original map intact", () => {
  const patch = decodePatch(fixture());
  const nodes = applyPatch(new Map(), patch);
  assert.throws(() => applyPatch(nodes, { ...patch, seq: 3n }, 1n));
  const node = patch.upserts[0];
  assert.throws(() => applyPatch(nodes, { ...patch, upserts: [{ ...node, parent: node.id }] }));
  assert.equal(nodes.get(node.id).parent, null);
  assert.equal(applyPatch(nodes, { ...patch, seq: 8n }, 1n, true).size, 2);
});

test("projection escapes content and carries text styling", () => {
  const patch = decodePatch(fixture());
  const html = sceneHtml(applyPatch(new Map(), patch));
  assert.ok(html.includes("&lt;script&gt;unsafe&lt;/script&gt;"));
  for (const style of ["font-weight:700", "font-style:italic", "underline", "line-through", "line-height:1.5", "-webkit-line-clamp:2"]) assert.ok(html.includes(style), style);
});

test("event and resync encoders retain u64 precision and reject invalid values", () => {
  const click = encodeEvent({ tag: 0, id: "9007199254740993" });
  assert.equal(new DataView(click.buffer).getBigUint64(7, true), 9007199254740993n);
  const resync = encodeResync(9007199254740993n);
  assert.equal(new DataView(resync.buffer).getBigUint64(6, true), 9007199254740993n);
  assert.throws(() => encodeEvent({ tag: 0, id: 9007199254740992 }));
  assert.throws(() => encodeEvent({ tag: 3, id: 1, value: NaN }));
  assert.throws(() => encodeEvent({ tag: 4, id: 1, key: 99 }));
  // Avoid spread-argument stack overflow for large text edits.
  assert.ok(encodeEvent({ tag: 1, id: 1, value: "a".repeat(200000) }).length > 200000);
});

test("reconnect ignores stale sockets and close discards deferred snapshots", () => {
  const handlers = new Map();
  const root = { style: {}, addEventListener: (type, callback) => handlers.set(type, callback) };
  const previous = globalThis.WebSocket;
  globalThis.WebSocket = class { readyState = 1; sent = []; send(bytes) { this.sent.push(bytes); } close() { this.readyState = 3; } };
  try {
    const client = new IruiLiveViewClient(root, "ws://fixture");
    client.connect(); const stale = client.ws;
    client.connect(); const current = client.ws;
    current.onopen();
    const observed = [];
    client.applyHtml = html => observed.push(html);
    stale.onmessage({ data: "stale HTML" });
    const snapshot = new Uint8Array([73, 82, 85, 83, ...fixture()]);
    current.onmessage({ data: snapshot.buffer });
    assert.equal(observed.length, 1);
    assert.equal(client.awaitingSnapshot, false);
    client.pendingHtml = "deferred";
    client.close();
    handlers.get("compositionend")({ target: {} });
    assert.equal(observed.length, 1);
    assert.equal(client.pendingHtml, null);
  } finally { globalThis.WebSocket = previous; }
});

test("sanitization strips obfuscated schemes and SVG links", () => {
  for (const [name, value] of [["href", "java\tscript:alert(1)"], ["xlink:href", "javascript:alert(1)"]]) {
    const removed = [];
    const element = { nodeType: 1, tagName: "A", childNodes: [], attributes: [{ name, value }], removeAttribute: attr => removed.push(attr) };
    IruiLiveViewClient.sanitizeFragment({ childNodes: [element] });
    assert.deepEqual(removed, [name]);
  }
});

test("wheel uses layout pixels when the root is narrowed and scaled", () => {
  const handlers = new Map(), sent = [];
  const root = {
    addEventListener: (type, callback) => handlers.set(type, callback),
    offsetWidth: 300, offsetHeight: 400, clientLeft: 0, clientTop: 0, scrollLeft: 0, scrollTop: 0,
    getBoundingClientRect: () => ({ left: 10, top: 20, width: 150, height: 200 }),
  };
  const client = new IruiLiveViewClient(root, "ws://fixture", { captureWheel: true });
  client.viewport = [480, 400];
  client.awaitingSnapshot = false;
  client.ws = { readyState: 1, send: bytes => sent.push(bytes) };
  let prevented = 0;
  for (const deltaMode of [0, 1, 2]) {
    handlers.get("wheel")({
      clientX: 110, clientY: 45, deltaX: 3, deltaY: 4, deltaMode, target: {},
      preventDefault: () => prevented++,
    });
  }
  assert.deepEqual(sent.map(bytes => {
    const view = new DataView(bytes.buffer);
    return [5, 9, 13, 17].map(offset => view.getFloat32(offset, true));
  }), [[200, 50, 6, 8], [200, 50, 84, 112], [200, 50, 1440, 1600]]);
  assert.equal(prevented, 3);
});

test("pointer release clears capture even after the canvas disappears", () => {
  const handlers = new Map();
  const sent = [];
  let captured = false;
  const canvas = id => ({
    dataset: { iruiCanvasId: id },
    closest() { return this; },
    getBoundingClientRect: () => ({ left: 0, top: 0, width: 64, height: 64 }),
    parentElement: { querySelector: () => null }
  });
  const first = canvas("1");
  const second = canvas("2");
  let canvases = [first, second];
  const root = {
    addEventListener: (type, handler) => handlers.set(type, handler),
    querySelectorAll: () => canvases,
    contains: target => canvases.includes(target),
    setPointerCapture: () => { captured = true; },
    hasPointerCapture: () => captured,
    releasePointerCapture: () => { captured = false; }
  };
  const client = new IruiLiveViewClient(root, "ws://fixture");
  client.awaitingSnapshot = false;
  client.ws = { readyState: WebSocket.OPEN, send: bytes => sent.push(bytes) };
  for (const id of ["1", "2"]) client.nodes.set(id, { rect: [0, 0, 64, 64] });
  const pointer = (type, target, button = 0, buttons = 0) => handlers.get(type)({
    type, target, pointerId: 1, button, buttons, clientX: 16, clientY: 16, preventDefault() {}
  });
  pointer("pointerdown", first);
  assert.equal(captured, true);
  canvases = [second];
  pointer("pointerup", root);
  assert.equal(client.canvasPointer, null);
  assert.equal(captured, false);
  pointer("pointerdown", second);
  assert.equal(client.canvasPointer.id, "2");
  assert.equal(sent.length, 2);

  // A chord can report its final up with the secondary button.
  pointer("pointerup", second, 2);
  assert.equal(client.canvasPointer, null);
  assert.equal(captured, false);
  pointer("pointerdown", second, 2, 2); // Secondary-only cannot start a gesture.
  assert.deepEqual(sent.map(frame => frame.at(-1)), [3, 3, 0]);

  pointer("pointerdown", second, 0, 1);
  pointer("pointermove", second, 2, 3); // Both buttons held.
  pointer("pointermove", second, 0, 2); // Primary released while secondary is held.
  pointer("pointerup", second, 2);
  assert.equal(client.canvasPointer, null);
  assert.deepEqual(sent.slice(3).map(frame => frame.at(-1)), [3, 1, 0]);
});

test("registered image pixels render without enabling custom pointer input", () => {
  const nodes = applyPatch(new Map(), decodePatch(fixture()), null, true);
  const node = nodes.values().next().value;
  node.kind = 7;
  node.image = {width:1,height:1,rgba:new Uint8Array([20,180,40,255])};
  const html = sceneHtml(nodes);
  assert.match(html, /data-irui-image-id=/);
  assert.doesNotMatch(html, /data-irui-canvas-id=/);
});

test("v3 preserves explicit false states and live form metadata", () => {
  const patch = decodePatch(browserFrame([
    { id: "9007199254740992", role: 4, label: "Options", flags: 64 },
    { id: "9007199254740993", role: 5, label: "Status", flags: 256 | 512 | 1024 | 2048 },
  ], 3));
  const html = sceneHtml(applyPatch(new Map(), patch, null, true));
  for (const attribute of ['aria-expanded="false"', 'aria-selected="false"',
    'aria-invalid="true"', 'aria-required="true"', 'aria-live="polite"']) {
    assert.ok(html.includes(attribute), attribute);
  }
  assert.throws(() => decodePatch(browserFrame([
    { id: "9007199254740992", role: 4, label: "Options", flags: 32 | 64 },
  ], 3)), /Invalid control flags/);
});

test("rasterized custom controls retain their semantic attributes", () => {
  const id = "9007199254740992";
  const patch = decodePatch(browserFrame([
    { id, role: 4, label: "A & B", flags: 32 | 256 | 512 | 1024 | 2048 },
  ], 3));
  const node = patch.upserts[0];
  node.kind = 8;
  patch.images = [{ id, width: 1, height: 1, rgba: new Uint8Array([0, 0, 0, 255]) }];
  const html = sceneHtml(applyPatch(new Map(), patch, null, true));
  const canvas = html.match(/<canvas [^>]*>/)?.[0];
  assert.ok(canvas);
  for (const attribute of [`data-irui-canvas-id="${id}"`, 'role="combobox"', 'aria-label="A &amp; B"',
    'aria-expanded="true"', 'aria-selected="false"', 'aria-invalid="true"',
    'aria-required="true"', 'aria-live="polite"']) {
    assert.ok(canvas.includes(attribute), attribute);
  }
});

test("composite actions do not enclose interactive children in a native button", () => {
  const nodes = applyPatch(new Map(), decodePatch(fixture()), null, true);
  const [outer, inner] = nodes.values();
  outer.kind = 0;
  outer.control = { role: "button", label: "Settings", flags: 2 };
  inner.kind = 2;
  inner.parent = outer.id;
  inner.text = "Save";
  const html = sceneHtml(nodes);
  assert.match(html, /<div[^>]*><button[^>]*>Settings<\/button><button[^>]*>Save<\/button><\/div>/);
});

test("unregistered image URLs and visible progress use browser elements", () => {
  const nodes = applyPatch(new Map(), decodePatch(fixture()), null, true);
  const [picture, progress] = nodes.values();
  picture.kind = 7;
  picture.text = "https://example.test/logo.png";
  picture.control = { label: "Logo", flags: 0 };
  progress.kind = 6;
  progress.value = 0.65;
  const html = sceneHtml(nodes);
  assert.match(html, /<img[^>]*src="https:\/\/example\.test\/logo\.png" alt="Logo"/);
  assert.match(html, /<progress[^>]*max="1" value="0\.65"/);
  picture.text = "javascript:example";
  assert.doesNotMatch(sceneHtml(nodes), /<img|javascript:/);
});

test("retained graphics own their pixels and reuse unchanged images", () => {
  const patch = decodePatch(fixture());
  const node = { ...patch.upserts[0], kind: 7 };
  const frame = (red) => {
    // A decoded raster is a view into a larger packet.
    const packet = new Uint8Array(1024);
    packet.set([red, 180, 40, 255], 16);
    return { id: node.id, width: 1, height: 1, rgba: packet.subarray(16, 20) };
  };
  const first = frame(20);
  const initial = applyPatch(new Map(), { ...patch, upserts: [node], images: [first] });
  const image = initial.get(node.id).image;
  assert.equal(image.rgba.buffer.byteLength, 4);
  first.rgba[0] = 99;
  assert.deepEqual(Array.from(image.rgba), [20, 180, 40, 255]);

  const update = (nodes, image) => applyPatch(nodes, { ...patch, upserts: [], images: [image] });
  const unchanged = update(initial, frame(20));
  assert.equal(unchanged.get(node.id).image, image);
  const changed = update(unchanged, frame(21)).get(node.id).image;
  assert.notEqual(changed, image);
  assert.equal(changed.rgba.buffer.byteLength, 4);
  assert.deepEqual(Array.from(changed.rgba), [21, 180, 40, 255]);
});
