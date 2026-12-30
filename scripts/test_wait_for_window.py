"""Regression tests for screenshot readiness; no Linux display required."""

from pathlib import Path
import subprocess
import tempfile
import unittest
import sys
from unittest.mock import patch

import wait_for_window as window


class Clock:
    def __init__(self):
        self.now = 0

    def monotonic(self):
        return self.now

    def sleep(self, seconds):
        self.now += seconds


class WindowReadinessTests(unittest.TestCase):
    def run_wait(self, capture, running=True, timeout=10):
        clock = Clock()

        def sample(*args):
            clock.now += 1
            return capture(*args)

        with patch.object(window.time, "monotonic", clock.monotonic), \
                patch.object(window.time, "sleep", clock.sleep), \
                patch.object(window, "is_running", return_value=running), \
                patch.object(window, "capture_pixels", side_effect=sample) as poll:
            result = window.wait_for_window("wayland", Path("capture.png"), 123, timeout)
        return result, poll

    def test_delayed_first_frame_after_three_seconds_passes(self):
        samples = iter([0, 0, 0, 60000])
        pixels, poll = self.run_wait(lambda *_: next(samples))
        self.assertEqual(pixels, 60000)
        self.assertEqual(poll.call_count, 4)
        self.assertLess(poll.call_args.args[-1], 7)

    def test_blank_window_still_fails_at_deadline(self):
        with self.assertRaisesRegex(TimeoutError, "only 0 pixels.*within 3 seconds"):
            self.run_wait(lambda *_: 0, timeout=3)

    def test_pixel_threshold_remains_strict(self):
        with self.assertRaisesRegex(TimeoutError, "only 50000 pixels"):
            self.run_wait(lambda *_: 50000, timeout=1)

    def test_exited_app_fails_without_capturing(self):
        with self.assertRaisesRegex(RuntimeError, "app exited"):
            self.run_wait(lambda *_: self.fail("captured an exited app"), running=False)

    def test_capture_failure_is_not_retried_or_ignored(self):
        def failed_capture(*_):
            raise subprocess.CalledProcessError(1, ["weston-screenshooter"])

        with self.assertRaises(subprocess.CalledProcessError):
            self.run_wait(failed_capture)

    def test_cli_reports_capture_errors(self):
        error = subprocess.CalledProcessError(
            1, ["weston-screenshooter"], stderr="compositor connection failed"
        )
        with patch.object(sys, "argv", ["wait_for_window.py", "wayland", "123", "frame.png"]), \
                patch.object(window, "wait_for_window", side_effect=error), \
                patch.object(sys, "stderr") as stderr:
            with self.assertRaises(SystemExit) as failure:
                window.main()
        self.assertEqual(failure.exception.code, 1)
        self.assertIn("compositor connection failed", "".join(
            call.args[0] for call in stderr.write.call_args_list
        ))


class CaptureTests(unittest.TestCase):
    def test_wayland_accepts_a_painted_output_and_saves_that_image(self):
        def run(command, **kwargs):
            if command[0] == "weston-screenshooter":
                for name in ("blank", "painted"):
                    (Path(kwargs["cwd"]) / f"wayland-screenshot-{name}.png").write_bytes(
                        name.encode("ascii")
                    )
                return subprocess.CompletedProcess(command, 0)
            pixels = "60000" if "painted" in command[1] else "0"
            return subprocess.CompletedProcess(command, 0, stdout=pixels)

        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "result.png"
            with patch.object(window.subprocess, "run", side_effect=run) as commands:
                self.assertEqual(window.capture_pixels("wayland", output, 10), 60000)
            self.assertEqual(output.read_bytes(), b"painted")
            self.assertTrue(all(0 < call.kwargs["timeout"] <= 10
                                for call in commands.call_args_list))

    def test_missing_wayland_capture_cannot_reuse_an_old_image(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "wayland-screenshot-old.png"
            output.write_bytes(b"old painted frame")
            with patch.object(window.subprocess, "run", return_value=
                              subprocess.CompletedProcess([], 0)):
                with self.assertRaisesRegex(RuntimeError, "did not produce a screenshot"):
                    window.capture_pixels("wayland", output, 10)

    def test_expired_capture_budget_does_not_launch_a_command(self):
        with tempfile.TemporaryDirectory() as directory:
            with patch.object(window.subprocess, "run") as run:
                with self.assertRaises(TimeoutError):
                    window.capture_pixels("x11", Path(directory) / "result.png", 0)
            run.assert_not_called()


if __name__ == "__main__":
    unittest.main()
