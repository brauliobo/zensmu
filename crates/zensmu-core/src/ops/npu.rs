//! AMD XDNA / XDNA2 NPU discovery, telemetry, and firmware power-mode control via Linux `amdxdna`.
//!
//! Linux's mainline `amdxdna` accel driver (`/dev/accel/accel*`) does not expose manual NPU
//! frequency/voltage overclocking beyond firmware limits, but it exposes live NPU clocks,
//! power sensors, TOPS/task utilization, AIE topology, preemption toggles, and firmware DPM
//! power modes (`default`, `low`, `medium`, `high`, `turbo`) via `DRM_IOCTL_AMDXDNA_GET_INFO`
//! and `DRM_IOCTL_AMDXDNA_SET_STATE`.

use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

/// Firmware DPM power mode supported by `DRM_AMDXDNA_SET_POWER_MODE` / `DRM_AMDXDNA_GET_POWER_MODE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NpuPowerMode {
    /// Firmware-calculated dynamic DPM (`POWER_MODE_DEFAULT = 0`).
    Default = 0,
    /// Lowest DPM clock/power floor (`POWER_MODE_LOW = 1`).
    Low = 1,
    /// Medium DPM profile (`POWER_MODE_MEDIUM = 2`).
    Medium = 2,
    /// Highest standard DPM profile (`POWER_MODE_HIGH = 3`).
    High = 3,
    /// Maximum firmware power/clock ceiling (`POWER_MODE_TURBO = 4`).
    Turbo = 4,
}

impl NpuPowerMode {
    pub const ALL: [Self; 5] = [
        Self::Default,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::Turbo,
    ];

    pub fn from_raw(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Default),
            1 => Some(Self::Low),
            2 => Some(Self::Medium),
            3 => Some(Self::High),
            4 => Some(Self::Turbo),
            _ => None,
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "default" | "auto" => Some(Self::Default),
            "low" | "power-saving" | "powersave" => Some(Self::Low),
            "medium" | "med" | "balanced" => Some(Self::Medium),
            "high" | "performance" => Some(Self::High),
            "turbo" | "max" => Some(Self::Turbo),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Turbo => "turbo",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "Default (Auto DPM)",
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::Turbo => "Turbo (Max Firmware)",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Default => Self::Low,
            Self::Low => Self::Medium,
            Self::Medium => Self::High,
            Self::High => Self::Turbo,
            Self::Turbo => Self::Default,
        }
    }
}

impl fmt::Display for NpuPowerMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Live snapshot of an AMD XDNA / XDNA2 NPU exposed via Linux `amdxdna`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NpuSnapshot {
    /// True if an `amdxdna` accel device was found under `/sys/class/accel`.
    pub available: bool,
    /// Accel sysfs name (e.g. `"accel0"`).
    pub accel_name: Option<String>,
    /// Character device node (e.g. `"/dev/accel/accel0"`).
    pub device_node: Option<String>,
    /// PCI address (e.g. `"0000:65:00.1"`).
    pub pci_address: Option<String>,
    /// PCI vendor:device ID (e.g. `"1022:17f0"`).
    pub pci_id: Option<String>,
    /// Sysfs `vbnv` / board-variant string when present.
    pub vbnv: Option<String>,
    /// Sysfs PCI runtime power state (e.g. `"D0"`, `"D3cold"`).
    pub pci_power_state: Option<String>,
    /// Firmware version string (from ioctl or sysfs `fw_version`).
    pub fw_version: Option<String>,
    /// AIE hardware version (`major.minor`), columns, and rows.
    pub aie_version: Option<String>,
    pub aie_cols: Option<u16>,
    pub aie_rows: Option<u16>,
    /// Live clocks from `DRM_AMDXDNA_QUERY_CLOCK_METADATA`.
    pub mp_npu_clock_mhz: Option<u32>,
    pub h_clock_mhz: Option<u32>,
    /// Resource limits and live utilization from `DRM_AMDXDNA_QUERY_RESOURCE_INFO`.
    pub max_clock_mhz: Option<u64>,
    pub max_tops: Option<u64>,
    pub curr_tops: Option<u64>,
    pub max_tasks: Option<u64>,
    pub curr_tasks: Option<u64>,
    /// Live NPU power draw in Watts from `DRM_AMDXDNA_QUERY_SENSORS`.
    pub power_w: Option<f32>,
    /// Active firmware power mode from `DRM_AMDXDNA_GET_POWER_MODE`.
    pub power_mode: Option<NpuPowerMode>,
    /// Preemption states (`DRM_AMDXDNA_GET_*_PREEMPT_STATE`).
    pub force_preempt: Option<bool>,
    pub frame_boundary_preempt: Option<bool>,
    /// Optional sorted sysfs attribute names under `/sys/class/accel/accel*/device/` (populated in diagnostic reports).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sysfs_entries: Vec<String>,
    /// Optional kernel log lines mentioning `amdxdna`/`xdna` (populated in diagnostic reports when readable).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kernel_log_lines: Vec<String>,
    /// Diagnostic / capability notes (e.g. permission error opening `/dev/accel/accel0`).
    #[serde(default)]
    pub notes: Vec<String>,
}

