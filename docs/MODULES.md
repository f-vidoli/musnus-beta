# Modules

Modules are registered in the `modules` table and described by a `manifest.json`. There are two kinds:

- **input**: a Rust executable that exposes named functions. The server spawns it per call.
- **output**: a static frontend (HTML/CSS/JS/assets). It is served at `/outputs/<name>/` and must use the HTTP API.

The default input examples are `data/modules/card` (interactive HTML cards) and `data/modules/calc` (math); `data/modules/site` and `data/modules/telegram` are default outputs. Every module under `data/modules/` is registered at startup with the same status as modules installed from a URL/archive.

## Write your first module

A module is a manifest plus one executable entrypoint. The server starts the
entrypoint once per call, sends one JSON request on stdin, and reads one JSON
response on stdout. The Python and Rust SDKs provide the loop, argument
conversion, API calls and output helpers; a Python script needs no build step.

### Python

`manifest.json`:

```json
{
  "name": "hello",
  "kind": "input",
  "version": "1.0.0",
  "description": "Greet someone.",
  "entrypoint": "main.py",
  "functions": [
    {"name": "greet", "params": [{"name": "who", "type": "string", "description": "Person to greet"}]}
  ]
}
```

`main.py` (make it executable with `chmod +x main.py`):

```python
#!/usr/bin/env python3
import musns

@musns.function
def greet(who: str = "world"):
    return {"reply": f"Hello {who}"}

musns.run()
```

The server adds `sdk/python` to `PYTHONPATH`, so `import musns` works without
installing anything. Use `musns.publish`, `musns.get_var`/`set_var`,
`musns.get_state`/`set_state`, `musns.call`, `musns.abstract`,
`musns.per_output` and `musns.escape` for the API and output helpers. The
module directory can live outside the repository; the SDK is provided by the
server.

Install and call:

```sh
curl -X POST http://127.0.0.1:8787/api/modules/install \
  -H "Authorization: Bearer $KEY" -H 'Content-Type: application/json' \
  -d '{"url":"file:///tmp/hello.tar.gz"}'

curl -X POST http://127.0.0.1:8787/api/modules/hello/call \
  -H "Authorization: Bearer $KEY" -H 'Content-Type: application/json' \
  -d '{"function":"greet","args":{"who":"Ana"}}'
```

Redeploy: send the same archive with `"replace": true`. The new version is
built/validated in a temporary directory first; the swap and database row
happen only on success, and the module id is preserved so subscriptions,
puppet state and variable subscriptions survive. Without `replace`, a
duplicate name returns 400.

### Rust (musns-sdk)

`Cargo.toml`:

```toml
[dependencies]
musns-sdk = { git = "https://github.com/f-vidoli/musnus-beta" }
serde_json = "1"
```

The server's default build patches the git dependency to the bundled
`sdk/rust` with `cargo build --config`, so builds work from a `--data`
directory. Built-in modules in this repository use a path dependency for
offline builds. Add a `build.command` only when you need something other than
`cargo build --release`; a module with no build command and no `Cargo.toml` is
treated as a script and not built.

`src/main.rs`:

```rust
use musns_sdk::run;
use serde_json::json;

fn main() {
    run(|function, args| match function {
        "greet" => Ok(json!({
            "reply": format!("Hello {}", args.str_or("who", "world"))
        })),
        other => Err(format!("unknown function '{other}'")),
    });
}
```

The manifest is the same shape as the Python example; set `entrypoint` to
`target/release/hello` or another built binary. Install/redeploy with the same
curl commands as above (the archive must contain `manifest.json` and the
built or source files).

## Manifest schema

```json
{
  "name": "adder",
  "kind": "input",
  "version": "1.0.0",
  "description": "Adds two integers.",
  "entrypoint": "target/release/adder",
  "build": {
    "command": "cargo build --release",
    "timeout_secs": 300
  },
  "functions": [
    {
      "name": "add",
      "description": "Add two integers.",
      "params": [
        { "name": "a", "type": "integer", "description": "First addend" },
        { "name": "b", "type": "integer", "description": "Second addend" }
      ]
    }
  ],
  "builtin": true
}
```

