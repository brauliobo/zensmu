//! Persistent, process-exclusive CPU Auto Tune recovery state.

use super::{map_io_err, parent_dir, set_file_group, sync_dir, write_atomic_durable};
use crate::bench::autotune::{
    AutotuneCheckpoint, AutotuneConfig, AutotuneCursor, AutotuneIdentity, AutotuneInterruption,
    AutotuneRestoreSource, AUTOTUNE_CHECKPOINT_SCHEMA,
};
use crate::error::{Error, Result};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs::{self, DirBuilder, File, Metadata, OpenOptions};
use std::io::{self, BufRead, BufReader, ErrorKind, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub const DEFAULT_AUTOTUNE_CHECKPOINT_DIR: &str = "/var/lib/zensmu/autotune";
const SESSION_FILE: &str = "session.json";
const LOCK_FILE: &str = "session.lock";
const DIRECTORY_MODE: u32 = 0o755;
const PUBLIC_FILE_MODE: u32 = 0o644;
const LOCK_FILE_MODE: u32 = 0o600;
const PERMISSIONS_MASK: u32 = 0o7777;
const OPEN_FLAGS: i32 = libc::O_NOFOLLOW | libc::O_NONBLOCK;

/// Read the current Linux boot identifier, without writing recovery state.
pub fn read_boot_id() -> Result<String> {
    read_identifier(Path::new("/proc/sys/kernel/random/boot_id"))
}

pub(crate) fn new_session_id() -> Result<String> {
    read_identifier(Path::new("/proc/sys/kernel/random/uuid"))
}

fn read_identifier(path: &Path) -> Result<String> {
    let mut value = fs::read_to_string(path).map_err(|err| map_io_err(path, err))?;
    value.truncate(value.trim_end().len());
    if value.is_empty() || value.chars().any(|ch| ch.is_whitespace() || ch.is_control()) {
        return Err(Error::InvalidInput(format!("invalid identifier at {}", path.display())));
    }
    Ok(value)
}

/// Handle for read-only discovery or acquiring exclusive ownership of the system session.
#[derive(Debug, Clone)]
pub struct AutotuneCheckpointStore {
    dir: PathBuf,
    uid: u32,
    gid: u32,
    system: bool,
}

impl Default for AutotuneCheckpointStore {
    fn default() -> Self {
        Self {
            dir: PathBuf::from(DEFAULT_AUTOTUNE_CHECKPOINT_DIR),
            uid: 0,
            gid: 0,
            system: true,
        }
    }
}

impl AutotuneCheckpointStore {
    /// Alternate directory for fixtures. Production discovery and mutations use `default()`.
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        // SAFETY: These functions only read the calling process credentials.
        let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
        Self { dir: directory.into(), uid, gid, system: false }
    }

    /// Read and validate an entire published revision, if present, without creating any files.
    pub fn load(&self) -> Result<Option<AutotuneCheckpoint>> {
        self.read_checkpoint().map_err(discovery_error)
    }

    fn read_checkpoint(&self) -> Result<Option<AutotuneCheckpoint>> {
        if !self.layout_exists()? {
            return Ok(None);
        }
        let path = self.dir.join(SESSION_FILE);
        let Some(mut file) = open_optional(
            &path,
            OpenOptions::new().read(true).custom_flags(OPEN_FLAGS),
        )? else {
            return Ok(None);
        };
        let metadata = self.trusted_regular_file(&file, &path)?;
        if permissions(&metadata) != PUBLIC_FILE_MODE {
            return Err(untrusted(&path, "expected journal permissions 0644"));
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(|err| map_io_err(&path, err))?;
        let checkpoint: AutotuneCheckpoint = serde_json::from_slice(&bytes).map_err(|err| {
            // An unknown schema may not have the same layout. Report the version instead
            // of misleadingly calling its fields corrupt. Only reparse on decode failure.
            #[derive(serde::Deserialize)]
            struct Schema {
                schema: u32,
            }
            match serde_json::from_slice::<Schema>(&bytes) {
                Ok(Schema { schema }) if schema != AUTOTUNE_CHECKPOINT_SCHEMA => {
                    Error::InvalidInput(format!("Auto Tune checkpoint: unsupported schema {schema}"))
                }
                _ => Error::Serde(format!("Auto Tune checkpoint {}: {err}", path.display())),
            }
        })?;
        checkpoint.validate()?;
        if checkpoint.revision == 0 {
            return Err(Error::InvalidInput("Auto Tune checkpoint has no committed revision".into()));
        }
        Ok(Some(checkpoint))
    }

    /// Discover a visible lock holder without opening the lock file or taking any lock.
    /// A negative result is only advisory: the holder may not be visible in this
    /// PID namespace or may be missed during concurrent changes to `/proc/locks`.
    /// Mutating callers must always acquire `try_lock()` themselves.
    pub fn is_locked(&self) -> Result<bool> {
        self.observe_lock().map_err(discovery_error)
    }

    fn observe_lock(&self) -> Result<bool> {
        if !self.layout_exists()? {
            return Ok(false);
        }
        let path = self.dir.join(LOCK_FILE);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(map_io_err(&path, err)),
        };
        self.check_regular_file(&metadata, &path)?;
        let dev = metadata.dev();
        let key = (libc::major(dev), libc::minor(dev), metadata.ino());
        let path = Path::new("/proc/locks");
        // SAFETY: This sysconf key queries a fixed system property and uses no pointers.
        let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
        observe_flock(|| File::open(path).map(BufReader::new), key, page_size)
            .map_err(|err| map_io_err(path, err))
    }

    /// Take the non-blocking exclusive system lock. Only closing the descriptor releases it:
    /// the named lock file is never removed, even when the checkpoint is discarded.
    pub fn try_lock(&self) -> Result<AutotuneCheckpointOwner> {
        // SAFETY: This function only reads the calling process credentials.
        if unsafe { libc::geteuid() } != self.uid {
            return Err(Error::PermissionDenied { path: self.dir.display().to_string() });
        }
        if self.system {
            self.ensure_directory(parent_dir(&self.dir))?;
        }
        let directory = self.ensure_directory(&self.dir)?;
        let path = self.dir.join(LOCK_FILE);
        let mut options = OpenOptions::new();
        options.read(true).write(true).custom_flags(OPEN_FLAGS);
        let (file, created) = match options.clone().create_new(true).mode(LOCK_FILE_MODE).open(&path) {
            Ok(file) => {
                set_file_group(&file, self.gid).map_err(|err| map_io_err(&path, err))?;
                (file, true)
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                (options.open(&path).map_err(|err| map_io_err(&path, err))?, false)
            }
            Err(err) => return Err(map_io_err(&path, err)),
        };
        let metadata = self.trusted_regular_file(&file, &path)?;
        // Tighten a trusted legacy inode even under contention. chmod does not
        // revoke existing descriptors; only LOCK_EX determines ownership.
        if created || permissions(&metadata) != LOCK_FILE_MODE {
            set_mode(&file, &path, LOCK_FILE_MODE)?;
            sync_dir(&self.dir)?;
        }
        if !try_flock(&file, &path)? {
            return Err(lock_failed(&path, "another Auto Tune or guarded profile apply is running"));
        }
        if self.system && permissions(&directory.metadata().map_err(|err| map_io_err(&self.dir, err))?) != DIRECTORY_MODE {
            set_mode(&directory, &self.dir, DIRECTORY_MODE)?;
            sync_dir(parent_dir(&self.dir))?;
        }
        Ok(AutotuneCheckpointOwner {
            store: self.clone(),
            _lock: file,
            committed: RefCell::new(None),
        })
    }

    fn layout_exists(&self) -> Result<bool> {
        if self.system && self.open_directory(parent_dir(&self.dir))?.is_none() {
            return Ok(false);
        }
        Ok(self.open_directory(&self.dir)?.is_some())
    }

    fn open_directory(&self, path: &Path) -> Result<Option<File>> {
        let file = open_optional(
            path,
            OpenOptions::new().read(true).custom_flags(OPEN_FLAGS | libc::O_DIRECTORY),
        )?;
        if let Some(file) = &file {
            let metadata = file.metadata().map_err(|err| map_io_err(path, err))?;
            self.check_owner(&metadata, path)?;
        }
        Ok(file)
    }

    fn ensure_directory(&self, path: &Path) -> Result<File> {
        if let Some(file) = self.open_directory(path)? {
            return Ok(file);
        }
        match DirBuilder::new().mode(DIRECTORY_MODE).create(path) {
            Ok(()) => {
                let file = OpenOptions::new().read(true)
                    .custom_flags(OPEN_FLAGS | libc::O_DIRECTORY)
                    .open(path).map_err(|err| map_io_err(path, err))?;
                set_file_group(&file, self.gid).map_err(|err| map_io_err(path, err))?;
                set_mode(&file, path, DIRECTORY_MODE)?;
                // Commit the new name, not just the newly created directory inode.
                sync_dir(parent_dir(path))?;
                Ok(file)
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                self.open_directory(path)?.ok_or_else(|| map_io_err(path, err))
            }
            Err(err) => Err(map_io_err(path, err)),
        }
    }

    fn check_owner(&self, metadata: &Metadata, path: &Path) -> Result<()> {
        if metadata.uid() != self.uid || metadata.gid() != self.gid || permissions(metadata) & 0o022 != 0 {
            return Err(untrusted(path, "expected owner-only write access and the correct owner"));
        }
        Ok(())
    }

    fn trusted_regular_file(&self, file: &File, path: &Path) -> Result<Metadata> {
        let metadata = file.metadata().map_err(|err| map_io_err(path, err))?;
        self.check_regular_file(&metadata, path)?;
        Ok(metadata)
    }

    fn check_regular_file(&self, metadata: &Metadata, path: &Path) -> Result<()> {
        self.check_owner(metadata, path)?;
        if !metadata.is_file() {
            return Err(untrusted(path, "expected a regular file"));
        }
        Ok(())
    }
}

