//! Account, session, and login endpoints.

use super::*;
use crate::state::AppState;
use crate::auth::{
    authenticate, create_session, create_user as create_user_account,
    login as login_user, logout as logout_session, Key, SESSION_COOKIE,
};
use crate::error::AppError;
use axum::{
    extract::{State, Json},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{json, Value};


pub(crate) fn principal_json(key: &Key, token: Option<&str>) -> serde_json::Value {
    let mut value = serde_json::json!({
        "ok": true,
        "label": key.label,
        "scopes": key.scopes,
    });
    if let Some(user_id) = key.user_id {
        value["user_id"] = serde_json::json!(user_id);
        value["username"] = serde_json::json!(key.label);
    }
    if let Some(token) = token {
        value["token"] = serde_json::json!(token);
        value["session"] = serde_json::json!(token);
    }
    value
}
fn session_cookie(token: &str) -> String {
    format!(
        "{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}",
        30 * 24 * 60 * 60
    )
}
fn expired_cookie() -> String {
    format!("{SESSION_COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0")
}
fn json_with_cookie(value: Value, cookie: String) -> Response {
    (StatusCode::OK, [(header::SET_COOKIE, cookie)], Json(value)).into_response()
}
#[derive(Deserialize)]
pub struct Credentials {
    username: String,
    password: String,
}
#[derive(Deserialize)]
pub struct LinkCodeRequest {
    code: String,
}
#[derive(Deserialize)]
pub struct RegisterRequest {
    username: String,
    password: String,
    scopes: Option<String>,
}
#[derive(Deserialize)]
pub struct CreateUserRequest {
    username: String,
    password: String,
    scopes: Option<String>,
}
/// Public health check.
pub async fn health() -> Json<Value> {
    Json(json!({ "ok": true, "service": "musns-server" }))
}

/// Public bootstrap hint for the sign-up page: whether this database has any
/// users yet. It exposes only a boolean, never account data.
pub async fn bootstrap(State(app): State<AppState>) -> Result<Json<Value>, AppError> {
    let conn = app.pool.get()?;
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM users", [], |row| row.get(0))?;
    let bot_username = if app.bot_username.is_empty() {
        Value::Null
    } else {
        json!(app.bot_username)
    };
    Ok(Json(json!({
        "ok": true,
        "first_run": count == 0,
        "bot_username": bot_username,
    })))
}

pub async fn login_handler(
    State(app): State<AppState>,
    Json(payload): Json<Credentials>,
) -> Result<Response, AppError> {
    let (key, token) = login_user(&app.pool, &payload.username, &payload.password)?;
    Ok(json_with_cookie(
        principal_json(&key, Some(&token)),
        session_cookie(&token),
    ))
}
pub async fn register(
    State(app): State<AppState>,
    _headers: HeaderMap,
    Json(payload): Json<RegisterRequest>,
) -> Result<Response, AppError> {
    let conn = app.pool.get()?;
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM users", [], |row| row.get(0))?;
    // Account creation is public. The first account is the bootstrap admin;
    // every later account gets the standard user scopes and cannot request
    // admin/elevated scopes through this endpoint.
    let scopes = if count == 0 {
        let requested = payload
            .scopes
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("read:public,read:private,write:entries,call:modules");
        if requested.split(',').any(|scope| scope.trim() == "admin") {
            requested.to_string()
        } else {
            format!("{requested},admin")
        }
    } else {
        "read:public,read:private,write:entries,call:modules".to_string()
    };
    let key = create_user_account(&app.pool, &payload.username, &payload.password, &scopes)?;
    let token = create_session(&app.pool, key.id)?;
    Ok(json_with_cookie(
        principal_json(&key, Some(&token)),
        session_cookie(&token),
    ))
}
pub async fn create_user_handler(
    State(app): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<CreateUserRequest>,
) -> Result<Json<Value>, AppError> {
    let admin = authenticate(&app.pool, &headers)?;
    require(&admin, "admin")?;
    let key = create_user_account(
        &app.pool,
        &payload.username,
        &payload.password,
        payload.scopes.as_deref().unwrap_or(""),
    )?;
    Ok(Json(principal_json(&key, None)))
}
pub async fn list_users(
    State(app): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    let admin = authenticate(&app.pool, &headers)?;
    require(&admin, "admin")?;
    let conn = app.pool.get()?;
    let mut statement =
        conn.prepare("SELECT id, username, scopes, created_at FROM users ORDER BY username")?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let users: Vec<Value> = rows
        .into_iter()
        .map(|(id, username, scopes, created_at)| {
            json!({
                "id": id,
                "username": username,
                "scopes": scopes.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect::<Vec<_>>(),
                "created_at": created_at,
            })
        })
        .collect();
    Ok(Json(json!({ "ok": true, "users": users })))
}
pub async fn logout_handler(
    State(app): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let key = authenticate(&app.pool, &headers)?;
    if key.is_user() {
        let token = crate::auth::token_from_headers(&headers)
            .ok_or_else(|| AppError::forbidden("missing session token"))?;
        logout_session(&app.pool, &token)?;
    }
    Ok(json_with_cookie(json!({"ok": true}), expired_cookie()))
}
pub async fn create_link_code_handler(
    State(app): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    let key = authenticate(&app.pool, &headers)?;
    let Some(user_id) = key.user_id else {
        return Err(AppError::forbidden(
            "sign in with a user account to generate a Telegram sync code",
        ));
    };
    let (code, expires_at) = crate::auth::create_link_code(&app.pool, user_id)?;
    Ok(Json(json!({
        "ok": true,
        "code": code,
        "expires_at": expires_at,
        "expires_in": crate::auth::LINK_CODE_TTL_SECS,
    })))
}
pub async fn redeem_link_code_handler(
    State(app): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<LinkCodeRequest>,
) -> Result<Json<Value>, AppError> {
    let caller = authenticate(&app.pool, &headers)?;
    if !caller.has("bot:token") && !caller.has("admin") {
        return Err(AppError::forbidden("missing bot:token scope"));
    }
    let (key, token) = crate::auth::redeem_link_code(&app.pool, &payload.code)?;
    Ok(Json(principal_json(&key, Some(&token))))
}
