//! Validated, restorable CPU Curve Optimizer autotuning.

use super::runner::{run_core_cycler_with_partial_report, BenchWorkerFailure};
use super::system::pin_current_thread_to_cpu;
use super::{
    validate_bench_config, BenchConfig, BenchProgress, BenchReport, CoreBenchResult,
    CoreBenchStatus, MAX_DURATION_PER_CORE_SECS,
};
use crate::error::{Error, Result};
use crate::hw::identity::HardwareContext;
use crate::hw::profiles::CoBounds;
use crate::ops::co::{self, MailboxHealthCache};
use crate::safety::snapshot::SmuStateSnapshot;
use crate::session::ConfirmationRollback;
use crate::transport::SmuTransport;
use crate::types::PlannedOp;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

mod checkpoint;
pub use checkpoint::{
    AutotuneCheckpoint, AutotuneCursor, AutotuneIdentity, AutotuneInterruption,
    AutotuneRestoreSource, AUTOTUNE_CHECKPOINT_SCHEMA,
};

mod discovery;
pub use discovery::{
    read_autotune_recovery, AutotuneRecoveryPreview, AutotuneRecoverySession,
    AutotuneRecoveryState, AutotuneRecoverySummary,
};

mod recovery;
pub use recovery::{
    prepare_autotune_resume, AutotuneResumePreview, AutotuneResumeStep, PreparedAutotuneResume,
};

pub const DEFAULT_AUTOTUNE_PROBE_SECS: u64 = 30;
pub const DEFAULT_AUTOTUNE_VERIFY_SECS: u64 = 120;
pub const AUTOTUNE_PROGRESS_PREFIX: &str = "zensmu-autotune-progress ";

const SEARCH_STEP: i32 = 5;
const SAFETY_MARGIN: i32 = 2;

/// Bounds and per-core workload durations for the autotune search and verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutotuneConfig {
    pub floor: i32,
    pub probe_secs: u64,
    pub verify_secs: u64,
}

impl AutotuneConfig {
    /// Default to the CPU's conservative lower bound, with 30 s probes and 120 s verification.
    pub fn from_hardware(hw: &HardwareContext) -> Result<Self> {
        Ok(Self {
            floor: co_bounds(hw)?.soft_min,
            probe_secs: DEFAULT_AUTOTUNE_PROBE_SECS,
            verify_secs: DEFAULT_AUTOTUNE_VERIFY_SECS,
        })
    }
}

/// Checked targets, starting CPU offsets and recovery plan for a live run.
pub struct PreparedAutotune<'a> {
    transport: &'a dyn SmuTransport,
    hw: &'a HardwareContext,
    config: AutotuneConfig,
    targets: Vec<(u32, u32)>,
    expected: BTreeMap<u32, i32>,
    restore_co: BTreeMap<u32, i32>,
    rollback: ConfirmationRollback,
    restore_before_search: bool,
}

impl PreparedAutotune<'_> {
    /// Construct the unpublished journal for a fresh run; the owner must start it
    /// before calling `run_autotune`.
    pub fn checkpoint(&self, boot_id: String, driver_path: PathBuf) -> Result<AutotuneCheckpoint> {
        AutotuneCheckpoint::new(
            boot_id,
            self.config,
            AutotuneIdentity::from_hardware(self.hw, &self.targets)?,
            driver_path,
            self.restore_co.clone(),
        )
    }
}

struct AutotunePlan {
    targets: Vec<(u32, u32)>,
    writes: Vec<PlannedOp>,
}

/// Plan the lowest possible offset on each core, without querying CO, changing state,
/// or starting a workload. A live run may stop before reaching some of these offsets.
pub fn preview_autotune(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    config: &AutotuneConfig,
) -> Result<Vec<PlannedOp>> {
    Ok(plan_autotune(transport, hw, config)?.writes)
}

/// Check that an already captured snapshot is still current and every target can be
/// pinned. The caller must persist the snapshot before starting any live writes.
pub fn prepare_autotune<'a>(
    transport: &'a dyn SmuTransport,
    hw: &'a HardwareContext,
    config: &AutotuneConfig,
    snapshot: &SmuStateSnapshot,
) -> Result<PreparedAutotune<'a>> {
    let AutotunePlan { targets, writes } = plan_autotune(transport, hw, config)?;
    let original = original_cpu_vector(snapshot, &targets)?;
    let rollback = ConfirmationRollback::plan_strict_cpu_co(hw, snapshot, &writes)?;
    let current = read_cpu_vector(transport, hw)?;
    if current != original {
        return Err(Error::InvalidInput(format!(
            "CPU Curve Optimizer readback differs from the saved per-core snapshot (saved {original:?}, current {current:?}); no changes were applied"
        )));
    }
    preflight_affinity(&targets)?;
    Ok(PreparedAutotune {
        transport,
        hw,
        config: *config,
        targets,
        expected: current,
        restore_co: original,
        rollback,
        restore_before_search: false,
    })
}

fn unsupported(hw: &HardwareContext, capability: &'static str) -> Error {
    Error::UnsupportedCapability {
        capability,
        codename: hw.codename.display_name().to_string(),
    }
}

fn co_bounds(hw: &HardwareContext) -> Result<CoBounds> {
    hw.capabilities
        .co_bounds
        .ok_or_else(|| unsupported(hw, "curve_optimizer"))
}

/// Check the search settings and CPU topology without querying or writing hardware.
pub fn validate_autotune_config(hw: &HardwareContext, config: &AutotuneConfig) -> Result<()> {
    autotune_targets(hw, config).map(|_| ())
}

