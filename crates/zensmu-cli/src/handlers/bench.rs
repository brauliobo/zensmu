//! Per-core CO stability tester (`test` / `bench`) handler.

use super::signal::{SignalStopBridge, INTERRUPTED};
use super::{probe_hw, state_dir, CliOutcome};
use crate::commands::{Cli, TestCommand};
use crate::doctor::is_effective_root;
use crate::output::{print_bench_report, print_json};
use std::io::{self, IsTerminal, Write};
use std::sync::atomic::Ordering;
use zensmu_core::bench::{self, BenchConfig, BenchReport, BenchWorkerFailure};
use zensmu_core::error::{Error, Result};
use zensmu_core::hw::identity::HardwareContext;
use zensmu_core::safety::bounds;
use zensmu_core::safety::snapshot::SnapshotStore;
use zensmu_core::session;
use zensmu_core::transport::SmuTransport;

// ============================================================================
// Per-Core CO Stability Tester / Core-Cycler (`test`, alias `bench`)
// ============================================================================

pub(super) fn parse_core_selection(spec: &str, max_cores: usize) -> Result<Vec<u32>> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidInput(
            "core selection specification cannot be empty".into(),
        ));
    }
    if max_cores == 0 {
        return Err(Error::InvalidInput(
            "no physical cores detected in CPU topology".into(),
        ));
    }

    let mut cores = Vec::new();
    for raw_item in trimmed.split(',') {
        let item = raw_item.trim();
        if item.is_empty() {
            return Err(Error::InvalidInput(format!(
                "empty item in core selection '{spec}'"
            )));
        }

        for idx in bounds::expand_core_target(item, max_cores)? {
            if !cores.contains(&idx) {
                cores.push(idx);
            }
        }
    }

    if cores.is_empty() {
        return Err(Error::InvalidInput(format!(
            "no core indices found in '{spec}'"
        )));
    }

    Ok(cores)
}

pub(super) fn cmd_test(
    cli: &Cli,
    transport: &dyn SmuTransport,
    test: &TestCommand,
) -> Result<CliOutcome> {
    let duration_per_core_secs = bounds::parse_duration_secs(&test.duration)?;
    let sample_interval_ms = bounds::parse_duration_ms(&test.interval)?;
    let hw = probe_hw(cli, transport)?;

    let cores = match test.cores.as_deref() {
        Some(spec) => parse_core_selection(spec, hw.topology.physical_cores)?,
        None => Vec::new(),
    };

    let config = BenchConfig {
        cores,
        duration_per_core_secs,
        passes: test.passes,
        workload: test.workload.into(),
        sample_interval_ms,
        stop_on_error: !test.continue_on_error,
    };

    let targets = bench::validate_bench_config(&config, &hw)?;

    let is_root = is_effective_root();
    if test.rollback_on_fail && !is_root && !cli.json && !cli.quiet {
        eprintln!(
            "note: --rollback-on-fail requires root privileges (re-run with sudo to enable automatic rollback on failure)"
        );
    }

    let show_progress = !cli.json && !cli.quiet;
    let stderr_is_tty = io::stderr().is_terminal();
    if show_progress {
        eprintln!(
            "Testing {} ({} core(s), {} pass(es), {}s/core, workload={}) — Ctrl-C to stop...",
            hw.codename.display_name(),
            targets.len(),
            config.passes,
            config.duration_per_core_secs,
            config.workload
        );
    }

    let sig_bridge = SignalStopBridge::install()?;
    let stop_flag = sig_bridge.stop_flag();
    let mut saw_progress = false;
    let mut last_logged_core: Option<(u32, u32)> = None;

    let on_progress = |p: &bench::BenchProgress| {
        if INTERRUPTED.load(Ordering::SeqCst) {
            stop_flag.store(true, Ordering::Release);
        }
        if !show_progress {
            return;
        }
        saw_progress = true;
        let freq = p
            .latest_freq_mhz
            .map(|m| format!("{m:.0} MHz"))
            .unwrap_or_else(|| "n/a".into());
        let temp = p
            .latest_temp_c
            .map(|t| format!("{t:.1}°C"))
            .unwrap_or_else(|| "n/a".into());
        if stderr_is_tty {
            eprint!(
                "\rPass {}/{} | Core {} ({}/{}) | {:>5.1}/{}s | {} | {}   ",
                p.pass,
                p.total_passes,
                p.core_index,
                p.core_pos + 1,
                p.total_cores,
                p.elapsed_secs,
                p.target_secs,
                freq,
                temp
            );
            let _ = io::stderr().flush();
        } else if last_logged_core != Some((p.pass, p.core_index)) {
            last_logged_core = Some((p.pass, p.core_index));
            eprintln!(
                "Pass {}/{} | Core {} ({}/{}) | target {}s | {} | {}",
                p.pass,
                p.total_passes,
                p.core_index,
                p.core_pos + 1,
                p.total_cores,
                p.target_secs,
                freq,
                temp
            );
        }
    };
    let result =
        bench::run_core_cycler_with_partial_report(transport, &hw, &config, stop_flag, on_progress);

    drop(sig_bridge);

    if show_progress && saw_progress && stderr_is_tty {
        eprintln!();
    }

    let emit = |report: &BenchReport, note: Option<&str>| print_test_result(cli, report, note);
    finish_test(cli, transport, &hw, test, is_root, result?, emit)
}

