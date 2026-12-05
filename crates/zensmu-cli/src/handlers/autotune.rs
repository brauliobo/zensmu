//! CLI contract for temporary per-core Curve Optimizer autotuning.

mod recovery;

use super::mutation::{
    capture_and_store_snapshots_with_cpu_co, confirm_before_write, emit_mutation, LastStatePolicy,
};
use super::signal::{SignalStopBridge, INTERRUPTED};
use super::{probe_hw, state_dir, sysfs_path, CliOutcome};
use crate::commands::{AutotuneCommand, Cli};
use crate::output::MutationOutput;
use std::fmt::Write as _;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use zensmu_core::bench::autotune::{
    prepare_autotune, preview_autotune, run_autotune, AutotuneConfig, AutotuneCursor,
    AutotuneInterruption, AutotuneOutcome, AutotunePhase, AutotuneProgress, AutotuneReport,
    AutotuneRestoration, AutotuneResumeStep, AUTOTUNE_PROGRESS_PREFIX, DEFAULT_AUTOTUNE_PROBE_SECS,
    DEFAULT_AUTOTUNE_VERIFY_SECS,
};
use zensmu_core::bench::CoreBenchStatus;
use zensmu_core::error::{Error, Result};
use zensmu_core::hw::identity::HardwareContext;
use zensmu_core::ops::co;
use zensmu_core::safety::autotune_checkpoint::{
    read_boot_id, AutotuneCheckpointOwner, AutotuneCheckpointStore,
};
use zensmu_core::safety::snapshot::SnapshotStore;
use zensmu_core::transport::SmuTransport;

pub(super) fn cmd_autotune(
    cli: &Cli,
    transport: &dyn SmuTransport,
    cmd: &AutotuneCommand,
) -> Result<CliOutcome> {
    if cmd.progress_json && (!cli.json || cli.dry_run || cli.quiet) {
        return Err(Error::InvalidInput(
            "--progress-json requires a live autotune run with --json and without --quiet".into(),
        ));
    }
    if cmd.cancel_on_stdin_close && (cli.dry_run || !cli.yes) {
        return Err(Error::InvalidInput(
            "--cancel-on-stdin-close requires a live autotune run with --yes".into(),
        ));
    }
    if cli.confirm_within.is_some() {
        return Err(Error::InvalidInput(
            "autotune manages CPU CO restoration itself; --confirm-within is not supported".into(),
        ));
    }
    if cmd.recovery_status {
        return recovery::status(cli, &AutotuneCheckpointStore::default(), io::stdout().lock());
    }
    if cmd.discard_recovery {
        return recovery::discard(cli, &AutotuneCheckpointStore::default());
    }
    if cmd.resume {
        return recovery::resume(
            cli,
            transport,
            cmd,
            &AutotuneCheckpointStore::default(),
            || probe_hw(cli, transport),
            io::stdout().lock(),
        );
    }
    let hw = probe_hw(cli, transport)?;
    autotune_for_hardware(cli, transport, cmd, &hw, AutotuneCheckpointStore::default)
}