fn autotune_targets(hw: &HardwareContext, config: &AutotuneConfig) -> Result<Vec<(u32, u32)>> {
    let bounds = co_bounds(hw)?;
    if hw.capabilities.set_co_per_core.is_none() {
        return Err(unsupported(hw, "set_co_per_core"));
    }
    if hw.capabilities.get_co_per_core.is_none() {
        return Err(unsupported(hw, "get_co_per_core"));
    }
    if !(bounds.soft_min..=-1).contains(&config.floor) {
        return Err(Error::OutOfBounds {
            field: "floor".into(),
            value: config.floor.to_string(),
            bounds: format!("{}..=-1 CO", bounds.soft_min),
        });
    }
    if !hw.topology.complete || hw.topology.cores.len() != hw.topology.physical_cores {
        return Err(Error::InvalidInput(
            "per-core autotune requires complete CPU topology".into(),
        ));
    }
    let mut targets = validate_bench_config(
        &BenchConfig {
            duration_per_core_secs: config.probe_secs,
            ..BenchConfig::default()
        },
        hw,
    )?;
    if !(config.probe_secs..=MAX_DURATION_PER_CORE_SECS).contains(&config.verify_secs) {
        return Err(Error::OutOfBounds {
            field: "verify duration".into(),
            value: config.verify_secs.to_string(),
            bounds: format!("{}..={MAX_DURATION_PER_CORE_SECS} s", config.probe_secs),
        });
    }
    targets.sort_unstable_by_key(|&(index, _)| index);
    if let Some(pair) = targets.windows(2).find(|pair| pair[0].0 == pair[1].0) {
        return Err(Error::InvalidInput(format!(
            "per-core autotune requires unique physical core indices; found duplicate core {}",
            pair[0].0
        )));
    }
    let mut seen_cpus = HashSet::with_capacity(targets.len());
    for &(_, cpu) in &targets {
        if !seen_cpus.insert(cpu) {
            return Err(Error::InvalidInput(format!(
                "per-core autotune requires a distinct Linux CPU for each physical core; Linux CPU {cpu} is shared"
            )));
        }
    }
    Ok(targets)
}

fn plan_autotune(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    config: &AutotuneConfig,
) -> Result<AutotunePlan> {
    let targets = autotune_targets(hw, config)?;
    let updates: Vec<_> = targets
        .iter()
        .map(|&(index, _)| (index, config.floor))
        .collect();
    let writes = co::set_co_cores(transport, hw, &updates, false, true)?;
    Ok(AutotunePlan { targets, writes })
}

fn original_cpu_vector(
    snapshot: &SmuStateSnapshot,
    targets: &[(u32, u32)],
) -> Result<BTreeMap<u32, i32>> {
    let incomplete = || {
        Error::InvalidInput(
            "saved snapshot must contain one original CPU Curve Optimizer offset for every physical core; no changes were applied"
                .into(),
        )
    };
    let offsets = snapshot.co_per_core.as_ref().ok_or_else(incomplete)?;
    if offsets.len() != targets.len() {
        return Err(incomplete());
    }
    let original: BTreeMap<_, _> = offsets
        .iter()
        .map(|&(index, offset)| (index, i32::from(offset)))
        .collect();
    if original.keys().copied().ne(targets.iter().map(|&(index, _)| index)) {
        return Err(incomplete());
    }
    Ok(original)
}

pub(crate) fn read_cpu_vector(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
) -> Result<BTreeMap<u32, i32>> {
    let mut margins = BTreeMap::new();
    for core in co::get_cpu_co(transport, hw, &mut MailboxHealthCache::default())? {
        if margins.insert(core.core_index, i32::from(core.margin)).is_some() {
            return Err(Error::InvalidInput(format!(
                "CPU Curve Optimizer readback repeated physical core {}",
                core.core_index
            )));
        }
    }
    Ok(margins)
}

fn preflight_affinity(targets: &[(u32, u32)]) -> Result<()> {
    thread::scope(|scope| {
        thread::Builder::new()
            .spawn_scoped(scope, || {
                for &(_, cpu) in targets {
                    pin_current_thread_to_cpu(cpu)?;
                }
                Ok(())
            })
            .map_err(|source| Error::Io {
                path: "spawn autotune affinity preflight thread".into(),
                source,
            })?
            .join()
            .map_err(|_| Error::InvalidInput("autotune affinity preflight thread panicked".into()))?
    })
}

/// Phase of a live CPU Curve Optimizer autotune.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AutotunePhase {
    Neutral,
    Search,
    Verify,
}

impl fmt::Display for AutotunePhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Neutral => "neutral",
            Self::Search => "search",
            Self::Verify => "verify",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AutotuneOutcome {
    Completed,
    Failed,
    Cancelled,
}

impl AutotuneOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AutotuneRestoration {
    NotNeeded,
    Verified,
    Failed,
}

impl AutotuneRestoration {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotNeeded => "not-needed",
            Self::Verified => "verified",
            Self::Failed => "failed",
        }
    }
}

