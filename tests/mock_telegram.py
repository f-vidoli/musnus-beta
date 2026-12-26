# Minimal Telegram Bot API stand-in for the smoke test: accepts getUpdates,
# sendMessage/webhook calls, logs them, and returns canned JSON. It does not
# implement authentication or long polling; the bot starts a polling session.
import json
import os
from http.server import BaseHTTPRequestHandler, HTTPServer

PORT = int(os.environ.get("MOCK_PORT", "8899"))
SENT_LOG = os.environ.get("SENT_LOG", "sent.log")
TEXT = os.environ.get("MOCK_UPDATE", '/call adder add {"a":40,"b":2}')
# MOCK_UPDATES can supply a JSON array for multi-step flows (login + command).
UPDATES = json.loads(os.environ["MOCK_UPDATES"]) if os.environ.get("MOCK_UPDATES") else [
    {"update_id": 1, "message": {"chat": {"id": 77}, "text": TEXT}}
]
served = False


class Handler(BaseHTTPRequestHandler):
    def send_json(self, obj, code=200):
        data = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        global served
        if self.path.startswith("/bot") and "/getUpdates" in self.path:
            batch = UPDATES if not served else []
            served = True
            self.send_json({"ok": True, "result": batch})
        else:
            self.send_json({"ok": False, "error": "not found"}, 404)

    def do_POST(self):
        global served
        length = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(length)
        if "/getUpdates" in self.path:
            batch = UPDATES if not served else []
            served = True
            self.send_json({"ok": True, "result": batch})
            return
        with open(SENT_LOG, "ab") as handle:
            handle.write(body + b"\n")
        self.send_json({"ok": True, "result": {"message_id": 1}})

    def log_message(self, *args):
        pass


if __name__ == "__main__":
    HTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
