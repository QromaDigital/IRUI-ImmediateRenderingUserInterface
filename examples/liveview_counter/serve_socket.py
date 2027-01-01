"""Bounded, same-origin WebSocket demo. Uses only Python's standard library."""
import base64
import binascii
from concurrent.futures import ThreadPoolExecutor, TimeoutError as FutureTimeout
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import os
from pathlib import Path
import struct
import subprocess
import threading

HERE = Path(__file__).resolve().parent
CLIENT = HERE.parents[1] / "crates" / "irui-backend-web" / "js"
MAX_MESSAGE = 1024 * 1024
GUID = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"


def read_exact(stream, size):
    data = bytearray()
    while len(data) < size:
        chunk = stream.read(size - len(data))
        if not chunk:
            raise EOFError("WebSocket or Rust bridge closed")
        data.extend(chunk)
    return bytes(data)


def read_frame(stream):
    first, second = read_exact(stream, 2)
    if first & 0x70 or not second & 0x80:
        raise ValueError("unsupported extension or unmasked client frame")
    opcode = first & 15
    size = second & 127
    if size == 126:
        size = struct.unpack("!H", read_exact(stream, 2))[0]
    elif size == 127:
        size = struct.unpack("!Q", read_exact(stream, 8))[0]
    if size > MAX_MESSAGE or (opcode >= 8 and (size > 125 or not first & 0x80)):
        raise ValueError("WebSocket frame exceeds its budget")
    mask = read_exact(stream, 4)
    payload = read_exact(stream, size)
    return bool(first & 0x80), opcode, bytes(byte ^ mask[i % 4] for i, byte in enumerate(payload))


def write_frame(stream, opcode, payload):
    size = len(payload)
    header = bytes([0x80 | opcode])
    if size < 126:
        header += bytes([size])
    elif size <= 65535:
        header += b"\x7e" + struct.pack("!H", size)
    else:
        header += b"\x7f" + struct.pack("!Q", size)
    stream.write(header + payload)
    stream.flush()