| Field | Required | Notes |
|---|---|---|
| `name` | yes | 1-64 chars, letters/numbers/`-`/`_`. Used as the module name and install folder. |
| `kind` | yes | `"input"` or `"output"`. |
| `version` | no | Free-form string. |
| `description` | no | Shown in listings. |
| `entrypoint` | no | Input default: `target/release/<name>`. Output default: `index.html`. Must be relative, no `..`. |
| `build.command` | no | Shell command run for input modules. Default `cargo build --release`. |
| `build.timeout_secs` | no | Build timeout, default 300. |
| `functions` | for input | Declarative list of functions. The server uses this for metadata/help; the executable decides what it actually implements. |
| `params` | no | `{name, type, description}` metadata. |
| `builtin` | no | Used by startup to scan repo `data/modules/`/`outputs/`. Installed modules are not built-in. |

Validation: safe name/kind, safe entrypoint, non-empty build command if provided. Function names should be unique; the server does not enforce uniqueness. A malformed manifest is rejected with 400.

## Input module protocol

The server spawns:

```
<source>/<entrypoint>
```

with `current_dir = source` and these environment variables:

- `MUSNS_API_URL` — public API base (e.g. `http://127.0.0.1:8787`)
- `MUSNS_API_KEY` — this module's key (has `read:private`, `write:entries`, `call:modules`)
- `MUSNS_MODULE_NAME`, `MUSNS_MODULE_ID`

The server writes one JSON line to stdin:

```json
{"id":1,"function":"add","args":{"a":2,"b":3}}
```

The module must write one JSON line to stdout:

```json
{"ok":true,"data":{"result":5}}
```

or on failure:

```json
{"ok":false,"error":"missing integer argument 'a'"}
```

The server closes stdin after the request, reads stdout with a 20-second timeout, waits for the process to exit, parses the response, records an invocation, and returns the data. **A module should exit after responding** (or exit when stdin reaches EOF). If it stays alive without exiting, the call can hang at the wait step even after the response is read.

The bundled `adder` is a minimal reference implementation:

```rust
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};

fn int_arg(args: &Value, name: &str, index: usize) -> Result<i64, String> {
    match args {
        Value::Object(map) => map
            .get(name)
            .and_then(Value::as_i64)
            .ok_or_else(|| format!("missing integer argument '{name}'")),
        Value::Array(values) => values
            .get(index)
            .and_then(Value::as_i64)
            .ok_or_else(|| format!("missing integer at position {index}")),
        _ => Err("args must be a JSON object or array".to_string()),
    }
}

fn handle(request: &Value) -> Result<Value, String> {
    let function = request.get("function").and_then(Value::as_str).unwrap_or("");
    let args = request.get("args").cloned().unwrap_or(Value::Null);

    let data = match function {
        "add" => {
            let a = int_arg(&args, "a", 0)?;
            let b = int_arg(&args, "b", 1)?;
            json!({ "result": a + b })
        }
        _ => return Err(format!("unknown function '{function}'")),
    };

    Ok(json!({ "ok": true, "data": data }))
}

fn main() {
    let stdin = io::stdin();
    let mut stdout = io::stdout();

    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let response = match serde_json::from_str::<Value>(trimmed) {
            Ok(request) => match handle(&request) {
                Ok(response) => response,
                Err(err) => json!({ "ok": false, "error": err }),
            },
            Err(err) => json!({ "ok": false, "error": format!("invalid JSON request: {err}") }),
        };

        if writeln!(stdout, "{response}").is_err() {
            break;
        }
        let _ = stdout.flush();
    }
}
```

Build it with `cargo build --release`; the default entrypoint is `target/release/adder`.

## Output modes

Input modules can return a JSON `data` object with an optional `output` field describing how frontends should render the result. This keeps `data` backwards compatible: modules without `output` still work exactly as before (mode `fallback`).

| Mode | What the module returns | What output modules do |
|---|---|---|
| `fallback` | plain JSON `data` (no `output` key, or `output.mode: "fallback"`) | format the JSON generically |
| `abstract` | a frontend-neutral description in `output.abstract` (or shorthand top-level `data.abstract`) | parse it into native site HTML or Telegram text/buttons |
| `output-dependent` | native payloads keyed by output module name in `output.outputs` (or shorthand `data.outputs`) | use its own key directly; the server can narrow the response to one caller frontend |

