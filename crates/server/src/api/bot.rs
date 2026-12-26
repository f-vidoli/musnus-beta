//! Telegram bot token and chat-link endpoints.

use super::*;
use crate::state::AppState;
use crate::auth::authenticate;
use super::accounts::principal_json;
use super::require_bot_token;
use crate::error::AppError;
use axum::{
    extract::{State, Json},
};
use serde::Deserialize;
use serde_json::{json, Value};


#[derive(Deserialize)]
pub struct BotLinkRequest {
    chat_id: i64,
    code: String,
}
#[derive(Deserialize)]
pub struct BotSessionRequest {
    chat_id: i64,
    token: String,
}
#[derive(Deserialize)]
pub struct BotLogoutRequest {
    chat_id: i64,
    token: String,
}
pub async fn bot_link(
    State(app): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<BotLinkRequest>,
) -> Result<Json<Value>, AppError> {
    let caller = authenticate(&app.pool, &headers)?;
    require_bot_token(&caller)?;
    let (key, token) = crate::auth::redeem_link_code(&app.pool, &payload.code)?;
    let user_id = key
        .user_id
        .ok_or_else(|| AppError::forbidden("link code did not resolve to a user account"))?;
    crate::auth::persist_telegram_chat(&app.pool, payload.chat_id, user_id)?;
    Ok(Json(principal_json(&key, Some(&token))))
}
pub async fn bot_remember_session(
    State(app): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<BotSessionRequest>,
) -> Result<Json<Value>, AppError> {
    let caller = authenticate(&app.pool, &headers)?;
    require_bot_token(&caller)?;
    let key = crate::auth::authenticate_token(&app.pool, &payload.token)?;
    let user_id = key
        .user_id
        .ok_or_else(|| AppError::bad_request("only user sessions can be linked to Telegram"))?;
    crate::auth::persist_telegram_chat(&app.pool, payload.chat_id, user_id)?;
    Ok(Json(json!({
        "ok": true,
        "chat_id": payload.chat_id,
        "user_id": user_id,
        "username": key.label,
    })))
}
pub async fn bot_logout(
    State(app): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<BotLogoutRequest>,
) -> Result<Json<Value>, AppError> {
    let caller = authenticate(&app.pool, &headers)?;
    require_bot_token(&caller)?;
    let removed = crate::auth::remove_telegram_chat(&app.pool, payload.chat_id)?;
    let _ = crate::auth::logout(&app.pool, &payload.token);
    Ok(Json(json!({ "ok": true, "removed": removed })))
}
pub async fn bot_sessions(
    State(app): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    let caller = authenticate(&app.pool, &headers)?;
    require_bot_token(&caller)?;
    let links = crate::auth::linked_telegram_chats(&app.pool)?;
    let mut sessions = Vec::with_capacity(links.len());
    for (chat_id, user_id, username) in links {
        match crate::auth::create_session(&app.pool, user_id) {
            Ok(token) => sessions.push(json!({
                "chat_id": chat_id,
                "user_id": user_id,
                "username": username,
                "token": token,
            })),
            Err(err) => eprintln!("warning: could not restore Telegram chat {chat_id}: {err}"),
        }
    }
    Ok(Json(json!({ "ok": true, "sessions": sessions })))
}
pub async fn bot_token(
    State(app): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    let key = authenticate(&app.pool, &headers)?;
    require_bot_token(&key)?;
    if app.bot_token.is_empty() {
        return Err(AppError::service_unavailable(
            "Telegram bot token is not configured",
        ));
    }
    Ok(Json(json!({ "ok": true, "token": app.bot_token })))
}
