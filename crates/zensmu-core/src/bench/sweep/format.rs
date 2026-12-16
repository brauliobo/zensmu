use super::SweepReport;
use crate::fmt::{format_opt_pair, format_signed};
use std::fmt::Write as _;

fn fmt_peak_avg(peak: Option<f32>, avg: Option<f32>, unit: &str) -> String {
    format_opt_pair(peak, avg, 1, " / ", unit, "n/a")
}

fn fmt_mhz(mhz: Option<f32>) -> String {
    match mhz {
        Some(m) => format!("{m:.0} MHz"),
        None => "n/a".into(),
    }
}

fn fmt_co(co: i32) -> String {
    if co == 0 {
        "0 (stock)".into()
    } else {
        format_signed(co)
    }
}

fn fmt_mce(ce: u64, ue: u64, log_lines: usize) -> String {
    if ce == 0 && ue == 0 && log_lines == 0 {
        "0".into()
    } else if log_lines > 0 && ce == 0 && ue == 0 {
        format!("{log_lines} log")
    } else {
        format!("+{ce} CE / +{ue} UE")
    }
}

/// Render a GitHub-Flavored Markdown comparison table for an undervolt sweep report.
pub fn format_sweep_markdown(report: &SweepReport) -> String {
    let mut out = String::new();
    let title = match report.cpu_brand.as_deref() {
        Some(brand) if !brand.is_empty() => format!("{brand} ({})", report.codename),
        _ => report.codename.clone(),
    };

    let _ = writeln!(out, "### Undervolt Sweep — {title}");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "- **Workload:** `{}`",
        report.workload_label.replace('`', "'")
    );
    let _ = writeln!(
        out,
        "- **Total duration:** {:.1}s | **Kernel MCE log:** {}",
        report.total_duration_secs,
        if report.dmesg_readable {
            "readable"
        } else {
            "unreadable"
        }
    );
    if let Some(best) = report.last_passed_co {
        let _ = writeln!(out, "- **Deepest passing CO:** `{best}`");
    }
    if report.per_core && !report.recommended_per_core.is_empty() {
        let _ = writeln!(
            out,
            "- **Recommended per-core CO:** `{}`",
            super::format_per_core_curve(&report.recommended_per_core)
        );
    }
    if let Some(stable) = report.soak_stable_secs {
        let mins = (stable / 60.0).floor() as u64;
        let secs = (stable % 60.0).round() as u64;
        let _ = writeln!(
            out,
            "- **Error-free stability window:** `{mins}m {secs:02}s`"
        );
    }
    if let Some(perf) = super::format_perf_summary(report) {
        let _ = writeln!(out, "- **Performance (baseline → final):** {perf}");
    }
    if let Some(ref restored) = report.restored_state {
        let _ = writeln!(out, "- **Post-sweep state:** {restored}");
    }

    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "| {} | Status | Tctl peak / avg | Avg all-core clock | PPT peak / avg | Duration | MCEs |",
        if report.per_core {
            "CO (per-core)"
        } else {
            "CO (all-core)"
        }
    );
    let _ = writeln!(out, "| --- | --- | --- | --- | --- | --- | --- |");

    for r in &report.results {
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} | {} | {:.1}s | {} |",
            fmt_co(r.co_margin),
            r.status.table_label(r.exit_code),
            fmt_peak_avg(r.peak_temp_c, r.avg_temp_c, "°C"),
            fmt_mhz(r.avg_all_core_mhz),
            fmt_peak_avg(r.peak_power_w, r.avg_power_w, "W"),
            r.duration_secs,
            fmt_mce(
                r.mce_delta_corrected,
                r.mce_delta_uncorrected,
                r.new_mce_lines.len()
            ),
        );
    }

    let failures: Vec<_> = report
        .results
        .iter()
        .filter(|r| r.error.is_some() || !r.new_mce_lines.is_empty())
        .collect();
    if !failures.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "**Notes / Failures:**");
        for r in failures {
            if let Some(ref err) = r.error {
                let _ = writeln!(out, "- CO `{}`: {err}", r.co_margin);
            }
            for line in &r.new_mce_lines {
                let _ = writeln!(out, "  - MCE: `{line}`");
            }
        }
    }

    out
}
