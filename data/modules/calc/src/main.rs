use serde_json::{json, Value};
use std::io::{self, BufRead, Write};

fn num_arg(args: &Value, name: &str) -> Result<f64, String> {
    args.get(name)
        .and_then(Value::as_f64)
        .ok_or_else(|| format!("missing number '{name}'"))
}

fn int_arg(args: &Value, name: &str) -> Result<i64, String> {
    args.get(name)
        .and_then(Value::as_i64)
        .ok_or_else(|| format!("missing integer '{name}'"))
}

fn handle(req: &Value) -> Result<Value, String> {
    let function = req.get("function").and_then(Value::as_str).unwrap_or("");
    let args = req.get("args").unwrap_or(&Value::Null);
    let data = match function {
        "add" => {
            let (a, b) = (int_arg(args, "a")?, int_arg(args, "b")?);
            let result = a + b;
            json!({ "expression": format!("{a} + {b} = {result}"), "result": result })
        }
        "multiply" => {
            let (a, b) = (int_arg(args, "a")?, int_arg(args, "b")?);
            let result = a * b;
            json!({ "expression": format!("{a} × {b} = {result}"), "result": result })
        }
        "temp" => {
            let value = num_arg(args, "value")?;
            let unit = args
                .get("unit")
                .and_then(Value::as_str)
                .unwrap_or("f")
                .to_ascii_lowercase();
            match unit.as_str() {
                "c" => {
                    let out = (value - 32.0) * 5.0 / 9.0;
                    json!({ "expression": format!("{value:.1}°F = {out:.1}°C"), "result": (out * 10.0).round() / 10.0 })
                }
                "f" => {
                    let out = value * 9.0 / 5.0 + 32.0;
                    json!({ "expression": format!("{value:.1}°C = {out:.1}°F"), "result": (out * 10.0).round() / 10.0 })
                }
                _ => return Err("unit must be 'c' or 'f'".to_string()),
            }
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
