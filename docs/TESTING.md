# Testing and verification

## Prerequisites

- Rust stable with cargo. The root workspace builds the server and bot; built-in inputs (`calc`, `card`, `guide`, `ticker`) are standalone crates under `data/modules/` and build with `cargo build --release` inside their own folder.
- `libsqlite3-dev` and `libssl-dev` (or pkg-config wrappers) for the default build; use `--features bundled-sqlite` to compile SQLite in. Runtime needs `libsqlite3-0`, `libssl3`, and `libcrypto3`.
- `curl`, `jq`, `tar`, `python3`.
- Optional: `google-chrome` (or another headless browser) for the front-end smoke check.
- Optional: a real Telegram token for a live bot test (the automated test uses a mock).

## Build

```bash
cargo build
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

There are no Rust unit tests in the repository yet; the integration smoke test is `tests/smoke_test.sh`. The release profile uses `opt-level = "z"`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, and `strip = "symbols"`. It does not change behavior.

The default build links the system SQLite library and uses `ureq` with native TLS for downloads. To keep SQLite compiled in:

```bash
cargo build --release --features bundled-sqlite
```

To test the release binaries instead of the debug ones:

```bash
MUSNS_SERVER_BIN=$PWD/target/release/musns-server \
MUSNS_BOT_BIN=$PWD/target/release/musns-bot \
bash tests/smoke_test.sh
```

The smoke script builds the release profile when either binary path contains `/release/`.

## Automated smoke test

```bash
bash tests/smoke_test.sh
```

What it does:

1. Builds the server and bot.
2. Starts the server on `127.0.0.1:18787` with a temporary SQLite DB and data directory (defaults; override with `PORT`/`MOCK_PORT`).
3. Waits for `/api/health`.
4. Creates a public and a private entry with the admin key.
5. Verifies private entries require a key, are readable with `read:private`, and that a `read:public`-only key gets 403 on private reads and writes.
6. Verifies built-in modules `adder`, `greeter`, `feedtest`, `feedtest2`, `dashboard`, `board` are registered, and that `feedtest.hello` writes an entry and a feed row.
7. Checks `/api/me` scopes: the admin key has `admin`, the site key does not.
8. Exercises subscriptions: the site key starts with none, subscribes to `adder`, sees it listed, gets 400 trying to subscribe to an output, unsubscribes, and ends with an empty list.
9. Calls `adder.add` (expects 5) and `greeter.compose` (expects sum 5 plus a new public entry).
10. Creates `smoke_name`, subscribes `greeter.remember`, changes the variable, and verifies the trigger response contains one successful invocation. It publishes an event-board entry and verifies `/api/events` exposes it.
11. Fetches `/data/modules/site/` and `/data/modules/telegram/` (expects 200), and checks `/`, `/browse`, `/feed`, `/login`, and `/register` return 200 while `/entries` returns 404 (entries are module-side only).
12. Builds a tarball from `data/modules/adder`, renames it to `smoke-adder`, installs it through `/api/modules/install` using a `file://` URL, calls it (expects 42), rebuilds it as admin (200), verifies a site key cannot delete it (403), verifies a duplicate install returns 400, deletes it as admin (200), and verifies calls return 404 afterward.
13. Starts the Telegram mock and runs the bot on `/call demo sum` prompts, then verifies the mocked outbound message contains `42`.
14. Cleans up the temporary directory and processes.

Expected final line:

```text
All smoke checks passed.
```

The script uses temporary ports and a temporary DB, so it can run alongside a normal server. If ports are busy, set `PORT=18788 MOCK_PORT=18900 bash tests/smoke_test.sh`.

The smoke test does not contact GitHub (it uses a local `file://` archive) and does not drive a browser. Those were checked manually (see below).

## Manual API walkthrough

Start a server with a fresh data directory:

```bash
cargo build
rm -rf /tmp/musns-manual && mkdir -p /tmp/musns-manual
./target/debug/musns-server \
  --addr 127.0.0.1:8787 \
  --data /tmp/musns-manual \
  --db /tmp/musns-manual/mu.db
```

First run prints keys and writes `/tmp/musns-manual/keys.json`. Then:

