//! Module registry, manifests, building, installation, and process execution.
//!
//! Input modules are separate executables speaking newline-delimited JSON on
//! stdin/stdout. Outputs are static directories. Installation downloads a
//! capped archive, extracts it safely, builds input modules, and registers a
//! per-module API key so modules can call back into the server.

use crate::auth::generate_token;
use crate::db::{now, DbPool};
use crate::error::AppError;
use crate::state::AppState;
use flate2::read::GzDecoder;
use rusqlite::{params, Connection, Row};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tar::Archive;
use wait_timeout::ChildExt;

/// Hard cap for downloaded/extracted archives (30 MiB), enforced before and
/// while reading so a remote server cannot exhaust memory or disk.
const MAX_ARCHIVE_BYTES: usize = 30 * 1024 * 1024;

/// Module manifest as stored in `modules.manifest` and shipped in archives.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub entrypoint: Option<String>,
    #[serde(default)]
    pub build: Option<BuildSpec>,
    #[serde(default)]
    pub functions: Vec<FunctionSpec>,
    #[serde(default)]
    pub ui: Option<UiSpec>,
    /// Marks a module as developer-only (runs like an input module, hidden from users).
    #[serde(default)]
    pub developer: bool,
}

/// Build configuration for an input module. The default command is
/// `cargo build --release` with a 300 second timeout.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildSpec {
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

/// A function exposed by an input module; the server passes this metadata to
/// the API/UI but the executable itself dispatches on `function`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionSpec {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub params: Vec<ParamSpec>,
}

/// Parameter metadata. Types are descriptive; the module owns parsing.
/// `label`, `prompt`, `required`, and boolean `options` get defaults when
/// omitted (see `ParamSpec::apply_defaults`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParamSpec {
    pub name: String,
    #[serde(default, rename = "type")]
    pub param_type: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default = "default_true")]
    pub required: bool,
    #[serde(default)]
    pub options: Vec<UiOption>,
}

impl ParamSpec {
    /// Fill derived defaults so every frontend sees the same field metadata.
    fn apply_defaults(&mut self) {
        if self.label.is_empty() {
            self.label = nice_label(&self.name);
        }
        if self.param_type.is_empty() {
            self.param_type = "string".to_string();
        }
        if self.prompt.is_empty() {
            self.prompt = format!("Enter {}", self.label);
        }
        if self.options.is_empty() && matches!(self.param_type.as_str(), "boolean" | "bool") {
            self.options = vec![
                UiOption {
                    value: "true".to_string(),
                    label: "Yes".to_string(),
                },
                UiOption {
                    value: "false".to_string(),
                    label: "No".to_string(),
                },
            ];
        }
    }
}

fn default_true() -> bool {
    true
}

/// Optional UI/dialogue metadata. When absent, clients derive a default flow
/// from `functions`/`params`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UiSpec {
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub actions: Vec<UiAction>,
    /// "form" (default) renders actions/fields; "conversation" delegates to `handler`.
    #[serde(default)]
    pub mode: String,
    /// Function name to call for conversation mode.
    #[serde(default)]
    pub handler: String,
    /// Action id/function to run by default when a module is opened.
    #[serde(default)]
    pub default: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiAction {
    pub id: String,
    #[serde(default)]
    pub function: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub fields: Vec<UiField>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiField {
    pub name: String,
    #[serde(default)]
    pub label: String,
    #[serde(default, rename = "type")]
    pub field_type: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default = "default_true")]
    pub required: bool,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub options: Vec<UiOption>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiOption {
    pub value: String,
    #[serde(default)]
    pub label: String,
}

/// Public module metadata returned by the API (no API key or source path).
#[derive(Debug, Clone, Serialize)]
pub struct ModuleInfo {
    pub id: i64,
    pub name: String,
    pub kind: String,
    pub version: String,
    pub description: String,
    pub entrypoint: String,
    pub enabled: bool,
    pub functions: Vec<FunctionSpec>,
    pub ui: UiSpec,
}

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

