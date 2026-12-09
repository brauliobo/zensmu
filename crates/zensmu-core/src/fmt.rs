//! Pure formatting and telemetry calculation helpers shared across CLI, TUI, and GUI.

/// Format a signed integer with an explicit `+` prefix for positive values.
pub fn format_signed(v: i32) -> String {
    if v > 0 {
        format!("+{v}")
    } else {
        v.to_string()
    }
}

/// Format a slice of Linux logical CPU IDs as a comma-separated list (e.g. `"0,8"`).
pub fn format_cpu_list(cpus: &[u32]) -> String {
    cpus.iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

/// Format an optional `(first, second)` metric pair (e.g. average/peak) with unit and fallback.
pub fn format_opt_pair(
    first: Option<f32>,
    second: Option<f32>,
    decimals: usize,
    sep: &str,
    unit: &str,
    empty: &str,
) -> String {
    match (first, second) {
        (Some(a), Some(b)) => format!("{a:.decimals$}{sep}{b:.decimals$} {unit}"),
        (Some(a), None) => format!("{a:.decimals$} {unit}"),
        (None, Some(b)) => format!("{b:.decimals$} {unit}"),
        (None, None) => empty.into(),
    }
}

/// Compute a safe normalized utilization ratio in `0.0..=1.0`.
pub fn gauge_ratio(value: Option<f32>, limit: Option<f32>) -> f64 {
    match (value, limit) {
        (Some(v), Some(lim)) if v.is_finite() && lim.is_finite() && lim > 0.0 => {
            f64::from((v / lim).clamp(0.0, 1.0))
        }
        _ => 0.0,
    }
}

/// Compute a rounded utilization percentage (`0..=999`, or `None` if unavailable).
pub fn gauge_percent(value: Option<f32>, limit: Option<f32>) -> Option<u16> {
    match (value, limit) {
        (Some(v), Some(lim)) if v.is_finite() && lim.is_finite() && lim > 0.0 => {
            Some(((v / lim) * 100.0).max(0.0).round().min(999.0) as u16)
        }
        _ => None,
    }
}

/// Classify the UCLK:MCLK memory controller clock ratio (`"1:1 sync"` or `"1:2 div"`).
pub fn format_clock_ratio(uclk: Option<f32>, mclk: Option<f32>) -> Option<&'static str> {
    let (u, m) = (uclk?, mclk?);
    if !u.is_finite() || !m.is_finite() || u <= 0.0 || m <= 0.0 {
        return None;
    }
    let r = m / u;
    if (r - 1.0).abs() < 0.05 {
        Some("1:1 sync")
    } else if (r - 2.0).abs() < 0.08 {
        Some("1:2 div")
    } else {
        None
    }
}

/// Compact UCLK:MCLK badge label (`"UCLK:MCLK 1:1"`, `"UCLK:MCLK 1:2"`, or `"Async"`).
pub fn format_uclk_mclk_badge(uclk: Option<f32>, mclk: Option<f32>) -> Option<&'static str> {
    let (u, m) = (uclk?, mclk?);
    if !u.is_finite() || !m.is_finite() || u <= 0.0 || m <= 0.0 {
        return None;
    }
    Some(if (u - m).abs() < 25.0 {
        "UCLK:MCLK 1:1"
    } else if (u * 2.0 - m).abs() < 50.0 {
        "UCLK:MCLK 1:2"
    } else {
        "Async"
    })
}
