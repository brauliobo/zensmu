//! Safe, allowlisted runtime remediation actions for ACPI/driver/cpufreq thermal conflicts.

use crate::debug::acpi::{
    detect_competing_drivers_in, detect_cpufreq_conflicts, list_bound_devices, read_gpe_dir,
    scan_acpi_aml_table, KNOWN_PLATFORM_DRIVERS,
};
use crate::error::{Error, Result};
use crate::safety::{map_io_err, write_atomic};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const DEFAULT_PLATFORM_DRIVERS_DIR: &str = "/sys/bus/platform/drivers";
const DEFAULT_PROC_MODULES_PATH: &str = "/proc/modules";
const DEFAULT_CPUFREQ_DIR: &str = "/sys/devices/system/cpu/cpufreq";
const DEFAULT_IGNORE_PPC_PATH: &str = "/sys/module/processor/parameters/ignore_ppc";
const DEFAULT_PLATFORM_PROFILE_PATH: &str = "/sys/firmware/acpi/platform_profile";
const DEFAULT_PLATFORM_CHOICES_PATH: &str = "/sys/firmware/acpi/platform_profile_choices";
const DEFAULT_ACPI_INTERRUPTS_DIR: &str = "/sys/firmware/acpi/interrupts";
const DEFAULT_UNBOUND_STATE_DIR: &str = "/run/zensmu/unbound-drivers";
const DEFAULT_AMD_PSTATE_STATUS_PATH: &str = "/sys/devices/system/cpu/amd_pstate/status";
const DEFAULT_SMT_CONTROL_PATH: &str = "/sys/devices/system/cpu/smt/control";

