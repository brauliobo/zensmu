use super::*;
use crate::commands::Command;
use clap::Parser;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use zensmu_core::bench::autotune::{
    AutotuneConfig, AutotuneIdentity, AutotuneOutcome, AutotuneReport, AutotuneRestoration,
};
use zensmu_core::hw::topology::CpuTopology;
use zensmu_core::transport::mock::MockTransport;
use zensmu_core::types::Codename;

fn cli(flags: &[&str]) -> Cli {
    Cli::try_parse_from(["zensmu", "autotune"].into_iter().chain(flags.iter().copied())).unwrap()
}

fn checkpoint() -> AutotuneCheckpoint {
    let topology = CpuTopology::synthetic(1, 2, 2).cores;
    let targets = topology.iter().map(|core| (core.index, core.linux_cpus[0])).collect();
    AutotuneCheckpoint::new(
        "fixture-boot".into(),
        AutotuneConfig { floor: -30, probe_secs: 1, verify_secs: 3 },
        AutotuneIdentity {
            codename: Codename::GraniteRidge,
            cpuid: None,
            smu_version: "98.79.0".into(),
            topology,
            targets,
        },
        "/fixture/driver".into(),
        [(0, -3), (1, -4)].into(),
    ).unwrap()
}

fn seed_without_lock(dir: &Path, saved: &mut AutotuneCheckpoint) {
    saved.revision = 1;
    fs::create_dir(dir).unwrap();
    fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
    let journal = dir.join("session.json");
    fs::write(&journal, serde_json::to_vec(saved).unwrap()).unwrap();
    fs::set_permissions(journal, fs::Permissions::from_mode(0o644)).unwrap();
}

fn finished(saved: &AutotuneCheckpoint) -> AutotuneReport {
    AutotuneReport {
        outcome: AutotuneOutcome::Cancelled,
        attempts: saved.attempts.clone(),
        cores: saved.cores.clone(),
        recommendation: None,
        restore_co: saved.restore_co.clone(),
        restoration: AutotuneRestoration::NotNeeded,
        error: None,
        restore_error: None,
    }
}

fn resume_with(
    cli: &Cli,
    store: &AutotuneCheckpointStore,
    output: impl Write,
    probe_hardware: impl Fn() -> Result<HardwareContext>,
) -> Result<CliOutcome> {
    let Command::Autotune(cmd) = &cli.command else { panic!("expected autotune") };
    resume(cli, &MockTransport::granite_ridge_9700x(), cmd, store, probe_hardware, output)
}

fn no_hardware() -> Result<HardwareContext> {
    panic!("this recovery path must not probe the driver")
}

#[test]
fn autotune_cli_recovery_status_reads_without_initializing_storage() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path().join("autotune");
    let store = AutotuneCheckpointStore::new(&dir);
    let cli = cli(&["--recovery-status", "--json"]);
    let mut output = Vec::new();
    status(&cli, &store, &mut output).unwrap();
    let empty: AutotuneRecoverySummary = serde_json::from_slice(&output).unwrap();
    assert_eq!(empty.state, AutotuneRecoveryState::None);
    assert!(!dir.exists());

    let mut saved = checkpoint();
    saved.cores[0].deepest_passed = Some(-12);
    saved.cores[1].deepest_passed = Some(-15);
    saved.cursor = AutotuneCursor::ProbeArmed {
        core_index: 1, last_pass: -15, first_fail: None, candidate: -20,
    };
    seed_without_lock(&dir, &mut saved);
    output.clear();
    status(&cli, &store, &mut output).unwrap();
    let summary: AutotuneRecoverySummary = serde_json::from_slice(&output).unwrap();
    assert_eq!(summary.state, AutotuneRecoveryState::Interrupted);
    let session = summary.session.unwrap();
    assert_eq!(session.session_id, saved.session_id);
    assert_eq!(session.revision, saved.revision);
    assert!(matches!(session.next, Some(AutotuneResumeStep::Search {
        core_index: 1, last_pass: -15, first_fail: Some(-20), candidate: Some(-17), ..
    })));
    assert_eq!(store.load().unwrap(), Some(saved));
    assert!(!dir.join("session.lock").exists());

    fs::write(dir.join("session.json"), "{").unwrap();
    assert!(matches!(status(&cli, &store, io::sink()), Err(Error::Serde(_))));
}

#[test]
fn autotune_cli_resume_dry_run_never_creates_the_recovery_lock() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path().join("autotune");
    let store = AutotuneCheckpointStore::new(&dir);
    let cli = cli(&["--resume", "--dry-run", "--json"]);
    assert!(matches!(resume_with(&cli, &store, io::sink(), no_hardware),
        Err(Error::InvalidInput(message)) if message.contains("no Auto Tune recovery checkpoint")));
    assert!(!dir.exists());

    let mut saved = checkpoint();
    seed_without_lock(&dir, &mut saved);
    let missing_driver = || Err(Error::DriverNotLoaded { path: "/fixture/driver".into() });
    assert!(matches!(resume_with(&cli, &store, io::sink(), missing_driver),
        Err(Error::DriverNotLoaded { .. })));
    assert!(!dir.join("session.lock").exists());
    assert_eq!(store.load().unwrap(), Some(saved));
}

