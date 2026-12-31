// IRUI LiveView browser incremental DOM patch applier (P2, P3, P5).
// Preserves active focus, text selection, scroll offsets, and IME composition
// while applying HTML snapshots or node-level updates over a reconnecting
// WebSocket transport. Zero external dependencies.

import { decodePatch, applyPatch, sceneHtml, encodeEvent, encodeResync } from "./irui_wire.js";

export class IruiLiveViewClient {
  constructor(root, url, opts = {}) {
    this.root = root;
    this.url = url;
    this.maxBackoffMs = opts.maxBackoffMs ?? 15000;
    this.initialBackoffMs = opts.initialBackoffMs ?? 250;
    this.backoffMs = this.initialBackoffMs;
    this.ws = null;
    this.composing = false;
    this.pendingHtml = null;
    this.closed = false;
    this.reconnectTimer = null;
    this.nodes = new Map();
    this.passwordEdit = 0n;
    this.pendingPasswords = new Map();
    this.lastSeq = null;
    this.awaitingSnapshot = true;
    this.onError = opts.onError ?? (error => console.error("IRUI LiveView:", error.message));

    this.root.addEventListener("compositionstart", () => {
      this.composing = true;
    });
    this.root.addEventListener("compositionend", (event) => {
      this.composing = false;
      if (!this.closed && this.pendingHtml !== null) {
        const html = this.pendingHtml;
        this.pendingHtml = null;
        this.applyHtml(html, event.target);
      }
      this.sendInput(event.target);
    });
    this.root.addEventListener("click", event => {
      const control = event.target.closest?.("button[data-irui-id]");
      if (control && this.root.contains(control) && !control.disabled) {
        this.send({ tag: 0, id: control.dataset.iruiId });
      }
    });
    this.root.addEventListener("input", event => {
      if (!this.composing && !event.isComposing) this.sendInput(event.target);
    });
    this.root.addEventListener("keydown", event => {
      if (this.composing || event.isComposing || event.ctrlKey || event.metaKey || event.altKey) return;
      const keys = ["ArrowLeft", "ArrowRight", "Home", "End", "Delete", "Backspace", "Enter", "Tab", "BackTab", " ", "PageUp", "PageDown", "ArrowUp", "ArrowDown", "Escape"];
      const key = keys.indexOf(event.key === "Tab" && event.shiftKey ? "BackTab" : event.key);
      const control = event.target.closest?.("[data-irui-id]");
      // Editable controls use browser editing and send their complete value.
      // Tab stays native, preserving DOM focus traversal without round trips.
      if (!control || (control.tagName === "BUTTON" && (key === 6 || key === 9)) || key < 0 || key === 7 || key === 8 || control.tagName === "INPUT" || control.tagName === "TEXTAREA") return;
      if (this.send({ tag: 4, id: control.dataset.iruiId, key })) event.preventDefault();
    });
  }

  send(event) {
    if (this.closed || this.awaitingSnapshot || this.ws?.readyState !== 1) return false;
    try { this.ws.send(encodeEvent(event)); return true; }
    catch (error) { this.onError(error); return false; }
  }

  sendInput(control) {
    const id = control?.getAttribute?.("data-irui-id");
    if (id == null || control.disabled) return;
    if (control.type === "checkbox") this.send({ tag: 2, id, checked: control.checked });
    else if (control.type === "range" || control.type === "number") {
      if (control.value !== "" && Number.isFinite(control.valueAsNumber)) this.send({ tag: 3, id, value: control.valueAsNumber });
    }
    else if (control.type === "password") {
      const passwordEdit = this.passwordEdit + 1n;
      if (this.send({ tag: 1, id, value: control.value, passwordEdit })) {
        this.passwordEdit = passwordEdit;
        this.pendingPasswords.set(id, passwordEdit);
      }
    }
    else if (control.tagName === "TEXTAREA" || (control.tagName === "INPUT" && control.type !== "file")) this.send({ tag: 1, id, value: control.value });
  }

  requestResync() {
    this.awaitingSnapshot = true;
    if (this.ws?.readyState === 1) this.ws.send(encodeResync(this.lastSeq));
  }

  applyWire(bytes) {
    const wire = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
    if (wire.length >= 4 && String.fromCharCode(...wire.subarray(0, 4)) === "IRUX") {
      this.onError(new Error(new TextDecoder().decode(wire.subarray(4)))); return;
    }
    const snapshot = wire.length >= 4 && String.fromCharCode(...wire.subarray(0, 4)) === "IRUS";
    const patch = decodePatch(snapshot ? wire.subarray(4) : wire);
    if (this.awaitingSnapshot && !snapshot) return;
    const next = applyPatch(this.nodes, patch, this.lastSeq, snapshot);
    const html = sceneHtml(next);
    if (patch.passwordAck != null) {
      for (const [id, edit] of this.pendingPasswords) {
        if (edit <= patch.passwordAck) this.pendingPasswords.delete(id);
      }
    }
    this.nodes = next;
    this.lastSeq = patch.seq ?? this.lastSeq;
    this.awaitingSnapshot = false;
    if (patch.viewport) {
      this.root.style.width = `${Math.max(0, patch.viewport[0])}px`;
      this.root.style.height = `${Math.max(0, patch.viewport[1])}px`;
    }
    this.applyHtml(html);
  }

