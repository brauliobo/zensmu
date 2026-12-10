//! Read-only system/PCI/module/SMU probe and explicit raw debug SMU/SMN helpers.

use super::acpi::{collect_platform_thermal_report, PlatformThermalConflictReport};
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

/// Maximum number of 32-bit dwords read in a single `execute_debug_smn_dump` call.
pub const MAX_SMN_DUMP_COUNT: u32 = 64;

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

/// Result of a strictly read-only contiguous 32-bit SMN register dump.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmnDumpResult {
    pub start_addr: u32,
    pub count: u32,
    pub entries: Vec<SmnReadResult>,
}

/// Unprivileged Linux `cpufreq` / ACPI / boost state summary (from `cpu0/cpufreq`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpufreqSummary {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub governor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpuinfo_min_khz: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpuinfo_max_khz: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scaling_min_khz: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scaling_max_khz: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub boost: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub energy_performance_preference: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_frequencies_khz: Vec<u32>,
}

/// Unprivileged DRM (`amdgpu`) power-cap, DPM, and OverDrive sysfs summary for a card.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DrmPowerControlsSummary {
    pub card: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub performance_level: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power_cap_w: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power_cap_min_w: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power_cap_max_w: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power_cap_default_w: Option<f32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pp_od_clk_voltage: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pp_dpm_sclk: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pp_dpm_mclk: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pp_dpm_fclk: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pp_dpm_socclk: Vec<String>,
}

/// Outcome of a read-only mailbox probe (`TestMessage` / `GetSmuVersion`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmuProbeOutcome {
    pub ok: bool,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw: Option<SmuRawCallResult>,
}

/// Strictly read-only RSMU Queue 3 telemetry probe for Cyan Skillfish / AMD BC-250
/// (Robin 5 firmware `88.6.0`, requires `brauliobo/ryzen_smu >= 0.3.5` unprivileged).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CyanSkillfishRsmuProbe {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_voltage_mv: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_voltage_mv: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_temp_max_c: Option<u32>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cyan_skillfish_rsmu: Option<CyanSkillfishRsmuProbe>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpufreq: Option<CpufreqSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drm_controls: Vec<DrmPowerControlsSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acpi_conflicts: Option<PlatformThermalConflictReport>,
    pub gpu_metrics: Vec<GpuMetricsSnapshot>,
}

/// Detect Linux `cpufreq` driver, governor, min/max frequencies, and boost status (unprivileged).
pub fn detect_cpufreq_summary() -> Option<CpufreqSummary> {
    read_cpufreq_summary_from_dirs(
        Path::new("/sys/devices/system/cpu/cpu0/cpufreq"),
        Path::new("/sys/devices/system/cpu/cpufreq/boost"),
    )
}