impl NpuSnapshot {
    /// Compact one-line summary for Markdown tables and status banners.
    pub fn summary_line(&self) -> String {
        let dev = self.accel_name.as_deref().unwrap_or("accel0");
        let pci = self.pci_id.as_deref().unwrap_or("n/a");
        let mut parts = vec![format!("{dev} [{pci}]")];
        if let Some(ref fw) = self.fw_version {
            parts.push(format!("FW {fw}"));
        }
        if let (Some(c), Some(r)) = (self.aie_cols, self.aie_rows) {
            parts.push(format!("AIE {c}×{r}"));
        }
        if let Some(m) = self.power_mode {
            parts.push(format!("mode={}", m.as_str()));
        }
        if let Some(hc) = self.h_clock_mhz {
            parts.push(format!("H-Clk {hc} MHz"));
        }
        if let Some(w) = self.power_w {
            parts.push(format!("{w:.2} W"));
        }
        parts.join(" · ")
    }
}

/// Request to update AMD XDNA NPU state via `DRM_IOCTL_AMDXDNA_SET_STATE`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NpuSetRequest {
    pub power_mode: Option<NpuPowerMode>,
    pub force_preempt: Option<bool>,
    pub frame_boundary_preempt: Option<bool>,
}

/// Result of a `zensmu npu set` operation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpuSetResult {
    pub device_node: String,
    pub dry_run: bool,
    pub applied: bool,
    pub changes: Vec<String>,
    pub snapshot: NpuSnapshot,
}

#[cfg(target_os = "linux")]
mod uapi {
    // Matches Linux UAPI `<drm/amdxdna_accel.h>` and `<drm/drm.h>`:
    // DRM_IOCTL_BASE = 'd' (0x64), DRM_COMMAND_BASE = 0x40.
    // _IOWR('d', 0x40 + 7, 16) = 0xC010_6447
    // _IOWR('d', 0x40 + 8, 16) = 0xC010_6448
    pub const DRM_IOCTL_AMDXDNA_GET_INFO: libc::c_ulong = 0xC010_6447;
    pub const DRM_IOCTL_AMDXDNA_SET_STATE: libc::c_ulong = 0xC010_6448;

    pub const DRM_AMDXDNA_QUERY_AIE_METADATA: u32 = 1;
    pub const DRM_AMDXDNA_QUERY_CLOCK_METADATA: u32 = 3;
    pub const DRM_AMDXDNA_QUERY_SENSORS: u32 = 4;
    pub const DRM_AMDXDNA_QUERY_FIRMWARE_VERSION: u32 = 8;
    pub const DRM_AMDXDNA_GET_POWER_MODE: u32 = 9;
    pub const DRM_AMDXDNA_GET_FORCE_PREEMPT_STATE: u32 = 11;
    pub const DRM_AMDXDNA_QUERY_RESOURCE_INFO: u32 = 12;
    pub const DRM_AMDXDNA_GET_FRAME_BOUNDARY_PREEMPT_STATE: u32 = 13;

    pub const DRM_AMDXDNA_SET_POWER_MODE: u32 = 0;
    pub const DRM_AMDXDNA_SET_FORCE_PREEMPT: u32 = 3;
    pub const DRM_AMDXDNA_SET_FRAME_BOUNDARY_PREEMPT: u32 = 4;

