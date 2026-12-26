//! Telegram polling bot for muSnuS.
//!
//! Talks only to the server HTTP API and Telegram Bot API. Commands/UI are
//! driven by module manifests (functions/params/ui). Supports Telegram inline
//! keyboard buttons for options/actions.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::env;

#[derive(Debug, Deserialize, Clone)]
struct CommandSpec {
    names: Vec<String>,
    args: Vec<String>,
    help: String,
    #[serde(default)]
    section: String,
}
#[derive(Debug, Deserialize)]
struct Personality {
    #[serde(flatten)]
    texts: HashMap<String, String>,
    commands: Vec<CommandSpec>,
}

static PERSONALITY: std::sync::OnceLock<Personality> = std::sync::OnceLock::new();

fn personality() -> &'static Personality {
    PERSONALITY.get_or_init(|| {
        let path = env::var("MUSNS_PERSONALITY")
            .unwrap_or_else(|_| "data/modules/telegram/personality.json".into());
        std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| {
                serde_json::from_str(include_str!("../personality.json"))
                    .expect("embedded personality.json is invalid")
            })
    })
}

fn say(key: &str) -> String {
    personality()
        .texts
        .get(key)
        .cloned()
        .unwrap_or_else(|| key.to_string())
}

fn say_fmt(key: &str, vars: &[(&str, &str)]) -> String {
    let mut s = say(key);
    for (k, v) in vars {
        s = s.replace(&format!("{{{k}}}"), v);
    }
    s
}

fn command_spec(cmd: &str) -> Option<&'static CommandSpec> {
    personality()
        .commands
        .iter()
        .find(|c| c.names.iter().any(|n| n == cmd))
}

fn arg_prompt(cmd: &str, index: usize) -> Option<String> {
    command_spec(cmd)
        .and_then(|c| c.args.get(index))
        .map(|label| say_fmt("arg_prompt", &[("label", label)]))
}

fn required_args(cmd: &str) -> usize {
    command_spec(cmd).map(|c| c.args.len()).unwrap_or(0)
}

fn help_text() -> String {
    let mut lines = vec![say("title"), say("help_module_line"), String::new()];
    for section in ["Modules", "Account", "Entries"] {
        lines.push(format!("── {section} ──"));
        for c in personality()
            .commands
            .iter()
            .filter(|c| c.section.eq_ignore_ascii_case(section))
        {
            let label = c.names.join(" / ");
            let usage = c
                .args
                .iter()
                .map(|a| format!("<{}>", a.to_lowercase().replace(' ', "_")))
                .collect::<Vec<_>>()
                .join(" ");
            let cmd = if usage.is_empty() {
                format!("/{label}")
            } else {
                format!("/{label} {usage}")
            };
            lines.push(format!("{cmd}\n  {}", c.help));
        }
        lines.push(String::new());
    }
    lines.join("\n")
}

fn err_text(err: &str) -> String {
    say_fmt("error", &[("error", err)])
}

fn login_required() -> String {
    say("login_required")
}

fn usage(cmd: &str) -> String {
    say_fmt("usage", &[("usage", cmd)])
}

#[derive(Debug, Deserialize)]
struct Update {
    update_id: i64,
    #[serde(default)]
    message: Option<Message>,
    #[serde(default)]
    callback_query: Option<CallbackQuery>,
}
#[derive(Debug, Deserialize)]
struct Message {
    chat: Chat,
    #[serde(default)]
    message_id: i64,
    #[serde(default)]
    text: Option<String>,
}
#[derive(Debug, Deserialize)]
struct Chat {
    id: i64,
}
#[derive(Debug, Deserialize)]
struct CallbackQuery {
    id: String,
    #[serde(default)]
    from: Option<CallbackFrom>,
    #[serde(default)]
    message: Option<CallbackMessage>,
    #[serde(default)]
    data: Option<String>,
}
#[derive(Debug, Deserialize)]
struct CallbackFrom {
    id: i64,
}
#[derive(Debug, Deserialize)]
struct CallbackMessage {
    chat: Chat,
    #[serde(default)]
    message_id: i64,
}
impl CallbackQuery {
    fn chat_id(&self) -> Option<i64> {
        self.message
            .as_ref()
            .map(|m| m.chat.id)
            .or(self.from.as_ref().map(|f| f.id))
    }
}

