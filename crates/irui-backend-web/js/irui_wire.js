// Browser counterpart of the Rust IRUI/IRUE/IRUR codecs. IDs stay decimal
// strings throughout: adjacent u64 IDs must not collapse into JS Numbers.
const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8", { fatal: true });
const NONE = (1n << 64n) - 1n;
const LIMIT = 4096;
const ROLES = ["button", "checkbox", "radio", "switch", "combobox", "tab", "menu", "menuitem", "dialog", "heading", "link", "list", "tree", "table", "slider", "textbox", "progressbar", null, null, "tablist", "tabpanel"];

class Reader {
  constructor(bytes) {
    this.bytes = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
    if (this.bytes.length > 4 * 1024 * 1024) throw new Error("Patch exceeds 4 MiB");
    this.view = new DataView(this.bytes.buffer, this.bytes.byteOffset, this.bytes.byteLength);
    this.offset = 0;
  }
  take(size) {
    if (!Number.isSafeInteger(size) || size < 0 || size > this.bytes.length - this.offset) throw new Error("Truncated patch");
    const start = this.offset;
    this.offset += size;
    return this.bytes.subarray(start, this.offset);
  }
  byte() { return this.take(1)[0]; }
  u16() { const at = this.offset; this.take(2); return this.view.getUint16(at, true); }
  u64() { const at = this.offset; this.take(8); return this.view.getBigUint64(at, true); }
  float(size) {
    const at = this.offset; this.take(size);
    const value = size === 4 ? this.view.getFloat32(at, true) : this.view.getFloat64(at, true);
    if (!Number.isFinite(value)) throw new Error("Non-finite patch value");
    return value;
  }
  count(limit = LIMIT) {
    let value = 0n;
    for (let shift = 0n; shift < 70n; shift += 7n) {
      const byte = this.byte();
      value |= BigInt(byte & 127) << shift;
      if (value > BigInt(limit)) throw new Error("Patch count exceeds its budget");
      if ((byte & 128) === 0) return Number(value);
    }
    throw new Error("Invalid varint");
  }
  optional(read) {
    const tag = this.byte();
    if (tag > 1) throw new Error("Invalid option tag");
    return tag ? read() : null;
  }
  tag(max) { const tag = this.byte(); if (tag > max) throw new Error("Unknown enum tag"); return tag; }
  color() { return [...this.take(4)]; }
  floats(count) { return Array.from({ length: count }, () => this.float(4)); }
}

