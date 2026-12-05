pub mod autotune_checkpoint;
pub mod bounds;
pub mod disclaimer;
pub mod guard;
pub mod persist;
pub mod snapshot;

use crate::error::{Error, Result};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Map a `std::io::Error` into `Error::PermissionDenied` or `Error::Io`.
pub(crate) fn map_io_err(path: &Path, source: std::io::Error) -> Error {
    if source.kind() == ErrorKind::PermissionDenied {
        Error::PermissionDenied {
            path: path.display().to_string(),
        }
    } else {
        Error::Io {
            path: path.display().to_string(),
            source,
        }
    }
}

/// Current Unix timestamp in whole seconds (0 if system clock predates epoch).
pub(crate) fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Best-effort directory `fsync` to make rename/link/unlink durable across crashes.
pub(crate) fn sync_dir_best_effort(dir: &Path) {
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
}

/// Directory `fsync` whose failure must stop the caller from relying on durability.
pub(crate) fn sync_dir(dir: &Path) -> Result<()> {
    File::open(dir)
        .and_then(|file| file.sync_all())
        .map_err(|error| map_io_err(dir, error))
}

fn set_file_group(file: &File, group: u32) -> std::io::Result<()> {
    if file.metadata()?.gid() == group {
        return Ok(());
    }
    // SAFETY: The descriptor is live; -1 keeps the current user owner.
    if unsafe { libc::fchown(file.as_raw_fd(), !0, group) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

/// Create a unique sibling temporary file with `O_EXCL` (`create_new(true)`),
/// write all `bytes`, `fsync`, and close before returning its path.
/// Cleans up the temp file on any write/sync failure.
fn write_temp_sibling(target: &Path, bytes: &[u8], attributes: Option<(u32, u32)>) -> Result<PathBuf> {
    let parent = parent_dir(target);

    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("zensmu");
    let pid = std::process::id();

    let (mut file, tmp_path) = loop {
        let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{file_name}.{pid}.{seq}.tmp"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(if attributes.is_some() { 0o600 } else { 0o666 })
            .open(&candidate)
        {
            Ok(f) => break (f, candidate),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(map_io_err(&candidate, e)),
        }
    };

    let write_res = file
        .write_all(bytes)
        .and_then(|()| {
            if let Some((mode, group)) = attributes {
                set_file_group(&file, group)?;
                file.set_permissions(fs::Permissions::from_mode(mode))?;
            }
            file.sync_all()
        });
    drop(file);
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(map_io_err(&tmp_path, e));
    }

    Ok(tmp_path)
}

/// Atomically write `bytes` to `target` (temp file + `fsync` + `rename` + dir `fsync`).
pub(crate) fn write_atomic(target: &Path, bytes: &[u8]) -> Result<()> {
    let parent = parent_dir(target);
    fs::create_dir_all(parent).map_err(|e| map_io_err(parent, e))?;
    publish_atomic(target, bytes, None)?;
    sync_dir_best_effort(parent);
    Ok(())
}

/// Atomically replace a file in an existing trusted directory and require a successful
/// directory `fsync`. A sync error after rename leaves an indeterminate durable revision.
pub(crate) fn write_atomic_durable(target: &Path, bytes: &[u8], mode: u32, group: u32) -> Result<()> {
    publish_atomic(target, bytes, Some((mode, group)))?;
    sync_dir(parent_dir(target))
}

fn publish_atomic(target: &Path, bytes: &[u8], attributes: Option<(u32, u32)>) -> Result<()> {
    let tmp_path = write_temp_sibling(target, bytes, attributes)?;
    fs::rename(&tmp_path, target).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        map_io_err(target, e)
    })
}

/// Atomically create `target` ONLY if it does not already exist.
///
/// Syncs a temporary sibling before publishing with a no-overwrite operation.
/// Returns an error if the filesystem cannot publish without overwriting.
/// Returns `Ok(true)` if created, or `Ok(false)` if `target` already existed.
pub(crate) fn write_atomic_create_new(target: &Path, bytes: &[u8]) -> Result<bool> {
    match fs::symlink_metadata(target) {
        Ok(_) => return Ok(false),
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(map_io_err(target, e)),
    }

    let parent = parent_dir(target);
    fs::create_dir_all(parent).map_err(|e| map_io_err(parent, e))?;
    let mut temporary = tempfile::Builder::new()
        .prefix(".zensmu-")
        .permissions(fs::Permissions::from_mode(0o666))
        .tempfile_in(parent)
        .map_err(|e| map_io_err(parent, e))?;
    temporary
        .write_all(bytes)
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|e| map_io_err(temporary.path(), e))?;
    match temporary.persist_noclobber(target) {
        Ok(_) => {
            sync_dir_best_effort(parent);
            Ok(true)
        }
        Err(e) if e.error.kind() == ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(map_io_err(target, e.error)),
    }
}

/// Remove `path` if it exists (race-free), syncing the parent directory on deletion.
/// Returns `Ok(true)` if the file was removed, `Ok(false)` if it did not exist.
pub(crate) fn remove_file_if_exists(path: &Path) -> Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => {
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                sync_dir_best_effort(parent);
            }
            Ok(true)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(map_io_err(path, e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::Barrier, thread};

    #[test]
    fn concurrent_create_new_keeps_one_complete_file_with_normal_permissions() {
        let fixture = tempfile::tempdir().unwrap();
        let target = &fixture.path().join("baseline.json");
        let barrier = &Barrier::new(2);
        let payloads = [b"first save".as_slice(), b"second save".as_slice()];
        let winners = thread::scope(|scope| {
            let attempts = payloads.map(|payload| {
                scope.spawn(move || {
                    barrier.wait();
                    write_atomic_create_new(target, payload).unwrap()
                })
            });
            attempts.map(|attempt| attempt.join().unwrap())
        });
        assert_ne!(winners[0], winners[1]);
        assert_eq!(fs::read(target).unwrap(), payloads[usize::from(winners[1])]);
        assert_eq!(fs::read_dir(fixture.path()).unwrap().count(), 1);

        let regular = fixture.path().join("ordinary.json");
        fs::write(&regular, b"comparison").unwrap();
        let mode = |path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(target.as_path()), mode(regular.as_path()));
    }

    #[test]
    fn autotune_create_new_keeps_dangling_symlink_in_read_only_directory() {
        let fixture = tempfile::tempdir().unwrap();
        let target = fixture.path().join("profile.toml");
        let missing = Path::new("missing.toml");
        std::os::unix::fs::symlink(missing, &target).unwrap();
        fs::set_permissions(fixture.path(), fs::Permissions::from_mode(0o555)).unwrap();

        let result = write_atomic_create_new(&target, b"new profile");

        fs::set_permissions(fixture.path(), fs::Permissions::from_mode(0o700)).unwrap();
        assert!(!result.unwrap());
        assert_eq!(fs::read_link(&target).unwrap(), missing);
        assert_eq!(fs::read_dir(fixture.path()).unwrap().count(), 1);
    }
}
