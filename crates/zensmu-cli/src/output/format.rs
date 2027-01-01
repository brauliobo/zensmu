//! Pure string formatters for human-readable CLI output.

use super::types::{MutationOutput, PboGetOutput};
use std::sync::OnceLock;
use zensmu_core::bench::sweep::SweepReport;
use zensmu_core::bench::{BenchReport, CoreBenchStatus};
use zensmu_core::driver::{DriverStatus, BLOCKS_UNSIGNED_MODULES_SUFFIX};
use zensmu_core::ops::pm_table::TelemetrySnapshot;
use zensmu_core::report::SystemBoardInfo;
use zensmu_core::types::PlannedOp;

pub(super) const RULE_EQ_42: &str = "==========================================";
pub(super) const RULE_EQ_60: &str = "============================================================";
const BOARD_VRM_CAP_NOTE: &str = "BIOS PBO Limits / VRM firmware may cap PPT/TDC/EDC.";

pub(super) fn format_signed(v: i32) -> String {
    zensmu_core::fmt::format_signed(v)
}

pub fn format_signed_i16(v: i16) -> String {
    format_signed(i32::from(v))
}

pub fn format_signed_i8(v: i8) -> String {
    format_signed(i32::from(v))
}

pub fn format_cpu_list(cpus: &[u32]) -> String {
    zensmu_core::fmt::format_cpu_list(cpus)
}

pub(crate) fn detected_board_info() -> &'static SystemBoardInfo {
    static BOARD_INFO: OnceLock<SystemBoardInfo> = OnceLock::new();
    BOARD_INFO.get_or_init(SystemBoardInfo::detect_linux)
}

pub(crate) fn format_board_vrm_note(info: &SystemBoardInfo) -> String {
    match info.format_parenthesized_bios(false) {
        Some(label) => format!("Board: {label} — {BOARD_VRM_CAP_NOTE}"),
        None => format!("Board: {BOARD_VRM_CAP_NOTE}"),
    }
}

pub fn format_pbo_status(out: &PboGetOutput) -> String {
    format_pbo_status_with_board(out, detected_board_info())
}

pub(super) fn format_pbo_status_with_board(out: &PboGetOutput, board: &SystemBoardInfo) -> String {
    use std::fmt::Write as _;

    let mut s = String::new();
    let _ = writeln!(
        s,
        "Precision Boost Overdrive ({})",
        out.codename.display_name()
    );
    let _ = writeln!(s, "{RULE_EQ_42}");

    let _ = writeln!(s, "Active Limits (PM Table):");
    let _ = writeln!(
        s,
        "  PPT   : {}",
        fmt_opt_f32(out.active_limits.ppt_w, 1, "W")
    );
    let _ = writeln!(
        s,
        "  TDC   : {}",
        fmt_opt_f32(out.active_limits.tdc_a, 1, "A")
    );
    let _ = writeln!(
        s,
        "  EDC   : {}",
        fmt_opt_f32(out.active_limits.edc_a, 1, "A")
    );
    let _ = writeln!(
        s,
        "  Tctl  : {}",
        fmt_opt_f32(out.active_limits.tctl_c, 1, "°C")
    );

    let _ = writeln!(s);
    let _ = writeln!(s, "Boost & Scalar:");
    let _ = writeln!(
        s,
        "  PBO Scalar : {}",
        out.status
            .scalar
            .map(|sc| format!("{sc:.2}x"))
            .unwrap_or_else(|| "n/a".into())
    );
    let _ = writeln!(
        s,
        "  Fmax Limit : {}",
        out.status
            .fmax_mhz
            .map(|m| format!("{m} MHz"))
            .unwrap_or_else(|| "n/a".into())
    );

    let _ = writeln!(s);
    let _ = writeln!(s, "Fused Factory Limits:");
    let f = &out.status.fused;
    let _ = writeln!(s, "  Fused PPT      : {}", fmt_opt_u32(f.ppt_w, "W"));
    let _ = writeln!(s, "  Fused VDD TDC  : {}", fmt_opt_u32(f.vdd_tdc_a, "A"));
    let _ = writeln!(s, "  Fused EDC      : {}", fmt_opt_u32(f.edc_a, "A"));
    if f.tdp_w.is_some() {
        let _ = writeln!(s, "  Fused TDP      : {}", fmt_opt_u32(f.tdp_w, "W"));
    }
    if f.tjmax_c.is_some() {
        let _ = writeln!(s, "  Fused TjMax    : {}", fmt_opt_u32(f.tjmax_c, "°C"));
    }
    if f.soc_tdc_a.is_some() {
        let _ = writeln!(s, "  Fused SoC TDC  : {}", fmt_opt_u32(f.soc_tdc_a, "A"));
    }
    if f.slow_w.is_some() || f.fast_w.is_some() || f.apu_slow_w.is_some() {
        let _ = writeln!(s, "  Fused Slow     : {}", fmt_opt_u32(f.slow_w, "W"));
        let _ = writeln!(s, "  Fused Fast     : {}", fmt_opt_u32(f.fast_w, "W"));
        let _ = writeln!(s, "  Fused APU Slow : {}", fmt_opt_u32(f.apu_slow_w, "W"));
    }
    let _ = writeln!(s, "  {}", format_board_vrm_note(board));

    let _ = writeln!(s);
    let _ = writeln!(s, "Platform Flags:");
    let _ = writeln!(
        s,
        "  Overclockable  : {}",
        fmt_opt_bool(out.status.flags.overclockable)
    );
    let _ = writeln!(
        s,
        "  EXPO Active    : {}",
        fmt_opt_bool(out.status.flags.expo_active)
    );
    let _ = writeln!(
        s,
        "  LN2 Mode       : {}",
        fmt_opt_bool(out.status.flags.ln2_mode)
    );

    if !out.status.core_perf_scores.is_empty() {
        let _ = writeln!(s);
        let _ = writeln!(s, "CPPC Core Performance Ranking:");
        let mut ranked = out.status.core_perf_scores.clone();
        ranked.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        let _ = writeln!(s, "  {:<6} {:<8}", "RANK", "CORE");
        for (core_idx, rank) in &ranked {
            let _ = writeln!(s, "  {:<6} {:<8}", rank, core_idx);
        }
    }
    s
}