const ALLOWED_POWER_DAEMONS: &[&str] = &[
    "power-profiles-daemon.service",
    "tuned.service",
    "tuned-ppd.service",
    "tlp.service",
    "thermald.service",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictActionOutput {
    pub action: String,
    pub target: String,
    pub dry_run: bool,
    pub changed: bool,
    pub steps: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

fn resolve_known_sysfs_driver(target: &str) -> Result<(&'static str, &'static str)> {
    let trimmed = target.trim();
    for known in KNOWN_PLATFORM_DRIVERS {
        if known.module_name.eq_ignore_ascii_case(trimmed) {
            if let Some(&first_drv) = known.sysfs_drivers.first() {
                return Ok((first_drv, known.module_name));
            }
        }
        for &drv in known.sysfs_drivers {
            if drv.eq_ignore_ascii_case(trimmed) {
                return Ok((drv, known.module_name));
            }
        }
    }
    Err(Error::InvalidInput(format!(
        "driver '{trimmed}' is not in zensmu's allowlisted thermal/WMI driver set"
    )))
}

fn normalize_power_daemon_name(raw: &str) -> Result<&'static str> {
    let trimmed = raw.trim();
    for &svc in ALLOWED_POWER_DAEMONS {
        let short = svc.strip_suffix(".service").unwrap_or(svc);
        if svc.eq_ignore_ascii_case(trimmed) || short.eq_ignore_ascii_case(trimmed) {
            return Ok(svc);
        }
    }
    Err(Error::InvalidInput(format!(
        "daemon '{trimmed}' is not in the allowlisted power daemons ({})",
        ALLOWED_POWER_DAEMONS.join(", ")
    )))
}

/// Unbind all platform devices attached to an allowlisted conflicting driver (`amd-pmf`, `acer-wmi`, ...).
pub fn unbind_platform_driver(target: &str, dry_run: bool) -> Result<ConflictActionOutput> {
    unbind_platform_driver_at(
        target,
        Path::new(DEFAULT_PLATFORM_DRIVERS_DIR),
        Path::new(DEFAULT_PROC_MODULES_PATH),
        Path::new(DEFAULT_UNBOUND_STATE_DIR),
        dry_run,
    )
}

pub(crate) fn unbind_platform_driver_at(
    target: &str,
    platform_drivers_dir: &Path,
    proc_modules_path: &Path,
    state_dir: &Path,
    dry_run: bool,
) -> Result<ConflictActionOutput> {
    let (default_drv, module_name) = resolve_known_sysfs_driver(target)?;
    let proc_mods = fs::read_to_string(proc_modules_path).unwrap_or_default();
    let drivers = detect_competing_drivers_in(&proc_mods, platform_drivers_dir);
    let drv_name = drivers
        .iter()
        .find(|d| d.module_name == module_name)
        .and_then(|d| d.sysfs_driver.clone())
        .unwrap_or_else(|| default_drv.to_string());

    let drv_dir = platform_drivers_dir.join(&drv_name);
    let devices = list_bound_devices(&drv_dir);
    let unbind_path = drv_dir.join("unbind");

    if !drv_dir.is_dir() || devices.is_empty() {
        return Ok(ConflictActionOutput {
            action: "unbind".into(),
            target: drv_name.clone(),
            dry_run,
            changed: false,
            steps: vec![format!(
                "No bound platform devices under {}",
                drv_dir.display()
            )],
            warning: None,
        });
    }

    let warning = if module_name == "amd_pmf" {
        None
    } else {
        Some(format!(
            "Unbinding {drv_name} pauses OEM WMI/platform_profile handlers until rebound or reboot; vendor hotkeys/rfkill on this driver may pause"
        ))
    };

    let mut steps = Vec::new();
    for dev in &devices {
        steps.push(format!("Write '{dev}' -> {}", unbind_path.display()));
    }
    if dry_run {
        return Ok(ConflictActionOutput {
            action: "unbind".into(),
            target: drv_name,
            dry_run: true,
            changed: false,
            steps,
            warning,
        });
    }

    let mut unbound = Vec::new();
    for dev in &devices {
        fs::write(&unbind_path, dev.as_bytes()).map_err(|e| map_io_err(&unbind_path, e))?;
        unbound.push(dev.clone());
    }
    let state_file = state_dir.join(format!("{drv_name}.txt"));
    let _ = write_atomic(&state_file, format!("{}\n", unbound.join("\n")).as_bytes());

    Ok(ConflictActionOutput {
        action: "unbind".into(),
        target: drv_name,
        dry_run: false,
        changed: !unbound.is_empty(),
        steps,
        warning,
    })
}

/// Re-bind previously unbound platform devices back to an allowlisted driver.
pub fn bind_platform_driver(target: &str, dry_run: bool) -> Result<ConflictActionOutput> {
    bind_platform_driver_at(
        target,
        Path::new(DEFAULT_PLATFORM_DRIVERS_DIR),
        Path::new(DEFAULT_UNBOUND_STATE_DIR),
        dry_run,
    )
}

pub(crate) fn bind_platform_driver_at(
    target: &str,
    platform_drivers_dir: &Path,
    state_dir: &Path,
    dry_run: bool,
) -> Result<ConflictActionOutput> {
    let (drv_name, _) = resolve_known_sysfs_driver(target)?;
    let drv_dir = platform_drivers_dir.join(drv_name);
    let bind_path = drv_dir.join("bind");
    let state_file = state_dir.join(format!("{drv_name}.txt"));

    if !drv_dir.is_dir() {
        return Err(Error::InvalidInput(format!(
            "platform driver directory not found at {}",
            drv_dir.display()
        )));
    }

    let devices: Vec<String> = fs::read_to_string(&state_file)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();

    if devices.is_empty() {
        return Ok(ConflictActionOutput {
            action: "bind".into(),
            target: drv_name.into(),
            dry_run,
            changed: false,
            steps: vec![format!(
                "No zensmu-unbound devices recorded for {drv_name} (reboot or reload module '{target}' to rebind)"
            )],
            warning: None,
        });
    }

    let steps: Vec<String> = devices
        .iter()
        .map(|d| format!("Write '{d}' -> {}", bind_path.display()))
        .collect();
    if dry_run {
        return Ok(ConflictActionOutput {
            action: "bind".into(),
            target: drv_name.into(),
            dry_run: true,
            changed: false,
            steps,
            warning: None,
        });
    }

    for dev in &devices {
        fs::write(&bind_path, dev.as_bytes()).map_err(|e| map_io_err(&bind_path, e))?;
    }
    let _ = fs::remove_file(&state_file);

    Ok(ConflictActionOutput {
        action: "bind".into(),
        target: drv_name.into(),
        dry_run: false,
        changed: true,
        steps,
        warning: None,
    })
}

/// Unlock external ACPI `_PPC` / `cpufreq` `scaling_max_freq` / `boost` caps.
pub fn unlock_cpufreq_caps(dry_run: bool) -> Result<ConflictActionOutput> {
    unlock_cpufreq_caps_at(
        Path::new(DEFAULT_CPUFREQ_DIR),
        Path::new(DEFAULT_IGNORE_PPC_PATH),
        dry_run,
    )
}

pub(crate) fn unlock_cpufreq_caps_at(
    cpufreq_dir: &Path,
    ignore_ppc_path: &Path,
    dry_run: bool,
) -> Result<ConflictActionOutput> {
    let status = detect_cpufreq_conflicts(cpufreq_dir, ignore_ppc_path);
    let mut steps = Vec::new();
    let mut changed = false;

    if status
        .as_ref()
        .is_some_and(|s| s.ignore_ppc == Some(false) && s.ppc_capped)
        && ignore_ppc_path.exists()
    {
        steps.push(format!("Write '1' -> {}", ignore_ppc_path.display()));
        if !dry_run {
            fs::write(ignore_ppc_path, b"1\n").map_err(|e| map_io_err(ignore_ppc_path, e))?;
            changed = true;
        }
    }

    let global_boost = cpufreq_dir.join("boost");
    if status.as_ref().is_some_and(|s| s.boost == Some(false)) && global_boost.exists() {
        steps.push(format!("Write '1' -> {}", global_boost.display()));
        if !dry_run {
            fs::write(&global_boost, b"1\n").map_err(|e| map_io_err(&global_boost, e))?;
            changed = true;
        }
    }

    if let Ok(entries) = fs::read_dir(cpufreq_dir) {
        let mut policy_dirs: Vec<PathBuf> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                name.starts_with("policy").then_some(e.path())
            })
            .collect();
        policy_dirs.sort();

        for pol in &policy_dirs {
            let pol_boost = pol.join("boost");
            if let Ok(b) = fs::read_to_string(&pol_boost) {
                if b.trim() == "0" {
                    steps.push(format!("Write '1' -> {}", pol_boost.display()));
                    if !dry_run {
                        fs::write(&pol_boost, b"1\n").map_err(|e| map_io_err(&pol_boost, e))?;
                        changed = true;
                    }
                }
            }
            let cpuinfo_max: Option<u32> = fs::read_to_string(pol.join("cpuinfo_max_freq"))
                .ok()
                .and_then(|s| s.trim().parse().ok());
            let amd_pstate_max: Option<u32> = fs::read_to_string(pol.join("amd_pstate_max_freq"))
                .ok()
                .and_then(|s| s.trim().parse().ok());
            let hw_max = match (cpuinfo_max, amd_pstate_max) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
            let sc_max: Option<u32> = fs::read_to_string(pol.join("scaling_max_freq"))
                .ok()
                .and_then(|s| s.trim().parse().ok());
            if let (Some(hw), Some(sc)) = (hw_max, sc_max) {
                if sc < hw {
                    let target_path = pol.join("scaling_max_freq");
                    steps.push(format!(
                        "Restore {} -> {hw} kHz (was {sc} kHz)",
                        target_path.display()
                    ));
                    if !dry_run {
                        fs::write(&target_path, format!("{hw}\n").as_bytes())
                            .map_err(|e| map_io_err(&target_path, e))?;
                        changed = true;
                    }
                }
            }
        }

        if !dry_run {
            let expected_hw = status.as_ref().and_then(|s| s.cpuinfo_max_khz);
            if let Some(hw) = expected_hw {
                let mut recover_steps = Vec::new();
                if recover_amd_pstate_active_qos_if_stuck(
                    cpufreq_dir,
                    Path::new(DEFAULT_AMD_PSTATE_STATUS_PATH),
                    hw,
                    &mut recover_steps,
                )? {
                    steps.extend(recover_steps);
                    changed = true;
                }
            }
        }
    }

    if steps.is_empty() {
        steps.push("No external cpufreq or ACPI _PPC clock caps active".into());
    }

    Ok(ConflictActionOutput {
        action: "unlock-clocks".into(),
        target: "cpufreq".into(),
        dry_run,
        changed,
        steps,
        warning: None,
    })
}

