//! Background Core-Cycler (`zensmu test`), Memory Stress (`zensmu memory test`),
//! and Undervolt Sweep (`zensmu sweep`) runner for `zensmu top`.

use super::app::App;
use super::types::{ConfirmAction, ConfirmModal, FlashKind};
use crossterm::event::KeyCode;
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread;
use zensmu_core::bench::sweep::{
    self, format_sweep_markdown, SweepConfig, SweepProgress, SweepReport, SweepWorkload,
    DEFAULT_SWEEP_COOLDOWN_SECS, DEFAULT_SWEEP_DURATION_SECS, DEFAULT_SWEEP_INTERVAL_MS,
};
use zensmu_core::bench::{
    format_memory_percent_label, run_core_cycler, run_memory_stress, BenchConfig, BenchProgress,
    BenchReport, BenchWorkload, MemoryTestConfig, MemoryTestProgress, MemoryTestReport,
    MEMORY_PERCENT_PRESETS,
};
use zensmu_core::hw::identity::HardwareContext;
use zensmu_core::session;
use zensmu_core::transport::SmuTransport;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TuiTestMode {
    CoreCycler,
    MemoryStress,
    UndervoltSweep,
}

impl TuiTestMode {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::CoreCycler => "Core-Cycler",
            Self::MemoryStress => "Memory Stress",
            Self::UndervoltSweep => "Undervolt Sweep",
        }
    }

    pub(super) fn next(self) -> Self {
        match self {
            Self::CoreCycler => Self::MemoryStress,
            Self::MemoryStress => Self::UndervoltSweep,
            Self::UndervoltSweep => Self::CoreCycler,
        }
    }

    pub(super) fn prev(self) -> Self {
        match self {
            Self::CoreCycler => Self::UndervoltSweep,
            Self::MemoryStress => Self::CoreCycler,
            Self::UndervoltSweep => Self::MemoryStress,
        }
    }
}

pub(super) enum TuiBenchMsg {
    CoreProgress(BenchProgress),
    CoreFinished(Result<BenchReport, String>),
    MemProgress(MemoryTestProgress),
    MemFinished(Result<MemoryTestReport, String>),
    SweepProgress(SweepProgress),
    SweepFinished(Result<SweepReport, String>),
    SweepRecoveryFailed(SweepReport, Arc<session::ConfirmationRollback>),
}

pub(super) struct TuiBenchState {
    worker: Option<thread::JoinHandle<()>>,
    pub(super) mode: TuiTestMode,
    pub(super) running: bool,
    pub(super) workload: BenchWorkload,
    // Core-Cycler settings
    pub(super) core_duration_secs: u64,
    pub(super) passes: u32,
    pub(super) stop_on_error: bool,
    pub(super) excluded_cores: BTreeSet<u32>,
    pub(super) core_cursor: u32,
    // Memory Stress settings
    pub(super) memtest_duration_secs: u64,
    pub(super) memtest_threads: Option<usize>,
    pub(super) memory_percent: Option<u8>,
    // Undervolt Sweep settings
    pub(super) sweep_preset_idx: usize,
    pub(super) sweep_duration_secs: u64,
    pub(super) sweep_cooldown_secs: u64,
    pub(super) keep_last_passed: bool,
    pub(super) sweep_per_core: bool,
    pub(super) sweep_refine: bool,
    pub(super) sweep_soak: bool,
    // Live progress & last reports
    pub(super) core_progress: Option<BenchProgress>,
    pub(super) core_report: Option<BenchReport>,
    pub(super) memtest_progress: Option<MemoryTestProgress>,
    pub(super) memtest_report: Option<MemoryTestReport>,
    pub(super) sweep_progress: Option<SweepProgress>,
    pub(super) sweep_events: Vec<String>,
    pub(super) sweep_report: Option<SweepReport>,
    pub(super) error: Option<String>,
    sweep_exit_error: Option<String>,
    pending_rollback: Option<Arc<session::ConfirmationRollback>>,
    pub(super) stop_flag: Arc<AtomicBool>,
    pub(super) rx: Option<Receiver<TuiBenchMsg>>,
    #[cfg(test)]
    pub(super) markdown_export_path_override: Option<PathBuf>,
}

