//! Automated Curve Optimizer undervolt sweep runner and report formatter.
//!
//! Steps through a sequence of all-core Curve Optimizer offsets (e.g. `0, -10, -15, -20, -25, -30`),
//! runs either the built-in deterministic all-core stress workload or a user-supplied benchmark
//! command at each step, samples live PM table telemetry (Tctl, PPT), all-core CPU clocks, and
//! kernel MCE counters, and produces a structured comparison report / Markdown table.

mod format;
mod runner;
#[cfg(test)]
mod tests;

use super::{
    BenchWorkload, MAX_DURATION_PER_CORE_SECS, MIN_DURATION_PER_CORE_SECS, MIN_SAMPLE_INTERVAL_MS,
};
use crate::error::{Error, Result};
use crate::hw::identity::HardwareContext;
use crate::ops::co;
use crate::transport::SmuTransport;
use crate::types::PlannedOp;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

pub use format::format_sweep_markdown;
pub use runner::run_undervolt_sweep;

/// Format a duration in seconds as `Xm YYs` (e.g. `4m 05s`), handling 59.6s -> `1m 00s`.
pub fn format_duration_mm_ss(secs: f64) -> String {
    let clamped = secs.max(0.0);
    let mins = (clamped / 60.0).floor() as u64;
    let rem = (clamped % 60.0).round() as u64;
    if rem == 60 {
        format!("{}m 00s", mins + 1)
    } else {
        format!("{mins}m {rem:02}s")
    }
}