class Engine:
    def __init__(self):
        env = dict(os.environ)
        if os.name == "nt":
            env.setdefault("RUSTUP_TOOLCHAIN", "stable-x86_64-pc-windows-msvc")
        subprocess.run(["cargo", "build", "--locked", "--bin", "irui-liveview-socket"],
                       cwd=HERE, env=env, check=True, timeout=180)
        target = Path(env.get("CARGO_TARGET_DIR", HERE / "target"))
        if not target.is_absolute():
            target = HERE / target
        binary = target / "debug" / ("irui-liveview-socket.exe" if os.name == "nt" else "irui-liveview-socket")
        self.process = subprocess.Popen([str(binary)], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.worker = ThreadPoolExecutor(max_workers=1)

    def _exchange(self, opcode, session, payload):
        self.process.stdin.write(bytes([opcode]) + struct.pack("<QI", session, len(payload)) + payload)
        self.process.stdin.flush()
        size = struct.unpack("<I", read_exact(self.process.stdout, 4))[0]
        if size > 4 * MAX_MESSAGE:
            raise ValueError("Rust reply exceeds its budget")
        return read_exact(self.process.stdout, size)

    def exchange(self, opcode, session, payload=b""):
        future = self.worker.submit(self._exchange, opcode, session, payload)
        try:
            return future.result(timeout=5)
        except FutureTimeout as error:
            self.process.kill()
            raise TimeoutError("Rust app did not reply within five seconds") from error

    def close(self):
        self.process.stdin.close()
        try:
            self.process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait(timeout=5)
        self.worker.shutdown(wait=True, cancel_futures=True)


class Server(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, engine):
        super().__init__(("127.0.0.1", 0), Handler)
        self.engine = engine
        self.host_name = f"127.0.0.1:{self.server_port}"
        self.origin = f"http://{self.host_name}"
        self.lock = threading.Lock()
        self.clients = {}
        self.next_session = 1


class Handler(BaseHTTPRequestHandler):
    def setup(self):
        self.request.settimeout(120)
        super().setup()

    def do_GET(self):
        if self.headers.get("Host") != self.server.host_name:
            return self.send_error(403)
        if self.path == "/ws":
            return self.websocket()
        files = {"/": (HERE / "socket.html", "text/html; charset=utf-8"),
                 "/irui_liveview.js": (CLIENT / "irui_liveview.js", "text/javascript"),
                 "/irui_wire.js": (CLIENT / "irui_wire.js", "text/javascript")}
        if self.path not in files:
            return self.send_error(404)
        path, mime = files[self.path]
        body = path.read_bytes()
        self.send_response(200)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        if self.headers.get("Host") != self.server.host_name or self.headers.get("Origin") != self.server.origin:
            return self.send_error(403)
        if self.path != "/shutdown" or self.headers.get("Content-Length", "0") != "0":
            return self.send_error(404)
        self.send_response(204)
        self.end_headers()
        threading.Thread(target=self.server.shutdown, daemon=True).start()

    def websocket(self):
        if self.headers.get("Origin") != self.server.origin:
            return self.send_error(403)
        try:
            key = self.headers.get("Sec-WebSocket-Key", "").encode("ascii")
            if len(base64.b64decode(key, validate=True)) != 16:
                raise ValueError("invalid WebSocket key")
        except (ValueError, UnicodeError, binascii.Error):
            return self.send_error(400)
        if (self.headers.get("Upgrade", "").lower() != "websocket"
                or "upgrade" not in [part.strip().lower() for part in self.headers.get("Connection", "").split(",")]
                or self.headers.get("Sec-WebSocket-Version") != "13"):
            return self.send_error(400)
        with self.server.lock:
            if len(self.server.clients) >= 16:
                return self.send_error(503, "16-client limit reached")
            session = self.server.next_session
            self.server.next_session += 1
            first = self.server.engine.exchange(0, session)
            if first.startswith(b"IRUX"):
                return self.send_error(503, "Rust session unavailable")
            self.send_response(101)
            self.send_header("Upgrade", "websocket")
            self.send_header("Connection", "Upgrade")
            self.send_header("Sec-WebSocket-Accept", base64.b64encode(hashlib.sha1(key + GUID).digest()).decode("ascii"))
            self.end_headers()
            self.server.clients[session] = self.wfile
            write_frame(self.wfile, 2, first)
        self.close_connection = True
        fragments = bytearray()
        fragmenting = False
        try:
            while True:
                final, opcode, payload = read_frame(self.rfile)
                if opcode == 8:
                    with self.server.lock:
                        write_frame(self.wfile, 8, payload)
                    break
                if opcode == 9:
                    with self.server.lock:
                        write_frame(self.wfile, 10, payload)
                    continue
                if opcode == 10:
                    continue
                if opcode == 2 and not fragmenting:
                    fragments = bytearray(payload)
                elif opcode == 0 and fragmenting:
                    fragments.extend(payload)
                else:
                    raise ValueError("expected binary WebSocket message")
                if len(fragments) > MAX_MESSAGE:
                    raise ValueError("WebSocket message exceeds its budget")
                fragmenting = not final
                if not final:
                    continue
                with self.server.lock:
                    response = self.server.engine.exchange(1, session, bytes(fragments))
                    if response:
                        write_frame(self.wfile, 2, response)
                    for peer, stream in list(self.server.clients.items()):
                        # Rejected numbered edits still queue an acknowledgement.
                        if peer == session and not response.startswith(b"IRUX"):
                            continue
                        pending = self.server.engine.exchange(2, peer)
                        if pending:
                            try:
                                write_frame(stream, 2, pending)
                            except OSError:
                                self.server.clients.pop(peer, None)
                                self.server.engine.exchange(3, peer)
        except (OSError, EOFError, ValueError, TimeoutError) as error:
            self.log_error("WebSocket session ended: %s", error)
        finally:
            with self.server.lock:
                self.server.clients.pop(session, None)
                self.server.engine.exchange(3, session)


if __name__ == "__main__":
    engine = Engine()
    try:
        with Server(engine) as server:
            print(server.origin, flush=True)
            try:
                server.serve_forever()
            except KeyboardInterrupt:
                pass
    finally:
        engine.close()