The `site` and `telegram` output modules both implement the abstract → output-dependent translation: the module describes *what* happened once, and each frontend decides *how* to present it. `abstract` payloads commonly contain `kind`, `title`, `body` or `html`, `reply`, and `actions`/`options`. `outputs.site` accepts `{title, format: "html", html, actions}` (or plain text in `body`/`reply`); `outputs.telegram` accepts `{text, functions, inline_keyboard, options, reply_keyboard, done}`.

Examples (see `data/modules/card/src/main.rs` for runnable functions `ping`, `abstract_note`, and `direct`):

```json
// fallback (default)
{"ok": true, "data": {"feed_id": 1, "pong": true}}

// abstract: parsed by site and Telegram independently
{"ok": true, "data": {
  "feed_id": 2,
  "output": {"mode": "abstract", "abstract": {
    "kind": "note",
    "title": "Card: Idea",
    "body": "Hello",
    "html": "<div><h3>Card: Idea</h3><p>Hello</p></div>",
    "reply": "🃏 Published abstract note 'Idea'",
    "actions": [{"label": "🏓 Ping", "function": "ping", "args": {}}]
  }}
}}

// output-dependent: direct per-frontend payloads
{"ok": true, "data": {
  "feed_id": 3,
  "output": {"mode": "output-dependent", "outputs": {
    "site": {"title": "Card: Demo", "format": "html", "html": "<div>...</div>",
             "actions": [{"label": "🏓 Ping", "function": "ping", "args": {}}]},
    "telegram": {
      "text": "🃏 Card: Demo\nHello",
      "functions": [{"name": "ping", "label": "🏓 Ping card", "args": {}}],
      "reply_keyboard": [["🧩 Modules", "📡 Events"],
                         [{"text": "🏓 Card ping", "command": "/call card ping"}, "❓ Help"]]
    }
  }}
}}
```

