use super::mce::{diff_mce_lines, read_mce_counters};
use super::system::{
    find_hwmon_vcore_path, pin_current_thread_to_cpu, read_cpu_freq_mhz, read_hwmon_voltage_v,
    update_max, update_min,
};
use super::workload::{run_workload_batch, CACHE_BUFFER_WORDS};
use super::{
    validate_bench_config, BenchConfig, BenchProgress, BenchReport, BenchWorkload, CoreBenchResult,
    CoreBenchStatus,
};
use crate::error::{Error, Result};
use crate::hw::identity::HardwareContext;
use crate::ops::pm_table;
use crate::transport::SmuTransport;
use std::hint::black_box;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

/// Responsive sleep slice for coordinator polling (milliseconds).
const POLL_SLICE_MS: u64 = 25;

/// Poll interval while waiting for a newly spawned worker thread to pin to its target CPU.
const WORKER_READY_POLL_MS: u64 = 5;

/// Brief spinup delay after the worker is pinned before taking the first telemetry sample
/// so `amd-pstate` can ramp out of C6 idle before progress output is emitted.
const INITIAL_SAMPLE_WARMUP_MS: u64 = 75;

enum WorkerOutcome {
    Completed,
    PinError(Error),
    ComputeError(String),
}

/// Infrastructure failure for a target without a completed result.
#[derive(Debug)]
pub struct BenchWorkerFailure {
    pub core_index: u32,
    pub logical_cpu: u32,
    pub error: Error,
}

impl BenchWorkerFailure {
    fn new(core_index: u32, logical_cpu: u32, operation: &str, source: std::io::Error) -> Self {
        Self {
            core_index,
            logical_cpu,
            error: Error::Io {
                path: format!(
                    "{operation} benchmark worker for physical core {core_index} (logical CPU {logical_cpu})"
                ),
                source,
            },
        }
    }
}

/// Execute the Per-Core Curve Optimizer stability tester / core-cycler.
///
/// Validates `config`, then iterates over `1..=config.passes` and each target
/// core. For each core, pins a dedicated stress worker thread to that core's
/// first Linux logical CPU via `sched_setaffinity`, samples telemetry at
/// `config.sample_interval_ms`, invokes `on_progress`, detects MCE/EDAC/dmesg
/// deltas before and after the core run, and stops promptly when `stop_flag` is
/// set or when `config.stop_on_error` triggers on a failure.
/// Worker spawn, affinity, and panic failures return infrastructure errors, not test failures.
pub fn run_core_cycler<F>(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    config: &BenchConfig,
    stop_flag: &Arc<AtomicBool>,
    on_progress: F,
) -> Result<BenchReport>
where
    F: FnMut(&BenchProgress),
{
    let (report, worker_failure) =
        run_core_cycler_with_partial_report(transport, hw, config, stop_flag, on_progress)?;
    match worker_failure {
        Some(failure) => Err(failure.error),
        None => Ok(report),
    }
}

/// Execute the core-cycler, retaining measured results if a subsequent worker fails.
///
/// A worker infrastructure failure is returned alongside the partial report, not
/// counted as a measured core failure. Invalid configuration still returns `Err`.
pub fn run_core_cycler_with_partial_report<F>(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    config: &BenchConfig,
    stop_flag: &Arc<AtomicBool>,
    on_progress: F,
) -> Result<(BenchReport, Option<BenchWorkerFailure>)>
where
    F: FnMut(&BenchProgress),
{
    run_core_cycler_with_worker(
        transport,
        hw,
        config,
        stop_flag,
        on_progress,
        pin_current_thread_to_cpu,
        run_workload_batch,
    )
}

