#!/usr/bin/env bash
# Smoke-test the example against a tiny mock muSnuS API.
set -euo pipefail
cd "$(dirname "$0")"
export PYTHONPATH="$(cd ../../sdk/python && pwd)${PYTHONPATH:+:$PYTHONPATH}"

tmp="$(mktemp -d)"
cat > "$tmp/mock.py" <<'PY'
import http.server
import json

store = {}


class Handler(http.server.BaseHTTPRequestHandler):
    def send_json(self, code, obj):
        body = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path.startswith("/api/variables/"):
            name = self.path.rsplit("/", 1)[-1]
            self.send_json(200, {"ok": True, "variable": {"name": name, "value": store.get(name, "")}})
        else:
            self.send_json(404, {"ok": False, "error": "not found"})

    def do_POST(self):
        length = int(self.headers.get("Content-Length", 0))
        body = json.loads(self.rfile.read(length) or "{}")
        if self.path == "/api/variables":
            store[body["name"]] = body["value"]
            self.send_json(200, {"ok": True, "data": body["value"]})
        else:
            self.send_json(404, {"ok": False, "error": "not found"})

    def log_message(self, *args):
        pass


http.server.HTTPServer(("127.0.0.1", 8899), Handler).serve_forever()
PY

python3 "$tmp/mock.py" &
pid=$!
trap 'kill $pid 2>/dev/null || true' EXIT
sleep 1

run() {
  MUSNS_API_URL=http://127.0.0.1:8899 MUSNS_API_KEY=test \
    MUSNS_MODULE_NAME=notes MUSNS_MODULE_ID=1 python3 main.py
}

added="$(printf '%s\n' '{"id":1,"function":"add","args":{"title":"first","body":"hello"}}' | run)"
listed="$(printf '%s\n' '{"id":2,"function":"list","args":{}}' | run)"
printf '%s\n%s\n' "$added" "$listed"

echo "$added" | grep -q '"count": *1'
echo "$listed" | grep -q '"first"'
echo "example test: ok"