fn autotune_for_hardware(
    cli: &Cli,
    transport: &dyn SmuTransport,
    cmd: &AutotuneCommand,
    hw: &HardwareContext,
    checkpoint_store: impl FnOnce() -> AutotuneCheckpointStore,
) -> Result<CliOutcome> {
    let config = AutotuneConfig {
        floor: cmd.floor.unwrap_or(AutotuneConfig::from_hardware(hw)?.floor),
        probe_secs: cmd.probe_duration.unwrap_or(DEFAULT_AUTOTUNE_PROBE_SECS),
        verify_secs: cmd.verify_duration.unwrap_or(DEFAULT_AUTOTUNE_VERIFY_SECS),
    };
    let planned = preview_autotune(transport, hw, &config)?;
    if cli.dry_run {
        let out = MutationOutput {
            action: "autotune".into(),
            dry_run: true,
            applied: false,
            rolled_back: false,
            confirmed: None,
            operations: planned,
            note: Some(format!(
                "Possible CPU CO offsets: {}..=0 (the floor may not be reached on every core); \
                 search step: 5 CO, safety margin: 2 CO. Mixed workload: {}s per probe and one \
                 sequential final verification pass at {}s/core with the full vector applied. \
                 Live runs require a saved, restorable CPU CO baseline and restore it before recommending offsets.",
                config.floor, config.probe_secs, config.verify_secs,
            )),
        };
        emit_mutation(cli, &out, false);
        return Ok(CliOutcome::Success);
    }

    eprintln!(
        "Warning: Temporary CPU CO offsets can cause instability or a crash. Do not change CO \
         with other tools during autotune. Ctrl-C requests a stop and restoration; the process \
         cannot restore offsets after a system hang, SIGKILL, or power loss."
    );
    if !confirm_before_write(cli, &planned, "per-core CPU CO autotune (temporary offsets)")? {
        return Ok(CliOutcome::ExitWithCode(1));
    }

    let owner = checkpoint_store().try_lock()?;
    if owner.load()?.is_some() {
        return Err(Error::InvalidInput(
            "an Auto Tune recovery checkpoint already exists; use `zensmu autotune --resume` \
             or `zensmu autotune --discard-recovery` before starting a new session"
                .into(),
        ));
    }
    let boot_id = read_boot_id()?;

    let sig_bridge = start_live_stop_bridge(cmd)?;
    let stop_flag = sig_bridge.stop_flag();
    let store = SnapshotStore::new(state_dir(cli));
    let current = co::get_cpu_co_strict(transport, hw)?;
    let snapshot = capture_and_store_snapshots_with_cpu_co(
        cli, transport, hw, &store, LastStatePolicy::Required, &current,
    )?;
    let prepared = prepare_autotune(transport, hw, &config, &snapshot)?;
    let mut checkpoint = prepared.checkpoint(boot_id, sysfs_path(cli))?;
    owner.start(&mut checkpoint)?;

    sync_interrupt(stop_flag);
    let report = run_autotune(
        prepared,
        &mut checkpoint,
        stop_flag,
        |checkpoint| owner.commit(checkpoint),
        |progress| {
            sync_interrupt(stop_flag);
            emit_progress(cli, cmd, progress);
        },
    );
    finish_run(io::stdout().lock(), cli.json, report, &checkpoint.cursor, &owner)
}

fn start_live_stop_bridge(cmd: &AutotuneCommand) -> Result<SignalStopBridge> {
    let bridge = SignalStopBridge::install()?;
    if cmd.cancel_on_stdin_close {
        start_stdin_stop_watcher(bridge.stop_flag())?;
    }
    Ok(bridge)
}

fn sync_interrupt(stop_flag: &AtomicBool) -> bool {
    if INTERRUPTED.load(Ordering::SeqCst) {
        stop_flag.store(true, Ordering::Release);
    }
    stop_flag.load(Ordering::Acquire)
}

fn finish_run(
    output: impl Write,
    json: bool,
    mut report: AutotuneReport,
    cursor: &AutotuneCursor,
    owner: &AutotuneCheckpointOwner,
) -> Result<CliOutcome> {
    if let Some(error) = &mut report.restore_error {
        let _ = write!(
            error,
            "; run `zensmu autotune --resume` with the same driver path to recover the saved CPU CO target",
        );
    }
    let outcome = write_report(output, json, &report)?;
    if matches!(cursor, AutotuneCursor::Finished { .. }) {
        owner.discard()?;
    }
    Ok(outcome)
}

fn emit_progress(cli: &Cli, cmd: &AutotuneCommand, progress: &AutotuneProgress) {
    if cmd.progress_json {
        // Progress is best-effort; a disconnected reader must not prevent restoration.
        let _ = write_json_progress(io::stderr().lock(), progress);
    } else if !cli.json && !cli.quiet {
        let _ = write_human_progress(io::stderr().lock(), progress);
    }
}

