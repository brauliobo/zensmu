use super::bench::parse_core_selection;
use super::info::render_manpage_bytes;
use super::mutation::{capture_and_store_snapshots, LastStatePolicy};
use super::{
    profile::{cmd_profile, cmd_profile_with_checkpoint_store},
    tuning::{cmd_apu, cmd_pbo, cmd_shaper},
};
use crate::commands::{Cli, Command};
use clap::Parser;
use std::{fs, path::Path};
use std::sync::atomic::{AtomicBool, Ordering};
use zensmu_core::error::{Error, Result, SmuStatus};
use zensmu_core::hw::identity::detect_hardware;
use zensmu_core::ops::pm_table::read_telemetry;
use zensmu_core::safety::autotune_checkpoint::AutotuneCheckpointStore;
use zensmu_core::safety::snapshot::SnapshotStore;
use zensmu_core::transport::mock::MockTransport;
use zensmu_core::transport::{DriverSysfsInfo, MailboxResponse, SmuTransport};
use zensmu_core::types::{Mailbox, SmuArgs};

#[test]
fn autotune_requires_last_state_even_if_boot_baseline_can_be_saved() {
    let state = tempfile::tempdir().unwrap();
    let store = SnapshotStore::new(state.path().to_path_buf());
    let last_state = store.last_state_path();
    std::fs::create_dir(&last_state).unwrap();
    let cli = Cli::parse_from(["zensmu", "sweep"]);
    let transport = MockTransport::granite_ridge_9700x();
    let hw = detect_hardware(&transport, false).unwrap();

    let err = capture_and_store_snapshots(&cli, &transport, &hw, &store, LastStatePolicy::Required)
        .unwrap_err();
    match err {
        Error::Io { path, .. } => assert_eq!(std::path::Path::new(&path), last_state.as_path()),
        err => panic!("expected last-state persistence error, got {err}"),
    }
    let boot = store.load_boot_baseline().unwrap().unwrap();
    let best_effort =
        capture_and_store_snapshots(&cli, &transport, &hw, &store, LastStatePolicy::BestEffort)
            .unwrap();
    assert_eq!(best_effort.co_per_core, boot.co_per_core);

    let history = transport.history();
    let co_setters = [
        hw.capabilities.set_co_per_core,
        hw.capabilities.set_co_all_cores,
    ];
    for spec in co_setters
        .into_iter()
        .flatten()
        .flat_map(|dual| [Some(dual.primary), dual.fallback])
        .flatten()
    {
        assert!(!history
            .iter()
            .any(|cmd| cmd.mailbox == spec.mailbox && cmd.opcode == spec.opcode));
    }
}

fn guarded_profile_apply_cli(dir: &Path) -> Cli {
    let profile = dir.join("profile.toml");
    fs::write(
        &profile,
        "schema = 1\n[target]\ncodename = 'granite-ridge'\n[pbo]\nppt_w = 100\n",
    )
    .unwrap();
    Cli::try_parse_from([
        "zensmu",
        "--no-cpuid-check",
        "--yes",
        "--state-dir",
        dir.join("snapshots").to_str().unwrap(),
        "--guard-path",
        dir.join("applying.lock").to_str().unwrap(),
        "profile",
        "apply",
        profile.to_str().unwrap(),
        "--boot-guard",
        "--settle-secs",
        "1",
    ])
    .unwrap()
}

#[test]
fn guarded_profile_apply_rejects_an_active_autotune_before_touching_the_boot_guard() {
    let dir = tempfile::tempdir().unwrap();
    let mut cli = guarded_profile_apply_cli(dir.path());
    let Command::Profile { action } = &cli.command else {
        panic!("expected profile command")
    };
    let checkpoint_store = || AutotuneCheckpointStore::new(dir.path().join("autotune"));
    let owner = checkpoint_store();
    let _active_autotune = owner.try_lock().unwrap();
    let mock = MockTransport::granite_ridge_9700x();

    cli.dry_run = true;
    assert!(matches!(
        cmd_profile_with_checkpoint_store(&cli, &mock, action, checkpoint_store).unwrap(),
        super::CliOutcome::Success
    ));

    let guard = dir.path().join("applying.lock");
    let sentinel = "existing boot guard";
    fs::write(&guard, sentinel).unwrap();
    cli.dry_run = false;
    let Err(err) = cmd_profile_with_checkpoint_store(&cli, &mock, action, checkpoint_store) else {
        panic!("guarded apply must yield to active Auto Tune")
    };
    assert!(
        matches!(&err, Error::LockFailed { reason, .. }
            if reason.contains("another Auto Tune or guarded profile apply is running")),
        "{err}"
    );
    assert_eq!(fs::read_to_string(guard).unwrap(), sentinel);
    assert!(!dir.path().join("snapshots").exists());
    let hw = detect_hardware(&mock, false).unwrap();
    assert_eq!(read_telemetry(&mock, &hw).unwrap().ppt_limit_w, Some(88.0));
}

