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
  }
  return new Uint8Array(bytes);
}

test("all wire versions preserve adjacent u64 IDs and UTF-8", () => {
  for (const version of [1, 2, 3]) {
    const patch = decodePatch(fixture(version));
    assert.equal(patch.upserts[0].id, "9007199254740992");
    assert.equal(patch.upserts[1].id, "9007199254740993");
    assert.equal(patch.upserts[1].text, "日本語");
    assert.equal(patch.upserts[0].style.textFlags, version === 3 ? 0xcc : 0);
    assert.equal(applyPatch(new Map(), patch).size, 2);
  }
});

test("truncations, trailing bytes and oversized counts fail explicitly", () => {
  const bytes = fixture();
  for (let end = 0; end < bytes.length; end++) assert.throws(() => decodePatch(bytes.subarray(0, end)));
  assert.throws(() => decodePatch(new Uint8Array([...bytes, 0])));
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
