//! Static serving for built-in/installed output modules and site pages.
//!
//! Installed outputs take precedence over built-in ones. Paths are resolved
//! component-by-component and reject `..`/absolute paths; GET static reads are
//! served with MIME types and no-cache headers.

use crate::state::AppState;
use axum::{
    body::Body,
    extract::{Path as AxumPath, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
};
use std::path::{Component, Path, PathBuf};

/// Output module names are path components and must be simple alphanumeric
/// names (no separators, `.`/`..`, or empty).
fn is_safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Resolve a request path below `base`, rejecting parent/root components.
/// Directories resolve to their `index.html`.
fn resolve_output(base: &Path, rest: &str) -> Option<PathBuf> {
    let mut path = base.to_path_buf();
    for component in Path::new(rest.trim_start_matches('/')).components() {
        match component {
            Component::Normal(part) => path.push(part),
            Component::CurDir => {}
            Component::RootDir | Component::ParentDir | Component::Prefix(_) => return None,
        }
    }
    if path.is_dir() {
        path.push("index.html");
    }
    path.into()
}

/// Serve one file from an installed or built-in output directory.
/// Installed modules win if present, allowing an install to shadow a built-in.
fn serve(app: &AppState, name: &str, rest: &str) -> Response {
    if !is_safe_name(name) {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }

    let base = app.data_dir.join("modules").join(name);
    if !base.is_dir() {
        return (StatusCode::NOT_FOUND, "output module not found").into_response();
    }

    let Some(path) = resolve_output(&base, rest) else {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };

    // Read the whole file; outputs are small static frontends. Missing files
    // return 404 rather than leaking filesystem details.
    match std::fs::read(&path) {
        Ok(bytes) => {
            let mime = mime_guess::from_path(&path)
                .first_or_octet_stream()
                .to_string();
            (
                [
                    (header::CONTENT_TYPE, mime),
                    (header::CACHE_CONTROL, "no-cache".to_string()),
                ],
                Body::from(bytes),
            )
                .into_response()
        }
        Err(_) => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

pub async fn serve_output_root(
    State(app): State<AppState>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    serve(&app, &name, "")
}

pub async fn serve_output(
    State(app): State<AppState>,
    AxumPath((name, rest)): AxumPath<(String, String)>,
) -> Response {
    serve(&app, &name, &rest)
}

/// Serve one static site HTML page with a fixed HTML content type.
fn site_file(app: &AppState, file: &str) -> Response {
    match std::fs::read(app.site_dir.join(file)) {
        Ok(bytes) => (
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8".to_string()),
                (header::CACHE_CONTROL, "no-cache".to_string()),
            ],
            Body::from(bytes),
        )
            .into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "site page not found").into_response(),
    }
}

/// `/browse` serves the catalog page (JS loads modules from the API).
pub async fn serve_browse(State(app): State<AppState>) -> Response {
    site_file(&app, "browse.html")
}

/// `/developers` serves the developer/install page.
pub async fn serve_developers(State(app): State<AppState>) -> Response {
    site_file(&app, "developers.html")
}

/// `/login` serves the standalone sign-in page.
pub async fn serve_login(State(app): State<AppState>) -> Response {
    site_file(&app, "login.html")
}

/// `/register` serves the standalone account-creation page.
pub async fn serve_register(State(app): State<AppState>) -> Response {
    site_file(&app, "register.html")
}

/// `/feed` and `/events` are aliases for the single dashboard feed. Entries
/// are module-side; there is no separate user entry page.
pub async fn serve_events(State(app): State<AppState>) -> Response {
    site_file(&app, "index.html")
}
