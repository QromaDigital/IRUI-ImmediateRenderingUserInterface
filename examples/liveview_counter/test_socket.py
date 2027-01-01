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
    def test_composite_activation_and_style(self):
        client = Path(__file__).resolve().parents[2] / "crates" / "irui-backend-web" / "js"
        with sync_playwright() as playwright, playwright.chromium.launch() as browser:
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
