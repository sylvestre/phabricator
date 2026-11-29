#!/usr/bin/env python3
"""A fake HTTP service for the development stack, at http://fake-http.test
(port 80), which the task classes calling other services (Review Helper,
Herald webhooks) are pointed at when `rust/scripts/worker-parity.py`
compares PHP's and Rust's workers:

    docker compose -f docker-compose.yml -f rust/docker-compose.rust.yml up -d fake-http

It records every request and answers from the path, whatever the method:

    /ok/...              200 {"message":"Queued","status":"queued"}
    /status/<code>/...   <code> {"error_message":"Rejected by fake-http"}
    /text/...            200 "not JSON" (text/plain)
    /list/...            200 []
    /slow/<seconds>/...  waits, then 200 as /ok/ (for timeouts)
    anything else        404

`GET /__requests__` returns the recorded requests as a JSON list, oldest
first, and forgets them (it is not recorded itself): each has the method,
the path, the headers the workers set (`Content-Type`, `Authorization`,
`User-Agent`, `Origin`, `Host`, `X-Phabricator-Webhook-Signature`) and the
body. `worker-parity.py --fake-http` reads it after each side's run, so
both sides' requests are compared. FAKE_HTTP_PORT changes the port, to run
it by hand.
"""

import json
import os
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

# The headers which say what the workers sent; cURL's and reqwest's own
# (Accept, Content-Length, Connection...) are not compared.
HEADERS = ("content-type", "authorization", "user-agent", "origin", "host",
           "x-phabricator-webhook-signature")

LOCK = threading.Lock()
REQUESTS = []


class Handler(BaseHTTPRequestHandler):
    server_version = "fake-http"

    def answer(self, status, body, content_type="application/json"):
        data = body if isinstance(body, bytes) else json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(data)

    def handle_any(self):
        path = self.path.split("?", 1)[0]
        if path == "/__requests__" and self.command == "GET":
            with LOCK:
                recorded = list(REQUESTS)
                REQUESTS.clear()
            self.answer(200, recorded)
            return
        length = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(length).decode("utf-8", "replace")
        with LOCK:
            REQUESTS.append({
                "method": self.command,
                "path": self.path,
                "headers": {name: self.headers.get(name) for name in HEADERS
                            if self.headers.get(name) is not None},
                "body": body,
            })
        parts = path.strip("/").split("/")
        kind = parts[0]
        if kind == "ok":
            self.answer(200, {"message": "Queued", "status": "queued"})
        elif kind == "status" and len(parts) > 1 and parts[1].isdigit():
            self.answer(int(parts[1]),
                        {"error_message": "Rejected by fake-http"})
        elif kind == "text":
            self.answer(200, b"not JSON", "text/plain")
        elif kind == "list":
            self.answer(200, [])
        elif kind == "slow" and len(parts) > 1 and parts[1].isdigit():
            time.sleep(int(parts[1]))
            self.answer(200, {"message": "Queued", "status": "queued"})
        else:
            self.answer(404, {"error": True, "message": "Not found."})

    do_GET = handle_any
    do_POST = handle_any
    do_PUT = handle_any
    do_DELETE = handle_any

    def log_message(self, format, *args):
        super().log_message(format, *args)


if __name__ == "__main__":
    port = int(os.environ.get("FAKE_HTTP_PORT", "80"))
    ThreadingHTTPServer(("", port), Handler).serve_forever()
