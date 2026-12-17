//! Multi-threaded DRAM / UMC / FCLK stress runner (`zensmu memory test` and Test UI mode).

use super::mce::{diff_mce_lines, read_live_mce_sysfs_counts, read_mce_counters};
use super::system::{pin_current_thread_to_cpu, resolve_worker_cpus, update_max};
use super::workload::{buffer_words_for_with_mem, run_workload_batch, MAX_MEMORY_PERCENT};
use super::{
    BenchWorkload, CoreBenchStatus, MAX_DURATION_PER_CORE_SECS, MIN_DURATION_PER_CORE_SECS,
    MIN_SAMPLE_INTERVAL_MS,
};
use crate::error::{Error, Result};
use crate::hw::identity::HardwareContext;
use crate::ops::pm_table;
use crate::transport::SmuTransport;
use serde::{Deserialize, Serialize};
use std::hint::black_box;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const POLL_SLICE_MS: u64 = 25;

/// Configuration for a multi-threaded DRAM / UMC / FCLK stability test run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryTestConfig {
    /// Duration to stress DRAM across worker threads, in seconds (`1..=3600`, default `30`).
    pub duration_secs: u64,
    /// Optional worker thread count (`None` = all logical CPUs across SMT-interleaved topology).
    pub threads: Option<usize>,
    /// Telemetry and progress callback interval in milliseconds (`>= 100`, default `500`).
    pub sample_interval_ms: u64,
    /// Optional target percentage of available system RAM (`1..=75`). `None` uses the built-in
    /// safe default (`32 MiB/worker` for multi-threaded runs, `128 MiB/worker` for `<= 2` threads).
    #[serde(default)]
    pub memory_percent: Option<u8>,
}

impl Default for MemoryTestConfig {
    fn default() -> Self {
        Self {
            duration_secs: 30,
            threads: None,
            sample_interval_ms: 500,
            memory_percent: None,
        }
    }
}

/// Live progress update emitted during [`run_memory_stress`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryTestProgress {
    pub elapsed_secs: f64,
    pub target_secs: u64,
    pub threads: usize,
    pub total_buffer_mb: usize,
    pub iterations: u64,
    pub bytes_verified_gb: f64,
    pub latest_temp_c: Option<f32>,
    pub latest_power_w: Option<f32>,
}

/// Final report returned by [`run_memory_stress`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryTestReport {
    pub codename: String,
    pub status: CoreBenchStatus,
    pub passed: bool,
    pub cancelled: bool,
    pub duration_secs: f64,
    pub threads: usize,
    pub total_buffer_mb: usize,
    pub iterations: u64,
    pub bytes_verified_gb: f64,
    pub throughput_gb_s: f64,
    pub peak_temp_c: Option<f32>,
    pub peak_power_w: Option<f32>,
    pub mce_delta_corrected: u64,
    pub mce_delta_uncorrected: u64,
    pub new_mce_lines: Vec<String>,
    pub error: Option<String>,
}

