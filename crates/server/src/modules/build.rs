//! Building input modules.

use crate::error::AppError;
use super::manifest::{resolved_entrypoint, Manifest};
use std::path::Path;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::process::Stdio;
use std::time::Duration;
use wait_timeout::ChildExt;

/// Make an executable bit set on Unix. Deployments that run a script module
/// need this even when the archive lost the mode.
pub(crate) fn ensure_executable(path: &Path) -> Result<(), AppError> {
    #[cfg(unix)]
    {
        let mut permissions = std::fs::metadata(path)?.permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions)?;
    }
    Ok(())
}

/// A module copied into the data directory may have a relative path dependency
/// on musns-sdk that was correct next to the source tree but not there. Point
/// it at the SDK bundled with this server checkout.
fn ensure_sdk_dependency(dest: &Path, repo_root: &Path) {
    let manifest = dest.join("Cargo.toml");
    let Ok(text) = std::fs::read_to_string(&manifest) else {
        return;
    };
    if !text.contains("musns-sdk") {
        return;
    }
    let Some(line) = text
        .lines()
        .find(|line| line.contains("musns-sdk") && line.contains("path"))
    else {
        return;
    };
    let Some(start) = line.find("path = \"").map(|index| index + "path = \"".len()) else {
        return;
    };
    let Some(relative_len) = line[start..].find('"') else {
        return;
    };
    let relative = &line[start..start + relative_len];
    let local = dest.join(relative);
    let inside = !relative.starts_with('/') && !relative.split('/').any(|part| part == "..");
    if inside {
        // Replace a stub/old SDK next to the module so builds use this
        // checkout's musns-sdk; the manifest path already points here.
        let _ = std::fs::remove_dir_all(&local);
        let _ = copy_sdk(&repo_root.join("sdk/rust"), &local);
    } else if !local.join("Cargo.toml").is_file() {
        let absolute = repo_root.join("sdk/rust");
        let rewritten = text.replacen(
            &format!("path = \"{relative}\""),
            &format!("path = \"{}\"", absolute.display()),
            1,
        );
        let _ = std::fs::write(manifest, rewritten);
    }
}

fn copy_sdk(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        if entry.path().is_dir() {
            copy_sdk(&entry.path(), &target)?;
        } else {
            std::fs::copy(&entry.path(), &target)?;
        }
    }
    Ok(())
}

fn build_command(manifest: &Manifest, dest: &Path, repo_root: &Path) -> Option<String> {
    // A seeded or installed module may carry an empty sdk/rust stub; point its
    // dependency at the SDK in this checkout before building.
    ensure_sdk_dependency(dest, repo_root);
    let configured = manifest
        .build
        .as_ref()
        .and_then(|build| build.command.clone());
    if configured.is_some() || !dest.join("Cargo.toml").is_file() {
        return configured;
    }
    let mut command = "cargo build --release".to_string();
    // Modules may declare musns-sdk as a git dependency. Patch it to the SDK
    // in this checkout so builds work from a --data directory and without a
    // published SDK version.
    let cargo_toml = std::fs::read_to_string(dest.join("Cargo.toml")).unwrap_or_default();
    if cargo_toml.contains("musns-sdk") && cargo_toml.contains("git") {
        let sdk = repo_root.join("sdk/rust");
        command.push_str(&format!(
            " --config 'patch.\"https://github.com/f-vidoli/musnus-beta\".musns-sdk.path=\"{}\"'",
            sdk.display()
        ));
    }
    Some(command)
}

pub fn build_input(
    dest: &Path,
    manifest: &Manifest,
    repo_root: &Path,
) -> Result<String, AppError> {
    ensure_sdk_dependency(dest, repo_root);
    let entrypoint = resolved_entrypoint(manifest);
    let timeout_secs = manifest
        .build
        .as_ref()
        .and_then(|build| build.timeout_secs)
        .unwrap_or(300);
    let Some(command) = build_command(manifest, dest, repo_root) else {
        let path = dest.join(&entrypoint);
        if !path.is_file() {
            return Err(AppError::bad_gateway(format!(
                "entrypoint '{}' for script module '{}' does not exist in {}",
                entrypoint,
                manifest.name,
                dest.display()
            )));
        }
        ensure_executable(&path)?;
        return Ok(entrypoint);
    };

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
                let path = dest.join(&entrypoint);
                if !path.is_file() {
                    return Err(AppError::bad_gateway(format!(
                        "build succeeded for '{}' but entrypoint '{}' is missing in {}",
                        manifest.name,
                        entrypoint,
                        dest.display()
                    )));
                }
                ensure_executable(&path)?;
                Ok(entrypoint)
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
