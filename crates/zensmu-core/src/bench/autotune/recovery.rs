use super::checkpoint::next_candidate;
use super::{
    preflight_affinity, read_cpu_vector, report_for, run_autotune, AutotuneCheckpoint,
    AutotuneConfig, AutotuneCursor, AutotuneInterruption, AutotuneOutcome, AutotuneProgress,
    AutotuneReport, AutotuneRestoreSource, PreparedAutotune, SAFETY_MARGIN,
};
use crate::config::profile::Profile;
use crate::error::{Error, Result};
use crate::hw::identity::HardwareContext;
use crate::ops::co;
use crate::safety::autotune_checkpoint::read_boot_id;
use crate::safety::guard::BootLoopGuard;
use crate::safety::map_io_err;
use crate::safety::persist::DEFAULT_ACTIVE_PROFILE_PATH;
use crate::safety::snapshot::SmuStateSnapshot;
use crate::session::ConfirmationRollback;
use crate::transport::SmuTransport;
use serde::{Deserialize, Serialize};
use std::collections::{hash_map::DefaultHasher, BTreeMap};
use std::hash::Hasher;
use std::io::{self, ErrorKind, Write};
use std::path::Path;
use std::sync::{atomic::{AtomicBool, Ordering}, Arc};

/// Continuation after the checked CPU rollback and, when testing, the neutral assessment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "kebab-case")]
pub enum AutotuneResumeStep {
    Neutral,
    Search {
        core_index: u32,
        logical_cpu: u32,
        last_pass: i32,
        first_fail: Option<i32>,
        /// `None` means the search on this core can be completed from the saved bounds.
        candidate: Option<i32>,
    },
    Verify {
        vector: BTreeMap<u32, i32>,
    },
    RestoreOnly {
        outcome: AutotuneOutcome,
        error: Option<String>,
    },
}

/// Read-only recovery proposal. `token` detects changes to a shown proposal; it is not authorization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutotuneResumePreview {
    pub session_id: String,
    pub revision: u64,
    pub config: AutotuneConfig,
    pub current_co: BTreeMap<u32, i32>,
    pub restore_co: BTreeMap<u32, i32>,
    pub restore_source: AutotuneRestoreSource,
    pub new_boot: bool,
    pub interruption: Option<AutotuneInterruption>,
    pub next: AutotuneResumeStep,
    pub token: String,
}

/// Checked recovery proposal and its uncommitted checkpoint transition.
pub struct PreparedAutotuneResume<'a> {
    transport: &'a dyn SmuTransport,
    hw: &'a HardwareContext,
    boot_id: String,
    rollback: ConfirmationRollback,
    cursor: AutotuneCursor,
    preview: AutotuneResumePreview,
}

impl PreparedAutotuneResume<'_> {
    pub fn preview(&self) -> &AutotuneResumePreview {
        &self.preview
    }

    /// Commit the proposed transition under exclusive checkpoint ownership before touching CPU CO.
    /// The caller must prepare again under that ownership and compare any previously shown token
    /// before calling this method. Finished sessions do not require this method or a driver.
    pub fn run(
        self,
        checkpoint: &mut AutotuneCheckpoint,
        stop_flag: &Arc<AtomicBool>,
        mut persist: impl FnMut(&AutotuneCheckpoint) -> Result<()>,
        mut on_progress: impl FnMut(&AutotuneProgress),
    ) -> Result<AutotuneReport> {
        let Self { transport, hw, boot_id, rollback, cursor, preview } = self;
        if checkpoint.session_id != preview.session_id || checkpoint.revision != preview.revision {
            return Err(Error::InvalidInput(
                "the Auto Tune checkpoint changed; request a new recovery preview".into(),
            ));
        }
        if stop_flag.load(Ordering::Relaxed) {
            return Ok(report_for(checkpoint, AutotuneOutcome::Cancelled, None));
        }
        commit_resume_transition(
            checkpoint,
            boot_id,
            &preview.restore_co,
            preview.restore_source,
            cursor,
            preview.interruption.clone(),
            &mut persist,
        )?;
        on_progress(&AutotuneProgress::Resumed {
            config: preview.config,
            restore_co: preview.restore_co.clone(),
            next: preview.next,
            interruption: preview.interruption,
        });
        if stop_flag.load(Ordering::Relaxed) {
            // No preparation has started; keep the committed recovery available.
            return Ok(report_for(checkpoint, AutotuneOutcome::Cancelled, None));
        }
        Ok(run_autotune(
            PreparedAutotune {
                transport,
                hw,
                config: preview.config,
                targets: checkpoint.identity.targets.clone(),
                expected: preview.current_co,
                restore_co: preview.restore_co,
                rollback,
                restore_before_search: true,
            },
            checkpoint,
            stop_flag,
            persist,
            on_progress,
        ))
    }
}