export function decodePatch(bytes) {
  const reader = new Reader(bytes);
  const magic = decoder.decode(reader.take(4));
  if (magic === "IRUG") {
    if (reader.byte() !== 1) throw new Error("Unsupported graphics frame version");
    const embedded = reader.take(reader.count(4 * 1024 * 1024));
    if (decoder.decode(embedded.subarray(0, 4)) !== "IRUF") throw new Error("Invalid graphics frame");
    const patch = decodePatch(embedded), ids = new Set();
    let pixels = 0;
    patch.images = Array.from({ length: reader.count(LIMIT) }, () => {
      const id = reader.u64().toString(), width = reader.count(1024), height = reader.count(1024);
      pixels += width * height;
      if (!width || !height || pixels > 262144 || ids.has(id)) throw new Error("Invalid canvas budget or identity");
      ids.add(id);
      return { id, width, height, rgba: reader.take(width * height * 4) };
    });
    if (reader.offset !== reader.bytes.length) throw new Error("Trailing graphics bytes");
    return patch;
  }
  if (magic === "IRUF") {
    const version = reader.byte();
    if (![1, 2, 3, 4, 5].includes(version)) throw new Error("Unsupported browser frame version");
    const passwordAck = version === 2 || (version >= 3 && reader.tag(1)) ? reader.u64() : null;
    const embedded = reader.take(reader.count(4 * 1024 * 1024));
    if (decoder.decode(embedded.subarray(0, 4)) !== "IRUI") throw new Error("Invalid embedded patch");
    const patch = decodePatch(embedded);
    patch.passwordAck = passwordAck;
    const ids = new Set();
    patch.controls = Array.from({ length: reader.count() }, () => {
      const id = reader.u64().toString();
      if (ids.has(id)) throw new Error("Duplicate control identity");
      ids.add(id);
      const role = ROLES[reader.tag(version >= 4 ? ROLES.length - 1 : 18)];
      const label = decoder.decode(reader.take(reader.count(1024 * 1024)));
      const flags = reader.u16();
      const knownFlags = version >= 5 ? 65535 : version === 4 ? 32767 : version === 3 ? 16383 : 31;
      if ((flags & ~knownFlags) || ((flags & 32768) && role !== "dialog") || ((flags & 16384) && (role !== "textbox" || (flags & 8))) || [96, 384, 6144].some(pair => (flags & pair) === pair)) {
        throw new Error("Invalid control flags");
      }
      const modalOwner = version >= 5 ? reader.optional(() => reader.u64().toString()) : null;
      const checked = reader.optional(() => reader.tag(1) === 1);
      const value = reader.optional(() => reader.float(8));
      const range = reader.optional(() => [reader.float(8), reader.float(8), reader.float(8)]);
      if (range && (range[0] > range[1] || range[2] <= 0)) throw new Error("Invalid numeric range");
      const text = reader.optional(() => decoder.decode(reader.take(reader.count(1024 * 1024))));
      if ((flags & 8) && text !== null) throw new Error("Password text must not be transported");
      return { id, role, label, flags, checked, value, range, text, ...(modalOwner !== null ? { modalOwner } : {}) };
    });
    if (reader.offset !== reader.bytes.length) throw new Error("Trailing browser frame bytes");
    return patch;
  }
  if (magic !== "IRUI") throw new Error("Invalid patch magic");
  const version = reader.byte();
  if (![1, 2, 3, 4, 5].includes(version)) throw new Error("Unsupported patch version");
  const flags = reader.byte();
  if (flags & ~(version === 1 ? 1 : 3)) throw new Error("Unknown patch flags");
  const seq = flags & 2 ? reader.u64() : null;
  const viewport = flags & 1 ? reader.floats(2) : null;
  const damage = Array.from({ length: reader.count() }, () => reader.floats(4));
  const removes = Array.from({ length: reader.count() }, () => reader.u64().toString());
  const upserts = Array.from({ length: reader.count() }, () => {
    const id = reader.u64().toString();
    const parentId = reader.u64();
    const sibling = reader.count(0xffffffff);
    const kind = reader.tag(8);
    const text = decoder.decode(reader.take(reader.count(1024 * 1024)));
    const rect = reader.floats(4);
    if (rect[2] < 0 || rect[3] < 0) throw new Error("Negative node extent");
    const value = reader.float(8);
    const checked = reader.tag(1) === 1;
    const direction = reader.tag(1), align = reader.tag(3), justify = reader.tag(3);
    const [fontSize, gap, grow, radius] = reader.floats(4);
    const padding = reader.floats(4), margin = reader.floats(4);
    const width = reader.optional(() => reader.float(4)), height = reader.optional(() => reader.float(4));
    const foreground = reader.color(), background = reader.optional(() => reader.color()), border = reader.optional(() => reader.color());
    const columns = reader.optional(() => reader.count(0xffffffff));
    const textFlags = version >= 3 ? reader.byte() : 0;
    if ((textFlags & 3) === 3) throw new Error("Invalid text alignment");
    const maxLines = version >= 3 ? reader.u16() : 0;
    const lineHeight = version >= 3 ? reader.u16() : 0;
    const clip = version >= 4 && reader.tag(1) === 1;
    const opacity = version >= 5 ? reader.float(4) : 1;
    if (opacity < 0 || opacity > 1) throw new Error("Opacity outside 0..1");
    return { id, parent: parentId === NONE ? null : parentId.toString(), sibling, kind, text, rect, value, checked,
      style: { direction, align, justify, fontSize, gap, grow, radius, padding, margin, width, height, foreground, background, border, columns, textFlags, maxLines, lineHeight, clip, opacity } };
  });
  if (reader.offset !== reader.bytes.length) throw new Error("Trailing patch bytes");
  return { seq, viewport, damage, removes, upserts };
}

