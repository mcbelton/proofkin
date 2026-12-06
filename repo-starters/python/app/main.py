"""Runs the service: `python -m app.main` (PORT sets the port, 8000 by default)."""

import json
import os
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse


def greet(name: str) -> str:
    """What the service says to `name` (anyone, when it's blank)."""
    who = (name or "").strip() or "world"
    return f"Hello, {who}!"


class Handler(BaseHTTPRequestHandler):
    def do_GET(self) -> None:
        url = urlparse(self.path)
        if url.path == "/health":
            self.answer(200, {"status": "ok"})
        elif url.path == "/hello":
            name = parse_qs(url.query).get("name", [""])[0]
            self.answer(200, {"message": greet(name)})
        else:
            self.answer(404, {"error": "not found"})

    def answer(self, status: int, body: dict) -> None:
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, format: str, *args: object) -> None:
        pass


def serve(port: int) -> ThreadingHTTPServer:
    return ThreadingHTTPServer(("127.0.0.1", port), Handler)


def main() -> None:
    port = int(os.environ.get("PORT", "8000"))
    server = serve(port)
    print(f"Listening on http://127.0.0.1:{port}")
    server.serve_forever()


if __name__ == "__main__":
    main()
