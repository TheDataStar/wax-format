"""A stand-in add-on for the browser check (docs/addon-platform.md §8): on
127.0.0.1 PORT, it answers every page with what the box told it about the
person, so the check can see the headers deltd sets and the ones it drops.

    python3 -I addon.py PORT
"""
import html
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import unquote


class Page(BaseHTTPRequestHandler):
    def do_GET(self):
        h = self.headers
        name = unquote(h.get("X-DeltOS-Name", ""))
        rows = [
            ("who", f"Signed in as {name}" if name else "Nobody"),
            ("profile", h.get("X-DeltOS-Profile", "")),
            ("perms", h.get("X-DeltOS-Permissions", "")),
            ("secure", h.get("X-DeltOS-Secure", "")),
            ("proto", h.get("X-Forwarded-Proto", "")),
            ("cookies", h.get("Cookie", "")),
            ("path", self.path),
        ]
        body = "<!doctype html><meta charset=utf-8><title>Stand-in add-on</title><h1>Stand-in add-on</h1>" + "".join(
            f'<p id="{k}">{html.escape(v)}</p>' for k, v in rows
        )
        b = body.encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(b)))
        self.send_header("Set-Cookie", "own=1; Path=/; HttpOnly")
        self.end_headers()
        self.wfile.write(b)

    def log_message(self, *a):
        pass


ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Page).serve_forever()
