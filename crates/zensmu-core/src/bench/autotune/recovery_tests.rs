use super::recovery::{commit_resume_transition, resolve_interruption};
use super::*;
use crate::safety::autotune_checkpoint::{AutotuneCheckpointOwner, AutotuneCheckpointStore};
use crate::types::{Codename, CoreInfo};
use std::fs;

const CONFIG: AutotuneConfig = AutotuneConfig {
    floor: -21,
    probe_secs: 2,
    verify_secs: 4,
};
const CORE: u32 = 7;
type Vector = BTreeMap<u32, i32>;

fn offsets(values: impl IntoIterator<Item = i32>) -> Vector {
    (0..).zip(values).collect()
}

struct Fixture(tempfile::TempDir);

impl Fixture {
    fn new() -> Self {
        let fixture = Self(tempfile::tempdir().unwrap());
        let runtime = fixture.0.path().join("run");
        fs::create_dir(&runtime).unwrap();
        fs::write(runtime.join("last-state.json"), "old boot snapshot").unwrap();
        fixture
    }

    fn store(&self) -> AutotuneCheckpointStore {
        AutotuneCheckpointStore::new(self.0.path().join("persistent"))
    }

    fn reboot(&self) {
        let runtime = self.0.path().join("run");
        fs::remove_dir_all(&runtime).unwrap();
        fs::create_dir(runtime).unwrap();
    }

    fn seed(
        &self,
        historical_passes: &[i32],
        cursor: AutotuneCursor,
    ) -> (AutotuneCheckpointOwner, AutotuneCheckpoint) {
        let targets: Vec<_> = (0..historical_passes.len() as u32)
            .map(|core| (core, logical_cpu(core)))
            .collect();
        let mut journal = AutotuneCheckpoint::new(
            "boot-a".into(),
            CONFIG,
            AutotuneIdentity {
                codename: Codename::GraniteRidge,
                cpuid: None,
                smu_version: "fixture-smu".into(),
                topology: targets
                    .iter()
                    .map(|&(index, cpu)| CoreInfo {
                        index,
                        ccd: 0,
                        ccx: 0,
                        core_in_ccd: index,
                        linux_cpus: vec![cpu],
                    })
                    .collect(),
                targets,
            },
            "/fixture/driver".into(),
            offsets(historical_passes.iter().map(|_| -1)),
        )
        .unwrap();
        let owner = self.store().try_lock().unwrap();
        owner.start(&mut journal).unwrap();
        for (core, &offset) in journal.cores.iter_mut().zip(historical_passes) {
            core.deepest_passed = Some(offset);
            journal.attempts.push(AutotuneAttempt {
                phase: AutotunePhase::Search,
                core_index: core.index,
                logical_cpu: logical_cpu(core.index),
                co: offset,
                result: Some(measured(core.index, CoreBenchStatus::Passed, CONFIG.probe_secs)),
                dmesg_readable: Some(true),
            });
        }
        if let AutotuneCursor::RestorePending { candidate_vector: Some(vector), .. } = &cursor {
            journal.attempts.extend(vector.iter().map(|(&core_index, &co)| AutotuneAttempt {
                phase: AutotunePhase::Verify,
                core_index,
                logical_cpu: logical_cpu(core_index),
                co,
                result: Some(measured(core_index, CoreBenchStatus::Passed, CONFIG.verify_secs)),
                dmesg_readable: Some(true),
            }));
        }
        journal.cursor = cursor;
        journal.revision += 1;
        owner.commit(&journal).unwrap();
        (owner, journal)
    }