/// Set `/sys/devices/system/cpu/cpufreq/policy*/energy_performance_preference`
/// across all CPU policies to one of the kernel-advertised preferences.
pub fn set_cpufreq_epp(preference: &str, dry_run: bool) -> Result<ConflictActionOutput> {
    set_cpufreq_epp_at(preference, Path::new(DEFAULT_CPUFREQ_DIR), dry_run)
}

pub(crate) fn set_cpufreq_epp_at(
    preference: &str,
    cpufreq_dir: &Path,
    dry_run: bool,
) -> Result<ConflictActionOutput> {
    let trimmed = preference.trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidInput("EPP preference cannot be empty".into()));
    }
    let status = detect_cpufreq_conflicts(cpufreq_dir, Path::new(DEFAULT_IGNORE_PPC_PATH))
        .ok_or_else(|| {
            Error::InvalidInput(format!(
                "cpufreq sysfs not found under {}",
                cpufreq_dir.display()
            ))
        })?;
    if status.available_epp.is_empty() {
        return Err(Error::InvalidInput(
            "energy_performance_available_preferences is not exposed by this cpufreq driver".into(),
        ));
    }
    if status.governor.as_deref() == Some("performance") && trimmed != "performance" {
        return Err(Error::InvalidInput(format!(
            "cannot set EPP to '{trimmed}' while scaling_governor is 'performance' (amd-pstate-epp locks EPP to 'performance' under the performance governor; switch scaling_governor to 'powersave' first)"
        )));
    }
    if !status.available_epp.iter().any(|e| e == trimmed) {
        return Err(Error::InvalidInput(format!(
            "unsupported EPP preference '{trimmed}' (available: {})",
            status.available_epp.join(", ")
        )));
    }

    let mut policy_dirs: Vec<PathBuf> = fs::read_dir(cpufreq_dir)
        .map_err(|e| map_io_err(cpufreq_dir, e))?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            name.starts_with("policy").then_some(e.path())
        })
        .collect();
    policy_dirs.sort();

    let mut steps = Vec::new();
    let mut changed = false;
    for pol in policy_dirs {
        let epp_path = pol.join("energy_performance_preference");
        if !epp_path.exists() {
            continue;
        }
        let cur = fs::read_to_string(&epp_path).unwrap_or_default();
        if cur.trim() != trimmed {
            steps.push(format!(
                "Write '{trimmed}' -> {} (was '{}')",
                epp_path.display(),
                cur.trim()
            ));
            if !dry_run {
                fs::write(&epp_path, format!("{trimmed}\n").as_bytes())
                    .map_err(|e| map_io_err(&epp_path, e))?;
                changed = true;
            }
        }
    }

    if steps.is_empty() {
        steps.push(format!("All CPU policies already set to EPP '{trimmed}'"));
    }

    Ok(ConflictActionOutput {
        action: "epp".into(),
        target: trimmed.into(),
        dry_run,
        changed,
        steps,
        warning: None,
    })
}

/// Enable or disable CPU boost across global and per-policy sysfs nodes.
pub fn set_cpufreq_boost(enable: bool, dry_run: bool) -> Result<ConflictActionOutput> {
    set_cpufreq_boost_at(enable, Path::new(DEFAULT_CPUFREQ_DIR), dry_run)
}