/// Format a per-core Curve Optimizer map as a compact `C0:-25, C1:-28, ...` summary.
pub fn format_per_core_curve(curve: &BTreeMap<u32, i32>) -> String {
    curve
        .iter()
        .map(|(c, m)| format!("C{c}:{m:+}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Finish a sweep before reporting its result. Even keep-last-passed needs a
/// recovery plan when the first step fails or the selected CO cannot be applied.
/// Returns whether this final operation succeeded, independently of workload results.
pub fn finish_sweep(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    report: &mut SweepReport,
    keep_last_passed: bool,
    allow_extreme: bool,
    rollback: &crate::session::ConfirmationRollback,
) -> bool {
    let keep_error =
        if keep_last_passed && report.per_core && !report.recommended_per_core.is_empty() {
            let updates: Vec<(u32, i32)> = report
                .recommended_per_core
                .iter()
                .map(|(&c, &m)| (c, m))
                .collect();
            match co::set_co_cores(transport, hw, &updates, allow_extreme, false) {
                Ok(_) => {
                    report.restored_state = Some(format!(
                        "kept per-core CO [{}]",
                        format_per_core_curve(&report.recommended_per_core)
                    ));
                    return true;
                }
                Err(error) => {
                    report.passed = false;
                    Some(format!("failed to apply per-core CO: {error}"))
                }
            }
        } else {
            match report.last_passed_co.filter(|_| keep_last_passed) {
                Some(co) => match co::set_co_all(transport, hw, co, allow_extreme, false) {
                    Ok(_) => {
                        report.restored_state = Some(format!("kept deepest passing CO {co:+}"));
                        return true;
                    }
                    Err(error) => {
                        report.passed = false;
                        Some(format!("failed to apply CO {co:+}: {error}"))
                    }
                },
                None => None,
            }
        };
    let result = rollback.restore(transport, hw);
    let completed = keep_error.is_none() && result.is_ok();
    let restore = match result {
        Ok(()) => "restored pre-sweep CPU Curve Optimizer settings".to_owned(),
        Err(error) => {
            report.passed = false;
            format!("failed to restore pre-sweep CPU Curve Optimizer settings: {error}")
        }
    };
    report.restored_state = Some(match keep_error {
        Some(error) => format!("{error}; {restore}"),
        None => restore,
    });
    completed
}

/// Maximum number of CO steps allowed in a single sweep run.
pub const MAX_SWEEP_STEPS: usize = 64;
/// Default built-in all-core stress duration per CO step (seconds).
pub const DEFAULT_SWEEP_DURATION_SECS: u64 = 30;
/// Default cooldown wait between CO steps (seconds).
pub const DEFAULT_SWEEP_COOLDOWN_SECS: u64 = 3;
/// Maximum allowed cooldown wait between CO steps (seconds).
pub const MAX_SWEEP_COOLDOWN_SECS: u64 = 300;
/// Default telemetry/progress polling interval during sweep (milliseconds).
pub const DEFAULT_SWEEP_INTERVAL_MS: u64 = 500;

/// Workload executed at each Curve Optimizer step during a sweep.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SweepWorkload {
    /// Built-in zero-dependency, self-verifying all-core stress workload.
    BuiltIn {
        workload: BenchWorkload,
        duration_secs: u64,
        /// Number of worker threads (`None` = all logical CPUs).
        threads: Option<usize>,
    },
    /// User-supplied shell command string executed via `sh -c`.
    ShellCommand { command: String },
    /// User-supplied direct program + arguments executed without a shell.
    Command { program: String, args: Vec<String> },
}

impl SweepWorkload {
    /// Human-readable description of the workload for tables and reports.
    pub fn label(&self, logical_cpus: usize) -> String {
        self.label_with_mem(logical_cpus, None)
    }

    /// Human-readable description of the workload, including memory footprint for `Memory` workloads.
    pub fn label_with_mem(&self, logical_cpus: usize, memory_percent: Option<u8>) -> String {
        match self {
            Self::BuiltIn {
                workload,
                duration_secs,
                threads,
            } => {
                let n = threads.unwrap_or(logical_cpus.max(1));
                if *workload == BenchWorkload::Memory {
                    let mem_tag = super::format_memory_footprint_label(n, memory_percent);
                    format!(
                        "built-in all-core {workload} ({duration_secs}s, {n} thread(s), {mem_tag})"
                    )
                } else {
                    format!("built-in all-core {workload} ({duration_secs}s, {n} thread(s))")
                }
            }
            Self::ShellCommand { command } => command.trim().to_string(),
            Self::Command { program, args } => {
                if args.is_empty() {
                    program.clone()
                } else {
                    format!("{program} {}", args.join(" "))
                }
            }
        }
    }

    /// Expected per-step target duration in seconds when known (built-in workload).
    pub fn target_duration_secs(&self) -> Option<u64> {
        match self {
            Self::BuiltIn { duration_secs, .. } => Some(*duration_secs),
            Self::ShellCommand { .. } | Self::Command { .. } => None,
        }
    }
}

/// Configuration for an automated Curve Optimizer undervolt sweep.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SweepConfig {
    /// Ordered all-core Curve Optimizer offsets to test (e.g. `[0, -10, -15, -20, -25, -30]`).
    pub steps: Vec<i32>,
    /// Stress workload or custom user command executed at each step.
    pub workload: SweepWorkload,
    /// Telemetry and progress sampling interval in milliseconds (`>= 100`).
    pub sample_interval_ms: u64,
    /// Cooldown delay in seconds between consecutive CO steps (`0..=300`).
    pub cooldown_secs: u64,
    /// Permit CO offsets beyond the conservative soft floor (hard silicon bounds still enforced).
    pub allow_extreme: bool,
    /// Forward external command stdout/stderr directly to the terminal instead of capturing it.
    pub inherit_cmd_output: bool,
    /// When true, test each core individually per step and automatically back off failing cores
    /// while deeper offsets continue on remaining healthy cores.
    #[serde(default)]
    pub per_core: bool,
    /// When true, automatically refine in 1-unit increments between the last passing CO
    /// and first failing CO whenever the coarse step gap is > 1.
    #[serde(default)]
    pub refine_step_one: bool,
    /// When true, run continuous all-core bursts (with 0.5s idle gaps between bursts),
    /// backing off any failing core by +1 toward 0 while keeping all cores running until
    /// stopped by the user, tracking live stability duration and baseline-vs-final throughput.
    #[serde(default)]
    pub soak: bool,
    /// Optional target percentage of available system RAM (`1..=75`) for the `Memory` workload.
    /// `None` uses the built-in safe default (`32 MiB/worker` for multi-threaded runs).
    #[serde(default)]
    pub memory_percent: Option<u8>,
}

/// Compute intermediate 1-unit refinement steps strictly between `passed_co` and `failed_co`.
///
/// For example, `fine_steps_between(-25, -30)` returns `[-26, -27, -28, -29]`.
pub fn fine_steps_between(passed_co: i32, failed_co: i32) -> Vec<i32> {
    let diff = failed_co - passed_co;
    if diff.abs() <= 1 {
        return Vec::new();
    }
    let dir = diff.signum();
    let mut out = Vec::with_capacity((diff.abs() - 1) as usize);
    let mut cur = passed_co + dir;
    while cur != failed_co {
        out.push(cur);
        cur += dir;
    }
    out
}

/// Outcome of a single CO step in an undervolt sweep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SweepStepStatus {
    /// Workload finished cleanly with zero MCEs and zero compute/exit errors.
    Passed,
    /// One or more hardware MCE / EDAC / kernel log errors were detected during the step.
    FailedMce,
    /// Built-in deterministic stress workload detected silent computational corruption.
    FailedCompute,
    /// External user command exited with a non-zero status or could not be executed.
    FailedCommand,
    /// Applying the CO offset via SMU failed before the workload started.
    FailedApply,
    /// Step was interrupted via `stop_flag` (e.g. Ctrl-C).
    Cancelled,
}

