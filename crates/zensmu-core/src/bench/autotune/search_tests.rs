use super::*;
use crate::bench::{BenchProgress, BenchReport, BenchWorkload, CoreBenchResult, CoreBenchStatus};
use crate::types::{Codename, CoreInfo};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const FIRST: u32 = 2;
const SECOND: u32 = 7;
const TARGETS: [(u32, u32); 2] = [(FIRST, 19), (SECOND, 3)];
const ORIGINAL: [i32; 2] = [2, -6];
const CONFIG: AutotuneConfig = AutotuneConfig {
    floor: -13,
    probe_secs: 3,
    verify_secs: 8,
};

fn offsets([first, second]: [i32; 2]) -> BTreeMap<u32, i32> {
    BTreeMap::from([(FIRST, first), (SECOND, second)])
}

fn checkpoint(original_co: BTreeMap<u32, i32>) -> AutotuneCheckpoint {
    AutotuneCheckpoint {
        schema: AUTOTUNE_CHECKPOINT_SCHEMA,
        session_id: "fixture-session".into(),
        revision: 1,
        boot_id: "fixture-boot".into(),
        driver_path: "/fixture-driver".into(),
        config: CONFIG,
        identity: AutotuneIdentity {
            codename: Codename::GraniteRidge,
            cpuid: None,
            smu_version: "fixture-version".into(),
            topology: TARGETS.iter().map(|&(index, cpu)| CoreInfo {
                index,
                ccd: 0,
                ccx: 0,
                core_in_ccd: index,
                linux_cpus: vec![cpu],
            }).collect(),
            targets: TARGETS.to_vec(),
        },
        restore_source: AutotuneRestoreSource::Original,
        restore_co: original_co.clone(),
        cores: original_co.iter().map(|(&index, &original)| AutotuneCoreResult {
            index,
            original,
            deepest_passed: None,
            floor_reached: false,
        }).collect(),
        original_co,
        attempts: Vec::new(),
        interruptions: Vec::new(),
        cursor: AutotuneCursor::Neutral,
    }
}

#[derive(Clone, Copy)]
enum BenchAt {
    Neutral,
    Probe,
    Verify,
}

#[derive(Clone, Copy)]
enum BenchFault {
    Empty,
    MissingCore,
    DuplicateCore,
    WrongCore,
    WrongCpu,
    WrongPass,
    IncompletePass,
    ZeroWork,
    ZeroWorkWithMismatch,
    Compute,
    CorrectedMce,
    Pin,
    Worker,
    Cancelled,
    StopAfterPassing,
}

#[derive(Clone, Copy)]
enum ReadAt {
    BeforeFirstWrite,
    AfterWrite,
    AfterProbe,
    AfterRestore,
}

#[derive(Clone, Copy)]
enum ReadFault {
    Unavailable,
    ChangedOtherCore,
}

#[derive(Debug)]
enum Event {
    Read,
    Write(Vec<(u32, i32)>),
    Bench(BenchConfig, [i32; 2]),
    Restore,
}

struct Scenario {
    current: BTreeMap<u32, i32>,
    limits: [i32; 2],
    trace: Vec<Event>,
    trace_position: Rc<Cell<usize>>,
    restore_to: [i32; 2],
    bench_fault: Option<(BenchAt, BenchFault)>,
    read_fault: Option<(ReadAt, ReadFault)>,
    partial_write: bool,
    restore_error: bool,
}

impl Default for Scenario {
    fn default() -> Self {
        Self {
            current: offsets(ORIGINAL),
            limits: [-11, -20],
            trace: Vec::new(),
            trace_position: Rc::default(),
            restore_to: ORIGINAL,
            bench_fault: None,
            read_fault: None,
            partial_write: false,
            restore_error: false,
        }
    }
}

impl Scenario {
    fn run(&mut self) -> AutotuneReport {
        self.run_with_progress(|_| {})
    }

    fn run_with_progress(&mut self, on_progress: impl FnMut(&AutotuneProgress)) -> AutotuneReport {
        let mut journal = checkpoint(offsets(ORIGINAL));
        self.run_from(
            offsets(ORIGINAL),
            &mut journal,
            false,
            false,
            |_, _| Ok(()),
            on_progress,
        )
    }

    fn run_from(
        &mut self,
        expected: BTreeMap<u32, i32>,
        checkpoint: &mut AutotuneCheckpoint,
        restore_before_search: bool,
        stopped: bool,
        mut persist: impl FnMut(usize, &AutotuneCheckpoint) -> Result<()>,
        on_progress: impl FnMut(&AutotuneProgress),
    ) -> AutotuneReport {
        let trace_position = self.trace_position.clone();
        run_search(
            self,
            &TARGETS,
            expected,
            restore_before_search,
            checkpoint,
            &Arc::new(AtomicBool::new(stopped)),
            |journal| {
                journal.validate().expect("engine proposed an invalid durable revision");
                persist(trace_position.get(), journal)
            },
            on_progress,
        )
    }

    fn record_event(&mut self, event: Event) {
        self.trace.push(event);
        self.trace_position.set(self.trace.len());
    }

    fn workloads(&self) -> impl Iterator<Item = (&BenchConfig, [i32; 2])> {
        self.trace.iter().filter_map(|event| match event {
            Event::Bench(config, vector) => Some((config, *vector)),
            _ => None,
        })
    }

    fn writes(&self) -> impl Iterator<Item = &[(u32, i32)]> {
        self.trace.iter().filter_map(|event| match event {
            Event::Write(updates) => Some(updates.as_slice()),
            _ => None,
        })
    }

    fn assert_restoration_readback(&self) {
        assert_eq!(self.trace.iter().filter(|e| matches!(e, Event::Restore)).count(), 1);
        assert!(matches!(self.trace.as_slice(), [.., Event::Restore, Event::Read]));
    }

    fn assert_restored(&self, report: &AutotuneReport) {
        assert!(matches!(report.restoration, AutotuneRestoration::Verified));
        assert!(report.restore_error.is_none());
        assert_eq!(self.current, offsets(ORIGINAL));
        self.assert_restoration_readback();
    }
}

