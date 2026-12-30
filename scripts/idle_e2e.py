#!/usr/bin/env python3
"""End-to-end idle check on a real window (Linux/X11).

Runs a relocated IRUI counter with the automation endpoint on, then checks that:
  1. while nobody touches it, the window renders 0 frames and uses ~0 CPU;
  2. pointer motion over empty space renders no pixels (every frame skipped);
  3. a click repaints once, then the window goes back to 0 frames.

Usage (CI runs this under Xvfb):
  cargo build --example windowed_cpu --features window,softbuffer,automation
  xvfb-run -a python3 scripts/idle_e2e.py target/debug/examples/windowed_cpu
"""

import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time

IDLE_SECONDS = float(os.environ.get("IRUI_IDLE_SECONDS", "5"))
# Linux reports CPU time in whole clock ticks (usually 10 ms). Compare ticks,
# not seconds: a difference of floats can put exactly two ticks over the limit.
MAX_IDLE_CPU_TICKS = 2


def cpu_ticks(pid):
    with open(f"/proc/{pid}/stat") as f:
        fields = f.read().rsplit(")", 1)[1].split()
    utime, stime = int(fields[11]), int(fields[12])
    return utime + stime


class Endpoint:
    def __init__(self, addr):
        host, port = addr.rsplit(":", 1)
        self.sock = socket.create_connection((host, int(port)), timeout=20)
        self.file = self.sock.makefile("rw")

    def __call__(self, **req):
        self.file.write(json.dumps(req) + "\n")
        self.file.flush()
        reply = json.loads(self.file.readline())
        if not reply.get("ok"):
            raise RuntimeError(f"{req} failed: {reply}")
        return reply


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    exe = sys.argv[1]
    failures = []

    def check(ok, what):
        print(("PASS " if ok else "FAIL ") + what)
        if not ok:
            failures.append(what)

    with tempfile.TemporaryDirectory() as tmp:
        relocated = shutil.copy2(exe, os.path.join(tmp, "windowed_cpu"))
        addr_file = os.path.join(tmp, "addr")
        env = dict(os.environ, IRUI_AUTOMATION="1", IRUI_AUTOMATION_ADDR_FILE=addr_file)
        app = subprocess.Popen([relocated], cwd=tmp, env=env)
        try:
            for _ in range(200):
                if os.path.exists(addr_file) and os.path.getsize(addr_file):
                    break
                if app.poll() is not None:
                    sys.exit(f"{exe} exited with {app.returncode}")
                time.sleep(0.05)
            else:
                sys.exit("the app never opened its automation endpoint")
            with open(addr_file) as f:
                ep = Endpoint(f.read().strip())

            # AccessKit can build the scene while the window is hidden. The
            # runner clears that layout before the first visible frame.
            for _ in range(200):
                if "count: 0" in ep(cmd="texts")["texts"] and any(
                    node["label"] == "count: 0" for node in ep(cmd="tree")["nodes"]
                ):
                    break
                time.sleep(0.05)
            else:
                sys.exit("the relocated app never rendered its initial counter")
            print("PASS relocated app rendered its initial counter")

            # 1. Untouched window.
            s0, c0 = ep(cmd="stats"), cpu_ticks(app.pid)
            time.sleep(IDLE_SECONDS)
            s1, c1 = ep(cmd="stats"), cpu_ticks(app.pid)
            idle_frames, idle_ticks = s1["frames"] - s0["frames"], c1 - c0
            tick_ms = 1000 / os.sysconf("SC_CLK_TCK")
            check(idle_frames == 0, f"idle {IDLE_SECONDS:g} s: {idle_frames} frames rendered (want 0)")
            check(
                idle_ticks <= MAX_IDLE_CPU_TICKS,
                f"idle {IDLE_SECONDS:g} s: {idle_ticks * tick_ms:.0f} ms CPU "
                f"(want <= {MAX_IDLE_CPU_TICKS * tick_ms:.0f} ms)",
            )
            check(not s1["wakePending"], "no timer is pending while idle")

            # 2. Pointer motion over empty space.
            if shutil.which("xdotool"):
                w, h = ep(cmd="info")["viewport"]
                ids = subprocess.run(
                    ["xdotool", "search", "--sync", "--pid", str(app.pid)],
                    capture_output=True, text=True, timeout=10,
                ).stdout.split()
                s0 = ep(cmd="stats")
                for i in range(120):
                    x, y = int(w * 0.6 + (i % 40)), int(h * 0.8)
                    cmd = ["xdotool", "mousemove"]
                    if ids:
                        cmd += ["--window", ids[-1]]
                    subprocess.run(cmd + [str(x), str(y)], check=True)
                    time.sleep(1 / 60)
                time.sleep(0.3)
                s1 = ep(cmd="stats")
                moved = s1["frames"] - s0["frames"]
                painted = moved - (s1["skippedFrames"] - s0["skippedFrames"]) - (
                    s1["paintSkippedFrames"] - s0["paintSkippedFrames"]
                )
                check(moved > 0, f"pointer motion reached the app ({moved} frames)")
                check(painted == 0, f"pointer motion over empty space: {painted} frames painted (want 0)")
            else:
                print("SKIP pointer motion (xdotool not installed)")

            # 3. A click repaints, then the window sleeps again.
            ep(cmd="click", label="+")
            after = ep(cmd="texts")["texts"]
            check("count: 1" in after, f"click incremented the counter: {after}")
            s0 = ep(cmd="stats")
            time.sleep(2)
            s1 = ep(cmd="stats")
            check(s1["frames"] == s0["frames"], f"after the click: {s1['frames'] - s0['frames']} frames in 2 s (want 0)")
        finally:
            app.kill()
            app.wait()

    if failures:
        sys.exit(f"{len(failures)} idle check(s) failed")
    print("idle checks passed")


if __name__ == "__main__":
    main()
