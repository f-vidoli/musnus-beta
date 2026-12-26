//! Running one input-module executable and logging the invocation.

use crate::error::AppError;
use crate::state::AppState;
use crate::settings::Settings;
use super::build::{build_input, truncate};
use super::manifest::Manifest;
use super::store::{is_executable_input, resolve_module, ModuleRow};
use crate::db::now;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

fn module_enabled(settings: &Settings, name: &str) -> bool {
    settings.enabled_modules.is_empty()
        || settings.enabled_modules.iter().any(|enabled| enabled == name)
}

fn record_invocation(
    conn: &Connection,
    row: &ModuleRow,
    function: &str,
    ok: bool,
    error: Option<&str>,
) {
    let _ = conn.execute(
        "INSERT INTO invocations (module_id, function_name, ok, error, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![row.id, function, ok as i64, error, now()],
    );
}

/// Run one input-module function and return its `data` value.
///
/// The child receives the JSON request on stdin, a line, and module API
/// credentials in the environment. stdout/stderr are drained concurrently; a
/// 20s timeout kills the process. Non-zero/JSON failures are logged and
/// returned as 502-style gateway errors.
pub async fn invoke(
    app: &AppState,
    target: &str,
    function: &str,
    args: Value,
) -> Result<Value, AppError> {
    // Resolve the module without holding a database connection across the
    // subprocess call. A module often calls back into the API to publish its
    // result; holding a pooled connection here can exhaust the pool when
    // several calls overlap, deadlocking every wait until the 20s timeout.
    let (row, dir) = {
        let conn = app.pool.get()?;
        let row = resolve_module(&conn, target)?;

        if !is_executable_input(&row) {
            return Err(AppError::bad_request(
                "only input modules expose callable functions",
            ));
        }
        if row.enabled == 0 || !module_enabled(&app.settings, &row.name) {
            return Err(AppError::forbidden("module is disabled"));
        }
        (row.clone(), PathBuf::from(&row.source))
    };
    // Build the module (cached by cargo) so the entrypoint is current even for
    // seeded/installed modules whose build output was never produced or is stale.
    let manifest: Manifest = serde_json::from_str(&row.manifest)
        .map_err(|err| AppError::internal(format!("stored manifest for '{}' is invalid: {err}", row.name)))?;
    let entrypoint = build_input(&dir, &manifest, &app.repo_root).await?;
    let executable = dir.join(entrypoint);
    if !executable.is_file() {
        return Err(AppError::bad_gateway(format!(
            "module executable not found: {}",
            executable.display()
        )));
    }

    let request = json!({
        "id": 1,
        "function": function,
        "args": args,
    });

    // Script modules import the bundled SDK from the server checkout. Installed
    // modules may live outside the repo, but the server always provides it.
    let sdk_python = app.repo_root.join("sdk/python");
    let pythonpath = match std::env::var_os("PYTHONPATH") {
        Some(existing) if !existing.is_empty() => format!(
            "{}:{}",
            sdk_python.display(),
            std::env::var("PYTHONPATH").unwrap_or_default()
        ),
        _ => sdk_python.display().to_string(),
    };

    let mut child = Command::new(&executable)
        .current_dir(&dir)
        .env("PYTHONPATH", pythonpath)
        .env("MUSNS_API_URL", &app.api_url)
        .env("MUSNS_API_KEY", &row.api_key)
        .env("MUSNS_MODULE_NAME", &row.name)
        .env("MUSNS_MODULE_ID", row.id.to_string())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|err| AppError::bad_gateway(format!("failed to start module: {err}")))?;

    {
        let stdin = child
            .stdin
            .as_mut()
            .ok_or_else(|| AppError::internal("failed to open module stdin"))?;
        let payload = serde_json::to_vec(&request)
            .map_err(|err| AppError::internal(format!("failed to encode module request: {err}")))?;
        stdin
            .write_all(&payload)
            .await
            .map_err(|err| AppError::internal(format!("failed to write module request: {err}")))?;
        stdin
            .write_all(b"\n")
            .await
            .map_err(|err| AppError::internal(format!("failed to write module request: {err}")))?;
        stdin
            .flush()
            .await
            .map_err(|err| AppError::internal(format!("failed to write module request: {err}")))?;
    }
    drop(child.stdin.take());

    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| AppError::internal("failed to open module stdout"))?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| AppError::internal("failed to open module stderr"))?;

    let out_task = tokio::spawn(async move {
        let mut buffer = String::new();
        let _ = stdout.read_to_string(&mut buffer).await;
        buffer
    });
    let err_task = tokio::spawn(async move {
        let mut buffer = String::new();
        let _ = stderr.read_to_string(&mut buffer).await;
        buffer
    });

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let status = loop {
        let status = child
            .try_wait()
            .map_err(|err| AppError::bad_gateway(format!("failed to wait for module: {err}")))?;
        if let Some(status) = status {
            break status;
        }
        if tokio::time::Instant::now() >= deadline {
            child.kill().await.ok();
            let _ = child.wait().await;
            let _ = out_task.await;
            let _ = err_task.await;
            if let Ok(conn) = app.pool.get() {
                record_invocation(
                    &conn,
                    &row,
                    function,
                    false,
                    Some("module timed out after 20s"),
                );
            }
            return Err(AppError::bad_gateway("module timed out after 20s"));
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };

    let stdout = out_task.await.unwrap_or_default();
    let stderr = err_task.await.unwrap_or_default();

    let parsed: Value = serde_json::from_str(stdout.trim()).map_err(|_| {
        AppError::bad_gateway(format!(
            "module returned invalid JSON: {} {}",
            truncate(&stdout, 500),
            truncate(&stderr, 300)
        ))
    })?;

    let ok = parsed
        .get("ok")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    if !ok {
        let error = parsed
            .get("error")
            .and_then(|value| value.as_str())
            .unwrap_or("module reported failure")
            .to_string();
        let conn = app.pool.get()?;
        record_invocation(&conn, &row, function, false, Some(&error));
        return Err(AppError::bad_gateway(if status.success() {
            error
        } else {
            format!("{error} (module exit code {})", status.code().unwrap_or(-1))
        }));
    }

    let data = parsed.get("data").cloned().unwrap_or(Value::Null);
    let conn = app.pool.get()?;
    record_invocation(&conn, &row, function, true, None);
    Ok(data)
}