impl AutotuneIo for Scenario {
    fn read(&mut self) -> Result<BTreeMap<u32, i32>> {
        let fault = self.read_fault.take_if(|(at, _)| match (at, self.trace.last()) {
            (ReadAt::BeforeFirstWrite, None)
            | (ReadAt::AfterWrite, Some(Event::Write(_)))
            | (ReadAt::AfterRestore, Some(Event::Restore)) => true,
            (ReadAt::AfterProbe, Some(Event::Bench(config, _))) => config.cores == [FIRST],
            _ => false,
        });
        self.record_event(Event::Read);
        match fault {
            Some((_, ReadFault::Unavailable)) => {
                return Err(Error::InvalidInput("fixture getter lost".into()));
            }
            Some((_, ReadFault::ChangedOtherCore)) => {
                *self.current.get_mut(&SECOND).unwrap() = -3;
            }
            None => {}
        }
        Ok(self.current.clone())
    }

    fn write(&mut self, updates: &[(u32, i32)]) -> Result<()> {
        self.record_event(Event::Write(updates.to_vec()));
        for &(index, co) in updates {
            *self.current.get_mut(&index).expect("unexpected CO core index") = co;
            if self.partial_write {
                assert_ne!(self.current, offsets(ORIGINAL));
                assert_ne!(self.current, offsets([0, 0]));
                return Err(Error::InvalidInput("fixture partial write".into()));
            }
        }
        Ok(())
    }

    fn bench(
        &mut self,
        config: &BenchConfig,
        stop_flag: &Arc<AtomicBool>,
        on_progress: &mut dyn FnMut(&BenchProgress),
    ) -> Result<(BenchReport, Option<BenchWorkerFailure>)> {
        let vector = [self.current[&FIRST], self.current[&SECOND]];
        self.record_event(Event::Bench(config.clone(), vector));
        let fault = self
            .bench_fault
            .take_if(|(at, _)| match at {
                BenchAt::Neutral => {
                    config.duration_per_core_secs == CONFIG.probe_secs
                        && config.cores == [FIRST, SECOND]
                }
                BenchAt::Probe => config.cores == [FIRST],
                BenchAt::Verify => config.duration_per_core_secs == CONFIG.verify_secs,
            })
            .map(|(_, fault)| fault);

        if matches!(fault, Some(BenchFault::Pin)) {
            return Err(Error::Io {
                path: "fixture affinity failure".into(),
                source: std::io::ErrorKind::PermissionDenied.into(),
            });
        }

        let mut results = Vec::new();
        let mut failed_cores = Vec::new();
        let mut cancelled = false;
        let mut worker_failure = None;
        for (pos, (index, cpu)) in TARGETS.into_iter().enumerate() {
            if !config.cores.contains(&index) {
                continue;
            }
            let failure_target = index == SECOND || config.cores == [FIRST];
            if failure_target && matches!(fault, Some(BenchFault::Worker)) {
                worker_failure = Some(BenchWorkerFailure {
                    core_index: index,
                    logical_cpu: cpu,
                    error: Error::InvalidInput("fixture worker aborted".into()),
                });
                break;
            }
            on_progress(&BenchProgress {
                pass: 1,
                total_passes: 1,
                core_index: index,
                core_pos: results.len(),
                total_cores: config.cores.len(),
                elapsed_secs: 0.0,
                target_secs: config.duration_per_core_secs,
                latest_freq_mhz: None,
                latest_temp_c: None,
            });
            let failure = match fault {
                Some(BenchFault::CorrectedMce) => {
                    Some((CoreBenchStatus::FailedMce, "fixture corrected MCE"))
                }
                Some(BenchFault::Compute) if failure_target => {
                    Some((CoreBenchStatus::FailedCompute, "fixture compute mismatch"))
                }
                Some(BenchFault::ZeroWorkWithMismatch) => {
                    Some((CoreBenchStatus::FailedCompute, "fixture compute mismatch"))
                }
                _ if vector[pos] < self.limits[pos] => {
                    Some((CoreBenchStatus::FailedCompute, "fixture compute mismatch"))
                }
                _ => None,
            };
            let (status, error) = if let Some((status, error)) = failure {
                failed_cores.push(index);
                (status, Some(error.into()))
            } else if matches!(fault, Some(BenchFault::Cancelled)) {
                stop_flag.store(true, Ordering::Relaxed);
                cancelled = true;
                (CoreBenchStatus::Cancelled, None)
            } else {
                (CoreBenchStatus::Passed, None)
            };
            results.push(CoreBenchResult {
                pass: 1,
                core_index: index,
                logical_cpu: cpu,
                status,
                duration_secs: config.duration_per_core_secs as f64,
                iterations: if matches!(
                    fault,
                    Some(BenchFault::ZeroWork | BenchFault::ZeroWorkWithMismatch)
                ) {
                    0
                } else {
                    12
                },
                peak_freq_mhz: None,
                peak_temp_c: None,
                peak_power_w: None,
                min_voltage_v: None,
                max_voltage_v: None,
                mce_delta_corrected: u64::from(status == CoreBenchStatus::FailedMce),
                mce_delta_uncorrected: 0,
                new_mce_lines: Vec::new(),
                error,
            });
            if cancelled || (!failed_cores.is_empty() && config.stop_on_error) {
                break;
            }
        }

        let passed = !cancelled && failed_cores.is_empty() && worker_failure.is_none();
        let mut passes_completed = u32::from(passed);
        match fault {
            Some(BenchFault::Empty) => results.clear(),
            Some(BenchFault::MissingCore) => {
                results.pop();
            }
            Some(BenchFault::DuplicateCore) => results[1] = results[0].clone(),
            Some(BenchFault::WrongCore) => results[0].core_index = 29,
            Some(BenchFault::WrongCpu) => results[0].logical_cpu = TARGETS[1].1,
            Some(BenchFault::WrongPass) => results[0].pass = 2,
            Some(BenchFault::IncompletePass) => passes_completed = 0,
            Some(BenchFault::StopAfterPassing) => stop_flag.store(true, Ordering::Relaxed),
            _ => {}
        }
        Ok((
            BenchReport {
                codename: "fixture".into(),
                workload: config.workload,
                passes_completed,
                total_duration_secs: config.duration_per_core_secs as f64,
                passed,
                cancelled,
                failed_cores,
                dmesg_readable: config.duration_per_core_secs == CONFIG.verify_secs,
                results,
            },
            worker_failure,
        ))
    }

