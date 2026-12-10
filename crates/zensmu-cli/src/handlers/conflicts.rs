//! ACPI thermal conflict inspection and remediation handlers (`zensmu conflicts`).

use super::persist::{emit_persist_action, run_enforce_cmd};
use super::{persist_paths, probe_hw, CliOutcome};
use crate::commands::{Cli, ConflictsAction, ConflictsCommand, EnforceAction};
use crate::output::print_json;
use std::io::{self, IsTerminal, Write};
use zensmu_core::debug::{
    collect_platform_thermal_report, format_thermal_table_ranges, ConflictSeverity,
    PlatformThermalConflictReport,
};
use zensmu_core::error::{Error, Result};
use zensmu_core::safety::conflicts::{
    bind_platform_driver, control_power_daemon, set_acpi_platform_profile, set_cpu_smt,
    set_cpufreq_boost, set_cpufreq_epp, set_cpufreq_governor, set_cpufreq_max_freq_mhz,
    set_gpe_state, set_ppd_profile, unbind_platform_driver, unlock_cpufreq_caps,
    ConflictActionOutput,
};
use zensmu_core::safety::persist;
use zensmu_core::transport::SmuTransport;
use zensmu_core::types::Codename;

pub(super) fn cmd_conflicts(
    cli: &Cli,
    transport: &dyn SmuTransport,
    cmd: &ConflictsCommand,
) -> Result<CliOutcome> {
    match cmd.action.as_ref().unwrap_or(&ConflictsAction::Status) {
        ConflictsAction::Status => {
            let report = collect_platform_thermal_report();
            let paths = persist_paths(cli);
            let persist_status = persist::read_persist_status(&paths, None, None);
            if cli.json {
                let payload = serde_json::json!({
                    "conflicts": report,
                    "enforce_service": {
                        "name": persist_status.enforce_service_name,
                        "installed": persist_status.enforce_service_installed,
                        "enabled": persist_status.enforce_service_enabled,
                        "active": persist_status.enforce_service_active,
                        "state": persist_status.enforce_service_state,
                    }
                });
                print_json(&payload);
            } else {
                print_conflicts_report(&report, &persist_status);
            }
            Ok(CliOutcome::Success)
        }
        ConflictsAction::Enforce { action } => match action {
            EnforceAction::Enable => {
                let paths = persist_paths(cli);
                let hw = probe_hw(cli, transport)?;
                if cli.dry_run {
                    persist::validate_active_profile_for_enable(
                        &paths,
                        hw.codename,
                        hw.topology.physical_cores,
                        true,
                    )?;
                    let status = persist::read_persist_status(
                        &paths,
                        Some(hw.codename),
                        Some(hw.topology.physical_cores),
                    );
                    emit_persist_action(
                        cli,
                        &paths,
                        "conflicts enforce enable",
                        true,
                        status,
                        format!(
                            "would ensure {} and enable --now {}",
                            paths.modules_load.display(),
                            paths.enforce_service_name
                        ),
                    );
                    return Ok(CliOutcome::Success);
                }
                persist::set_enforce_service_enabled(
                    &paths,
                    true,
                    hw.codename,
                    hw.topology.physical_cores,
                    true,
                )?;
                let status = persist::read_persist_status(
                    &paths,
                    Some(hw.codename),
                    Some(hw.topology.physical_cores),
                );
                emit_persist_action(
                    cli,
                    &paths,
                    "conflicts enforce enable",
                    false,
                    status,
                    format!("enabled and started {}", paths.enforce_service_name),
                );
                Ok(CliOutcome::Success)
            }
            EnforceAction::Disable => {
                let paths = persist_paths(cli);
                let hw_opt = probe_hw(cli, transport).ok();
                let (cn, cores) = hw_opt
                    .as_ref()
                    .map(|h| (Some(h.codename), Some(h.topology.physical_cores)))
                    .unwrap_or((None, None));
                if cli.dry_run {
                    let status = persist::read_persist_status(&paths, cn, cores);
                    emit_persist_action(
                        cli,
                        &paths,
                        "conflicts enforce disable",
                        true,
                        status,
                        format!("would disable --now {}", paths.enforce_service_name),
                    );
                    return Ok(CliOutcome::Success);
                }
                persist::set_enforce_service_enabled(
                    &paths,
                    false,
                    cn.unwrap_or(Codename::GraniteRidge),
                    cores.unwrap_or(0),
                    cli.allow_extreme,
                )?;
                let status = persist::read_persist_status(&paths, cn, cores);
                emit_persist_action(
                    cli,
                    &paths,
                    "conflicts enforce disable",
                    false,
                    status,
                    format!("disabled and stopped {}", paths.enforce_service_name),
                );
                Ok(CliOutcome::Success)
            }
            EnforceAction::Run {
                profile,
                interval,
                once,
            } => run_enforce_cmd(cli, transport, profile.as_deref(), interval, *once),
        },
        ConflictsAction::Unbind { driver } => {
            let preview = unbind_platform_driver(driver, true)?;
            if cli.dry_run {
                emit_conflict_action(cli, &preview);
                return Ok(CliOutcome::Success);
            }
            if !confirm_conflict_action(cli, &preview)? {
                return Ok(CliOutcome::ExitWithCode(1));
            }
            let out = unbind_platform_driver(driver, false)?;
            emit_conflict_action(cli, &out);
            Ok(CliOutcome::Success)
        }
        ConflictsAction::Bind { driver } => {
            let preview = bind_platform_driver(driver, true)?;
            if cli.dry_run {
                emit_conflict_action(cli, &preview);
                return Ok(CliOutcome::Success);
            }
            if !confirm_conflict_action(cli, &preview)? {
                return Ok(CliOutcome::ExitWithCode(1));
            }
            let out = bind_platform_driver(driver, false)?;
            emit_conflict_action(cli, &out);
            Ok(CliOutcome::Success)
        }
        ConflictsAction::UnlockClocks => {
            let preview = unlock_cpufreq_caps(true)?;
            if cli.dry_run {
                emit_conflict_action(cli, &preview);
                return Ok(CliOutcome::Success);
            }
            if !confirm_conflict_action(cli, &preview)? {
                return Ok(CliOutcome::ExitWithCode(1));
            }
            let out = unlock_cpufreq_caps(false)?;
            emit_conflict_action(cli, &out);
            Ok(CliOutcome::Success)
        }
        ConflictsAction::Epp { preference } => {
            let preview = set_cpufreq_epp(preference, true)?;
            if cli.dry_run {
                emit_conflict_action(cli, &preview);
                return Ok(CliOutcome::Success);
            }
            if !confirm_conflict_action(cli, &preview)? {
                return Ok(CliOutcome::ExitWithCode(1));
            }
            let out = set_cpufreq_epp(preference, false)?;
            emit_conflict_action(cli, &out);
            Ok(CliOutcome::Success)
        }
        ConflictsAction::Boost { state } => {
            let enable = match state.trim().to_ascii_lowercase().as_str() {
                "on" | "1" | "true" | "enable" | "enabled" => true,
                "off" | "0" | "false" | "disable" | "disabled" => false,
                other => {
                    return Err(Error::InvalidInput(format!(
                        "invalid boost state '{other}' (expected on/off or 1/0)"
                    )));
                }
            };
            let preview = set_cpufreq_boost(enable, true)?;
            if cli.dry_run {
                emit_conflict_action(cli, &preview);
                return Ok(CliOutcome::Success);
            }
            if !confirm_conflict_action(cli, &preview)? {
                return Ok(CliOutcome::ExitWithCode(1));
            }
            let out = set_cpufreq_boost(enable, false)?;
            emit_conflict_action(cli, &out);
            Ok(CliOutcome::Success)
        }
        ConflictsAction::Governor { governor } => {
            let preview = set_cpufreq_governor(governor, true)?;
            if cli.dry_run {
                emit_conflict_action(cli, &preview);
                return Ok(CliOutcome::Success);
            }
            if !confirm_conflict_action(cli, &preview)? {
                return Ok(CliOutcome::ExitWithCode(1));
            }
            let out = set_cpufreq_governor(governor, false)?;
            emit_conflict_action(cli, &out);
            Ok(CliOutcome::Success)
        }
        ConflictsAction::MaxFreq { max_mhz } => {
            let preview = set_cpufreq_max_freq_mhz(*max_mhz, true)?;
            if cli.dry_run {
                emit_conflict_action(cli, &preview);
                return Ok(CliOutcome::Success);
            }
            if !confirm_conflict_action(cli, &preview)? {
                return Ok(CliOutcome::ExitWithCode(1));
            }
            let out = set_cpufreq_max_freq_mhz(*max_mhz, false)?;
            emit_conflict_action(cli, &out);
            Ok(CliOutcome::Success)
        }
        ConflictsAction::PowerProfile { profile } => {
            let preview = set_ppd_profile(profile, true)?;
            if cli.dry_run {
                emit_conflict_action(cli, &preview);
                return Ok(CliOutcome::Success);
            }
            if !confirm_conflict_action(cli, &preview)? {
                return Ok(CliOutcome::ExitWithCode(1));
            }
            let out = set_ppd_profile(profile, false)?;
            emit_conflict_action(cli, &out);
            Ok(CliOutcome::Success)
        }
        ConflictsAction::Smt { state } => {
            let enable = match state.trim().to_ascii_lowercase().as_str() {
                "on" | "1" | "true" | "enable" | "enabled" => true,
                "off" | "0" | "false" | "disable" | "disabled" => false,
                other => {
                    return Err(Error::InvalidInput(format!(
                        "invalid SMT state '{other}' (expected on/off or 1/0)"
                    )));
                }
            };
            let preview = set_cpu_smt(enable, true)?;
            if cli.dry_run {
                emit_conflict_action(cli, &preview);
                return Ok(CliOutcome::Success);
            }
            if !confirm_conflict_action(cli, &preview)? {
                return Ok(CliOutcome::ExitWithCode(1));
            }
            let out = set_cpu_smt(enable, false)?;
            emit_conflict_action(cli, &out);
            Ok(CliOutcome::Success)
        }
        ConflictsAction::StopDaemon { service } => {
            let preview = control_power_daemon(service, true, true)?;
            if cli.dry_run {
                emit_conflict_action(cli, &preview);
                return Ok(CliOutcome::Success);
            }
            if !confirm_conflict_action(cli, &preview)? {
                return Ok(CliOutcome::ExitWithCode(1));
            }
            let out = control_power_daemon(service, true, false)?;
            emit_conflict_action(cli, &out);
            Ok(CliOutcome::Success)
        }
        ConflictsAction::StartDaemon { service } => {
            let preview = control_power_daemon(service, false, true)?;
            if cli.dry_run {
                emit_conflict_action(cli, &preview);
                return Ok(CliOutcome::Success);
            }
            if !confirm_conflict_action(cli, &preview)? {
                return Ok(CliOutcome::ExitWithCode(1));
            }
            let out = control_power_daemon(service, false, false)?;
            emit_conflict_action(cli, &out);
            Ok(CliOutcome::Success)
        }
        ConflictsAction::PlatformProfile { choice } => {
            let preview = set_acpi_platform_profile(choice, true)?;
            if cli.dry_run {
                emit_conflict_action(cli, &preview);
                return Ok(CliOutcome::Success);
            }
            if !confirm_conflict_action(cli, &preview)? {
                return Ok(CliOutcome::ExitWithCode(1));
            }
            let out = set_acpi_platform_profile(choice, false)?;
            emit_conflict_action(cli, &out);
            Ok(CliOutcome::Success)
        }
        ConflictsAction::DisableGpe { gpe, force_ec } => {
            let preview = set_gpe_state(gpe, false, *force_ec, true)?;
            if cli.dry_run {
                emit_conflict_action(cli, &preview);
                return Ok(CliOutcome::Success);
            }
            if !confirm_conflict_action(cli, &preview)? {
                return Ok(CliOutcome::ExitWithCode(1));
            }
            let out = set_gpe_state(gpe, false, *force_ec, false)?;
            emit_conflict_action(cli, &out);
            Ok(CliOutcome::Success)
        }
        ConflictsAction::EnableGpe { gpe } => {
            let preview = set_gpe_state(gpe, true, false, true)?;
            if cli.dry_run {
                emit_conflict_action(cli, &preview);
                return Ok(CliOutcome::Success);
            }
            if !confirm_conflict_action(cli, &preview)? {
                return Ok(CliOutcome::ExitWithCode(1));
            }
            let out = set_gpe_state(gpe, true, false, false)?;
            emit_conflict_action(cli, &out);
            Ok(CliOutcome::Success)
        }
    }
}