/// Parse and validate a manifest. Names/function names are restricted to
/// safe path/identifier characters, entrypoints must stay relative, and build
/// commands must not be empty. This is the trust boundary for installed code.
pub fn parse_manifest_str(text: &str) -> Result<Manifest, AppError> {
    let manifest: Manifest = serde_json::from_str(text)
        .map_err(|e| AppError::bad_request(format!("invalid manifest.json: {e}")))?;

    if !safe_name(&manifest.name) {
        return Err(AppError::bad_request(
            "manifest 'name' must be 1-64 characters of letters, numbers, '-' or '_'",
        ));
    }
    if !matches!(
        manifest.kind.as_str(),
        "input" | "output" | "puppet" | "developer"
    ) {
        return Err(AppError::bad_request(
            "manifest 'kind' must be 'input', 'output', 'puppet', or 'developer'",
        ));
    }
    if manifest.functions.iter().any(|f| !safe_fn_name(&f.name)) {
        return Err(AppError::bad_request(
            "function names may only contain letters, numbers, '-' and '_'",
        ));
    }
    if let Some(entrypoint) = &manifest.entrypoint {
        if entrypoint.is_empty() {
            if manifest.kind != "puppet" {
                return Err(AppError::bad_request(
                    "entrypoint must be a relative path without '..'",
                ));
            }
        } else if !safe_relative(entrypoint) {
            return Err(AppError::bad_request(
                "entrypoint must be a relative path without '..'",
            ));
        }
    }
    if let Some(build) = &manifest.build {
        if let Some(command) = &build.command {
            if command.trim().is_empty() {
                return Err(AppError::bad_request("build.command must not be empty"));
            }
        }
    }

    Ok(manifest)
}

/// Read and validate a manifest.json from disk.
pub fn manifest_from_path(path: &Path) -> Result<Manifest, AppError> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| AppError::bad_request(format!("cannot read {}: {e}", path.display())))?;
    parse_manifest_str(&text)
}

/// Entrypoint override or the convention: `target/release/<name>` for inputs
/// and `index.html` for outputs.
pub fn resolved_entrypoint(manifest: &Manifest) -> String {
    if manifest.kind == "puppet" {
        return String::new();
    }
    manifest.entrypoint.clone().unwrap_or_else(|| {
        if manifest.kind == "input" || manifest.kind == "developer" {
            format!("target/release/{}", manifest.name)
        } else {
            "index.html".to_string()
        }
    })
}

/// Safe single path component for module names (no separators, `.`/`..`,
/// or empty path). Reused for manifests and per-module keys.
fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Safe function name for manifests and JSON dispatch.
fn safe_fn_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Relative path without `..` components, used for entrypoints.
fn safe_relative(path: &str) -> bool {
    !path.is_empty()
        && !Path::new(path).is_absolute()
        && !Path::new(path)
            .components()
            .any(|c| matches!(c, Component::ParentDir))
}

/// Build public metadata from a row and its stored manifest.
pub fn module_info(row: &ModuleRow) -> Result<ModuleInfo, AppError> {
    let manifest: Manifest = serde_json::from_str(&row.manifest).map_err(|e| {
        AppError::internal(format!(
            "stored manifest for '{}' is invalid: {e}",
            row.name
        ))
    })?;
    let ui = manifest.ui.clone().unwrap_or_else(|| derive_ui(&manifest));

    Ok(ModuleInfo {
        id: row.id,
        name: row.name.clone(),
        kind: if row.puppet != 0 {
            "puppet".to_string()
        } else if row.developer != 0 {
            "developer".to_string()
        } else {
            row.kind.clone()
        },
        version: manifest.version,
        description: manifest.description,
        entrypoint: row.entrypoint.clone(),
        enabled: row.enabled != 0,
        functions: manifest.functions,
        ui,
    })
}

fn derive_ui(manifest: &Manifest) -> UiSpec {
    let actions = manifest
        .functions
        .iter()
        .map(|f| UiAction {
            id: f.name.clone(),
            function: f.name.clone(),
            label: nice_label(&f.name),
            description: f.description.clone(),
            fields: f
                .params
                .iter()
                .map(|p| {
                    let options = match p.param_type.as_str() {
                        "boolean" | "bool" => vec![
                            UiOption {
                                value: "true".to_string(),
                                label: "Yes".to_string(),
                            },
                            UiOption {
                                value: "false".to_string(),
                                label: "No".to_string(),
                            },
                        ],
                        _ => vec![],
                    };
                    UiField {
                        name: p.name.clone(),
                        label: nice_label(&p.name),
                        field_type: p.param_type.clone(),
                        prompt: if p.description.is_empty() {
                            format!("{}?", nice_label(&p.name))
                        } else {
                            p.description.clone()
                        },
                        required: true,
                        description: p.description.clone(),
                        options,
                    }
                })
                .collect(),
        })
        .collect();
    UiSpec {
        summary: manifest.description.clone(),
        actions,
        mode: String::new(),
        handler: String::new(),
        default: String::new(),
    }
}

