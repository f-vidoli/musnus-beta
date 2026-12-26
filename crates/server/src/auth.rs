//! API key authentication and seeding.
//!
//! Tokens are generated with a CSPRNG, shown once at creation, and stored only
//! as SHA-256 hashes. Scopes are comma-separated strings; the `admin` scope is
//! required for module rebuild/removal. Startup seeding happens only when no
//! non-module keys exist, so restarts do not rotate existing credentials.

use crate::db::DbPool;
use crate::error::AppError;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use axum::http::HeaderMap;
use rand_core::OsRng;
use rusqlite::params;
use sha2::{Digest, Sha256};
use std::path::Path;

/// Session lifetime in seconds (30 days).
const SESSION_TTL_SECS: i64 = 30 * 24 * 60 * 60;
/// Single-use Telegram link code lifetime in seconds (10 minutes).
pub const LINK_CODE_TTL_SECS: i64 = 10 * 60;
const LINK_CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
/// HttpOnly cookie used by the site for browser sessions. The API still
/// accepts bearer tokens for the bot, CLI, and other non-browser clients.
pub const SESSION_COOKIE: &str = "musns_session";
const MIN_PASSWORD_LEN: usize = 6;
const MAX_USERNAME_LEN: usize = 64;

/// Authenticated principal: the key row plus parsed scopes.
#[derive(Clone, Debug)]
pub struct Key {
    pub id: i64,
    pub label: String,
    pub scopes: Vec<String>,
    /// Some(user id) when this principal is a username/password session;
    /// None for API keys (including module keys).
    pub user_id: Option<i64>,
}

impl Key {
    /// True when this key was granted `scope`.
    pub fn has(&self, scope: &str) -> bool {
        self.scopes.iter().any(|s| s == scope)
    }

    /// True when this principal authenticated with username/password.
    pub fn is_user(&self) -> bool {
        self.user_id.is_some()
    }
}

/// SHA-256 of the token, stored in `api_keys.key_hash`.
pub fn hash_token(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))
}

/// Generate a 32-byte CSPRNG token rendered as `musns_` plus 64 hex chars.
pub fn generate_token() -> String {
    use rand::RngCore;

    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("musns_{hex}")
}

/// Generate a high-entropy session token with a distinct prefix.
pub fn generate_session_token() -> String {
    use rand::RngCore;

    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("musns_sess_{hex}")
}

fn scopes_from_csv(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(|scope| scope.trim().to_string())
        .filter(|scope| !scope.is_empty())
        .collect()
}

/// Hash a password with Argon2id and a fresh random salt.
pub fn hash_password(password: &str) -> Result<String, AppError> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|err| AppError::internal(format!("password hashing failed: {err}")))
}

/// Verify a password against an Argon2 hash. Invalid hashes fail closed.
pub fn verify_password(password: &str, encoded: &str) -> bool {
    let Ok(hash) = PasswordHash::new(encoded) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &hash)
        .is_ok()
}