fn write_human_progress(mut stderr: impl Write, progress: &AutotuneProgress) -> io::Result<()> {
    match progress {
        AutotuneProgress::Testing { phase, core_index, logical_cpu, co } => {
            writeln!(stderr, "{phase} | Core {core_index} (CPU {logical_cpu}) | CO {co:+}")
        }
        AutotuneProgress::Resumed { next, interruption, .. } => {
            write!(stderr, "resume | ")?;
            match next {
                AutotuneResumeStep::Neutral => {
                    write!(stderr, "Restore CPU CO, then assess all cores at neutral CO")?;
                }
                AutotuneResumeStep::Search { core_index, logical_cpu, last_pass, first_fail, candidate } => {
                    write!(stderr, "After restoration and neutral checks: Core {core_index} (CPU {logical_cpu}), last passed CO {last_pass:+}")?;
                    if let Some(bound) = first_fail {
                        write!(stderr, ", excluded bound {bound:+}")?;
                    }
                    match candidate {
                        Some(co) => write!(stderr, ", next probe {co:+}")?,
                        None => write!(stderr, ", finish this core from the saved bounds")?,
                    }
                }
                AutotuneResumeStep::Verify { vector } => {
                    write!(stderr, "After restoration and neutral checks: verify full CPU CO vector")?;
                    for (core, co) in vector {
                        write!(stderr, " {core}={co:+}")?;
                    }
                }
                AutotuneResumeStep::RestoreOnly { outcome, .. } => {
                    write!(stderr, "Restore and verify CPU CO without a workload (saved outcome: {})", outcome.as_str())?;
                }
            }
            match interruption {
                Some(AutotuneInterruption::Probe { core_index, candidate }) => {
                    write!(stderr, "; skip interrupted probe on Core {core_index} at {candidate:+} (cause unknown)")?;
                }
                Some(AutotuneInterruption::Verify { .. }) => {
                    write!(stderr, "; previous final verification interrupted (cause unknown)")?;
                }
                None => {}
            }
            writeln!(stderr)
        }
        _ => Ok(()),
    }
}

fn write_json_progress(mut stderr: impl Write, event: &AutotuneProgress) -> io::Result<()> {
    stderr.write_all(AUTOTUNE_PROGRESS_PREFIX.as_bytes())?;
    serde_json::to_writer(&mut stderr, event)?;
    stderr.write_all(b"\n")?;
    stderr.flush()
}

fn start_stdin_stop_watcher(stop_flag: &Arc<AtomicBool>) -> Result<()> {
    // The GUI might have closed the pipe before this process got through elevation.
    // Catch an already closed pipe before any writes, independently of thread scheduling.
    let mut fd = libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    };
    let ready = unsafe { libc::poll(&mut fd, 1, 0) };
    if ready < 0 || fd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
        stop_flag.store(true, Ordering::Release);
        return Ok(());
    }

    let stop_flag = Arc::clone(stop_flag);
    // This reader can block while the parent still holds stdin open. Do not join it:
    // the CLI must emit a report and exit without waiting for the pipe to close.
    thread::Builder::new()
        .name("zensmu-autotune-stdin".into())
        .spawn(move || {
            let mut input = io::stdin().lock();
            let mut buf = [0u8; 256];
            while let Ok(1..) = input.read(&mut buf) {}
            stop_flag.store(true, Ordering::Release);
        })
        .map_err(|source| Error::Io {
            path: "autotune stdin stop watcher thread".into(),
            source,
        })?;
    Ok(())
}

fn write_report(mut output: impl Write, json: bool, report: &AutotuneReport) -> Result<CliOutcome> {
    if json {
        serde_json::to_writer_pretty(&mut output, report)
            .map_err(|error| Error::Serde(error.to_string()))?;
        writeln!(output)
    } else {
        write_text_report(&mut output, report)
    }
    .and_then(|()| output.flush())
    .map_err(|source| Error::Io {
        path: "stdout".into(),
        source,
    })?;

    Ok(if report.outcome == AutotuneOutcome::Completed
        && report.restoration == AutotuneRestoration::Verified
        && report.recommendation.is_some()
    {
        CliOutcome::Success
    } else {
        CliOutcome::ExitWithCode(1)
    })
}