    fn replay(
        &self,
        io: &mut MockCpu,
        boot: &str,
        persist: impl FnMut(&AutotuneCheckpointOwner, &AutotuneCheckpoint) -> Result<()>,
    ) -> AutotuneReport {
        // A new owner, in-memory checkpoint, and mock CPU for the recovered invocation.
        let store = self.store();
        let before = store.load().unwrap().unwrap();
        let (cursor, interruption) = resolve_interruption(&before);
        assert_eq!(store.load().unwrap().as_ref(), Some(&before));
        assert!(io.trace.is_empty(), "resolving a plan started hardware activity");

        let owner = store.try_lock().unwrap();
        let mut journal = owner.load().unwrap().unwrap();
        assert_eq!(journal, before);
        commit_resume_transition(
            &mut journal,
            boot.into(),
            &io.restore_to,
            AutotuneRestoreSource::ActiveProfile,
            cursor,
            interruption,
            |next| owner.commit(next),
        )
        .unwrap();
        io.first_action = Some((store, journal.clone()));
        drive(io, &owner, &mut journal, true, persist)
    }

    fn assert_finished(&self, report: &AutotuneReport) -> AutotuneCheckpoint {
        let saved = self.store().load().unwrap().unwrap();
        assert_eq!(saved.cursor, AutotuneCursor::Finished { report: report.clone() });
        saved
    }
}

fn drive(
    io: &mut MockCpu,
    owner: &AutotuneCheckpointOwner,
    journal: &mut AutotuneCheckpoint,
    restoring_first: bool,
    mut persist: impl FnMut(&AutotuneCheckpointOwner, &AutotuneCheckpoint) -> Result<()>,
) -> AutotuneReport {
    let targets = journal.identity.targets.clone();
    let expected = io.live.clone();
    run_search(
        io,
        &targets,
        expected,
        restoring_first,
        journal,
        &Arc::new(AtomicBool::new(false)),
        |next| persist(owner, next),
        |_| {},
    )
}

fn logical_cpu(core: u32) -> u32 {
    19 - 2 * core
}

fn measured(core: u32, status: CoreBenchStatus, secs: u64) -> CoreBenchResult {
    CoreBenchResult {
        pass: 1,
        core_index: core,
        logical_cpu: logical_cpu(core),
        status,
        duration_secs: secs as f64,
        iterations: 1,
        peak_freq_mhz: None,
        peak_temp_c: None,
        peak_power_w: None,
        min_voltage_v: None,
        max_voltage_v: None,
        mce_delta_corrected: 0,
        mce_delta_uncorrected: 0,
        new_mce_lines: Vec::new(),
        error: None,
    }
}

#[derive(Debug)]
enum Hardware {
    Read(Vector),
    Write(Vec<(u32, i32)>),
    Workload { cores: Vec<u32>, secs: u64, offsets: Vector },
    Restore,
}

struct MockCpu {
    live: Vector,
    restore_to: Vector,
    trace: Vec<Hardware>,
    first_action: Option<(AutotuneCheckpointStore, AutotuneCheckpoint)>,
    lose_restore_readback: bool,
}

impl MockCpu {
    fn new(live: Vector, restore_to: Vector) -> Self {
        Self { live, restore_to, trace: Vec::new(), first_action: None, lose_restore_readback: false }
    }

    fn record(&mut self, event: Hardware) {
        if let Some((store, normalized)) = self.first_action.take() {
            assert_eq!(store.load().unwrap().as_ref(), Some(&normalized), "hardware accessed before the recovery plan was durable");
        }
        self.trace.push(event);
    }

    fn workloads(&self) -> impl Iterator<Item = (&[u32], u64, &Vector)> {
        self.trace.iter().filter_map(|event| match event {
            Hardware::Workload { cores, secs, offsets } => Some((cores.as_slice(), *secs, offsets)),
            _ => None,
        })
    }

    fn assert_restored(&self, report: &AutotuneReport) {
        assert_eq!(report.restoration, AutotuneRestoration::Verified);
        assert_eq!(report.restore_co, self.restore_to);
        assert_eq!(self.live, self.restore_to);
        assert!(matches!(&self.trace[..], [.., Hardware::Restore, Hardware::Read(vector)] if vector == &self.restore_to));
    }
}

