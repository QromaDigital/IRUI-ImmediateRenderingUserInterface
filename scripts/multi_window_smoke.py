"""Exercise independent real OS windows through their loopback automation ports."""
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time

class Client:
    def __init__(self, path):
        deadline = time.monotonic() + 15
        while not path.exists() or not path.stat().st_size:
            if time.monotonic() > deadline:
                raise RuntimeError(f"missing window address: {path.name}")
            time.sleep(0.05)
        host, port = path.read_text().strip().rsplit(":", 1)
        self.connection = socket.create_connection((host, int(port)), timeout=5)
        self.stream = self.connection.makefile("rw")
    def request(self, **command):
        self.stream.write(json.dumps(command) + "\n")
        self.stream.flush()
        line = self.stream.readline()
        if not line: raise EOFError("window closed")
        response = json.loads(line)
        if not response.get("ok"): raise RuntimeError(response)
        return response
    def wait_text(self, text):
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            nodes = self.request(cmd="tree")["nodes"]
            found = next((node for node in nodes if node["label"] == text), None)
            if found: return found
            time.sleep(0.05)
        raise RuntimeError(f"window did not display {text!r}")
    def click(self, text): self.request(cmd="click", node=self.wait_text(text)["id"])
    def close(self):
        self.stream.close()
        self.connection.close()

def main():
    if len(sys.argv) != 2: raise SystemExit("pass the multi_window example executable")
    clients = []
    with tempfile.TemporaryDirectory() as directory, tempfile.TemporaryFile(mode="w+") as log:
        env = dict(os.environ, IRUI_MULTI_AUTOMATION_DIR=directory)
        env.pop("IRUI_AUTOMATION_TOKEN", None)
        env.pop("IRUI_DEVTOOLS", None)
        process = subprocess.Popen([str(Path(sys.argv[1]).resolve())], env=env, stderr=log)
        try:
            main_window = Client(Path(directory) / "window-1.addr"); clients.append(main_window)
            main_window.click("Increment local"); main_window.wait_text("Local: 1")
            main_window.click("Open tool")
            tool = Client(Path(directory) / "window-2.addr"); clients.append(tool)
            tool.wait_text("Local: 0")
            tool.click("Increment local"); tool.wait_text("Local: 1")
            main_window.wait_text("Local: 1")
            tool.click("Increment shared")
            tool.wait_text("Shared: 1"); main_window.wait_text("Shared: 1")
            tool.click("Resize window")
            deadline = time.monotonic() + 5
            while tool.request(cmd="info")["viewport"] != [480.0, 480.0]:
                if time.monotonic() > deadline: raise RuntimeError("tool resize was not delivered")
                time.sleep(0.05)
            tool.click("Close window"); tool.wait_text("Close attempts: 1")
            tool.click("Allow close"); tool.click("Close window")
            main_window.wait_text("Windows: 1")
            main_window.click("Increment local"); main_window.wait_text("Local: 2")
            # Reading either window's state must not redraw it indefinitely.
            time.sleep(0.5)
            before = main_window.request(cmd="stats")["frames"]
            time.sleep(0.5)
            assert main_window.request(cmd="stats")["frames"] == before
            main_window.click("Close window")
            assert process.wait(timeout=10) == 0
            if env.get("IRUI_MULTI_GPU"):
                log.seek(0)
                diagnostics = log.read()
                assert diagnostics.count("coordinated window uses GPU presentation") >= 2, diagnostics
                if env.get("IRUI_TEST_GPU_LOSS_AFTER"):
                    assert diagnostics.count("using CPU presentation on the existing window") >= 2, diagnostics
            print("PASS two real windows: independent input, shared signals, resize, intercepted close, survivor and idle")
        except Exception:
            log.seek(0); print(log.read(), file=sys.stderr); raise
        finally:
            for client in clients: client.close()
            if process.poll() is None:
                process.terminate()
                try: process.wait(timeout=5)
                except subprocess.TimeoutExpired: process.kill(); process.wait(timeout=5)

if __name__ == "__main__": main()
