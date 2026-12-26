//! Module and variable subscription endpoints.

use super::*;
use crate::auth::authenticate;
use super::accounts::principal_json;
use crate::modules::{self, ModuleRow};
use crate::state::AppState;
use crate::error::AppError;
use axum::{
    extract::{Path, State},
    http::HeaderMap,
    Json,
};
use serde_json::{json, Value};


fn subscription_owner(key: &Key) -> Option<i64> {
    key.user_id
}
fn insert_subscription(
    conn: &rusqlite::Connection,
    key: &Key,
    module_id: i64,
) -> Result<usize, AppError> {
    if let Some(user_id) = subscription_owner(key) {
        Ok(conn.execute(
            "INSERT OR IGNORE INTO user_subscriptions (user_id, module_id, created_at) VALUES (?1, ?2, ?3)",
            rusqlite::params![user_id, module_id, crate::db::now()],
        )?)
    } else {
        Ok(conn.execute(
            "INSERT OR IGNORE INTO subscriptions (key_id, module_id, created_at) VALUES (?1, ?2, ?3)",
            rusqlite::params![key.id, module_id, crate::db::now()],
        )?)
    }
}
fn delete_subscription(
    conn: &rusqlite::Connection,
    key: &Key,
    module_id: i64,
) -> Result<usize, AppError> {
    if let Some(user_id) = subscription_owner(key) {
        Ok(conn.execute(
            "DELETE FROM user_subscriptions WHERE user_id = ?1 AND module_id = ?2",
            rusqlite::params![user_id, module_id],
        )?)
    } else {
        Ok(conn.execute(
            "DELETE FROM subscriptions WHERE key_id = ?1 AND module_id = ?2",
            rusqlite::params![key.id, module_id],
        )?)
    }
}
pub async fn get_me(
    State(app): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    let key = authenticate(&app.pool, &headers)?;
    let mut value = principal_json(&key, None);
    value["ok"] = serde_json::json!(true);
    Ok(Json(value))
}
pub async fn list_subscriptions(
    State(app): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    let key = authenticate(&app.pool, &headers)?;
    let conn = app.pool.get()?;
    let (table, owner, column) = match key.user_id {
        Some(user_id) => ("user_subscriptions", user_id, "user_id"),
        None => ("subscriptions", key.id, "key_id"),
    };
    let admin = key.has("admin");
    let mut statement = conn.prepare(&format!(
        "SELECT m.id, m.name, m.kind, m.source, m.manifest, m.entrypoint, m.api_key, m.enabled, m.puppet, m.developer, m.created_at
         FROM {table} s JOIN modules m ON m.id = s.module_id
         WHERE s.{column} = ?1 ORDER BY m.name"
    ))?;
    let rows = statement
        .query_map(params![owner], modules::row_to_module)?
        .collect::<Result<Vec<ModuleRow>, _>>()?;
    let modules: Result<Vec<_>, AppError> = rows
        .iter()
        .filter(|row| admin || !modules::is_hidden(row))
        .map(modules::module_info)
        .collect();
    Ok(Json(json!({"ok": true, "subscriptions": modules?})))
}
pub async fn add_subscription(
    State(app): State<AppState>,
    headers: HeaderMap,
    Path(target): Path<String>,
) -> Result<(StatusCode, Json<Value>), AppError> {
    let key = authenticate(&app.pool, &headers)?;
    let conn = app.pool.get()?;
    let row = modules::resolve_module(&conn, &target)?;
    if modules::is_hidden(&row) {
        if !key.has("admin") {
            return Err(AppError::not_found("module not found"));
        }
        return Err(AppError::bad_request(
            "only user-visible input modules can be subscribed to",
        ));
    }
    if !modules::is_executable_input(&row) {
        return Err(AppError::bad_request(
            "only input modules can be subscribed to",
        ));
    }
    let info = modules::module_info(&row)?;
    insert_subscription(&conn, &key, row.id)?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"ok": true, "module": info})),
    ))
}
pub async fn remove_subscription(
    State(app): State<AppState>,
    headers: HeaderMap,
    Path(target): Path<String>,
) -> Result<Json<Value>, AppError> {
    let key = authenticate(&app.pool, &headers)?;
    let conn = app.pool.get()?;
    let row = modules::resolve_module(&conn, &target)?;
    let info = modules::module_info(&row)?;
    let affected = delete_subscription(&conn, &key, row.id)?;
    Ok(Json(
        json!({"ok": true, "removed": affected > 0, "module": info}),
    ))
}