impl SweepStepStatus {
    /// Canonical lowercase kebab-case identifier.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "pass",
            Self::FailedMce => "fail-mce",
            Self::FailedCompute => "fail-compute",
            Self::FailedCommand => "fail-cmd",
            Self::FailedApply => "fail-apply",
            Self::Cancelled => "cancelled",
        }
    }

    /// Compact human-readable status cell for terminal and Markdown tables.
    pub fn table_label(self, exit_code: Option<i32>) -> String {
        match self {
            Self::Passed => "pass".into(),
            Self::FailedMce => "fail (MCE)".into(),
            Self::FailedCompute => "fail (compute)".into(),
            Self::FailedCommand => match exit_code {
                Some(code) => format!("fail (exit {code})"),
                None => "fail (cmd)".into(),
            },
            Self::FailedApply => "fail (SMU)".into(),
            Self::Cancelled => "cancelled".into(),
        }
    }
}

impl fmt::Display for SweepStepStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Execution phase reported in live [`SweepProgress`] callbacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SweepPhase {
    Applying,
    Running,
    Cooldown,
}

impl SweepPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Applying => "applying",
            Self::Running => "running",
            Self::Cooldown => "cooldown",
        }
    }
}

/// Live progress update emitted to `on_progress` during an undervolt sweep.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SweepProgress {
    pub step_index: usize,
    pub total_steps: usize,
    pub co_margin: i32,
    pub phase: SweepPhase,
    pub elapsed_secs: f64,
    pub target_secs: Option<u64>,
    pub latest_all_core_mhz: Option<f32>,
    pub latest_temp_c: Option<f32>,
    pub latest_power_w: Option<f32>,
    #[serde(default)]
    pub per_core_curve: BTreeMap<u32, i32>,
    #[serde(default)]
    pub stable_secs: Option<f64>,
    /// Optional event line emitted when a soak burst fails / backs off / resets stability
    /// so CLI can preserve the error line and TUI/GUI can display a live event log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_note: Option<String>,
}

/// Measured result for one Curve Optimizer offset step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SweepStepResult {
    pub step_index: usize,
    pub co_margin: i32,
    pub status: SweepStepStatus,
    pub exit_code: Option<i32>,
    pub duration_secs: f64,
    pub iterations: Option<u64>,
    pub peak_temp_c: Option<f32>,
    pub avg_temp_c: Option<f32>,
    pub peak_all_core_mhz: Option<f32>,
    pub avg_all_core_mhz: Option<f32>,
    pub peak_power_w: Option<f32>,
    pub avg_power_w: Option<f32>,
    pub mce_delta_corrected: u64,
    pub mce_delta_uncorrected: u64,
    pub new_mce_lines: Vec<String>,
    pub error: Option<String>,
}

/// Aggregated report returned by [`run_undervolt_sweep`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SweepReport {
    pub cpu_brand: Option<String>,
    pub codename: String,
    pub workload_label: String,
    pub total_duration_secs: f64,
    pub passed: bool,
    pub cancelled: bool,
    pub dmesg_readable: bool,
    pub last_passed_co: Option<i32>,
    #[serde(default)]
    pub per_core: bool,
    #[serde(default)]
    pub recommended_per_core: BTreeMap<u32, i32>,
    #[serde(default)]
    pub soak_stable_secs: Option<f64>,
    #[serde(default)]
    pub baseline_perf_iter_s: Option<f64>,
    #[serde(default)]
    pub final_perf_iter_s: Option<f64>,
    #[serde(default)]
    pub perf_delta_pct: Option<f64>,
    pub restored_state: Option<String>,
    pub results: Vec<SweepStepResult>,
}