fn finish_test(
    cli: &Cli,
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    test: &TestCommand,
    is_root: bool,
    (report, worker_failure): (BenchReport, Option<BenchWorkerFailure>),
    emit: impl FnOnce(&BenchReport, Option<&str>),
) -> Result<CliOutcome> {
    let mut rollback_note: Option<String> = None;
    if test.rollback_on_fail && !report.failed_cores.is_empty() {
        if !is_root {
            rollback_note = Some(
                "--rollback-on-fail skipped: requires root privileges (re-run with sudo)".into(),
            );
        } else {
            let store = SnapshotStore::new(state_dir(cli));
            let path = store.last_state_path();
            match store.load_last_state() {
                Ok(Some(snap)) => {
                    match session::apply_snapshot(transport, hw, &snap, true, cli.dry_run) {
                        Ok(ops) => {
                            let prefix = if cli.dry_run {
                                "[DRY-RUN] would roll back"
                            } else {
                                "automatically rolled back"
                            };
                            rollback_note = Some(format!(
                                "{prefix} SMU state from {} ({} operation(s))",
                                path.display(),
                                ops.len()
                            ));
                        }
                        Err(err) => {
                            rollback_note = Some(format!(
                                "automatic rollback from {} failed: {err}",
                                path.display()
                            ));
                        }
                    }
                }
                Ok(None) => {
                    rollback_note = Some(format!(
                        "--rollback-on-fail skipped: no last-state snapshot found at {}",
                        path.display()
                    ));
                }
                Err(err) => {
                    rollback_note = Some(format!(
                        "--rollback-on-fail failed to load {}: {err}",
                        path.display()
                    ));
                }
            }
        }
    }

    emit(&report, rollback_note.as_deref());
    if let Some(failure) = worker_failure {
        return Err(failure.error);
    }

    if report.passed {
        Ok(CliOutcome::Success)
    } else {
        Ok(CliOutcome::ExitWithCode(1))
    }
}

