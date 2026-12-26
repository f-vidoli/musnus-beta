//! Downloading, extracting, and installing modules from URLs and archives.

use super::build::build_input;
use crate::error::AppError;
use super::manifest::{
    is_developer_manifest, manifest_from_path, module_info, resolved_entrypoint, Manifest, ModuleInfo,
};
use super::store::{copy_dir, get_module_by_id, register_module_key};
use flate2::read::GzDecoder;
use crate::auth::generate_token;
use crate::db::{now, DbPool};
use crate::state::AppState;
use rusqlite::params;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;
use tar::Archive;

const MAX_ARCHIVE_BYTES: usize = 30 * 1024 * 1024;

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
    repo_root: &Path,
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
        match build_input(&dest, manifest, repo_root) {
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
    let repo_root = app.repo_root.clone();

    let result = tokio::task::spawn_blocking(move || {
        extract_archive(&archive, &stage_path)?;
        let (src, manifest) = locate_manifest(&stage_path, effective_subdir.as_deref())?;
        install_extracted(&pool, &manifest, &src, &dest_root, &requester_owned, &repo_root)
    })
    .await
    .map_err(|_| AppError::internal("install task failed"))?;

    result
}
