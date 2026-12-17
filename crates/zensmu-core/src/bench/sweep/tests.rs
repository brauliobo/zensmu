use super::*;
use crate::bench::BenchWorkload;
use crate::hw::identity::HardwareContext;
use crate::hw::profiles::capabilities_for;
use crate::hw::topology::CpuTopology;
use crate::ops::co;
use crate::transport::mock::MockTransport;
use crate::transport::SmuTransport;
use crate::types::Codename;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

fn mock_hw(codename: Codename, transport: &MockTransport) -> HardwareContext {
    let driver = transport.read_info().unwrap();
    let topology = CpuTopology::synthetic(1, 8, 2);
    HardwareContext {
        driver,
        codename,
        cpuid: None,
        topology,
        capabilities: capabilities_for(codename).unwrap(),
    }
}

#[test]
fn parses_and_generates_co_step_sequences() {
    assert_eq!(
        parse_co_steps("0,-10,-15,-20,-25,-30").unwrap(),
        vec![0, -10, -15, -20, -25, -30]
    );
    assert_eq!(parse_co_steps(" -5 , -15 ").unwrap(), vec![-5, -15]);
    assert!(parse_co_steps("").is_err());
    assert!(parse_co_steps("0,-10,-10").is_err());
    assert!(parse_co_steps("0,abc").is_err());

    assert_eq!(build_co_range(0, -30, 10).unwrap(), vec![0, -10, -20, -30]);
    assert_eq!(build_co_range(0, -30, -10).unwrap(), vec![0, -10, -20, -30]);
    // Non-divisible endpoint is included cleanly
    assert_eq!(build_co_range(0, -25, 10).unwrap(), vec![0, -10, -20, -25]);
    assert_eq!(build_co_range(-10, -10, 5).unwrap(), vec![-10]);
    assert!(build_co_range(0, -30, 0).is_err());
}

#[test]
fn default_co_steps_respects_cpu_soft_floor() {
    let t_gr = MockTransport::granite_ridge_9700x();
    let hw_gr = mock_hw(Codename::GraniteRidge, &t_gr);
    assert_eq!(default_co_steps(&hw_gr), vec![0, -10, -15, -20, -25, -30]);

    let hw_vm = mock_hw(Codename::Vermeer, &t_gr);
    assert_eq!(default_co_steps(&hw_vm), vec![0, -10, -15, -20, -25]);
}

#[test]
fn validate_sweep_config_checks_co_bounds_and_inputs() {
    let transport = MockTransport::granite_ridge_9700x();
    let hw = mock_hw(Codename::GraniteRidge, &transport);

    let cfg = SweepConfig {
        steps: vec![0, -15, -30],
        workload: SweepWorkload::BuiltIn {
            workload: BenchWorkload::Mixed,
            duration_secs: 5,
            threads: Some(2),
        },
        sample_interval_ms: 200,
        cooldown_secs: 0,
        allow_extreme: false,
        inherit_cmd_output: false,
        per_core: false,
        refine_step_one: false,
        soak: false,
        memory_percent: None,
    };
    let ops = validate_sweep_config(&transport, &cfg, &hw).unwrap();
    assert_eq!(ops.len(), 3);

    // Beyond soft floor (-35) fails without allow_extreme
    let mut extreme = cfg.clone();
    extreme.steps = vec![0, -40];
    assert!(matches!(
        validate_sweep_config(&transport, &extreme, &hw),
        Err(Error::ExtremeValueBlocked { .. })
    ));
    extreme.allow_extreme = true;
    assert_eq!(
        validate_sweep_config(&transport, &extreme, &hw)
            .unwrap()
            .len(),
        2
    );

    // Empty shell command rejected
    let mut empty_cmd = cfg;
    empty_cmd.workload = SweepWorkload::ShellCommand {
        command: "   ".into(),
    };
    assert!(matches!(
        validate_sweep_config(&transport, &empty_cmd, &hw),
        Err(Error::InvalidInput(_))
    ));
}

