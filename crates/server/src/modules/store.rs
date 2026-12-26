//! Module rows, lookup, registration, and startup reconciliation.

use crate::auth::generate_token;
use super::build::build_input;
use crate::db::now;
use crate::state::AppState;
use crate::error::AppError;
use super::manifest::{
    is_developer_manifest, manifest_from_path, resolved_entrypoint, Manifest,
};
use rusqlite::{params, Connection, Row};
use std::path::Path;

/// Internal module row, including the source path and per-module API key.
#[derive(Clone)]
pub struct ModuleRow {
    pub id: i64,
    pub name: String,
    pub kind: String,
    pub source: String,
    pub manifest: String,
    pub entrypoint: String,
    pub api_key: String,
    pub enabled: i64,
    pub puppet: i64,
    pub developer: i64,
    #[allow(dead_code)]
    pub created_at: i64,
}

/// Map the fixed module query columns to `ModuleRow` (column order matters).
pub fn row_to_module(row: &Row<'_>) -> rusqlite::Result<ModuleRow> {
    Ok(ModuleRow {
        id: row.get(0)?,
        name: row.get(1)?,
        kind: row.get(2)?,
        source: row.get(3)?,
        manifest: row.get(4)?,
        entrypoint: row.get(5)?,
        api_key: row.get(6)?,
        enabled: row.get(7)?,
        puppet: row.get(8)?,
        developer: row.get(9)?,
        created_at: row.get(10)?,
    })
}

/// Single source of truth for module column order in `row_to_module` and the
/// `resolve_module`/`get_module_by_id` queries. `puppet` marks manifest-only
/// modules and `developer` marks hidden executable modules; their stored kind
/// may still be `input`.
pub const MODULE_COLUMNS: &str =
    "id, name, kind, source, manifest, entrypoint, api_key, enabled, puppet, developer, created_at";
pub fn is_hidden(row: &ModuleRow) -> bool {
    row.kind == "output" || row.developer != 0
}

/// True only for manifest input/developer modules with an executable. Puppets
/// have `puppet = 1` and are controlled through the API, never spawned.
pub fn is_executable_input(row: &ModuleRow) -> bool {
    row.puppet == 0 && row.kind == "input"
}

/// Resolve a module by numeric ID or by name. Numeric targets are treated as
/// IDs; everything else is a name.
pub fn resolve_module(conn: &Connection, target: &str) -> Result<ModuleRow, AppError> {
    if let Ok(id) = target.parse::<i64>() {
        conn.query_row(
            &format!("SELECT {MODULE_COLUMNS} FROM modules WHERE id = ?1"),
            params![id],
            row_to_module,
        )
        .map_err(|_| AppError::not_found("module not found"))
    } else {
        conn.query_row(
            &format!("SELECT {MODULE_COLUMNS} FROM modules WHERE name = ?1"),
            params![target],
            row_to_module,
        )
        .map_err(|_| AppError::not_found("module not found"))
    }
}

/// Fetch a module row by primary key.
pub fn get_module_by_id(conn: &Connection, id: i64) -> Result<ModuleRow, AppError> {
    conn.query_row(
        &format!("SELECT {MODULE_COLUMNS} FROM modules WHERE id = ?1"),
        params![id],
        row_to_module,
    )
    .map_err(|_| AppError::not_found("module not found"))
}

/// (Re)create the per-module API key. Input modules get broad API scopes but
/// never the admin scope; the label is namespaced as `module:<name>`.
pub(crate) fn register_module_key(conn: &Connection, name: &str, key: &str) -> Result<(), AppError> {
    let label = format!("module:{name}");
    conn.execute("DELETE FROM api_keys WHERE label = ?1", params![label])?;
    conn.execute(
        "INSERT INTO api_keys (key_hash, label, scopes, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![
            crate::auth::hash_token(key),
            label,
            "read:public,read:private,write:entries,call:modules,read:variables,write:variables",
            now()
        ],
    )?;
    Ok(())
}