/// Live events from the checked CPU Curve Optimizer autotune.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", content = "data", rename_all = "kebab-case")]
pub enum AutotuneProgress {
    /// A recovery plan was durably committed, before any recovery writes or workload.
    Resumed {
        config: AutotuneConfig,
        restore_co: BTreeMap<u32, i32>,
        next: AutotuneResumeStep,
        interruption: Option<AutotuneInterruption>,
    },
    Started {
        offsets: BTreeMap<u32, i32>,
    },
    Setting {
        phase: AutotunePhase,
        updates: Vec<(u32, i32)>,
    },
    OffsetsVerified {
        offsets: BTreeMap<u32, i32>,
    },
    Testing {
        phase: AutotunePhase,
        core_index: u32,
        logical_cpu: u32,
        co: i32,
    },
    ProbeFinished {
        core_index: u32,
        co: i32,
        passed: bool,
    },
    Restoring,
    Restored {
        verified: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutotuneAttempt {
    pub phase: AutotunePhase,
    pub core_index: u32,
    pub logical_cpu: u32,
    pub co: i32,
    pub result: Option<CoreBenchResult>,
    /// Whether kernel logs were readable during the Core-Cycler call, if started.
    pub dmesg_readable: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutotuneCoreResult {
    pub index: u32,
    pub original: i32,
    pub deepest_passed: Option<i32>,
    pub floor_reached: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutotuneReport {
    pub outcome: AutotuneOutcome,
    pub attempts: Vec<AutotuneAttempt>,
    pub cores: Vec<AutotuneCoreResult>,
    pub recommendation: Option<BTreeMap<u32, i32>>,
    /// The full target used for restoration in this invocation, which can differ from the
    /// original offsets recorded by the historical per-core search.
    #[serde(default)]
    pub restore_co: BTreeMap<u32, i32>,
    pub restoration: AutotuneRestoration,
    pub error: Option<String>,
    pub restore_error: Option<String>,
}

/// Search with temporary CPU offsets, verify the resulting vector and restore the
/// prepared rollback target. `persist` must durably commit each proposed revision
/// under exclusive ownership before returning success.
///
/// A fresh caller starts the checkpoint at `Neutral`. Recovery must durably resolve
/// armed cursors and freeze the rollback target before entry. The engine checks and
/// restores that target before the neutral assessment; `RestorePending` does not run
/// any assessment.
pub fn run_autotune(
    prepared: PreparedAutotune<'_>,
    checkpoint: &mut AutotuneCheckpoint,
    stop_flag: &Arc<AtomicBool>,
    persist: impl FnMut(&AutotuneCheckpoint) -> Result<()>,
    on_progress: impl FnMut(&AutotuneProgress),
) -> AutotuneReport {
    let PreparedAutotune {
        transport,
        hw,
        config,
        targets,
        expected,
        restore_co,
        rollback,
        restore_before_search,
    } = prepared;
    if checkpoint.revision == 0
        || checkpoint.config != config
        || checkpoint.identity.targets != targets
        || checkpoint.restore_co != restore_co
    {
        return report_for(
            checkpoint,
            AutotuneOutcome::Failed,
            Some("Auto Tune checkpoint is not started or does not match the prepared run".into()),
        );
    }
    let mut io = LiveAutotune { transport, hw, rollback };
    run_search(
        &mut io, &targets, expected, restore_before_search, checkpoint, stop_flag, persist,
        on_progress,
    )
}

trait AutotuneIo {
    fn read(&mut self) -> Result<BTreeMap<u32, i32>>;
    fn write(&mut self, updates: &[(u32, i32)]) -> Result<()>;
    fn bench(
        &mut self,
        config: &BenchConfig,
        stop_flag: &Arc<AtomicBool>,
        on_progress: &mut dyn FnMut(&BenchProgress),
    ) -> Result<(BenchReport, Option<BenchWorkerFailure>)>;
    fn restore(&mut self) -> Result<()>;
}

struct LiveAutotune<'a> {
    transport: &'a dyn SmuTransport,
    hw: &'a HardwareContext,
    rollback: ConfirmationRollback,
}

impl AutotuneIo for LiveAutotune<'_> {
    fn read(&mut self) -> Result<BTreeMap<u32, i32>> {
        read_cpu_vector(self.transport, self.hw)
    }

    fn write(&mut self, updates: &[(u32, i32)]) -> Result<()> {
        co::set_co_cores_strict(self.transport, self.hw, updates).map(drop)
    }

    fn bench(
        &mut self,
        config: &BenchConfig,
        stop_flag: &Arc<AtomicBool>,
        on_progress: &mut dyn FnMut(&BenchProgress),
    ) -> Result<(BenchReport, Option<BenchWorkerFailure>)> {
        run_core_cycler_with_partial_report(self.transport, self.hw, config, stop_flag, on_progress)
    }

    fn restore(&mut self) -> Result<()> {
        self.rollback.restore(self.transport, self.hw)
    }
}

enum SearchError {
    Failed(String),
    Cancelled,
    Persistence(String),
}

type SearchResult<T> = std::result::Result<T, SearchError>;

struct Search<'a, I: AutotuneIo> {
    io: &'a mut I,
    targets: &'a [(u32, u32)],
    checkpoint: &'a mut AutotuneCheckpoint,
    expected: BTreeMap<u32, i32>,
    stop_flag: &'a Arc<AtomicBool>,
    on_progress: &'a mut dyn FnMut(&AutotuneProgress),
    persist: &'a mut dyn FnMut(&AutotuneCheckpoint) -> Result<()>,
    attempts: Vec<AutotuneAttempt>,
    write_attempted: bool,
}

fn run_search(
    io: &mut impl AutotuneIo,
    targets: &[(u32, u32)],
    expected: BTreeMap<u32, i32>,
    restore_before_search: bool,
    checkpoint: &mut AutotuneCheckpoint,
    stop_flag: &Arc<AtomicBool>,
    mut persist: impl FnMut(&AutotuneCheckpoint) -> Result<()>,
    mut on_progress: impl FnMut(&AutotuneProgress),
) -> AutotuneReport {
    match &checkpoint.cursor {
        AutotuneCursor::Finished { report } => return report.clone(),
        AutotuneCursor::ProbeArmed { .. } | AutotuneCursor::VerifyArmed { .. } => {
            return report_for(
                checkpoint,
                AutotuneOutcome::Failed,
                Some("interrupted Auto Tune intent must be resolved before running".into()),
            );
        }
        _ => {}
    }
    let restore_pending = matches!(checkpoint.cursor, AutotuneCursor::RestorePending { .. });
    let mut search = Search {
        io,
        targets,
        checkpoint,
        expected,
        stop_flag,
        on_progress: &mut on_progress,
        persist: &mut persist,
        attempts: Vec::new(),
        write_attempted: false,
    };
    (search.on_progress)(&AutotuneProgress::Started {
        offsets: search.expected.clone(),
    });

    let (checked_resume, pending_restoration) = if restore_before_search || restore_pending {
        if restore_pending && search.check_stop().is_ok() {
            (search.on_progress)(&AutotuneProgress::Restoring);
        }
        if search.check_stop().is_err() {
            return report_for(search.checkpoint, AutotuneOutcome::Cancelled, None);
        }
        let current = match check_vector(search.io, &search.expected) {
            Ok(current) => current,
            Err(diagnostic) => {
                // Do not overwrite an intervening change, and keep recovery available.
                let mut report = report_for(search.checkpoint, AutotuneOutcome::Failed, None);
                if restore_pending {
                    report.restoration = AutotuneRestoration::Failed;
                    report.restore_error = Some(diagnostic);
                    (search.on_progress)(&AutotuneProgress::Restored { verified: false });
                } else {
                    report.error = Some(diagnostic);
                }
                return report;
            }
        };
        if search.check_stop().is_err() {
            return report_for(search.checkpoint, AutotuneOutcome::Cancelled, None);
        }
        if restore_pending {
            let result = search.restore_initial(current).map(drop);
            search.write_attempted = false;
            (None, Some(restoration_result(result)))
        } else {
            (Some(current), None)
        }
    } else {
        (None, None)
    };

    let mut journal_ok = true;
    let (mut outcome, mut candidate_vector, mut error) = match &search.checkpoint.cursor {
        AutotuneCursor::RestorePending {
            outcome,
            candidate_vector,
            error,
        } => (*outcome, candidate_vector.clone(), error.clone()),
        _ => {
            let mut result = match search.run(checked_resume).and_then(|vector| {
                search.check_stop()?;
                Ok(vector)
            }) {
                Ok(vector) => (AutotuneOutcome::Completed, Some(vector), None),
                Err(SearchError::Cancelled) => (AutotuneOutcome::Cancelled, None, None),
                Err(SearchError::Failed(error)) => (AutotuneOutcome::Failed, None, Some(error)),
                Err(SearchError::Persistence(error)) => {
                    journal_ok = false;
                    (AutotuneOutcome::Failed, None, Some(error))
                }
            };
            if journal_ok {
                if let Err(error) = search.commit(
                    AutotuneCursor::RestorePending {
                        outcome: result.0,
                        candidate_vector: result.1.clone(),
                        error: result.2.clone(),
                    },
                    None,
                ) {
                    journal_ok = false;
                    result.0 = AutotuneOutcome::Failed;
                    result.1 = None;
                    append_error(&mut result.2, error);
                }
            }
            result
        }
    };

    if search.write_attempted {
        // If the callback unwinds, Drop still owns the pending rollback.
        (search.on_progress)(&AutotuneProgress::Restoring);
    }
    let (restoration, restore_error) = pending_restoration.unwrap_or_else(|| {
        if !search.write_attempted && candidate_vector.is_some() {
            // A resumed all-zero verification can complete without changing CO.
            // Still prove the full restoration target before publishing the result.
            restoration_result(
                check_vector(search.io, &search.checkpoint.restore_co).map(drop),
            )
        } else {
            search.restore()
        }
    });
    if restoration != AutotuneRestoration::NotNeeded {
        (search.on_progress)(&AutotuneProgress::Restored {
            verified: restoration == AutotuneRestoration::Verified,
        });
    }

    if outcome == AutotuneOutcome::Completed && search.check_stop().is_err() {
        outcome = AutotuneOutcome::Cancelled;
        candidate_vector = None;
        if journal_ok && restoration == AutotuneRestoration::Failed {
            // A stop during rollback must not leave a recommendation for a later recovery.
            if let Err(diagnostic) = search.commit(
                AutotuneCursor::RestorePending { outcome, candidate_vector: None, error: None },
                None,
            ) {
                append_error(&mut error, diagnostic);
                outcome = AutotuneOutcome::Failed;
            }
        }
    }
    if restoration == AutotuneRestoration::Failed && outcome == AutotuneOutcome::Completed {
        outcome = AutotuneOutcome::Failed;
        candidate_vector = None;
    }
    let mut report = report_for(search.checkpoint, outcome, error);
    report.attempts.append(&mut search.attempts);
    report.recommendation = candidate_vector;
    report.restoration = restoration;
    report.restore_error = restore_error;
    if journal_ok && restoration != AutotuneRestoration::Failed {
        if let Err(diagnostic) = search.commit(AutotuneCursor::Finished { report: report.clone() }, None) {
            report.outcome = AutotuneOutcome::Failed;
            report.recommendation = None;
            append_error(&mut report.error, diagnostic);
        }
    }
    report
}

fn report_for(
    checkpoint: &AutotuneCheckpoint,
    outcome: AutotuneOutcome,
    error: Option<String>,
) -> AutotuneReport {
    AutotuneReport {
        outcome,
        attempts: checkpoint.attempts.clone(),
        cores: checkpoint.cores.clone(),
        recommendation: None,
        restore_co: checkpoint.restore_co.clone(),
        restoration: AutotuneRestoration::NotNeeded,
        error,
        restore_error: None,
    }
}

fn append_error(error: &mut Option<String>, diagnostic: String) {
    if let Some(error) = error {
        error.push_str("; ");
        error.push_str(&diagnostic);
    } else {
        *error = Some(diagnostic);
    }
}

impl<I: AutotuneIo> Drop for Search<'_, I> {
    fn drop(&mut self) {
        // A callback can unwind while temporary offsets are installed.
        if thread::panicking() {
            self.stop_flag.store(true, Ordering::Relaxed);
            let _ = self.restore();
        }
    }
}