fn print_test_result(cli: &Cli, report: &BenchReport, rollback_note: Option<&str>) {
    if cli.json {
        print_json(report);
        if let Some(note) = rollback_note {
            if !cli.quiet {
                eprintln!("rollback: {note}");
            }
        }
    } else {
        print_bench_report(report);
        if let Some(note) = rollback_note {
            println!();
            println!("Rollback : {note}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::Command;
    use clap::Parser;
    use zensmu_core::bench::{BenchWorkload, CoreBenchResult, CoreBenchStatus};
    use zensmu_core::hw::{profiles::capabilities_for, topology::CpuTopology};
    use zensmu_core::ops::co;
    use zensmu_core::safety::snapshot::SmuStateSnapshot;
    use zensmu_core::transport::mock::MockTransport;
    use zensmu_core::types::Codename;

    #[test]
    fn autotune_core_cycler_rolls_back_a_measured_failure_despite_worker_panic() {
        for (measured_failure, rollback_enabled) in [(true, true), (false, true), (true, false)] {
            let dir = tempfile::tempdir().unwrap();
            let mut cli = Cli::parse_from(["zensmu", "test", "--continue-on-error"]);
            cli.state_dir = Some(dir.path().to_path_buf());
            let Command::Test(test) = &mut cli.command else {
                panic!("expected test command");
            };
            test.rollback_on_fail = rollback_enabled;
            let Command::Test(test) = &cli.command else {
                unreachable!();
            };

            let transport = MockTransport::granite_ridge_9700x();
            let codename = Codename::GraniteRidge;
            let hw = HardwareContext {
                driver: transport.read_info().unwrap(),
                codename,
                cpuid: None,
                topology: CpuTopology::synthetic(1, 8, 2),
                capabilities: capabilities_for(codename).unwrap(),
            };
            let mut snapshot = SmuStateSnapshot::new(codename, hw.topology.physical_cores);
            snapshot.co_per_core = Some(vec![(0, -8)]);
            let store = SnapshotStore::new(state_dir(&cli));
            store.save_last_state(&snapshot).unwrap();
            co::set_co_cores(&transport, &hw, &[(0, -20)], false, false).unwrap();

            let results = measured_failure
                .then(|| CoreBenchResult {
                    pass: 1,
                    core_index: 0,
                    logical_cpu: 0,
                    status: CoreBenchStatus::FailedCompute,
                    duration_secs: 0.1,
                    iterations: 1,
                    peak_freq_mhz: None,
                    peak_temp_c: None,
                    peak_power_w: None,
                    min_voltage_v: None,
                    max_voltage_v: None,
                    mce_delta_corrected: 0,
                    mce_delta_uncorrected: 0,
                    new_mce_lines: Vec::new(),
                    error: Some("self-check failed".into()),
                })
                .into_iter()
                .collect();
            let report = BenchReport {
                codename: codename.display_name().into(),
                workload: BenchWorkload::Integer,
                passes_completed: 0,
                total_duration_secs: 0.1,
                passed: false,
                cancelled: false,
                failed_cores: if measured_failure { vec![0] } else { vec![] },
                dmesg_readable: false,
                results,
            };
            let failure = BenchWorkerFailure {
                core_index: 1,
                logical_cpu: 2,
                error: Error::Io {
                    path: "join benchmark worker for physical core 1 (logical CPU 2)".into(),
                    source: io::Error::other("benchmark worker thread panicked"),
                },
            };
            let should_restore = measured_failure && rollback_enabled;
            let mut emitted = false;
            let result = finish_test(
                &cli,
                &transport,
                &hw,
                test,
                true,
                (report, Some(failure)),
                |report, note| {
                    emitted = true;
                    if measured_failure {
                        assert_eq!(report.failed_cores, [0]);
                        assert_eq!(report.results[0].status, CoreBenchStatus::FailedCompute);
                    } else {
                        assert!(report.failed_cores.is_empty());
                        assert!(report.results.is_empty());
                    }
                    if should_restore {
                        let note = note.expect("rollback must be reported alongside the test");
                        assert!(note.contains("automatically rolled back"), "{note}");
                        assert!(note.contains(&store.last_state_path().display().to_string()));
                    } else {
                        assert_eq!(note, None);
                    }
                },
            );
            assert!(emitted, "partial results must be emitted before returning");
            let Err(err) = result else {
                panic!("a worker panic must still return an infrastructure error");
            };
            assert!(err.to_string().contains("benchmark worker thread panicked"));
            assert_eq!(
                co::get_co(&transport, &hw).unwrap().cores[0].margin,
                if should_restore { -8 } else { -20 }
            );
        }
    }
}