    fn restore(&mut self) -> Result<()> {
        self.record_event(Event::Restore);
        if self.restore_error {
            return Err(Error::InvalidInput("fixture rollback failed".into()));
        }
        self.current = offsets(self.restore_to);
        Ok(())
    }
}

fn assert_failed_without_recommendation(report: &AutotuneReport) {
    assert!(matches!(report.outcome, AutotuneOutcome::Failed));
    assert!(report.recommendation.is_none());
    assert!(report.error.is_some());
}

#[test]
fn autotune_searches_isolated_cores_and_verifies_the_backed_off_vector() {
    use AutotunePhase::{Neutral, Search, Verify};
    use AutotuneProgress::{OffsetsVerified, ProbeFinished, Setting, Started, Testing};

    let mut io = Scenario::default();
    let mut progress = Vec::new();
    let mut journal = checkpoint(offsets(ORIGINAL));
    let mut commits = Vec::new();
    let report = io.run_from(
        offsets(ORIGINAL),
        &mut journal,
        false,
        false,
        |position, checkpoint| {
            commits.push((position, checkpoint.clone()));
            Ok(())
        },
        |event| progress.push(event.clone()),
    );
    assert!(matches!(report.outcome, AutotuneOutcome::Completed));
    assert!(report.error.is_none());
    io.assert_restored(&report);
    assert_eq!(report.recommendation, Some(offsets([-9, -11])));
    let findings: Vec<_> = report
        .cores
        .iter()
        .map(|core| (core.index, core.original, core.deepest_passed, core.floor_reached))
        .collect();
    assert_eq!(
        findings,
        [(FIRST, 2, Some(-11), false), (SECOND, -6, Some(-13), true)]
    );

    let workloads: Vec<_> = io.workloads().collect();
    let (neutral, middle) = workloads.split_first().unwrap();
    let (verify, probes) = middle.split_last().unwrap();
    assert_eq!(neutral.0.cores, [FIRST, SECOND]);
    assert_eq!(neutral.1, [0, 0]);
    assert_eq!(verify.0.cores, [FIRST, SECOND]);
    assert_eq!(verify.1, [-9, -11]);
    assert_eq!(neutral.0.duration_per_core_secs, CONFIG.probe_secs);
    assert_eq!(verify.0.duration_per_core_secs, CONFIG.verify_secs);
    assert!(workloads.iter().all(|(config, _)| {
        config.workload == BenchWorkload::Mixed && config.passes == 1 && config.stop_on_error
    }));

    let mut probed = Vec::new();
    for &(config, vector) in probes {
        assert_eq!(config.duration_per_core_secs, CONFIG.probe_secs);
        let (index, co) = match config.cores.as_slice() {
            [FIRST] => {
                assert_eq!(vector[1], 0);
                (FIRST, vector[0])
            }
            [SECOND] => {
                assert_eq!(vector[0], 0);
                (SECOND, vector[1])
            }
            other => panic!("expected one physical core per probe, got {other:?}"),
        };
        probed.push((index, co));
    }
    assert_eq!(
        probed,
        [
            (FIRST, -5), (FIRST, -10), (FIRST, -13), (FIRST, -11), (FIRST, -12),
            (SECOND, -5), (SECOND, -10), (SECOND, -13),
        ]
    );
    for &(index, co) in &probed {
        let write = io.trace.iter().position(|event| {
            matches!(event, Event::Write(updates) if updates.as_slice() == [(index, co)])
        }).unwrap();
        let bench = io.trace.iter().position(|event| {
            matches!(event, Event::Bench(config, vector)
                if config.cores == [index] && vector[(index == SECOND) as usize] == co)
        }).unwrap();
        let (armed_at, armed) = commits.iter().find(|(_, checkpoint)| {
            matches!(checkpoint.cursor, AutotuneCursor::ProbeArmed { core_index, candidate, .. }
                if core_index == index && candidate == co)
        }).unwrap();
        assert!(*armed_at <= write);
        assert!(armed.attempts.iter().all(|attempt|
            attempt.phase != Search || attempt.core_index != index || attempt.co != co));
        let (_, ready) = commits.iter().find(|(position, checkpoint)| {
            *position == bench + 2 && matches!(checkpoint.cursor, AutotuneCursor::SearchReady { core_index, .. } if core_index == index)
        }).unwrap();
        assert!(ready.attempts.last().is_some_and(|attempt|
            (attempt.core_index, attempt.co) == (index, co) && attempt.result.is_some()));
    }
    let verify_write = io.trace.iter().position(|event|
        matches!(event, Event::Write(updates) if updates.as_slice() == [(FIRST, -9), (SECOND, -11)])
    ).unwrap();
    assert!(commits.iter().any(|(position, checkpoint)| {
        *position <= verify_write &&
            matches!(&checkpoint.cursor, AutotuneCursor::VerifyArmed { vector } if vector == &offsets([-9, -11]))
    }));
    let verify_bench = io.trace.iter().position(|event|
        matches!(event, Event::Bench(config, _) if config.duration_per_core_secs == CONFIG.verify_secs)
    ).unwrap();
    let restore = io.trace.iter().position(|event| matches!(event, Event::Restore)).unwrap();
    assert!(commits.iter().any(|(position, checkpoint)| {
        *position == verify_bench + 2 && *position <= restore &&
            matches!(&checkpoint.cursor, AutotuneCursor::RestorePending {
                outcome: AutotuneOutcome::Completed, candidate_vector: Some(vector), ..
            } if vector == &offsets([-9, -11]))
    }));
    let (finished_at, finished) = commits.last().unwrap();
    assert_eq!(*finished_at, restore + 2);
    assert!(matches!(&finished.cursor, AutotuneCursor::Finished { report: saved } if saved == &report));
    let first_failed = io.trace.iter().position(|event| {
        matches!(event, Event::Bench(config, [-13, 0]) if config.cores == [FIRST])
    }).unwrap();
    let rewind = io.trace[first_failed + 1..].iter().find_map(|event| match event {
        Event::Write(updates) => Some(updates.as_slice()),
        _ => None,
    });
    assert_eq!(rewind, Some([(FIRST, -10)].as_slice()));
    assert!(commits.iter().any(|(position, checkpoint)| {
        *position == first_failed + 2 &&
            matches!(checkpoint.cursor, AutotuneCursor::SearchReady {
                core_index: FIRST, last_pass: -10, first_fail: Some(-13),
            })
    }));
    for (pos, event) in io.trace.iter().enumerate() {
        if matches!(event, Event::Write(_)) {
            assert!(matches!(io.trace.get(pos.wrapping_sub(1)), Some(Event::Read)));
        }
        if matches!(event, Event::Write(_) | Event::Bench(..)) {
            assert!(matches!(io.trace.get(pos + 1), Some(Event::Read)));
        }
    }
    assert_eq!(
        &progress[..5],
        &[
            Started { offsets: offsets(ORIGINAL) },
            Setting { phase: Neutral, updates: vec![(FIRST, 0), (SECOND, 0)] },
            OffsetsVerified { offsets: offsets([0, 0]) },
            Testing { phase: Neutral, core_index: FIRST, logical_cpu: TARGETS[0].1, co: 0 },
            Testing { phase: Neutral, core_index: SECOND, logical_cpu: TARGETS[1].1, co: 0 },
        ]
    );
    let rejected_probe = [
        Setting { phase: Search, updates: vec![(FIRST, -13)] },
        OffsetsVerified { offsets: offsets([-13, 0]) },
        Testing { phase: Search, core_index: FIRST, logical_cpu: TARGETS[0].1, co: -13 },
        ProbeFinished { core_index: FIRST, co: -13, passed: false },
        Setting { phase: Search, updates: vec![(FIRST, -10)] },
        OffsetsVerified { offsets: offsets([-10, 0]) },
    ];
    assert!(progress.windows(rejected_probe.len()).any(|events| events == rejected_probe));
    let passed_probe = [
        Testing { phase: Search, core_index: FIRST, logical_cpu: TARGETS[0].1, co: -11 },
        ProbeFinished { core_index: FIRST, co: -11, passed: true },
    ];
    assert!(progress.windows(passed_probe.len()).any(|events| events == passed_probe));
    assert!(progress.ends_with(&[
        Testing { phase: Verify, core_index: SECOND, logical_cpu: TARGETS[1].1, co: -11 },
        AutotuneProgress::Restoring,
        AutotuneProgress::Restored { verified: true },
    ]));
    let verification = report
        .attempts
        .iter()
        .filter(|attempt| matches!(attempt.phase, AutotunePhase::Verify))
        .map(|attempt| {
            (
                attempt.core_index,
                attempt.logical_cpu,
                attempt.co,
                attempt.dmesg_readable,
                attempt.result.as_ref().map(|result| result.status),
            )
        });
    assert!(verification.eq([
        (FIRST, TARGETS[0].1, -9, Some(true), Some(CoreBenchStatus::Passed)),
        (SECOND, TARGETS[1].1, -11, Some(true), Some(CoreBenchStatus::Passed)),
    ]));
    assert!(report.attempts.iter().any(|attempt| {
        matches!(attempt.phase, AutotunePhase::Search)
            && attempt.core_index == FIRST
            && attempt.co == -12
            && attempt.dmesg_readable == Some(false)
            && attempt.result.as_ref().is_some_and(|result| result.status == CoreBenchStatus::FailedCompute)
    }));
}