fn write_text_report(mut output: impl Write, report: &AutotuneReport) -> io::Result<()> {
    writeln!(output, "Per-core Auto Tune: {}", report.outcome.as_str())?;
    writeln!(
        output,
        "{:>4}  {:>8}  {:>14}  {:>14}  {:>11}",
        "Core", "Original", "Restore target", "Deepest passed", "Recommended",
    )?;
    for core in &report.cores {
        let recommended = report
            .recommendation
            .as_ref()
            .and_then(|values| values.get(&core.index));
        writeln!(
            output,
            "{:>4}  {:+8}  {:>+14}  {:>+14}  {:>+11}{}",
            core.index,
            core.original,
            CoValue(report.restore_co.get(&core.index).copied()),
            CoValue(core.deepest_passed),
            CoValue(recommended.copied()),
            if core.floor_reached {
                "  (search floor reached)"
            } else {
                ""
            },
        )?;
    }
    let mut verify_attempts = report
        .attempts
        .iter()
        .filter(|attempt| attempt.phase == AutotunePhase::Verify)
        .peekable();
    if verify_attempts.peek().is_none() {
        writeln!(output, "Final vector verification (sequential): not run")?;
    } else {
        let passed = verify_attempts
            .filter(|attempt| {
                attempt.result.as_ref().is_some_and(|result| {
                    result.status == CoreBenchStatus::Passed && result.iterations > 0
                })
            })
            .count();
        writeln!(
            output,
            "Final vector verification (sequential): {passed}/{} cores passed",
            report.cores.len(),
        )?;
    }
    writeln!(
        output,
        "CPU CO restoration: {}",
        report.restoration.as_str(),
    )?;
    if let Some(error) = &report.error {
        writeln!(output, "Autotune error: {error}")?;
    }
    if let Some(error) = &report.restore_error {
        writeln!(output, "Restoration error: {error}")?;
    }
    if report
        .attempts
        .iter()
        .any(|attempt| attempt.dmesg_readable == Some(false))
    {
        writeln!(
            output,
            "Warning: Kernel logs were not readable for some tests; hardware error visibility was limited.",
        )?;
    }
    if report.recommendation.is_some() {
        writeln!(
            output,
            "Recommendation only: tested with this workload, not guaranteed stable. Not applied or saved automatically.",
        )?;
    }
    Ok(())
}

struct CoValue(Option<i32>);

