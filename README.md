# muSnuS

A small, modular server written in Rust. It owns a SQLite database with **public** and **private** entries, exposes them through a JSON API, and serves a JavaScript/HTML/CSS site plus pluggable output frontends. Rust input modules can expose functions, call each other, and write through the same API. A Telegram bot talks to the server only through the API too.

The design rule is simple: nothing outside `crates/server` opens the database. Everything goes through `/api`.

## Where everything lives

```text
muSnuS/
├── Cargo.toml                    Rust workspace (server, telegram bot)
├── data/modules/                 standalone module crates (calc, card, guide, ticker, ...)
├── token.json                    local secrets: Telegram token + API base/keys (git-ignored)
├── README.md                     this file
├── crates/
│   └── server/                   HTTP server, SQLite DB, API, module registry, bot spawner
│       ├── src/main.rs           startup, CLI, bot spawn
│       ├── src/api.rs            API routes
│       ├── src/db.rs             SQLite schema
│       ├── src/modules.rs        manifest/UI schema, seeding, installer
│       └── tests/                external Rust tests
├── data/
│   ├── modules/                  ALL modules (default + installed): site, telegram, calc, card, guide, ticker, ...
│   ├── mu.db, keys.json          runtime DB + API keys (git-ignored)
│   └── events/                   module event boards (git-ignored)
├── docs/                         API.md, ARCHITECTURE.md, BOT.md, MODULES*.md, PROJECT.md, TESTING.md
├── tests/                        smoke_test.sh, run_server.sh, run_bot.sh, mock_telegram.py
└── target/                       compiled binaries (git-ignored)
```

- **Run everything (one command):** `./target/debug/musns-server --addr 127.0.0.1:8787` — reads `token.json`, spawns `musns-bot`.
- **Test:** `bash tests/smoke_test.sh`, `cargo test -q`.
- **Change bot replies/commands/help:** `data/modules/telegram/personality.json` (override path via `MUSNS_PERSONALITY`).
- **Detailed docs:** start with `docs/PROJECT.md`, `docs/BOT.md`, `docs/API.md`.

## What is included

- `crates/server` — Axum/HTTP server, SQLite storage, API keys, module registry, module runner, installer, static output serving.
- `data/modules/telegram` — Telegram polling bot (an output module) that uses only the HTTP API; replies/commands come from `data/modules/telegram/personality.json`.
- `data/modules/site/` — the single web UI (dashboard feed, `/browse` catalog, login/register, developers): vanilla JS/HTML/CSS, no build step, no direct DB access. Entries are module-side; `/entries` is intentionally 404.
- `data/modules/calc`, `card`, `guide`, `ticker` — built-in Rust input modules living alongside outputs and installed modules.

## Quick start

Requirements: Rust (stable), cargo, git only if you want to clone things manually. The server builds input modules with `cargo` at startup/install time.

```bash
cargo build

# first run: creates data/mu.db, data/keys.json, registers all modules in data/modules/
cargo run -p musns-server -- --addr 127.0.0.1:8787
```

The first run prints generated keys and writes them to `data/keys.json` (mode 600). Open <http://127.0.0.1:8787/>.

Create/log in with a username and password; the site uses an HttpOnly session cookie and has no API-key login or key box. Anyone can create an account at `/register`: the first account becomes the admin, and later accounts get standard user scopes. You can also create accounts with `POST /api/register` or `./target/debug/musns-server user add ...`, then use the site's login form. The dashboard (`/`) is the only feed: entries from the modules you subscribe to. `/feed` is an alias for the same dashboard; `/browse` lists the catalog to subscribe/install/manage. There is no user-side entries page — `/entries` is intentionally 404, and entries are written by modules through the API. Public entries work without a credential; private entries, writes, module calls and subscriptions need the right scopes. Puppets (`"kind": "puppet"`) are manifest-only, never spawned, and are read/updated/moved through `/api/puppets`; their state is external JSON.

Stop the server with `Ctrl-C`. The database and installed modules stay in `data/`.

### Build size and SQLite

The default release build is small: `opt-level = "z"`, LTO, one codegen unit, `panic = "abort"`, and stripped symbols, with SQLite linked dynamically. The server binary is about **2.12 MB** on this machine (down from about 6.4 MB before this pass). Building it needs `libsqlite3-dev` (Debian/Ubuntu); running it needs `libsqlite3-0`. For a self-contained binary with SQLite compiled in, use:

```bash
cargo build --release --features bundled-sqlite
```

