use super::{
    validate_sweep_config, SweepConfig, SweepPhase, SweepProgress, SweepReport, SweepStepResult,
    SweepStepStatus, SweepWorkload,
};
use crate::bench::mce::{
    attribute_mce_errors, diff_mce_lines, read_live_mce_sysfs_counts, read_mce_counters,
};
use crate::bench::system::{
    physical_core_for_cpu, pin_current_thread_to_cpu, read_cpu_freq_mhz, resolve_worker_cpus,
    update_max,
};
use crate::bench::workload::{
    buffer_words_for_with_mem, format_memory_footprint_label, run_workload_batch,
};
use crate::bench::BenchWorkload;
use crate::error::Result;
use crate::hw::identity::HardwareContext;
use crate::ops::{co, pm_table};
use crate::transport::SmuTransport;
use std::hint::black_box;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const POLL_SLICE_MS: u64 = 25;
const WORKER_READY_POLL_MS: u64 = 5;
/// Skip initial ramp-up when averaging clocks/temps so idle startup doesn't skew averages.
const AVERAGE_WARMUP_MS: u64 = 150;
/// Maximum bytes retained from a failing external command's combined stdout/stderr tail.
const MAX_CAPTURED_OUTPUT_BYTES: usize = 2048;

#[derive(Default)]
struct RunningStat {
    peak: Option<f32>,
    sum: f64,
    count: u64,
}

impl RunningStat {
    fn record(&mut self, value: f32, include_in_avg: bool) {
        update_max(&mut self.peak, value);
        if include_in_avg {
            self.sum += value as f64;
            self.count += 1;
        }
    }

    fn avg(&self) -> Option<f32> {
        if self.count > 0 {
            Some((self.sum / self.count as f64) as f32)
        } else {
            self.peak
        }
    }
}

#[derive(Default)]
struct TelemetryAccumulator {
    temp: RunningStat,
    clock: RunningStat,
    power: RunningStat,
}

impl TelemetryAccumulator {
    fn sample(
        &mut self,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
        include_in_avg: bool,
    ) -> (Option<f32>, Option<f32>, Option<f32>) {
        let all_core_mhz = read_all_core_avg_mhz(hw);
        if let Some(mhz) = all_core_mhz {
            self.clock.record(mhz, include_in_avg);
        }

        let mut temp_c = None;
        let mut power_w = None;
        if let Ok(snap) = pm_table::read_telemetry(transport, hw) {
            if let Some(tctl) = snap.tctl_value_c.filter(|v| v.is_finite()) {
                temp_c = Some(tctl);
                self.temp.record(tctl, include_in_avg);
            }
            if let Some(pwr) = snap
                .ppt_value_w
                .or(snap.stapm_value_w)
                .filter(|v| v.is_finite())
            {
                power_w = Some(pwr);
                self.power.record(pwr, include_in_avg);
            }
        }

        (all_core_mhz, temp_c, power_w)
    }
}

struct StepContext<'a> {
    transport: &'a dyn SmuTransport,
    hw: &'a HardwareContext,
    sample_interval: Duration,
    step_index: usize,
    total_steps: usize,
    co_margin: i32,
    mce_baseline: (u64, u64),
    stop_flag: &'a Arc<AtomicBool>,
}

impl StepContext<'_> {
    fn mce_triggered(&self) -> bool {
        let (live_ce, live_ue) = read_live_mce_sysfs_counts();
        live_ce > self.mce_baseline.0 || live_ue > self.mce_baseline.1
    }

    fn emit_running<F: FnMut(&SweepProgress)>(
        &self,
        on_progress: &mut F,
        elapsed_secs: f64,
        target_secs: Option<u64>,
        sample: (Option<f32>, Option<f32>, Option<f32>),
    ) {
        on_progress(&SweepProgress {
            step_index: self.step_index,
            total_steps: self.total_steps,
            co_margin: self.co_margin,
            phase: SweepPhase::Running,
            elapsed_secs,
            target_secs,
            latest_all_core_mhz: sample.0,
            latest_temp_c: sample.1,
            latest_power_w: sample.2,
            per_core_curve: std::collections::BTreeMap::new(),
            stable_secs: None,
            event_note: None,
        });
    }
}

/// Compute instantaneous average frequency across all physical cores.
///
/// For each physical core, uses the highest `cpufreq` reading among its SMT siblings
/// so single-thread-per-core workloads aren't dragged down by an idle sibling.
fn read_all_core_avg_mhz(hw: &HardwareContext) -> Option<f32> {
    let mut sum = 0.0f64;
    let mut count = 0u64;

    for core in &hw.topology.cores {
        let mut core_mhz: Option<f32> = None;
        for &cpu in &core.linux_cpus {
            if let Some(mhz) = read_cpu_freq_mhz(cpu) {
                update_max(&mut core_mhz, mhz);
            }
        }
        if let Some(mhz) = core_mhz {
            sum += mhz as f64;
            count += 1;
        }
    }

    if count > 0 {
        Some((sum / count as f64) as f32)
    } else {
        None
    }
}

struct WorkloadRunResult {
    status: SweepStepStatus,
    exit_code: Option<i32>,
    duration_secs: f64,
    iterations: Option<u64>,
    telemetry: TelemetryAccumulator,
    error: Option<String>,
}

fn run_builtin_all_core<F: FnMut(&SweepProgress)>(
    ctx: &StepContext<'_>,
    workload: BenchWorkload,
    duration_secs: u64,
    threads: Option<usize>,
    memory_percent: Option<u8>,
    on_progress: &mut F,
) -> WorkloadRunResult {
    let worker_cpus = resolve_worker_cpus(ctx.hw, threads);
    let total_workers = worker_cpus.len();
    let step_stop = Arc::new(AtomicBool::new(false));
    let iterations = Arc::new(AtomicU64::new(0));
    let ready_count = Arc::new(AtomicU64::new(0));
    let compute_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

    let mut worker_error = None;
    let mut handles = Vec::with_capacity(total_workers);
    for (idx, logical_cpu) in worker_cpus.into_iter().enumerate() {
        let w_step_stop = Arc::clone(&step_stop);
        let w_global_stop = Arc::clone(ctx.stop_flag);
        let w_iters = Arc::clone(&iterations);
        let w_ready = Arc::clone(&ready_count);
        let w_err = Arc::clone(&compute_error);

        let spawned = thread::Builder::new()
            .name(format!("zensmu-sweep-w{idx}"))
            .spawn(move || {
                // Best-effort affinity pinning: succeeds on normal Linux systems,
                // degrades gracefully inside constrained cgroup/taskset runners.
                let _ = pin_current_thread_to_cpu(logical_cpu);

                let buf_words = buffer_words_for_with_mem(workload, total_workers, memory_percent);
                let mut cache_buf = if buf_words > 0 {
                    vec![0u64; buf_words]
                } else {
                    Vec::new()
                };

                w_ready.fetch_add(1, Ordering::Release);

                let mut batch_idx = (idx as u64).wrapping_mul(1_000_003);
                while !w_step_stop.load(Ordering::Relaxed) && !w_global_stop.load(Ordering::Relaxed)
                {
                    match run_workload_batch(workload, &mut cache_buf, batch_idx) {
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
                            w_step_stop.store(true, Ordering::Release);
                            break;
                        }
                    }
                }
            });

        match spawned {
            Ok(worker) => handles.push(worker),
            Err(error) => {
                worker_error = Some(format!("could not start sweep worker {idx}: {error}"));
                step_stop.store(true, Ordering::Release);
                break;
            }
        }
    }

    let ready_poll = Duration::from_millis(WORKER_READY_POLL_MS);
    let ready_deadline = Instant::now() + Duration::from_millis(500);
    while (ready_count.load(Ordering::Acquire) as usize) < total_workers
        && Instant::now() < ready_deadline
        && !ctx.stop_flag.load(Ordering::Relaxed)
        && !step_stop.load(Ordering::Relaxed)
    {
        thread::sleep(ready_poll);
    }

    let start = Instant::now();
    let target = Duration::from_secs(duration_secs);
    let poll_slice = Duration::from_millis(POLL_SLICE_MS);
    let warmup = Duration::from_millis(AVERAGE_WARMUP_MS)
        .min(ctx.sample_interval)
        .min(target);
    let mut telemetry = TelemetryAccumulator::default();

    // Brief warmup before the first sample so amd-pstate ramps out of C6 idle.
    while start.elapsed() < warmup
        && !ctx.stop_flag.load(Ordering::Relaxed)
        && !step_stop.load(Ordering::Relaxed)
    {
        let left = warmup.saturating_sub(start.elapsed());
        if left.is_zero() {
            break;
        }
        thread::sleep(left.min(poll_slice));
    }

    let mut cancelled = false;
    loop {
        let elapsed = start.elapsed();
        let sample = telemetry.sample(ctx.transport, ctx.hw, elapsed >= warmup);
        ctx.emit_running(
            on_progress,
            elapsed.as_secs_f64(),
            Some(duration_secs),
            sample,
        );

        if ctx.stop_flag.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        if ctx.mce_triggered() || step_stop.load(Ordering::Acquire) || elapsed >= target {
            break;
        }

        let sleep_budget = target.saturating_sub(elapsed).min(ctx.sample_interval);
        let sleep_start = Instant::now();
        while sleep_start.elapsed() < sleep_budget {
            if ctx.stop_flag.load(Ordering::Relaxed) || step_stop.load(Ordering::Acquire) {
                break;
            }
            let left = sleep_budget.saturating_sub(sleep_start.elapsed());
            if left.is_zero() {
                break;
            }
            thread::sleep(left.min(poll_slice));
        }
    }

    step_stop.store(true, Ordering::Release);
    for h in handles {
        if h.join().is_err() {
            worker_error.get_or_insert_with(|| "sweep worker panicked".into());
        }
    }

    let iterations = iterations.load(Ordering::Acquire);
    let mut err_msg = worker_error.or_else(|| compute_error.lock().ok().and_then(|g| g.clone()));
    if iterations == 0 && !cancelled && !ctx.stop_flag.load(Ordering::Acquire) {
        err_msg.get_or_insert_with(|| "sweep ran zero workload iterations".into());
    }
    let status = if err_msg.is_some() {
        SweepStepStatus::FailedCompute
    } else if cancelled || ctx.stop_flag.load(Ordering::Relaxed) {
        SweepStepStatus::Cancelled
    } else {
        SweepStepStatus::Passed
    };

    WorkloadRunResult {
        status,
        exit_code: None,
        duration_secs: start.elapsed().as_secs_f64(),
        iterations: Some(iterations),
        telemetry,
        error: err_msg,
    }
}