impl Default for TuiBenchState {
    fn default() -> Self {
        Self {
            mode: TuiTestMode::CoreCycler,
            running: false,
            workload: BenchWorkload::Mixed,
            core_duration_secs: 15,
            passes: 1,
            stop_on_error: true,
            excluded_cores: BTreeSet::new(),
            core_cursor: 0,
            memtest_duration_secs: 30,
            memtest_threads: None,
            memory_percent: None,
            sweep_preset_idx: 0,
            sweep_duration_secs: DEFAULT_SWEEP_DURATION_SECS,
            sweep_cooldown_secs: DEFAULT_SWEEP_COOLDOWN_SECS,
            keep_last_passed: false,
            sweep_per_core: false,
            sweep_refine: false,
            sweep_soak: false,
            core_progress: None,
            worker: None,
            core_report: None,
            memtest_progress: None,
            memtest_report: None,
            sweep_progress: None,
            sweep_events: Vec::new(),
            sweep_report: None,
            error: None,
            sweep_exit_error: None,
            pending_rollback: None,
            stop_flag: Arc::new(AtomicBool::new(false)),
            rx: None,
            #[cfg(test)]
            markdown_export_path_override: None,
        }
    }
}

fn sweep_recovery_error(report: &SweepReport) -> String {
    report
        .restored_state
        .clone()
        .unwrap_or_else(|| "Sweep recovery failed".into())
}

impl TuiBenchState {
    fn begin_run(
        &mut self,
        worker: thread::JoinHandle<()>,
        stop_flag: Arc<AtomicBool>,
        rx: Receiver<TuiBenchMsg>,
    ) {
        self.worker = Some(worker);
        self.running = true;
        self.error = None;
        self.stop_flag = stop_flag;
        self.rx = Some(rx);
    }

    fn finish_run(&mut self, error: Option<String>) {
        self.running = false;
        self.core_progress = None;
        self.memtest_progress = None;
        self.sweep_progress = None;
        self.rx = None;
        self.error = error;
    }

    fn record_sweep_exit(&mut self, event: &TuiBenchMsg) {
        if self.pending_rollback.is_some() {
            return;
        }
        match event {
            TuiBenchMsg::SweepRecoveryFailed(report, rollback) => {
                self.pending_rollback = Some(rollback.clone());
                self.sweep_exit_error = Some(sweep_recovery_error(report));
            }
            TuiBenchMsg::SweepFinished(Err(error)) => self.sweep_exit_error = Some(error.clone()),
            TuiBenchMsg::SweepFinished(Ok(_)) => self.sweep_exit_error = None,
            _ => {}
        }
    }

    pub(super) fn stop_and_join(&mut self) -> zensmu_core::Result<()> {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.join().map_err(|_| {
                zensmu_core::Error::InvalidInput(
                    "test worker panicked; could not confirm recovery".into(),
                )
            })?;
        }
        if let Some(rx) = self.rx.take() {
            for event in rx.try_iter() {
                self.record_sweep_exit(&event);
            }
        }
        if let Some(error) = &self.sweep_exit_error {
            return Err(zensmu_core::Error::InvalidInput(error.clone()));
        }
        Ok(())
    }

    /// Return the ordered list of physical cores currently selected for Core-Cycler.
    pub(super) fn selected_cores(&self, hw: &HardwareContext) -> Vec<u32> {
        let total = hw.topology.physical_cores.max(1) as u32;
        (0..total)
            .filter(|c| !self.excluded_cores.contains(c))
            .collect()
    }

    /// Return `(preset_name, co_steps)` for the currently selected sweep preset.
    pub(super) fn sweep_preset(&self, hw: &HardwareContext) -> (&'static str, Vec<i32>) {
        match self.sweep_preset_idx % 5 {
            0 => ("Safe default", sweep::default_co_steps(hw)),
            1 => ("Conservative", vec![0, -10, -15, -20]),
            2 => {
                let soft_min = hw.capabilities.co_bounds.map(|b| b.soft_min).unwrap_or(-25);
                let steps = [0, -5, -10, -15, -20, -25, -30]
                    .into_iter()
                    .filter(|&v| v >= soft_min)
                    .collect();
                ("Fine 5-step", steps)
            }
            3 => {
                let soft_min = hw.capabilities.co_bounds.map(|b| b.soft_min).unwrap_or(-25);
                let start = (soft_min + 10).min(-15);
                let steps = sweep::build_co_range(start, soft_min, 1).unwrap_or_else(|_| {
                    vec![-15, -16, -17, -18, -19, -20, -21, -22, -23, -24, -25]
                });
                ("Fine 1-step", steps)
            }
            _ => ("Deep (extreme)", vec![0, -15, -25, -30, -35, -40]),
        }
    }
}

