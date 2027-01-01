use crate::error::{Error, Result, SmuStatus};
use crate::safety::map_io_err;
use crate::transport::{
    AodEvalOutput, AodEvalResult, AodPackageItem, DriverSysfsInfo, MailboxResponse, SmuTransport,
    SpdEepromBlob,
};
use crate::types::{Mailbox, SmuArgs};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

pub const DEFAULT_SYSFS_PATH: &str = "/sys/kernel/ryzen_smu_drv";
pub const DEFAULT_IOCTL_PATH: &str = "/dev/ryzen_smu";
pub const DEFAULT_LOCK_PATH: &str = "/run/lock/zensmu.lock";
pub const FALLBACK_LOCK_PATH: &str = "/tmp/zensmu.lock";
pub const MAX_SAFE_PM_TABLE_SIZE: usize = 4096;

/// Linux x86 `_IOWR(0xb7, 0, struct ryzen_smu_transaction)` (`ryzen_smu >= 0.3.0`).
const RYZEN_SMU_TRANSACTION_IOCTL: libc::c_ulong = 0xC024_B700;
/// Linux x86 `_IOWR(0xb7, 1, struct ryzen_smu_aod_eval)` (`ryzen_smu >= 0.4.2`).
const RYZEN_SMU_AOD_EVAL_IOCTL: libc::c_ulong = 0xD018_B701;
const TX_KIND_RSMU: u32 = 0;
const TX_KIND_MP1: u32 = 1;
const TX_KIND_SMN_READ: u32 = 3;
const TX_KIND_SMN_WRITE: u32 = 4;
const TX_KIND_MSR_READ: u32 = 5;

const AOD_DATA_MAX: usize = 4096;
const AOD_OUT_NONE: u32 = 0;
const AOD_OUT_INT: u32 = 1;
const AOD_OUT_BUFFER: u32 = 2;
const AOD_OUT_PACKAGE: u32 = 3;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct RyzenSmuAodEval {
    method_id: u32,
    arg0: u32,
    arg1: u32,
    status: u32,
    out_type: u32,
    out_len: u32,
    data: [u8; AOD_DATA_MAX],
}

impl Default for RyzenSmuAodEval {
    fn default() -> Self {
        Self {
            method_id: 0,
            arg0: 0,
            arg1: 0,
            status: 0,
            out_type: 0,
            out_len: 0,
            data: [0; AOD_DATA_MAX],
        }
    }
}