impl AutotuneIo for MockCpu {
    fn read(&mut self) -> Result<Vector> {
        let restoring = matches!(self.trace.last(), Some(Hardware::Restore));
        self.record(Hardware::Read(self.live.clone()));
        if restoring && self.lose_restore_readback {
            return Err(Error::InvalidInput("fixture lost restoration readback".into()));
        }
        Ok(self.live.clone())
    }

    fn write(&mut self, updates: &[(u32, i32)]) -> Result<()> {
        self.record(Hardware::Write(updates.to_vec()));
        for &(index, co) in updates {
            *self.live.get_mut(&index).expect("unknown core") = co;
        }
        Ok(())
    }

    fn bench(
        &mut self,
        config: &BenchConfig,
        _: &Arc<AtomicBool>,
        _: &mut dyn FnMut(&BenchProgress),
    ) -> Result<(BenchReport, Option<BenchWorkerFailure>)> {
        self.record(Hardware::Workload {
            cores: config.cores.clone(),
            secs: config.duration_per_core_secs,
            offsets: self.live.clone(),
        });
        let mut failed_cores = Vec::new();
        let results = config.cores.iter().map(|&core| {
            let status = if self.live[&core] < -20 {
                failed_cores.push(core);
                CoreBenchStatus::FailedCompute
            } else {
                CoreBenchStatus::Passed
            };
            measured(core, status, config.duration_per_core_secs)
        }).collect();
        let passed = failed_cores.is_empty();
        Ok((BenchReport {
            codename: "fixture".into(),
            workload: config.workload,
            passes_completed: u32::from(passed),
            total_duration_secs: config.duration_per_core_secs as f64,
            passed,
            cancelled: false,
            failed_cores,
            dmesg_readable: true,
            results,
        }, None))
    }

    fn restore(&mut self) -> Result<()> {
        self.record(Hardware::Restore);
        self.live.clone_from(&self.restore_to);
        Ok(())
    }
}

fn interrupted() -> Error {
    Error::InvalidInput("fixture interrupted at the journal boundary".into())
}

