//! Module event boards and feed publishing.

use super::*;
use super::{Auth, OptionalAuth};
use crate::modules::{self};
use super::puppets::upsert_latest_feed_entry;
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


fn looks_like_html(body: &str) -> bool {
    let trimmed = body.trim_start();
    // Treat any tag-led body as HTML. This lets a module publish an HTML
    // fragment/snippet without having to remember the explicit format field.
    trimmed.starts_with('<') && !trimmed.starts_with("<!--")
}
#[derive(Deserialize)]
pub struct EventInput {
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub replace: Option<bool>,
    #[serde(default)]
    pub format: Option<String>,
}
pub fn replace_last_board_section(
    existing: &str,
    name: &str,
    timestamp: i64,
    title: &str,
    body: &str,
) -> String {
    const MARKER: &str = "\n## ";
    let header = |existing: &str| -> String {
        if existing.trim().is_empty() {
            return format!("# {name}");
        }
        let cleaned = existing
            .replace("No events yet.", "")
            .trim_end()
            .to_string();
        if cleaned.is_empty() {
            format!("# {name}")
        } else {
            cleaned
        }
    };

    if !existing.contains(MARKER) {
        return format!(
            "{}\n\n## {timestamp} — {title}\n\n{body}\n",
            header(existing)
        );
    }

    let mut parts: Vec<String> = existing.split(MARKER).map(str::to_string).collect();
    if parts.len() <= 1 {
        return format!(
            "{}\n\n## {timestamp} — {title}\n\n{body}\n",
            header(existing)
        );
    }

    parts[0] = header(&parts[0]);
    let last = parts.len() - 1;
    parts[last] = format!("{timestamp} — {title}\n\n{body}");
    let mut out = parts[0].clone();
    for part in &parts[1..] {
        out.push_str(MARKER);
        out.push_str(part);
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}
pub(crate) fn event_board_path(app: &AppState, module: &str) -> std::path::PathBuf {
    app.data_dir.join("events").join(format!("{module}.md"))
}
fn event_board_path_html(app: &AppState, module: &str) -> std::path::PathBuf {
    app.data_dir.join("events").join(format!("{module}.html"))
}
fn modified_seconds(path: &std::path::Path) -> Option<i64> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    modified
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_secs() as i64)
}
pub async fn list_events(
    State(app): State<AppState>,
    auth: OptionalAuth,
) -> Result<Json<Value>, AppError> {
    let admin = auth
        .0
        .as_ref()
        .map(|key| key.has("admin"))
        .unwrap_or(false);
    let conn = app.pool.get()?;
    let mut statement =
        conn.prepare("SELECT id, name, kind, puppet, developer FROM modules ORDER BY name")?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let boards: Vec<Value> = rows
        .into_iter()
        .filter(|(_, _, kind, _, developer)| admin || (kind != "output" && *developer == 0))
        .map(|(id, name, kind, puppet, developer)| {
            let html_path = event_board_path_html(&app, &name);
            let md_path = event_board_path(&app, &name);
            let (content, format, path) = if html_path.exists() {
                (
                    std::fs::read_to_string(&html_path).unwrap_or_default(),
                    "html",
                    html_path,
                )
            } else {
                (
                    std::fs::read_to_string(&md_path)
                        .unwrap_or_else(|_| format!("# {name}\n\nNo events yet.\n")),
                    "markdown",
                    md_path,
                )
            };
            json!({
                "id": id,
                "name": name,
                "kind": if puppet != 0 {
                    "puppet"
                } else if developer != 0 {
                    "developer"
                } else {
                    kind.as_str()
                },
                "puppet": puppet != 0,
                "updated_at": modified_seconds(&path),
                "format": format,
                "markdown": content,
                "html": if format == "html" { json!(content) } else { Value::Null },
            })
        })
        .collect();
    Ok(Json(json!({"ok": true, "boards": boards})))
}
pub async fn publish_event(
    State(app): State<AppState>,
    auth: Auth,
    Path(target): Path<String>,
    Json(payload): Json<EventInput>,
) -> Result<Json<Value>, AppError> {
    let key = auth.0.clone();
    require(&key, "write:entries")?;
    let conn = app.pool.get()?;
    let row = modules::resolve_module(&conn, &target)?;
    let info = modules::module_info(&row)?;
    let title = payload.title.trim();
    if title.is_empty() {
        return Err(AppError::bad_request("event title is required"));
    }
    if title.len() > 200 || payload.body.len() > 200_000 {
        return Err(AppError::bad_request(
            "event title must be <= 200 characters and body <= 200000",
        ));
    }

    let dir = app.data_dir.join("events");
    std::fs::create_dir_all(&dir)?;
    let timestamp = crate::db::now();
    let replace = payload.replace != Some(false);
    let requested_format = payload
        .format
        .as_deref()
        .map(|value| value.to_ascii_lowercase());
    let is_html = requested_format.as_deref() == Some("html")
        || (requested_format.is_none() && looks_like_html(&payload.body));
    if is_html && !replace {
        return Err(AppError::bad_request(
            "HTML events replace the module page; append is only supported for Markdown",
        ));
    }
    if is_html {
        let path = event_board_path_html(&app, &info.name);
        let next = payload.body.trim_start().to_string();
        std::fs::write(&path, &next)?;
        let feed_id =
            upsert_latest_feed_entry(&conn, row.id, title, &payload.body, "html", timestamp)?;
        return Ok(Json(json!({
            "ok": true,
            "module": info.name,
            "updated_at": timestamp,
            "feed_id": feed_id,
            "replaced": true,
            "format": "html",
            "html": next,
            "markdown": next,
        })));
    }
    let path = event_board_path(&app, &info.name);
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let (next, feed_id) = if replace {
        let next =
            replace_last_board_section(&existing, &info.name, timestamp, title, &payload.body);
        std::fs::write(&path, &next)?;
        let id =
            upsert_latest_feed_entry(&conn, row.id, title, &payload.body, "markdown", timestamp)?;
        (next, id)
    } else {
        let entry = format!("\n## {timestamp} — {title}\n\n{}\n", payload.body);
        let next = if existing.trim().is_empty() {
            format!("# {}\n\nNo events yet.{}", info.name, entry)
        } else if existing.ends_with('\n') {
            format!("{existing}{entry}")
        } else {
            format!("{existing}\n{entry}")
        };
        std::fs::write(&path, &next)?;
        conn.execute(
            "INSERT INTO feed_entries (module_id, title, body, published_at) VALUES (?1, ?2, ?3, ?4)",
            params![row.id, title, payload.body, timestamp],
        )?;
        (next, conn.last_insert_rowid())
    };

    Ok(Json(json!({
        "ok": true,
        "module": info.name,
        "updated_at": timestamp,
        "feed_id": feed_id,
        "replaced": replace,
        "format": "markdown",
        "markdown": next,
    })))
}