```bash
BASE=http://127.0.0.1:8787
SITE=$(jq -r .site /tmp/musns-manual/keys.json)
ADMIN=$(jq -r .admin /tmp/musns-manual/keys.json)

curl -s "$BASE/api/health"
curl -s "$BASE/api/entries?visibility=public"
curl -s -X POST "$BASE/api/entries" \
  -H "Authorization: Bearer $ADMIN" \
  -H 'Content-Type: application/json' \
  -d '{"title":"Hello","body":"World","visibility":"public"}'
curl -s -X POST "$BASE/api/entries" \
  -H "Authorization: Bearer $ADMIN" \
  -H 'Content-Type: application/json' \
  -d '{"title":"Secret","body":"Private","visibility":"private"}'

curl -s -o /dev/null -w '%{http_code}\n' "$BASE/api/entries/2"                 # 403
curl -s "$BASE/api/entries/2" -H "Authorization: Bearer $SITE"                    # 200
curl -s -X POST "$BASE/api/modules/adder/call" \
  -H "Authorization: Bearer $SITE" \
  -H 'Content-Type: application/json' \
  -d '{"function":"add","args":{"a":2,"b":3}}'                                    # 5
curl -s -X POST "$BASE/api/modules/greeter/call" \
  -H "Authorization: Bearer $SITE" \
  -H 'Content-Type: application/json' \
  -d '{"function":"compose","args":{"name":"Manual"}}'

curl -s -X POST "$BASE/api/subscriptions/adder" -H "Authorization: Bearer $SITE"
curl -s "$BASE/api/subscriptions" -H "Authorization: Bearer $SITE" | jq '[.subscriptions[].name]'
curl -s -X DELETE "$BASE/api/subscriptions/adder" -H "Authorization: Bearer $SITE"
```

### Accounts and sessions

Account creation is public. Register the first user (it becomes the admin) or any later user (standard scopes; `/api/register` ignores requested scopes after the first account):

```bash
curl -s -X POST "$BASE/api/register" \
  -H 'Content-Type: application/json' \
  -d '{"username":"alice","password":"secret123"}'
```

The response includes `token` (a session) and `user_id`/`username`. Use the token like any API key:

```bash
ALICE=$(curl -s -X POST "$BASE/api/login" \
  -H 'Content-Type: application/json' \
  -d '{"username":"alice","password":"secret123"}' | jq -r .token)
curl -s -X POST "$BASE/api/entries" \
  -H "Authorization: Bearer $ALICE" \
  -H 'Content-Type: application/json' \
  -d '{"title":"Alice private","body":"hello","visibility":"private"}'
curl -s "$BASE/api/entries?visibility=private" -H "Authorization: Bearer $ALICE"
curl -s -X POST "$BASE/api/subscriptions/adder" -H "Authorization: Bearer $ALICE"
curl -s "$BASE/api/subscriptions" -H "Authorization: Bearer $ALICE" | jq '[.subscriptions[].name]'
```

Log out and confirm the session is rejected:

```bash
curl -s -X POST "$BASE/api/logout" -H "Authorization: Bearer $ALICE"
curl -s -o /dev/null -w '%{http_code}\n' "$BASE/api/entries?visibility=private" -H "Authorization: Bearer $ALICE"  # 403
```

Additional accounts require an admin key:

```bash
curl -s -X POST "$BASE/api/register" \
  -H "Authorization: Bearer $ADMIN" \
  -H 'Content-Type: application/json' \
  -d '{"username":"bob","password":"secret456"}'
curl -s "$BASE/api/users" -H "Authorization: Bearer $ADMIN" | jq '.users | length'
```

The Telegram bot token can be read from SnuS by a principal with `bot:token` (or `admin`):

```bash
curl -s "$BASE/api/bot/token" -H "Authorization: Bearer $ADMIN" | jq -r .token
```

Check the public list includes `Greeter: Manual`, then try:

```bash
curl -s -o /dev/null -w '%{http_code}\n' "$BASE/data/modules/site/"
curl -s -o /dev/null -w '%{http_code}\n' "$BASE/data/modules/telegram/"
curl -s -o /dev/null -w '%{http_code}\n' "$BASE/browse"
curl -s -o /dev/null -w '%{http_code}\n' "$BASE/entries"   # expected 404: no user entry page
```

