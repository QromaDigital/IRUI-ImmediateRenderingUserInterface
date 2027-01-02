"""Real-browser transport regression: python -m unittest -v test_socket.

Requires Playwright and its Chromium browser. The codec/session Rust tests
remain independent of a browser installation.
"""
import http.client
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
            browser = playwright.chromium.launch(headless=True)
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

    def test_activation_and_focus_for_raster_and_native_buttons(self):
        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(headless=True)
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
                    browser = playwright.chromium.launch(headless=True)
                    try:
                        context = browser.new_context()
                        first, second = context.new_page(), context.new_page()
                        js_errors = []
                        first.on("pageerror", lambda error: js_errors.append(str(error)))
                        first.goto(origin)
                        second.goto(origin)
                        for page in [first, second]:
                            expect(page.locator("#app")).to_contain_text("Count: 0")
                        first.get_by_role("button", name="Increase", exact=True).click()
                        expect(second.locator("#app")).to_contain_text("Count: 1")
                        count = first.locator("#app span").filter(has_text="Count: 1")
                        expect(count).to_have_css("font-weight", "700")
                        expect(count).to_have_css("text-decoration-line", "underline")
                        first.get_by_role("button", name="Increase", exact=True).focus()
                        first.keyboard.press("Control+s")
                        expect(second.locator("#app")).to_contain_text("Shortcuts: 1")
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
                        first.set_viewport_size(original_viewport)
                        field = first.locator('input[type="text"]')
                        expect(field).to_have_value("")
                        field.fill("shared note")
                        expect(second.locator('input[type="text"]')).to_have_value("shared note")
                        first.get_by_role("checkbox", name="Enabled").check()
                        expect(second.get_by_role("checkbox", name="Enabled")).to_be_checked()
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
                        image = first.locator("canvas[data-irui-image-id]")
                        expect(image).to_have_count(1)
                        self.assertEqual(image.evaluate("canvas => Array.from(canvas.getContext('2d').getImageData(0,0,1,1).data)"), [20,180,40,255])
                        canvases = first.locator("canvas[data-irui-canvas-id]")
                        expect(canvases).to_have_count(2)
                        pixels = canvases.last.evaluate("canvas => Array.from(canvas.getContext('2d').getImageData(0,0,canvas.width,canvas.height).data)")
                        self.assertTrue(any(pixels[index:index+3] == [0,0,0] for index in range(0,len(pixels),4)))
                        self.assertTrue(any(pixels[index:index+3] == [255,255,255] for index in range(0,len(pixels),4)))
                        gain = first.get_by_role("slider", name="Gain", exact=True)
                        gain.focus()
                        gain.press("ArrowRight")
                        expect(second.locator("#app")).to_contain_text("Gain: 0.51")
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
                        field.dispatch_event("compositionstart")
                        field.fill("日本語")
                        second.get_by_role("button", name="Increase", exact=True).click()
                        first.wait_for_function("window.iruiClient.pendingHtml !== null")
                        field.dispatch_event("compositionend")
                        expect(first.locator('input[type="text"]')).to_have_value("日本語")
                        expect(second.locator("#app")).to_contain_text("Note: 日本語")
                        expect(first.locator('input[type="text"]')).to_be_focused()

                        first.evaluate("window.iruiClient.close()")
                        password.fill("offline edit")
                        expect(second.locator("#app")).to_contain_text("Password length: 3")
                        first.evaluate("window.iruiClient.connect()")
                        first.wait_for_function("!window.iruiClient.awaitingSnapshot")
                        expect(second.locator("#app")).to_contain_text("Password length: 12")
                        expect(password).to_have_value("offline edit")
                        expect(first.locator("#app")).to_contain_text("Count: 2")
                        expect(first.locator('input[type="text"]')).to_have_value("日本語")
                        second.get_by_role("button", name="Decrease", exact=True).focus()
                        second.keyboard.press("Enter")
                        expect(first.locator("#app")).to_contain_text("Count: 1")
                        first.get_by_role("button", name="Increase later", exact=True).click()
                        # No client sends another event while the delayed effect runs.
                        expect(first.locator("#app")).to_contain_text("Count: 2")
                        expect(second.locator("#app")).to_contain_text("Count: 2")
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