impl Drop for TuiBenchState {
    fn drop(&mut self) {
        let _ = self.stop_and_join();
    }
}

fn cycle_u64(current: u64, options: &[u64]) -> u64 {
    let idx = options.iter().position(|&v| v == current).unwrap_or(0);
    options[(idx + 1) % options.len()]
}

fn cycle_mem_threads(current: Option<usize>, hw: &HardwareContext) -> Option<usize> {
    let logical = hw.topology.logical_cpus.max(1);
    let physical = hw.topology.physical_cores.max(1);
    let mut opts = vec![None, Some(1)];
    for n in [2, 4, 8, physical] {
        if n > 1 && n < logical && !opts.contains(&Some(n)) {
            opts.push(Some(n));
        }
    }
    let idx = opts.iter().position(|&o| o == current).unwrap_or(0);
    opts[(idx + 1) % opts.len()]
}

impl App {
    pub(super) fn handle_bench_key(
        &mut self,
        code: KeyCode,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
    ) {
        if self.bench.running {
            match code {
                KeyCode::Char('s') | KeyCode::Char('S') | KeyCode::Esc => {
                    self.stop_active_bench();
                }
                _ => self.handle_non_tune_key(code, transport, hw),
            }
            return;
        }

        match code {
            KeyCode::Char('m') => {
                self.bench.mode = self.bench.mode.next();
                self.set_flash(format!("Test mode: {}", self.bench.mode.label()));
            }
            KeyCode::Char('c') => match self.bench.mode {
                TuiTestMode::CoreCycler | TuiTestMode::UndervoltSweep => {
                    self.bench.workload = self.bench.workload.next();
                    self.set_flash(format!("Workload: {}", self.bench.workload));
                }
                TuiTestMode::MemoryStress => {
                    self.bench.memtest_threads = cycle_mem_threads(self.bench.memtest_threads, hw);
                    let label = self
                        .bench
                        .memtest_threads
                        .map(|n| format!("{n} thread(s)"))
                        .unwrap_or_else(|| format!("All ({} logical)", hw.topology.logical_cpus));
                    self.set_flash(format!("Memory test threads: {label}"));
                }
            },
            KeyCode::Char('d') => match self.bench.mode {
                TuiTestMode::CoreCycler => {
                    self.bench.core_duration_secs =
                        cycle_u64(self.bench.core_duration_secs, &[5, 15, 30, 60]);
                    self.set_flash(format!(
                        "Core-Cycler duration: {}s/core",
                        self.bench.core_duration_secs
                    ));
                }
                TuiTestMode::MemoryStress => {
                    self.bench.memtest_duration_secs =
                        cycle_u64(self.bench.memtest_duration_secs, &[10, 30, 60, 120, 300]);
                    self.set_flash(format!(
                        "Memory test duration: {}s",
                        self.bench.memtest_duration_secs
                    ));
                }
                TuiTestMode::UndervoltSweep => {
                    self.bench.sweep_duration_secs =
                        cycle_u64(self.bench.sweep_duration_secs, &[10, 30, 60, 120]);
                    self.set_flash(format!(
                        "Sweep duration: {}s/step",
                        self.bench.sweep_duration_secs
                    ));
                }
            },
            KeyCode::Char('n') => match self.bench.mode {
                TuiTestMode::CoreCycler => {
                    self.bench.passes = match self.bench.passes {
                        1 => 2,
                        2 => 3,
                        _ => 1,
                    };
                    self.set_flash(format!("Core-Cycler passes: {}", self.bench.passes));
                }
                TuiTestMode::MemoryStress => {}
                TuiTestMode::UndervoltSweep => {
                    self.bench.sweep_cooldown_secs =
                        cycle_u64(self.bench.sweep_cooldown_secs, &[0, 3, 5, 10]);
                    self.set_flash(format!(
                        "Sweep cooldown: {}s",
                        self.bench.sweep_cooldown_secs
                    ));
                }
            },
            KeyCode::Char('v') => match self.bench.mode {
                TuiTestMode::CoreCycler => {
                    self.bench.stop_on_error = !self.bench.stop_on_error;
                    self.set_flash(format!(
                        "Core-Cycler stop-on-error: {}",
                        if self.bench.stop_on_error {
                            "ON"
                        } else {
                            "OFF"
                        }
                    ));
                }
                TuiTestMode::MemoryStress => {}
                TuiTestMode::UndervoltSweep => {
                    self.bench.sweep_preset_idx = (self.bench.sweep_preset_idx + 1) % 5;
                    let (name, steps) = self.bench.sweep_preset(hw);
                    let list = steps
                        .iter()
                        .map(|s| s.to_string())
                        .collect::<Vec<_>>()
                        .join(",");
                    self.set_flash(format!("Sweep preset: {name} [{list}]"));
                }
            },
            KeyCode::Up | KeyCode::Char('k') if self.bench.mode == TuiTestMode::CoreCycler => {
                let total = hw.topology.physical_cores.max(1) as u32;
                self.bench.core_cursor = if self.bench.core_cursor == 0 {
                    total - 1
                } else {
                    self.bench.core_cursor - 1
                };
            }
            KeyCode::Down | KeyCode::Char('j') if self.bench.mode == TuiTestMode::CoreCycler => {
                let total = hw.topology.physical_cores.max(1) as u32;
                self.bench.core_cursor = (self.bench.core_cursor + 1) % total;
            }
            KeyCode::Char('o') if self.bench.mode == TuiTestMode::CoreCycler => {
                let total = hw.topology.physical_cores.max(1) as u32;
                let core = self.bench.core_cursor.min(total - 1);
                if self.bench.excluded_cores.contains(&core) {
                    self.bench.excluded_cores.remove(&core);
                    self.set_flash(format!("Core {core} enabled for Core-Cycler"));
                } else {
                    self.bench.excluded_cores.insert(core);
                    self.set_flash(format!("Core {core} excluded from Core-Cycler"));
                }
            }
            KeyCode::Char('a') if self.bench.mode == TuiTestMode::CoreCycler => {
                self.bench.excluded_cores.clear();
                self.set_flash(format!(
                    "All {} physical cores selected for Core-Cycler",
                    hw.topology.physical_cores
                ));
            }
            KeyCode::Char('N') | KeyCode::Char('u')
                if self.bench.mode == TuiTestMode::CoreCycler =>
            {
                let total = hw.topology.physical_cores.max(1) as u32;
                self.bench.excluded_cores = (0..total).collect();
                self.set_flash("All cores unchecked — toggle cores with 'o' or press 'a' for all");
            }
            KeyCode::Char('k') if self.bench.mode == TuiTestMode::UndervoltSweep => {
                self.bench.keep_last_passed = !self.bench.keep_last_passed;
                self.set_flash(if self.bench.keep_last_passed {
                    "Post-sweep: keep deepest passing CO"
                } else {
                    "Post-sweep: restore pre-sweep snapshot"
                });
            }
            KeyCode::Char('P') if self.bench.mode == TuiTestMode::UndervoltSweep => {
                self.bench.sweep_per_core = !self.bench.sweep_per_core;
                self.set_flash(if self.bench.sweep_per_core {
                    "Sweep mode: Per-Core (auto-backs off failing cores)"
                } else {
                    "Sweep mode: All-Core (fail-fast)"
                });
            }
            KeyCode::Char('f') if self.bench.mode == TuiTestMode::UndervoltSweep => {
                self.bench.sweep_refine = !self.bench.sweep_refine;
                self.set_flash(if self.bench.sweep_refine {
                    "Sweep Step-1 Refine: ON (auto-refines failing coarse gaps by 1)"
                } else {
                    "Sweep Step-1 Refine: OFF"
                });
            }
            KeyCode::Char('o') if self.bench.mode == TuiTestMode::UndervoltSweep => {
                self.bench.sweep_soak = !self.bench.sweep_soak;
                self.set_flash(if self.bench.sweep_soak {
                    "Sweep Continuous Burst Soak: ON (all-core bursts +0.5s gap, +1 per-core back-off until stopped)"
                } else {
                    "Sweep Continuous Burst Soak: OFF"
                });
            }
            KeyCode::Char('M')
                if matches!(
                    self.bench.mode,
                    TuiTestMode::MemoryStress | TuiTestMode::UndervoltSweep
                ) =>
            {
                let idx = MEMORY_PERCENT_PRESETS
                    .iter()
                    .position(|&p| p == self.bench.memory_percent)
                    .unwrap_or(0);
                self.bench.memory_percent =
                    MEMORY_PERCENT_PRESETS[(idx + 1) % MEMORY_PERCENT_PRESETS.len()];
                self.set_flash(format!(
                    "Memory stress RAM target: {}",
                    format_memory_percent_label(self.bench.memory_percent)
                ));
            }
            KeyCode::Char('x') => {
                self.allow_extreme = !self.allow_extreme;
                self.set_flash_kind(
                    if self.allow_extreme {
                        "Allow Extreme ON (hard bounds still enforced)"
                    } else {
                        "Allow Extreme OFF (soft floor enforced)"
                    },
                    if self.allow_extreme {
                        FlashKind::Warn
                    } else {
                        FlashKind::Info
                    },
                );
            }
            KeyCode::Char('e') => {
                self.save_sweep_markdown();
            }
            KeyCode::Char('g') | KeyCode::Enter => match self.bench.mode {
                TuiTestMode::CoreCycler => self.start_core_cycler(hw),
                TuiTestMode::MemoryStress => self.start_memory_stress(hw),
                TuiTestMode::UndervoltSweep => self.open_sweep_confirm_modal(transport, hw),
            },
            _ => self.handle_non_tune_key(code, transport, hw),
        }
    }

