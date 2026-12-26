//! guide: an interactive conversation module built on the Rust SDK.

use musns_sdk::run;
use serde_json::{json, Value};

fn chat(args: &musns_sdk::Args) -> Result<Value, String> {
    let text = args.str_or("text", "").trim();
    let step = args
        .get("state")
        .and_then(Value::as_object)
        .and_then(|state| state.get("step"))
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
    Ok(data)
}

fn main() {
    run(|function, args| match function {
        "chat" => chat(args),
        other => Err(format!("unknown function '{other}'")),
    });
}