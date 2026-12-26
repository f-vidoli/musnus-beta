use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::time::Duration;

fn publish(title: &str, html: &str) -> Result<i64, String> {
    let base = std::env::var("MUSNS_API_URL").map_err(|_| "missing MUSNS_API_URL".to_string())?;
    let key = std::env::var("MUSNS_API_KEY").map_err(|_| "missing MUSNS_API_KEY".to_string())?;
    let url = format!("{}/api/modules/card/events", base.trim_end_matches('/'));
    let resp = ureq::post(&url)
        .timeout(Duration::from_secs(10))
        .set("Authorization", &format!("Bearer {key}"))
        .send_json(json!({ "title": title, "body": html, "format": "html" }))
        .map_err(|err| format!("publish failed: {err}"))?;
    let value: Value = resp
        .into_json()
        .map_err(|err| format!("invalid JSON from server: {err}"))?;
    if !value.get("ok").and_then(Value::as_bool).unwrap_or(false) {
        return Err(value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("unknown API error")
            .to_string());
    }
    value
        .get("feed_id")
        .and_then(Value::as_i64)
        .ok_or_else(|| "publish returned no feed_id".to_string())
}

fn str_arg(args: &Value, name: &str, fallback: &str) -> String {
    args.get(name)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or(fallback)
        .to_string()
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

fn handle(req: &Value) -> Result<Value, String> {
    let function = req.get("function").and_then(Value::as_str).unwrap_or("");
    let args = req.get("args").unwrap_or(&Value::Null);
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
    Ok(json!({ "ok": true, "data": data }))
}

fn main() {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line in stdin.lock().lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let resp = serde_json::from_str::<Value>(trimmed)
            .map_err(|e| format!("invalid JSON request: {e}"))
            .and_then(|req| handle(&req))
            .unwrap_or_else(|e| json!({ "ok": false, "error": e }));
        if writeln!(stdout, "{resp}").is_err() {
            break;
        }
        let _ = stdout.flush();
    }
}
