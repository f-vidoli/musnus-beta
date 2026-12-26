//! Module registry, manifests, building, installation, and process execution.
//!
//! Input modules are separate executables speaking newline-delimited JSON on
//! stdin/stdout. Outputs are static directories. Installation downloads a
//! capped archive, extracts it safely, builds input modules, and registers a
//! per-module API key so modules can call back into the server.

pub mod build;
pub mod install;
pub mod invoke;
pub mod manifest;
pub mod output;
pub mod store;

pub use build::build_input;
pub use install::{install, install_replace};
pub use invoke::invoke;
pub use manifest::{
    is_developer_manifest, manifest_from_path, module_info, parse_manifest_str,
    resolved_entrypoint, FunctionSpec, Manifest, ModuleInfo, ParamSpec, UiAction, UiField, UiOption,
    UiSpec,
};
pub use output::resolve_output;
pub use store::{
    ensure_modules, get_module_by_id, is_executable_input, is_hidden,
    resolve_module, row_to_module, MODULE_COLUMNS, ModuleRow,
};