/// Compute `(baseline_iter_s, final_iter_s, delta_pct)` from passing built-in sweep steps.
pub fn compute_perf_summary(
    results: &[SweepStepResult],
) -> (Option<f64>, Option<f64>, Option<f64>) {
    let rate = |r: &SweepStepResult| -> Option<f64> {
        let iters = r.iterations.filter(|&n| n > 0)?;
        if r.duration_secs > 0.05 {
            Some(iters as f64 / r.duration_secs)
        } else {
            None
        }
    };
    let passing: Vec<f64> = results
        .iter()
        .filter(|r| r.status == SweepStepStatus::Passed)
        .filter_map(rate)
        .collect();
    if passing.len() < 2 {
        return (passing.first().copied(), passing.last().copied(), None);
    }
    let base = passing[0];
    let fin = *passing.last().unwrap_or(&base);
    let delta = if base > 0.0 {
        Some(((fin - base) / base) * 100.0)
    } else {
        None
    };
    (Some(base), Some(fin), delta)
}

/// Format a human-readable performance comparison summary (flagging potential clock stretching).
pub fn format_perf_summary(report: &SweepReport) -> Option<String> {
    let (base, fin, delta) = (
        report.baseline_perf_iter_s?,
        report.final_perf_iter_s?,
        report.perf_delta_pct?,
    );
    let stretch = if delta < -2.0 {
        " ⚠ possible clock stretching — consider a more conservative CO"
    } else {
        ""
    };
    Some(format!(
        "{base:.0} → {fin:.0} iter/s ({delta:+.1}%){stretch}"
    ))
}

/// Return a sensible default CO sweep sequence tailored to the CPU's conservative soft floor.
///
/// - Zen 4 / Zen 5 (`soft_min <= -30`): `[0, -10, -15, -20, -25, -30]`
/// - Zen 3 (`soft_min == -25`): `[0, -10, -15, -20, -25]`
pub fn default_co_steps(hw: &HardwareContext) -> Vec<i32> {
    let soft_min = hw.capabilities.co_bounds.map(|b| b.soft_min).unwrap_or(-25);
    [0, -10, -15, -20, -25, -30]
        .into_iter()
        .filter(|&v| v >= soft_min)
        .collect()
}

/// Parse a comma-separated list of signed Curve Optimizer offsets (e.g. `"0,-15,-20,-25,-30"`),
/// preserving order and rejecting empty lists, invalid integers, or duplicate values.
pub fn parse_co_steps(spec: &str) -> Result<Vec<i32>> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidInput(
            "CO step list cannot be empty (e.g. --steps 0,-10,-15,-20,-25,-30)".into(),
        ));
    }

    let mut steps = Vec::new();
    for raw in trimmed.split(',') {
        let item = raw.trim();
        if item.is_empty() {
            return Err(Error::InvalidInput(format!(
                "empty entry in CO step list '{spec}'"
            )));
        }
        let val = item.parse::<i32>().map_err(|_| {
            Error::InvalidInput(format!(
                "invalid CO offset '{item}' in '{spec}' (expected signed integer, e.g. -20)"
            ))
        })?;
        if steps.contains(&val) {
            return Err(Error::InvalidInput(format!(
                "duplicate CO offset {val} in step list '{spec}'"
            )));
        }
        steps.push(val);
    }

    if steps.len() > MAX_SWEEP_STEPS {
        return Err(Error::OutOfBounds {
            field: "steps".into(),
            value: steps.len().to_string(),
            bounds: format!("1..={MAX_SWEEP_STEPS}"),
        });
    }

    Ok(steps)
}

/// Generate an inclusive CO offset sequence walking from `start` toward `end` by `step`.
///
/// Both positive (`5`) and signed (`-5`) step values are accepted; the direction is
/// inferred from `start -> end`. If `(end - start)` is not evenly divisible by `step`,
/// `end` is appended as the final step.
pub fn build_co_range(start: i32, end: i32, step: i32) -> Result<Vec<i32>> {
    if step == 0 {
        return Err(Error::InvalidInput("CO sweep step size cannot be 0".into()));
    }
    if start == end {
        return Ok(vec![start]);
    }

    let mag = step.unsigned_abs() as i64;
    let delta: i64 = if end < start { -mag } else { mag };
    let mut steps = Vec::new();
    let mut cur = start as i64;
    let target = end as i64;

    loop {
        steps.push(cur as i32);
        if steps.len() > MAX_SWEEP_STEPS {
            return Err(Error::OutOfBounds {
                field: "steps".into(),
                value: steps.len().to_string(),
                bounds: format!("1..={MAX_SWEEP_STEPS}"),
            });
        }
        if cur == target {
            break;
        }
        let next = cur + delta;
        if (delta < 0 && next < target) || (delta > 0 && next > target) {
            cur = target;
        } else {
            cur = next;
        }
    }

    Ok(steps)
}

