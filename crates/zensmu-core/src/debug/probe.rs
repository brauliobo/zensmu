//! Read-only system/PCI/module/SMU probe and explicit raw debug SMU/SMN helpers.

use super::gpu_metrics::{scan_drm_gpu_metrics, GpuMetricsSnapshot};
use crate::error::{Error, Result, SmuStatus};
use crate::hw::identity::{read_host_cpuid, read_host_cpuid_pkg_type, CpuidInfo};
use crate::hw::profiles::capabilities_for;
use crate::ops::co::{HEALTH_CHECK_ARG, HEALTH_CHECK_EXPECTED};
use crate::transport::{DriverSysfsInfo, SmuTransport};
use crate::types::{Codename, Mailbox, SmuArgs};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

/// Standard SMU opcodes that are always strictly read-only across all Ryzen families.
pub const READONLY_DEBUG_OPCODES: &[u32] = &[0x01, 0x02];

/// Returns `true` when `opcode` is universally read-only (`0x01` TestMessage, `0x02` GetSmuVersion).
pub fn is_readonly_debug_opcode(opcode: u32) -> bool {
    READONLY_DEBUG_OPCODES.contains(&opcode)
}

/// Parse an unsigned 32-bit integer in hexadecimal (`0x...`) or decimal form.
pub fn parse_u32_auto(raw: &str) -> Result<u32> {
    let trimmed = raw.trim();
    let parsed = if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u32::from_str_radix(hex, 16)
    } else {
        trimmed.parse::<u32>()
    };
    parsed.map_err(|_| {
        Error::InvalidInput(format!("invalid u32 value '{raw}' (use decimal or 0xHEX)"))
    })
}

/// Privacy-safe summary of a PCI device (typically AMD Root Complex `0000:00:00.0`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PciDeviceSummary {
    pub slot: String,
    pub vendor: String,
    pub device: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subsystem_vendor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subsystem_device: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
}

impl PciDeviceSummary {
    /// Formatted `"VVVV:DDDD"` pair without `0x` prefixes (e.g. `"1022:13e0"`).
    pub fn vendor_device_id(&self) -> String {
        format!(
            "{}:{}",
            self.vendor.trim_start_matches("0x"),
            self.device.trim_start_matches("0x")
        )
    }
}

/// Loaded kernel module relevant to AMD SMU/telemetry debugging.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadedModuleSummary {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
}

/// Result of a single raw SMU mailbox command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmuRawCallResult {
    pub mailbox: Mailbox,
    pub opcode: u32,
    pub input_args: SmuArgs,
    pub driver_status: SmuStatus,
    pub driver_status_code: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hw_status: Option<SmuStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hw_status_code: Option<u32>,
    pub effective_status: SmuStatus,
    pub output_args: SmuArgs,
}

/// Result of a single read-only 32-bit SMN register read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmnReadResult {
    pub addr: u32,
    pub value: u32,
}

/// Outcome of a read-only mailbox probe (`TestMessage` / `GetSmuVersion`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmuProbeOutcome {
    pub ok: bool,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw: Option<SmuRawCallResult>,
}

/// Complete strictly read-only system & SMU debug probe snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SystemDebugProbe {
    pub zensmu_version: String,
    pub cpuid: Option<CpuidInfo>,
    pub cpuid_pkg_type: Option<u32>,
    pub root_complex: Option<PciDeviceSummary>,
    pub loaded_modules: Vec<LoadedModuleSummary>,
    pub driver: Option<DriverSysfsInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub driver_error: Option<String>,
    pub codename: Option<Codename>,
    pub capabilities_supported: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rsmu_test_message: Option<SmuProbeOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rsmu_smu_version: Option<SmuProbeOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mp1_test_message: Option<SmuProbeOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mp1_smu_version: Option<SmuProbeOutcome>,
    pub gpu_metrics: Vec<GpuMetricsSnapshot>,
}

/// Detect the host PCI Root Complex (`0000:00:00.0`) from Linux sysfs (unprivileged).
pub fn detect_root_complex_pci() -> Option<PciDeviceSummary> {
    read_pci_device_dir(
        Path::new("/sys/bus/pci/devices/0000:00:00.0"),
        "0000:00:00.0",
    )
}

