//! Telegram polling bot for muSnuS.
//!
//! Talks only to the server HTTP API and Telegram Bot API. Commands/UI are
//! driven by module manifests (functions/params/ui). Supports Telegram inline
//! keyboard buttons for options/actions.

mod bot;
mod dialogue;
mod format;
mod keyboards;
mod personality;
mod render;
mod server_api;
mod telegram;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::env;

pub use bot::*;
pub use dialogue::*;
pub use format::*;
pub use keyboards::*;
pub use personality::*;
pub use render::*;
pub use server_api::*;
pub use telegram::*;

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
