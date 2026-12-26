# Architecture

## 1. Big picture

```
        HTTP + JSON                     HTTP + JSON
data/modules/site/ (JS)  ------------------------->  musns-server  ------------------------->  SQLite (data/mu.db)

                                              |        +--> input module subprocesses (adder, greeter, installed modules)
Telegram bot (data/modules/telegram) --------------------+------ uses the same /api, never opens SQLite
```

The server is the only component that opens the database. The site, output frontends and Telegram bot are clients of the HTTP API. Input modules are separate OS processes that the server spawns; they also use the HTTP API (with a per-module key) when they need to call other modules or write entries.

## 2. Components

| Component | Responsibility |
|---|---|
| `crates/server` | HTTP routing, auth, SQLite access, entry CRUD, module registry, module invocation, GitHub/tarball installation, static site and output serving. |
| `data/modules/telegram` | Telegram `getUpdates` polling, command parsing, calls to `/api/*`, `sendMessage`. No DB access. |
| `data/modules/site/` | Main static frontend: dashboard, catalog/browse, entries. Vanilla JS, HTML, CSS. Calls `/api/*`. |
| `data/modules/{calc,card,guide,ticker}` | Built-in Rust input modules: math/temperature conversions, interactive HTML card publishing, guided setup, and developer health/transform hooks. |

## 3. Database

SQLite file (default `data/mu.db`), WAL mode, foreign keys on.

```sql
CREATE TABLE users (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    username TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,       -- Argon2id hash, never the plaintext
    scopes TEXT NOT NULL,              -- comma-separated scopes
    created_at INTEGER NOT NULL
);

CREATE TABLE sessions (
    token_hash TEXT PRIMARY KEY,       -- SHA-256 of the bearer session token
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
);

CREATE TABLE user_subscriptions (
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    module_id INTEGER NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (user_id, module_id)
);

CREATE TABLE entries (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    title TEXT NOT NULL,
    body TEXT NOT NULL DEFAULT '',
    visibility TEXT NOT NULL DEFAULT 'public' CHECK (visibility IN ('public','private')),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE api_keys (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    key_hash TEXT NOT NULL UNIQUE,   -- SHA-256 of the bearer token
    label TEXT NOT NULL,
    scopes TEXT NOT NULL,            -- comma-separated scopes, including admin for lifecycle operations
    created_at INTEGER NOT NULL
);

CREATE TABLE modules (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL UNIQUE,
    kind TEXT NOT NULL CHECK (kind IN ('input','output')),
    source TEXT NOT NULL,            -- directory containing the module
    manifest TEXT NOT NULL,          -- JSON manifest text
    entrypoint TEXT NOT NULL,        -- relative path from source
    api_key TEXT NOT NULL DEFAULT '',-- plaintext, injected into input processes
    enabled INTEGER NOT NULL DEFAULT 1,
    builtin INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);

CREATE TABLE subscriptions (
    key_id INTEGER NOT NULL REFERENCES api_keys(id) ON DELETE CASCADE,
    module_id INTEGER NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (key_id, module_id)
);

CREATE TABLE variables (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL UNIQUE,
    value TEXT NOT NULL,
    updated_by TEXT NOT NULL DEFAULT '',
    updated_at INTEGER NOT NULL
);

CREATE TABLE variable_subscriptions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    variable_id INTEGER NOT NULL REFERENCES variables(id) ON DELETE CASCADE,
    module_id INTEGER NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    function_name TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE (variable_id, module_id, function_name)
);

CREATE TABLE invocations (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    module_id INTEGER NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    function_name TEXT NOT NULL,
    ok INTEGER NOT NULL,
    error TEXT,
    created_at INTEGER NOT NULL
);
```

Notes:

- Users are separate from entries: there is still no per-entry ownership. A key/session with `write:entries` can change/delete any entry; one with `read:private` can read all private entries.
- API keys and session tokens are stored only as SHA-256 hashes. Plaintext keys are shown when created (or in `data/keys.json` on first run); session tokens are generated per login and never stored plaintext.
- Passwords are stored as Argon2id hashes with a random per-password salt; the server verifies with `verify_password`.
- Input modules get a per-module key. It is stored in plaintext in `modules.api_key` so the server can inject it into the process, and its hash is inserted into `api_keys` with the label `module:<name>` and full data scopes. This is a deliberate simplification for a small self-hosted server; see limitations.
- `subscriptions` belongs to a key id and a module id; `user_subscriptions` belongs to a user id and a module id. The API accepts only input modules. Deleting a user/key cascades its subscriptions. `invocations` is append-only bookkeeping for module calls.
- `variables` stores named plain-text values and `variable_subscriptions` stores input-module/function subscriptions to them. On update, the server invokes each subscribed function with `{"variable": name, "value": value, "event": "change"}`; per-trigger failures are returned in the API response but do not roll back the variable. Deleting a variable cascades its subscriptions; deleting a module cascades its subscriptions. Module keys include `read:variables`/`write:variables`; user scopes do not by default.
- `modules.puppet` marks manifest-only puppet modules. They have no entrypoint and are never spawned, called, or subscribed to. `puppet_states(module_id, data, updated_at)` stores their external JSON state; `feed_entries(module_id, title, body, published_at)` is the queryable feed layer for `/api/feed` (public plus subscription-scoped personalized entries), while `data/events/<module>.md` remains the Markdown board. `POST /api/modules/{target}/events` writes both the board and a feed row. Removing a module deletes its board, feed entries, and puppet state.
- Sessions expire after 30 days. `POST /login` and `POST /register` set an HttpOnly `musns_session` cookie (`Path=/`, `SameSite=Lax`, 30-day `Max-Age`); the token is also returned for non-browser clients. `POST /api/logout` revokes the row and clears the cookie. The site no longer accepts API keys; expired/invalid cookies fail authentication.

## 4. Authentication and scopes

Clients send either:

```
Authorization: Bearer musns_...
```

or `X-API-Key: musns_...`.

The server hashes the token with SHA-256 and looks it up. API keys carry scopes. Users are created with public `POST /api/register` (first user becomes admin, later users standard) or admin-only `POST /api/users`; `POST /api/login` returns a session token and sets an HttpOnly session cookie; `POST /api/logout` revokes the session and clears the cookie. The login/register response includes `token`, `user_id`, `username`, and `scopes`.

User scopes default to `read:public,read:private,write:entries,call:modules`; admin and `bot:token` are additional scopes. The seeded admin key has `admin` (and `bot:token` after migration); the bot key has `bot:token` for fetching the token from SnuS.

API key/session scopes:

| Scope | Grants |
|---|---|
| `read:public` | public entries (public reads do not require any key anyway) |
| `read:private` | private entries, `visibility=private` and `visibility=all` |
| `write:entries` | POST/PATCH/DELETE `/api/entries` |
| `call:modules` | POST `/api/modules/{target}/call` |
| `read:variables` | `GET /api/variables`, `/api/variables/{name}`, `/api/variables/{name}/subscriptions` |
| `write:variables` | `POST /api/variables`, `POST/DELETE /api/variables/{name}/subscriptions` |
| `bot:token` | `GET /api/bot/token` |
| (user session) | login/logout identity; user scopes as granted |

Enforcement:

| Endpoint | Requirement |
|---|---|
| `GET /api/entries?visibility=public` | none |
| `GET /api/entries?visibility=private|all` | valid key with `read:private` |
| `POST /api/entries` | `write:entries` |
| `GET/PATCH/DELETE /api/entries/{id}` | private entry needs `read:private`; write operations need `write:entries` |
| `GET /api/modules`, `/api/modules/{target}/manifest` | none (metadata only) |
| `POST /api/modules/{target}/call` | valid key with `call:modules` |
| `GET /api/me`, `GET /api/subscriptions` | any valid key or user session |
| `POST/DELETE /api/subscriptions/{target}` | any valid key or session; input modules only |
| `GET/POST /api/variables` | read/write scopes or admin |
| `GET /api/variables/{name}`, `/api/variables/{name}/subscriptions` | `read:variables` or admin |
| `POST/DELETE /api/variables/{name}/subscriptions` | `write:variables` or admin |
| `GET /api/events` | none (public board listing) |
| `GET /api/feed` | none for public; subscription scoping needs a key/session |
| `GET/PUT /api/puppets`, `/api/puppets/{target}`, `/api/modules/{target}/puppet` | any valid key or session |
| `POST /api/puppets/{target}/move`, `/api/modules/{target}/puppet/move` | any valid key or session |
| `POST /api/modules/{target}/events` | `write:entries` or admin |
| `DELETE /api/modules/{target}`, `POST /api/modules/{target}/update` | `admin` |
| `POST /api/modules/install` | any valid key or session (see limitation) |
| `POST /api/register` | public; first user bootstrap/admin, later users standard |
| `POST /api/login` | none |
| `POST /api/logout` | valid user session |
| `GET/POST /api/users` | `admin` |
| `GET /api/bot/token` | `bot:token` or `admin` |

There is no per-entry ownership, no password reset, and no rate limiting. A compromised user password allows that user's scopes until the password is changed or the token expires/revoked.

## 5. Entry CRUD flow

1. Request parses `visibility` (default `public`), `limit` (default 50, max 200) and `offset`.
2. For private/all listings, the server authenticates and checks `read:private` before touching rows.
3. Queries are parameterized. Public listings select only `visibility='public'`; private listings select `visibility='private'`; `all` selects both.
4. Writes validate title length/body size/visibility, insert/update, and return the full row.
5. DELETE returns `{"ok":true,"deleted":<id>}` or 404.

## 6. Module call flow

`POST /api/modules/{target}/call` where `target` is a numeric id or a module name.

1. Authenticate and check `call:modules`.
2. Resolve the module row (id or name). Reject non-input modules and disabled modules.
3. Build the request:
   ```json
   {"id":1,"function":"<function>","args":<json value>}
   ```
4. Spawn `<source>/<entrypoint>` with `current_dir = source` and:
   - `MUSNS_API_URL` — public API base (default from the listen address, or `MUSNS_PUBLIC_URL`)
   - `MUSNS_API_KEY` — the module's key
   - `MUSNS_MODULE_NAME`, `MUSNS_MODULE_ID`
5. Write the request as one JSON line to stdin, close stdin, read stdout with a 20-second timeout.
6. Parse `{"ok":true,"data":...}` or `{"ok":false,"error":"..."}`. On failure, kill/wait and return HTTP 502 with the error (plus exit code if the process exited nonzero).
7. Insert a row into `invocations` and return `{"ok":true,"data":...}` to the caller.

One process is spawned per call. The bundled modules read one request and exit; a module can also loop until stdin closes.

Modules call other modules like any other call: a module uses its own `MUSNS_API_KEY` to POST `/api/modules/{name}/call`, and the server applies the same auth/scope checks (the module key has `call:modules`).

DB writes by modules use `POST /api/entries` with the module key. The module key has `write:entries`.

## 7. Installation flow

`POST /api/modules/install` with `{"url": "...", "subdir": "..."}`.

1. Authenticate any valid key.
2. Resolve the download URL:
   - GitHub `github.com/owner/repo` -> `https://api.github.com/repos/owner/repo/tarball` (redirect followed).
   - GitHub `tree/<ref>/<subdir>` -> tarball for the ref, subdir carried to manifest discovery.
   - Direct `.tar.gz`/`.tgz`/`.tar` or `file://` URL -> fetch/read directly.
3. Download with a 120 s timeout and 30 MB cap.
4. Extract gzip or plain tar, rejecting parent-directory traversal entries.
5. Locate `manifest.json`: explicit subdir, archive root, or a directory up to three levels deep. For GitHub repo subdirs, the archive's top-level folder is also checked.
6. Validate the manifest (name/kind/function names/entrypoint relative path).
7. Copy the module to `data/modules/<name>` (skipping `target` and `.git`). If the name exists, return 400.
8. For input modules: run the build command (default `cargo build --release`) with `CARGO_TARGET_DIR=<module>/target` and a timeout (default 300 s). Capture output; on failure remove the partial module and return 502 with a log tail.
9. For output modules: verify the entrypoint exists (default `index.html`).
10. Generate a module key for input modules, register its hash in `api_keys` as `module:<name>`, store the plaintext in `modules.api_key`, and insert the module row.
11. Return `201` with the module info.