#[test]
fn autotune_reboot_replays_only_unfinished_search_from_three_disk_boundaries() {
    let cases = [(false, false), (true, false), (true, true)];
    for (bench_ran, result_committed) in cases {
        let fixture = Fixture::new();
        let (owner, mut journal) = fixture.seed(
            &[-5, -5, -5, -5, -5, -5, -5, -15],
            AutotuneCursor::SearchReady { core_index: CORE, last_pass: -15, first_fail: None },
        );
        let original = journal.original_co.clone();
        let session = journal.session_id.clone();
        let history = journal.attempts.clone();
        let armed = AutotuneCursor::ProbeArmed {
            core_index: CORE, last_pass: -15, first_fail: None, candidate: -20,
        };
        let committed = AutotuneCursor::SearchReady {
            core_index: CORE, last_pass: -20, first_fail: None,
        };
        let mut old = MockCpu::new(offsets([0, 0, 0, 0, 0, 0, 0, -15]), original.clone());
        let ended = drive(&mut old, &owner, &mut journal, false, |owner, next| {
            if next.cursor == armed && !bench_ran {
                owner.commit(next)?;
                return Err(interrupted()); // Arm is on disk, before candidate write.
            }
            if next.cursor == committed {
                if result_committed {
                    owner.commit(next)?;
                }
                return Err(interrupted()); // Workload ended; stop on either side of the commit.
            }
            owner.commit(next)
        });
        assert_eq!(ended.outcome, AutotuneOutcome::Failed);
        assert_eq!(old.workloads().map(|(cores, _, vector)| (cores, vector[&CORE])).collect::<Vec<_>>(),
            if bench_ran { vec![(&[CORE][..], -20)] } else { vec![] });
        assert_eq!(old.trace.iter().any(|event| matches!(event, Hardware::Write(updates) if updates.contains(&(CORE, -20)))), bench_ran);
        drop((owner, journal, old));
        fixture.reboot();

        let saved = fixture.store().load().unwrap().unwrap();
        assert_eq!(saved.cursor, if result_committed { committed } else { armed });
        assert_eq!(saved.attempts.len(), history.len() + usize::from(result_committed));
        let target = offsets([-8, -8, -8, -8, -8, -8, -8, -10]);
        let mut cpu = MockCpu::new(offsets([-2; 8]), target.clone());
        let report = fixture.replay(&mut cpu, "boot-b", AutotuneCheckpointOwner::commit);

        assert_eq!(report.outcome, AutotuneOutcome::Completed);
        assert_eq!(&report.attempts[..history.len()], history.as_slice());
        assert_eq!(report.cores[CORE as usize].deepest_passed, Some(if result_committed { -20 } else { -19 }));
        let recommendation = offsets([-3, -3, -3, -3, -3, -3, -3, if result_committed { -18 } else { -17 }]);
        assert_eq!(report.recommendation.as_ref(), Some(&recommendation));
        let mut workloads = cpu.workloads().peekable();
        let all_cores = [0, 1, 2, 3, 4, 5, 6, CORE];
        assert_eq!(workloads.next(), Some((all_cores.as_slice(), CONFIG.probe_secs, &offsets([0; 8]))));
        let first_workload = cpu.trace.iter().position(|event| matches!(event, Hardware::Workload { .. })).unwrap();
        assert!(cpu.trace[..first_workload].iter().any(|event| matches!(event, Hardware::Read(vector) if vector == &target)));
        let mut candidates = Vec::new();
        while workloads.peek().is_some_and(|(_, secs, _)| *secs == CONFIG.probe_secs) {
            let (cores, _, vector) = workloads.next().unwrap();
            assert_eq!(cores, [CORE]);
            assert!(vector.range(..CORE).all(|(_, &co)| co == 0));
            candidates.push(vector[&CORE]);
        }
        assert_eq!(candidates, if result_committed { vec![-21] } else { vec![-17, -18, -19] });
        assert_eq!(workloads.next(), Some((all_cores.as_slice(), CONFIG.verify_secs, &recommendation)));
        assert!(workloads.next().is_none());
        assert!(!cpu.trace.iter().any(|event| matches!(event, Hardware::Write(updates) if !result_committed && updates.contains(&(CORE, -20)))));
        cpu.assert_restored(&report);

        let finished = fixture.assert_finished(&report);
        assert_eq!(finished.original_co, original);
        assert_eq!(finished.session_id, session);
        assert_eq!(finished.boot_id, "boot-b");
        assert_eq!(finished.interruptions, if result_committed { vec![] } else {
            vec![AutotuneInterruption::Probe { core_index: CORE, candidate: -20 }]
        });
        let observations: Vec<_> = report.attempts.iter()
            .filter(|attempt| attempt.phase == AutotunePhase::Search && attempt.core_index == CORE && attempt.co == -20)
            .map(|attempt| attempt.result.as_ref().unwrap().status)
            .collect();
        assert_eq!(observations, if result_committed { vec![CoreBenchStatus::Passed] } else { vec![] });
    }
}

