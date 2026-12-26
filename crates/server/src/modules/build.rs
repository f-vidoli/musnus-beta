//! Building input modules.

use crate::error::AppError;
use super::manifest::{resolved_entrypoint, Manifest};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use wait_timeout::ChildExt;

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

pub(crate) fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit).collect();
    out.push_str("...");
    out
}
