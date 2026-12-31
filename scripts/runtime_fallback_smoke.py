"""Verify in-place GPU loss recovery on a real happy_path window.

Build a debug happy_path with softbuffer,automation, then pass its executable.
IRUI_TEST_GPU_LOSS_AFTER injects the recovery signal only in debug runners;
it does not disable or modify the machine's graphics driver.
"""
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time


def main():
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    binary = str(Path(sys.argv[1]).resolve())
    with tempfile.TemporaryDirectory() as directory, tempfile.TemporaryFile(mode="w+") as log:
        address_file = Path(directory) / "address"
        env = dict(os.environ, IRUI_AUTOMATION="1", IRUI_AUTOMATION_ADDR_FILE=str(address_file),
                   IRUI_TEST_GPU_LOSS_AFTER="3")
        env.pop("IRUI_SMOKE_SECONDS", None)
        process = subprocess.Popen([binary], env=env, stderr=log)
        stream = None
        try:
            deadline = time.monotonic() + 15
            while not address_file.exists() or not address_file.stat().st_size:
                if process.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError("app did not expose automation")
                time.sleep(0.05)
            host, port = address_file.read_text().strip().rsplit(":", 1)
            connection = socket.create_connection((host, int(port)), timeout=5)
            stream = connection.makefile("rw")

            def request(**command):
                stream.write(json.dumps(command) + "\n")
                stream.flush()
                response = json.loads(stream.readline())
                if not response.get("ok"):
                    raise RuntimeError(f"automation failed: {response}")
                return response

            def wait_text(text):
                until = time.monotonic() + 10
                while time.monotonic() < until:
                    tree = request(cmd="tree")["nodes"]
                    if any(node["label"] == text for node in tree):
                        return tree
                    time.sleep(0.05)
                raise RuntimeError(f"scene never displayed {text}")

            nodes = wait_text("count: 0")
            increment = next(node for node in nodes if node["label"] == "+")
            request(cmd="click", node=increment["id"])
            wait_text("count: 1")
            until = time.monotonic() + 10
            while time.monotonic() < until:
                log.seek(0)
                log_text = log.read()
                if "test GPU-loss signal after" in log_text and "using CPU presentation on the existing window" in log_text:
                    break
                time.sleep(0.05)
            else:
                raise RuntimeError("the running GPU window never switched to CPU")
            # The model and node identities must survive the transition.
            request(cmd="click", node=increment["id"])
            wait_text("count: 2")
            # Native accessibility/window events can arrive after the counter
            # settles. Require a full quiet interval within a bounded deadline.
            until = time.monotonic() + 5
            stable_since = time.monotonic()
            previous = request(cmd="stats")["frames"]
            samples = [previous]
            while time.monotonic() < until:
                time.sleep(0.1)
                current = request(cmd="stats")["frames"]
                samples.append(current)
                if current != previous:
                    previous, stable_since = current, time.monotonic()
                elif time.monotonic() - stable_since >= 0.5:
                    break
            else:
                raise RuntimeError(f"software recovery did not return to idle: {samples}")
            print("PASS GPU loss switched the existing window to CPU; model/input survived; idle resumed")
        except Exception:
            log.seek(0)
            print(log.read(), file=sys.stderr)
            raise
        finally:
            if stream:
                stream.close()
                connection.close()
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=5)


if __name__ == "__main__":
    main()
