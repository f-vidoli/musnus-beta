//! Entry read/write endpoints.

use super::*;
use crate::auth::authenticate;
use crate::state::AppState;
use crate::error::AppError;
use axum::{
    extract::{Path, Query, State},
    http::HeaderMap,
    Json,
};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};


#[derive(Debug, Serialize)]
struct Entry {
    id: i64,
    title: String,
    body: String,
    visibility: String,
    created_at: i64,
    updated_at: i64,
}

impl Entry {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            title: row.get(1)?,
            body: row.get(2)?,
            visibility: row.get(3)?,
            created_at: row.get(4)?,
            updated_at: row.get(5)?,
        })
    }
}
#[derive(Deserialize)]
pub struct ListParams {
    visibility: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
}
const ENTRY_COLUMNS: &str = "id, title, body, visibility, created_at, updated_at";

fn entry_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
    Entry::from_row(row)
}

#[derive(Deserialize)]
pub struct EntryInput {
    title: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    visibility: Option<String>,
}
#[derive(Deserialize)]
pub struct UpdateInput {
    title: Option<String>,
    body: Option<String>,
    visibility: Option<String>,
}
pub async fn list_entries(
    State(app): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<ListParams>,
) -> Result<Json<Value>, AppError> {
    // Default to the public feed; private/all are authorization-gated below.
    let visibility = params.visibility.unwrap_or_else(|| "public".to_string());
    match visibility.as_str() {
        "public" => {}
        "private" | "all" => {
            let key = authenticate(&app.pool, &headers)?;
            require(&key, "read:private")?;
        }
        _ => {
            return Err(AppError::bad_request(
                "visibility must be 'public', 'private' or 'all'",
            ))
        }
    };
    // Keep the page size bounded even if a client asks for something huge.
    let limit = params.limit.unwrap_or(50).clamp(1, 200);
    let offset = params.offset.unwrap_or(0);

    let conn = app.pool.get()?;
    let sql = if visibility == "all" {
        format!("SELECT {ENTRY_COLUMNS} FROM entries WHERE visibility IN ('public', 'private') ORDER BY id DESC LIMIT ?1 OFFSET ?2")
    } else {
        format!("SELECT {ENTRY_COLUMNS} FROM entries WHERE visibility = ?1 ORDER BY id DESC LIMIT ?2 OFFSET ?3")
    };

    let rows: Vec<Entry> = if visibility == "all" {
        let mut statement = conn.prepare(&sql)?;
        let rows = statement
            .query_map(params![limit as i64, offset as i64], entry_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        rows
    } else {
        let mut statement = conn.prepare(&sql)?;
        let rows = statement
            .query_map(
                params![visibility, limit as i64, offset as i64],
                entry_from_row,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        rows
    };

    Ok(Json(
        json!({ "ok": true, "visibility": visibility, "entries": rows }),
    ))
}
pub async fn get_entry(
    State(app): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Json<Value>, AppError> {
    let conn = app.pool.get()?;
    let entry = conn
        .query_row(
            &format!("SELECT {ENTRY_COLUMNS} FROM entries WHERE id = ?1"),
            params![id],
            entry_from_row,
        )
        .map_err(|_| AppError::not_found("entry not found"))?;

    // Check visibility after the row is loaded so public entries need no key.
    if entry.visibility == "private" {
        let key = authenticate(&app.pool, &headers)?;
        require(&key, "read:private")?;
    }

    Ok(Json(json!({ "ok": true, "entry": entry })))
}
pub async fn create_entry(
    State(app): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<EntryInput>,
) -> Result<(StatusCode, Json<Value>), AppError> {
    let key = authenticate(&app.pool, &headers)?;
    require(&key, "write:entries")?;

    let visibility = input.visibility.unwrap_or_else(|| "public".to_string());
    validate_entry(&input.title, &input.body, &visibility)?;

    let now = crate::db::now();
    let conn = app.pool.get()?;
    conn.execute(
        "INSERT INTO entries (title, body, visibility, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)",
        params![input.title.trim(), input.body, visibility, now],
    )?;

    let entry = conn
        .query_row(
            &format!("SELECT {ENTRY_COLUMNS} FROM entries WHERE id = ?1"),
            params![conn.last_insert_rowid()],
            entry_from_row,
        )
        .map_err(|_| AppError::internal("failed to read back created entry"))?;

    Ok((
        StatusCode::CREATED,
        Json(json!({ "ok": true, "entry": entry })),
    ))
}
pub async fn update_entry(
    State(app): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(input): Json<UpdateInput>,
) -> Result<Json<Value>, AppError> {
    let key = authenticate(&app.pool, &headers)?;
    require(&key, "write:entries")?;

    if input.title.is_none() && input.body.is_none() && input.visibility.is_none() {
        return Err(AppError::bad_request(
            "provide at least one of title, body or visibility",
        ));
    }

    let conn = app.pool.get()?;
    let existing = conn
        .query_row(
            &format!("SELECT {ENTRY_COLUMNS} FROM entries WHERE id = ?1"),
            params![id],
            entry_from_row,
        )
        .map_err(|_| AppError::not_found("entry not found"))?;

    let title = input.title.unwrap_or(existing.title);
    let body = input.body.unwrap_or(existing.body);
    let visibility = input.visibility.unwrap_or(existing.visibility);
    validate_entry(&title, &body, &visibility)?;

    conn.execute(
        "UPDATE entries SET title = ?1, body = ?2, visibility = ?3, updated_at = ?4 WHERE id = ?5",
        params![title.trim(), body, visibility, crate::db::now(), id],
    )?;

    let entry = conn
        .query_row(
            &format!("SELECT {ENTRY_COLUMNS} FROM entries WHERE id = ?1"),
            params![id],
            entry_from_row,
        )
        .map_err(|_| AppError::internal("failed to read back updated entry"))?;

    Ok(Json(json!({ "ok": true, "entry": entry })))
}
pub async fn delete_entry(
    State(app): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Json<Value>, AppError> {
    let key = authenticate(&app.pool, &headers)?;
    require(&key, "write:entries")?;

    let conn = app.pool.get()?;
    let affected = conn
        .execute("DELETE FROM entries WHERE id = ?1", params![id])
        .map_err(|_| AppError::internal("delete failed"))?;
    if affected == 0 {
        return Err(AppError::not_found("entry not found"));
    }

    Ok(Json(json!({ "ok": true, "deleted": id })))
}
