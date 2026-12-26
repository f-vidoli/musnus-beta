# Project layout / data

## Code
- `crates/server` — HTTP API + SQLite + module registry/runner/installer + static site serving.
- `data/modules/telegram` — Telegram bot (API-only, no DB). Dialog driven by module manifests.
- `data/modules/site/` — main web UI (static JS/HTML/CSS).
- `data/modules/site/`, `data/modules/telegram/` — the site and the Telegram bot, both output modules.
- `data/modules/` — input modules (Rust). Each has `manifest.json` + `src/main.rs`.
  - `calc`: math and temperature conversion functions.
  - `card`: publishes interactive HTML cards and notes to the feed.
  - `guide`: guided setup assistant with button prompts.
  - `ticker`: developer-only background module (health checks, variable transforms).
- `docs/` — API/ARCHITECTURE/MODULES/BOT/TESTING.
- `tests/` — smoke tests.

## Runtime data (`--data`, default `./data`, gitignored)
- `mu.db` — SQLite (entries, modules, keys, sessions, subscriptions, feed, puppets).
- `keys.json` — generated API keys (0600).
- `modules/` — installed module sources/builds.
- `events/` — module event boards.

## Commands
- build: `cargo build`
- server: `cargo run -p musns-server -- --addr 127.0.0.1:8787`
- bot: `API_KEY=$(jq -r .bot data/keys.json) API_BASE=http://127.0.0.1:8787 cargo run -p musns-bot`
- test: `cargo test -q` ; smoke: `bash tests/smoke_test.sh`