/// Inspect a saved session and propose its next step without changing CPU state, running any
/// workload, acquiring a lock, or writing a checkpoint. Live callers must already own the
/// checkpoint when preparing for an eventual call to `PreparedAutotuneResume::run`.
pub fn prepare_autotune_resume<'a>(
    transport: &'a dyn SmuTransport,
    hw: &'a HardwareContext,
    driver_path: &Path,
    checkpoint: &AutotuneCheckpoint,
) -> Result<PreparedAutotuneResume<'a>> {
    prepare_with_environment(
        transport,
        hw,
        driver_path,
        checkpoint,
        ResumeEnvironment {
            boot_id: read_boot_id()?,
            active_profile: Path::new(DEFAULT_ACTIVE_PROFILE_PATH),
            guard: &BootLoopGuard::default(),
        },
    )
}

struct ResumeEnvironment<'a> {
    boot_id: String,
    active_profile: &'a Path,
    guard: &'a BootLoopGuard,
}

fn prepare_with_environment<'a>(
    transport: &'a dyn SmuTransport,
    hw: &'a HardwareContext,
    driver_path: &Path,
    checkpoint: &AutotuneCheckpoint,
    environment: ResumeEnvironment<'_>,
) -> Result<PreparedAutotuneResume<'a>> {
    checkpoint.validate()?;
    if checkpoint.revision == 0 || matches!(checkpoint.cursor, AutotuneCursor::Finished { .. }) {
        return Err(Error::InvalidInput("there is no unfinished Auto Tune checkpoint to resume".into()));
    }
    check_guard(environment.guard)?;
    checkpoint.validate_for(hw, driver_path)?;
    let current_co = read_cpu_vector(transport, hw)?;
    if current_co.keys().ne(checkpoint.original_co.keys()) {
        return Err(Error::InvalidInput(
            "CPU Curve Optimizer readback did not cover the saved physical cores; no changes were applied".into(),
        ));
    }
    let new_boot = environment.boot_id != checkpoint.boot_id;
    let (restore_co, restore_source, profile) = if new_boot {
        resolve_profile_target(environment.active_profile, hw, &checkpoint.original_co, &current_co)?
    } else {
        (checkpoint.restore_co.clone(), checkpoint.restore_source, None)
    };
    let rollback = plan_cpu_rollback(transport, hw, &restore_co)?;
    let (cursor, interruption) = resolve_interruption(checkpoint);
    let next = resume_step(checkpoint, &cursor);
    if !matches!(next, AutotuneResumeStep::RestoreOnly { .. }) {
        preflight_affinity(&checkpoint.identity.targets)?;
    }
    let mut preview = AutotuneResumePreview {
        session_id: checkpoint.session_id.clone(),
        revision: checkpoint.revision,
        config: checkpoint.config,
        current_co,
        restore_co,
        restore_source,
        new_boot,
        interruption,
        next,
        token: String::new(),
    };
    preview.token = preview_token(checkpoint, &environment.boot_id, profile.as_ref(), &preview)?;
    Ok(PreparedAutotuneResume { transport, hw, boot_id: environment.boot_id, rollback, cursor, preview })
}

