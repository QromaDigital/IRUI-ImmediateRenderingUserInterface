// IRUI LiveView browser incremental DOM patch applier (P2, P3, P5).
// Preserves active focus, text selection, scroll offsets, and IME composition
// while applying HTML snapshots or node-level updates over a reconnecting
// WebSocket transport. Zero external dependencies.

import { decodePatch, applyPatch, sceneHtml, encodeEvent, encodeResync, encodePointer, encodeScenePointer, encodeWheel, encodeShortcut } from "./irui_wire.js";

// Read rendered text and text alternatives, excluding editable content.
const hiddenSelector = '[hidden],[aria-hidden="true"]';
const liveSourceSelector = '[data-irui-id][aria-live="polite"],[data-irui-id][aria-live="assertive"]';
const textBlockSelector = "address,article,aside,blockquote,div,dl,dt,dd,fieldset,figcaption,figure,footer,form,h1,h2,h3,h4,h5,h6,header,hr,li,main,nav,ol,p,pre,section,table,td,th,tr,ul";

function announcementText(element, liveSources) {
  if (element.matches(hiddenSelector)) return "";
  let text = "";
  if (!element.matches("input,textarea,select,[contenteditable]")) {
    for (const child of element.childNodes) {
      if (child.nodeType === 3) text += child.nodeValue;
      else if (child.nodeType === 1 && !liveSources.has(child)) {
        if (child.tagName === "BR") text += " ";
        else {
          const part = announcementText(child, liveSources);
          text += part && child.matches(textBlockSelector) ? ` ${part} ` : part;
        }
      }
    }
  }
  if (text.trim()) return text;
  const label = element.getAttribute("aria-label")?.trim() ||
    (element.tagName === "IMG" ? element.getAttribute("alt")?.trim() : "");
  return label ? ` ${label} ` : text;
}

function sceneKey(node) {
  if (node.nodeType !== 1) return null;
  for (const name of ["data-irui-id", "data-irui-image-wrapper-id", "data-irui-composite-id", "data-irui-canvas-id", "data-irui-image-id"]) {
    const id = node.getAttribute(name);
    if (id !== null) return `${name}=${id}`;
  }
  return null;
}

function reconcileChildren(parent, incoming, preserved = null) {
  const previous = Array.from(parent.childNodes).filter(node => node !== preserved);
  const keyed = new Map();
  const unkeyed = [];
  for (const node of previous) {
    const key = sceneKey(node);
    if (key === null) unkeyed.push(node);
    else keyed.set(key, node);
  }
  const retained = new Set();
  let unkeyedIndex = 0;
  const ordered = [];
  for (const next of Array.from(incoming.childNodes)) {
    const key = sceneKey(next);
    const match = key === null ? unkeyed[unkeyedIndex++] : keyed.get(key);
    let node = next;
    if (match && match.nodeType === next.nodeType && match.nodeName === next.nodeName &&
        (next.nodeName !== "INPUT" || match.type === next.type)) {
      node = match;
      retained.add(match);
      if (node.nodeType === 1) {
        for (const { name } of Array.from(node.attributes)) {
          if (!next.hasAttribute(name)) node.removeAttribute(name);
        }
        for (const { name, value } of next.attributes) {
          if (node.getAttribute(name) !== value) node.setAttribute(name, value);
        }
        // Moving the incoming text child can change the textarea's default value.
        const textareaValue = next.nodeName === "TEXTAREA" ? next.value : null;
        reconcileChildren(node, next);
        if (node.nodeName === "INPUT" && node.type !== "file") {
          if (node.value !== next.value) node.value = next.value;
          if (node.checked !== next.checked) node.checked = next.checked;
        }
        if (textareaValue !== null && node.value !== textareaValue) node.value = textareaValue;
      } else if (node.nodeValue !== next.nodeValue) {
        node.nodeValue = next.nodeValue;
      }
    }
    ordered.push(node);
  }
  for (const node of previous) {
    if (!retained.has(node)) node.remove();
  }
  let cursor = parent.firstChild;
  for (const node of ordered) {
    if (node !== cursor) parent.insertBefore(node, cursor);
    cursor = node.nextSibling;
  }
}

