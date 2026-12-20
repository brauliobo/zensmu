//! Formatting, bounds summaries, and cell styling helpers for Tab 4 (Tune).

use super::super::super::app::App;
use super::super::super::format::{format_signed_margin, margin_color};
use super::super::super::palette;
use super::super::super::types::{format_board_cap, TuneParam, TuneRow, TuneValue};
use ratatui::style::{Modifier, Style};
use ratatui::widgets::Cell;
use zensmu_core::hw::identity::HardwareContext;
use zensmu_core::ops::{apu, co, pbo, shaper};
use zensmu_core::safety::bounds::{fmax_soft_max_mhz, ppt_limits_for};
use zensmu_core::types::ApuPowerMode;

pub(super) fn format_tune_param_label(param: TuneParam, hw: &HardwareContext) -> String {
    match param {
        TuneParam::CoAll => "CO All-Core".to_string(),
        TuneParam::CoCore(idx) => {
            if hw.topology.ccd_count > 1 {
                if let Some(c) = hw.topology.core(idx) {
                    return format!("CO Core {idx} (CCD{}·L{})", c.ccd, c.core_in_ccd);
                }
            }
            format!("CO Core {idx}")
        }
        TuneParam::CoIgpu => "CO iGPU".to_string(),
        TuneParam::Shaper { tier, band } => {
            format!(
                "Shaper {:<4} / {:<4} °C",
                tier.label().to_ascii_uppercase(),
                band.label()
            )
        }
        TuneParam::PboPpt => "PPT Limit (W)".to_string(),
        TuneParam::PboTdc => "TDC Limit (A)".to_string(),
        TuneParam::PboEdc => "EDC Limit (A)".to_string(),
        TuneParam::PboTctl => "Tctl Max (°C)".to_string(),
        TuneParam::PboScalar => "PBO Scalar (x)".to_string(),
        TuneParam::PboFmax => "Fmax Boost (MHz)".to_string(),
        TuneParam::ApuStapm => "STAPM Limit (W)".to_string(),
        TuneParam::ApuStapmTime => "STAPM Time (s)".to_string(),
        TuneParam::ApuFast => "Fast PPT Limit (W)".to_string(),
        TuneParam::ApuSlow => "Slow PPT Limit (W)".to_string(),
        TuneParam::ApuSlowTime => "Slow Time (s)".to_string(),
        TuneParam::ApuApuSlow => "APU Slow Limit (W)".to_string(),
        TuneParam::ApuTdcSoc => "SoC TDC Limit (A)".to_string(),
        TuneParam::ApuEdcSoc => "SoC EDC Limit (A)".to_string(),
        TuneParam::ApuSkinTemp => "APU Skin Temp (°C)".to_string(),
        TuneParam::ApuDgpuSkinTemp => "dGPU Skin Temp (°C)".to_string(),
        TuneParam::ApuPowerMode => "Power Mode".to_string(),
        TuneParam::CpufreqBoost => "CPU Boost (sysfs)".to_string(),
        TuneParam::CpufreqMaxMhz => "CPU Max Clock (MHz)".to_string(),
        TuneParam::CpufreqGovernor => "CPU Governor".to_string(),
        TuneParam::CpufreqEpp => "CPU EPP Profile".to_string(),
        TuneParam::PpdProfile => "PPD Power Profile".to_string(),
        TuneParam::AcpiPlatformProfile => "ACPI Platform Profile".to_string(),
        TuneParam::NpuPowerMode => "XDNA NPU Power Mode".to_string(),
        TuneParam::CpuSmt => "CPU SMT (Threads)".to_string(),
    }
}

pub(super) fn format_tune_value_for(app: &App, param: TuneParam, val: TuneValue) -> String {
    if let TuneValue::DiscreteIdx(idx) = val {
        return app
            .discrete_options(param)
            .get(idx)
            .cloned()
            .unwrap_or_else(|| "—".to_string());
    }
    if matches!(param, TuneParam::CpufreqBoost | TuneParam::CpuSmt) {
        return match val.as_int() {
            Some(1) => "on (1)".to_string(),
            Some(0) => "off (0)".to_string(),
            _ => "—".to_string(),
        };
    }
    format_tune_value(param, val)
}

