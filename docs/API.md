# API reference

Base URL (default): `http://127.0.0.1:8787/api`

All request/response bodies are JSON. Successful responses wrap data in `{"ok": true, ...}`. Errors are `{"ok": false, "error": "message"}` with an appropriate HTTP status.

Authentication:

```http
Authorization: Bearer musns_...
```

or:

```http
X-API-Key: musns_...
```

There are two credential kinds:

- **API keys** created with `musns-server key` (or seeded `site`/`bot`/`admin`). The plaintext is shown once; only SHA-256 hashes are stored.
- **Username/password sessions**. Register or log in and receive a `musns_sess_...` token. Sessions expire after 30 days and can be revoked with `POST /logout`.

Public reads do not need a credential. Private reads, writes and module calls do. Both API keys and user sessions can use the same endpoints; user subscriptions are stored per account, while API-key subscriptions remain per key.

## Endpoints

| Method | Path | Auth | Description |
|---|---|---|---|
| GET | `/health` | none | Liveness check. |
| POST | `/register` | public (first user becomes admin) | Create a user and return a session token. Later users are standard. |
| POST | `/login` | none | Log in with username/password; returns a session token. |
| POST | `/logout` | user session | Revoke the current session. |
| GET | `/bootstrap` | none | First-run flag and configured `bot_username` (for `t.me` deep links). |
| GET | `/bot/token` | `bot:token` or admin | Return the configured Telegram bot token. |
| POST | `/bot/link` | `bot:token` or admin | Redeem a one-time link code for `chat_id` and persist the chat → account link. |
| POST | `/bot/session` | `bot:token` or admin | Persist an existing user session token for `chat_id`. |
| POST | `/bot/logout` | `bot:token` or admin | Remove a persisted chat link and revoke its session token. |
| GET | `/bot/sessions` | `bot:token` or admin | Mint fresh session tokens for all persisted Telegram chats (used at bot startup). |
| GET | `/users` | admin | List users and scopes (no password hashes). |
| POST | `/users` | admin | Create a user without returning a token. |
| GET | `/entries` | none for public; `read:private` for private/all | List entries. |
| POST | `/entries` | `write:entries` | Create an entry. |
| GET | `/entries/{id}` | none for public; `read:private` for private | Read one entry. |
| PATCH | `/entries/{id}` | `write:entries` | Update title/body/visibility. |
| DELETE | `/entries/{id}` | `write:entries` | Delete an entry. |
| GET | `/modules` | none | List modules and their functions. |
| GET | `/modules/{target}/manifest` | none | Get one module's info/manifest data. |
| GET | `/modules/{target}/invocations` | admin | Status, last run, timeouts, and recent invocation history. |
| POST | `/modules/{target}/call` | `call:modules` | Call an input module function. |
| POST | `/modules/install` | any valid key | Install/build a module from a URL. |
| GET | `/me` | any valid key | Return the key label and scopes. |
| GET | `/subscriptions` | any valid key | List modules subscribed by this key. |
| POST | `/subscriptions/{target}` | any valid key | Subscribe to an input module (201). |
| DELETE | `/subscriptions/{target}` | any valid key | Unsubscribe (200). |
| GET | `/variables` | `read:variables` or `admin` | List named variables. |
| POST | `/variables` | `write:variables` or `admin` | Create/update a variable and notify subscribers. |
| GET | `/variables/{name}` | `read:variables` or `admin` | Read one variable. |
| GET | `/variables/{name}/subscriptions` | `read:variables` or `admin` | List module subscriptions. |
| POST | `/variables/{name}/subscriptions` | `write:variables` or `admin` | Subscribe an input module to a variable. |
| DELETE | `/variables/{name}/subscriptions` | `write:variables` or `admin` | Remove a module/function subscription. |
| GET | `/events` | none | List every module's Markdown event board. |
| POST | `/modules/{target}/events` | `write:entries` or `admin` | Replace the module's latest board/feed item (or append with `replace:false`). |
| GET | `/feed` | none for public; session for personalized | Public and personalized feed entries; the site dashboard shows the personalized list. |
| GET | `/puppets` | any valid key | List manifest-only puppets and their external state. |
| GET/PUT | `/puppets/{target}` | any valid key | Read/update a puppet's external JSON state. |
| POST | `/puppets/{target}/move` | any valid key | Move a puppet and append a feed entry. |
| GET/PUT | `/modules/{target}/puppet` | any valid key | Same puppet read/update via the module route. |
| POST | `/modules/{target}/puppet/move` | any valid key | Same puppet move via the module route. |
| DELETE | `/modules/{target}` | `admin` | Remove an installed module. |
| POST | `/modules/{target}/update` | `admin` | Rebuild an installed input module. |

