//! The combined public/personalized feed.

use super::*;
use crate::auth::authenticate_optional;
use crate::state::AppState;
use crate::error::AppError;
use axum::{
    extract::State,
    http::HeaderMap,
    Json,
};
use serde_json::{json, Value};


fn query_feed(
    conn: &rusqlite::Connection,
    owner: Option<(i64, &'static str, &'static str)>,
    include_hidden: bool,
) -> Result<Vec<Value>, AppError> {
    let visibility_filter = if include_hidden {
        ""
    } else {
        " AND m.kind != 'output' AND m.developer = 0"
    };
    let sql = match owner {
        None => format!(
            "SELECT fe.id, fe.title, fe.body, fe.format, fe.published_at, m.id, m.name, m.kind, m.puppet, m.developer
             FROM feed_entries fe JOIN modules m ON m.id = fe.module_id
             WHERE 1 = 1{visibility_filter}
             ORDER BY fe.published_at DESC, fe.id DESC LIMIT 200"
        ),
        Some((_owner_id, table, column)) => format!(
            "SELECT fe.id, fe.title, fe.body, fe.format, fe.published_at, m.id, m.name, m.kind, m.puppet, m.developer
             FROM feed_entries fe
             JOIN modules m ON m.id = fe.module_id
             JOIN {table} s ON s.module_id = m.id
             WHERE s.{column} = ?1{visibility_filter}
             ORDER BY fe.published_at DESC, fe.id DESC LIMIT 200"
        ),
    };
    let mut statement = conn.prepare(&sql)?;
    let map_row = |row: &rusqlite::Row<'_>| {
        let kind: String = row.get(7)?;
        let puppet: i64 = row.get(8)?;
        let developer: i64 = row.get(9)?;
        Ok(json!({
            "id": row.get::<_, i64>(0)?,
            "title": row.get::<_, String>(1)?,
            "body": row.get::<_, String>(2)?,
            "format": row.get::<_, String>(3)?,
            "published_at": row.get::<_, i64>(4)?,
            "module_id": row.get::<_, i64>(5)?,
            "module": row.get::<_, String>(6)?,
            "kind": if puppet != 0 {
                "puppet"
            } else if developer != 0 {
                "developer"
            } else {
                kind.as_str()
            },
            "puppet": puppet != 0,
        }))
    };
    let rows = match owner {
        None => statement
            .query_map([], map_row)?
            .collect::<Result<Vec<_>, _>>()?,
        Some((owner_id, _, _)) => statement
            .query_map(params![owner_id], map_row)?
            .collect::<Result<Vec<_>, _>>()?,
    };
    Ok(rows)
}
pub async fn list_feed(
    State(app): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    let principal = authenticate_optional(&app.pool, &headers)?;
    let include_hidden = principal
        .as_ref()
        .map(|key| key.has("admin"))
        .unwrap_or(false);
    let conn = app.pool.get()?;
    let public_items = query_feed(&conn, None, include_hidden)?;
    let personalized_items = match &principal {
        Some(key) => {
            let (table, owner, column) = match key.user_id {
                Some(user_id) => ("user_subscriptions", user_id, "user_id"),
                None => ("subscriptions", key.id, "key_id"),
            };
            query_feed(&conn, Some((owner, table, column)), include_hidden)?
        }
        None => Vec::new(),
    };
    Ok(Json(json!({
        "ok": true,
        "public": public_items,
        "personalized": personalized_items,
        "authenticated": principal.is_some(),
    })))
}