pub fn format_telemetry(t: &TelemetrySnapshot) -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    let source_desc = if t.codename == zensmu_core::types::Codename::CyanSkillfish {
        format!(
            "amdgpu gpu_metrics v{}.{}, {} bytes",
            t.table_version >> 16,
            t.table_version & 0xFFFF,
            t.table_size
        )
    } else {
        format!("PM Table 0x{:08X}, {} bytes", t.table_version, t.table_size)
    };
    let _ = writeln!(
        out,
        "Telemetry — {} ({source_desc})",
        t.codename.display_name(),
    );
    let _ = writeln!(out, "{RULE_EQ_60}");
    let _ = writeln!(out, "Power & Thermals:");

    let show_ccd_temps = t.ccd_temps_c.len() > 1;
    let max_ccd_w = if show_ccd_temps {
        t.ccd_temps_c
            .keys()
            .next_back()
            .map(|&idx| format!("Tccd{idx}").len())
            .unwrap_or(0)
    } else {
        0
    };
    let w = if t.has_apu_telemetry() { 9 } else { 5 }.max(max_ccd_w);
    let power_thermal_rows = [
        ("STAPM", t.stapm_value_w, t.stapm_limit_w, "W", false),
        ("PPT", t.ppt_value_w, t.ppt_limit_w, "W", true),
        ("Slow PPT", t.slow_value_w, t.slow_limit_w, "W", false),
        (
            "APU Slow",
            t.apu_slow_value_w,
            t.apu_slow_limit_w,
            "W",
            false,
        ),
        ("TDC", t.tdc_value_a, t.tdc_limit_a, "A", true),
        ("SoC TDC", t.tdc_soc_value_a, t.tdc_soc_limit_a, "A", false),
        ("EDC", t.edc_value_a, t.edc_limit_a, "A", true),
        ("SoC EDC", t.edc_soc_value_a, t.edc_soc_limit_a, "A", false),
        ("Tctl", t.tctl_value_c, t.tctl_limit_c, "°C", true),
        (
            "APU Skin",
            t.apu_skin_temp_value_c,
            t.apu_skin_temp_limit_c,
            "°C",
            false,
        ),
        (
            "dGPU Skin",
            t.dgpu_skin_temp_value_c,
            t.dgpu_skin_temp_limit_c,
            "°C",
            false,
        ),
    ];
    for (label, val, lim, unit, always_show) in power_thermal_rows {
        if always_show || val.is_some() || lim.is_some() {
            let _ = writeln!(out, "  {label:<w$} : {}", fmt_ratio(val, lim, unit));
        }
        if label == "Tctl" && show_ccd_temps {
            for (&ccd, &temp_c) in &t.ccd_temps_c {
                let ccd_label = format!("Tccd{ccd}");
                let _ = writeln!(
                    out,
                    "  {ccd_label:<w$} : {}",
                    fmt_opt_f32(Some(temp_c), 1, "°C")
                );
            }
        }
    }

    let _ = writeln!(out);
    let _ = writeln!(out, "Fabric & Memory Clocks:");
    for (label, val) in [
        ("FCLK", t.fclk_mhz),
        ("UCLK", t.uclk_mhz),
        ("MCLK", t.mclk_mhz),
    ] {
        let _ = writeln!(out, "  {label:<5} : {}", fmt_opt_f32(val, 1, "MHz"));
    }

    let _ = writeln!(out);
    let _ = writeln!(out, "Voltages:");
    if let Some(vcore) = t.vcore_v {
        let _ = writeln!(
            out,
            "  {:<13} : {}",
            "VDDCR_VDD",
            fmt_opt_f32(Some(vcore), 4, "V")
        );
    }
    for (label, val) in [
        ("VDDCR_SOC", t.vddcr_soc_v),
        ("VDDCR_MISC", t.vddcr_misc_v),
        ("CLDO_VDDP", t.cldo_vddp_v),
        ("CLDO_VDDG_IOD", t.cldo_vddg_iod_v),
        ("CLDO_VDDG_CCD", t.cldo_vddg_ccd_v),
    ] {
        let _ = writeln!(out, "  {label:<13} : {}", fmt_opt_f32(val, 4, "V"));
    }
    if let Some(soc_w) = t.soc_power_w {
        let _ = writeln!(out, "  {:<13} : {soc_w:.1} W", "SoC Power");
    }

    if let Some(th) = t.throttle.as_ref() {
        let _ = writeln!(out);
        let _ = writeln!(out, "Throttling & Clocks:");
        if let Some(avg) = th.avg_core_clock_mhz {
            let range = match (th.min_core_clock_mhz, th.max_core_clock_mhz) {
                (Some(mn), Some(mx)) => format!(" (min {mn:.0} / max {mx:.0} MHz)"),
                _ => String::new(),
            };
            let os_min = th
                .os_min_clock_mhz
                .map(|m| format!(" [OS min {m:.0} MHz]"))
                .unwrap_or_default();
            let _ = writeln!(out, "  Core Clock    : {avg:.0} MHz{range}{os_min}");
        }
        if let Some(fmax) = th.fmax_effective_mhz {
            let _ = writeln!(out, "  Fmax Eff      : {fmax:.0} MHz");
        }
        if let Some(prochot) = th.prochot_asserted {
            let _ = writeln!(
                out,
                "  PROCHOT_L     : {}",
                if prochot {
                    "ASSERTED (external hardware throttle)"
                } else {
                    "clear"
                }
            );
        }
        if let Some(htc) = th.htc_active {
            let _ = writeln!(
                out,
                "  HTC Thermal   : {}",
                if htc { "ACTIVE" } else { "clear" }
            );
        }
        if let Some(lim) = th.pstate_cur_limit {
            let max_s = th
                .pstate_max_val
                .map(|m| format!("/{m}"))
                .unwrap_or_default();
            let req_s = th
                .pstate_ctl
                .map(|r| format!(" req P{r}"))
                .unwrap_or_default();
            let cur_s = th
                .pstate_stat
                .map(|c| format!(" cur P{c}"))
                .unwrap_or_default();
            let detail = if req_s.is_empty() && cur_s.is_empty() {
                String::new()
            } else {
                format!(" ({}{})", req_s.trim_start(), cur_s)
            };
            let tag = if lim > 0 { " [CAPPED]" } else { "" };
            let _ = writeln!(out, "  PstateCurLim  : P{lim}{max_s}{detail}{tag}");
        }
        if let Some(cpb_dis) = th.cpb_disabled {
            let _ = writeln!(
                out,
                "  HWCR Boost    : {}",
                if cpb_dis {
                    "DISABLED (CpbDis=1)"
                } else {
                    "enabled"
                }
            );
        }
        let status = if th.hardware_clock_clamp {
            "HARDWARE CLOCK CLAMP"
        } else if !th.reasons.is_empty() {
            "Limit Active"
        } else {
            "OK (unthrottled)"
        };
        if th.reasons.is_empty() {
            let _ = writeln!(out, "  Status        : {status}");
        } else {
            let reasons = th
                .reasons
                .iter()
                .map(|r| r.label())
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(out, "  Status        : {status} ({reasons})");
        }
        if let Some(hint) = th.clamp_hint() {
            let _ = writeln!(out, "  Warning       : {hint}");
        }
    }

    if let Some(board) = t.board_sensors.as_ref() {
        let _ = writeln!(out);
        let chip = board
            .chip
            .as_deref()
            .map(|c| format!(" ({c})"))
            .unwrap_or_default();
        let _ = writeln!(out, "Motherboard / VRM Sensors{chip}:");
        if let Some(v) = board.vrm_temp_c {
            let _ = writeln!(out, "  VRM Temp      : {v:.1} °C");
        }
        if let Some(v) = board.board_temp_c {
            let _ = writeln!(out, "  Motherboard   : {v:.1} °C");
        }
        if let Some(v) = board.socket_temp_c {
            let _ = writeln!(out, "  CPU Socket    : {v:.1} °C");
        }
        if let Some(v) = board.chipset_temp_c {
            let _ = writeln!(out, "  Chipset       : {v:.1} °C");
        }
        if let Some(v) = board.rail_12v_v {
            let _ = writeln!(out, "  +12V Rail     : {v:.2} V");
        }
        if let Some(rpm) = board.cpu_fan_rpm {
            let _ = writeln!(out, "  CPU Fan       : {rpm} RPM");
        }
        if let (Some(active), Some(total)) = (board.chassis_fans_active, board.chassis_fans_total) {
            let warn = if active == 0 {
                " (no chassis airflow detected)"
            } else {
                ""
            };
            let _ = writeln!(out, "  Chassis Fans  : {active}/{total} spinning{warn}");
        }
    }
    out
}