pub(super) fn run_core_cycler_with_worker<F, P, W>(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    config: &BenchConfig,
    stop_flag: &Arc<AtomicBool>,
    mut on_progress: F,
    pin_worker: P,
    run_batch: W,
) -> Result<(BenchReport, Option<BenchWorkerFailure>)>
where
    F: FnMut(&BenchProgress),
    P: Fn(u32) -> Result<()> + Copy + Send + 'static,
    W: Fn(BenchWorkload, &mut [u64], u64) -> std::result::Result<u64, String>
        + Clone
        + Send
        + 'static,
{
    let targets = validate_bench_config(config, hw)?;
    let suite_start = Instant::now();
    let vcore_path = find_hwmon_vcore_path();

    let total_expected = targets.len().saturating_mul(config.passes as usize);
    let mut results = Vec::with_capacity(total_expected);
    let mut failed_cores: Vec<u32> = Vec::new();
    let mut passes_completed = 0u32;
    let mut cancelled = false;
    let mut aborted_on_error = false;
    let mut any_dmesg_readable = false;
    let mut worker_failure = None;

    let target_duration = Duration::from_secs(config.duration_per_core_secs);
    let sample_interval = Duration::from_millis(config.sample_interval_ms);
    let poll_slice = Duration::from_millis(POLL_SLICE_MS);
    let total_cores = targets.len();

    'passes: for pass in 1..=config.passes {
        if stop_flag.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }

        let mut pass_finished_all_cores = true;

        for (core_pos, &(core_index, logical_cpu)) in targets.iter().enumerate() {
            if stop_flag.load(Ordering::Relaxed) {
                cancelled = true;
                pass_finished_all_cores = false;
                break;
            }

            let mce_before = read_mce_counters();
            any_dmesg_readable |= mce_before.dmesg_readable;

            let core_stop = Arc::new(AtomicBool::new(false));
            let iterations = Arc::new(AtomicU64::new(0));
            let worker_ready = Arc::new(AtomicBool::new(false));

            let w_core_stop = Arc::clone(&core_stop);
            let w_global_stop = Arc::clone(stop_flag);
            let w_iterations = Arc::clone(&iterations);
            let w_ready = Arc::clone(&worker_ready);
            let run_batch = run_batch.clone();
            let workload = config.workload;

            let worker_handle = match thread::Builder::new()
                .name(format!("zensmu-bench-c{core_index}"))
                .spawn(move || {
                    if let Err(err) = pin_worker(logical_cpu) {
                        return WorkerOutcome::PinError(err);
                    }

                    let mut cache_buf = match workload {
                        BenchWorkload::Cache | BenchWorkload::Mixed => {
                            vec![0u64; CACHE_BUFFER_WORDS]
                        }
                        BenchWorkload::Integer | BenchWorkload::FloatingPoint => Vec::new(),
                    };

                    w_ready.store(true, Ordering::Release);

                    let mut batch_idx = 0u64;
                    while !w_core_stop.load(Ordering::Relaxed)
                        && !w_global_stop.load(Ordering::Relaxed)
                    {
                        match run_batch(workload, &mut cache_buf, batch_idx) {
                            Ok(digest) => {
                                black_box(digest);
                                batch_idx = batch_idx.wrapping_add(1);
                                w_iterations.fetch_add(1, Ordering::Relaxed);
                            }
                            Err(msg) => return WorkerOutcome::ComputeError(msg),
                        }
                    }

                    WorkerOutcome::Completed
                })
            {
                Ok(handle) => handle,
                Err(source) => {
                    worker_failure =
                        Some(BenchWorkerFailure::new(core_index, logical_cpu, "spawn", source));
                    break 'passes;
                }
            };

            let ready_poll = Duration::from_millis(WORKER_READY_POLL_MS);
            // Thread completion, unlike a flag set by the workload, also covers unwinding.
            while !worker_ready.load(Ordering::Acquire)
                && !worker_handle.is_finished()
                && !stop_flag.load(Ordering::Relaxed)
            {
                thread::sleep(ready_poll);
            }

            let core_start = Instant::now();
            let initial_warmup = Duration::from_millis(INITIAL_SAMPLE_WARMUP_MS)
                .min(sample_interval)
                .min(target_duration);
            while core_start.elapsed() < initial_warmup
                && !worker_handle.is_finished()
                && !stop_flag.load(Ordering::Relaxed)
            {
                let left = initial_warmup.saturating_sub(core_start.elapsed());
                if left.is_zero() {
                    break;
                }
                thread::sleep(left.min(poll_slice));
            }

            let mut peak_freq_mhz: Option<f32> = None;
            let mut peak_temp_c: Option<f32> = None;
            let mut peak_power_w: Option<f32> = None;
            let mut min_voltage_v: Option<f32> = None;
            let mut max_voltage_v: Option<f32> = None;

            if !worker_handle.is_finished() {
                loop {
                    let latest_freq_mhz = read_cpu_freq_mhz(logical_cpu);
                    if let Some(mhz) = latest_freq_mhz {
                        update_max(&mut peak_freq_mhz, mhz);
                    }

                    let mut latest_temp_c = None;
                    if let Ok(snap) = pm_table::read_telemetry(transport, hw) {
                        if let Some(tctl) = snap.tctl_value_c {
                            latest_temp_c = Some(tctl);
                            update_max(&mut peak_temp_c, tctl);
                        }
                        if let Some(pwr) = snap.ppt_value_w.or(snap.stapm_value_w) {
                            update_max(&mut peak_power_w, pwr);
                        }
                    }

                    if let Some(volts) = vcore_path.as_deref().and_then(read_hwmon_voltage_v) {
                        update_min(&mut min_voltage_v, volts);
                        update_max(&mut max_voltage_v, volts);
                    }

                    let elapsed = core_start.elapsed();
                    on_progress(&BenchProgress {
                        pass,
                        total_passes: config.passes,
                        core_index,
                        core_pos,
                        total_cores,
                        elapsed_secs: elapsed.as_secs_f64(),
                        target_secs: config.duration_per_core_secs,
                        latest_freq_mhz,
                        latest_temp_c,
                    });

                    if stop_flag.load(Ordering::Relaxed) {
                        cancelled = true;
                        break;
                    }
                    if worker_handle.is_finished() {
                        break;
                    }
                    if elapsed >= target_duration {
                        break;
                    }

                    let remaining_target = target_duration.saturating_sub(elapsed);
                    let sleep_budget = remaining_target.min(sample_interval);
                    let sleep_start = Instant::now();

                    while sleep_start.elapsed() < sleep_budget {
                        if stop_flag.load(Ordering::Relaxed) || worker_handle.is_finished() {
                            break;
                        }
                        let left = sleep_budget.saturating_sub(sleep_start.elapsed());
                        if left.is_zero() {
                            break;
                        }
                        thread::sleep(left.min(poll_slice));
                    }
                }
            } else if stop_flag.load(Ordering::Relaxed) {
                cancelled = true;
            }

            core_stop.store(true, Ordering::Release);

            let worker_outcome = match worker_handle.join() {
                Ok(WorkerOutcome::PinError(err)) => {
                    worker_failure = Some(BenchWorkerFailure::new(
                        core_index,
                        logical_cpu,
                        "pin",
                        std::io::Error::other(err),
                    ));
                    break 'passes;
                }
                Ok(outcome) => outcome,
                Err(_) => {
                    worker_failure = Some(BenchWorkerFailure::new(
                        core_index,
                        logical_cpu,
                        "join",
                        std::io::Error::other("benchmark worker thread panicked"),
                    ));
                    break 'passes;
                }
            };

            let duration_secs = core_start.elapsed().as_secs_f64();
            let completed_iters = iterations.load(Ordering::Relaxed);

            let mce_after = read_mce_counters();
            any_dmesg_readable |= mce_after.dmesg_readable;

            let mce_delta_corrected = mce_after
                .corrected_errors
                .saturating_sub(mce_before.corrected_errors);
            let mce_delta_uncorrected = mce_after
                .uncorrected_errors
                .saturating_sub(mce_before.uncorrected_errors);
            let new_mce_lines =
                diff_mce_lines(&mce_before.dmesg_mce_lines, &mce_after.dmesg_mce_lines);
            let mce_failed =
                mce_delta_uncorrected > 0 || mce_delta_corrected > 0 || !new_mce_lines.is_empty();

            let (status, error) = if mce_failed {
                let mut detail = format!(
                    "system-wide MCE/EDAC changes observed while testing physical core {core_index} (logical CPU {logical_cpu}): CE +{mce_delta_corrected}, UE +{mce_delta_uncorrected}, {} new kernel log line(s)",
                    new_mce_lines.len()
                );
                if let WorkerOutcome::ComputeError(ref compute_msg) = worker_outcome {
                    detail.push_str("; ");
                    detail.push_str(compute_msg);
                }
                (CoreBenchStatus::FailedMce, Some(detail))
            } else if let WorkerOutcome::ComputeError(compute_msg) = worker_outcome {
                (CoreBenchStatus::FailedCompute, Some(compute_msg))
            } else if cancelled || stop_flag.load(Ordering::Relaxed) {
                cancelled = true;
                (CoreBenchStatus::Cancelled, None)
            } else {
                (CoreBenchStatus::Passed, None)
            };

            results.push(CoreBenchResult {
                pass,
                core_index,
                logical_cpu,
                status,
                duration_secs,
                iterations: completed_iters,
                peak_freq_mhz,
                peak_temp_c,
                peak_power_w,
                min_voltage_v,
                max_voltage_v,
                mce_delta_corrected,
                mce_delta_uncorrected,
                new_mce_lines,
                error,
            });

            if matches!(
                status,
                CoreBenchStatus::FailedMce | CoreBenchStatus::FailedCompute
            ) {
                if !failed_cores.contains(&core_index) {
                    failed_cores.push(core_index);
                }
                if config.stop_on_error {
                    aborted_on_error = true;
                    pass_finished_all_cores = false;
                    break;
                }
            }

            if cancelled {
                pass_finished_all_cores = false;
                break;
            }
        }

        if pass_finished_all_cores {
            passes_completed = pass;
        }
        if cancelled || aborted_on_error {
            break;
        }
    }

    let passed =
        worker_failure.is_none() && !cancelled && failed_cores.is_empty() && !results.is_empty();

    Ok((
        BenchReport {
            codename: hw.codename.display_name().to_string(),
            workload: config.workload,
            passes_completed,
            total_duration_secs: suite_start.elapsed().as_secs_f64(),
            passed,
            cancelled,
            failed_cores,
            dmesg_readable: any_dmesg_readable,
            results,
        },
        worker_failure,
    ))
}