pub(crate) fn set_cpufreq_boost_at(
    enable: bool,
    cpufreq_dir: &Path,
    dry_run: bool,
) -> Result<ConflictActionOutput> {
    let val = if enable { "1" } else { "0" };
    let mut steps = Vec::new();
    let mut changed = false;

    let global_boost = cpufreq_dir.join("boost");
    let has_per_policy_boost = cpufreq_dir.join("policy0/boost").exists();
    if global_boost.exists() && (enable || !has_per_policy_boost) {
        let cur = fs::read_to_string(&global_boost).unwrap_or_default();
        if cur.trim() != val {
            steps.push(format!("Write '{val}' -> {}", global_boost.display()));
            if !dry_run {
                fs::write(&global_boost, format!("{val}\n").as_bytes())
                    .map_err(|e| map_io_err(&global_boost, e))?;
                changed = true;
            }
        }
    }

    if let Ok(entries) = fs::read_dir(cpufreq_dir) {
        let mut policy_dirs: Vec<PathBuf> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                name.starts_with("policy").then_some(e.path())
            })
            .collect();
        policy_dirs.sort();
        for pol in policy_dirs {
            let pol_boost = pol.join("boost");
            if !pol_boost.exists() {
                continue;
            }
            let cur = fs::read_to_string(&pol_boost).unwrap_or_default();
            if cur.trim() != val {
                steps.push(format!("Write '{val}' -> {}", pol_boost.display()));
                if !dry_run {
                    fs::write(&pol_boost, format!("{val}\n").as_bytes())
                        .map_err(|e| map_io_err(&pol_boost, e))?;
                    changed = true;
                }
            }
        }
    }

    if steps.is_empty() {
        steps.push(format!(
            "CPU boost is already {}",
            if enable {
                "enabled (1)"
            } else {
                "disabled (0)"
            }
        ));
    }

    Ok(ConflictActionOutput {
        action: "boost".into(),
        target: if enable { "on" } else { "off" }.into(),
        dry_run,
        changed,
        steps,
        warning: None,
    })
}

/// Set `/sys/devices/system/cpu/cpufreq/policy*/scaling_governor` across all policies.
pub fn set_cpufreq_governor(governor: &str, dry_run: bool) -> Result<ConflictActionOutput> {
    set_cpufreq_governor_at(governor, Path::new(DEFAULT_CPUFREQ_DIR), dry_run)
}

pub(crate) fn set_cpufreq_governor_at(
    governor: &str,
    cpufreq_dir: &Path,
    dry_run: bool,
) -> Result<ConflictActionOutput> {
    let trimmed = governor.trim();
    let status = detect_cpufreq_conflicts(cpufreq_dir, Path::new(DEFAULT_IGNORE_PPC_PATH))
        .ok_or_else(|| {
            Error::InvalidInput(format!(
                "cpufreq sysfs not found under {}",
                cpufreq_dir.display()
            ))
        })?;
    if !status.available_governors.is_empty()
        && !status.available_governors.iter().any(|g| g == trimmed)
    {
        return Err(Error::InvalidInput(format!(
            "unsupported governor '{trimmed}' (available: {})",
            status.available_governors.join(", ")
        )));
    }
    let mut policy_dirs: Vec<PathBuf> = fs::read_dir(cpufreq_dir)
        .map_err(|e| map_io_err(cpufreq_dir, e))?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            name.starts_with("policy").then_some(e.path())
        })
        .collect();
    policy_dirs.sort();
    let mut steps = Vec::new();
    let mut changed = false;
    for pol in policy_dirs {
        let gov_path = pol.join("scaling_governor");
        if !gov_path.exists() {
            continue;
        }
        let cur = fs::read_to_string(&gov_path).unwrap_or_default();
        if cur.trim() != trimmed {
            steps.push(format!(
                "Write '{trimmed}' -> {} (was '{}')",
                gov_path.display(),
                cur.trim()
            ));
            if !dry_run {
                fs::write(&gov_path, format!("{trimmed}\n").as_bytes())
                    .map_err(|e| map_io_err(&gov_path, e))?;
                changed = true;
            }
        }
    }
    if steps.is_empty() {
        steps.push(format!("All CPU policies already use governor '{trimmed}'"));
    }
    Ok(ConflictActionOutput {
        action: "governor".into(),
        target: trimmed.into(),
        dry_run,
        changed,
        steps,
        warning: None,
    })
}

/// Set `scaling_max_freq` (MHz) across all cpufreq policies (clamped to `cpuinfo_min..=hw_max`).
pub fn set_cpufreq_max_freq_mhz(max_mhz: u32, dry_run: bool) -> Result<ConflictActionOutput> {
    set_cpufreq_max_freq_khz_at(
        max_mhz.saturating_mul(1000),
        Path::new(DEFAULT_CPUFREQ_DIR),
        dry_run,
    )
}

