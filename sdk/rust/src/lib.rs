//! muSnuS SDK for Rust input modules.
//!
//! The server starts one module process per call, sends one JSON request on
//! stdin, and reads one JSON response from stdout. [`run`] handles that loop
//! and dispatches to your handler by function name.
//!
//! The API helpers wrap the small set of muSnuS calls used by modules:
//! publishing events, variables, puppet state, and calls to other modules.

use serde_json::{json, Map, Value};
use std::io::{BufRead, Write};
use std::time::Duration;

/// Request arguments, keyed by parameter name.
pub struct Args {
    raw: Map<String, Value>,
}

impl Args {
    pub(crate) fn new(raw: Value) -> Self {
        let raw = raw
            .as_object()
            .cloned()
            .unwrap_or_default();
        Self { raw }
    }

    /// Read a raw argument value (for JSON-typed parameters such as conversation
    /// state), or `None` when it is missing.
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.raw.get(name)
    }

    /// Read a string argument, or an error.
    pub fn str(&self, name: &str) -> Result<&str, String> {
        match self.raw.get(name) {
            Some(Value::String(value)) => Ok(value),
            Some(_) => Err(format!("argument '{name}' must be a string")),
            None => Err(format!("missing argument '{name}'")),
        }
    }

    /// Read a string argument, falling back to `default` when it is missing
    /// (or not a string).
    pub fn str_or<'a>(&'a self, name: &str, default: &'a str) -> &'a str {
        match self.raw.get(name) {
            Some(Value::String(value)) => value.as_str(),
            _ => default,
        }
    }

    /// Read an integer argument, or an error.
    pub fn int(&self, name: &str) -> Result<i64, String> {
        match self.raw.get(name) {
            Some(Value::Number(number)) => {
                if let Some(value) = number.as_i64() {
                    Ok(value)
                } else if let Some(value) = number.as_u64() {
                    i64::try_from(value)
                        .map_err(|_| format!("argument '{name}' is out of range"))
                } else if let Some(value) = number.as_f64() {
                    if value.fract() == 0.0 && value >= i64::MIN as f64 && value <= i64::MAX as f64 {
                        Ok(value as i64)
                    } else {
                        Err(format!("argument '{name}' must be an integer"))
                    }
                } else {
                    Err(format!("argument '{name}' must be an integer"))
                }
            }
            Some(Value::String(text)) => text
                .trim()
                .parse::<i64>()
                .map_err(|_| format!("argument '{name}' must be an integer")),
            Some(Value::Bool(_)) | Some(Value::Null) | Some(Value::Array(_)) | Some(Value::Object(_)) => {
                Err(format!("argument '{name}' must be an integer"))
            }
            None => Err(format!("missing argument '{name}'")),
        }
    }

    /// Read a float argument, or an error.
    pub fn float(&self, name: &str) -> Result<f64, String> {
        match self.raw.get(name) {
            Some(Value::Number(number)) => number
                .as_f64()
                .ok_or_else(|| format!("argument '{name}' must be a number")),
            Some(Value::String(text)) => text
                .trim()
                .parse::<f64>()
                .map_err(|_| format!("argument '{name}' must be a number")),
            Some(Value::Bool(_)) | Some(Value::Null) | Some(Value::Array(_)) | Some(Value::Object(_)) => {
                Err(format!("argument '{name}' must be a number"))
            }
            None => Err(format!("missing argument '{name}'")),
        }
    }

    /// Read a boolean argument, or an error.
    pub fn bool(&self, name: &str) -> Result<bool, String> {
        match self.raw.get(name) {
            Some(Value::Bool(value)) => Ok(*value),
            Some(Value::String(text)) => match text.trim().to_ascii_lowercase().as_str() {
                "true" => Ok(true),
                "false" => Ok(false),
                _ => Err(format!("argument '{name}' must be true or false")),
            },
            Some(_) => Err(format!("argument '{name}' must be true or false")),
            None => Err(format!("missing argument '{name}'")),
        }
    }
}

fn encode(path_segment: &str) -> String {
    let mut out = String::new();
    for byte in path_segment.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn base_url() -> String {
    std::env::var("MUSNS_API_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:8787".to_string())
        .trim_end_matches('/')
        .to_string()
}

fn api_key() -> String {
    std::env::var("MUSNS_API_KEY").unwrap_or_default()
}

fn module_name() -> String {
    std::env::var("MUSNS_MODULE_NAME").unwrap_or_else(|_| "module".to_string())
}

fn build(method: &str, path: &str) -> ureq::Request {
    ureq::request(method, &format!("{}{}", base_url(), path))
        .set("Authorization", &format!("Bearer {}", api_key()))
}

fn request(method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
    let response = match body {
        Some(body) => build(method, path)
            .timeout(Duration::from_secs(10))
            .set("Content-Type", "application/json")
            .send_json(body.clone()),
        None => build(method, path).timeout(Duration::from_secs(10)).call(),
    };
    let response = match response {
        Ok(response) => response,
        Err(ureq::Error::Status(code, response)) => {
            let text = response.into_string().unwrap_or_default();
            let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            return Err(value
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("HTTP {code}")));
        }
        Err(ureq::Error::Transport(error)) => return Err(error.to_string()),
    };
    let value: Value = response.into_json().map_err(|error| error.to_string())?;
    if !value.get("ok").and_then(Value::as_bool).unwrap_or(false) {
        return Err(value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("muSnuS API error")
            .to_string());
    }
    Ok(value)
}