pub fn format_driver_status(status: &DriverStatus) -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    let _ = writeln!(out, "ryzen_smu Kernel Driver");
    let _ = writeln!(out, "=======================");
    let _ = writeln!(out, "Summary                : {}", status.summary);
    let _ = writeln!(
        out,
        "Loaded                 : {}",
        if status.loaded { "yes" } else { "no" }
    );
    if let Some(ref v) = status.drv_version {
        let _ = writeln!(out, "Driver Version         : {v}");
    }
    let _ = writeln!(out, "Sysfs Path             : {}", status.sysfs_path);
    let _ = writeln!(
        out,
        "Module Installed       : {}{}",
        if status.module_installed { "yes" } else { "no" },
        status
            .module_path
            .as_deref()
            .map(|p| format!(" ({p})"))
            .unwrap_or_default()
    );
    let _ = writeln!(
        out,
        "DKMS Registered        : {}{}",
        if status.dkms_installed { "yes" } else { "no" },
        status
            .dkms_status
            .as_deref()
            .map(|s| format!(" ({})", s.replace('\n', "; ")))
            .unwrap_or_default()
    );
    let _ = writeln!(
        out,
        "Kernel Headers         : {}",
        if status.kernel_headers_installed {
            "installed"
        } else {
            "missing (run `sudo zensmu driver install` to install headers & build DKMS)"
        }
    );
    let _ = writeln!(
        out,
        "Bundled DKMS Source    : {}",
        if status.bundled_dkms_available {
            "available (/usr/share/zensmu/ryzen_smu-dkms)"
        } else {
            "not bundled (will clone brauliobo/ryzen_smu)"
        }
    );
    let _ = writeln!(
        out,
        "Boot Autoload          : {}",
        if status.autoload_configured {
            "configured (/etc/modules-load.d/ryzen_smu.conf)"
        } else {
            "not configured"
        }
    );
    let sb = &status.secure_boot;
    let sb_state = sb.state_label();
    let lockdown = sb.lockdown_mode.as_deref().unwrap_or("none");
    let sb_note = if sb.blocks_unsigned_modules {
        if status.loaded {
            " (blocks unsigned modules; ryzen_smu loaded)"
        } else {
            BLOCKS_UNSIGNED_MODULES_SUFFIX
        }
    } else {
        ""
    };
    let _ = writeln!(
        out,
        "Secure Boot / Lockdown : Secure Boot {sb_state}, lockdown={lockdown}{sb_note}"
    );
    if sb.blocks_unsigned_modules && !status.loaded {
        if let Some(ref hint) = sb.hint {
            let _ = writeln!(out, "Secure Boot Hint       : {hint}");
        }
    }
    let _ = writeln!(out, "Kernel                 : {}", status.kernel_release);
    let _ = writeln!(
        out,
        "Distribution           : {} ({})",
        status.distro_name, status.distro_family
    );
    if !status.loaded {
        let _ = writeln!(out);
        let _ = writeln!(out, "Recommended next step:");
        let _ = writeln!(out, "  {}", status.recommended_command);
        if !status.manual_commands.is_empty() {
            let _ = writeln!(out);
            let _ = writeln!(out, "Manual install options:");
            for cmd in &status.manual_commands {
                let _ = writeln!(out, "  {cmd}");
            }
        }
    }
    out
}

