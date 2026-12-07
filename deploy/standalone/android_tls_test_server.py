#!/usr/bin/env python3
"""Stage 4 PR C2: the local HTTPS test server of the Android emulator job (owner decision C2 A7). Test certificates
only (build-android-emulator.sh generates them per run). Three ports: a localhost certificate signed by the test CA
(trusted by the debug build for localhost only), the test CA's certificate for another host name, and an untrusted
self-signed localhost certificate. TLS 1.2 or later. /log returns what the server saw of earlier requests (method,
path, lower-case headers, protocol) so the device checks what it sent."""
import gzip
import json
import socketserver
import ssl
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler

LOG = []
LOCK = threading.Lock()


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def send(self, code, body=b"", headers=()):
        self.send_response(code)
        for k, v in headers:
            self.send_header(k, v)
        if not any(k.lower() in ("content-length", "transfer-encoding") for k, _ in headers):
            self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        if body:
            self.wfile.write(body)

    def chunked(self, total):
        self.send_response(200)
        self.send_header("Transfer-Encoding", "chunked")
        self.send_header("Connection", "close")
        self.end_headers()
        left = total
        while left > 0:
            n = min(4096, left)
            self.wfile.write(b"%x\r\n" % n + b"\0" * n + b"\r\n")
            left -= n
        self.wfile.write(b"0\r\n\r\n")

    def do_GET(self):
        if self.path != "/log":
            with LOCK:
                LOG.append({"path": self.path, "headers": {k.lower(): v for k, v in self.headers.items()}, "tls": self.connection.version()})
        p, port = self.path, self.server.server_address[1]
        if p == "/log":
            with LOCK:
                body = json.dumps(LOG).encode()
            self.send(200, body, [("Content-Type", "application/json")])
        elif p in ("/ok", "/after-cookie"):
            self.send(200, b"{}", [("Content-Type", "application/json")])
        elif p == "/cookie":
            self.send(200, b"{}", [("Set-Cookie", "track=1; Path=/")])
        elif p == "/redirect":
            self.send(302, headers=[("Location", f"https://localhost:{port}/ok")])
        elif p == "/insecure":
            self.send(301, headers=[("Location", f"http://localhost:{port}/ok")])
        elif p == "/big":
            self.send(200, b"\0" * 70000)
        elif p == "/chunked":
            self.chunked(70000)
        elif p == "/exact":
            self.chunked(65536)
        elif p == "/gzip":
            self.send(200, gzip.compress(b"{}"), [("Content-Encoding", "gzip")])
        elif p == "/hugeheader":
            # One response header of 2 MiB (the platform's HTTP stack does not bound headers; the app's socket does).
            self.send_response(200)
            self.send_header("X-Big", "a" * (2 * 1024 * 1024))
            self.send_header("Content-Length", "2")
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(b"{}")
        elif p == "/hugebody":
            self.send(200, b"\0" * (10 * 1024 * 1024))
        elif p == "/slow":
            time.sleep(20)
            self.send(200, b"{}")
        elif p == "/slowbody":
            # Headers at once, then the body stalls: a failure after the server answered.
            self.send_response(200)
            self.send_header("Content-Length", "2")
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.flush()
            time.sleep(20)
            self.wfile.write(b"{}")
        else:
            self.send(404)


class Server(socketserver.ThreadingMixIn, socketserver.TCPServer):
    daemon_threads = True
    allow_reuse_address = True

    def handle_error(self, request, client_address):
        pass  # refused handshakes and clients that hang up on purpose are expected here


def serve(port, cert, key):
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.minimum_version = ssl.TLSVersion.TLSv1_2
    ctx.load_cert_chain(cert, key)
    s = Server(("127.0.0.1", port), Handler)
    s.socket = ctx.wrap_socket(s.socket, server_side=True)
    threading.Thread(target=s.serve_forever, daemon=True).start()
    return s.server_address[1]


if __name__ == "__main__":
    d = sys.argv[1]
    # A base port (the emulator job forwards 8443-8445), or 0: three free ports chosen by the system (host tests).
    base = int(sys.argv[2]) if len(sys.argv) > 2 else 8443
    pick = (lambda k: 0) if base == 0 else (lambda k: base + k)
    ports = [serve(pick(0), f"{d}/localhost.pem", f"{d}/localhost.key"),
             serve(pick(1), f"{d}/untrusted.pem", f"{d}/untrusted.key"),
             serve(pick(2), f"{d}/other.example.test.pem", f"{d}/other.example.test.key")]
    print("serving " + " ".join(map(str, ports)), flush=True)
    while True:
        time.sleep(3600)