#[test]
fn confirming_a_profile_keeps_the_boot_guard_for_the_settle_period() {
    use std::{
        process,
        time::{Duration, Instant},
    };

    const CHILD: &str = "ZENSMU_TEST_CONFIRMED_BOOT_GUARD";
    if let Ok(answer) = std::env::var(CHILD) {
        let dir = tempfile::tempdir().unwrap();
        let guard = dir.path().join("applying.lock");
        let mut cli = guarded_profile_apply_cli(dir.path());
        cli.confirm_within = Some("5s".into());
        let Command::Profile { action } = &cli.command else {
            panic!("expected profile command")
        };
        let mock = MockTransport::granite_ridge_9700x();
        let start = Instant::now();
        let result = cmd_profile_with_checkpoint_store(&cli, &mock, action, || {
            AutotuneCheckpointStore::new(dir.path().join("autotune"))
        })
        .unwrap();
        let expected = if answer == "y" {
            assert!(matches!(result, super::CliOutcome::Success));
            assert!(
                start.elapsed() >= Duration::from_secs(1),
                "guard disarmed immediately after confirmation"
            );
            100.0
        } else {
            assert!(matches!(result, super::CliOutcome::ExitWithCode(1)));
            88.0
        };
        let hw = detect_hardware(&mock, false).unwrap();
        assert_eq!(
            read_telemetry(&mock, &hw).unwrap().ppt_limit_w,
            Some(expected)
        );
        assert!(!guard.exists());
        return;
    }

    // The test runner shares stdin between tests; give this invocation its own confirmation.
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("answer");
    for answer in ["y", "n"] {
        fs::write(&input, format!("{answer}\n")).unwrap();
        let child = process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "handlers::tests::confirming_a_profile_keeps_the_boot_guard_for_the_settle_period",
                "--nocapture",
            ])
            .env(CHILD, answer)
            .stdin(fs::File::open(&input).unwrap())
            .output()
            .unwrap();
        assert!(
            child.status.success(),
            "{}",
            String::from_utf8_lossy(&child.stderr)
        );
    }
}

#[test]
fn shaper_preview_needs_live_margins_only_for_unspecified_bands() {
    let mock = MockTransport::granite_ridge_9700x();
    let getter = detect_hardware(&mock, false)
        .unwrap()
        .capabilities
        .get_curve_shaper
        .unwrap();
    mock.set_reject_opcode(getter.opcode, SmuStatus::Failed);
    for (temps, complete) in [("low=-4", false), ("all=-4,high=-2", true)] {
        let cli = Cli::parse_from([
            "zensmu",
            "--no-cpuid-check",
            "--dry-run",
            "shaper",
            "set",
            "--freq",
            "high",
            "--temp",
            temps,
        ]);
        let Command::Shaper { action } = &cli.command else {
            panic!("expected shaper command")
        };
        let start = mock.history().len();
        assert_eq!(cmd_shaper(&cli, &mock, action).is_ok(), complete);
        if complete {
            assert_eq!(mock.history().len(), start);
        }
    }
}

#[test]
fn timed_confirmation_refuses_strix_co_without_a_rollback_baseline() {
    struct StrixFixture(MockTransport);

    impl SmuTransport for StrixFixture {
        fn read_info(&self) -> Result<DriverSysfsInfo> {
            let mut info = self.0.read_info()?;
            info.codename_id = zensmu_core::types::Codename::StrixPoint as u32;
            info.has_pm_table = false;
            Ok(info)
        }

        fn read_pm_table(&self) -> Result<Vec<u8>> {
            self.0.read_pm_table()
        }

        fn send_command(
            &self,
            mailbox: Mailbox,
            opcode: u32,
            args: SmuArgs,
            rsp: Option<u32>,
        ) -> Result<MailboxResponse> {
            self.0.send_command(mailbox, opcode, args, rsp)
        }

        fn read_smn(&self, address: u32) -> Result<u32> {
            self.0.read_smn(address)
        }
    }

    let transport = StrixFixture(MockTransport::phoenix_apu());
    let state = tempfile::tempdir().unwrap();
    let run = |timed: bool| {
        let mut args = vec![
            "zensmu",
            "--no-cpuid-check",
            "--yes",
            "--state-dir",
            state.path().to_str().unwrap(),
            "co",
            "set",
            "--all",
            "-5",
        ];
        if timed {
            args.extend(["--confirm-within", "1s"]);
        }
        let cli = Cli::try_parse_from(args).unwrap();
        let Command::Co { action } = &cli.command else {
            panic!("expected CO command")
        };
        super::tuning::cmd_co(&cli, &transport, action)
    };
    let Err(error) = run(true) else {
        panic!("timed confirmation requires a rollback baseline")
    };
    assert!(error.to_string().contains("automatic rollback"), "{error}");
    let is_co_write = |operation: &zensmu_core::transport::mock::RecordedCommand| {
        operation.opcode == 0x4C || operation.opcode == 0x5D
    };
    assert!(!transport.0.history().iter().any(is_co_write));

    assert!(matches!(run(false), Ok(super::CliOutcome::Success)));
    assert!(transport.0.history().iter().any(is_co_write));
}