/// A workload runs in its own process group. Its writes to a controlling
/// terminal with TOSTOP enabled would suspend it until the sweep is cancelled.
pub(super) fn check_inherited_terminal(fd: std::os::fd::RawFd) -> Result<()> {
    // SAFETY: tcgetpgrp checks whether this descriptor is a controlling terminal.
    if unsafe { libc::tcgetpgrp(fd) } < 0 {
        return Ok(());
    }
    let mut modes = std::mem::MaybeUninit::uninit();
    // SAFETY: tcgetattr initializes modes on success.
    if unsafe { libc::tcgetattr(fd, modes.as_mut_ptr()) } != 0 {
        return Err(crate::Error::Io {
            path: "inherited workload terminal".into(),
            source: io::Error::last_os_error(),
        });
    }
    if unsafe { modes.assume_init() }.c_lflag & libc::TOSTOP != 0 {
        return Err(crate::Error::InvalidInput(
            "the terminal uses TOSTOP; omit --show-cmd-output to run the sweep with captured output".into(),
        ));
    }
    Ok(())
}

fn spawn_pipe_drain<R: Read + AsRawFd + Send + 'static>(
    mut reader: R,
    done: Arc<AtomicBool>,
) -> io::Result<thread::JoinHandle<String>> {
    thread::Builder::new()
        .name("sweep-output".into())
        .spawn(move || {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            let mut fd = libc::pollfd {
                fd: reader.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let mut finishing_bytes = 0;
            loop {
                let finishing = done.load(Ordering::Acquire);
                // Bound the final drain even if a daemonized process inherited the pipe.
                if finishing && finishing_bytes >= 1024 * 1024 {
                    break;
                }
                // SAFETY: fd is a valid pollfd for the reader owned by this thread.
                let ready = unsafe { libc::poll(&mut fd, 1, if finishing { 0 } else { 50 }) };
                if ready == 0 && !finishing {
                    continue;
                }
                if ready < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                if ready <= 0 {
                    break;
                }
                let Ok(n) = reader.read(&mut chunk) else {
                    break;
                };
                if finishing {
                    finishing_bytes += n;
                }
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > MAX_CAPTURED_OUTPUT_BYTES * 2 {
                    let keep_from = buf.len() - MAX_CAPTURED_OUTPUT_BYTES;
                    buf.drain(..keep_from);
                }
            }
            if buf.len() > MAX_CAPTURED_OUTPUT_BYTES {
                let keep_from = buf.len() - MAX_CAPTURED_OUTPUT_BYTES;
                buf.drain(..keep_from);
            }
            String::from_utf8_lossy(&buf).trim().to_string()
        })
}

/// Kill every process in `pgid`. Returns `Ok(true)` if at least one member was
/// signaled, or `Ok(false)` when the process group was already empty (`ESRCH`).
fn kill_process_group(pgid: u32) -> io::Result<bool> {
    // SAFETY: process_group(0) made this child the leader of its own process group.
    if unsafe { libc::killpg(pgid as libc::pid_t, libc::SIGKILL) } == 0 {
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ESRCH) {
        Ok(false)
    } else {
        Err(error)
    }
}

fn run_external_command<F: FnMut(&SweepProgress)>(
    ctx: &StepContext<'_>,
    workload: &SweepWorkload,
    inherit_output: bool,
    on_progress: &mut F,
) -> WorkloadRunResult {
    let mut cmd = match workload {
        SweepWorkload::ShellCommand { command } => {
            let mut c = Command::new("sh");
            c.args(["-c", command]);
            c
        }
        SweepWorkload::Command { program, args } => {
            let mut c = Command::new(program);
            c.args(args);
            c
        }
        SweepWorkload::BuiltIn { .. } => unreachable!("handled by run_builtin_all_core"),
    };

    cmd.process_group(0)
        .env("ZENSMU_SWEEP_CO", ctx.co_margin.to_string())
        .env("ZENSMU_SWEEP_STEP", ctx.step_index.to_string())
        .stdin(Stdio::null());
    if inherit_output {
        cmd.stdout(Stdio::inherit()).stderr(Stdio::inherit());
    } else {
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    }

    let start = Instant::now();
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            return WorkloadRunResult {
                status: SweepStepStatus::FailedCommand,
                exit_code: None,
                duration_secs: start.elapsed().as_secs_f64(),
                iterations: None,
                telemetry: TelemetryAccumulator::default(),
                error: Some(format!("failed to spawn command: {err}")),
            };
        }
    };

    let drain_done = Arc::new(AtomicBool::new(false));
    let stdout_drain = child
        .stdout
        .take()
        .map(|r| spawn_pipe_drain(r, drain_done.clone()))
        .transpose();
    let stderr_drain = child
        .stderr
        .take()
        .map(|r| spawn_pipe_drain(r, drain_done.clone()))
        .transpose();
    let mut command_error = stdout_drain
        .as_ref()
        .err()
        .or_else(|| stderr_drain.as_ref().err())
        .map(|error| format!("could not start command output reader: {error}"));

    let poll_slice = Duration::from_millis(POLL_SLICE_MS);
    let warmup = Duration::from_millis(AVERAGE_WARMUP_MS);
    let mut telemetry = TelemetryAccumulator::default();
    let mut last_sample = Instant::now() - ctx.sample_interval;
    let mut sampled_once = false;
    let mut cancelled = false;
    let mut exit_status = None;

    while command_error.is_none() {
        if ctx.stop_flag.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                exit_status = Some(status);
                break;
            }
            Ok(None) => {}
            Err(error) => {
                command_error = Some(format!("failed waiting for command: {error}"));
                break;
            }
        }

        let elapsed = start.elapsed();
        if elapsed >= warmup && last_sample.elapsed() >= ctx.sample_interval {
            let sample = telemetry.sample(ctx.transport, ctx.hw, true);
            sampled_once = true;
            last_sample = Instant::now();
            ctx.emit_running(on_progress, elapsed.as_secs_f64(), None, sample);
            if ctx.mce_triggered() {
                break;
            }
        }
        thread::sleep(poll_slice);
    }

    // Stop any remaining descendants in the workload's process group. If the
    // launcher already exited cleanly (status 0) while leaving live processes
    // behind, fail the step rather than recording a false pass.
    let had_leftover_group = match kill_process_group(child.id()) {
        Ok(killed) => killed,
        Err(error) => {
            command_error
                .get_or_insert_with(|| format!("could not stop workload process group: {error}"));
            let _ = child.kill();
            false
        }
    };
    if exit_status.is_none() {
        exit_status = child
            .wait()
            .map_err(|error| {
                command_error.get_or_insert_with(|| format!("failed reaping command: {error}"));
            })
            .ok();
    } else if had_leftover_group
        && command_error.is_none()
        && exit_status.is_some_and(|s| s.success())
    {
        command_error = Some(
            "launcher exited with unfinished workload processes; it must wait for them and return their status"
                .into(),
        );
    }
    drain_done.store(true, Ordering::Release);

    if !sampled_once && !cancelled {
        let sample = telemetry.sample(ctx.transport, ctx.hw, true);
        ctx.emit_running(on_progress, start.elapsed().as_secs_f64(), None, sample);
    }

    let join_tail = |drain: io::Result<Option<thread::JoinHandle<String>>>| {
        drain
            .ok()
            .flatten()
            .and_then(|h| h.join().ok())
            .unwrap_or_default()
    };
    let stderr_tail = join_tail(stderr_drain);
    let stdout_tail = join_tail(stdout_drain);

    let duration_secs = start.elapsed().as_secs_f64();
    let (status, error) = if let Some(err) = command_error {
        (SweepStepStatus::FailedCommand, Some(err))
    } else if cancelled {
        (SweepStepStatus::Cancelled, None)
    } else if let Some(st) = exit_status {
        if st.success() {
            (SweepStepStatus::Passed, None)
        } else {
            let tail = if !stderr_tail.is_empty() {
                stderr_tail
            } else {
                stdout_tail
            };
            let last_line = tail.lines().rev().find(|l| !l.trim().is_empty());
            let detail = match (st.code(), last_line) {
                (Some(c), Some(line)) => format!("command exited with status {c}: {line}"),
                (Some(c), None) => format!("command exited with status {c}"),
                (None, Some(line)) => format!("command terminated by signal: {line}"),
                (None, None) => "command terminated by signal".into(),
            };
            (SweepStepStatus::FailedCommand, Some(detail))
        }
    } else {
        (
            SweepStepStatus::FailedCommand,
            Some("command exit status unavailable".into()),
        )
    };

    WorkloadRunResult {
        status,
        exit_code: exit_status.and_then(|s| s.code()),
        duration_secs,
        iterations: None,
        telemetry,
        error,
    }
}