#[test]
fn autotune_interrupted_final_vector_relaxes_only_once_across_a_reboot_during_preparation() {
    let fixture = Fixture::new();
    let armed = offsets([-11, -5, 0]);
    let relaxed = offsets([-9, -3, 0]);
    let ready = AutotuneCursor::VerifyReady { vector: relaxed.clone() };
    let lost = AutotuneInterruption::Verify { vector: armed.clone() };
    drop(fixture.seed(&[-13, -7, 0], AutotuneCursor::VerifyArmed { vector: armed }));
    fixture.reboot();
    let mut first = MockCpu::new(offsets([-1; 3]), offsets([-8; 3]));
    let cut = fixture.replay(&mut first, "boot-b", |owner, next| {
        if matches!(next.cursor, AutotuneCursor::VerifyArmed { .. }) {
            return Err(interrupted());
        }
        owner.commit(next)
    });
    assert_eq!(cut.outcome, AutotuneOutcome::Failed);
    assert!(first.workloads().eq([(&[0, 1, 2][..], CONFIG.probe_secs, &offsets([0; 3]))]));
    let disk = fixture.store().load().unwrap().unwrap();
    assert_eq!(disk.cursor, ready);
    assert_eq!(disk.interruptions, [lost.clone()]);
    drop(first);

    fixture.reboot();
    let mut second = MockCpu::new(offsets([-2; 3]), offsets([-6; 3]));
    let report = fixture.replay(&mut second, "boot-c", AutotuneCheckpointOwner::commit);
    assert_eq!(report.outcome, AutotuneOutcome::Completed);
    assert_eq!(report.recommendation.as_ref(), Some(&relaxed));
    assert!(second.workloads().eq([
        (&[0, 1, 2][..], CONFIG.probe_secs, &offsets([0; 3])),
        (&[0, 1, 2][..], CONFIG.verify_secs, &relaxed),
    ]));
    second.assert_restored(&report);
    assert_eq!(fixture.assert_finished(&report).interruptions, [lost]);
}

#[test]
fn autotune_interrupted_zero_final_vector_restores_and_finishes_without_workload() {
    let fixture = Fixture::new();
    let zero = offsets([0; 3]);
    drop(fixture.seed(&[-2, -1, 0], AutotuneCursor::VerifyArmed { vector: zero.clone() }));
    fixture.reboot();
    let mut cpu = MockCpu::new(offsets([-2; 3]), offsets([-8; 3]));
    let report = fixture.replay(&mut cpu, "boot-b", AutotuneCheckpointOwner::commit);

    assert_eq!(report.outcome, AutotuneOutcome::Failed);
    assert!(report.recommendation.is_none());
    assert!(report.error.as_deref().is_some_and(|error| error.contains('0') || error.contains("zero")));
    assert!(cpu.workloads().next().is_none());
    cpu.assert_restored(&report);
    assert_eq!(fixture.assert_finished(&report).interruptions, [AutotuneInterruption::Verify { vector: zero }]);
}

#[test]
fn autotune_zero_verify_ready_recommends_only_after_readback_without_redundant_writes() {
    let fixture = Fixture::new();
    let zero = offsets([0; 3]);
    drop(fixture.seed(&[-2, -1, 0], AutotuneCursor::VerifyReady { vector: zero.clone() }));
    fixture.reboot();
    let mut cpu = MockCpu::new(zero.clone(), zero.clone());

    let report = fixture.replay(&mut cpu, "boot-b", AutotuneCheckpointOwner::commit);

    assert_eq!(report.outcome, AutotuneOutcome::Completed);
    assert_eq!(report.restoration, AutotuneRestoration::Verified);
    assert_eq!(report.recommendation.as_ref(), Some(&zero));
    assert_eq!(cpu.workloads().map(|(_, secs, _)| secs).collect::<Vec<_>>(),
        [CONFIG.probe_secs, CONFIG.verify_secs]);
    assert!(cpu.trace.iter().all(|event| matches!(event, Hardware::Read(_) | Hardware::Workload { .. })));
    assert!(matches!(&cpu.trace[..], [.., Hardware::Workload { .. }, Hardware::Read(_), Hardware::Read(target)] if target == &zero));
    fixture.assert_finished(&report);
}