#[test]
fn timed_confirmation_rolls_back_after_a_partial_curve_apply() {
    let transport = MockTransport::phoenix_apu();
    transport.set_reject_opcode(0x1F, SmuStatus::Failed);
    let hw = detect_hardware(&transport, false).unwrap();
    let state = tempfile::tempdir().unwrap();
    let cli = Cli::try_parse_from([
        "zensmu",
        "--no-cpuid-check",
        "--yes",
        "--state-dir",
        state.path().to_str().unwrap(),
        "--confirm-within",
        "1s",
        "co",
        "set",
        "--core",
        "0=-5",
        "--igpu=-3",
    ])
    .unwrap();
    let Command::Co { action } = &cli.command else {
        panic!("expected CO command")
    };
    let Err(error) = super::tuning::cmd_co(&cli, &transport, action) else {
        panic!("iGPU write must fail")
    };
    let message = error.to_string();
    assert!(
        message.contains("0x1F") && message.contains("restored previous settings"),
        "{message}"
    );
    let changes: Vec<_> = transport
        .history()
        .into_iter()
        .filter(|op| op.opcode == 0x53 && op.mailbox == Mailbox::Rsmu)
        .map(|op| op.args[0] as u16 as i16)
        .collect();
    assert_eq!(changes, [-5, 0]);
    let after = zensmu_core::ops::co::get_co(&transport, &hw).unwrap();
    assert!(after.cores.iter().all(|core| core.margin == 0));
}

#[test]
fn parse_core_selection_supports_lists_ranges_and_deduplication() {
    assert_eq!(
        parse_core_selection("0,1,4..7", 8).unwrap(),
        vec![0, 1, 4, 5, 6, 7]
    );
    assert_eq!(
        parse_core_selection("2..=4,3,0-1", 8).unwrap(),
        vec![2, 3, 4, 0, 1]
    );
    assert_eq!(parse_core_selection(" 5 ", 8).unwrap(), vec![5]);

    assert!(matches!(
        parse_core_selection("8", 8),
        Err(Error::OutOfBounds { .. })
    ));
    assert!(matches!(
        parse_core_selection("4..2", 8),
        Err(Error::InvalidInput(_))
    ));
    assert!(matches!(
        parse_core_selection("", 8),
        Err(Error::InvalidInput(_))
    ));
    assert!(matches!(
        parse_core_selection("0,,2", 8),
        Err(Error::InvalidInput(_))
    ));
    assert!(matches!(
        parse_core_selection("abc", 8),
        Err(Error::InvalidInput(_))
    ));
}

#[test]
fn render_manpage_produces_valid_roff_output() {
    let bytes = render_manpage_bytes().unwrap();
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.contains(".TH zensmu 1"), "{text}");
    assert!(text.contains("test"), "{text}");
    assert!(text.contains("export"), "{text}");
    assert!(text.contains("manpage"), "{text}");
}

#[test]
fn failed_apu_batch_restores_the_fast_limit() {
    let mock = LimitFaults::new(false);
    let hw = detect_hardware(&mock, false).unwrap();
    let err = run_failed_apu_batch(&mock);

    let after = read_telemetry(&mock, &hw).unwrap();
    assert_eq!(after.ppt_limit_w, Some(45.0), "{err}");
    assert_eq!(after.slow_limit_w, Some(35.0));
    assert_eq!(after.tctl_limit_c, Some(85.0));
    assert_eq!(fast_write_args(&mock), vec![50_000, 45_000]);
    assert!(err.to_string().contains("0x33"), "{err}");
}