/// Execute an automated Curve Optimizer undervolt sweep across `config.steps`.
///
/// Validates the full step list upfront, then for each CO offset:
/// 1. Applies `co::set_co_all` (with readback verification).
/// 2. Snapshots kernel MCE/EDAC counters.
/// 3. Runs either the built-in all-core stress workload or the external user command while
///    sampling PM table telemetry (Tctl, PPT) and all-core clocks.
/// 4. Diffs MCE counters and records the step result.
/// 5. Optionally waits `config.cooldown_secs` before the next step.
///
/// Note: Restoring the caller's pre-sweep SMU snapshot (or keeping the deepest passing offset)
/// is the responsibility of the caller so snapshot persistence and dry-run/keep policies stay
/// cleanly separated from sweep execution.
pub fn run_undervolt_sweep<F>(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    config: &SweepConfig,
    stop_flag: &Arc<AtomicBool>,
    mut on_progress: F,
) -> Result<SweepReport>
where
    F: FnMut(&SweepProgress),
{
    validate_sweep_config(transport, config, hw)?;

    if config.soak {
        return run_continuous_soak(transport, hw, config, stop_flag, on_progress);
    }

    if config.per_core {
        return run_per_core_sweep(transport, hw, config, stop_flag, on_progress);
    }

    let suite_start = Instant::now();
    let total_steps = config.steps.len();
    let sample_interval = Duration::from_millis(config.sample_interval_ms);
    let cooldown = Duration::from_secs(config.cooldown_secs);
    let poll_slice = Duration::from_millis(POLL_SLICE_MS);

    let mut results = Vec::with_capacity(total_steps);
    let mut last_passed_co: Option<i32> = None;
    let mut first_failed_co: Option<i32> = None;
    let mut cancelled = false;
    let mut any_failed = false;
    let mut any_dmesg_readable = false;

    for (idx, &co_margin) in config.steps.iter().enumerate() {
        let step_index = idx + 1;
        if stop_flag.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }

        on_progress(&SweepProgress {
            step_index,
            total_steps,
            co_margin,
            phase: SweepPhase::Applying,
            elapsed_secs: 0.0,
            target_secs: config.workload.target_duration_secs(),
            latest_all_core_mhz: None,
            latest_temp_c: None,
            latest_power_w: None,
            per_core_curve: std::collections::BTreeMap::new(),
            stable_secs: None,
            event_note: None,
        });

        if let Err(err) = co::set_co_all(transport, hw, co_margin, config.allow_extreme, false) {
            any_failed = true;
            results.push(SweepStepResult {
                step_index,
                co_margin,
                status: SweepStepStatus::FailedApply,
                exit_code: None,
                duration_secs: 0.0,
                iterations: None,
                peak_temp_c: None,
                avg_temp_c: None,
                peak_all_core_mhz: None,
                avg_all_core_mhz: None,
                peak_power_w: None,
                avg_power_w: None,
                mce_delta_corrected: 0,
                mce_delta_uncorrected: 0,
                new_mce_lines: Vec::new(),
                error: Some(err.to_string()),
            });
            break;
        }

        let mce_before = read_mce_counters();
        let mce_baseline = (mce_before.corrected_errors, mce_before.uncorrected_errors);
        any_dmesg_readable |= mce_before.dmesg_readable;

        let step_ctx = StepContext {
            transport,
            hw,
            sample_interval,
            step_index,
            total_steps,
            co_margin,
            mce_baseline,
            stop_flag,
        };
        let run = match &config.workload {
            SweepWorkload::BuiltIn {
                workload,
                duration_secs,
                threads,
            } => run_builtin_all_core(
                &step_ctx,
                *workload,
                *duration_secs,
                *threads,
                config.memory_percent,
                &mut on_progress,
            ),
            SweepWorkload::ShellCommand { .. } | SweepWorkload::Command { .. } => {
                run_external_command(
                    &step_ctx,
                    &config.workload,
                    config.inherit_cmd_output,
                    &mut on_progress,
                )
            }
        };

        let mce_after = read_mce_counters();
        any_dmesg_readable |= mce_after.dmesg_readable;

        let mce_delta_corrected = mce_after
            .corrected_errors
            .saturating_sub(mce_before.corrected_errors);
        let mce_delta_uncorrected = mce_after
            .uncorrected_errors
            .saturating_sub(mce_before.uncorrected_errors);
        let new_mce_lines = diff_mce_lines(&mce_before.dmesg_mce_lines, &mce_after.dmesg_mce_lines);
        let mce_failed =
            mce_delta_uncorrected > 0 || mce_delta_corrected > 0 || !new_mce_lines.is_empty();

        let (status, error) = if mce_failed {
            let mut detail = format!(
                "hardware MCE detected at CO {co_margin} (CE +{mce_delta_corrected}, UE +{mce_delta_uncorrected}, {} new kernel log line(s))",
                new_mce_lines.len()
            );
            if let Some(ref inner) = run.error {
                detail.push_str("; ");
                detail.push_str(inner);
            }
            (SweepStepStatus::FailedMce, Some(detail))
        } else {
            (run.status, run.error)
        };

        match status {
            SweepStepStatus::Passed => {
                last_passed_co = Some(co_margin);
            }
            SweepStepStatus::Cancelled => {
                cancelled = true;
            }
            SweepStepStatus::FailedMce
            | SweepStepStatus::FailedCompute
            | SweepStepStatus::FailedCommand
            | SweepStepStatus::FailedApply => {
                any_failed = true;
                if first_failed_co.is_none() {
                    first_failed_co = Some(co_margin);
                }
            }
        }

        results.push(SweepStepResult {
            step_index,
            co_margin,
            status,
            exit_code: run.exit_code,
            duration_secs: run.duration_secs,
            iterations: run.iterations,
            peak_temp_c: run.telemetry.temp.peak,
            avg_temp_c: run.telemetry.temp.avg(),
            peak_all_core_mhz: run.telemetry.clock.peak,
            avg_all_core_mhz: run.telemetry.clock.avg(),
            peak_power_w: run.telemetry.power.peak,
            avg_power_w: run.telemetry.power.avg(),
            mce_delta_corrected,
            mce_delta_uncorrected,
            new_mce_lines,
            error,
        });

        if cancelled || status != SweepStepStatus::Passed {
            break;
        }

        // Cooldown between consecutive steps (skip after the final step).
        if step_index < total_steps
            && !cooldown.is_zero()
            && run_sweep_cooldown(
                transport,
                hw,
                step_index,
                total_steps,
                co_margin,
                cooldown,
                config.cooldown_secs,
                sample_interval,
                poll_slice,
                stop_flag,
                &mut on_progress,
            )
        {
            cancelled = true;
            break;
        }
    }

    // Optional step-1 refinement between last_passed_co and first_failed_co
    if config.refine_step_one && !cancelled {
        if let (Some(passed_co), Some(failed_co)) = (last_passed_co, first_failed_co) {
            let fine_steps = super::fine_steps_between(passed_co, failed_co);
            let fine_total = results.len() + fine_steps.len();
            for co_margin in fine_steps {
                if stop_flag.load(Ordering::Relaxed) {
                    cancelled = true;
                    break;
                }
                let step_index = results.len() + 1;
                on_progress(&SweepProgress {
                    step_index,
                    total_steps: fine_total,
                    co_margin,
                    phase: SweepPhase::Applying,
                    elapsed_secs: 0.0,
                    target_secs: config.workload.target_duration_secs(),
                    latest_all_core_mhz: None,
                    latest_temp_c: None,
                    latest_power_w: None,
                    per_core_curve: std::collections::BTreeMap::new(),
                    stable_secs: None,
                    event_note: None,
                });
                if let Err(err) =
                    co::set_co_all(transport, hw, co_margin, config.allow_extreme, false)
                {
                    results.push(SweepStepResult {
                        step_index,
                        co_margin,
                        status: SweepStepStatus::FailedApply,
                        exit_code: None,
                        duration_secs: 0.0,
                        iterations: None,
                        peak_temp_c: None,
                        avg_temp_c: None,
                        peak_all_core_mhz: None,
                        avg_all_core_mhz: None,
                        peak_power_w: None,
                        avg_power_w: None,
                        mce_delta_corrected: 0,
                        mce_delta_uncorrected: 0,
                        new_mce_lines: Vec::new(),
                        error: Some(err.to_string()),
                    });
                    break;
                }
                let mce_before = read_mce_counters();
                let mce_baseline = (mce_before.corrected_errors, mce_before.uncorrected_errors);
                any_dmesg_readable |= mce_before.dmesg_readable;
                let step_ctx = StepContext {
                    transport,
                    hw,
                    sample_interval,
                    step_index,
                    total_steps: fine_total,
                    co_margin,
                    mce_baseline,
                    stop_flag,
                };
                let run = match &config.workload {
                    SweepWorkload::BuiltIn {
                        workload,
                        duration_secs,
                        threads,
                    } => run_builtin_all_core(
                        &step_ctx,
                        *workload,
                        *duration_secs,
                        *threads,
                        config.memory_percent,
                        &mut on_progress,
                    ),
                    SweepWorkload::ShellCommand { .. } | SweepWorkload::Command { .. } => {
                        run_external_command(
                            &step_ctx,
                            &config.workload,
                            config.inherit_cmd_output,
                            &mut on_progress,
                        )
                    }
                };
                let mce_after = read_mce_counters();
                any_dmesg_readable |= mce_after.dmesg_readable;
                let ce = mce_after
                    .corrected_errors
                    .saturating_sub(mce_before.corrected_errors);
                let ue = mce_after
                    .uncorrected_errors
                    .saturating_sub(mce_before.uncorrected_errors);
                let lines = diff_mce_lines(&mce_before.dmesg_mce_lines, &mce_after.dmesg_mce_lines);
                let mce_failed = ce > 0 || ue > 0 || !lines.is_empty();
                let (status, error) = if mce_failed {
                    (
                        SweepStepStatus::FailedMce,
                        Some(format!("refine MCE at CO {co_margin} (CE +{ce}, UE +{ue})")),
                    )
                } else {
                    (run.status, run.error)
                };
                if status == SweepStepStatus::Passed {
                    last_passed_co = Some(co_margin);
                } else if status == SweepStepStatus::Cancelled {
                    cancelled = true;
                }
                results.push(SweepStepResult {
                    step_index,
                    co_margin,
                    status,
                    exit_code: run.exit_code,
                    duration_secs: run.duration_secs,
                    iterations: run.iterations,
                    peak_temp_c: run.telemetry.temp.peak,
                    avg_temp_c: run.telemetry.temp.avg(),
                    peak_all_core_mhz: run.telemetry.clock.peak,
                    avg_all_core_mhz: run.telemetry.clock.avg(),
                    peak_power_w: run.telemetry.power.peak,
                    avg_power_w: run.telemetry.power.avg(),
                    mce_delta_corrected: ce,
                    mce_delta_uncorrected: ue,
                    new_mce_lines: lines,
                    error,
                });
                if cancelled || status != SweepStepStatus::Passed {
                    break;
                }
            }
        }
    }

    let passed = !cancelled && !any_failed && !results.is_empty();
    let (baseline_perf_iter_s, final_perf_iter_s, perf_delta_pct) =
        super::compute_perf_summary(&results);

    Ok(SweepReport {
        cpu_brand: hw.cpuid.as_ref().map(|c| c.brand.clone()),
        codename: hw.codename.display_name().to_string(),
        workload_label: config
            .workload
            .label_with_mem(hw.topology.logical_cpus, config.memory_percent),
        total_duration_secs: suite_start.elapsed().as_secs_f64(),
        passed,
        cancelled,
        dmesg_readable: any_dmesg_readable,
        last_passed_co,
        per_core: false,
        recommended_per_core: std::collections::BTreeMap::new(),
        soak_stable_secs: None,
        baseline_perf_iter_s,
        final_perf_iter_s,
        perf_delta_pct,
        restored_state: None,
        results,
    })
}

