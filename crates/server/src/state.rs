//! Request-state shared by all Axum handlers.
//!
//! The pool is the only database handle; paths let module execution locate
//! installed sources, and `api_url` is injected into child processes so modules
//! can call back without embedding a host in their manifest.

use crate::db::DbPool;
use std::path::PathBuf;

/// Clonable request state (the pool itself is cheaply cloneable).
#[derive(Clone)]
pub struct AppState {
    pub pool: DbPool,
    /// Directory holding installed modules and temporary install archives.
    pub data_dir: PathBuf,
    /// Directory holding installed modules (defaults to `<data>/modules`).
    pub modules_dir: PathBuf,
    /// Community custom folder (modules, style, bot replies).
    pub custom_dir: PathBuf,
    /// Repository root.
    pub repo_root: PathBuf,
    /// Directory containing the static site HTML/JS/CSS.
    pub site_dir: PathBuf,
    /// Public base URL injected into input modules for API callbacks.
    pub api_url: String,
    /// Telegram bot token held by SnuS; exposed only to bot:token/admin keys.
    pub bot_token: String,
    /// Telegram bot username (without `@`), used for `t.me` deep links.
        pub bot_username: String,
    /// Public community settings (name, logo, accent, language, registration).
    pub settings: crate::settings::Settings,
}