fn nice_label(s: &str) -> String {
    let mut out = String::new();
    for (i, part) in s.split(['_', '-']).filter(|p| !p.is_empty()).enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let mut chars = part.chars();
        if let Some(c) = chars.next() {
            out.extend(c.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    if out.is_empty() {
        s.to_string()
    } else {
        out
    }
}

/// True for developer-only modules (declared via `kind: "developer"` or
/// `developer: true`). They run like input modules but are hidden from users.
pub fn is_developer_manifest(manifest: &Manifest) -> bool {
    manifest.kind == "developer" || manifest.developer
}

/// True for modules that must stay hidden from non-admin users (output and
/// developer modules).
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
fn register_module_key(conn: &Connection, name: &str, key: &str) -> Result<(), AppError> {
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

/// Register all modules present in `data/modules/` (default and installed
/// alike). Missing input binaries are built in place. When `--data` points
/// elsewhere, default modules are copied once on first run. All modules share
/// one storage layout and the same admin operations.
pub fn ensure_modules(app: &AppState) -> Result<(), AppError> {
    let conn = app.pool.get()?;
    let modules_dir = app.data_dir.join("modules");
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
        }
        std::fs::write(&marker, "1")?;
    }

    for entry in std::fs::read_dir(&modules_dir).map_err(|e| AppError::internal(e.to_string()))? {
        let entry = entry.map_err(|e| AppError::internal(e.to_string()))?;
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
            entrypoint = match build_input(&dest, &manifest) {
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
        upsert_module(&conn, &manifest, &dest.to_string_lossy(), &entrypoint)?;
        println!("registered {} module '{}'", manifest.kind, manifest.name);
    }

    Ok(())
}

/// Recursively copy a module directory, excluding `.git` and `target`
/// build artifacts. Symlinks/special files are rejected.
fn copy_dir(src: &Path, dst: &Path) -> Result<(), AppError> {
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

/// Build an input module in `dest` and return its entrypoint. The command runs
/// under `sh -c` with `CARGO_TARGET_DIR=dest/target`, logs to hidden files, and
/// is killed after the manifest timeout; build output is truncated in errors.
pub fn build_input(dest: &Path, manifest: &Manifest) -> Result<String, AppError> {
    let command = manifest
        .build
        .as_ref()
        .and_then(|build| build.command.clone())
        .unwrap_or_else(|| "cargo build --release".to_string());
    let timeout_secs = manifest
        .build
        .as_ref()
        .and_then(|build| build.timeout_secs)
        .unwrap_or(300);

    let stdout_path = dest.join(".build.stdout");
    let stderr_path = dest.join(".build.stderr");
    std::fs::File::create(&stdout_path)?;
    std::fs::File::create(&stderr_path)?;

    let mut child = std::process::Command::new("sh")
        .arg("-c")
        .arg(&command)
        .current_dir(dest)
        .env("CARGO_TERM_COLOR", "never")
        .env("CARGO_TARGET_DIR", dest.join("target"))
        .stdin(Stdio::null())
        .stdout(Stdio::from(std::fs::File::create(&stdout_path)?))
        .stderr(Stdio::from(std::fs::File::create(&stderr_path)?))
        .spawn()
        .map_err(|e| AppError::internal(format!("failed to run build command '{command}': {e}")))?;

    match child.wait_timeout(Duration::from_secs(timeout_secs)) {
        Ok(Some(status)) => {
            let stdout = std::fs::read_to_string(&stdout_path).unwrap_or_default();
            let stderr = std::fs::read_to_string(&stderr_path).unwrap_or_default();
            let _ = std::fs::remove_file(&stdout_path);
            let _ = std::fs::remove_file(&stderr_path);

            if status.success() {
                Ok(resolved_entrypoint(manifest))
            } else {
                let mut output = stdout;
                output.push_str(&stderr);
                let output = output.trim();
                let detail = if output.is_empty() {
                    "no build output".to_string()
                } else {
                    truncate(output, 4000)
                };
                Err(AppError::bad_gateway(format!(
                    "build failed for '{}' with {command}: {detail}",
                    manifest.name
                )))
            }
        }
        Ok(None) => {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(&stdout_path);
            let _ = std::fs::remove_file(&stderr_path);
            Err(AppError::bad_gateway(format!(
                "build timed out after {timeout_secs}s for '{}'",
                manifest.name
            )))
        }
        Err(err) => Err(AppError::internal(format!("build runner error: {err}"))),
    }
}

fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit).collect();
    out.push_str("...");
    out
}

/// Parsed GitHub repository/reference/subdirectory from an install URL.
struct GithubRef {
    owner: String,
    repo: String,
    git_ref: Option<String>,
    subdir: Option<String>,
}

/// Recognize `github.com/<owner>/<repo>[/tree/<ref>[/<subdir>]]` and return
/// the parts needed to build the API tarball URL. Returns `None` for direct
/// URLs or unsupported `blob` links.
fn parse_github(url: &str) -> Option<GithubRef> {
    let clean = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .trim_end_matches(".git")
        .trim_end_matches('/');

    let rest = clean
        .strip_prefix("https://github.com/")
        .or_else(|| clean.strip_prefix("http://github.com/"))
        .or_else(|| clean.strip_prefix("https://www.github.com/"))?;

    let parts: Vec<&str> = rest.split('/').collect();
    if parts.len() < 2 {
        return None;
    }

    let owner = parts[0];
    let repo = parts[1];
    let mut index = 2;
    let mut git_ref = None;
    let mut subdir = None;

    if index < parts.len() && matches!(parts[index], "tree" | "tag" | "commit") {
        git_ref = parts.get(index + 1).map(|value| value.to_string());
        index += 2;
        if index < parts.len() {
            subdir = Some(parts[index..].join("/"));
        }
    } else if index < parts.len() && parts[index] == "blob" {
        return None;
    }

    Some(GithubRef {
        owner: owner.to_string(),
        repo: repo.to_string(),
        git_ref,
        subdir,
    })
}

/// Turn a GitHub URL into the API tarball URL; direct URLs are unchanged.
fn download_url(url: &str) -> String {
    match parse_github(url) {
        Some(github) => match github.git_ref {
            Some(reference) => format!(
                "https://api.github.com/repos/{}/{}/tarball/{reference}",
                github.owner, github.repo
            ),
            None => format!(
                "https://api.github.com/repos/{}/{}/tarball",
                github.owner, github.repo
            ),
        },
        None => url.to_string(),
    }
}

/// Download an archive to `dest`. `file://` is copied locally after a size
/// check; remote downloads run in `spawn_blocking` so the async reactor is not
/// blocked during a slow or large transfer.
async fn download_archive(url: &str, dest: &Path) -> Result<(), AppError> {
    let resolved = download_url(url);

    if let Some(path) = resolved.strip_prefix("file://") {
        let len = std::fs::metadata(path)?.len();
        if len > MAX_ARCHIVE_BYTES as u64 {
            return Err(AppError::bad_request(format!(
                "archive is too large (maximum {MAX_ARCHIVE_BYTES} bytes)"
            )));
        }
        std::fs::copy(path, dest)?;
        return Ok(());
    }

    let resolved = resolved.to_string();
    let dest = dest.to_path_buf();
    tokio::task::spawn_blocking(move || download_archive_blocking(&resolved, &dest))
        .await
        .map_err(|err| AppError::bad_gateway(format!("download task failed: {err}")))?
}

/// Blocking HTTPS download with native TLS, a 120s timeout, and a hard read
/// cap. Reading one byte past the limit lets us reject oversized bodies
/// without writing a partial archive.
fn download_archive_blocking(url: &str, dest: &Path) -> Result<(), AppError> {
    let connector = native_tls::TlsConnector::new()
        .map_err(|err| AppError::bad_gateway(format!("TLS initialization failed: {err}")))?;
    let agent = ureq::AgentBuilder::new()
        .tls_connector(std::sync::Arc::new(connector))
        .build();

    let response = match agent.get(url).timeout(Duration::from_secs(120)).call() {
        Ok(response) => response,
        Err(ureq::Error::Status(status, _)) => {
            return Err(AppError::bad_gateway(format!(
                "download returned HTTP {status} for {url}"
            )))
        }
        Err(ureq::Error::Transport(err)) => {
            return Err(AppError::bad_gateway(format!("download failed: {err}")))
        }
    };

    let mut bytes = Vec::new();
    response
        .into_reader()
        .take((MAX_ARCHIVE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|err| AppError::bad_gateway(format!("download read failed: {err}")))?;

    if bytes.len() > MAX_ARCHIVE_BYTES {
        return Err(AppError::bad_request(format!(
            "archive is too large (maximum {MAX_ARCHIVE_BYTES} bytes)"
        )));
    }

    std::fs::write(dest, bytes)?;
    Ok(())
}

/// Detect gzip by magic bytes so plain tar archives are also accepted.
fn is_gzip(path: &Path) -> bool {
    std::fs::File::open(path)
        .and_then(|mut file| {
            let mut magic = [0u8; 2];
            file.read_exact(&mut magic)?;
            Ok(magic == [0x1f, 0x8b])
        })
        .unwrap_or(false)
}

/// Extract a gzip or plain tar archive, rejecting entries containing `..`
/// before writing anything. `unpack_in` keeps paths below `dest`.
fn extract_archive(archive: &Path, dest: &Path) -> Result<(), AppError> {
    std::fs::create_dir_all(dest)?;
    let file = std::fs::File::open(archive)?;
    let reader: Box<dyn Read> = if is_gzip(archive) {
        Box::new(GzDecoder::new(file))
    } else {
        Box::new(file)
    };

    let mut archive = Archive::new(reader);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        if path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
        {
            return Err(AppError::bad_request(
                "archive contains a path traversal entry",
            ));
        }
        entry.unpack_in(dest)?;
    }
    Ok(())
}

/// Find the module manifest: explicit subdir first, then the archive root,
/// then shallow subdirectories (depth 3). The first manifest found wins.
fn locate_manifest(root: &Path, subdir: Option<&str>) -> Result<(PathBuf, Manifest), AppError> {
    let mut candidates: Vec<PathBuf> = Vec::new();

    if let Some(subdir) = subdir {
        candidates.push(root.join(subdir));
        if let Ok(entries) = std::fs::read_dir(root) {
            for entry in entries.flatten() {
                candidates.push(entry.path().join(subdir));
            }
        }
    }
    candidates.push(root.to_path_buf());

    fn walk(dir: &Path, depth: usize, candidates: &mut Vec<PathBuf>) {
        if depth == 0 {
            return;
        }
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    candidates.push(path.clone());
                    walk(&path, depth - 1, candidates);
                }
            }
        }
    }
    walk(root, 3, &mut candidates);

    for candidate in candidates {
        let manifest_path = candidate.join("manifest.json");
        if manifest_path.is_file() {
            let manifest = manifest_from_path(&manifest_path)?;
            return Ok((candidate, manifest));
        }
    }

    Err(AppError::bad_request(
        "no manifest.json found in the archive; put one in the module folder",
    ))
}

