//! Named variables and their module subscriptions.

use super::*;
use crate::auth::authenticate;
use crate::modules::{self};
use crate::state::AppState;
use crate::error::AppError;
use axum::{
    extract::{Path, State},
    http::HeaderMap,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};


#[derive(Deserialize)]
pub struct VariableInput {
    pub name: String,
    pub value: String,
}
#[derive(Deserialize)]
pub struct VariableSubscriptionInput {
    pub module: String,
    pub function: String,
}
fn require_variable_scope(key: &Key, write: bool) -> Result<(), AppError> {
    let scope = if write {
        "write:variables"
    } else {
        "read:variables"
    };
    if key.has("admin") || key.has(scope) {
        Ok(())
    } else {
        Err(AppError::forbidden(format!(
            "API key '{}' lacks the required scope '{scope}'",
            key.label
        )))
    }
}
fn trigger_variable_subscriptions(app: &AppState, name: &str, value: &str) -> Vec<Value> {
    let conn = match app.pool.get() {
        Ok(conn) => conn,
        Err(err) => return vec![serde_json::json!({"ok": false, "error": err.to_string()})],
    };
    let rows = match conn.prepare(
        "SELECT m.name, vs.function_name
         FROM variable_subscriptions vs
         JOIN modules m ON m.id = vs.module_id
         WHERE vs.variable_id = (SELECT id FROM variables WHERE name = ?1)
           AND m.enabled = 1 AND m.kind = 'input' AND m.puppet = 0
         ORDER BY m.name, vs.function_name",
    ) {
        Ok(mut statement) => match statement.query_map(params![name], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        }) {
            Ok(rows) => rows.collect::<Result<Vec<_>, _>>().unwrap_or_default(),
            Err(_) => return Vec::new(),
        },
        Err(_) => return Vec::new(),
    };
    drop(conn);

    let mut triggers = Vec::new();
    for (module, function) in rows {
        match modules::invoke(
            app,
            &module,
            &function,
            json!({"variable": name, "value": value, "event": "change"}),
        ) {
            Ok(_) => triggers.push(json!({"module": module, "function": function, "ok": true})),
            Err(err) => triggers.push(json!({
                "module": module,
                "function": function,
                "ok": false,
                "error": err.to_string(),
            })),
        }
    }
    triggers
}
pub async fn list_variables(
    State(app): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    let key = authenticate(&app.pool, &headers)?;
    require_variable_scope(&key, false)?;
    let conn = app.pool.get()?;
    let mut statement =
        conn.prepare("SELECT name, value, updated_by, updated_at FROM variables ORDER BY name")?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let variables: Vec<Value> = rows
        .into_iter()
        .map(|(name, value, updated_by, updated_at)| {
            json!({"name": name, "value": value, "updated_by": updated_by, "updated_at": updated_at})
        })
        .collect();
    Ok(Json(json!({"ok": true, "variables": variables})))
}
pub async fn create_variable(
    State(app): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<VariableInput>,
) -> Result<Json<Value>, AppError> {
    let key = authenticate(&app.pool, &headers)?;
    require_variable_scope(&key, true)?;
    let name = input.name.trim();
    if name.is_empty() || name.len() > 128 || name.chars().any(|ch| ch.is_control()) {
        return Err(AppError::bad_request(
            "variable name must be 1-128 characters and contain no control characters",
        ));
    }

    let conn = app.pool.get()?;
    let existing: Option<String> = conn
        .query_row(
            "SELECT value FROM variables WHERE name = ?1",
            params![name],
            |row| row.get(0),
        )
        .ok();
    if existing.as_deref() == Some(input.value.as_str()) {
        return Ok(Json(json!({
            "ok": true,
            "variable": {"name": name, "value": input.value, "updated_by": key.label, "updated_at": crate::db::now()},
            "changed": false,
            "triggers": [],
        })));
    }

    conn.execute(
        "INSERT INTO variables (name, value, updated_by, updated_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(name) DO UPDATE SET
             value = excluded.value,
             updated_by = excluded.updated_by,
             updated_at = excluded.updated_at",
        params![name, input.value, key.label, crate::db::now()],
    )?;

    let (updated_by, updated_at): (String, i64) = conn.query_row(
        "SELECT updated_by, updated_at FROM variables WHERE name = ?1",
        params![name],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    // Release the pooled connection and move blocking module invocations off
    // the Tokio worker threads before triggering subscribers.
    drop(conn);
    let app_for_triggers = app.clone();
    let name_owned = name.to_string();
    let value_owned = input.value.clone();
    let triggers = tokio::task::spawn_blocking(move || {
        trigger_variable_subscriptions(&app_for_triggers, &name_owned, &value_owned)
    })
    .await
    .map_err(|err| AppError::internal(format!("variable trigger task failed: {err}")))?;
    Ok(Json(json!({
        "ok": true,
        "variable": {"name": name, "value": input.value, "updated_by": updated_by, "updated_at": updated_at},
        "changed": true,
        "triggers": triggers,
    })))
}
pub async fn get_variable(
    State(app): State<AppState>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Result<Json<Value>, AppError> {
    let key = authenticate(&app.pool, &headers)?;
    require_variable_scope(&key, false)?;
    let conn = app.pool.get()?;
    let row = conn
        .query_row(
            "SELECT name, value, updated_by, updated_at FROM variables WHERE name = ?1",
            params![name.trim()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            },
        )
        .map_err(|_| AppError::not_found("variable not found"))?;
    Ok(Json(json!({
        "ok": true,
        "variable": {
            "name": row.0,
            "value": row.1,
            "updated_by": row.2,
            "updated_at": row.3,
        }
    })))
}
pub async fn list_variable_subscriptions(
    State(app): State<AppState>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Result<Json<Value>, AppError> {
    let key = authenticate(&app.pool, &headers)?;
    require_variable_scope(&key, false)?;
    let conn = app.pool.get()?;
    let mut statement = conn.prepare(
        "SELECT m.name, vs.function_name, vs.created_at
         FROM variable_subscriptions vs
         JOIN modules m ON m.id = vs.module_id
         WHERE vs.variable_id = (SELECT id FROM variables WHERE name = ?1)
         ORDER BY m.name, vs.function_name",
    )?;
    let rows = statement
        .query_map(params![name.trim()], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let subscriptions: Vec<Value> = rows
        .into_iter()
        .map(|(module, function, created_at)| json!({"module": module, "function": function, "created_at": created_at}))
        .collect();
    Ok(Json(json!({"ok": true, "subscriptions": subscriptions})))
}
pub async fn add_variable_subscription(
    State(app): State<AppState>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(input): Json<VariableSubscriptionInput>,
) -> Result<Json<Value>, AppError> {
    let key = authenticate(&app.pool, &headers)?;
    require_variable_scope(&key, true)?;
    let conn = app.pool.get()?;
    let variable_id: i64 = conn
        .query_row(
            "SELECT id FROM variables WHERE name = ?1",
            params![name.trim()],
            |row| row.get(0),
        )
        .map_err(|_| AppError::not_found("variable not found"))?;
    let row = modules::resolve_module(&conn, &input.module)?;
    if !modules::is_executable_input(&row) {
        return Err(AppError::bad_request(
            "only input modules can subscribe to variables",
        ));
    }
    if row.enabled == 0 {
        return Err(AppError::bad_request("cannot subscribe a disabled module"));
    }
    let info = modules::module_info(&row)?;
    if !info
        .functions
        .iter()
        .any(|function| function.name == input.function)
    {
        return Err(AppError::bad_request(format!(
            "module '{}' does not expose function '{}'",
            info.name, input.function
        )));
    }
    if key.user_id.is_none() && key.label == format!("module:{}", info.name) {
        return Err(AppError::forbidden(
            "a module cannot subscribe to its own variable changes",
        ));
    }

    let affected = conn.execute(
        "INSERT OR IGNORE INTO variable_subscriptions (variable_id, module_id, function_name, created_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![variable_id, row.id, input.function.trim(), crate::db::now()],
    )?;
    Ok(Json(json!({
        "ok": true,
        "created": affected > 0,
        "variable": name.trim(),
        "module": info.name,
        "function": input.function.trim(),
    })))
}
pub async fn remove_variable_subscription(
    State(app): State<AppState>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(input): Json<VariableSubscriptionInput>,
) -> Result<Json<Value>, AppError> {
    let key = authenticate(&app.pool, &headers)?;
    require_variable_scope(&key, true)?;
    let conn = app.pool.get()?;
    let variable_id: i64 = conn
        .query_row(
            "SELECT id FROM variables WHERE name = ?1",
            params![name.trim()],
            |row| row.get(0),
        )
        .map_err(|_| AppError::not_found("variable not found"))?;
    let row = modules::resolve_module(&conn, &input.module)?;
    let affected = conn.execute(
        "DELETE FROM variable_subscriptions
         WHERE variable_id = ?1 AND module_id = ?2 AND function_name = ?3",
        params![variable_id, row.id, input.function.trim()],
    )?;
    Ok(Json(json!({"ok": true, "removed": affected > 0})))
}