/// Summarize an unfinished cursor after resolving any armed interruption.
pub(super) fn resume_step(checkpoint: &AutotuneCheckpoint, cursor: &AutotuneCursor) -> AutotuneResumeStep {
    match cursor {
        AutotuneCursor::Neutral => AutotuneResumeStep::Neutral,
        AutotuneCursor::SearchReady { core_index, last_pass, first_fail } => {
            let targets = &checkpoint.identity.targets;
            let position = targets.binary_search_by_key(core_index, |&(index, _)| index)
                .expect("the checked cursor targets a saved physical core");
            AutotuneResumeStep::Search {
                core_index: *core_index,
                logical_cpu: targets[position].1,
                last_pass: *last_pass,
                first_fail: *first_fail,
                candidate: next_candidate(checkpoint.config.floor, *last_pass, *first_fail),
            }
        }
        AutotuneCursor::VerifyReady { vector } => AutotuneResumeStep::Verify { vector: vector.clone() },
        AutotuneCursor::RestorePending { outcome, error, .. } => {
            AutotuneResumeStep::RestoreOnly { outcome: *outcome, error: error.clone() }
        }
        AutotuneCursor::ProbeArmed { .. } | AutotuneCursor::VerifyArmed { .. }
        | AutotuneCursor::Finished { .. } => unreachable!("only unfinished resolved cursors are summarized"),
    }
}

fn check_guard(guard: &BootLoopGuard) -> Result<()> {
    let path = guard.sentinel_path();
    match path.symlink_metadata() {
        Ok(_) => Err(Error::BootGuardTripped { sentinel: path.display().to_string() }),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(map_io_err(path, err)),
    }
}

type CpuVector = BTreeMap<u32, i32>;

fn resolve_profile_target(
    path: &Path,
    hw: &HardwareContext,
    original_co: &CpuVector,
    current_co: &CpuVector,
) -> Result<(CpuVector, AutotuneRestoreSource, Option<Profile>)> {
    let profile = match Profile::load(path) {
        Ok(profile) => profile,
        Err(Error::Io { source, .. }) if source.kind() == ErrorKind::NotFound => {
            return Ok((original_co.clone(), AutotuneRestoreSource::Original, None));
        }
        Err(Error::Serde(error)) => return Err(Error::Serde(format!("active profile {}: {error}", path.display()))),
        Err(error) => return Err(error),
    };
    // The strict restoration setter accepts the hardware's hard bounds, including values
    // outside the soft search range that were already present in a user's active profile.
    profile.validate_for(hw.codename, hw.topology.physical_cores, true)?;
    let mut restore_co = current_co.clone();
    if let Some(co) = &profile.curve_optimizer {
        if let Some(all) = co.all {
            for offset in restore_co.values_mut() {
                *offset = all;
            }
        }
        for (&core, &offset) in &co.per_core {
            let target = restore_co.get_mut(&core).ok_or_else(|| {
                Error::InvalidInput(format!("active profile targets an unknown physical core {core}"))
            })?;
            *target = offset;
        }
    }
    Ok((restore_co, AutotuneRestoreSource::ActiveProfile, Some(profile)))
}

fn plan_cpu_rollback(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    restore_co: &CpuVector,
) -> Result<ConfirmationRollback> {
    let updates: Vec<_> = restore_co.iter().map(|(&core, &co)| (core, co)).collect();
    let writes = co::set_co_cores(transport, hw, &updates, true, true)?;
    let mut snapshot = SmuStateSnapshot::new(hw.codename, hw.topology.physical_cores);
    // The dry-run plan checked these offsets against the setter's hard bounds.
    snapshot.co_per_core = Some(updates.into_iter().map(|(core, offset)| (core, offset as i16)).collect());
    ConfirmationRollback::plan_strict_cpu_co(hw, &snapshot, &writes)
}