/// Copy an extracted module into place, build input modules, validate output
/// entrypoints, register the module key, and insert the row. On build/validation
/// failure the copied directory is removed so failed installs leave no debris.
fn install_extracted(
    pool: &DbPool,
    manifest: &Manifest,
    src: &Path,
    dest_root: &Path,
    requester: &str,
) -> Result<ModuleInfo, AppError> {
    let dest = dest_root.join(&manifest.name);
    if dest.exists() {
        return Err(AppError::bad_request(format!(
            "a module named '{}' is already installed",
            manifest.name
        )));
    }

    std::fs::create_dir_all(dest_root)?;
    copy_dir(src, &dest)?;

    let is_dev = is_developer_manifest(manifest);
    let is_exec = manifest.kind == "input" || manifest.kind == "developer";
    let entrypoint = if manifest.kind == "puppet" {
        String::new()
    } else if is_exec {
        match build_input(&dest, manifest) {
            Ok(entrypoint) => entrypoint,
            Err(err) => {
                let _ = std::fs::remove_dir_all(&dest);
                return Err(err);
            }
        }
    } else {
        let entrypoint = resolved_entrypoint(manifest);
        if !dest.join(&entrypoint).is_file() {
            let _ = std::fs::remove_dir_all(&dest);
            return Err(AppError::bad_request(format!(
                "output module '{}' is missing entrypoint '{}'",
                manifest.name, entrypoint
            )));
        }
        entrypoint
    };

    let api_key = if is_exec {
        generate_token()
    } else {
        String::new()
    };

    let conn = pool.get()?;
    if !api_key.is_empty() {
        register_module_key(&conn, &manifest.name, &api_key)?;
    }
    let stored_kind = if manifest.kind == "puppet" || manifest.kind == "developer" {
        "input"
    } else {
        manifest.kind.as_str()
    };
    conn.execute(
        "INSERT INTO modules (name, kind, source, manifest, entrypoint, api_key, enabled, puppet, developer, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7, ?8, ?9)",
        params![
            manifest.name,
            stored_kind,
            dest.to_string_lossy(),
            serde_json::to_string(manifest)?,
            entrypoint,
            api_key,
            if manifest.kind == "puppet" { 1 } else { 0 },
            if is_dev { 1 } else { 0 },
            now(),
        ],
    )?;

    let row = get_module_by_id(&conn, conn.last_insert_rowid())?;
    let info = module_info(&row)?;
    let source = if requester.is_empty() {
        "archive".to_string()
    } else {
        format!("key: {requester}")
    };
    println!(
        "installed {} module '{}' from {source}",
        manifest.kind, manifest.name
    );

    Ok(info)
}

