//! Telegram login, registration, and one-time link codes.

use super::*;
use crate::*;
use crate::keyboards::Reply;
use crate::server_api::Api;


pub struct AuthSpec {
    pub(crate) endpoint: &'static str,
    pub(crate) usage: &'static str,
    pub(crate) ok_key: &'static str,
    pub(crate) no_token_key: &'static str,
    pub(crate) fail_key: &'static str,
}

impl Bot {
    pub(crate) async fn redeem_link(&mut self, chat_id: i64, code: &str) -> Reply {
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
    pub(crate) async fn auth_command(&mut self, chat_id: i64, rest: &[&str], spec: AuthSpec) -> Reply {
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
}
