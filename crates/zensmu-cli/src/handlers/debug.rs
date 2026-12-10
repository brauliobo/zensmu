//! Low-level hardware bring-up and SMU / SMN / DRM `gpu_metrics` debug handlers.

use super::CliOutcome;
use crate::commands::{Cli, DebugAction};
use crate::output::print_json;
use std::io::{self, IsTerminal, Write};
use std::path::Path;
use zensmu_core::debug::{
    collect_system_debug_probe, execute_debug_smn_dump, execute_debug_smn_read, execute_debug_smu,
    is_readonly_debug_opcode, parse_u32_auto, scan_drm_gpu_metrics, CpufreqSummary,
    DrmPowerControlsSummary, GpuMetricsSnapshot, SmnDumpResult, SmnReadResult, SmuRawCallResult,
    SystemDebugProbe,
};
use zensmu_core::error::{Error, Result};
use zensmu_core::hw::identity::driver_has_false_ok_bug;
use zensmu_core::hw::profiles::capabilities_for;
use zensmu_core::transport::SmuTransport;
use zensmu_core::types::{Codename, Mailbox, SmuArgs};

pub(super) fn cmd_debug(
    cli: &Cli,
    transport: &dyn SmuTransport,
    action: Option<&DebugAction>,
) -> Result<CliOutcome> {
    match action.unwrap_or(&DebugAction::Probe {
        raw_gpu_metrics: false,
    }) {
        DebugAction::Probe { raw_gpu_metrics } => {
            let probe = collect_system_debug_probe(transport, *raw_gpu_metrics);
            if cli.json {
                print_json(&probe);
            } else {
                print_debug_probe(&probe);
            }
            Ok(CliOutcome::Success)
        }
        DebugAction::GpuMetrics { raw } => {
            let metrics = scan_drm_gpu_metrics(Path::new("/sys/class/drm"), *raw);
            if cli.json {
                print_json(&metrics);
            } else {
                print_gpu_metrics(&metrics);
            }
            if metrics.is_empty() {
                Ok(CliOutcome::ExitWithCode(1))
            } else {
                Ok(CliOutcome::Success)
            }
        }
        DebugAction::Smn { addr } => {
            let parsed_addr = parse_u32_auto(addr)?;
            if cli.dry_run {
                let preview = serde_json::json!({
                    "dry_run": true,
                    "operation": "smn_read",
                    "addr": format!("0x{parsed_addr:08X}"),
                });
                if cli.json {
                    print_json(&preview);
                } else {
                    println!("[dry-run] Read-only SMN read at 0x{parsed_addr:08X}");
                }
                return Ok(CliOutcome::Success);
            }
            let res = execute_debug_smn_read(transport, parsed_addr)?;
            if cli.json {
                print_json(&res);
            } else {
                print_smn_read(&res);
            }
            Ok(CliOutcome::Success)
        }
        DebugAction::SmnDump { addr, count } => {
            let start_addr = parse_u32_auto(addr)?;
            if cli.dry_run {
                let preview = serde_json::json!({
                    "dry_run": true,
                    "operation": "smn_dump",
                    "start_addr": format!("0x{start_addr:08X}"),
                    "count": count,
                });
                if cli.json {
                    print_json(&preview);
                } else {
                    println!(
                        "[dry-run] Read-only SMN dump at 0x{start_addr:08X} ({count} dword(s))"
                    );
                }
                return Ok(CliOutcome::Success);
            }
            let res = execute_debug_smn_dump(transport, start_addr, *count)?;
            if cli.json {
                print_json(&res);
            } else {
                print_smn_dump(&res);
            }
            Ok(CliOutcome::Success)
        }
        DebugAction::Smu { mailbox, op, args } => {
            let mb: Mailbox = (*mailbox).into();
            let opcode = parse_u32_auto(op)?;
            let parsed_args = parse_smu_args(args)?;

            if cli.dry_run {
                let preview = serde_json::json!({
                    "dry_run": true,
                    "operation": "smu_send",
                    "mailbox": mb,
                    "opcode": format!("0x{opcode:02X}"),
                    "args": parsed_args.map(|a| format!("0x{a:08X}")),
                    "readonly_allowlisted": is_readonly_debug_opcode(opcode),
                });
                if cli.json {
                    print_json(&preview);
                } else {
                    println!(
                        "[dry-run] {} op=0x{:02X} args=[{}]",
                        mb.as_str(),
                        opcode,
                        format_args_hex(&parsed_args)
                    );
                }
                return Ok(CliOutcome::Success);
            }

            if !is_readonly_debug_opcode(opcode)
                && !cli.yes
                && !confirm_raw_smu_opcode(mb, opcode, &parsed_args)?
            {
                eprintln!("Aborted.");
                return Ok(CliOutcome::ExitWithCode(1));
            }

            // On legacy ryzen_smu 0.1.7, cross-verify hardware RSP via SMN if codename is known.
            let verify_rsp = transport.read_info().ok().and_then(|drv| {
                if !driver_has_false_ok_bug(&drv.drv_version) {
                    return None;
                }
                let cn = Codename::from_driver_id(drv.codename_id)?;
                capabilities_for(cn)?.rsp_addr(mb)
            });

            let res = execute_debug_smu(transport, mb, opcode, parsed_args, verify_rsp)?;
            if cli.json {
                print_json(&res);
            } else {
                print_smu_raw_call(&res);
            }
            if res.effective_status.is_ok() {
                Ok(CliOutcome::Success)
            } else {
                Ok(CliOutcome::ExitWithCode(1))
            }
        }
    }
}