pub(crate) fn read_pci_device_dir(dir: &Path, slot: &str) -> Option<PciDeviceSummary> {
    let vendor = read_trimmed(&dir.join("vendor"))?;
    let device = read_trimmed(&dir.join("device"))?;
    let subsystem_vendor = read_trimmed(&dir.join("subsystem_vendor"));
    let subsystem_device = read_trimmed(&dir.join("subsystem_device"));
    let driver = fs::read_link(dir.join("driver"))
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()));
    Some(PciDeviceSummary {
        slot: slot.to_string(),
        vendor,
        device,
        subsystem_vendor,
        subsystem_device,
        driver,
    })
}

/// Parse `/proc/modules` and keep only AMD/SMU/telemetry-relevant kernel modules.
pub(crate) fn parse_relevant_modules(proc_modules: &str) -> Vec<LoadedModuleSummary> {
    let mut modules = Vec::new();
    for line in proc_modules.lines() {
        let mut parts = line.split_whitespace();
        let Some(name) = parts.next() else {
            continue;
        };
        let relevant = matches!(
            name,
            "ryzen_smu"
                | "k10temp"
                | "amdgpu"
                | "amd_hsmp"
                | "hsmp_acpi"
                | "ccp"
                | "amd_nb"
                | "amd_pstate"
                | "amd_pstate_ut"
        ) || name.starts_with("zenpower");
        if relevant {
            let size_bytes = parts.next().and_then(|s| s.parse::<u64>().ok());
            modules.push(LoadedModuleSummary {
                name: name.to_string(),
                size_bytes,
            });
        }
    }
    modules.sort_by(|a, b| a.name.cmp(&b.name));
    modules
}

/// Collect a complete strictly read-only system & SMU debug probe snapshot.
/// Never sends any mutating SMU command and never errors even when `ryzen_smu` is absent.
pub fn collect_system_debug_probe(
    transport: &dyn SmuTransport,
    include_raw_gpu_metrics: bool,
) -> SystemDebugProbe {
    let cpuid = read_host_cpuid();
    let cpuid_pkg_type = read_host_cpuid_pkg_type();
    let root_complex = detect_root_complex_pci();
    let loaded_modules = fs::read_to_string("/proc/modules")
        .map(|s| parse_relevant_modules(&s))
        .unwrap_or_default();
    let gpu_metrics = scan_drm_gpu_metrics(Path::new("/sys/class/drm"), include_raw_gpu_metrics);

    collect_system_debug_probe_inner(
        transport,
        cpuid,
        cpuid_pkg_type,
        root_complex,
        loaded_modules,
        gpu_metrics,
    )
}

pub(super) fn collect_system_debug_probe_inner(
    transport: &dyn SmuTransport,
    cpuid: Option<CpuidInfo>,
    cpuid_pkg_type: Option<u32>,
    root_complex: Option<PciDeviceSummary>,
    loaded_modules: Vec<LoadedModuleSummary>,
    gpu_metrics: Vec<GpuMetricsSnapshot>,
) -> SystemDebugProbe {
    let zensmu_version = env!("CARGO_PKG_VERSION").to_string();
    let mut driver_error = None;
    let driver = match transport.read_info() {
        Ok(info) => Some(info),
        Err(err) => {
            driver_error = Some(err.to_string());
            None
        }
    };

    let codename = driver
        .as_ref()
        .and_then(|d| Codename::from_driver_id(d.codename_id));
    let capabilities = codename.and_then(capabilities_for);
    let capabilities_supported = capabilities.is_some();

    let (rsmu_rsp, mp1_rsp) = match (&driver, &capabilities) {
        (Some(drv), Some(caps))
            if crate::hw::identity::driver_has_false_ok_bug(&drv.drv_version) =>
        {
            (caps.rsp_addrs.rsmu_rsp, caps.rsp_addrs.mp1_rsp)
        }
        _ => (None, None),
    };

    let mut rsmu_test_message = None;
    let mut rsmu_smu_version = None;
    let mut mp1_test_message = None;
    let mut mp1_smu_version = None;

    if let Some(ref drv) = driver {
        if drv.has_rsmu {
            rsmu_test_message = Some(probe_test_message(transport, Mailbox::Rsmu, rsmu_rsp));
            rsmu_smu_version = Some(probe_smu_version(transport, Mailbox::Rsmu, rsmu_rsp));
        }
        // Only probe MP1 when the driver exposes a valid MP1 interface (mp1_if_version < 5).
        if drv.mp1_if_version < 5 {
            mp1_test_message = Some(probe_test_message(transport, Mailbox::Mp1, mp1_rsp));
            mp1_smu_version = Some(probe_smu_version(transport, Mailbox::Mp1, mp1_rsp));
        }
    }

    SystemDebugProbe {
        zensmu_version,
        cpuid,
        cpuid_pkg_type,
        root_complex,
        loaded_modules,
        driver,
        driver_error,
        codename,
        capabilities_supported,
        rsmu_test_message,
        rsmu_smu_version,
        mp1_test_message,
        mp1_smu_version,
        gpu_metrics,
    }
}