/// Exclusive authority to start, update or discard the persistent system session.
#[derive(Debug)]
pub struct AutotuneCheckpointOwner {
    store: AutotuneCheckpointStore,
    _lock: File,
    committed: RefCell<Option<CommittedHeader>>,
}

impl AutotuneCheckpointOwner {
    pub fn load(&self) -> Result<Option<AutotuneCheckpoint>> {
        *self.committed.borrow_mut() = None;
        let checkpoint = self.store.read_checkpoint()?;
        *self.committed.borrow_mut() = checkpoint.as_ref().map(CommittedHeader::from);
        Ok(checkpoint)
    }

    /// Publish revision one of a fresh checkpoint, without replacing an existing session.
    pub fn start(&self, checkpoint: &mut AutotuneCheckpoint) -> Result<()> {
        let path = self.store.dir.join(SESSION_FILE);
        match fs::symlink_metadata(&path) {
            Ok(_) => return Err(Error::InvalidInput(
                "an Auto Tune recovery checkpoint already exists; resume or discard it before starting a new session".into(),
            )),
            Err(err) if err.kind() == ErrorKind::NotFound => (),
            Err(err) => return Err(map_io_err(&path, err)),
        }
        if checkpoint.revision != 0 || !matches!(checkpoint.cursor, AutotuneCursor::Neutral)
            || !checkpoint.attempts.is_empty() || checkpoint.restore_source != AutotuneRestoreSource::Original
        {
            return Err(Error::InvalidInput("a fresh Auto Tune checkpoint must start at neutral with the original restoration target".into()));
        }
        // Also cover a previous failure to sync during directory creation, when the mkdir
        // succeeded but the durable directory entry has not been confirmed by the caller.
        let parent = parent_dir(&self.store.dir);
        if self.store.system {
            sync_dir(parent_dir(parent))?;
        }
        sync_dir(parent)?;
        checkpoint.validate()?;
        checkpoint.revision = 1;
        if let Err(err) = self.persist(&path, checkpoint) {
            checkpoint.revision = 0;
            *self.committed.borrow_mut() = None;
            return Err(err);
        }
        *self.committed.borrow_mut() = Some(CommittedHeader::from(&*checkpoint));
        Ok(())
    }