#[test]
fn autotune_cli_finished_resume_requires_fresh_consent_and_emits_report_before_cleanup() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path().join("autotune");
    let store = AutotuneCheckpointStore::new(&dir);
    let mut saved = checkpoint();
    saved.cursor = AutotuneCursor::Finished { report: finished(&saved) };
    seed_without_lock(&dir, &mut saved);

    let dry = cli(&["--resume", "--dry-run", "--json"]);
    let mut output = Vec::new();
    assert!(matches!(resume_with(&dry, &store, &mut output, no_hardware), Ok(CliOutcome::Success)));
    assert!(!dir.join("session.lock").exists());
    let preview: AutotuneRecoveryPreview = serde_json::from_slice(&output).unwrap();
    let AutotuneRecoveryPreview::Finished { token, report, .. } = preview else {
        panic!("expected a saved finished report")
    };
    assert_eq!(report, finished(&saved));

    let live = cli(&["--resume", "--json", "--resume-token", &token]);
    assert!(matches!(resume_with(&live, &store, io::sink(), no_hardware),
        Err(Error::InvalidInput(message)) if message.contains("requires --yes")));
    assert!(!dir.join("session.lock").exists());

    let mut replacement = checkpoint();
    let mut replacement_report = finished(&replacement);
    replacement_report.outcome = AutotuneOutcome::Failed;
    replacement_report.error = Some("fixture: verification failed".into());
    replacement.cursor = AutotuneCursor::Finished { report: replacement_report.clone() };
    replacement.revision = saved.revision;
    let journal = dir.join("session.json");
    fs::write(&journal, serde_json::to_vec(&replacement).unwrap()).unwrap();
    let stale = cli(&["--resume", "--json", "--yes", "--resume-token", &token]);
    output.clear();
    assert!(matches!(resume_with(&stale, &store, &mut output, no_hardware),
        Err(Error::InvalidInput(message)) if message.contains("request a new recovery preview")));
    assert!(output.is_empty());
    assert_eq!(store.load().unwrap().as_ref(), Some(&replacement));

    let current = AutotuneRecoveryPreview::finished(&replacement).unwrap();
    let live = cli(&["--resume", "--json", "--yes", "--resume-token", current.token()]);
    struct BrokenOutput;
    impl Write for BrokenOutput {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> { Err(io::ErrorKind::BrokenPipe.into()) }
        fn flush(&mut self) -> io::Result<()> { Ok(()) }
    }
    assert!(resume_with(&live, &store, BrokenOutput, no_hardware).is_err());
    assert_eq!(store.load().unwrap().as_ref(), Some(&replacement));

    assert!(matches!(resume_with(&live, &store, &mut output, no_hardware), Ok(CliOutcome::ExitWithCode(1))));
    let emitted: AutotuneReport = serde_json::from_slice(&output).unwrap();
    assert_eq!(emitted, replacement_report);
    assert!(!journal.exists());
    assert!(dir.join("session.lock").exists());
}

#[test]
fn autotune_cli_discard_requires_consent_and_lock_but_can_remove_corrupt_journal() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path().join("autotune");
    let store = AutotuneCheckpointStore::new(&dir);
    let mut saved = checkpoint();
    seed_without_lock(&dir, &mut saved);
    let journal = dir.join("session.json");
    fs::write(&journal, "not valid JSON").unwrap();
    let other = dir.join("unrelated");
    fs::write(&other, "keep").unwrap();

    let missing_yes = cli(&["--discard-recovery", "--json"]);
    assert!(matches!(discard(&missing_yes, &store),
        Err(Error::InvalidInput(message)) if message.contains("requires --yes")));
    assert!(!dir.join("session.lock").exists());

    // The handler must fail closed even if global dry-run bypasses subcommand validation.
    let mut live = cli(&["--discard-recovery", "--yes", "--quiet"]);
    live.dry_run = true;
    assert!(matches!(discard(&live, &store), Err(Error::InvalidInput(_))));
    assert!(!dir.join("session.lock").exists());
    live.dry_run = false;
    let owner = store.try_lock().unwrap();
    assert!(matches!(discard(&live, &store), Err(Error::LockFailed { .. })));
    assert_eq!(fs::read_to_string(&journal).unwrap(), "not valid JSON");
    drop(owner);

    assert!(matches!(discard(&live, &store), Ok(CliOutcome::Success)));
    assert!(!journal.exists());
    assert!(dir.join("session.lock").exists());
    assert_eq!(fs::read_to_string(other).unwrap(), "keep");
}

#[test]
fn autotune_cli_resume_cannot_override_the_system_boot_guard() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path().join("autotune");
    let store = AutotuneCheckpointStore::new(&dir);
    let cli = cli(&["--resume", "--yes", "--guard-path", "/fixture/guard"]);
    assert!(matches!(resume_with(&cli, &store, io::sink(), no_hardware),
        Err(Error::InvalidInput(message)) if message.contains("system boot guard")));
    assert!(!dir.exists());
}
