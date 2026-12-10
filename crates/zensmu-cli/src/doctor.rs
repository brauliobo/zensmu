//! Safety diagnostics (`zensmu doctor`) inspecting driver, sysfs permissions,
//! `smu.c:213` false-OK bug mitigation, CPUID consistency, PM table layout support,
//! boot-loop guard state, conflicting tools, and live mailbox health.

use serde::Serialize;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use zensmu_core::driver::{detect_secure_boot, SecureBootStatus};
use zensmu_core::error::{Error, REPORT_PM_TABLE_HINT};
use zensmu_core::hw::identity::{
    detect_hardware, driver_has_false_ok_bug, read_host_cpuid, verify_codename_against_cpuid,
    HardwareContext,
};
use zensmu_core::ops::co::check_mailbox_health;
use zensmu_core::ops::pm_table;
use zensmu_core::safety::guard::BootLoopGuard;
use zensmu_core::transport::{DriverSysfsInfo, SmuTransport};
use zensmu_core::types::{Codename, Mailbox};

const RUV_GUI_CONFLICT_NOTE: &str = "ruv-gui writes to ryzen_smu sysfs without zensmu's flock transaction lock; do not run concurrently with zensmu";
const DRIVER_CHECK_NAME: &str = "ryzen_smu kernel module";
const SKIP_NO_VERIFIED_HW: &str = "skipped: verified hardware context unavailable";
const RSMU_TEST_MSG_NAME: &str = "RSMU mailbox TestMessage (0x01)";
const MP1_TEST_MSG_NAME: &str = "MP1 mailbox TestMessage (0x01)";

const CONFLICTING_TOOLS: &[(&str, &str)] = &[
    ("/usr/bin/ruv-gui", RUV_GUI_CONFLICT_NOTE),
    ("/usr/local/bin/ruv-gui", RUV_GUI_CONFLICT_NOTE),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Pass,
    Warn,
    Fail,
    Skip,
}