/// Automated per-core Curve Optimizer sweep: applies each CO step to all still-active
/// cores, tests each active core individually, backs off any failing core immediately to
/// its last passing offset, and continues pushing deeper on the remaining healthy cores.
fn run_per_core_sweep<F>(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    config: &SweepConfig,
    stop_flag: &Arc<AtomicBool>,
    mut on_progress: F,
) -> Result<SweepReport>
where
    F: FnMut(&SweepProgress),
{
    use crate::bench::{run_core_cycler, BenchConfig, CoreBenchStatus};
    use std::collections::{BTreeMap, BTreeSet};

    let suite_start = Instant::now();
    let total_steps = config.steps.len();
    let sample_interval = Duration::from_millis(config.sample_interval_ms);
    let cooldown = Duration::from_secs(config.cooldown_secs);
    let poll_slice = Duration::from_millis(POLL_SLICE_MS);

    let total_cores = hw.topology.physical_cores.max(1) as u32;
    let mut active_cores: BTreeSet<u32> = (0..total_cores).collect();
    let mut best_per_core: BTreeMap<u32, i32> = BTreeMap::new();
    let mut failed_bounds: BTreeMap<u32, (i32, i32)> = BTreeMap::new();
    let mut results = Vec::with_capacity(total_steps);
    let mut last_passed_co: Option<i32> = None;
    let mut cancelled = false;
    let mut any_dmesg_readable = false;

    for (idx, &co_margin) in config.steps.iter().enumerate() {
        let step_index = idx + 1;
        if active_cores.is_empty() {
            break;
        }
        if stop_flag.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }

        let active_vec: Vec<u32> = active_cores.iter().copied().collect();
        on_progress(&SweepProgress {
            step_index,
            total_steps,
            co_margin,
            phase: SweepPhase::Applying,
            elapsed_secs: 0.0,
            target_secs: config.workload.target_duration_secs(),
            latest_all_core_mhz: None,
            latest_temp_c: None,
            latest_power_w: None,
            per_core_curve: std::collections::BTreeMap::new(),
            stable_secs: None,
            event_note: None,
        });

        let updates: Vec<(u32, i32)> = active_vec.iter().map(|&c| (c, co_margin)).collect();
        if let Err(err) = co::set_co_cores(transport, hw, &updates, config.allow_extreme, false) {
            results.push(SweepStepResult {
                step_index,
                co_margin,
                status: SweepStepStatus::FailedApply,
                exit_code: None,
                duration_secs: 0.0,
                iterations: None,
                peak_temp_c: None,
                avg_temp_c: None,
                peak_all_core_mhz: None,
                avg_all_core_mhz: None,
                peak_power_w: None,
                avg_power_w: None,
                mce_delta_corrected: 0,
                mce_delta_uncorrected: 0,
                new_mce_lines: Vec::new(),
                error: Some(err.to_string()),
            });
            break;
        }

        let step_start = Instant::now();
        let mut step_peak_temp: Option<f32> = None;
        let mut step_peak_power: Option<f32> = None;
        let mut step_peak_mhz: Option<f32> = None;
        let mut step_iters = 0u64;
        let mut step_ce = 0u64;
        let mut step_ue = 0u64;
        let mut step_mce_lines: Vec<String> = Vec::new();
        let mut failed_this_step: Vec<u32> = Vec::new();
        let mut passed_this_step = 0usize;

        match &config.workload {
            SweepWorkload::BuiltIn {
                workload,
                duration_secs,
                ..
            } => {
                let bench_cfg = BenchConfig {
                    cores: active_vec.clone(),
                    duration_per_core_secs: *duration_secs,
                    passes: 1,
                    workload: *workload,
                    sample_interval_ms: config.sample_interval_ms,
                    stop_on_error: false,
                };
                let target_total_secs = (*duration_secs).saturating_mul(active_vec.len() as u64);
                let bench_report = run_core_cycler(transport, hw, &bench_cfg, stop_flag, |p| {
                    on_progress(&SweepProgress {
                        step_index,
                        total_steps,
                        co_margin,
                        phase: SweepPhase::Running,
                        elapsed_secs: step_start.elapsed().as_secs_f64(),
                        target_secs: Some(target_total_secs),
                        latest_all_core_mhz: p.latest_freq_mhz,
                        latest_temp_c: p.latest_temp_c,
                        latest_power_w: None,
                        per_core_curve: std::collections::BTreeMap::new(),
                        stable_secs: None,
                        event_note: None,
                    });
                })?;

                any_dmesg_readable |= bench_report.dmesg_readable;
                if bench_report.cancelled {
                    cancelled = true;
                }
                for r in &bench_report.results {
                    step_iters = step_iters.saturating_add(r.iterations);
                    step_ce = step_ce.saturating_add(r.mce_delta_corrected);
                    step_ue = step_ue.saturating_add(r.mce_delta_uncorrected);
                    step_mce_lines.extend(r.new_mce_lines.iter().cloned());
                    if let Some(t) = r.peak_temp_c {
                        update_max(&mut step_peak_temp, t);
                    }
                    if let Some(p) = r.peak_power_w {
                        update_max(&mut step_peak_power, p);
                    }
                    if let Some(m) = r.peak_freq_mhz {
                        update_max(&mut step_peak_mhz, m);
                    }
                    match r.status {
                        CoreBenchStatus::Passed => {
                            best_per_core.insert(r.core_index, co_margin);
                            passed_this_step += 1;
                        }
                        CoreBenchStatus::Cancelled => {
                            cancelled = true;
                        }
                        CoreBenchStatus::FailedMce | CoreBenchStatus::FailedCompute => {
                            failed_this_step.push(r.core_index);
                        }
                    }
                }
            }
            SweepWorkload::ShellCommand { .. } | SweepWorkload::Command { .. } => {
                // External command in per-core mode: run once per active core, setting
                // ZENSMU_SWEEP_CORE so scripts (e.g. taskset / y-cruncher) can pin to that core.
                for &core in &active_vec {
                    if stop_flag.load(Ordering::Relaxed) {
                        cancelled = true;
                        break;
                    }
                    let mce_before = read_mce_counters();
                    any_dmesg_readable |= mce_before.dmesg_readable;
                    let step_ctx = StepContext {
                        transport,
                        hw,
                        sample_interval,
                        step_index,
                        total_steps,
                        co_margin,
                        mce_baseline: (mce_before.corrected_errors, mce_before.uncorrected_errors),
                        stop_flag,
                    };
                    let run = run_external_command(
                        &step_ctx,
                        &config.workload,
                        config.inherit_cmd_output,
                        &mut on_progress,
                    );
                    let mce_after = read_mce_counters();
                    any_dmesg_readable |= mce_after.dmesg_readable;
                    let ce = mce_after
                        .corrected_errors
                        .saturating_sub(mce_before.corrected_errors);
                    let ue = mce_after
                        .uncorrected_errors
                        .saturating_sub(mce_before.uncorrected_errors);
                    let lines =
                        diff_mce_lines(&mce_before.dmesg_mce_lines, &mce_after.dmesg_mce_lines);
                    step_ce = step_ce.saturating_add(ce);
                    step_ue = step_ue.saturating_add(ue);
                    let mce_failed = ce > 0 || ue > 0 || !lines.is_empty();
                    step_mce_lines.extend(lines);
                    if let Some(t) = run.telemetry.temp.peak {
                        update_max(&mut step_peak_temp, t);
                    }
                    if let Some(p) = run.telemetry.power.peak {
                        update_max(&mut step_peak_power, p);
                    }
                    if let Some(m) = run.telemetry.clock.peak {
                        update_max(&mut step_peak_mhz, m);
                    }
                    if run.status == SweepStepStatus::Cancelled {
                        cancelled = true;
                        break;
                    } else if mce_failed || run.status != SweepStepStatus::Passed {
                        failed_this_step.push(core);
                    } else {
                        best_per_core.insert(core, co_margin);
                        passed_this_step += 1;
                    }
                }
            }
        }

        // Immediately back off any core that failed at this step to its last passing CO.
        if !failed_this_step.is_empty() {
            let revert_updates: Vec<(u32, i32)> = failed_this_step
                .iter()
                .map(|&c| {
                    active_cores.remove(&c);
                    let safe_margin = best_per_core.get(&c).copied().unwrap_or(0);
                    failed_bounds.insert(c, (safe_margin, co_margin));
                    (c, safe_margin)
                })
                .collect();
            let _ = co::set_co_cores(transport, hw, &revert_updates, config.allow_extreme, false);
        }

        if passed_this_step > 0 {
            last_passed_co = Some(co_margin);
        }

        let status = if cancelled {
            SweepStepStatus::Cancelled
        } else if failed_this_step.is_empty() {
            SweepStepStatus::Passed
        } else if step_ce > 0 || step_ue > 0 || !step_mce_lines.is_empty() {
            SweepStepStatus::FailedMce
        } else {
            SweepStepStatus::FailedCompute
        };

        let error = if !failed_this_step.is_empty() {
            let list: Vec<String> = failed_this_step
                .iter()
                .map(|c| {
                    let prev = best_per_core.get(c).copied().unwrap_or(0);
                    format!("C{c}→{prev:+}")
                })
                .collect();
            Some(format!(
                "backed off {} core(s): [{}] ({} core(s) still advancing)",
                failed_this_step.len(),
                list.join(", "),
                active_cores.len()
            ))
        } else {
            None
        };

        results.push(SweepStepResult {
            step_index,
            co_margin,
            status,
            exit_code: None,
            duration_secs: step_start.elapsed().as_secs_f64(),
            iterations: Some(step_iters),
            peak_temp_c: step_peak_temp,
            avg_temp_c: step_peak_temp,
            peak_all_core_mhz: step_peak_mhz,
            avg_all_core_mhz: step_peak_mhz,
            peak_power_w: step_peak_power,
            avg_power_w: step_peak_power,
            mce_delta_corrected: step_ce,
            mce_delta_uncorrected: step_ue,
            new_mce_lines: step_mce_lines,
            error,
        });

        if cancelled || active_cores.is_empty() {
            break;
        }

        if step_index < total_steps
            && !cooldown.is_zero()
            && run_sweep_cooldown(
                transport,
                hw,
                step_index,
                total_steps,
                co_margin,
                cooldown,
                config.cooldown_secs,
                sample_interval,
                poll_slice,
                stop_flag,
                &mut on_progress,
            )
        {
            cancelled = true;
            break;
        }
    }

    // Optional step-1 per-core refinement for any core whose coarse pass->fail gap > 1.
    if config.refine_step_one && !cancelled && !failed_bounds.is_empty() {
        for (core, (passed_co, failed_co)) in failed_bounds {
            if cancelled {
                break;
            }
            let fine_steps = super::fine_steps_between(passed_co, failed_co);
            for co_margin in fine_steps {
                if stop_flag.load(Ordering::Relaxed) {
                    cancelled = true;
                    break;
                }
                let step_index = results.len() + 1;
                if co::set_co_cores(
                    transport,
                    hw,
                    &[(core, co_margin)],
                    config.allow_extreme,
                    false,
                )
                .is_err()
                {
                    break;
                }
                let step_start = Instant::now();
                let mut core_passed = false;
                let mut step_ce = 0u64;
                let mut step_ue = 0u64;
                let mut step_mce_lines = Vec::new();
                let mut step_peak_temp = None;
                let mut step_peak_power = None;
                let mut step_peak_mhz = None;
                let mut step_iters = 0u64;

                match &config.workload {
                    SweepWorkload::BuiltIn {
                        workload,
                        duration_secs,
                        ..
                    } => {
                        let bench_cfg = BenchConfig {
                            cores: vec![core],
                            duration_per_core_secs: *duration_secs,
                            passes: 1,
                            workload: *workload,
                            sample_interval_ms: config.sample_interval_ms,
                            stop_on_error: true,
                        };
                        let bench_report =
                            run_core_cycler(transport, hw, &bench_cfg, stop_flag, |p| {
                                on_progress(&SweepProgress {
                                    step_index,
                                    total_steps: step_index,
                                    co_margin,
                                    phase: SweepPhase::Running,
                                    elapsed_secs: step_start.elapsed().as_secs_f64(),
                                    target_secs: Some(*duration_secs),
                                    latest_all_core_mhz: p.latest_freq_mhz,
                                    latest_temp_c: p.latest_temp_c,
                                    latest_power_w: None,
                                    per_core_curve: std::collections::BTreeMap::new(),
                                    stable_secs: None,
                                    event_note: None,
                                });
                            })?;
                        any_dmesg_readable |= bench_report.dmesg_readable;
                        if bench_report.cancelled {
                            cancelled = true;
                        }
                        if let Some(r) = bench_report.results.first() {
                            step_iters = r.iterations;
                            step_ce = r.mce_delta_corrected;
                            step_ue = r.mce_delta_uncorrected;
                            step_mce_lines = r.new_mce_lines.clone();
                            step_peak_temp = r.peak_temp_c;
                            step_peak_power = r.peak_power_w;
                            step_peak_mhz = r.peak_freq_mhz;
                            core_passed = r.status == CoreBenchStatus::Passed;
                        }
                    }
                    SweepWorkload::ShellCommand { .. } | SweepWorkload::Command { .. } => {
                        let mce_before = read_mce_counters();
                        any_dmesg_readable |= mce_before.dmesg_readable;
                        let step_ctx = StepContext {
                            transport,
                            hw,
                            sample_interval,
                            step_index,
                            total_steps: step_index,
                            co_margin,
                            mce_baseline: (
                                mce_before.corrected_errors,
                                mce_before.uncorrected_errors,
                            ),
                            stop_flag,
                        };
                        let run = run_external_command(
                            &step_ctx,
                            &config.workload,
                            config.inherit_cmd_output,
                            &mut on_progress,
                        );
                        let mce_after = read_mce_counters();
                        any_dmesg_readable |= mce_after.dmesg_readable;
                        step_ce = mce_after
                            .corrected_errors
                            .saturating_sub(mce_before.corrected_errors);
                        step_ue = mce_after
                            .uncorrected_errors
                            .saturating_sub(mce_before.uncorrected_errors);
                        step_mce_lines =
                            diff_mce_lines(&mce_before.dmesg_mce_lines, &mce_after.dmesg_mce_lines);
                        step_peak_temp = run.telemetry.temp.peak;
                        step_peak_power = run.telemetry.power.peak;
                        step_peak_mhz = run.telemetry.clock.peak;
                        if run.status == SweepStepStatus::Cancelled {
                            cancelled = true;
                        }
                        core_passed = run.status == SweepStepStatus::Passed
                            && step_ce == 0
                            && step_ue == 0
                            && step_mce_lines.is_empty();
                    }
                }

                let status = if cancelled {
                    SweepStepStatus::Cancelled
                } else if core_passed {
                    best_per_core.insert(core, co_margin);
                    SweepStepStatus::Passed
                } else {
                    let safe_margin = best_per_core.get(&core).copied().unwrap_or(passed_co);
                    let _ = co::set_co_cores(
                        transport,
                        hw,
                        &[(core, safe_margin)],
                        config.allow_extreme,
                        false,
                    );
                    if step_ce > 0 || step_ue > 0 || !step_mce_lines.is_empty() {
                        SweepStepStatus::FailedMce
                    } else {
                        SweepStepStatus::FailedCompute
                    }
                };

                results.push(SweepStepResult {
                    step_index,
                    co_margin,
                    status,
                    exit_code: None,
                    duration_secs: step_start.elapsed().as_secs_f64(),
                    iterations: Some(step_iters),
                    peak_temp_c: step_peak_temp,
                    avg_temp_c: step_peak_temp,
                    peak_all_core_mhz: step_peak_mhz,
                    avg_all_core_mhz: step_peak_mhz,
                    peak_power_w: step_peak_power,
                    avg_power_w: step_peak_power,
                    mce_delta_corrected: step_ce,
                    mce_delta_uncorrected: step_ue,
                    new_mce_lines: step_mce_lines,
                    error: if core_passed {
                        None
                    } else {
                        let safe = best_per_core.get(&core).copied().unwrap_or(passed_co);
                        Some(format!(
                            "refine C{core}: failed at {co_margin:+}, locked at {safe:+}"
                        ))
                    },
                });

                if cancelled || !core_passed {
                    break;
                }
            }
        }
    }

    let passed = !cancelled && !best_per_core.is_empty();
    let (baseline_perf_iter_s, final_perf_iter_s, perf_delta_pct) =
        super::compute_perf_summary(&results);
    Ok(SweepReport {
        cpu_brand: hw.cpuid.as_ref().map(|c| c.brand.clone()),
        codename: hw.codename.display_name().to_string(),
        workload_label: format!(
            "per-core {}",
            config
                .workload
                .label_with_mem(hw.topology.logical_cpus, config.memory_percent)
        ),
        total_duration_secs: suite_start.elapsed().as_secs_f64(),
        passed,
        cancelled,
        dmesg_readable: any_dmesg_readable,
        last_passed_co,
        per_core: true,
        recommended_per_core: best_per_core,
        soak_stable_secs: None,
        baseline_perf_iter_s,
        final_perf_iter_s,
        perf_delta_pct,
        restored_state: None,
        results,
    })
}