#[test]
fn failed_apu_batch_does_not_guess_unknown_limits() {
    let mut mock = LimitFaults::new(false);
    mock.backend.info.pm_table_version = Some(0xFFFF);

    let err = run_failed_apu_batch(&mock);

    assert_eq!(fast_write_args(&mock), vec![50_000]);
    let Error::LimitApplyFailed { source, recovery } = err else {
        panic!("missing rollback status");
    };
    assert!(matches!(*source, Error::SmuRejected { opcode: 0x33, .. }));
    assert!(
        recovery.contains("could not verify: Fast PPT, Slow PPT"),
        "{recovery}"
    );
}

fn run_failed_apu_batch(mock: &LimitFaults) -> Error {
    let temp = tempfile::tempdir().unwrap();
    let cli = Cli::try_parse_from([
        "zensmu",
        "--no-cpuid-check",
        "--yes",
        "--state-dir",
        temp.path().to_str().unwrap(),
        "apu",
        "set",
        "--fast",
        "50",
        "--slow",
        "40",
    ])
    .unwrap();
    let Command::Apu { action } = &cli.command else {
        panic!("expected apu command")
    };
    let Err(err) = cmd_apu(&cli, mock, action) else {
        panic!("Slow write must fail")
    };
    err
}

fn fast_write_args(mock: &LimitFaults) -> Vec<u32> {
    mock.backend
        .history()
        .into_iter()
        .filter(|command| command.mailbox == Mailbox::Mp1 && command.opcode == 0x15)
        .map(|command| command.args[0])
        .collect()
}

#[test]
fn failed_pbo_batch_restores_the_ppt_limit() {
    let temp = tempfile::tempdir().unwrap();
    let cli = Cli::try_parse_from([
        "zensmu",
        "--no-cpuid-check",
        "--yes",
        "--state-dir",
        temp.path().to_str().unwrap(),
        "pbo",
        "set",
        "--ppt",
        "100",
        "--tctl",
        "85",
    ])
    .unwrap();
    let Command::Pbo { action } = &cli.command else {
        panic!("expected pbo command")
    };
    let mock = MockTransport::granite_ridge_9700x();
    let hw = detect_hardware(&mock, false).unwrap();
    mock.set_reject_opcode(0x59, SmuStatus::Failed);
    mock.set_reject_opcode(0x3F, SmuStatus::Failed);

    let Err(err) = cmd_pbo(&cli, &mock, action) else {
        panic!("Tctl write must fail")
    };

    let after = read_telemetry(&mock, &hw).unwrap();
    assert_eq!(after.ppt_limit_w, Some(88.0), "{err}");
    assert_eq!(after.tctl_limit_c, Some(95.0));
    assert!(
        err.to_string().contains("restored previous limits"),
        "{err}"
    );
}

#[test]
fn failed_profile_restores_pbo_and_apu_limits() {
    check_failed_profile(false);
}

#[test]
fn failed_profile_restores_fast_even_if_tctl_rollback_fails() {
    check_failed_profile(true);
}

fn check_failed_profile(reject_tctl_restore: bool) {
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path().join("limits.toml");
    std::fs::write(
        &profile,
        r#"
schema = 1
[target]
codename = "phoenix"
[pbo]
tctl_c = 80
[apu]
fast_w = 50
slow_w = 40
"#,
    )
    .unwrap();
    let cli = Cli::try_parse_from([
        "zensmu",
        "--no-cpuid-check",
        "--yes",
        "--state-dir",
        temp.path().to_str().unwrap(),
        "profile",
        "apply",
        profile.to_str().unwrap(),
    ])
    .unwrap();
    let Command::Profile { action } = &cli.command else {
        panic!("expected profile command")
    };
    let mock = LimitFaults::new(reject_tctl_restore);
    let hw = detect_hardware(&mock, false).unwrap();

    let Err(err) = cmd_profile(&cli, &mock, action) else {
        panic!("Slow write must fail")
    };

    let after = read_telemetry(&mock, &hw).unwrap();
    assert_eq!(
        after.tctl_limit_c,
        Some(if reject_tctl_restore { 80.0 } else { 85.0 })
    );
    assert_eq!(after.ppt_limit_w, Some(45.0), "{err}");
    assert_eq!(after.slow_limit_w, Some(35.0));
    assert!(err.to_string().contains("0x33"), "{err}");
    assert!(
        err.suggests_report(),
        "wrapped SmuRejected should suggest report"
    );
    assert!(
        err.report_hint().is_some(),
        "wrapped SmuRejected should keep report hint"
    );
    if reject_tctl_restore {
        assert!(err.to_string().contains("Tctl"), "{err}");
        assert!(err.to_string().contains("FAILED"), "{err}");
        assert!(
            !err.to_string().contains("could not verify Tctl"),
            "already-failed restore should not be reported twice: {err}"
        );
    }
}