#[test]
fn autotune_restore_only_retries_unchecked_readback_without_any_workload() {
    let fixture = Fixture::new();
    let recommendation = offsets([-11, -5, 0]);
    let pending = AutotuneCursor::RestorePending {
        outcome: AutotuneOutcome::Completed,
        candidate_vector: Some(recommendation.clone()),
        error: None,
    };
    drop(fixture.seed(&[-13, -7, 0], pending.clone()));
    fixture.reboot();
    let target = offsets([-8; 3]);
    let mut first = MockCpu::new(offsets([-2; 3]), target.clone());
    first.lose_restore_readback = true;
    let failed = fixture.replay(&mut first, "boot-b", AutotuneCheckpointOwner::commit);
    assert_eq!(failed.restoration, AutotuneRestoration::Failed);
    assert!(failed.recommendation.is_none());
    assert!(failed.restore_error.as_deref().is_some_and(|error| error.contains("fixture lost restoration readback")));
    assert!(first.workloads().next().is_none());
    assert_eq!(fixture.store().load().unwrap().unwrap().cursor, pending);

    let mut second = MockCpu::new(first.live, target);
    let report = fixture.replay(&mut second, "boot-b", AutotuneCheckpointOwner::commit);
    assert_eq!(report.outcome, AutotuneOutcome::Completed);
    assert_eq!(report.recommendation, Some(recommendation));
    assert_eq!(report.restoration, AutotuneRestoration::Verified);
    assert_eq!(report.restore_co, second.live);
    assert!(matches!(second.trace.as_slice(), [Hardware::Read(vector)] if vector == &report.restore_co));
    assert!(fixture.assert_finished(&report).interruptions.is_empty());
}

#[test]
fn autotune_late_stop_durably_revokes_candidate_before_finishing() {
    for fail_cancellation in [false, true] {
        let fixture = Fixture::new();
        let candidate = offsets([-11, -5, 0]);
        let (owner, mut journal) = fixture.seed(
            &[-13, -7, 0],
            AutotuneCursor::VerifyReady { vector: candidate.clone() },
        );
        let target = journal.restore_co.clone();
        let initial = offsets([0; 3]);
        let mut cpu = MockCpu::new(initial.clone(), target.clone());
        let stop = Arc::new(AtomicBool::new(false));
        let targets = journal.identity.targets.clone();
        let mut candidate_revision = None;
        let report = run_search(
            &mut cpu,
            &targets,
            initial,
            false,
            &mut journal,
            &stop,
            |next| {
                match &next.cursor {
                    AutotuneCursor::RestorePending { outcome: AutotuneOutcome::Completed, .. } => {
                        candidate_revision = Some(next.revision);
                    }
                    AutotuneCursor::RestorePending { outcome: AutotuneOutcome::Cancelled, .. }
                        if fail_cancellation =>
                    {
                        return Err(Error::InvalidInput("fixture cancellation commit failed".into()));
                    }
                    AutotuneCursor::Finished { .. } => {
                        assert!(!fail_cancellation, "must not finish after failing to revoke the candidate");
                        return Err(Error::InvalidInput("fixture finished commit failed".into()));
                    }
                    _ => {}
                }
                owner.commit(next)
            },
            |event| {
                if matches!(event, AutotuneProgress::Restored { verified: true }) {
                    stop.store(true, Ordering::Relaxed);
                }
            },
        );
        cpu.assert_restored(&report);
        assert_eq!(report.outcome, AutotuneOutcome::Failed);
        assert!(report.recommendation.is_none());
        let failed_commit = if fail_cancellation { "cancellation" } else { "finished" };
        assert!(report.error.unwrap().contains(&format!("fixture {failed_commit} commit failed")));
        drop(owner);

        let saved = fixture.store().load().unwrap().unwrap();
        let candidate_revision = candidate_revision.unwrap();
        if fail_cancellation {
            assert_eq!(saved.revision, candidate_revision);
            assert_eq!(saved.cursor, AutotuneCursor::RestorePending {
                outcome: AutotuneOutcome::Completed,
                candidate_vector: Some(candidate),
                error: None,
            });
        } else {
            assert_eq!(saved.revision, candidate_revision + 1);
            assert_eq!(saved.cursor, AutotuneCursor::RestorePending {
                outcome: AutotuneOutcome::Cancelled,
                candidate_vector: None,
                error: None,
            });
            let mut resumed = MockCpu::new(cpu.live, target);
            let report = fixture.replay(&mut resumed, "boot-b", AutotuneCheckpointOwner::commit);
            assert_eq!(report.outcome, AutotuneOutcome::Cancelled);
            assert_eq!(report.restoration, AutotuneRestoration::Verified);
            assert!(report.recommendation.is_none());
            assert!(resumed.workloads().next().is_none());
            fixture.assert_finished(&report);
        }
    }
}

