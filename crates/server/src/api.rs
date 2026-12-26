//! JSON API router and handlers.
//!
//! Authorization is enforced per handler: public reads need no key, private
//! data needs `read:private`, writes need `write:entries`, module calls need
//! `call:modules`, and module removal/rebuild needs `admin`. Install is
//! intentionally available to any valid key (the product trusts key holders).

use crate::auth::{
    authenticate, authenticate_optional, create_session, create_user as create_user_account,
    login as login_user, logout as logout_session, Key, SESSION_COOKIE,
};
use crate::error::AppError;
use crate::modules::{self, ModuleRow};
use crate::state::AppState;
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;

/// Entry shape returned by the API. IDs/timestamps are SQLite integers;
/// visibility is stored as the strings `public`/`private`.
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

/// Query string for entry listings. `visibility` defaults to public; limit is
/// clamped server-side so callers cannot request an unbounded page.
#[derive(Deserialize)]
pub struct ListParams {
    visibility: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
}

/// Create body. `body` and `visibility` are optional; visibility defaults to
/// public and an omitted body is treated as empty.
#[derive(Deserialize)]
pub struct EntryInput {
    title: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    visibility: Option<String>,
}

/// Partial update: only the fields present are changed. All fields are
/// optional, but the request must contain at least one.
#[derive(Deserialize)]
pub struct UpdateInput {
    title: Option<String>,
    body: Option<String>,
    visibility: Option<String>,
}

/// Install body: a direct archive URL or GitHub repo URL, plus an optional
/// subdirectory used when the archive contains a top-level folder.
#[derive(Deserialize)]
pub struct InstallRequest {
    url: String,
    #[serde(default)]
    subdir: Option<String>,
}

/// Module invocation body: function name, optional JSON args, and optional
/// frontend name used to narrow `output-dependent` responses.
#[derive(Deserialize)]
pub struct CallRequest {
    pub function: String,
    #[serde(default)]
    pub args: Option<Value>,
    #[serde(default)]
    pub frontend: Option<String>,
}

/// Variable create/update body. Values are plain text; modules may parse them
/// into their own types.
#[derive(Deserialize)]
pub struct VariableInput {
    pub name: String,
    pub value: String,
}

/// Module subscription to a variable change.
#[derive(Deserialize)]
pub struct VariableSubscriptionInput {
    pub module: String,
    pub function: String,
}

/// Publish a timestamped Markdown entry to a module's event board.
///
/// By default the newest entry for that module is replaced in both the board
/// and the feed, so a module's current state is visible without appending a
/// new row on every call. Set `replace: false` to append instead.
#[derive(Deserialize)]
pub struct EventInput {
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub replace: Option<bool>,
    #[serde(default)]
    pub format: Option<String>,
}

fn looks_like_html(body: &str) -> bool {
    let trimmed = body.trim_start();
    // Treat any tag-led body as HTML. This lets a module publish an HTML
    // fragment/snippet without having to remember the explicit format field.
    trimmed.starts_with('<') && !trimmed.starts_with("<!--")
}

/// Replace the final `##` section of a module board, keeping older sections.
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

#[derive(Deserialize)]
pub struct Credentials {
    username: String,
    password: String,
}

#[derive(Deserialize)]
pub struct LinkCodeRequest {
    code: String,
}