pub(super) fn format_tune_value(param: TuneParam, val: TuneValue) -> String {
    match (param, val) {
        (
            TuneParam::CoAll | TuneParam::CoCore(_) | TuneParam::CoIgpu | TuneParam::Shaper { .. },
            TuneValue::Int(v),
        ) => format_signed_margin(v as i16),
        (
            TuneParam::PboPpt
            | TuneParam::ApuStapm
            | TuneParam::ApuFast
            | TuneParam::ApuSlow
            | TuneParam::ApuApuSlow,
            TuneValue::Int(v),
        ) => format!("{v} W"),
        (TuneParam::ApuStapmTime | TuneParam::ApuSlowTime, TuneValue::Int(v)) => format!("{v} s"),
        (
            TuneParam::PboTdc | TuneParam::PboEdc | TuneParam::ApuTdcSoc | TuneParam::ApuEdcSoc,
            TuneValue::Int(v),
        ) => format!("{v} A"),
        (
            TuneParam::PboTctl | TuneParam::ApuSkinTemp | TuneParam::ApuDgpuSkinTemp,
            TuneValue::Int(v),
        ) => format!("{v} °C"),
        (TuneParam::PboScalar, TuneValue::Int(v)) => format!("{v}x"),
        (TuneParam::PboFmax | TuneParam::CpufreqMaxMhz, TuneValue::Int(v)) => {
            format!("{v} MHz")
        }
        (TuneParam::ApuPowerMode, TuneValue::PowerMode(mode)) => match mode {
            None => "auto".to_string(),
            Some(ApuPowerMode::MaxPerformance) => "max-performance".to_string(),
            Some(ApuPowerMode::PowerSaving) => "power-saving".to_string(),
        },
        (_, TuneValue::Int(v)) => v.to_string(),
        (_, TuneValue::PowerMode(_)) | (_, TuneValue::DiscreteIdx(_)) => "—".to_string(),
    }
}

pub(super) fn format_live_param_display(app: &App, param: TuneParam) -> String {
    if param == TuneParam::CoAll {
        if let Some(snap) = app.co_state.as_loaded() {
            if let Some(first) = snap.cores.first() {
                if snap.cores.iter().all(|c| c.margin == first.margin) {
                    return format_signed_margin(first.margin);
                }
                return "mixed".to_string();
            }
        }
        return "—".to_string();
    }
    app.live_param_value(param)
        .map(|v| format_tune_value_for(app, param, v))
        .unwrap_or_else(|| "—".to_string())
}

pub(super) fn format_stock_param_display(app: &App, param: TuneParam) -> String {
    app.stock_param_value(param)
        .map(|v| format_tune_value_for(app, param, v))
        .unwrap_or_else(|| "—".to_string())
}

fn format_limit_range(min: u32, max: u32, soft: u32, unit: &str) -> String {
    format!("{min}..={max} {unit} (soft <= {soft} {unit})")
}

pub(in crate::tui) fn format_margin_bounds(
    min: i32,
    max: i32,
    soft_min: i32,
    plus_max: bool,
) -> String {
    if plus_max {
        format!("{min}..=+{max} (soft >= {soft_min})")
    } else {
        format!("{min}..={max} (soft >= {soft_min})")
    }
}

