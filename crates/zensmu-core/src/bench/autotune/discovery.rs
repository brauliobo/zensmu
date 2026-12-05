use super::recovery::{resolve_interruption, resume_step};
use super::{
    AutotuneCheckpoint, AutotuneConfig, AutotuneCoreResult, AutotuneCursor, AutotuneInterruption,
    AutotuneReport, AutotuneResumePreview, AutotuneResumeStep,
};
use crate::error::{Error, Result};
use crate::safety::autotune_checkpoint::AutotuneCheckpointStore;
use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AutotuneRecoveryState {
    None,
    Running,
    Interrupted,
    RestoreOnly,
    Finished,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutotuneRecoverySummary {
    pub state: AutotuneRecoveryState,
    /// An owner may hold the lock before publishing a session, or during guarded profile apply.
    pub session: Option<AutotuneRecoverySession>,
}

/// A committed search summary, without unpublished attempts or recommendations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutotuneRecoverySession {
    pub session_id: String,
    pub revision: u64,
    pub config: AutotuneConfig,
    /// Includes all physical cores, including the current and not-yet-tested cores.
    pub cores: Vec<AutotuneCoreResult>,
    /// Projected continuation from the saved cursor; absent after finalization.
    pub next: Option<AutotuneResumeStep>,
    /// Armed work with no committed result, projected without writing the journal.
    pub interruption: Option<AutotuneInterruption>,
}

/// Read an advisory snapshot without creating files, touching hardware, or retaining a lock.
/// Live callers must still acquire ownership and recheck the session before acting.
pub fn read_autotune_recovery(store: &AutotuneCheckpointStore) -> Result<AutotuneRecoverySummary> {
    let checkpoint = store.load()?;
    let running = store.is_locked()?;
    let state = if running { AutotuneRecoveryState::Running } else { AutotuneRecoveryState::None };
    let Some(checkpoint) = checkpoint else {
        return Ok(AutotuneRecoverySummary { state, session: None });
    };

    let (next, interruption) = match &checkpoint.cursor {
        AutotuneCursor::Finished { .. } => (None, None),
        AutotuneCursor::ProbeArmed { .. } | AutotuneCursor::VerifyArmed { .. } => {
            let (cursor, interruption) = resolve_interruption(&checkpoint);
            (Some(resume_step(&checkpoint, &cursor)), interruption)
        }
        cursor => (Some(resume_step(&checkpoint, cursor)), None),
    };
    let state = if running {
        state
    } else {
        match next {
            None => AutotuneRecoveryState::Finished,
            Some(AutotuneResumeStep::RestoreOnly { .. }) => AutotuneRecoveryState::RestoreOnly,
            Some(_) => AutotuneRecoveryState::Interrupted,
        }
    };
    Ok(AutotuneRecoverySummary {
        state,
        session: Some(AutotuneRecoverySession {
            session_id: checkpoint.session_id,
            revision: checkpoint.revision,
            config: checkpoint.config,
            cores: checkpoint.cores,
            next,
            interruption,
        }),
    })
}

/// The read-only proposal shown before resuming or acknowledging a saved result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "kebab-case")]
pub enum AutotuneRecoveryPreview {
    Resume(AutotuneResumePreview),
    Finished {
        session_id: String,
        revision: u64,
        token: String,
        report: AutotuneReport,
    },
}

impl AutotuneRecoveryPreview {
    /// Show an already restored, committed result without reading hardware.
    pub fn finished(checkpoint: &AutotuneCheckpoint) -> Result<Self> {
        let AutotuneCursor::Finished { report } = &checkpoint.cursor else {
            return Err(Error::InvalidInput("Auto Tune recovery has no finished result".into()));
        };
        if checkpoint.revision == 0 {
            return Err(Error::InvalidInput("Auto Tune checkpoint has no committed revision".into()));
        }
        checkpoint.validate()?;
        // A finished report is immutable. Acknowledgment is scoped to its committed generation.
        let mut hasher = DefaultHasher::new();
        ("finished", checkpoint.schema, &checkpoint.session_id, checkpoint.revision).hash(&mut hasher);
        Ok(Self::Finished {
            session_id: checkpoint.session_id.clone(),
            revision: checkpoint.revision,
            token: format!("{:016x}", hasher.finish()),
            report: report.clone(),
        })
    }

