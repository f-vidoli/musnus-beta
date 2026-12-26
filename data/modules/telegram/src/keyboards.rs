//! Reply/inline keyboard construction and the mutable reply state.

use serde_json::{json, Value};


pub fn reply_keyboard() -> Value {
    json!({
        "keyboard": [
            [{"text": "🧩 Modules"}, {"text": "📡 Events"}],
            [{"text": "👤 Account"}, {"text": "❓ Help"}]
        ],
        "resize_keyboard": true,
        "persistent": true
    })
}

/// Convert module-provided keyboard rows into Telegram `ReplyKeyboardMarkup`.
/// Rows can be arrays of strings or button objects (`text`, optional `command`
/// for the bot's menu mapping). The command hint is stripped before sending.
pub fn keyboard_markup(rows: &Value) -> Value {
    let keyboard: Vec<Vec<Value>> = rows
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(Value::as_array)
                .map(|row| {
                    row.iter()
                        .filter_map(|cell| {
                            let (text, command) = match cell {
                                Value::String(s) => (s.clone(), None),
                                Value::Object(map) => (
                                    map.get("text")
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .to_string(),
                                    map.get("command")
                                        .and_then(Value::as_str)
                                        .map(str::to_string),
                                ),
                                _ => return None,
                            };
                            if text.is_empty() {
                                return None;
                            }
                            let _ = command; // command hints stay in ActiveKeyboard.rows
                            Some(json!({ "text": text }))
                        })
                        .collect::<Vec<Value>>()
                })
                .filter(|row| !row.is_empty())
                .collect()
        })
        .unwrap_or_default();
    json!({
        "keyboard": keyboard,
        "resize_keyboard": true,
        "persistent": false
    })
}

/// Combine an inline keyboard (if any) with the active reply keyboard.
pub fn merge_markup(inline: Option<Value>, reply_markup: Value) -> Value {
    match inline {
        Some(value) if value.is_object() => {
            let mut value = value;
            if let Some(map) = value.as_object_mut() {
                if let Some(rows) = reply_markup.get("keyboard") {
                    map.insert("keyboard".into(), rows.clone());
                }
                if let Some(resize) = reply_markup.get("resize_keyboard") {
                    map.insert("resize_keyboard".into(), resize.clone());
                }
                if let Some(persistent) = reply_markup.get("persistent") {
                    map.insert("persistent".into(), persistent.clone());
                }
            }
            value
        }
        _ => reply_markup,
    }
}

/// Requested change to the buttons under the typing bar.
#[derive(Default)]
pub enum KeyboardAction {
    #[default]
    Keep,
    /// Replace the buttons; `tied_to_conversation` restores the default menu
    /// as soon as the module's pending conversation is dropped.
    Set {
        rows: Value,
        tied_to_conversation: bool,
    },
    Restore,
}

pub struct ActiveKeyboard {
    pub(crate) rows: Value,
    pub(crate) tied_to_conversation: bool,
}

pub struct Reply {
    pub(crate) text: String,
    pub(crate) inline: Option<Value>,
    /// True when the incoming user message contained a plaintext password and
    /// should be removed after responding.
    pub(crate) delete_incoming: bool,
    pub(crate) keyboard: KeyboardAction,
}
impl Reply {
    pub(crate) fn new(text: impl Into<String>, inline: Option<Value>) -> Self {
        Self {
            text: text.into(),
            inline,
            delete_incoming: false,
            keyboard: KeyboardAction::Keep,
        }
    }
    pub(crate) fn with_keyboard(mut self, action: KeyboardAction) -> Self {
        self.keyboard = action;
        self
    }
}