    /// Commit the proposed next revision. An out-of-date caller cannot replace disk state.
    pub fn commit(&self, checkpoint: &AutotuneCheckpoint) -> Result<()> {
        if self.committed.borrow().is_none() {
            self.load()?;
        }
        {
            let committed = self.committed.borrow();
            let previous = committed.as_ref().ok_or_else(|| Error::InvalidInput(
                "no Auto Tune recovery checkpoint to update".into(),
            ))?;
            previous.check_next(checkpoint)?;
            if previous.boot_id == checkpoint.boot_id {
                checkpoint.validate_progress()?;
            } else {
                checkpoint.validate()?;
            }
        }
        let path = self.store.dir.join(SESSION_FILE);
        if let Err(err) = self.persist(&path, checkpoint) {
            // An error after rename might already have published the new revision. Never
            // authorise a retry using the cached old revision without reading the disk first.
            *self.committed.borrow_mut() = None;
            return Err(err);
        }
        let mut committed = self.committed.borrow_mut();
        if let Some(previous) = committed.as_mut() {
            previous.interruptions.extend_from_slice(
                &checkpoint.interruptions[previous.interruptions.len()..],
            );
            if previous.boot_id != checkpoint.boot_id {
                previous.boot_id.clone_from(&checkpoint.boot_id);
                previous.restore_co.clone_from(&checkpoint.restore_co);
                previous.restore_source = checkpoint.restore_source;
            }
            previous.revision = checkpoint.revision;
            previous.finished = matches!(checkpoint.cursor, AutotuneCursor::Finished { .. });
        }
        Ok(())
    }

