use super::{CoreMetricsSample, ExtendedTelemetry};
use crate::hw::identity::HardwareContext;
use crate::ops::pm_table::TelemetrySnapshot;
use std::fmt::Write as _;

/// Escape a Prometheus / OpenMetrics 0.0.4 label value (`\` -> `\\`, `"` -> `\"`,
/// `\n` -> `\n`; `\r` is stripped to keep every metric record on a single line).
pub fn escape_prom_label(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            other => out.push(other),
        }
    }
    out
}

fn finite_val(val: Option<f32>) -> Option<f32> {
    val.filter(|v| v.is_finite())
        .map(|v| if v == 0.0 { 0.0 } else { v })
}

const CORE_POWER_METRIC: &str = "zensmu_core_power_watts";
const CORE_POWER_HELP: &str = "Current CPU core power in watts.";

fn push_gauge_header(out: &mut String, name: &str, help: &str) {
    let _ = writeln!(out, "# HELP {name} {help}");
    let _ = writeln!(out, "# TYPE {name} gauge");
}

fn push_scalar_gauge(out: &mut String, name: &str, help: &str, val: Option<f32>) {
    let Some(v) = finite_val(val) else {
        return;
    };
    push_gauge_header(out, name, help);
    let _ = writeln!(out, "{name} {v}");
}

fn push_labeled_gauge(
    out: &mut String,
    name: &str,
    help: &str,
    label_key: &str,
    samples: &[(&str, Option<f32>)],
) {
    let mut header_written = false;
    for &(label_val, raw) in samples {
        let Some(v) = finite_val(raw) else {
            continue;
        };
        if !header_written {
            push_gauge_header(out, name, help);
            header_written = true;
        }
        let escaped = escape_prom_label(label_val);
        let _ = writeln!(out, "{name}{{{label_key}=\"{escaped}\"}} {v}");
    }
}

fn push_per_core_gauge<F>(
    out: &mut String,
    name: &str,
    help: &str,
    cores: &[CoreMetricsSample],
    extract: F,
) where
    F: Fn(&CoreMetricsSample) -> Option<f32>,
{
    let mut header_written = false;
    for core in cores {
        let Some(v) = finite_val(extract(core)) else {
            continue;
        };
        if !header_written {
            push_gauge_header(out, name, help);
            header_written = true;
        }
        let _ = writeln!(out, "{name}{{core=\"{}\"}} {v}", core.core);
    }
}

/// Render a [`TelemetrySnapshot`] in Prometheus / OpenMetrics `0.0.4` text exposition format.
///
/// Non-finite (`NaN`, `±inf`) and missing (`None`) values are omitted cleanly.
pub fn render_prometheus_metrics(
    hw: &HardwareContext,
    snap: &TelemetrySnapshot,
    include_per_core: bool,
) -> String {
    render_prometheus_metrics_with_extended(hw, snap, None, include_per_core)
}

