#!/usr/bin/env bash
# End-to-end smoke test: builds (or accepts binaries), starts a temporary server
# and bot, then exercises entries, modules, installs, outputs, and the Telegram
# round-trip. Set MUSNS_SERVER_BIN/MUSNS_BOT_BIN to test a specific build.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="${MUSNS_SERVER_BIN:-$ROOT/target/debug/musns-server}"
BOT="${MUSNS_BOT_BIN:-$ROOT/target/debug/musns-bot}"
PORT="${PORT:-18787}"
MOCK_PORT="${MOCK_PORT:-18899}"
BASE="http://127.0.0.1:$PORT"
TMP="$(mktemp -d)"
SERVER_PID=""
MOCK_PID=""

cleanup() {
  [ -n "$SERVER_PID" ] && kill "$SERVER_PID" 2>/dev/null || true
  [ -n "$MOCK_PID" ] && kill "$MOCK_PID" 2>/dev/null || true
  rm -rf "$TMP"
}
trap cleanup EXIT

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

check_json() {
  local description="$1"
  local expression="$2"
  local actual="$3"
  if ! echo "$actual" | jq -e "$expression" >/dev/null 2>&1; then
    echo "FAIL: $description" >&2
    echo "expression: $expression" >&2
    echo "actual: $actual" >&2
    exit 1
  fi
  echo "ok: $description"
}