  connect() {
    this.closed = false;
    if (this.reconnectTimer !== null) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    if (this.ws) {
      const prev = this.ws;
      this.ws = null;
      prev.close();
    }
    this.passwordEdit = 0n;
    this.pendingPasswords.clear();
    const ws = new WebSocket(this.url);
    ws.binaryType = "arraybuffer";
    this.ws = ws;

    ws.onopen = () => {
      this.backoffMs = this.initialBackoffMs;
      this.requestResync();
    };

    ws.onmessage = (ev) => {
      if (this.closed || this.ws !== ws) return;
      try {
        if (typeof ev.data === "string") this.applyHtml(ev.data);
        else this.applyWire(ev.data);
      } catch (error) { this.onError(error); this.requestResync(); }
    };

    ws.onclose = () => {
      if (this.closed || this.ws !== ws) return;
      const delay = this.backoffMs;
      this.backoffMs = Math.min(this.backoffMs * 2, this.maxBackoffMs);
      this.reconnectTimer = setTimeout(() => this.connect(), delay);
    };
  }

  close() {
    this.closed = true;
    this.pendingHtml = null;
    this.awaitingSnapshot = true;
    if (this.reconnectTimer !== null) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    if (this.ws) {
      this.ws.close();
      this.ws = null;
    }
  }

  applyHtml(html, committedInput = null) {
    if (this.composing) {
      this.pendingHtml = html;
      return;
    }
    // Snapshot focus, selection, and scroll positions keyed by data-irui-id.
    const active = document.activeElement;
    const focusId =
      active && this.root.contains(active) && active.getAttribute
        ? active.getAttribute("data-irui-id")
        : null;
    let selStart = null;
    let selEnd = null;
    let selDirection;
    if (active && typeof active.selectionStart === "number") {
      selStart = active.selectionStart;
      selEnd = active.selectionEnd;
      selDirection = active.selectionDirection ?? undefined;
    }
    const scrolls = new Map();
    for (const el of this.root.querySelectorAll("[data-irui-id]")) {
      if (el.scrollTop || el.scrollLeft) {
        scrolls.set(el.getAttribute("data-irui-id"), [el.scrollTop, el.scrollLeft]);
      }
    }

    const template = document.createElement("template");
    template.innerHTML = html;
    IruiLiveViewClient.sanitizeFragment(template.content);

    // An empty model is authoritative only after it has seen our latest edit.
    // Password values themselves never travel from the server.
    for (const input of this.root.querySelectorAll('input[type="password"][data-irui-id]')) {
      const replacement = Array.from(template.content.querySelectorAll('input[type="password"][data-irui-id]'))
        .find(next => next.getAttribute("data-irui-id") === input.getAttribute("data-irui-id"));
      if (replacement && (replacement.getAttribute("data-irui-password-empty") === "false" ||
          this.pendingPasswords.has(input.getAttribute("data-irui-id")))) replacement.value = input.value;
    }

    const escapeId = (val) =>
      typeof CSS !== "undefined" && typeof CSS.escape === "function"
        ? CSS.escape(val)
        : val.replace(/["\\]/g, "\\$&");

    const committedId = committedInput?.getAttribute?.("data-irui-id");
    if (committedId != null && typeof committedInput.value === "string") {
      const replacement = template.content.querySelector(`[data-irui-id="${escapeId(committedId)}"]`);
      if (replacement?.tagName === committedInput.tagName &&
          (replacement.tagName === "TEXTAREA" ||
           (replacement.tagName === "INPUT" && replacement.type === committedInput.type &&
            replacement.type !== "file"))) {
        replacement.value = committedInput.value;
      }
    }
    this.root.replaceChildren(template.content);

    for (const [id, [top, left]] of scrolls.entries()) {
      const el = this.root.querySelector(`[data-irui-id="${escapeId(id)}"]`);
      if (el) {
        el.scrollTop = top;
        el.scrollLeft = left;
      }
    }
    if (focusId !== null) {
      const el = this.root.querySelector(`[data-irui-id="${escapeId(focusId)}"]`);
      if (el) {
        el.focus({ preventScroll: true });
        if (selStart !== null && typeof el.setSelectionRange === "function") {
          try {
            el.setSelectionRange(selStart, selEnd ?? selStart, selDirection);
          } catch (_) {}
        }
      }
    }
  }

  static sanitizeFragment(fragment) {
    const blocked = new Set(["SCRIPT", "IFRAME", "OBJECT", "EMBED", "STYLE", "LINK", "META", "BASE"]);
    const urlAttrs = new Set(["href", "src", "action", "formaction", "xlink:href"]);
    const stack = [fragment];
    while (stack.length > 0) {
      const node = stack.pop();
      for (const child of Array.from(node.childNodes || [])) {
        if (child.nodeType !== 1) continue;
        if (blocked.has(child.tagName)) {
          child.remove();
          continue;
        }
        for (const attr of Array.from(child.attributes || [])) {
          const name = attr.name.toLowerCase();
          if (name.startsWith("on")) {
            child.removeAttribute(attr.name);
          } else if (
            urlAttrs.has(name) &&
            /^(javascript|vbscript|data):/i.test(
              attr.value.replace(/[\t\n\r]/g, "").replace(/^[\u0000-\u0020]+/, "")
            )
          ) {
            child.removeAttribute(attr.name);
          }
        }
        stack.push(child);
      }
    }
  }
}