#[test]
fn autotune_recommends_zero_when_even_minus_one_fails() {
    let mut io = Scenario { limits: [0, -20], ..Scenario::default() };
    let report = io.run();
    io.assert_restored(&report);
    assert_eq!(report.cores[0].deepest_passed, Some(0));
    assert!(!report.cores[0].floor_reached);
    assert_eq!(report.recommendation, Some(offsets([0, -11])));
    assert!(report.attempts.iter().any(|attempt| matches!(attempt.phase, AutotunePhase::Search)
        && attempt.core_index == FIRST && attempt.co == -1
        && attempt.result.as_ref().is_some_and(|result| result.status == CoreBenchStatus::FailedCompute)));
}

#[test]
fn autotune_stops_before_search_on_neutral_failure_or_unproven_work() {
    for fault in [BenchFault::Compute, BenchFault::Empty, BenchFault::MissingCore, BenchFault::DuplicateCore,
        BenchFault::WrongCore, BenchFault::WrongCpu, BenchFault::WrongPass, BenchFault::IncompletePass, BenchFault::ZeroWork] {
        let mut io = Scenario { bench_fault: Some((BenchAt::Neutral, fault)), ..Scenario::default() };
        let report = io.run();
        assert_failed_without_recommendation(&report);
        io.assert_restored(&report);
        assert_eq!(io.workloads().count(), 1);
        assert_eq!(io.writes().count(), 1);
        assert!(report.attempts.iter().all(|attempt| matches!(attempt.phase, AutotunePhase::Neutral)));
    }
}

#[test]
fn autotune_rejects_zero_work_and_wrong_target_during_search() {
    for fault in [BenchFault::ZeroWork, BenchFault::WrongCpu] {
        let mut io = Scenario { bench_fault: Some((BenchAt::Probe, fault)), ..Scenario::default() };
        let report = io.run();
        assert_failed_without_recommendation(&report);
        io.assert_restored(&report);
        assert_eq!(io.workloads().count(), 2);
        assert_eq!(io.writes().count(), 2);
        assert_ne!(report.cores[0].deepest_passed, Some(-5));
    }
}

