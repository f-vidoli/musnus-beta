//! Backup and restore of `data/` and `custom/` as a single gzip tar.

use std::path::Path;

use anyhow::{Context, Result};
use flate2::write::GzEncoder;
use flate2::Compression;
use tar::{Builder, Header};

pub fn create_archive(data: &Path, custom: &Path, output: &Path) -> Result<()> {
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = std::fs::File::create(output)
        .with_context(|| format!("cannot create {}", output.display()))?;
    let encoder = GzEncoder::new(file, Compression::default());
    let mut archive = Builder::new(encoder);
    append_dir(&mut archive, data, "data")?;
    if custom.exists() {
        append_dir(&mut archive, custom, "custom")?;
    }
    archive
        .into_inner()
        .context("finishing tar")?
        .finish()
        .context("finishing gzip")?;
    Ok(())
}

fn mode(meta: &std::fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o777
    }
    #[cfg(not(unix))]
    {
        0o644
    }
}

fn append_dir<W: std::io::Write>(
    archive: &mut Builder<W>,
    dir: &Path,
    prefix: &str,
) -> Result<()> {
    for entry in std::fs::read_dir(dir)
        .with_context(|| format!("cannot read {}", dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        let name = format!("{}/{}", prefix, entry.file_name().to_string_lossy());
        if path.is_dir() {
            append_dir(archive, &path, &name)?;
        } else if path.is_file() {
            let mut file = std::fs::File::open(&path)
                .with_context(|| format!("cannot open {}", path.display()))?;
            let meta = std::fs::metadata(&path)?;
            let mut header = Header::new_gnu();
            header.set_size(meta.len());
            header.set_mode(mode(&meta));
            header.set_cksum();
            archive
                .append_data(&mut header, &name, &mut file)
                .with_context(|| format!("cannot add {}", name))?;
        }
    }
    Ok(())
}

fn copy_dir(source: &Path, target: &Path) -> Result<()> {
    std::fs::create_dir_all(target)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let path = entry.path();
        let target_path = target.join(entry.file_name());
        if path.is_dir() {
            copy_dir(&path, &target_path)?;
        } else {
            std::fs::copy(&path, &target_path)?;
        }
    }
    Ok(())
}

fn move_dir(source: &Path, target: &Path) -> Result<()> {
    match std::fs::rename(source, target) {
        Ok(()) => Ok(()),
        Err(err) if err.raw_os_error() == Some(18) => {
            // EXDEV: the temp dir (/tmp) and the target live on different
            // filesystems. Copy across, then drop the source.
            copy_dir(source, target)?;
            std::fs::remove_dir_all(source)?;
            Ok(())
        }
        Err(err) => Err(anyhow::anyhow!(
            "cannot move {} to {}: {err}",
            source.display(),
            target.display()
        )),
    }
}

pub fn extract_archive(archive: &Path, data: &Path, custom: &Path) -> Result<()> {
    let file = std::fs::File::open(archive)
        .with_context(|| format!("cannot open {}", archive.display()))?;
    let decoder = flate2::read::GzDecoder::new(file);
    let mut tar = tar::Archive::new(decoder);
    let tmp = std::env::temp_dir().join(format!("musns-restore-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp)?;
    tar.unpack(&tmp)
        .with_context(|| format!("cannot extract {}", archive.display()))?;

    for (source, target) in [(tmp.join("data"), data), (tmp.join("custom"), custom)] {
        if source.exists() {
            if target.exists() {
                std::fs::remove_dir_all(target)
                    .with_context(|| format!("cannot remove {}", target.display()))?;
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            move_dir(&source, target)?;
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}