That variant is about **3.15 MB** and still links the system OpenSSL libraries. The Telegram bot is a separate binary; it also gets the shared release-profile optimization (about 2.25 MB), but its code was not changed here.

### Telegram bot

Get a bot token from BotFather. The bot can use the seeded `bot` key (or a key you create with the required scopes and `bot:token`); if the server has `TELEGRAM_BOT_TOKEN` or `data/bot_token` configured, the bot fetches the token from SnuS and the local `TELEGRAM_BOT_TOKEN` variable is optional. Otherwise export it:

```bash
export API_KEY="$(jq -r .bot data/keys.json)"
export API_BASE='http://127.0.0.1:8787'
# Optional when SnuS holds the token:
# export TELEGRAM_BOT_TOKEN='123456:replace-me'

cargo run -p musns-bot
```

In Telegram, use **Sync Telegram** on the dashboard to get a one-time code and send `/link <code>` (or tap the `t.me` deep link when `TELEGRAM_BOT_USERNAME` is configured). Chat links are stored in SQLite, so linked accounts stay signed in across bot restarts; `/logout` unlinks. `/login <username> <password>` also works, but passwords sent in chat are removed when Telegram allows it. `/public` works without login. See `docs/BOT.md` for commands and environment variables.

## Create or revoke API keys

The first run seeds three keys: `site`, `bot`, and `admin`. Use the `key` subcommand to manage more:

```bash
# create a read-only key
./target/debug/musns-server key --db data/mu.db --label reader --scopes read:public

# create a key that can write entries and call modules
./target/debug/musns-server key --db data/mu.db --label writer --scopes read:public,read:private,write:entries,call:modules

# list labels/scopes (never prints secrets)
./target/debug/musns-server key --db data/mu.db --list

# revoke by label
./target/debug/musns-server key --db data/mu.db --revoke reader
```

Scopes:

- `read:public` — public entries (public reads actually work without any key; this scope is mostly metadata).
- `read:private` — read private entries and `visibility=private|all` listings.
- `write:entries` — create/update/delete entries.
- `call:modules` — invoke input module functions.
- `admin` — remove/rebuild installed modules, access `/api/users`, and read `/api/bot/token`.
- `bot:token` — read `/api/bot/token` without full admin.

User accounts have the same scope model by default: `read:public,read:private,write:entries,call:modules`; add `admin` or `bot:token` when creating an account.

Installing a module requires **any valid API key or user session** (by design: "anyone with a credential can add a module"). That is also why credentials should be treated as trusted credentials.

## API in 30 seconds

Base URL: `http://127.0.0.1:8787/api`

```bash
KEY='musns_...'

# list public entries (no key needed)
curl -s 'http://127.0.0.1:8787/api/entries?visibility=public'

# create a private entry
curl -s -X POST http://127.0.0.1:8787/api/entries \
  -H "Authorization: Bearer $KEY" \
  -H 'Content-Type: application/json' \
  -d '{"title":"Note","body":"Hello","visibility":"private"}'

# call the card module and publish its interactive page
curl -s -X POST http://127.0.0.1:8787/api/modules/card/call \
  -H "Authorization: Bearer $KEY" \
  -H 'Content-Type: application/json' \
  -d '{"function":"page","args":{}}'

# subscribe to the card module (your key is the subscription principal)
curl -s -X POST http://127.0.0.1:8787/api/subscriptions/card \
  -H "Authorization: Bearer $KEY"

# publish/replace the latest card page
curl -s -X POST http://127.0.0.1:8787/api/modules/card/call \
  -H "Authorization: Bearer $KEY" \
  -H 'Content-Type: application/json' \
  -d '{"function":"page","args":{}}'

# install a module from a GitHub repo (or a direct .tar.gz)
curl -s -X POST http://127.0.0.1:8787/api/modules/install \
  -H "Authorization: Bearer $KEY" \
  -H 'Content-Type: application/json' \
  -d '{"url":"https://github.com/<owner>/<repo>"}'
```

Full reference: `docs/API.md`.

## Modules

There are two kinds:

- **input** modules are Rust programs. The server spawns the module executable per call, sends one JSON request on stdin, and reads one JSON response on stdout. Input manifests declare their functions. Input modules can call other modules through `/api/modules/{name}/call` using their own module key, and can write entries through `/api/entries`. Call results can use three [output modes](docs/MODULES.md#output-modes): `fallback` (plain JSON), `abstract` (parsed by each output frontend), or `output-dependent` (direct per-frontend payloads).
- **output** modules are static frontends (HTML/CSS/JS plus assets), or the Telegram bot client. They are served at `/outputs/<name>/` and must use the API. They do not run code on the server.

Manifest examples and the full contract are in `docs/MODULES.md`.

Try the built-ins:

```bash
curl -s -X POST http://127.0.0.1:8787/api/modules/card/call \
  -H "Authorization: Bearer $KEY" -H 'Content-Type: application/json' \
  -d '{"function":"page","args":{}}'
# publishes an interactive card page to the feed

curl -s -X POST http://127.0.0.1:8787/api/modules/card/call \
  -H "Authorization: Bearer $KEY" -H 'Content-Type: application/json' \
  -d '{"function":"note","args":{"title":"Hello","body":"Published by the card module"}}'
```

## Install a module from GitHub

With any valid key:

```bash
curl -s -X POST http://127.0.0.1:8787/api/modules/install \
  -H "Authorization: Bearer $KEY" \
  -H 'Content-Type: application/json' \
  -d '{"url":"https://github.com/<owner>/<repo>"}'
```

The server resolves the GitHub URL to a tarball, extracts it, finds `manifest.json`, builds Rust input modules with `cargo build --release`, copies output modules, and registers the result. GitHub repo URLs, `tree/<ref>/<subdir>` URLs, direct `.tar.gz`/`.tgz`/`.tar` URLs, and `file://` archives are supported. Archives are capped at 30 MB. Duplicate names are rejected.

Installing input code runs its build (and therefore arbitrary build scripts/code) on the server. Use it only with modules/trusted key holders. By default an admin key is required (`module_install = "admin"`); see `UPGRADING.md` for the trusted-network override. See the security notes below.

## Project layout

```
Cargo.toml               workspace (server, telegram bot)
data/modules/*/Cargo.toml  standalone crates for built-in inputs
crates/server/           HTTP server, API, SQLite, module runner/installer
data/modules/site/            the single static site (output module)
data/modules/telegram/        Telegram bot (API-only output module)
data/modules/{calc,card,guide,ticker}/  built-in Rust input modules
data/                    runtime: mu.db, keys.json, modules/ (all modules, generated, gitignored)
docs/                    detailed documentation
tests/                   smoke test, launcher scripts, mock Telegram API
```

## Documentation

- `docs/ARCHITECTURE.md` — components, data model, request flows, security model, limits.
- `docs/API.md` — every endpoint, scopes, examples, error format.
- `docs/MODULES.md` — manifests, the JSON-lines protocol, Rust input modules, outputs, installation.
- `docs/BOT.md` — Telegram setup, commands, environment, testing.
- `docs/TESTING.md` — how to run and verify the server, modules, installer and bot.

## For a new community

Quick start on a clean machine:

```sh
musns-server init --name "My Community" --username admin --password <password>
musns-server --root .
```

`init` writes `custom/settings.toml` and creates the admin account. Add a
Telegram bot token with `--bot-token` if needed (it is written to `data/bot_token`,
not to the settings file). Open `/register` or log in as the admin, then install
modules. By default only an admin may install a module; set
`module_install = "any_user"` in `custom/settings.toml` only on a trusted
network.

Customize without touching core code:

- `custom/settings.toml`: name, logo, accent, language, public address,
  registration, enabled modules, install policy.
- `custom/modules/`: modules that override built-ins by name.
- `custom/style.css`: site styles override.
- `custom/bot/personality.json`: partial overrides of bot replies.

Update by pulling a newer build and restarting; keep `data/` and `custom/`
persistent. `UPGRADING.md` lists the migrations, especially the admin-only
module install default.

## Important limitations

- Users have username/password accounts and sessions (30-day tokens), but there is still no per-entry ownership. Any key/session with `write:entries` can modify/delete any entry, and any with `read:private` can read all private entries. API keys remain available as principals, and subscriptions belong to a key or a user account.
- The server does not terminate TLS. Put it behind a reverse proxy (Caddy/nginx) with HTTPS if it leaves localhost.
- API keys are stored hashed in SQLite, but generated keys are also written in plaintext to `data/keys.json`; module keys are stored in plaintext in the `modules` table so they can be injected into module processes. Keep `data/` private.
- Installing a module executes its build and later its code. Only install modules you trust.
- No rate limiting, CORS configuration, or audit UI is included. The `invocations` table records module calls (success/failure) for basic forensics.
- The site uses HttpOnly session cookies and never stores API keys in the browser. API keys remain available for scripts and module-to-module calls, so keep them private.
