//! ACPI AML thermal/power handler scanner and runtime platform conflict detection.
//!
//! Pure-Rust inspection of:
//! - ACPI `/sys/firmware/acpi/tables/{DSDT,SSDT*}` (root `0400`): AMD `ALIB(0x0C)` writers,
//!   EC `_Qxx` query chains, `SMUF` parameters, OEM `TTxx` thermal tables, Lenovo `DYTC`,
//!   ASUS `DEVS`/`WMNB`, AMD PMF (`AMDI0100`/`APMF`), and EC `_PPC`/`PPCF` clock caps.
//! - Unprivileged Linux runtime surfaces: `/sys/firmware/acpi/platform_profile`,
//!   `/sys/firmware/acpi/interrupts/gpe*`, loaded OEM/PMF platform drivers (`/proc/modules` +
//!   `/sys/bus/platform/drivers/*`), active power daemons (`power-profiles-daemon`, `tuned`,
//!   `tlp`, `thermald`), and `cpufreq` `bios_limit` / `scaling_max_freq` / `ignore_ppc` caps.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const DEFAULT_ACPI_TABLES_DIR: &str = "/sys/firmware/acpi/tables";
const DEFAULT_ACPI_INTERRUPTS_DIR: &str = "/sys/firmware/acpi/interrupts";
const DEFAULT_PLATFORM_PROFILE_PATH: &str = "/sys/firmware/acpi/platform_profile";
const DEFAULT_PLATFORM_CHOICES_PATH: &str = "/sys/firmware/acpi/platform_profile_choices";
const DEFAULT_PROC_MODULES_PATH: &str = "/proc/modules";
const DEFAULT_PLATFORM_DRIVERS_DIR: &str = "/sys/bus/platform/drivers";
const DEFAULT_CPUFREQ_DIR: &str = "/sys/devices/system/cpu/cpufreq";
const DEFAULT_IGNORE_PPC_PATH: &str = "/sys/module/processor/parameters/ignore_ppc";
const DEFAULT_SMT_CONTROL_PATH: &str = "/sys/devices/system/cpu/smt/control";
const DEFAULT_SMT_ACTIVE_PATH: &str = "/sys/devices/system/cpu/smt/active";

const POWER_DAEMON_SERVICES: &[&str] = &[
    "power-profiles-daemon.service",
    "tuned.service",
    "tuned-ppd.service",
    "tlp.service",
    "thermald.service",
];

/// Descriptor for a kernel driver/module that can conflict with `zensmu` limits.
pub struct KnownPlatformDriver {
    pub module_name: &'static str,
    pub sysfs_drivers: &'static [&'static str],
    pub risk_level: &'static str,
    pub note: &'static str,
}

