use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::time::{SystemTime, UNIX_EPOCH};

fn handle(req: &Value) -> Result<Value, String> {
    let function = req.get("function").and_then(Value::as_str).unwrap_or("");
    let args = req.get("args").unwrap_or(&Value::Null);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let data = match function {
        "status" => json!({ "ok": true, "timestamp": now, "message": "ticker running" }),
        "on_change" => {
            let variable = args.get("variable").and_then(Value::as_str).unwrap_or("");
            let value = args.get("value").and_then(Value::as_str).unwrap_or("");
            json!({ "handled": true, "variable": variable, "value": value, "timestamp": now })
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
