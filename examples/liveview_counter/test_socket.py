"""Real-browser transport regression: python -m unittest -v test_socket.

Requires Playwright and the selected IRUI_BROWSER engine (default Chromium).
The codec/session Rust tests
remain independent of a browser installation.
"""
import http.client
import os
import queue
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import unittest
from urllib.parse import urlsplit
from playwright.sync_api import sync_playwright, expect


class SocketBrowserTest(unittest.TestCase):
    def launch_browser(self, playwright):
        engine = os.environ.get("IRUI_BROWSER", "chromium")
        self.assertIn(engine, ("chromium", "firefox", "webkit"))
        return getattr(playwright, engine).launch(headless=True)

    def test_modal_background_is_inert_and_focus_is_restored(self):
        with sync_playwright() as playwright, self.launch_browser(playwright) as browser:
            page = self.client_page(browser)
            page.evaluate("""async () => {
                const { IruiLiveViewClient } = await import("/irui_liveview.js");
                const root = document.querySelector("#app");
                const client = new IruiLiveViewClient(root, "");
                const opener = '<button data-irui-id="1">Open</button>';
                client.applyHtml(opener, null, true);
                root.querySelector("button").focus();
                client.applyHtml(opener + '<div data-irui-id="2" role="dialog" aria-modal="true" aria-label="Confirm"><button data-irui-id="3">Done</button></div>', null, true);
                window.closeTestModal = () => client.applyHtml(opener, null, true);
            }""")
            expect(page.get_by_role("button", name="Done")).to_be_focused()
            self.assertTrue(page.locator('[data-irui-id="1"]').evaluate("el => el.inert"))
            page.evaluate("window.closeTestModal()")
            expect(page.get_by_role("button", name="Open")).to_be_focused()

    def test_nested_modal_restores_each_opener(self):
        with sync_playwright() as playwright, self.launch_browser(playwright) as browser:
            for scene in (False, True):
                with self.subTest(scene=scene):
                    page = self.client_page(browser)
                    page.evaluate("""async scene => {
                        const { IruiLiveViewClient } = await import("/irui_liveview.js");
                        const root = document.querySelector("#app");
                        const client = new IruiLiveViewClient(root, "");
                        window.showModalLevel = level => {
                            const background = '<button data-irui-id="1">Open outer</button>';
                            const outer = `<div data-irui-id="2" role="dialog" ${level === 1 ? 'aria-modal="true"' : ''}>
                                <button data-irui-id="3">First outer control</button>
                                <button data-irui-id="4">Open inner</button>
                            </div>`;
                            const inner = '<div data-irui-id="5" role="dialog" aria-modal="true"><button data-irui-id="6">Close inner</button></div>';
                            client.applyHtml(background + (level > 0 ? outer : "") + (level === 2 ? inner : ""), null, scene);
                        };
                        window.showModalLevel(0);
                    }""", scene)
                    opener = page.locator('[data-irui-id="1"]')
                    inner_opener = page.locator('[data-irui-id="4"]')
                    opener.focus()
                    page.evaluate("window.showModalLevel(1)")
                    expect(page.locator('[data-irui-id="3"]')).to_be_focused()
                    inner_opener.focus()
                    page.evaluate("window.showModalLevel(2)")
                    expect(page.locator('[data-irui-id="6"]')).to_be_focused()
                    page.evaluate("window.showModalLevel(1)")
                    expect(inner_opener).to_be_focused()
                    page.evaluate("window.showModalLevel(0)")
                    expect(opener).to_be_focused()
                    page.close()

    def test_modal_tab_cycles_through_owned_popup_and_excludes_host(self):
        with sync_playwright() as playwright, self.launch_browser(playwright) as browser:
            page = self.client_page(browser)
            page.evaluate("""async () => {
                const { IruiLiveViewClient } = await import("/irui_liveview.js");
                const root = document.querySelector("#app");
                root.insertAdjacentHTML("beforebegin", '<button id="before">Before</button>');
                root.insertAdjacentHTML("afterend", '<button id="after">After</button>');
                const client = new IruiLiveViewClient(root, "");
                const opener = '<button data-irui-id="1">Open</button>';
                window.showModal = open => client.applyHtml(opener + (open ? `
                    <div data-irui-id="2" role="dialog" aria-modal="true">
                        <button data-irui-id="3">First</button>
                        <button data-irui-id="4" disabled>Disabled</button>
                    </div>
                    <div data-irui-modal-owner="2"><button data-irui-id="5">Option</button></div>
                    <div data-irui-modal-owner="99"><button data-irui-id="6">Other</button></div>
                ` : ""));
                window.showModal(false);
                root.querySelector("button").focus();
                window.showModal(true);
            }""")
            first = page.locator('[data-irui-id="3"]')
            option = page.locator('[data-irui-id="5"]')
            expect(first).to_be_focused()
            for key, target in (("Tab", option), ("Tab", first), ("Shift+Tab", option), ("Shift+Tab", first)):
                page.keyboard.press(key)
                expect(target).to_be_focused()
            page.evaluate("window.showModal(false)")
            page.keyboard.press("Tab")
            expect(page.locator("#after")).to_be_focused()

    def test_modal_popup_and_editor_survive_html_replacement(self):
        with sync_playwright() as playwright, self.launch_browser(playwright) as browser:
            page = self.client_page(browser)
            page.evaluate("""async () => {
                const { IruiLiveViewClient } = await import("/irui_liveview.js");
                const root = document.querySelector("#app");
                const client = new IruiLiveViewClient(root, "");
                const scene = `
                    <button data-irui-id="1">Background</button>
                    <div data-irui-id="2" role="dialog" aria-modal="true">
                        <button data-irui-id="3">First</button>
                        <input data-irui-id="4" value="abcdef">
                    </div>
                    <div data-irui-modal-owner="2"><button data-irui-id="5">Pick</button></div>
                    <div data-irui-modal-owner="99"><button data-irui-id="6">Other</button></div>
                `;
                window.replaceModal = () => client.applyHtml(scene);
                window.replaceModal();
            }""")
            editor = page.locator('[data-irui-id="4"]')
            editor.focus()
            editor.evaluate("el => el.setSelectionRange(2, 4, 'backward')")
            page.evaluate("window.replaceModal()")
            expect(editor).to_be_focused()
            self.assertEqual(editor.evaluate("el => [el.selectionStart, el.selectionEnd, el.selectionDirection]"),
                             [2, 4, "backward"])
            popup = page.locator('[data-irui-id="5"]')
            popup.click()
            page.evaluate("window.replaceModal()")
            expect(popup).to_be_focused()
            for identifier in ("1", "6"):
                self.assertTrue(page.locator(f'[data-irui-id="{identifier}"]').evaluate(
                    'el => Boolean(el.closest("[inert]"))'))

    @staticmethod
    def client_page(browser):
        client_js = Path(__file__).resolve().parents[2] / "crates/irui-backend-web/js"
        page = browser.new_page()
        page.route("http://irui.test/", lambda route: route.fulfill(
            body='<main id="app"></main>', content_type="text/html"))
        for module in ("irui_liveview.js", "irui_wire.js"):
            page.route(f"http://irui.test/{module}", lambda route, _request, name=module: route.fulfill(
                path=client_js / name, content_type="text/javascript"))
        page.goto("http://irui.test/")
        return page

    def test_live_regions_survive_scene_replacement(self):
        with sync_playwright() as playwright:
            browser = self.launch_browser(playwright)
            page = self.client_page(browser)
            self.assertEqual(page.evaluate("""async () => {
                const { IruiLiveViewClient } = await import("/irui_liveview.js");
                const root = document.querySelector("#app");
                const client = new IruiLiveViewClient(root, "");
                const scene = (status, label, editorValue) => `
                    <div data-irui-id="1" aria-live="assertive" aria-label="Status">
                        <div><span>Re</span><span>ady</span></div><div>Now</div>
                        <canvas aria-label="${status}"></canvas>
                        <img data-irui-id="2" aria-live="polite" aria-label="${label}">
                        <input type="password" value="${editorValue}">
                        <textarea>${editorValue}</textarea>
                    </div>
                `;
                const asserts = [];
                client.applyHtml(scene("Starting", "Waiting", "first draft"));
                const polite = root.querySelector('[aria-live="polite"]');
                const assertive = root.querySelector('[aria-live="assertive"]');
                asserts.push(polite.textContent === "" && assertive.textContent === "");
                await new Promise(resolve => requestAnimationFrame(
                    () => requestAnimationFrame(resolve)));
                asserts.push(assertive.textContent === "Ready Now Starting" && polite.textContent === "Waiting");
                const text = assertive.firstChild;
                client.applyHtml(scene("Starting", "Ready", "second draft"));
                asserts.push(assertive.firstChild === text && polite.textContent === "Ready");
                client.applyHtml(scene("Finished", "Ready", "second draft"));
                asserts.push(root.querySelector('[aria-live="polite"]') === polite &&
                    root.querySelector('[aria-live="assertive"]') === assertive &&
                    assertive.textContent === "Ready Now Finished" && polite.textContent === "Ready");
                client.applyHtml('<span data-irui-id="1">Static</span>');
                asserts.push(!polite.isConnected && !assertive.isConnected);
                return asserts;
            }"""), [True] * 5)
            browser.close()

    def test_html_live_regions_ignore_hidden_ancestors(self):
        with sync_playwright() as playwright:
            browser = self.launch_browser(playwright)
            page = self.client_page(browser)
            self.assertEqual(page.evaluate("""async () => {
                const { IruiLiveViewClient } = await import("/irui_liveview.js");
                const root = document.querySelector("#app");
                const client = new IruiLiveViewClient(root, "");
                const scene = hidden => `
                    <section ${hidden}><div><span data-irui-id="1" aria-live="polite">
                        Status
                    </span></div></section>
                `;
                const waitForPaint = () => new Promise(resolve =>
                    requestAnimationFrame(() => requestAnimationFrame(resolve)));
                const results = [];
                for (const hidden of ["hidden", 'aria-hidden="true"']) {
                    client.applyHtml(scene(""));
                    await waitForPaint();
                    const announcement = client.liveRegions.get("1")?.region;
                    results.push(announcement?.textContent === "Status");
                    client.applyHtml(scene(hidden));
                    results.push(!announcement?.isConnected && !client.liveRegions.has("1"));
                }
                return results;
            }"""), [True] * 4)
            browser.close()

    def test_activation_and_focus_for_raster_and_native_buttons(self):
        with sync_playwright() as playwright:
            browser = self.launch_browser(playwright)
            page = self.client_page(browser)
            page.evaluate("""async () => {
                const { IruiLiveViewClient } = await import("/irui_liveview.js");
                const client = new IruiLiveViewClient(document.querySelector("#app"), "");
                window.sent = [];
                window.pointerFlags = [];
                client.ws = { readyState: WebSocket.OPEN, send: frame => window.pointerFlags.push(frame.at(-1)) };
                client.awaitingSnapshot = false;
                client.nodes.set("1", {rect: [0, 0, 32, 32]});
                client.send = event => { window.sent.push(event); return true; };
                client.applyHtml(`
                    <canvas role="button" aria-label="Canvas button" data-irui-id="1" data-irui-canvas-id="1" width="32" height="32" tabindex="0"></canvas>
                    <div role="button" aria-label="Image button" data-irui-id="2" tabindex="0"><img alt="" data-irui-canvas-id="2"></div>
                    <button type="button" data-irui-id="3">Native button</button>
                    <canvas role="button" aria-label="Disabled button" aria-disabled="true"
                        data-irui-id="4" tabindex="-1"></canvas>
                    <div><input type="range" data-irui-id="5" aria-label="Raster slider">
                        <canvas data-irui-canvas-id="5"></canvas></div>
                `);
            }""")
            def outlined_ids():
                return page.locator("[data-irui-canvas-id]").evaluate_all(
                    "nodes => nodes.filter(node => node.style.outlineStyle === 'solid').map(node => node.dataset.iruiCanvasId)")

            for name, outline in (("Canvas button", ["1"]), ("Image button", ["2"]), ("Native button", [])):
                page.keyboard.press("Tab")
                expect(page.get_by_role("button", name=name, exact=True)).to_be_focused()
                self.assertEqual(outlined_ids(), outline)
                page.keyboard.press("Enter")
                page.keyboard.press("Space")
            page.keyboard.press("Tab")
            expect(page.get_by_role("slider", name="Raster slider")).to_be_focused()
            self.assertEqual(outlined_ids(), ["5"])
            page.get_by_role("button", name="Disabled button").focus()
            self.assertEqual(outlined_ids(), [])
            page.keyboard.press("Enter")
            page.keyboard.press("Space")
            self.assertEqual(page.evaluate("window.sent"), [
                {"tag": 0, "id": str(id_)}
                for id_ in (1, 2, 3) for _ in range(2)
            ])
            for name in ("Canvas button", "Image button", "Disabled button"):
                page.get_by_role("button", name=name, exact=True).evaluate("el => el.click()")
            self.assertEqual(page.evaluate("window.sent.splice(-2)"), [
                {"tag": 0, "id": "1"}, {"tag": 0, "id": "2"},
            ])
            self.assertEqual(page.evaluate("window.sent.length"), 6)
            self.assertEqual(page.evaluate("window.pointerFlags"), [])

            page.get_by_role("button", name="Canvas button", exact=True).click()
            self.assertEqual(page.evaluate("window.sent.length"), 6)
            # One pointer press edge, followed by release. No extra Click event.
            self.assertEqual(page.evaluate("window.pointerFlags.slice(-2)"), [3, 0])
            browser.close()

    def test_composite_activation_and_style(self):
        client = Path(__file__).resolve().parents[2] / "crates" / "irui-backend-web" / "js"
        with sync_playwright() as playwright, self.launch_browser(playwright) as browser:
            page = browser.new_page()
            page.route("http://liveview.test/", lambda route: route.fulfill(
                content_type="text/html", body='<main id="fixture" style="position:relative"></main>',
            ))
            def serve_module(route):
                module = urlsplit(route.request.url).path.rsplit("/", 1)[-1]
                route.fulfill(path=client / module, content_type="text/javascript")

            for module in ("irui_wire.js", "irui_liveview.js"):
                page.route(f"http://liveview.test/{module}", serve_module)
            page.goto("http://liveview.test/")
            page.evaluate("""async () => {
                const { sceneHtml } = await import('/irui_wire.js');
                const { IruiLiveViewClient } = await import('/irui_liveview.js');
                const style = { textFlags: 0, fontSize: 14, foreground: [0, 0, 0, 255],
                    radius: 0, padding: [0, 0, 0, 0] };
                const painted = { ...style, textFlags: 64, fontSize: 24, radius: 8,
                    foreground: [255, 255, 255, 255], background: [0, 0, 255, 255],
                    border: [0, 128, 0, 255], padding: [2, 3, 4, 5] };
                const node = (id, parent, sibling, kind, text, rect, control = null,
                              nodeStyle = style) =>
                    ({ id, parent, sibling, kind, text, rect, control, style: nodeStyle });
                const action = label => ({ role: "button", flags: 2, label });
                const nodes = [
                    node("1", null, 0, 0, "", [0, 0, 320, 44], action("Multi-part")),
                    node("2", "1", 0, 1, "★", [0, 0, 30, 44]),
                    node("3", "1", 1, 1, "Separate title", [30, 0, 130, 44]),
                    node("4", "1", 2, 3, "Editor", [160, 0, 160, 44]),
                    node("5", null, 1, 0, "", [0, 60, 320, 44], action("Container"), painted),
                    node("6", "5", 0, 0, "", [0, 60, 320, 44]),
                    node("7", "6", 0, 1, "Row title", [0, 60, 160, 44]),
                    node("8", "6", 1, 2, "Nested action", [160, 60, 160, 44]),
                    node("9", null, 2, 0, "", [0, 120, 320, 44],
                        { ...action("Disabled"), flags: 3 }),
                    node("10", "9", 0, 1, "Disabled icon", [0, 120, 100, 44]),
                    node("11", "9", 1, 1, "Disabled title", [100, 120, 110, 44]),
                    node("12", "9", 2, 3, "Other editor", [210, 120, 110, 44]),
                ];
                const view = new IruiLiveViewClient(document.querySelector("#fixture"), null);
                window.activations = [];
                view.awaitingSnapshot = false;
                view.ws = { readyState: WebSocket.OPEN, send: bytes => {
                    window.activations.push(new DataView(bytes.buffer).getBigUint64(7, true).toString());
                }};
                view.applyHtml(sceneHtml(new Map(nodes.map(node => [node.id, node]))));
            }""")
            page.get_by_text("Separate title", exact=True).click()
            page.get_by_role("textbox", name="Editor", exact=True).click()
            page.get_by_text("Row title", exact=True).click()
            page.get_by_role("button", name="Nested action", exact=True).click()
            page.get_by_text("Disabled title", exact=True).click()
            self.assertEqual(page.evaluate("window.activations"), ["1", "5", "8"])

            container = page.get_by_role("button", name="Container", exact=True)
            for prop, value in {
                "font-size": "24px", "font-weight": "700", "color": "rgb(255, 255, 255)",
                "background-color": "rgb(0, 0, 255)", "border-top-color": "rgb(0, 128, 0)",
                "border-top-width": "1px", "padding": "2px 3px 4px 5px", "border-radius": "8px",
            }.items():
                expect(container).to_have_css(prop, value)

    def test_declined_radio_activation_preserves_server_selection(self):
        js = Path(__file__).resolve().parents[2] / "crates/irui-backend-web/js"
        with sync_playwright() as playwright:
            browser = self.launch_browser(playwright)
            page = browser.new_page()
            page.route("http://liveview.test/", lambda route: route.fulfill(
                content_type="text/html",
                body='<div id="app"></div>',
            ))
            page.route("http://liveview.test/irui_*.js", lambda route: route.fulfill(
                path=js / Path(urlsplit(route.request.url).path).name,
                content_type="text/javascript",
            ))
            page.goto("http://liveview.test/")
            page.evaluate("""async () => {
                const { IruiLiveViewClient } = await import("/irui_liveview.js");
                const { encodeEvent } = await import("/irui_wire.js");
                const client = new IruiLiveViewClient(document.querySelector("#app"), "");
                client.applyHtml(`
                    <input type="radio" name="mode" aria-label="Primary" data-irui-id="1" checked>
                    <input type="radio" name="mode" aria-label="Alternate" data-irui-id="2">
                `);
                window.attempts = [];
                window.alternateClick = Array.from(encodeEvent({ tag: 0, id: "2" }));
                // The server receives activation but declines it: no checked-state patch.
                client.awaitingSnapshot = false;
                client.ws = { readyState: WebSocket.OPEN, send: bytes => window.attempts.push(Array.from(bytes)) };
            }""")
            primary = page.get_by_role("radio", name="Primary", exact=True)
            alternate = page.get_by_role("radio", name="Alternate", exact=True)
            for count, activate in enumerate((alternate.click, lambda: primary.press("ArrowRight"), lambda: alternate.press("Space")), 1):
                activate()
                self.assertEqual(page.evaluate("window.attempts"), [page.evaluate("window.alternateClick")] * count)
                expect(alternate).to_be_focused()
                self.assertTrue(primary.is_checked())
                self.assertFalse(alternate.is_checked())
            browser.close()

    def test_shared_input_ime_reconnect_and_styles(self):
        with tempfile.TemporaryFile(mode="w+") as errors, subprocess.Popen(
            [sys.executable, "-u", "serve_socket.py"],
            cwd=Path(__file__).resolve().parent,
            stdout=subprocess.PIPE, stderr=errors, text=True,
        ) as server:
            origin = None
            try:
                urls = queue.Queue()
                threading.Thread(target=lambda: urls.put(server.stdout.readline()), daemon=True).start()
                origin = urls.get(timeout=180).strip()
                self.assertTrue(origin.startswith("http://127.0.0.1:"), origin)
                with sync_playwright() as playwright:
                    browser = self.launch_browser(playwright)
                    try:
                        context = browser.new_context()
                        first, second = context.new_page(), context.new_page()
                        js_errors = []
                        first.on("pageerror", lambda error: js_errors.append(str(error)))
                        first.goto(origin)
                        second.goto(origin)
                        for page in [first, second]:
                            expect(page.locator("#app")).to_contain_text("Count: 0")
                        projection = first.evaluate("""async () => {
                            const { sceneHtml } = await import('/irui_wire.js');
                            const style = {
                                textFlags: 0, fontSize: 14, foreground: [0, 0, 0, 255],
                                radius: 0, padding: [0, 0, 0, 0],
                            };
                            const node = (id, parent, kind, text, control) => ({
                                id, parent, kind, text, control,
                                sibling: 0, rect: [0, 0, 40, 40], style, value: 0.65,
                            });
                            const nodes = [
                                node("1", null, 0, "", { role: "button", label: "Settings", flags: 2 }),
                                node("2", "1", 2, "Save", null),
                                node("3", null, 7, "/logo.png", { label: "Logo", flags: 0 }),
                                node("4", null, 6, "", null),
                            ];
                            const template = document.createElement("template");
                            template.innerHTML = sceneHtml(new Map(nodes.map(node => [node.id, node])));
                            const [settings, save, logo, progress] = nodes.map(node =>
                                template.content.querySelector(`[data-irui-id="${node.id}"]`));
                            return [settings.parentElement === save.parentElement,
                                logo.tagName, logo.getAttribute("src"), logo.alt,
                                progress.tagName, progress.position];
                        }""")
                        self.assertEqual(projection, [True, "IMG", "/logo.png", "Logo", "PROGRESS", 0.65])
                        first.get_by_role("button", name="Increase", exact=True).evaluate(
                            "button => { window.originalIncrease = button; }"
                        )
                        gain = first.get_by_role("slider", name="Gain", exact=True)
                        gain.focus()
                        gain_canvas = first.locator('canvas[data-irui-canvas-id][aria-label="Gain"]')
                        expect(gain_canvas).to_have_css("outline-width", "2px")
                        gain_canvas.evaluate("""canvas => {
                            const context = canvas.getContext("2d");
                            const paint = context.putImageData.bind(context);
                            window.gainPaints = 0;
                            context.putImageData = (...args) => {
                                window.gainPaints++;
                                return paint(...args);
                            };
                        }""")
                        second.get_by_role("button", name="Increase", exact=True).click()
                        expect(first.locator("#app")).to_contain_text("Count: 1")
                        self.assertTrue(first.get_by_role("button", name="Increase", exact=True).evaluate(
                            "button => button === window.originalIncrease"
                        ))
                        expect(gain).to_be_focused()
                        expect(gain_canvas).to_have_css("outline-width", "2px")
                        self.assertEqual(first.evaluate("window.gainPaints"), 0)
                        expect(second.locator("#app")).to_contain_text("Count: 1")

                        # Project two real image nodes as siblings in a separate scene.
                        self.assertTrue(gain.evaluate("""async input => {
                            const { IruiLiveViewClient } = await import("/irui_liveview.js");
                            const { sceneHtml } = await import("/irui_wire.js");
                            const nodes = window.iruiClient.nodes;
                            const gain = nodes.get(input.dataset.iruiId);
                            const badge = [...nodes.values()].find(node => node.kind === 7 && node.image);
                            const root = document.createElement("div");
                            const scene = new IruiLiveViewClient(root, "");
                            const render = nodes => {
                                scene.nodes = new Map(nodes.map(node => [node.id, node]));
                                scene.applyHtml(sceneHtml(scene.nodes), null, true);
                            };
                            const later = { ...gain, parent: null, sibling: 1 };
                            render([{ ...badge, parent: null, sibling: 0 }, later]);
                            const control = root.querySelector("input");
                            const canvas = root.querySelector("canvas[data-irui-canvas-id]");
                            render([{ ...later, sibling: 0 }]);
                            return !root.querySelector("canvas[data-irui-image-id]") &&
                                root.querySelector("input") === control &&
                                root.querySelector("canvas[data-irui-canvas-id]") === canvas;
                        }"""))
                        count = first.locator("#app span").filter(has_text="Count: 1")
                        expect(count).to_have_css("font-weight", "700")
                        expect(count).to_have_css("text-decoration-line", "underline")
                        first.get_by_role("button", name="Increase", exact=True).focus()
                        first.keyboard.press("Control+s")
                        expect(second.locator("#app")).to_contain_text("Shortcuts: 1")
                        first.locator('input[type="text"]').focus()
                        first.keyboard.press("Control+s")
                        expect(second.locator("#app")).to_contain_text("Shortcuts: 2")
                        first.locator("h1").click()
                        first.keyboard.press("Control+s")
                        expect(second.locator("#app")).to_contain_text("Shortcuts: 3")
                        original_viewport = first.viewport_size
                        first.set_viewport_size({"width": 332, "height": 1000})
                        self.assertLess(first.locator("#app").bounding_box()["width"], 480)
                        first_row = first.get_by_text("Wheel row 1", exact=True)
                        # An overflowing row still has a layout box, but must not receive hits.
                        hit_test = """row => {
                            const {left, top} = row.getBoundingClientRect();
                            return document.elementFromPoint(left + 10, top + 8) === row;
                        }"""
                        self.assertFalse(first.get_by_text("Wheel row 3", exact=True).evaluate(hit_test))
                        first_row.hover(position={"x": 160, "y": 8})
                        self.assertTrue(first_row.evaluate(hit_test))
                        first.mouse.wheel(0, 80)
                        for page in [first, second]:
                            expect(page.locator("#app")).to_contain_text("Wheel offset: 80")
                        self.assertFalse(first_row.evaluate(hit_test))
                        self.assertTrue(first.get_by_text("Wheel row 5", exact=True).evaluate(hit_test))
                        # Drag the Rust scrollbar rather than sending another wheel event.
                        row = first.get_by_text("Wheel row 5", exact=True).bounding_box()
                        track_x = row["x"] + 196
                        first.mouse.move(track_x, row["y"] + 17)
                        first.mouse.down()
                        first.mouse.move(track_x, row["y"] + 30, steps=4)
                        first.mouse.up()
                        expect(second.locator("#app")).to_contain_text("Wheel offset: 192")
                        first.set_viewport_size(original_viewport)
                        field = first.locator('input[type="text"]')
                        expect(field).to_have_value("")
                        field.fill("shared note")
                        expect(second.locator('input[type="text"]')).to_have_value("shared note")
                        first.get_by_role("checkbox", name="Enabled").check()
                        expect(second.get_by_role("checkbox", name="Enabled")).to_be_checked()
                        primary = first.get_by_role("radio", name="Primary", exact=True)
                        alternate = first.get_by_role("radio", name="Alternate", exact=True)
                        remote_alternate = second.get_by_role("radio", name="Alternate", exact=True)
                        expect(primary).to_be_checked()
                        expect(alternate).not_to_be_checked()
                        expect(first.get_by_role("radiogroup", name="Mode")).to_be_visible()
                        preview = first.get_by_role("radio", name="Preview enabled")
                        self.assertTrue(primary.get_attribute("name"))
                        self.assertEqual(primary.get_attribute("name"), alternate.get_attribute("name"))
                        self.assertNotEqual(primary.get_attribute("name"), preview.get_attribute("name"))
                        primary.press("ArrowRight")
                        expect(alternate).to_be_focused()
                        expect(remote_alternate).to_be_checked()
                        expect(primary).not_to_be_checked()
                        expect(preview).to_be_checked()
                        alternate.click()
                        self.assertTrue(alternate.evaluate("radio => radio.checked"))
                        expect(remote_alternate).to_be_checked()
                        primary.click()
                        expect(remote_alternate).not_to_be_checked()
                        alternate.press("Space")
                        expect(remote_alternate).to_be_checked()
                        primary.click()
                        expect(remote_alternate).not_to_be_checked()
                        slider = first.locator('input[type="range"]:not([aria-label="Gain"])')
                        expect(slider).to_have_attribute("min", "0")
                        expect(slider).to_have_attribute("max", "1")
                        expect(slider).to_have_attribute("step", "any")
                        slider.fill("0.75")
                        expect(second.locator("#app")).to_contain_text("level: 0.75")
                        mixed = first.get_by_role("checkbox", name="Mixed checkbox", exact=True)
                        expect(mixed).to_have_attribute("aria-checked", "mixed")
                        mixed.click()
                        expect(second.get_by_role("checkbox", name="Mixed checkbox", exact=True)).to_have_attribute("aria-checked", "true")
                        number = first.locator('input[type="number"]:not([aria-label="Gain"])')
                        expect(number).to_have_attribute("min", "10")
                        expect(number).to_have_attribute("max", "100")
                        expect(number).to_have_attribute("step", "5")
                        number.fill("")
                        number.press("5")
                        second.locator('input[type="range"]:not([aria-label="Gain"])').fill("0.5")
                        expect(first.locator("#app")).to_contain_text("level: 0.50")
                        expect(number).to_have_value("5")
                        expect(second.locator('input[type="number"]:not([aria-label="Gain"])')).to_have_value("45")
                        number.press("3")
                        expect(number).to_have_value("53")
                        number.press("Tab")
                        expect(second.locator('input[type="number"]:not([aria-label="Gain"])')).to_have_value("55")
                        expect(number).to_have_value("55")
                        number.fill("54")
                        number.press("Tab")
                        expect(number).to_have_value("55")
                        number.fill("65")
                        count.click()
                        expect(number).not_to_be_focused()
                        expect(second.locator('input[type="number"]:not([aria-label="Gain"])')).to_have_value("65")
                        image = first.locator("canvas[data-irui-image-id]")
                        expect(image).to_have_count(1)
                        self.assertEqual(image.evaluate("canvas => Array.from(canvas.getContext('2d').getImageData(0,0,1,1).data)"), [20,180,40,255])
                        canvases = first.locator("canvas[data-irui-canvas-id]")
                        expect(canvases).to_have_count(2)
                        gain_canvas = first.locator('canvas[aria-label="Gain"]')
                        expect(gain_canvas.locator("..")).to_have_css("opacity", "0.75")
                        self.assertEqual(gain_canvas.evaluate(
                            "canvas => canvas.getContext('2d').getImageData(0,0,1,1).data[3]"
                        ), 0)
                        pixels = canvases.last.evaluate("canvas => Array.from(canvas.getContext('2d').getImageData(0,0,canvas.width,canvas.height).data)")
                        self.assertTrue(any(pixels[index:index+3] == [0,0,0] for index in range(0,len(pixels),4)))
                        self.assertTrue(any(pixels[index:index+3] == [255,255,255] for index in range(0,len(pixels),4)))
                        gain.focus()
                        before_gain_edit = first.evaluate("window.gainPaints")
                        gain.press("ArrowRight")
                        expect(second.locator("#app")).to_contain_text("Gain: 0.51")
                        expect(first.locator("#app")).to_contain_text("Gain: 0.51")
                        self.assertGreater(first.evaluate("window.gainPaints"), before_gain_edit)
                        canvas = canvases.first
                        # Auto-scroll and wait for a live canvas before starting a real gesture.
                        canvas.hover(position={"x": 32, "y": 4})
                        first.mouse.down()
                        first.wait_for_function("window.iruiClient.canvasPointer !== null")
                        # Resolve the active canvas in the same browser task as its geometry read.
                        box = first.evaluate("""() => {
                            const id = window.iruiClient.canvasPointer.id;
                            const canvas = Array.from(document.querySelectorAll('canvas[data-irui-canvas-id]'))
                                .find(canvas => canvas.dataset.iruiCanvasId === id);
                            const {x, y, width, height} = canvas.getBoundingClientRect();
                            return {x, y, width, height};
                        }""")
                        self.assertGreater(box["width"], 0)
                        self.assertGreater(box["height"], 0)
                        first.mouse.move(box["x"] + box["width"] - 4, box["y"] + box["height"] / 2, steps=4)
                        first.mouse.up()
                        expect(second.locator("#app")).not_to_contain_text("Gain: 0.51")
                        trigger = first.locator('button[role="menu"][aria-label="Actions"]')
                        trigger.click()
                        expect(first.get_by_role("menuitem", name="Example action")).to_be_visible()
                        trigger.click()
                        expect(first.get_by_role("menuitem", name="Example action")).to_have_count(0)
                        expect(first.get_by_role("button", name="Disabled action", exact=True)).to_be_disabled()
                        password = first.locator('input[type="password"]')
                        expect(password).to_have_value("")
                        password.fill("replacement")
                        expect(first.locator("#app")).to_contain_text("Password length: 11")
                        expect(password).to_have_value("replacement")
                        expect(second.locator('input[type="password"]')).to_have_value("")
                        self.assertNotIn("preset-password", first.locator("#app").inner_html())
                        peer_password = second.locator('input[type="password"]')
                        peer_password.fill("temporary")
                        expect(first.locator("#app")).to_contain_text("Password length: 9")
                        expect(password).to_have_value("replacement")
                        peer_password.fill("")
                        expect(first.locator("#app")).to_contain_text("Password length: 0")
                        expect(password).to_have_value("")

                        # Hold an empty-model frame until after the next local edit.
                        first.evaluate("""() => {
                            const socket = window.iruiClient.ws;
                            const deliver = socket.onmessage;
                            window.heldMessages = [];
                            socket.onmessage = event => window.heldMessages.push(event);
                            window.deliverHeld = () => deliver(window.heldMessages.shift());
                            window.resumeDelivery = () => {
                                socket.onmessage = deliver;
                                while (window.heldMessages.length) window.deliverHeld();
                            };
                        }""")
                        peer_number = second.locator('input[type="number"]:not([aria-label="Gain"])')
                        peer_number.fill("70")
                        peer_number.press("Tab")
                        first.wait_for_function("window.heldMessages.length > 0")
                        password.fill("new")
                        first.evaluate("window.deliverHeld()")
                        expect(first.locator("#app")).to_contain_text("Password length: 0")
                        expect(password).to_have_value("new")
                        first.evaluate("window.resumeDelivery()")
                        expect(second.locator("#app")).to_contain_text("Password length: 3")

                        # A stale snapshot arriving during composition must not
                        # replace the committed text or lose its focused field.
                        field.focus()
                        field.evaluate("""field => {
                            field.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
                            field.value = "日本語";
                            field.dispatchEvent(new InputEvent("input", { bubbles: true, isComposing: true }));
                        }""")
                        second.get_by_role("button", name="Increase", exact=True).click()
                        first.wait_for_function("window.iruiClient.pendingHtml !== null")
                        field.evaluate("""field => field.dispatchEvent(
                            new CompositionEvent("compositionend", { bubbles: true, data: "日本語" })
                        )""")
                        expect(first.locator('input[type="text"]')).to_have_value("日本語")
                        expect(second.locator("#app")).to_contain_text("Note: 日本語")
                        expect(first.locator('input[type="text"]')).to_be_focused()

                        first.evaluate("window.iruiClient.close()")
                        self.assertFalse(first.evaluate("""() => {
                            let shortcutListenerRan = false;
                            const event = new KeyboardEvent("keydown", {key: "s", ctrlKey: true});
                            event.getModifierState = () => {
                                shortcutListenerRan = true;
                                return false;
                            };
                            document.dispatchEvent(event);
                            return shortcutListenerRan;
                        }"""))
                        password.fill("offline edit")
                        expect(second.locator("#app")).to_contain_text("Password length: 3")
                        first.evaluate("window.iruiClient.connect()")
                        first.wait_for_function("!window.iruiClient.awaitingSnapshot")
                        expect(second.locator("#app")).to_contain_text("Password length: 12")
                        expect(password).to_have_value("offline edit")
                        expect(first.locator("#app")).to_contain_text("Count: 2")
                        expect(first.locator('input[type="text"]')).to_have_value("日本語")
                        first.locator("h1").click()
                        first.keyboard.press("Control+s")
                        expect(second.locator("#app")).to_contain_text("Shortcuts: 4")
                        second.get_by_role("button", name="Decrease", exact=True).focus()
                        second.keyboard.press("Enter")
                        expect(first.locator("#app")).to_contain_text("Count: 1")
                        first.get_by_role("button", name="Increase later", exact=True).click()
                        # No client sends another event while the delayed effect runs.
                        expect(first.locator("#app")).to_contain_text("Count: 2")
                        expect(second.locator("#app")).to_contain_text("Count: 2")
                        details = first.locator("textarea")
                        expect(details).to_have_attribute("placeholder", "Details")
                        expect(details).to_have_attribute("aria-multiline", "true")
                        details.fill("\nfirst\nsecond")
                        details.press("Tab")
                        expect(second.locator("textarea")).to_have_value("\nfirst\nsecond")
                        self.assertEqual(js_errors, [])
                        first.evaluate("window.iruiClient.close()")
                        second.evaluate("window.iruiClient.close()")
                        context.close()
                    finally:
                        browser.close()
                url = urlsplit(origin)
                connection = http.client.HTTPConnection(url.hostname, url.port, timeout=5)
                connection.request("GET", "/ws", headers={"Origin": "http://wrong.example"})
                self.assertEqual(connection.getresponse().status, 403)
                connection.close()
            except Exception:
                errors.seek(0)
                print(errors.read(), file=sys.stderr)
                raise
            finally:
                if origin:
                    url = urlsplit(origin)
                    connection = http.client.HTTPConnection(url.hostname, url.port, timeout=5)
                    try:
                        connection.request("POST", "/shutdown", headers={"Origin": origin})
                        connection.getresponse().read()
                    finally:
                        connection.close()
                else:
                    server.terminate()
                try:
                    server.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    server.kill()
                    server.wait(timeout=5)


if __name__ == "__main__":
    unittest.main()
