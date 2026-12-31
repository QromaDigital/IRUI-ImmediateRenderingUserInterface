"""Detach a pane into a real OS window and close both workspaces."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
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
            source.click("Undock Editor")
            detached = Client(Path(directory) / "window-2.addr")
            clients.append(detached)
            detached.wait_text("Editor")
            assert not any(node["label"] == "Undock Editor" for node in source.request(cmd="tree")["nodes"])
            source.wait_text("Console")
            detached.click("Close workspace")
            source.click("Close workspace")
            assert process.wait(timeout=10) == 0
            print("PASS dock tear-off transfers a pane to a real second OS window")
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