`telegram.functions` become inline buttons that call module functions (arguments are stored per chat); `telegram.reply_keyboard` replaces the buttons under the Telegram typing bar. See [docs/BOT.md](BOT.md#reply-keyboard-and-module-outputs) for the lifecycle and restore rules.

`POST /api/modules/{target}/call` adds a top-level `output` envelope while keeping `data` untouched. Callers select a frontend via the `frontend` body field, `?frontend=`, or `X-Musns-Frontend` (in that priority order: header > query > body). With a frontend selected, `output` contains `frontend` and `payload` narrowed to that frontend; without one, `output.outputs` contains the full map.

## Calling other modules from an input module

Input modules use the API like any other client. The module key is already in `MUSNS_API_KEY`.

```rust
let base = std::env::var("MUSNS_API_URL")?;
let key = std::env::var("MUSNS_API_KEY")?;
let status = reqwest::blocking::Client::new()
    .post(format!("{}/api/modules/adder/call", base.trim_end_matches('/')))
    .bearer_auth(key)
    .json(&serde_json::json!({
        "function": "add",
        "args": { "a": 2, "b": 3 }
    }))
    .send()?
    .status();
```

`{target}` can be a module name or numeric id. The callee must be an enabled input module, and the caller's key needs `call:modules` (module keys have it). A failure returns a non-2xx/JSON error; handle it in your function and return `{"ok":false,"error":...}` to the server.

`greeter` does exactly this in `compose`: it calls `adder.add`, then writes a public entry.

## Modifying the database from an input module

Use the normal API with the module key. Example: create a private entry.

```rust
let response = reqwest::blocking::Client::new()
    .post(format!("{}/api/entries", base.trim_end_matches('/')))
    .bearer_auth(key)
    .json(&serde_json::json!({
        "title": "From greeter",
        "body": "Written by an input module",
        "visibility": "private"
    }))
    .send()?;
```

The module key has `write:entries`, so this works. Remember there is no ownership model: any module key can write any entry.

## Subscribing to variables and publishing event boards

Module keys also have `read:variables`/`write:variables`, so an input module can manage variables and subscribe them to its own functions.

Subscribe first, then set the variable; the server invokes the function on every value change:

```rust
// Subscribe greeter.remember to the greet_name variable.
let _ = reqwest::blocking::Client::new()
    .post(format!("{}/api/variables/greet_name/subscriptions", base.trim_end_matches('/')))
    .bearer_auth(key)
    .json(&serde_json::json!({"module": "greeter", "function": "remember"}))
    .send()?;

// Change the value; subscribed input functions receive:
// {"variable":"greet_name","value":"Ada","event":"change"}
let _ = reqwest::blocking::Client::new()
    .post(format!("{}/api/variables", base.trim_end_matches('/')))
    .bearer_auth(key)
    .json(&serde_json::json!({"name": "greet_name", "value": "Ada"}))
    .send()?;
```

To publish to a module's Markdown event board (including your own):

```rust
let _ = reqwest::blocking::Client::new()
    .post(format!("{}/api/modules/greeter/events", base.trim_end_matches('/')))
    .bearer_auth(key)
    .json(&serde_json::json!({"title": "Build", "body": "Module output"}))
    .send()?;
```

The file lives at `data/events/<module>.md`; the same publish replaces that module's latest feed row (or appends with `replace:false`) so `/api/feed` and the site `/feed` page stay in sync. The bot `/events` command still reads the boards. Avoid self-subscription: a module subscribing to its own changes can trigger recursively.

## UI / bot dialog (optional)

Manifests can declare how the bot (and future web renderer) drives interaction.

Levels:
- **Conversation (level 1):** `ui.mode: "conversation"`, `ui.handler: "<function>"`. Bot calls handler with `{"event":"message","text":"...","state":{...}}`; handler returns `{"reply":"...","done":false,"state":{...},"options":[{"label":"Yes","value":"yes"}]}`.
- **Abstract UI (level 2):** `ui.summary` + `ui.actions[]` (`id,function,label,description,fields[]`). Field: `name,label,type,prompt,required,options[{value,label}]`. Bot prompts step-by-step and uses Telegram inline buttons for options/booleans.
- **Functions only (level 3):** no `ui`; server/bot auto-derive actions/fields from `functions[]/params[]` (labels from names, bool => Yes/No buttons).

This keeps module authoring low-effort while allowing full custom dialogs when needed.

## Puppets (manifest-only, externally controlled)

A puppet is a manifest module that has no entrypoint and is never spawned. Use it for external state/API-managed objects. Minimal manifest:

```json
{
  "name": "demo",
  "kind": "puppet",
  "version": "1.0.0",
  "description": "Manifest-only puppet",
  "functions": []
}
```

Install it with `POST /api/modules/install` (any credential). It is listed with `"kind": "puppet"` and an empty entrypoint. Manage its JSON state through:

- `GET /api/puppets/{target}` — read state (or `GET /api/modules/{target}/puppet`).
- `PUT /api/puppets/{target}` — replace state; accept `{"state":{...}}`, `{"data":{...}}`, or the object directly.
- `POST /api/puppets/{target}/move` — set `"to":"public"|"personalized"` in state and append a feed entry; `/api/modules/{target}/puppet/move` is equivalent.
- `GET /api/puppets` — list all puppets and states.

Puppets cannot be called (`POST /modules/{target}/call` returns 400), subscribed to variables, or subscribed as modules. Removing the module (admin) deletes its state and feed entries. The manifest may still carry a `description` and any future `state_schema`; the server does not enforce a schema yet.

## Building input modules

Default:

```
cargo build --release
```

with:

```
CARGO_TARGET_DIR=<module>/target
```

So the binary lands in `<module>/target/release/<name>`, matching the default entrypoint. The server captures stdout/stderr, enforces `build.timeout_secs`, and on failure deletes the partially installed module and returns the log tail.

Custom builds: set `build.command` to any shell command. Example for a different binary name:

```json
{
  "build": {
    "command": "cargo build --release --bin my_bin",
    "timeout_secs": 600
  },
  "entrypoint": "target/release/my_bin"
}
```

For built-ins, the server builds when the executable is missing at startup. To force a rebuild after editing source, stop the server and delete the binary (for example `data/modules/adder/target/release/adder`), then restart. Editing the manifest alone does not trigger a build.

## Output modules

An output module is a folder with a manifest and static assets:

```json
{
  "name": "dashboard",
  "kind": "output",
  "version": "1.0.0",
  "description": "Standalone dashboard.",
  "entrypoint": "index.html",
  "builtin": true
}
```

No build step. The server serves the folder at `/outputs/<name>/` (and `/outputs/<name>/<asset>`). Installed outputs live in `data/modules/<name>`; built-ins live in `outputs/<name>`. Installed output takes precedence over a built-in with the same name (though duplicate installation is rejected anyway).

The frontend must not open the database. Use `fetch('/api/...')` with an `Authorization` header when needed. The site output sends `frontend: "site"` on module calls and renders `output` via `data/modules/site/output.js` (abstract and `outputs.site` payloads become HTML cards and callable action buttons, with module CSS stripped so dashboard styling applies). The dashboard and board are small references.

Asset paths: the examples use absolute paths (`/data/modules/site/style.css`). If you rename/move an installed output, either rewrite paths or use relative paths so the output stays self-contained. The server serves installed outputs from their own folder, but absolute `/outputs/<old-name>/...` paths would point at the old module.

## Installing modules

Automatic, via the API (see `docs/API.md`):

```bash
curl -X POST http://127.0.0.1:8787/api/modules/install   -H "Authorization: Bearer $KEY"   -H 'Content-Type: application/json'   -d '{"url":"https://github.com/<owner>/<repo>"}'
```

The installer downloads a tarball, extracts it, finds the manifest, builds Rust inputs, copies outputs, and registers the module. GitHub repo/tree URLs, direct tar URLs and `file://` archives are supported. Public GitHub repos only (the tarball endpoint is unauthenticated); private repos need a different download strategy.

Installed modules live in `<data>/modules` by default. Pass `--modules-dir <dir>` or set `MUSNS_MODULES_DIR` to use a custom folder; installs, updates, replacements, outputs and startup seeding all use that folder. The default site directory is `<modules-dir>/site` unless `--site` is given.

Manual/development options:

1. Put the module under `data/modules/<name>` (or `outputs/<name>`) with `"builtin": true`, build the binary, and restart the server. Startup scans these folders.
2. Build a tarball and install it:

```bash
tar czf /tmp/module.tar.gz -C /path/to/module .
curl -X POST http://127.0.0.1:8787/api/modules/install   -H "Authorization: Bearer $KEY"   -H 'Content-Type: application/json'   -d "{"url":"file:///tmp/module.tar.gz"}"
```

For a GitHub-style source tree, the manifest must be at the archive root or in a subdirectory the locator can find (root or up to three levels deep).

Installed modules can be rebuilt and removed through the API with an admin-scoped key:

```bash
# rebuild an installed input module
curl -X POST http://127.0.0.1:8787/api/modules/smoke-adder/update \
  -H "Authorization: Bearer $ADMIN"

# remove an installed module (built-ins are protected)
curl -X DELETE http://127.0.0.1:8787/api/modules/smoke-adder \
  -H "Authorization: Bearer $ADMIN"
```

`update` rebuilds inputs from their stored source; outputs are static and return 400. `DELETE` cascades invocation history and removes the installed source directory under `data/modules/`. Subscriptions are separate: any valid key can subscribe/unsubscribe itself to input modules; only admin can update/remove installed modules.

## Testing a module locally

Run the executable directly with one request line:

```bash
printf '%s
' '{"function":"add","args":{"a":2,"b":3}}' | ./target/release/adder
```

Expected:

```json
{"ok":true,"data":{"result":5}}
```

Then test it through the API after installing/built-in registration:

```bash
curl -s -X POST http://127.0.0.1:8787/api/modules/adder/call   -H "Authorization: Bearer $KEY"   -H 'Content-Type: application/json'   -d '{"function":"add","args":{"a":2,"b":3}}'
```

For a module that calls the API, ensure `MUSNS_API_URL` and `MUSNS_API_KEY` are set when running it manually (or test through the server, which injects them).

## Built-in modules and rebuilds

At startup the server scans `data/modules/*/manifest.json` and `data/modules/*/manifest.json` where `"builtin": true`. It builds missing input binaries and registers/upserts the modules. Built-in output modules are served from the repo.

Because built-ins are registered by name, editing `data/modules/greeter` and restarting will not rebuild it if `data/modules/greeter/target/release/greeter` still exists. Remove the binary (or its `target` directory) to force a rebuild.