function setCanvasFocusOutline(control, focused) {
  const graphic = "[data-irui-canvas-id]";
  const directGraphic = `:scope > ${graphic}`;
  const canvas = control.matches(graphic) ? control :
    control.querySelector(directGraphic) ??
    (control.matches('input[type="range"],input[role="slider"],input[data-irui-raster-slider]')
      ? control.parentElement?.querySelector(directGraphic) : null);
  if (canvas) {
    canvas.style.outline = focused ? "2px solid currentColor" : "";
    canvas.style.outlineOffset = "-2px";
  }
}

let radioNamespace = 0;

export class IruiLiveViewClient {
  constructor(root, url, opts = {}) {
    this.root = root;
    this.radioNamespace = `irui-${++radioNamespace}`;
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
    this.numberDrafts = new Map();
    this.replacingControls = false;
    this.liveRegions = new Map();
    this.liveRegionHost = null;
    this.sceneDom = false;
    this.modalStack = [];
    this.modalScopes = [];
    this.paintedCanvases = new WeakMap();
    this.lastSeq = null;
    this.awaitingSnapshot = true;
    this.onError = opts.onError ?? (error => console.error("IRUI LiveView:", error.message));

    this.root.addEventListener("compositionstart", () => {
      this.composing = true;
    });
    this.root.addEventListener("compositionend", (event) => {
      this.composing = false;
      if (!this.closed && this.pendingHtml !== null) {
        const { html, scene } = this.pendingHtml;
        this.pendingHtml = null;
        this.applyHtml(html, event.target, scene);
      }
      this.sendInput(event.target);
    });
    this.canvasPointer = null;
    const pointer = event => {
      const active = this.canvasPointer;
      const start = !active && event.type === "pointerdown" && event.button === 0;
      if (active ? active.pointerId !== event.pointerId : !start) return;
      if (active?.id === null || (!active && opts.captureScenePointer &&
          !event.target.closest?.("button,input,select,textarea,a,[contenteditable],[data-irui-canvas-id]"))) {
        this.scenePointer(event, active);
        return;
      }
      const canvas = active
        ? Array.from(this.root.querySelectorAll("[data-irui-canvas-id]")).find(canvas => canvas.dataset.iruiCanvasId === this.canvasPointer.id)
        : event.target.closest?.("[data-irui-canvas-id]");
      const down = start || (event.type !== "pointerup" && event.type !== "pointercancel" && (event.buttons & 1) !== 0);
      if (!down && active) this.clearCanvasPointer();
      if (!canvas || !this.root.contains(canvas) || this.awaitingSnapshot || this.ws?.readyState !== WebSocket.OPEN) return;
      const id = canvas.dataset.iruiCanvasId, node = this.nodes.get(id);
      if (!node || node.control?.flags & 1) return;
      const rect = canvas.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) return;
      const x = Math.max(0, Math.min(node.rect[2], (event.clientX - rect.left) / rect.width * node.rect[2]));
      const y = Math.max(0, Math.min(node.rect[3], (event.clientY - rect.top) / rect.height * node.rect[3]));
      try { this.ws.send(encodePointer(id, x, y, down, start)); }
      catch (error) { this.onError(error); }
      if (start) {
        this.canvasPointer = { id, pointerId: event.pointerId };
        this.root.setPointerCapture?.(event.pointerId);
        canvas.parentElement.querySelector("input")?.focus();
      }
      event.preventDefault();
    };
    for (const event of ["pointerdown", "pointermove", "pointerup", "pointercancel"]) this.root.addEventListener(event, pointer);
    this.root.addEventListener("lostpointercapture", event => {
      const active = this.canvasPointer;
      if (active?.id === null && active.pointerId === event.pointerId) this.scenePointer(event, active);
    });
    this.root.addEventListener("click", event => {
      // Passive content in a composite shares its activation target. Stop at a
      // nested control so its click never falls through to the outer activator.
      const target = event.target.closest?.(
        "button,input,textarea,select,a[href],[role=button],[tabindex],[contenteditable],[data-irui-canvas-id],[data-irui-composite]",
      );
      const control = target?.hasAttribute("data-irui-composite")
        ? target.querySelector(":scope > button[data-irui-id]")
        : target?.matches("button[data-irui-id],[role=button][data-irui-id],input[type=radio][data-irui-id]") ? target : null;
      if (control && this.root.contains(control) && !control.disabled &&
          control.getAttribute("aria-disabled") !== "true" &&
          (control.tagName === "BUTTON" || control.type === "radio" || event.detail === 0)) {
        // The model owns radio selection, including activations it declines.
        if (control.type === "radio") {
          event.preventDefault();
          control.focus({ preventScroll: true });
        }
        this.send({ tag: 0, id: control.dataset.iruiId });
      }
    });
    this.root.addEventListener("input", event => {
      if (!this.composing && !event.isComposing) this.sendInput(event.target);
    });
    const commitNumber = ({ target }) => {
      if (this.replacingControls || target.type !== "number") return;
      const id = target.getAttribute("data-irui-id");
      if (!this.numberDrafts.delete(id)) return;
      if (target.disabled || target.value === "" || !Number.isFinite(target.valueAsNumber) ||
          !this.send({ tag: 3, id, value: target.valueAsNumber })) {
        target.value = target.defaultValue;
      }
    };
    this.root.addEventListener("change", commitNumber);
    // A patch can replace a focused editor, resetting native change tracking.
    this.root.addEventListener("focusout", commitNumber);
    for (const name of ["focusin", "focusout"]) this.root.addEventListener(name, event => {
      setCanvasFocusOutline(event.target, name === "focusin");
    });
    if (opts.captureWheel) this.root.addEventListener("wheel", event => {
      if (event.defaultPrevented || event.ctrlKey || event.metaKey || this.canvasPointer ||
          event.target.closest?.("input,textarea,select") || !this.viewport) return;
      const [width, height] = this.viewport;
      const rect = this.root.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) return;
      // CSS can resize the root without resizing its absolutely positioned children.
      const pixelX = this.root.offsetWidth / rect.width;
      const pixelY = this.root.offsetHeight / rect.height;
      if (pixelX <= 0 || pixelY <= 0) return;
      const x = (event.clientX - rect.left) * pixelX - this.root.clientLeft + this.root.scrollLeft;
      const y = (event.clientY - rect.top) * pixelY - this.root.clientTop + this.root.scrollTop;
      const linePixels = 28;
      const scaleX = event.deltaMode === 2 ? width : event.deltaMode === 1 ? linePixels : pixelX;
      const scaleY = event.deltaMode === 2 ? height : event.deltaMode === 1 ? linePixels : pixelY;
      if (x >= 0 && x <= width && y >= 0 && y <= height &&
          this.sendFrame(() => encodeWheel(x, y, event.deltaX * scaleX, event.deltaY * scaleY))) {
        event.preventDefault();
      }
    }, { passive: false });
    this.shortcutScope = opts.shortcutScope ?? root;
    this.onShortcut = event => {
      if (this.composing || event.isComposing || event.defaultPrevented) return;
      const editor = event.target.closest?.("input,textarea,select,[contenteditable]");
      if ((!editor || opts.captureShortcutsInEditors) && !event.getModifierState?.("AltGraph") && opts.captureShortcut?.(event)) {
        const frame = encodeShortcut(event);
        if (frame && this.sendFrame(() => frame)) {
          event.preventDefault();
          return;
        }
      }
    };
    this.shortcutScope.addEventListener("keydown", this.onShortcut, this.shortcutScope !== root);
    root.addEventListener("keydown", event => {
      if (this.composing || event.isComposing || event.defaultPrevented ||
          event.ctrlKey || event.metaKey || event.altKey) return;
      if (event.key === "Tab" && this.modalScopes.length) {
        event.preventDefault();
        this.tabInModal(event.target, event.shiftKey);
        return;
      }
      const radio = event.target.closest?.('input[type="radio"][data-irui-id]');
      if (radio && event.key === " ") {
        event.preventDefault();
        return;
      }
      const arrows = ["ArrowLeft", "ArrowUp", "ArrowRight", "ArrowDown"];
      const arrow = arrows.indexOf(event.key);
      const tab = event.target.closest?.('[role="tab"]');
      const tabList = tab?.parentElement?.closest('[role="tablist"]');
      if (tabList && (arrow >= 0 || event.key === "Home" || event.key === "End")) {
        const tabs = Array.from(tabList.querySelectorAll('[role="tab"]:not([disabled])'))
          .filter(item => item.closest('[role="tablist"]') === tabList);
        const index = tabs.indexOf(tab);
        if (index >= 0) {
          event.preventDefault();
          const next = event.key === "Home" ? tabs[0] : event.key === "End" ? tabs.at(-1)
            : tabs[(index + (arrow < 2 ? -1 : 1) + tabs.length) % tabs.length];
          next.focus({ preventScroll: true });
          next.click();
        }
        return;
      }
      if (radio?.name && arrow >= 0) {
        const direction = arrow < 2 ? -1 : 1;
        // WebKit can skip moving focus when the radio's click is canceled.
        // Move focus explicitly while the model remains in charge of selection.
        const group = Array.from(this.root.querySelectorAll('input[type="radio"][data-irui-id]'))
          .filter(item => item.name === radio.name && item.form === radio.form && !item.disabled);
        const index = group.indexOf(radio);
        if (index >= 0) {
          event.preventDefault();
          const next = group[(index + direction + group.length) % group.length];
          next.click();
        }
        return;
      }
      const keys = ["ArrowLeft", "ArrowRight", "Home", "End", "Delete", "Backspace", "Enter", "Tab", "BackTab", " ", "PageUp", "PageDown", "ArrowUp", "ArrowDown", "Escape"];
      const key = keys.indexOf(event.key === "Tab" && event.shiftKey ? "BackTab" : event.key);
      const control = event.target.closest?.("[data-irui-id]");
      // Editable controls use browser editing and send their complete value.
      // Outside a modal, Tab uses native focus traversal without round trips.
      if (!control || (control.tagName === "BUTTON" && (key === 6 || key === 9)) || key < 0 || key === 7 || key === 8 || control.tagName === "INPUT" || control.tagName === "TEXTAREA") return;
      if (!event.target.closest?.("input,textarea,select,[contenteditable]") &&
          (event.key === "Enter" || event.key === " ") && control.getAttribute("role") === "button") {
        // Native buttons generate a click themselves; rasterized buttons don't.
        event.preventDefault();
        if (!event.repeat && control.getAttribute("aria-disabled") !== "true") {
          this.send({ tag: 0, id: control.dataset.iruiId });
        }
        return;
      }
      if (this.send({ tag: 4, id: control.dataset.iruiId, key })) event.preventDefault();
    });
    root.addEventListener("keyup", event => {
      if (this.composing || event.isComposing || event.defaultPrevented || event.key !== " " ||
          event.ctrlKey || event.metaKey || event.altKey) return;
      const radio = event.target.closest?.('input[type="radio"][data-irui-id]');
      if (!radio || radio.disabled) return;
      event.preventDefault();
      radio.click();
    });
  }

  tabInModal(active, reverse) {
    const [modal] = this.modalScopes;
    const candidates = Array.from(this.root.querySelectorAll(
      'button,input,select,textarea,a[href],[tabindex],[contenteditable]:not([contenteditable="false"])'
    )).filter(el => (el.tabIndex >= 0 || (el.isContentEditable && !el.hasAttribute("tabindex"))) &&
      this.modalScopes.some(scope => scope.contains(el)) &&
      !el.matches(':disabled,input[type="hidden"],[aria-disabled="true"]') &&
      !el.closest('[inert],[hidden]') && el.getClientRects().length &&
      getComputedStyle(el).visibility === "visible");
    // Use one stop per radio group, preferring its checked member.
    const stops = candidates.filter(el => {
      if (!el.matches('input[type="radio"]') || !el.name) return true;
      const group = candidates.filter(other => other.matches('input[type="radio"]') &&
        el.name === other.name && el.form === other.form);
      return el === (group.find(other => other.checked) ?? group[0]);
    });
    const order = el => el.tabIndex > 0 ? el.tabIndex : Number.MAX_SAFE_INTEGER;
    stops.sort((a, b) => order(a) - order(b));
    let index = stops.indexOf(active);
    if (index < 0) index = stops.findIndex(el => el.contains(active));
    const next = index < 0 ? (reverse ? stops.at(-1) : stops[0])
      : stops[(index + (reverse ? -1 : 1) + stops.length) % stops.length];
    (next ?? modal).focus();
  }

  scenePointer(event, active) {
    if (!this.viewport || (active && active.pointerId !== event.pointerId)) return;
    const down = !active || (event.type === "pointermove" && (event.buttons & 1) !== 0);
    const rect = this.root.getBoundingClientRect();
    if (!active && (rect.width <= 0 || rect.height <= 0)) return;
    const [width, height] = this.viewport;
    let x = active?.x, y = active?.y;
    if (rect.width > 0 && rect.height > 0 && event.type !== "lostpointercapture") {
      x = (event.clientX - rect.left) * this.root.offsetWidth / rect.width - this.root.clientLeft + this.root.scrollLeft;
      y = (event.clientY - rect.top) * this.root.offsetHeight / rect.height - this.root.clientTop + this.root.scrollTop;
    }
    if (!active && (x < 0 || y < 0 || x > width || y > height)) return;
    x = Math.max(0, Math.min(width, x));
    y = Math.max(0, Math.min(height, y));
    if (!active && !this.closed && !this.awaitingSnapshot && this.ws?.readyState === 1) {
      // Capturing the press cancels native focus changes. Commit any draft first.
      const focused = this.root.getRootNode().activeElement;
      if (focused && this.root.contains(focused)) focused.blur?.();
    }
    if (!down) this.clearCanvasPointer();
    if (!this.sendFrame(() => encodeScenePointer(x, y, down, !active))) return;
    if (down) {
      this.canvasPointer = { id: null, pointerId: event.pointerId, x, y };
      if (!active) this.root.setPointerCapture?.(event.pointerId);
    }
    event.preventDefault();
  }

  send(event) {
    return this.sendFrame(() => encodeEvent(event));
  }

  sendFrame(encode) {
    if (this.closed || this.awaitingSnapshot || this.ws?.readyState !== 1) return false;
    try { this.ws.send(encode()); return true; }
    catch (error) { this.onError(error); return false; }
  }

  sendInput(control) {
    const id = control?.getAttribute?.("data-irui-id");
    if (id == null || control.disabled || control.type === "radio") return;
    if (control.type === "checkbox") this.send({ tag: 2, id, checked: control.checked });
    else if (control.type === "number") this.numberDrafts.set(id, control.value);
    else if (control.type === "range") {
      if (control.value !== "" && Number.isFinite(control.valueAsNumber)) this.send({ tag: 3, id, value: control.valueAsNumber });
    }
    else if (control.type === "password") {
      this.pendingPasswords.set(id, { value: control.value, edit: null });
      this.flushPassword(id);
    } else if (control.tagName === "TEXTAREA" || (control.tagName === "INPUT" && control.type !== "file")) this.send({ tag: 1, id, value: control.value });
  }

  flushPassword(id) {
    const pending = this.pendingPasswords.get(id);
    if (pending?.edit !== null) return;
    const passwordEdit = this.passwordEdit + 1n;
    if (this.send({ tag: 1, id, value: pending.value, passwordEdit })) {
      this.passwordEdit = passwordEdit;
      pending.edit = passwordEdit;
    }
  }

  requestResync() {
    this.clearCanvasPointer();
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
    const html = sceneHtml(next, this.radioNamespace);
    for (const [id, pending] of this.pendingPasswords) {
      if (pending.edit !== null && patch.passwordAck != null && pending.edit <= patch.passwordAck) {
        this.pendingPasswords.delete(id);
      } else if (snapshot) {
        pending.edit = null;
      }
    }
    this.nodes = next;
    this.lastSeq = patch.seq ?? this.lastSeq;
    this.awaitingSnapshot = false;
    if (patch.viewport) {
      this.viewport = patch.viewport;
      this.root.style.width = `${Math.max(0, patch.viewport[0])}px`;
      this.root.style.height = `${Math.max(0, patch.viewport[1])}px`;
    }
    this.applyHtml(html, null, true);
  }

  connect() {
    if (this.closed && this.shortcutScope !== this.root) {
      this.shortcutScope.addEventListener("keydown", this.onShortcut, true);
    }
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
    this.clearCanvasPointer();
    this.passwordEdit = 0n;
    for (const pending of this.pendingPasswords.values()) pending.edit = null;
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
      this.clearCanvasPointer();
      const delay = this.backoffMs;
      this.backoffMs = Math.min(this.backoffMs * 2, this.maxBackoffMs);
      this.reconnectTimer = setTimeout(() => this.connect(), delay);
    };
  }

  close() {
    this.closed = true;
    if (this.shortcutScope !== this.root) {
      this.shortcutScope.removeEventListener("keydown", this.onShortcut, true);
    }
    this.clearCanvasPointer();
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

  applyHtml(html, committedInput = null, scene = false) {
    if (this.composing) {
      this.pendingHtml = { html, scene };
      return;
    }
    // Snapshot focus, selection, and scroll positions keyed by data-irui-id.
    const active = document.activeElement;
    let focusId =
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

    const escapeId = (val) =>
      typeof CSS !== "undefined" && typeof CSS.escape === "function"
        ? CSS.escape(val)
        : val.replace(/["\\]/g, "\\$&");

    const replacementFor = id => template.content.querySelector(`input[data-irui-id="${escapeId(id)}"]`);
    for (const input of this.root.querySelectorAll('input[type="password"][data-irui-id]')) {
      const replacement = replacementFor(input.dataset.iruiId);
      if (replacement?.type === "password" && !replacement.disabled &&
          replacement.getAttribute("data-irui-password-empty") === "false") replacement.value = input.value;
    }
    for (const [id, pending] of this.pendingPasswords) {
      const replacement = replacementFor(id);
      if (replacement?.type === "password" && !replacement.disabled) replacement.value = pending.value;
      else this.pendingPasswords.delete(id);
    }
    for (const [id, value] of this.numberDrafts) {
      const replacement = replacementFor(id);
      if (replacement?.type === "number" && !replacement.disabled) replacement.value = value;
      else this.numberDrafts.delete(id);
    }

    const committedId = committedInput?.getAttribute?.("data-irui-id");
    if (committedId != null && typeof committedInput.value === "string") {
      const replacement = template.content.querySelector(`[data-irui-id="${escapeId(committedId)}"]`);
      if (replacement?.tagName === committedInput.tagName && !replacement.disabled &&
          (replacement.tagName === "TEXTAREA" ||
           (replacement.tagName === "INPUT" && replacement.type === committedInput.type &&
            replacement.type !== "file"))) {
        replacement.value = committedInput.value;
      }
    }
    if (this.canvasPointer && this.canvasPointer.id !== null) {
      const node = this.nodes.get(this.canvasPointer.id);
      if (!node?.image || (node.control?.flags & 1)) this.clearCanvasPointer();
    }
    this.replacingControls = true;
    try {
      this.updateLiveRegions(template.content);
      if (scene && this.sceneDom) {
        reconcileChildren(this.root, template.content, this.liveRegionHost);
      } else if (this.liveRegionHost) {
        // Keep the announcement nodes connected while replacing the visible scene.
        for (const child of Array.from(this.root.childNodes)) {
          if (child !== this.liveRegionHost) child.remove();
        }
        this.root.insertBefore(template.content, this.liveRegionHost);
      } else {
        this.root.replaceChildren(template.content);
      }
      this.sceneDom = scene;
    }
    finally { this.replacingControls = false; }
    for (const canvas of this.root.querySelectorAll("canvas[data-irui-canvas-id],canvas[data-irui-image-id]")) {
      const image = this.nodes.get(canvas.dataset.iruiCanvasId ?? canvas.dataset.iruiImageId)?.image;
      if (image && this.paintedCanvases.get(canvas) !== image) {
        canvas.getContext("2d").putImageData(new ImageData(new Uint8ClampedArray(image.rgba), image.width, image.height), 0, 0);
        this.paintedCanvases.set(canvas, image);
      }
    }
    for (const id of this.pendingPasswords.keys()) this.flushPassword(id);

    for (const [id, [top, left]] of scrolls.entries()) {
      const el = this.root.querySelector(`[data-irui-id="${escapeId(id)}"]`);
      if (el) {
        el.scrollTop = top;
        el.scrollLeft = left;
      }
    }
    const modal = Array.from(this.root.querySelectorAll('[role="dialog"][aria-modal="true"][data-irui-id]')).at(-1);
    const modalId = modal?.dataset.iruiId;
    const stack = this.modalStack;
    if (modalId !== stack.at(-1)?.id) {
      if (!modal) {
        focusId = stack[0].opener;
        stack.length = 0;
        selStart = null;
      } else {
        const previous = stack.findIndex(entry => entry.id === modalId);
        if (previous === -1) {
          stack.push({ id: modalId, opener: focusId });
        } else {
          // The child immediately above the returning modal saved its opener.
          focusId = stack[previous + 1].opener;
          stack.length = previous + 1;
          selStart = null;
        }
      }
    }
    this.modalScopes = [];
    let inScope = () => true;
    if (modal) {
      modal.tabIndex = -1;
      const scopes = this.modalScopes = [modal, ...this.root.querySelectorAll(
        `[data-irui-modal-owner="${escapeId(modalId)}"]`)];
      inScope = el => scopes.some(scope => scope.contains(el));
      const branches = new Set();
      for (const scope of scopes) {
        for (let branch = scope; branch !== this.root; branch = branch.parentElement) {
          branches.add(branch);
        }
      }
      for (const branch of branches) {
        for (const sibling of branch.parentElement.children) {
          if (!branches.has(sibling) && sibling !== this.liveRegionHost && !inScope(sibling)) {
            sibling.inert = true;
          }
        }
      }
    }
    if (focusId !== null) {
      const el = this.root.querySelector(`[data-irui-id="${escapeId(focusId)}"]`);
      if (el && inScope(el)) {
        el.focus({ preventScroll: true });
        // Reconciliation restores the scene style even if focus never moved.
        if (document.activeElement === el) setCanvasFocusOutline(el, true);
        if (selStart !== null && typeof el.setSelectionRange === "function") {
          try {
            el.setSelectionRange(selStart, selEnd ?? selStart, selDirection);
          } catch (_) {}
        }
      }
    }
    if (modal && !inScope(document.activeElement)) {
      const initial = modal.querySelector('button:not([disabled]), input:not([disabled]), textarea:not([disabled]), [tabindex="0"]:not([disabled])');
      initial?.focus({ preventScroll: true });
      if (!inScope(document.activeElement)) modal.focus({ preventScroll: true });
    }
  }

  updateLiveRegions(fragment) {
    const active = new Set();
    const added = [];
    // Snapshot the sources before setting aria-live to off on the visible nodes.
    const liveSources = new Set(Array.from(fragment.querySelectorAll(liveSourceSelector))
      .filter(source => !source.closest(hiddenSelector)));
    for (const source of liveSources) {
      const id = source.dataset.iruiId;
      const politeness = source.getAttribute("aria-live");
      source.setAttribute("aria-live", "off");
      active.add(id);
      if (!this.liveRegionHost) {
        this.liveRegionHost = this.root.ownerDocument.createElement("div");
        this.liveRegionHost.style.cssText = "position:absolute;width:1px;height:1px;overflow:hidden;clip-path:inset(50%)";
        this.root.append(this.liveRegionHost);
      }
      let entry = this.liveRegions.get(id);
      if (!entry) {
        const region = this.root.ownerDocument.createElement("div");
        region.setAttribute("aria-live", politeness);
        region.setAttribute("aria-atomic", "true");
        this.liveRegionHost.append(region);
        entry = { region, ready: false, text: "" };
        this.liveRegions.set(id, entry);
        added.push([id, entry]);
      } else if (entry.region.getAttribute("aria-live") !== politeness) {
        entry.region.setAttribute("aria-live", politeness);
      }
      entry.text = announcementText(source, liveSources).replace(/[ \t\r\n\f]+/g, " ").trim();
      if (entry.ready && entry.region.textContent !== entry.text) entry.region.textContent = entry.text;
    }
    for (const [id, entry] of this.liveRegions) {
      if (!active.has(id)) {
        entry.region.remove();
        this.liveRegions.delete(id);
      }
    }
    if (added.length) {
      // Give the browser a render opportunity with empty regions before
      // publishing text. Multiple patches before then use the latest text.
      requestAnimationFrame(() => requestAnimationFrame(() => {
        for (const [id, entry] of added) {
          if (this.liveRegions.get(id) !== entry) continue;
          entry.ready = true;
          if (entry.text) entry.region.textContent = entry.text;
        }
      }));
    }
  }

  clearCanvasPointer() {
    const active = this.canvasPointer;
    this.canvasPointer = null;
    if (active && this.root.hasPointerCapture?.(active.pointerId)) {
      this.root.releasePointerCapture(active.pointerId);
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
            !(name === "src" && child.tagName === "IMG" && attr.value.length <= 2 * 1024 * 1024 && /^data:image\/bmp;base64,Qk[A-Za-z0-9+/]*={0,2}$/.test(attr.value)) &&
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