/// Bot-side chat link request: a Telegram `chat_id` plus either a single-use
/// link code or an existing user session token.
#[derive(Deserialize)]
pub struct BotLinkRequest {
    chat_id: i64,
    code: String,
}
#[derive(Deserialize)]
pub struct BotSessionRequest {
    chat_id: i64,
    token: String,
}
#[derive(Deserialize)]
pub struct BotLogoutRequest {
    chat_id: i64,
    token: String,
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

/// Build a consistent login/response envelope. API-key clients still see the
/// legacy `label`/`scopes` fields; user sessions add `user_id`/`username`.
fn principal_json(key: &Key, token: Option<&str>) -> serde_json::Value {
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

/// Build the HttpOnly session cookie. The browser never sees the token; all
/// site API calls rely on the cookie being sent automatically.
fn session_cookie(token: &str) -> String {
    format!(
        "{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}",
        30 * 24 * 60 * 60
    )
}

/// Expire the session cookie on logout.
fn expired_cookie() -> String {
    format!("{SESSION_COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0")
}

/// JSON response carrying a cookie header.
fn json_with_cookie(value: Value, cookie: String) -> Response {
    (StatusCode::OK, [(header::SET_COOKIE, cookie)], Json(value)).into_response()
}

/// Subscription rows are stored per API key and per user. A session uses
/// `user_subscriptions`; key clients keep using the original `subscriptions`
/// table so existing installs and API-key clients keep working.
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

/// Scope check with a useful error naming the key and missing scope.
fn require(key: &Key, scope: &str) -> Result<(), AppError> {
    if key.has(scope) {
        Ok(())
    } else {
        Err(AppError::forbidden(format!(
            "API key '{}' lacks the required scope '{scope}'",
            key.label
        )))
    }
}

/// Only the bot key or an admin may manage Telegram chat links and fetch
/// fresh sessions for linked chats.
fn require_bot_token(key: &Key) -> Result<(), AppError> {
    if key.has("bot:token") || key.has("admin") {
        Ok(())
    } else {
        Err(AppError::forbidden("missing bot:token scope"))
    }
}

/// Shared entry validation: non-empty trimmed title, bounded sizes, and a
/// known visibility value. Applied to both create and partial update.
fn validate_entry(title: &str, body: &str, visibility: &str) -> Result<(), AppError> {
    if title.trim().is_empty() {
        return Err(AppError::bad_request("title is required"));
    }
    if title.len() > 200 {
        return Err(AppError::bad_request(
            "title must be at most 200 characters",
        ));
    }
    if body.len() > 200_000 {
        return Err(AppError::bad_request(
            "body must be at most 200000 characters",
        ));
    }
    if visibility != "public" && visibility != "private" {
        return Err(AppError::bad_request(
            "visibility must be 'public' or 'private'",
        ));
    }
    Ok(())
}

const ENTRY_COLUMNS: &str = "id, title, body, visibility, created_at, updated_at";

fn entry_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
    Entry::from_row(row)
}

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

/// List entries. Public reads are anonymous; `private` and `all` require a
/// key with `read:private`. Results are newest-first and paginated.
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

/// Fetch one entry. Public entries are readable anonymously; private entries
/// require a key with `read:private`.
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

/// Create an entry. Requires `write:entries`; returns 201 with the row.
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

/// Partially update an entry. Requires `write:entries`; validates the merged
/// result before writing and bumps `updated_at`.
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

/// Delete an entry by ID. Requires `write:entries`; missing IDs return 404.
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

/// Check whether the caller is authenticated with the `admin` scope.
/// Missing or stale credentials are treated as non-admin so public endpoints
/// keep working without failing on expired cookies.
fn caller_is_admin(pool: &crate::db::DbPool, headers: &HeaderMap) -> bool {
    authenticate_optional(pool, headers)
        .ok()
        .flatten()
        .map(|key| key.has("admin"))
        .unwrap_or(false)
}

/// List all user-visible modules (plus output and developer modules for admins).
///
/// A malformed stored manifest does not hide the rest of the catalog: that row
/// is returned with an empty function list and a warning on stderr.
pub async fn list_modules(
    State(app): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    let admin = caller_is_admin(&app.pool, &headers);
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

/// Return the parsed manifest for one module, by name or numeric ID.
pub async fn get_module_manifest(
    State(app): State<AppState>,
    headers: HeaderMap,
    Path(target): Path<String>,
) -> Result<Json<Value>, AppError> {
    let admin = caller_is_admin(&app.pool, &headers);
    let conn = app.pool.get()?;
    let row = modules::resolve_module(&conn, &target)?;
    if modules::is_hidden(&row) && !admin {
        return Err(AppError::not_found("module not found"));
    }
    let info = modules::module_info(&row)?;
    Ok(Json(json!({ "ok": true, "module": info })))
}

/// Invoke an input module function. Requires `call:modules`; the module's
/// own API key is used by the server for any callbacks it makes.
pub async fn call_module(
    State(app): State<AppState>,
    headers: HeaderMap,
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
    let key = authenticate(&app.pool, &headers)?;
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

/// Recent invocation history and status for one module, including recorded
/// timeouts. Admin-only because error messages can expose module internals.
pub async fn module_invocations(
    State(app): State<AppState>,
    headers: HeaderMap,
    Path(target): Path<String>,
) -> Result<Json<Value>, AppError> {
    let key = authenticate(&app.pool, &headers)?;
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

/// Install a module from a direct archive or GitHub URL. Any valid key may
/// install (trusted-use policy); the installer builds input modules and
/// registers a per-module API key.
pub async fn install_module(
    State(app): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<InstallRequest>,
) -> Result<(StatusCode, Json<Value>), AppError> {
    let key = authenticate(&app.pool, &headers)?;
    let info = modules::install(&app, &payload.url, payload.subdir.as_deref(), &key.label).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "ok": true, "module": info })),
    ))
}