pub(crate) fn set_cpufreq_max_freq_khz_at(
    target_khz: u32,
    cpufreq_dir: &Path,
    dry_run: bool,
) -> Result<ConflictActionOutput> {
    let status = detect_cpufreq_conflicts(cpufreq_dir, Path::new(DEFAULT_IGNORE_PPC_PATH))
        .ok_or_else(|| {
            Error::InvalidInput(format!(
                "cpufreq sysfs not found under {}",
                cpufreq_dir.display()
            ))
        })?;
    let hw_min = status.cpuinfo_min_khz.unwrap_or(400_000);
    let hw_max = status.cpuinfo_max_khz.unwrap_or(target_khz);
    // When user specifies max MHz (e.g. 4373) matching hw_max/1000 (4373858 kHz), use exact hw_max.
    let target_khz = if target_khz / 1000 == hw_max / 1000 {
        hw_max
    } else {
        target_khz
    };
    if target_khz < hw_min || target_khz > hw_max {
        return Err(Error::InvalidInput(format!(
            "max frequency {} MHz is out of hardware bounds ({}..={} MHz)",
            target_khz / 1000,
            hw_min / 1000,
            hw_max / 1000
        )));
    }
    let mut policy_dirs: Vec<PathBuf> = fs::read_dir(cpufreq_dir)
        .map_err(|e| map_io_err(cpufreq_dir, e))?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            name.starts_with("policy").then_some(e.path())
        })
        .collect();
    policy_dirs.sort();
    let mut steps = Vec::new();
    let mut changed = false;
    let mut need_boost_enable = false;
    for pol in &policy_dirs {
        let pol_boost = pol.join("boost");
        let pol_cpuinfo_max = fs::read_to_string(pol.join("cpuinfo_max_freq"))
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok());
        if pol_boost.exists()
            && pol_cpuinfo_max.is_some_and(|c| target_khz > c)
            && fs::read_to_string(&pol_boost).is_ok_and(|b| b.trim() == "0")
        {
            need_boost_enable = true;
        }
    }
    if need_boost_enable {
        let boost_out = set_cpufreq_boost_at(true, cpufreq_dir, dry_run)?;
        steps.extend(boost_out.steps);
        changed |= boost_out.changed;
    }
    for pol in &policy_dirs {
        let max_path = pol.join("scaling_max_freq");
        if !max_path.exists() {
            continue;
        }
        let cur = fs::read_to_string(&max_path)
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok());
        if cur != Some(target_khz) {
            steps.push(format!(
                "Write '{target_khz}' kHz -> {} (was {} kHz)",
                max_path.display(),
                cur.map(|v| v.to_string()).unwrap_or_else(|| "?".into())
            ));
            if !dry_run {
                fs::write(&max_path, format!("{target_khz}\n").as_bytes())
                    .map_err(|e| map_io_err(&max_path, e))?;
                changed = true;
            }
        }
    }
    if !dry_run {
        let mut recover_steps = Vec::new();
        if recover_amd_pstate_active_qos_if_stuck(
            cpufreq_dir,
            Path::new(DEFAULT_AMD_PSTATE_STATUS_PATH),
            target_khz,
            &mut recover_steps,
        )? {
            steps.extend(recover_steps);
            changed = true;
        }
    }
    if steps.is_empty() {
        steps.push(format!(
            "All CPU policies already set to {} MHz",
            target_khz / 1000
        ));
    }
    Ok(ConflictActionOutput {
        action: "max-freq".into(),
        target: format!("{} MHz", target_khz / 1000),
        dry_run,
        changed,
        steps,
        warning: None,
    })
}

/// Set `power-profiles-daemon` profile (`power-saver`, `balanced`, `performance`).
pub fn set_ppd_profile(profile: &str, dry_run: bool) -> Result<ConflictActionOutput> {
    let trimmed = profile.trim();
    if !matches!(trimmed, "power-saver" | "balanced" | "performance") {
        return Err(Error::InvalidInput(format!(
            "unsupported power-profiles-daemon profile '{trimmed}' (valid: power-saver, balanced, performance)"
        )));
    }
    let mut steps = vec![format!("Run `powerprofilesctl set {trimmed}`")];
    if dry_run {
        return Ok(ConflictActionOutput {
            action: "power-profile".into(),
            target: trimmed.into(),
            dry_run: true,
            changed: false,
            steps,
            warning: None,
        });
    }
    let out = Command::new("powerprofilesctl")
        .args(["set", trimmed])
        .output()
        .map_err(|source| Error::Io {
            path: "powerprofilesctl".into(),
            source,
        })?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let msg = if !stderr.is_empty() { stderr } else { stdout };
        return Err(Error::InvalidInput(format!(
            "powerprofilesctl set {trimmed} failed: {msg}"
        )));
    }

    // Give power-profiles-daemon a brief moment to apply boost/EPP, then clear any stale
    // amd-pstate-epp freq_qos clamp left behind from `power-saver` (`1801 MHz`).
    if trimmed != "power-saver" {
        std::thread::sleep(std::time::Duration::from_millis(120));
        if let Some(cf) = detect_cpufreq_conflicts(
            Path::new(DEFAULT_CPUFREQ_DIR),
            Path::new(DEFAULT_IGNORE_PPC_PATH),
        ) {
            if cf.scaling_capped {
                if let Some(hw_max) = cf.cpuinfo_max_khz {
                    let mut recover_steps = Vec::new();
                    let _ = recover_amd_pstate_active_qos_if_stuck(
                        Path::new(DEFAULT_CPUFREQ_DIR),
                        Path::new(DEFAULT_AMD_PSTATE_STATUS_PATH),
                        hw_max,
                        &mut recover_steps,
                    );
                    steps.extend(recover_steps);
                }
            }
        }
    }

    Ok(ConflictActionOutput {
        action: "power-profile".into(),
        target: trimmed.into(),
        dry_run: false,
        changed: true,
        steps,
        warning: None,
    })
}

/// Toggle Simultaneous Multithreading (SMT) via `/sys/devices/system/cpu/smt/control`.
pub fn set_cpu_smt(enable: bool, dry_run: bool) -> Result<ConflictActionOutput> {
    set_cpu_smt_at(enable, Path::new(DEFAULT_SMT_CONTROL_PATH), dry_run)
}

pub(crate) fn set_cpu_smt_at(
    enable: bool,
    smt_control_path: &Path,
    dry_run: bool,
) -> Result<ConflictActionOutput> {
    if !smt_control_path.exists() {
        return Err(Error::InvalidInput(format!(
            "Linux SMT control interface not present at {}",
            smt_control_path.display()
        )));
    }
    let current = fs::read_to_string(smt_control_path)
        .map_err(|e| map_io_err(smt_control_path, e))?
        .trim()
        .to_string();
    if matches!(
        current.as_str(),
        "forceoff" | "notsupported" | "notimplemented"
    ) {
        return Err(Error::InvalidInput(format!(
            "SMT cannot be toggled at runtime because {} reports '{current}' (BIOS or kernel boot arg lock)",
            smt_control_path.display()
        )));
    }
    let target = if enable { "on" } else { "off" };
    let steps = if current == target {
        vec![format!("CPU SMT is already '{target}'")]
    } else {
        vec![format!(
            "Write '{target}' -> {} (was '{current}')",
            smt_control_path.display()
        )]
    };
    if dry_run || current == target {
        return Ok(ConflictActionOutput {
            action: "smt".into(),
            target: target.into(),
            dry_run,
            changed: false,
            steps,
            warning: None,
        });
    }
    fs::write(smt_control_path, format!("{target}\n").as_bytes())
        .map_err(|e| map_io_err(smt_control_path, e))?;
    Ok(ConflictActionOutput {
        action: "smt".into(),
        target: target.into(),
        dry_run: false,
        changed: true,
        steps,
        warning: None,
    })
}