#[test]
fn autotune_first_batch_compute_failure_narrows_search() {
    let mut io = Scenario {
        bench_fault: Some((BenchAt::Probe, BenchFault::ZeroWorkWithMismatch)),
        ..Scenario::default()
    };
    let report = io.run();
    io.assert_restored(&report);
    let probes: Vec<_> = report.attempts.iter()
        .filter(|attempt| attempt.phase == AutotunePhase::Search && attempt.core_index == FIRST)
        .map(|attempt| {
            let result = attempt.result.as_ref().unwrap();
            (attempt.co, result.status, result.iterations)
        })
        .collect();
    let [rejected, passing @ ..] = probes.as_slice() else { panic!("missing probes") };
    assert_eq!(*rejected, (-5, CoreBenchStatus::FailedCompute, 0));
    assert!(passing.iter().map(|probe| probe.0).eq([-2, -3, -4]));
    assert!(passing.iter().all(|&(_, status, iterations)| status == CoreBenchStatus::Passed && iterations > 0));
    assert_eq!(report.cores[0].deepest_passed, Some(-4));
    assert_eq!(report.outcome, AutotuneOutcome::Completed);
    assert_eq!(report.recommendation, Some(offsets([-2, -11])));
}

#[test]
fn autotune_first_batch_compute_failure_aborts_neutral_and_verify() {
    for (phase, at) in [("neutral", BenchAt::Neutral), ("verify", BenchAt::Verify)] {
        let mut io = Scenario {
            bench_fault: Some((at, BenchFault::ZeroWorkWithMismatch)),
            ..Scenario::default()
        };
        let report = io.run();
        io.assert_restored(&report);
        assert_failed_without_recommendation(&report);
        assert!(report.error.unwrap().starts_with(&format!("{phase}: compute failure")));
    }
}

#[test]
fn autotune_corrected_mce_aborts_without_trying_another_offset() {
    let mut io = Scenario { bench_fault: Some((BenchAt::Probe, BenchFault::CorrectedMce)), ..Scenario::default() };
    let report = io.run();
    assert_failed_without_recommendation(&report);
    io.assert_restored(&report);
    assert_eq!(io.workloads().count(), 2);
    assert_eq!(io.writes().count(), 2);
    let attempt = report.attempts.iter().find(|attempt| matches!(attempt.phase, AutotunePhase::Search)).unwrap();
    assert_eq!((attempt.core_index, attempt.logical_cpu, attempt.co), (FIRST, TARGETS[0].1, -5));
    assert_eq!(attempt.dmesg_readable, Some(false));
    let result = attempt.result.as_ref().unwrap();
    assert_eq!(result.status, CoreBenchStatus::FailedMce);
    assert_eq!(result.mce_delta_corrected, 1);
    assert_eq!(result.mce_delta_uncorrected, 0);
    assert!(result.new_mce_lines.is_empty());
}

#[test]
fn autotune_bench_infrastructure_failures_are_not_compute_boundaries() {
    let mut io = Scenario {
        bench_fault: Some((BenchAt::Probe, BenchFault::Pin)),
        ..Scenario::default()
    };
    let report = io.run();
    assert_failed_without_recommendation(&report);
    io.assert_restored(&report);
    assert!(report.error.as_deref().unwrap().contains("fixture affinity failure"));
    assert_eq!(io.workloads().count(), 2);
    assert_eq!(io.writes().count(), 2);
    assert!(report.attempts.iter().any(|attempt| {
        matches!(attempt.phase, AutotunePhase::Search)
            && (attempt.core_index, attempt.logical_cpu, attempt.co) == (FIRST, TARGETS[0].1, -5)
            && attempt.result.is_none()
            && attempt.dmesg_readable.is_none()
    }));
}

#[test]
fn autotune_worker_abort_retains_completed_verification_records() {
    let mut io = Scenario {
        bench_fault: Some((BenchAt::Verify, BenchFault::Worker)),
        ..Scenario::default()
    };
    let report = io.run();
    assert_failed_without_recommendation(&report);
    io.assert_restored(&report);
    assert!(report.error.as_deref().unwrap().contains("fixture worker aborted"));
    assert_eq!(io.workloads().last().unwrap().1, [-9, -11]);
    let verification: Vec<_> = report
        .attempts
        .iter()
        .filter(|attempt| matches!(attempt.phase, AutotunePhase::Verify))
        .map(|attempt| (
            attempt.core_index,
            attempt.logical_cpu,
            attempt.co,
            attempt.result.as_ref().map(|result| result.status),
        ))
        .collect();
    assert_eq!(
        verification,
        [
            (FIRST, TARGETS[0].1, -9, Some(CoreBenchStatus::Passed)),
            (SECOND, TARGETS[1].1, -11, None),
        ]
    );
}

#[test]
fn autotune_does_not_announce_an_empty_update() {
    let original = offsets([0, 0]);
    let mut io = Scenario {
        current: original.clone(),
        bench_fault: Some((BenchAt::Neutral, BenchFault::CorrectedMce)),
        ..Scenario::default()
    };
    let mut progress = Vec::new();
    let report = io.run_from(
        original.clone(),
        &mut checkpoint(original),
        false,
        false,
        |_, _| Ok(()),
        |event| progress.push(event.clone()),
    );
    assert_failed_without_recommendation(&report);
    assert_eq!(report.restoration, AutotuneRestoration::NotNeeded);
    assert_eq!(io.writes().count(), 0);
    assert_eq!(
        progress,
        [
            AutotuneProgress::Started { offsets: offsets([0, 0]) },
            AutotuneProgress::Testing {
                phase: AutotunePhase::Neutral,
                core_index: FIRST,
                logical_cpu: TARGETS[0].1,
                co: 0,
            },
        ]
    );
}