    /// Remove only the journal, including a corrupt journal, without touching hardware.
    pub fn discard(&self) -> Result<bool> {
        let path = self.store.dir.join(SESSION_FILE);
        match fs::remove_file(&path) {
            Ok(()) => {
                *self.committed.borrow_mut() = None;
                sync_dir(&self.store.dir)?;
                Ok(true)
            }
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
            Err(err) => Err(map_io_err(&path, err)),
        }
    }

    fn persist(&self, path: &Path, checkpoint: &AutotuneCheckpoint) -> Result<()> {
        let payload = serde_json::to_vec(checkpoint).map_err(|err| {
            Error::Serde(format!("Auto Tune checkpoint {}: {err}", path.display()))
        })?;
        write_atomic_durable(path, &payload, PUBLIC_FILE_MODE, self.store.gid)
    }
}

#[derive(Debug)]
struct CommittedHeader {
    session_id: String,
    revision: u64,
    boot_id: String,
    original_co: BTreeMap<u32, i32>,
    restore_co: BTreeMap<u32, i32>,
    restore_source: AutotuneRestoreSource,
    config: AutotuneConfig,
    identity: AutotuneIdentity,
    driver_path: PathBuf,
    interruptions: Vec<AutotuneInterruption>,
    finished: bool,
}

impl From<&AutotuneCheckpoint> for CommittedHeader {
    fn from(value: &AutotuneCheckpoint) -> Self {
        Self {
            session_id: value.session_id.clone(),
            revision: value.revision,
            boot_id: value.boot_id.clone(),
            original_co: value.original_co.clone(),
            restore_co: value.restore_co.clone(),
            restore_source: value.restore_source,
            config: value.config,
            identity: value.identity.clone(),
            driver_path: value.driver_path.clone(),
            interruptions: value.interruptions.clone(),
            finished: matches!(value.cursor, AutotuneCursor::Finished { .. }),
        }
    }
}

impl CommittedHeader {
    fn check_next(&self, checkpoint: &AutotuneCheckpoint) -> Result<()> {
        if checkpoint.schema != AUTOTUNE_CHECKPOINT_SCHEMA {
            return Err(Error::InvalidInput(format!(
                "Auto Tune checkpoint: unsupported schema {}", checkpoint.schema
            )));
        }
        if self.finished || Some(checkpoint.revision) != self.revision.checked_add(1)
            || checkpoint.session_id != self.session_id
        {
            return Err(Error::InvalidInput("Auto Tune checkpoint is finished or the proposed revision is stale".into()));
        }
        if checkpoint.original_co != self.original_co || checkpoint.config != self.config
            || checkpoint.identity != self.identity || checkpoint.driver_path != self.driver_path
        {
            return Err(Error::InvalidInput("cannot change the original offsets, hardware or configuration of an Auto Tune session".into()));
        }
        if !checkpoint.interruptions.starts_with(&self.interruptions) {
            return Err(Error::InvalidInput("cannot rewrite the Auto Tune interruption history".into()));
        }
        if checkpoint.boot_id == self.boot_id && (checkpoint.restore_co != self.restore_co
            || checkpoint.restore_source != self.restore_source)
        {
            return Err(Error::InvalidInput("cannot change the Auto Tune restoration target within the same boot".into()));
        }
        Ok(())
    }
}