pub const KNOWN_PLATFORM_DRIVERS: &[KnownPlatformDriver] = &[
    KnownPlatformDriver {
        module_name: "amd_pmf",
        sysfs_drivers: &["amd-pmf"],
        risk_level: "high",
        note: "AMD Platform Management Framework dynamically adjusts STAPM/PPT/Tctl limits",
    },
    KnownPlatformDriver {
        module_name: "asus_armoury",
        sysfs_drivers: &["asus-armoury"],
        risk_level: "high",
        note: "ASUS Armoury firmware-attributes driver writes PPT/thermal limits",
    },
    KnownPlatformDriver {
        module_name: "lenovo_wmi_othermode",
        sysfs_drivers: &["lenovo-wmi-other"],
        risk_level: "high",
        note: "Lenovo WMI Other Mode driver modifies PPT/SPL/SPPT/Tctl thermal limits",
    },
    KnownPlatformDriver {
        module_name: "acer_wmi",
        sysfs_drivers: &["acer-wmi"],
        risk_level: "moderate",
        note: "Acer WMI platform/profile driver handles vendor thermal/hotkey events",
    },
    KnownPlatformDriver {
        module_name: "ideapad_laptop",
        sysfs_drivers: &["ideapad_acpi"],
        risk_level: "moderate",
        note: "Lenovo IdeaPad ACPI/DYTC platform profile & thermal mode driver",
    },
    KnownPlatformDriver {
        module_name: "thinkpad_acpi",
        sysfs_drivers: &["thinkpad_acpi"],
        risk_level: "moderate",
        note: "Lenovo ThinkPad ACPI/DYTC thermal & platform profile driver",
    },
    KnownPlatformDriver {
        module_name: "asus_wmi",
        sysfs_drivers: &["asus-nb-wmi", "eeepc-wmi"],
        risk_level: "moderate",
        note: "ASUS WMI thermal & platform profile driver",
    },
    KnownPlatformDriver {
        module_name: "hp_wmi",
        sysfs_drivers: &["hp-wmi"],
        risk_level: "moderate",
        note: "HP WMI thermal & platform profile driver",
    },
    KnownPlatformDriver {
        module_name: "msi_ec",
        sysfs_drivers: &["msi-ec"],
        risk_level: "moderate",
        note: "MSI Embedded Controller thermal/profile driver",
    },
    KnownPlatformDriver {
        module_name: "msi_wmi",
        sysfs_drivers: &["msi-wmi"],
        risk_level: "moderate",
        note: "MSI WMI platform profile/hotkey driver",
    },
    KnownPlatformDriver {
        module_name: "dell_laptop",
        sysfs_drivers: &["dell-laptop"],
        risk_level: "moderate",
        note: "Dell laptop platform profile & thermal management driver",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConflictSeverity {
    Warning,
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpiMethodSummary {
    pub table: String,
    pub name: String,
    pub kind: String,
    pub calls_alib_0c: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub smuf_targets: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub callers: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub callees: Vec<String>,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThermalTableSummary {
    pub table: String,
    pub prefix: String,
    pub entry_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stapm_range_w: Option<(u32, u32)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slow_range_w: Option<(u32, u32)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fast_range_w: Option<(u32, u32)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tctl_range_c: Option<(u32, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformDriverStatus {
    pub module_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sysfs_driver: Option<String>,
    pub loaded: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bound_devices: Vec<String>,
    pub can_unbind: bool,
    pub risk_level: String,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerDaemonStatus {
    pub service: String,
    pub active: bool,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_profiles: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpiGpeStatus {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpe_num: Option<u8>,
    pub count: u64,
    pub enabled: bool,
    pub unmasked: bool,
    pub is_ec_gpe: bool,
    pub raw_line: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpufreqConflictStatus {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub governor: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_governors: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub epp: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_epp: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpuinfo_min_khz: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpuinfo_max_khz: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scaling_max_khz: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bios_limit_khz: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ignore_ppc: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub boost: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smt_control: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smt_active: Option<bool>,
    pub ppc_capped: bool,
    pub scaling_capped: bool,
    pub boost_disabled: bool,
    pub affected_policies: usize,
}

impl CpufreqConflictStatus {
    pub fn has_cap(&self) -> bool {
        self.ppc_capped || self.scaling_capped || self.boost_disabled
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConflictActionKind {
    EnableEnforceService,
    DisableEnforceService,
    UnbindDriver { driver: String, module: String },
    BindDriver { driver: String, module: String },
    UnlockCpufreq,
    StopDaemon { service: String },
    SetPlatformProfile { choice: String },
    SetEpp { preference: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThermalConflict {
    pub id: String,
    pub severity: ConflictSeverity,
    pub source: String,
    pub title: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub affected_params: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suggested_commands: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<ConflictActionKind>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformThermalConflictReport {
    pub acpi_tables_scanned: usize,
    pub acpi_tables_accessible: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acpi_scan_note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ec_gpe: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub platform_profile_choices: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aml_methods: Vec<AcpiMethodSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub thermal_tables: Vec<ThermalTableSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_gpes: Vec<AcpiGpeStatus>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub competing_drivers: Vec<PlatformDriverStatus>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_daemons: Vec<PowerDaemonStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpufreq: Option<CpufreqConflictStatus>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<ThermalConflict>,
}

impl PlatformThermalConflictReport {
    pub fn warning_count(&self) -> usize {
        self.conflicts
            .iter()
            .filter(|c| c.severity == ConflictSeverity::Warning)
            .count()
    }

    pub fn has_aml_alib_writer(&self) -> bool {
        self.aml_methods.iter().any(|m| m.calls_alib_0c)
    }

    pub fn ec_query_chains(&self) -> Vec<String> {
        let mut chains = Vec::new();
        for m in &self.aml_methods {
            if is_ec_query_name(&m.name) && (m.calls_alib_0c || !m.callees.is_empty()) {
                if m.callees.is_empty() {
                    chains.push(m.name.clone());
                } else {
                    chains.push(format!("{} -> {}", m.name, m.callees.join(", ")));
                }
            }
        }
        chains
    }

    /// Refresh unprivileged runtime surfaces (`cpufreq`, `platform_profile`, active daemons,
    /// drivers, and GPEs) and re-synthesize `conflicts` while preserving any previously scanned
    /// privileged DSDT/SSDT AML results.
    pub fn refresh_runtime(&mut self) {
        self.platform_profile = read_trimmed_file(Path::new(DEFAULT_PLATFORM_PROFILE_PATH));
        self.platform_profile_choices = read_trimmed_file(Path::new(DEFAULT_PLATFORM_CHOICES_PATH))
            .map(|s| s.split_whitespace().map(str::to_string).collect())
            .unwrap_or_default();
        let proc_modules = fs::read_to_string(DEFAULT_PROC_MODULES_PATH).unwrap_or_default();
        self.competing_drivers =
            detect_competing_drivers_in(&proc_modules, Path::new(DEFAULT_PLATFORM_DRIVERS_DIR));
        self.active_daemons = detect_active_power_daemons();
        self.cpufreq = detect_cpufreq_conflicts(
            Path::new(DEFAULT_CPUFREQ_DIR),
            Path::new(DEFAULT_IGNORE_PPC_PATH),
        );
        let mut raw_gpes = read_gpe_dir(Path::new(DEFAULT_ACPI_INTERRUPTS_DIR));
        for gpe in &mut raw_gpes {
            if self.ec_gpe.is_some() && gpe.gpe_num == self.ec_gpe {
                gpe.is_ec_gpe = true;
            }
        }
        raw_gpes.retain(|g| g.count > 0 || g.is_ec_gpe);
        raw_gpes.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));
        self.active_gpes = raw_gpes;

        let tables_meta = AcpiTablesRead {
            tables: Vec::new(),
            accessible: self.acpi_tables_accessible,
            note: self.acpi_scan_note.clone(),
        };
        self.conflicts = synthesize_conflicts(
            &tables_meta,
            self.ec_gpe,
            &self.platform_profile,
            &self.platform_profile_choices,
            &self.aml_methods,
            &self.thermal_tables,
            &self.active_gpes,
            &self.competing_drivers,
            &self.active_daemons,
            self.cpufreq.as_ref(),
        );
    }
}

/// Collect full ACPI thermal handler and runtime platform conflict report.
///
/// Works unprivileged for runtime surfaces (`platform_profile`, `/proc/modules`,
/// `/sys/bus/platform/drivers`, `gpe*`, `cpufreq`, `systemctl`), and additionally scans
/// `/sys/firmware/acpi/tables/{DSDT,SSDT*}` when readable (typically as `root`).
pub fn collect_platform_thermal_report() -> PlatformThermalConflictReport {
    let tables = read_system_acpi_tables(Path::new(DEFAULT_ACPI_TABLES_DIR));
    let platform_profile = read_trimmed_file(Path::new(DEFAULT_PLATFORM_PROFILE_PATH));
    let platform_profile_choices = read_trimmed_file(Path::new(DEFAULT_PLATFORM_CHOICES_PATH))
        .map(|s| s.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default();
    let proc_modules = fs::read_to_string(DEFAULT_PROC_MODULES_PATH).unwrap_or_default();
    let competing_drivers =
        detect_competing_drivers_in(&proc_modules, Path::new(DEFAULT_PLATFORM_DRIVERS_DIR));
    let active_daemons = detect_active_power_daemons();
    let cpufreq = detect_cpufreq_conflicts(
        Path::new(DEFAULT_CPUFREQ_DIR),
        Path::new(DEFAULT_IGNORE_PPC_PATH),
    );
    let raw_gpes = read_gpe_dir(Path::new(DEFAULT_ACPI_INTERRUPTS_DIR));

    build_conflict_report(
        tables,
        platform_profile,
        platform_profile_choices,
        raw_gpes,
        competing_drivers,
        active_daemons,
        cpufreq,
    )
}

#[derive(Debug, Clone)]
pub(crate) struct AcpiTablesRead {
    pub tables: Vec<(String, Vec<u8>)>,
    pub accessible: bool,
    pub note: Option<String>,
}

fn read_system_acpi_tables(dir: &Path) -> AcpiTablesRead {
    let mut candidate_paths: Vec<(String, PathBuf)> = Vec::new();
    let mut saw_permission_denied = false;

    let collect_dir = |d: &Path, out: &mut Vec<(String, PathBuf)>| {
        if let Ok(entries) = fs::read_dir(d) {
            for entry in entries.flatten() {
                let p = entry.path();
                if !p.is_file() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().to_string();
                if name == "DSDT" || name.starts_with("SSDT") {
                    out.push((name, p));
                }
            }
        }
    };

    collect_dir(dir, &mut candidate_paths);
    collect_dir(&dir.join("dynamic"), &mut candidate_paths);
    candidate_paths.sort_by(|a, b| a.0.cmp(&b.0));

    let mut tables = Vec::new();
    for (name, path) in candidate_paths {
        match fs::read(&path) {
            Ok(bytes) if bytes.len() >= 36 => tables.push((name, bytes)),
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                saw_permission_denied = true;
            }
            Err(_) => {}
        }
    }

    if tables.is_empty() && saw_permission_denied {
        AcpiTablesRead {
            tables,
            accessible: false,
            note: Some(
                "DSDT/SSDT tables are mode 0400 (root-only); run `sudo zensmu doctor` or `sudo zensmu conflicts` to inspect firmware AML handlers"
                    .to_string(),
            ),
        }
    } else if tables.is_empty() {
        AcpiTablesRead {
            tables,
            accessible: false,
            note: Some("no readable DSDT/SSDT tables found under /sys/firmware/acpi/tables".into()),
        }
    } else {
        AcpiTablesRead {
            tables,
            accessible: true,
            note: None,
        }
    }
}

pub(crate) fn build_conflict_report(
    tables_read: AcpiTablesRead,
    platform_profile: Option<String>,
    platform_profile_choices: Vec<String>,
    mut raw_gpes: Vec<AcpiGpeStatus>,
    competing_drivers: Vec<PlatformDriverStatus>,
    active_daemons: Vec<PowerDaemonStatus>,
    cpufreq: Option<CpufreqConflictStatus>,
) -> PlatformThermalConflictReport {
    let mut aml_methods = Vec::new();
    let mut thermal_tables = Vec::new();
    let mut ec_gpe: Option<u8> = None;

    for (name, bytes) in &tables_read.tables {
        let parsed = scan_acpi_aml_table(name, bytes);
        if ec_gpe.is_none() {
            ec_gpe = parsed.ec_gpe;
        }
        aml_methods.extend(parsed.methods);
        thermal_tables.extend(parsed.thermal_tables);
    }

    for gpe in &mut raw_gpes {
        if ec_gpe.is_some() && gpe.gpe_num == ec_gpe {
            gpe.is_ec_gpe = true;
        }
    }
    raw_gpes.retain(|g| g.count > 0 || g.is_ec_gpe);
    raw_gpes.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));

    let conflicts = synthesize_conflicts(
        &tables_read,
        ec_gpe,
        &platform_profile,
        &platform_profile_choices,
        &aml_methods,
        &thermal_tables,
        &raw_gpes,
        &competing_drivers,
        &active_daemons,
        cpufreq.as_ref(),
    );

    PlatformThermalConflictReport {
        acpi_tables_scanned: tables_read.tables.len(),
        acpi_tables_accessible: tables_read.accessible,
        acpi_scan_note: tables_read.note,
        ec_gpe,
        platform_profile,
        platform_profile_choices,
        aml_methods,
        thermal_tables,
        active_gpes: raw_gpes,
        competing_drivers,
        active_daemons,
        cpufreq,
        conflicts,
    }
}

#[allow(clippy::too_many_arguments)]
fn synthesize_conflicts(
    tables_read: &AcpiTablesRead,
    ec_gpe: Option<u8>,
    platform_profile: &Option<String>,
    platform_profile_choices: &[String],
    aml_methods: &[AcpiMethodSummary],
    thermal_tables: &[ThermalTableSummary],
    active_gpes: &[AcpiGpeStatus],
    competing_drivers: &[PlatformDriverStatus],
    active_daemons: &[PowerDaemonStatus],
    cpufreq: Option<&CpufreqConflictStatus>,
) -> Vec<ThermalConflict> {
    let mut conflicts = Vec::new();

    // 1. AML ALIB(0x0C) / EC thermal handlers
    let alib_methods: Vec<&AcpiMethodSummary> =
        aml_methods.iter().filter(|m| m.calls_alib_0c).collect();
    if !alib_methods.is_empty() {
        let mut smuf_set = BTreeSet::new();
        let mut affected = BTreeSet::new();
        for m in &alib_methods {
            for s in &m.smuf_targets {
                smuf_set.insert(s.as_str());
                if s.contains("0x03") {
                    affected.insert("tctl_c".to_string());
                } else if s.contains("0x05") {
                    affected.insert("stapm_w".to_string());
                } else if s.contains("0x06") {
                    affected.insert("ppt_w".to_string());
                    affected.insert("fast_w".to_string());
                } else if s.contains("0x07") {
                    affected.insert("slow_w".to_string());
                } else if s.contains("0x0B") {
                    affected.insert("tdc_soc_a".to_string());
                } else if s.contains("0x0C") {
                    affected.insert("edc_soc_a".to_string());
                } else if s.contains("0x0E") {
                    affected.insert("apu_skin_temp_c".to_string());
                } else if s.contains("0x0F") {
                    affected.insert("dgpu_skin_temp_c".to_string());
                }
            }
        }
        if affected.is_empty() {
            affected.extend([
                "stapm_w".to_string(),
                "ppt_w".to_string(),
                "slow_w".to_string(),
                "tctl_c".to_string(),
            ]);
        }

        let ec_queries: Vec<String> = aml_methods
            .iter()
            .filter(|m| is_ec_query_name(&m.name) && (m.calls_alib_0c || !m.callees.is_empty()))
            .map(|m| {
                if m.callees.is_empty() {
                    m.name.clone()
                } else {
                    format!("{} -> {}", m.name, m.callees.join(", "))
                }
            })
            .collect();
        let writers: Vec<&str> = alib_methods.iter().map(|m| m.name.as_str()).collect();

        let mut parts = vec![format!(
            "ACPI AML method(s) [{}] invoke AMD ALIB(0x0C) to overwrite SMU power/thermal limits",
            writers.join(", ")
        )];
        if !ec_queries.is_empty() {
            parts.push(format!("EC query trigger(s): {}", ec_queries.join("; ")));
        }
        if !smuf_set.is_empty() {
            let targets: Vec<&str> = smuf_set.into_iter().collect();
            parts.push(format!("SMUF targets: {}", targets.join(", ")));
        }
        if let Some(tt) = thermal_tables.first() {
            parts.push(format!(
                "OEM table {}: {}",
                tt.prefix,
                format_thermal_table_ranges(tt)
            ));
        }
        if let Some(gpe) = ec_gpe {
            if let Some(st) = active_gpes.iter().find(|g| g.gpe_num == Some(gpe)) {
                parts.push(format!(
                    "shared EC GPE {} ({} events; do NOT disable blindly as battery/lid/AC share it)",
                    st.name, st.count
                ));
            }
        }

        conflicts.push(ThermalConflict {
            id: "acpi_alib_writer".into(),
            severity: ConflictSeverity::Warning,
            source: "ACPI Firmware AML".into(),
            title: "Firmware ACPI EC / ALIB(0x0C) dynamically overwrites SMU limits".into(),
            detail: parts.join(". "),
            affected_params: affected.into_iter().collect(),
            suggested_commands: vec![
                "sudo zensmu persist save --enable --enforce".into(),
                "sudo zensmu conflicts enforce enable".into(),
            ],
            actions: vec![ConflictActionKind::EnableEnforceService],
        });
    } else if !tables_read.accessible {
        if let Some(gpe) = active_gpes.iter().find(|g| g.count > 0) {
            conflicts.push(ThermalConflict {
                id: "acpi_tables_unreadable".into(),
                severity: ConflictSeverity::Info,
                source: "ACPI Runtime".into(),
                title: format!(
                    "Active ACPI interrupt {} ({} events); DSDT/SSDT scan needs root",
                    gpe.name, gpe.count
                ),
                detail: tables_read
                    .note
                    .clone()
                    .unwrap_or_else(|| "Run with sudo to inspect ACPI AML handlers".into()),
                affected_params: Vec::new(),
                suggested_commands: vec![
                    "sudo zensmu conflicts".into(),
                    "sudo zensmu doctor".into(),
                ],
                actions: Vec::new(),
            });
        }
    }

    // 2. Other vendor thermal methods (DYTC, AMDI0100/APMF, DEVS/WMNB) without ALIB(0x0C)
    let oem_methods: Vec<&AcpiMethodSummary> = aml_methods
        .iter()
        .filter(|m| {
            !m.calls_alib_0c && m.kind != "EC Query Handler" && m.kind != "ACPI _PPC Clock Cap"
        })
        .collect();
    if !oem_methods.is_empty() {
        let names: Vec<String> = oem_methods
            .iter()
            .map(|m| format!("{}.{} ({})", m.table, m.name, m.kind))
            .collect();
        conflicts.push(ThermalConflict {
            id: "acpi_oem_thermal_methods".into(),
            severity: ConflictSeverity::Info,
            source: "ACPI Firmware AML".into(),
            title: format!("Vendor thermal/PMF AML handlers detected: {}", names.join(", ")),
            detail: "Firmware exposes OEM thermal/power management ACPI objects that may alter limits on power or thermal mode changes.".into(),
            affected_params: vec!["stapm_w".into(), "ppt_w".into(), "tctl_c".into()],
            suggested_commands: vec!["sudo zensmu conflicts enforce enable".into()],
            actions: vec![ConflictActionKind::EnableEnforceService],
        });
    }

    // 3. Competing kernel drivers (`amd_pmf`, `asus_armoury`, `acer_wmi`, ...)
    for drv in competing_drivers {
        let is_high = drv.risk_level == "high";
        let mut cmds = Vec::new();
        let mut actions = Vec::new();
        if drv.can_unbind {
            if let Some(ref sysfs_drv) = drv.sysfs_driver {
                cmds.push(format!("sudo zensmu conflicts unbind {sysfs_drv}"));
                actions.push(ConflictActionKind::UnbindDriver {
                    driver: sysfs_drv.clone(),
                    module: drv.module_name.clone(),
                });
            }
        }
        conflicts.push(ThermalConflict {
            id: format!("driver_{}", drv.module_name),
            severity: if is_high {
                ConflictSeverity::Warning
            } else {
                ConflictSeverity::Info
            },
            source: "Kernel Driver".into(),
            title: format!(
                "Loaded {} driver ({} conflict risk)",
                drv.module_name, drv.risk_level
            ),
            detail: if drv.bound_devices.is_empty() {
                drv.note.clone()
            } else {
                format!("{} (bound: {})", drv.note, drv.bound_devices.join(", "))
            },
            affected_params: vec!["stapm_w".into(), "ppt_w".into(), "tctl_c".into()],
            suggested_commands: cmds,
            actions,
        });
    }

    // 4. ACPI `platform_profile`
    if let Some(ref current_prof) = platform_profile {
        let mut actions = Vec::new();
        let mut cmds = Vec::new();
        if current_prof != "performance"
            && platform_profile_choices.iter().any(|c| c == "performance")
        {
            cmds.push("sudo zensmu conflicts platform-profile performance".into());
            actions.push(ConflictActionKind::SetPlatformProfile {
                choice: "performance".into(),
            });
        }
        conflicts.push(ThermalConflict {
            id: "acpi_platform_profile".into(),
            severity: if current_prof == "low-power" || current_prof == "quiet" {
                ConflictSeverity::Warning
            } else {
                ConflictSeverity::Info
            },
            source: "ACPI Platform Profile".into(),
            title: format!("Active ACPI platform_profile is '{current_prof}'"),
            detail: format!(
                "Choices: [{}]. Switching platform_profile (or battery/AC events) triggers OEM EC/PMF limit updates.",
                platform_profile_choices.join(", ")
            ),
            affected_params: vec!["stapm_w".into(), "ppt_w".into(), "slow_w".into(), "tctl_c".into()],
            suggested_commands: cmds,
            actions,
        });
    }

    // 5. Competing power daemons
    for daemon in active_daemons {
        if !daemon.active {
            continue;
        }
        let unit_short = daemon
            .service
            .strip_suffix(".service")
            .unwrap_or(&daemon.service);
        let prof_note = daemon
            .active_profile
            .as_deref()
            .map(|p| format!(" (active profile: {p})"))
            .unwrap_or_default();
        let mut actions = vec![ConflictActionKind::StopDaemon {
            service: daemon.service.clone(),
        }];
        let mut cmds = vec![format!("sudo zensmu conflicts stop-daemon {unit_short}")];
        if daemon.active_profile.as_deref() == Some("power-saver") {
            cmds.push("sudo zensmu conflicts epp balance_performance".into());
            actions.push(ConflictActionKind::SetEpp {
                preference: "balance_performance".into(),
            });
        }
        conflicts.push(ThermalConflict {
            id: format!("daemon_{unit_short}"),
            severity: if daemon.active_profile.as_deref() == Some("power-saver") {
                ConflictSeverity::Warning
            } else {
                ConflictSeverity::Info
            },
            source: "Power Daemon".into(),
            title: format!(
                "Active userspace power daemon: {}{prof_note}",
                daemon.service
            ),
            detail: "Userspace power daemons overwrite scaling_governor (forcing 'powersave' in balanced/power-saver on amd-pstate-epp), EPP, boost, and platform_profile across profile or AC/battery transitions.".into(),
            affected_params: vec!["governor".into(), "epp".into(), "platform_profile".into()],
            suggested_commands: cmds,
            actions,
        });
    }

    // 6. cpufreq / ACPI `_PPC` frequency & EPP caps
    if let Some(cf) = cpufreq {
        let epp_power = cf.epp.as_deref() == Some("power");
        if cf.has_cap() || epp_power {
            let hw_max_mhz = cf.cpuinfo_max_khz.map(|k| k / 1000).unwrap_or(0);
            let mut reasons = Vec::new();
            let mut actions = Vec::new();
            let mut cmds = Vec::new();
            if cf.ppc_capped {
                if let Some(b) = cf.bios_limit_khz {
                    reasons.push(format!(
                        "ACPI _PPC bios_limit={} MHz < {} MHz (ignore_ppc={})",
                        b / 1000,
                        hw_max_mhz,
                        cf.ignore_ppc
                            .map(|v| if v { "1" } else { "0" })
                            .unwrap_or("?")
                    ));
                }
                let ppc_aml_note = aml_methods
                    .iter()
                    .filter(|m| m.kind == "ACPI _PPC Clock Cap")
                    .map(|m| m.name.as_str())
                    .collect::<Vec<_>>();
                if !ppc_aml_note.is_empty() {
                    reasons.push(format!(
                        "AML _PPC/PPCF handler(s): {}",
                        ppc_aml_note.join(", ")
                    ));
                }
            }
            if cf.scaling_capped {
                if let Some(s) = cf.scaling_max_khz {
                    if !cf.boost_disabled && cf.driver.as_deref() == Some("amd-pstate-epp") {
                        reasons.push(format!(
                            "scaling_max_freq={} MHz < {} MHz (stale amd-pstate-epp freq_qos clamp)",
                            s / 1000,
                            hw_max_mhz
                        ));
                    } else {
                        reasons.push(format!(
                            "scaling_max_freq={} MHz < {} MHz across {} policy(s)",
                            s / 1000,
                            hw_max_mhz,
                            cf.affected_policies
                        ));
                    }
                }
            }
            if cf.boost_disabled {
                reasons.push("per-policy CPU boost is 0 (disabled)".to_string());
            }
            if epp_power {
                reasons.push("energy_performance_preference=power".to_string());
            }
            if cf.has_cap() {
                cmds.push("sudo zensmu conflicts unlock-clocks".into());
                actions.push(ConflictActionKind::UnlockCpufreq);
            }
            if epp_power && cf.available_epp.iter().any(|e| e == "balance_performance") {
                cmds.push("sudo zensmu conflicts epp balance_performance".into());
                actions.push(ConflictActionKind::SetEpp {
                    preference: "balance_performance".into(),
                });
            }

            let detail = if cf.ppc_capped {
                "Firmware ACPI _PPC or OS cpufreq ceiling restricts CPU boost frequency.".into()
            } else {
                "OS power profile (`power-profiles-daemon`), per-policy boost=0, EPP=power, or stale `amd-pstate-epp` freq_qos limits CPU boost frequency.".into()
            };
            conflicts.push(ThermalConflict {
                id: "cpufreq_cap".into(),
                severity: ConflictSeverity::Warning,
                source: "CPU Frequency / EPP".into(),
                title: format!("CPU clock / EPP limited ({})", reasons.join("; ")),
                detail,
                affected_params: vec!["max_clock_mhz".into(), "epp".into()],
                suggested_commands: cmds,
                actions,
            });
        }
    }

    conflicts
}

pub fn format_thermal_table_ranges(tt: &ThermalTableSummary) -> String {
    let fmt_range = |label: &str, r: Option<(u32, u32)>, unit: &str| -> Option<String> {
        r.map(|(lo, hi)| {
            if lo == hi {
                format!("{label}={lo}{unit}")
            } else {
                format!("{label}={lo}..{hi}{unit}")
            }
        })
    };
    [
        fmt_range("STAPM", tt.stapm_range_w, "W"),
        fmt_range("Slow", tt.slow_range_w, "W"),
        fmt_range("Fast", tt.fast_range_w, "W"),
        fmt_range("Tctl", tt.tctl_range_c, "°C"),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(", ")
}

// ============================================================================
// Pure-Rust ACPI AML Scanner
// ============================================================================

#[derive(Debug, Default)]
pub(crate) struct ParsedAmlTable {
    pub ec_gpe: Option<u8>,
    pub methods: Vec<AcpiMethodSummary>,
    pub thermal_tables: Vec<ThermalTableSummary>,
}

#[derive(Debug, Clone)]
struct AmlMethodSpan {
    name: String,
    body_start: usize,
    end: usize,
}

#[derive(Debug, Clone)]
struct ThermalPkgEntry {
    name: String,
    stapm_mw: u32,
    slow_mw: u32,
    fast_mw: u32,
    tctl_c: u32,
}

pub fn smuf_param_label(tag: u8) -> String {
    match tag {
        0x03 => "Tctl Max (0x03)".to_string(),
        0x05 => "STAPM Limit (0x05)".to_string(),
        0x06 => "Fast PPT (0x06)".to_string(),
        0x07 => "Slow PPT (0x07)".to_string(),
        0x08 => "Slow PPT Time (0x08)".to_string(),
        0x09 => "STAPM Time (0x09)".to_string(),
        0x0B => "SoC TDC (0x0B)".to_string(),
        0x0C => "SoC EDC (0x0C)".to_string(),
        0x0D => "PPT Limit (0x0D)".to_string(),
        0x0E => "APU Skin Temp (0x0E)".to_string(),
        0x0F => "dGPU Skin Temp (0x0F)".to_string(),
        other => format!("SMUF 0x{other:02X}"),
    }
}

pub(crate) fn scan_acpi_aml_table(table_name: &str, bytes: &[u8]) -> ParsedAmlTable {
    if bytes.len() < 36 {
        return ParsedAmlTable::default();
    }

    let ec_gpe = detect_ec_gpe(bytes);
    let spans = extract_method_spans(bytes);

    let find_enclosing_method = |offset: usize| -> Option<usize> {
        spans
            .iter()
            .enumerate()
            .filter(|(_, sp)| offset >= sp.body_start && offset < sp.end)
            .min_by_key(|(_, sp)| sp.end - sp.body_start)
            .map(|(idx, _)| idx)
    };

    // Per-method analysis flags
    let mut alib_0c_methods: BTreeSet<usize> = BTreeSet::new();
    let mut alib_smuf_tags: BTreeMap<usize, BTreeSet<u8>> = BTreeMap::new();
    let mut dytc_methods: BTreeSet<usize> = BTreeSet::new();
    let mut oem_thermal_methods: BTreeMap<usize, &'static str> = BTreeMap::new();
    let mut ppc_methods: BTreeSet<usize> = BTreeSet::new();

    // 1. Scan ALIB(0x0C, ...) calls anywhere in the table, distinguishing genuine
    // power/thermal limit writers from AMD CPMCMN `_SB.APAD` / one-time `_INI` boilerplate.
    let mut candidate_alib_0c: BTreeSet<usize> = BTreeSet::new();
    for pos in find_subslice_positions(bytes, b"ALIB") {
        if !is_alib_0c_call(bytes, pos) {
            continue;
        }
        if let Some(m_idx) = find_enclosing_method(pos) {
            candidate_alib_0c.insert(m_idx);
            let body = &bytes[spans[m_idx].body_start..spans[m_idx].end];
            let entry = alib_smuf_tags.entry(m_idx).or_default();
            for tag in extract_smuf_tags_near(bytes, spans[m_idx].body_start, pos, body) {
                entry.insert(tag);
            }
        }
    }

    // 2. Scan method names & bodies for DYTC, AMD PMF (AMDI0100 / APMF), ASUS DEVS/WMNB, _PPC/PPCF
    for (idx, sp) in spans.iter().enumerate() {
        let body = &bytes[sp.body_start..sp.end];
        if sp.name == "DYTC" {
            dytc_methods.insert(idx);
        } else if sp.name == "APMF" {
            oem_thermal_methods.insert(idx, "AMD PMF Handler");
        } else if matches!(sp.name.as_str(), "DEVS" | "WMNB")
            && (body_contains_any(body, &[b"ALIB", b"PPT", b"STAP", b"THML", b"TPFM", b"TSLM"])
                || body_contains_asus_thermal_dev_id(body))
        {
            oem_thermal_methods.insert(idx, "ASUS WMI Thermal/Power Method");
        }

        if body_contains_any(body, &[b"PPCF", b"_PPC"])
            && (is_ec_query_name(&sp.name) || body_contains_any(body, &[b"TZ01", b"CPU0", b"DGDX"]))
        {
            ppc_methods.insert(idx);
        }
    }

    // Detect standalone AMDI0100 ACPI device in DSDT/SSDT even if not wrapped in MethodOp
    let has_amdi0100 = !find_subslice_positions(bytes, b"AMDI0100").is_empty();

    // Filter out benign AMD CPMCMN `_SB.APAD` (Processor Aggregator Device) & boot-only `_INI`
    // ALIB(0x0C) calls unless they write `SMUF` limit tags, reference `TT*` thermal packages,
    // or are triggered by an EC query / OEM thermal method.
    for &m_idx in &candidate_alib_0c {
        let sp = &spans[m_idx];
        let body = &bytes[sp.body_start..sp.end];
        let has_smuf_tags = alib_smuf_tags.get(&m_idx).is_some_and(|t| !t.is_empty());
        let is_init_only = sp.name == "_INI";
        let is_apad_stub = body_contains_any(body, &[b"APAD"])
            && !body_contains_any(body, &[b"SMUF", b"TMBF", b"STAP", b"PPT", b"THML", b"TCTL"]);
        let has_ec_or_oem_caller = spans.iter().enumerate().any(|(c_idx, csp)| {
            c_idx != m_idx
                && (is_ec_query_name(&csp.name) || is_runtime_thermal_caller_name(&csp.name))
                && contains_name_ref(&bytes[csp.body_start..csp.end], sp.name.as_bytes())
        });
        let references_thermal_pkg =
            !extract_thermal_package_tables(table_name, bytes, &[body]).is_empty();
        if has_smuf_tags
            || has_ec_or_oem_caller
            || references_thermal_pkg
            || (!is_init_only && !is_apad_stub)
        {
            alib_0c_methods.insert(m_idx);
        }
    }

    // Build method call graph over interesting methods so we can trace e.g. _QE4 -> UPTM -> MTHA/MTHB
    let mut direct_interesting: BTreeSet<usize> = BTreeSet::new();
    direct_interesting.extend(&alib_0c_methods);
    direct_interesting.extend(&dytc_methods);
    direct_interesting.extend(oem_thermal_methods.keys().copied());
    direct_interesting.extend(&ppc_methods);

    let mut name_to_indices: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (idx, sp) in spans.iter().enumerate() {
        name_to_indices
            .entry(sp.name.as_str())
            .or_default()
            .push(idx);
    }

    // Iterative reverse-reachability up to 4 hops to pick up dispatchers (UPTM) and EC queries (_QE4).
    // Never follow bare NameSeg edges onto device-local ACPI lifecycle names (`_INI`, `_STA`, ...)
    // or identical method names across unrelated devices.
    let mut active_indices: BTreeSet<usize> = direct_interesting.clone();
    let mut callees_of: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    let mut callers_of: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();

    for _ in 0..4 {
        let current_targets: Vec<usize> = active_indices.iter().copied().collect();
        let mut added = false;
        for (caller_idx, caller_sp) in spans.iter().enumerate() {
            let caller_body = &bytes[caller_sp.body_start..caller_sp.end];
            for &target_idx in &current_targets {
                if caller_idx == target_idx || caller_sp.name == spans[target_idx].name {
                    continue;
                }
                if is_reserved_device_local_name(&spans[target_idx].name) {
                    continue;
                }
                let target_name = spans[target_idx].name.as_bytes();
                if target_name.len() == 4 && contains_name_ref(caller_body, target_name) {
                    if callees_of.entry(caller_idx).or_default().insert(target_idx) {
                        callers_of.entry(target_idx).or_default().insert(caller_idx);
                    }
                    if active_indices.insert(caller_idx) {
                        added = true;
                    }
                }
            }
        }
        if !added {
            break;
        }
    }

    // Build AcpiMethodSummary entries
    let mut methods = Vec::new();
    for &idx in &active_indices {
        let sp = &spans[idx];
        let calls_alib = alib_0c_methods.contains(&idx);
        let tags = alib_smuf_tags
            .get(&idx)
            .map(|s| s.iter().copied().map(smuf_param_label).collect::<Vec<_>>())
            .unwrap_or_default();
        let callers: Vec<String> = callers_of
            .get(&idx)
            .map(|set| set.iter().map(|&i| spans[i].name.clone()).collect())
            .unwrap_or_default();
        let callees: Vec<String> = callees_of
            .get(&idx)
            .map(|set| set.iter().map(|&i| spans[i].name.clone()).collect())
            .unwrap_or_default();

        let kind = if calls_alib {
            "ALIB(0x0C) Thermal/Power Writer"
        } else if dytc_methods.contains(&idx) {
            "Lenovo DYTC Thermal Method"
        } else if let Some(label) = oem_thermal_methods.get(&idx) {
            label
        } else if is_ec_query_name(&sp.name) && ppc_methods.contains(&idx) {
            "ACPI _PPC Clock Cap"
        } else if is_ec_query_name(&sp.name) {
            "EC Query Handler"
        } else if ppc_methods.contains(&idx) {
            "ACPI _PPC Clock Cap"
        } else {
            "Thermal Table Dispatcher"
        };

        let mut detail_parts = Vec::new();
        if calls_alib {
            detail_parts.push("calls ALIB(0x0C)".to_string());
        }
        if !tags.is_empty() {
            detail_parts.push(format!("writes {}", tags.join(", ")));
        }
        if !callees.is_empty() {
            detail_parts.push(format!("invokes {}", callees.join(", ")));
        }
        if !callers.is_empty() {
            detail_parts.push(format!("triggered by {}", callers.join(", ")));
        }
        if detail_parts.is_empty() {
            detail_parts.push(kind.to_string());
        }

        methods.push(AcpiMethodSummary {
            table: table_name.to_string(),
            name: sp.name.clone(),
            kind: kind.to_string(),
            calls_alib_0c: calls_alib,
            smuf_targets: tags,
            callers,
            callees,
            detail: detail_parts.join(" · "),
        });
    }

    if has_amdi0100 && !methods.iter().any(|m| m.name == "AMDI0100") {
        methods.push(AcpiMethodSummary {
            table: table_name.to_string(),
            name: "AMDI0100".into(),
            kind: "AMD PMF Device".into(),
            calls_alib_0c: false,
            smuf_targets: Vec::new(),
            callers: Vec::new(),
            callees: Vec::new(),
            detail: "AMD Platform Management Framework ACPI device present".into(),
        });
    }

    // Extract OEM thermal limit Package tables referenced by active methods
    let active_bodies: Vec<&[u8]> = active_indices
        .iter()
        .map(|&i| &bytes[spans[i].body_start..spans[i].end])
        .collect();
    let thermal_tables = extract_thermal_package_tables(table_name, bytes, &active_bodies);

    ParsedAmlTable {
        ec_gpe,
        methods,
        thermal_tables,
    }
}

fn detect_ec_gpe(bytes: &[u8]) -> Option<u8> {
    for pos in find_subslice_positions(bytes, b"_GPE") {
        if pos == 0 || bytes[pos - 1] != 0x08 {
            continue;
        }
        let val_pos = pos + 4;
        if val_pos >= bytes.len() {
            continue;
        }
        let val = match bytes[val_pos] {
            0x00 => Some(0),
            0x01 => Some(1),
            0x0A => bytes.get(val_pos + 1).copied(),
            _ => None,
        };
        if val.is_some() {
            return val;
        }
    }
    None
}

fn is_ec_query_name(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() == 4
        && b[0] == b'_'
        && b[1] == b'Q'
        && b[2].is_ascii_hexdigit()
        && b[3].is_ascii_hexdigit()
}

fn is_runtime_thermal_caller_name(name: &str) -> bool {
    let b = name.as_bytes();
    if b.len() == 4
        && b[0] == b'_'
        && matches!(b[1], b'L' | b'E')
        && b[2].is_ascii_hexdigit()
        && b[3].is_ascii_hexdigit()
    {
        return true;
    }
    matches!(name, "DYTC" | "DEVS" | "WMNB" | "APMF" | "_WAK" | "_PTS")
}

fn is_reserved_device_local_name(name: &str) -> bool {
    matches!(
        name,
        "_INI"
            | "_STA"
            | "_REG"
            | "_CRS"
            | "_SRS"
            | "_PRS"
            | "_DSM"
            | "_ADR"
            | "_HID"
            | "_UID"
            | "_CID"
            | "_OSC"
            | "_PRW"
            | "_PS0"
            | "_PS1"
            | "_PS2"
            | "_PS3"
            | "_PR0"
            | "_PR1"
            | "_PR2"
            | "_PR3"
    )
}

fn is_valid_nameseg(seg: &[u8]) -> bool {
    if seg.len() != 4 {
        return false;
    }
    let first_ok = seg[0].is_ascii_uppercase() || seg[0] == b'_';
    first_ok
        && seg[1..]
            .iter()
            .all(|&c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
}

/// Decode ACPI AML PkgLength at `offset` (first byte after opcode).
/// Returns `(total_pkg_len, header_byte_count)`.
fn decode_pkg_length(bytes: &[u8], offset: usize) -> Option<(usize, usize)> {
    let lead = *bytes.get(offset)?;
    let follow = (lead >> 6) as usize;
    if follow == 0 {
        let len = (lead & 0x3F) as usize;
        return Some((len, 1));
    }
    if offset + follow >= bytes.len() {
        return None;
    }
    let mut len = (lead & 0x0F) as usize;
    for i in 0..follow {
        let b = bytes[offset + 1 + i] as usize;
        len |= b << (4 + 8 * i);
    }
    Some((len, 1 + follow))
}

/// Read an AML NameString at `offset`, returning `(terminal_4char_name, consumed_bytes)`.
fn read_aml_name_string(bytes: &[u8], offset: usize) -> Option<(String, usize)> {
    let mut pos = offset;
    while pos < bytes.len() && (bytes[pos] == b'\\' || bytes[pos] == b'^') {
        pos += 1;
    }
    let b = *bytes.get(pos)?;
    if b == 0x2E {
        // DualNamePrefix: 2 NameSegs
        let s1 = bytes.get(pos + 1..pos + 5)?;
        let s2 = bytes.get(pos + 5..pos + 9)?;
        if is_valid_nameseg(s1) && is_valid_nameseg(s2) {
            return Some((String::from_utf8_lossy(s2).to_string(), (pos + 9) - offset));
        }
        return None;
    } else if b == 0x2F {
        // MultiNamePrefix + SegCount
        let count = *bytes.get(pos + 1)? as usize;
        if count == 0 || count > 16 {
            return None;
        }
        let end = pos + 2 + count * 4;
        let slice = bytes.get(pos + 2..end)?;
        for chunk in slice.as_chunks::<4>().0 {
            if !is_valid_nameseg(chunk) {
                return None;
            }
        }
        let last = &slice[slice.len() - 4..];
        return Some((String::from_utf8_lossy(last).to_string(), end - offset));
    }
    let seg = bytes.get(pos..pos + 4)?;
    if is_valid_nameseg(seg) {
        return Some((String::from_utf8_lossy(seg).to_string(), (pos + 4) - offset));
    }
    None
}

fn extract_method_spans(bytes: &[u8]) -> Vec<AmlMethodSpan> {
    let mut spans = Vec::new();
    let mut pos = 36usize;
    while pos < bytes.len() {
        if bytes[pos] == 0x14 {
            if let Some((pkg_len, pkg_bytes)) = decode_pkg_length(bytes, pos + 1) {
                let pkg_end = pos + 1 + pkg_len;
                let name_pos = pos + 1 + pkg_bytes;
                if pkg_len >= pkg_bytes + 5 && pkg_end <= bytes.len() {
                    if let Some((name, name_len)) = read_aml_name_string(bytes, name_pos) {
                        let flags_pos = name_pos + name_len;
                        if flags_pos < pkg_end {
                            let body_start = flags_pos + 1;
                            if body_start <= pkg_end {
                                spans.push(AmlMethodSpan {
                                    name,
                                    body_start,
                                    end: pkg_end,
                                });
                            }
                        }
                    }
                }
            }
        }
        pos += 1;
    }
    spans
}

fn find_subslice_positions(haystack: &[u8], needle: &[u8]) -> Vec<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut i = 0usize;
    while let Some(rel) = haystack[i..]
        .windows(needle.len())
        .position(|w| w == needle)
    {
        let abs = i + rel;
        out.push(abs);
        i = abs + 1;
    }
    out
}

fn is_alib_0c_call(bytes: &[u8], alib_pos: usize) -> bool {
    let tail = &bytes[alib_pos + 4..bytes.len().min(alib_pos + 18)];
    // ALIB(0x0C, ...) uses AML BytePrefix 0x0A 0x0C or WordPrefix 0x0B 0x0C 0x00
    // Reject unrelated calls like ALIB(0x01, ...) or ALIB(0x06, ...)
    for (idx, w) in tail.windows(2).enumerate() {
        if w == [0x0A, 0x0C] {
            return idx <= 6;
        }
        if tail.get(idx..idx + 3) == Some(&[0x0B, 0x0C, 0x00]) {
            return idx <= 6;
        }
        if w[0] == 0x14 || w[0] == 0xA4 {
            // Reached next MethodOp or ReturnOp before any argument 0x0C
            break;
        }
    }
    false
}

fn extract_smuf_tags_near(
    bytes: &[u8],
    method_body_start: usize,
    alib_pos: usize,
    method_body: &[u8],
) -> Vec<u8> {
    let mut tags = BTreeSet::new();
    // Look in the window up to 48 bytes before ALIB first, then method-wide SMUF stores.
    let win_start = alib_pos.saturating_sub(48).max(method_body_start);
    let win = &bytes[win_start..alib_pos];
    for scope in [win, method_body] {
        for pos in find_subslice_positions(scope, b"SMUF") {
            // AML Store(ByteConst X, SMUF) -> 0x70 0x0A X b"SMUF"
            if pos >= 3 && scope[pos - 3] == 0x70 && scope[pos - 2] == 0x0A {
                tags.insert(scope[pos - 1]);
            } else if pos >= 2 && scope[pos - 2] == 0x70 && scope[pos - 1] == 0x01 {
                tags.insert(1);
            } else if pos >= 2 && scope[pos - 2] == 0x0A {
                tags.insert(scope[pos - 1]);
            }
        }
    }
    tags.into_iter().collect()
}

fn contains_name_ref(body: &[u8], seg: &[u8]) -> bool {
    // In AML bytecode, adjacent NameSegs (like `EC0_UPTM` or `MTHATT10`) have no
    // delimiter bytes between them, so we only guard against lowercase text collisions.
    find_subslice_positions(body, seg).into_iter().any(|pos| {
        let left_ok = pos == 0 || !body[pos - 1].is_ascii_lowercase();
        let right_ok = pos + 4 >= body.len() || !body[pos + 4].is_ascii_lowercase();
        left_ok && right_ok
    })
}

fn body_contains_any(body: &[u8], patterns: &[&[u8]]) -> bool {
    patterns
        .iter()
        .any(|p| !find_subslice_positions(body, p).is_empty())
}

fn body_contains_asus_thermal_dev_id(body: &[u8]) -> bool {
    // Common ASUS Armoury/DEVS PPT & thermal IDs: 0x00120075, 0x001200B0, 0x001200B1, 0x001200A0
    let ids: &[[u8; 4]] = &[
        0x0012_0075u32.to_le_bytes(),
        0x0012_00B0u32.to_le_bytes(),
        0x0012_00B1u32.to_le_bytes(),
        0x0012_00A0u32.to_le_bytes(),
    ];
    ids.iter()
        .any(|id| !find_subslice_positions(body, id).is_empty())
}

fn decode_aml_int(bytes: &[u8], pos: usize) -> Option<(u32, usize)> {
    match *bytes.get(pos)? {
        0x00 => Some((0, 1)),
        0x01 => Some((1, 1)),
        0x0A => bytes.get(pos + 1).map(|&v| (u32::from(v), 2)),
        0x0B => {
            let b: [u8; 2] = bytes.get(pos + 1..pos + 3)?.try_into().ok()?;
            Some((u32::from(u16::from_le_bytes(b)), 3))
        }
        0x0C => {
            let b: [u8; 4] = bytes.get(pos + 1..pos + 5)?.try_into().ok()?;
            Some((u32::from_le_bytes(b), 5))
        }
        _ => None,
    }
}

fn extract_thermal_package_tables(
    table_name: &str,
    bytes: &[u8],
    active_bodies: &[&[u8]],
) -> Vec<ThermalTableSummary> {
    let mut entries = Vec::new();
    let mut pos = 36usize;
    while pos + 8 < bytes.len() {
        // Look for NameOp (0x08) <NameSeg 4B> PackageOp (0x12) <PkgLen> <Count 4|5>
        if bytes[pos] == 0x08 && bytes.get(pos + 5) == Some(&0x12) {
            let name_bytes = &bytes[pos + 1..pos + 5];
            if is_valid_nameseg(name_bytes) {
                if let Some((pkg_len, pkg_hdr)) = decode_pkg_length(bytes, pos + 6) {
                    let elem_start = pos + 6 + pkg_hdr;
                    let pkg_end = pos + 6 + pkg_len;
                    if pkg_end <= bytes.len() && elem_start < pkg_end {
                        let count = bytes[elem_start];
                        if matches!(count, 4 | 5) {
                            let mut cur = elem_start + 1;
                            let mut vals = [0u32; 4];
                            let mut ok = true;
                            for slot in &mut vals {
                                if let Some((v, consumed)) = decode_aml_int(bytes, cur) {
                                    *slot = v;
                                    cur += consumed;
                                } else {
                                    ok = false;
                                    break;
                                }
                            }
                            if ok
                                && cur <= pkg_end
                                && (5_000..=300_000).contains(&vals[0])
                                && (5_000..=300_000).contains(&vals[1])
                                && (5_000..=300_000).contains(&vals[2])
                                && (40..=115).contains(&vals[3])
                            {
                                let referenced = active_bodies
                                    .iter()
                                    .any(|b| contains_name_ref(b, name_bytes));
                                if referenced {
                                    entries.push(ThermalPkgEntry {
                                        name: String::from_utf8_lossy(name_bytes).to_string(),
                                        stapm_mw: vals[0],
                                        slow_mw: vals[1],
                                        fast_mw: vals[2],
                                        tctl_c: vals[3],
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
        pos += 1;
    }

    if entries.is_empty() {
        return Vec::new();
    }

    // Group by 2-char prefix (e.g. TT10..TT6B -> "TT*")
    let mut grouped: BTreeMap<String, Vec<ThermalPkgEntry>> = BTreeMap::new();
    for e in entries {
        let prefix = format!("{}*", &e.name[..2]);
        grouped.entry(prefix).or_default().push(e);
    }

    let min_max_w = |vals: Vec<u32>| -> Option<(u32, u32)> {
        let lo = *vals.iter().min()?;
        let hi = *vals.iter().max()?;
        Some((lo / 1000, hi / 1000))
    };

    grouped
        .into_iter()
        .map(|(prefix, list)| {
            let stapm_range_w = min_max_w(list.iter().map(|e| e.stapm_mw).collect());
            let slow_range_w = min_max_w(list.iter().map(|e| e.slow_mw).collect());
            let fast_range_w = min_max_w(list.iter().map(|e| e.fast_mw).collect());
            let tctl_range_c = match (
                list.iter().map(|e| e.tctl_c).min(),
                list.iter().map(|e| e.tctl_c).max(),
            ) {
                (Some(lo), Some(hi)) => Some((lo, hi)),
                _ => None,
            };
            ThermalTableSummary {
                table: table_name.to_string(),
                prefix,
                entry_count: list.len(),
                stapm_range_w,
                slow_range_w,
                fast_range_w,
                tctl_range_c,
            }
        })
        .collect()
}

// ============================================================================
// Runtime Sysfs / Driver / Daemon / cpufreq Inspectors
// ============================================================================

pub(crate) fn detect_competing_drivers_in(
    proc_modules: &str,
    platform_drivers_dir: &Path,
) -> Vec<PlatformDriverStatus> {
    let mut loaded_mods = BTreeSet::new();
    for line in proc_modules.lines() {
        if let Some(name) = line.split_whitespace().next() {
            loaded_mods.insert(name);
        }
    }

    let mut out = Vec::new();
    for known in KNOWN_PLATFORM_DRIVERS {
        if !loaded_mods.contains(known.module_name) {
            continue;
        }
        let mut found_drv = None;
        let mut bound_devices = Vec::new();
        for &drv_name in known.sysfs_drivers {
            let drv_dir = platform_drivers_dir.join(drv_name);
            if drv_dir.is_dir() {
                found_drv = Some(drv_name.to_string());
                bound_devices = list_bound_devices(&drv_dir);
                break;
            }
        }
        let can_unbind = found_drv.is_some() && !bound_devices.is_empty();
        out.push(PlatformDriverStatus {
            module_name: known.module_name.to_string(),
            sysfs_driver: found_drv,
            loaded: true,
            bound_devices,
            can_unbind,
            risk_level: known.risk_level.to_string(),
            note: known.note.to_string(),
        });
    }
    out
}

pub fn list_bound_devices(drv_dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(drv_dir) else {
        return Vec::new();
    };
    let mut devs = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if matches!(
            name.as_str(),
            "bind" | "unbind" | "uevent" | "module" | "new_id" | "remove_id"
        ) {
            continue;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            devs.push(name);
        }
    }
    devs.sort();
    devs
}

fn detect_active_power_daemons() -> Vec<PowerDaemonStatus> {
    let Ok(out) = Command::new("systemctl")
        .arg("is-active")
        .args(POWER_DAEMON_SERVICES)
        .output()
    else {
        return Vec::new();
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut res = Vec::new();
    for (svc, line) in POWER_DAEMON_SERVICES.iter().zip(stdout.lines()) {
        let state = line.trim().to_string();
        let active = matches!(state.as_str(), "active" | "activating" | "reloading");
        if active {
            let active_profile = if *svc == "power-profiles-daemon.service" {
                Command::new("powerprofilesctl")
                    .arg("get")
                    .output()
                    .ok()
                    .filter(|o| o.status.success())
                    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                    .filter(|s| !s.is_empty())
            } else {
                None
            };
            let available_profiles = if *svc == "power-profiles-daemon.service" {
                vec![
                    "power-saver".into(),
                    "balanced".into(),
                    "performance".into(),
                ]
            } else {
                Vec::new()
            };
            res.push(PowerDaemonStatus {
                service: (*svc).to_string(),
                active,
                state,
                active_profile,
                available_profiles,
            });
        }
    }
    res
}

pub(crate) fn read_gpe_dir(dir: &Path) -> Vec<AcpiGpeStatus> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("gpe") || name == "gpe_all" {
            continue;
        }
        let gpe_num = u8::from_str_radix(&name[3..], 16).ok();
        let Ok(raw) = fs::read_to_string(entry.path()) else {
            continue;
        };
        let trimmed = raw.trim().to_string();
        if let Some(parsed) = parse_gpe_line(&name, gpe_num, &trimmed) {
            out.push(parsed);
        }
    }
    out
}

pub(crate) fn parse_gpe_line(name: &str, gpe_num: Option<u8>, line: &str) -> Option<AcpiGpeStatus> {
    let mut tokens = line.split_whitespace();
    let count: u64 = tokens.next()?.parse().ok()?;
    let rest: Vec<&str> = tokens.collect();
    let enabled = rest.iter().any(|t| *t == "EN" || *t == "enabled");
    let unmasked = !rest.contains(&"masked");
    Some(AcpiGpeStatus {
        name: name.to_string(),
        gpe_num,
        count,
        enabled,
        unmasked,
        is_ec_gpe: false,
        raw_line: line.to_string(),
    })
}

pub(crate) fn detect_cpufreq_conflicts(
    cpufreq_dir: &Path,
    ignore_ppc_path: &Path,
) -> Option<CpufreqConflictStatus> {
    let Ok(entries) = fs::read_dir(cpufreq_dir) else {
        return None;
    };
    let mut policy_dirs: Vec<PathBuf> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            name.starts_with("policy").then_some(e.path())
        })
        .collect();
    policy_dirs.sort();
    if policy_dirs.is_empty() {
        return None;
    }

    let mut driver = None;
    let mut governor = None;
    let mut available_governors = Vec::new();
    let mut epp = None;
    let mut available_epp = Vec::new();
    let mut hw_min: Option<u32> = None;
    let mut hw_max: Option<u32> = None;
    let mut min_scaling_max: Option<u32> = None;
    let mut min_bios_limit: Option<u32> = None;
    let mut capped_policies = 0usize;
    let mut any_policy_boost_zero = false;
    let mut any_policy_boost_one = false;

    for pol in &policy_dirs {
        if driver.is_none() {
            driver = read_trimmed_file(&pol.join("scaling_driver"));
        }
        if governor.is_none() {
            governor = read_trimmed_file(&pol.join("scaling_governor"));
        }
        if available_governors.is_empty() {
            if let Some(raw) = read_trimmed_file(&pol.join("scaling_available_governors")) {
                available_governors = raw.split_whitespace().map(str::to_string).collect();
            }
        }
        if hw_min.is_none() {
            hw_min = read_u32(&pol.join("cpuinfo_min_freq"));
        }
        if epp.is_none() {
            epp = read_trimmed_file(&pol.join("energy_performance_preference"));
        }
        if available_epp.is_empty() {
            if let Some(raw) =
                read_trimmed_file(&pol.join("energy_performance_available_preferences"))
            {
                available_epp = raw.split_whitespace().map(str::to_string).collect();
            }
        }
        let pol_hw = match (
            read_u32(&pol.join("cpuinfo_max_freq")),
            read_u32(&pol.join("amd_pstate_max_freq")),
        ) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        let pol_scaling = read_u32(&pol.join("scaling_max_freq"));
        let pol_bios = read_u32(&pol.join("bios_limit"));
        if let Some(b) = read_trimmed_file(&pol.join("boost")) {
            if b == "0" {
                any_policy_boost_zero = true;
            } else if b == "1" {
                any_policy_boost_one = true;
            }
        }

        if let Some(h) = pol_hw {
            hw_max = Some(hw_max.map_or(h, |cur| cur.max(h)));
        }
        if let Some(s) = pol_scaling {
            min_scaling_max = Some(min_scaling_max.map_or(s, |cur| cur.min(s)));
        }
        if let Some(b) = pol_bios {
            min_bios_limit = Some(min_bios_limit.map_or(b, |cur| cur.min(b)));
        }

        if let Some(h) = pol_hw {
            let thresh = (h as u64 * 90) / 100;
            let s_cap = pol_scaling.is_some_and(|s| u64::from(s) < thresh);
            let b_cap = pol_bios.is_some_and(|b| u64::from(b) < thresh);
            if s_cap || b_cap {
                capped_policies += 1;
            }
        }
    }

    let global_boost =
        read_trimmed_file(&cpufreq_dir.join("boost")).and_then(|s| match s.as_str() {
            "1" => Some(true),
            "0" => Some(false),
            _ => None,
        });
    let boost = if any_policy_boost_zero {
        Some(false)
    } else if any_policy_boost_one {
        Some(true)
    } else {
        global_boost
    };
    let ignore_ppc = read_trimmed_file(ignore_ppc_path).and_then(|s| match s.as_str() {
        "1" | "Y" | "y" => Some(true),
        "0" | "N" | "n" => Some(false),
        _ => None,
    });

    let threshold = hw_max.map(|h| (u64::from(h) * 90) / 100);
    let ppc_capped = match (min_bios_limit, threshold) {
        (Some(b), Some(th)) => u64::from(b) < th,
        _ => false,
    };
    let scaling_capped = match (min_scaling_max, threshold) {
        (Some(s), Some(th)) => u64::from(s) < th,
        _ => false,
    };
    let boost_disabled = boost == Some(false);

    let smt_control = read_trimmed_file(Path::new(DEFAULT_SMT_CONTROL_PATH));
    let smt_active =
        read_trimmed_file(Path::new(DEFAULT_SMT_ACTIVE_PATH)).and_then(|s| match s.as_str() {
            "1" => Some(true),
            "0" => Some(false),
            _ => None,
        });

    Some(CpufreqConflictStatus {
        driver,
        governor,
        available_governors,
        epp,
        available_epp,
        cpuinfo_min_khz: hw_min,
        cpuinfo_max_khz: hw_max,
        scaling_max_khz: min_scaling_max,
        bios_limit_khz: min_bios_limit,
        ignore_ppc,
        boost,
        smt_control,
        smt_active,
        ppc_capped,
        scaling_capped,
        boost_disabled,
        affected_policies: capped_policies,
    })
}

fn read_trimmed_file(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn read_u32(path: &Path) -> Option<u32> {
    read_trimmed_file(path)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_sdt(sig: &[u8; 4], aml_payload: &[u8]) -> Vec<u8> {
        let total = 36 + aml_payload.len();
        let mut buf = vec![0u8; total];
        buf[0..4].copy_from_slice(sig);
        buf[4..8].copy_from_slice(&(total as u32).to_le_bytes());
        buf[8] = 2; // Revision
        buf[10..16].copy_from_slice(b"ACRSYS");
        buf[16..24].copy_from_slice(b"ACRPRDCT");
        buf[36..].copy_from_slice(aml_payload);
        buf
    }

    fn push_aml_method(aml: &mut Vec<u8>, name: &[u8; 4], flags: u8, body: &[u8]) {
        let base = 4 + 1 + body.len();
        aml.push(0x14);
        if base + 1 < 64 {
            aml.push((base + 1) as u8);
        } else {
            let len = base + 2;
            aml.push(0x40 | ((len & 0x0F) as u8));
            aml.push((len >> 4) as u8);
        }
        aml.extend_from_slice(name);
        aml.push(flags);
        aml.extend_from_slice(body);
    }

    #[test]
    fn scans_acer_style_ec_qe4_uptm_mtha_alib_0c_and_tt_packages() {
        // Construct authentic AML sequences matching Acer Calla_LC DSDT:
        // - _GPE = 0x03
        // - TT10 Package(5) [20000, 25000, 30000, 85, 18]
        // - TT11 Package(5) [15000, 25000, 30000, 80, 18]
        // - _QE4 -> UPTM
        // - UPTM -> MTHA(TT10), MTHA(TT11)
        // - MTHA -> Store(0x05, SMUF) ALIB(0x0C, TMBF), Store(0x07, SMUF) ALIB(0x0C, TMBF),
        //           Store(0x06, SMUF) ALIB(0x0C, TMBF), Store(0x03, SMUF) ALIB(0x0C, TMBF)
        // - _QC8 -> PPCF Notify(\_TZ.TZ01, 0x80)
        // - unrelated ALIB(0x01, XX00) must NOT match!
        let mut aml = Vec::new();
        aml.extend_from_slice(b"\x08_GPE\n\x03");
        // TT10 = 20W, 25W, 30W, 85C
        aml.extend_from_slice(
            b"\x08TT10\x12\x0f\x05\x0b\x20\x4e\x0b\xa8\x61\x0b\x30\x75\n\x55\n\x12",
        );
        // TT11 = 15W, 25W, 30W, 80C
        aml.extend_from_slice(
            b"\x08TT11\x12\x0f\x05\x0b\x98\x3a\x0b\xa8\x61\x0b\x30\x75\n\x50\n\x12",
        );

        // _QE4 method: body "UPTM"
        push_aml_method(&mut aml, b"_QE4", 0x00, b"UPTM");

        // UPTM method calling MTHA with TT10 and TT11
        push_aml_method(&mut aml, b"UPTM", 0x08, b"MTHATT10MTHATT11");

        // MTHA method calling ALIB(0x0C, TMBF) for STAPM(0x05), Slow(0x07), Fast(0x06), Tctl(0x03)
        let mtha_body = b"p\n\x05SMUFALIB\n\x0cTMBFp\n\x07SMUFALIB\n\x0cTMBFp\n\x06SMUFALIB\n\x0cTMBFp\n\x03SMUFALIB\n\x0cTMBF";
        push_aml_method(&mut aml, b"MTHA", 0x01, mtha_body);

        // _QC8 setting PPCF + notifying TZ01
        push_aml_method(&mut aml, b"_QC8", 0x00, b"p\x00PPCF\x86\\._TZ_TZ01\n\x80");

        // Unrelated PCIe ALIB(0x01) call
        push_aml_method(&mut aml, b"ACSS", 0x00, b"ALIB\x01XX00");

        let dsdt = build_sdt(b"DSDT", &aml);
        let parsed = scan_acpi_aml_table("DSDT", &dsdt);

        assert_eq!(parsed.ec_gpe, Some(3));
        assert!(parsed
            .methods
            .iter()
            .any(|m| m.name == "MTHA" && m.calls_alib_0c));
        assert!(parsed
            .methods
            .iter()
            .any(|m| m.name == "UPTM" && m.callees.contains(&"MTHA".to_string())));
        assert!(parsed
            .methods
            .iter()
            .any(|m| m.name == "_QE4" && m.callees.contains(&"UPTM".to_string())));
        assert!(parsed
            .methods
            .iter()
            .any(|m| m.name == "_QC8" && m.kind == "ACPI _PPC Clock Cap"));
        assert!(!parsed.methods.iter().any(|m| m.name == "ACSS"));

        let mtha = parsed.methods.iter().find(|m| m.name == "MTHA").unwrap();
        assert!(mtha.smuf_targets.iter().any(|t| t.contains("0x03")));
        assert!(mtha.smuf_targets.iter().any(|t| t.contains("0x05")));
        assert!(mtha.smuf_targets.iter().any(|t| t.contains("0x06")));
        assert!(mtha.smuf_targets.iter().any(|t| t.contains("0x07")));

        assert_eq!(parsed.thermal_tables.len(), 1);
        let tt = &parsed.thermal_tables[0];
        assert_eq!(tt.prefix, "TT*");
        assert_eq!(tt.entry_count, 2);
        assert_eq!(tt.stapm_range_w, Some((15, 20)));
        assert_eq!(tt.slow_range_w, Some((25, 25)));
        assert_eq!(tt.fast_range_w, Some((30, 30)));
        assert_eq!(tt.tctl_range_c, Some((80, 85)));
    }

    #[test]
    fn clean_desktop_dsdt_reports_zero_alib_conflicts() {
        // Desktop DSDT with only ALIB(0x01) PCIe and unrelated EC methods
        let mut aml = Vec::new();
        let body = b"ALIB\x01XX00\xa4\x00";
        aml.push(0x14);
        aml.push((1 + 4 + 1 + body.len()) as u8);
        aml.extend_from_slice(b"PCIE\x00");
        aml.extend_from_slice(body);
        let dsdt = build_sdt(b"DSDT", &aml);
        let parsed = scan_acpi_aml_table("DSDT", &dsdt);
        assert!(parsed.methods.is_empty());
        assert!(parsed.thermal_tables.is_empty());
    }

    #[test]
    fn scans_lenovo_dytc_method() {
        let mut aml = Vec::new();
        let body = b"p\x00Local0\xa4Local0";
        aml.push(0x14);
        aml.push((1 + 4 + 1 + body.len()) as u8);
        aml.extend_from_slice(b"DYTC\x04");
        aml.extend_from_slice(body);
        let dsdt = build_sdt(b"DSDT", &aml);
        let parsed = scan_acpi_aml_table("DSDT", &dsdt);
        assert!(parsed
            .methods
            .iter()
            .any(|m| m.name == "DYTC" && m.kind == "Lenovo DYTC Thermal Method"));
    }

    #[test]
    fn detects_competing_drivers_cpufreq_caps_and_gpes() {
        let dir = tempfile::tempdir().unwrap();
        let drv_dir = dir.path().join("drivers");
        let pmf_dir = drv_dir.join("amd-pmf");
        fs::create_dir_all(&pmf_dir).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            "/sys/devices/platform/AMDI0100:00",
            pmf_dir.join("AMDI0100:00"),
        )
        .unwrap();

        let proc_mods = "ryzen_smu 32768 0 - Live 0x0\namd_pmf 98304 0 - Live 0x0\n";
        let drivers = detect_competing_drivers_in(proc_mods, &drv_dir);
        assert_eq!(drivers.len(), 1);
        assert_eq!(drivers[0].module_name, "amd_pmf");
        assert!(drivers[0].can_unbind);
        assert_eq!(drivers[0].bound_devices, vec!["AMDI0100:00"]);

        let cpufreq_dir = dir.path().join("cpufreq");
        let pol0 = cpufreq_dir.join("policy0");
        fs::create_dir_all(&pol0).unwrap();
        fs::write(pol0.join("cpuinfo_max_freq"), "4373858\n").unwrap();
        fs::write(pol0.join("scaling_max_freq"), "1801000\n").unwrap();
        fs::write(pol0.join("bios_limit"), "1801000\n").unwrap();
        fs::write(pol0.join("scaling_driver"), "amd-pstate-epp\n").unwrap();
        let ignore_ppc = dir.path().join("ignore_ppc");
        fs::write(&ignore_ppc, "0\n").unwrap();

        let cf = detect_cpufreq_conflicts(&cpufreq_dir, &ignore_ppc).unwrap();
        assert!(cf.ppc_capped);
        assert!(cf.scaling_capped);
        assert_eq!(cf.ignore_ppc, Some(false));
        assert!(cf.has_cap());

        let gpe = parse_gpe_line("gpe03", Some(3), "87  EN     enabled      unmasked").unwrap();
        assert_eq!(gpe.count, 87);
        assert!(gpe.enabled);
        assert!(gpe.unmasked);
    }

    #[test]
    fn synthesize_conflicts_distinguishes_amd_pstate_qos_from_acpi_ppc() {
        let dir = tempfile::tempdir().unwrap();
        let cpufreq_dir = dir.path().join("cpufreq");
        let pol0 = cpufreq_dir.join("policy0");
        fs::create_dir_all(&pol0).unwrap();
        fs::write(pol0.join("cpuinfo_max_freq"), "4373858\n").unwrap();
        fs::write(pol0.join("scaling_max_freq"), "1801000\n").unwrap();
        fs::write(pol0.join("scaling_driver"), "amd-pstate-epp\n").unwrap();
        fs::write(pol0.join("scaling_governor"), "powersave\n").unwrap();
        fs::write(pol0.join("energy_performance_preference"), "power\n").unwrap();
        fs::write(
            pol0.join("energy_performance_available_preferences"),
            "default performance balance_performance balance_power power\n",
        )
        .unwrap();
        fs::write(pol0.join("boost"), "1\n").unwrap();
        let ignore_ppc = dir.path().join("ignore_ppc");
        let cf = detect_cpufreq_conflicts(&cpufreq_dir, &ignore_ppc).unwrap();
        assert!(!cf.ppc_capped);
        assert!(cf.scaling_capped);

        let daemon = PowerDaemonStatus {
            service: "power-profiles-daemon.service".into(),
            active: true,
            state: "active".into(),
            active_profile: Some("balanced".into()),
            available_profiles: vec![
                "power-saver".into(),
                "balanced".into(),
                "performance".into(),
            ],
        };
        let conflicts = synthesize_conflicts(
            &AcpiTablesRead {
                accessible: true,
                tables: vec![("DSDT".into(), vec![])],
                note: None,
            },
            None,
            &None,
            &[],
            &[],
            &[],
            &[],
            &[],
            &[daemon],
            Some(&cf),
        );
        let cpufreq_conflict = conflicts
            .iter()
            .find(|c| c.id == "cpufreq_cap")
            .expect("cpufreq_cap conflict");
        assert!(cpufreq_conflict
            .title
            .contains("stale amd-pstate-epp freq_qos clamp"));
        assert!(!cpufreq_conflict.detail.contains("Firmware ACPI _PPC"));
        let daemon_conflict = conflicts
            .iter()
            .find(|c| c.id == "daemon_power-profiles-daemon")
            .expect("daemon conflict");
        assert!(daemon_conflict
            .affected_params
            .contains(&"governor".to_string()));
        assert!(daemon_conflict.detail.contains("scaling_governor"));
    }

    #[test]
    fn desktop_cpmcmn_apad_and_ini_alib_0c_stubs_do_not_trigger_false_warning() {
        let mut aml = Vec::new();
        // Two unrelated _INI methods on the same table (e.g. GPIO._INI and APAD._INI)
        push_aml_method(&mut aml, b"_INI", 0x00, b"M460\x0dGPIO._INI\x00");
        push_aml_method(
            &mut aml,
            b"_INI",
            0x00,
            b"p\x0a\x07M254p\x0a\x31M255\\._SB_ALIB\x0a\x0cc",
        );
        // AMD CPMCMN XL0B APAD aggregator callback calling ALIB(0x0C, 0x30) + Notify(APAD, 0x80)
        push_aml_method(
            &mut aml,
            b"XL0B",
            0x08,
            b"p\x0a\x07M254p\x0a\x30M255\\._SB_ALIB\x0a\x0cc\x86\\._SB_APAD\x0a\x80",
        );
        let ssdt8 = build_sdt(b"SSDT", &aml);
        let parsed = scan_acpi_aml_table("SSDT8", &ssdt8);
        assert!(
            parsed.methods.is_empty(),
            "desktop APAD/_INI ALIB(0x0C) boilerplate must not be flagged as thermal writer: {:?}",
            parsed.methods
        );
    }
}