export function applyPatch(nodes, patch, lastSeq = null, snapshot = false) {
  if (!snapshot && lastSeq !== null && patch.seq !== null && patch.seq !== ((lastSeq + 1n) & NONE)) {
    throw new Error("Patch sequence gap");
  }
  const next = snapshot ? new Map() : new Map(nodes);
  for (const id of patch.removes) next.delete(id);
  for (const node of patch.upserts) next.set(node.id, node);
  if (patch.controls) {
    const controls = new Map(patch.controls.map(control => [control.id, control]));
    for (const node of next.values()) next.set(node.id, { ...node, control: controls.get(node.id) ?? null });
    for (const id of controls.keys()) if (!next.has(id)) throw new Error("Control node is absent");
  }
  if (patch.images) {
    const images = new Map(patch.images.map(image => [image.id, image]));
    for (const [id, image] of images) {
      if (![7, 8].includes(next.get(id)?.kind)) throw new Error("Canvas node is absent or not custom");
      const previous = nodes.get(id)?.image;
      // Graphics frames carry the full image list, even when only text changed.
      if (previous && previous.width === image.width && previous.height === image.height &&
          previous.rgba.length === image.rgba.length &&
          image.rgba.every((byte, index) => byte === previous.rgba[index])) {
        images.set(id, previous);
      } else {
        // Keep just the pixels; the decoded view shares the whole packet buffer.
        images.set(id, { ...image, rgba: new Uint8Array(image.rgba) });
      }
    }
    for (const node of next.values()) next.set(node.id, { ...node, image: images.get(node.id) ?? null });
  }
  if (next.size > LIMIT) throw new Error("Scene exceeds node budget");
  for (const node of next.values()) {
    const seen = new Set([node.id]);
    let parent = node.parent;
    while (parent !== null) {
      if (seen.has(parent) || seen.size >= 256) throw new Error("Cyclic or excessively deep scene");
      seen.add(parent);
      const ancestor = next.get(parent);
      if (!ancestor) throw new Error("Missing parent");
      parent = ancestor.parent;
    }
  }
  return next;
}