/// Execute a single SMU mailbox command and return full raw response details.
pub fn execute_debug_smu(
    transport: &dyn SmuTransport,
    mailbox: Mailbox,
    opcode: u32,
    args: SmuArgs,
    verify_rsp_smn_addr: Option<u32>,
) -> Result<SmuRawCallResult> {
    let resp = transport.send_command(mailbox, opcode, args, verify_rsp_smn_addr)?;
    let effective = resp.effective_status();
    Ok(SmuRawCallResult {
        mailbox,
        opcode,
        input_args: args,
        driver_status: resp.driver_status,
        driver_status_code: resp.driver_status.raw_code(),
        hw_status: resp.hw_status,
        hw_status_code: resp.hw_status.map(SmuStatus::raw_code),
        effective_status: effective,
        output_args: resp.args,
    })
}

/// Execute a strictly read-only 32-bit SMN register read via `ryzen_smu`.
pub fn execute_debug_smn_read(transport: &dyn SmuTransport, addr: u32) -> Result<SmnReadResult> {
    let value = transport.read_smn(addr)?;
    Ok(SmnReadResult { addr, value })
}

fn probe_test_message(
    transport: &dyn SmuTransport,
    mailbox: Mailbox,
    verify_rsp: Option<u32>,
) -> SmuProbeOutcome {
    let args = [HEALTH_CHECK_ARG, 0, 0, 0, 0, 0];
    match execute_debug_smu(transport, mailbox, 0x01, args, verify_rsp) {
        Ok(res) if res.effective_status.is_ok() && res.output_args[0] == HEALTH_CHECK_EXPECTED => {
            SmuProbeOutcome {
                ok: true,
                detail: format!("OK (0x{:04X})", res.output_args[0]),
                raw: Some(res),
            }
        }
        Ok(res) if res.effective_status.is_ok() => SmuProbeOutcome {
            ok: false,
            detail: format!(
                "unexpected arg0 0x{:08X} (expected 0x{:04X})",
                res.output_args[0], HEALTH_CHECK_EXPECTED
            ),
            raw: Some(res),
        },
        Ok(res) => SmuProbeOutcome {
            ok: false,
            detail: res.effective_status.label().to_string(),
            raw: Some(res),
        },
        Err(err) => SmuProbeOutcome {
            ok: false,
            detail: err.to_string(),
            raw: None,
        },
    }
}

fn probe_smu_version(
    transport: &dyn SmuTransport,
    mailbox: Mailbox,
    verify_rsp: Option<u32>,
) -> SmuProbeOutcome {
    match execute_debug_smu(transport, mailbox, 0x02, [1, 0, 0, 0, 0, 0], verify_rsp) {
        Ok(res) if res.effective_status.is_ok() => {
            let v = res.output_args[0];
            let formatted = format_smu_version_u32(v);
            SmuProbeOutcome {
                ok: true,
                detail: format!("OK ({formatted}, raw 0x{v:08X})"),
                raw: Some(res),
            }
        }
        Ok(res) => SmuProbeOutcome {
            ok: false,
            detail: res.effective_status.label().to_string(),
            raw: Some(res),
        },
        Err(err) => SmuProbeOutcome {
            ok: false,
            detail: err.to_string(),
            raw: None,
        },
    }
}

fn format_smu_version_u32(raw: u32) -> String {
    let b3 = (raw >> 24) & 0xFF;
    let b2 = (raw >> 16) & 0xFF;
    let b1 = (raw >> 8) & 0xFF;
    let b0 = raw & 0xFF;
    if b3 != 0 {
        format!("{b3}.{b2}.{b1}.{b0}")
    } else {
        format!("{b2}.{b1}.{b0}")
    }
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}
