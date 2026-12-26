//! The bot's client for the muSnuS HTTP API and its response types.

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::Value;


#[derive(Clone)]
pub struct Api {
    pub(crate) client: reqwest::Client,
    pub(crate) base: String,
    pub(crate) bot_key: String,
    pub(crate) token: String,
}
impl Api {
    pub(crate) fn new(base: String, bot_key: String) -> Self {
        let token = bot_key.clone();
        Self {
            client: reqwest::Client::new(),
            base,
            bot_key,
            token,
        }
    }
    /// A client authenticated with the privileged bot key, for managing
    /// persisted chat sessions even while a user session is active in a chat.
    pub(crate) fn as_bot(&self) -> Self {
        let mut bot = (*self).clone();
        bot.token = self.bot_key.clone();
        bot
    }
    async fn request<T: for<'de> Deserialize<'de>>(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<T> {
        let label = method.as_str();
        let url = format!("{}/api{}", self.base.trim_end_matches('/'), path);
        let mut req = self
            .client
            .request(method.clone(), url)
            .bearer_auth(&self.token);
        if let Some(body) = body {
            req = req.json(body);
        }
        let response = req
            .send()
            .await
            .with_context(|| format!("{label} {path} failed"))?;
        let status = response.status();
        let value: Value = response
            .json()
            .await
            .with_context(|| format!("{label} {path} returned invalid JSON"))?;
        if !value.get("ok").and_then(Value::as_bool).unwrap_or(false) {
            bail!(
                "{label} {path} failed ({status}): {}",
                value
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error")
            );
        }
        serde_json::from_value(value)
            .with_context(|| format!("{label} {path} returned an unexpected shape"))
    }
    pub(crate) async fn get<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T> {
        self.request(reqwest::Method::GET, path, None).await
    }
    pub(crate) async fn post<T: for<'de> Deserialize<'de>>(&self, path: &str, body: &Value) -> Result<T> {
        self.request(reqwest::Method::POST, path, Some(body)).await
    }
    pub(crate) async fn delete<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T> {
        self.request(reqwest::Method::DELETE, path, None).await
    }
}

#[derive(Debug, Deserialize)]
pub struct EntriesResponse {
    pub(crate) entries: Vec<Entry>,
}
#[derive(Debug, Deserialize)]
pub struct Entry {
    pub(crate) id: i64,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) visibility: String,
}
#[derive(Debug, Deserialize)]
pub struct EventBoard {
    pub(crate) name: String,
    #[allow(dead_code)]
    pub(crate) kind: String,
    pub(crate) markdown: String,
}
#[derive(Debug, Deserialize)]
pub struct EventsResponse {
    pub(crate) boards: Vec<EventBoard>,
}
#[derive(Debug, Deserialize)]
pub struct ModulesResponse {
    pub(crate) modules: Vec<ModuleMeta>,
}
#[derive(Debug, Deserialize, Clone)]
pub struct ModuleMeta {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) functions: Vec<FnMeta>,
    #[serde(default)]
    pub(crate) ui: UiMeta,
}
#[derive(Debug, Deserialize, Clone, Default)]
pub struct UiMeta {
    #[serde(default)]
    pub(crate) summary: String,
    #[serde(default)]
    pub(crate) actions: Vec<ActionMeta>,
    #[serde(default)]
    pub(crate) mode: String,
    #[serde(default)]
    pub(crate) handler: String,
    #[serde(default)]
    #[allow(dead_code)]
    pub(crate) default: String,
}
#[derive(Debug, Deserialize, Clone)]
pub struct ActionMeta {
    #[serde(default)]
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) function: String,
    #[serde(default)]
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) _description: String,
    #[serde(default)]
    pub(crate) fields: Vec<FieldMeta>,
}
#[derive(Debug, Deserialize, Clone)]
pub struct FieldMeta {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) label: String,
    #[serde(default, rename = "type")]
    pub(crate) field_type: String,
    #[serde(default)]
    pub(crate) prompt: String,
    #[serde(default = "default_true")]
    pub(crate) _required: bool,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) options: Vec<OptionMeta>,
}
pub fn default_true() -> bool {
    true
}
#[derive(Debug, Deserialize, Clone)]
pub struct OptionMeta {
    pub(crate) value: String,
    #[serde(default)]
    pub(crate) label: String,
}
#[derive(Debug, Deserialize)]
pub struct SubsResponse {
    pub(crate) subscriptions: Vec<SubItem>,
}
#[derive(Debug, Deserialize)]
pub struct BotSessionsResponse {
    pub(crate) sessions: Vec<BotSession>,
}
#[derive(Debug, Deserialize, Clone)]
pub struct BotSession {
    pub(crate) chat_id: i64,
    pub(crate) token: String,
}
#[derive(Debug, Deserialize)]
pub struct SubItem {
    pub(crate) name: String,
}
#[derive(Debug, Deserialize, Clone)]
pub struct FnMeta {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) params: Vec<ParamMeta>,
}
#[derive(Debug, Deserialize, Clone)]
pub struct ParamMeta {
    pub(crate) name: String,
    #[serde(default, rename = "type")]
    pub(crate) field_type: String,
    #[serde(default)]
    pub(crate) description: String,
}