    pub(super) fn stop_active_bench(&mut self) {
        if self.bench.running {
            self.bench.stop_flag.store(true, Ordering::Relaxed);
            self.set_flash_kind("Stopping active test / sweep…", FlashKind::Warn);
        }
    }

    pub(super) fn start_core_cycler(&mut self, hw: &HardwareContext) {
        if self.bench.running {
            return;
        }
        let selected = self.bench.selected_cores(hw);
        if selected.is_empty() {
            self.set_flash_kind(
                "No cores selected — toggle at least one core ('o') or press 'a' for all",
                FlashKind::Warn,
            );
            return;
        }
        let cfg = BenchConfig {
            cores: if selected.len() == hw.topology.physical_cores {
                Vec::new()
            } else {
                selected
            },
            duration_per_core_secs: self.bench.core_duration_secs,
            passes: self.bench.passes,
            workload: self.bench.workload,
            sample_interval_ms: 500,
            stop_on_error: self.bench.stop_on_error,
        };
        let hw_clone = hw.clone();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop_flag);
        let (tx, rx) = mpsc::channel();

        let worker_transport = self.worker_transport.clone();
        let spawned = thread::Builder::new()
            .name("zensmu-tui-bench".into())
            .spawn(move || {
                let transport = worker_transport.as_ref();
                let tx_prog = tx.clone();
                let res = run_core_cycler(transport, &hw_clone, &cfg, &stop_bg, |p| {
                    let _ = tx_prog.send(TuiBenchMsg::CoreProgress(p.clone()));
                })
                .map_err(|e| e.to_string());
                let _ = tx.send(TuiBenchMsg::CoreFinished(res));
            });

