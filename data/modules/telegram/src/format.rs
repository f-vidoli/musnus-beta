//! Text formatting, module listing, and argument formatting for Telegram.

use crate::*;
use anyhow::{Context, Result};
use serde_json::{json, Value};

pub fn snippet(text: &str, limit: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= limit {
        flat
    } else {
        format!("{}...", flat.chars().take(limit).collect::<String>())
    }
}
pub fn strip_block_tag(input: &str, tag: &str) -> String {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut pos = 0;
    while let Some(rel_start) = lower[pos..].find(&open) {
        let start = pos + rel_start;
        out.push_str(&input[pos..start]);
        if let Some(rel_end) = lower[start..].find(&close) {
            pos = start + rel_end + close.len();
        } else {
            pos = input.len();
            break;
        }
    }
    out.push_str(&input[pos..]);
    out
}
pub fn html_to_text(raw: &str) -> String {
    let s = strip_block_tag(raw, "script");
    let s = strip_block_tag(&s, "style");
    let s = strip_block_tag(&s, "head");
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    let mut tag = String::new();
    for ch in s.chars() {
        if in_tag {
            if ch == '>' {
                in_tag = false;
                let t = tag.trim().to_ascii_lowercase();
                if matches!(
                    t.split_whitespace().next().unwrap_or(""),
                    "br" | "br/"
                        | "/p"
                        | "/div"
                        | "/h1"
                        | "/h2"
                        | "/h3"
                        | "/h4"
                        | "/h5"
                        | "/h6"
                        | "/li"
                        | "/tr"
                ) {
                    out.push('\n');
                }
                if t == "li" {
                    out.push_str("• ");
                }
                tag.clear();
            } else {
                tag.push(ch);
            }
        } else if ch == '<' {
            in_tag = true;
        } else {
            out.push(ch);
        }
    }
    let decoded = out
        .replace("&nbsp;", " ")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    decoded
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}
pub fn format_board(b: &EventBoard) -> String {
    let trimmed = b.markdown.trim();
    let lower = trimmed.to_ascii_lowercase();
    let body =
        if lower.starts_with("<!doctype") || (trimmed.starts_with('<') && trimmed.contains('>')) {
            html_to_text(trimmed)
        } else {
            trimmed
                .lines()
                .map(|line| {
                    line.trim_start_matches("# ")
                        .trim_start_matches("## ")
                        .trim()
                })
                .collect::<Vec<_>>()
                .join("\n")
                .trim()
                .to_string()
        };
    let shown = if body.is_empty() {
        "No events yet.".to_string()
    } else {
        truncate_tg(&body, 700)
    };
    format!("📡 {}\n──────────────────\n{}", b.name, shown)
}
pub fn visibility_badge(vis: &str) -> &'static str {
    if vis == "private" {
        "🔒"
    } else {
        "🌐"
    }
}
pub fn format_entries(entries: &[Entry]) -> String {
    if entries.is_empty() {
        return say("no_entries");
    }
    let mut out = Vec::new();
    for entry in entries {
        out.push(format!(
            "{} #{} {}",
            visibility_badge(&entry.visibility),
            entry.id,
            entry.title
        ));
        if !entry.body.is_empty() {
            out.push(format!("   {}", snippet(&entry.body, 220)));
        }
    }
    out.join("\n\n")
}
pub fn parse_json_args(raw: Option<&str>) -> Option<Value> {
    let raw = raw.map(str::trim).filter(|v| !v.is_empty())?;
    serde_json::from_str(raw).ok()
}
pub fn nice(s: &str) -> String {
    let mut out = String::new();
    for (i, part) in s.split(['_', '-']).filter(|p| !p.is_empty()).enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let mut chars = part.chars();
        if let Some(c) = chars.next() {
            out.extend(c.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    if out.is_empty() {
        s.to_string()
    } else {
        out
    }
}
pub fn normalize_type_and_options(t: &str) -> (String, Vec<OptionMeta>) {
    match t {
        "boolean" | "bool" => (
            "boolean".to_string(),
            vec![
                OptionMeta {
                    value: "true".into(),
                    label: say("option_yes"),
                },
                OptionMeta {
                    value: "false".into(),
                    label: say("option_no"),
                },
            ],
        ),
        _ => (t.to_string(), vec![]),
    }
}
pub fn module_actions(m: &ModuleMeta) -> Vec<ActionMeta> {
    if !m.ui.actions.is_empty() {
        return m.ui.actions.clone();
    }
    m.functions
        .iter()
        .map(|f| ActionMeta {
            id: f.name.clone(),
            function: f.name.clone(),
            label: nice(&f.name),
            _description: f.description.clone(),
            fields: f
                .params
                .iter()
                .map(|p| {
                    let (ftype, options) = normalize_type_and_options(&p.field_type);
                    FieldMeta {
                        name: p.name.clone(),
                        label: nice(&p.name),
                        field_type: ftype,
                        prompt: if p.description.is_empty() {
                            say_fmt("field_prompt", &[("label", &nice(&p.name))])
                        } else {
                            p.description.clone()
                        },
                        _required: true,
                        description: p.description.clone(),
                        options,
                    }
                })
                .collect(),
        })
        .collect()
}
impl ActionMeta {
    pub(crate) fn label_or_id(&self) -> &str {
        if self.label.is_empty() {
            if self.id.is_empty() {
                &self.function
            } else {
                &self.id
            }
        } else {
            &self.label
        }
    }
}
pub fn format_module(m: &ModuleMeta) -> String {
    let mut out = format!("🧩 {} · {}\n", m.name, m.kind);
    let desc = if !m.description.is_empty() {
        &m.description
    } else {
        &m.ui.summary
    };
    if !desc.is_empty() {
        out.push_str(desc);
        out.push_str("\n\n");
    } else {
        out.push('\n');
    }
    let actions = module_actions(m);
    if actions.is_empty() {
        out.push_str(&say("no_actions"));
    } else {
        out.push_str(&say("actions_header"));
        for a in &actions {
            let args = if a.fields.is_empty() {
                String::new()
            } else {
                format!(
                    " ({})",
                    a.fields
                        .iter()
                        .map(|f| f.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            };
            out.push_str(&format!("• {}{}\n", a.label_or_id(), args));
        }
    }
    out.push_str(&say_fmt("tap_action", &[("module", &m.name)]));
    out
}
pub fn format_modules(modules: &[ModuleMeta]) -> String {
    if modules.is_empty() {
        return say("no_modules");
    }
    let mut out = say("modules_header");
    for m in modules {
        let d = if m.description.is_empty() {
            String::new()
        } else {
            format!(" — {}", m.description)
        };
        out.push_str(&format!("• {}{}\n", m.name, d));
    }
    out.push_str(&say("modules_hint"));
    out
}
pub async fn fetch_modules(api: &Api) -> Result<Vec<ModuleMeta>> {
    let res: ModulesResponse = api.get("/modules").await?;
    Ok(res.modules)
}
pub async fn fetch_module(api: &Api, name: &str) -> Result<ModuleMeta> {
    let modules = fetch_modules(api).await?;
    modules
        .iter()
        .find(|m| m.name == name)
        .or_else(|| modules.iter().find(|m| m.name.eq_ignore_ascii_case(name)))
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("module '{name}' not found"))
}
pub fn inline_keyboard(rows: Vec<Vec<(String, String)>>) -> Value {
    let keyboard: Vec<Vec<Value>> = rows
        .into_iter()
        .map(|row| {
            row.into_iter()
                .map(|(text, data)| json!({"text":text,"callback_data":data}))
                .collect()
        })
        .collect();
    json!({"inline_keyboard": keyboard})
}
pub fn with_cancel_row(mut rows: Vec<Value>) -> Option<Value> {
    rows.push(json!([{"text": "🛑 Cancel", "callback_data": "cancel"}]));
    Some(json!({"inline_keyboard": rows}))
}

pub fn field_cancel_keyboard(field: &FieldMeta) -> Option<Value> {
    let rows = field_keyboard(field)
        .and_then(|kb| kb.get("inline_keyboard").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    with_cancel_row(rows)
}

pub fn back_modules_keyboard() -> Option<Value> {
    Some(inline_keyboard(vec![vec![(
        "« Back to modules".to_string(),
        "m:back".to_string(),
    )]]))
}

pub fn result_keyboard(module: &str, function: &str) -> Option<Value> {
    Some(inline_keyboard(vec![
        vec![(
            "🔁 Run again".to_string(),
            format!("again:{module}:{function}"),
        )],
        vec![(format!("« Back to {module}"), format!("m:{module}"))],
    ]))
}

/// Translate the active reply keyboard's button labels into commands. Custom
/// module buttons may carry a `command` hint (or a label starting with `/`).
pub fn menu_command(text: &str, custom_rows: Option<&Value>) -> Option<String> {
    let trimmed = text.trim();
    if let Some(rows) = custom_rows {
        for row in rows.as_array().into_iter().flatten() {
            for cell in row.as_array().into_iter().flatten() {
                match cell {
                    Value::String(label) if label.eq_ignore_ascii_case(trimmed) => {
                        return trimmed.strip_prefix('/').map(str::to_string);
                    }
                    Value::Object(map) => {
                        let label = map.get("text").and_then(Value::as_str).unwrap_or("");
                        if label.eq_ignore_ascii_case(trimmed) {
                            if let Some(cmd) = map.get("command").and_then(Value::as_str) {
                                return Some(cmd.trim_start_matches('/').to_string());
                            }
                            return trimmed.strip_prefix('/').map(str::to_string);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    let cmd = match trimmed {
        "🧩 Modules" | "Modules" => "modules",
        "📡 Events" | "Events" => "events",
        "👤 Account" | "Account" => "account",
        "❓ Help" | "Help" => "help",
        "🛑 Cancel" | "Cancel" => "cancel",
        _ => return None,
    };
    Some(cmd.to_string())
}

pub fn action_keyboard(m: &ModuleMeta) -> Option<Value> {
    let actions = module_actions(m);
    let mut rows: Vec<Vec<(String, String)>> = vec![];
    for a in actions.iter().take(12) {
        let fid = if a.function.is_empty() {
            a.id.clone()
        } else {
            a.function.clone()
        };
        rows.push(vec![(
            a.label_or_id().to_string(),
            format!("a:{}:{}", m.name, fid),
        )]);
    }
    rows.push(vec![(
        "« Back to modules".to_string(),
        "m:back".to_string(),
    )]);
    Some(inline_keyboard(rows))
}
pub fn field_keyboard(field: &FieldMeta) -> Option<Value> {
    if field.options.is_empty() {
        return None;
    }
    let mut rows: Vec<Vec<(String, String)>> = vec![];
    let mut row: Vec<(String, String)> = vec![];
    for opt in field.options.iter().take(8) {
        let label = if opt.label.is_empty() {
            opt.value.clone()
        } else {
            opt.label.clone()
        };
        row.push((label, format!("v:{}", opt.value)));
        if row.len() == 2 {
            rows.push(row);
            row = vec![];
        }
    }
    if !row.is_empty() {
        rows.push(row);
    }
    Some(inline_keyboard(rows))
}
pub fn prompt_for(dialogue: &Dialogue) -> (String, Option<Value>) {
    let f = &dialogue.fields[dialogue.next];
    (
        format!(
            "✏️ {}  ({}/{})\n{}\n\nTap Cancel or send /cancel to stop.",
            dialogue.label,
            dialogue.next + 1,
            dialogue.fields.len(),
            f.prompt_text()
        ),
        field_cancel_keyboard(f),
    )
}
pub fn render_value(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(true) => say("option_yes"),
        Value::Bool(false) => say("option_no"),
        Value::Null => "—".to_string(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}
pub fn format_call_data(data: &Value) -> String {
    match data {
        Value::String(s) => s.clone(),
        Value::Null => "✅ Done.".to_string(),
        Value::Bool(b) => render_value(&Value::Bool(*b)),
        Value::Number(n) => n.to_string(),
        Value::Array(items) => {
            if items.is_empty() {
                "📭 Empty list.".to_string()
            } else {
                items
                    .iter()
                    .map(|item| format!("• {}", format_call_data(item)))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
        Value::Object(map) => {
            if map.is_empty() {
                return "✅ Done.".to_string();
            }
            let mut lines = Vec::new();
            let mut skip: Vec<&str> = Vec::new();
            if let Some(feed_id) = map.get("feed_id").and_then(Value::as_i64) {
                skip.push("feed_id");
                if let Some(greeting) = map.get("greeting").and_then(Value::as_str) {
                    lines.push(format!("👋 {greeting}"));
                    skip.push("greeting");
                } else if map.get("pong").and_then(Value::as_bool) == Some(true) {
                    lines.push("🏓 Pong!".to_string());
                    skip.push("pong");
                }
                lines.push(format!("📰 Published to feed #{feed_id}"));
            } else {
                for key in ["message", "reply", "text", "expression"] {
                    if let Some(text) = map.get(key).and_then(Value::as_str) {
                        lines.push(text.to_string());
                        skip.push(key);
                        break;
                    }
                }
            }
            for (k, v) in map {
                if skip.contains(&k.as_str()) {
                    continue;
                }
                lines.push(format!("• {}: {}", nice(k), render_value(v)));
            }
            lines.join("\n")
        }
    }
}
