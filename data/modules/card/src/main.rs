//! card: publishes interactive cards. Built on the Rust SDK.
//!
//! The module publishes HTML events and returns either a fallback payload, an
//! abstract output, or per-frontend output for the site and Telegram.

use musns_sdk::run;
use serde_json::{json, Value};

fn publish(title: &str, html: &str) -> Result<i64, String> {
    let response = musns_sdk::publish(title, html, "html", true)?;
    response["feed_id"]
        .as_i64()
        .ok_or_else(|| "publish returned no feed_id".to_string())
}

fn str_arg(args: &musns_sdk::Args, name: &str, fallback: &str) -> String {
    let value = args.str_or(name, fallback).trim();
    if value.is_empty() {
        fallback.to_string()
    } else {
        value.to_string()
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn interactive_page() -> String {
    r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>card</title></head>
<body>
  <h2>Card Publisher</h2>
  <p>Post a note or ping directly from your dashboard.</p>
  <form id="card-form">
    <label>Title <input id="card-title" placeholder="Quick update"></label>
    <label>Note <input id="card-body" placeholder="Write something..."></label>
    <button type="submit">Publish note</button>
    <button type="button" id="card-ping">Ping</button>
  </form>
  <pre id="card-out">Ready.</pre>
<script>
const out = document.getElementById('card-out');
async function callCard(fn, args) {
  out.textContent = 'Running...';
  try {
    const r = await fetch('/api/modules/card/call', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ function: fn, args })
    });
    out.textContent = JSON.stringify(await r.json(), null, 2);
  } catch (e) { out.textContent = 'Error: ' + e; }
}
document.getElementById('card-form').onsubmit = (e) => {
  e.preventDefault();
  callCard('note', {
    title: document.getElementById('card-title').value,
    body: document.getElementById('card-body').value
  });
};
document.getElementById('card-ping').onclick = () => callCard('ping', {});
</script>
</body></html>"#
        .to_string()
}

fn handle(function: &str, args: &musns_sdk::Args) -> Result<Value, String> {
    let data = match function {
        "page" => {
            let feed_id = publish("Card: interactive page", &interactive_page())?;
            json!({ "feed_id": feed_id })
        }
        "note" => {
            let title = str_arg(args, "title", "Note");
            let body = str_arg(args, "body", "Hello from card.");
            let html = format!("<div><h3>{}</h3><p>{}</p></div>", esc(&title), esc(&body));
            let feed_id = publish(&format!("Card: {title}"), &html)?;
            json!({ "feed_id": feed_id, "message": format!("Published '{title}'") })
        }
        "ping" => {
            let feed_id = publish(
                "Card: pong",
                "<div><h3>Pong</h3><p>Card module is online.</p></div>",
            )?;
            json!({ "feed_id": feed_id, "pong": true })
        }
        // Abstract output: the module describes the result once; each output
        // frontend (site, Telegram) renders it in its own native format.
        "abstract_note" => {
            let title = str_arg(args, "title", "Abstract");
            let body = str_arg(args, "body", "Hello from an abstract card.");
            let html = format!("<div><h3>{}</h3><p>{}</p></div>", esc(&title), esc(&body));
            let feed_id = publish(&format!("Card: {title}"), &html)?;
            let abstract_output = json!({
                "kind": "note",
                "title": format!("Card: {title}"),
                "body": body,
                "html": html,
                "reply": format!("🃏 Published abstract note '{title}'"),
                "actions": [
                    { "label": "🏓 Ping", "function": "ping", "args": {} }
                ]
            });
            json!({
                "feed_id": feed_id,
                "output": { "mode": "abstract", "abstract": abstract_output }
            })
        }
        // Direct per-frontend output: the module supplies native payloads for
        // the site (HTML card) and the Telegram bot (compact text, callable
        // functions, and a contextual reply keyboard).
        "direct" => {
            let title = str_arg(args, "title", "Direct");
            let body = str_arg(args, "body", "Hello from a direct card.");
            let html = format!("<div><h3>{}</h3><p>{}</p></div>", esc(&title), esc(&body));
            let feed_id = publish(&format!("Card: {title}"), &html)?;
            let outputs = json!({
                "site": {
                    "title": format!("Card: {title}"),
                    "format": "html",
                    "html": html,
                    "actions": [
                        { "label": "🏓 Ping", "function": "ping", "args": {} }
                    ]
                },
                "telegram": {
                    "text": format!("🃏 Card: {title}\n{body}"),
                    "functions": [
                        { "name": "ping", "label": "🏓 Ping card", "args": {} },
                        { "name": "note", "label": "📝 Repeat note", "args": { "title": title, "body": body } }
                    ],
                    "reply_keyboard": [
                        ["🧩 Modules", "📡 Events"],
                        [{ "text": "🏓 Card ping", "command": "/call card ping" }, "❓ Help"]
                    ]
                }
            });
            json!({
                "feed_id": feed_id,
                "output": { "mode": "output-dependent", "outputs": outputs }
            })
        }
        _ => return Err(format!("unknown function '{function}'")),
    };
    Ok(data)
}

fn main() {
    run(|function, args| handle(function, args));
}