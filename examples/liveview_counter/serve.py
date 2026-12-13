"""Local transport for the IRUI counter. Run with python3 serve.py."""
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
import subprocess

HERE = Path(__file__).resolve().parent


class Handler(BaseHTTPRequestHandler):
    def setup(self):
        self.request.settimeout(5)
        super().setup()

    def reply(self, body):
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.headers.get("Host") != host:
            return self.send_error(403)
        if self.path == "/":
            self.reply((HERE / "index.html").read_bytes())
        elif self.path == "/view":
            self.reply(current)
        else:
            self.send_error(404)

    def do_POST(self):
        global current
        if self.headers.get("Host") != host or self.headers.get("Origin") != url:
            return self.send_error(403)
        if self.path != "/click":
            return self.send_error(404)
        if (
            self.headers.get("Content-Type") != "application/octet-stream"
            or self.headers.get("Content-Length") != "15"
        ):
            return self.send_error(400)
        event = self.rfile.read(15)
        if len(event) != 15:
            return self.send_error(400)
        counter.stdin.write(event)
        counter.stdin.flush()
        next_view = counter.stdout.readline()
        if not next_view:
            return self.send_error(500, "Rust counter stopped")
        if not next_view.strip():
            return self.send_error(400, "Unsupported counter event")
        current = next_view
        self.reply(current)


if __name__ == "__main__":
    with subprocess.Popen(
        ["cargo", "run", "--locked", "--quiet"], cwd=HERE,
        stdin=subprocess.PIPE, stdout=subprocess.PIPE,
    ) as counter, HTTPServer(("127.0.0.1", 0), Handler) as server:
        current = counter.stdout.readline()
        if not current:
            raise SystemExit("Could not start the Rust counter")
        host = f"127.0.0.1:{server.server_port}"
        url = f"http://{host}"
        print(url, flush=True)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass
        finally:
            counter.stdin.close()