## Front-end check (Chrome)

With the server running and a logged-in browser session (cookie):

```bash
for path in / /browse /feed; do
  google-chrome --headless --no-sandbox --disable-gpu \
    --virtual-time-budget=6000 \
    --user-data-dir=/tmp/chrome-musns \
    --dump-dom "http://127.0.0.1:8787$path" > "/tmp/dom-$(echo "$path" | tr '/' '_').html"
done

grep -o 'Your feed' /tmp/dom-_html.html        # dashboard is the single feed
grep -o 'Available modules' /tmp/dom-_browse.html # catalog heading
grep -o 'Your feed' /tmp/dom-_feed.html        # /feed aliases the dashboard
curl -s -o /dev/null -w '%{http_code}\n' "$BASE/entries" # expect 404
```

The same works for `/data/modules/site/` and `/data/modules/telegram/` with an authorized browser session. Authentication is the HttpOnly `musns_session` cookie; the site no longer uses API keys or `?key=`.

## Browser interaction check (CDP)

The smoke test checks routes and API behavior, not clicks. For UI coverage, drive headless Chrome over CDP (`/json` + WebSocket `Runtime.evaluate`/`Page.navigate`) and assert the rendered DOM. Verified flows:

- Dashboard: click **Unsubscribe**; the card disappears and the empty state appears.
- Browse: click **Subscribe**; the counter changes from `0 subscribed` to `1 subscribed`.
- Entries: fill the form, submit, and confirm the new entry renders.
- Dashboard/login: fill the username/password form, submit, confirm **Signed in as alice** and the subscribed module card renders; **Log out** clears the session and the next private API call returns 403.
- Entries/login: log in, switch **Visibility** to private, and confirm the user's private entry renders.
- Browse: submit a `file://` module archive; the install button disables while working, the URL fields clear, and the new card appears.
- Browse as admin: **Rebuild** keeps the installed card; **Remove** (with `window.confirm` overridden to true) removes it and the count drops.

These were structural DOM checks, not visual/color verification. The site was also loaded with a key and with a logged-in session and checked for card counts, subscribed counts, empty states, and expected actions.

## Release binary size

Measured on x86-64 Linux with the current toolchain:

| Build | Server size | Notes |
|---|---:|---|
| Original before this pass | 6,432,856 bytes | `opt-level = 3`, bundled SQLite, reqwest/rustls |
| Current default | 2,122,952 bytes | `opt-level = "z"`, `panic = "abort"`, system SQLite, ureq/native TLS |
| `--features bundled-sqlite` | 3,146,232 bytes | self-contained SQLite, still small otherwise |

The reduction comes from four independent changes: `opt-level = "z"` plus `panic = "abort"`; system SQLite instead of bundled SQLite; replacing server `reqwest` with `ureq`/native TLS; and trimming unused Tokio/Axum features. The smoke suite passes for the default and bundled builds. The bot code now includes username/password login, token retrieval from SnuS, and `/events`; the shared profile also brings it to 2,246,336 bytes.

`file://` installs still work, so the offline smoke test exercises the installer without network access. HTTPS and redirects were checked separately: a local 302 redirect installed a module, and a GitHub tarball download reached GitHub and failed only at the expected `no manifest.json` step because the test repository has no module manifest. Remote downloads are capped at 30 MiB (and `file://` archives now respect the same cap) and run in a blocking worker thread.

## Install from a real GitHub URL

The smoke test uses `file://` to avoid network dependence. To test GitHub end to end, put a module in a public repo (or use a test repo) with a root `manifest.json` and Rust source, then:

```bash
curl -s -X POST "$BASE/api/modules/install" \
  -H "Authorization: Bearer $ADMIN" \
  -H 'Content-Type: application/json' \
  -d '{"url":"https://github.com/<owner>/<repo>"}'
```

The installer follows GitHub's tarball redirect, builds input modules with cargo, and registers the module. A failed build returns 502 with a log tail and leaves no partial module installed.

## Bot test with a real token