    /// Proposal freshness, not authorization to change hardware or remove recovery state.
    pub fn token(&self) -> &str {
        match self {
            Self::Resume(preview) => &preview.token,
            Self::Finished { token, .. } => token,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::autotune::{AutotuneIdentity, AutotuneOutcome, AutotuneRestoration};
    use crate::hw::topology::CpuTopology;
    use crate::types::Codename;
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};

    fn checkpoint() -> AutotuneCheckpoint {
        let topology = CpuTopology::synthetic(1, 2, 2).cores;
        let targets = topology.iter().map(|core| (core.index, core.linux_cpus[0])).collect();
        AutotuneCheckpoint::new(
            "fixture-boot".into(),
            AutotuneConfig { floor: -25, probe_secs: 2, verify_secs: 4 },
            AutotuneIdentity {
                codename: Codename::GraniteRidge,
                cpuid: None,
                smu_version: "98.79.0".into(),
                topology,
                targets,
            },
            "/fixture/driver".into(),
            BTreeMap::from([(0, -3), (1, 2)]),
        ).unwrap()
    }

    #[test]
    fn autotune_recovery_discovery_tracks_lock_and_saved_phase() {
        let fixture = tempfile::tempdir().unwrap();
        let directory = fixture.path().join("autotune");
        let store = AutotuneCheckpointStore::new(&directory);
        let read = || read_autotune_recovery(&store).unwrap();
        let read_running = || {
            // The procfs iterator can skip a holder across a page boundary
            // when unrelated fixtures release their locks in parallel.
            for _ in 0..7 {
                let summary = read();
                if summary.state == AutotuneRecoveryState::Running {
                    return summary;
                }
            }
            read()
        };
        assert_eq!(read(), AutotuneRecoverySummary { state: AutotuneRecoveryState::None, session: None });
        assert!(!directory.exists());

        let owner = store.try_lock().unwrap();
        assert_eq!(read_running(), AutotuneRecoverySummary { state: AutotuneRecoveryState::Running, session: None });
        let mut saved = checkpoint();
        owner.start(&mut saved).unwrap();
        let summary = read_running();
        assert_eq!(summary.state, AutotuneRecoveryState::Running);
        assert_eq!(summary.session.unwrap().next, Some(AutotuneResumeStep::Neutral));
        assert!(AutotuneRecoveryPreview::finished(&saved).is_err());

        saved.revision += 1;
        saved.cores[0].deepest_passed = Some(-12);
        saved.cores[1].deepest_passed = Some(-15);
        saved.cursor = AutotuneCursor::ProbeArmed { core_index: 1, last_pass: -15, first_fail: None, candidate: -20 };
        owner.commit(&saved).unwrap();
        drop(owner);

        let summary = read();
        assert_eq!(summary.state, AutotuneRecoveryState::Interrupted);
        let session = summary.session.unwrap();
        assert_eq!(session.session_id, saved.session_id);
        assert_eq!(session.revision, saved.revision);
        assert_eq!(session.config, saved.config);
        assert_eq!(session.cores[0].deepest_passed, Some(-12));
        assert_eq!(session.next, Some(AutotuneResumeStep::Search {
            core_index: 1,
            logical_cpu: saved.identity.targets[1].1,
            last_pass: -15,
            first_fail: Some(-20),
            candidate: Some(-17),
        }));
        assert_eq!(session.interruption, Some(AutotuneInterruption::Probe { core_index: 1, candidate: -20 }));
        assert_eq!(store.load().unwrap().as_ref(), Some(&saved));

        let owner = store.try_lock().unwrap();
        saved.revision += 1;
        saved.interruptions.extend(session.interruption);
        saved.cursor = AutotuneCursor::RestorePending {
            outcome: AutotuneOutcome::Cancelled,
            candidate_vector: None,
            error: None,
        };
        owner.commit(&saved).unwrap();
        drop(owner);
        let summary = read();
        assert_eq!(summary.state, AutotuneRecoveryState::RestoreOnly);
        assert_eq!(summary.session.unwrap().next, Some(AutotuneResumeStep::RestoreOnly {
            outcome: AutotuneOutcome::Cancelled,
            error: None,
        }));
        assert_eq!(serde_json::to_value(summary.state).unwrap(), json!("restore-only"));

        let owner = store.try_lock().unwrap();
        saved.revision += 1;
        let report = super::super::report_for(&saved, AutotuneOutcome::Cancelled, None);
        saved.cursor = AutotuneCursor::Finished {
            report: AutotuneReport { restoration: AutotuneRestoration::Verified, ..report },
        };
        owner.commit(&saved).unwrap();
        drop(owner);
        let summary = read();
        assert_eq!(summary.state, AutotuneRecoveryState::Finished);
        assert_eq!(summary.session.unwrap().next, None);
        let preview = AutotuneRecoveryPreview::finished(&saved).unwrap();
        let wire = serde_json::to_value(&preview).unwrap();
        assert_eq!(wire["kind"], "finished");
        assert_eq!(wire["data"]["report"]["restoration"], "verified");
        let loaded = store.load().unwrap().unwrap();
        assert_eq!(preview.token(), AutotuneRecoveryPreview::finished(&loaded).unwrap().token());

        let owner = store.try_lock().unwrap();
        assert!(owner.discard().unwrap());
        drop(owner);
        assert_eq!(read().state, AutotuneRecoveryState::None);
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 1, "only the persistent lock should remain");
    }