    pub const AMDXDNA_SENSOR_TYPE_POWER: u8 = 0;

    #[repr(C)]
    #[derive(Default)]
    pub struct AmdxdnaDrmGetInfo {
        pub param: u32,
        pub buffer_size: u32,
        pub buffer: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    pub struct AmdxdnaDrmSetState {
        pub param: u32,
        pub buffer_size: u32,
        pub buffer: u64,
    }

    #[repr(C)]
    #[derive(Default, Copy, Clone)]
    pub struct AmdxdnaDrmQueryAieVersion {
        pub major: u32,
        pub minor: u32,
    }

    #[repr(C)]
    #[derive(Default, Copy, Clone)]
    pub struct AmdxdnaDrmQueryAieTileMetadata {
        pub row_count: u16,
        pub row_start: u16,
        pub dma_channel_count: u16,
        pub lock_count: u16,
        pub event_reg_count: u16,
        pub pad: [u16; 3],
    }

    #[repr(C)]
    #[derive(Default, Copy, Clone)]
    pub struct AmdxdnaDrmQueryAieMetadata {
        pub col_size: u32,
        pub cols: u16,
        pub rows: u16,
        pub version: AmdxdnaDrmQueryAieVersion,
        pub core: AmdxdnaDrmQueryAieTileMetadata,
        pub mem: AmdxdnaDrmQueryAieTileMetadata,
        pub shim: AmdxdnaDrmQueryAieTileMetadata,
    }

    #[repr(C)]
    #[derive(Default, Copy, Clone)]
    pub struct AmdxdnaDrmQueryClock {
        pub name: [u8; 16],
        pub freq_mhz: u32,
        pub pad: u32,
    }

    #[repr(C)]
    #[derive(Default, Copy, Clone)]
    pub struct AmdxdnaDrmQueryClockMetadata {
        pub mp_npu_clock: AmdxdnaDrmQueryClock,
        pub h_clock: AmdxdnaDrmQueryClock,
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    pub struct AmdxdnaDrmQuerySensor {
        pub label: [u8; 64],
        pub input: u32,
        pub max: u32,
        pub average: u32,
        pub highest: u32,
        pub status: [u8; 64],
        pub units: [u8; 16],
        pub unitm: i8,
        pub sensor_type: u8,
        pub pad: [u8; 6],
    }

    impl Default for AmdxdnaDrmQuerySensor {
        fn default() -> Self {
            Self {
                label: [0; 64],
                input: 0,
                max: 0,
                average: 0,
                highest: 0,
                status: [0; 64],
                units: [0; 16],
                unitm: 0,
                sensor_type: 0,
                pad: [0; 6],
            }
        }
    }

    #[repr(C)]
    #[derive(Default, Copy, Clone)]
    pub struct AmdxdnaDrmPowerMode {
        pub power_mode: u8,
        pub pad: [u8; 7],
    }

    #[repr(C)]
    #[derive(Default, Copy, Clone)]
    pub struct AmdxdnaDrmFirmwareVersion {
        pub major: u32,
        pub minor: u32,
        pub patch: u32,
        pub build: u32,
    }

    #[repr(C)]
    #[derive(Default, Copy, Clone)]
    pub struct AmdxdnaDrmGetResourceInfo {
        pub npu_clk_max: u64,
        pub npu_tops_max: u64,
        pub npu_task_max: u64,
        pub npu_tops_curr: u64,
        pub npu_task_curr: u64,
    }

