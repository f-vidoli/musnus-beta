//! Running one input-module executable and logging the invocation.

use crate::error::AppError;
use crate::state::AppState;
use super::build::truncate;
use super::store::{is_executable_input, resolve_module, ModuleRow};
use crate::db::now;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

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
/// 20s stdout timeout kills the process. Non-zero/JSON failures are logged and
/// returned as 502-style gateway errors.
pub fn invoke(
    app: &AppState,
    target: &str,
    function: &str,
    args: Value,
) -> Result<Value, AppError> {
    // Resolve the module without holding a database connection across the
    // subprocess call. A module often calls back into the API to publish its
    // result; holding a pooled connection here can exhaust the pool when
    // several calls overlap, deadlocking every wait until the 20s timeout.
    let (row, dir, executable) = {
        let conn = app.pool.get()?;
        let row = resolve_module(&conn, target)?;

        if !is_executable_input(&row) {
            return Err(AppError::bad_request(
                "only input modules expose callable functions",
            ));
        }
        if row.enabled == 0 {
            return Err(AppError::forbidden("module is disabled"));
        }

        let dir = PathBuf::from(&row.source);
        let executable = dir.join(&row.entrypoint);
        if !executable.is_file() {
            return Err(AppError::bad_gateway(format!(
                "module executable not found: {}",
                executable.display()
            )));
        }
        (row, dir, executable)
    };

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

    let mut child = std::process::Command::new(&executable)
        .current_dir(&dir)
        .env("PYTHONPATH", pythonpath)
        .env("MUSNS_API_URL", &app.api_url)
        .env("MUSNS_API_KEY", &row.api_key)
        .env("MUSNS_MODULE_NAME", &row.name)
        .env("MUSNS_MODULE_ID", row.id.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| AppError::bad_gateway(format!("failed to start module: {err}")))?;

    {
        let stdin = child
            .stdin
            .as_mut()
            .ok_or_else(|| AppError::internal("failed to open module stdin"))?;
        serde_json::to_writer(&mut *stdin, &request)
            .map_err(|err| AppError::internal(format!("failed to write module request: {err}")))?;
                stdin.write_all(
            b"
",
        )?;
        stdin.flush()?;
    }
    drop(child.stdin.take());

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| AppError::internal("failed to open module stdout"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| AppError::internal("failed to open module stderr"))?;

    let (out_tx, out_rx) = std::sync::mpsc::channel::<String>();
    let (err_tx, err_rx) = std::sync::mpsc::channel::<String>();

    std::thread::spawn(move || {
        let mut buffer = String::new();
        let _ = std::io::BufReader::new(stdout).read_to_string(&mut buffer);
        let _ = out_tx.send(buffer);
    });
    std::thread::spawn(move || {
        let mut buffer = String::new();
        let _ = std::io::BufReader::new(stderr).read_to_string(&mut buffer);
        let _ = err_tx.send(buffer);
    });

    let stdout = match out_rx.recv_timeout(Duration::from_secs(20)) {
        Ok(text) => text,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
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
    };
    let stderr = err_rx
        .recv_timeout(Duration::from_secs(1))
        .unwrap_or_default();
    let status = child
        .wait()
        .map_err(|err| AppError::bad_gateway(format!("failed to wait for module: {err}")))?;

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