#[test]
fn autotune_detects_interference_before_mutating() {
    let mut io = Scenario {
        read_fault: Some((ReadAt::BeforeFirstWrite, ReadFault::ChangedOtherCore)),
        ..Scenario::default()
    };
    let report = io.run();
    assert_failed_without_recommendation(&report);
    assert!(matches!(report.restoration, AutotuneRestoration::NotNeeded));
    assert_eq!(io.current, offsets([2, -3]));
    assert!(matches!(io.trace.as_slice(), [Event::Read]));
}

#[test]
fn autotune_lost_post_write_readback_restores_without_starting_workload() {
    let mut io = Scenario { read_fault: Some((ReadAt::AfterWrite, ReadFault::Unavailable)), ..Scenario::default() };
    let mut progress = Vec::new();
    let report = io.run_with_progress(|event| progress.push(event.clone()));
    assert_failed_without_recommendation(&report);
    io.assert_restored(&report);
    assert!(report.error.as_deref().unwrap().contains("fixture getter lost"));
    assert_eq!(io.workloads().count(), 0);
    assert_eq!(io.writes().count(), 1);
    assert!(report.attempts.iter().any(|attempt| matches!(attempt.phase, AutotunePhase::Neutral)
        && attempt.core_index == FIRST && attempt.co == 0 && attempt.result.is_none()));
    assert_eq!(
        progress,
        [
            AutotuneProgress::Started { offsets: offsets(ORIGINAL) },
            AutotuneProgress::Setting {
                phase: AutotunePhase::Neutral,
                updates: vec![(FIRST, 0), (SECOND, 0)],
            },
            AutotuneProgress::Restoring,
            AutotuneProgress::Restored { verified: true },
        ]
    );
}

#[test]
fn autotune_does_not_accept_a_probe_if_full_vector_readback_is_lost_or_changes() {
    for fault in [ReadFault::Unavailable, ReadFault::ChangedOtherCore] {
        let mut io = Scenario { read_fault: Some((ReadAt::AfterProbe, fault)), ..Scenario::default() };
        let mut progress = Vec::new();
        let report = io.run_with_progress(|event| progress.push(event.clone()));
        assert_failed_without_recommendation(&report);
        io.assert_restored(&report);
        assert_eq!(io.workloads().count(), 2);
        assert_eq!(io.writes().count(), 2);
        assert_ne!(report.cores[0].deepest_passed, Some(-5));
        assert!(report.attempts.iter().any(|attempt| matches!(attempt.phase, AutotunePhase::Search)
            && attempt.core_index == FIRST && attempt.co == -5 && attempt.dmesg_readable == Some(false)
            && attempt.result.as_ref().is_some_and(|result| result.status == CoreBenchStatus::Passed)));
        assert!(progress.ends_with(&[
            AutotuneProgress::Testing {
                phase: AutotunePhase::Search,
                core_index: FIRST,
                logical_cpu: TARGETS[0].1,
                co: -5,
            },
            AutotuneProgress::Restoring,
            AutotuneProgress::Restored { verified: true },
        ]));
    }
}

#[test]
fn autotune_restores_even_when_its_first_write_partially_fails() {
    let mut io = Scenario { partial_write: true, ..Scenario::default() };
    let report = io.run();
    assert_failed_without_recommendation(&report);
    io.assert_restored(&report);
    assert!(report.error.as_deref().unwrap().contains("fixture partial write"));
    assert_eq!(io.workloads().count(), 0);
    assert_eq!(io.writes().count(), 1);
    assert!(report.attempts.iter().any(|attempt| matches!(attempt.phase, AutotunePhase::Neutral)
        && attempt.core_index == FIRST && attempt.co == 0 && attempt.result.is_none()));
}

#[test]
fn autotune_early_cancellation_does_not_write_or_restore() {
    let mut io = Scenario::default();
    let original = offsets(ORIGINAL);
    let report = io.run_from(
        original.clone(), &mut checkpoint(original), false, true, |_, _| Ok(()), |_| {},
    );
    assert!(matches!(report.outcome, AutotuneOutcome::Cancelled));
    assert!(matches!(report.restoration, AutotuneRestoration::NotNeeded));
    assert!(report.recommendation.is_none());
    assert_eq!(io.current, offsets(ORIGINAL));
    assert!(io.trace.iter().all(|event| matches!(event, Event::Read)));
}

#[test]
fn autotune_cancellation_during_workload_restores_and_stops_search() {
    for (at, fault, workload_count) in [
        (BenchAt::Probe, BenchFault::Cancelled, 2),
        (BenchAt::Verify, BenchFault::StopAfterPassing, 10),
    ] {
        let mut io = Scenario { bench_fault: Some((at, fault)), ..Scenario::default() };
        let mut progress = Vec::new();
        let report = io.run_with_progress(|event| progress.push(event.clone()));
        assert!(matches!(report.outcome, AutotuneOutcome::Cancelled));
        assert!(report.recommendation.is_none());
        io.assert_restored(&report);
        assert_eq!(io.workloads().count(), workload_count);
        assert!(progress.ends_with(&[
            AutotuneProgress::Restoring,
            AutotuneProgress::Restored { verified: true },
        ]));
    }
}

#[test]
fn autotune_failing_final_vector_is_never_recommended() {
    let mut io = Scenario { bench_fault: Some((BenchAt::Verify, BenchFault::Compute)), ..Scenario::default() };
    let report = io.run();
    assert_failed_without_recommendation(&report);
    io.assert_restored(&report);
    let (config, vector) = io.workloads().last().unwrap();
    assert_eq!(config.duration_per_core_secs, CONFIG.verify_secs);
    assert_eq!(vector, [-9, -11]);
    let verification: Vec<_> = report.attempts.iter().filter(|attempt| matches!(attempt.phase, AutotunePhase::Verify))
        .map(|attempt| (attempt.core_index, attempt.result.as_ref().map(|result| result.status))).collect();
    assert_eq!(verification, [(FIRST, Some(CoreBenchStatus::Passed)), (SECOND, Some(CoreBenchStatus::FailedCompute))]);
}