/// Publish an event to this module's board and feed. Returns the API response.
pub fn publish(title: &str, body: &str, format: &str, replace: bool) -> Result<Value, String> {
    request(
        "POST",
        &format!("/api/modules/{}/events", encode(&module_name())),
        Some(&json!({
            "title": title,
            "body": body,
            "format": format,
            "replace": replace
        })),
    )
}

/// Read a variable's string value.
pub fn get_var(name: &str) -> Result<String, String> {
    let payload = request("GET", &format!("/api/variables/{}", encode(name)), None)?;
    Ok(payload["variable"]["value"]
        .as_str()
        .unwrap_or_default()
        .to_string())
}

/// Create or update a variable. Values are stored as strings.
pub fn set_var(name: &str, value: &str) -> Result<Value, String> {
    let payload = request(
        "POST",
        "/api/variables",
        Some(&json!({"name": name, "value": value})),
    )?;
    Ok(payload["variable"].clone())
}

/// Read a puppet's state. Pass the puppet name, or omit it for this module.
pub fn get_state(puppet: Option<&str>) -> Result<Value, String> {
    let default = module_name();
    let name = puppet.unwrap_or(&default);
    let payload = request("GET", &format!("/api/puppets/{}", encode(name)), None)?;
    Ok(payload["state"].clone())
}

/// Replace a puppet's state. Pass the puppet name, or omit it for this module.
pub fn set_state(state: Value, puppet: Option<&str>) -> Result<Value, String> {
    let default = module_name();
    let name = puppet.unwrap_or(&default);
    let payload = request(
        "PUT",
        &format!("/api/puppets/{}", encode(name)),
        Some(&json!({"state": state})),
    )?;
    Ok(payload["state"].clone())
}

/// Call another module's function and return the full server response.
pub fn call(module: &str, function: &str, args: Value) -> Result<Value, String> {
    request(
        "POST",
        &format!("/api/modules/{}/call", encode(module)),
        Some(&json!({"function": function, "args": args})),
    )
}

/// Build an abstract output. Actions are `{"label", "function", "args"}`.
pub fn r#abstract(title: &str, body: &str, actions: Option<&[Value]>) -> Value {
    json!({
        "output": {
            "mode": "abstract",
            "abstract": {
                "kind": "note",
                "title": title,
                "body": body,
                "actions": actions.unwrap_or(&[]),
            }
        }
    })
}

/// Build an output-dependent result with per-frontend payloads.
pub fn per_output(site: Option<Value>, telegram: Option<Value>) -> Value {
    let mut outputs = Map::new();
    if let Some(site) = site {
        outputs.insert("site".to_string(), site);
    }
    if let Some(telegram) = telegram {
        outputs.insert("telegram".to_string(), telegram);
    }
    json!({"output": {"mode": "output-dependent", "outputs": outputs}})
}

/// Escape text for HTML output.
pub fn escape(text: &str) -> String {
    text.replace("&", "&amp;")
        .replace("<", "&lt;")
        .replace(">", "&gt;")
        .replace('"', "&quot;")
}

fn write_response(response: &Value) {
    let mut stdout = std::io::stdout();
    let _ = writeln!(stdout, "{response}");
    let _ = stdout.flush();
}

/// Read one request from stdin, call `handler(function, args)`, and write one
/// JSON line. Handler errors and malformed input become `{"ok": false, ...}`.
pub fn run(handler: impl Fn(&str, &Args) -> Result<Value, String>) {
    let mut line = String::new();
    let stdin = std::io::stdin();
    if stdin.lock().read_line(&mut line).is_err() || line.trim().is_empty() {
        return;
    }
    let request: Value = match serde_json::from_str(&line) {
        Ok(request) => request,
        Err(error) => {
            eprintln!("invalid JSON request: {error}");
            write_response(&json!({"ok": false, "error": format!("invalid JSON: {error}")}));
            return;
        }
    };
    let function = request
        .get("function")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let args = request.get("args").cloned().unwrap_or_else(|| json!({}));
    let args = Args::new(args);
    match handler(function, &args) {
        Ok(data) => write_response(&json!({"ok": true, "data": data})),
        Err(error) => write_response(&json!({"ok": false, "error": error})),
    }
}