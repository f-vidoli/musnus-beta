//! Calling module functions and conversation handlers on behalf of the bot.

use super::*;
use crate::*;
use crate::keyboards::Reply;
use crate::render::TelegramRender;
use crate::server_api::Api;
use serde_json::Value;


pub(crate) async fn run_call(api: &Api, module: &str, function: &str, args: Value) -> TelegramRender {
    match api
        .post::<Value>(
            &format!("/modules/{}/call?frontend=telegram", module),
            &json!({"function": function, "args": args, "frontend": "telegram"}),
        )
        .await
    {
        Ok(value) => render_telegram(
            &value.get("data").cloned().unwrap_or(Value::Null),
            value.get("output"),
            module,
            function,
        ),
        Err(err) => TelegramRender {
            text: err_text(&err.to_string()),
            inline: back_modules_keyboard(),
            ..Default::default()
        },
    }
}
pub(crate) async fn run_conversation(
    api: &Api,
    module: &str,
    handler: &str,
    text: &str,
    state: Value,
) -> (TelegramRender, Value, bool) {
    let args = json!({"event":"message","text":text,"state":state});
    match api
        .post::<Value>(
            &format!("/modules/{}/call?frontend=telegram", module),
            &json!({"function": handler, "args": args, "frontend": "telegram"}),
        )
        .await
    {
        Ok(value) => {
            let data = value.get("data").cloned().unwrap_or(Value::Null);
            let mut render = render_telegram(&data, value.get("output"), module, handler);
            if render.text.is_empty() {
                render.text = data
                    .get("reply")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| data.as_str().map(str::to_string))
                    .unwrap_or_else(|| {
                        serde_json::to_string_pretty(&data).unwrap_or_else(|_| data.to_string())
                    });
            }
            // Legacy conversation handlers return `options` directly in `data`.
            if render.inline.is_none() && render.functions.is_empty() {
                if let Some(opts) = data.get("options").and_then(Value::as_array) {
                    render.inline = direct_to_telegram(&json!({ "options": opts })).inline;
                }
            }
            let done = render
                .done
                .unwrap_or_else(|| data.get("done").and_then(Value::as_bool).unwrap_or(false));
            let new_state = data.get("state").cloned().unwrap_or(Value::Null);
            (render, new_state, done)
        }
        Err(err) => (
            TelegramRender {
                text: err_text(&err.to_string()),
                inline: None,
                ..Default::default()
            },
            Value::Null,
            true,
        ),
    }
}