pub fn format_bench_report(report: &BenchReport) -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    let _ = writeln!(out, "Per-Core CO Stability Test — {}", report.codename);
    let _ = writeln!(
        out,
        "================================================================================"
    );
    let _ = writeln!(out, "Workload         : {}", report.workload);
    let _ = writeln!(out, "Passes Completed : {}", report.passes_completed);
    let _ = writeln!(out, "Total Duration   : {:.1}s", report.total_duration_secs);
    let _ = writeln!(
        out,
        "Kernel MCE Log   : {}",
        if report.dmesg_readable {
            "readable"
        } else {
            "unreadable (run with sudo or grant dmesg/journalctl access for full MCE log detection)"
        }
    );

    let verdict = if report.passed {
        "PASSED".to_string()
    } else if !report.failed_cores.is_empty() {
        let cores = format_cpu_list(&report.failed_cores);
        if report.cancelled {
            format!("FAILED & CANCELLED (failed core(s): {cores})")
        } else {
            format!("FAILED (failed core(s): {cores})")
        }
    } else if report.cancelled {
        "CANCELLED".to_string()
    } else {
        "INCOMPLETE".to_string()
    };
    let _ = writeln!(out, "Result           : {verdict}");

    if !report.results.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "{:<4} {:<4} {:<4} {:<14} {:>7} {:>8} {:>10} {:>9} {:>9} {:>15} {:>9}",
            "PASS",
            "CORE",
            "CPU",
            "STATUS",
            "TIME",
            "ITERS",
            "PEAK FREQ",
            "PEAK TEMP",
            "PEAK PWR",
            "VCORE MIN/MAX",
            "MCE CE/UE"
        );
        let _ = writeln!(
            out,
            "{:-<4} {:-<4} {:-<4} {:-<14} {:->7} {:->8} {:->10} {:->9} {:->9} {:->15} {:->9}",
            "", "", "", "", "", "", "", "", "", "", ""
        );
        for r in &report.results {
            let freq = r
                .peak_freq_mhz
                .map(|m| format!("{m:.0} MHz"))
                .unwrap_or_else(|| "n/a".into());
            let temp = r
                .peak_temp_c
                .map(|t| format!("{t:.1} °C"))
                .unwrap_or_else(|| "n/a".into());
            let pwr = r
                .peak_power_w
                .map(|w| format!("{w:.1} W"))
                .unwrap_or_else(|| "n/a".into());
            let vcore = match (r.min_voltage_v, r.max_voltage_v) {
                (Some(lo), Some(hi)) => format!("{lo:.3}/{hi:.3}V"),
                (Some(v), None) | (None, Some(v)) => format!("{v:.3} V"),
                (None, None) => "n/a".into(),
            };
            let mce = format!("{}/{}", r.mce_delta_corrected, r.mce_delta_uncorrected);
            let _ = writeln!(
                out,
                "{:<4} {:<4} {:<4} {:<14} {:>6.1}s {:>8} {:>10} {:>9} {:>9} {:>15} {:>9}",
                r.pass,
                r.core_index,
                r.logical_cpu,
                r.status.as_str(),
                r.duration_secs,
                r.iterations,
                freq,
                temp,
                pwr,
                vcore,
                mce
            );
        }
    }

    let failures: Vec<_> = report
        .results
        .iter()
        .filter(|r| {
            matches!(
                r.status,
                CoreBenchStatus::FailedMce | CoreBenchStatus::FailedCompute
            ) || r.error.is_some()
                || !r.new_mce_lines.is_empty()
        })
        .collect();

    if !failures.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "Failure Details:");
        for r in failures {
            let msg = r.error.as_deref().unwrap_or(r.status.as_str());
            let _ = writeln!(out, "  - Pass {} Core {}: {msg}", r.pass, r.core_index);
            for d in zensmu_core::bench::decode_mce_lines(&r.new_mce_lines) {
                let _ = writeln!(out, "      Decoded: {}", d.summary_line());
            }
            for line in &r.new_mce_lines {
                let _ = writeln!(out, "      MCE: {line}");
            }
        }
    }

    if !report.failed_cores.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "Tip: Reduce negative Curve Optimizer offset (e.g. +5 toward 0) on failed core(s): {}",
            format_cpu_list(&report.failed_cores)
        );
    }

    out
}

pub fn format_sweep_report(report: &SweepReport) -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    let header_cpu = match report.cpu_brand.as_deref() {
        Some(brand) if !brand.is_empty() => format!("{brand} ({})", report.codename),
        _ => report.codename.clone(),
    };
    let _ = writeln!(out, "Undervolt Sweep — {header_cpu}");
    let _ = writeln!(
        out,
        "========================================================================================"
    );
    let _ = writeln!(out, "Workload         : {}", report.workload_label);
    let _ = writeln!(out, "Total Duration   : {:.1}s", report.total_duration_secs);
    let _ = writeln!(
        out,
        "Kernel MCE Log   : {}",
        if report.dmesg_readable {
            "readable"
        } else {
            "unreadable (run with sudo or grant dmesg/journalctl access for full MCE log detection)"
        }
    );
    let verdict = if report.passed {
        "PASSED".to_string()
    } else if report.cancelled {
        "CANCELLED".to_string()
    } else {
        "STOPPED ON ERROR".to_string()
    };
    let _ = writeln!(out, "Result           : {verdict}");
    if let Some(best) = report.last_passed_co {
        let _ = writeln!(out, "Deepest Passing  : CO {best}");
    }
    if let Some(ref restored) = report.restored_state {
        let _ = writeln!(out, "Post-Sweep State : {restored}");
    }

    if !report.results.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "{:<11} {:<15} {:>17} {:>13} {:>16} {:>8} {:>9}",
            "CO",
            "STATUS",
            "TCTL PEAK / AVG",
            "AVG ALL-CORE",
            "PPT PEAK / AVG",
            "TIME",
            "MCE CE/UE"
        );
        let _ = writeln!(
            out,
            "{:-<11} {:-<15} {:->17} {:->13} {:->16} {:->8} {:->9}",
            "", "", "", "", "", "", ""
        );
        for r in &report.results {
            let co_label = if r.co_margin == 0 {
                "0 (stock)".to_string()
            } else {
                format_signed(r.co_margin)
            };
            let temp = zensmu_core::fmt::format_opt_pair(
                r.peak_temp_c,
                r.avg_temp_c,
                1,
                " / ",
                "°C",
                "n/a",
            );
            let clk = r
                .avg_all_core_mhz
                .map(|m| format!("{m:.0} MHz"))
                .unwrap_or_else(|| "n/a".into());
            let pwr = zensmu_core::fmt::format_opt_pair(
                r.peak_power_w,
                r.avg_power_w,
                1,
                " / ",
                "W",
                "n/a",
            );
            let mce = format!("{}/{}", r.mce_delta_corrected, r.mce_delta_uncorrected);
            let _ = writeln!(
                out,
                "{:<11} {:<15} {:>17} {:>13} {:>16} {:>7.1}s {:>9}",
                co_label,
                r.status.table_label(r.exit_code),
                temp,
                clk,
                pwr,
                r.duration_secs,
                mce
            );
        }
    }

    if report.per_core && !report.recommended_per_core.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "Recommended Per-Core CO: {}",
            zensmu_core::bench::sweep::format_per_core_curve(&report.recommended_per_core)
        );
    }
    if let Some(stable) = report.soak_stable_secs {
        let _ = writeln!(
            out,
            "Error-Free Stability: {}",
            zensmu_core::bench::sweep::format_duration_mm_ss(stable)
        );
    }
    if let Some(perf) = zensmu_core::bench::sweep::format_perf_summary(report) {
        let _ = writeln!(out, "Performance (baseline -> final): {perf}");
    }

    let failures: Vec<_> = report
        .results
        .iter()
        .filter(|r| r.error.is_some() || !r.new_mce_lines.is_empty())
        .collect();
    if !failures.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "Failure Details:");
        for r in failures {
            let msg = r.error.as_deref().unwrap_or(r.status.as_str());
            let _ = writeln!(out, "  - CO {}: {msg}", r.co_margin);
            for d in zensmu_core::bench::decode_mce_lines(&r.new_mce_lines) {
                let _ = writeln!(out, "      Decoded: {}", d.summary_line());
            }
            for line in &r.new_mce_lines {
                let _ = writeln!(out, "      MCE: {line}");
            }
        }
    }

    out
}

