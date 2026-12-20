"""A stub of the box runtime for scripts/test-box-setup.sh.

Usage: box-stub-runtime.py <port-file>

Listens on a free loopback port (written to <port-file>) and answers what
`rig box setup` asks the runtime: `GET /healthz`, `POST /v1/tokens` with a
64-hex administrative bearer (mints `rigjwt1.stub.<n>`), and `GET /v1/tokens`
with a minted token (its own listing; anything else is 401).
"""

import http.server
import json
import re
import sys

minted = {}


class Stub(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def answer(self, status, body=None):
        data = json.dumps(body).encode() if body is not None else b""
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def bearer(self):
        return self.headers.get("Authorization", "").removeprefix("Bearer ")

    def do_GET(self):
        if self.path == "/healthz":
            return self.answer(200, {"ok": True, "service": "rig-runtime", "version": "stub"})
        if self.path == "/v1/tokens" and self.bearer() in minted:
            scopes = minted[self.bearer()]
            return self.answer(200, {"tokens": [{"id": "t", "scopes": scopes, "revoked": False}]})
        self.answer(401)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.path != "/v1/tokens" or not re.fullmatch(r"[0-9a-f]{64}", self.bearer()):
            return self.answer(401)
        token = f"rigjwt1.stub.{len(minted) + 1}"
        minted[token] = body["scopes"]
        self.answer(201, {"id": f"t{len(minted)}", "token": token})


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Stub)
with open(sys.argv[1], "w") as port_file:
    port_file.write(str(server.server_address[1]))
server.serve_forever()
