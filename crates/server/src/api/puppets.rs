//! Manifest-only puppets and their external JSON state.

use crate::auth::authenticate;
use crate::modules::{self};
use crate::state::AppState;
use crate::error::AppError;
use axum::{
    extract::{Path, State},
    http::HeaderMap,
    Json,
};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{json, Value};


#[derive(Deserialize)]
pub struct PuppetMoveInput {
    #[serde(default)]
    to: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
}
pub async fn get_puppet(
    State(app): State<AppState>,
    headers: HeaderMap,
    Path(target): Path<String>,
) -> Result<Json<Value>, AppError> {
    let _key = authenticate(&app.pool, &headers)?;
    let conn = app.pool.get()?;
    let row = modules::resolve_module(&conn, &target)?;
    if row.puppet == 0 {
        return Err(AppError::bad_request("module is not a puppet"));
    }
    let info = modules::module_info(&row)?;
    let data: Option<String> = conn
        .query_row(
            "SELECT data FROM puppet_states WHERE module_id = ?1",
            params![row.id],
            |row| row.get(0),
        )
        .ok();
    let state = data
        .as_deref()
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_else(|| json!({}));
    let mut payload = json!({"ok": true, "module": info, "state": state});
    payload["puppet"] = payload["module"].clone();
    Ok(Json(payload))
}
pub async fn update_puppet(
    State(app): State<AppState>,
    headers: HeaderMap,
    Path(target): Path<String>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let _key = authenticate(&app.pool, &headers)?;
    let conn = app.pool.get()?;
    let row = modules::resolve_module(&conn, &target)?;
    if row.puppet == 0 {
        return Err(AppError::bad_request("module is not a puppet"));
    }
    let state = extract_puppet_state(&payload);
    let timestamp = crate::db::now();
    conn.execute(
        "INSERT INTO puppet_states (module_id, data, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(module_id) DO UPDATE SET data = excluded.data, updated_at = excluded.updated_at",
        params![row.id, state.to_string(), timestamp],
    )?;
    let info = modules::module_info(&row)?;
    Ok(Json(
        json!({"ok": true, "module": info, "state": state, "updated_at": timestamp}),
    ))
}
pub async fn list_puppets(
    State(app): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    let _key = authenticate(&app.pool, &headers)?;
    let conn = app.pool.get()?;
    let mut statement = conn.prepare("SELECT id FROM modules WHERE puppet = 1 ORDER BY name")?;
    let ids = statement
        .query_map([], |row| row.get::<_, i64>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    let mut puppets = Vec::new();
    for id in ids {
        let row = modules::get_module_by_id(&conn, id)?;
        if row.puppet == 0 {
            continue;
        }
        let info = modules::module_info(&row)?;
        let data: Option<String> = conn
            .query_row(
                "SELECT data FROM puppet_states WHERE module_id = ?1",
                params![id],
                |row| row.get(0),
            )
            .ok();
        let state = data
            .as_deref()
            .and_then(|text| serde_json::from_str(text).ok())
            .unwrap_or_else(|| json!({}));
        puppets.push(json!({"module": info, "state": state}));
    }
    Ok(Json(json!({"ok": true, "puppets": puppets})))
}
pub async fn move_puppet(
    State(app): State<AppState>,
    headers: HeaderMap,
    Path(target): Path<String>,
    Json(payload): Json<PuppetMoveInput>,
) -> Result<Json<Value>, AppError> {
    let _key = authenticate(&app.pool, &headers)?;
    let conn = app.pool.get()?;
    let row = modules::resolve_module(&conn, &target)?;
    if row.puppet == 0 {
        return Err(AppError::bad_request("module is not a puppet"));
    }
    let timestamp = crate::db::now();
    let mut state = serde_json::from_str::<Value>(
        &conn
            .query_row(
                "SELECT data FROM puppet_states WHERE module_id = ?1",
                params![row.id],
                |row| row.get::<_, String>(0),
            )
            .ok()
            .unwrap_or_else(|| "{}".to_string()),
    )
    .unwrap_or_else(|_| json!({}));
    if let Some(to) = payload.to.as_deref() {
        if to != "public" && to != "personalized" {
            return Err(AppError::bad_request(
                "puppet move target must be public or personalized",
            ));
        }
        state["feed"] = json!(to);
    }
    conn.execute(
        "INSERT INTO puppet_states (module_id, data, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(module_id) DO UPDATE SET data = excluded.data, updated_at = excluded.updated_at",
        params![row.id, state.to_string(), timestamp],
    )?;

    let title = payload
        .title
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| format!("Puppet moved: {}", row.name));
    let body = payload.body.clone().unwrap_or_else(|| state.to_string());
    conn.execute(
        "INSERT INTO feed_entries (module_id, title, body, published_at) VALUES (?1, ?2, ?3, ?4)",
        params![row.id, title, body, timestamp],
    )?;
    let info = modules::module_info(&row)?;
    Ok(Json(json!({
        "ok": true,
        "module": info,
        "state": state,
        "published_at": timestamp,
    })))
}
fn extract_puppet_state(payload: &Value) -> Value {
    if let Some(object) = payload.as_object() {
        if object.contains_key("state") {
            return object.get("state").cloned().unwrap_or_else(|| json!({}));
        }
        if object.contains_key("data") {
            return object.get("data").cloned().unwrap_or_else(|| json!({}));
        }
    }
    payload.clone()
}
pub(crate) fn upsert_latest_feed_entry(
    conn: &rusqlite::Connection,
    module_id: i64,
    title: &str,
    body: &str,
    format: &str,
    timestamp: i64,
) -> Result<i64, AppError> {
    let latest: Option<i64> = conn
        .query_row(
            "SELECT id FROM feed_entries WHERE module_id = ?1
             ORDER BY published_at DESC, id DESC LIMIT 1",
            params![module_id],
            |row| row.get(0),
        )
        .ok();
    if let Some(id) = latest {
        conn.execute(
            "UPDATE feed_entries SET title = ?1, body = ?2, format = ?3, published_at = ?4 WHERE id = ?5",
            params![title, body, format, timestamp, id],
        )?;
        Ok(id)
    } else {
        conn.execute(
            "INSERT INTO feed_entries (module_id, title, body, format, published_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![module_id, title, body, format, timestamp],
        )?;
        Ok(conn.last_insert_rowid())
    }
}