fn check_vector(
    io: &mut impl AutotuneIo,
    expected: &BTreeMap<u32, i32>,
) -> std::result::Result<BTreeMap<u32, i32>, String> {
    let actual = io
        .read()
        .map_err(|error| format!("CPU Curve Optimizer readback failed: {error}"))?;
    if actual != *expected {
        return Err(format!(
            "CPU Curve Optimizer readback differs from expected (expected {expected:?}, current {actual:?})"
        ));
    }
    Ok(actual)
}

fn target_cpu(targets: &[(u32, u32)], index: u32) -> Option<u32> {
    targets
        .binary_search_by_key(&index, |&(index, _)| index)
        .ok()
        .map(|pos| targets[pos].1)
}

fn failed(phase: AutotunePhase, diagnostic: impl fmt::Display) -> SearchError {
    SearchError::Failed(format!("{phase}: {diagnostic}"))
}

fn restoration_result(
    result: std::result::Result<(), String>,
) -> (AutotuneRestoration, Option<String>) {
    match result {
        Ok(()) => (AutotuneRestoration::Verified, None),
        Err(error) => (AutotuneRestoration::Failed, Some(error)),
    }
}

impl<I: AutotuneIo> Search<'_, I> {
    fn restore(&mut self) -> (AutotuneRestoration, Option<String>) {
        // The setter may change part of a batch before returning an error.
        // Restore and independently verify even then, ignoring cancellation.
        if !std::mem::take(&mut self.write_attempted) {
            return (AutotuneRestoration::NotNeeded, None);
        }
        restoration_result(self.write_restore_target().map(drop))
    }

    /// The caller has just checked the full vector and Stop, and already persisted
    /// the frozen target. A matching independent readback needs no setter.
    fn restore_initial(
        &mut self,
        current: BTreeMap<u32, i32>,
    ) -> std::result::Result<BTreeMap<u32, i32>, String> {
        if current == self.checkpoint.restore_co {
            return Ok(current);
        }
        self.write_attempted = true;
        let restored = self.write_restore_target()?;
        self.write_attempted = false;
        Ok(restored)
    }

    fn write_restore_target(&mut self) -> std::result::Result<BTreeMap<u32, i32>, String> {
        let restore = self.io.restore().map_err(|error| error.to_string());
        let readback = check_vector(self.io, &self.checkpoint.restore_co);
        match (restore, readback) {
            (Ok(()), readback) => readback,
            (Err(error), Ok(_)) => Err(error),
            (Err(error), Err(readback)) => Err(format!("{error}; {readback}")),
        }
    }

    fn check_stop(&self) -> SearchResult<()> {
        if self.stop_flag.load(Ordering::Relaxed) {
            return Err(SearchError::Cancelled);
        }
        Ok(())
    }

    /// Stage only the cursor, current core and new observations. If persistence fails,
    /// leave the caller's checkpoint at the last acknowledged revision and retain the
    /// uncommitted observations for the failure report (not as passing bounds).
    fn commit(
        &mut self,
        cursor: AutotuneCursor,
        passed: Option<(usize, i32)>,
    ) -> std::result::Result<(), String> {
        let checkpoint = &mut self.checkpoint;
        let revision = checkpoint.revision.checked_add(1).ok_or_else(|| {
            "Auto Tune checkpoint revision overflow".to_string()
        })?;
        let previous_cursor = std::mem::replace(&mut checkpoint.cursor, cursor);
        let previous_core = passed.map(|(position, offset)| {
            let core = &mut checkpoint.cores[position];
            let previous = std::mem::replace(&mut core.deepest_passed, Some(offset));
            core.floor_reached = offset == checkpoint.config.floor;
            (position, previous)
        });
        let previous_attempts = checkpoint.attempts.len();
        checkpoint.attempts.append(&mut self.attempts);
        checkpoint.revision = revision;
        if let Err(error) = (self.persist)(checkpoint) {
            checkpoint.revision -= 1;
            checkpoint.cursor = previous_cursor;
            if let Some((position, previous)) = previous_core {
                let core = &mut checkpoint.cores[position];
                core.deepest_passed = previous;
                core.floor_reached = previous == Some(checkpoint.config.floor);
            }
            self.attempts.extend(checkpoint.attempts.drain(previous_attempts..));
            return Err(format!("could not persist Auto Tune checkpoint: {error}"));
        }
        Ok(())
    }

    fn neutral(&mut self, bench: &BenchConfig) -> SearchResult<()> {
        let updates: Vec<_> = self.expected.iter()
            .filter_map(|(&index, &co)| (co != 0).then_some((index, 0)))
            .collect();
        self.apply(AutotunePhase::Neutral, &updates)?;
        self.bench(AutotunePhase::Neutral, self.targets, bench)?;
        Ok(())
    }

    fn run(
        &mut self,
        checked_resume: Option<BTreeMap<u32, i32>>,
    ) -> SearchResult<BTreeMap<u32, i32>> {
        let resuming = checked_resume.is_some();
        if let Some(current) = checked_resume {
            self.expected = self.restore_initial(current).map_err(SearchError::Failed)?;
            (self.on_progress)(&AutotuneProgress::OffsetsVerified { offsets: self.expected.clone() });
        }
        let targets = self.targets;
        let config = self.checkpoint.config;
        let mut all = BenchConfig {
            cores: targets.iter().map(|&(index, _)| index).collect(),
            duration_per_core_secs: config.probe_secs,
            ..BenchConfig::default()
        };
        if resuming || matches!(self.checkpoint.cursor, AutotuneCursor::Neutral) {
            // Keep the durable destination cursor throughout the baseline assessment.
            self.neutral(&all)?;
        }
        let start = match self.checkpoint.cursor {
            AutotuneCursor::Neutral => {
                self.enter_core(0)?;
                0
            }
            AutotuneCursor::SearchReady { core_index, last_pass, .. } => {
                // Reinstall only the current core's confirmed passing value,
                // never the interrupted candidate.
                if self.expected[&core_index] != last_pass {
                    self.apply(AutotunePhase::Search, &[(core_index, last_pass)])?;
                }
                targets.binary_search_by_key(&core_index, |&(index, _)| index)
                    .expect("validated search cursor")
            }
            AutotuneCursor::VerifyReady { .. } => targets.len(),
            _ => unreachable!("non-runnable cursor handled by run_search"),
        };
        let mut one = BenchConfig {
            cores: vec![0],
            duration_per_core_secs: config.probe_secs,
            ..BenchConfig::default()
        };
        for (position, &target) in targets.iter().enumerate().skip(start) {
            one.cores[0] = target.0;
            let last_pass = self.search_core(position, target, &one)?;
            if position + 1 < targets.len() {
                self.enter_core(position + 1)?;
            } else {
                let vector = self.checkpoint.cores.iter().map(|core| {
                    let passed = core.deepest_passed.expect("search completed");
                    (core.index, (passed + SAFETY_MARGIN).min(0))
                }).collect();
                self.commit(AutotuneCursor::VerifyReady { vector }, None)
                    .map_err(SearchError::Persistence)?;
            }
            if last_pass != 0 {
                self.apply(AutotunePhase::Search, &[(target.0, 0)])?;
            }
        }

        let AutotuneCursor::VerifyReady { vector } = &self.checkpoint.cursor else {
            unreachable!("verification vector committed");
        };
        let vector = vector.clone();
        let updates: Vec<_> = vector.iter()
            .filter_map(|(&index, &co)| (self.expected[&index] != co).then_some((index, co)))
            .collect();
        self.check_stop()?;
        self.commit(AutotuneCursor::VerifyArmed { vector: vector.clone() }, None)
            .map_err(SearchError::Persistence)?;
        self.apply(AutotunePhase::Verify, &updates)?;
        all.duration_per_core_secs = config.verify_secs;
        self.bench(AutotunePhase::Verify, targets, &all)?;
        Ok(vector)
    }

    fn enter_core(&mut self, position: usize) -> SearchResult<()> {
        self.commit(
            AutotuneCursor::SearchReady {
                core_index: self.targets[position].0,
                last_pass: 0,
                first_fail: None,
            },
            Some((position, 0)),
        ).map_err(SearchError::Persistence)
    }

    fn search_core(
        &mut self,
        position: usize,
        target: (u32, u32),
        bench: &BenchConfig,
    ) -> SearchResult<i32> {
        let AutotuneCursor::SearchReady { mut last_pass, mut first_fail, .. } = self.checkpoint.cursor else {
            unreachable!("current core checkpoint committed");
        };
        let floor = self.checkpoint.config.floor;
        let phase = AutotunePhase::Search;
        let core_index = target.0;
        while let Some(candidate) = checkpoint::next_candidate(floor, last_pass, first_fail) {
            self.check_stop()?;
            self.commit(
                AutotuneCursor::ProbeArmed { core_index, last_pass, first_fail, candidate },
                None,
            ).map_err(SearchError::Persistence)?;
            self.apply(phase, &[(core_index, candidate)])?;
            let passed = self.bench(phase, &[target], bench)?;
            if passed {
                last_pass = candidate;
            } else {
                first_fail = Some(candidate);
            }
            self.commit(
                AutotuneCursor::SearchReady { core_index, last_pass, first_fail },
                passed.then_some((position, last_pass)),
            ).map_err(SearchError::Persistence)?;
            (self.on_progress)(&AutotuneProgress::ProbeFinished { core_index, co: candidate, passed });
            if !passed {
                self.apply(phase, &[(core_index, last_pass)])?;
            }
        }
        Ok(last_pass)
    }

    fn apply(&mut self, phase: AutotunePhase, updates: &[(u32, i32)]) -> SearchResult<()> {
        self.check_stop()?;
        let result = (|| {
            check_vector(self.io, &self.expected).map_err(|e| failed(phase, e))?;
            if updates.is_empty() {
                return Ok(());
            }
            self.check_stop()?;
            (self.on_progress)(&AutotuneProgress::Setting {
                phase,
                updates: updates.to_vec(),
            });
            self.check_stop()?;
            self.write_attempted = true;
            self.io
                .write(updates)
                .map_err(|e| failed(phase, format_args!("CPU Curve Optimizer write failed: {e}")))?;
            self.expected.extend(updates.iter().copied());
            let offsets = check_vector(self.io, &self.expected).map_err(|e| failed(phase, e))?;
            (self.on_progress)(&AutotuneProgress::OffsetsVerified { offsets });
            Ok(())
        })();
        if matches!(&result, Err(SearchError::Failed(_))) {
            self.attempts.extend(updates.iter().map(|&(core_index, co)| AutotuneAttempt {
                phase,
                core_index,
                logical_cpu: target_cpu(self.targets, core_index).expect("prepared target"),
                co,
                result: None,
                dmesg_readable: None,
            }));
            if updates.is_empty() {
                self.record(phase, self.targets[0], None, None);
            }
        }
        result
    }

    /// Return `false` only for a valid, measured individual compute rejection.
    fn bench(
        &mut self,
        phase: AutotunePhase,
        targets: &[(u32, u32)],
        bench: &BenchConfig,
    ) -> SearchResult<bool> {
        self.check_stop()?;
        let mut last = targets[0];
        let expected = &self.expected;
        let on_progress = &mut self.on_progress;
        let mut emit = |(core_index, logical_cpu)| {
            on_progress(&AutotuneProgress::Testing {
                phase,
                core_index,
                logical_cpu,
                co: expected[&core_index],
            });
        };
        emit(last);
        if self.stop_flag.load(Ordering::Relaxed) {
            return Err(SearchError::Cancelled);
        }
        let report = self.io.bench(bench, self.stop_flag, &mut |p| {
            if p.core_index != last.0 {
                if let Some(cpu) = target_cpu(targets, p.core_index) {
                    last = (p.core_index, cpu);
                    emit(last);
                }
            }
        });
        let readback = check_vector(self.io, &self.expected);
        let measured = match report {
            Ok((report, worker_failure)) => {
                let assessed = self.assess(phase, targets, &report, worker_failure.as_ref());
                let visibility = Some(report.dmesg_readable);
                let has_results = !report.results.is_empty();
                for result in report.results {
                    // Keep malformed raw results too, with their original identity in `result`.
                    let target = target_cpu(targets, result.core_index)
                        .map_or(last, |cpu| (result.core_index, cpu));
                    self.record(phase, target, Some(result), visibility);
                }
                if let Some(failure) = worker_failure {
                    self.record(
                        phase,
                        (failure.core_index, failure.logical_cpu),
                        None,
                        visibility,
                    );
                } else if !has_results {
                    self.record(phase, last, None, visibility);
                }
                assessed
            }
            Err(error) => {
                self.record(phase, last, None, None);
                Err(failed(phase, error))
            }
        };
        match (readback, measured) {
            (Ok(_), measured) => measured,
            (Err(readback), Err(SearchError::Failed(load))) => {
                Err(SearchError::Failed(format!("{load}; {readback}")))
            }
            (Err(readback), _) => Err(failed(phase, readback)),
        }
    }

    fn record(
        &mut self,
        phase: AutotunePhase,
        (core_index, logical_cpu): (u32, u32),
        result: Option<CoreBenchResult>,
        dmesg_readable: Option<bool>,
    ) {
        self.attempts.push(AutotuneAttempt {
            phase,
            core_index,
            logical_cpu,
            co: self.expected[&core_index],
            result,
            dmesg_readable,
        });
    }

    fn assess(
        &self,
        phase: AutotunePhase,
        targets: &[(u32, u32)],
        report: &BenchReport,
        worker_failure: Option<&BenchWorkerFailure>,
    ) -> SearchResult<bool> {
        if report.results.iter().any(|result| {
            result.status == CoreBenchStatus::FailedMce
                || result.mce_delta_corrected != 0
                || result.mce_delta_uncorrected != 0
                || !result.new_mce_lines.is_empty()
        }) {
            let message = "system-wide machine-check (MCE) or EDAC evidence was observed";
            return Err(match worker_failure {
                Some(failure) => failed(phase, format_args!("{message}; {}", failure.error)),
                None => failed(phase, message),
            });
        }
        if let Some(failure) = worker_failure {
            return Err(failed(phase, &failure.error));
        }
        self.check_stop()?;
        if report.cancelled
            || report.results.iter().any(|r| r.status == CoreBenchStatus::Cancelled)
        {
            return Err(SearchError::Cancelled);
        }

        let mut seen = HashSet::with_capacity(targets.len());
        let mut compute_failure = None;
        for result in &report.results {
            if result.pass != 1
                || target_cpu(targets, result.core_index) != Some(result.logical_cpu)
                || !seen.insert(result.core_index)
            {
                return Err(failed(phase, "unexpected or duplicate Core-Cycler result"));
            }
            if result.iterations == 0 {
                return Err(failed(
                    phase,
                    format_args!(
                        "Core-Cycler recorded zero completed iterations on core {}",
                        result.core_index
                    ),
                ));
            }
            if result.status == CoreBenchStatus::FailedCompute {
                compute_failure = Some(result);
            }
        }
        if let Some(result) = compute_failure {
            if phase == AutotunePhase::Search {
                return Ok(false);
            }
            return Err(failed(
                phase,
                format_args!(
                    "compute failure on core {}: {}",
                    result.core_index,
                    result.error.as_deref().unwrap_or("workload self-check failed")
                ),
            ));
        }
        if !report.passed || report.passes_completed != 1 || seen.len() != targets.len() {
            return Err(failed(
                phase,
                "incomplete Core-Cycler pass; results do not prove all targets passed",
            ));
        }
        Ok(true)
    }
}