/// Render a [`TelemetrySnapshot`] along with optional [`ExtendedTelemetry`] (domain power rails,
/// Vcore, iGPU telemetry, and per-core readings) in Prometheus / OpenMetrics `0.0.4` text format.
///
/// Non-finite (`NaN`, `±inf`) and missing (`None`) values are omitted cleanly, and each metric
/// family emits at most one `# HELP` / `# TYPE` header block.
pub fn render_prometheus_metrics_with_extended(
    hw: &HardwareContext,
    snap: &TelemetrySnapshot,
    extended: Option<&ExtendedTelemetry>,
    include_per_core: bool,
) -> String {
    let mut out = String::with_capacity(2048);

    let codename = escape_prom_label(hw.codename.slug());
    let drv_version = escape_prom_label(hw.driver.drv_version.trim());
    let smu_version = escape_prom_label(hw.driver.smu_version.trim());
    let cpu_name_raw = hw
        .cpuid
        .as_ref()
        .map(|c| c.brand.trim())
        .filter(|b| !b.is_empty())
        .unwrap_or_else(|| hw.codename.display_name());
    let cpu_name = escape_prom_label(cpu_name_raw);

    push_gauge_header(
        &mut out,
        "zensmu_info",
        "Static hardware and ryzen_smu driver identification metadata.",
    );
    let _ = writeln!(
        out,
        "zensmu_info{{codename=\"{codename}\",drv_version=\"{drv_version}\",smu_version=\"{smu_version}\",cpu_name=\"{cpu_name}\"}} 1"
    );

    // Core PBO / socket power and current limits
    push_scalar_gauge(
        &mut out,
        "zensmu_ppt_watts",
        "Current Package Power Tracking (PPT) draw in watts.",
        snap.ppt_value_w,
    );
    push_scalar_gauge(
        &mut out,
        "zensmu_ppt_limit_watts",
        "Active Package Power Tracking (PPT) limit in watts.",
        snap.ppt_limit_w,
    );
    push_scalar_gauge(
        &mut out,
        "zensmu_tdc_amperes",
        "Current VDD Thermal Design Current (TDC) in amperes.",
        snap.tdc_value_a,
    );
    push_scalar_gauge(
        &mut out,
        "zensmu_tdc_limit_amperes",
        "Active VDD Thermal Design Current (TDC) limit in amperes.",
        snap.tdc_limit_a,
    );
    push_scalar_gauge(
        &mut out,
        "zensmu_edc_amperes",
        "Current VDD Electrical Design Current (EDC) in amperes.",
        snap.edc_value_a,
    );
    push_scalar_gauge(
        &mut out,
        "zensmu_edc_limit_amperes",
        "Active VDD Electrical Design Current (EDC) limit in amperes.",
        snap.edc_limit_a,
    );

    // Extended domain power metrics (when available)
    let ext_package_power = extended.and_then(|e| e.package_power_w);
    let ext_core_power = extended.and_then(|e| e.core_power_w);
    let ext_soc_power = extended.and_then(|e| e.soc_power_w).or(snap.soc_power_w);
    let ext_vcore = extended.and_then(|e| e.vcore_v).or(snap.vcore_v);
    let ext_igpu_clock = extended.and_then(|e| e.igpu_clock_mhz);
    let ext_igpu_temp = extended.and_then(|e| e.igpu_temp_c);
    let ext_igpu_power = extended.and_then(|e| e.igpu_power_w);

    push_scalar_gauge(
        &mut out,
        "zensmu_package_power_watts",
        "Current total CPU package power in watts.",
        ext_package_power,
    );
    push_scalar_gauge(
        &mut out,
        "zensmu_soc_power_watts",
        "Current SoC domain power in watts.",
        ext_soc_power,
    );

    // Temperatures (all sensors grouped under one metric family)
    let mut temp_sensors: Vec<(String, Option<f32>)> = vec![
        ("tctl".to_string(), snap.tctl_value_c),
        ("apu_skin".to_string(), snap.apu_skin_temp_value_c),
        ("dgpu_skin".to_string(), snap.dgpu_skin_temp_value_c),
        ("igpu".to_string(), ext_igpu_temp),
    ];
    for (&ccd, &temp_c) in &snap.ccd_temps_c {
        temp_sensors.push((format!("tccd{ccd}"), Some(temp_c)));
    }
    let temp_sensor_refs: Vec<(&str, Option<f32>)> =
        temp_sensors.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    push_labeled_gauge(
        &mut out,
        "zensmu_temperature_celsius",
        "Current temperature sensor reading in degrees Celsius.",
        "sensor",
        &temp_sensor_refs,
    );
    push_labeled_gauge(
        &mut out,
        "zensmu_temperature_limit_celsius",
        "Active thermal limit in degrees Celsius.",
        "sensor",
        &[
            ("tctl", snap.tctl_limit_c),
            ("apu_skin", snap.apu_skin_temp_limit_c),
            ("dgpu_skin", snap.dgpu_skin_temp_limit_c),
        ],
    );

    // Voltages (all rails grouped under one metric family)
    push_labeled_gauge(
        &mut out,
        "zensmu_voltage_volts",
        "Current voltage rail reading in volts.",
        "rail",
        &[
            ("vcore", ext_vcore),
            ("vsoc", snap.vddcr_soc_v),
            ("vddcr_misc", snap.vddcr_misc_v),
            ("cldo_vddp", snap.cldo_vddp_v),
            ("cldo_vddg_iod", snap.cldo_vddg_iod_v),
            ("cldo_vddg_ccd", snap.cldo_vddg_ccd_v),
        ],
    );

    // Clocks (all domains grouped under one metric family)
    push_labeled_gauge(
        &mut out,
        "zensmu_clock_mhz",
        "Current clock domain frequency in MHz.",
        "domain",
        &[
            ("fclk", snap.fclk_mhz),
            ("uclk", snap.uclk_mhz),
            ("mclk", snap.mclk_mhz),
            ("igpu", ext_igpu_clock),
        ],
    );

    // APU power, thermal-envelope, and SoC current telemetry
    let is_apu = hw.codename.is_apu() || snap.codename.is_apu();
    let fast_limit_w = extended
        .and_then(|e| e.fast_limit_w)
        .or_else(|| is_apu.then_some(snap.ppt_limit_w).flatten());

    push_scalar_gauge(
        &mut out,
        "zensmu_stapm_watts",
        "Current Skin Temperature Aware Power Management (STAPM) power in watts.",
        snap.stapm_value_w,
    );
    push_scalar_gauge(
        &mut out,
        "zensmu_stapm_limit_watts",
        "Active Skin Temperature Aware Power Management (STAPM) limit in watts.",
        snap.stapm_limit_w,
    );
    push_scalar_gauge(
        &mut out,
        "zensmu_fast_limit_watts",
        "Active APU Fast PPT limit in watts.",
        fast_limit_w,
    );
    push_scalar_gauge(
        &mut out,
        "zensmu_slow_watts",
        "Current APU Slow PPT power in watts.",
        snap.slow_value_w,
    );
    push_scalar_gauge(
        &mut out,
        "zensmu_slow_limit_watts",
        "Active APU Slow PPT limit in watts.",
        snap.slow_limit_w,
    );
    push_scalar_gauge(
        &mut out,
        "zensmu_apu_slow_watts",
        "Current APU-only Slow PPT power in watts.",
        snap.apu_slow_value_w,
    );
    push_scalar_gauge(
        &mut out,
        "zensmu_apu_slow_limit_watts",
        "Active APU-only Slow PPT limit in watts.",
        snap.apu_slow_limit_w,
    );
    push_scalar_gauge(
        &mut out,
        "zensmu_igpu_power_watts",
        "Current integrated GPU power in watts.",
        ext_igpu_power,
    );
    push_scalar_gauge(
        &mut out,
        "zensmu_soc_tdc_amperes",
        "Current SoC Thermal Design Current (TDC) in amperes.",
        snap.tdc_soc_value_a,
    );
    push_scalar_gauge(
        &mut out,
        "zensmu_soc_tdc_limit_amperes",
        "Active SoC Thermal Design Current (TDC) limit in amperes.",
        snap.tdc_soc_limit_a,
    );
    push_scalar_gauge(
        &mut out,
        "zensmu_soc_edc_amperes",
        "Current SoC Electrical Design Current (EDC) in amperes.",
        snap.edc_soc_value_a,
    );
    push_scalar_gauge(
        &mut out,
        "zensmu_soc_edc_limit_amperes",
        "Active SoC Electrical Design Current (EDC) limit in amperes.",
        snap.edc_soc_limit_a,
    );

    // Core power family: share a single HELP/TYPE header when aggregate and/or per-core
    // core power metrics are present to stay strictly valid under OpenMetrics / Prometheus.
    let cores = extended.map(|e| e.cores.as_slice()).unwrap_or(&[]);
    let mut core_power_header = false;
    if let Some(v) = finite_val(ext_core_power) {
        push_gauge_header(&mut out, CORE_POWER_METRIC, CORE_POWER_HELP);
        let _ = writeln!(out, "{CORE_POWER_METRIC} {v}");
        core_power_header = true;
    }
    if include_per_core {
        for core in cores {
            if let Some(v) = finite_val(core.power_w) {
                if !core_power_header {
                    push_gauge_header(&mut out, CORE_POWER_METRIC, CORE_POWER_HELP);
                    core_power_header = true;
                }
                let _ = writeln!(out, "{CORE_POWER_METRIC}{{core=\"{}\"}} {v}", core.core);
            }
        }

        push_per_core_gauge(
            &mut out,
            "zensmu_core_clock_mhz",
            "Current per-core clock frequency in MHz.",
            cores,
            |c| c.clock_mhz,
        );
        push_per_core_gauge(
            &mut out,
            "zensmu_core_effective_clock_mhz",
            "Current per-core effective clock frequency in MHz.",
            cores,
            |c| c.effective_clock_mhz,
        );
        push_per_core_gauge(
            &mut out,
            "zensmu_core_temperature_celsius",
            "Current per-core temperature in degrees Celsius.",
            cores,
            |c| c.temperature_c,
        );
        push_per_core_gauge(
            &mut out,
            "zensmu_core_voltage_volts",
            "Current per-core voltage in volts.",
            cores,
            |c| c.voltage_v,
        );
        push_per_core_gauge(
            &mut out,
            "zensmu_core_c0_percent",
            "Current per-core C0 active residency percentage.",
            cores,
            |c| c.c0_percent,
        );
    }

    // Hardware throttling, PROCHOT_L, P-state limit, and cpufreq aggregate clocks
    if let Some(th) = snap.throttle.as_ref() {
        push_scalar_gauge(
            &mut out,
            "zensmu_hardware_clock_clamp",
            "1 if hardware/external clock clamping (PROCHOT_L, PstateCurLim, Fmax clamp, or clock below OS min) is active, else 0.",
            Some(if th.hardware_clock_clamp { 1.0 } else { 0.0 }),
        );
        push_scalar_gauge(
            &mut out,
            "zensmu_prochot_asserted",
            "1 if external PROCHOT_L pin (SMN 0x59810 bit 31 active-low) is asserted, else 0.",
            th.prochot_asserted.map(|b| if b { 1.0 } else { 0.0 }),
        );
        push_scalar_gauge(
            &mut out,
            "zensmu_htc_active",
            "1 if AMD Hardware Thermal Control (SMN 0x59804 bit 4) is active, else 0.",
            th.htc_active.map(|b| if b { 1.0 } else { 0.0 }),
        );
        push_scalar_gauge(
            &mut out,
            "zensmu_pstate_cur_limit",
            "Current hardware-imposed P-state limit (MSR 0xC0010061 bits [2:0]; 0 = uncapped).",
            th.pstate_cur_limit.map(f32::from),
        );
        push_scalar_gauge(
            &mut out,
            "zensmu_pstate_ctl",
            "OS-requested hardware P-state (MSR 0xC0010062 bits [2:0]).",
            th.pstate_ctl.map(f32::from),
        );
        push_scalar_gauge(
            &mut out,
            "zensmu_pstate_stat",
            "Current active hardware P-state (MSR 0xC0010063 bits [2:0]).",
            th.pstate_stat.map(f32::from),
        );
        push_scalar_gauge(
            &mut out,
            "zensmu_cpb_disabled",
            "1 if Core Performance Boost is disabled in hardware (MSR_HWCR bit 25 CpbDis), else 0.",
            th.cpb_disabled.map(|b| if b { 1.0 } else { 0.0 }),
        );
        push_scalar_gauge(
            &mut out,
            "zensmu_core_clock_avg_mhz",
            "Average current CPU core clock across online CPUs (cpufreq) in MHz.",
            th.avg_core_clock_mhz,
        );
        push_scalar_gauge(
            &mut out,
            "zensmu_fmax_effective_mhz",
            "Effective SMU boost frequency limit from PM table in MHz.",
            th.fmax_effective_mhz,
        );
    }

    // Motherboard / VRM / rail / fan sensors (unprivileged hwmon)
    if let Some(board) = snap.board_sensors.as_ref() {
        push_scalar_gauge(
            &mut out,
            "zensmu_board_vrm_temp_celsius",
            "Motherboard VRM / MOS temperature from hwmon in degrees Celsius.",
            board.vrm_temp_c,
        );
        push_scalar_gauge(
            &mut out,
            "zensmu_board_temp_celsius",
            "Motherboard / SYSTIN temperature from hwmon in degrees Celsius.",
            board.board_temp_c,
        );
        push_scalar_gauge(
            &mut out,
            "zensmu_board_socket_temp_celsius",
            "CPU socket temperature from motherboard hwmon in degrees Celsius.",
            board.socket_temp_c,
        );
        push_scalar_gauge(
            &mut out,
            "zensmu_board_12v_volts",
            "Motherboard +12V rail voltage from hwmon in volts.",
            board.rail_12v_v,
        );
        push_scalar_gauge(
            &mut out,
            "zensmu_board_cpu_fan_rpm",
            "CPU fan speed from motherboard hwmon in RPM.",
            board.cpu_fan_rpm.map(|r| r as f32),
        );
    }

    out
}