/// Accept either `Authorization: Bearer <key>` or `X-API-Key: <key>`.
pub fn token_from_headers(headers: &HeaderMap) -> Option<String> {
    if let Some(value) = headers.get("authorization") {
        if let Ok(text) = value.to_str() {
            if let Some(stripped) = text.strip_prefix("Bearer ") {
                return Some(stripped.trim().to_string());
            }
            if !text.is_empty() {
                return Some(text.trim().to_string());
            }
        }
    }
    headers
        .get("x-api-key")
        .and_then(|value| value.to_str().ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .or_else(|| {
            headers
                .get("cookie")
                .and_then(|value| value.to_str().ok())
                .and_then(parse_session_cookie)
        })
}

/// Read the HttpOnly session cookie from a `Cookie` header. Cookies are
/// semicolon-separated; only the session cookie is accepted here.
fn parse_session_cookie(header: &str) -> Option<String> {
    header
        .split(';')
        .filter_map(|part| part.trim().strip_prefix(&format!("{SESSION_COOKIE}=")))
        .map(|value| value.trim().to_string())
        .find(|value| !value.is_empty())
}

/// Resolve a request token to a key, or return 403. Lookup is by hash so the
/// plaintext token is never stored or logged.
pub fn authenticate(pool: &DbPool, headers: &HeaderMap) -> Result<Key, AppError> {
    let token = token_from_headers(headers).ok_or_else(|| {
        AppError::forbidden(
            "missing API key (send Authorization: Bearer <key>, X-API-Key, or the session cookie)",
        )
    })?;
    authenticate_token(pool, &token)
}

/// Resolve a raw API key or session token to its principal.
pub fn authenticate_token(pool: &DbPool, token: &str) -> Result<Key, AppError> {
    let hash = hash_token(token);
    let conn = pool.get()?;

    let row: Option<(i64, String, String)> = conn
        .query_row(
            "SELECT id, label, scopes FROM api_keys WHERE key_hash = ?1",
            params![hash],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .ok();

    if let Some((id, label, scopes)) = row {
        return Ok(Key {
            id,
            label,
            scopes: scopes_from_csv(&scopes),
            user_id: None,
        });
    }

    // Fall back to a username/password session. The session row is joined to
    // the user so scopes come from the account, not from a client-supplied claim.
    let session: Option<(i64, String, String)> = conn
        .query_row(
            "SELECT s.user_id, u.username, u.scopes
             FROM sessions s JOIN users u ON u.id = s.user_id
             WHERE s.token_hash = ?1 AND s.expires_at > ?2",
            params![hash, crate::db::now()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .ok();

    let (user_id, username, scopes) =
        session.ok_or_else(|| AppError::forbidden("invalid API key or session"))?;
    Ok(Key {
        id: user_id,
        label: username,
        scopes: scopes_from_csv(&scopes),
        user_id: Some(user_id),
    })
}

/// Authenticate when credentials are present, otherwise return `None` for
/// public feeds. Invalid credentials still return 403 so a bad cookie is not
/// silently treated as anonymous.
pub fn authenticate_optional(pool: &DbPool, headers: &HeaderMap) -> Result<Option<Key>, AppError> {
    if token_from_headers(headers).is_none() {
        return Ok(None);
    }
    authenticate(pool, headers).map(Some)
}

/// Create a user and return a principal view of the stored row.
pub fn create_user(
    pool: &DbPool,
    username: &str,
    password: &str,
    scopes: &str,
) -> Result<Key, AppError> {
    let username = username.trim();
    if !(3..=MAX_USERNAME_LEN).contains(&username.len())
        || !username
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    {
        return Err(AppError::bad_request(
            "username must be 3-64 characters and contain only letters, numbers, '_' or '-'",
        ));
    }
    if password.len() < MIN_PASSWORD_LEN {
        return Err(AppError::bad_request(
            "password must be at least 6 characters",
        ));
    }
    let scopes = scopes.trim();
    let scopes = if scopes.is_empty() {
        "read:public,read:private,write:entries,call:modules"
    } else {
        scopes
    };

    let hash = hash_password(password)?;
    let conn = pool.get()?;
    let id: i64 = conn
        .query_row(
            "INSERT INTO users (username, password_hash, scopes, created_at) VALUES (?1, ?2, ?3, ?4) RETURNING id",
            params![username, hash, scopes, crate::db::now()],
            |row| row.get(0),
        )
        .map_err(|_| AppError::bad_request("username already exists"))?;

    Ok(Key {
        id,
        label: username.to_string(),
        scopes: scopes_from_csv(scopes),
        user_id: Some(id),
    })
}

/// Create a session for a user and return its plaintext token (stored only
/// hashed in the database).
pub fn create_session(pool: &DbPool, user_id: i64) -> Result<String, AppError> {
    let token = generate_session_token();
    let conn = pool.get()?;
    conn.execute(
        "INSERT INTO sessions (token_hash, user_id, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![
            hash_token(&token),
            user_id,
            crate::db::now(),
            crate::db::now() + SESSION_TTL_SECS
        ],
    )?;
    Ok(token)
}

/// Authenticate username/password and return the principal plus session token.
pub fn login(pool: &DbPool, username: &str, password: &str) -> Result<(Key, String), AppError> {
    let conn = pool.get()?;
    let row: Option<(i64, String, String)> = conn
        .query_row(
            "SELECT id, password_hash, scopes FROM users WHERE username = ?1",
            params![username.trim()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .ok();

    let (user_id, password_hash, scopes_csv) =
        row.ok_or_else(|| AppError::forbidden("invalid username or password"))?;
    if !verify_password(password, &password_hash) {
        return Err(AppError::forbidden("invalid username or password"));
    }

    let token = create_session(pool, user_id)?;
    let scopes = scopes_from_csv(&scopes_csv);
    Ok((
        Key {
            id: user_id,
            label: username.trim().to_string(),
            scopes,
            user_id: Some(user_id),
        },
        token,
    ))
}

/// Delete a session by plaintext token. Returns false when it did not exist.
pub fn logout(pool: &DbPool, token: &str) -> Result<bool, AppError> {
    let conn = pool.get()?;
    let affected = conn.execute(
        "DELETE FROM sessions WHERE token_hash = ?1",
        params![hash_token(token)],
    )?;
    Ok(affected > 0)
}

fn normalize_link_code(raw: &str) -> String {
    raw.chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .map(|ch| ch.to_ascii_uppercase())
        .collect()
}

/// Generate a single-use, 10-minute code (`XXXX-YYYY`) for linking a Telegram
/// chat to `user_id`. Only the SHA-256 hash of the normalized code is stored,
/// and any previous unused code for that user is replaced.
pub fn create_link_code(pool: &DbPool, user_id: i64) -> Result<(String, i64), AppError> {
    use rand::RngCore;

    let mut bytes = [0u8; 8];
    rand::rng().fill_bytes(&mut bytes);
    let raw: String = bytes
        .iter()
        .map(|b| LINK_CODE_ALPHABET[(*b as usize) % LINK_CODE_ALPHABET.len()] as char)
        .collect();
    let display = format!("{}-{}", &raw[..4], &raw[4..]);
    let now = crate::db::now();
    let expires_at = now + LINK_CODE_TTL_SECS;

    let conn = pool.get()?;
    conn.execute(
        "DELETE FROM link_codes WHERE expires_at <= ?1",
        params![now],
    )?;
    conn.execute(
        "DELETE FROM link_codes WHERE user_id = ?1",
        params![user_id],
    )?;
    conn.execute(
        "INSERT INTO link_codes (code_hash, user_id, created_at, expires_at) VALUES (?1, ?2, ?3, ?4)",
        params![hash_token(&raw), user_id, now, expires_at],
    )?;
    Ok((display, expires_at))
}

/// Atomically consume a single-use link code and return a new user session.
pub fn redeem_link_code(pool: &DbPool, raw_code: &str) -> Result<(Key, String), AppError> {
    let normalized = normalize_link_code(raw_code);
    if normalized.len() != 8 {
        return Err(AppError::bad_request("invalid link code format"));
    }
    let now = crate::db::now();
    let conn = pool.get()?;
    conn.execute(
        "DELETE FROM link_codes WHERE expires_at <= ?1",
        params![now],
    )?;
    let user_id: i64 = conn
        .query_row(
            "DELETE FROM link_codes WHERE code_hash = ?1 AND expires_at > ?2 RETURNING user_id",
            params![hash_token(&normalized), now],
            |row| row.get(0),
        )
        .map_err(|_| AppError::forbidden("invalid or expired link code"))?;
    let (username, scopes_csv): (String, String) = conn
        .query_row(
            "SELECT username, scopes FROM users WHERE id = ?1",
            params![user_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|_| AppError::forbidden("account no longer exists"))?;
    let token = create_session(pool, user_id)?;
    Ok((
        Key {
            id: user_id,
            label: username,
            scopes: scopes_from_csv(&scopes_csv),
            user_id: Some(user_id),
        },
        token,
    ))
}

/// Persist a Telegram `chat_id` → `user_id` link so the bot can restore user
/// sessions after a restart. Only the bot key (`bot:token`) may call this.
pub fn persist_telegram_chat(pool: &DbPool, chat_id: i64, user_id: i64) -> Result<(), AppError> {
    let now = crate::db::now();
    let conn = pool.get()?;
    conn.execute(
        "INSERT INTO telegram_chats (chat_id, user_id, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?3)
         ON CONFLICT(chat_id) DO UPDATE SET user_id = excluded.user_id, updated_at = excluded.updated_at",
        params![chat_id, user_id, now],
    )?;
    Ok(())
}

/// List persisted Telegram chats with their linked user IDs (no tokens).
pub fn linked_telegram_chats(pool: &DbPool) -> Result<Vec<(i64, i64, String)>, AppError> {
    let conn = pool.get()?;
    let mut statement = conn.prepare(
        "SELECT c.chat_id, c.user_id, u.username
         FROM telegram_chats c JOIN users u ON u.id = c.user_id
         ORDER BY c.chat_id",
    )?;
    let rows = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Remove a persisted Telegram chat link. Returns true when a row was deleted.
pub fn remove_telegram_chat(pool: &DbPool, chat_id: i64) -> Result<bool, AppError> {
    let conn = pool.get()?;
    let affected = conn.execute(
        "DELETE FROM telegram_chats WHERE chat_id = ?1",
        params![chat_id],
    )?;
    Ok(affected > 0)
}

/// Seed `site`, `bot`, and `admin` only when no non-module keys exist.
/// Module-owned keys are excluded so rebuilding modules does not re-seed.
/// Generated tokens are printed once and written to `keys.json` with mode 0600.
pub fn ensure_keys(pool: &DbPool, data_dir: &Path) -> anyhow::Result<Vec<(String, String)>> {
    let conn = pool.get()?;
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM api_keys WHERE label NOT LIKE 'module:%'",
        [],
        |row| row.get(0),
    )?;

    // Keep bot token retrieval available to the bot/admin keys on existing
    // installs; this is a scope migration, not a credential rotation.
    conn.execute(
        "UPDATE api_keys
         SET scopes = CASE
             WHEN instr(scopes, 'bot:token') > 0 THEN scopes
             ELSE scopes || ',bot:token'
         END
         WHERE label IN ('bot', 'admin')",
        [],
    )?;

    if count > 0 {
        return Ok(Vec::new());
    }

    let specs: [(&str, &[&str]); 3] = [
        (
            "site",
            &[
                "read:public",
                "read:private",
                "write:entries",
                "call:modules",
            ],
        ),
        (
            "bot",
            &[
                "read:public",
                "read:private",
                "write:entries",
                "call:modules",
                "bot:token",
            ],
        ),
        (
            "admin",
            &[
                "read:public",
                "read:private",
                "write:entries",
                "call:modules",
                "admin",
                "bot:token",
            ],
        ),
    ];

    let mut generated = Vec::new();
    for (label, scopes) in specs {
        let token = generate_token();
        let hash = hash_token(&token);
        conn.execute(
            "INSERT INTO api_keys (key_hash, label, scopes, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![hash, label, scopes.join(","), crate::db::now()],
        )?;
        generated.push((label.to_string(), token));
    }

    let map: serde_json::Value = serde_json::json!({
        "site": generated[0].1,
        "bot": generated[1].1,
        "admin": generated[2].1,
    });
    let path = data_dir.join("keys.json");
    std::fs::write(&path, serde_json::to_string_pretty(&map)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }

    println!();
    println!(
        "Generated API keys (shown once, also saved to {}:",
        path.display()
    );
    println!("  keep this file private; anyone with a key can use its scopes):");
    for (label, token) in &generated {
        println!("  {label}: {token}");
    }
    println!();

    Ok(generated)
}