const escapeHtml = (value) => String(value).replace(/[&<>"']/g, char => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[char]);
const actionRoles = new Set(["button", "link", "tab", "menu", "menuitem", "combobox"]);
const checkRoles = new Set(["checkbox", "radio", "switch"]);
const interactive = node => [2, 3, 4, 5].includes(node.kind) ||
  actionRoles.has(node.control?.role) || checkRoles.has(node.control?.role) ||
  node.control?.role === "slider" || Boolean(node.control?.flags & 2);

function imageUrl(path) {
  if (/^[\u0000-\u0020]|[\u0000-\u001f\u007f\\]/.test(path)) return null;
  if (/^https?:\/\//i.test(path) || /^(?:\/(?!\/)|\.\.?\/)/.test(path)) return path;
  return null;
}

const color = (value) => `rgba(${value[0]},${value[1]},${value[2]},${value[3] / 255})`;
export function sceneHtml(nodes, radioNamespace = "irui") {
  const children = new Map();
  for (const node of nodes.values()) {
    const list = children.get(node.parent) ?? [];
    list.push(node); children.set(node.parent, list);
  }
  for (const list of children.values()) list.sort((a, b) => a.sibling - b.sibling || (BigInt(a.id) < BigInt(b.id) ? -1 : 1));
  const tabPanels = new Map(), panelTabs = new Map();
  for (const list of children.values()) {
    for (let index = 1; index < list.length; index++) {
      const panel = list[index], tabList = list[index - 1];
      if (panel.control?.role !== "tabpanel" || tabList.control?.role !== "tablist") continue;
      const tabs = (children.get(tabList.id) ?? []).filter(node => node.control?.role === "tab");
      const selected = tabs.find(node => node.control.flags & 128);
      if (!selected) continue;
      tabPanels.set(selected.id, panel.id);
      panelTabs.set(panel.id, selected.id);
    }
  }
  const elementId = id => escapeHtml(radioNamespace + "-node-" + id);
  const hasInteractiveChildren = new Set();
  for (const node of nodes.values()) {
    if (!interactive(node)) continue;
    let parent = node.parent;
    while (parent !== null && !hasInteractiveChildren.has(parent)) {
      hasInteractiveChildren.add(parent);
      parent = nodes.get(parent)?.parent ?? null;
    }
  }
  const render = (node, origin, group = null) => {
    const [x, y, width, height] = node.rect;
    const s = node.style, t = s.textFlags;
    const presentation = [`font-size:${s.fontSize}px`, `color:${color(s.foreground)}`, `border-radius:${Math.max(0, s.radius)}px`,
      `padding:${s.padding.map(value => `${Math.max(0, value)}px`).join(" ")}`, `line-height:${s.lineHeight ? s.lineHeight / 100 : 1.25}`,
      `text-align:${["start", "center", "end"][t & 3]}`, `white-space:${t & 32 || ((t & 16) && s.maxLines <= 1) ? "pre" : "pre-wrap"}`];
    if (s.background) presentation.push(`background:${color(s.background)}`);
    if (s.border) presentation.push(`border:1px solid ${color(s.border)}`);
    if (t & 64) presentation.push("font-weight:700");
    if (t & 128) presentation.push("font-style:italic");
    if (t & 12) presentation.push(`text-decoration:${[t & 4 ? "underline" : "", t & 8 ? "line-through" : ""].join(" ")}`);
    if (t & 16) presentation.push("text-overflow:ellipsis", "overflow:hidden");
    if (s.maxLines > 1) presentation.push("display:-webkit-box", "-webkit-box-orient:vertical", `-webkit-line-clamp:${s.maxLines}`, "overflow:hidden");
    if (s.clip) presentation.push("overflow:clip");
    const css = [`position:absolute`, `box-sizing:border-box`, `left:${x - origin[0]}px`, `top:${y - origin[1]}px`,
      `width:${width}px`, `height:${height}px`, ...presentation];
    if (s.opacity != null && s.opacity !== 1) css.push("opacity:" + s.opacity);
    const control = node.control;
    const isGroup = Boolean(control?.flags & 8192);
    const numeric = control?.role === "slider";
    const multiline = Boolean(control?.flags & 16384);
    const checkable = checkRoles.has(control?.role);
    const action = actionRoles.has(control?.role);
    const rasterControl = node.image && control && !numeric;
    const canvasStyle = "position:absolute;inset:0;width:100%;height:100%;touch-action:none;image-rendering:pixelated";
    let tag = ["div", "span", "button", "input", "input", "input", "div", "div", "div"][node.kind];
    if (rasterControl) tag = "canvas";
    else if (numeric) tag = "input";
    else if (multiline) tag = "textarea";
    else if ((checkable || action) && tag !== "input") tag = "button";
    let attrs = ` data-irui-id="${node.id}" style="${rasterControl ? canvasStyle : css.join(";")}"`;
    if (control) {
      if (control.flags & 32768) attrs += ' aria-modal="true"';
      if (control.modalOwner != null) attrs += ` data-irui-modal-owner="${escapeHtml(control.modalOwner)}"`;
      if (control.role === "tab") {
        attrs += ' id="' + elementId(node.id) + '" tabindex="' + ((control.flags & 128) && !(control.flags & 1) ? 0 : -1) + '"';
        if (tabPanels.has(node.id)) attrs += ' aria-controls="' + elementId(tabPanels.get(node.id)) + '"';
      }
      if (control.role === "tabpanel" && panelTabs.has(node.id)) {
        attrs += ' id="' + elementId(node.id) + '" aria-labelledby="' + elementId(panelTabs.get(node.id)) + '"';
      }
      if (isGroup) attrs += ' role="radiogroup"';
      else if (control.role && !numeric) attrs += ` role="${control.role}"`;
      if (control.label) attrs += ` aria-label="${escapeHtml(control.label)}"`;
      if (control.flags & 1) attrs += ` aria-disabled="true"${["button", "input", "textarea"].includes(tag) ? " disabled" : ""}`;
      if (control.flags & 2 && control.role !== "tab" && !["button", "input", "textarea"].includes(tag)) attrs += ` tabindex="${control.flags & 1 ? -1 : 0}"`;
      for (const [positive, negative, attribute] of [
        [32, 64, "aria-expanded"], [128, 256, "aria-selected"],
        [512, 0, "aria-invalid"], [1024, 0, "aria-required"]
      ]) {
        if (control.flags & (positive | negative)) attrs += ` ${attribute}="${Boolean(control.flags & positive)}"`;
      }
      if (control.flags & 2048) attrs += ' aria-live="polite"';
      if (control.flags & 4096) attrs += ' aria-live="assertive"';
      if (checkable) attrs += ` aria-checked="${control.flags & 4 ? "mixed" : Boolean(control.checked)}"`;
    } else if ([3, 4, 5].includes(node.kind)) attrs += ` aria-label="${escapeHtml(node.text || (node.kind === 5 ? "Slider" : "Text input"))}"`;
    if (tag === "button") attrs += ' type="button"';
    if (node.kind === 3) {
      // Existing snapshot contract: irui_frontends::ui::PLACEHOLDER_FG.
      const placeholder = s.foreground.slice(0, 3).join(",") === "138,138,149";
      const password = Boolean(control?.flags & 8);
      const value = password ? "" : control?.text ?? (placeholder ? "" : node.text);
      if (multiline) {
        const hint = placeholder ? ` placeholder="${escapeHtml(node.text)}"` : "";
        return `<textarea${attrs}${hint} aria-multiline="true">\n${escapeHtml(value)}</textarea>`;
      }
      attrs += ` type="${password ? "password" : "text"}" value="${escapeHtml(value)}"${password ? ` data-irui-password-empty="${Boolean(control.flags & 16)}"` : ""}${placeholder ? ` placeholder="${escapeHtml(node.text)}"` : ""}`;
    }
    if (node.kind === 4) attrs += ` type="${control?.role === "radio" ? "radio" : "checkbox"}"${control ? "" : ` aria-checked="${node.checked}"`}${(control?.checked ?? node.checked) ? " checked" : ""}`;
    if (node.kind === 4 && control?.role === "radio" && group !== null) attrs += ` name="${escapeHtml(radioNamespace)}-radio-${group}"`;
    if (numeric) {
      const value = control.value ?? node.value;
      attrs += ` type="${node.kind === 5 || node.image ? "range" : "number"}" value="${value}" aria-valuenow="${value}"`;
      if (control.range) attrs += ` min="${control.range[0]}" max="${control.range[1]}" step="${control.range[2]}" aria-valuemin="${control.range[0]}" aria-valuemax="${control.range[1]}"`;
      else attrs += node.kind === 5 ? ' min="0" max="1" step="any"' : ' step="any"';
    } else if (node.kind === 5) attrs += ` type="range" min="0" max="1" step="any" value="${node.value}" aria-valuenow="${node.value}"`;
    if (node.kind === 6) attrs += ` aria-valuemin="0" aria-valuemax="1" aria-valuenow="${Math.max(0, Math.min(node.value, 1))}"`;
    if (node.image) {
      const image = node.image;
      const input = numeric ? `<input${attrs.replace(`style="${css.join(";")}"`, 'style="position:absolute;inset:0;width:100%;height:100%;opacity:0"')}>` : "";
      const label = ` aria-label="${escapeHtml(control?.label || node.text || "Custom graphic")}"`;
      const canvasAttrs = rasterControl
        ? attrs + (control.label ? "" : label)
        : `${label} style="${canvasStyle}"`;
      return `<div data-irui-image-wrapper-id="${node.id}" style="${css.join(";")};padding:0;overflow:hidden">${input}<canvas ${node.kind === 8 ? "data-irui-canvas-id" : "data-irui-image-id"}="${node.id}" width="${image.width}" height="${image.height}"${canvasAttrs}></canvas></div>`;
    }
    if (node.kind === 7) {
      const src = imageUrl(node.text);
      const alt = control?.label && control.label !== node.text ? control.label : "";
      if (src) return `<img${attrs} src="${escapeHtml(src)}" alt="${escapeHtml(alt)}">`;
      return `<div${attrs}>${escapeHtml(alt)}</div>`;
    }
    if (node.kind === 6) {
      const value = Math.max(0, Math.min(node.value, 1));
      return `<progress${attrs} max="1" value="${value}"></progress>`;
    }
    const kids = children.get(node.id) ?? [];
    if (tag === "button" && hasInteractiveChildren.has(node.id)) {
      // Keep the control and its interactive descendants siblings in the DOM.
      // A disclosure header's visual subtree remains underneath its hit area.
      const first = kids[0];
      const header = first && !interactive(first) && !hasInteractiveChildren.has(first.id) ? first : null;
      const [hx, hy, hw, hh] = header?.rect ?? [x, y, width, Math.min(height, 44)];
      const buttonStyle = ["position:absolute", "box-sizing:border-box",
        `left:${hx - x}px`, `top:${hy - y}px`, `width:${hw}px`, `height:${hh}px`, ...presentation,
        ...(header ? ["background:transparent", "border:0"] : [])
      ].join(";");
      const button = `<button${attrs.replace(`style="${css.join(";")}"`, `style="${buttonStyle}"`)}>${header ? "" : escapeHtml(control?.label ?? node.text)}</button>`;
      return `<div data-irui-composite data-irui-composite-id="${node.id}" style="${css.join(";")}">${header ? render(header, [x, y], group) : ""}${button}${kids.slice(header ? 1 : 0).map(child => render(child, [x, y], group)).join("")}</div>`;
    }
    if (tag === "input") return `<input${attrs}>`;
    const content = node.kind === 3 || node.kind === 4 || node.kind === 5 ? "" : escapeHtml(node.text);
    return `<${tag}${attrs}>${content}${(children.get(node.id) ?? []).map(child => render(child, [x, y], isGroup ? node.id : group)).join("")}</${tag}>`;
  };
  return (children.get(null) ?? []).map(node => render(node, [0, 0])).join("");
}

class Writer {
  constructor(magic) { this.bytes = [...encoder.encode(magic), 1]; }
  u64(value) { if (typeof value === "number" && !Number.isSafeInteger(value)) throw new Error("Use a decimal string or BigInt for u64 IDs"); let number = BigInt(value); if (number < 0n || number > NONE) throw new Error("Invalid node ID"); for (let i = 0; i < 8; i++) { this.bytes.push(Number(number & 255n)); number >>= 8n; } }
  optional(value) { this.bytes.push(value === null ? 0 : 1); if (value !== null) this.u64(value); }
  string(value) {
    const bytes = encoder.encode(value);
    if (bytes.length > 1024 * 1024) throw new Error("Input exceeds 1 MiB");
    let size = bytes.length;
    do { this.bytes.push((size & 127) | (size >= 128 ? 128 : 0)); size >>>= 7; } while (size);
    for (const byte of bytes) this.bytes.push(byte);
  }
  finish() { return new Uint8Array(this.bytes); }
}

export function encodeResync(lastSeq = null, observedSeq = null) {
  const writer = new Writer("IRUR"); writer.optional(lastSeq); writer.optional(observedSeq); return writer.finish();
}
export function encodeEvent(event) {
  const writer = new Writer("IRUE");
  if (event.passwordEdit !== undefined) {
    if (event.tag !== 1) throw new Error("Expected password text edit");
    writer.bytes[4] = 2;
    writer.u64(event.passwordEdit);
  }
  writer.bytes.push(1, event.tag);
  if (event.tag === 4) { if (!Number.isInteger(event.key) || event.key < 0 || event.key > 14) throw new Error("Unknown key"); writer.optional(event.id ?? null); writer.bytes.push(event.key); }
  else {
    writer.u64(event.id);
    if (event.tag === 1) writer.string(event.value);
    else if (event.tag === 2) writer.bytes.push(event.checked ? 1 : 0);
    else if (event.tag === 3) {
      if (!Number.isFinite(event.value)) throw new Error("Non-finite slider value");
      const bytes = new Uint8Array(8); new DataView(bytes.buffer).setFloat64(0, event.value, true); writer.bytes.push(...bytes);
    } else if (event.tag !== 0) throw new Error("Unknown event tag");
  }
  return writer.finish();
}

export function encodeScenePointer(x, y, down, edge) {
  if (![x, y].every(value => Number.isFinite(Math.fround(value))) || (edge && !down)) {
    throw new Error("invalid scene pointer");
  }
  const bytes = new Uint8Array([73, 82, 85, 86, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
  const view = new DataView(bytes.buffer);
  view.setFloat32(5, x, true);
  view.setFloat32(9, y, true);
  bytes[13] = Number(down) | (Number(edge) << 1);
  return bytes;
}

export function encodeWheel(x, y, dx, dy) {
  const bytes = new Uint8Array(21);
  bytes.set([73, 82, 85, 87, 1]); // IRUW v1
  const view = new DataView(bytes.buffer);
  [x, y, dx, dy].forEach((value, index) => view.setFloat32(5 + index * 4, value, true));
  return bytes;
}

export function encodeShortcut(event) {
  const functionKey = /^F([1-9]|1[0-2])$/.exec(event.key);
  const flags = (event.ctrlKey ? 1 : 0) | (event.altKey ? 2 : 0) |
    (event.shiftKey ? 4 : 0) | (event.metaKey ? 8 : 0) | (event.repeat ? 16 : 0);
  if (!functionKey && (!(flags & 11) || Array.from(event.key).length !== 1)) return null;
  const bytes = new Uint8Array(11);
  bytes.set([73, 82, 85, 75, 1, functionKey ? 1 : 0, flags]); // IRUK v1
  new DataView(bytes.buffer).setUint32(7, functionKey ? Number(functionKey[1]) : event.key.codePointAt(0), true);
  return bytes;
}

export function encodePointer(id, x, y, down, edge) {
  if (![x, y].every(Number.isFinite) || x < 0 || y < 0) throw new Error("Invalid canvas pointer");
  const writer = new Writer("IRUP"); writer.u64(id);
  const coords = new Uint8Array(8), view = new DataView(coords.buffer);
  view.setFloat32(0, x, true); view.setFloat32(4, y, true);
  writer.bytes.push(...coords, (down ? 1 : 0) | (edge ? 2 : 0));
  return writer.finish();
}
