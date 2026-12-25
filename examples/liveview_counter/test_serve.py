"""Run from the example directory with python3 -m unittest -v test_serve."""

import http.client
import queue
import subprocess
import sys
import threading
import unittest
from pathlib import Path
from urllib.parse import urlsplit


class CounterTransportTest(unittest.TestCase):
    def test_only_matching_host_and_origin_can_update_counter(self):
        # Launch the same Python server and Rust counter that the page uses.
        with subprocess.Popen(
            [sys.executable, "-u", "serve.py"],
            cwd=Path(__file__).resolve().parent,
            stdout=subprocess.PIPE,
            text=True,
        ) as server:
            try:
                urls = queue.Queue()
                threading.Thread(
                    target=lambda: urls.put(server.stdout.readline()), daemon=True
                ).start()
                try:
                    origin = urls.get(timeout=90).strip()
                except queue.Empty:
                    self.fail("Counter server did not print its URL within 90 seconds")
                url = urlsplit(origin)
                self.assertEqual(url.hostname, "127.0.0.1", origin)
                self.assertIsNotNone(url.port, origin)

                # The page sends a 64-bit button ID; use the real Increase ID.
                click = b"IRUE\x01\x01\x00" + (2**53 + 1).to_bytes(8, "little")
                headers = {
                    "Host": url.netloc,
                    "Origin": origin,
                    "Content-Type": "application/octet-stream",
                }

                def request(method, path, body=None, headers=None):
                    connection = http.client.HTTPConnection(url.hostname, url.port, timeout=5)
                    try:
                        connection.request(method, path, body, headers or {})
                        with connection.getresponse() as response:
                            return response.status, response.read()
                    finally:
                        connection.close()

                status, initial = request("GET", "/view")
                self.assertEqual(status, 200)
                self.assertIn(b"Count: 0", initial)
                for change in (
                    {"Host": "wrong.example"},
                    {"Origin": "http://wrong.example"},
                    {"Origin": None},
                ):
                    with self.subTest(change=change):
                        attempt = headers | change
                        status, _ = request(
                            "POST", "/click", click,
                            {key: value for key, value in attempt.items() if value is not None},
                        )
                        self.assertEqual(status, 403)
                        self.assertEqual(request("GET", "/view"), (200, initial))

                status, updated = request("POST", "/click", click, headers)
                self.assertEqual(status, 200)
                self.assertIn(b"Count: 1", updated)
                self.assertEqual(request("GET", "/view"), (200, updated))
            finally:
                server.terminate()
                try:
                    server.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    server.kill()
                    server.wait()


if __name__ == "__main__":
    unittest.main()