#[test]
fn autotune_checkpoint_load_requires_one_complete_final_verification() {
    let fixture = Fixture::new();
    let recommendation = offsets([-11, -5, 0]);
    let (owner, pending) = fixture.seed(&[-13, -7, 0], AutotuneCursor::RestorePending {
        outcome: AutotuneOutcome::Completed,
        candidate_vector: Some(recommendation.clone()),
        error: None,
    });
    assert_eq!(fixture.store().load().unwrap(), Some(pending.clone()));
    let mut finished = pending.clone();
    finished.revision += 1;
    let mut report = report_for(&finished, AutotuneOutcome::Completed, None);
    report.recommendation = Some(recommendation);
    report.restoration = AutotuneRestoration::Verified;
    finished.cursor = AutotuneCursor::Finished { report };
    owner.commit(&finished).unwrap();
    drop(owner);
    assert_eq!(fixture.store().load().unwrap(), Some(finished.clone()));

    type Corrupt = fn(&mut Vec<AutotuneAttempt>);
    let corruptions: &[(&str, Corrupt)] = &[
        ("missing pass", Vec::clear),
        ("missing core", |attempts| { attempts.pop(); }),
        ("missing result", |attempts| attempts[0].result = None),
        ("duplicate core", |attempts| attempts[1] = attempts[0].clone()),
        ("wrong core", |attempts| attempts[0].result.as_mut().unwrap().core_index = 1),
        ("wrong CPU", |attempts| attempts[0].result.as_mut().unwrap().logical_cpu = 1),
        ("wrong offset", |attempts| attempts[0].co += 1),
        ("wrong phase", |attempts| attempts[0].phase = AutotunePhase::Search),
        ("wrong pass", |attempts| attempts[0].result.as_mut().unwrap().pass = 2),
        ("zero work", |attempts| attempts[0].result.as_mut().unwrap().iterations = 0),
        ("compute failure", |attempts| attempts[0].result.as_mut().unwrap().status = CoreBenchStatus::FailedCompute),
        ("corrected MCE", |attempts| attempts[0].result.as_mut().unwrap().mce_delta_corrected = 1),
        ("uncorrected MCE", |attempts| attempts[0].result.as_mut().unwrap().mce_delta_uncorrected = 1),
        ("kernel MCE", |attempts| attempts[0].result.as_mut().unwrap().new_mce_lines.push("fixture MCE".into())),
        ("conflicting verification", |attempts| {
            let mut other = attempts[0].clone();
            other.co -= 2;
            attempts.insert(0, other);
        }),
    ];
    let session = fixture.0.path().join("persistent/session.json");
    for valid in [pending, finished] {
        let first_verify = valid.attempts.len() - valid.cores.len();
        for (label, corrupt) in corruptions {
            let mut invalid = valid.clone();
            let mut verification = invalid.attempts.split_off(first_verify);
            corrupt(&mut verification);
            invalid.attempts.append(&mut verification);
            if let AutotuneCursor::Finished { report } = &mut invalid.cursor {
                report.attempts.clone_from(&invalid.attempts);
            }
            fs::write(&session, serde_json::to_vec(&invalid).unwrap()).unwrap();
            let error = fixture.store().load().expect_err(label);
            assert!(error.to_string().contains("final Verify"), "{label}: {error}");
        }
    }
}
