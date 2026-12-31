"""Detach a pane into a real OS window and close both workspaces."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from multi_window_smoke import Client


def main():
    if len(sys.argv) != 2:
        raise SystemExit("pass the docking_windows example executable")
    clients = []
    with tempfile.TemporaryDirectory() as directory, tempfile.TemporaryFile(mode="w+") as log:
        env = dict(os.environ, IRUI_MULTI_AUTOMATION_DIR=directory)
        env.pop("IRUI_AUTOMATION_TOKEN", None)
        env.pop("IRUI_DEVTOOLS", None)
        process = subprocess.Popen([str(Path(sys.argv[1]).resolve())], env=env, stderr=log)
        try:
            source = Client(Path(directory) / "window-1.addr")
            clients.append(source)
            # Fail secondary setup after the native window is created.
            (Path(directory) / "window-2.addr").touch()
            source.click("Undock Editor")
            deadline = time.monotonic() + 10
            while not any(
                node["label"].startswith("Could not open detached window:")
                for node in source.request(cmd="tree")["nodes"]
            ):
                if time.monotonic() > deadline:
                    raise RuntimeError("source did not report the failed detach")
                time.sleep(0.05)
            source.wait_text("Editor")

            # Retry the same pane; the source must remain usable after failure.
            source.click("Undock Editor")
            detached = Client(Path(directory) / "window-3.addr")
            clients.append(detached)
            detached.wait_text("Editor")
            deadline = time.monotonic() + 10
            while any(
                node["label"] == "Undock Editor"
                for node in source.request(cmd="tree")["nodes"]
            ):
                if time.monotonic() > deadline:
                    raise RuntimeError("source still has the pane after successful detach")
                time.sleep(0.05)
            source.wait_text("Console")
            detached.click("Close workspace")
            source.click("Close workspace")
            assert process.wait(timeout=10) == 0
            print("PASS dock tear-off preserves the pane on failure and transfers it on retry")
        except Exception:
            log.seek(0)
            print(log.read(), file=sys.stderr)
            raise
        finally:
            for client in clients:
                client.close()
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait(timeout=5)


if __name__ == "__main__":
    main()
