//! Normalizing the `output` envelope returned by input modules.

use serde_json::{json, Value};

pub fn resolve_output(data: &Value, frontend: Option<&str>) -> Value {
    let spec = data.get("output").and_then(Value::as_object);
    let mode = spec
        .and_then(|s| s.get("mode"))
        .or_else(|| data.get("mode"))
        .and_then(Value::as_str)
        .unwrap_or("");

    if mode.eq_ignore_ascii_case("abstract")
        || spec.and_then(|s| s.get("abstract")).is_some()
        || data.get("abstract").is_some()
    {
        let abstract_value = spec
            .and_then(|s| s.get("abstract"))
            .or_else(|| data.get("abstract"))
            .cloned()
            .unwrap_or_else(|| Value::Object(spec.cloned().unwrap_or_default()));
        return json!({ "mode": "abstract", "abstract": abstract_value });
    }

    if mode.eq_ignore_ascii_case("output-dependent")
        || spec.and_then(|s| s.get("outputs")).is_some()
        || data.get("outputs").is_some()
    {
        let outputs = spec
            .and_then(|s| s.get("outputs"))
            .or_else(|| data.get("outputs"))
            .cloned()
            .unwrap_or(Value::Null);
        let selected = frontend
            .filter(|name| !name.is_empty())
            .and_then(|name| outputs.get(name))
            .cloned()
            .unwrap_or(Value::Null);
        return json!({
            "mode": "output-dependent",
            "frontend": frontend.filter(|name| !name.is_empty()),
            "outputs": outputs,
            "payload": selected,
        });
    }

    json!({ "mode": "fallback", "payload": data })
}