#[test]
fn autotune_requires_complete_nonzero_work_from_final_verification() {
    for fault in [BenchFault::MissingCore, BenchFault::ZeroWork] {
        let mut io = Scenario {
            bench_fault: Some((BenchAt::Verify, fault)),
            ..Scenario::default()
        };
        let report = io.run();
        assert_failed_without_recommendation(&report);
        io.assert_restored(&report);
        let (config, vector) = io.workloads().last().unwrap();
        assert_eq!(config.duration_per_core_secs, CONFIG.verify_secs);
        assert_eq!(vector, [-9, -11]);
    }
}

#[test]
fn autotune_rollback_error_does_not_overwrite_the_search_error() {
    let mut io = Scenario { bench_fault: Some((BenchAt::Probe, BenchFault::Pin)), restore_error: true, ..Scenario::default() };
    let report = io.run();
    assert_failed_without_recommendation(&report);
    assert!(matches!(report.restoration, AutotuneRestoration::Failed));
    assert!(report.error.as_deref().unwrap().contains("fixture affinity failure"));
    assert!(report.restore_error.as_deref().unwrap().contains("fixture rollback failed"));
    assert_eq!(io.current, offsets([-5, 0]));
    io.assert_restoration_readback();
}

#[test]
fn autotune_successful_rollback_call_is_not_enough_without_original_vector_readback() {
    for fault in [ReadFault::Unavailable, ReadFault::ChangedOtherCore] {
        let mut io = Scenario { read_fault: Some((ReadAt::AfterRestore, fault)), ..Scenario::default() };
        let mut progress = Vec::new();
        let report = io.run_with_progress(|event| progress.push(event.clone()));
        assert!(matches!(report.outcome, AutotuneOutcome::Failed));
        assert!(matches!(report.restoration, AutotuneRestoration::Failed));
        assert!(report.recommendation.is_none());
        assert!(report.restore_error.is_some());
        assert_eq!(io.workloads().last().unwrap().1, [-9, -11]);
        io.assert_restoration_readback();
        assert!(progress.ends_with(&[
            AutotuneProgress::Restoring,
            AutotuneProgress::Restored { verified: false },
        ]));
    }
}

#[test]
fn autotune_rolls_back_once_without_reporting_progress_during_unwind() {
    use std::panic::{catch_unwind, AssertUnwindSafe};

    for trigger in [
        AutotuneProgress::Testing {
            phase: AutotunePhase::Search,
            core_index: FIRST,
            logical_cpu: TARGETS[0].1,
            co: -5,
        },
        AutotuneProgress::Restoring,
        AutotuneProgress::Restored { verified: true },
    ] {
        let mut io = Scenario::default();
        let mut called_during_unwind = false;
        let result = catch_unwind(AssertUnwindSafe(|| {
            io.run_with_progress(|event| {
                if thread::panicking() {
                    called_during_unwind = true;
                } else if *event == trigger {
                    panic!("fixture progress callback panic");
                }
            })
        }));
        assert!(result.is_err(), "missing progress event: {trigger:?}");
        assert!(!called_during_unwind);
        assert_eq!(io.current, offsets(ORIGINAL));
        io.assert_restoration_readback();
    }
}

#[test]
fn autotune_stops_at_failed_intent_or_result_commit_and_restores() {
    use AutotuneCursor::{ProbeArmed, SearchReady};

    for (workloads, last_pass) in [(1, 0), (2, 0), (2, -5)] {
        let mut io = Scenario::default();
        let mut journal = checkpoint(offsets(ORIGINAL));
        let mut acknowledged = journal.clone();
        let report = io.run_from(
            offsets(ORIGINAL),
            &mut journal,
            false,
            false,
            |_, proposed| {
                assert_eq!(proposed.revision, acknowledged.revision + 1);
                if matches!((workloads, last_pass, &proposed.cursor),
                    (1, _, ProbeArmed { candidate: -5, .. })
                    | (2, 0, SearchReady { last_pass: -5, .. })
                    | (2, -5, ProbeArmed { candidate: -10, .. }))
                {
                    return Err(Error::InvalidInput("fixture journal write failed".into()));
                }
                acknowledged = proposed.clone();
                Ok(())
            },
            |_| {},
        );
        assert_failed_without_recommendation(&report);
        assert!(report.error.as_deref().unwrap().contains("fixture journal write failed"));
        io.assert_restored(&report);
        assert_eq!(io.workloads().count(), workloads);
        assert_eq!(io.writes().count(), workloads);
        assert_eq!(journal, acknowledged);
        assert_eq!(journal.cores[0].deepest_passed, Some(last_pass));
        assert_eq!(journal.cores[1].deepest_passed, None);
        assert_eq!(journal.attempts.iter().filter(|a| a.phase == AutotunePhase::Search).count(),
            (last_pass == -5) as usize);
        assert_eq!(report.attempts.iter().filter(|a| a.phase == AutotunePhase::Search).count(),
            workloads - 1);
        if workloads == 2 && last_pass == 0 {
            assert!(matches!(journal.cursor, ProbeArmed { candidate: -5, .. }));
        }
    }
}

#[test]
fn autotune_reports_both_terminal_commit_and_restore_failures() {
    let mut io = Scenario { restore_error: true, ..Scenario::default() };
    let mut journal = checkpoint(offsets(ORIGINAL));
    let report = io.run_from(
        offsets(ORIGINAL),
        &mut journal,
        false,
        false,
        |_, proposed| {
            if matches!(proposed.cursor, AutotuneCursor::RestorePending { .. }) {
                return Err(Error::InvalidInput("fixture restore intent could not be saved".into()));
            }
            Ok(())
        },
        |_| {},
    );
    assert_failed_without_recommendation(&report);
    assert!(report.error.as_deref().unwrap().contains("fixture restore intent could not be saved"));
    assert!(report.restore_error.as_deref().unwrap().contains("fixture rollback failed"));
    assert_eq!(report.restoration, AutotuneRestoration::Failed);
    assert!(matches!(journal.cursor, AutotuneCursor::VerifyArmed { .. }));
    io.assert_restoration_readback();
}