fn confirm_conflict_action(cli: &Cli, preview: &ConflictActionOutput) -> Result<bool> {
    if cli.yes || !preview.changed && preview.steps.is_empty() {
        return Ok(true);
    }
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Err(Error::InvalidInput(format!(
            "conflict action '{}' requires interactive confirmation or --yes",
            preview.action
        )));
    }
    eprintln!("Planned {} on '{}':", preview.action, preview.target);
    for step in &preview.steps {
        eprintln!("  - {step}");
    }
    if let Some(ref w) = preview.warning {
        eprintln!("WARNING: {w}");
    }
    eprint!("Proceed? [y/N]: ");
    let _ = io::stderr().flush();
    let mut line = String::new();
    io::stdin()
        .read_line(&mut line)
        .map_err(|source| Error::Io {
            path: "stdin".into(),
            source,
        })?;
    let ans = line.trim().to_ascii_lowercase();
    Ok(matches!(ans.as_str(), "y" | "yes"))
}

fn emit_conflict_action(cli: &Cli, out: &ConflictActionOutput) {
    if cli.json {
        print_json(out);
    } else if out.dry_run || !cli.quiet {
        let tag = if out.dry_run { "[DRY-RUN]" } else { "[OK]" };
        println!("{tag} {} ({})", out.action, out.target);
        for step in &out.steps {
            println!("  - {step}");
        }
        if let Some(ref w) = out.warning {
            println!("Warning: {w}");
        }
    }
}