/// Execute a deterministic, multi-threaded L3-bypassing DRAM / UMC / FCLK stress test.
pub fn run_memory_stress<F>(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    config: &MemoryTestConfig,
    stop_flag: &Arc<AtomicBool>,
    mut on_progress: F,
) -> Result<MemoryTestReport>
where
    F: FnMut(&MemoryTestProgress),
{
    if !(MIN_DURATION_PER_CORE_SECS..=MAX_DURATION_PER_CORE_SECS).contains(&config.duration_secs) {
        return Err(Error::OutOfBounds {
            field: "duration".into(),
            value: config.duration_secs.to_string(),
            bounds: format!("{MIN_DURATION_PER_CORE_SECS}..={MAX_DURATION_PER_CORE_SECS}s"),
        });
    }
    if config.sample_interval_ms < MIN_SAMPLE_INTERVAL_MS {
        return Err(Error::OutOfBounds {
            field: "interval".into(),
            value: config.sample_interval_ms.to_string(),
            bounds: format!(">={MIN_SAMPLE_INTERVAL_MS}ms"),
        });
    }
    if let Some(t) = config.threads {
        if t == 0 || t > 512 {
            return Err(Error::OutOfBounds {
                field: "threads".into(),
                value: t.to_string(),
                bounds: "1..=512".into(),
            });
        }
    }

    if let Some(pct) = config.memory_percent {
        if pct == 0 || pct > MAX_MEMORY_PERCENT {
            return Err(Error::OutOfBounds {
                field: "mem-percent".into(),
                value: format!("{pct}%"),
                bounds: format!("1..={MAX_MEMORY_PERCENT}%"),
            });
        }
    }

    let worker_cpus = resolve_worker_cpus(hw, config.threads);
    let total_workers = worker_cpus.len().max(1);
    let buf_words_per_worker =
        buffer_words_for_with_mem(BenchWorkload::Memory, total_workers, config.memory_percent);
    let bytes_per_iter = (buf_words_per_worker * std::mem::size_of::<u64>()) as f64;
    let total_buffer_mb =
        (total_workers * buf_words_per_worker * std::mem::size_of::<u64>()) / (1024 * 1024);

    let mce_before = read_mce_counters();
    let baseline_counts = (mce_before.corrected_errors, mce_before.uncorrected_errors);

    let run_stop = Arc::new(AtomicBool::new(false));
    let iterations = Arc::new(AtomicU64::new(0));
    let compute_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let mut worker_error: Option<String> = None;
    let mut handles = Vec::with_capacity(total_workers);

    for (idx, logical_cpu) in worker_cpus.into_iter().enumerate() {
        let w_stop = Arc::clone(&run_stop);
        let w_global_stop = Arc::clone(stop_flag);
        let w_iters = Arc::clone(&iterations);
        let w_err = Arc::clone(&compute_error);

        let spawned = thread::Builder::new()
            .name(format!("zensmu-memtest-w{idx}"))
            .spawn(move || {
                let _ = pin_current_thread_to_cpu(logical_cpu);
                let mut mem_buf = vec![0u64; buf_words_per_worker];
                let mut batch_idx = (idx as u64).wrapping_mul(1_000_003);
                while !w_stop.load(Ordering::Relaxed) && !w_global_stop.load(Ordering::Relaxed) {
                    match run_workload_batch(BenchWorkload::Memory, &mut mem_buf, batch_idx) {
                        Ok(digest) => {
                            black_box(digest);
                            batch_idx = batch_idx.wrapping_add(1);
                            w_iters.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(msg) => {
                            if let Ok(mut guard) = w_err.lock() {
                                if guard.is_none() {
                                    *guard =
                                        Some(format!("worker {idx} (cpu {logical_cpu}): {msg}"));
                                }
                            }
                            w_stop.store(true, Ordering::Release);
                            break;
                        }
                    }
                }
            });

        match spawned {
            Ok(h) => handles.push(h),
            Err(err) => {
                worker_error = Some(format!("failed to start memory test worker {idx}: {err}"));
                run_stop.store(true, Ordering::Release);
                break;
            }
        }
    }

    let start = Instant::now();
    let target = Duration::from_secs(config.duration_secs);
    let sample_interval = Duration::from_millis(config.sample_interval_ms);
    let poll_slice = Duration::from_millis(POLL_SLICE_MS);
    let mut peak_temp_c: Option<f32> = None;
    let mut peak_power_w: Option<f32> = None;
    let mut cancelled = false;

    loop {
        let elapsed = start.elapsed();
        let mut cur_temp = None;
        let mut cur_power = None;
        if let Ok(snap) = pm_table::read_telemetry(transport, hw) {
            if let Some(t) = snap.tctl_value_c.filter(|v| v.is_finite()) {
                cur_temp = Some(t);
                update_max(&mut peak_temp_c, t);
            }
            if let Some(p) = snap
                .ppt_value_w
                .or(snap.stapm_value_w)
                .filter(|v| v.is_finite())
            {
                cur_power = Some(p);
                update_max(&mut peak_power_w, p);
            }
        }

        let cur_iters = iterations.load(Ordering::Acquire);
        // 3 passes (write + RMW + read/verify) per batch across DRAM buffer
        let bytes_verified_gb = (cur_iters as f64 * bytes_per_iter * 3.0) / 1e9;
        on_progress(&MemoryTestProgress {
            elapsed_secs: elapsed.as_secs_f64(),
            target_secs: config.duration_secs,
            threads: total_workers,
            total_buffer_mb,
            iterations: cur_iters,
            bytes_verified_gb,
            latest_temp_c: cur_temp,
            latest_power_w: cur_power,
        });

        if stop_flag.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        let (live_ce, live_ue) = read_live_mce_sysfs_counts();
        if live_ce > baseline_counts.0
            || live_ue > baseline_counts.1
            || run_stop.load(Ordering::Acquire)
            || elapsed >= target
        {
            break;
        }

        let budget = target.saturating_sub(elapsed).min(sample_interval);
        let sleep_start = Instant::now();
        while sleep_start.elapsed() < budget {
            if stop_flag.load(Ordering::Relaxed) || run_stop.load(Ordering::Acquire) {
                break;
            }
            let left = budget.saturating_sub(sleep_start.elapsed());
            if left.is_zero() {
                break;
            }
            thread::sleep(left.min(poll_slice));
        }
    }

    run_stop.store(true, Ordering::Release);
    for h in handles {
        if h.join().is_err() {
            worker_error.get_or_insert_with(|| "memory test worker panicked".into());
        }
    }

    let elapsed_secs = start.elapsed().as_secs_f64();
    let final_iters = iterations.load(Ordering::Acquire);
    let bytes_verified_gb = (final_iters as f64 * bytes_per_iter * 3.0) / 1e9;
    let throughput_gb_s = if elapsed_secs > 0.01 {
        bytes_verified_gb / elapsed_secs
    } else {
        0.0
    };

    let mce_after = read_mce_counters();
    let mce_ce = mce_after
        .corrected_errors
        .saturating_sub(mce_before.corrected_errors);
    let mce_ue = mce_after
        .uncorrected_errors
        .saturating_sub(mce_before.uncorrected_errors);
    let new_mce_lines = diff_mce_lines(&mce_before.dmesg_mce_lines, &mce_after.dmesg_mce_lines);

    let compute_err = worker_error.or_else(|| compute_error.lock().ok().and_then(|g| g.clone()));
    let (status, error) = if compute_err.is_some() {
        (CoreBenchStatus::FailedCompute, compute_err)
    } else if mce_ce > 0 || mce_ue > 0 || !new_mce_lines.is_empty() {
        (
            CoreBenchStatus::FailedMce,
            Some(format!(
                "hardware MCE/EDAC error delta during memory test (CE+{mce_ce} UE+{mce_ue})"
            )),
        )
    } else if cancelled || stop_flag.load(Ordering::Relaxed) {
        (CoreBenchStatus::Cancelled, None)
    } else {
        (CoreBenchStatus::Passed, None)
    };

    Ok(MemoryTestReport {
        codename: hw.codename.display_name().to_string(),
        passed: status == CoreBenchStatus::Passed,
        cancelled: status == CoreBenchStatus::Cancelled,
        status,
        duration_secs: elapsed_secs,
        threads: total_workers,
        total_buffer_mb,
        iterations: final_iters,
        bytes_verified_gb,
        throughput_gb_s,
        peak_temp_c,
        peak_power_w,
        mce_delta_corrected: mce_ce,
        mce_delta_uncorrected: mce_ue,
        new_mce_lines,
        error,
    })
}