impl CheckStatus {
    pub fn tag(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Warn => "WARN",
            Self::Fail => "FAIL",
            Self::Skip => "SKIP",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorCheck {
    pub id: String,
    pub name: String,
    pub status: CheckStatus,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
}

impl DoctorCheck {
    fn new(
        id: &str,
        name: &str,
        status: CheckStatus,
        message: impl Into<String>,
        remediation: Option<&str>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            status,
            message: message.into(),
            remediation: remediation.map(Into::into),
        }
    }

    fn pass(id: &str, name: &str, message: impl Into<String>) -> Self {
        Self::new(id, name, CheckStatus::Pass, message, None)
    }

    fn warn(id: &str, name: &str, message: impl Into<String>, remediation: Option<&str>) -> Self {
        Self::new(id, name, CheckStatus::Warn, message, remediation)
    }

    fn fail(id: &str, name: &str, message: impl Into<String>, remediation: Option<&str>) -> Self {
        Self::new(id, name, CheckStatus::Fail, message, remediation)
    }

    fn skip(id: &str, name: &str, message: impl Into<String>, remediation: Option<&str>) -> Self {
        Self::new(id, name, CheckStatus::Skip, message, remediation)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorReport {
    pub healthy: bool,
    pub is_root: bool,
    pub sysfs_path: String,
    pub guard_path: String,
    pub checks: Vec<DoctorCheck>,
}

pub fn is_effective_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

/// Run the complete diagnostic suite without aborting on individual failures.
pub fn run_doctor(
    transport: &dyn SmuTransport,
    sysfs_path: &Path,
    guard_path: &Path,
    no_cpuid_check: bool,
) -> DoctorReport {
    let is_root = is_effective_root();
    let mut checks = Vec::new();

    // 1. ryzen_smu loaded & readable
    let (driver_check, driver_info) = check_driver_loaded(transport, sysfs_path);
    let driver_loaded = driver_info.is_some();
    checks.push(driver_check);

    // 2. UEFI Secure Boot / kernel lockdown status
    checks.push(check_secure_boot(driver_loaded));

    // 3. Sysfs permissions
    checks.push(check_sysfs_permissions(sysfs_path, is_root));

    // 3. drv_version / smu.c:213 false-OK bug check
    checks.push(check_false_ok_bug(driver_info.as_ref(), sysfs_path));

    // 4. CPUID consistency
    checks.push(check_cpuid_consistency(
        driver_info.as_ref(),
        no_cpuid_check,
    ));

    // Resolve full HardwareContext (for PM table & mailbox health checks)
    let hw_res = detect_hardware(transport, !no_cpuid_check);
    let hw_opt = match &hw_res {
        Ok(hw) => Some(hw),
        Err(Error::UnsupportedCpu { codename, detail }) => {
            checks.push(DoctorCheck::fail(
                "capability_profile",
                "CPU capability profile",
                format!("unsupported CPU {codename}: {detail}"),
                Some("zensmu refuses unverified CPUs rather than guessing SMU opcodes; help add support with: zensmu report --raw-pm-table --open"),
            ));
            None
        }
        Err(_) => None,
    };

    // 5. PM table layout support
    checks.push(check_pm_table(transport, hw_opt));

    // 6. Boot-loop guard status
    checks.push(check_boot_guard(guard_path));

    // 7. Conflicting tools check (/usr/bin/ruv-gui etc.)
    checks.push(check_conflicting_tools());

    // 8. ACPI / platform thermal handlers & cpufreq / _PPC caps
    let acpi_report = zensmu_core::debug::collect_platform_thermal_report();
    checks.push(check_acpi_thermal_conflicts_with(&acpi_report));
    checks.push(check_cpufreq_caps_with(acpi_report.cpufreq.as_ref()));

    // 9. Live TestMessage (0x01) mailbox health checks on RSMU & MP1 (if root)
    check_mailbox_health_all(transport, hw_opt, is_root, &mut checks);

    let healthy = !checks.iter().any(|c| c.status == CheckStatus::Fail);

    DoctorReport {
        healthy,
        is_root,
        sysfs_path: sysfs_path.display().to_string(),
        guard_path: guard_path.display().to_string(),
        checks,
    }
}

fn check_driver_loaded(
    transport: &dyn SmuTransport,
    sysfs_path: &Path,
) -> (DoctorCheck, Option<DriverSysfsInfo>) {
    match transport.read_info() {
        Ok(info) => {
            let check = DoctorCheck::pass(
                "driver_loaded",
                DRIVER_CHECK_NAME,
                format!(
                    "loaded at {} (drv {}, SMU {}, mp1_if={})",
                    sysfs_path.display(),
                    info.drv_version,
                    info.smu_version,
                    info.mp1_if_version
                ),
            );
            (check, Some(info))
        }
        Err(Error::DriverNotLoaded { path }) => {
            let hint = zensmu_core::driver::driver_remediation_hint(sysfs_path);
            (
                DoctorCheck::fail(
                    "driver_loaded",
                    DRIVER_CHECK_NAME,
                    format!("sysfs directory not found at {path}"),
                    Some(hint.as_str()),
                ),
                None,
            )
        }
        Err(err) => (
            DoctorCheck::fail(
                "driver_loaded",
                DRIVER_CHECK_NAME,
                format!("failed to read ryzen_smu metadata: {err}"),
                Some("Verify ryzen_smu is properly installed and check dmesg for errors"),
            ),
            None,
        ),
    }
}

fn check_secure_boot(driver_loaded: bool) -> DoctorCheck {
    let status = detect_secure_boot();
    check_secure_boot_with(&status, driver_loaded)
}

fn check_secure_boot_with(status: &SecureBootStatus, driver_loaded: bool) -> DoctorCheck {
    const ID: &str = "secure_boot";
    const NAME: &str = "Secure Boot / kernel lockdown";

    let sb_label = status.state_label();
    let lockdown_label = status.lockdown_mode.as_deref().unwrap_or("none");

    if status.blocks_unsigned_modules {
        if driver_loaded {
            DoctorCheck::pass(
                ID,
                NAME,
                format!(
                    "Secure Boot / lockdown active (Secure Boot={sb_label}, lockdown={lockdown_label}); ryzen_smu is loaded/signed"
                ),
            )
        } else {
            let fallback = "Sign the ryzen_smu DKMS module with an enrolled MOK (`sudo mokutil --import /var/lib/dkms/mok.pub`) or disable Secure Boot in UEFI firmware";
            DoctorCheck::warn(
                ID,
                NAME,
                format!(
                    "Secure Boot / lockdown active (Secure Boot={sb_label}, lockdown={lockdown_label}) and ryzen_smu is not loaded; unsigned out-of-tree modules are blocked"
                ),
                Some(status.hint.as_deref().unwrap_or(fallback)),
            )
        }
    } else if status.secure_boot_enabled == Some(false) && lockdown_label == "none" {
        DoctorCheck::pass(ID, NAME, "Secure Boot disabled / kernel lockdown=none")
    } else {
        DoctorCheck::pass(
            ID,
            NAME,
            format!(
                "Secure Boot={sb_label} / kernel lockdown={lockdown_label} (unsigned modules permitted)"
            ),
        )
    }
}

fn check_sysfs_permissions(sysfs_path: &Path, is_root: bool) -> DoctorCheck {
    const ID: &str = "sysfs_permissions";
    const NAME: &str = "Sysfs permissions";

    if !sysfs_path.exists() {
        return DoctorCheck::skip(
            ID,
            NAME,
            format!("skipped: {} does not exist", sysfs_path.display()),
            None,
        );
    }

    let mut details = Vec::new();
    for file in [
        "drv_version",
        "pm_table",
        "smu_args",
        "rsmu_cmd",
        "mp1_smu_cmd",
        "smn",
    ] {
        let p = sysfs_path.join(file);
        if let Ok(meta) = fs::metadata(&p) {
            let mode = meta.permissions().mode() & 0o777;
            details.push(format!("{file}=0{mode:03o}"));
        }
    }
    let mode_summary = if details.is_empty() {
        "no attributes inspected".to_string()
    } else {
        details.join(", ")
    };

    if is_root {
        DoctorCheck::pass(
            ID,
            NAME,
            format!("running as root; mailbox + telemetry accessible ({mode_summary})"),
        )
    } else {
        DoctorCheck::warn(
            ID,
            NAME,
            format!(
                "running unprivileged (UID {}); read-only telemetry works, mailbox read/write requires root ({mode_summary})",
                unsafe { libc::geteuid() }
            ),
            Some("Run mailbox commands via sudo or pkexec (telemetry/info/top work unprivileged)"),
        )
    }
}

fn check_false_ok_bug(driver_info: Option<&DriverSysfsInfo>, sysfs_path: &Path) -> DoctorCheck {
    const ID: &str = "drv_false_ok_bug";
    const NAME: &str = "ryzen_smu smu.c:213 false-OK bug";

    let Some(info) = driver_info else {
        return DoctorCheck::skip(ID, NAME, "skipped: driver version unavailable", None);
    };

    if driver_has_false_ok_bug(&info.drv_version) {
        let has_smn = sysfs_path.join("smn").exists();
        DoctorCheck::warn(
            ID,
            NAME,
            format!(
                "ryzen_smu {} is affected by upstream smu.c:213 false-OK bug (driver may report OK 0x01 on rejected SMU commands); zensmu actively mitigates this via read-only SMN RSP register verification ({}) + read-after-write verification",
                info.drv_version,
                if has_smn { "smn present" } else { "smn missing!" }
            ),
            None,
        )
    } else {
        DoctorCheck::pass(
            ID,
            NAME,
            format!(
                "ryzen_smu {} is not in the known smu.c:213 affected list (zensmu still enforces SMN RSP + read-after-write verification)",
                info.drv_version
            ),
        )
    }
}

fn check_cpuid_consistency(
    driver_info: Option<&DriverSysfsInfo>,
    no_cpuid_check: bool,
) -> DoctorCheck {
    const ID: &str = "cpuid_consistency";
    const NAME: &str = "CPUID identity cross-check";

    let host_cpuid = read_host_cpuid();
    let Some(info) = driver_info else {
        return DoctorCheck::skip(ID, NAME, "skipped: driver metadata unavailable", None);
    };

    let Some(codename) = Codename::from_driver_id(info.codename_id) else {
        return DoctorCheck::fail(
            ID,
            NAME,
            format!("unrecognized driver codename id={}", info.codename_id),
            Some("Update zensmu, check ryzen_smu version, or file a report with: zensmu report --raw-pm-table --open"),
        );
    };

    if no_cpuid_check {
        return DoctorCheck::warn(
            ID,
            NAME,
            format!(
                "skipped via --no-cpuid-check (driver codename: {})",
                codename.display_name()
            ),
            None,
        );
    }

    let Some(ref cpuid) = host_cpuid else {
        return DoctorCheck::skip(
            ID,
            NAME,
            "host CPUID unavailable on this architecture",
            None,
        );
    };

    match verify_codename_against_cpuid(codename, cpuid) {
        Ok(()) => DoctorCheck::pass(
            ID,
            NAME,
            format!(
                "{} matches host CPUID ({}, family 0x{:X}, model 0x{:X}, stepping {})",
                codename.display_name(),
                cpuid.brand,
                cpuid.family,
                cpuid.model,
                cpuid.stepping
            ),
        ),
        Err(err) => DoctorCheck::fail(
            ID,
            NAME,
            err.to_string(),
            Some("Do not write SMU commands when driver codename disagrees with host CPUID; file a report with: zensmu report --raw-pm-table --open"),
        ),
    }
}

fn check_pm_table(transport: &dyn SmuTransport, hw_opt: Option<&HardwareContext>) -> DoctorCheck {
    const ID: &str = "pm_table";
    const NAME: &str = "PM table telemetry layout";

    let Some(hw) = hw_opt else {
        return DoctorCheck::skip(ID, NAME, SKIP_NO_VERIFIED_HW, None);
    };

    if !hw.driver.has_pm_table {
        if let Ok(snap) = pm_table::read_telemetry(transport, hw) {
            return DoctorCheck::pass(
                ID,
                NAME,
                format!(
                    "amdgpu gpu_metrics v{}.{} + hwmon telemetry ({} bytes) decoded cleanly for {}",
                    snap.table_version >> 16,
                    snap.table_version & 0xFFFF,
                    snap.table_size,
                    snap.codename.display_name()
                ),
            );
        }
        return DoctorCheck::warn(
            ID,
            NAME,
            "ryzen_smu did not expose pm_table for this platform",
            None,
        );
    }
    let max_pm_size = zensmu_core::hw::identity::max_safe_pm_table_size_for(&hw.driver.drv_version);
    if let Some(sz) = hw.driver.pm_table_size.filter(|&s| s > max_pm_size) {
        return DoctorCheck::fail(
            ID,
            NAME,
            format!(
                "pm_table_size ({sz} bytes) exceeds safe Linux sysfs limit ({max_pm_size} bytes) for ryzen_smu {}",
                hw.driver.drv_version
            ),
            Some("Upgrade to brauliobo/ryzen_smu >= 0.2.0 (`sudo zensmu driver install --force`) for chunked >4096 B PM tables"),
        );
    }

    match pm_table::read_telemetry(transport, hw) {
        Ok(snap) => DoctorCheck::pass(
            ID,
            NAME,
            format!(
                "verified layout 0x{:08X} ({} / 0x{:X} bytes) decoded cleanly for {}",
                snap.table_version,
                snap.table_size,
                snap.table_size,
                snap.codename.display_name()
            ),
        ),
        Err(Error::UnsupportedPmTable {
            codename,
            version,
            size,
        }) => DoctorCheck::warn(
            ID,
            NAME,
            format!(
                "PM table version 0x{version:08X} (size 0x{size:X}) is not in zensmu's verified allowlist for {codename}"
            ),
            Some(REPORT_PM_TABLE_HINT),
        ),
        Err(err) => DoctorCheck::fail(
            ID,
            NAME,
            format!("failed to read/decode PM table: {err}"),
            None,
        ),
    }
}

fn check_boot_guard(guard_path: &Path) -> DoctorCheck {
    const ID: &str = "boot_guard";
    const NAME: &str = "Boot-loop crash guard";

    let guard = BootLoopGuard::new(guard_path.to_path_buf());
    if guard.is_tripped() {
        let detail = match guard.read_sentinel() {
            Ok(Some(info)) => format!(
                "TRIPPED at {} (profile='{}', armed_unix_secs={}, pid={})",
                guard_path.display(),
                info.profile,
                info.armed_unix_secs,
                info.pid
            ),
            _ => format!(
                "TRIPPED at {} (sentinel file present)",
                guard_path.display()
            ),
        };
        DoctorCheck::warn(
            ID,
            NAME,
            detail,
            Some("Inspect/relax your profile, then run: sudo zensmu profile clear-guard"),
        )
    } else {
        DoctorCheck::pass(
            ID,
            NAME,
            format!("clean / disarmed ({})", guard_path.display()),
        )
    }
}

fn check_conflicting_tools() -> DoctorCheck {
    const ID: &str = "conflicting_tools";
    const NAME: &str = "Conflicting SMU tools";

    let found_conflicts: Vec<(&str, &str)> = CONFLICTING_TOOLS
        .iter()
        .copied()
        .filter(|(bin_path, _)| Path::new(bin_path).exists())
        .collect();

    if let Some((_, first_note)) = found_conflicts.first() {
        let paths: Vec<&str> = found_conflicts.iter().map(|(p, _)| *p).collect();
        DoctorCheck::warn(
            ID,
            NAME,
            format!(
                "detected potentially conflicting tool(s): {} ({first_note})",
                paths.join(", ")
            ),
            Some("Avoid running ruv-gui concurrently with zensmu (or uninstall ruv-gui to prevent unlocked sysfs races)"),
        )
    } else {
        DoctorCheck::pass(
            ID,
            NAME,
            "no conflicting SMU tools detected (e.g. /usr/bin/ruv-gui not present)",
        )
    }
}

pub(crate) fn check_acpi_thermal_conflicts_with(
    report: &zensmu_core::debug::PlatformThermalConflictReport,
) -> DoctorCheck {
    const ID: &str = "acpi_thermal_conflicts";
    const NAME: &str = "ACPI / platform thermal handlers";

    let non_freq_conflicts: Vec<&zensmu_core::debug::ThermalConflict> = report
        .conflicts
        .iter()
        .filter(|c| c.id != "cpufreq_cap" && c.id != "acpi_tables_unreadable")
        .collect();
    let warnings: Vec<&zensmu_core::debug::ThermalConflict> = non_freq_conflicts
        .iter()
        .copied()
        .filter(|c| c.severity == zensmu_core::debug::ConflictSeverity::Warning)
        .collect();

    if !warnings.is_empty() {
        let enforce_st = zensmu_core::safety::persist::read_persist_status(
            &zensmu_core::safety::persist::PersistPaths::default(),
            None,
            None,
        );
        let summary = warnings
            .iter()
            .map(|w| w.detail.as_str())
            .collect::<Vec<_>>()
            .join(" | ");
        let mut cmds: Vec<String> = warnings
            .iter()
            .flat_map(|w| w.suggested_commands.iter().cloned())
            .collect();
        cmds.push("sudo zensmu conflicts".into());
        cmds.dedup();
        if enforce_st.enforce_service_active {
            return DoctorCheck::pass(
                ID,
                NAME,
                format!(
                    "detected thermal handler(s) [{summary}], mitigated by active {}",
                    enforce_st.enforce_service_name
                ),
            );
        }
        return DoctorCheck::warn(ID, NAME, summary, Some(&cmds.join("  or  ")));
    }

    if !non_freq_conflicts.is_empty() {
        let names: Vec<&str> = non_freq_conflicts
            .iter()
            .map(|c| c.title.as_str())
            .collect();
        return DoctorCheck::pass(
            ID,
            NAME,
            format!(
                "minor platform handlers present ({}); run `zensmu conflicts` for details",
                names.join("; ")
            ),
        );
    }

    if !report.acpi_tables_accessible {
        return DoctorCheck::skip(
            ID,
            NAME,
            report
                .acpi_scan_note
                .clone()
                .unwrap_or_else(|| "skipped: ACPI DSDT/SSDT tables require root to inspect".into()),
            Some("Re-run with: sudo zensmu doctor"),
        );
    }

    DoctorCheck::pass(
        ID,
        NAME,
        format!(
            "scanned {} ACPI table(s); no ALIB(0x0C), PMF, or competing OEM thermal handlers detected",
            report.acpi_tables_scanned
        ),
    )
}

pub(crate) fn check_cpufreq_caps_with(
    cf_opt: Option<&zensmu_core::debug::CpufreqConflictStatus>,
) -> DoctorCheck {
    const ID: &str = "cpufreq_caps";
    const NAME: &str = "CPU frequency, boost & EPP limits";

    let Some(cf) = cf_opt else {
        return DoctorCheck::skip(ID, NAME, "cpufreq sysfs unavailable", None);
    };

    let hw_mhz = cf.cpuinfo_max_khz.map(|k| k / 1000).unwrap_or(0);
    let epp_power = cf.epp.as_deref() == Some("power");
    if cf.has_cap() || epp_power {
        let mut notes = Vec::new();
        let mut rem_cmds = Vec::new();
        if cf.ppc_capped {
            if let Some(b) = cf.bios_limit_khz {
                notes.push(format!(
                    "ACPI _PPC bios_limit={} MHz < hw max {} MHz (ignore_ppc={})",
                    b / 1000,
                    hw_mhz,
                    cf.ignore_ppc
                        .map(|v| if v { "1" } else { "0" })
                        .unwrap_or("?")
                ));
            }
        }
        if cf.scaling_capped {
            if let Some(s) = cf.scaling_max_khz {
                if !cf.boost_disabled && cf.driver.as_deref() == Some("amd-pstate-epp") {
                    notes.push(format!(
                        "scaling_max_freq={} MHz < hw max {} MHz (stale amd-pstate-epp freq_qos clamp)",
                        s / 1000,
                        hw_mhz
                    ));
                } else {
                    notes.push(format!(
                        "scaling_max_freq={} MHz < hw max {} MHz ({} policy)",
                        s / 1000,
                        hw_mhz,
                        cf.affected_policies
                    ));
                }
            }
        }
        if cf.boost_disabled {
            notes.push("boost=0 (disabled)".into());
        }
        if epp_power {
            notes.push("EPP=power".into());
            rem_cmds.push("sudo zensmu conflicts epp balance_performance");
        }
        if cf.has_cap() {
            rem_cmds.push("sudo zensmu conflicts unlock-clocks");
        }
        let rem = rem_cmds.join("  |  ");
        DoctorCheck::warn(ID, NAME, notes.join("; "), Some(&rem))
    } else {
        DoctorCheck::pass(
            ID,
            NAME,
            format!(
                "uncapped ({}, max {} MHz, scaling {} MHz{})",
                cf.driver.as_deref().unwrap_or("cpufreq"),
                hw_mhz,
                cf.scaling_max_khz.map(|k| k / 1000).unwrap_or(hw_mhz),
                cf.epp
                    .as_deref()
                    .map(|e| format!(", EPP={e}"))
                    .unwrap_or_default()
            ),
        )
    }
}

fn check_mailbox_health_all(
    transport: &dyn SmuTransport,
    hw_opt: Option<&HardwareContext>,
    is_root: bool,
    checks: &mut Vec<DoctorCheck>,
) {
    let Some(hw) = hw_opt else {
        checks.push(DoctorCheck::skip(
            "mailbox_health",
            "SMU mailbox TestMessage (0x01)",
            SKIP_NO_VERIFIED_HW,
            None,
        ));
        return;
    };

    checks.push(check_single_mailbox(
        transport,
        hw,
        Mailbox::Rsmu,
        hw.driver.has_rsmu && hw.capabilities.test_message_rsmu.is_some(),
        is_root,
        "mailbox_rsmu",
        RSMU_TEST_MSG_NAME,
        "RSMU mailbox not exposed on this platform",
        "Check BIOS SMU/PBO settings and kernel dmesg for ryzen_smu errors",
    ));
    checks.push(check_single_mailbox(
        transport,
        hw,
        Mailbox::Mp1,
        hw.driver.mp1_if_version < 5 && hw.capabilities.test_message_mp1.is_some(),
        is_root,
        "mailbox_mp1",
        MP1_TEST_MSG_NAME,
        "MP1 TestMessage not configured for this platform",
        "Check kernel dmesg for ryzen_smu MP1 timeout or rejection",
    ));
}

#[allow(clippy::too_many_arguments)]
fn check_single_mailbox(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    mailbox: Mailbox,
    available: bool,
    is_root: bool,
    id: &str,
    name: &str,
    unavailable_msg: &str,
    fail_remediation: &str,
) -> DoctorCheck {
    if !available {
        return DoctorCheck::skip(id, name, unavailable_msg, None);
    }
    let label = mailbox.as_str();
    match check_mailbox_health(transport, hw, mailbox) {
        Ok(()) => DoctorCheck::pass(
            id,
            name,
            format!("{label} responded 0x1338 to TestMessage(0x1337) with verified RSP OK"),
        ),
        Err(Error::PermissionDenied { .. }) if !is_root => DoctorCheck::skip(
            id,
            name,
            "skipped: mailbox health check requires root privileges",
            Some("Re-run with: sudo zensmu doctor"),
        ),
        Err(err) => DoctorCheck::fail(
            id,
            name,
            format!("{label} mailbox health check failed: {err}"),
            Some(fail_remediation),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zensmu_core::transport::mock::MockTransport;

    #[test]
    fn doctor_reports_false_ok_bug_and_guard_status_with_mock_transport() {
        let transport = MockTransport::granite_ridge_9700x();
        let tmp = tempfile::tempdir().unwrap();
        let guard_file = tmp.path().join("applying.lock");

        let report = run_doctor(&transport, tmp.path(), &guard_file, true);
        assert!(report.healthy);
        assert!(report
            .checks
            .iter()
            .any(|c| c.id == "drv_false_ok_bug" && c.status == CheckStatus::Warn));
        assert!(report
            .checks
            .iter()
            .any(|c| c.id == "pm_table" && c.status == CheckStatus::Pass));
        assert!(report
            .checks
            .iter()
            .any(|c| c.id == "boot_guard" && c.status == CheckStatus::Pass));

        // Trip boot guard and verify doctor detects it
        let guard = BootLoopGuard::new(guard_file.clone());
        let _armed = guard.check_and_arm("test-profile").unwrap();
        let report2 = run_doctor(&transport, tmp.path(), &guard_file, true);
        assert!(report2
            .checks
            .iter()
            .any(|c| c.id == "boot_guard" && c.status == CheckStatus::Warn));
        assert!(report.checks.iter().any(|c| c.id == "secure_boot"));
    }

    #[test]
    fn secure_boot_check_covers_blocked_loaded_and_disabled_states() {
        use zensmu_core::driver::secure_boot_status_from;

        let blocked = secure_boot_status_from(Some(true), Some("integrity".into()));
        let loaded_ok = check_secure_boot_with(&blocked, true);
        assert_eq!(loaded_ok.id, "secure_boot");
        assert_eq!(loaded_ok.status, CheckStatus::Pass);
        assert!(loaded_ok.message.contains("loaded/signed"));
        assert!(loaded_ok.remediation.is_none());

        let unloaded_warn = check_secure_boot_with(&blocked, false);
        assert_eq!(unloaded_warn.id, "secure_boot");
        assert_eq!(unloaded_warn.status, CheckStatus::Warn);
        assert!(unloaded_warn
            .remediation
            .as_deref()
            .is_some_and(|h| h.contains("mokutil")));

        let open = secure_boot_status_from(Some(false), Some("none".into()));
        let open_pass = check_secure_boot_with(&open, false);
        assert_eq!(open_pass.status, CheckStatus::Pass);
        assert!(open_pass
            .message
            .contains("Secure Boot disabled / kernel lockdown=none"));
    }

    #[test]
    fn acpi_and_cpufreq_conflict_checks_cover_warn_pass_and_skip() {
        use zensmu_core::debug::{
            ConflictActionKind, ConflictSeverity, CpufreqConflictStatus,
            PlatformThermalConflictReport, ThermalConflict,
        };

        let unreadable = PlatformThermalConflictReport {
            acpi_tables_accessible: false,
            acpi_scan_note: Some("requires root".into()),
            ..Default::default()
        };
        let skip = check_acpi_thermal_conflicts_with(&unreadable);
        assert_eq!(skip.status, CheckStatus::Skip);

        let clean = PlatformThermalConflictReport {
            acpi_tables_accessible: true,
            acpi_tables_scanned: 10,
            ..Default::default()
        };
        let pass = check_acpi_thermal_conflicts_with(&clean);
        assert_eq!(pass.status, CheckStatus::Pass);

        let warned = PlatformThermalConflictReport {
            acpi_tables_accessible: true,
            acpi_tables_scanned: 1,
            conflicts: vec![ThermalConflict {
                id: "acpi_alib_writer".into(),
                severity: ConflictSeverity::Warning,
                source: "ACPI Firmware AML".into(),
                title: "ALIB(0x0C) overwrites limits".into(),
                detail: "EC _QE4 -> UPTM -> MTHA calls ALIB(0x0C)".into(),
                affected_params: vec!["tctl_c".into()],
                suggested_commands: vec!["sudo zensmu persist save --enable --enforce".into()],
                actions: vec![ConflictActionKind::EnableEnforceService],
            }],
            ..Default::default()
        };
        let warn = check_acpi_thermal_conflicts_with(&warned);
        assert_eq!(warn.status, CheckStatus::Warn);
        assert!(warn.remediation.unwrap().contains("--enforce"));

        let cf_cap = CpufreqConflictStatus {
            driver: Some("amd-pstate-epp".into()),
            cpuinfo_max_khz: Some(4373858),
            scaling_max_khz: Some(1801000),
            bios_limit_khz: Some(1801000),
            ignore_ppc: Some(false),
            ppc_capped: true,
            scaling_capped: true,
            ..Default::default()
        };
        let cf_warn = check_cpufreq_caps_with(Some(&cf_cap));
        assert_eq!(cf_warn.status, CheckStatus::Warn);
        assert!(cf_warn.remediation.unwrap().contains("unlock-clocks"));
    }
}