#[test]
fn failed_profile_with_curve_settings_notes_curve_settings_not_rolled_back() {
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path().join("co_and_limits.toml");
    std::fs::write(
        &profile,
        r#"
schema = 1
[target]
codename = "granite-ridge"
[curve_optimizer]
all = -10
[pbo]
ppt_w = 100
tctl_c = 85
"#,
    )
    .unwrap();
    let cli = Cli::try_parse_from([
        "zensmu",
        "--no-cpuid-check",
        "--yes",
        "--state-dir",
        temp.path().to_str().unwrap(),
        "profile",
        "apply",
        profile.to_str().unwrap(),
    ])
    .unwrap();
    let Command::Profile { action } = &cli.command else {
        panic!("expected profile command")
    };
    let mock = MockTransport::granite_ridge_9700x();
    mock.set_reject_opcode(0x59, SmuStatus::Failed);
    mock.set_reject_opcode(0x3F, SmuStatus::Failed);

    let Err(err) = cmd_profile(&cli, &mock, action) else {
        panic!("Tctl write must fail")
    };

    assert!(
        err.to_string().contains("restored previous limits"),
        "{err}"
    );
    assert!(
        err.to_string().contains("not rolled back: curve settings"),
        "{err}"
    );
}

struct LimitFaults {
    backend: MockTransport,
    stale_table: Vec<u8>,
    stale_once: AtomicBool,
    reject_tctl_restore: bool,
}

impl LimitFaults {
    fn new(reject_tctl_restore: bool) -> Self {
        let backend = MockTransport::phoenix_apu();
        backend.set_reject_opcode(0x16, SmuStatus::Failed);
        backend.set_reject_opcode(0x33, SmuStatus::Failed);
        let stale_table = backend.read_pm_table().unwrap();
        Self {
            backend,
            stale_table,
            stale_once: AtomicBool::new(false),
            reject_tctl_restore,
        }
    }
}

impl SmuTransport for LimitFaults {
    fn read_info(&self) -> Result<DriverSysfsInfo> {
        self.backend.read_info()
    }

    fn read_pm_table(&self) -> Result<Vec<u8>> {
        if self.stale_once.swap(false, Ordering::SeqCst) {
            return Ok(self.stale_table.clone());
        }
        self.backend.read_pm_table()
    }

    fn send_command(
        &self,
        mailbox: Mailbox,
        opcode: u32,
        args: SmuArgs,
        verify: Option<u32>,
    ) -> Result<MailboxResponse> {
        if opcode == 0x33 {
            self.stale_once.store(true, Ordering::SeqCst);
            if self.reject_tctl_restore {
                self.backend.set_reject_opcode(0x19, SmuStatus::Failed);
                self.backend.set_reject_opcode(0x37, SmuStatus::Failed);
            }
        }
        self.backend.send_command(mailbox, opcode, args, verify)
    }

    fn read_smn(&self, addr: u32) -> Result<u32> {
        self.backend.read_smn(addr)
    }
}

#[test]
fn closed_confirmation_pipe_uses_any_final_answer_or_rejects_immediately() {
    use super::mutation::{poll_confirmation, ConfirmOutcome};
    use std::io::{pipe, Write};

    for (answer, expected) in [
        ("", ConfirmOutcome::InputUnavailable),
        ("\n", ConfirmOutcome::Confirmed),
        ("y\n", ConfirmOutcome::Confirmed),
        ("YES", ConfirmOutcome::Confirmed),
        ("n\n", ConfirmOutcome::Rejected),
    ] {
        let (mut reader, mut writer) = pipe().unwrap();
        writer.write_all(answer.as_bytes()).unwrap();
        drop(writer);
        assert_eq!(poll_confirmation(&mut reader), Some(expected), "{answer:?}");
    }
}

#[test]
fn interrupted_confirmation_input_retries_but_fatal_io_errors_roll_back() {
    use super::mutation::ConfirmOutcome;

    for (errno, expected) in [
        (libc::EINTR, None),
        (libc::EIO, Some(ConfirmOutcome::InputUnavailable)),
    ] {
        assert_eq!(
            ConfirmOutcome::from_input_error(std::io::Error::from_raw_os_error(errno)),
            expected
        );
    }
}