#[cfg(test)]
mod search_tests;

#[cfg(test)]
mod recovery_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::profiles::capabilities_for;
    use crate::hw::topology::CpuTopology;
    use crate::transport::mock::MockTransport;
    use crate::types::{Codename, RollbackTarget};

    fn fixture() -> (MockTransport, HardwareContext, AutotuneConfig) {
        let transport = MockTransport::granite_ridge_9700x();
        let codename = Codename::GraniteRidge;
        let hw = HardwareContext {
            driver: transport.info.clone(),
            codename,
            cpuid: None,
            topology: CpuTopology::synthetic(1, 2, 2),
            capabilities: capabilities_for(codename).unwrap(),
        };
        let config = AutotuneConfig::from_hardware(&hw).unwrap();
        (transport, hw, config)
    }

    fn snapshot(hw: &HardwareContext, offsets: Option<Vec<(u32, i16)>>) -> SmuStateSnapshot {
        let mut snapshot = SmuStateSnapshot::new(hw.codename, hw.topology.physical_cores);
        snapshot.co_per_core = offsets;
        snapshot
    }

    #[test]
    fn autotune_preview_plans_soft_floor_without_transport_or_affinity() {
        let (transport, mut hw, config) = fixture();
        // Linux CPU numbers are unrelated to CO addressing. This one cannot even
        // be pinned, so successful preview also rules out running a pin preflight.
        hw.topology.cores[0].linux_cpus[0] = u32::MAX;
        hw.topology.cores.reverse();
        let ops = preview_autotune(&transport, &hw, &config).unwrap();
        let got: Vec<_> = ops
            .iter()
            .map(|op| (op.rollback_target, op.args[0] >> 20, op.target.as_str()))
            .collect();
        let floor = hw.capabilities.co_bounds.unwrap().soft_min.to_string();
        assert_eq!(
            got,
            [
                (Some(RollbackTarget::CoCore(0)), 0, floor.as_str()),
                (Some(RollbackTarget::CoCore(1)), 1, floor.as_str()),
            ]
        );
        assert!(transport.history().is_empty());
    }

    #[test]
    fn autotune_preview_and_preparation_reject_unsafe_config_without_smu_access() {
        let (transport, hw, config) = fixture();
        let baseline = snapshot(&hw, Some(vec![(0, 0), (1, 0)]));
        for invalid in [
            AutotuneConfig { floor: config.floor - 1, ..config },
            AutotuneConfig { floor: 0, ..config },
            AutotuneConfig { probe_secs: 0, ..config },
            AutotuneConfig { probe_secs: MAX_DURATION_PER_CORE_SECS + 1, ..config },
            AutotuneConfig { verify_secs: MAX_DURATION_PER_CORE_SECS + 1, ..config },
            AutotuneConfig { verify_secs: config.probe_secs - 1, ..config },
        ] {
            assert!(matches!(
                preview_autotune(&transport, &hw, &invalid),
                Err(Error::OutOfBounds { .. })
            ));
            assert!(matches!(
                prepare_autotune(&transport, &hw, &invalid, &baseline),
                Err(Error::OutOfBounds { .. })
            ));
        }
        assert!(transport.history().is_empty());
    }

    #[test]
    fn autotune_rejects_write_only_cpus_and_incomplete_or_ambiguous_topology() {
        let (transport, hw, config) = fixture();
        let baseline = snapshot(&hw, Some(vec![(0, 0), (1, 0)]));
        let mut write_only = hw.clone();
        write_only.capabilities.get_co_per_core = None;
        assert!(matches!(
            preview_autotune(&transport, &write_only, &config),
            Err(Error::UnsupportedCapability { capability: "get_co_per_core", .. })
        ));
        assert!(matches!(
            prepare_autotune(&transport, &write_only, &config, &baseline),
            Err(Error::UnsupportedCapability { capability: "get_co_per_core", .. })
        ));

        let mut fallback = hw.clone();
        fallback.topology.complete = false;
        let mut missing_core = hw.clone();
        missing_core.topology.cores.pop();
        let mut no_cores = hw.clone();
        no_cores.topology = CpuTopology::synthetic(1, 0, 1);
        let mut no_affinity_target = hw.clone();
        no_affinity_target.topology.cores[1].linux_cpus.clear();
        let mut shared_cpu = hw.clone();
        shared_cpu.topology.cores[1].linux_cpus[0] = shared_cpu.topology.cores[0].linux_cpus[0];
        let mut shared_index = hw;
        shared_index.topology.cores[1].index = shared_index.topology.cores[0].index;
        for invalid in [fallback, missing_core, no_cores, no_affinity_target, shared_cpu, shared_index] {
            assert!(matches!(
                preview_autotune(&transport, &invalid, &config),
                Err(Error::InvalidInput(_))
            ));
            assert!(matches!(
                prepare_autotune(&transport, &invalid, &config, &baseline),
                Err(Error::InvalidInput(_))
            ));
        }
        assert!(transport.history().is_empty());
    }

    #[test]
    fn autotune_rejects_missing_duplicate_and_extraneous_snapshot_offsets() {
        let (transport, hw, config) = fixture();
        for offsets in [
            None,
            Some(vec![(1, -1)]),
            Some(vec![(0, 0), (0, -1)]),
            Some(vec![(0, 0), (7, -1)]),
            Some(vec![(0, 0), (1, -1), (7, 0)]),
        ] {
            let baseline = snapshot(&hw, offsets);
            assert!(matches!(
                prepare_autotune(&transport, &hw, &config, &baseline),
                Err(Error::InvalidInput(message)) if message.contains("saved snapshot")
            ));
        }
        assert!(transport.history().is_empty());
    }

    fn assert_one_cpu_only_readback(transport: &MockTransport, hw: &HardwareContext) {
        let getter = hw.capabilities.get_co_per_core.unwrap();
        let commands: Vec<_> = transport
            .history()
            .into_iter()
            .map(|cmd| (cmd.mailbox, cmd.opcode))
            .collect();
        assert_eq!(
            commands,
            [
                (getter.mailbox, 0x01),
                (getter.mailbox, getter.opcode),
                (getter.mailbox, getter.opcode),
            ]
        );
    }

    #[test]
    fn autotune_requires_matching_fresh_cpu_readback_before_affinity() {
        let (transport, mut hw, config) = fixture();
        hw.topology.cores[0].linux_cpus[0] = u32::MAX;
        let stale = snapshot(&hw, Some(vec![(0, 0), (1, -1)]));
        assert!(matches!(
            prepare_autotune(&transport, &hw, &config, &stale),
            Err(Error::InvalidInput(message)) if message.contains("readback differs")
        ));
        assert_one_cpu_only_readback(&transport, &hw);
    }

    #[test]
    fn autotune_affinity_refusal_prevents_writes_and_workload() {
        let (transport, mut hw, config) = fixture();
        hw.topology.cores[0].linux_cpus[0] = u32::MAX;
        let baseline = snapshot(&hw, Some(vec![(1, 0), (0, 0)]));
        assert!(matches!(
            prepare_autotune(&transport, &hw, &config, &baseline),
            Err(Error::Io { path, .. }) if path == format!("sched_setaffinity(cpu={})", u32::MAX)
        ));
        assert_one_cpu_only_readback(&transport, &hw);
    }
}