    #[repr(C)]
    #[derive(Default, Copy, Clone)]
    pub struct AmdxdnaDrmAttributeState {
        pub state: u8,
        pub pad: [u8; 7],
    }
}

#[derive(Debug, Clone)]
struct DiscoveredAccel {
    accel_name: String,
    device_node: PathBuf,
    device_dir: PathBuf,
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn discover_amdxdna_under(accel_root: &Path) -> Option<DiscoveredAccel> {
    let mut entries: Vec<_> = fs::read_dir(accel_root)
        .ok()?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("accel"))
        .collect();
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let accel_name = entry.file_name().to_string_lossy().into_owned();
        let device_dir = entry.path().join("device");
        let driver_link = fs::read_link(device_dir.join("driver")).ok();
        let is_amdxdna = driver_link
            .as_ref()
            .and_then(|p| p.file_name())
            .is_some_and(|n| n.to_string_lossy() == "amdxdna");
        if is_amdxdna {
            return Some(DiscoveredAccel {
                device_node: PathBuf::from(format!("/dev/accel/{accel_name}")),
                accel_name,
                device_dir,
            });
        }
    }
    None
}

fn populate_sysfs_metadata(snap: &mut NpuSnapshot, dev: &DiscoveredAccel) {
    snap.available = true;
    snap.accel_name = Some(dev.accel_name.clone());
    snap.device_node = Some(dev.device_node.display().to_string());
    if let Ok(resolved) = fs::canonicalize(&dev.device_dir) {
        if let Some(slot) = resolved.file_name() {
            snap.pci_address = Some(slot.to_string_lossy().into_owned());
        }
    }
    let vendor = read_trimmed(&dev.device_dir.join("vendor"));
    let device = read_trimmed(&dev.device_dir.join("device"));
    if let (Some(v), Some(d)) = (vendor, device) {
        let v_clean = v.strip_prefix("0x").unwrap_or(&v);
        let d_clean = d.strip_prefix("0x").unwrap_or(&d);
        snap.pci_id = Some(format!("{v_clean}:{d_clean}"));
    }
    snap.vbnv = read_trimmed(&dev.device_dir.join("vbnv"));
    snap.pci_power_state = read_trimmed(&dev.device_dir.join("power_state"));
    snap.fw_version = read_trimmed(&dev.device_dir.join("fw_version"));
}

#[cfg(target_os = "linux")]
fn ioctl_get_info<T: Default>(fd: std::os::fd::RawFd, param: u32) -> std::io::Result<T> {
    let mut out = T::default();
    let mut req = uapi::AmdxdnaDrmGetInfo {
        param,
        buffer_size: std::mem::size_of::<T>() as u32,
        buffer: (&mut out as *mut T) as u64,
    };
    // SAFETY: `req` matches `struct amdxdna_drm_get_info` in Linux `<drm/amdxdna_accel.h>`
    // and points to valid writable storage `out` of `buffer_size` bytes.
    let rc = unsafe { libc::ioctl(fd, uapi::DRM_IOCTL_AMDXDNA_GET_INFO, &mut req) };
    if rc < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(out)
}

#[cfg(target_os = "linux")]
fn ioctl_set_state<T>(fd: std::os::fd::RawFd, param: u32, val: &T) -> std::io::Result<()> {
    let mut req = uapi::AmdxdnaDrmSetState {
        param,
        buffer_size: std::mem::size_of::<T>() as u32,
        buffer: (val as *const T) as u64,
    };
    // SAFETY: `req` matches `struct amdxdna_drm_set_state` in Linux `<drm/amdxdna_accel.h>`
    // and points to valid readable storage `val` of `buffer_size` bytes.
    let rc = unsafe { libc::ioctl(fd, uapi::DRM_IOCTL_AMDXDNA_SET_STATE, &mut req) };
    if rc < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn scale_sensor_watts(input: u32, unitm: i8) -> f32 {
    let factor = 10f64.powi(i32::from(unitm));
    (f64::from(input) * factor) as f32
}

/// Probe the host for an AMD XDNA / XDNA2 NPU (`amdxdna`) and read live telemetry/state.
pub fn read_npu_snapshot() -> NpuSnapshot {
    read_npu_snapshot_under(Path::new("/sys/class/accel"))
}

/// Probe the host NPU plus extended diagnostic details (sysfs attributes + `amdxdna` kernel log lines)
/// for `zensmu report` and `zensmu npu --diag`.
pub fn read_npu_diagnostics() -> NpuSnapshot {
    let mut snap = read_npu_snapshot();
    if !snap.available {
        return snap;
    }
    if let Some(dev) = discover_amdxdna_under(Path::new("/sys/class/accel")) {
        if let Ok(entries) = fs::read_dir(&dev.device_dir) {
            let mut names: Vec<String> = entries
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            snap.sysfs_entries = names;
        }
    }
    snap.kernel_log_lines = read_xdna_kernel_logs();
    snap
}

fn read_xdna_kernel_logs() -> Vec<String> {
    let filter = |text: &str| -> Vec<String> {
        text.lines()
            .map(str::trim)
            .filter(|l| {
                let lo = l.to_ascii_lowercase();
                lo.contains("amdxdna") || lo.contains("xdna")
            })
            .take(25)
            .map(str::to_string)
            .collect()
    };
    if let Ok(out) = std::process::Command::new("dmesg").arg("-T").output() {
        if out.status.success() {
            return filter(&String::from_utf8_lossy(&out.stdout));
        }
    }
    if let Ok(out) = std::process::Command::new("journalctl")
        .args(["-k", "-b", "--no-pager", "-n", "400"])
        .output()
    {
        if out.status.success() {
            return filter(&String::from_utf8_lossy(&out.stdout));
        }
    }
    Vec::new()
}

pub(crate) fn read_npu_snapshot_under(accel_root: &Path) -> NpuSnapshot {
    let mut snap = NpuSnapshot::default();
    let Some(dev) = discover_amdxdna_under(accel_root) else {
        return snap;
    };
    populate_sysfs_metadata(&mut snap, &dev);

    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&dev.device_node)
            .or_else(|_| fs::File::open(&dev.device_node));
        let file = match file {
            Ok(f) => f,
            Err(err) => {
                snap.notes.push(format!(
                    "Could not open {} for live amdxdna ioctl telemetry ({err}); run with sudo or add user to the 'render' group.",
                    dev.device_node.display()
                ));
                return snap;
            }
        };
        let fd = file.as_raw_fd();

        if let Ok(fw) = ioctl_get_info::<uapi::AmdxdnaDrmFirmwareVersion>(
            fd,
            uapi::DRM_AMDXDNA_QUERY_FIRMWARE_VERSION,
        ) {
            if fw.major > 0 || fw.minor > 0 || fw.patch > 0 || fw.build > 0 {
                snap.fw_version = Some(format!(
                    "{}.{}.{}.{}",
                    fw.major, fw.minor, fw.patch, fw.build
                ));
            }
        }
        if let Ok(meta) = ioctl_get_info::<uapi::AmdxdnaDrmQueryAieMetadata>(
            fd,
            uapi::DRM_AMDXDNA_QUERY_AIE_METADATA,
        ) {
            snap.aie_cols = Some(meta.cols);
            snap.aie_rows = Some(meta.rows);
            snap.aie_version = Some(format!("{}.{}", meta.version.major, meta.version.minor));
        }
        if let Ok(clk) = ioctl_get_info::<uapi::AmdxdnaDrmQueryClockMetadata>(
            fd,
            uapi::DRM_AMDXDNA_QUERY_CLOCK_METADATA,
        ) {
            snap.mp_npu_clock_mhz = Some(clk.mp_npu_clock.freq_mhz);
            snap.h_clock_mhz = Some(clk.h_clock.freq_mhz);
        }
        if let Ok(pm) =
            ioctl_get_info::<uapi::AmdxdnaDrmPowerMode>(fd, uapi::DRM_AMDXDNA_GET_POWER_MODE)
        {
            snap.power_mode = NpuPowerMode::from_raw(pm.power_mode);
        }
        if let Ok(res) = ioctl_get_info::<uapi::AmdxdnaDrmGetResourceInfo>(
            fd,
            uapi::DRM_AMDXDNA_QUERY_RESOURCE_INFO,
        ) {
            snap.max_clock_mhz = (res.npu_clk_max > 0).then_some(res.npu_clk_max);
            snap.max_tops = (res.npu_tops_max > 0).then_some(res.npu_tops_max);
            snap.curr_tops = Some(res.npu_tops_curr);
            snap.max_tasks = (res.npu_task_max > 0).then_some(res.npu_task_max);
            snap.curr_tasks = Some(res.npu_task_curr);
        }
        if let Ok(sensor) =
            ioctl_get_info::<uapi::AmdxdnaDrmQuerySensor>(fd, uapi::DRM_AMDXDNA_QUERY_SENSORS)
        {
            if sensor.sensor_type == uapi::AMDXDNA_SENSOR_TYPE_POWER {
                let watts = scale_sensor_watts(sensor.input, sensor.unitm);
                if watts.is_finite() && watts >= 0.0 {
                    snap.power_w = Some(watts);
                }
            }
        }
        if let Ok(fp) = ioctl_get_info::<uapi::AmdxdnaDrmAttributeState>(
            fd,
            uapi::DRM_AMDXDNA_GET_FORCE_PREEMPT_STATE,
        ) {
            snap.force_preempt = Some(fp.state != 0);
        }
        if let Ok(fbp) = ioctl_get_info::<uapi::AmdxdnaDrmAttributeState>(
            fd,
            uapi::DRM_AMDXDNA_GET_FRAME_BOUNDARY_PREEMPT_STATE,
        ) {
            snap.frame_boundary_preempt = Some(fbp.state != 0);
        }
    }

