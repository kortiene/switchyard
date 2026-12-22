//! Durable file writes: fsync the data, then the directory entry.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// Flush the directory entry changes of `dir` to disk.
pub fn fsync_dir(dir: &Path) -> std::io::Result<()> {
    File::open(dir)?.sync_all()
}

/// Create `dir` and its parents, private to the owner.
pub fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// Replace `path` with `bytes` atomically and durably: write a temporary
/// file beside it, fsync it, rename it over `path`, fsync the directory. A
/// reader sees the old content or the new, never a part of either. The file
/// is created owner-only (0600).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temporary = dir.join(format!(".{name}.tmp.{}", std::process::id()));
    {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    std::fs::rename(&temporary, path)?;
    fsync_dir(dir)
}

/// Write `bytes` to `path` in place and make the file and its directory
/// entry durable. Not atomic: use it only for a file nothing reads until it
/// is complete (the pending checkpoint, which is renamed into place later).
pub fn write_durable(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    fsync_dir(path.parent().unwrap_or_else(|| Path::new(".")))
}

/// Rename `from` over `to` and make the directory entry durable.
pub fn rename_durable(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::rename(from, to)?;
    fsync_dir(to.parent().unwrap_or_else(|| Path::new(".")))
}

/// Remove what a killed [`write_atomic`] left in `dir`: files named
/// `.<name>.tmp.<pid>`. Only the owner of the directory calls this (it
/// holds the lock), so no live writer can own one. Returns the names removed.
pub fn remove_stale_temporaries(dir: &Path) -> std::io::Result<Vec<String>> {
    let mut removed = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let stale = name.starts_with('.')
            && name.rsplit_once(".tmp.").is_some_and(|(_, pid)| {
                !pid.is_empty() && pid.bytes().all(|byte| byte.is_ascii_digit())
            });
        if stale && entry.file_type()?.is_file() {
            std::fs::remove_file(entry.path())?;
            removed.push(name);
        }
    }
    if !removed.is_empty() {
        fsync_dir(dir)?;
    }
    removed.sort();
    Ok(removed)
}

/// Append `line` plus a newline to `file` with one `write`, then fsync.
pub fn append_durable(file: &mut File, line: &[u8]) -> std::io::Result<()> {
    let mut buffer = Vec::with_capacity(line.len() + 1);
    buffer.extend_from_slice(line);
    buffer.push(b'\n');
    file.write_all(&buffer)?;
    file.sync_data()
}

/// Open `path` for appending, creating it owner-only and making the new
/// directory entry durable.
pub fn open_append(path: &Path) -> std::io::Result<File> {
    let existed = path.exists();
    let file = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)?;
    if !existed && let Some(dir) = path.parent() {
        fsync_dir(dir)?;
    }
    Ok(file)
}