/// Install from URL: download into a temporary directory under `data/`,
/// extract, locate the manifest, and install. The temp directory is removed
/// automatically; the final module directory is the only persistent artifact.
pub async fn install(
    app: &AppState,
    url: &str,
    subdir: Option<&str>,
    requester: &str,
) -> Result<ModuleInfo, AppError> {
    let tmp = tempfile::tempdir_in(&app.data_dir)
        .map_err(|e| AppError::internal(format!("cannot create temp dir: {e}")))?;
    let archive = tmp.path().join("archive.tar.gz");
    download_archive(url, &archive).await?;

    let stage = tmp.path().join("stage");
    std::fs::create_dir_all(&stage)?;

    let github = parse_github(url);
    let effective_subdir = subdir
        .map(str::to_string)
        .or_else(|| github.as_ref().and_then(|item| item.subdir.clone()));
    let stage_path = stage.clone();
    let dest_root = app.data_dir.join("modules");
    let requester_owned = requester.to_string();
    let pool = app.pool.clone();

    let result = tokio::task::spawn_blocking(move || {
        extract_archive(&archive, &stage_path)?;
        let (src, manifest) = locate_manifest(&stage_path, effective_subdir.as_deref())?;
        install_extracted(&pool, &manifest, &src, &dest_root, &requester_owned)
    })
    .await
    .map_err(|_| AppError::internal("install task failed"))?;

    result
}

