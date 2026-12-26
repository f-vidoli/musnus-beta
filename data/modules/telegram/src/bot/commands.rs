//! Text commands, module dialogs, and action dispatch.

use super::*;
use crate::*;
use crate::keyboards::Reply;


/// Open a module's dialog (conversation or action pick) and set its pending
    /// state. Keyboard changes ride on the returned `Reply`.
    impl Bot {
    pub(crate) async fn start_module_dialog(&mut self, chat_id: i64, name: &str) -> Reply {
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
    pub(crate) async fn start_action(&mut self, chat_id: i64, module: &str, action: &ActionMeta) -> Reply {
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
    pub(crate) async fn run_again(&mut self, chat_id: i64, module: &str, function: &str) -> Reply {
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

impl Bot {
    pub(crate) async fn handle_text(&mut self, chat_id: i64, text: &str) -> Reply {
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
                        let mut action = actions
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
                        if action.is_none() {
                            // "module function" typed without a slash inside a
                            // pick dialog: resolve it and run that action.
                            if let Some((mod_name, func)) = trimmed.split_once(' ') {
                                if let Ok(m2) = fetch_module(&self.api, mod_name.trim()).await {
                                    let actions2 = module_actions(&m2);
                                    if let Some(a2) = actions2.iter().find(|a| {
                                        a.id == func
                                            || a.function == func
                                            || a.label.eq_ignore_ascii_case(func)
                                    }) {
                                        return self.start_action(chat_id, &m2.name, a2).await;
                                    }
                                }
                            }
                        }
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
                    let handler = if m.ui.handler.is_empty() { "chat".to_string() } else { m.ui.handler.clone() };
                    if m.ui.mode == "conversation" && rest.first().map(|s| *s == handler).unwrap_or(false) {
                        let text = rest.get(1).copied().unwrap_or("");
                        return self.render_conversation(chat_id, &m.name, &handler, text, json!({})).await;
                    }
                    if let Some(action_name) = rest.first() {
                        let actions = module_actions(&m);
                        if let Some(action) = actions.iter().find(|a| {
                            a.id == *action_name
                                || a.function == *action_name
                                || a.label.eq_ignore_ascii_case(action_name)
                        }) {
                            let fname = if action.function.is_empty() { action.id.clone() } else { action.function.clone() };
                            if action.fields.is_empty() {
                                self.pending.remove(&chat_id);
                                return self.render_call(&m.name, &fname, Value::Object(serde_json::Map::new())).await;
                            }
                            let d = Dialogue {
                                module: m.name.clone(),
                                function: fname,
                                label: action.label_or_id().to_string(),
                                fields: action.fields.clone(),
                                next: 0,
                                values: serde_json::Map::new(),
                            };
                            let (prompt, kb) = prompt_for(&d);
                            self.pending.insert(chat_id, Pending::Field(d));
                            return Reply::new(prompt, kb);
                        }
                    }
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

    pub(crate) async fn modules_reply(&self) -> Result<Reply> {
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
}