#[derive(Clone)]
struct Api {
    client: reqwest::Client,
    base: String,
    bot_key: String,
    token: String,
}
impl Api {
    fn new(base: String, bot_key: String) -> Self {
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
    fn as_bot(&self) -> Self {
        let mut bot = self.clone();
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
    async fn get<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T> {
        self.request(reqwest::Method::GET, path, None).await
    }
    async fn post<T: for<'de> Deserialize<'de>>(&self, path: &str, body: &Value) -> Result<T> {
        self.request(reqwest::Method::POST, path, Some(body)).await
    }
    async fn delete<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T> {
        self.request(reqwest::Method::DELETE, path, None).await
    }
}

#[derive(Debug, Deserialize)]
struct EntriesResponse {
    entries: Vec<Entry>,
}
#[derive(Debug, Deserialize)]
struct Entry {
    id: i64,
    title: String,
    body: String,
    visibility: String,
}
#[derive(Debug, Deserialize)]
struct EventBoard {
    name: String,
    #[allow(dead_code)]
    kind: String,
    markdown: String,
}
#[derive(Debug, Deserialize)]
struct EventsResponse {
    boards: Vec<EventBoard>,
}
#[derive(Debug, Deserialize)]
struct ModulesResponse {
    modules: Vec<ModuleMeta>,
}
#[derive(Debug, Deserialize, Clone)]
struct ModuleMeta {
    name: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    functions: Vec<FnMeta>,
    #[serde(default)]
    ui: UiMeta,
}
#[derive(Debug, Deserialize, Clone, Default)]
struct UiMeta {
    #[serde(default)]
    summary: String,
    #[serde(default)]
    actions: Vec<ActionMeta>,
    #[serde(default)]
    mode: String,
    #[serde(default)]
    handler: String,
    #[serde(default)]
    #[allow(dead_code)]
    default: String,
}
#[derive(Debug, Deserialize, Clone)]
struct ActionMeta {
    #[serde(default)]
    id: String,
    #[serde(default)]
    function: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    _description: String,
    #[serde(default)]
    fields: Vec<FieldMeta>,
}
#[derive(Debug, Deserialize, Clone)]
struct FieldMeta {
    name: String,
    #[serde(default)]
    label: String,
    #[serde(default, rename = "type")]
    field_type: String,
    #[serde(default)]
    prompt: String,
    #[serde(default = "default_true")]
    _required: bool,
    #[serde(default)]
    description: String,
    #[serde(default)]
    options: Vec<OptionMeta>,
}
fn default_true() -> bool {
    true
}
#[derive(Debug, Deserialize, Clone)]
struct OptionMeta {
    value: String,
    #[serde(default)]
    label: String,
}
#[derive(Debug, Deserialize)]
struct SubsResponse {
    subscriptions: Vec<SubItem>,
}
#[derive(Debug, Deserialize)]
struct BotSessionsResponse {
    sessions: Vec<BotSession>,
}
#[derive(Debug, Deserialize, Clone)]
struct BotSession {
    chat_id: i64,
    token: String,
}
#[derive(Debug, Deserialize)]
struct SubItem {
    name: String,
}
#[derive(Debug, Deserialize, Clone)]
struct FnMeta {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    params: Vec<ParamMeta>,
}
#[derive(Debug, Deserialize, Clone)]
struct ParamMeta {
    name: String,
    #[serde(default, rename = "type")]
    field_type: String,
    #[serde(default)]
    description: String,
}

#[derive(Clone, Debug)]
struct Dialogue {
    module: String,
    function: String,
    label: String,
    fields: Vec<FieldMeta>,
    next: usize,
    values: serde_json::Map<String, Value>,
}
#[derive(Clone, Debug)]
struct CommandPrompt {
    command: String,
    values: Vec<String>,
    next: usize,
}
#[derive(Clone, Debug)]
enum Pending {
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

#[derive(Serialize)]
struct SendMessage<'a> {
    chat_id: i64,
    text: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reply_markup: Option<Value>,
}

fn truncate_tg(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}
/// Persistent reply keyboard for the top actions, so users rarely need to
/// remember slash commands.
fn reply_keyboard() -> Value {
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
fn keyboard_markup(rows: &Value) -> Value {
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
fn merge_markup(inline: Option<Value>, reply_markup: Value) -> Value {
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
enum KeyboardAction {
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

struct ActiveKeyboard {
    rows: Value,
    tied_to_conversation: bool,
}

struct Reply {
    text: String,
    inline: Option<Value>,
    /// True when the incoming user message contained a plaintext password and
    /// should be removed after responding.
    delete_incoming: bool,
    keyboard: KeyboardAction,
}
impl Reply {
    fn new(text: impl Into<String>, inline: Option<Value>) -> Self {
        Self {
            text: text.into(),
            inline,
            delete_incoming: false,
            keyboard: KeyboardAction::Keep,
        }
    }
    fn with_keyboard(mut self, action: KeyboardAction) -> Self {
        self.keyboard = action;
        self
    }
}

struct Telegram {
    client: reqwest::Client,
    base: String,
    token: String,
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
    async fn send_with_markup(&self, chat_id: i64, text: &str, markup: Value) -> Result<i64> {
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
    async fn edit(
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
    async fn delete(&self, chat_id: i64, message_id: i64) -> Result<()> {
        self.call(
            "deleteMessage",
            json!({"chat_id": chat_id, "message_id": message_id}),
        )
        .await?;
        Ok(())
    }
    async fn answer_callback(&self, callback_query_id: &str) -> Result<()> {
        let _ = self
            .call(
                "answerCallbackQuery",
                json!({"callback_query_id": callback_query_id}),
            )
            .await;
        Ok(())
    }
    async fn get_updates(&self, offset: i64, timeout: u32) -> Result<Vec<Update>> {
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

/// Per-chat state plus the HTTP clients used by the bot loop. Grouping these
/// keeps handler signatures small and lets sessions be restored from SQLite.
struct Bot {
    api: Api,
    tg: Telegram,
    sessions: HashMap<i64, String>,
    pending: HashMap<i64, Pending>,
    /// Last bot message in each chat, used to edit dialog steps in place.
    last_message: HashMap<i64, i64>,
    /// Per-chat custom buttons under the typing bar, set by module outputs.
    keyboards: HashMap<i64, ActiveKeyboard>,
    /// Pending function calls referenced by short `fc:<id>` inline buttons.
    call_args: HashMap<i64, (String, String, Value)>,
    next_call_id: i64,
}
impl Bot {
    fn new(api: Api, tg: Telegram) -> Self {
        Self {
            api,
            tg,
            sessions: HashMap::new(),
            pending: HashMap::new(),
            last_message: HashMap::new(),
            keyboards: HashMap::new(),
            call_args: HashMap::new(),
            next_call_id: 1,
        }
    }
    /// Restore fresh session tokens for all persisted Telegram chats.
    async fn restore_sessions(&mut self) {
        match self
            .api
            .as_bot()
            .get::<BotSessionsResponse>("/bot/sessions")
            .await
        {
            Ok(data) => {
                for session in data.sessions {
                    self.sessions.insert(session.chat_id, session.token);
                }
                println!("restored {} Telegram chat sessions", self.sessions.len());
            }
            Err(err) => eprintln!("warning: could not restore Telegram sessions: {err}"),
        }
    }
    fn use_chat_token(&mut self, chat_id: i64) {
        self.api.token = self
            .sessions
            .get(&chat_id)
            .cloned()
            .unwrap_or_else(|| self.api.bot_key.clone());
    }
    /// Persist a chat → account link and switch this chat to the user's token.
    async fn remember_session(&mut self, chat_id: i64, token: String) {
        let _ = self
            .api
            .as_bot()
            .post::<Value>("/bot/session", &json!({"chat_id": chat_id, "token": token}))
            .await;
        self.sessions.insert(chat_id, token.clone());
        self.api.token = token;
    }
    /// Remove the chat link and revoke the session token server-side.
    async fn forget_session(&mut self, chat_id: i64) {
        if let Some(token) = self.sessions.remove(&chat_id) {
            let _ = self
                .api
                .as_bot()
                .post::<Value>("/bot/logout", &json!({"chat_id": chat_id, "token": token}))
                .await;
        }
        self.api.token = self.api.bot_key.clone();
    }
    /// Replace the buttons under the typing bar for one chat. When
    /// `tied_to_conversation` is true, `deliver` restores the default menu as
    /// soon as the input module's pending conversation is dropped.
    fn set_reply_keyboard(&mut self, chat_id: i64, rows: Value, tied_to_conversation: bool) {
        self.keyboards.insert(
            chat_id,
            ActiveKeyboard {
                rows,
                tied_to_conversation,
            },
        );
    }
    /// Restore the default persistent Reply Keyboard for one chat.
    fn restore_reply_keyboard(&mut self, chat_id: i64) {
        self.keyboards.remove(&chat_id);
    }
    /// Combined inline + active reply keyboard markup for `sendMessage`.
    fn send_markup(&self, chat_id: i64, inline: Option<Value>) -> Value {
        let base = self
            .keyboards
            .get(&chat_id)
            .map(|active| keyboard_markup(&active.rows))
            .unwrap_or_else(reply_keyboard);
        merge_markup(inline, base)
    }
    /// Deliver a reply, editing `edit_target` when stepping through an inline
    /// keyboard or dialog, and applying/restore the reply keyboard when needed.
    /// Telegram applies persistent Reply Keyboards on `sendMessage`, so a
    /// keyboard change forces a fresh message instead of `editMessageText`.
    async fn deliver(
        &mut self,
        chat_id: i64,
        edit_target: Option<i64>,
        mut reply: Reply,
    ) -> Result<()> {
        let action = std::mem::take(&mut reply.keyboard);
        let conversation_dropped = !self.pending.contains_key(&chat_id)
            && self
                .keyboards
                .get(&chat_id)
                .map(|active| active.tied_to_conversation)
                .unwrap_or(false);
        let changed = match action {
            KeyboardAction::Set {
                rows,
                tied_to_conversation,
            } => {
                self.set_reply_keyboard(chat_id, rows, tied_to_conversation);
                true
            }
            KeyboardAction::Restore => {
                self.restore_reply_keyboard(chat_id);
                true
            }
            KeyboardAction::Keep if conversation_dropped => {
                self.restore_reply_keyboard(chat_id);
                true
            }
            KeyboardAction::Keep => false,
        };

        if !changed {
            if let Some(message_id) = edit_target.filter(|id| *id > 0) {
                if self
                    .tg
                    .edit(chat_id, message_id, &reply.text, reply.inline.clone())
                    .await
                    .is_ok()
                {
                    self.last_message.insert(chat_id, message_id);
                    return Ok(());
                }
            }
        }
        let markup = self.send_markup(chat_id, reply.inline.clone());
        let message_id = self
            .tg
            .send_with_markup(chat_id, &reply.text, markup)
            .await?;
        self.last_message.insert(chat_id, message_id);
        Ok(())
    }
}

fn snippet(text: &str, limit: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= limit {
        flat
    } else {
        format!("{}...", flat.chars().take(limit).collect::<String>())
    }
}
fn strip_block_tag(input: &str, tag: &str) -> String {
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
fn html_to_text(raw: &str) -> String {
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
fn format_board(b: &EventBoard) -> String {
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
fn visibility_badge(vis: &str) -> &'static str {
    if vis == "private" {
        "🔒"
    } else {
        "🌐"
    }
}
fn format_entries(entries: &[Entry]) -> String {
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
fn parse_json_args(raw: Option<&str>) -> Option<Value> {
    let raw = raw.map(str::trim).filter(|v| !v.is_empty())?;
    serde_json::from_str(raw).ok()
}
fn parse_field_value(field: &FieldMeta, text: &str) -> std::result::Result<Value, String> {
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
    fn prompt_text(&self) -> String {
        if !self.prompt.is_empty() {
            return self.prompt.clone();
        }
        if !self.description.is_empty() {
            return self.description.clone();
        }
        say_fmt("field_prompt", &[("label", self.label_or_name())])
    }
}
fn nice(s: &str) -> String {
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
fn normalize_type_and_options(t: &str) -> (String, Vec<OptionMeta>) {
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
fn module_actions(m: &ModuleMeta) -> Vec<ActionMeta> {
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
    fn label_or_id(&self) -> &str {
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
fn format_module(m: &ModuleMeta) -> String {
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
fn format_modules(modules: &[ModuleMeta]) -> String {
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
async fn fetch_modules(api: &Api) -> Result<Vec<ModuleMeta>> {
    let res: ModulesResponse = api.get("/modules").await?;
    Ok(res.modules)
}
async fn fetch_module(api: &Api, name: &str) -> Result<ModuleMeta> {
    let modules = fetch_modules(api).await?;
    modules
        .iter()
        .find(|m| m.name == name)
        .or_else(|| modules.iter().find(|m| m.name.eq_ignore_ascii_case(name)))
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("module '{name}' not found"))
}
fn inline_keyboard(rows: Vec<Vec<(String, String)>>) -> Value {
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
fn with_cancel_row(mut rows: Vec<Value>) -> Option<Value> {
    rows.push(json!([{"text": "🛑 Cancel", "callback_data": "cancel"}]));
    Some(json!({"inline_keyboard": rows}))
}

fn field_cancel_keyboard(field: &FieldMeta) -> Option<Value> {
    let rows = field_keyboard(field)
        .and_then(|kb| kb.get("inline_keyboard").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    with_cancel_row(rows)
}

fn back_modules_keyboard() -> Option<Value> {
    Some(inline_keyboard(vec![vec![(
        "« Back to modules".to_string(),
        "m:back".to_string(),
    )]]))
}

fn result_keyboard(module: &str, function: &str) -> Option<Value> {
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
fn menu_command(text: &str, custom_rows: Option<&Value>) -> Option<String> {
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

fn action_keyboard(m: &ModuleMeta) -> Option<Value> {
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
fn field_keyboard(field: &FieldMeta) -> Option<Value> {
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
fn prompt_for(dialogue: &Dialogue) -> (String, Option<Value>) {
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
fn render_value(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(true) => say("option_yes"),
        Value::Bool(false) => say("option_no"),
        Value::Null => "—".to_string(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}
fn format_call_data(data: &Value) -> String {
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
/// Small function descriptor supplied by a direct Telegram output. The bot
/// turns it into an inline button that calls the module function.
#[derive(Debug, Clone)]
struct TgFunction {
    name: String,
    label: String,
    args: Value,
}

/// Telegram-native rendering resolved from an input module's output mode.
#[derive(Debug, Clone, Default)]
struct TelegramRender {
    text: String,
    inline: Option<Value>,
    functions: Vec<TgFunction>,
    reply_keyboard: Option<Value>,
    done: Option<bool>,
}

enum ModuleOutput {
    Fallback,
    Abstract(Value),
    OutputDependent(Value),
}

/// Resolve the three output modes (fallback / abstract / output-dependent)
/// from the call response's `output` envelope or the raw `data`.
fn parse_module_output(data: &Value, envelope: Option<&Value>) -> ModuleOutput {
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

fn button_rows(buttons: Vec<(String, String)>) -> Option<Value> {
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

fn functions_from_specs(specs: &Value) -> Vec<TgFunction> {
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
fn abstract_to_telegram(abs: &Value) -> TelegramRender {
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
fn direct_to_telegram(tg: &Value) -> TelegramRender {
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
fn render_telegram(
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

impl Bot {
    /// Turn function descriptors from a module output into inline buttons,
    /// storing non-empty argument bundles under short `fc:<id>` callbacks.
    fn prepare_functions(&mut self, module: &str, render: &mut TelegramRender) {
        if render.functions.is_empty() {
            return;
        }
        let mut rows: Vec<Value> = render
            .inline
            .as_ref()
            .and_then(|kb| kb.get("inline_keyboard").and_then(Value::as_array).cloned())
            .unwrap_or_default();
        let mut row: Vec<Value> = vec![];
        for func in render.functions.drain(..) {
            let callback =
                if func.args.is_null() || func.args.as_object().is_some_and(|m| m.is_empty()) {
                    format!("a:{}:{}", module, func.name)
                } else {
                    let id = self.next_call_id;
                    self.next_call_id += 1;
                    self.call_args
                        .insert(id, (module.to_string(), func.name.clone(), func.args));
                    format!("fc:{id}")
                };
            row.push(json!({ "text": func.label, "callback_data": callback }));
            if row.len() == 2 {
                rows.push(json!(std::mem::take(&mut row)));
            }
        }
        if !row.is_empty() {
            rows.push(json!(row));
        }
        render.inline = Some(json!({ "inline_keyboard": rows }));
    }
}

struct AuthSpec {
    endpoint: &'static str,
    usage: &'static str,
    ok_key: &'static str,
    no_token_key: &'static str,
    fail_key: &'static str,
}
fn set_pending(pending: &mut HashMap<i64, Pending>, chat_id: i64, next: Option<Pending>) {
    match next {
        Some(item) => {
            pending.insert(chat_id, item);
        }
        None => {
            pending.remove(&chat_id);
        }
    }
}
impl Bot {
    async fn advance_field(&mut self, chat_id: i64, mut d: Dialogue, input: &str) -> Reply {
        let field = d.fields[d.next].clone();
        match parse_field_value(&field, input) {
            Ok(v) => {
                d.values.insert(field.name.clone(), v);
                d.next += 1;
            }
            Err(e) => return Reply::new(e, field_cancel_keyboard(&field)),
        }
        if d.next < d.fields.len() {
            let (prompt, kb) = prompt_for(&d);
            self.pending.insert(chat_id, Pending::Field(d));
            Reply::new(prompt, kb)
        } else {
            self.pending.remove(&chat_id);
            let (module, function, values) = (d.module.clone(), d.function.clone(), d.values);
            self.render_call(&module, &function, Value::Object(values))
                .await
        }
    }
    async fn advance_conversation(
        &mut self,
        chat_id: i64,
        module: String,
        handler: String,
        state: Value,
        input: &str,
    ) -> Reply {
        self.render_conversation(chat_id, &module, &handler, input, state)
            .await
    }
    /// Run a module function and convert its output mode into a Telegram reply.
    async fn render_call(&mut self, module: &str, function: &str, args: Value) -> Reply {
        let mut render = run_call(&self.api, module, function, args).await;
        self.prepare_functions(module, &mut render);
        let mut reply = Reply::new(render.text, render.inline);
        if let Some(rows) = render.reply_keyboard {
            reply.keyboard = KeyboardAction::Set {
                rows,
                tied_to_conversation: false,
            };
        }
        reply
    }
    /// Run one conversation step, track whether the module dropped the
    /// conversation, and apply/restore the reply keyboard accordingly.
    async fn render_conversation(
        &mut self,
        chat_id: i64,
        module: &str,
        handler: &str,
        input: &str,
        state: Value,
    ) -> Reply {
        let (mut render, new_state, done) =
            run_conversation(&self.api, module, handler, input, state).await;
        set_pending(
            &mut self.pending,
            chat_id,
            (!done).then_some(Pending::Conversation {
                module: module.to_string(),
                handler: handler.to_string(),
                state: new_state,
            }),
        );
        self.prepare_functions(module, &mut render);
        let inline = if done && render.inline.is_none() {
            back_modules_keyboard()
        } else {
            render.inline
        };
        let mut reply = Reply::new(render.text, inline);
        if let Some(rows) = render.reply_keyboard {
            reply.keyboard = KeyboardAction::Set {
                rows,
                tied_to_conversation: !done,
            };
        } else if done && self.keyboards.contains_key(&chat_id) {
            reply.keyboard = KeyboardAction::Restore;
        }
        reply
    }
    /// Redeem a one-time code through the privileged bot endpoint and persist
    /// the chat → account link so the session survives restarts.
    async fn redeem_link(&mut self, chat_id: i64, code: &str) -> Reply {
        let code = code.trim();
        if code.is_empty() {
            return Reply::new(usage("link <code>"), with_cancel_row(vec![]));
        }
        match self
            .api
            .as_bot()
            .post::<Value>("/bot/link", &json!({ "chat_id": chat_id, "code": code }))
            .await
        {
            Ok(value) => {
                if let Some(token) = value
                    .get("token")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                {
                    let username = value
                        .get("username")
                        .or_else(|| value.get("user").and_then(|u| u.get("username")))
                        .and_then(Value::as_str)
                        .unwrap_or("user")
                        .to_string();
                    self.remember_session(chat_id, token).await;
                    self.pending.remove(&chat_id);
                    Reply::new(say_fmt("linked", &[("username", &username)]), None)
                } else {
                    Reply::new(say("link_no_token"), None)
                }
            }
            Err(err) => Reply::new(say_fmt("link_failed", &[("error", &err.to_string())]), None),
        }
    }
    async fn auth_command(&mut self, chat_id: i64, rest: &[&str], spec: AuthSpec) -> Reply {
        let username = rest.first().copied().unwrap_or("").trim();
        let password = rest.get(1..).map(|s| s.join(" ")).unwrap_or_default();
        if username.is_empty() || password.is_empty() {
            return Reply::new(usage(spec.usage), with_cancel_row(vec![]));
        }
        // Authenticate with the bot key so a prior user token cannot interfere.
        let mut reply = match self
            .api
            .as_bot()
            .post::<Value>(
                spec.endpoint,
                &json!({ "username": username, "password": password }),
            )
            .await
        {
            Ok(value) => {
                if let Some(token) = value
                    .get("token")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                {
                    let name = value
                        .get("username")
                        .or_else(|| value.get("user").and_then(|u| u.get("username")))
                        .and_then(Value::as_str)
                        .unwrap_or(username)
                        .to_string();
                    self.remember_session(chat_id, token).await;
                    self.pending.remove(&chat_id);
                    Reply::new(say_fmt(spec.ok_key, &[("username", &name)]), None)
                } else {
                    Reply::new(say(spec.no_token_key), None)
                }
            }
            Err(err) => Reply::new(say_fmt(spec.fail_key, &[("error", &err.to_string())]), None),
        };
        reply.delete_incoming = true;
        reply
    }
    /// Open a module's dialog (conversation or action pick) and set its pending
    /// state. Keyboard changes ride on the returned `Reply`.
    async fn start_module_dialog(&mut self, chat_id: i64, name: &str) -> Reply {
        let logged_in = self.sessions.contains_key(&chat_id);
        let m = match fetch_module(&self.api, name).await {
            Ok(m) => m,
            Err(e) => return Reply::new(err_text(&e.to_string()), back_modules_keyboard()),
        };
        if m.ui.mode == "conversation" {
            let handler = if m.ui.handler.is_empty() {
                "chat".to_string()
            } else {
                m.ui.handler.clone()
            };
            return self
                .render_conversation(chat_id, &m.name, &handler, "/start", json!({}))
                .await;
        }
        let actions = module_actions(&m);
        let restore = self
            .keyboards
            .contains_key(&chat_id)
            .then_some(KeyboardAction::Restore);
        if actions.is_empty() {
            self.pending.remove(&chat_id);
            let mut reply = Reply::new(format_module(&m), back_modules_keyboard());
            if let Some(action) = restore {
                reply.keyboard = action;
            }
            return reply;
        }
        if !logged_in {
            self.pending.remove(&chat_id);
            let mut reply = Reply::new(
                say_fmt("login_required_module", &[("module", &m.name)]),
                back_modules_keyboard(),
            );
            if let Some(action) = restore {
                reply.keyboard = action;
            }
            return reply;
        }
        self.pending.insert(
            chat_id,
            Pending::ActionPick {
                module: m.name.clone(),
            },
        );
        let mut reply = Reply::new(format_module(&m), action_keyboard(&m));
        if let Some(action) = restore {
            reply.keyboard = action;
        }
        reply
    }
    /// Start one action, either calling it immediately (no fields) or opening
    /// a field dialog. The resulting reply carries any keyboard change.
    async fn start_action(&mut self, chat_id: i64, module: &str, action: &ActionMeta) -> Reply {
        let fname = if action.function.is_empty() {
            action.id.clone()
        } else {
            action.function.clone()
        };
        let label = action.label_or_id().to_string();
        let values = serde_json::Map::new();
        let missing: Vec<FieldMeta> = action.fields.clone();
        if missing.is_empty() {
            self.pending.remove(&chat_id);
            return self
                .render_call(module, &fname, Value::Object(values))
                .await;
        }
        let d = Dialogue {
            module: module.to_string(),
            function: fname,
            label,
            fields: missing,
            next: 0,
            values,
        };
        let (prompt, kb) = prompt_for(&d);
        self.pending.insert(chat_id, Pending::Field(d));
        Reply::new(prompt, kb)
    }
    async fn run_again(&mut self, chat_id: i64, module: &str, function: &str) -> Reply {
        if !self.sessions.contains_key(&chat_id) {
            return Reply::new(login_required(), back_modules_keyboard());
        }
        match fetch_module(&self.api, module).await {
            Ok(m) => {
                let actions = module_actions(&m);
                if let Some(action) = actions
                    .iter()
                    .find(|a| a.id == function || a.function == function)
                {
                    return self.start_action(chat_id, &m.name, action).await;
                }
                Reply::new(say("invalid_action"), action_keyboard(&m))
            }
            Err(e) => Reply::new(err_text(&e.to_string()), back_modules_keyboard()),
        }
    }
}
async fn run_call(api: &Api, module: &str, function: &str, args: Value) -> TelegramRender {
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
async fn run_conversation(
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
impl Bot {
    async fn handle_text(&mut self, chat_id: i64, text: &str) -> Reply {
        let raw = text.trim();
        if raw.is_empty() {
            return Reply::new(help_text(), None);
        }
        // Reply-keyboard buttons behave like their slash commands, even when a
        // dialog is active (they interrupt it instead of becoming field input).
        let custom_rows = self.keyboards.get(&chat_id).map(|k| &k.rows);
        let trimmed = match menu_command(raw, custom_rows) {
            Some(cmd) => format!("/{cmd}"),
            None => raw.to_string(),
        };

        if let Some(p) = self.pending.get(&chat_id).cloned() {
            let cmd = trimmed
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_start_matches('/')
                .split('@')
                .next()
                .unwrap_or("")
                .to_lowercase();
            if cmd == "cancel" {
                self.pending.remove(&chat_id);
                return Reply::new(say("cancelled"), None).with_keyboard(KeyboardAction::Restore);
            }
            if trimmed.starts_with('/') {
                self.pending.remove(&chat_id);
                // Keep any custom reply keyboard until the command's reply sets
                // a new one or explicitly restores the default menu.
            } else {
                match p {
                    Pending::Command(mut c) => {
                        c.values.push(trimmed.clone());
                        c.next += 1;
                        if let Some(ask) = arg_prompt(&c.command, c.next) {
                            self.pending.insert(chat_id, Pending::Command(c));
                            return Reply::new(ask, with_cancel_row(vec![]));
                        }
                        self.pending.remove(&chat_id);
                        let is_password_cmd = matches!(c.command.as_str(), "login" | "register");
                        let mut line = format!("/{}", c.command);
                        for v in &c.values {
                            line.push(' ');
                            line.push_str(v);
                        }
                        let mut reply = Box::pin(self.handle_text(chat_id, &line)).await;
                        if is_password_cmd {
                            reply.delete_incoming = true;
                        }
                        return reply;
                    }
                    Pending::Field(d) => {
                        return self.advance_field(chat_id, d, &trimmed).await;
                    }
                    Pending::ActionPick { module } => {
                        if !self.sessions.contains_key(&chat_id) {
                            return Reply::new(
                                login_required(),
                                action_keyboard(&match fetch_module(&self.api, &module).await {
                                    Ok(m) => m,
                                    Err(e) => {
                                        return Reply::new(
                                            err_text(&e.to_string()),
                                            back_modules_keyboard(),
                                        )
                                    }
                                }),
                            );
                        }
                        let m = match fetch_module(&self.api, &module).await {
                            Ok(m) => m,
                            Err(e) => {
                                self.pending.remove(&chat_id);
                                return Reply::new(
                                    err_text(&e.to_string()),
                                    back_modules_keyboard(),
                                );
                            }
                        };
                        let actions = module_actions(&m);
                        let pick = trimmed.to_lowercase();
                        let action = actions
                            .iter()
                            .find(|a| {
                                a.id.to_lowercase() == pick
                                    || a.function.to_lowercase() == pick
                                    || a.label.to_lowercase() == pick
                            })
                            .or_else(|| {
                                pick.parse::<usize>()
                                    .ok()
                                    .and_then(|n| actions.get(n.saturating_sub(1)))
                            });
                        if let Some(a) = action {
                            return self.start_action(chat_id, &module, a).await;
                        }
                        if let Ok(other) = fetch_module(&self.api, &trimmed).await {
                            return self.start_module_dialog(chat_id, &other.name).await;
                        }
                        return Reply::new(
                            say_fmt("pick_action", &[("module", &module)]),
                            action_keyboard(&m),
                        );
                    }
                    Pending::Conversation {
                        module,
                        handler,
                        state,
                    } => {
                        return self
                            .advance_conversation(chat_id, module, handler, state, &trimmed)
                            .await;
                    }
                }
            }
        }

        let mut parts = trimmed.split_whitespace();
        let command_raw = parts.next().unwrap_or("");
        let command = command_raw
            .trim_start_matches('/')
            .split('@')
            .next()
            .unwrap_or(command_raw)
            .split('?')
            .next()
            .unwrap_or(command_raw)
            .to_lowercase();
        let command = if command.is_empty() {
            "help".to_string()
        } else {
            command
        };
        let rest: Vec<&str> = parts.collect();

        let needed = required_args(&command);
        if rest.len() < needed {
            let ask = arg_prompt(&command, rest.len()).unwrap_or_else(|| "?".to_string());
            self.pending.insert(
                chat_id,
                Pending::Command(CommandPrompt {
                    command: command.clone(),
                    values: rest.iter().map(|s| s.to_string()).collect(),
                    next: rest.len(),
                }),
            );
            return Reply::new(ask, with_cancel_row(vec![]));
        }

        match command.as_str() {
            "start" | "help" => {
                if let Some(name) = rest.first() {
                    if let Some(code) = name.strip_prefix("link_") {
                        return self.redeem_link(chat_id, code).await;
                    }
                    self.start_module_dialog(chat_id, name).await
                } else {
                    Reply::new(help_text(), None).with_keyboard(KeyboardAction::Restore)
                }
            }
            "modules" | "list" => match self.modules_reply().await {
                Ok(reply) => reply.with_keyboard(KeyboardAction::Restore),
                Err(e) => Reply::new(err_text(&e.to_string()), None),
            },
            "module" | "info" => {
                let Some(name) = rest.first() else {
                    return Reply::new(usage("module <name>"), with_cancel_row(vec![]));
                };
                self.start_module_dialog(chat_id, name).await
            }
            "login" => {
                self.auth_command(
                    chat_id,
                    &rest,
                    AuthSpec {
                        endpoint: "/login",
                        usage: "login <username> <password>",
                        ok_key: "logged_in",
                        no_token_key: "login_no_token",
                        fail_key: "login_failed",
                    },
                )
                .await
            }
            "register" => {
                self.auth_command(
                    chat_id,
                    &rest,
                    AuthSpec {
                        endpoint: "/register",
                        usage: "register <username> <password>",
                        ok_key: "account_created",
                        no_token_key: "register_no_token",
                        fail_key: "register_failed",
                    },
                )
                .await
            }
            "link" | "sync" => {
                let code = rest.first().copied().unwrap_or("");
                self.redeem_link(chat_id, code).await
            }
            "logout" => {
                self.forget_session(chat_id).await;
                self.pending.remove(&chat_id);
                Reply::new(say("logged_out"), None).with_keyboard(KeyboardAction::Restore)
            }
            "account" | "me" | "whoami" => {
                if !self.sessions.contains_key(&chat_id) {
                    return Reply::new(say("not_logged_in"), None);
                }
                match self.api.get::<Value>("/me").await {
                    Ok(value) => {
                        let u = value
                            .get("username")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown");
                        let scopes = value
                            .get("scopes")
                            .and_then(Value::as_array)
                            .map(|a| {
                                a.iter()
                                    .filter_map(|v| v.as_str())
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            })
                            .unwrap_or_default();
                        Reply::new(
                            say_fmt("account_scopes", &[("username", u), ("scopes", &scopes)]),
                            None,
                        )
                    }
                    Err(err) => Reply::new(err_text(&err.to_string()), None),
                }
            }
            "cancel" => {
                self.pending.remove(&chat_id);
                Reply::new(say("nothing_to_cancel"), None).with_keyboard(KeyboardAction::Restore)
            }
            "keyboard" => {
                Reply::new(say("keyboard_updated"), None).with_keyboard(KeyboardAction::Restore)
            }
            "public" => match self
                .api
                .get::<EntriesResponse>("/entries?visibility=public")
                .await
            {
                Ok(r) => Reply::new(format_entries(&r.entries), None),
                Err(e) => Reply::new(err_text(&e.to_string()), None),
            },
            "events" => {
                let target = rest.first().copied();
                match self.api.get::<EventsResponse>("/events").await {
                    Ok(response) => {
                        let boards: Vec<EventBoard> = match target {
                            Some(name) => response
                                .boards
                                .into_iter()
                                .filter(|b| b.name == name)
                                .collect(),
                            None => response.boards,
                        };
                        if boards.is_empty() {
                            return Reply::new(
                                match target {
                                    Some(name) => say_fmt("no_event_board", &[("name", name)]),
                                    None => say("no_event_boards"),
                                },
                                back_modules_keyboard(),
                            );
                        }
                        Reply::new(
                            boards
                                .iter()
                                .map(format_board)
                                .collect::<Vec<_>>()
                                .join("\n\n"),
                            None,
                        )
                    }
                    Err(err) => Reply::new(err_text(&err.to_string()), None),
                }
            }
            "private" => {
                if !self.sessions.contains_key(&chat_id) {
                    return Reply::new(login_required(), None);
                }
                match self
                    .api
                    .get::<EntriesResponse>("/entries?visibility=private")
                    .await
                {
                    Ok(r) => Reply::new(format_entries(&r.entries), None),
                    Err(e) => Reply::new(err_text(&e.to_string()), None),
                }
            }
            "entry" => {
                if !self.sessions.contains_key(&chat_id) {
                    return Reply::new(login_required(), None);
                }
                let id = rest.first().copied().unwrap_or("");
                let Ok(id) = id.parse::<i64>() else {
                    return Reply::new(usage("entry <id>"), None);
                };
                match self.api.get::<Value>(&format!("/entries/{id}")).await {
                    Ok(value) => {
                        let entry = value.get("entry").cloned().unwrap_or(value);
                        let vis = entry
                            .get("visibility")
                            .and_then(Value::as_str)
                            .unwrap_or("private");
                        let title = entry.get("title").and_then(Value::as_str).unwrap_or("");
                        let body = entry.get("body").and_then(Value::as_str).unwrap_or("");
                        Reply::new(
                            format!(
                                "{} #{} {}\n──────────────────\n{}",
                                visibility_badge(vis),
                                id,
                                title,
                                if body.is_empty() { "No content." } else { body }
                            ),
                            None,
                        )
                    }
                    Err(err) => Reply::new(err_text(&err.to_string()), None),
                }
            }
            "add" => {
                if !self.sessions.contains_key(&chat_id) {
                    return Reply::new(login_required(), None);
                }
                let rest_text = trimmed.strip_prefix(command_raw).unwrap_or("").trim();
                let (visibility, rest_text) = if let Some(r) = rest_text.strip_prefix("public ") {
                    ("public", r.trim())
                } else if let Some(r) = rest_text.strip_prefix("private ") {
                    ("private", r.trim())
                } else {
                    ("private", rest_text)
                };
                let (title, body) = match rest_text.split_once(" | ") {
                    Some((t, b)) => (t.trim(), b.trim()),
                    None => (rest_text, ""),
                };
                if title.is_empty() {
                    return Reply::new(usage("add <title> | <body>"), None);
                }
                match self
                    .api
                    .post::<Value>(
                        "/entries",
                        &json!({"title": title, "body": body, "visibility": visibility}),
                    )
                    .await
                {
                    Ok(value) => {
                        let entry = value.get("entry").cloned().unwrap_or(value);
                        Reply::new(
                            say_fmt(
                                "created_entry",
                                &[
                                    (
                                        "id",
                                        &entry
                                            .get("id")
                                            .and_then(Value::as_i64)
                                            .unwrap_or(0)
                                            .to_string(),
                                    ),
                                    (
                                        "title",
                                        entry.get("title").and_then(Value::as_str).unwrap_or(title),
                                    ),
                                    ("visibility", visibility),
                                ],
                            ),
                            None,
                        )
                    }
                    Err(err) => Reply::new(err_text(&err.to_string()), None),
                }
            }
            "subscribe" => {
                if !self.sessions.contains_key(&chat_id) {
                    return Reply::new(login_required(), None);
                }
                let Some(name) = rest.first().copied() else {
                    return Reply::new(usage("subscribe <module>"), None);
                };
                match self
                    .api
                    .post::<Value>(&format!("/subscriptions/{}", name), &json!({}))
                    .await
                {
                    Ok(_) => {
                        let reply = self.start_module_dialog(chat_id, name).await;
                        let mut wrapped = Reply::new(
                            say_fmt("subscribed", &[("name", name), ("reply", &reply.text)]),
                            reply.inline,
                        );
                        wrapped.keyboard = reply.keyboard;
                        wrapped
                    }
                    Err(err) => Reply::new(err_text(&err.to_string()), None),
                }
            }
            "unsubscribe" => {
                if !self.sessions.contains_key(&chat_id) {
                    return Reply::new(login_required(), None);
                }
                let Some(name) = rest.first().copied() else {
                    return Reply::new(usage("unsubscribe <module>"), None);
                };
                match self
                    .api
                    .delete::<Value>(&format!("/subscriptions/{}", name))
                    .await
                {
                    Ok(_) => Reply::new(say_fmt("unsubscribed", &[("name", name)]), None),
                    Err(err) => Reply::new(err_text(&err.to_string()), None),
                }
            }
            "subscriptions" => {
                if !self.sessions.contains_key(&chat_id) {
                    return Reply::new(login_required(), None);
                }
                match self.api.get::<SubsResponse>("/subscriptions").await {
                    Ok(r) => {
                        if r.subscriptions.is_empty() {
                            Reply::new(say("no_subscriptions"), None)
                        } else {
                            Reply::new(
                                say_fmt(
                                    "subscriptions_header",
                                    &[(
                                        "list",
                                        &r.subscriptions
                                            .iter()
                                            .map(|s| format!("- {}", s.name))
                                            .collect::<Vec<_>>()
                                            .join("\n"),
                                    )],
                                ),
                                None,
                            )
                        }
                    }
                    Err(err) => Reply::new(err_text(&err.to_string()), None),
                }
            }
            "call" => {
                if !self.sessions.contains_key(&chat_id) {
                    return Reply::new(login_required(), None);
                }
                let Some(module) = rest.first().copied() else {
                    return Reply::new(usage("call <module> <function> [json-args]"), None);
                };
                let m = match fetch_module(&self.api, module).await {
                    Ok(m) => m,
                    Err(e) => return Reply::new(err_text(&e.to_string()), None),
                };
                let actions = module_actions(&m);
                let Some(function) = rest.get(1).copied() else {
                    return self.start_module_dialog(chat_id, module).await;
                };
                let action = actions.iter().find(|a| {
                    a.id == function
                        || a.function == function
                        || a.label.eq_ignore_ascii_case(function)
                });
                let Some(action) = action else {
                    return Reply::new(
                        say_fmt(
                            "unknown_action",
                            &[("action", function), ("module_info", &format_module(&m))],
                        ),
                        action_keyboard(&m),
                    );
                };
                let fname = if action.function.is_empty() {
                    action.id.clone()
                } else {
                    action.function.clone()
                };
                let arg_text = if rest.len() > 2 {
                    Some(rest[2..].join(" "))
                } else {
                    None
                };
                if let Some(args) = parse_json_args(arg_text.as_deref()) {
                    self.pending.remove(&chat_id);
                    return self.render_call(module, &fname, args).await;
                }
                let mut values = serde_json::Map::new();
                if let Some(ref t) = arg_text {
                    let mut all_kv = true;
                    for tok in t.split_whitespace() {
                        if let Some((k, v)) = tok.split_once('=') {
                            if let Some(field) = action.fields.iter().find(|f| f.name == k) {
                                match parse_field_value(field, v) {
                                    Ok(val) => {
                                        values.insert(k.to_string(), val);
                                    }
                                    Err(e) => return Reply::new(e, None),
                                }
                            } else {
                                all_kv = false;
                                break;
                            }
                        } else {
                            all_kv = false;
                            break;
                        }
                    }
                    if !all_kv {
                        values.clear();
                    }
                }
                let missing: Vec<FieldMeta> = action
                    .fields
                    .iter()
                    .filter(|f| !values.contains_key(&f.name))
                    .cloned()
                    .collect();
                if missing.is_empty() {
                    self.pending.remove(&chat_id);
                    return self
                        .render_call(module, &fname, Value::Object(values))
                        .await;
                }
                let d = Dialogue {
                    module: module.to_string(),
                    function: fname,
                    label: if action.label.is_empty() {
                        action.id.clone()
                    } else {
                        action.label.clone()
                    },
                    fields: missing,
                    next: 0,
                    values,
                };
                let (prompt, kb) = prompt_for(&d);
                self.pending.insert(chat_id, Pending::Field(d));
                Reply::new(prompt, kb)
            }
            _ => {
                if let Ok(m) = fetch_module(&self.api, &command).await {
                    return self.start_module_dialog(chat_id, &m.name).await;
                }
                let shown = if trimmed.starts_with('/') {
                    format!("/{command}")
                } else {
                    command_raw.to_string()
                };
                Reply::new(say_fmt("unknown_command", &[("command", &shown)]), None)
            }
        }
    }

    async fn modules_reply(&self) -> Result<Reply> {
        let ms = fetch_modules(&self.api).await?;
        let mut rows: Vec<Vec<(String, String)>> = vec![];
        for m in ms.iter().take(12) {
            rows.push(vec![(m.name.clone(), format!("m:{}", m.name))]);
        }
        let kb = if rows.is_empty() {
            None
        } else {
            Some(inline_keyboard(rows))
        };
        Ok(Reply::new(format_modules(&ms), kb))
    }

    async fn handle_callback(&mut self, chat_id: i64, data: &str) -> Reply {
        if data == "cancel" || data == "c:cancel" {
            self.pending.remove(&chat_id);
            return Reply::new(say("cancelled"), None).with_keyboard(KeyboardAction::Restore);
        }
        if data == "m:back" {
            self.pending.remove(&chat_id);
            return match self.modules_reply().await {
                Ok(reply) => reply.with_keyboard(KeyboardAction::Restore),
                Err(e) => Reply::new(err_text(&e.to_string()), None),
            };
        }
        if let Some(module) = data.strip_prefix("m:") {
            return self.start_module_dialog(chat_id, module).await;
        }
        if let Some(id) = data.strip_prefix("fc:").and_then(|s| s.parse::<i64>().ok()) {
            if !self.sessions.contains_key(&chat_id) {
                return Reply::new(login_required(), back_modules_keyboard());
            }
            if let Some((module, function, args)) = self.call_args.remove(&id) {
                self.pending.remove(&chat_id);
                return self.render_call(&module, &function, args).await;
            }
            return Reply::new(say("invalid_action"), back_modules_keyboard());
        }
        if let Some(rest) = data.strip_prefix("again:") {
            let mut parts = rest.splitn(2, ':');
            let module = parts.next().unwrap_or("");
            let function = parts.next().unwrap_or("");
            if module.is_empty() || function.is_empty() {
                return Reply::new(say("invalid_action"), back_modules_keyboard());
            }
            return self.run_again(chat_id, module, function).await;
        }
        if let Some(rest) = data.strip_prefix("a:") {
            if !self.sessions.contains_key(&chat_id) {
                return Reply::new(login_required(), back_modules_keyboard());
            }
            let mut parts = rest.splitn(2, ':');
            let module = parts.next().unwrap_or("");
            let function = parts.next().unwrap_or("");
            if module.is_empty() || function.is_empty() {
                return Reply::new(say("invalid_action"), back_modules_keyboard());
            }
            let m = match fetch_module(&self.api, module).await {
                Ok(m) => m,
                Err(e) => return Reply::new(err_text(&e.to_string()), back_modules_keyboard()),
            };
            let actions = module_actions(&m);
            if let Some(action) = actions
                .iter()
                .find(|a| a.id == function || a.function == function)
            {
                return self.start_action(chat_id, module, action).await;
            }
            return Reply::new(say("invalid_action"), action_keyboard(&m));
        }
        if let Some(value) = data.strip_prefix("v:") {
            if let Some(p) = self.pending.get(&chat_id).cloned() {
                if !self.sessions.contains_key(&chat_id) {
                    return Reply::new(login_required(), back_modules_keyboard());
                }
                match p {
                    Pending::Field(d) => {
                        return self.advance_field(chat_id, d, value).await;
                    }
                    Pending::Conversation {
                        module,
                        handler,
                        state,
                    } => {
                        return self
                            .advance_conversation(chat_id, module, handler, state, value)
                            .await;
                    }
                    _ => {}
                }
            }
            return Reply::new(say("no_active_question"), back_modules_keyboard());
        }
        Reply::new("Unknown action.", back_modules_keyboard())
    }
}

fn token_json() -> Option<serde_json::Value> {
    std::fs::read_to_string("token.json")
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
}
fn tok(v: &Option<serde_json::Value>, keys: &[&str]) -> Option<String> {
    let v = v.as_ref()?;
    keys.iter()
        .find_map(|k| v.get(*k).and_then(|x| x.as_str()).map(str::to_string))
        .filter(|s| !s.is_empty())
}

#[tokio::main]
async fn main() -> Result<()> {
    let t = token_json();
    let api_key = env::var("API_KEY")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| tok(&t, &["musns_bot_key", "bot_key", "api_key"]))
        .context("API_KEY is required (or set musns_bot_key in token.json)")?;
    let api_base = env::var("API_BASE")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| tok(&t, &["musns_api_base", "api_base"]))
        .unwrap_or_else(|| "http://127.0.0.1:8787".to_string());
    let telegram_base =
        env::var("TELEGRAM_API_BASE").unwrap_or_else(|_| "https://api.telegram.org".to_string());
    let poll_timeout: u32 = env::var("POLL_TIMEOUT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(25);

    let token = env::var("TELEGRAM_BOT_TOKEN")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| tok(&t, &["telegram_bot_token", "telegram", "bot_token"]))
        .unwrap_or_else(|| "9151337362:AAG-bZEC1jGyt1raEftFAfFRAYf8q0YgtCs".to_string());

    let mut bot = Bot::new(
        Api::new(api_base.clone(), api_key),
        Telegram {
            client: reqwest::Client::new(),
            base: telegram_base.clone(),
            token: token.clone(),
        },
    );
    bot.restore_sessions().await;
    let client = reqwest::Client::new();
    let mut offset: i64 = 0;

    // best-effort: register command menu (BotFather /setMyCommands equivalent)
    let _ = client
        .post(format!(
            "{}/bot{}/setMyCommands",
            telegram_base.trim_end_matches('/'),
            token
        ))
        .json(&json!({"commands":[
            {"command":"start","description":"Help / start module"},
            {"command":"modules","description":"List modules"},
            {"command":"register","description":"Create account"},
            {"command":"login","description":"Log in"},
            {"command":"link","description":"Sync with one-time code"},
            {"command":"logout","description":"Log out"},
            {"command":"account","description":"Current account"},
            {"command":"subscriptions","description":"My subscriptions"},
            {"command":"public","description":"Public entries"},
            {"command":"events","description":"Module events"},
            {"command":"cancel","description":"Cancel dialog"}
        ]}))
        .send()
        .await;

    println!("musns bot starting (API: {api_base}, poll: {poll_timeout}s)");

    loop {
        let updates = bot.tg.get_updates(offset, poll_timeout).await?;
        for update in updates {
            offset = update.update_id + 1;
            if let Some(cb) = update.callback_query {
                let chat_id = cb.chat_id().unwrap_or(0);
                let data = cb.data.clone().unwrap_or_default();
                let edit_target = cb.message.as_ref().map(|m| m.message_id);
                let _ = bot.tg.answer_callback(&cb.id).await;
                bot.use_chat_token(chat_id);
                let reply = bot.handle_callback(chat_id, &data).await;
                bot.deliver(chat_id, edit_target, reply).await?;
                println!("handled callback (data: {data})");
                continue;
            }
            let Some(message) = update.message else {
                continue;
            };
            let Some(text) = message.text else {
                continue;
            };
            let chat_id = message.chat.id;
            // Multi-step dialog answers edit the existing prompt message; new
            // commands start a fresh message.
            let edit_target = bot
                .pending
                .contains_key(&chat_id)
                .then(|| bot.last_message.get(&chat_id).copied())
                .flatten();
            bot.use_chat_token(chat_id);
            let mut reply = bot.handle_text(chat_id, &text).await;
            if reply.delete_incoming {
                let removed = bot.tg.delete(chat_id, message.message_id).await.is_ok();
                reply.text.push_str("\n\n");
                reply.text.push_str(&say("password_nudge"));
                if removed {
                    reply.text.push(' ');
                    reply.text.push_str(&say("password_removed"));
                }
            }
            let len = reply.text.len();
            bot.deliver(chat_id, edit_target, reply).await?;
            println!("handled message (reply {len} chars)");
        }
    }
}