/// Validate `config` against `hw` (capabilities, CO bounds, workload settings) and
/// return the planned SMU all-core CO operations for every step without touching hardware.
pub fn validate_sweep_config(
    transport: &dyn SmuTransport,
    config: &SweepConfig,
    hw: &HardwareContext,
) -> Result<Vec<PlannedOp>> {
    if config.inherit_cmd_output && !matches!(config.workload, SweepWorkload::BuiltIn { .. }) {
        runner::check_inherited_terminal(libc::STDOUT_FILENO)?;
        runner::check_inherited_terminal(libc::STDERR_FILENO)?;
    }
    if config.steps.is_empty() || config.steps.len() > MAX_SWEEP_STEPS {
        return Err(Error::OutOfBounds {
            field: "steps".into(),
            value: config.steps.len().to_string(),
            bounds: format!("1..={MAX_SWEEP_STEPS}"),
        });
    }

    if config.sample_interval_ms < MIN_SAMPLE_INTERVAL_MS {
        return Err(Error::OutOfBounds {
            field: "sample_interval_ms".into(),
            value: config.sample_interval_ms.to_string(),
            bounds: format!(">={MIN_SAMPLE_INTERVAL_MS} ms"),
        });
    }

    if config.cooldown_secs > MAX_SWEEP_COOLDOWN_SECS {
        return Err(Error::OutOfBounds {
            field: "cooldown_secs".into(),
            value: config.cooldown_secs.to_string(),
            bounds: format!("0..={MAX_SWEEP_COOLDOWN_SECS} s"),
        });
    }

    match &config.workload {
        SweepWorkload::BuiltIn {
            duration_secs,
            threads,
            ..
        } => {
            if !(MIN_DURATION_PER_CORE_SECS..=MAX_DURATION_PER_CORE_SECS).contains(duration_secs) {
                return Err(Error::OutOfBounds {
                    field: "duration_secs".into(),
                    value: duration_secs.to_string(),
                    bounds: format!(
                        "{MIN_DURATION_PER_CORE_SECS}..={MAX_DURATION_PER_CORE_SECS} s"
                    ),
                });
            }
            if let Some(t) = threads {
                let max_threads = hw.topology.logical_cpus.max(1) * 2;
                if *t == 0 || *t > max_threads {
                    return Err(Error::OutOfBounds {
                        field: "threads".into(),
                        value: t.to_string(),
                        bounds: format!("1..={max_threads}"),
                    });
                }
            }
        }
        SweepWorkload::ShellCommand { command } => {
            if command.trim().is_empty() {
                return Err(Error::InvalidInput(
                    "custom benchmark command (--cmd) cannot be empty".into(),
                ));
            }
        }
        SweepWorkload::Command { program, .. } => {
            if program.trim().is_empty() {
                return Err(Error::InvalidInput(
                    "custom benchmark program cannot be empty".into(),
                ));
            }
        }
    }

    if let Some(pct) = config.memory_percent {
        if pct == 0 || pct > super::MAX_MEMORY_PERCENT {
            return Err(Error::OutOfBounds {
                field: "mem-percent".into(),
                value: format!("{pct}%"),
                bounds: format!("1..={}%", super::MAX_MEMORY_PERCENT),
            });
        }
    }

    let mut planned = Vec::with_capacity(config.steps.len());
    for &margin in &config.steps {
        if config.per_core || config.soak {
            // Verify per-core CO opcode support upfront.
            let _ = co::set_co_cores(transport, hw, &[(0, margin)], config.allow_extreme, true)?;
        }
        // Plan all-core CO ops so confirmation shows all cores and rollback restores every core.
        let step_ops = co::set_co_all(transport, hw, margin, config.allow_extreme, true)?;
        planned.extend(step_ops);
    }

    Ok(planned)
}