Set `API_KEY` and either `TELEGRAM_BOT_TOKEN` or configure the token on the server (`TELEGRAM_BOT_TOKEN` or `data/bot_token`) and give the bot key `bot:token`; the bot will fetch the token from SnuS when the environment variable is absent. Run `cargo run -p musns-bot`, then send `/login alice secret123` followed by `/call adder add {"a":2,"b":3}` in Telegram. The login reply should confirm the account and the final reply should be `5`. Use `/public`, `/private`, `/add`, and `/entry <id>` to exercise the other commands; `/private`, `/add`, `/entry`, and `/call` require a logged-in user session, while `/public` works with the bot key.

## Troubleshooting

- **Server exits with "unable to open database file"**: the parent directory of `--db` does not exist. Create it, or pass both `--data` and `--db` under an existing directory. (The server now creates the DB parent, but check the path.)
- **No keys in `data/keys.json`**: first run creates them; check the server log. If the DB already contains module keys from an older build, user keys may have been skipped before the seed-order fix; use a fresh DB or create keys with the `key` subcommand.
- **Module executable not found**: the built-in binary was not built, or an installed module's entrypoint is wrong. Restart the server after removing `data/modules/<name>/target/release/<name>` to force a built-in rebuild; check install logs for build failures.
- **Greeter says "invalid API key"**: the module key is missing from `api_keys`. This was a bug fixed by registering `module:<name>` keys; restart the server / rebuild. Verify with `musns-server key --list` (look for `module:greeter`).
- **Outputs return 404**: use `/outputs/<name>/` with a trailing slash, or `/outputs/<name>`; the server serves built-ins from `outputs/` and installed modules from `data/modules/`.
- **Bot says "invalid API key"**: `API_KEY` is wrong or lacks `call:modules`/`write:entries` as needed. Check the label/scopes with `key --list`.
- **Bot says "Please log in first"**: use **Sync Telegram** on the dashboard and send `/link <code>` (or `/login <username> <password>`). Chat links are persisted in SQLite; `/logout` clears the link.
- **Bot token from SnuS fails**: the server must have `TELEGRAM_BOT_TOKEN` or `data/bot_token`, and the bot key must include `bot:token` (admin also works). Check with `GET /api/bot/token`.
- **Manage buttons missing on `/browse`**: the key lacks the `admin` scope. Check `/api/me`; the seeded `admin` key is upgraded with `admin` on server start. Create a new key with `--scopes ... ,admin` if needed.
- **Dashboard is empty**: the key has no subscriptions. Open `/browse`, subscribe to an input module, and reload.
- **Port already in use**: pass a different `--addr`, or set `PORT`/`MOCK_PORT` for the smoke test.

## What has been verified in this project

- Fresh start creates `data/keys.json` with `site`, `bot`, and `admin` keys before registering built-ins.
- Public/private CRUD and scope enforcement (including a read-only key).
- `adder.add` and `greeter.compose` inter-module call + entry write through the API.
- Output serving for both built-ins.
- Installing a Rust input module from a tarball via the API, calling it, and rejecting duplicates.
- Telegram bot command handling against the mock (42 reply and `/add` confirmation).
- Subscription lifecycle through the API (subscribe, list, output rejection, unsubscribe) and per-key storage.
- Variable subscriptions: create a variable, subscribe `greeter.remember`, change the value, and verify a successful trigger.
- Event boards: publish a Markdown entry, verify `/api/events` returns it, and verify the bot `/events` command returns boards.
- `/feed` aliases the single dashboard feed; `/entries` is removed (404); the smoke suite checks feed/puppet behavior and page status.
- Admin-scoped module rebuild/removal, with non-admin removal rejected.
- Startup migration adds the `admin` scope to an existing admin key.
- Browser interactions: unsubscribe, subscribe, install, rebuild, and remove, verified with headless Chrome CDP DOM assertions; module-side entries are exercised through the API, not a user entry form.
- Invalid/expired session: `/` redirects to `/login?next=/`; `/browse` still lists public modules, and actions require a session.
- `cargo clippy --all-targets -- -D warnings` passes; release build uses LTO/single codegen unit/strip.
- Dashboard, browse, and `/feed` alias served and rendered in headless Chrome; `/entries` returns 404.
- Site and both outputs render entries and module lists in headless Chrome with a session.