#[test]
fn run_undervolt_sweep_builtin_workload_with_mock_transport() {
    let transport = MockTransport::granite_ridge_9700x();
    let hw = mock_hw(Codename::GraniteRidge, &transport);

    let cfg = SweepConfig {
        steps: vec![0, -15],
        workload: SweepWorkload::BuiltIn {
            workload: BenchWorkload::Integer,
            duration_secs: 1,
            threads: Some(2),
        },
        sample_interval_ms: 200,
        cooldown_secs: 0,
        allow_extreme: false,
        inherit_cmd_output: false,
        per_core: false,
        refine_step_one: false,
        soak: false,
        memory_percent: None,
    };
    let stop = Arc::new(AtomicBool::new(false));
    let mut progress_count = 0usize;

    let report = run_undervolt_sweep(&transport, &hw, &cfg, &stop, |_| {
        progress_count += 1;
    })
    .unwrap();

    assert_eq!(report.results.len(), 2);
    assert!(progress_count >= 2);
    assert_eq!(report.results[0].co_margin, 0);
    assert_eq!(report.results[1].co_margin, -15);
    assert!(report.results[0].iterations.unwrap_or(0) > 0);
    assert_eq!(report.results[0].peak_temp_c, Some(54.2));
    assert_eq!(report.results[0].avg_temp_c, Some(54.2));
    assert_eq!(report.results[0].peak_power_w, Some(42.5));

    // Verify last applied CO margin reached the mock transport
    let co_snap = co::get_co(&transport, &hw).unwrap();
    assert!(co_snap.cores.iter().all(|c| c.margin == -15));

    if report
        .results
        .iter()
        .all(|r| r.status == SweepStepStatus::Passed)
    {
        assert!(report.passed);
        assert_eq!(report.last_passed_co, Some(-15));
    }
}

#[test]
fn run_undervolt_sweep_custom_command_stops_on_nonzero_exit() {
    let transport = MockTransport::granite_ridge_9700x();
    let hw = mock_hw(Codename::GraniteRidge, &transport);

    // Passes at CO 0 and -10, fails at CO -20, should never run -30.
    let cfg = SweepConfig {
        steps: vec![0, -10, -20, -30],
        workload: SweepWorkload::ShellCommand {
            command: r#"test "$ZENSMU_SWEEP_CO" != "-20" || { echo "simulated instability" >&2; exit 2; }"#.into(),
        },
        sample_interval_ms: 100,
        cooldown_secs: 0,
        allow_extreme: false,
        inherit_cmd_output: false,
        per_core: false,
        refine_step_one: false,
        soak: false,
        memory_percent: None,
    };
    let stop = Arc::new(AtomicBool::new(false));
    let report = run_undervolt_sweep(&transport, &hw, &cfg, &stop, |_| {}).unwrap();

    assert!(!report.passed);
    assert_eq!(report.results.len(), 3);
    assert_eq!(report.results[0].co_margin, 0);
    assert_eq!(report.results[1].co_margin, -10);
    assert_eq!(report.results[2].co_margin, -20);
    assert_eq!(report.results[2].status, SweepStepStatus::FailedCommand);
    assert_eq!(report.results[2].exit_code, Some(2));
    assert!(report.results[2]
        .error
        .as_deref()
        .is_some_and(|e| e.contains("simulated instability")));
    if report.results[1].status == SweepStepStatus::Passed {
        assert_eq!(report.last_passed_co, Some(-10));
    }
}

#[test]
fn format_sweep_markdown_renders_comparison_table() {
    let report = SweepReport {
        cpu_brand: Some("AMD Ryzen 9 9950X3D 16-Core Processor".into()),
        codename: "Granite Ridge (Zen 5 Desktop)".into(),
        workload_label: "stress-ng --cpu 0 --timeout 60s --verify".into(),
        total_duration_secs: 185.4,
        passed: true,
        cancelled: false,
        dmesg_readable: true,
        last_passed_co: Some(-30),
        per_core: false,
        recommended_per_core: std::collections::BTreeMap::new(),
        soak_stable_secs: None,
        baseline_perf_iter_s: None,
        final_perf_iter_s: None,
        perf_delta_pct: None,
        restored_state: Some("restored pre-sweep CO snapshot".into()),
        results: vec![
            SweepStepResult {
                step_index: 1,
                co_margin: 0,
                status: SweepStepStatus::Passed,
                exit_code: Some(0),
                duration_secs: 60.1,
                iterations: None,
                peak_temp_c: Some(82.0),
                avg_temp_c: Some(80.3),
                peak_all_core_mhz: Some(5020.0),
                avg_all_core_mhz: Some(4960.0),
                peak_power_w: Some(200.0),
                avg_power_w: Some(196.4),
                mce_delta_corrected: 0,
                mce_delta_uncorrected: 0,
                new_mce_lines: Vec::new(),
                error: None,
            },
            SweepStepResult {
                step_index: 2,
                co_margin: -30,
                status: SweepStepStatus::Passed,
                exit_code: Some(0),
                duration_secs: 60.0,
                iterations: None,
                peak_temp_c: Some(77.0),
                avg_temp_c: Some(76.7),
                peak_all_core_mhz: Some(5260.0),
                avg_all_core_mhz: Some(5202.0),
                peak_power_w: Some(199.5),
                avg_power_w: Some(194.0),
                mce_delta_corrected: 0,
                mce_delta_uncorrected: 0,
                new_mce_lines: Vec::new(),
                error: None,
            },
        ],
    };

    let md = format_sweep_markdown(&report);
    assert!(md.contains("### Undervolt Sweep — AMD Ryzen 9 9950X3D 16-Core Processor"));
    assert!(md.contains("| CO (all-core) | Status | Tctl peak / avg | Avg all-core clock | PPT peak / avg | Duration | MCEs |"));
    assert!(md.contains(
        "| 0 (stock) | pass | 82.0 / 80.3 °C | 4960 MHz | 200.0 / 196.4 W | 60.1s | 0 |"
    ));
    assert!(md.contains("| -30 | pass | 77.0 / 76.7 °C | 5202 MHz | 199.5 / 194.0 W | 60.0s | 0 |"));
    assert!(md.contains("Deepest passing CO:** `-30`"));
}