`{target}` is a module id (integer) or module name.

## Accounts and sessions

`POST /register` accepts `{"username","password","scopes?"}` and is public. On a fresh database with no users it bootstraps the first account (admin if no scopes are supplied); when users already exist it creates a standard user and ignores requested scopes. The response includes `token`, `session`, `user_id`, `username`, `label`, and `scopes`.

`POST /login` accepts the same credentials and returns a fresh session token plus an HttpOnly `musns_session` cookie (Path=/, SameSite=Lax, 30 days). Browser/site calls can rely on the cookie; non-browser clients can still send the returned token as a bearer key. Passwords are stored as Argon2id hashes with per-password salts; sessions are stored only as SHA-256 hashes and expire after 30 days. `POST /logout` revokes the session and clears the cookie. There is no API-key login on the site. `GET /users` and `POST /users` are admin-only; the create endpoint does not return a token.

User scopes default to `read:public,read:private,write:entries,call:modules`. Supply `scopes` as a comma-separated string to grant `admin` or other scopes. The CLI can create accounts without starting the server:

```bash
./target/debug/musns-server user add --db data/mu.db \
  --username alice --password 'secret123' \
  --scopes read:public,read:private,write:entries,call:modules
./target/debug/musns-server user list --db data/mu.db
```

Subscriptions made through a session use `user_subscriptions`, so they follow the account rather than one browser. API keys continue to use the original `subscriptions` table.

## Entries

This is the module-side entry API. There is no user-facing entry CRUD page; modules write entries here or publish event-board/feed rows.

### `GET /entries`

Query parameters:

- `visibility=public` (default), `private`, or `all`. `private`/`all` require `read:private`.
- `limit` — default 50, clamped to 1..=200.
- `offset` — default 0.

Response:

```json
{
  "ok": true,
  "visibility": "public",
  "entries": [
    {
      "id": 1,
      "title": "Hello",
      "body": "World",
      "visibility": "public",
      "created_at": 1797950311,
      "updated_at": 1797950311
    }
  ]
}
```

Timestamps are Unix seconds.

### `POST /entries`

Body:

```json
{
  "title": "A title",
  "body": "Optional body",
  "visibility": "public"
}
```

`visibility` defaults to `public`. Title is required, trimmed, max 200 characters; body max 200000 characters. Returns `201` with the created entry. Requires `write:entries`.

### `GET /entries/{id}`

Returns `{"ok":true,"entry":{...}}`. Private entries require `read:private`; public entries are readable without a key. Missing id returns 404.

### `PATCH /entries/{id}`

Body with any subset of `title`, `body`, `visibility`:

```json
{"title": "New title"}
```

At least one field is required. Returns the updated entry. Requires `write:entries`. There is no ownership check: any key with `write:entries` can update any entry.

### `DELETE /entries/{id}`

Returns `{"ok":true,"deleted":<id>}`. Requires `write:entries`. Missing id returns 404.

## Modules

### `GET /modules`

Returns a flat list of module objects:

```json
{
  "ok": true,
  "modules": [
    {
      "id": 1,
      "name": "adder",
      "kind": "input",
      "version": "1.0.0",
      "description": "Adds two integers...",
      "entrypoint": "target/release/adder",
      "enabled": true,
      "builtin": true,
      "functions": [
        {
          "name": "add",
          "description": "Add two integers...",
          "params": [
            { "name": "a", "type": "integer", "description": "First addend" },
            { "name": "b", "type": "integer", "description": "Second addend" }
          ]
        }
      ]
    }
  ]
}
```

No auth required; this is metadata.

### `GET /modules/{target}/manifest`

Returns `{"ok":true,"module":{...}}` with the same module object shape. Missing module returns 404.

### `POST /modules/{target}/call`

Body:

```json
{
  "function": "add",
  "args": { "a": 2, "b": 3 },
  "frontend": "site"
}
```