pub(super) fn param_base_bounds_summary(
    app: &App,
    param: TuneParam,
    hw: &HardwareContext,
) -> String {
    match param {
        TuneParam::CoAll | TuneParam::CoCore(_) => hw
            .capabilities
            .co_bounds
            .map(|b| format_margin_bounds(b.min, b.max, b.soft_min, false))
            .unwrap_or_else(|| "—".to_string()),
        TuneParam::CoIgpu => format_margin_bounds(
            co::IGPU_CO_MIN,
            co::IGPU_CO_MAX,
            co::IGPU_CO_SOFT_MIN,
            false,
        ),
        TuneParam::Shaper { .. } => format_margin_bounds(
            i32::from(shaper::SHAPER_MIN),
            i32::from(shaper::SHAPER_MAX),
            i32::from(shaper::SHAPER_SOFT_MIN),
            true,
        ),
        TuneParam::PboPpt => {
            let ppt = ppt_limits_for(hw.codename);
            format_limit_range(ppt.min_w, ppt.max_w, ppt.soft_max_w, "W")
        }
        TuneParam::PboTdc => {
            format_limit_range(pbo::TDC_MIN_A, pbo::TDC_MAX_A, pbo::TDC_SOFT_MAX_A, "A")
        }
        TuneParam::PboEdc => {
            format_limit_range(pbo::EDC_MIN_A, pbo::EDC_MAX_A, pbo::EDC_SOFT_MAX_A, "A")
        }
        TuneParam::PboTctl => {
            let tctl_max = pbo::tctl_max_c_for(hw.codename);
            if hw.codename.is_apu() {
                format_limit_range(pbo::TCTL_MIN_C, tctl_max, pbo::TCTL_SOFT_MAX_C, "°C")
            } else {
                format!("{}..={} °C (hard ceiling)", pbo::TCTL_MIN_C, tctl_max)
            }
        }
        TuneParam::PboScalar => format!(
            "{}..={}x (soft <= {}x)",
            pbo::SCALAR_MIN,
            pbo::SCALAR_MAX,
            pbo::SCALAR_SOFT_MAX
        ),
        TuneParam::PboFmax => format_limit_range(
            pbo::FMAX_MIN_MHZ,
            pbo::FMAX_MAX_MHZ,
            fmax_soft_max_mhz(app.pbo_state.as_loaded().and_then(|p| p.fmax_mhz)),
            "MHz",
        ),
        TuneParam::ApuStapm | TuneParam::ApuSlow | TuneParam::ApuApuSlow => format_limit_range(
            apu::APU_POWER_MIN_W,
            apu::APU_POWER_MAX_W,
            zensmu_core::safety::bounds::apu_power_soft_max_for(hw.codename),
            "W",
        ),
        TuneParam::ApuStapmTime | TuneParam::ApuSlowTime => {
            format!("{}..={} s", apu::APU_TIME_MIN_S, apu::APU_TIME_MAX_S)
        }
        TuneParam::ApuFast => format_limit_range(
            apu::APU_POWER_MIN_W,
            apu::APU_POWER_MAX_W,
            ppt_limits_for(hw.codename).soft_max_w,
            "W",
        ),
        TuneParam::ApuTdcSoc => format_limit_range(
            apu::APU_SOC_TDC_MIN_A,
            apu::APU_SOC_TDC_MAX_A,
            apu::APU_SOC_TDC_SOFT_MAX_A,
            "A",
        ),
        TuneParam::ApuEdcSoc => format_limit_range(
            apu::APU_SOC_EDC_MIN_A,
            apu::APU_SOC_EDC_MAX_A,
            apu::APU_SOC_EDC_SOFT_MAX_A,
            "A",
        ),
        TuneParam::ApuSkinTemp | TuneParam::ApuDgpuSkinTemp => format_limit_range(
            apu::APU_SKIN_TEMP_MIN_C,
            apu::APU_SKIN_TEMP_MAX_C,
            apu::APU_SKIN_TEMP_SOFT_MAX_C,
            "°C",
        ),
        TuneParam::ApuPowerMode => "auto / max-performance / power-saving".to_string(),
        TuneParam::CpufreqBoost | TuneParam::CpuSmt => "off (0) / on (1)".to_string(),
        TuneParam::CpufreqMaxMhz => {
            if let Some(ref cf) = app.acpi_report.cpufreq {
                let lo = cf.cpuinfo_min_khz.map(|k| k / 1000).unwrap_or(400);
                let hi = cf.cpuinfo_max_khz.map(|k| k / 1000).unwrap_or(6000);
                format!("{lo}..={hi} MHz ({hi}=uncapped · sysfs scaling_max_freq)")
            } else {
                "sysfs scaling_max_freq".to_string()
            }
        }
        TuneParam::CpufreqGovernor
        | TuneParam::CpufreqEpp
        | TuneParam::PpdProfile
        | TuneParam::AcpiPlatformProfile
        | TuneParam::NpuPowerMode => {
            let opts = app.discrete_options(param);
            if opts.is_empty() {
                "—".to_string()
            } else {
                opts.join(" / ")
            }
        }
    }
}

pub(in crate::tui) fn param_bounds_summary(
    app: &App,
    param: TuneParam,
    hw: &HardwareContext,
) -> String {
    let mut base = param_base_bounds_summary(app, param, hw);
    if let Some(&cap) = app.board_caps.get(&param) {
        base.push_str(&format!(" · {}", format_board_cap(param, cap)));
    }
    base
}