fn parse_smu_args(raw: &[String]) -> Result<SmuArgs> {
    if raw.len() > 6 {
        return Err(Error::InvalidInput(format!(
            "SMU mailbox accepts at most 6 arguments, got {}",
            raw.len()
        )));
    }
    let mut out = [0u32; 6];
    for (idx, item) in raw.iter().enumerate() {
        out[idx] = parse_u32_auto(item)?;
    }
    Ok(out)
}

fn confirm_raw_smu_opcode(mb: Mailbox, opcode: u32, args: &SmuArgs) -> Result<bool> {
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Err(Error::InvalidInput(format!(
            "raw SMU opcode 0x{opcode:02X} on {} is not in the universal read-only set (0x01/0x02); re-run with --yes after verifying the opcode for your firmware",
            mb.as_str()
        )));
    }
    eprintln!(
        "WARNING: Sending raw {} opcode 0x{:02X} args=[{}].",
        mb.as_str(),
        opcode,
        format_args_hex(args)
    );
    eprintln!("Unknown or wrong SMU opcodes can alter hardware state or crash the system.");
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

fn format_args_hex(args: &SmuArgs) -> String {
    args.iter()
        .map(|a| format!("0x{a:08X}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn print_debug_probe(probe: &SystemDebugProbe) {
    println!(
        "zensmu {} — Hardware & SMU Debug Probe",
        probe.zensmu_version
    );
    println!("=========================================");
    match &probe.cpuid {
        Some(c) => {
            let pkg = probe
                .cpuid_pkg_type
                .map(|p| format!(" pkg_type=0x{p:X}"))
                .unwrap_or_default();
            println!(
                "CPUID            : {} (family 0x{:X}, model 0x{:X}, stepping 0x{:X}{pkg})",
                c.brand, c.family, c.model, c.stepping
            );
        }
        None => println!("CPUID            : unavailable"),
    }
    match &probe.root_complex {
        Some(pci) => {
            let sub = match (&pci.subsystem_vendor, &pci.subsystem_device) {
                (Some(sv), Some(sd)) => format!(
                    " subsys {}:{}",
                    sv.trim_start_matches("0x"),
                    sd.trim_start_matches("0x")
                ),
                _ => String::new(),
            };
            let drv = pci
                .driver
                .as_deref()
                .map(|d| format!(" driver={d}"))
                .unwrap_or_else(|| " driver=none".to_string());
            println!(
                "Root Complex PCI : {} [{}]{sub}{drv}",
                pci.slot,
                pci.vendor_device_id()
            );
        }
        None => println!("Root Complex PCI : unavailable"),
    }
    if probe.loaded_modules.is_empty() {
        println!("Kernel Modules   : none matching AMD SMU/DRM set");
    } else {
        let names = probe
            .loaded_modules
            .iter()
            .map(|m| m.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        println!("Kernel Modules   : {names}");
    }

    println!();
    match &probe.driver {
        Some(drv) => {
            let cn = probe
                .codename
                .map(Codename::display_name)
                .unwrap_or("Unrecognized");
            println!(
                "ryzen_smu Driver : v{} (SMU {}, codename={} [id={}], caps={})",
                drv.drv_version,
                drv.smu_version,
                cn,
                drv.codename_id,
                if probe.capabilities_supported {
                    "supported"
                } else {
                    "unsupported"
                }
            );
            println!(
                "Mailboxes        : RSMU={}, MP1 IF={} ({}), PM table={}",
                if drv.has_rsmu { "yes" } else { "no" },
                drv.mp1_if_version,
                if drv.mp1_if_version < 5 {
                    "active"
                } else {
                    "disabled"
                },
                if drv.has_pm_table { "yes" } else { "no" }
            );
        }
        None => {
            println!(
                "ryzen_smu Driver : unavailable ({})",
                probe.driver_error.as_deref().unwrap_or("not loaded")
            );
        }
    }

    if let Some(ref p) = probe.rsmu_test_message {
        println!("RSMU Test (0x01) : {}", p.detail);
    }
    if let Some(ref p) = probe.rsmu_smu_version {
        println!("RSMU Ver  (0x02) : {}", p.detail);
    }
    if let Some(ref p) = probe.mp1_test_message {
        println!("MP1  Test (0x01) : {}", p.detail);
    }
    if let Some(ref p) = probe.mp1_smu_version {
        println!("MP1  Ver  (0x02) : {}", p.detail);
    }
    if let Some(ref cs) = probe.cyan_skillfish_rsmu {
        let mut parts = Vec::new();
        if let Some(mv) = cs.cpu_voltage_mv {
            parts.push(format!("CPU={mv} mV (0x36)"));
        }
        if let Some(mv) = cs.gpu_voltage_mv {
            parts.push(format!("GPU={mv} mV (0x37)"));
        }
        if let Some(c) = cs.cpu_temp_max_c {
            parts.push(format!("TctlMax={c}°C (0x40)"));
        }
        if !parts.is_empty() {
            println!("RSMU Q3 Status   : {}", parts.join("  "));
        }
    }

    if let Some(ref cf) = probe.cpufreq {
        println!();
        print_cpufreq_summary(cf);
    }

    if !probe.drm_controls.is_empty() {
        println!();
        for ctrl in &probe.drm_controls {
            print_drm_controls(ctrl);
        }
    }

    if let Some(ref acpi) = probe.acpi_conflicts {
        println!();
        print_acpi_conflicts_summary(acpi);
    }

    println!();
    print_gpu_metrics(&probe.gpu_metrics);
}

fn print_acpi_conflicts_summary(acpi: &zensmu_core::debug::PlatformThermalConflictReport) {
    println!("ACPI & Platform Thermal Handlers");
    if acpi.acpi_tables_accessible {
        println!(
            "  AML Tables     : {} scanned{}",
            acpi.acpi_tables_scanned,
            acpi.ec_gpe
                .map(|g| format!(", EC0 GPE=0x{g:02X}"))
                .unwrap_or_default()
        );
    } else {
        println!(
            "  AML Tables     : {}",
            acpi.acpi_scan_note
                .as_deref()
                .unwrap_or("unreadable (requires root)")
        );
    }
    if let Some(ref pp) = acpi.platform_profile {
        println!(
            "  Platform Prof  : {pp} ({})",
            acpi.platform_profile_choices.join(", ")
        );
    }
    if let Some(ref cf) = acpi.cpufreq {
        let mut extra = Vec::new();
        if let Some(b) = cf.bios_limit_khz {
            extra.push(format!("bios_limit={} MHz", b / 1000));
        }
        if let Some(ig) = cf.ignore_ppc {
            extra.push(format!("ignore_ppc={}", if ig { 1 } else { 0 }));
        }
        if !extra.is_empty() {
            println!("  ACPI _PPC      : {}", extra.join(", "));
        }
    }
    for m in &acpi.aml_methods {
        println!(
            "  AML Handler    : {}.{} [{}]: {}",
            m.table, m.name, m.kind, m.detail
        );
    }
    for tt in &acpi.thermal_tables {
        println!(
            "  Thermal Table  : {}.{} ({} entries): {}",
            tt.table,
            tt.prefix,
            tt.entry_count,
            zensmu_core::debug::format_thermal_table_ranges(tt)
        );
    }
    for d in &acpi.competing_drivers {
        println!(
            "  Platform Drv   : {} [risk={}, bound={}]",
            d.module_name,
            d.risk_level,
            if d.bound_devices.is_empty() {
                "none".to_string()
            } else {
                d.bound_devices.join(", ")
            }
        );
    }
    for d in &acpi.active_daemons {
        println!("  Power Daemon   : {} ({})", d.service, d.state);
    }
    for g in acpi.active_gpes.iter().take(5) {
        println!(
            "  Active GPE     : {} ({} events{})",
            g.name,
            g.count,
            if g.is_ec_gpe { ", EC0" } else { "" }
        );
    }
}

fn print_cpufreq_summary(cf: &CpufreqSummary) {
    println!("CPU Frequency / ACPI Controls");
    println!(
        "  Driver / Gov   : {} / {}",
        cf.driver.as_deref().unwrap_or("n/a"),
        cf.governor.as_deref().unwrap_or("n/a")
    );
    if cf.cpuinfo_min_khz.is_some() || cf.cpuinfo_max_khz.is_some() {
        println!(
            "  Hardware Range : {} .. {} MHz (scaling: {} .. {} MHz)",
            cf.cpuinfo_min_khz
                .map(|k| format!("{}", k / 1000))
                .unwrap_or_else(|| "n/a".into()),
            cf.cpuinfo_max_khz
                .map(|k| format!("{}", k / 1000))
                .unwrap_or_else(|| "n/a".into()),
            cf.scaling_min_khz
                .map(|k| format!("{}", k / 1000))
                .unwrap_or_else(|| "n/a".into()),
            cf.scaling_max_khz
                .map(|k| format!("{}", k / 1000))
                .unwrap_or_else(|| "n/a".into()),
        );
    }
    if let Some(boost) = cf.boost {
        println!(
            "  Boost          : {}",
            if boost { "enabled" } else { "disabled" }
        );
    }
    if let Some(ref epp) = cf.energy_performance_preference {
        println!("  EPP            : {epp}");
    }
    if !cf.available_frequencies_khz.is_empty() {
        let freqs = cf
            .available_frequencies_khz
            .iter()
            .map(|k| format!("{} MHz", k / 1000))
            .collect::<Vec<_>>()
            .join(", ");
        println!("  P-States       : {freqs}");
    }
}

fn print_drm_controls(ctrl: &DrmPowerControlsSummary) {
    println!("DRM Power / Clock Controls ({})", ctrl.card);
    if let Some(ref lvl) = ctrl.performance_level {
        println!("  DPM Level      : {lvl}");
    }
    let mut caps = Vec::new();
    if let Some(w) = ctrl.power_cap_w {
        caps.push(format!("cap={w:.1}W"));
    }
    if let Some(w) = ctrl.power_cap_default_w {
        caps.push(format!("default={w:.1}W"));
    }
    if let (Some(lo), Some(hi)) = (ctrl.power_cap_min_w, ctrl.power_cap_max_w) {
        caps.push(format!("range={lo:.1}..{hi:.1}W"));
    } else if let Some(hi) = ctrl.power_cap_max_w {
        caps.push(format!("max={hi:.1}W"));
    }
    if caps.is_empty() {
        println!("  hwmon PowerCap : not exposed");
    } else {
        println!("  hwmon PowerCap : {}", caps.join("  "));
    }
    for (label, lines) in [
        ("pp_dpm_sclk", &ctrl.pp_dpm_sclk),
        ("pp_dpm_mclk", &ctrl.pp_dpm_mclk),
        ("pp_dpm_fclk", &ctrl.pp_dpm_fclk),
        ("pp_dpm_socclk", &ctrl.pp_dpm_socclk),
    ] {
        if !lines.is_empty() {
            println!("  {label:<14} : {}", lines.join(" | "));
        }
    }
    if !ctrl.pp_od_clk_voltage.is_empty() {
        println!("  pp_od_clk_volt :");
        for line in &ctrl.pp_od_clk_voltage {
            println!("    {line}");
        }
    }
}

fn print_gpu_metrics(metrics: &[GpuMetricsSnapshot]) {
    if metrics.is_empty() {
        println!("DRM gpu_metrics  : none found under /sys/class/drm/card*/device/gpu_metrics");
        return;
    }
    for snap in metrics {
        println!("DRM gpu_metrics  : {} ({})", snap.summary_line(), snap.path);
        if let Some(ref v2) = snap.v2 {
            let mut temps = Vec::new();
            if let Some(t) = v2.temperature_gfx_c {
                temps.push(format!("GFX={t:.2}°C"));
            }
            if let Some(t) = v2.temperature_soc_c {
                temps.push(format!("SoC={t:.2}°C"));
            }
            for (idx, t) in v2.temperature_l3_c.iter().enumerate() {
                if let Some(v) = t {
                    temps.push(format!("L3[{idx}]={v:.2}°C"));
                }
            }
            if !temps.is_empty() {
                println!("  Temps          : {}", temps.join("  "));
            }
            let core_temps: Vec<String> = v2
                .temperature_core_c
                .iter()
                .enumerate()
                .filter_map(|(i, t)| t.map(|v| format!("C{i}={v:.1}°C")))
                .collect();
            if !core_temps.is_empty() {
                println!("  Core Temps     : {}", core_temps.join("  "));
            }

            let mut power = Vec::new();
            if let Some(mw) = v2.average_socket_power_mw {
                power.push(format!("Socket={:.2}W ({mw} mW)", mw as f32 / 1000.0));
            }
            if let Some(mw) = v2.average_cpu_power_mw {
                power.push(format!("CPU={:.2}W ({mw} mW)", mw as f32 / 1000.0));
            }
            if let Some(mw) = v2.average_soc_power_mw {
                power.push(format!("SoC={:.2}W ({mw} mW)", mw as f32 / 1000.0));
            }
            if let Some(mw) = v2.average_gfx_power_mw {
                power.push(format!("GFX={:.2}W ({mw} mW)", mw as f32 / 1000.0));
            }
            if !power.is_empty() {
                println!("  Power          : {}", power.join("  "));
            }

            let mut clocks = Vec::new();
            if let Some(c) = v2.current_gfxclk_mhz {
                clocks.push(format!("GFX={c} MHz"));
            }
            if let Some(c) = v2.current_socclk_mhz {
                clocks.push(format!("SoC={c} MHz"));
            }
            if let Some(c) = v2.current_fclk_mhz {
                clocks.push(format!("FCLK={c} MHz"));
            }
            if let Some(c) = v2.current_uclk_mhz {
                clocks.push(format!("UCLK={c} MHz"));
            }
            if !clocks.is_empty() {
                println!("  Clocks         : {}", clocks.join("  "));
            }
            let core_clks: Vec<String> = v2
                .current_coreclk_mhz
                .iter()
                .enumerate()
                .filter_map(|(i, c)| c.map(|v| format!("C{i}={v} MHz")))
                .collect();
            if !core_clks.is_empty() {
                println!("  Core Clocks    : {}", core_clks.join("  "));
            }
            if let Some(ts) = v2.throttle_status {
                println!("  Throttle Flags : 0x{ts:08X}");
            }
        }
        if let Some(ref hex) = snap.raw_hex {
            println!("  Raw Hex:");
            for line in hex.lines() {
                println!("    {line}");
            }
        }
    }
}

fn print_smn_read(res: &SmnReadResult) {
    println!(
        "SMN 0x{:08X} = 0x{:08X} ({})",
        res.addr, res.value, res.value
    );
}

fn print_smn_dump(res: &SmnDumpResult) {
    println!(
        "SMN Dump 0x{:08X} ({} dword(s), read-only):",
        res.start_addr, res.count
    );
    for entry in &res.entries {
        println!(
            "  0x{:08X} : 0x{:08X} ({})",
            entry.addr, entry.value, entry.value
        );
    }
}

fn format_smu_status(status: zensmu_core::error::SmuStatus) -> String {
    if status.is_ok() {
        format!("{} (0x{:02X})", status.label(), status.raw_code())
    } else {
        status.label().to_string()
    }
}

fn print_smu_raw_call(res: &SmuRawCallResult) {
    println!(
        "Mailbox : {}  Opcode : 0x{:02X} ({})",
        res.mailbox.as_str(),
        res.opcode,
        res.opcode
    );
    println!("In Args : [{}]", format_args_hex(&res.input_args));
    println!("Driver  : {}", format_smu_status(res.driver_status));
    if let Some(hw) = res.hw_status {
        println!("HW RSP  : {}", format_smu_status(hw));
    }
    println!("Status  : {}", format_smu_status(res.effective_status));
    for (idx, val) in res.output_args.iter().enumerate() {
        println!("arg{idx}    : 0x{val:08X} ({val})");
    }
}