fn preview_token(
    checkpoint: &AutotuneCheckpoint,
    boot_id: &str,
    profile: Option<&Profile>,
    preview: &AutotuneResumePreview,
) -> Result<String> {
    struct HashWriter(DefaultHasher);
    impl Write for HashWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.write(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    // All maps here are ordered, and the active profile is hashed as parsed data,
    // not as TOML text; comments and formatting do not invalidate a confirmation.
    let mut hash = HashWriter(DefaultHasher::new());
    serde_json::to_writer(&mut hash, &(
        checkpoint.schema,
        &checkpoint.identity,
        &checkpoint.driver_path,
        &checkpoint.boot_id,
        &checkpoint.original_co,
        &checkpoint.cursor,
        boot_id,
        profile,
        preview,
    )).map_err(|error| Error::Serde(format!("Auto Tune recovery preview: {error}")))?;
    Ok(format!("{:016x}", hash.0.finish()))
}

pub(super) fn resolve_interruption(
    checkpoint: &AutotuneCheckpoint,
) -> (AutotuneCursor, Option<AutotuneInterruption>) {
    match &checkpoint.cursor {
        AutotuneCursor::ProbeArmed { core_index, last_pass, first_fail, candidate } => (
            AutotuneCursor::SearchReady {
                core_index: *core_index,
                last_pass: *last_pass,
                first_fail: Some(first_fail.map_or(*candidate, |rejected| rejected.max(*candidate))),
            },
            Some(AutotuneInterruption::Probe { core_index: *core_index, candidate: *candidate }),
        ),
        AutotuneCursor::VerifyArmed { vector } => {
            let next = if vector.values().all(|&co| co == 0) {
                AutotuneCursor::RestorePending {
                    outcome: AutotuneOutcome::Failed,
                    candidate_vector: None,
                    error: Some("final verification was interrupted with every CPU offset at zero; no recommendation".into()),
                }
            } else {
                AutotuneCursor::VerifyReady {
                    vector: vector.iter().map(|(&core, &co)| (core, (co + SAFETY_MARGIN).min(0))).collect(),
                }
            };
            (next, Some(AutotuneInterruption::Verify { vector: vector.clone() }))
        }
        cursor => (cursor.clone(), None),
    }
}

pub(super) fn commit_resume_transition(
    checkpoint: &mut AutotuneCheckpoint,
    boot_id: String,
    restore_co: &CpuVector,
    restore_source: AutotuneRestoreSource,
    cursor: AutotuneCursor,
    interruption: Option<AutotuneInterruption>,
    persist: impl FnOnce(&AutotuneCheckpoint) -> Result<()>,
) -> Result<()> {
    let revision = checkpoint.revision.checked_add(1).ok_or_else(|| {
        Error::InvalidInput("Auto Tune checkpoint revision overflow".into())
    })?;
    let previous_revision = std::mem::replace(&mut checkpoint.revision, revision);
    let previous_boot = std::mem::replace(&mut checkpoint.boot_id, boot_id);
    let previous_source = std::mem::replace(&mut checkpoint.restore_source, restore_source);
    let previous_restore = (checkpoint.restore_co != *restore_co)
        .then(|| std::mem::replace(&mut checkpoint.restore_co, restore_co.clone()));
    let previous_cursor = std::mem::replace(&mut checkpoint.cursor, cursor);
    let previous_interruptions = checkpoint.interruptions.len();
    checkpoint.interruptions.extend(interruption);
    if let Err(error) = persist(checkpoint) {
        checkpoint.revision = previous_revision;
        checkpoint.boot_id = previous_boot;
        checkpoint.restore_source = previous_source;
        if let Some(previous) = previous_restore {
            checkpoint.restore_co = previous;
        }
        checkpoint.cursor = previous_cursor;
        checkpoint.interruptions.truncate(previous_interruptions);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::autotune::{autotune_targets, AutotuneIdentity};
    use crate::hw::profiles::capabilities_for;
    use crate::hw::topology::CpuTopology;
    use crate::transport::mock::MockTransport;
    use crate::types::Codename;
    use std::fs;
    use std::path::PathBuf;

    const PROFILE: &str = "schema = 1\n[target]\ncodename = \"granite-ridge\"\n";

    fn fixture(cores: u32) -> (MockTransport, HardwareContext, AutotuneCheckpoint) {
        let transport = MockTransport::granite_ridge_9700x();
        transport.set_desktop_co_slots(cores);
        let codename = Codename::GraniteRidge;
        let hw = HardwareContext {
            driver: transport.info.clone(),
            codename,
            cpuid: None,
            topology: CpuTopology::synthetic(1, cores, 1)
                .with_strict_smu_addresses((0..cores).map(|index| (index, (0, index)))),
            capabilities: capabilities_for(codename).unwrap(),
        };
        let config = AutotuneConfig::from_hardware(&hw).unwrap();
        let targets = autotune_targets(&hw, &config).unwrap();
        let mut checkpoint = AutotuneCheckpoint::new(
            "boot-one".into(),
            config,
            AutotuneIdentity::from_hardware(&hw, &targets).unwrap(),
            PathBuf::from("/fixture/ryzen_smu"),
            (0..cores).map(|core| (core, -(core as i32) - 3)).collect(),
        ).unwrap();
        checkpoint.revision = 1;
        (transport, hw, checkpoint)
    }

    fn save_profile(path: &Path, extra: &str) {
        fs::write(path, format!("{PROFILE}{extra}")).unwrap();
    }

    #[test]
    fn autotune_recovery_profile_overlays_all_then_per_core_on_current_values() {
        let (_, hw, checkpoint) = fixture(3);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("active.toml");
        let current = BTreeMap::from([(0, -12), (1, 4), (2, -14)]);
        for (profile, expected) in [
            ("[curve_optimizer]\nall = -8\n[curve_optimizer.per_core]\n1 = -10\n", [-8, -10, -8]),
            ("[curve_optimizer.per_core]\n1 = -10\n", [-12, -10, -14]),
            ("[pbo]\nppt_w = 88\n", [-12, 4, -14]),
        ] {
            save_profile(&path, profile);
            let (target, source, parsed) = resolve_profile_target(&path, &hw, &checkpoint.original_co, &current).unwrap();
            assert_eq!(target.into_values().collect::<Vec<_>>(), expected);
            assert_eq!(source, AutotuneRestoreSource::ActiveProfile);
            assert_eq!(parsed.unwrap().target.codename, Codename::GraniteRidge);
        }
    }

    #[test]
    fn autotune_recovery_profile_falls_back_only_on_not_found() {
        let (_, hw, checkpoint) = fixture(1);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("active.toml");
        let current = BTreeMap::from([(0, 0)]);
        let resolve = |path| resolve_profile_target(path, &hw, &checkpoint.original_co, &current);
        assert_eq!(resolve(&path).unwrap(), (checkpoint.original_co.clone(), AutotuneRestoreSource::Original, None));
        assert!(matches!(resolve(dir.path()), Err(Error::Io { source, .. }) if source.kind() != ErrorKind::NotFound));
        fs::write(&path, "this is not TOML = [").unwrap();
        assert!(matches!(resolve(&path), Err(Error::Serde(_))));
        fs::write(&path, PROFILE.replace("granite-ridge", "raphael")).unwrap();
        assert!(matches!(resolve(&path), Err(Error::ProfileTargetMismatch { .. })));
        save_profile(&path, "[curve_optimizer]\nall = -500\n");
        assert!(matches!(resolve(&path), Err(Error::OutOfBounds { .. })));
    }

    fn set_restore_only(checkpoint: &mut AutotuneCheckpoint) {
        checkpoint.cursor = AutotuneCursor::RestorePending {
            outcome: AutotuneOutcome::Cancelled,
            candidate_vector: None,
            error: None,
        };
    }

    #[test]
    fn autotune_recovery_preview_token_tracks_profile_and_current_co_but_not_comments() {
        let (transport, hw, mut checkpoint) = fixture(1);
        set_restore_only(&mut checkpoint);
        let dir = tempfile::tempdir().unwrap();
        let active_profile = dir.path().join("active.toml");
        let guard = BootLoopGuard::new(dir.path().join("applying.lock"));
        let prepare = |boot_id: &str| {
            prepare_with_environment(&transport, &hw, &checkpoint.driver_path, &checkpoint, ResumeEnvironment {
                boot_id: boot_id.into(), active_profile: &active_profile, guard: &guard,
            }).unwrap()
        };
        save_profile(&active_profile, "[curve_optimizer]\nall = -8\n[pbo]\nppt_w = 88\n");
        let first = prepare("boot-two").preview;
        assert_eq!(first.restore_co, BTreeMap::from([(0, -8)]));
        assert_eq!(first.current_co, BTreeMap::from([(0, 0)]));
        let round_trip: AutotuneResumePreview = serde_json::from_slice(&serde_json::to_vec(&first).unwrap()).unwrap();
        assert_eq!(round_trip, first);
        save_profile(&active_profile, "# comments do not change the plan\n[curve_optimizer]\nall = -8\n[pbo]\nppt_w = 88\n");
        assert_eq!(prepare("boot-two").preview.token, first.token);
        save_profile(&active_profile, "[curve_optimizer]\nall = -8\n[pbo]\nppt_w = 89\n");
        let edited = prepare("boot-two").preview;
        assert_eq!(edited.restore_co, first.restore_co);
        assert_ne!(edited.token, first.token);
        assert_ne!(prepare("boot-three").preview.token, edited.token);
        co::set_co_cores_strict(&transport, &hw, &[(0, -5)]).unwrap();
        let changed = prepare("boot-two").preview;
        assert_eq!(changed.current_co, BTreeMap::from([(0, -5)]));
        assert_eq!(changed.restore_co, edited.restore_co);
        assert_ne!(changed.token, edited.token);

        // During the same boot, the journal already froze the rollback target. Even an
        // unreadable or incompatible active profile cannot replace that target mid-session.
        fs::write(&active_profile, "bad TOML").unwrap();
        let same_boot = prepare(&checkpoint.boot_id).preview;
        assert_eq!(same_boot.restore_source, AutotuneRestoreSource::Original);
        assert_eq!(same_boot.restore_co, checkpoint.original_co);
    }

    #[test]
    fn autotune_recovery_tripped_guard_blocks_all_hardware_access() {
        let (transport, hw, mut checkpoint) = fixture(1);
        set_restore_only(&mut checkpoint);
        let dir = tempfile::tempdir().unwrap();
        let guard = BootLoopGuard::new(dir.path().join("applying.lock"));
        fs::write(guard.sentinel_path(), "interrupted guarded apply").unwrap();
        assert!(matches!(
            prepare_with_environment(&transport, &hw, &checkpoint.driver_path, &checkpoint, ResumeEnvironment {
                boot_id: "boot-two".into(), active_profile: &dir.path().join("active.toml"), guard: &guard,
            }),
            Err(Error::BootGuardTripped { .. })
        ));
        assert!(transport.history().is_empty());
        assert!(guard.sentinel_path().is_file());
    }

    #[test]
    fn autotune_recovery_does_not_touch_hardware_when_transition_cannot_commit() {
        let (transport, hw, mut checkpoint) = fixture(1);
        set_restore_only(&mut checkpoint);
        let dir = tempfile::tempdir().unwrap();
        let prepared = prepare_with_environment(&transport, &hw, &checkpoint.driver_path, &checkpoint, ResumeEnvironment {
            boot_id: "boot-two".into(),
            active_profile: &dir.path().join("missing.toml"),
            guard: &BootLoopGuard::new(dir.path().join("applying.lock")),
        }).unwrap();
        let checked = transport.history();
        assert!(checked.iter().all(|command| matches!(command.opcode, 0x01 | 0xD5)));
        let original = checkpoint.clone();
        let result = prepared.run(&mut checkpoint, &Arc::new(AtomicBool::new(false)), |pending| {
            assert_eq!(pending.boot_id, "boot-two");
            assert_eq!(pending.revision, original.revision + 1);
            assert_eq!(pending.cursor, original.cursor);
            Err(Error::InvalidInput("simulated persistence failure".into()))
        }, |_| panic!("recovery did not start"));
        assert!(matches!(result, Err(Error::InvalidInput(message)) if message == "simulated persistence failure"));
        assert_eq!(transport.history(), checked);
        assert_eq!(checkpoint, original);
    }

    #[test]
    fn autotune_recovery_reports_committed_resume_before_stop_can_enter_preparation() {
        let (transport, hw, mut checkpoint) = fixture(1);
        checkpoint.cores[0].deepest_passed = Some(0);
        let vector = BTreeMap::from([(0, 0)]);
        checkpoint.cursor = AutotuneCursor::VerifyArmed { vector: vector.clone() };
        let interruption = AutotuneInterruption::Verify { vector };
        let dir = tempfile::tempdir().unwrap();
        let prepared = prepare_with_environment(&transport, &hw, &checkpoint.driver_path, &checkpoint, ResumeEnvironment {
            boot_id: "boot-two".into(),
            active_profile: &dir.path().join("missing.toml"),
            guard: &BootLoopGuard::new(dir.path().join("applying.lock")),
        }).unwrap();
        let expected = AutotuneProgress::Resumed {
            config: checkpoint.config,
            restore_co: checkpoint.original_co.clone(),
            next: prepared.preview().next.clone(),
            interruption: Some(interruption.clone()),
        };
        let checked = transport.history();
        let revision = checkpoint.revision + 1;
        let stop = Arc::new(AtomicBool::new(false));
        let committed = std::cell::Cell::new(false);
        let mut events = Vec::new();
        let report = prepared.run(&mut checkpoint, &stop, |pending| {
            assert_eq!(pending.revision, revision);
            assert_eq!(pending.interruptions.as_slice(), std::slice::from_ref(&interruption));
            assert!(matches!(pending.cursor, AutotuneCursor::RestorePending { .. }));
            committed.set(true);
            Ok(())
        }, |event| {
            assert!(committed.get());
            events.push(event.clone());
            stop.store(true, Ordering::Relaxed);
        }).unwrap();

        assert_eq!(events, [expected]);
        assert_eq!(report.outcome, AutotuneOutcome::Cancelled);
        assert_eq!(transport.history(), checked);
        assert_eq!(checkpoint.revision, revision);
        assert!(matches!(checkpoint.cursor, AutotuneCursor::RestorePending { .. }));
    }

    #[test]
    fn autotune_recovery_interrupted_probe_keeps_pass_and_refines_unknown_boundary() {
        let (_, _, mut checkpoint) = fixture(1);
        for (last_pass, first_fail, candidate, next) in [
            (-15, None, -20, Some(-17)),
            (-15, Some(-19), -17, Some(-16)),
            (-15, Some(-17), -16, None),
        ] {
            checkpoint.cores[0].deepest_passed = Some(last_pass);
            checkpoint.cursor = AutotuneCursor::ProbeArmed { core_index: 0, last_pass, first_fail, candidate };
            checkpoint.validate().unwrap();
            let (cursor, interruption) = resolve_interruption(&checkpoint);
            assert_eq!(cursor, AutotuneCursor::SearchReady { core_index: 0, last_pass, first_fail: Some(candidate) });
            assert_eq!(next_candidate(checkpoint.config.floor, last_pass, Some(candidate)), next);
            assert_eq!(interruption, Some(AutotuneInterruption::Probe { core_index: 0, candidate }));
        }
    }

    #[test]
    fn autotune_recovery_relaxes_armed_verification_once_but_stops_at_zero() {
        let (_, _, mut checkpoint) = fixture(3);
        for (core, deepest) in checkpoint.cores.iter_mut().zip([-13, -3, 0]) {
            core.deepest_passed = Some(deepest);
        }
        let armed = BTreeMap::from([(0, -11), (1, -1), (2, 0)]);
        let relaxed = BTreeMap::from([(0, -9), (1, 0), (2, 0)]);
        checkpoint.cursor = AutotuneCursor::VerifyArmed { vector: armed.clone() };
        checkpoint.validate().unwrap();
        let (cursor, event) = resolve_interruption(&checkpoint);
        assert_eq!(cursor, AutotuneCursor::VerifyReady { vector: relaxed });
        assert_eq!(event, Some(AutotuneInterruption::Verify { vector: armed }));
        checkpoint.cursor = cursor.clone();
        checkpoint.interruptions.extend(event);
        checkpoint.validate().unwrap();
        assert_eq!(resolve_interruption(&checkpoint), (cursor, None));

        checkpoint.interruptions.clear();
        for core in &mut checkpoint.cores {
            core.deepest_passed = Some(0);
        }
        let zero = BTreeMap::from([(0, 0), (1, 0), (2, 0)]);
        checkpoint.cursor = AutotuneCursor::VerifyArmed { vector: zero.clone() };
        checkpoint.validate().unwrap();
        let (cursor, event) = resolve_interruption(&checkpoint);
        assert!(matches!(&cursor, AutotuneCursor::RestorePending {
            outcome: AutotuneOutcome::Failed, candidate_vector: None, error: Some(_),
        }));
        assert_eq!(event, Some(AutotuneInterruption::Verify { vector: zero }));
        checkpoint.cursor = cursor.clone();
        checkpoint.interruptions.extend(event);
        checkpoint.validate().unwrap();
        assert_eq!(resolve_interruption(&checkpoint), (cursor, None));
    }
}