/// Log in with username/password and return a session token. The token is
/// accepted by every normal API endpoint like an API key.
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

/// Create the first user (bootstrap) or, when an admin key is supplied, add
/// another user. Returns a session token so the caller can continue immediately.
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

/// Create a user (admin-only) without returning a session token.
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

/// List usernames/scopes (no password hashes) for admins.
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

/// Revoke the current session token. API-key clients have no session to revoke.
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

/// Generate a single-use, expiring code for syncing the current user's account
/// with the Telegram bot without typing a password in chat.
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

/// Atomically redeem a single-use Telegram sync code and issue a session token.
/// Restricted to callers holding `bot:token` or `admin`.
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

/// Redeem a one-time link code on behalf of a Telegram chat and persist the
/// chat → account mapping so the bot can restore the session after restarts.
pub async fn bot_link(
    State(app): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<BotLinkRequest>,
) -> Result<Json<Value>, AppError> {
    let caller = authenticate(&app.pool, &headers)?;
    require_bot_token(&caller)?;
    let (key, token) = crate::auth::redeem_link_code(&app.pool, &payload.code)?;
    let user_id = key
        .user_id
        .ok_or_else(|| AppError::forbidden("link code did not resolve to a user account"))?;
    crate::auth::persist_telegram_chat(&app.pool, payload.chat_id, user_id)?;
    Ok(Json(principal_json(&key, Some(&token))))
}

/// Bind a Telegram chat to an existing user session (used after /login or
/// /register in chat). API keys are rejected; only real accounts are linked.
pub async fn bot_remember_session(
    State(app): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<BotSessionRequest>,
) -> Result<Json<Value>, AppError> {
    let caller = authenticate(&app.pool, &headers)?;
    require_bot_token(&caller)?;
    let key = crate::auth::authenticate_token(&app.pool, &payload.token)?;
    let user_id = key
        .user_id
        .ok_or_else(|| AppError::bad_request("only user sessions can be linked to Telegram"))?;
    crate::auth::persist_telegram_chat(&app.pool, payload.chat_id, user_id)?;
    Ok(Json(json!({
        "ok": true,
        "chat_id": payload.chat_id,
        "user_id": user_id,
        "username": key.label,
    })))
}

/// Revoke a linked Telegram chat and (best-effort) the session token it held.
pub async fn bot_logout(
    State(app): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<BotLogoutRequest>,
) -> Result<Json<Value>, AppError> {
    let caller = authenticate(&app.pool, &headers)?;
    require_bot_token(&caller)?;
    let removed = crate::auth::remove_telegram_chat(&app.pool, payload.chat_id)?;
    let _ = crate::auth::logout(&app.pool, &payload.token);
    Ok(Json(json!({ "ok": true, "removed": removed })))
}