#[test]
fn successful_workload_does_not_mask_failed_recovery() {
    use crate::{
        session::{capture_snapshot, ConfirmationRollback},
        SmuStatus,
    };
    let mock = MockTransport::granite_ridge_9700x();
    let hw = mock_hw(Codename::GraniteRidge, &mock);
    let config = SweepConfig {
        steps: vec![-5],
        workload: SweepWorkload::Command {
            program: "true".into(),
            args: vec![],
        },
        sample_interval_ms: 100,
        cooldown_secs: 0,
        allow_extreme: false,
        inherit_cmd_output: false,
        per_core: false,
        refine_step_one: false,
        soak: false,
        memory_percent: None,
    };
    let before = capture_snapshot(&mock, &hw).unwrap();
    let planned = validate_sweep_config(&mock, &config, &hw).unwrap();
    let rollback = ConfirmationRollback::plan(&hw, &before, &planned).unwrap();
    let mut report = run_undervolt_sweep(
        &mock,
        &hw,
        &config,
        &Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .unwrap();
    assert!(report.passed);
    let restore_op = hw.capabilities.set_co_per_core.unwrap();
    mock.set_reject_opcode(restore_op.primary.opcode, SmuStatus::Failed);
    if let Some(fallback) = restore_op.fallback {
        mock.set_reject_opcode(fallback.opcode, SmuStatus::Failed);
    }
    assert!(!finish_sweep(
        &mock,
        &hw,
        &mut report,
        false,
        false,
        &rollback
    ));
    assert!(!report.passed);
    assert!(report.restored_state.unwrap().contains("failed to restore"));
}

#[test]
fn inherited_tostop_terminal_rejects_external_sweep_before_any_write() {
    use std::{
        fs::File,
        io,
        mem::MaybeUninit,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::process::CommandExt,
        },
        process::Command,
    };

    const CHILD: &str = "ZENSMU_TEST_INHERITED_TOSTOP";
    if std::env::var_os(CHILD).is_some() {
        let mock = MockTransport::granite_ridge_9700x();
        let hw = mock_hw(Codename::GraniteRidge, &mock);
        let mut cfg = SweepConfig {
            steps: vec![-5],
            workload: SweepWorkload::Command {
                program: "true".into(),
                args: vec![],
            },
            sample_interval_ms: 100,
            cooldown_secs: 0,
            allow_extreme: false,
            inherit_cmd_output: true,
            per_core: false,
            refine_step_one: false,
            soak: false,
            memory_percent: None,
        };
        let err = run_undervolt_sweep(&mock, &hw, &cfg, &Arc::new(AtomicBool::new(false)), |_| {})
            .unwrap_err();
        assert!(err.to_string().contains("TOSTOP"));
        assert!(mock.history().is_empty());
        cfg.inherit_cmd_output = false;
        validate_sweep_config(&mock, &cfg, &hw).unwrap();
        return;
    }

    let (mut master, mut slave) = (-1, -1);
    // SAFETY: openpty returns two new owned descriptors, with default terminal settings.
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
            )
        },
        0
    );
    let (_master, slave) = unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) };
    let mut modes = MaybeUninit::uninit();
    assert_eq!(
        unsafe { libc::tcgetattr(slave.as_raw_fd(), modes.as_mut_ptr()) },
        0
    );
    let mut modes = unsafe { modes.assume_init() };
    modes.c_lflag |= libc::TOSTOP;
    assert_eq!(
        unsafe { libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &modes) },
        0
    );
    let mut child = Command::new(std::env::current_exe().unwrap());
    child.args(["--exact", "bench::sweep::tests::inherited_tostop_terminal_rejects_external_sweep_before_any_write", "--nocapture"])
        .env(CHILD,"1").stdin(slave.try_clone().unwrap()).stdout(slave);
    // SAFETY: only session/terminal syscalls run between fork and exec.
    unsafe {
        child.pre_exec(|| {
            if libc::setsid() < 0 || libc::ioctl(libc::STDIN_FILENO, libc::TIOCSCTTY, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    assert!(child.status().unwrap().success());
}

#[test]
fn a_launcher_must_wait_for_its_workload_before_its_step_can_pass() {
    use std::{sync::mpsc, thread, time::Duration};

    let mock = MockTransport::granite_ridge_9700x();
    let hw = mock_hw(Codename::GraniteRidge, &mock);
    for (command, expected, issue) in [
        ("true", SweepStepStatus::Passed, ""),
        ("sleep .1 & wait", SweepStepStatus::Passed, ""),
        (
            "sleep 10 & exit 0",
            SweepStepStatus::FailedCommand,
            "unfinished workload",
        ),
        (
            "trap '' HUP; sleep 10 & kill -STOP $!; exit 0",
            SweepStepStatus::FailedCommand,
            "unfinished workload",
        ),
    ] {
        let config = SweepConfig {
            steps: vec![-5],
            workload: SweepWorkload::ShellCommand {
                command: command.into(),
            },
            sample_interval_ms: 100,
            cooldown_secs: 0,
            allow_extreme: false,
            inherit_cmd_output: false,
            per_core: false,
            refine_step_one: false,
            soak: false,
            memory_percent: None,
        };
        let stop = Arc::new(AtomicBool::new(false));
        let timeout_stop = stop.clone();
        let (done, receiver) = mpsc::channel();
        let watchdog = thread::spawn(move || {
            if receiver.recv_timeout(Duration::from_secs(3)).is_err() {
                timeout_stop.store(true, std::sync::atomic::Ordering::Release);
            }
        });
        let result = run_undervolt_sweep(&mock, &hw, &config, &stop, |_| {});
        let _ = done.send(());
        watchdog.join().unwrap();
        let report = result.unwrap();
        assert_eq!(report.results[0].status, expected, "{command}");
        match expected {
            SweepStepStatus::Passed => {
                assert!(report.passed);
                assert_eq!(report.last_passed_co, Some(-5));
            }
            _ => {
                assert!(!report.passed);
                assert_eq!(report.last_passed_co, None);
                assert!(report.results[0].error.as_deref().unwrap().contains(issue));
            }
        }
    }
}

#[test]
fn per_core_sweep_with_transient_workload_records_recommended_curve() {
    let mock = MockTransport::granite_ridge_9700x();
    let mut hw = mock_hw(Codename::GraniteRidge, &mock);
    hw.topology = CpuTopology::synthetic(1, 2, 1);

    let cfg = SweepConfig {
        steps: vec![0, -10],
        workload: SweepWorkload::BuiltIn {
            workload: BenchWorkload::Transient,
            duration_secs: 1,
            threads: None,
        },
        sample_interval_ms: 100,
        cooldown_secs: 0,
        allow_extreme: false,
        inherit_cmd_output: false,
        per_core: true,
        refine_step_one: true,
        soak: false,
        memory_percent: None,
    };

    let stop = Arc::new(AtomicBool::new(false));
    let report = run_undervolt_sweep(&mock, &hw, &cfg, &stop, |_| {}).unwrap();
    assert!(report.passed);
    assert!(report.per_core);
    assert_eq!(report.recommended_per_core.get(&0), Some(&-10));
    assert_eq!(report.recommended_per_core.get(&1), Some(&-10));
    let md = format_sweep_markdown(&report);
    assert!(md.contains("Recommended per-core CO"), "{md}");
    assert!(md.contains("C0:-10"), "{md}");
    assert_eq!(fine_steps_between(-25, -30), vec![-26, -27, -28, -29]);
    assert!(fine_steps_between(-29, -30).is_empty());
}

#[test]
fn continuous_soak_mode_measures_baseline_perf_and_stops_cleanly() {
    let mock = MockTransport::granite_ridge_9700x();
    let mut hw = mock_hw(Codename::GraniteRidge, &mock);
    hw.topology = CpuTopology::synthetic(1, 2, 1);

    let cfg = SweepConfig {
        steps: vec![0, -15],
        workload: SweepWorkload::BuiltIn {
            workload: BenchWorkload::Integer,
            duration_secs: 1,
            threads: None,
        },
        sample_interval_ms: 100,
        cooldown_secs: 0,
        allow_extreme: false,
        inherit_cmd_output: false,
        per_core: false,
        refine_step_one: false,
        soak: true,
        memory_percent: None,
    };

    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let report = run_undervolt_sweep(&mock, &hw, &cfg, &stop, |p| {
        if p.step_index >= 1 && p.elapsed_secs >= 0.4 {
            stop_bg.store(true, std::sync::atomic::Ordering::Release);
        }
    })
    .unwrap();

    assert!(report.per_core);
    assert!(report.soak_stable_secs.is_some());
    assert!(report.baseline_perf_iter_s.is_some());
    assert_eq!(report.recommended_per_core.get(&0), Some(&-15));
    assert_eq!(report.recommended_per_core.get(&1), Some(&-15));
}
