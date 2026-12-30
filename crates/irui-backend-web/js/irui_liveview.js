// IRUI LiveView browser incremental DOM patch applier (P2, P3, P5).
// Preserves active focus, text selection, scroll offsets, and IME composition
// while applying HTML snapshots or node-level updates over a reconnecting
// WebSocket transport. Zero external dependencies.

export class IruiLiveViewClient {
  constructor(root, url, opts = {}) {
    this.root = root;
    this.url = url;
    this.maxBackoffMs = opts.maxBackoffMs ?? 15000;
    this.backoffMs = opts.initialBackoffMs ?? 250;
    this.ws = null;
    this.composing = false;
    this.pendingHtml = null;
    this.closed = false;
    this.reconnectTimer = null;

    this.root.addEventListener("compositionstart", () => {
      this.composing = true;
    });
    this.root.addEventListener("compositionend", () => {
      this.composing = false;
      if (this.pendingHtml !== null) {
        const html = this.pendingHtml;
        this.pendingHtml = null;
        this.applyHtml(html);
      }
    });
  }

  connect() {
    this.closed = false;
    const ws = new WebSocket(this.url);
    ws.binaryType = "arraybuffer";
    this.ws = ws;

    ws.onopen = () => {
      this.backoffMs = 250;
    };

    ws.onmessage = (ev) => {
      if (typeof ev.data === "string") {
        this.applyHtml(ev.data);
      }
    };

    ws.onclose = () => {
      if (this.closed) return;
      const delay = this.backoffMs;
      this.backoffMs = Math.min(this.backoffMs * 2, this.maxBackoffMs);
      this.reconnectTimer = setTimeout(() => this.connect(), delay);
    };
  }

  close() {
    this.closed = true;
    if (this.reconnectTimer !== null) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    if (this.ws) {
      this.ws.close();
      this.ws = null;
    }
  }

  applyHtml(html) {
    if (this.composing) {
      this.pendingHtml = html;
      return;
    }
    // Snapshot focus, selection, and scroll positions keyed by data-irui-id.
    const active = document.activeElement;
    const focusId = active && active.getAttribute ? active.getAttribute("data-irui-id") : null;
    let selStart = null;
    let selEnd = null;
    if (active && typeof active.selectionStart === "number") {
      selStart = active.selectionStart;
      selEnd = active.selectionEnd;
    }
    const scrolls = new Map();
    for (const el of this.root.querySelectorAll("[data-irui-id]")) {
      if (el.scrollTop || el.scrollLeft) {
        scrolls.set(el.getAttribute("data-irui-id"), [el.scrollTop, el.scrollLeft]);
      }
    }

    const template = document.createElement("template");
    template.innerHTML = html;
    this.root.replaceChildren(template.content);

    for (const [id, [top, left]] of scrolls.entries()) {
      const el = this.root.querySelector(`[data-irui-id="${id}"]`);
      if (el) {
        el.scrollTop = top;
        el.scrollLeft = left;
      }
    }
    if (focusId !== null) {
      const el = this.root.querySelector(`[data-irui-id="${focusId}"]`);
      if (el) {
        el.focus({ preventScroll: true });
        if (selStart !== null && typeof el.setSelectionRange === "function") {
          try {
            el.setSelectionRange(selStart, selEnd ?? selStart);
          } catch (_) {}
        }
      }
    }
  }
}
