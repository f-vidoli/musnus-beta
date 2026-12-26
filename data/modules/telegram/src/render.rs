//! Converting module outputs into Telegram text and keyboards.

use crate::*;
use serde_json::{json, Value};


#[derive(Debug, Clone)]
pub struct TgFunction {
    pub(crate) name: String,
    pub(crate) label: String,
    pub(crate) args: Value,
}

/// Telegram-native rendering resolved from an input module's output mode.
#[derive(Debug, Clone, Default)]
pub struct TelegramRender {
    pub(crate) text: String,
    pub(crate) inline: Option<Value>,
    pub(crate) functions: Vec<TgFunction>,
    pub(crate) reply_keyboard: Option<Value>,
    pub(crate) done: Option<bool>,
}

pub enum ModuleOutput {
    Fallback,
    Abstract(Value),
    OutputDependent(Value),
}

/// Resolve the three output modes (fallback / abstract / output-dependent)
/// from the call response's `output` envelope or the raw `data`.
pub fn parse_module_output(data: &Value, envelope: Option<&Value>) -> ModuleOutput {
    let spec = envelope.or_else(|| data.get("output").filter(|v| v.is_object()));
    let mode = spec
        .and_then(|s| s.get("mode"))
        .or_else(|| data.get("mode"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if let Some(env) = envelope {
        if env.get("mode").and_then(Value::as_str) == Some("abstract") {
            if let Some(abs) = env.get("abstract") {
                return ModuleOutput::Abstract(abs.clone());
            }
        }
        if env.get("mode").and_then(Value::as_str) == Some("output-dependent") {
            if env
                .get("frontend")
                .and_then(Value::as_str)
                .is_some_and(|name| name != "telegram")
            {
                return ModuleOutput::OutputDependent(Value::Null);
            }
            if let Some(payload) = env.get("payload").filter(|p| !p.is_null()) {
                return ModuleOutput::OutputDependent(json!({ "telegram": payload }));
            }
        }
    }
    if mode.eq_ignore_ascii_case("abstract")
        || spec.and_then(|s| s.get("abstract")).is_some()
        || data.get("abstract").is_some()
    {
        let abs = spec
            .and_then(|s| s.get("abstract"))
            .or_else(|| data.get("abstract"))
            .cloned()
            .unwrap_or(Value::Null);
        return ModuleOutput::Abstract(abs);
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
        return ModuleOutput::OutputDependent(outputs);
    }
    ModuleOutput::Fallback
}

pub fn button_rows(buttons: Vec<(String, String)>) -> Option<Value> {
    if buttons.is_empty() {
        return None;
    }
    let mut rows: Vec<Vec<(String, String)>> = vec![];
    let mut row: Vec<(String, String)> = vec![];
    for button in buttons {
        row.push(button);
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

pub fn functions_from_specs(specs: &Value) -> Vec<TgFunction> {
    specs
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_object)
                .filter_map(|map| {
                    let name = map
                        .get("name")
                        .or_else(|| map.get("function"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if name.is_empty() {
                        return None;
                    }
                    let label = map
                        .get("label")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&name)
                        .to_string();
                    Some(TgFunction {
                        name,
                        label,
                        args: map.get("args").cloned().unwrap_or(Value::Null),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Abstract -> Telegram-specific rendering. Abstract payloads describe a
/// result once (`title`, `body`/`html`, `reply`, `actions`/`options`); the bot
/// chooses text, inline buttons, and (optionally) contextual reply buttons.
pub fn abstract_to_telegram(abs: &Value) -> TelegramRender {
    let title = abs.get("title").and_then(Value::as_str).unwrap_or("");
    let mut text = abs
        .get("reply")
        .or_else(|| abs.get("text"))
        .or_else(|| abs.get("message"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_default();
    if text.is_empty() {
        let raw = abs
            .get("html")
            .or_else(|| abs.get("body"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let body = if abs.get("format").and_then(Value::as_str) == Some("html")
            || abs.get("html").is_some()
        {
            html_to_text(raw)
        } else {
            raw.to_string()
        };
        text = match (title.is_empty(), body.is_empty()) {
            (true, true) => String::new(),
            (true, false) => body,
            (false, true) => title.to_string(),
            (false, false) => format!("{title}\n{body}"),
        };
    }

    let specs = abs
        .get("actions")
        .or_else(|| abs.get("options"))
        .filter(|v| v.is_array());
    let mut functions = Vec::new();
    let mut buttons = Vec::new();
    if let Some(items) = specs {
        for item in items.as_array().into_iter().flatten() {
            let label = item
                .get("label")
                .or_else(|| item.get("name"))
                .or_else(|| item.get("value"))
                .and_then(Value::as_str)
                .unwrap_or("Run")
                .to_string();
            let fname = item
                .get("function")
                .or_else(|| item.get("name"))
                .or_else(|| item.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if !fname.is_empty() {
                functions.push(TgFunction {
                    name: fname.to_string(),
                    label,
                    args: item.get("args").cloned().unwrap_or(Value::Null),
                });
            } else if let Some(value) = item.get("value").and_then(Value::as_str) {
                buttons.push((label, format!("v:{value}")));
            }
        }
    }
    TelegramRender {
        text,
        inline: button_rows(buttons),
        functions,
        reply_keyboard: abs.get("reply_keyboard").cloned(),
        done: abs.get("done").and_then(Value::as_bool),
    }
}

/// Direct per-frontend Telegram payload (`outputs.telegram`).
pub fn direct_to_telegram(tg: &Value) -> TelegramRender {
    if let Some(text) = tg.as_str() {
        return TelegramRender {
            text: text.to_string(),
            inline: Some(json!({"inline_keyboard": []})),
            ..Default::default()
        };
    }
    let title = tg.get("title").and_then(Value::as_str).unwrap_or("");
    let mut text = tg
        .get("text")
        .or_else(|| tg.get("reply"))
        .or_else(|| tg.get("message"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_default();
    if text.is_empty()
        && (!title.is_empty() || tg.get("body").is_some() || tg.get("html").is_some())
    {
        let raw = tg
            .get("html")
            .or_else(|| tg.get("body"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let body = if tg.get("html").is_some() {
            html_to_text(raw)
        } else {
            raw.to_string()
        };
        text = match (title.is_empty(), body.is_empty()) {
            (true, true) => String::new(),
            (true, false) => body,
            (false, true) => title.to_string(),
            (false, false) => format!("{title}\n{body}"),
        };
    }
    let inline = if let Some(rows) = tg.get("inline_keyboard").and_then(Value::as_array) {
        Some(json!({ "inline_keyboard": rows }))
    } else if let Some(opts) = tg.get("options").and_then(Value::as_array) {
        let buttons = opts
            .iter()
            .filter_map(Value::as_object)
            .map(|o| {
                let label = o
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or("Option")
                    .to_string();
                let value = o
                    .get("value")
                    .and_then(Value::as_str)
                    .unwrap_or(&label)
                    .to_string();
                (label, format!("v:{value}"))
            })
            .collect();
        button_rows(buttons)
    } else {
        None
    };
    TelegramRender {
        text,
        inline,
        functions: functions_from_specs(&tg.get("functions").cloned().unwrap_or(Value::Null)),
        reply_keyboard: tg
            .get("reply_keyboard")
            .or_else(|| tg.get("keyboard"))
            .cloned(),
        done: tg.get("done").and_then(Value::as_bool),
    }
}

/// Resolve an input module's response into native Telegram rendering.
pub fn render_telegram(
    data: &Value,
    envelope: Option<&Value>,
    module: &str,
    function: &str,
) -> TelegramRender {
    match parse_module_output(data, envelope) {
        ModuleOutput::OutputDependent(outputs) => {
            let tg = outputs.get("telegram").or_else(|| {
                if outputs.get("text").is_some()
                    || outputs.get("functions").is_some()
                    || outputs.get("reply_keyboard").is_some()
                {
                    Some(&outputs)
                } else {
                    None
                }
            });
            match tg {
                Some(value) => {
                    let mut rendered = direct_to_telegram(value);
                    if rendered.text.is_empty() && rendered.functions.is_empty() {
                        rendered.text = format_call_data(data);
                    }
                    if rendered.inline.is_none() && rendered.functions.is_empty() {
                        rendered.inline = Some(json!({"inline_keyboard": []}));
                    }
                    rendered.done = rendered.done.or(Some(true));
                    rendered
                }
                None => TelegramRender {
                    text: format_call_data(data),
                    inline: result_keyboard(module, function),
                    ..Default::default()
                },
            }
        }
        ModuleOutput::Abstract(abs) => abstract_to_telegram(&abs),
        ModuleOutput::Fallback => TelegramRender {
            text: format_call_data(data),
            inline: result_keyboard(module, function),
            ..Default::default()
        },
    }
}
