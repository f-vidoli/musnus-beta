//! SQLite pool and schema initialization.

use r2d2::Pool;
use r2d2_sqlite::SqliteConnectionManager;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub type DbPool = Pool<SqliteConnectionManager>;

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

pub fn init(path: &Path) -> anyhow::Result<DbPool> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let manager = SqliteConnectionManager::file(path)
        .with_init(|conn| conn.busy_timeout(std::time::Duration::from_secs(5)));
    let pool = Pool::builder().max_size(8).build(manager)?;
    let conn = pool.get()?;
    conn.execute_batch(
        r#"
        PRAGMA journal_mode = WAL;
        PRAGMA foreign_keys = ON;

        CREATE TABLE IF NOT EXISTS users (
            id            INTEGER PRIMARY KEY AUTOINCREMENT,
            username      TEXT NOT NULL UNIQUE,
            password_hash TEXT NOT NULL,
            scopes        TEXT NOT NULL DEFAULT '',
            created_at    INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS sessions (
            token_hash TEXT PRIMARY KEY,
            user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            created_at INTEGER NOT NULL,
            expires_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS link_codes (
            code_hash  TEXT PRIMARY KEY,
            user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            created_at INTEGER NOT NULL,
            expires_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS telegram_chats (
            chat_id    INTEGER PRIMARY KEY,
            user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS entries (
            id         INTEGER PRIMARY KEY AUTOINCREMENT,
            title      TEXT NOT NULL,
            body       TEXT NOT NULL DEFAULT '',
            visibility TEXT NOT NULL DEFAULT 'public' CHECK (visibility IN ('public','private')),
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS api_keys (
            id         INTEGER PRIMARY KEY AUTOINCREMENT,
            key_hash   TEXT NOT NULL UNIQUE,
            label      TEXT NOT NULL,
            scopes     TEXT NOT NULL DEFAULT '',
            created_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS modules (
            id         INTEGER PRIMARY KEY AUTOINCREMENT,
            name       TEXT NOT NULL UNIQUE,
            kind       TEXT NOT NULL CHECK (kind IN ('input','output','puppet')),
            source     TEXT NOT NULL DEFAULT '',
            manifest   TEXT NOT NULL DEFAULT '{}',
            entrypoint TEXT NOT NULL DEFAULT '',
            api_key    TEXT NOT NULL DEFAULT '',
            enabled    INTEGER NOT NULL DEFAULT 1,
            puppet     INTEGER NOT NULL DEFAULT 0,
            developer  INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS subscriptions (
            key_id     INTEGER NOT NULL REFERENCES api_keys(id) ON DELETE CASCADE,
            module_id  INTEGER NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
            created_at INTEGER NOT NULL,
            PRIMARY KEY (key_id, module_id)
        );

        CREATE TABLE IF NOT EXISTS user_subscriptions (
            user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            module_id  INTEGER NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
            created_at INTEGER NOT NULL,
            PRIMARY KEY (user_id, module_id)
        );

        CREATE TABLE IF NOT EXISTS variables (
            id         INTEGER PRIMARY KEY AUTOINCREMENT,
            name       TEXT NOT NULL UNIQUE,
            value      TEXT NOT NULL DEFAULT '',
            updated_by TEXT NOT NULL DEFAULT '',
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS variable_subscriptions (
            id            INTEGER PRIMARY KEY AUTOINCREMENT,
            variable_id   INTEGER NOT NULL REFERENCES variables(id) ON DELETE CASCADE,
            module_id     INTEGER NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
            function_name TEXT NOT NULL,
            created_at    INTEGER NOT NULL,
            UNIQUE (variable_id, module_id, function_name)
        );

        CREATE TABLE IF NOT EXISTS invocations (
            id            INTEGER PRIMARY KEY AUTOINCREMENT,
            module_id     INTEGER NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
            function_name TEXT NOT NULL,
            ok            INTEGER NOT NULL,
            error         TEXT,
            created_at    INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS puppet_states (
            module_id  INTEGER PRIMARY KEY REFERENCES modules(id) ON DELETE CASCADE,
            data       TEXT NOT NULL DEFAULT '{}',
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS feed_entries (
            id           INTEGER PRIMARY KEY AUTOINCREMENT,
            module_id    INTEGER NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
            title        TEXT NOT NULL DEFAULT '',
            body         TEXT NOT NULL DEFAULT '',
            format       TEXT NOT NULL DEFAULT 'markdown',
            published_at INTEGER NOT NULL
        );
        "#,
    )?;
    // Migrate existing databases that were created before the `developer` flag.
    let has_developer: bool = conn
        .prepare("PRAGMA table_info(modules)")?
        .query_map([], |row| row.get::<_, String>(1))?
        .filter_map(Result::ok)
        .any(|name| name == "developer");
    if !has_developer {
        conn.execute(
            "ALTER TABLE modules ADD COLUMN developer INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    Ok(pool)
}