pub(crate) fn read_cpufreq_summary_from_dirs(
    cpu0_cpufreq: &Path,
    boost_path: &Path,
) -> Option<CpufreqSummary> {
    let driver = read_trimmed(&cpu0_cpufreq.join("scaling_driver"));
    let governor = read_trimmed(&cpu0_cpufreq.join("scaling_governor"));
    let cpuinfo_min_khz = read_u32_file(&cpu0_cpufreq.join("cpuinfo_min_freq"));
    let cpuinfo_max_khz = read_u32_file(&cpu0_cpufreq.join("cpuinfo_max_freq"));
    let scaling_min_khz = read_u32_file(&cpu0_cpufreq.join("scaling_min_freq"));
    let scaling_max_khz = read_u32_file(&cpu0_cpufreq.join("scaling_max_freq"));
    let boost = read_trimmed(boost_path)
        .or_else(|| read_trimmed(&cpu0_cpufreq.join("boost")))
        .and_then(|s| match s.as_str() {
            "1" => Some(true),
            "0" => Some(false),
            _ => None,
        });
    let energy_performance_preference =
        read_trimmed(&cpu0_cpufreq.join("energy_performance_preference"));
    let available_frequencies_khz =
        read_trimmed(&cpu0_cpufreq.join("scaling_available_frequencies"))
            .map(|s| {
                s.split_whitespace()
                    .filter_map(|t| t.parse::<u32>().ok())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

    let has_any = driver.is_some()
        || governor.is_some()
        || cpuinfo_max_khz.is_some()
        || scaling_max_khz.is_some()
        || boost.is_some();
    has_any.then_some(CpufreqSummary {
        driver,
        governor,
        cpuinfo_min_khz,
        cpuinfo_max_khz,
        scaling_min_khz,
        scaling_max_khz,
        boost,
        energy_performance_preference,
        available_frequencies_khz,
    })
}

/// Detect unprivileged DRM (`amdgpu`) power-cap, DPM state, and OverDrive controls.
pub fn detect_drm_power_controls() -> Vec<DrmPowerControlsSummary> {
    scan_drm_power_controls(Path::new("/sys/class/drm"))
}

pub(crate) fn scan_drm_power_controls(drm_dir: &Path) -> Vec<DrmPowerControlsSummary> {
    let Ok(entries) = fs::read_dir(drm_dir) else {
        return Vec::new();
    };
    let mut cards: Vec<(String, std::path::PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("card") || name.contains('-') {
            continue;
        }
        let dev = entry.path().join("device");
        if dev.is_dir() {
            cards.push((name, dev));
        }
    }
    cards.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = Vec::new();
    for (card, dev) in cards {
        let performance_level = read_trimmed(&dev.join("power_dpm_force_performance_level"));
        let pp_od_clk_voltage = read_nonempty_lines(&dev.join("pp_od_clk_voltage"), 24);
        let pp_dpm_sclk = read_nonempty_lines(&dev.join("pp_dpm_sclk"), 16);
        let pp_dpm_mclk = read_nonempty_lines(&dev.join("pp_dpm_mclk"), 16);
        let pp_dpm_fclk = read_nonempty_lines(&dev.join("pp_dpm_fclk"), 16);
        let pp_dpm_socclk = read_nonempty_lines(&dev.join("pp_dpm_socclk"), 16);

        let (power_cap_w, power_cap_min_w, power_cap_max_w, power_cap_default_w) =
            read_card_hwmon_power_caps(&dev.join("hwmon"));

        let has_any = performance_level.is_some()
            || power_cap_w.is_some()
            || power_cap_max_w.is_some()
            || !pp_od_clk_voltage.is_empty()
            || !pp_dpm_sclk.is_empty()
            || !pp_dpm_fclk.is_empty()
            || !pp_dpm_socclk.is_empty();
        if has_any {
            out.push(DrmPowerControlsSummary {
                card,
                performance_level,
                power_cap_w,
                power_cap_min_w,
                power_cap_max_w,
                power_cap_default_w,
                pp_od_clk_voltage,
                pp_dpm_sclk,
                pp_dpm_mclk,
                pp_dpm_fclk,
                pp_dpm_socclk,
            });
        }
    }
    out
}

fn read_card_hwmon_power_caps(
    hwmon_dir: &Path,
) -> (Option<f32>, Option<f32>, Option<f32>, Option<f32>) {
    let Ok(entries) = fs::read_dir(hwmon_dir) else {
        return (None, None, None, None);
    };
    let mut dirs: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();
    for dir in dirs {
        let cap = read_uw_as_w(&dir.join("power1_cap"));
        let min = read_uw_as_w(&dir.join("power1_cap_min"));
        let max = read_uw_as_w(&dir.join("power1_cap_max"));
        let def = read_uw_as_w(&dir.join("power1_cap_default"));
        if cap.is_some() || min.is_some() || max.is_some() || def.is_some() {
            return (cap, min, max, def);
        }
    }
    (None, None, None, None)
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
    let cpufreq = detect_cpufreq_summary();
    let drm_controls = detect_drm_power_controls();
    let acpi_conflicts = Some(collect_platform_thermal_report());

    let mut probe = collect_system_debug_probe_inner(
        transport,
        cpuid,
        cpuid_pkg_type,
        root_complex,
        loaded_modules,
        gpu_metrics,
    );
    probe.cpufreq = cpufreq;
    probe.drm_controls = drm_controls;
    probe.acpi_conflicts = acpi_conflicts;
    probe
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
    let mut cyan_skillfish_rsmu = None;

    if let Some(ref drv) = driver {
        if drv.has_rsmu {
            rsmu_test_message = Some(probe_test_message(transport, Mailbox::Rsmu, rsmu_rsp));
            rsmu_smu_version = Some(probe_smu_version(transport, Mailbox::Rsmu, rsmu_rsp));
            if codename == Some(Codename::CyanSkillfish) {
                cyan_skillfish_rsmu = probe_cyan_skillfish_rsmu(transport, rsmu_rsp);
            }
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
        cyan_skillfish_rsmu,
        cpufreq: None,
        drm_controls: Vec::new(),
        acpi_conflicts: None,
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

/// Execute a strictly read-only contiguous 32-bit SMN register dump (`1..=64` dwords,
/// 4-byte aligned start address). Never writes SMN.
pub fn execute_debug_smn_dump(
    transport: &dyn SmuTransport,
    start_addr: u32,
    count: u32,
) -> Result<SmnDumpResult> {
    if !start_addr.is_multiple_of(4) {
        return Err(Error::InvalidInput(format!(
            "SMN dump start address 0x{start_addr:08X} must be 4-byte aligned"
        )));
    }
    if count == 0 || count > MAX_SMN_DUMP_COUNT {
        return Err(Error::InvalidInput(format!(
            "SMN dump count {count} out of range (allowed: 1..={MAX_SMN_DUMP_COUNT})"
        )));
    }
    let mut entries = Vec::with_capacity(count as usize);
    for idx in 0..count {
        let addr = start_addr
            .checked_add(idx * 4)
            .ok_or_else(|| Error::InvalidInput("SMN dump address overflow".into()))?;
        let value = transport.read_smn(addr)?;
        entries.push(SmnReadResult { addr, value });
    }
    Ok(SmnDumpResult {
        start_addr,
        count,
        entries,
    })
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

fn probe_cyan_skillfish_rsmu(
    transport: &dyn SmuTransport,
    verify_rsp: Option<u32>,
) -> Option<CyanSkillfishRsmuProbe> {
    let query_u32 = |op: u32| -> Option<u32> {
        let res = execute_debug_smu(transport, Mailbox::Rsmu, op, [0; 6], verify_rsp).ok()?;
        res.effective_status.is_ok().then_some(res.output_args[0])
    };
    let cpu_voltage_mv = query_u32(0x36).filter(|&mv| (200..=2000).contains(&mv));
    let gpu_voltage_mv = query_u32(0x37).filter(|&mv| (200..=2000).contains(&mv));
    let cpu_temp_max_c = query_u32(0x40).filter(|&c| (40..=105).contains(&c));
    if cpu_voltage_mv.is_none() && gpu_voltage_mv.is_none() && cpu_temp_max_c.is_none() {
        return None;
    }
    Some(CyanSkillfishRsmuProbe {
        cpu_voltage_mv,
        gpu_voltage_mv,
        cpu_temp_max_c,
    })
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

fn read_u32_file(path: &Path) -> Option<u32> {
    read_trimmed(path)?.parse::<u32>().ok()
}

fn read_uw_as_w(path: &Path) -> Option<f32> {
    let uw: u64 = read_trimmed(path)?.parse().ok()?;
    let w = (uw as f64 / 1_000_000.0) as f32;
    (w.is_finite() && (0.0..=2000.0).contains(&w)).then_some(w)
}

fn read_nonempty_lines(path: &Path, max_lines: usize) -> Vec<String> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .take(max_lines)
        .map(str::to_string)
        .collect()
}