        match spawned {
            Ok(worker) => {
                self.bench.begin_run(worker, stop_flag, rx);
                self.bench.core_progress = None;
                self.bench.core_report = None;
                self.set_flash_kind(
                    format!(
                        "Started unprivileged Core-Cycler ({}, {}s/core, {} pass(es))",
                        self.bench.workload, self.bench.core_duration_secs, self.bench.passes
                    ),
                    FlashKind::Info,
                );
            }
            Err(err) => {
                let msg = format!("Failed to start Core-Cycler thread: {err}");
                self.bench.error = Some(msg.clone());
                self.set_flash_kind(msg, FlashKind::Error);
            }
        }
    }

    pub(super) fn start_memory_stress(&mut self, hw: &HardwareContext) {
        if self.bench.running {
            return;
        }
        let cfg = MemoryTestConfig {
            duration_secs: self.bench.memtest_duration_secs,
            threads: self.bench.memtest_threads,
            sample_interval_ms: 500,
            memory_percent: self.bench.memory_percent,
        };
        let hw_clone = hw.clone();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop_flag);
        let (tx, rx) = mpsc::channel();

        let worker_transport = self.worker_transport.clone();
        let spawned = thread::Builder::new()
            .name("zensmu-tui-memtest".into())
            .spawn(move || {
                let transport = worker_transport.as_ref();
                let tx_prog = tx.clone();
                let res = run_memory_stress(transport, &hw_clone, &cfg, &stop_bg, |p| {
                    let _ = tx_prog.send(TuiBenchMsg::MemProgress(p.clone()));
                })
                .map_err(|e| e.to_string());
                let _ = tx.send(TuiBenchMsg::MemFinished(res));
            });

        match spawned {
            Ok(worker) => {
                self.bench.begin_run(worker, stop_flag, rx);
                self.bench.memtest_progress = None;
                self.bench.memtest_report = None;
                let thr_label = self
                    .bench
                    .memtest_threads
                    .map(|n| format!("{n} threads"))
                    .unwrap_or_else(|| "all threads".into());
                self.set_flash_kind(
                    format!(
                        "Started unprivileged DRAM stress test ({thr_label}, {}s)",
                        self.bench.memtest_duration_secs
                    ),
                    FlashKind::Info,
                );
            }
            Err(err) => {
                let msg = format!("Failed to start Memory Stress thread: {err}");
                self.bench.error = Some(msg.clone());
                self.set_flash_kind(msg, FlashKind::Error);
            }
        }
    }

    pub(super) fn open_sweep_confirm_modal(
        &mut self,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
    ) {
        if self.bench.running {
            return;
        }
        let (preset_name, steps) = self.bench.sweep_preset(hw);
        let config = SweepConfig {
            steps: steps.clone(),
            workload: SweepWorkload::BuiltIn {
                workload: self.bench.workload,
                duration_secs: self.bench.sweep_duration_secs,
                threads: None,
            },
            sample_interval_ms: DEFAULT_SWEEP_INTERVAL_MS,
            cooldown_secs: self.bench.sweep_cooldown_secs,
            allow_extreme: self.allow_extreme,
            inherit_cmd_output: false,
            per_core: self.bench.sweep_per_core,
            refine_step_one: self.bench.sweep_refine,
            soak: self.bench.sweep_soak,
            memory_percent: self.bench.memory_percent,
        };

        match sweep::validate_sweep_config(transport, &config, hw) {
            Ok(ops) => {
                let step_list = steps
                    .iter()
                    .map(|s| s.to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                let post = if self.bench.keep_last_passed {
                    "keep deepest passing CO"
                } else {
                    "restore pre-sweep snapshot"
                };
                let retry = if self.bench.pending_rollback.is_some() {
                    "Retry previous sweep recovery before starting · "
                } else {
                    ""
                };
                self.confirm_modal = Some(ConfirmModal::ops_modal(
                    format!(" Dry-Run Preview — Undervolt Sweep ({preset_name}) "),
                    format!(
                        "{retry}Steps [{step_list}] · {} {}s/step · cooldown {}s · fail-fast · {post}",
                        self.bench.workload,
                        self.bench.sweep_duration_secs,
                        self.bench.sweep_cooldown_secs
                    ),
                    ConfirmAction::RunSweep {
                        config,
                        keep_last_passed: self.bench.keep_last_passed,
                    },
                    ops,
                    self.allow_extreme,
                ));
            }
            Err(err) => {
                let msg = format!("Sweep validation failed: {err}");
                self.bench.error = Some(msg.clone());
                self.set_flash_kind(msg, FlashKind::Error);
            }
        }
    }

    pub(super) fn start_undervolt_sweep(
        &mut self,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
        config: SweepConfig,
        keep_last_passed: bool,
    ) {
        if self.bench.running {
            return;
        }
        let preparation = (|| {
            let planned = sweep::validate_sweep_config(transport, &config, hw)?;
            if let Some(previous) = &self.bench.pending_rollback {
                previous.restore(transport, hw)?;
                self.bench.pending_rollback = None;
                self.bench.sweep_exit_error = None;
            }
            let snapshot = session::capture_snapshot(transport, hw)?;
            let rollback = session::ConfirmationRollback::plan(hw, &snapshot, &planned)?;
            let _ = self.snapshot_store.ensure_boot_baseline(&snapshot);
            let _ = self.snapshot_store.save_last_state(&snapshot);
            Ok::<_, zensmu_core::Error>(rollback)
        })();
        let rollback = match preparation {
            Ok(plan) => plan,
            Err(error) => {
                self.set_flash_kind(
                    format!("Sweep cannot be restored: {error}"),
                    FlashKind::Error,
                );
                return;
            }
        };

        let hw_clone = hw.clone();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop_flag);
        let (tx, rx) = mpsc::channel();

        let worker_transport = self.worker_transport.clone();
        let spawned = thread::Builder::new()
            .name("zensmu-tui-sweep".into())
            .spawn(move || {
                let bg_transport = worker_transport.as_ref();
                let tx_prog = tx.clone();
                let result =
                    sweep::run_undervolt_sweep(bg_transport, &hw_clone, &config, &stop_bg, |p| {
                        let _ = tx_prog.send(TuiBenchMsg::SweepProgress(p.clone()));
                    });
                let event = match result {
                    Ok(mut report) => {
                        if sweep::finish_sweep(
                            bg_transport,
                            &hw_clone,
                            &mut report,
                            keep_last_passed,
                            config.allow_extreme,
                            &rollback,
                        ) {
                            TuiBenchMsg::SweepFinished(Ok(report))
                        } else {
                            TuiBenchMsg::SweepRecoveryFailed(report, Arc::new(rollback))
                        }
                    }
                    Err(error) => TuiBenchMsg::SweepFinished(Err(error.to_string())),
                };
                let _ = tx.send(event);
            });

        match spawned {
            Ok(worker) => {
                self.bench.begin_run(worker, stop_flag, rx);
                self.bench.sweep_progress = None;
                self.bench.sweep_events.clear();
                self.bench.sweep_report = None;
                self.set_flash_kind(
                    "Started fail-fast undervolt sweep (press 's' or Esc to stop)",
                    FlashKind::Info,
                );
            }
            Err(err) => {
                let msg = format!("Failed to start sweep thread: {err}");
                self.bench.error = Some(msg.clone());
                self.set_flash_kind(msg, FlashKind::Error);
            }
        }
    }

    pub(super) fn save_sweep_markdown(&mut self) {
        let Some(ref report) = self.bench.sweep_report else {
            self.set_flash_kind("No sweep report to export yet", FlashKind::Warn);
            return;
        };
        #[cfg(test)]
        let path = self
            .bench
            .markdown_export_path_override
            .clone()
            .unwrap_or_else(|| PathBuf::from("/tmp/zensmu-sweep.md"));
        #[cfg(not(test))]
        let path = PathBuf::from("/tmp/zensmu-sweep.md");

        let md = format_sweep_markdown(report);
        match fs::write(&path, md) {
            Ok(()) => self.set_flash_kind(
                format!("Saved Markdown report -> {}", path.display()),
                FlashKind::Success,
            ),
            Err(err) => self.set_flash_kind(
                format!("Failed to write '{}': {err}", path.display()),
                FlashKind::Error,
            ),
        }
    }

    /// Drain background Core-Cycler / Undervolt Sweep progress and completion events.
    pub(super) fn drain_bench_events(
        &mut self,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
    ) {
        let mut drained = Vec::new();
        let mut disconnected = false;
        if let Some(ref rx) = self.bench.rx {
            loop {
                match rx.try_recv() {
                    Ok(msg) => drained.push(msg),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }

        let mut refresh_after_sweep = false;
        for msg in drained {
            self.bench.record_sweep_exit(&msg);
            match msg {
                TuiBenchMsg::CoreProgress(p) => {
                    self.bench.core_progress = Some(p);
                }
                TuiBenchMsg::CoreFinished(Ok(report)) => {
                    self.bench.finish_run(None);
                    let (kind, msg) = if report.cancelled {
                        (
                            FlashKind::Warn,
                            format!(
                                "Core-Cycler cancelled ({} core result(s))",
                                report.results.len()
                            ),
                        )
                    } else if report.passed {
                        (
                            FlashKind::Success,
                            format!(
                                "Core-Cycler PASSED ({} pass(es), {:.1}s)",
                                report.passes_completed, report.total_duration_secs
                            ),
                        )
                    } else {
                        let failed = report
                            .failed_cores
                            .iter()
                            .map(|c| format!("C{c}"))
                            .collect::<Vec<_>>()
                            .join(", ");
                        (FlashKind::Error, format!("Core-Cycler FAILED on {failed}"))
                    };
                    self.bench.core_report = Some(report);
                    self.set_flash_kind(msg, kind);
                }
                TuiBenchMsg::CoreFinished(Err(err)) => {
                    self.bench.finish_run(Some(err.clone()));
                    self.set_flash_kind(format!("Core-Cycler error: {err}"), FlashKind::Error);
                }
                TuiBenchMsg::MemProgress(p) => {
                    self.bench.memtest_progress = Some(p);
                }
                TuiBenchMsg::MemFinished(Ok(report)) => {
                    self.bench.finish_run(None);
                    let (kind, msg) = if report.cancelled {
                        (
                            FlashKind::Warn,
                            format!(
                                "Memory Stress cancelled ({:.2} GiB verified in {:.1}s)",
                                report.bytes_verified_gb, report.duration_secs
                            ),
                        )
                    } else if report.passed {
                        (
                            FlashKind::Success,
                            format!(
                                "Memory Stress PASSED ({:.2} GiB @ {:.2} GB/s)",
                                report.bytes_verified_gb, report.throughput_gb_s
                            ),
                        )
                    } else {
                        (
                            FlashKind::Error,
                            report
                                .error
                                .clone()
                                .unwrap_or_else(|| "Memory Stress FAILED".into()),
                        )
                    };
                    self.bench.memtest_report = Some(report);
                    self.set_flash_kind(msg, kind);
                }
                TuiBenchMsg::MemFinished(Err(err)) => {
                    self.bench.finish_run(Some(err.clone()));
                    self.set_flash_kind(format!("Memory Stress error: {err}"), FlashKind::Error);
                }
                TuiBenchMsg::SweepProgress(p) => {
                    if let Some(ref note) = p.event_note {
                        self.bench.sweep_events.push(note.clone());
                        if self.bench.sweep_events.len() > 12 {
                            self.bench.sweep_events.remove(0);
                        }
                    }
                    self.bench.sweep_progress = Some(p);
                }
                TuiBenchMsg::SweepFinished(Ok(report)) => {
                    self.bench.finish_run(None);
                    refresh_after_sweep = true;
                    let (kind, msg) = if report.cancelled {
                        (
                            FlashKind::Warn,
                            format!(
                                "Sweep cancelled ({} step(s) recorded)",
                                report.results.len()
                            ),
                        )
                    } else if report.passed {
                        let deepest = report
                            .last_passed_co
                            .map(|c| format!("deepest CO {c:+}"))
                            .unwrap_or_else(|| "all steps passed".into());
                        (
                            FlashKind::Success,
                            format!("Undervolt sweep PASSED ({deepest}) — press 'e' for Markdown"),
                        )
                    } else {
                        let deepest = report
                            .last_passed_co
                            .map(|c| format!("last pass CO {c:+}"))
                            .unwrap_or_else(|| "no passing step".into());
                        (
                            FlashKind::Warn,
                            format!(
                                "Sweep stopped on first issue ({deepest}) — press 'e' for Markdown"
                            ),
                        )
                    };
                    self.bench.sweep_report = Some(report);
                    self.set_flash_kind(msg, kind);
                }
                TuiBenchMsg::SweepRecoveryFailed(report, _) => {
                    let error = sweep_recovery_error(&report);
                    self.bench.finish_run(Some(error.clone()));
                    self.bench.sweep_report = Some(report);
                    refresh_after_sweep = true;
                    self.set_flash_kind(error, FlashKind::Error);
                }
                TuiBenchMsg::SweepFinished(Err(err)) => {
                    self.bench.finish_run(Some(err.clone()));
                    refresh_after_sweep = true;
                    self.set_flash_kind(format!("Sweep error: {err}"), FlashKind::Error);
                }
            }
        }

        if disconnected && self.bench.running {
            let msg = "Background test worker exited unexpectedly".to_string();
            self.bench.finish_run(Some(msg.clone()));
            self.set_flash_kind(msg, FlashKind::Error);
        }

        if refresh_after_sweep {
            self.refresh_mailbox(transport, hw);
            self.poll_telemetry(transport, hw);
        }
    }
}