pub(super) fn fmt_opt_f32(v: Option<f32>, prec: usize, unit: &str) -> String {
    match v {
        Some(x) => format!("{x:.prec$} {unit}"),
        None => "n/a".into(),
    }
}

pub(super) fn fmt_opt_u32(v: Option<u32>, unit: &str) -> String {
    match v {
        Some(x) => format!("{x} {unit}"),
        None => "n/a".into(),
    }
}

pub(super) fn fmt_opt_bool(v: Option<bool>) -> &'static str {
    match v {
        Some(true) => "yes",
        Some(false) => "no",
        None => "n/a",
    }
}

pub(super) fn fmt_ratio(val: Option<f32>, limit: Option<f32>, unit: &str) -> String {
    match (val, limit) {
        (Some(v), Some(l)) if l > 0.0 => {
            let pct = (v / l) * 100.0;
            format!("{v:>6.1} / {l:<6.1} {unit}  ({pct:5.1}%)")
        }
        (Some(v), Some(l)) => format!("{v:>6.1} / {l:<6.1} {unit}"),
        (Some(v), None) => format!("{v:>6.1} {unit}"),
        (None, Some(l)) => format!("   n/a / {l:<6.1} {unit}"),
        (None, None) => "n/a".into(),
    }
}

pub fn format_memory_snapshot(
    snap: &zensmu_core::ops::memory::MemorySnapshot,
    all_channels: bool,
    show_aod_params: bool,
) -> String {
    use std::fmt::Write as _;
    use zensmu_core::ops::memory::AodBounds;

    let mut out = String::new();
    let dtype = snap.dram_type.as_deref().unwrap_or("Unknown");
    let cap_part = if snap.total_installed_gb > 0 {
        format!(" ({} GiB)", snap.total_installed_gb)
    } else {
        String::new()
    };
    let _ = writeln!(out, "Memory Timings & Configuration — {dtype}{cap_part}");
    let _ = writeln!(out, "{RULE_EQ_60}");

    // Clocks & Voltages
    let c = &snap.clocks;
    let data_rate = snap
        .umc_channels
        .first()
        .map(|u| format!("{} MT/s", u.data_rate_mts))
        .unwrap_or_else(|| "n/a".into());
    let _ = writeln!(
        out,
        "Clocks        : Data Rate {data_rate} · MCLK {} · UCLK {} · FCLK {}{}",
        fmt_opt_f32(c.mclk_mhz, 1, "MHz"),
        fmt_opt_f32(c.uclk_mhz, 1, "MHz"),
        fmt_opt_f32(c.fclk_mhz, 1, "MHz"),
        c.mem_uclk_ratio
            .as_deref()
            .map(|r| format!(" ({r})"))
            .unwrap_or_default()
    );

    let a = &snap.aod_summary;
    let mut volts = Vec::new();
    if let Some(v) = a.mem_vddio_mv {
        volts.push(format!("VDDIO {:.3}V", v as f32 / 1000.0));
    }
    if let Some(v) = a.mem_vddq_mv {
        volts.push(format!("VDDQ {:.3}V", v as f32 / 1000.0));
    }
    if let Some(v) = a.mem_vpp_mv {
        volts.push(format!("VPP {:.3}V", v as f32 / 1000.0));
    }
    if let Some(v) = c.vddcr_soc_v {
        volts.push(format!("VDDCR_SOC {v:.3}V"));
    }
    if let Some(v) = c.cldo_vddp_v {
        volts.push(format!("VDDP {v:.3}V"));
    } else if let Some(v) = a.vddp_mv {
        volts.push(format!("VDDP {:.3}V", v as f32 / 1000.0));
    }
    if !volts.is_empty() {
        let _ = writeln!(out, "Voltages      : {}", volts.join(" · "));
    }

    if let Some(ch0) = snap.umc_channels.first() {
        let _ = writeln!(
            out,
            "Controller    : P{} · CmdRate {} · GDM {} · PowerDown {} · Refresh {} · ECC {}",
            ch0.pstate,
            if ch0.cmd_2t { "2T" } else { "1T" },
            if ch0.gear_down_mode {
                "Enabled"
            } else {
                "Disabled"
            },
            match (ch0.power_down_en, &ch0.power_down_mode) {
                (Some(true), Some(m)) => format!("Enabled ({m})"),
                (Some(true), None) => "Enabled".into(),
                (Some(false), _) => "Disabled".into(),
                (None, _) => "n/a".into(),
            },
            ch0.refresh_mode.as_deref().unwrap_or("n/a"),
            if ch0.ecc_enabled {
                "Enabled"
            } else {
                "Disabled"
            },
        );
        if let (Some(bgs), Some(bgs_alt)) = (ch0.bank_group_swap, ch0.bank_group_swap_alt) {
            let _ = writeln!(
                out,
                "Topology Mode : Bank Swap (BGS) {} · BGS Alt {} · Active Channels (UMC): {}",
                if bgs { "On" } else { "Off" },
                if bgs_alt { "On" } else { "Off" },
                snap.umc_channels.len()
            );
        }

        for note in snap.topology_notes() {
            let _ = writeln!(out, "Note          : {note}");
        }

        let channels: &[zensmu_core::ops::memory::UmcChannelTimings] = &snap.umc_channels;
        let _ = all_channels;
        let ref_profile = snap.reference_profile();
        let ref_label = ref_profile.as_ref().map(|(l, _)| l.as_str());
        let jedec_stock = ref_profile.as_ref().map(|(_, p)| p);

        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "Active Memory Timings (UMC · {} channel(s)):",
            channels.len()
        );

        let rows: Vec<(&str, Vec<String>, Option<String>)> = vec![
            (
                "MCLK / Rate",
                channels
                    .iter()
                    .map(|u| format!("{:.0} ({})", u.mclk_mhz, u.data_rate_mts))
                    .collect(),
                jedec_stock.map(|p| format!("{:.0} ({})", p.mclk_mhz, p.data_rate_mts)),
            ),
            (
                "tCL",
                channels
                    .iter()
                    .map(|u| zensmu_core::ops::memory::format_cycles_ns(u.tcl, u.mclk_mhz))
                    .collect(),
                jedec_stock.map(|p| p.tcl.to_string()),
            ),
            (
                "tRCDRD / tRCDWR",
                channels
                    .iter()
                    .map(|u| format!("{} / {}", u.trcd_rd, u.trcd_wr))
                    .collect(),
                jedec_stock.map(|p| p.trcd.to_string()),
            ),
            (
                "tRP / tRPpb",
                channels
                    .iter()
                    .map(|u| match u.trp_pb {
                        Some(pb) => format!(
                            "{} / {pb}",
                            zensmu_core::ops::memory::format_cycles_ns(u.trp, u.mclk_mhz)
                        ),
                        None => zensmu_core::ops::memory::format_cycles_ns(u.trp, u.mclk_mhz),
                    })
                    .collect(),
                jedec_stock.map(|p| p.trp.to_string()),
            ),
            (
                "tRAS",
                channels
                    .iter()
                    .map(|u| zensmu_core::ops::memory::format_cycles_ns(u.tras, u.mclk_mhz))
                    .collect(),
                jedec_stock.map(|p| p.tras.to_string()),
            ),
            (
                "tRC / tRCpb",
                channels
                    .iter()
                    .map(|u| match u.trc_pb {
                        Some(pb) => format!(
                            "{} / {pb}",
                            zensmu_core::ops::memory::format_cycles_ns(u.trc, u.mclk_mhz)
                        ),
                        None => zensmu_core::ops::memory::format_cycles_ns(u.trc, u.mclk_mhz),
                    })
                    .collect(),
                jedec_stock.and_then(|p| p.trc.map(|v| v.to_string())),
            ),
            (
                "tRRDS / tRRDL",
                channels
                    .iter()
                    .map(|u| format!("{} / {}", u.trrds, u.trrdl))
                    .collect(),
                None,
            ),
            (
                "tFAW",
                channels.iter().map(|u| u.tfaw.to_string()).collect(),
                None,
            ),
            (
                "tWTRS / tWTRL",
                channels
                    .iter()
                    .map(|u| format!("{} / {}", u.twtrs, u.twtrl))
                    .collect(),
                None,
            ),
            (
                "tWR",
                channels.iter().map(|u| u.twr.to_string()).collect(),
                jedec_stock.and_then(|p| p.twr.map(|v| v.to_string())),
            ),
            (
                "tRTP",
                channels.iter().map(|u| u.trtp.to_string()).collect(),
                None,
            ),
            (
                "tCWL",
                channels.iter().map(|u| u.tcwl.to_string()).collect(),
                None,
            ),
            (
                "tREFI",
                channels
                    .iter()
                    .map(|u| match u.trefi_ns {
                        Some(ns) => format!("{} ({:.2} µs)", u.trefi, ns as f32 / 1000.0),
                        None => u.trefi.to_string(),
                    })
                    .collect(),
                None,
            ),
            (
                "tRFC1",
                channels
                    .iter()
                    .map(|u| match u.trfc1_ns {
                        Some(ns) => format!("{} ({ns:.0} ns)", u.trfc1),
                        None => u.trfc1.to_string(),
                    })
                    .collect(),
                jedec_stock.and_then(|p| p.trfc1.map(|v| v.to_string())),
            ),
            (
                "tRFC2 / tRFCsb",
                channels
                    .iter()
                    .map(|u| {
                        format!(
                            "{} / {}",
                            u.trfc2
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "n/a".into()),
                            u.trfcsb_or_4
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "n/a".into()),
                        )
                    })
                    .collect(),
                jedec_stock.map(|p| {
                    format!(
                        "{} / {}",
                        p.trfc2.map(|v| v.to_string()).unwrap_or_else(|| "-".into()),
                        p.trfc_sb_or_4
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "-".into()),
                    )
                }),
            ),
            (
                "tRDRD SCL/SC/SD/DD",
                channels
                    .iter()
                    .map(|u| format!("{}/{}/{}/{}", u.trdrdscl, u.trdrdsc, u.trdrdsd, u.trdrddd))
                    .collect(),
                None,
            ),
            (
                "tWRWR SCL/SC/SD/DD",
                channels
                    .iter()
                    .map(|u| format!("{}/{}/{}/{}", u.twrwrscl, u.twrwrsc, u.twrwrsd, u.twrwrdd))
                    .collect(),
                None,
            ),
            (
                "tWRRD / tRDWR",
                channels
                    .iter()
                    .map(|u| format!("{} / {}", u.twrrd, u.trdwr))
                    .collect(),
                None,
            ),
            (
                "tCKE / tXP / tMOD",
                channels
                    .iter()
                    .map(|u| {
                        format!(
                            "{} / {} / {}",
                            u.tcke,
                            u.txp.map(|v| v.to_string()).unwrap_or_else(|| "-".into()),
                            u.tmod.map(|v| v.to_string()).unwrap_or_else(|| "-".into()),
                        )
                    })
                    .collect(),
                None,
            ),
            (
                "tMRD / tMRDPDA / MODPDA",
                channels
                    .iter()
                    .map(|u| {
                        format!(
                            "{} / {} / {}",
                            u.tmrd.map(|v| v.to_string()).unwrap_or_else(|| "-".into()),
                            u.tmrd_pda
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                            u.tmod_pda
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                        )
                    })
                    .collect(),
                None,
            ),
            (
                "tSTAG / sb / tCACSH",
                channels
                    .iter()
                    .map(|u| {
                        format!(
                            "{} / {} / {}",
                            u.tstag.map(|v| v.to_string()).unwrap_or_else(|| "-".into()),
                            u.tstagsb
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                            u.tcacsh
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                        )
                    })
                    .collect(),
                None,
            ),
            (
                "tCPDED / tPPD / tRCPAGE",
                channels
                    .iter()
                    .map(|u| {
                        format!(
                            "{} / {} / {}",
                            u.tcpded
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                            u.tppd.map(|v| v.to_string()).unwrap_or_else(|| "-".into()),
                            u.trcpage
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                        )
                    })
                    .collect(),
                None,
            ),
            (
                "RDDATA / WRL / RDL / WRD",
                channels
                    .iter()
                    .map(|u| {
                        format!(
                            "{}/{}/{}/{}",
                            u.rddata_en
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                            u.tphywrl
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                            u.tphyrdl
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                            u.tphywrd
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                        )
                    })
                    .collect(),
                None,
            ),
            (
                "RDPRE/POST WRPRE/POST",
                channels
                    .iter()
                    .map(|u| {
                        format!(
                            "{}/{}/{}/{}",
                            u.trdpre
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                            u.trdpost
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                            u.twrpre
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                            u.twrpost
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                        )
                    })
                    .collect(),
                None,
            ),
            (
                "Nitro (Ctrl/Tx/Rx)",
                channels
                    .iter()
                    .map(|u| {
                        format!(
                            "{}/{}/{}",
                            u.nitro_ctrl_line
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                            u.nitro_tx_data
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                            u.nitro_rx_data
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                        )
                    })
                    .collect(),
                None,
            ),
        ];

        let _ = write!(out, "  {:<20}", "TIMING");
        for u in channels {
            let _ = write!(
                out,
                " {:>16}",
                format!("Ch {} (UMC{})", (b'A' + u.channel as u8) as char, u.channel)
            );
        }
        if let Some(lbl) = ref_label {
            let _ = write!(out, " {lbl:>14}");
        }
        let _ = writeln!(out);
        let _ = write!(out, "  {:-<20}", "");
        for _ in channels {
            let _ = write!(out, " {:-<16}", "");
        }
        if jedec_stock.is_some() {
            let _ = write!(out, " {:-<14}", "");
        }
        let _ = writeln!(out);
        for (name, vals, stock) in rows {
            let _ = write!(out, "  {name:<20}");
            for v in vals {
                let _ = write!(out, " {v:>16}");
            }
            if jedec_stock.is_some() {
                let _ = write!(out, " {:>14}", stock.as_deref().unwrap_or("—"));
            }
            let _ = writeln!(out);
        }

        if let Some(ch0) = channels.first() {
            if channels.iter().any(|c| c.cs_timings.len() > 1) {
                let _ = writeln!(out);
                let _ = writeln!(out, "Per-Rank Refresh Timings (Chip Select):");
                for ch in channels {
                    let parts: Vec<String> = ch
                        .cs_timings
                        .iter()
                        .map(|cs| {
                            format!(
                                "DIMM {} Rank {} (CS{})={}/{}/{}",
                                cs.dimm,
                                cs.cs,
                                cs.cs,
                                cs.trfc1,
                                cs.trfc2
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "-".into()),
                                cs.trfcsb_or_4
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "-".into()),
                            )
                        })
                        .collect();
                    let _ = writeln!(
                        out,
                        "  Ch {} (UMC{}) : {}",
                        (b'A' + ch.channel as u8) as char,
                        ch.channel,
                        parts.join(" · ")
                    );
                }
            }
            if ch0.pstates.len() > 1 {
                let ps_str: Vec<String> = ch0
                    .pstates
                    .iter()
                    .map(|p| {
                        format!(
                            "P{} {:.0}MHz ({}-{}-{}-{})",
                            p.pstate, p.mclk_mhz, p.tcl, p.trcd_rd, p.trp, p.tras
                        )
                    })
                    .collect();
                let _ = writeln!(out, "Power States (MemPstate): {}", ps_str.join(" · "));
            }
        }
    } else {
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "Active Memory Timings (UMC): unavailable (load ryzen_smu >= 0.4.2 or check permissions)"
        );
    }

    // SMBIOS + SPD summary
    let _ = writeln!(out);
    out.push_str(&format_memory_spd(snap));

    if let Some(ref aod) = snap.aod {
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "BIOS Tuning (ACPI AOD WMI): {} tunable parameters (cmd buffer: {})",
            aod.parameters.len(),
            if aod.command_buffer_supported {
                "yes"
            } else {
                "no"
            }
        );
        if show_aod_params {
            let _ = writeln!(
                out,
                "  {:<30} {:<10} {:>8}  BOUNDS / OPTIONS",
                "PARAMETER", "ID", "CURRENT"
            );
            for p in &aod.parameters {
                let b_str = match &p.bounds {
                    AodBounds::Range { min, max, step } => format!("{min}..={max} (step {step})"),
                    AodBounds::Discrete { options } => {
                        let shown = options
                            .iter()
                            .take(6)
                            .map(|v| v.to_string())
                            .collect::<Vec<_>>()
                            .join(", ");
                        if options.len() > 6 {
                            format!("[{shown}, ...] ({} opts)", options.len())
                        } else {
                            format!("[{shown}]")
                        }
                    }
                };
                let _ = writeln!(
                    out,
                    "  {:<30} 0x{:08X} {:>8}  {b_str}",
                    p.name, p.id, p.current
                );
            }
        }
    }

    if !snap.notes.is_empty() {
        let _ = writeln!(out);
        for note in &snap.notes {
            let _ = writeln!(out, "Note: {note}");
        }
    }

    out
}