/// Issue fresh session tokens for all persisted Telegram chats. Called by the
/// bot at startup so linked users stay signed in across restarts. Plaintext
/// tokens are never stored server-side; each startup mints new ones.
pub async fn bot_sessions(
    State(app): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    let caller = authenticate(&app.pool, &headers)?;
    require_bot_token(&caller)?;
    let links = crate::auth::linked_telegram_chats(&app.pool)?;
    let mut sessions = Vec::with_capacity(links.len());
    for (chat_id, user_id, username) in links {
        match crate::auth::create_session(&app.pool, user_id) {
            Ok(token) => sessions.push(json!({
                "chat_id": chat_id,
                "user_id": user_id,
                "username": username,
                "token": token,
            })),
            Err(err) => eprintln!("warning: could not restore Telegram chat {chat_id}: {err}"),
        }
    }
    Ok(Json(json!({ "ok": true, "sessions": sessions })))
}

/// Return the configured Telegram bot token to a principal with the sensitive
/// `bot:token` scope (or admin). The bot uses this when it does not have the
/// token in its own environment.
pub async fn bot_token(
    State(app): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    let key = authenticate(&app.pool, &headers)?;
    require_bot_token(&key)?;
    if app.bot_token.is_empty() {
        return Err(AppError::service_unavailable(
            "Telegram bot token is not configured",
        ));
    }
    Ok(Json(json!({ "ok": true, "token": app.bot_token })))
}

/// Return the caller's label/scopes (no token/hash).
pub async fn get_me(
    State(app): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    let key = authenticate(&app.pool, &headers)?;
    let mut value = principal_json(&key, None);
    value["ok"] = serde_json::json!(true);
    Ok(Json(value))
}

/// List the modules this API key has subscribed to.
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

/// Subscribe this key to a user-visible input module. Idempotent; outputs and
/// developer modules are hidden from non-admin users and rejected for admins.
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

/// Unsubscribe this key from a module. Deleting a missing subscription is
/// still successful (`removed: false`) so UI retries are safe.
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

/// Variables require their own scopes (or admin). Module keys include both so
/// a module can write values and subscribe to changes without being admin.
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

/// Invoke every enabled input-module subscription for a variable. Failures are
/// returned in the trigger list so the variable write still succeeds.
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

/// List variables. Values are plain text; this endpoint is intended for
/// administrators or holders of `read:variables`.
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

/// Create or update a variable, then invoke its module subscribers.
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

/// Read one variable.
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

/// List module subscriptions for one variable.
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

/// Subscribe an input module to a variable change. The function must exist in
/// the module manifest. A module key cannot subscribe itself to its own
/// changes, which avoids an immediate feedback loop.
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

/// Remove one module/function subscription from a variable. Deleting a missing
/// subscription succeeds so retries are safe.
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