/// Normalized output envelope attached to `/api/modules/{target}/call`.
///
/// Input modules choose one of three output modes by adding an `output` object
/// (or shorthand `abstract` / `outputs` keys) to their `data`:
///
/// - `fallback` (default): plain JSON `data`, formatted generically by each
///   frontend. Existing modules need no changes.
/// - `abstract`: a frontend-neutral description (`data.output.abstract` or
///   `data.abstract`) that output modules translate into their own UI.
/// - `output-dependent`: native payloads keyed by output module name
///   (`data.output.outputs` or `data.outputs`, e.g. `site`, `telegram`). When
///   the caller declares a `frontend`, `payload` is narrowed to that frontend.
pub fn resolve_output(data: &Value, frontend: Option<&str>) -> Value {
    let spec = data.get("output").and_then(Value::as_object);
    let mode = spec
        .and_then(|s| s.get("mode"))
        .or_else(|| data.get("mode"))
        .and_then(Value::as_str)
        .unwrap_or("");

    if mode.eq_ignore_ascii_case("abstract")
        || spec.and_then(|s| s.get("abstract")).is_some()
        || data.get("abstract").is_some()
    {
        let abstract_value = spec
            .and_then(|s| s.get("abstract"))
            .or_else(|| data.get("abstract"))
            .cloned()
            .unwrap_or_else(|| Value::Object(spec.cloned().unwrap_or_default()));
        return json!({ "mode": "abstract", "abstract": abstract_value });
    }

    if mode.eq_ignore_ascii_case("output-dependent")
        || spec.and_then(|s| s.get("outputs")).is_some()
        || data.get("outputs").is_some()
    {
        let outputs = spec
            .and_then(|s| s.get("outputs"))
            .or_else(|| data.get("outputs"))
            .cloned()
            .unwrap_or(Value::Null);
        let selected = frontend
            .filter(|name| !name.is_empty())
            .and_then(|name| outputs.get(name))
            .cloned()
            .unwrap_or(Value::Null);
        return json!({
            "mode": "output-dependent",
            "frontend": frontend.filter(|name| !name.is_empty()),
            "outputs": outputs,
            "payload": selected,
        });
    }

    json!({ "mode": "fallback", "payload": data })
}

/// Append an invocation log row. Logging failures are intentionally
/// ignored so a failed audit insert cannot fail the module call itself.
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

    let mut child = std::process::Command::new(&executable)
        .current_dir(&dir)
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
        use std::io::Write;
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