pub fn format_memory_spd(snap: &zensmu_core::ops::memory::MemorySnapshot) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();

    if !snap.smbios_slots.is_empty() {
        let _ = writeln!(out, "Memory Slots (SMBIOS Type 17):");
        for slot in &snap.smbios_slots {
            let slot_label = if !slot.bank_locator.is_empty()
                && !slot.bank_locator.eq_ignore_ascii_case(&slot.device_locator)
            {
                format!("{} / {}", slot.bank_locator, slot.device_locator)
            } else {
                slot.device_locator.clone()
            };
            if slot.is_populated() {
                let speed = slot
                    .configured_speed_mts
                    .or(slot.speed_mts)
                    .map(|m| format!("{m} MT/s"))
                    .unwrap_or_else(|| "n/a".into());
                let rated = match (slot.speed_mts, slot.configured_speed_mts) {
                    (Some(r), Some(c)) if r != c => format!(" (rated {r} MT/s)"),
                    _ => String::new(),
                };
                let rank = slot
                    .rank
                    .map(|r| format!("{r}R"))
                    .unwrap_or_else(|| "?R".into());
                let mfg = if slot.manufacturer.is_empty() {
                    "Unknown"
                } else {
                    &slot.manufacturer
                };
                let pn = if slot.part_number.is_empty() {
                    "n/a"
                } else {
                    &slot.part_number
                };
                let volt = slot
                    .configured_voltage_mv
                    .map(|v| format!(" · {:.2}V", v as f32 / 1000.0))
                    .unwrap_or_default();
                let pmic = slot
                    .pmic_vendor
                    .as_deref()
                    .map(|p| format!(" · PMIC {p}"))
                    .unwrap_or_default();
                let _ = writeln!(
                    out,
                    "  {slot_label:<22} : {} MiB ({} GiB) {} {} · {} {}{rated}{volt} · {mfg} {pn}{pmic}",
                    slot.size_mb,
                    slot.size_mb / 1024,
                    slot.memory_type,
                    rank,
                    speed,
                    slot.form_factor,
                );
            } else {
                let _ = writeln!(out, "  {slot_label:<22} : [Empty]");
            }
        }
    }

    if !snap.spd_modules.is_empty() {
        if !out.is_empty() {
            let _ = writeln!(out);
        }
        let _ = writeln!(out, "Factory Profiles (SPD EEPROM):");
        for m in &snap.spd_modules {
            let cap = m
                .capacity_gb
                .map(|g| format!("{g} GiB"))
                .unwrap_or_else(|| "? GiB".into());
            let ranks = m.ranks.map(|r| format!("{r}R")).unwrap_or_default();
            let temp = m
                .temp_c
                .map(|t| format!(" · Temp {t:.1}°C"))
                .unwrap_or_default();
            let crc = match m.crc_valid {
                Some(true) => "CRC OK",
                Some(false) => "CRC FAIL",
                None => "",
            };
            let _ = writeln!(
                out,
                "  [{} {}] {} {} {cap} {ranks} · {} {} ({crc}){temp}",
                m.source,
                m.slot,
                m.dram_type,
                m.module_type,
                m.vendor.as_deref().unwrap_or("Unknown"),
                m.part_number
            );
            if let Some(meta) = zensmu_core::ops::memory::format_spd_meta_line(m) {
                let _ = writeln!(out, "    {meta}");
            }
            for p in &m.profiles {
                let _ = writeln!(
                    out,
                    "    - {}",
                    zensmu_core::ops::memory::format_spd_profile_line(p)
                );
            }
        }
    }

    out
}