/// Continuous all-core burst soak with live `+1` per-core auto-backoff:
///
/// 1. Measures an initial stock (`CO 0`) throughput baseline (`iter/s`).
/// 2. Applies the target starting CO (deepest offset in `config.steps`) to all physical cores.
/// 3. Runs repeated all-core bursts (`duration_secs` each, with a 500ms idle gap between bursts
///    to force peak-boost-to-load transients) with 1 pinned worker per physical core.
/// 4. Whenever a core fails compute verification or an MCE maps to that core, backs off ONLY
///    the failing core(s) by `+1` toward `0`, resets the error-free stability timer, and keeps
///    running all cores until the user stops it (`stop_flag`).
fn run_continuous_soak<F>(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    config: &SweepConfig,
    stop_flag: &Arc<AtomicBool>,
    mut on_progress: F,
) -> Result<SweepReport>
where
    F: FnMut(&SweepProgress),
{
    use std::collections::{BTreeMap, BTreeSet};

    let suite_start = Instant::now();
    let sample_interval = Duration::from_millis(config.sample_interval_ms);
    let poll_slice = Duration::from_millis(POLL_SLICE_MS);
    let burst_pause = Duration::from_millis(500);

    let (workload, burst_secs, threads) = match &config.workload {
        SweepWorkload::BuiltIn {
            workload,
            duration_secs,
            threads,
        } => (*workload, *duration_secs, *threads),
        _ => (BenchWorkload::Transient, 30, None),
    };

    let total_cores = hw.topology.physical_cores.max(1) as u32;
    let worker_count = resolve_worker_cpus(hw, threads).len().max(1);
    let target_start_co = config.steps.iter().copied().min().unwrap_or(-20);

    let mut curve: BTreeMap<u32, i32> = (0..total_cores).map(|c| (c, target_start_co)).collect();
    let mut results = Vec::new();
    let mut any_dmesg_readable = false;
    let mut cancelled = false;

    // Step 1: Quick baseline burst at CO 0 (capped at 5s) to measure initial performance.
    let baseline_secs = burst_secs.min(5);
    let mut baseline_perf_iter_s: Option<f64> = None;
    if !stop_flag.load(Ordering::Relaxed)
        && co::set_co_all(transport, hw, 0, config.allow_extreme, false).is_ok()
    {
        let (iters, dur, _, _, _, _) = run_soak_burst(
            transport,
            hw,
            workload,
            baseline_secs,
            threads,
            config.memory_percent,
            sample_interval,
            0,
            0,
            &BTreeMap::new(),
            None,
            stop_flag,
            &mut on_progress,
        );
        if dur > 0.05 && iters > 0 {
            baseline_perf_iter_s = Some(iters as f64 / dur);
        }
    }

    // Step 2: Apply target starting CO across all cores and start continuous soak bursts.
    let init_updates: Vec<(u32, i32)> = curve.iter().map(|(&c, &m)| (c, m)).collect();
    co::set_co_cores(transport, hw, &init_updates, config.allow_extreme, false)?;

    let mut stable_since = Instant::now();
    let mut burst_idx = 0usize;
    let mut final_perf_iter_s: Option<f64> = None;

    while !stop_flag.load(Ordering::Relaxed) {
        burst_idx += 1;
        let mce_before = read_mce_counters();
        any_dmesg_readable |= mce_before.dmesg_readable;

        let (iters, dur, failed_compute_cores, telem, burst_cancelled, _) = run_soak_burst(
            transport,
            hw,
            workload,
            burst_secs,
            threads,
            config.memory_percent,
            sample_interval,
            burst_idx,
            target_start_co,
            &curve,
            Some(stable_since.elapsed().as_secs_f64()),
            stop_flag,
            &mut on_progress,
        );

        let mce_after = read_mce_counters();
        any_dmesg_readable |= mce_after.dmesg_readable;
        let ce = mce_after
            .corrected_errors
            .saturating_sub(mce_before.corrected_errors);
        let ue = mce_after
            .uncorrected_errors
            .saturating_sub(mce_before.uncorrected_errors);
        let new_lines = diff_mce_lines(&mce_before.dmesg_mce_lines, &mce_after.dmesg_mce_lines);
        let mce_failed = ce > 0 || ue > 0 || !new_lines.is_empty();

        let has_compute_failure = !failed_compute_cores.is_empty();
        let mut failing_cores: BTreeSet<u32> = failed_compute_cores.into_iter().collect();
        let mce_attr = if mce_failed {
            let attr = attribute_mce_errors(hw, &mce_before, &mce_after, &new_lines);
            failing_cores.extend(&attr.core_indices);
            Some(attr)
        } else {
            None
        };

        let mut error_note = None;
        let mut live_event_line = None;
        let status = if burst_cancelled {
            cancelled = true;
            SweepStepStatus::Cancelled
        } else if !failing_cores.is_empty() {
            let prev_stable =
                crate::bench::sweep::format_duration_mm_ss(stable_since.elapsed().as_secs_f64());
            let mut backed_off = Vec::new();
            let mut updates = Vec::new();
            for c in &failing_cores {
                if let Some(margin) = curve.get_mut(c) {
                    let next = (*margin + 1).min(0);
                    *margin = next;
                    updates.push((*c, next));
                    backed_off.push(format!("C{c}→{next:+}"));
                }
            }
            let _ = co::set_co_cores(transport, hw, &updates, config.allow_extreme, false);
            stable_since = Instant::now();
            let reason = match (has_compute_failure, mce_failed) {
                (true, true) => "compute+MCE",
                (false, true) => "MCE",
                _ => "compute",
            };
            error_note = Some(format!(
                "burst #{burst_idx}: backed off [{}] (+1, {reason}), stability timer reset (was {prev_stable})",
                backed_off.join(", ")
            ));
            live_event_line = Some(format!(
                "Burst #{burst_idx} FAILED ({reason}, was stable {prev_stable}) | backed off [{}] (+1) | {} | timer reset",
                backed_off.join(", "),
                crate::bench::sweep::format_per_core_curve(&curve),
            ));
            if mce_failed {
                SweepStepStatus::FailedMce
            } else {
                SweepStepStatus::FailedCompute
            }
        } else if mce_failed {
            // Non-core (UMC/DRAM/FCLK/Data Fabric/SMU) or unattributed MCE:
            // NEVER blame Core 0 or blindly back off all cores — CO changes do not fix FCLK/DRAM.
            let prev_stable =
                crate::bench::sweep::format_duration_mm_ss(stable_since.elapsed().as_secs_f64());
            stable_since = Instant::now();
            let detail = mce_attr
                .as_ref()
                .and_then(|a| a.uncore_events.first())
                .cloned()
                .unwrap_or_else(|| {
                    "Unattributed MCE (no specific core identified in kernel log/sysfs)".into()
                });
            error_note = Some(format!(
                "burst #{burst_idx}: {detail} — CO unchanged, stability timer reset (was {prev_stable})"
            ));
            live_event_line = Some(format!(
                "Burst #{burst_idx} UNCORE/MCE (was stable {prev_stable}) | {detail} | CO unchanged | timer reset"
            ));
            SweepStepStatus::FailedMce
        } else {
            if dur > 0.05 && iters > 0 {
                final_perf_iter_s = Some(iters as f64 / dur);
            }
            SweepStepStatus::Passed
        };

        if let Some(event_line) = live_event_line {
            on_progress(&SweepProgress {
                step_index: burst_idx,
                total_steps: burst_idx,
                co_margin: target_start_co,
                phase: SweepPhase::Running,
                elapsed_secs: dur,
                target_secs: Some(burst_secs),
                latest_all_core_mhz: telem.clock.avg(),
                latest_temp_c: telem.temp.peak,
                latest_power_w: telem.power.peak,
                per_core_curve: curve.clone(),
                stable_secs: Some(0.0),
                event_note: Some(event_line),
            });
        }

        let avg_co = (curve.values().sum::<i32>() as f32 / total_cores as f32).round() as i32;
        results.push(SweepStepResult {
            step_index: burst_idx,
            co_margin: avg_co,
            status,
            exit_code: None,
            duration_secs: dur,
            iterations: Some(iters),
            peak_temp_c: telem.temp.peak,
            avg_temp_c: telem.temp.avg(),
            peak_all_core_mhz: telem.clock.peak,
            avg_all_core_mhz: telem.clock.avg(),
            peak_power_w: telem.power.peak,
            avg_power_w: telem.power.avg(),
            mce_delta_corrected: ce,
            mce_delta_uncorrected: ue,
            new_mce_lines: new_lines,
            error: error_note,
        });

        if cancelled || stop_flag.load(Ordering::Relaxed) {
            break;
        }

        // 0.5s idle pause between bursts so each burst creates a fresh peak-boost-to-load transient.
        let pause_start = Instant::now();
        while pause_start.elapsed() < burst_pause {
            if stop_flag.load(Ordering::Relaxed) {
                cancelled = true;
                break;
            }
            thread::sleep(poll_slice.min(burst_pause.saturating_sub(pause_start.elapsed())));
        }
    }

    let perf_delta_pct = match (baseline_perf_iter_s, final_perf_iter_s) {
        (Some(b), Some(f)) if b > 0.0 => Some(((f - b) / b) * 100.0),
        _ => None,
    };
    let avg_final_co = (curve.values().sum::<i32>() as f32 / total_cores as f32).round() as i32;
    let stable_secs = stable_since.elapsed().as_secs_f64();
    let soak_label = if workload == BenchWorkload::Memory {
        let mem_tag = format_memory_footprint_label(worker_count, config.memory_percent);
        format!(
            "continuous burst soak ({workload}, {burst_secs}s + 0.5s gap, {worker_count} thread(s), {mem_tag})"
        )
    } else {
        format!(
            "continuous burst soak ({workload}, {burst_secs}s + 0.5s gap, {worker_count} thread(s))"
        )
    };

    Ok(SweepReport {
        cpu_brand: hw.cpuid.as_ref().map(|c| c.brand.clone()),
        codename: hw.codename.display_name().to_string(),
        workload_label: soak_label,
        total_duration_secs: suite_start.elapsed().as_secs_f64(),
        passed: !results.is_empty(),
        cancelled,
        dmesg_readable: any_dmesg_readable,
        last_passed_co: Some(avg_final_co),
        per_core: true,
        recommended_per_core: curve,
        soak_stable_secs: Some(stable_secs),
        baseline_perf_iter_s,
        final_perf_iter_s,
        perf_delta_pct,
        restored_state: None,
        results,
    })
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn run_soak_burst<F: FnMut(&SweepProgress)>(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    workload: BenchWorkload,
    burst_secs: u64,
    threads: Option<usize>,
    memory_percent: Option<u8>,
    sample_interval: Duration,
    burst_idx: usize,
    co_margin: i32,
    curve: &std::collections::BTreeMap<u32, i32>,
    stable_base_secs: Option<f64>,
    stop_flag: &Arc<AtomicBool>,
    on_progress: &mut F,
) -> (
    u64,
    f64,
    Vec<u32>,
    TelemetryAccumulator,
    bool,
    Option<String>,
) {
    let target = Duration::from_secs(burst_secs.max(1));
    let poll_slice = Duration::from_millis(POLL_SLICE_MS);
    let burst_stop = Arc::new(AtomicBool::new(false));
    let total_iters = Arc::new(AtomicU64::new(0));
    let failed_cores: Arc<Mutex<Vec<u32>>> = Arc::new(Mutex::new(Vec::new()));

    let worker_cpus = resolve_worker_cpus(hw, threads);
    let core_targets: Vec<(u32, u32)> = worker_cpus
        .into_iter()
        .map(|linux_cpu| (physical_core_for_cpu(hw, linux_cpu).unwrap_or(0), linux_cpu))
        .collect();
    let total_workers = core_targets.len().max(1);
    let buf_words = buffer_words_for_with_mem(workload, total_workers, memory_percent);

    let mut handles = Vec::with_capacity(core_targets.len());
    for (w_idx, (core_idx, linux_cpu)) in core_targets.into_iter().enumerate() {
        let stop_w = Arc::clone(&burst_stop);
        let global_stop = Arc::clone(stop_flag);
        let iters_w = Arc::clone(&total_iters);
        let failed_w = Arc::clone(&failed_cores);
        if let Ok(h) = thread::Builder::new()
            .name(format!("zensmu-soak-w{w_idx}-c{core_idx}"))
            .spawn(move || {
                let _ = pin_current_thread_to_cpu(linux_cpu);
                let mut buf = if buf_words > 0 {
                    vec![0u64; buf_words]
                } else {
                    Vec::new()
                };
                let mut batch = (w_idx as u64).wrapping_mul(1_000_003);
                while !stop_w.load(Ordering::Relaxed) && !global_stop.load(Ordering::Relaxed) {
                    match run_workload_batch(workload, &mut buf, batch) {
                        Ok(d) => {
                            let _ = black_box(d);
                            batch = batch.wrapping_add(1);
                            iters_w.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(_) => {
                            if let Ok(mut guard) = failed_w.lock() {
                                guard.push(core_idx);
                            }
                            stop_w.store(true, Ordering::Release);
                            break;
                        }
                    }
                }
            })
        {
            handles.push(h);
        }
    }

    let start = Instant::now();
    let mut telem = TelemetryAccumulator::default();
    let mut last_sample = Instant::now();
    let mut burst_cancelled = false;

    while start.elapsed() < target {
        if stop_flag.load(Ordering::Relaxed) {
            burst_cancelled = true;
            break;
        }
        if burst_stop.load(Ordering::Relaxed) {
            break;
        }
        if last_sample.elapsed() >= sample_interval {
            let elapsed = start.elapsed().as_secs_f64();
            let sample = telem.sample(
                transport,
                hw,
                start.elapsed() >= Duration::from_millis(AVERAGE_WARMUP_MS),
            );
            on_progress(&SweepProgress {
                step_index: burst_idx,
                total_steps: burst_idx,
                co_margin,
                phase: SweepPhase::Running,
                elapsed_secs: elapsed,
                target_secs: Some(burst_secs),
                latest_all_core_mhz: sample.0,
                latest_temp_c: sample.1,
                latest_power_w: sample.2,
                per_core_curve: curve.clone(),
                stable_secs: stable_base_secs.map(|b| b + elapsed),
                event_note: None,
            });
            last_sample = Instant::now();
        }
        thread::sleep(poll_slice);
    }

    burst_stop.store(true, Ordering::Release);
    for h in handles {
        let _ = h.join();
    }

    let failed = failed_cores.lock().map(|g| g.clone()).unwrap_or_default();
    (
        total_iters.load(Ordering::Relaxed),
        start.elapsed().as_secs_f64(),
        failed,
        telem,
        burst_cancelled,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_sweep_cooldown<F: FnMut(&SweepProgress)>(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    step_index: usize,
    total_steps: usize,
    co_margin: i32,
    cooldown: Duration,
    cooldown_secs: u64,
    sample_interval: Duration,
    poll_slice: Duration,
    stop_flag: &Arc<AtomicBool>,
    on_progress: &mut F,
) -> bool {
    let cd_start = Instant::now();
    while cd_start.elapsed() < cooldown {
        if stop_flag.load(Ordering::Relaxed) {
            return true;
        }
        let tctl = pm_table::read_telemetry(transport, hw)
            .ok()
            .and_then(|s| s.tctl_value_c);
        on_progress(&SweepProgress {
            step_index,
            total_steps,
            co_margin,
            phase: SweepPhase::Cooldown,
            elapsed_secs: cd_start.elapsed().as_secs_f64(),
            target_secs: Some(cooldown_secs),
            latest_all_core_mhz: None,
            latest_temp_c: tctl,
            latest_power_w: None,
            per_core_curve: std::collections::BTreeMap::new(),
            stable_secs: None,
            event_note: None,
        });
        let left = cooldown.saturating_sub(cd_start.elapsed());
        if left.is_zero() {
            break;
        }
        thread::sleep(left.min(sample_interval).min(poll_slice * 4));
    }
    false
}
