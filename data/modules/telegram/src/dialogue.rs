//! Pending dialogs and field value parsing.

use crate::server_api::FieldMeta;
use crate::*;
use serde::Serialize;
use serde_json::{json, Value};


#[derive(Clone, Debug)]
pub struct Dialogue {
    pub(crate) module: String,
    pub(crate) function: String,
    pub(crate) label: String,
    pub(crate) fields: Vec<FieldMeta>,
    pub(crate) next: usize,
    pub(crate) values: serde_json::Map<String, Value>,
}
#[derive(Clone, Debug)]
pub struct CommandPrompt {
    pub(crate) command: String,
    pub(crate) values: Vec<String>,
    pub(crate) next: usize,
}
#[derive(Clone, Debug)]
pub enum Pending {
    Field(Dialogue),
    Command(CommandPrompt),
    ActionPick {
        module: String,
    },
    Conversation {
        module: String,
        handler: String,
        state: Value,
    },
}

pub fn parse_field_value(field: &FieldMeta, text: &str) -> std::result::Result<Value, String> {
    let t = text.trim();
    if !field.options.is_empty() {
        if let Some(opt) = field.options.iter().find(|o| {
            o.value.eq_ignore_ascii_case(t)
                || (!o.label.is_empty() && o.label.eq_ignore_ascii_case(t))
        }) {
            return Ok(Value::String(opt.value.clone()));
        }
    }
    match field.field_type.as_str() {
        "integer" | "int" | "i64" | "number" => t
            .parse::<i64>()
            .map(Value::from)
            .map_err(|_| say_fmt("whole_number", &[("label", field.label_or_name())])),
        "float" | "f64" | "numberf" => t
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number)
            .ok_or_else(|| say_fmt("number", &[("label", field.label_or_name())])),
        "boolean" | "bool" => match t.to_lowercase().as_str() {
            "true" | "yes" | "y" | "1" => Ok(Value::Bool(true)),
            "false" | "no" | "n" | "0" => Ok(Value::Bool(false)),
            _ => Err(say_fmt("yes_or_no", &[("label", field.label_or_name())])),
        },
        "json" | "object" | "array" => serde_json::from_str(t)
            .map_err(|_| say_fmt("valid_json", &[("label", field.label_or_name())])),
        _ => Ok(Value::String(text.to_string())),
    }
}
impl FieldMeta {
    fn label_or_name(&self) -> &str {
        if self.label.is_empty() {
            &self.name
        } else {
            &self.label
        }
    }
    pub(crate) fn prompt_text(&self) -> String {
        if !self.prompt.is_empty() {
            return self.prompt.clone();
        }
        if !self.description.is_empty() {
            return self.description.clone();
        }
        say_fmt("field_prompt", &[("label", self.label_or_name())])
    }
}
pub fn set_pending(pending: &mut HashMap<i64, Pending>, chat_id: i64, next: Option<Pending>) {
    match next {
        Some(item) => {
            pending.insert(chat_id, item);
        }
        None => {
            pending.remove(&chat_id);
        }
    }
}