/// Event board file for a module. The file is the human-readable source of
/// truth; the API only lists/appendss to it.
fn event_board_path(app: &AppState, module: &str) -> std::path::PathBuf {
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

/// List every user-visible module's event board (plus output/developer boards for admins).
/// Missing boards render as empty.
pub async fn list_events(
    State(app): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    let admin = caller_is_admin(&app.pool, &headers);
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

/// Query feed items, optionally scoped to a principal's subscriptions. The
/// owner tuple is `(id, table, column)` and table/column are fixed constants.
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

/// Public feed is every user-visible feed entry; personalized feed is entries
/// from modules the caller subscribes to. Anonymous callers get an empty
/// personalized list.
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

/// Read a puppet's external JSON state. Puppets are manifest-only and are
/// never spawned; this is their server-side state.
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

/// Update a puppet's external JSON state. The body can be `{"state": {...}}`,
/// `{"data": {...}}`, or the state object directly.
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

/// List manifest-only puppets and their external JSON state.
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

/// Move a puppet between feed contexts and append a feed entry. The `to` value
/// is stored in puppet state as `feed`; it is metadata for external callers,
/// while the public/personalized feed split remains subscription-based.
#[derive(Deserialize)]
pub struct PuppetMoveInput {
    #[serde(default)]
    to: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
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

/// Accept `{"state":...}`, `{"data":...}`, or a bare JSON object.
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

/// Replace the newest feed entry for `module_id`, or insert one if none exist.
fn upsert_latest_feed_entry(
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

/// Publish a timestamped Markdown entry to a module's event board.
///
/// By default the newest entry for that module is replaced in both the board
/// and the feed; pass `replace: false` to append instead.
pub async fn publish_event(
    State(app): State<AppState>,
    headers: HeaderMap,
    Path(target): Path<String>,
    Json(payload): Json<EventInput>,
) -> Result<Json<Value>, AppError> {
    let key = authenticate(&app.pool, &headers)?;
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

/// Admin-only: remove an installed module and its source directory.
/// Built-ins are never removable; deleting the module row cascades its
/// subscriptions. The per-module API key row is left behind (unused by the
/// module registry).
pub async fn remove_module(
    State(app): State<AppState>,
    headers: HeaderMap,
    Path(target): Path<String>,
) -> Result<Json<Value>, AppError> {
    let key = authenticate(&app.pool, &headers)?;
    require(&key, "admin")?;
    let conn = app.pool.get()?;
    let row = modules::resolve_module(&conn, &target)?;
    let expected = app.data_dir.join("modules").join(&row.name);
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

/// Admin-only: rebuild an installed input module from its stored source and
/// update the recorded entrypoint. Outputs are rejected.
pub async fn update_module(
    State(app): State<AppState>,
    headers: HeaderMap,
    Path(target): Path<String>,
) -> Result<Json<Value>, AppError> {
    let key = authenticate(&app.pool, &headers)?;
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
    let entrypoint = modules::build_input(std::path::Path::new(&row.source), &manifest)?;
    conn.execute(
        "UPDATE modules SET entrypoint = ?1 WHERE id = ?2",
        params![entrypoint, row.id],
    )?;
    let updated = modules::get_module_by_id(&conn, row.id)?;
    let info = modules::module_info(&updated)?;
    Ok(Json(json!({"ok": true, "module": info})))
}

/// API route table. Paths use `{target}` for either a module name or numeric
/// ID; the install route is separate so it can accept a body with a URL.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/health", get(health))
        .route("/bootstrap", get(bootstrap))
        .route("/login", post(login_handler))
        .route("/register", post(register))
        .route("/logout", post(logout_handler))
        .route("/link/code", post(create_link_code_handler))
        .route("/link/redeem", post(redeem_link_code_handler))
        .route("/bot/token", get(bot_token))
        .route("/bot/link", post(bot_link))
        .route("/bot/session", post(bot_remember_session))
        .route("/bot/logout", post(bot_logout))
        .route("/bot/sessions", get(bot_sessions))
        .route("/users", post(create_user_handler).get(list_users))
        .route("/entries", get(list_entries).post(create_entry))
        .route(
            "/entries/{id}",
            get(get_entry).patch(update_entry).delete(delete_entry),
        )
        .route("/modules", get(list_modules))
        .route("/modules/{target}/manifest", get(get_module_manifest))
        .route("/modules/{target}/call", post(call_module))
        .route("/modules/{target}/invocations", get(module_invocations))
        .route("/me", get(get_me))
        .route("/subscriptions", get(list_subscriptions))
        .route(
            "/subscriptions/{target}",
            post(add_subscription).delete(remove_subscription),
        )
        .route("/modules/{target}", delete(remove_module))
        .route("/modules/{target}/update", post(update_module))
        .route("/modules/install", post(install_module))
        .route("/variables", get(list_variables).post(create_variable))
        .route("/variables/{name}", get(get_variable))
        .route(
            "/variables/{name}/subscriptions",
            get(list_variable_subscriptions)
                .post(add_variable_subscription)
                .delete(remove_variable_subscription),
        )
        .route("/events", get(list_events))
        .route("/modules/{target}/events", post(publish_event))
        .route("/feed", get(list_feed))
        .route("/puppets", get(list_puppets))
        .route("/puppets/{target}", get(get_puppet).put(update_puppet))
        .route("/puppets/{target}/move", post(move_puppet))
        .route(
            "/modules/{target}/puppet",
            get(get_puppet).put(update_puppet),
        )
        .route("/modules/{target}/puppet/move", post(move_puppet))
        .route("/modules/{target}/move", post(move_puppet))
}