/// Work around the Linux `amd-pstate-epp` (`active` mode) `freq_qos` stale-max bug where
/// toggling per-policy `boost` 1->0->1 leaves `cpudata->req[1]` pinned at nominal base clock
/// (`1801 MHz`) until `amd_pstate/status` is cycled `guided` -> `active`.
fn recover_amd_pstate_active_qos_if_stuck(
    cpufreq_dir: &Path,
    amd_pstate_status_path: &Path,
    target_khz: u32,
    steps: &mut Vec<String>,
) -> Result<bool> {
    if !amd_pstate_status_path.exists() {
        return Ok(false);
    }
    let pol0_max: Option<u32> = fs::read_to_string(cpufreq_dir.join("policy0/scaling_max_freq"))
        .ok()
        .and_then(|s| s.trim().parse().ok());
    if pol0_max.is_none_or(|v| v + 1000 >= target_khz) {
        return Ok(false);
    }
    let status = fs::read_to_string(amd_pstate_status_path)
        .unwrap_or_default()
        .trim()
        .to_string();
    if status != "active" {
        return Ok(false);
    }

    let saved_gov = fs::read_to_string(cpufreq_dir.join("policy0/scaling_governor"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let saved_epp = fs::read_to_string(cpufreq_dir.join("policy0/energy_performance_preference"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    fs::write(amd_pstate_status_path, b"guided\n")
        .map_err(|e| map_io_err(amd_pstate_status_path, e))?;
    fs::write(amd_pstate_status_path, b"active\n")
        .map_err(|e| map_io_err(amd_pstate_status_path, e))?;
    steps.push("Reset stale amd-pstate-epp freq_qos clamp (guided -> active)".to_string());

    let _ = set_cpufreq_boost_at(true, cpufreq_dir, false);
    if let Ok(entries) = fs::read_dir(cpufreq_dir) {
        let mut policy_dirs: Vec<PathBuf> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                name.starts_with("policy").then_some(e.path())
            })
            .collect();
        policy_dirs.sort();
        for pol in &policy_dirs {
            let max_path = pol.join("scaling_max_freq");
            if max_path.exists() {
                let _ = fs::write(&max_path, format!("{target_khz}\n").as_bytes());
            }
            if let Some(ref gov) = saved_gov {
                let gov_path = pol.join("scaling_governor");
                if gov_path.exists() {
                    let _ = fs::write(&gov_path, format!("{gov}\n").as_bytes());
                }
            }
            if let Some(ref epp) = saved_epp {
                let epp_path = pol.join("energy_performance_preference");
                if epp_path.exists() {
                    let _ = fs::write(&epp_path, format!("{epp}\n").as_bytes());
                }
            }
        }
    }
    Ok(true)
}

/// Set `/sys/firmware/acpi/platform_profile` to one of the kernel-advertised choices.
pub fn set_acpi_platform_profile(choice: &str, dry_run: bool) -> Result<ConflictActionOutput> {
    set_acpi_platform_profile_at(
        choice,
        Path::new(DEFAULT_PLATFORM_PROFILE_PATH),
        Path::new(DEFAULT_PLATFORM_CHOICES_PATH),
        dry_run,
    )
}

pub(crate) fn set_acpi_platform_profile_at(
    choice: &str,
    profile_path: &Path,
    choices_path: &Path,
    dry_run: bool,
) -> Result<ConflictActionOutput> {
    if !profile_path.exists() {
        return Err(Error::InvalidInput(format!(
            "ACPI platform_profile is not exposed at {}",
            profile_path.display()
        )));
    }
    let choices_raw = fs::read_to_string(choices_path).map_err(|e| map_io_err(choices_path, e))?;
    let choices: Vec<&str> = choices_raw.split_whitespace().collect();
    let trimmed = choice.trim();
    if !choices.contains(&trimmed) {
        return Err(Error::InvalidInput(format!(
            "unsupported platform_profile '{trimmed}' (valid: {})",
            choices.join(", ")
        )));
    }
    let current = fs::read_to_string(profile_path).unwrap_or_default();
    let steps = vec![format!(
        "Write '{trimmed}' -> {} (was '{}')",
        profile_path.display(),
        current.trim()
    )];
    if dry_run {
        return Ok(ConflictActionOutput {
            action: "platform-profile".into(),
            target: trimmed.into(),
            dry_run: true,
            changed: false,
            steps,
            warning: None,
        });
    }
    fs::write(profile_path, format!("{trimmed}\n").as_bytes())
        .map_err(|e| map_io_err(profile_path, e))?;
    Ok(ConflictActionOutput {
        action: "platform-profile".into(),
        target: trimmed.into(),
        dry_run: false,
        changed: current.trim() != trimmed,
        steps,
        warning: None,
    })
}

/// Stop or start an allowlisted competing userspace power daemon (`power-profiles-daemon`, `tuned`, ...).
pub fn control_power_daemon(
    service: &str,
    stop: bool,
    dry_run: bool,
) -> Result<ConflictActionOutput> {
    let unit = normalize_power_daemon_name(service)?;
    let verb = if stop { "stop" } else { "start" };
    let steps = vec![format!("Run `systemctl {verb} {unit}`")];
    if dry_run {
        return Ok(ConflictActionOutput {
            action: format!("{verb}-daemon"),
            target: unit.into(),
            dry_run: true,
            changed: false,
            steps,
            warning: None,
        });
    }
    let out = Command::new("systemctl")
        .args([verb, unit])
        .output()
        .map_err(|source| Error::Io {
            path: "systemctl".into(),
            source,
        })?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let msg = if !stderr.is_empty() { stderr } else { stdout };
        if msg.to_ascii_lowercase().contains("access denied")
            || msg.to_ascii_lowercase().contains("permission")
            || msg.to_ascii_lowercase().contains("authentication")
        {
            return Err(Error::PermissionDenied {
                path: format!("systemctl {verb} {unit}"),
            });
        }
        return Err(Error::InvalidInput(format!(
            "systemctl {verb} {unit} failed: {msg}"
        )));
    }
    Ok(ConflictActionOutput {
        action: format!("{verb}-daemon"),
        target: unit.into(),
        dry_run: false,
        changed: true,
        steps,
        warning: None,
    })
}

/// Mask/disable or enable a specific ACPI GPE under `/sys/firmware/acpi/interrupts/gpeXX`.
///
/// Refuses to disable a shared Embedded Controller GPE unless `force_ec` is explicitly set,
/// because masking the EC GPE also disables battery, AC adapter, lid, and hotkey events.
pub fn set_gpe_state(
    gpe_name: &str,
    enable: bool,
    force_ec: bool,
    dry_run: bool,
) -> Result<ConflictActionOutput> {
    let trimmed = gpe_name.trim();
    let hex_part = trimmed
        .strip_prefix("gpe")
        .or_else(|| trimmed.strip_prefix("GPE"))
        .unwrap_or(trimmed);
    let num = u8::from_str_radix(hex_part, 16).map_err(|_| {
        Error::InvalidInput(format!(
            "invalid GPE identifier '{gpe_name}' (expected e.g. 'gpe03' or '03')"
        ))
    })?;
    let canonical = format!("gpe{num:02X}");
    let gpes = read_gpe_dir(Path::new(DEFAULT_ACPI_INTERRUPTS_DIR));
    let gpe_file = gpes
        .iter()
        .find(|g| g.gpe_num == Some(num))
        .map(|g| Path::new(DEFAULT_ACPI_INTERRUPTS_DIR).join(&g.name))
        .unwrap_or_else(|| Path::new(DEFAULT_ACPI_INTERRUPTS_DIR).join(format!("gpe{num:02x}")));
    if !gpe_file.exists() {
        return Err(Error::InvalidInput(format!(
            "ACPI GPE control file not found at {}",
            gpe_file.display()
        )));
    }

    let ec_gpe = fs::read("/sys/firmware/acpi/tables/DSDT")
        .ok()
        .and_then(|bytes| scan_acpi_aml_table("DSDT", &bytes).ec_gpe);
    let is_ec = ec_gpe == Some(num);

    if !enable && is_ec && !force_ec {
        return Err(Error::InvalidInput(format!(
            "refusing to disable {canonical}: DSDT binds Embedded Controller EC0 to GPE 0x{num:02X}. Masking it stops battery, AC adapter, lid, and hotkey events (prefer `zensmu persist save --enable --enforce`, or pass `--force-ec` to override)."
        )));
    }

    let val = if enable { "enable" } else { "disable" };
    let warning = (is_ec && !enable).then(|| {
        format!(
            "WARNING: Disabling shared EC {canonical} stops battery, AC, lid, and hotkey SCI events until re-enabled or rebooted."
        )
    });
    let steps = vec![format!("Write '{val}' -> {}", gpe_file.display())];
    if dry_run {
        return Ok(ConflictActionOutput {
            action: if enable { "enable-gpe" } else { "disable-gpe" }.into(),
            target: canonical,
            dry_run: true,
            changed: false,
            steps,
            warning,
        });
    }
    fs::write(&gpe_file, format!("{val}\n").as_bytes()).map_err(|e| map_io_err(&gpe_file, e))?;
    Ok(ConflictActionOutput {
        action: if enable { "enable-gpe" } else { "disable-gpe" }.into(),
        target: canonical,
        dry_run: false,
        changed: true,
        steps,
        warning,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dry_run_and_live_cpufreq_unlock_restores_ignore_ppc_and_scaling_max() {
        let dir = tempfile::tempdir().unwrap();
        let cpufreq = dir.path().join("cpufreq");
        let pol0 = cpufreq.join("policy0");
        fs::create_dir_all(&pol0).unwrap();
        fs::write(cpufreq.join("boost"), "0\n").unwrap();
        fs::write(pol0.join("cpuinfo_max_freq"), "4373858\n").unwrap();
        fs::write(pol0.join("scaling_max_freq"), "1801000\n").unwrap();
        fs::write(pol0.join("bios_limit"), "1801000\n").unwrap();
        let ignore_ppc = dir.path().join("ignore_ppc");
        fs::write(&ignore_ppc, "0\n").unwrap();

        let preview = unlock_cpufreq_caps_at(&cpufreq, &ignore_ppc, true).unwrap();
        assert!(preview.dry_run);
        assert!(!preview.changed);
        assert_eq!(preview.steps.len(), 3);
        assert_eq!(fs::read_to_string(&ignore_ppc).unwrap().trim(), "0");

        let applied = unlock_cpufreq_caps_at(&cpufreq, &ignore_ppc, false).unwrap();
        assert!(applied.changed);
        assert_eq!(fs::read_to_string(&ignore_ppc).unwrap().trim(), "1");
        assert_eq!(
            fs::read_to_string(cpufreq.join("boost")).unwrap().trim(),
            "1"
        );
        assert_eq!(
            fs::read_to_string(pol0.join("scaling_max_freq"))
                .unwrap()
                .trim(),
            "4373858"
        );
    }

    #[test]
    fn unbind_and_bind_platform_driver_roundtrip_via_state_file() {
        let dir = tempfile::tempdir().unwrap();
        let drivers = dir.path().join("drivers");
        let pmf = drivers.join("amd-pmf");
        fs::create_dir_all(&pmf).unwrap();
        fs::write(pmf.join("unbind"), "").unwrap();
        fs::write(pmf.join("bind"), "").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/sys/devices/platform/AMDI0100:00", pmf.join("AMDI0100:00"))
            .unwrap();
        let proc_mods = dir.path().join("modules");
        fs::write(&proc_mods, "amd_pmf 65536 0 - Live 0x0\n").unwrap();
        let state = dir.path().join("state");

        let out =
            unbind_platform_driver_at("amd-pmf", &drivers, &proc_mods, &state, false).unwrap();
        assert!(out.changed);
        assert_eq!(
            fs::read_to_string(pmf.join("unbind")).unwrap(),
            "AMDI0100:00"
        );

        let rebind = bind_platform_driver_at("amd_pmf", &drivers, &state, false).unwrap();
        assert!(rebind.changed);
        assert_eq!(fs::read_to_string(pmf.join("bind")).unwrap(), "AMDI0100:00");
        assert!(!state.join("amd-pmf.txt").exists());
    }

    #[test]
    fn rejects_non_allowlisted_driver_and_daemon() {
        assert!(resolve_known_sysfs_driver("nvme").is_err());
        assert!(normalize_power_daemon_name("systemd-journald").is_err());
        assert_eq!(
            normalize_power_daemon_name("power-profiles-daemon").unwrap(),
            "power-profiles-daemon.service"
        );
    }

    #[test]
    fn set_cpufreq_epp_validates_choices_and_updates_all_policies() {
        let dir = tempfile::tempdir().unwrap();
        let cpufreq = dir.path().join("cpufreq");
        let pol0 = cpufreq.join("policy0");
        let pol1 = cpufreq.join("policy1");
        fs::create_dir_all(&pol0).unwrap();
        fs::create_dir_all(&pol1).unwrap();
        for pol in [&pol0, &pol1] {
            fs::write(
                pol.join("energy_performance_available_preferences"),
                "default performance balance_performance balance_power power\n",
            )
            .unwrap();
            fs::write(pol.join("energy_performance_preference"), "power\n").unwrap();
        }

        assert!(set_cpufreq_epp_at("bogus", &cpufreq, false).is_err());

        let preview = set_cpufreq_epp_at("balance_performance", &cpufreq, true).unwrap();
        assert!(preview.dry_run);
        assert_eq!(preview.steps.len(), 2);
        assert_eq!(
            fs::read_to_string(pol0.join("energy_performance_preference"))
                .unwrap()
                .trim(),
            "power"
        );

        let applied = set_cpufreq_epp_at("balance_performance", &cpufreq, false).unwrap();
        assert!(applied.changed);
        assert_eq!(
            fs::read_to_string(pol0.join("energy_performance_preference"))
                .unwrap()
                .trim(),
            "balance_performance"
        );
        assert_eq!(
            fs::read_to_string(pol1.join("energy_performance_preference"))
                .unwrap()
                .trim(),
            "balance_performance"
        );
    }

    #[test]
    fn set_cpu_smt_toggles_and_respects_forceoff() {
        let dir = tempfile::tempdir().unwrap();
        let smt = dir.path().join("control");
        fs::write(&smt, "on\n").unwrap();

        let dry = set_cpu_smt_at(false, &smt, true).unwrap();
        assert!(dry.dry_run);
        assert_eq!(fs::read_to_string(&smt).unwrap().trim(), "on");

        let off = set_cpu_smt_at(false, &smt, false).unwrap();
        assert!(off.changed);
        assert_eq!(fs::read_to_string(&smt).unwrap().trim(), "off");

        fs::write(&smt, "forceoff\n").unwrap();
        assert!(set_cpu_smt_at(true, &smt, false).is_err());
    }

    #[test]
    fn set_cpufreq_epp_explains_performance_governor_lock() {
        let dir = tempfile::tempdir().unwrap();
        let cpufreq = dir.path().join("cpufreq");
        let pol0 = cpufreq.join("policy0");
        fs::create_dir_all(&pol0).unwrap();
        fs::write(pol0.join("scaling_governor"), "performance\n").unwrap();
        fs::write(
            pol0.join("energy_performance_available_preferences"),
            "performance\n",
        )
        .unwrap();
        fs::write(pol0.join("energy_performance_preference"), "performance\n").unwrap();

        let err = set_cpufreq_epp_at("balance_performance", &cpufreq, false).unwrap_err();
        assert!(err
            .to_string()
            .contains("scaling_governor is 'performance'"));
        assert!(set_cpufreq_epp_at("performance", &cpufreq, true).is_ok());
    }
}
