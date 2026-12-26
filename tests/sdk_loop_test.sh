#!/usr/bin/env bash
# Compare the Python and Rust SDK request loops on the same cases.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
export PYTHONPATH="$ROOT/sdk/python${PYTHONPATH:+:$PYTHONPATH}"

cat > "$TMP/sdk_mod.py" <<'PY'
import musns

@musns.function
def greet(who: str = "world"):
    return {"reply": f"Hello {who}"}

@musns.function
def add(a: int, b: int):
    return {"sum": a + b}

@musns.function
def maybe(flag: bool = False, ratio: float = 1.0):
    return {"flag": flag, "ratio": ratio}

@musns.function
def noisy():
    print("PRINT_MARKER")
    return {"ok": True}

@musns.function
def api_error():
    return {"value": musns.get_var("missing")}

musns.run()
PY

cat > "$TMP/Cargo.toml" <<EOF
[package]
name = "sdk-harness"
version = "0.1.0"
edition = "2021"

[[bin]]
name = "sdk-harness"
path = "src/main.rs"

[dependencies]
musns-sdk = { path = "$ROOT/sdk/rust" }
serde_json = "1"
EOF
mkdir -p "$TMP/src"
cat > "$TMP/src/main.rs" <<'RS'
use serde_json::json;

fn main() {
    musns_sdk::run(|function, args| match function {
        "greet" => Ok(json!({"reply": format!("Hello {}", args.str_or("who", "world"))})),
        "add" => Ok(json!({"sum": args.int("a")? + args.int("b")?})),
        "maybe" => Ok(json!({"flag": args.bool("flag")?, "ratio": args.float("ratio")?})),
        "noisy" => {
            eprintln!("PRINT_MARKER");
            Ok(json!({"ok": true}))
        }
        "api_error" => musns_sdk::get_var("missing").map(|_| json!({})),
        other => Err(format!("unknown function '{other}'")),
    });
}
RS

cargo build --quiet --manifest-path "$TMP/Cargo.toml"

python3 - <<'PY' &
from http.server import BaseHTTPRequestHandler, HTTPServer
import json

class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        body = json.dumps({"ok": False, "error": "boom"}).encode()
        self.send_response(404)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    do_POST = do_GET
    def log_message(self, *args):
        pass

HTTPServer(("127.0.0.1", 8893), Handler).serve_forever()
PY
FAKE_PID=$!
trap 'kill $FAKE_PID 2>/dev/null || true; rm -rf "$TMP"' EXIT
export MUSNS_API_URL=http://127.0.0.1:8893

cat > "$TMP/requests.txt" <<'JSON'
{"function":"greet","args":{"who":"Ana"}}
{"function":"greet","args":{}}
{"function":"add","args":{"a":1,"b":2}}
{"function":"add","args":{"a":1}}
{"function":"add","args":{"a":"x","b":2}}
{"function":"maybe","args":{"flag":"true","ratio":"2.5"}}
{"function":"greet","args":{"who":"Ann","extra":1}}
{"function":"noisy","args":{}}
{"function":"nope","args":{}}
not json
{"function":"api_error","args":{}}
JSON

run_case() { # $1=python|rust, $2=request line
  if [ "$1" = python ]; then
    python3 "$TMP/sdk_mod.py"
  else
    "$TMP/target/debug/sdk-harness"
  fi <<< "$2"
}

fail=0
n=0
while IFS= read -r line; do
  n=$((n + 1))
  py=$(run_case python "$line" 2>"$TMP/py.err")
  rs=$(run_case rust "$line" 2>"$TMP/rs.err")
  py_ok=$(jq -r '.ok' <<<"$py")
  rs_ok=$(jq -r '.ok' <<<"$rs")
  if [ "$py_ok" != "$rs_ok" ]; then
    echo "FAIL case $n ok: python=$py_ok rust=$rs_ok ($line)"
    echo "  python: $py"
    echo "  rust:   $rs"
    fail=1
    continue
  fi
  if [ "$py_ok" = "true" ]; then
    if ! jq -e --argjson py "$py" --argjson rs "$rs" '.data == $rs.data' <<<"$py" >/dev/null; then
      echo "FAIL case $n data: python=$py rust=$rs"
      fail=1
    fi
  else
    # Error text differs by language (JSON parser messages); both must fail,
    # and the API-error case must carry the server's message.
    if [ "$line" = '{"function":"api_error","args":{}}' ]; then
      if ! jq -e '.error == "boom"' <<<"$py" >/dev/null || ! jq -e '.error == "boom"' <<<"$rs" >/dev/null; then
        echo "FAIL case $n api error: python=$py rust=$rs"
        fail=1
      fi
    fi
  fi
  if grep -q PRINT_MARKER "$TMP/py.err" || grep -q PRINT_MARKER "$TMP/rs.err"; then
    if ! grep -q PRINT_MARKER "$TMP/py.err" || ! grep -q PRINT_MARKER "$TMP/rs.err"; then
      echo "FAIL case $n stray print did not go to stderr"
      fail=1
    fi
  fi
done < "$TMP/requests.txt"

[ "$fail" = "0" ] && echo "ok: both SDK request loops match on $n cases"
exit "$fail"