    #[test]
    fn autotune_recovery_discovery_projects_armed_verification() {
        let fixture = tempfile::tempdir().unwrap();
        for (index, deepest_passed) in [-5, 0].into_iter().enumerate() {
            let store = AutotuneCheckpointStore::new(fixture.path().join(index.to_string()));
            let owner = store.try_lock().unwrap();
            let mut saved = checkpoint();
            owner.start(&mut saved).unwrap();
            saved.revision += 1;
            saved.cores[0].deepest_passed = Some(deepest_passed);
            saved.cores[1].deepest_passed = Some(0);
            let vector = BTreeMap::from([(0, (deepest_passed + 2).min(0)), (1, 0)]);
            saved.cursor = AutotuneCursor::VerifyArmed { vector: vector.clone() };
            owner.commit(&saved).unwrap();
            drop(owner);

            let summary = read_autotune_recovery(&store).unwrap();
            let session = summary.session.unwrap();
            assert_eq!(session.interruption, Some(AutotuneInterruption::Verify { vector }));
            if deepest_passed == 0 {
                assert_eq!(summary.state, AutotuneRecoveryState::RestoreOnly);
                assert!(matches!(session.next, Some(AutotuneResumeStep::RestoreOnly { outcome: AutotuneOutcome::Failed, .. })));
            } else {
                assert_eq!(summary.state, AutotuneRecoveryState::Interrupted);
                assert_eq!(session.next, Some(AutotuneResumeStep::Verify { vector: BTreeMap::from([(0, -1), (1, 0)]) }));
            }
            assert_eq!(store.load().unwrap().as_ref(), Some(&saved));
        }
    }

    #[test]
    fn autotune_recovery_discovery_reports_corrupt_and_unreadable_checkpoints() {
        let fixture = tempfile::tempdir().unwrap();
        let dir = fixture.path().join("autotune");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        let store = AutotuneCheckpointStore::new(&dir);
        let journal = dir.join("session.json");
        let corrupt = b"{ incomplete JSON";
        fs::write(&journal, corrupt).unwrap();
        fs::set_permissions(&journal, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(read_autotune_recovery(&store), Err(Error::Serde(_))));
        assert_eq!(fs::read(&journal).unwrap(), corrupt);
        assert!(!dir.join("session.lock").exists());

        let target = dir.join("target.json");
        fs::rename(&journal, &target).unwrap();
        symlink(&target, &journal).unwrap();
        assert!(matches!(read_autotune_recovery(&store), Err(Error::Io { .. })));
        assert_eq!(fs::read_link(&journal).unwrap(), target);
        assert_eq!(fs::read(&target).unwrap(), corrupt);
        assert!(!dir.join("session.lock").exists());
    }
}
