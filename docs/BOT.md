# Telegram bot

`data/modules/telegram` is a separate Rust client. It long-polls Telegram and uses only the HTTP API; it never opens SQLite. The server, the bot and the web frontends therefore share one auth and data model.

## Setup

1. Create a bot with BotFather and copy the token (`123456:ABC...`).
2. Get an API key that can read private entries, write entries, call modules, and (if the bot should fetch its token from SnuS) `bot:token`. The seeded `bot` key in `data/keys.json` has all of these. Or create one:

```bash
./target/debug/musns-server key \
  --db data/mu.db \
  --label mybot \
  --scopes read:public,read:private,write:entries,call:modules,bot:token
```

3. Export the key and run the bot. If the server has `TELEGRAM_BOT_TOKEN` configured (or `data/bot_token`) and the bot key has `bot:token`, the bot fetches the token from `GET /api/bot/token` and the `TELEGRAM_BOT_TOKEN` variable is optional. Otherwise export the token.

## Environment

| Variable | Required | Default |
|---|---|---|
| `TELEGRAM_BOT_TOKEN` | no (if SnuS has the token) | — |
| `TELEGRAM_BOT_USERNAME` | no (server-side; for `t.me` deep links) | — |
| `API_KEY` | yes | — |
| `API_BASE` | no | `http://127.0.0.1:8787` |
| `TELEGRAM_API_BASE` | no | `https://api.telegram.org` (override for tests/mocks) |
| `POLL_TIMEOUT` | no | `25` seconds |

Set `TELEGRAM_BOT_USERNAME` on the server (or `bot_username` in `token.json`) to enable one-click `https://t.me/<bot>?start=link_<CODE>` buttons in the dashboard's Sync Telegram flow.

## Run

```bash
export API_KEY="$(jq -r .bot data/keys.json)"
export API_BASE='http://127.0.0.1:8787'

# Optional when the server holds the token:
# export TELEGRAM_BOT_TOKEN='123456:replace-me'

cargo run -p musns-bot
```

Or with the release binary:

```bash
cargo build --release
TELEGRAM_BOT_TOKEN='...' API_KEY='...' ./target/release/musns-bot
```

The bot logs each handled message and reply length. Keep the token and `API_KEY` private; do not commit them.

## Commands

| Command | What it does |
|---|---|
| `/start`, `/help` | Show the grouped command list (Modules, Account, Entries). |
| `/link <code>`, `/start link_<code>` | Sync with a one-time code from the dashboard (recommended). |
| `/modules` | List modules (tap to open). |
| `<module>` or `/start <module>` | Start a module dialog (description + action buttons + Back to modules). |
| `/subscribe <module>` | Subscribe (login required) and show module actions. |
| `/unsubscribe <module>` / `/subscriptions` | Manage subscriptions (login required). |
| `/call <module> <function> [json-args]` | Run an action; missing args are asked step-by-step with Cancel buttons; results offer Run again / Back. |
| `/cancel` | Cancel current dialog (or tap the Cancel button / reply-keyboard Cancel). |
| `/keyboard` | Restore the default reply keyboard buttons. |
| `/login <username> <password>` | Start a private session for this chat; password message is deleted when possible. |
| `/register <username> <password>` | Create an account and log in; password message is deleted when possible. |
| `/logout` | End this chat's session and unlink it. |
| `/account`, `/me`, `/whoami` | Show the current account and scopes. |
| `/public` | List public entries (id, title, body snippet). |
| `/private` | List private entries (requires login). |
| `/entry <id>` | Show one entry (requires login). |
| `/add <title> | <body>` | Add a **private** entry (requires login). |
| `/events [module]` | Show module event boards. |

Examples:

```text
/call adder add {"a":40,"b":2}
/add Note | Remember to buy coffee
/add public Shout | Hello board
/call greeter compose {"name":"Ada"}
/events
/events greeter
```

Notes:

- A persistent reply keyboard offers **Modules**, **Events**, **Account** and **Help**; tapping any of them works like the corresponding slash command. Module outputs can replace these buttons temporarily; see [Reply keyboard and module outputs](#reply-keyboard-and-module-outputs).
- Inline keyboards include Cancel on every prompt, Back to modules on module action menus, and Run again / Back to `<module>` after a module call finishes. Multi-step dialogs edit the existing message with `editMessageText` instead of stacking new messages.
- `/call` args must be valid JSON; if they are not, the bot passes `null`, which usually produces a function error. Use JSON for objects/arrays.
- Group commands with a bot suffix work: `/call@mybot adder add {"a":1,"b":2}`.
- Prefer `/link <code>` (generated on the dashboard) over `/login` / `/register`: passwords sent in chat are removed with `deleteMessage` when Telegram allows it, but `/link` avoids sending them at all.
- Chat → account links are persisted in SQLite (`telegram_chats`). At startup the bot mints fresh session tokens via `GET /api/bot/sessions`, so linked users stay signed in across bot restarts. `/logout` removes the link and revokes the token.
- `/private`, `/add`, `/entry`, and `/call` require a user session; `/public` and `/events` can use the bot key (or no credentials).
- `/events` reads `GET /api/events`, which exposes each module's `data/events/<module>.md` board. It is public; use `/events <module>` to limit the reply to one board.
- The bot uses one `getUpdates` offset per process. Run only one bot instance per token, otherwise updates can be consumed by the wrong process.

## Reply keyboard and module outputs

The bot calls modules with `frontend: "telegram"` (body, query, or header) and reads the normalized `output` envelope from `/api/modules/{target}/call`:

- `fallback`: generic JSON text plus Run again / Back inline buttons.
- `abstract`: translated into native Telegram text (`reply` or `title` + `body`/`html` → plain text), inline buttons from `actions`/`options`, and optional `reply_keyboard`.
- `output-dependent`: `outputs.telegram` is used directly. `text`, `functions` (inline buttons that call module functions with preset args), `inline_keyboard`/`options`, `done`, and `reply_keyboard` are supported.

`reply_keyboard` (also accepted as `keyboard`) is an array of rows; cells are button text strings or `{"text": "...", "command": "/call card ping"}` objects. The `command` hint is used internally to map a tapped button back to a command and is stripped before sending to Telegram. `set_reply_keyboard` / `restore_reply_keyboard` / `send_markup` maintain a per-chat keyboard override, and `deliver` applies keyboard changes on `sendMessage` (Telegram only updates persistent Reply Keyboards on a new message, never via `editMessageText`).

The custom buttons last while the module output is active and are restored to the default menu when the input module drops the conversation (`done: true`), on `Cancel` / `m:back`, on `/keyboard`, `/logout`, `/modules`, or `/help`. Buttons tied to an ongoing conversation are also restored automatically on the next reply once the pending conversation is gone.

## How it works

1. Use `TELEGRAM_BOT_TOKEN` if set; otherwise it is fetched from `GET /api/bot/token` with `API_KEY` (requires `bot:token` or admin).
2. Call `GET /api/bot/sessions` with `API_KEY` to mint fresh session tokens for persisted Telegram chats.
3. `POST {TELEGRAM_API_BASE}/bot<token>/getUpdates?offset=&timeout=POLL_TIMEOUT`.
4. For each update, resolve the chat's session token and parse the command or callback. `/link` and `/login` persist the chat → account link via `/api/bot/link` or `/api/bot/session`; private commands call `/api/*` with that session, while `/public` can use `API_KEY`.
5. Deliver replies with `sendMessage`, or `editMessageText` when stepping through a button dialog; best-effort `deleteMessage` removes plaintext passwords.
6. Advance the offset past processed updates.

This is polling only; a webhook mode is not implemented.

## Testing without a real Telegram token

`tests/mock_telegram.py` is a tiny HTTP mock that serves one update and records `sendMessage` bodies:

```bash
cd /tmp
SENT_LOG=/tmp/sent.log MOCK_PORT=8899 python3 /path/to/tests/mock_telegram.py &
# If the server holds the bot token, omit TELEGRAM_BOT_TOKEN and ensure the bot
# key has bot:token. Otherwise set it to FAKE for the mock.
API_KEY="$(jq -r .bot data/keys.json)" \
API_BASE='http://127.0.0.1:8787' \
TELEGRAM_API_BASE='http://127.0.0.1:8899' \
POLL_TIMEOUT=1 \
/path/to/target/debug/musns-bot
cat /tmp/sent.log
```

The default mock update is `/call adder add {"a":40,"b":2}`, so the recorded reply should contain `42`. To exercise login and a private command in one run, set `MOCK_UPDATES` to a JSON array, e.g. a `/login alice secret123` update followed by `/private` or `/call ...` updates. Set `MOCK_UPDATE` to test another single command, e.g. `/add Bot works | via telegram` (this requires a prior login in the same run).

The full smoke test uses this mock and checks the bot reply automatically:

```bash
bash tests/smoke_test.sh
```

## Deploying

A minimal systemd service (use an `EnvironmentFile` with mode 600 rather than putting secrets in the unit):

```ini
[Unit]
Description=muSnuS Telegram bot
After=network.target

[Service]
EnvironmentFile=/etc/musns-bot.env
ExecStart=/opt/musns/target/release/musns-bot
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

`/etc/musns-bot.env`:

```sh
TELEGRAM_BOT_TOKEN=...
API_KEY=musns_...
API_BASE=http://127.0.0.1:8787
```

The bot only needs outbound HTTPS to Telegram and reachability to `API_BASE`. If the server is behind a reverse proxy, point `API_BASE` at the public HTTPS URL (or keep both on localhost and use a private network).

## Limitations

- Text messages only; no photos/documents/voice.
- There is no password reset from Telegram; use `/link` to sync a website session instead of typing a password in chat.
- The bot key can still use `/public`; private/call commands require a logged-in user session.
- No webhook mode, no update persistence/retry beyond Telegram's delivery semantics.
- No rate limiting on the bot side; Telegram limits apply.
- A bot key with private/write scopes is powerful; treat the token and key as secrets.