impl std::fmt::Display for CoValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            Some(value) => std::fmt::Display::fmt(&value, f),
            None => f.pad("—"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::Command;
    use clap::Parser;
    use std::fs::File;
    use std::io::{BufRead, BufReader};
    use std::process::{Command as ProcessCommand, Stdio};
    use std::time::{Duration, Instant};
    use zensmu_core::hw::{profiles::capabilities_for, topology::CpuTopology};
    use zensmu_core::transport::mock::MockTransport;
    use zensmu_core::types::Codename;

    #[test]
    fn autotune_cli_preview_never_touches_smu_or_prepares_live_work() {
        let dir = tempfile::tempdir().unwrap();
        let state_dir = dir.path().join("state");
        let cli = Cli::try_parse_from([
            "zensmu",
            "autotune",
            "--dry-run",
            "--json",
            "--state-dir",
            state_dir.to_str().unwrap(),
            "--floor",
            "-13",
        ])
        .unwrap();
        let Command::Autotune(cmd) = &cli.command else {
            panic!("expected autotune command")
        };
        let transport = MockTransport::granite_ridge_9700x();
        let codename = Codename::GraniteRidge;
        let mut hw = HardwareContext {
            driver: transport.info.clone(),
            codename,
            cpuid: None,
            topology: CpuTopology::synthetic(1, 2, 2),
            capabilities: capabilities_for(codename).unwrap(),
        };
        // This synthetic CPU cannot be pinned, but preview must not need to pin it.
        hw.topology.cores[0].linux_cpus[0] = u32::MAX;
        assert!(matches!(
            autotune_for_hardware(&cli, &transport, cmd, &hw, || {
                panic!("preview must not open the checkpoint store")
            }),
            Ok(CliOutcome::Success)
        ));
        assert!(transport.history().is_empty());
        assert!(!state_dir.exists());
    }

    #[test]
    fn autotune_fresh_refuses_existing_or_corrupt_recovery_before_snapshots() {
        use zensmu_core::bench::autotune::{AutotuneCheckpoint, AutotuneIdentity};

        let fixture = tempfile::tempdir().unwrap();
        let recovery_dir = fixture.path().join("autotune");
        let recovery_file = recovery_dir.join("session.json");
        let store = AutotuneCheckpointStore::new(recovery_dir);
        let snapshot_dir = fixture.path().join("snapshots");
        let cli = Cli::try_parse_from([
            "zensmu",
            "autotune",
            "--yes",
            "--state-dir",
            snapshot_dir.to_str().unwrap(),
        ])
        .unwrap();
        let Command::Autotune(cmd) = &cli.command else {
            panic!("expected autotune command");
        };
        let transport = MockTransport::granite_ridge_9700x();
        let codename = Codename::GraniteRidge;
        let hw = HardwareContext {
            driver: transport.info.clone(),
            codename,
            cpuid: None,
            topology: CpuTopology::synthetic(1, 1, 1),
            capabilities: capabilities_for(codename).unwrap(),
        };
        let core = &hw.topology.cores[0];
        let mut checkpoint = AutotuneCheckpoint::new(
            "fixture-boot".into(),
            AutotuneConfig::from_hardware(&hw).unwrap(),
            AutotuneIdentity::from_hardware(&hw, &[(core.index, core.linux_cpus[0])]).unwrap(),
            sysfs_path(&cli),
            [(core.index, -3)].into(),
        )
        .unwrap();
        store.try_lock().unwrap().start(&mut checkpoint).unwrap();

        let fresh = || autotune_for_hardware(&cli, &transport, cmd, &hw, || store.clone());
        assert!(matches!(
            fresh(),
            Err(Error::InvalidInput(error)) if error.contains("recovery checkpoint already exists")
        ));
        assert_eq!(store.load().unwrap(), Some(checkpoint));
        assert!(transport.history().is_empty());
        assert!(!snapshot_dir.exists());

        let corrupt = b"{not valid JSON";
        std::fs::write(&recovery_file, corrupt).unwrap();
        assert!(matches!(
            fresh(),
            Err(Error::Serde(error)) if error.contains("Auto Tune checkpoint")
        ));
        assert_eq!(std::fs::read(&recovery_file).unwrap().as_slice(), corrupt);
        assert!(transport.history().is_empty());
        assert!(!snapshot_dir.exists());
    }

    #[test]
    fn autotune_stdin_stop_requires_live_run_and_yes() {
        let transport = MockTransport::granite_ridge_9700x();
        for flags in [&["--dry-run", "--yes"][..], &[]] {
            let cli = Cli::try_parse_from(
                ["zensmu", "autotune", "--cancel-on-stdin-close"]
                    .into_iter()
                    .chain(flags.iter().copied()),
            )
            .unwrap();
            let Command::Autotune(cmd) = &cli.command else {
                panic!("expected autotune command")
            };
            assert!(matches!(
                cmd_autotune(&cli, &transport, cmd),
                Err(Error::InvalidInput(msg)) if msg.contains("live autotune run with --yes")
            ));
        }
        assert!(transport.history().is_empty());
    }

    #[test]
    fn autotune_json_progress_rejects_non_live_or_quiet_modes_before_probing() {
        let transport = MockTransport::granite_ridge_9700x();
        for flags in [&[][..], &["--json", "--dry-run"], &["--json", "--quiet"]] {
            let cli = Cli::try_parse_from(
                ["zensmu", "autotune", "--progress-json"]
                    .into_iter()
                    .chain(flags.iter().copied()),
            )
            .unwrap();
            let Command::Autotune(cmd) = &cli.command else {
                panic!("expected autotune command")
            };
            assert!(matches!(
                cmd_autotune(&cli, &transport, cmd),
                Err(Error::InvalidInput(msg)) if msg.contains("--progress-json requires")
            ));
        }
        assert!(transport.history().is_empty());
    }

    #[test]
    fn autotune_progress_is_flushed_and_only_emitted_on_stderr() {
        const CHILD: &str = "ZENSMU_TEST_AUTOTUNE_PROGRESS";
        let resumed = AutotuneProgress::Resumed {
            config: AutotuneConfig { floor: -30, probe_secs: 5, verify_secs: 10 },
            restore_co: [(3, -4)].into(),
            next: AutotuneResumeStep::Search {
                core_index: 3,
                logical_cpu: 7,
                last_pass: -15,
                first_fail: Some(-20),
                candidate: Some(-17),
            },
            interruption: Some(AutotuneInterruption::Probe { core_index: 3, candidate: -20 }),
        };
        let started = AutotuneProgress::Started {
            offsets: [(3, -4)].into(),
        };
        let verified = AutotuneProgress::OffsetsVerified {
            offsets: [(3, -7), (10, 0)].into(),
        };
        let testing = AutotuneProgress::Testing {
            phase: AutotunePhase::Search,
            core_index: 3,
            logical_cpu: 7,
            co: -15,
        };
        if std::env::var_os(CHILD).is_some() {
            for flags in [&["--json", "--progress-json"][..], &["--json"], &[]] {
                let cli = Cli::try_parse_from(
                    ["zensmu", "autotune"]
                        .into_iter()
                        .chain(flags.iter().copied()),
                )
                .unwrap();
                let Command::Autotune(cmd) = &cli.command else {
                    panic!("expected autotune command")
                };
                emit_progress(&cli, cmd, &resumed);
                emit_progress(&cli, cmd, &started);
                emit_progress(&cli, cmd, &verified);
                emit_progress(&cli, cmd, &testing);
            }
            return;
        }

        let mut buffered = io::BufWriter::new(Vec::new());
        write_json_progress(&mut buffered, &started).unwrap();
        assert!(buffered.get_ref().ends_with(b"\n"));

        let output = ProcessCommand::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "handlers::autotune::tests::autotune_progress_is_flushed_and_only_emitted_on_stderr",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{stderr}");
        let human = concat!(
            "resume | After restoration and neutral checks: Core 3 (CPU 7), last passed CO -15, ",
            "excluded bound -20, next probe -17; skip interrupted probe on Core 3 at -20 (cause unknown)\n",
            "search | Core 3 (CPU 7) | CO -15\n",
        );
        let frames = stderr.strip_suffix(human).unwrap();
        assert!(frames.ends_with('\n'));
        let mut frames = frames.lines();
        for (event, expected_json) in [
            (
                resumed,
                serde_json::json!({
                    "event": "resumed",
                    "data": {
                        "config": {"floor": -30, "probe_secs": 5, "verify_secs": 10},
                        "restore_co": {"3": -4},
                        "next": {"kind": "search", "data": {
                            "core_index": 3, "logical_cpu": 7, "last_pass": -15,
                            "first_fail": -20, "candidate": -17
                        }},
                        "interruption": {"kind": "probe", "data": {"core_index": 3, "candidate": -20}}
                    }
                }),
            ),
            (
                started,
                serde_json::json!({"event": "started", "data": {"offsets": {"3": -4}}}),
            ),
            (
                verified,
                serde_json::json!({
                    "event": "offsets-verified",
                    "data": {"offsets": {"3": -7, "10": 0}}
                }),
            ),
            (
                testing,
                serde_json::json!({
                    "event": "testing",
                    "data": {"phase": "search", "core_index": 3, "logical_cpu": 7, "co": -15}
                }),
            ),
        ] {
            let json = frames
                .next()
                .unwrap()
                .strip_prefix("zensmu-autotune-progress ")
                .unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(json).unwrap(),
                expected_json
            );
            assert_eq!(
                serde_json::from_str::<AutotuneProgress>(json).unwrap(),
                event
            );
        }
        assert_eq!(frames.next(), None);
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(!stdout.contains("zensmu-autotune-progress "));
        assert!(!stdout.contains(human));
    }

    #[test]
    fn autotune_live_json_preserves_report_on_success_failure_and_cancellation() {
        use zensmu_core::bench::autotune::AutotuneCoreResult;

        let mut report = AutotuneReport {
            outcome: AutotuneOutcome::Completed,
            attempts: vec![],
            cores: vec![AutotuneCoreResult {
                index: 3,
                original: 2,
                deepest_passed: Some(-11),
                floor_reached: false,
            }],
            recommendation: Some([(3, -9)].into()),
            restoration: AutotuneRestoration::Verified,
            restore_co: [(3, 2)].into(),
            error: None,
            restore_error: None,
        };
        let mut stdout = io::BufWriter::new(Vec::new());
        assert!(matches!(
            write_report(&mut stdout, true, &report),
            Ok(CliOutcome::Success)
        ));
        let json: serde_json::Value = serde_json::from_slice(stdout.get_ref()).unwrap();
        assert_eq!(json["outcome"], "completed");
        assert_eq!(json["restoration"], "verified");
        assert_eq!(json["recommendation"]["3"], -9);

        report.outcome = AutotuneOutcome::Failed;
        report.recommendation = None;
        report.restoration = AutotuneRestoration::Failed;
        report.error = Some("verify: readback failed".into());
        report.restore_error = Some("original offset could not be restored".into());
        stdout.get_mut().clear();
        assert!(matches!(
            write_report(&mut stdout, true, &report),
            Ok(CliOutcome::ExitWithCode(1))
        ));
        let json: serde_json::Value = serde_json::from_slice(stdout.get_ref()).unwrap();
        assert_eq!(json["outcome"], "failed");
        assert_eq!(json["restoration"], "failed");
        assert_eq!(json["error"], "verify: readback failed");
        assert_eq!(
            json["restore_error"],
            "original offset could not be restored"
        );
        assert!(json["recommendation"].is_null());
        assert_eq!(json["cores"][0]["deepest_passed"], -11);

        report.outcome = AutotuneOutcome::Cancelled;
        report.restoration = AutotuneRestoration::NotNeeded;
        report.error = None;
        report.restore_error = None;
        stdout.get_mut().clear();
        assert!(matches!(
            write_report(&mut stdout, true, &report),
            Ok(CliOutcome::ExitWithCode(1))
        ));
        let json: serde_json::Value = serde_json::from_slice(stdout.get_ref()).unwrap();
        assert_eq!(json["outcome"], "cancelled");
        assert_eq!(json["restoration"], "not-needed");
        assert!(json["recommendation"].is_null());
    }

    #[test]
    fn autotune_stop_uses_real_stdin_close_read_error_and_signals() {
        const CHILD: &str = "ZENSMU_TEST_AUTOTUNE_STOP";
        const READY: &str = "autotune stdin watcher started";
        if let Ok(mode) = std::env::var(CHILD) {
            let bridge = SignalStopBridge::install().unwrap();
            let flag = bridge.stop_flag();
            match mode.as_str() {
                "eof" | "read-error" => {
                    start_stdin_stop_watcher(flag).unwrap();
                    if mode == "eof" {
                        assert!(!flag.load(Ordering::Acquire), "cancelled while stdin was open");
                        println!("{READY}");
                        io::stdout().flush().unwrap();
                    }
                }
                "sigint" | "sigterm" => {
                    let sig = if mode == "sigint" {
                        libc::SIGINT
                    } else {
                        libc::SIGTERM
                    };
                    assert_eq!(unsafe { libc::raise(sig) }, 0);
                }
                _ => panic!("unexpected mode: {mode}"),
            }
            let deadline = Instant::now() + Duration::from_secs(2);
            while !flag.load(Ordering::Acquire) {
                assert!(Instant::now() < deadline, "{mode} did not request stop");
                thread::sleep(Duration::from_millis(5));
            }
            return;
        }

        // Both the process signal handlers and stdin are shared across test threads.
        let dir = tempfile::tempdir().unwrap();
        for mode in ["eof", "read-error", "sigint", "sigterm"] {
            let mut cmd = ProcessCommand::new(std::env::current_exe().unwrap());
            cmd.args([
                "--exact",
                "handlers::autotune::tests::autotune_stop_uses_real_stdin_close_read_error_and_signals",
                "--nocapture",
            ])
            .env(CHILD, mode);
            let output = if mode == "eof" {
                let mut child = cmd
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap();
                let mut input = child.stdin.take().unwrap();
                let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
                let ready = lines.any(|line| line.unwrap().ends_with(READY));
                let sent = input.write_all(b"ignored bytes\n");
                drop(input);
                let output = child.wait_with_output().unwrap();
                assert!(ready, "child did not start stdin watcher");
                sent.unwrap();
                output
            } else {
                if mode == "read-error" {
                    // Reading from a directory produces EISDIR, not EOF.
                    cmd.stdin(Stdio::from(File::open(dir.path()).unwrap()));
                }
                cmd.output().unwrap()
            };
            assert!(
                output.status.success(),
                "{mode}: {}",
                String::from_utf8_lossy(&output.stderr),
            );
        }
    }
}