if [[ "$BIN" == */release/* || "$BOT" == */release/* ]]; then
  cargo build --release --quiet
else
  cargo build --quiet
fi

mkdir -p "$TMP/data"
MUSNS_RUN_BOT=0 TELEGRAM_BOT_TOKEN=smoketoken "$BIN" --root "$ROOT" --addr 127.0.0.1:$PORT --data "$TMP/data" --db "$TMP/data/mu.db" \
  >"$TMP/server.log" 2>&1 &
SERVER_PID=$!

for _ in $(seq 1 600); do
  if curl -sf "$BASE/api/health" >/dev/null; then break; fi
  sleep 0.2
done
curl -sf "$BASE/api/health" >/dev/null || fail "server did not become healthy"

SITE=$(jq -r .site "$TMP/data/keys.json")
ADMIN=$(jq -r .admin "$TMP/data/keys.json")
BOT_KEY=$(jq -r .bot "$TMP/data/keys.json")

# Create a normal user and let the bot log in as that user for private/call
# commands; this exercises the username/password/session path end to end.
REGISTER=$(curl -s -X POST "$BASE/api/register" \
  -H 'Content-Type: application/json' \
  -d '{"username":"alice","password":"secret123"}')
check_json "register user" '.ok == true and .username == "alice"' "$REGISTER"
ALICE_TOKEN=$(echo "$REGISTER" | jq -r '.token')
check_json "registered user can read private" \
  '.ok == true' "$(curl -s "$BASE/api/entries?visibility=private" -H "Authorization: Bearer $ALICE_TOKEN")"
check_json "registered user can subscribe" \
  '.ok == true' "$(curl -s -X POST "$BASE/api/subscriptions/counter" -H "Authorization: Bearer $ALICE_TOKEN")"
check_json "registered user can create private entry" \
  '.ok == true and .entry.visibility == "private"' "$(curl -s -X POST "$BASE/api/entries" \
  -H "Authorization: Bearer $ALICE_TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"title":"Alice private","body":"hello","visibility":"private"}')"

# Single-use Telegram sync code: user generates, only bot/admin can redeem, and
# the code stops working immediately after one redemption.
LINK_RESP=$(curl -s -X POST "$BASE/api/link/code" -H "Authorization: Bearer $ALICE_TOKEN")
check_json "user generates single-use link code" '.ok == true and (.code | length == 9)' "$LINK_RESP"
LINK_CODE=$(echo "$LINK_RESP" | jq -r '.code')
CODE=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/api/link/redeem" \
  -H "Authorization: Bearer $SITE" -H 'Content-Type: application/json' \
  -d "$(jq -n --arg c "$LINK_CODE" '{code:$c}')")
[ "$CODE" = "403" ] || fail "non-bot redeemed link code ($CODE), expected 403"
REDEEM=$(curl -s -X POST "$BASE/api/link/redeem" \
  -H "Authorization: Bearer $BOT_KEY" -H 'Content-Type: application/json' \
  -d "$(jq -n --arg c "$LINK_CODE" '{code:$c}')")
check_json "bot redeems single-use link code" '.ok == true and .username == "alice" and (.token | length > 0)' "$REDEEM"
CODE=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/api/link/redeem" \
  -H "Authorization: Bearer $BOT_KEY" -H 'Content-Type: application/json' \
  -d "$(jq -n --arg c "$LINK_CODE" '{code:$c}')")
[ "$CODE" = "403" ] || fail "reused link code returned $CODE, expected 403"
echo "ok: single-use Telegram sync code works and cannot be reused"

check_json "public list starts empty" '.entries | length == 0' \
  "$(curl -s "$BASE/api/entries?visibility=public")"

# Public read/write plus scope enforcement: anonymous public access, private
# isolation, and readonly-key limits.
PUBLIC=$(curl -s -X POST "$BASE/api/entries" \
  -H "Authorization: Bearer $ADMIN" \
  -H 'Content-Type: application/json' \
  -d '{"title":"Public note","body":"Visible to everyone","visibility":"public"}')
check_json "create public entry" '.ok == true and .entry.visibility == "public"' "$PUBLIC"
PUBLIC_ID=$(echo "$PUBLIC" | jq -r .entry.id)

PRIVATE=$(curl -s -X POST "$BASE/api/entries" \
  -H "Authorization: Bearer $ADMIN" \
  -H 'Content-Type: application/json' \
  -d '{"title":"Private note","body":"Only for keys with read:private","visibility":"private"}')
check_json "create private entry" '.ok == true and .entry.visibility == "private"' "$PRIVATE"
PRIVATE_ID=$(echo "$PRIVATE" | jq -r .entry.id)

CODE=$(curl -s -o /dev/null -w '%{http_code}' "$BASE/api/entries/$PRIVATE_ID")
[ "$CODE" = "403" ] || fail "private entry without key returned $CODE, expected 403"
echo "ok: private entry requires a key"

CODE=$(curl -s -o /dev/null -w '%{http_code}' "$BASE/api/entries/$PRIVATE_ID" \
  -H "Authorization: Bearer $SITE")
[ "$CODE" = "200" ] || fail "private entry with site key returned $CODE, expected 200"
echo "ok: private entry readable with read:private"

READONLY=$("$BIN" key --db "$TMP/data/mu.db" --label readonly --scopes read:public \
  | sed -n 's/^created API key .*: //p')
[ -n "$READONLY" ] || fail "could not create readonly key"

CODE=$(curl -s -o /dev/null -w '%{http_code}' "$BASE/api/entries?visibility=private" \
  -H "Authorization: Bearer $READONLY")
[ "$CODE" = "403" ] || fail "readonly key read private entries ($CODE)"
echo "ok: readonly key cannot read private entries"

CODE=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/api/entries" \
  -H "Authorization: Bearer $READONLY" \
  -H 'Content-Type: application/json' \
  -d '{"title":"nope"}')
[ "$CODE" = "403" ] || fail "readonly key wrote an entry ($CODE)"
echo "ok: readonly key cannot write entries"

# Output and developer modules are hidden from anonymous/non-admin users; admins still see them.
MODULES_ANON=$(curl -s "$BASE/api/modules")
for name in card calc guide; do
  check_json "anonymous sees input module: $name" \
    "[.modules[].name] | index(\"$name\") != null" "$MODULES_ANON"
done
for name in site telegram ticker; do
  check_json "anonymous cannot see hidden module: $name" \
    "[.modules[].name] | index(\"$name\") == null" "$MODULES_ANON"
done

MODULES_ADMIN=$(curl -s "$BASE/api/modules" -H "Authorization: Bearer $ADMIN")
for name in site telegram card calc guide ticker; do
  check_json "admin sees module: $name" \
    "[.modules[].name] | index(\"$name\") != null" "$MODULES_ADMIN"
done

# calc has no ui block; its labels/prompts/options come from function parameters.
CALC_UI=$(echo "$MODULES_ADMIN" | jq '.modules[] | select(.name=="calc")')
check_json "calc derived UI uses parameter metadata" \
  '.ui.actions[] | select(.id=="add") | .fields[0] | ((.label | length) > 0) and ((.prompt | length) > 0) and .required == true' \
  "$CALC_UI"
check_json "calc derived UI keeps options" \
  '.ui.actions[] | select(.id=="temp") | .fields[1].options | map(.value) == ["c","f"]' \
  "$CALC_UI"

# card.page publishes an HTML feed item; the page calls module functions through the normal API.
curl -s -X POST "$BASE/api/modules/card/call" \
  -H "Authorization: Bearer $ADMIN" -H 'Content-Type: application/json' \
  -d '{"function":"page","args":{}}' >/dev/null
check_json "card page is in the public feed" \
  '[.public[] | select(.module == "card" and .format == "html")] | length >= 1' \
  "$(curl -s "$BASE/api/feed")"
check_json "card page calls the module API" \
  '[.public[] | select(.module == "card" and .format == "html")][0].body | contains("/api/modules/")' \
  "$(curl -s "$BASE/api/feed")"

# card.note and card.page replace the module's latest HTML item.
curl -s -X POST "$BASE/api/modules/card/call" \
  -H "Authorization: Bearer $ADMIN" -H 'Content-Type: application/json' \
  -d '{"function":"note","args":{"title":"Hi","body":"Alice"}}' >/dev/null
curl -s -X POST "$BASE/api/modules/card/call" \
  -H "Authorization: Bearer $ADMIN" -H 'Content-Type: application/json' \
  -d '{"function":"page","args":{}}' >/dev/null
CARD_COUNT=$(curl -s "$BASE/api/feed" | jq '[.public[] | select(.module == "card")] | length')
check_json "card events replace the latest item" ". == 1" "$CARD_COUNT"
check_json "card board is served as HTML" \
  '([.boards[] | select(.name == "card") | {format, markdown}] | .[0]) as $b
   | $b.format == "html" and ($b.markdown | contains("<!doctype html>"))' \
  "$(curl -s "$BASE/api/events")"

SUBS_ADD=$(curl -s -X POST "$BASE/api/subscriptions/card" -H "Authorization: Bearer $SITE")
check_json "subscribe input module" '.ok == true and .module.name == "card"' "$SUBS_ADD"

SUBS_LIST=$(curl -s "$BASE/api/subscriptions" -H "Authorization: Bearer $SITE")
check_json "subscription is listed" '[.subscriptions[].name] | index("card") != null' "$SUBS_LIST"

CODE=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/api/subscriptions/site" -H "Authorization: Bearer $SITE")
[ "$CODE" = "404" ] || fail "subscribing to hidden output as user returned $CODE, expected 404"
CODE=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/api/subscriptions/site" -H "Authorization: Bearer $ADMIN")
[ "$CODE" = "400" ] || fail "subscribing to output as admin returned $CODE, expected 400"
echo "ok: outputs hidden from users and cannot be subscribed"

SUBS_DEL=$(curl -s -X DELETE "$BASE/api/subscriptions/card" -H "Authorization: Bearer $SITE")
check_json "unsubscribe" '.ok == true and .removed == true' "$SUBS_DEL"

SUBS_EMPTY=$(curl -s "$BASE/api/subscriptions" -H "Authorization: Bearer $SITE")
check_json "subscriptions empty after remove" '.subscriptions | length == 0' "$SUBS_EMPTY"

CARD_CALL=$(curl -s -X POST "$BASE/api/modules/card/call" \
  -H "Authorization: Bearer $SITE" \
  -H 'Content-Type: application/json' \
  -d '{"function":"note","args":{"title":"Site","body":"Works"}}')
check_json "card module callable by a site user" '.ok == true and .data.feed_id != null' "$CARD_CALL"
check_json "card call produced an HTML feed item" \
  '[.public[] | select(.module == "card" and .format == "html")] | length >= 1' \
  "$(curl -s "$BASE/api/feed")"

# Three output modes: fallback (plain JSON), abstract (frontend-neutral), and
# output-dependent (native payloads per frontend, selectable by caller).
CARD_FALLBACK=$(curl -s -X POST "$BASE/api/modules/card/call" \
  -H "Authorization: Bearer $SITE" -H 'Content-Type: application/json' \
  -d '{"function":"ping","args":{}}')
check_json "fallback output envelope" '.output.mode == "fallback" and .output.payload.pong == true' "$CARD_FALLBACK"

CARD_ABSTRACT=$(curl -s -X POST "$BASE/api/modules/card/call" \
  -H "Authorization: Bearer $SITE" -H 'Content-Type: application/json' \
  -d '{"function":"abstract_note","args":{"title":"Idea","body":"Hello"}}')
check_json "abstract output envelope" \
  '.output.mode == "abstract" and .output.abstract.kind == "note" and .output.abstract.title == "Card: Idea"' \
  "$CARD_ABSTRACT"

CARD_DIRECT=$(curl -s -X POST "$BASE/api/modules/card/call" \
  -H "Authorization: Bearer $SITE" -H 'Content-Type: application/json' \
  -d '{"function":"direct","args":{"title":"Demo","body":"Hello"}}')
check_json "output-dependent exposes both frontends" \
  '.output.mode == "output-dependent" and (.output.outputs.site.html | contains("Demo")) and (.output.outputs.telegram.functions | length == 2)' \
  "$CARD_DIRECT"
CARD_SITE=$(curl -s -X POST "$BASE/api/modules/card/call?frontend=site" \
  -H "Authorization: Bearer $SITE" -H 'Content-Type: application/json' \
  -d '{"function":"direct","args":{"title":"Demo","body":"Hello"}}')
check_json "frontend query selects site payload" \
  '.output.frontend == "site" and .output.payload.format == "html" and (.output.payload.html | contains("<h3>"))' \
  "$CARD_SITE"
CARD_TG=$(curl -s -X POST "$BASE/api/modules/card/call" \
  -H "Authorization: Bearer $SITE" -H 'X-Musns-Frontend: telegram' -H 'Content-Type: application/json' \
  -d '{"function":"direct","args":{"title":"Demo","body":"Hello"}}')
check_json "frontend header selects telegram payload" \
  '.output.frontend == "telegram" and (.output.payload.text | contains("Card: Demo")) and (.output.payload.reply_keyboard | length == 2)' \
  "$CARD_TG"

# Built-in ticker developer module stays hidden from users and works for admins.
CODE=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/api/modules/ticker/call" \
  -H "Authorization: Bearer $SITE" -H 'Content-Type: application/json' -d '{"function":"status","args":{}}')
[ "$CODE" = "404" ] || fail "user called ticker developer module ($CODE)"
TICKER_CALL=$(curl -s -X POST "$BASE/api/modules/ticker/call" \
  -H "Authorization: Bearer $ADMIN" -H 'Content-Type: application/json' -d '{"function":"status","args":{}}')
check_json "admin can call ticker developer module" '.ok == true and .data.ok == true' "$TICKER_CALL"

CODE=$(curl -s -o /dev/null -w '%{http_code}' "$BASE/outputs/site/")
[ "$CODE" = "200" ] || fail "site output returned $CODE"
echo "ok: site output served"

CODE=$(curl -s -o /dev/null -w '%{http_code}' "$BASE/outputs/telegram/personality.json")
[ "$CODE" = "200" ] || fail "telegram output returned $CODE"
echo "ok: telegram output served"

# Static pages must still be served after the API/module changes. The
# user-side entries page was removed; entries are module-side only.
for spec in "/|Your feed." "/browse|Available modules." "/feed|Your feed." "/login|Log in" "/register|Create your account"; do
  path_part="${spec%%|*}"
  marker="${spec#*|}"
  CODE=$(curl -s -o "$TMP/page.html" -w '%{http_code}' "$BASE$path_part")
  [ "$CODE" = "200" ] || fail "$path_part returned $CODE"
  grep -qF "$marker" "$TMP/page.html" || fail "$path_part missing expected marker"
done
CODE=$(curl -s -o /dev/null -w '%{http_code}' "$BASE/entries")
[ "$CODE" = "404" ] || fail "/entries should be removed (HTTP $CODE)"
echo "ok: dashboard/feed and login/register pages served; entries page removed"

# Install a fresh input module from a file:// archive, call it, rebuild it,
# then remove it as admin and verify the call fails.
mkdir -p "$TMP/module"
cp -r "$ROOT/data/modules/calc/." "$TMP/module/"
rm -rf "$TMP/module/target"
jq '.name = "smoke-calc" | .entrypoint = "target/release/calc"' \
  "$ROOT/data/modules/calc/manifest.json" > "$TMP/module/manifest.json"
tar czf "$TMP/module.tar.gz" -C "$TMP/module" .

INSTALL_BODY=$(jq -n --arg url "file://$TMP/module.tar.gz" '{url:$url}')
INSTALL=$(curl -s -X POST "$BASE/api/modules/install" \
  -H "Authorization: Bearer $ADMIN" \
  -H 'Content-Type: application/json' \
  -d "$INSTALL_BODY")
check_json "install input module from archive" \
  '.ok == true and .module.name == "smoke-calc"' "$INSTALL"

SMOKE_CALL=$(curl -s -X POST "$BASE/api/modules/smoke-calc/call" \
  -H "Authorization: Bearer $ADMIN" \
  -H 'Content-Type: application/json' \
  -d '{"function":"add","args":{"a":1,"b":2}}')
check_json "installed module callable" '.ok == true and .data.result == 3' "$SMOKE_CALL"

DUPLICATE=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/api/modules/install" \
  -H "Authorization: Bearer $ADMIN" \
  -H 'Content-Type: application/json' \
  -d "$INSTALL_BODY")
[ "$DUPLICATE" = "400" ] || fail "duplicate install returned $DUPLICATE, expected 400"
echo "ok: duplicate install rejected"

UPDATE=$(curl -s -X POST "$BASE/api/modules/smoke-calc/update" -H "Authorization: Bearer $ADMIN")
check_json "installed module rebuild" '.ok == true and .module.name == "smoke-calc"' "$UPDATE"

CODE=$(curl -s -o /dev/null -w '%{http_code}' -X DELETE "$BASE/api/modules/smoke-calc" -H "Authorization: Bearer $SITE")
[ "$CODE" = "403" ] || fail "non-admin removed module ($CODE)"
echo "ok: non-admin cannot remove modules"

CODE=$(curl -s -o /dev/null -w '%{http_code}' -X DELETE "$BASE/api/modules/smoke-calc" -H "Authorization: Bearer $ADMIN")
[ "$CODE" = "200" ] || fail "admin remove returned $CODE"
echo "ok: admin removed installed module"

CODE=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/api/modules/smoke-calc/call" -H "Authorization: Bearer $SITE" -H 'Content-Type: application/json' -d '{"function":"add","args":{"a":1,"b":2}}')
[ "$CODE" = "404" ] || fail "call after remove returned $CODE, expected 404"
echo "ok: removed module is gone"

# Install a script module (Python, no Cargo.toml, no build command) whose
# entrypoint is not executable. The server must chmod it and run it; a manifest
# with a missing entrypoint must fail cleanly and not register.
mkdir -p "$TMP/scriptmod"
cat > "$TMP/scriptmod/manifest.json" <<'JSON'
{"name":"smoke-script","kind":"input","version":"1.0.0","description":"Script test","entrypoint":"main.py","functions":[{"name":"echo","params":[{"name":"text","type":"string","description":"Text"}]}]}
JSON
cat > "$TMP/scriptmod/main.py" <<'PY'
#!/usr/bin/env python3
import json, sys
request = json.loads(sys.stdin.readline())
args = request.get("args") or {}
print(json.dumps({"ok": True, "data": {"echo": args.get("text", "")}}))
PY
chmod 644 "$TMP/scriptmod/main.py"
tar czf "$TMP/scriptmod.tar.gz" -C "$TMP/scriptmod" .
SCRIPT_INSTALL=$(curl -s -X POST "$BASE/api/modules/install" \
  -H "Authorization: Bearer $ADMIN" \
  -H 'Content-Type: application/json' \
  -d "$(jq -n --arg url "file://$TMP/scriptmod.tar.gz" '{url:$url}')")
check_json "install script module without executable bit" \
  '.ok == true and .module.name == "smoke-script"' "$SCRIPT_INSTALL"
INSTALLED_MODE=$(stat -c '%a' "$TMP/data/modules/smoke-script/main.py")
[ "$INSTALLED_MODE" = "755" ] || fail "installed script entrypoint mode is $INSTALLED_MODE, expected 755"
echo "ok: installed script entrypoint is executable"
SCRIPT_CALL=$(curl -s -X POST "$BASE/api/modules/smoke-script/call" \
  -H "Authorization: Bearer $ADMIN" \
  -H 'Content-Type: application/json' \
  -d '{"function":"echo","args":{"text":"hi"}}')
check_json "script module callable" '.ok == true and .data.echo == "hi"' "$SCRIPT_CALL"

mkdir -p "$TMP/badscript"
cat > "$TMP/badscript/manifest.json" <<'JSON'
{"name":"smoke-bad-script","kind":"input","entrypoint":"missing.py","functions":[]}
JSON
tar czf "$TMP/badscript.tar.gz" -C "$TMP/badscript" .
BAD_INSTALL=$(curl -s -o "$TMP/badresp.json" -w '%{http_code}' -X POST "$BASE/api/modules/install" \
  -H "Authorization: Bearer $ADMIN" \
  -H 'Content-Type: application/json' \
  -d "$(jq -n --arg url "file://$TMP/badscript.tar.gz" '{url:$url}')")
case "$BAD_INSTALL" in
  400|502) ;;
  *) fail "missing script entrypoint returned $BAD_INSTALL, expected 400 or 502" ;;
esac
grep -q "entrypoint 'missing.py'" "$TMP/badresp.json" || fail "missing entrypoint error is not clear"
check_json "failed script install not registered" \
  '[.modules[].name] | index("smoke-bad-script") == null' \
  "$(curl -s "$BASE/api/modules" -H "Authorization: Bearer $ADMIN")"
echo "ok: missing script entrypoint fails with a clear error and leaves no module"

# Replace: a good build swaps and keeps the module id/state; a broken build is
# rejected and the old version keeps serving.
mkdir -p "$TMP/repl/c1" "$TMP/repl/c2" "$TMP/repl/c3"
cp -r "$ROOT/data/modules/counter/." "$TMP/repl/c1/"
jq '.name = "smoke-repl"' "$TMP/repl/c1/manifest.json" > "$TMP/repl/c1/manifest.json.new"
mv "$TMP/repl/c1/manifest.json.new" "$TMP/repl/c1/manifest.json"
tar czf "$TMP/repl-v1.tar.gz" -C "$TMP/repl/c1" .
cp -r "$TMP/repl/c1/." "$TMP/repl/c2/"
jq '.description = "v2"' "$TMP/repl/c2/manifest.json" > "$TMP/repl/c2/manifest.json.new"
mv "$TMP/repl/c2/manifest.json.new" "$TMP/repl/c2/manifest.json"
sed -i 's/return {"count": str(count)}/return {"count": str(count), "version": "v2"}/' "$TMP/repl/c2/main.py"
tar czf "$TMP/repl-v2.tar.gz" -C "$TMP/repl/c2" .
cp -r "$TMP/repl/c2/." "$TMP/repl/c3/"
jq '.build = {"command": "false"}' "$TMP/repl/c3/manifest.json" > "$TMP/repl/c3/manifest.json.new"
mv "$TMP/repl/c3/manifest.json.new" "$TMP/repl/c3/manifest.json"
tar czf "$TMP/repl-v3.tar.gz" -C "$TMP/repl/c3" .

install_repl() {
  curl -s -X POST "$BASE/api/modules/install" \
    -H "Authorization: Bearer $ADMIN" -H 'Content-Type: application/json' \
    -d "$(jq -n --arg u "$1" --arg r "$2" '{url:$u, replace:($r == "true")}')"
}
REPL_ID=$(curl -s "$BASE/api/modules" -H "Authorization: Bearer $ADMIN" | jq -r '.modules[] | select(.name=="smoke-repl") | .id')
REPL_CALL() { curl -s -X POST "$BASE/api/modules/smoke-repl/call" -H "Authorization: Bearer $ADMIN" -H 'Content-Type: application/json' -d "$1"; }

REPL_INSTALL=$(install_repl "file://$TMP/repl-v1.tar.gz" false)
check_json "replace setup: install v1" '.ok == true and .module.name == "smoke-repl"' "$REPL_INSTALL"
REPL_ID=$(curl -s "$BASE/api/modules" -H "Authorization: Bearer $ADMIN" | jq -r '.modules[] | select(.name=="smoke-repl") | .id')
REPL_CALL '{"function":"reset","args":{}}' >/dev/null
REPL_CALL '{"function":"increment","args":{}}' >/dev/null
REPL_GOOD=$(install_repl "file://$TMP/repl-v2.tar.gz" true)
check_json "replace: good build succeeds" '.ok == true' "$REPL_GOOD"
REPL_ID2=$(curl -s "$BASE/api/modules" -H "Authorization: Bearer $ADMIN" | jq -r '.modules[] | select(.name=="smoke-repl") | .id')
if [ "$REPL_ID" != "$REPL_ID2" ]; then fail "replace changed the module id ($REPL_ID -> $REPL_ID2)"; fi
REPL_V2=$(REPL_CALL '{"function":"increment","args":{}}')
check_json "replace: new build runs with preserved count" '.ok == true and .data.count == "2" and .data.version == "v2"' "$REPL_V2"
REPL_BAD_CODE=$(curl -s -o "$TMP/repl-bad.json" -w '%{http_code}' -X POST "$BASE/api/modules/install" \
  -H "Authorization: Bearer $ADMIN" -H 'Content-Type: application/json' \
  -d "$(jq -n --arg u "file://$TMP/repl-v3.tar.gz" '{url:$u, replace:true}')")
case "$REPL_BAD_CODE" in
  400|422|500|502) echo "ok: replace: broken build is rejected (HTTP $REPL_BAD_CODE)" ;;
  *) fail "replace: broken build returned HTTP $REPL_BAD_CODE" ;;
esac
grep -q "build failed" "$TMP/repl-bad.json" || fail "replace: broken build error is not a build failure: $(cat "$TMP/repl-bad.json")"
REPL_STILL=$(REPL_CALL '{"function":"increment","args":{}}')
check_json "replace: broken build leaves old version working" \
  '.ok == true and .data.count == "3" and .data.version == "v2"' "$REPL_STILL"

# Install a developer module: runs like an input module for admins/modules,
# but stays hidden from regular users in lists, manifests, calls, events, and feed.
mkdir -p "$TMP/devmod"
cp -r "$ROOT/data/modules/ticker/." "$TMP/devmod/"
rm -rf "$TMP/devmod/target"
jq '.name = "smoke-dev" | .kind = "developer" | .entrypoint = "target/release/ticker"' \
  "$ROOT/data/modules/ticker/manifest.json" > "$TMP/devmod/manifest.json"
tar czf "$TMP/devmod.tar.gz" -C "$TMP/devmod" .

DEV_INSTALL=$(curl -s -X POST "$BASE/api/modules/install" \
  -H "Authorization: Bearer $ADMIN" \
  -H 'Content-Type: application/json' \
  -d "$(jq -n --arg url "file://$TMP/devmod.tar.gz" '{url:$url}')")
check_json "install developer module" \
  '.ok == true and .module.name == "smoke-dev" and .module.kind == "developer"' "$DEV_INSTALL"

check_json "user cannot see developer module in list" \
  '[.modules[].name] | index("smoke-dev") == null' \
  "$(curl -s "$BASE/api/modules" -H "Authorization: Bearer $SITE")"
check_json "admin can see developer module in list" \
  '[.modules[].name] | index("smoke-dev") != null' \
  "$(curl -s "$BASE/api/modules" -H "Authorization: Bearer $ADMIN")"
check_json "user cannot see developer module in events" \
  '[.boards[].name] | index("smoke-dev") == null' \
  "$(curl -s "$BASE/api/events" -H "Authorization: Bearer $SITE")"
CODE=$(curl -s -o /dev/null -w '%{http_code}' "$BASE/api/modules/smoke-dev/manifest" -H "Authorization: Bearer $SITE")
[ "$CODE" = "404" ] || fail "user read developer manifest ($CODE)"
CODE=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/api/modules/smoke-dev/call" \
  -H "Authorization: Bearer $SITE" -H 'Content-Type: application/json' -d '{"function":"status","args":{}}')
[ "$CODE" = "404" ] || fail "user called developer module ($CODE)"
DEV_CALL=$(curl -s -X POST "$BASE/api/modules/smoke-dev/call" \
  -H "Authorization: Bearer $ADMIN" -H 'Content-Type: application/json' -d '{"function":"status","args":{}}')
check_json "admin can call developer module" '.ok == true and .data.ok == true' "$DEV_CALL"
CODE=$(curl -s -o /dev/null -w '%{http_code}' -X DELETE "$BASE/api/modules/smoke-dev" -H "Authorization: Bearer $ADMIN")
[ "$CODE" = "200" ] || fail "admin remove developer module returned $CODE"
echo "ok: developer module runs and stays hidden from users"

# Start the mock Telegram server and one bot poll; the mock records replies in
# sent.log, so the bot's final answer can be checked end to end.
cd "$TMP"
MOCK_UPDATES=$(jq -nc \
  --arg login '/login alice secret123' \
  --arg start '/start calc' \
  --arg sub '/subscribe calc' \
  --arg call '/call calc add' \
  --arg a '40' \
  --arg b '2' \
  --arg direct '/call card direct {"title":"Demo","body":"Hello"}' \
  --arg ping '🏓 Card ping' \
  --arg cancel '/cancel' \
  --arg abstract '/call card abstract_note {"title":"Idea","body":"Hello"}' \
  --arg keyboard '/keyboard' '[
    {update_id: 1, message: {chat: {id: 77}, text: $login}},
    {update_id: 2, message: {chat: {id: 77}, text: $start}},
    {update_id: 3, message: {chat: {id: 77}, text: $sub}},
    {update_id: 4, message: {chat: {id: 77}, text: $call}},
    {update_id: 5, message: {chat: {id: 77}, text: $a}},
    {update_id: 6, message: {chat: {id: 77}, text: $b}},
    {update_id: 7, message: {chat: {id: 77}, text: $direct}},
    {update_id: 8, message: {chat: {id: 77}, text: $ping}},
    {update_id: 9, message: {chat: {id: 77}, text: $cancel}},
    {update_id: 10, message: {chat: {id: 77}, text: $abstract}},
    {update_id: 11, message: {chat: {id: 77}, text: $keyboard}}
  ]')
SENT_LOG="$TMP/sent.log" MOCK_PORT="$MOCK_PORT" MOCK_UPDATES="$MOCK_UPDATES" python3 "$ROOT/tests/mock_telegram.py" &
MOCK_PID=$!
sleep 0.5

env -u TELEGRAM_BOT_TOKEN API_KEY="$BOT_KEY" API_BASE="$BASE" \
  TELEGRAM_API_BASE="http://127.0.0.1:$MOCK_PORT" POLL_TIMEOUT=1 \
  "$BOT" >"$TMP/bot.log" 2>&1 &
BOT_PID=$!
for _ in $(seq 1 60); do
  [ -f "$TMP/sent.log" ] && grep -q 'Buttons updated' "$TMP/sent.log" && break
  sleep 0.2
done
kill "$BOT_PID" 2>/dev/null || true
wait "$BOT_PID" 2>/dev/null || true

grep -q 'calc' "$TMP/sent.log" || { cat "$TMP/bot.log" >&2; fail "bot did not show calc module"; }
grep -q 'Subscribed' "$TMP/sent.log" || { cat "$TMP/bot.log" >&2; fail "bot did not subscribe"; }
grep -q '42' "$TMP/sent.log" || { cat "$TMP/bot.log" >&2; cat "$TMP/sent.log" >&2; fail "bot dialogue did not return add result"; }
echo "ok: telegram bot dialogue (start/subscribe/call prompts) works"

# Direct per-frontend output mutates the persistent Reply Keyboard, custom
# keyboard buttons execute module commands, and /cancel or /keyboard restores
# the default buttons. Abstract output is parsed into text + inline buttons.
jq -s '.' "$TMP/sent.log" > "$TMP/sent.json"
check_json "bot renders direct telegram output with custom reply keyboard" \
  'any(.[]; ((.text // "") | contains("Card: Demo")) and
     ([(.reply_markup.keyboard // [])[][] | (.text // .)] | index("🏓 Card ping") != null))' \
  "$(cat "$TMP/sent.json")"
check_json "bot executes custom keyboard button command" \
  'any(.[]; (.text // "") | contains("Pong!"))' \
  "$(cat "$TMP/sent.json")"
check_json "bot restores default reply keyboard after cancel" \
  '[.[] | select(((.text // "") | contains("Nothing to cancel")) or ((.text // "") | contains("Buttons updated")))]
   | any(.[]; ([(.reply_markup.keyboard // [])[][] | (.text // .)] | index("🧩 Modules") != null) and
               ([(.reply_markup.keyboard // [])[][] | (.text // .)] | index("🏓 Card ping") == null))' \
  "$(cat "$TMP/sent.json")"
check_json "bot parses abstract output into text and inline buttons" \
  'any(.[]; ((.text // "") | contains("Published abstract note '\''Idea'\''")) and
     ([(.reply_markup.inline_keyboard // [])[][] | .text] | index("🏓 Ping") != null))' \
  "$(cat "$TMP/sent.json")"

bash "$ROOT/tests/sdk_loop_test.sh" || fail "SDK loop test failed"
echo "ok: both SDK request loops match (tests/sdk_loop_test.sh)"

echo
echo "All smoke checks passed."
