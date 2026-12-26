use serde_json::{json, Value};
use std::io::{self, BufRead, Write};

fn handle(req: &Value) -> Result<Value, String> {
    let function = req.get("function").and_then(Value::as_str).unwrap_or("");
    if function != "chat" {
        return Err(format!("unknown function '{function}'"));
    }
    let args = req.get("args").unwrap_or(&Value::Null);
    let text = args
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let step = args
        .get("state")
        .and_then(|s| s.get("step"))
        .and_then(Value::as_str)
        .unwrap_or("start");

    let data = if text == "/start" || step == "start" {
        json!({
            "reply": "🧭 What would you like to explore?",
            "done": false,
            "state": { "step": "topic" },
            "options": [
              { "label": "🧩 Modules", "value": "modules" },
              { "label": "📡 Events", "value": "events" },
              { "label": "🔐 Accounts", "value": "accounts" }
            ]
        })
    } else {
        let reply = match text.to_ascii_lowercase().as_str() {
            "modules" => "🧩 Use /modules to browse available modules and tap one to open its action menu.",
            "events" => "📡 Use /events to inspect published module event boards.",
            "accounts" => "🔐 Use /register or /login to unlock private entries, subscriptions, and module calls.",
            _ => "✅ Got it! Send /help anytime to see every command.",
        };
        json!({ "reply": reply, "done": true, "state": {} })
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