pub(super) fn print_conflicts_report(
    report: &PlatformThermalConflictReport,
    persist_status: &persist::PersistStatus,
) {
    println!("ACPI & Platform Thermal Conflict Report");
    println!("=======================================");
    if report.acpi_tables_accessible {
        let gpe_str = report
            .ec_gpe
            .map(|g| format!(", EC GPE=0x{g:02X}"))
            .unwrap_or_default();
        println!(
            "ACPI AML Scan    : {} table(s) scanned{gpe_str}",
            report.acpi_tables_scanned
        );
    } else {
        println!(
            "ACPI AML Scan    : unavailable ({})",
            report
                .acpi_scan_note
                .as_deref()
                .unwrap_or("requires root (0400)")
        );
    }

    if let Some(ref pp) = report.platform_profile {
        println!(
            "Platform Profile : {pp} (choices: {})",
            if report.platform_profile_choices.is_empty() {
                "none".to_string()
            } else {
                report.platform_profile_choices.join(", ")
            }
        );
    } else {
        println!("Platform Profile : not exposed by kernel");
    }

    let enf_label = if !persist_status.enforce_service_installed {
        format!("not installed ({})", persist_status.enforce_service_name)
    } else if persist_status.enforce_service_active {
        format!(
            "ACTIVE ({}, {})",
            persist_status.enforce_service_state, persist_status.enforce_service_name
        )
    } else {
        format!(
            "{} ({})",
            persist_status.enforce_service_state, persist_status.enforce_service_name
        )
    };
    println!("Enforce Watchdog : {enf_label}");

    if let Some(ref cf) = report.cpufreq {
        let hw_mhz = cf.cpuinfo_max_khz.map(|k| k / 1000).unwrap_or(0);
        let sc_mhz = cf.scaling_max_khz.map(|k| k / 1000).unwrap_or(0);
        let bios_str = cf
            .bios_limit_khz
            .map(|b| format!(", bios_limit={} MHz", b / 1000))
            .unwrap_or_default();
        let boost_str = cf
            .boost
            .map(|b| format!(", boost={}", if b { "on (1)" } else { "off (0)" }))
            .unwrap_or_default();
        let ppc_str = cf
            .ignore_ppc
            .map(|v| format!(", ignore_ppc={}", if v { 1 } else { 0 }))
            .unwrap_or_default();
        println!(
            "CPU Frequency    : {} | gov={} | scaling_max={sc_mhz} MHz / hw_max={hw_mhz} MHz{boost_str}{bios_str}{ppc_str}",
            cf.driver.as_deref().unwrap_or("unknown"),
            cf.governor.as_deref().unwrap_or("unknown"),
        );
        if let Some(ref epp) = cf.epp {
            let avail = if cf.available_epp.is_empty() {
                String::new()
            } else {
                format!(" (choices: {})", cf.available_epp.join(", "))
            };
            println!("CPU EPP Profile  : {epp}{avail}");
        }
        if !cf.available_governors.is_empty() {
            println!("CPU Governors    : {}", cf.available_governors.join(", "));
        }
        if let Some(ref smt) = cf.smt_control {
            let act = cf
                .smt_active
                .map(|a| if a { " (active)" } else { " (inactive)" })
                .unwrap_or("");
            println!("CPU SMT Control  : {smt}{act}");
        }
    }

    if !report.aml_methods.is_empty() {
        println!();
        println!("Detected ACPI AML Handlers ({}):", report.aml_methods.len());
        for m in &report.aml_methods {
            println!("  - {}.{} [{}]: {}", m.table, m.name, m.kind, m.detail);
        }
    }

    if !report.thermal_tables.is_empty() {
        println!();
        println!("Firmware OEM Thermal Limit Tables:");
        for tt in &report.thermal_tables {
            println!(
                "  - {}.{} ({} entries): {}",
                tt.table,
                tt.prefix,
                tt.entry_count,
                format_thermal_table_ranges(tt)
            );
        }
    }

    if !report.competing_drivers.is_empty() {
        println!();
        println!("Loaded Thermal / OEM WMI Drivers:");
        for d in &report.competing_drivers {
            let bind_str = match (d.sysfs_driver.as_deref(), d.bound_devices.is_empty()) {
                (Some(s), false) => format!("sysfs={s}, bound=[{}]", d.bound_devices.join(", ")),
                (Some(s), true) => format!("sysfs={s}, unbound"),
                (None, _) => "no platform driver".to_string(),
            };
            println!(
                "  - {} [risk={}, {bind_str}]: {}",
                d.module_name, d.risk_level, d.note
            );
        }
    }

    if !report.active_daemons.is_empty() {
        println!();
        println!("Active Power Daemons:");
        for d in &report.active_daemons {
            let prof = d
                .active_profile
                .as_deref()
                .map(|p| format!(", profile={p}"))
                .unwrap_or_default();
            println!("  - {} ({}{prof})", d.service, d.state);
        }
    }

    if !report.active_gpes.is_empty() {
        println!();
        println!("Active ACPI Interrupts (GPEs):");
        for g in report.active_gpes.iter().take(8) {
            let ec_tag = if g.is_ec_gpe { " [EC0 shared]" } else { "" };
            println!(
                "  - {}{ec_tag}: {} event(s) (enabled={}, unmasked={})",
                g.name, g.count, g.enabled, g.unmasked
            );
        }
    }

    println!();
    if report.conflicts.is_empty() {
        println!("Conflicts: none detected.");
    } else {
        println!("Detected Conflicts & Recommended Actions:");
        for c in &report.conflicts {
            let tag = match c.severity {
                ConflictSeverity::Warning => "WARN",
                ConflictSeverity::Info => "INFO",
            };
            println!("  [{tag}] {}: {}", c.title, c.detail);
            if !c.affected_params.is_empty() {
                println!("         Affects: {}", c.affected_params.join(", "));
            }
            for cmd in &c.suggested_commands {
                println!("         Action : {cmd}");
            }
        }
    }
}
