//! Inline-button callbacks and dialog continuation.

use super::*;
use crate::*;
use crate::keyboards::Reply;


impl Bot {
    pub(crate) async fn advance_field(&mut self, chat_id: i64, mut d: Dialogue, input: &str) -> Reply {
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
    pub(crate) async fn advance_conversation(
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
    pub(crate) async fn render_call(&mut self, module: &str, function: &str, args: Value) -> Reply {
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
    pub(crate) async fn render_conversation(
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
    pub(crate) async fn handle_callback(&mut self, chat_id: i64, data: &str) -> Reply {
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
