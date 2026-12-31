// IRUI LiveView browser incremental DOM patch applier (P2, P3, P5).
// Preserves active focus, text selection, scroll offsets, and IME composition
// while applying HTML snapshots or node-level updates over a reconnecting
// WebSocket transport. Zero external dependencies.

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
    });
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
    const ws = new WebSocket(this.url);
    ws.binaryType = "arraybuffer";
    this.ws = ws;

    ws.onopen = () => {
      this.backoffMs = this.initialBackoffMs;
    };

    ws.onmessage = (ev) => {
      if (!this.closed && this.ws === ws && typeof ev.data === "string") {
        this.applyHtml(ev.data);
      }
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