    snap
}

/// Apply NPU power mode and/or preemption changes via `DRM_IOCTL_AMDXDNA_SET_STATE`.
pub fn set_npu_state(req: &NpuSetRequest, dry_run: bool) -> Result<NpuSetResult> {
    if req.power_mode.is_none()
        && req.force_preempt.is_none()
        && req.frame_boundary_preempt.is_none()
    {
        return Err(Error::InvalidInput(
            "specify at least one NPU setting (--power-mode, --force-preempt, or --frame-boundary-preempt)"
                .into(),
        ));
    }

    let before = read_npu_snapshot();
    let Some(device_node) = before.device_node.clone() else {
        return Err(Error::UnsupportedCapability {
            capability: "amdxdna_npu",
            codename: "host (no /sys/class/accel/accel* bound to amdxdna)".into(),
        });
    };

    let mut changes = Vec::new();
    if let Some(mode) = req.power_mode {
        let cur = before
            .power_mode
            .map(|m| m.as_str().to_string())
            .unwrap_or_else(|| "unknown".into());
        changes.push(format!("power_mode: {cur} -> {}", mode.as_str()));
    }
    if let Some(en) = req.force_preempt {
        let cur = before
            .force_preempt
            .map(|b| if b { "on" } else { "off" })
            .unwrap_or("unknown");
        changes.push(format!(
            "force_preempt: {cur} -> {}",
            if en { "on" } else { "off" }
        ));
    }
    if let Some(en) = req.frame_boundary_preempt {
        let cur = before
            .frame_boundary_preempt
            .map(|b| if b { "on" } else { "off" })
            .unwrap_or("unknown");
        changes.push(format!(
            "frame_boundary_preempt: {cur} -> {}",
            if en { "on" } else { "off" }
        ));
    }

    if dry_run {
        return Ok(NpuSetResult {
            device_node,
            dry_run: true,
            applied: false,
            changes,
            snapshot: before,
        });
    }

    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&device_node)
            .map_err(|source| Error::Io {
                path: device_node.clone(),
                source,
            })?;
        let fd = file.as_raw_fd();

        if let Some(mode) = req.power_mode {
            let payload = uapi::AmdxdnaDrmPowerMode {
                power_mode: mode as u8,
                pad: [0; 7],
            };
            ioctl_set_state(fd, uapi::DRM_AMDXDNA_SET_POWER_MODE, &payload).map_err(|source| {
                Error::Io {
                    path: format!("{device_node} (DRM_AMDXDNA_SET_POWER_MODE={mode})"),
                    source,
                }
            })?;
        }
        if let Some(en) = req.force_preempt {
            let payload = uapi::AmdxdnaDrmAttributeState {
                state: u8::from(en),
                pad: [0; 7],
            };
            ioctl_set_state(fd, uapi::DRM_AMDXDNA_SET_FORCE_PREEMPT, &payload).map_err(
                |source| Error::Io {
                    path: format!("{device_node} (DRM_AMDXDNA_SET_FORCE_PREEMPT)"),
                    source,
                },
            )?;
        }
        if let Some(en) = req.frame_boundary_preempt {
            let payload = uapi::AmdxdnaDrmAttributeState {
                state: u8::from(en),
                pad: [0; 7],
            };
            ioctl_set_state(fd, uapi::DRM_AMDXDNA_SET_FRAME_BOUNDARY_PREEMPT, &payload).map_err(
                |source| Error::Io {
                    path: format!("{device_node} (DRM_AMDXDNA_SET_FRAME_BOUNDARY_PREEMPT)"),
                    source,
                },
            )?;
        }

        let after = read_npu_snapshot();
        Ok(NpuSetResult {
            device_node,
            dry_run: false,
            applied: true,
            changes,
            snapshot: after,
        })
    }

    #[cfg(not(target_os = "linux"))]
    {
        Err(Error::UnsupportedCapability {
            capability: "amdxdna_npu",
            codename: "non-linux".into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_mode_roundtrip_and_aliases() {
        for mode in NpuPowerMode::ALL {
            assert_eq!(NpuPowerMode::from_raw(mode as u8), Some(mode));
            assert_eq!(NpuPowerMode::parse(mode.as_str()), Some(mode));
        }
        assert_eq!(NpuPowerMode::parse("auto"), Some(NpuPowerMode::Default));
        assert_eq!(NpuPowerMode::parse("max"), Some(NpuPowerMode::Turbo));
        assert_eq!(NpuPowerMode::parse("balanced"), Some(NpuPowerMode::Medium));
        assert_eq!(NpuPowerMode::parse("unknown"), None);
        assert_eq!(NpuPowerMode::from_raw(9), None);
    }

    #[test]
    fn sensor_scaling_handles_milliwatts_and_microwatts() {
        assert!((scale_sensor_watts(4500, -3) - 4.5).abs() < 1e-4);
        assert!((scale_sensor_watts(12_500_000, -6) - 12.5).abs() < 1e-4);
        assert!((scale_sensor_watts(8, 0) - 8.0).abs() < 1e-4);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn uapi_struct_sizes_match_kernel_amdxdna_accel_h() {
        assert_eq!(std::mem::size_of::<uapi::AmdxdnaDrmGetInfo>(), 16);
        assert_eq!(std::mem::size_of::<uapi::AmdxdnaDrmSetState>(), 16);
        assert_eq!(std::mem::size_of::<uapi::AmdxdnaDrmPowerMode>(), 8);
        assert_eq!(std::mem::size_of::<uapi::AmdxdnaDrmAttributeState>(), 8);
        assert_eq!(std::mem::size_of::<uapi::AmdxdnaDrmFirmwareVersion>(), 16);
        assert_eq!(std::mem::size_of::<uapi::AmdxdnaDrmQueryClock>(), 24);
        assert_eq!(
            std::mem::size_of::<uapi::AmdxdnaDrmQueryClockMetadata>(),
            48
        );
        assert_eq!(std::mem::size_of::<uapi::AmdxdnaDrmGetResourceInfo>(), 40);
    }

    #[test]
    fn sysfs_discovery_reads_amdxdna_metadata_when_present() {
        let dir = std::env::temp_dir().join(format!(
            "zensmu-npu-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let dev_dir = dir.join("accel0/device");
        let drv_dir = dir.join("drivers/amdxdna");
        fs::create_dir_all(&dev_dir).unwrap();
        fs::create_dir_all(&drv_dir).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&drv_dir, dev_dir.join("driver")).unwrap();
        fs::write(dev_dir.join("vendor"), "0x1022\n").unwrap();
        fs::write(dev_dir.join("device"), "0x17f0\n").unwrap();
        fs::write(dev_dir.join("fw_version"), "1.5.5.391\n").unwrap();
        fs::write(dev_dir.join("power_state"), "D0\n").unwrap();

        let snap = read_npu_snapshot_under(&dir);
        assert!(snap.available);
        assert_eq!(snap.accel_name.as_deref(), Some("accel0"));
        assert_eq!(snap.device_node.as_deref(), Some("/dev/accel/accel0"));
        assert_eq!(snap.pci_id.as_deref(), Some("1022:17f0"));
        assert_eq!(snap.fw_version.as_deref(), Some("1.5.5.391"));
        assert_eq!(snap.pci_power_state.as_deref(), Some("D0"));

        let _ = fs::remove_dir_all(&dir);
    }
}