#[test]
fn autotune_does_not_publish_a_recommendation_if_finished_commit_fails() {
    let mut io = Scenario::default();
    let mut journal = checkpoint(offsets(ORIGINAL));
    let mut pending_revision = 0;
    let report = io.run_from(
        offsets(ORIGINAL),
        &mut journal,
        false,
        false,
        |_, proposed| {
            match proposed.cursor {
                AutotuneCursor::RestorePending { .. } => pending_revision = proposed.revision,
                AutotuneCursor::Finished { .. } => {
                    return Err(Error::InvalidInput("fixture finished revision could not be saved".into()));
                }
                _ => {}
            }
            Ok(())
        },
        |_| {},
    );
    assert_failed_without_recommendation(&report);
    assert!(report.error.as_deref().unwrap().contains("fixture finished revision could not be saved"));
    io.assert_restored(&report);
    assert!(matches!(journal.cursor, AutotuneCursor::RestorePending { .. }));
    assert_eq!(journal.revision, pending_revision);
}

#[test]
fn autotune_ready_search_preserves_history_and_restores_the_distinct_target() {
    let restore_to = [-6, 1];
    let mut io = Scenario {
        current: offsets([0, 0]),
        restore_to,
        ..Scenario::default()
    };
    let mut journal = checkpoint(offsets(ORIGINAL));
    journal.restore_source = AutotuneRestoreSource::ActiveProfile;
    journal.restore_co = offsets(restore_to);
    journal.cores[0].deepest_passed = Some(-11);
    journal.cores[1].deepest_passed = Some(-5);
    journal.cursor = AutotuneCursor::SearchReady {
        core_index: SECOND,
        last_pass: -5,
        first_fail: Some(-10),
    };
    let mut progress = Vec::new();
    let report = io.run_from(offsets([0, 0]), &mut journal, true, false, |_, _| Ok(()), |event| {
        progress.push(event.clone());
    });
    assert_eq!(report.outcome, AutotuneOutcome::Completed);
    assert_eq!(report.restore_co, offsets(restore_to));
    assert_eq!(io.current, offsets(restore_to));
    assert_eq!(report.restoration, AutotuneRestoration::Verified);
    assert_eq!(report.cores[0].original, ORIGINAL[0]);
    assert_eq!(report.cores[0].deepest_passed, Some(-11));
    assert_eq!(report.recommendation, Some(offsets([-9, -7])));
    assert!(matches!(io.trace.as_slice(), [Event::Read, Event::Restore, Event::Read, ..]));
    assert_eq!(progress[1], AutotuneProgress::OffsetsVerified { offsets: offsets(restore_to) });
    assert_eq!(progress.iter().filter(|event| matches!(event, AutotuneProgress::Restored { .. })).count(), 1);
    assert!(io.writes().skip(1).take(2).eq([[(SECOND, -5)].as_slice(), [(SECOND, -7)].as_slice()]));
    let mut workloads = io.workloads();
    let (baseline, vector) = workloads.next().unwrap();
    assert_eq!(baseline.duration_per_core_secs, CONFIG.probe_secs);
    assert_eq!(baseline.cores, [FIRST, SECOND]);
    assert_eq!(vector, [0, 0]);
    assert!(workloads.filter(|(config, _)| config.duration_per_core_secs == CONFIG.probe_secs)
        .all(|(config, _)| config.cores == [SECOND]));
}

#[test]
fn autotune_restore_pending_does_not_start_a_workload_even_when_readback_already_matches() {
    let mut io = Scenario::default();
    let mut journal = checkpoint(offsets(ORIGINAL));
    journal.cursor = AutotuneCursor::RestorePending {
        outcome: AutotuneOutcome::Cancelled,
        candidate_vector: None,
        error: None,
    };
    let report = io.run_from(offsets(ORIGINAL), &mut journal, true, false, |_, _| Ok(()), |_| {});

    assert_eq!(report.outcome, AutotuneOutcome::Cancelled);
    assert_eq!(report.restoration, AutotuneRestoration::Verified);
    assert!(matches!(io.trace.as_slice(), [Event::Read]));
    assert!(matches!(journal.cursor, AutotuneCursor::Finished { .. }));
}

#[test]
fn autotune_resume_does_not_restore_over_intervening_offsets() {
    let expected = offsets([0, 0]);
    let mut io = Scenario {
        current: expected.clone(),
        read_fault: Some((ReadAt::BeforeFirstWrite, ReadFault::ChangedOtherCore)),
        ..Scenario::default()
    };
    let mut journal = checkpoint(offsets(ORIGINAL));
    let saved = journal.clone();
    let report = io.run_from(expected, &mut journal, true, false, |_, _| Ok(()), |_| {});

    assert_failed_without_recommendation(&report);
    assert_eq!(report.restoration, AutotuneRestoration::NotNeeded);
    assert_eq!(journal, saved);
    assert!(matches!(io.trace.as_slice(), [Event::Read]));
}

#[test]
fn autotune_stop_before_recovery_writes_preserves_pending_restore() {
    for already_stopped in [true, false] {
        let expected = offsets([0, 0]);
        let mut io = Scenario { current: expected.clone(), ..Scenario::default() };
        let mut journal = checkpoint(offsets(ORIGINAL));
        journal.cursor = AutotuneCursor::RestorePending {
            outcome: AutotuneOutcome::Cancelled,
            candidate_vector: None,
            error: None,
        };
        let saved = journal.clone();
        let stop = Arc::new(AtomicBool::new(already_stopped));
        let report = run_search(
            &mut io, &TARGETS, expected, true, &mut journal, &stop, |_| Ok(()),
            |event| {
                if matches!(event, AutotuneProgress::Restoring) {
                    stop.store(true, Ordering::Relaxed);
                }
            },
        );

        assert_eq!(report.outcome, AutotuneOutcome::Cancelled);
        assert_eq!(report.restoration, AutotuneRestoration::NotNeeded);
        assert_eq!(journal, saved);
        assert!(io.trace.is_empty());
    }
}