Installed outputs are served from `data/modules/<name>` before falling back to the repo's built-in `outputs/<name>`.

### Updating and removing installed modules

Both operations require the `admin` scope and reject built-in modules:

- `POST /api/modules/{target}/update`: rebuilds an installed input module from `data/modules/<name>` with the manifest build command, updates the stored entrypoint, and returns the module. Output modules and built-ins return `400`.
- `DELETE /api/modules/{target}`: deletes the module row and, when the source is the installed `data/modules/<name>` directory, removes that directory. Invocations cascade. Built-ins return `400`; missing modules return `404`.

Subscriptions are separate: any valid key or user session may subscribe/unsubscribe itself to input modules; `admin` is only needed for install-time build trust and module lifecycle changes.

## 8. Built-in modules and startup

At startup the server:

1. Creates the data directory and SQLite schema.
2. Generates/loads API keys and writes `data/keys.json` (mode 600) on first run. A startup migration creates `users`/`sessions`/`user_subscriptions`, upgrades the `admin` key with `admin`/`bot:token`, and upgrades the `bot` key with `bot:token` if missing.
3. Scans `<root>/data/modules/*/manifest.json` and `<root>/data/modules/*/manifest.json` with `"builtin": true`.
4. Builds missing input binaries with `cargo build --release` and `CARGO_TARGET_DIR=<input>/target`.
5. Upserts module rows and per-module keys.
6. Starts HTTP on the configured address.

Built-in binaries are rebuilt when the executable is missing, not on every source edit. To force a rebuild after editing an input module, stop the server, remove `data/modules/<name>/target/release/<name>` (and `target/` if desired), and restart.

## 9. Static serving

- `/` renders the single dashboard feed, `/browse` renders the catalog, and `/feed`/`/events` alias the dashboard; `/entries` is intentionally absent (404) because entries are module-side. Assets and unknown paths come from `data/modules/site/` (tower-http `ServeDir` fallback).
- `/outputs/<name>/` serves installed outputs from `data/modules/<name>` or built-ins from `outputs/<name>`.
- Path traversal is rejected; MIME types are guessed; `Cache-Control: no-cache`.
- The server does not implement CORS. All frontends are same-origin.

## 10. Telegram bot flow

1. Resolve the Telegram token: use `TELEGRAM_BOT_TOKEN` if set, otherwise call `GET /api/bot/token` with the bot key (requires `bot:token` or admin) to fetch the token SnuS holds.
2. Long-poll `getUpdates?offset=&timeout=N`.
3. For each message with text, parse the command. `/login <username> <password>` calls `/api/login` and stores the session token per chat; `/logout` calls `/api/logout`. `/public` uses the bot key; `/private`, `/add`, `/entry`, and `/call` use the chat's session token (or fail with "Please log in first").
4. Send the reply with `sendMessage`.
5. Advance `offset` past processed updates.

The bot keeps a per-chat session map in memory and fetches the token from SnuS when no environment token is set. It has no database access of its own; it is another API client. Chat → account links live in SQLite (`telegram_chats`), and at startup the bot calls `GET /api/bot/sessions` to mint fresh tokens for linked chats, so sessions survive restarts. Dialogs use `editMessageText` for in-place steps and best-effort `deleteMessage` to remove plaintext passwords.

## 11. Concurrency and operational notes

- SQLite is accessed through a small r2d2 pool (4 connections); writes are serialized by SQLite. Fine for a small deployment, not a high-throughput service.
- Builds and installs run on a blocking thread pool; module calls spawn short-lived processes.
- The server is single-process. There is no clustering or shared-nothing coordination.
- Backups: copy `data/mu.db` (and optionally `data/modules/`) while the server is stopped, or use SQLite's online backup tooling.
