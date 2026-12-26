//! Manifests, UI derivation, and module metadata.

use std::path::{Component, Path};

use super::store::ModuleRow;
use crate::error::AppError;
use serde::{Deserialize, Serialize};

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
                    let label = if p.label.is_empty() {
                        nice_label(&p.name)
                    } else {
                        p.label.clone()
                    };
                    let prompt = if !p.prompt.is_empty() {
                        p.prompt.clone()
                    } else if !p.description.is_empty() {
                        p.description.clone()
                    } else {
                        format!("{label}?")
                    };
                    let options = if !p.options.is_empty() {
                        p.options.clone()
                    } else {
                        match p.param_type.as_str() {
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
                        }
                    };
                    UiField {
                        name: p.name.clone(),
                        label,
                        field_type: p.param_type.clone(),
                        prompt,
                        required: p.required,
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
pub fn is_developer_manifest(manifest: &Manifest) -> bool {
    manifest.kind == "developer" || manifest.developer
}
