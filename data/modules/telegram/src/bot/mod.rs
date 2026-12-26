//! Bot state and the messaging loop helpers.

mod auth;
mod calls;
mod callbacks;
mod commands;

pub use self::auth::*;
pub use self::calls::*;
pub use self::callbacks::*;
pub use self::commands::*;

pub use crate::dialogue::*;
pub use crate::format::*;
pub use crate::keyboards::*;
pub use crate::personality::*;
pub use crate::render::*;
pub use crate::server_api::*;
pub use crate::telegram::*;

use anyhow::Result;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;

use crate::dialogue::{Dialogue, Pending};
use crate::keyboards::{ActiveKeyboard, Reply};
use crate::render::TelegramRender;
use crate::server_api::Api;
use crate::telegram::Telegram;


pub struct Bot {
    pub(crate) api: Api,
    pub(crate) tg: Telegram,
    pub(crate) sessions: HashMap<i64, String>,
    pub(crate) pending: HashMap<i64, Pending>,
    /// Last bot message in each chat, used to edit dialog steps in place.
    pub(crate) last_message: HashMap<i64, i64>,
    /// Per-chat custom buttons under the typing bar, set by module outputs.
    pub(crate) keyboards: HashMap<i64, ActiveKeyboard>,
    /// Pending function calls referenced by short `fc:<id>` inline buttons.
    pub(crate) call_args: HashMap<i64, (String, String, Value)>,
    pub(crate) next_call_id: i64,
}
impl Bot {
    pub(crate) fn new(api: Api, tg: Telegram) -> Self {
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
    pub(crate) async fn restore_sessions(&mut self) {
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
    pub(crate) fn use_chat_token(&mut self, chat_id: i64) {
        self.api.token = self
            .sessions
            .get(&chat_id)
            .cloned()
            .unwrap_or_else(|| self.api.bot_key.clone());
    }
    /// Persist a chat → account link and switch this chat to the user's token.
    pub(crate) async fn remember_session(&mut self, chat_id: i64, token: String) {
        let _ = self
            .api
            .as_bot()
            .post::<Value>("/bot/session", &json!({"chat_id": chat_id, "token": token}))
            .await;
        self.sessions.insert(chat_id, token.clone());
        self.api.token = token;
    }
    /// Remove the chat link and revoke the session token server-side.
    pub(crate) async fn forget_session(&mut self, chat_id: i64) {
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
    pub(crate) fn set_reply_keyboard(&mut self, chat_id: i64, rows: Value, tied_to_conversation: bool) {
        self.keyboards.insert(
            chat_id,
            ActiveKeyboard {
                rows,
                tied_to_conversation,
            },
        );
    }
    /// Restore the default persistent Reply Keyboard for one chat.
    pub(crate) fn restore_reply_keyboard(&mut self, chat_id: i64) {
        self.keyboards.remove(&chat_id);
    }
    /// Combined inline + active reply keyboard markup for `sendMessage`.
    pub(crate) fn send_markup(&self, chat_id: i64, inline: Option<Value>) -> Value {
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
    pub(crate) async fn deliver(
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
impl Bot {
    /// Turn function descriptors from a module output into inline buttons,
    /// storing non-empty argument bundles under short `fc:<id>` callbacks.
    pub(crate) fn prepare_functions(&mut self, module: &str, render: &mut TelegramRender) {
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
