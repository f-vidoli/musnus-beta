//! Telegram Bot API types and the polling client.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};


#[derive(Debug, Deserialize)]
pub struct Update {
    pub(crate) update_id: i64,
    #[serde(default)]
    pub(crate) message: Option<Message>,
    #[serde(default)]
    pub(crate) callback_query: Option<CallbackQuery>,
}
#[derive(Debug, Deserialize)]
pub struct Message {
    pub(crate) chat: Chat,
    #[serde(default)]
    pub(crate) message_id: i64,
    #[serde(default)]
    pub(crate) text: Option<String>,
}
#[derive(Debug, Deserialize)]
pub struct Chat {
    pub(crate) id: i64,
}
#[derive(Debug, Deserialize)]
pub struct CallbackQuery {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) from: Option<CallbackFrom>,
    #[serde(default)]
    pub(crate) message: Option<CallbackMessage>,
    #[serde(default)]
    pub(crate) data: Option<String>,
}
#[derive(Debug, Deserialize)]
pub struct CallbackFrom {
    pub(crate) id: i64,
}
#[derive(Debug, Deserialize)]
pub struct CallbackMessage {
    pub(crate) chat: Chat,
    #[serde(default)]
    pub(crate) message_id: i64,
}
impl CallbackQuery {
    pub(crate) fn chat_id(&self) -> Option<i64> {
        self.message
            .as_ref()
            .map(|m| m.chat.id)
            .or(self.from.as_ref().map(|f| f.id))
    }
}
#[derive(Serialize)]
pub struct SendMessage<'a> {
    chat_id: i64,
    pub(crate) text: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reply_markup: Option<Value>,
}

pub fn truncate_tg(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}
pub struct Telegram {
    pub(crate) client: reqwest::Client,
    pub(crate) base: String,
    pub(crate) token: String,
}
impl Telegram {
    fn url(&self, method: &str) -> String {
        format!(
            "{}/bot{}/{}",
            self.base.trim_end_matches('/'),
            self.token,
            method
        )
    }
    async fn call(&self, method: &str, body: Value) -> Result<Value> {
        let response = self
            .client
            .post(self.url(method))
            .json(&body)
            .send()
            .await
            .with_context(|| format!("{method} request failed"))?;
        let value: Value = response
            .json()
            .await
            .with_context(|| format!("{method} returned invalid JSON"))?;
        if !value.get("ok").and_then(Value::as_bool).unwrap_or(false) {
            bail!("{method} failed: {value}");
        }
        Ok(value)
    }
    /// Send with an explicit combined inline + reply keyboard markup.
    pub(crate) async fn send_with_markup(&self, chat_id: i64, text: &str, markup: Value) -> Result<i64> {
        let value = self
            .call(
                "sendMessage",
                json!(SendMessage {
                    chat_id,
                    text: &truncate_tg(text, 4000),
                    reply_markup: Some(markup),
                }),
            )
            .await?;
        Ok(value
            .get("result")
            .and_then(|r| r.get("message_id"))
            .and_then(Value::as_i64)
            .unwrap_or(0))
    }
    /// Replace the text/keyboard of an existing bot message during a dialog.
    pub(crate) async fn edit(
        &self,
        chat_id: i64,
        message_id: i64,
        text: &str,
        inline: Option<Value>,
    ) -> Result<()> {
        let mut body = json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "text": truncate_tg(text, 4000),
        });
        if let Some(markup) = inline {
            body["reply_markup"] = markup;
        }
        self.call("editMessageText", body).await?;
        Ok(())
    }
    /// Best-effort removal of a message containing a plaintext password.
    pub(crate) async fn delete(&self, chat_id: i64, message_id: i64) -> Result<()> {
        self.call(
            "deleteMessage",
            json!({"chat_id": chat_id, "message_id": message_id}),
        )
        .await?;
        Ok(())
    }
    pub(crate) async fn answer_callback(&self, callback_query_id: &str) -> Result<()> {
        let _ = self
            .call(
                "answerCallbackQuery",
                json!({"callback_query_id": callback_query_id}),
            )
            .await;
        Ok(())
    }
    pub(crate) async fn get_updates(&self, offset: i64, timeout: u32) -> Result<Vec<Update>> {
        let value = self
            .call(
                "getUpdates",
                json!({
                    "offset": offset,
                    "timeout": timeout,
                    "allowed_updates": ["message", "callback_query"]
                }),
            )
            .await?;
        let updates = value.get("result").cloned().unwrap_or_else(|| json!([]));
        serde_json::from_value::<Vec<Update>>(updates)
            .context("getUpdates returned unexpected updates")
    }
}