impl RyzenSmuAodEval {
    fn submit(&mut self, file: &File) -> std::io::Result<()> {
        let rc = unsafe {
            libc::ioctl(
                file.as_raw_fd(),
                RYZEN_SMU_AOD_EVAL_IOCTL,
                self as *mut Self,
            )
        };
        if rc < 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn into_result(self) -> AodEvalResult {
        let len = (self.out_len as usize).min(AOD_DATA_MAX);
        let raw = &self.data[..len];
        let output = match self.out_type {
            AOD_OUT_INT if raw.len() >= 8 => AodEvalOutput::Int(u64::from_le_bytes([
                raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
            ])),
            AOD_OUT_BUFFER => AodEvalOutput::Buffer(raw.to_vec()),
            AOD_OUT_PACKAGE => {
                let mut items = Vec::new();
                let mut pos = 0usize;
                while pos + 3 <= raw.len() {
                    let etype = raw[pos];
                    let elen = u16::from_le_bytes([raw[pos + 1], raw[pos + 2]]) as usize;
                    pos += 3;
                    if pos + elen > raw.len() {
                        break;
                    }
                    let payload = &raw[pos..pos + elen];
                    pos += elen;
                    let item = match etype {
                        1 if payload.len() >= 8 => AodPackageItem::Int(u64::from_le_bytes([
                            payload[0], payload[1], payload[2], payload[3], payload[4], payload[5],
                            payload[6], payload[7],
                        ])),
                        2 => AodPackageItem::String(
                            String::from_utf8_lossy(payload)
                                .trim_end_matches('\0')
                                .to_string(),
                        ),
                        3 => AodPackageItem::Buffer(payload.to_vec()),
                        _ => AodPackageItem::Unknown,
                    };
                    items.push(item);
                }
                AodEvalOutput::Package(items)
            }
            AOD_OUT_NONE => AodEvalOutput::None,
            _ => AodEvalOutput::None,
        };
        AodEvalResult {
            status: self.status,
            output,
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct RyzenSmuTransaction {
    kind: u32,
    selector: u32,
    status: u32,
    args: [u32; 6],
}

impl RyzenSmuTransaction {
    fn submit(&mut self, file: &File) -> std::io::Result<()> {
        // SAFETY: self is writable for exactly the layout encoded in the request.
        let rc = unsafe {
            libc::ioctl(
                file.as_raw_fd(),
                RYZEN_SMU_TRANSACTION_IOCTL,
                self as *mut Self,
            )
        };
        if rc < 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn mailbox_response(self) -> MailboxResponse {
        let status = SmuStatus::from_raw(self.status).ok();
        MailboxResponse {
            driver_status: status.unwrap_or(SmuStatus::Failed),
            // The ioctl captures this command's hardware RSP status and words atomically.
            hw_status: status,
            args: self.args,
        }
    }
}

fn read_pm_snapshot(read: impl FnMut() -> Result<Vec<u8>>) -> Result<Vec<u8>> {
    read_pm_snapshot_with_delay(read, thread::sleep)
}

fn read_pm_snapshot_with_delay(
    mut read: impl FnMut() -> Result<Vec<u8>>,
    mut sleep: impl FnMut(Duration),
) -> Result<Vec<u8>> {
    // A chunked driver can return EAGAIN after replacing a snapshot (reopen immediately
    // from offset zero), and an overloaded SMU can transiently return EIO on older drivers
    // that do not retry Busy/Timeout in-kernel (back off briefly and retry).
    const EIO_BACKOFF_MS: [u64; 2] = [15, 40];
    let mut stale_retries = 0usize;
    let mut eio_retries = 0usize;
    loop {
        match read() {
            Err(Error::Io { source, .. })
                if source.kind() == ErrorKind::WouldBlock && stale_retries < 2 =>
            {
                stale_retries += 1;
            }
            Err(Error::Io { source, .. })
                if source.raw_os_error() == Some(libc::EIO)
                    && eio_retries < EIO_BACKOFF_MS.len() =>
            {
                sleep(Duration::from_millis(EIO_BACKOFF_MS[eio_retries]));
                eio_retries += 1;
            }
            result => return result,
        }
    }
}

/// Real Linux transport for `/sys/kernel/ryzen_smu_drv` and atomic `/dev/ryzen_smu` ioctl (`>= 0.3.0`).
#[derive(Debug, Clone)]
pub struct SysfsTransport {
    sysfs_dir: PathBuf,
    ioctl_path: Option<PathBuf>,
    lock_path: PathBuf,
    lock_timeout: Duration,
}

impl Default for SysfsTransport {
    fn default() -> Self {
        Self::new(PathBuf::from(DEFAULT_SYSFS_PATH))
    }
}

impl SysfsTransport {
    pub fn new(sysfs_dir: PathBuf) -> Self {
        let ioctl_path = if sysfs_dir == Path::new(DEFAULT_SYSFS_PATH) {
            Some(PathBuf::from(DEFAULT_IOCTL_PATH))
        } else {
            None
        };
        let lock_path = if Path::new("/run/lock").exists() {
            PathBuf::from(DEFAULT_LOCK_PATH)
        } else {
            PathBuf::from(FALLBACK_LOCK_PATH)
        };
        Self {
            sysfs_dir,
            ioctl_path,
            lock_path,
            lock_timeout: Duration::from_secs(5),
        }
    }

    pub fn with_lock_path(mut self, lock_path: PathBuf) -> Self {
        self.lock_path = lock_path;
        self
    }

    pub fn with_ioctl_path(mut self, ioctl_path: Option<PathBuf>) -> Self {
        self.ioctl_path = ioctl_path;
        self
    }

    pub fn sysfs_dir(&self) -> &Path {
        &self.sysfs_dir
    }

    fn try_aod_ioctl(&self, req: &mut RyzenSmuAodEval) -> Result<Option<()>> {
        let Some(ref path) = self.ioctl_path else {
            return Ok(None);
        };
        let file = match OpenOptions::new().read(true).write(true).open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                match OpenOptions::new().read(true).open(path) {
                    Ok(f) => f,
                    Err(ro_err) => return Err(map_io_err(path, ro_err)),
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(map_io_err(path, e)),
        };
        match req.submit(&file) {
            Ok(()) => Ok(Some(())),
            Err(error)
                if matches!(
                    error.raw_os_error(),
                    Some(libc::ENOTTY | libc::ENOENT | libc::ENODEV)
                ) =>
            {
                Ok(None)
            }
            Err(error) => Err(map_io_err(path, error)),
        }
    }

    /// Execute a single atomic transaction via `/dev/ryzen_smu` (`ryzen_smu >= 0.3.0`).
    ///
    /// Returns:
    /// - `Ok(Some(()))` when the kernel completed the ioctl transaction.
    /// - `Ok(None)` when the device node is absent (`ENOENT`) or unsupported (`ENOTTY`),
    ///   so callers may safely fall back to the legacy `flock`-serialized sysfs path.
    /// - `Err(_)` on any other open/ioctl failure — callers MUST NOT replay via sysfs
    ///   because the SMU command may already have executed.
    fn try_ioctl(&self, tx: &mut RyzenSmuTransaction) -> Result<Option<()>> {
        self.try_ioctl_with(tx, RyzenSmuTransaction::submit)
    }

    fn try_ioctl_with(
        &self,
        tx: &mut RyzenSmuTransaction,
        submit: impl FnOnce(&mut RyzenSmuTransaction, &File) -> std::io::Result<()>,
    ) -> Result<Option<()>> {
        let Some(ref path) = self.ioctl_path else {
            return Ok(None);
        };
        let file = match OpenOptions::new().read(true).write(true).open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                // `ryzen_smu >= 0.3.2` exposes `/dev/ryzen_smu` as `0644` so unprivileged
                // `O_RDONLY` opens can run kernel-allowlisted read-only SMU getters while
                // mutating opcodes remain denied with `-EPERM`.
                match OpenOptions::new().read(true).open(path) {
                    Ok(f) => f,
                    Err(ro_err) => return Err(map_io_err(path, ro_err)),
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(map_io_err(path, e)),
        };
        match submit(tx, &file) {
            Ok(()) => Ok(Some(())),
            Err(error) if error.raw_os_error() == Some(libc::ENOTTY) => Ok(None),
            Err(error) => Err(map_io_err(path, error)),
        }
    }

    fn ensure_loaded(&self) -> Result<()> {
        if self.sysfs_dir.exists() {
            return Ok(());
        }
        // Automatically load `ryzen_smu` when targeting the default system sysfs path as root.
        // Never invoke `modprobe` for custom/test paths or unprivileged callers.
        if self.sysfs_dir == Path::new(DEFAULT_SYSFS_PATH) && unsafe { libc::geteuid() == 0 } {
            let _ = std::process::Command::new("modprobe")
                .arg("ryzen_smu")
                .output();
            if self.sysfs_dir.exists() {
                return Ok(());
            }
        }
        Err(Error::DriverNotLoaded {
            path: self.sysfs_dir.display().to_string(),
        })
    }

    fn acquire_lock(&self) -> Result<LockGuard> {
        let open_res = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&self.lock_path);

        let (file, active_lock_path): (File, PathBuf) = match open_res {
            Ok(f) => (f, self.lock_path.clone()),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                // Fallback to /tmp if non-root can't open /run/lock
                let fallback = PathBuf::from(FALLBACK_LOCK_PATH);
                let f = OpenOptions::new()
                    .create(true)
                    .truncate(false)
                    .read(true)
                    .write(true)
                    .open(&fallback)
                    .map_err(|e2| Error::LockFailed {
                        path: FALLBACK_LOCK_PATH.into(),
                        reason: e2.to_string(),
                    })?;
                (f, fallback)
            }
            Err(e) => {
                return Err(Error::LockFailed {
                    path: self.lock_path.display().to_string(),
                    reason: e.to_string(),
                });
            }
        };

        let deadline = Instant::now() + self.lock_timeout;
        loop {
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc == 0 {
                return Ok(LockGuard { file });
            }
            let err = std::io::Error::last_os_error();
            let raw = err.raw_os_error();
            if raw == Some(libc::EINTR) {
                continue;
            }
            if raw != Some(libc::EWOULDBLOCK) && raw != Some(libc::EAGAIN) {
                return Err(Error::LockFailed {
                    path: active_lock_path.display().to_string(),
                    reason: err.to_string(),
                });
            }
            if Instant::now() >= deadline {
                return Err(Error::LockFailed {
                    path: active_lock_path.display().to_string(),
                    reason: format!("timed out after {:?}", self.lock_timeout),
                });
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn read_bytes(&self, rel: &str) -> Result<Vec<u8>> {
        let p = self.sysfs_dir.join(rel);
        fs::read(&p).map_err(|e| map_io_err(&p, e))
    }

    fn read_string(&self, rel: &str) -> Result<String> {
        let p = self.sysfs_dir.join(rel);
        fs::read_to_string(&p)
            .map(|s| s.trim().to_string())
            .map_err(|e| map_io_err(&p, e))
    }

    fn write_exact(&self, rel: &str, data: &[u8]) -> Result<()> {
        let p = self.sysfs_dir.join(rel);
        let mut f = OpenOptions::new()
            .write(true)
            .open(&p)
            .map_err(|e| map_io_err(&p, e))?;
        f.write_all(data).map_err(|e| map_io_err(&p, e))?;
        Ok(())
    }

    fn read_smn_unlocked(&self, addr: u32) -> Result<u32> {
        // SAFETY: Writing EXACTLY 4 bytes to `smn` triggers `smu_read_address` (READ-ONLY)
        // in `ryzen_smu/drv.c:243`. We NEVER write 8 bytes (which would write SMN).
        let addr_bytes = addr.to_le_bytes();
        debug_assert_eq!(addr_bytes.len(), 4);
        self.write_exact("smn", &addr_bytes)?;

        let p = self.sysfs_dir.join("smn");
        let mut buf = [0u8; 4];
        let mut f = File::open(&p).map_err(|e| map_io_err(&p, e))?;
        f.read_exact(&mut buf).map_err(|e| map_io_err(&p, e))?;
        Ok(u32::from_le_bytes(buf))
    }
}

struct LockGuard {
    file: File,
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

impl SmuTransport for SysfsTransport {
    fn read_info(&self) -> Result<DriverSysfsInfo> {
        self.ensure_loaded()?;

        let drv_version = self.read_string("drv_version")?;
        let smu_version = self.read_string("version")?;
        let codename_str = self.read_string("codename")?;
        let codename_id = codename_str
            .parse::<u32>()
            .map_err(|e| Error::InvalidInput(format!("invalid codename '{codename_str}': {e}")))?;
        let mp1_str = self.read_string("mp1_if_version")?;
        let mp1_if_version = mp1_str
            .parse::<u32>()
            .map_err(|e| Error::InvalidInput(format!("invalid mp1_if_version '{mp1_str}': {e}")))?;

        let has_rsmu = self.sysfs_dir.join("rsmu_cmd").exists();
        let has_pm_table = self.sysfs_dir.join("pm_table").exists();

        let pm_table_version = if self.sysfs_dir.join("pm_table_version").exists() {
            let b = self.read_bytes("pm_table_version")?;
            if b.len() >= 4 {
                Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            } else {
                None
            }
        } else {
            None
        };

        let pm_table_size = if self.sysfs_dir.join("pm_table_size").exists() {
            let b = self.read_bytes("pm_table_size")?;
            if b.len() >= 8 {
                Some(u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]) as usize)
            } else if b.len() >= 4 {
                Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
            } else {
                None
            }
        } else {
            None
        };

        Ok(DriverSysfsInfo {
            drv_version,
            smu_version,
            codename_id,
            mp1_if_version,
            has_rsmu,
            has_pm_table,
            pm_table_version,
            pm_table_size,
        })
    }

    fn read_pm_table(&self) -> Result<Vec<u8>> {
        self.ensure_loaded()?;
        let info = self.read_info()?;
        let max_size = crate::hw::identity::max_safe_pm_table_size_for(&info.drv_version);
        if let Some(sz) = info.pm_table_size {
            if sz > max_size {
                return Err(Error::PmTableTooLarge { size: sz });
            }
        }
        let raw = read_pm_snapshot(|| self.read_bytes("pm_table"))?;
        if raw.len() > max_size {
            return Err(Error::PmTableTooLarge { size: raw.len() });
        }
        Ok(raw)
    }

    fn send_command(
        &self,
        mailbox: Mailbox,
        opcode: u32,
        args: SmuArgs,
        verify_rsp_smn_addr: Option<u32>,
    ) -> Result<MailboxResponse> {
        self.ensure_loaded()?;
        if opcode == 0 || opcode > 0xFF {
            return Err(Error::InvalidInput(format!(
                "SMU opcode 0x{opcode:X} is out of valid range 0x01..=0xFF"
            )));
        }

        // Fast & atomic path: `/dev/ryzen_smu` ioctl (`ryzen_smu >= 0.3.0`).
        let mut tx = RyzenSmuTransaction {
            kind: match mailbox {
                Mailbox::Rsmu => TX_KIND_RSMU,
                Mailbox::Mp1 => TX_KIND_MP1,
            },
            selector: opcode,
            status: 0,
            args,
        };
        if self.try_ioctl(&mut tx)?.is_some() {
            return Ok(tx.mailbox_response());
        }

        // Fallback for legacy drivers (`0.1.7`–`0.2.x`): hold exclusive cross-process lock
        // across the full 4-step sysfs transaction.
        let _lock = self.acquire_lock()?;

        // Step 1: Write all 24 bytes (6 x u32 LE) to smu_args.
        let mut arg_buf = [0u8; 24];
        for (i, w) in args.iter().enumerate() {
            arg_buf[i * 4..(i + 1) * 4].copy_from_slice(&w.to_le_bytes());
        }
        self.write_exact("smu_args", &arg_buf)?;

        // Step 2: Write 4-byte LE opcode to rsmu_cmd / mp1_smu_cmd.
        let cmd_file = mailbox.sysfs_file();
        self.write_exact(cmd_file, &opcode.to_le_bytes())?;

        // Step 3: Read 4-byte LE driver response code.
        let rsp_bytes = self.read_bytes(cmd_file)?;
        if rsp_bytes.len() < 4 {
            return Err(Error::InvalidInput(format!(
                "short read ({} bytes) from {cmd_file}",
                rsp_bytes.len()
            )));
        }
        let raw_drv_rsp =
            u32::from_le_bytes([rsp_bytes[0], rsp_bytes[1], rsp_bytes[2], rsp_bytes[3]]);
        let driver_status = SmuStatus::from_raw(raw_drv_rsp).unwrap_or(SmuStatus::Failed);

        // Step 4: Read 24-byte LE output args from smu_args.
        let out_bytes = self.read_bytes("smu_args")?;
        if out_bytes.len() < 24 {
            return Err(Error::InvalidInput(format!(
                "short read ({} bytes) from smu_args",
                out_bytes.len()
            )));
        }
        let mut out_args = [0u32; 6];
        let (chunks, _) = out_bytes.as_chunks::<4>();
        for (slot, chunk) in out_args.iter_mut().zip(chunks) {
            *slot = u32::from_le_bytes(*chunk);
        }

        // Step 5 (Safety Defense against ryzen_smu smu.c:213 false-OK bug):
        // Read the true hardware RSP register via read-only 4-byte SMN query while still locked.
        let hw_status = if let Some(rsp_addr) = verify_rsp_smn_addr {
            if self.sysfs_dir.join("smn").exists() {
                match self.read_smn_unlocked(rsp_addr) {
                    Ok(raw_hw) => SmuStatus::from_raw(raw_hw).ok(),
                    Err(_) => None,
                }
            } else {
                None
            }
        } else {
            None
        };

        Ok(MailboxResponse {
            driver_status,
            hw_status,
            args: out_args,
        })
    }

    fn read_smn(&self, addr: u32) -> Result<u32> {
        self.ensure_loaded()?;
        let mut tx = RyzenSmuTransaction {
            kind: TX_KIND_SMN_READ,
            selector: addr,
            status: 0,
            args: [0; 6],
        };
        if self.try_ioctl(&mut tx)?.is_some() {
            let status = SmuStatus::from_raw(tx.status).unwrap_or(SmuStatus::Failed);
            if status != SmuStatus::Ok {
                return Err(Error::Io {
                    path: DEFAULT_IOCTL_PATH.to_string(),
                    source: std::io::Error::other(format!(
                        "SMN read 0x{addr:08X} failed with SMU status {status:?}"
                    )),
                });
            }
            return Ok(tx.args[0]);
        }
        let _lock = self.acquire_lock()?;
        self.read_smn_unlocked(addr)
    }

    fn write_smn(&self, addr: u32, value: u32) -> Result<()> {
        self.ensure_loaded()?;
        let mut tx = RyzenSmuTransaction {
            kind: TX_KIND_SMN_WRITE,
            selector: addr,
            status: 0,
            args: [value, 0, 0, 0, 0, 0],
        };
        if self.try_ioctl(&mut tx)?.is_some() {
            let status = SmuStatus::from_raw(tx.status).unwrap_or(SmuStatus::Failed);
            if status != SmuStatus::Ok {
                return Err(Error::Io {
                    path: DEFAULT_IOCTL_PATH.to_string(),
                    source: std::io::Error::other(format!(
                        "SMN write 0x{addr:08X} failed with SMU status {status:?}"
                    )),
                });
            }
            return Ok(());
        }
        let _lock = self.acquire_lock()?;
        let mut pair = [0u8; 8];
        pair[..4].copy_from_slice(&addr.to_le_bytes());
        pair[4..].copy_from_slice(&value.to_le_bytes());
        self.write_exact("smn", &pair)
    }

    fn aod_eval(&self, method_id: u32, arg0: u32, arg1: u32) -> Result<Option<AodEvalResult>> {
        self.ensure_loaded()?;
        let mut req = RyzenSmuAodEval {
            method_id,
            arg0,
            arg1,
            ..Default::default()
        };
        if self.try_aod_ioctl(&mut req)?.is_some() {
            Ok(Some(req.into_result()))
        } else {
            Ok(None)
        }
    }

    fn read_dmi_table(&self) -> Option<Vec<u8>> {
        if self.sysfs_dir == Path::new(DEFAULT_SYSFS_PATH) {
            fs::read("/sys/firmware/dmi/tables/DMI").ok()
        } else {
            None
        }
    }

    fn read_spd_eeproms(&self) -> Vec<SpdEepromBlob> {
        if self.sysfs_dir != Path::new(DEFAULT_SYSFS_PATH) {
            return Vec::new();
        }
        let mut out = Vec::new();
        for driver in ["spd5118", "ee1004"] {
            let dir = Path::new("/sys/bus/i2c/drivers").join(driver);
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            let mut devs: Vec<(String, PathBuf)> = entries
                .filter_map(|e| e.ok())
                .filter_map(|e| {
                    let p = e.path();
                    if p.join("eeprom").exists() {
                        Some((e.file_name().to_string_lossy().into_owned(), p))
                    } else {
                        None
                    }
                })
                .collect();
            devs.sort_by(|a, b| a.0.cmp(&b.0));
            for (name, path) in devs {
                let Ok(bytes) = fs::read(path.join("eeprom")) else {
                    continue;
                };
                let temp_c = read_i2c_hwmon_temp_c(&path);
                out.push(SpdEepromBlob {
                    device_name: name,
                    driver: driver.into(),
                    bytes,
                    temp_c,
                });
            }
        }
        out
    }

    fn read_ccd_temps_c(&self) -> std::collections::BTreeMap<u32, f32> {
        if self.sysfs_dir == Path::new(DEFAULT_SYSFS_PATH) {
            crate::hw::hwmon::read_ccd_temps_c()
        } else {
            std::collections::BTreeMap::new()
        }
    }

    fn read_amdgpu_apu_telemetry(&self) -> Option<crate::hw::hwmon::AmdgpuApuTelemetry> {
        if self.sysfs_dir == Path::new(DEFAULT_SYSFS_PATH) {
            crate::hw::hwmon::read_amdgpu_apu_telemetry()
        } else {
            None
        }
    }

    fn read_tctl_temp_c(&self) -> Option<f32> {
        if self.sysfs_dir == Path::new(DEFAULT_SYSFS_PATH) {
            crate::hw::hwmon::read_cpu_tctl_c()
        } else {
            None
        }
    }

    fn read_board_sensors(&self) -> Option<crate::hw::hwmon::BoardSensors> {
        if self.sysfs_dir == Path::new(DEFAULT_SYSFS_PATH) {
            crate::hw::hwmon::read_board_sensors()
        } else {
            None
        }
    }

    fn read_cpufreq_clocks(&self) -> Option<crate::hw::throttle::CpufreqClocks> {
        if self.sysfs_dir == Path::new(DEFAULT_SYSFS_PATH) {
            crate::hw::throttle::read_cpufreq_clocks()
        } else {
            None
        }
    }

    fn read_pstate_msr(&self) -> Option<crate::hw::throttle::PstateMsrState> {
        if self.sysfs_dir != Path::new(DEFAULT_SYSFS_PATH) {
            return None;
        }
        // Prefer unprivileged read-only `/dev/ryzen_smu` `RYZEN_SMU_MSR_READ` ioctl,
        // falling back to `/dev/cpu/0/msr` on older `ryzen_smu` releases.
        let read_msr = |msr: u32| -> Option<u64> {
            let mut tx = RyzenSmuTransaction {
                kind: TX_KIND_MSR_READ,
                selector: msr,
                status: 0,
                args: [0; 6],
            };
            self.try_ioctl(&mut tx).ok()??;
            if SmuStatus::from_raw(tx.status).ok() == Some(SmuStatus::Ok) {
                Some((u64::from(tx.args[1]) << 32) | u64::from(tx.args[0]))
            } else {
                None
            }
        };
        if let Some(lim_raw) = read_msr(crate::hw::throttle::MSR_PSTATE_CUR_LIM as u32) {
            let ctl_raw = read_msr(crate::hw::throttle::MSR_PSTATE_CTL as u32);
            let stat_raw = read_msr(crate::hw::throttle::MSR_PSTATE_STAT as u32);
            let hwcr_raw = read_msr(crate::hw::throttle::MSR_HWCR as u32);
            return Some(crate::hw::throttle::PstateMsrState {
                cur_limit: (lim_raw & 0x7) as u8,
                max_val: ((lim_raw >> 4) & 0x7) as u8,
                cur_ctl: ctl_raw.map(|v| (v & 0x7) as u8),
                cur_pstate: stat_raw.map(|v| (v & 0x7) as u8),
                cpb_disabled: hwcr_raw.map(|v| (v & (1u64 << 25)) != 0),
            });
        }
        crate::hw::throttle::read_pstate_msr()
    }

    fn read_throttle_smn(&self) -> (Option<u32>, Option<u32>) {
        if self.sysfs_dir == Path::new(DEFAULT_SYSFS_PATH) {
            (
                self.read_smn(crate::hw::throttle::SMN_THM_TCON_PROCHOT)
                    .ok(),
                self.read_smn(crate::hw::throttle::SMN_THM_TCON_HTC).ok(),
            )
        } else {
            (None, None)
        }
    }
}

fn read_i2c_hwmon_temp_c(dev_dir: &Path) -> Option<f32> {
    let hwmon_dir = dev_dir.join("hwmon");
    let entries = fs::read_dir(hwmon_dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path().join("temp1_input");
        if let Ok(raw) = fs::read_to_string(p) {
            if let Ok(millic) = raw.trim().parse::<i32>() {
                return Some(millic as f32 / 1000.0);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ryzen_smu_transaction_abi_matches_kernel_layout() {
        assert_eq!(std::mem::size_of::<RyzenSmuTransaction>(), 36);
        assert_eq!(std::mem::offset_of!(RyzenSmuTransaction, args), 12);
        assert_eq!(RYZEN_SMU_TRANSACTION_IOCTL, 0xC024_B700);
        assert_eq!((TX_KIND_RSMU, TX_KIND_MP1, TX_KIND_SMN_READ), (0, 1, 3));
    }

    #[test]
    fn custom_sysfs_root_uses_only_its_legacy_files_by_default() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for name in ["mp1_smu_cmd", "smu_args"] {
            fs::write(root.join(name), []).unwrap();
        }
        let transport = SysfsTransport::new(root.to_owned()).with_lock_path(root.join("lock"));
        assert!(transport.ioctl_path.is_none());
        let args = [1, 23, 45, 67, 89, u32::MAX];
        let reply = transport.send_command(Mailbox::Mp1, 1, args, None).unwrap();
        assert_eq!(reply.effective_status(), SmuStatus::Ok);
        assert_eq!(reply.args, args);
        assert_eq!(
            fs::read(root.join("mp1_smu_cmd")).unwrap(),
            1u32.to_le_bytes()
        );
    }

    #[test]
    fn only_a_missing_node_or_unknown_ioctl_allows_legacy_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ryzen_smu");
        let transport =
            SysfsTransport::new(dir.path().to_owned()).with_ioctl_path(Some(path.clone()));
        let mut tx = RyzenSmuTransaction {
            kind: TX_KIND_MP1,
            selector: 0x19,
            status: 0,
            args: [1, 2, 3, 4, 5, 6],
        };
        assert!(transport
            .try_ioctl_with(&mut tx, |_, _| panic!("missing device"))
            .unwrap()
            .is_none());
        fs::write(&path, []).unwrap();
        // A regular file returns ENOTTY for the real ioctl.
        assert!(transport.try_ioctl(&mut tx).unwrap().is_none());
        for errno in [
            libc::EFAULT,
            libc::EIO,
            libc::EINTR,
            libc::ENODEV,
            libc::ENOENT,
        ] {
            // A failed copy back can follow a completed SMU write.
            let result = transport.try_ioctl_with(&mut tx, |_, _| {
                Err(std::io::Error::from_raw_os_error(errno))
            });
            assert!(
                matches!(result, Err(Error::Io{source, ..}) if source.raw_os_error() == Some(errno))
            );
        }
        assert!(transport
            .try_ioctl_with(&mut tx, |tx, _| {
                assert_eq!(tx.args, [1, 2, 3, 4, 5, 6]);
                tx.status = SmuStatus::PciFailed as u32;
                tx.args = [6, 5, 4, 3, 2, 1];
                Ok(())
            })
            .unwrap()
            .is_some());
        let reply = tx.mailbox_response();
        assert_eq!(reply.hw_status, Some(SmuStatus::PciFailed));
        assert_eq!(reply.effective_status(), SmuStatus::PciFailed);
        assert_eq!(reply.args, [6, 5, 4, 3, 2, 1]);
    }

    #[test]
    fn read_only_ioctl_node_falls_back_to_rdonly_open() {
        use std::os::unix::fs::PermissionsExt;

        // Private from the start so the node can't be swapped for a symlink before the chmods.
        let dir = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let path = dir.path().join("ryzen_smu");
        fs::write(&path, []).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();

        let transport =
            SysfsTransport::new(dir.path().to_owned()).with_ioctl_path(Some(path.clone()));
        let mut tx = RyzenSmuTransaction {
            kind: TX_KIND_RSMU,
            selector: 0xD5,
            status: 0,
            args: [0; 6],
        };
        assert!(transport
            .try_ioctl_with(&mut tx, |tx, _| {
                tx.status = SmuStatus::Ok as u32;
                tx.args[0] = (-10i16 as u16) as u32;
                Ok(())
            })
            .unwrap()
            .is_some());
        assert_eq!(tx.args[0], (-10i16 as u16) as u32);

        // Kernel -EPERM on a non-allowlisted write maps to PermissionDenied without fallback.
        let denied = transport.try_ioctl_with(&mut tx, |_, _| {
            Err(std::io::Error::from_raw_os_error(libc::EPERM))
        });
        assert!(matches!(denied, Err(Error::PermissionDenied { .. })));

        // Restore writable mode so TempDir cleanup succeeds cleanly.
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o644));
    }

    fn pm_error(kind: ErrorKind) -> Error {
        map_io_err(Path::new("pm_table"), kind.into())
    }

    #[test]
    fn pm_snapshot_restarts_after_a_stale_chunk() {
        let mut reads = [Err(pm_error(ErrorKind::WouldBlock)), Ok(vec![2; 8192])].into_iter();
        let snapshot = read_pm_snapshot(|| reads.next().unwrap()).unwrap();

        assert_eq!(snapshot, vec![2; 8192]);
        assert!(reads.next().is_none());
    }

    #[test]
    fn pm_snapshot_stops_after_three_stale_reads_or_one_other_error() {
        for (kind, expected_attempts) in [(ErrorKind::WouldBlock, 3), (ErrorKind::Other, 1)] {
            let mut attempts = 0;
            let error = read_pm_snapshot(|| {
                attempts += 1;
                Err(pm_error(kind))
            })
            .unwrap_err();

            assert!(matches!(error, Error::Io { source, .. } if source.kind() == kind));
            assert_eq!(attempts, expected_attempts);
        }
    }

    #[test]
    fn pm_snapshot_retries_transient_eio_with_backoff() {
        let mut sleeps = Vec::new();
        let mut reads = [
            Err(map_io_err(
                Path::new("pm_table"),
                std::io::Error::from_raw_os_error(libc::EIO),
            )),
            Err(map_io_err(
                Path::new("pm_table"),
                std::io::Error::from_raw_os_error(libc::EIO),
            )),
            Ok(vec![7; 64]),
        ]
        .into_iter();
        let snapshot =
            read_pm_snapshot_with_delay(|| reads.next().unwrap(), |d| sleeps.push(d)).unwrap();

        assert_eq!(snapshot, vec![7; 64]);
        assert_eq!(
            sleeps,
            vec![Duration::from_millis(15), Duration::from_millis(40)]
        );

        // Persistent EIO stops after 3 total attempts (initial + 2 retries).
        let mut attempts = 0;
        let mut exhausted_sleeps = Vec::new();
        let err = read_pm_snapshot_with_delay(
            || {
                attempts += 1;
                Err(map_io_err(
                    Path::new("pm_table"),
                    std::io::Error::from_raw_os_error(libc::EIO),
                ))
            },
            |d| exhausted_sleeps.push(d),
        )
        .unwrap_err();
        assert!(matches!(
            err,
            Error::Io { source, .. } if source.raw_os_error() == Some(libc::EIO)
        ));
        assert_eq!(attempts, 3);
        assert_eq!(exhausted_sleeps.len(), 2);
    }
}