`args` can be any JSON value (object, array, string, number, null). The server passes it to the module unchanged. `frontend` is optional (see [Output modes](MODULES.md#output-modes)): it selects one frontend's payload from an `output-dependent` response. It can also be supplied as `?frontend=site` in the query string or the `X-Musns-Frontend: site` header (header wins over query and body).

Success:

```json
{
  "ok": true,
  "data": {"result": 5},
  "output": {"mode": "fallback", "payload": {"result": 5}}
}
```

`data` is always the module's raw response, unchanged. `output` is the normalized [output envelope](MODULES.md#output-modes): `{"mode":"fallback","payload":<data>}`, `{"mode":"abstract","abstract":{...}}`, or `{"mode":"output-dependent","frontend":"site","outputs":{...},"payload":<selected>}` (`frontend` is `null` and `payload` is `null` when the caller did not select one). If the module returns `{"ok":false,"error":"..."}`, or exits nonzero, the API returns HTTP 502 with `{"ok":false,"error":"..."}`. Missing module: 404. Wrong scope: 403. Non-input module: 400. Module timeout (20 s): 502.

Example with `adder`:

```bash
curl -s -X POST http://127.0.0.1:8787/api/modules/adder/call   -H "Authorization: Bearer $KEY"   -H 'Content-Type: application/json'   -d '{"function":"add","args":{"a":2,"b":3}}'
```

`greeter` demonstrates chained calls and a write:

```bash
curl -s -X POST http://127.0.0.1:8787/api/modules/greeter/call   -H "Authorization: Bearer $KEY"   -H 'Content-Type: application/json'   -d '{"function":"compose","args":{"name":"Arch"}}'
# {"ok":true,"data":{"name":"Arch","sum":5,"entry_id":3}}
```

## Install

### `POST /modules/install`

Body:

```json
{
  "url": "https://github.com/<owner>/<repo>",
  "subdir": "optional/subdir"
}
```

`subdir` is optional. Any valid API key is accepted (no special install scope).

Supported URLs:

- `https://github.com/<owner>/<repo>` (default branch)
- `https://github.com/<owner>/<repo>/tree/<ref>`
- `https://github.com/<owner>/<repo>/tree/<ref>/<subdir>`
- direct `https://.../archive.tar.gz`, `.tgz`, `.tar`
- `file:///path/to/archive.tar.gz` (useful offline/testing)

Behavior:

1. Download (120 s timeout, 30 MB max).
2. Extract tar (gzip or plain), rejecting traversal entries.
3. Find `manifest.json` (explicit subdir, root, or up to three levels deep; GitHub archive top-level folders are considered).
4. Validate it.
5. Copy to `data/modules/<name>` (skipping `target` and `.git`).
6. Build input modules with the manifest build command (default `cargo build --release`, `CARGO_TARGET_DIR=<module>/target`, default timeout 300 s). Output modules only need their entrypoint to exist.
7. Register the module and, for inputs, a module key.
8. Return `201` with the module object.

Errors include 400 for bad URLs/manifests/duplicate names, 502 for download/build failures (with a log tail), and 500 for server/IO errors.

Example:

```bash
curl -s -X POST http://127.0.0.1:8787/api/modules/install   -H "Authorization: Bearer $KEY"   -H 'Content-Type: application/json'   -d '{"url":"https://github.com/<owner>/<repo>"}'
```

Duplicate names return 400. Use `POST /modules/{target}/update` (admin) to rebuild an installed input module, and `DELETE /modules/{target}` (admin) to remove it. Outputs are static and cannot be rebuilt; remove and reinstall one if you need to change it.

### `GET /me`

Returns the authenticated principal's label and scopes (plus `user_id`/`username` for a session):

```json
{"ok": true, "label": "site", "scopes": ["read:public", "read:private", "write:entries", "call:modules"]}
```

Useful for frontends to decide whether to show administrative actions.

### Subscriptions

Subscriptions belong to an API key or a user session (per account). Only input modules can be subscribed; outputs are frontends and are not subscribable.

#### `GET /subscriptions`

Returns the current key's subscriptions as module objects:

```json
{
  "ok": true,
  "subscriptions": [
    {
      "id": 2,
      "name": "adder",
      "kind": "input",
      "version": "1.0.0",
      "description": "Adds two integers...",
      "entrypoint": "target/release/adder",
      "enabled": true,
      "builtin": true,
      "functions": [
        { "name": "add", "description": "Add two integers...", "params": [] }
      ]
    }
  ]
}
```

#### `POST /subscriptions/{target}`

`target` is a module name or id. Returns `201` with the module object. Subscribing twice returns `201` again (the row is ignored). Subscribing to an output returns `400`; a missing module returns `404`; an invalid key returns `403`.

```bash
curl -s -X POST http://127.0.0.1:8787/api/subscriptions/adder \
  -H "Authorization: Bearer $KEY"
```

#### `DELETE /subscriptions/{target}`

Returns `{"ok":true,"removed":true|false,"module":{...}}`. Removing a subscription that does not exist returns `200` with `"removed":false`. Missing module returns `404`.

```bash
curl -s -X DELETE http://127.0.0.1:8787/api/subscriptions/adder \
  -H "Authorization: Bearer $KEY"
```

### Variables and module subscriptions

Variables are named plain-text values. A module subscribes to a variable with an input function name; when the variable changes, the server invokes that function with:

```json
{"variable": "greet_name", "value": "Ada", "event": "change"}
```

Subscriptions are one-way from the server to modules. A module cannot subscribe to itself; admins can manage subscriptions. The variable write still succeeds even if a triggered module fails, and the response lists per-trigger results.

#### `GET /variables`

Returns all variables:

```json
{"ok": true, "variables": [{"name": "greet_name", "value": "Ada", "updated_by": "admin", "updated_at": 1797970710}]}
```

#### `POST /variables`

Create or update a variable. The body is `{"name": "...", "value": "..."}`. Returns the variable, whether it changed, and the `triggers` array:

```json
{
  "ok": true,
  "variable": {"name": "greet_name", "value": "Ada", "updated_by": "admin", "updated_at": 1797970710},
  "changed": true,
  "triggers": [
    {"module": "greeter", "function": "remember", "ok": true}
  ]
}
```

The first write creates the row; later writes only trigger when the value actually differs. Variable names are trimmed, must be 1–128 characters, and cannot contain control characters. `updated_by` is the key/session label.

#### `GET /variables/{name}`

Returns one variable or `404` when it does not exist.

#### `GET /variables/{name}/subscriptions`

Returns subscriptions for a variable as `[{"module": "...", "function": "...", "created_at": ...}]`.

#### `POST /variables/{name}/subscriptions`

Subscribe an input module to a variable change:

```json
{"module": "greeter", "function": "remember"}
```

Returns `{"ok":true,"created":true,"variable":"...","module":"...","function":"..."}`. Duplicate subscriptions return `200` with `"created":false`. `404` means the variable or module is missing; `400` means the module is disabled, is an output, or does not expose that function; `403` means a module tried to subscribe to itself.

#### `DELETE /variables/{name}/subscriptions`

Remove one subscription. Body is the same `{"module","function"}` shape. Returns `{"ok":true,"removed":true|false}`. Deleting a missing subscription succeeds.

### Event boards

Every module has an event board at `data/events/<module>.md` (or `.html` when the latest entry is HTML). By default `POST /api/modules/{target}/events` replaces that module's latest entry in both the board and the feed, keeping older Markdown board sections; add `"replace": false` to append a new Markdown entry instead. The endpoint accepts `{"title": "...", "body": "...", "replace": true|false, "format": "markdown"|"html"}`. Set `format: "html"` (or send an HTML document/body) to publish an interactive HTML page instead of Markdown; HTML events replace the module page and feed row, and the site renders them in a sandboxed same-origin iframe so page JavaScript can call `/api/modules/{target}/call` with the user's session. HTML append is rejected; use Markdown for append-only history. The endpoint requires `write:entries` (admin works too) and returns the board content, feed id, format, and whether it replaced:

```json
{"ok": true, "module": "greeter", "updated_at": 1797970721, "markdown": "# greeter\n\n## 1797970721 — Build\n\n..."}
```

`GET /api/events` returns `{ "boards": [ { "id", "name", "kind", "puppet", "builtin", "updated_at", "markdown" } ] }`. Boards are public; output and puppet modules are included. Removing a module deletes its board file and feed entries.

### Feed

The feed is the renamed event/activity surface and the dashboard's only content. `POST /api/modules/{target}/events` updates the module's latest `feed_entries` row (replacing the previous latest) so the feed and board stay in sync; `replace:false` appends a new Markdown row. Feed items include a `format` (`markdown` or `html`). The Markdown board remains the readable source of truth. `GET /api/feed` returns both lists; the site dashboard renders only `personalized` (entries from modules the user subscribes to):

```json
{
  "ok": true,
  "public": [
    {"id": 1, "title": "Hello feed", "body": "This is a public event.",
     "published_at": 1797972523, "module_id": 2, "module": "greeter",
     "kind": "input", "puppet": false, "builtin": true}
  ],
  "personalized": [],
  "authenticated": false
}
```

`public` is every feed entry (newest first, capped at 200). `personalized` contains entries from modules the caller subscribes to: `user_subscriptions` for a session, `subscriptions` for an API key. Anonymous callers get an empty personalized list. The site dashboard renders only `personalized`; `/feed` and `/events` alias the dashboard. There is no user-side entry page; `/entries` returns 404. Entries remain available to modules through `POST /api/entries` and the event-board endpoint.

### Puppets

A puppet is a manifest module with `"kind": "puppet"`. It has no entrypoint and is never spawned, called, or subscribed to. Its mutable JSON state lives in `puppet_states`; the external API reads/updates it directly. Puppets are still listed in `/api/modules` with `"kind": "puppet"`, `"entrypoint": ""`, and `"puppet": true` where exposed.

Install one like any module:

```bash
curl -s -X POST http://127.0.0.1:8787/api/modules/install \
  -H "Authorization: Bearer $ADMIN" \
  -H 'Content-Type: application/json' \
  -d '{"url":"file:///tmp/puppet.tar.gz"}'
```

Then manage it:

```bash
# List puppets and state
curl -s http://127.0.0.1:8787/api/puppets -H "Authorization: Bearer $ADMIN"

# Read/update state (body is {"state": {...}} or the state object itself)
curl -s http://127.0.0.1:8787/api/puppets/demo -H "Authorization: Bearer $ADMIN"
curl -s -X PUT http://127.0.0.1:8787/api/puppets/demo \
  -H "Authorization: Bearer $ADMIN" -H 'Content-Type: application/json' \
  -d '{"state":{"position":3,"tag":"moved"}}'

# Move and append a feed entry
curl -s -X POST http://127.0.0.1:8787/api/puppets/demo/move \
  -H "Authorization: Bearer $ADMIN" -H 'Content-Type: application/json' \
  -d '{"to":"public","title":"Moved","body":"External puppet movement"}'
```

`to` must be `public` or `personalized` and is stored in the puppet state as `feed`; feed visibility itself remains subscription-based. Any valid key may manipulate a puppet in this API; use the normal server permissions/keys to restrict who can reach the server. `DELETE /api/modules/{target}` (admin) removes the puppet, its state, and its feed entries. The equivalent `/api/modules/{target}/puppet` and `/api/modules/{target}/puppet/move` routes are also available.

### Updating and removing modules

Both operations require the `admin` scope and only affect installed modules (modules with `builtin=false`).

#### `POST /modules/{target}/update`

Rebuilds an installed input module from its stored source directory and refreshes the stored entrypoint. Returns `200` with the updated module object. Built-in modules and output modules return `400`; a missing module returns `404`.

```bash
curl -s -X POST http://127.0.0.1:8787/api/modules/smoke-adder/update \
  -H "Authorization: Bearer $ADMIN"
```

#### `DELETE /modules/{target}`

Removes the module row and its source directory (when it is an installed module under `data/modules/`), cascading invocation history. Returns `{"ok":true,"deleted":"<name>"}`. Built-in modules return `400`; missing modules return `404`.

```bash
curl -s -X DELETE http://127.0.0.1:8787/api/modules/smoke-adder \
  -H "Authorization: Bearer $ADMIN"
```

Module calls already running are not terminated; a removed module's next call returns `404`.

## Status codes and errors

| Status | Meaning |
|---|---|
| 200 | OK |
| 201 | Created (entry or module) |
| 400 | Bad request, validation failure, duplicate module, bad archive/manifest |
| 403 | Missing/invalid key or missing scope |
| 404 | Unknown entry/module |
| 502 | Module process failed/timeout or download/build failed |
| 500 | Server/internal error |

Example error:

```json
{"ok": false, "error": "API key 'readonly' lacks the required scope 'read:private'"}
```

## Scope summary

| Scope | Needed for |
|---|---|
| `read:private` | private entries and private/all listings |
| `write:entries` | creating/updating/deleting entries |
| `call:modules` | invoking input modules |
| `read:variables` | listing/reading variables and subscriptions |
| `write:variables` | creating/updating variables and adding/removing subscriptions |
| `admin` | removing/rebuilding installed modules; also access to `/bot/token` |
| `bot:token` | reading `/bot/token` and managing persisted Telegram chat links (`/bot/*`) |
| `read:public` | technically not required for public reads; included in seeded keys for completeness |

Install is deliberately not scope-gated: any valid key or user session can install. Removing and rebuilding installed modules requires `admin`. The seeded `admin` key has `admin`; an existing admin key is upgraded with that scope (and `bot:token`) on server start. Treat keys and session tokens as secrets.