pub(super) fn tune_param_live_style(param: TuneParam, live: Option<TuneValue>) -> Style {
    match (param, live) {
        (
            TuneParam::CoAll | TuneParam::CoCore(_) | TuneParam::CoIgpu | TuneParam::Shaper { .. },
            Some(TuneValue::Int(v)),
        ) => Style::default()
            .fg(margin_color(v as i16))
            .add_modifier(Modifier::BOLD),
        (
            TuneParam::PboPpt
            | TuneParam::ApuStapm
            | TuneParam::ApuFast
            | TuneParam::ApuSlow
            | TuneParam::ApuApuSlow
            | TuneParam::ApuPowerMode,
            Some(_),
        ) => Style::default()
            .fg(palette::CYAN)
            .add_modifier(Modifier::BOLD),
        (
            TuneParam::PboTdc | TuneParam::PboEdc | TuneParam::ApuTdcSoc | TuneParam::ApuEdcSoc,
            Some(_),
        ) => Style::default()
            .fg(palette::TEAL)
            .add_modifier(Modifier::BOLD),
        (TuneParam::ApuStapmTime | TuneParam::ApuSlowTime | TuneParam::PboScalar, Some(_)) => {
            Style::default()
                .fg(palette::PURPLE)
                .add_modifier(Modifier::BOLD)
        }
        (
            TuneParam::PboTctl | TuneParam::ApuSkinTemp | TuneParam::ApuDgpuSkinTemp,
            Some(TuneValue::Int(c)),
        ) => {
            let col = if c >= 90 {
                palette::ORANGE
            } else {
                palette::YELLOW
            };
            Style::default().fg(col).add_modifier(Modifier::BOLD)
        }
        (TuneParam::PboFmax | TuneParam::CpufreqMaxMhz, Some(_)) => Style::default()
            .fg(palette::GREEN)
            .add_modifier(Modifier::BOLD),
        (TuneParam::CpufreqBoost | TuneParam::CpuSmt, Some(TuneValue::Int(v))) => Style::default()
            .fg(if v == 1 {
                palette::GREEN
            } else {
                palette::YELLOW
            })
            .add_modifier(Modifier::BOLD),
        (
            TuneParam::CpufreqGovernor
            | TuneParam::CpufreqEpp
            | TuneParam::PpdProfile
            | TuneParam::AcpiPlatformProfile
            | TuneParam::NpuPowerMode,
            Some(_),
        ) => Style::default()
            .fg(palette::CYAN)
            .add_modifier(Modifier::BOLD),
        _ => Style::default().fg(palette::MUTED),
    }
}

pub(super) fn format_staged_cell(
    app: &App,
    hw: &HardwareContext,
    param: TuneParam,
    staged_val: Option<TuneValue>,
    is_selected: bool,
) -> Cell<'static> {
    if let Some(sv) = staged_val {
        let exceeds = app.param_exceeds_soft_limit(param, sv, hw);
        let exceeds_cap = app
            .board_caps
            .get(&param)
            .is_some_and(|&cap| sv.as_int().is_some_and(|v| v > cap as i32));
        let suffix = if exceeds && !app.allow_extreme {
            " [!soft]"
        } else if exceeds_cap {
            " [!cap]"
        } else if exceeds {
            " [EXT]"
        } else {
            " *"
        };
        let col = if exceeds && !app.allow_extreme {
            palette::RED
        } else if exceeds_cap {
            palette::YELLOW
        } else {
            palette::ORANGE
        };
        Cell::from(format!(
            "→ {}{suffix}",
            format_tune_value_for(app, param, sv)
        ))
        .style(Style::default().fg(col).add_modifier(Modifier::BOLD))
    } else if let Some(&cap) = app.board_caps.get(&param) {
        Cell::from(format!("· {}", format_board_cap(param, cap))).style(
            Style::default()
                .fg(palette::ORANGE)
                .add_modifier(Modifier::BOLD),
        )
    } else if is_selected {
        Cell::from("←/→ adjust").style(Style::default().fg(palette::CYAN))
    } else {
        Cell::from("·").style(Style::default().fg(palette::DIM))
    }
}

pub(super) fn locate_selected_row_and_scroll(
    tune_rows: &[TuneRow],
    selected_section: Option<&str>,
    clamped_sel: usize,
    visible_rows: usize,
) -> usize {
    let mut selected_row_idx = 0usize;
    let mut seen_params = 0usize;
    for (row_idx, row) in tune_rows.iter().enumerate() {
        if let Some(target_sec) = selected_section {
            if let TuneRow::SectionHeader { section_id, .. } = row {
                if section_id == target_sec {
                    selected_row_idx = row_idx;
                    break;
                }
            }
        } else if matches!(row, TuneRow::Param(_)) {
            if seen_params == clamped_sel {
                selected_row_idx = row_idx;
                break;
            }
            seen_params += 1;
        }
    }

    if tune_rows.len() <= visible_rows {
        0
    } else {
        let desired = selected_row_idx.saturating_sub(visible_rows / 2);
        desired.min(tune_rows.len().saturating_sub(visible_rows))
    }
}