pub fn format_planned_ops(ops: &[PlannedOp], header: &str) -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    let _ = writeln!(out, "{header}");
    if ops.is_empty() {
        let _ = writeln!(out, "  (no SMU operations)");
        return out;
    }
    for (i, op) in ops.iter().enumerate() {
        let transition = match &op.current {
            Some(cur) => format!(" [{cur} -> {}]", op.target),
            None => format!(" [-> {}]", op.target),
        };
        let _ = writeln!(
            out,
            "  {:>2}. {} ({} 0x{:02X}, arg0=0x{:08X}){}{}",
            i + 1,
            op.description,
            op.mailbox.as_str(),
            op.opcode,
            op.args[0],
            transition,
            if op.readback_unavailable {
                " (readback unavailable)"
            } else {
                ""
            }
        );
    }
    out
}

pub fn format_mutation(out: &MutationOutput) -> String {
    use std::fmt::Write as _;

    let any_unverified = out.applied
        && !out.dry_run
        && !out.rolled_back
        && out.operations.iter().any(|op| op.readback_unavailable);
    let header = if out.dry_run {
        format!(
            "[DRY-RUN] {} ({} planned operation(s)):",
            out.action,
            out.operations.len()
        )
    } else if out.rolled_back {
        format!(
            "[ROLLED BACK] {} ({} operation(s) reverted):",
            out.action,
            out.operations.len()
        )
    } else if any_unverified {
        format!(
            "[APPLIED (UNVERIFIED)] {} ({} operation(s)):",
            out.action,
            out.operations.len()
        )
    } else {
        format!(
            "[APPLIED] {} ({} operation(s)):",
            out.action,
            out.operations.len()
        )
    };
    let mut text = format_planned_ops(&out.operations, &header);
    if let Some(ref note) = out.note {
        let _ = writeln!(text, "Note: {note}");
    }
    if any_unverified && !out.action.starts_with("memory set") {
        let _ = writeln!(
            text,
            "Warning: SMU accepted the command(s), but firmware did not expose a live readback slot for the marked item(s) to confirm enforcement."
        );
    }
    text
}