fn permissions(metadata: &Metadata) -> u32 {
    metadata.permissions().mode() & PERMISSIONS_MASK
}

fn set_mode(file: &File, path: &Path, mode: u32) -> Result<()> {
    file.set_permissions(fs::Permissions::from_mode(mode))
        .and_then(|()| file.sync_all())
        .map_err(|err| map_io_err(path, err))
}

fn open_optional(path: &Path, options: &OpenOptions) -> Result<Option<File>> {
    match options.open(path) {
        Ok(file) => Ok(Some(file)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(map_io_err(path, err)),
    }
}

#[derive(Debug)]
enum LockObservation {
    Held,
    NotSeen { bytes_read: usize },
}

fn observe_flock<R: BufRead>(
    mut open: impl FnMut() -> io::Result<R>,
    expected: (u32, u32, u64),
    page_size: usize,
) -> io::Result<bool> {
    match active_flock(open()?, expected)? {
        LockObservation::Held => Ok(true),
        // The kernel's seq_file iterator resumes by index between page fills.
        // A lock disappearing before that index can hide a later holder.
        LockObservation::NotSeen { bytes_read } if bytes_read >= page_size => {
            Ok(matches!(active_flock(open()?, expected)?, LockObservation::Held))
        }
        LockObservation::NotSeen { .. } => Ok(false),
    }
}

fn active_flock(mut locks: impl BufRead, expected: (u32, u32, u64)) -> io::Result<LockObservation> {
    let mut line = String::new();
    let mut bytes_read = 0;
    loop {
        line.clear();
        let read = locks.read_line(&mut line)?;
        if read == 0 {
            return Ok(LockObservation::NotSeen { bytes_read });
        }
        bytes_read += read;
        let mut fields = line.split_ascii_whitespace();
        let Some(id) = fields.next() else {
            continue;
        };
        // A queued waiter is not a holder. Other lock classes do not
        // compete with flock on the local session inode.
        if fields.next().ok_or_else(invalid_lock_record)? != "FLOCK" {
            continue;
        }
        let scope = fields.next().ok_or_else(invalid_lock_record)?;
        let mode = fields.next().ok_or_else(invalid_lock_record)?;
        let pid = fields.next().ok_or_else(invalid_lock_record)?;
        let key = fields.next().and_then(lock_key).ok_or_else(invalid_lock_record)?;
        if key == expected {
            if id.strip_suffix(':').and_then(|id| id.parse::<u64>().ok()).is_none()
                || scope != "ADVISORY"
                || !matches!(mode, "READ" | "WRITE")
                || pid.parse::<i32>().is_err()
                || fields.next() != Some("0")
                || fields.next() != Some("EOF")
            {
                return Err(invalid_lock_record());
            }
            return Ok(LockObservation::Held);
        }
    }
}

fn lock_key(field: &str) -> Option<(u32, u32, u64)> {
    let (major, rest) = field.split_once(':')?;
    let (minor, inode) = rest.split_once(':')?;
    Some((
        u32::from_str_radix(major, 16).ok()?,
        u32::from_str_radix(minor, 16).ok()?,
        inode.parse().ok()?,
    ))
}

fn invalid_lock_record() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, "unrecognizable lock entry; cannot determine Auto Tune ownership")
}

fn discovery_error(error: Error) -> Error {
    match error {
        Error::PermissionDenied { path } => Error::Io {
            path,
            source: io::Error::new(
                ErrorKind::PermissionDenied,
                "permission denied; try `sudo zensmu autotune --recovery-status`",
            ),
        },
        error => error,
    }
}

fn try_flock(file: &File, path: &Path) -> Result<bool> {
    loop {
        // SAFETY: The open descriptor outlives this call. The lock is tied to its lifetime.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(true);
        }
        let err = io::Error::last_os_error();
        match err.kind() {
            ErrorKind::Interrupted => continue,
            ErrorKind::WouldBlock => return Ok(false),
            _ => return Err(lock_failed(path, err)),
        }
    }
}

fn lock_failed(path: &Path, reason: impl std::fmt::Display) -> Error {
    Error::LockFailed { path: path.display().to_string(), reason: reason.to_string() }
}

fn untrusted(path: &Path, reason: &str) -> Error {
    Error::InvalidInput(format!("untrusted Auto Tune storage at {}: {reason}", path.display()))
}

#[cfg(test)]
mod tests;
