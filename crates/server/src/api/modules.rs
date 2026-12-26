//! Module catalog, invocation, installation, removal, and rebuild routes.

use super::*;
use crate::auth::{authenticate, authenticate_optional};
use crate::modules::{self, ModuleRow};
use crate::settings::ModuleInstall;
use super::events::event_board_path;
use crate::state::AppState;
use crate::error::AppError;
use axum::{
    extract::{Path, Query, State},
    http::HeaderMap,
    Json,
};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;


#[derive(Deserialize)]
pub struct InstallRequest {
    url: String,
    #[serde(default)]
    subdir: Option<String>,
    #[serde(default)]
    replace: Option<bool>,
}
#[derive(Deserialize)]
pub struct CallRequest {
    pub function: String,
    #[serde(default)]
    pub args: Option<Value>,
    #[serde(default)]
    pub frontend: Option<String>,
}
fn caller_is_admin(pool: &crate::db::DbPool, headers: &HeaderMap) -> bool {
    authenticate_optional(pool, headers)
        .ok()
        .flatten()
        .map(|key| key.has("admin"))
        .unwrap_or(false)
}
pub async fn list_modules(
    State(app): State<AppState>,
    auth: OptionalAuth,
) -> Result<Json<Value>, AppError> {
    let admin = auth
        .0
        .as_ref()
        .map(|key| key.has("admin"))
        .unwrap_or(false);
    let conn = app.pool.get()?;
    let mut statement = conn.prepare(&format!(
        "SELECT {} FROM modules ORDER BY name",
        modules::MODULE_COLUMNS
    ))?;

    let rows = statement
        .query_map([], modules::row_to_module)?
        .collect::<Result<Vec<ModuleRow>, _>>()?;

    let modules: Vec<Value> = rows
        .iter()
        .filter(|row| admin || !modules::is_hidden(row))
        .map(|row| {
            let value = match modules::module_info(row) {
                Ok(info) => serde_json::to_value(info)
                    .unwrap_or_else(|err| json!({ "error": err.to_string() })),
                Err(err) => {
                    // Keep the list usable even if a stored manifest is malformed.
                    eprintln!("warning: module {} is invalid: {}", row.name, err);
                    json!({
                        "id": row.id,
                        "name": row.name,
                        "kind": if row.puppet != 0 {
                            "puppet"
                        } else if row.developer != 0 {
                            "developer"
                        } else {
                            row.kind.as_str()
                        },
                        "version": "",
                        "description": "",
                        "entrypoint": row.entrypoint,
                        "enabled": row.enabled != 0,
                        "functions": []
                    })
                }
            };
            value
        })
        .collect();

    Ok(Json(json!({ "ok": true, "modules": modules })))
}
pub async fn get_module_manifest(
    State(app): State<AppState>,
    auth: OptionalAuth,
    Path(target): Path<String>,
) -> Result<Json<Value>, AppError> {
    let admin = auth
        .0
        .as_ref()
        .map(|key| key.has("admin"))
        .unwrap_or(false);
    let conn = app.pool.get()?;
    let row = modules::resolve_module(&conn, &target)?;
    if modules::is_hidden(&row) && !admin {
        return Err(AppError::not_found("module not found"));
    }
    let info = modules::module_info(&row)?;
    Ok(Json(json!({ "ok": true, "module": info })))
}
pub async fn call_module(
    State(app): State<AppState>,
    headers: HeaderMap,
    auth: Auth,
    Path(target): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    Json(payload): Json<CallRequest>,
) -> Result<Json<Value>, AppError> {
    let frontend = headers
        .get("x-musns-frontend")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .or_else(|| query.get("frontend").cloned())
        .or(payload.frontend);
    let key = auth.0.clone();
    require(&key, "call:modules")?;

    {
        let conn = app.pool.get()?;
        let row = modules::resolve_module(&conn, &target)?;
        let is_module_caller = key.user_id.is_none() && key.label.starts_with("module:");
        if row.developer != 0 && !key.has("admin") && !is_module_caller {
            return Err(AppError::not_found("module not found"));
        }
    }

    let target = target.to_string();
    let function = payload.function;
    let args = payload.args.unwrap_or(Value::Null);
    let app_for_call = app.clone();
    // Run the blocking subprocess wait off the Tokio worker pool so the server
    // can always serve callback requests (e.g. POST /api/modules/html/events)
    // made by the module itself.
    let data = tokio::task::spawn_blocking(move || {
        modules::invoke(&app_for_call, &target, &function, args)
    })
    .await
    .map_err(|err| AppError::internal(format!("module invocation task failed: {err}")))??;
    let output = modules::resolve_output(&data, frontend.as_deref());
    Ok(Json(json!({ "ok": true, "data": data, "output": output })))
}
pub async fn module_invocations(
    State(app): State<AppState>,
    auth: Auth,
    Path(target): Path<String>,
) -> Result<Json<Value>, AppError> {
    let key = auth.0.clone();
    require(&key, "admin")?;
    let conn = app.pool.get()?;
    let row = modules::resolve_module(&conn, &target)?;
    let (total, failures): (i64, i64) = conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(CASE WHEN ok = 0 THEN 1 ELSE 0 END), 0)
         FROM invocations WHERE module_id = ?1",
        params![row.id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut statement = conn.prepare(
        "SELECT id, function_name, ok, error, created_at
         FROM invocations WHERE module_id = ?1 ORDER BY id DESC LIMIT 10",
    )?;
    let rows = statement
        .query_map(params![row.id], |r| {
            let error: Option<String> = r.get(3)?;
            let timed_out = error
                .as_deref()
                .map(|e| e.to_ascii_lowercase().contains("timed out"))
                .unwrap_or(false);
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "function_name": r.get::<_, String>(1)?,
                "ok": r.get::<_, i64>(2)? != 0,
                "error": error,
                "created_at": r.get::<_, i64>(4)?,
                "timed_out": timed_out,
            }))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let last_run = rows.first().cloned();
    let status = match &last_run {
        None => "never",
        Some(inv) if inv["timed_out"].as_bool().unwrap_or(false) => "timed_out",
        Some(inv) if inv["ok"].as_bool().unwrap_or(false) => "ok",
        Some(_) => "failed",
    };
    Ok(Json(json!({
        "ok": true,
        "module": row.name,
        "status": status,
        "total": total,
        "failures": failures,
        "last_run": last_run,
        "invocations": rows,
    })))
}
pub async fn install_module(
    State(app): State<AppState>,
    auth: Auth,
    Json(payload): Json<InstallRequest>,
) -> Result<(StatusCode, Json<Value>), AppError> {
    let key = auth.0.clone();
    if app.settings.module_install == ModuleInstall::Admin && !key.has("admin") {
        return Err(AppError::forbidden(
            "module installation requires admin; set module_install = \"any_user\" to allow trusted networks",
        ));
    }
    let replacing = payload.replace == Some(true);
    let info = if replacing {
        modules::install_replace(&app, &payload.url, payload.subdir.as_deref(), &key.label).await?
    } else {
        modules::install(&app, &payload.url, payload.subdir.as_deref(), &key.label).await?
    };
    Ok((
        if replacing { StatusCode::OK } else { StatusCode::CREATED },
        Json(json!({ "ok": true, "module": info })),
    ))
}
pub async fn remove_module(
    State(app): State<AppState>,
    auth: Auth,
    Path(target): Path<String>,
) -> Result<Json<Value>, AppError> {
    let key = auth.0.clone();
    require(&key, "admin")?;
    let conn = app.pool.get()?;
    let row = modules::resolve_module(&conn, &target)?;
    let expected = app.modules_dir.join(&row.name);
    if std::path::Path::new(&row.source) == expected.as_path() && expected.is_dir() {
        std::fs::remove_dir_all(&expected)?;
    }
    let _ = std::fs::remove_file(event_board_path(&app, &row.name));
    conn.execute(
        "DELETE FROM puppet_states WHERE module_id = ?1",
        params![row.id],
    )?;
    conn.execute(
        "DELETE FROM feed_entries WHERE module_id = ?1",
        params![row.id],
    )?;
    conn.execute("DELETE FROM modules WHERE id = ?1", params![row.id])?;
    Ok(Json(json!({"ok": true, "deleted": row.name})))
}
pub async fn update_module(
    State(app): State<AppState>,
    auth: Auth,
    Path(target): Path<String>,
) -> Result<Json<Value>, AppError> {
    let key = auth.0.clone();
    require(&key, "admin")?;
    let conn = app.pool.get()?;
    let row = modules::resolve_module(&conn, &target)?;
    if !modules::is_executable_input(&row) {
        return Err(AppError::bad_request(
            "only input modules can be rebuilt; output modules are static",
        ));
    }
    let manifest: modules::Manifest = serde_json::from_str(&row.manifest)
        .map_err(|e| AppError::internal(format!("stored manifest is invalid: {e}")))?;
    let entrypoint = modules::build_input(std::path::Path::new(&row.source), &manifest, &app.repo_root)?;
    conn.execute(
        "UPDATE modules SET entrypoint = ?1 WHERE id = ?2",
        params![entrypoint, row.id],
    )?;
    let updated = modules::get_module_by_id(&conn, row.id)?;
    let info = modules::module_info(&updated)?;
    Ok(Json(json!({"ok": true, "module": info})))
}
