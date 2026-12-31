#!/usr/bin/env python3
"""Wait for a real X11 or Wayland screenshot to contain the demo background."""

import argparse
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

BACKGROUND = "#1A1A24"
MIN_PAINTED_PIXELS = 50000
STARTUP_TIMEOUT_SECONDS = 10
POLL_SECONDS = 0.25


def capture_pixels(backend, output, timeout):
    deadline = time.monotonic() + timeout

    def run(command, **kwargs):
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError("screenshot deadline expired")
        return subprocess.run(
            command, check=True, capture_output=True, text=True,
            timeout=remaining, **kwargs,
        )

    # Weston names its captures by timestamp. A fresh directory prevents a
    # previous poll's image from being mistaken for a new compositor frame.
    with tempfile.TemporaryDirectory(dir=output.parent) as directory:
        directory = Path(directory)
        if backend == "x11":
            images = [directory / "x11.png"]
            run(["import", "-window", "root", str(images[0])])
        else:
            run(["weston-screenshooter"], cwd=directory)
            images = sorted(directory.glob("wayland-screenshot-*.png"))
            if not images:
                raise RuntimeError("Weston did not produce a screenshot")
        best_pixels = 0
        for image in images:
            result = run([
                "convert", str(image), "-depth", "8", "-alpha", "off",
                "-fill", "black", "+opaque", BACKGROUND,
                "-fill", "white", "-opaque", BACKGROUND,
                "-format", "%[fx:int(mean*w*h+0.5)]", "info:",
            ])
            pixels = int(result.stdout.strip())
            if pixels >= best_pixels:
                best_pixels = pixels
                shutil.copyfile(image, output)
        return best_pixels


def is_running(pid):
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False


def wait_for_window(backend, output, pid, timeout=STARTUP_TIMEOUT_SECONDS):
    deadline = time.monotonic() + timeout
    pixels = 0
    while time.monotonic() < deadline:
        if not is_running(pid):
            raise RuntimeError("the app exited before its window was drawn")
        pixels = capture_pixels(backend, output, deadline - time.monotonic())
        if pixels > MIN_PAINTED_PIXELS:
            return pixels
        remaining = deadline - time.monotonic()
        if remaining > 0:
            time.sleep(min(POLL_SECONDS, remaining))
    raise TimeoutError(
        f"only {pixels} pixels of the window were drawn within {timeout:g} seconds"
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", choices=("x11", "wayland"))
    parser.add_argument("pid", type=int)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    try:
        pixels = wait_for_window(args.backend, args.output, args.pid)
    except subprocess.CalledProcessError as error:
        details = error.stderr.strip() if error.stderr else str(error)
        parser.exit(1, f"FAIL window capture: {details}\n")
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        parser.exit(1, f"FAIL window capture: {error}\n")
    print(f"PASS {pixels} pixels of the window were drawn")


if __name__ == "__main__":
    main()
