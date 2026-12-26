//! calc: a small math and temperature module built on the Rust SDK.

use musns_sdk::run;
use serde_json::{json, Value};

fn add(args: &musns_sdk::Args) -> Result<Value, String> {
    let a = args.int("a")?;
    let b = args.int("b")?;
    Ok(json!({
        "expression": format!("{a} + {b} = {}", a + b),
        "result": a + b
    }))
}

fn multiply(args: &musns_sdk::Args) -> Result<Value, String> {
    let a = args.int("a")?;
    let b = args.int("b")?;
    Ok(json!({
        "expression": format!("{a} × {b} = {}", a * b),
        "result": a * b
    }))
}

fn temp(args: &musns_sdk::Args) -> Result<Value, String> {
    let value = args.float("value")?;
    let unit = args.str_or("unit", "f").to_ascii_lowercase();
    match unit.as_str() {
        "c" => {
            let out = (value - 32.0) * 5.0 / 9.0;
            Ok(json!({
                "expression": format!("{value:.1}°F = {out:.1}°C"),
                "result": (out * 10.0).round() / 10.0
            }))
        }
        "f" => {
            let out = value * 9.0 / 5.0 + 32.0;
            Ok(json!({
                "expression": format!("{value:.1}°C = {out:.1}°F"),
                "result": (out * 10.0).round() / 10.0
            }))
        }
        _ => Err("unit must be 'c' or 'f'".to_string()),
    }
}

fn main() {
    run(|function, args| match function {
        "add" => add(args),
        "multiply" => multiply(args),
        "temp" => temp(args),
        other => Err(format!("unknown function '{other}'")),
    });
}