/// Insert or update a module row. Input modules get a fresh key; an existing
/// key is preserved when the upsert supplies an empty key (outputs).
fn upsert_module(
    conn: &Connection,
    manifest: &Manifest,
    source: &str,
    entrypoint: &str,
) -> Result<(), AppError> {
    let is_dev = is_developer_manifest(manifest);
    let is_exec = manifest.kind == "input" || manifest.kind == "developer";
    let api_key = if is_exec {
        generate_token()
    } else {
        String::new()
    };
    if !api_key.is_empty() {
        register_module_key(conn, &manifest.name, &api_key)?;
    }

    let stored_kind = if manifest.kind == "puppet" || manifest.kind == "developer" {
        "input"
    } else {
        manifest.kind.as_str()
    };
    conn.execute(
            "INSERT INTO modules (name, kind, source, manifest, entrypoint, api_key, enabled, puppet, developer, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7, ?8, ?9)
             ON CONFLICT(name) DO UPDATE SET
                 kind = excluded.kind,
                 source = excluded.source,
                 manifest = excluded.manifest,
                 entrypoint = excluded.entrypoint,
                 api_key = CASE WHEN excluded.api_key = '' THEN modules.api_key ELSE excluded.api_key END,
                 enabled = 1,
                 puppet = excluded.puppet,
                 developer = excluded.developer",
            params![
                manifest.name,
                stored_kind,
                source,
                serde_json::to_string(manifest)?,
                entrypoint,
                api_key,
                if manifest.kind == "puppet" { 1 } else { 0 },
                if is_dev { 1 } else { 0 },
                now(),
            ],
        )?;

    Ok(())
}
pub async fn ensure_modules(app: &AppState) -> Result<(), AppError> {
    let conn = app.pool.get()?;
    let modules_dir = app.modules_dir.clone();
    std::fs::create_dir_all(&modules_dir)?;

    let defaults = app.repo_root.join("data").join("modules");
    let marker = app.data_dir.join(".seeded");
    if defaults.is_dir() && defaults != modules_dir && !marker.exists() {
        for entry in std::fs::read_dir(&defaults).map_err(|e| AppError::internal(e.to_string()))? {
            let entry = entry.map_err(|e| AppError::internal(e.to_string()))?;
            if !entry.path().join("manifest.json").is_file() {
                continue;
            }
            copy_dir(&entry.path(), &modules_dir.join(entry.file_name()))?;
            // Some built-in modules carry an empty sdk/rust stub. Fill it from
            // this checkout so their relative SDK path builds from --data.
            let stub = modules_dir.join(entry.file_name()).join("sdk/rust");
            if !stub.join("Cargo.toml").is_file() {
                let _ = std::fs::remove_dir_all(&stub);
                copy_dir(&app.repo_root.join("sdk/rust"), &stub)?;
            }
        }
        std::fs::write(&marker, "1")?;
    }

    // Custom modules override built-ins with the same name on every start.
    let custom_modules = app.custom_dir.join("modules");
    if custom_modules.is_dir() {
        for entry in std::fs::read_dir(&custom_modules).map_err(|e| AppError::internal(e.to_string()))? {
            let entry = entry.map_err(|e| AppError::internal(e.to_string()))?;
            if !entry.path().join("manifest.json").is_file() {
                continue;
            }
            let dest = modules_dir.join(entry.file_name());
            let _ = std::fs::remove_dir_all(&dest);
            copy_dir(&entry.path(), &dest)?;
        }
    }

    for entry in std::fs::read_dir(&modules_dir).map_err(|e| AppError::internal(e.to_string()))? {
        let entry = entry.map_err(|e| AppError::internal(e.to_string()))?;
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let manifest_path = entry.path().join("manifest.json");
        if !manifest_path.is_file() {
            continue;
        }
        let manifest = match manifest_from_path(&manifest_path) {
            Ok(manifest) => manifest,
            Err(err) => {
                eprintln!("warning: skipping {}: {err}", manifest_path.display());
                continue;
            }
        };
        if !matches!(
            manifest.kind.as_str(),
            "input" | "output" | "puppet" | "developer"
        ) {
            continue;
        }
        let dest = entry.path();
        let mut entrypoint = resolved_entrypoint(&manifest);
        if manifest.kind == "puppet" {
            entrypoint.clear();
        } else if (manifest.kind == "input" || manifest.kind == "developer")
            && !dest.join(&entrypoint).is_file()
        {
            println!("building {} module '{}'...", manifest.kind, manifest.name);
            entrypoint = match build_input(&dest, &manifest, &app.repo_root).await {
                Ok(path) => path,
                Err(err) => {
                    eprintln!("warning: could not build {}: {err}", manifest.name);
                    continue;
                }
            };
        }
        if manifest.kind == "output" && !dest.join(&entrypoint).is_file() {
            eprintln!(
                "warning: output module '{}' is missing entrypoint '{}'",
                manifest.name, entrypoint
            );
            continue;
        }
        if (manifest.kind == "input" || manifest.kind == "developer")
            && dest.join(&entrypoint).is_file()
        {
            super::build::ensure_executable(&dest.join(&entrypoint))?;
        }
        upsert_module(&conn, &manifest, &dest.to_string_lossy(), &entrypoint)?;
        println!("registered {} module '{}'", manifest.kind, manifest.name);
    }

    Ok(())
}

/// Recursively copy a module directory, excluding `.git` and `target`
/// build artifacts. Symlinks/special files are rejected.
pub(crate) fn copy_dir(src: &Path, dst: &Path) -> Result<(), AppError> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".git" || name == "target" {
            continue;
        }
        let file_type = entry.file_type()?;
        let target = dst.join(&name);
        if file_type.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else if file_type.is_file() {
            std::fs::copy(entry.path(), &target)?;
        } else {
            return Err(AppError::bad_request(format!(
                "unsupported file type in module: {}",
                name.to_string_lossy()
            )));
        }
    }
    Ok(())
}
