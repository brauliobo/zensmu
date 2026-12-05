use super::super::*;
use clap::Parser;
use std::path::PathBuf;
use zensmu_core::bench::autotune::{DEFAULT_AUTOTUNE_PROBE_SECS, DEFAULT_AUTOTUNE_VERIFY_SECS};
use zensmu_core::bench::BenchWorkload;
use zensmu_core::metrics::DEFAULT_METRICS_LISTEN;

#[test]
fn parses_record_direct_and_pts_flags() {
    let default_rec = Cli::try_parse_from(["zensmu", "record"]).unwrap();
    match default_rec.command {
        Command::Record(rec) => {
            assert_eq!(rec.output, None);
            assert_eq!(rec.pts_name, None);
            assert_eq!(rec.format, None);
            assert_eq!(rec.interval, "1s");
            assert_eq!(rec.duration, None);
            assert_eq!(rec.samples, None);
            assert_eq!(rec.max_size, None);
            assert_eq!(rec.rotate, 5);
            assert!(!rec.append);
            assert_eq!(rec.tag, None);
            assert!(rec.action.is_none());
        }
        other => panic!("unexpected command: {other:?}"),
    }

    let daemon_rec = Cli::try_parse_from([
        "zensmu",
        "record",
        "--interval",
        "2s",
        "--max-size",
        "50",
        "--rotate",
        "5",
        "--append",
        "--tag",
        "co-20",
        "-n",
        "100",
        "-d",
        "60s",
        "-o",
        "/tmp/out.jsonl",
        "-f",
        "jsonl",
    ])
    .unwrap();
    match daemon_rec.command {
        Command::Record(rec) => {
            assert_eq!(rec.output, Some(PathBuf::from("/tmp/out.jsonl")));
            assert_eq!(rec.format, Some(RecordFormatArg::Jsonl));
            assert_eq!(rec.interval, "2s");
            assert_eq!(rec.duration.as_deref(), Some("60s"));
            assert_eq!(rec.samples, Some(100));
            assert_eq!(rec.max_size, Some(50));
            assert_eq!(rec.rotate, 5);
            assert!(rec.append);
            assert_eq!(rec.tag.as_deref(), Some("co-20"));
            assert!(rec.action.is_none());
        }
        other => panic!("unexpected command: {other:?}"),
    }

    // `--period` alias for `--duration`
    let period_rec = Cli::try_parse_from(["zensmu", "record", "--period", "5s"]).unwrap();
    match period_rec.command {
        Command::Record(rec) => {
            assert_eq!(rec.duration.as_deref(), Some("5s"));
            assert!(rec.action.is_none());
        }
        other => panic!("unexpected command: {other:?}"),
    }

    // `--pts-name` shortcut
    let pts_rec = Cli::try_parse_from([
        "zensmu",
        "record",
        "--pts-name",
        "ryzen-9700x-co20",
        "-i",
        "500ms",
    ])
    .unwrap();
    match pts_rec.command {
        Command::Record(rec) => {
            assert_eq!(rec.pts_name.as_deref(), Some("ryzen-9700x-co20"));
            assert_eq!(rec.interval, "500ms");
            assert!(rec.action.is_none());
        }
        other => panic!("unexpected command: {other:?}"),
    }
}

#[test]
fn parses_record_service_and_export_pts_subcommands() {
    let st = Cli::try_parse_from(["zensmu", "record", "service", "status", "--json"]).unwrap();
    assert!(st.json);
    assert!(matches!(
        st.command,
        Command::Record(RecordCommand {
            action: Some(RecordAction::Service {
                action: RecordServiceAction::Status
            }),
            ..
        })
    ));

    let en = Cli::try_parse_from(["zensmu", "record", "service", "enable"]).unwrap();
    assert!(matches!(
        en.command,
        Command::Record(RecordCommand {
            action: Some(RecordAction::Service {
                action: RecordServiceAction::Enable
            }),
            ..
        })
    ));

    let dis = Cli::try_parse_from(["zensmu", "record", "service", "disable"]).unwrap();
    assert!(matches!(
        dis.command,
        Command::Record(RecordCommand {
            action: Some(RecordAction::Service {
                action: RecordServiceAction::Disable
            }),
            ..
        })
    ));

    let exp_pts = Cli::try_parse_from([
        "zensmu",
        "record",
        "export-pts",
        "/tmp/telemetry.csv",
        "--pts-name",
        "prime95-run",
        "--title",
        "Prime95 Small FFT",
        "--identifier",
        "co-20",
    ])
    .unwrap();
    match exp_pts.command {
        Command::Record(RecordCommand {
            action:
                Some(RecordAction::ExportPts {
                    input,
                    output,
                    pts_name,
                    title,
                    identifier,
                }),
            ..
        }) => {
            assert_eq!(input, PathBuf::from("/tmp/telemetry.csv"));
            assert_eq!(output, None);
            assert_eq!(pts_name.as_deref(), Some("prime95-run"));
            assert_eq!(title.as_deref(), Some("Prime95 Small FFT"));
            assert_eq!(identifier.as_deref(), Some("co-20"));
        }
        other => panic!("unexpected command: {other:?}"),
    }

    let exp_out = Cli::try_parse_from([
        "zensmu",
        "record",
        "export-pts",
        "/tmp/telemetry.jsonl",
        "-o",
        "/tmp/composite.xml",
        "--json",
    ])
    .unwrap();
    assert!(exp_out.json);
    match exp_out.command {
        Command::Record(RecordCommand {
            action:
                Some(RecordAction::ExportPts {
                    input,
                    output,
                    pts_name,
                    title,
                    identifier,
                }),
            ..
        }) => {
            assert_eq!(input, PathBuf::from("/tmp/telemetry.jsonl"));
            assert_eq!(output, Some(PathBuf::from("/tmp/composite.xml")));
            assert_eq!(pts_name, None);
            assert_eq!(title, None);
            assert_eq!(identifier, None);
        }
        other => panic!("unexpected command: {other:?}"),
    }
}

#[test]
fn parses_test_and_bench_alias_subcommands() {
    let defaults = Cli::try_parse_from(["zensmu", "test"]).unwrap();
    match defaults.command {
        Command::Test(t) => {
            assert_eq!(t.cores, None);
            assert_eq!(t.duration, "30s");
            assert_eq!(t.passes, 1);
            assert_eq!(t.workload, BenchWorkloadArg::Mixed);
            assert_eq!(t.interval, "500ms");
            assert!(!t.continue_on_error);
            assert!(!t.rollback_on_fail);
        }
        other => panic!("unexpected command: {other:?}"),
    }

    let custom = Cli::try_parse_from([
        "zensmu",
        "test",
        "--cores",
        "0,1,4..7",
        "-d",
        "45s",
        "-p",
        "3",
        "-w",
        "fp",
        "-i",
        "250ms",
        "--continue-on-error",
        "--rollback-on-fail",
        "--json",
    ])
    .unwrap();
    assert!(custom.json);
    match custom.command {
        Command::Test(t) => {
            assert_eq!(t.cores.as_deref(), Some("0,1,4..7"));
            assert_eq!(t.duration, "45s");
            assert_eq!(t.passes, 3);
            assert_eq!(t.workload, BenchWorkloadArg::Fp);
            assert_eq!(
                BenchWorkload::from(t.workload),
                BenchWorkload::FloatingPoint
            );
            assert_eq!(t.interval, "250ms");
            assert!(t.continue_on_error);
            assert!(t.rollback_on_fail);
        }
        other => panic!("unexpected command: {other:?}"),
    }

    let bench_alias = Cli::try_parse_from([
        "zensmu",
        "bench",
        "--workload",
        "cache",
        "--duration",
        "10s",
        "--passes",
        "2",
    ])
    .unwrap();
    match bench_alias.command {
        Command::Test(t) => {
            assert_eq!(t.workload, BenchWorkloadArg::Cache);
            assert_eq!(BenchWorkload::from(t.workload), BenchWorkload::Cache);
            assert_eq!(t.duration, "10s");
            assert_eq!(t.passes, 2);
        }
        other => panic!("unexpected command: {other:?}"),
    }

    let integer_wl = Cli::try_parse_from(["zensmu", "test", "-w", "integer"]).unwrap();
    match integer_wl.command {
        Command::Test(t) => {
            assert_eq!(t.workload, BenchWorkloadArg::Integer);
            assert_eq!(BenchWorkload::from(t.workload), BenchWorkload::Integer);
        }
        other => panic!("unexpected command: {other:?}"),
    }
}

#[test]
fn parses_export_and_export_service_subcommands() {
    let defaults = Cli::try_parse_from(["zensmu", "export"]).unwrap();
    match defaults.command {
        Command::Export(e) => {
            assert_eq!(e.listen, DEFAULT_METRICS_LISTEN);
            assert!(!e.no_per_core);
            assert!(e.action.is_none());
        }
        other => panic!("unexpected command: {other:?}"),
    }

    let custom = Cli::try_parse_from([
        "zensmu",
        "export",
        "--listen",
        "0.0.0.0:9100",
        "--no-per-core",
    ])
    .unwrap();
    match custom.command {
        Command::Export(e) => {
            assert_eq!(e.listen, "0.0.0.0:9100");
            assert!(e.no_per_core);
            assert!(e.action.is_none());
        }
        other => panic!("unexpected command: {other:?}"),
    }

    let st = Cli::try_parse_from(["zensmu", "export", "service", "status", "--json"]).unwrap();
    assert!(st.json);
    assert!(matches!(
        st.command,
        Command::Export(ExportCommand {
            action: Some(ExportAction::Service {
                action: ExportServiceAction::Status
            }),
            ..
        })
    ));

    let en = Cli::try_parse_from(["zensmu", "export", "service", "enable", "--dry-run"]).unwrap();
    assert!(en.dry_run);
    assert!(matches!(
        en.command,
        Command::Export(ExportCommand {
            action: Some(ExportAction::Service {
                action: ExportServiceAction::Enable
            }),
            ..
        })
    ));

    let dis = Cli::try_parse_from(["zensmu", "export", "service", "disable"]).unwrap();
    assert!(matches!(
        dis.command,
        Command::Export(ExportCommand {
            action: Some(ExportAction::Service {
                action: ExportServiceAction::Disable
            }),
            ..
        })
    ));
}

#[test]
fn parses_sweep_builtin_range_and_custom_command_flags() {
    let default_sweep = Cli::try_parse_from(["zensmu", "sweep"]).unwrap();
    match default_sweep.command {
        Command::Sweep(s) => {
            assert_eq!(s.steps, None);
            assert_eq!(s.start, None);
            assert_eq!(s.end, None);
            assert_eq!(s.step, None);
            assert_eq!(s.duration, "30s");
            assert_eq!(s.workload, BenchWorkloadArg::Mixed);
            assert_eq!(s.threads, None);
            assert_eq!(s.cmd, None);
            assert!(s.command.is_empty());
            assert_eq!(s.cooldown, "3s");
            assert_eq!(s.interval, "500ms");
            assert!(!s.keep_last_passed);
            assert!(!s.markdown);
            assert_eq!(s.output, None);
            assert!(!s.show_cmd_output);
        }
        other => panic!("unexpected command: {other:?}"),
    }

    let custom_shell = Cli::try_parse_from([
        "zensmu",
        "undervolt-test",
        "--steps",
        "0,-15,-20,-25,-30",
        "--cmd",
        "stress-ng --cpu 0 --timeout 60s --verify",
        "--cooldown",
        "5s",
        "--markdown",
        "--keep-last-passed",
        "-o",
        "/tmp/sweep.md",
    ])
    .unwrap();
    match custom_shell.command {
        Command::Sweep(s) => {
            assert_eq!(s.steps.as_deref(), Some("0,-15,-20,-25,-30"));
            assert_eq!(
                s.cmd.as_deref(),
                Some("stress-ng --cpu 0 --timeout 60s --verify")
            );
            assert_eq!(s.cooldown, "5s");
            assert!(s.markdown);
            assert!(s.keep_last_passed);
            assert_eq!(s.output, Some(PathBuf::from("/tmp/sweep.md")));
        }
        other => panic!("unexpected command: {other:?}"),
    }

    let trailing = Cli::try_parse_from([
        "zensmu",
        "sweep",
        "--start",
        "0",
        "--end",
        "-25",
        "--step",
        "-5",
        "--",
        "stress-ng",
        "--cpu",
        "0",
        "--verify",
    ])
    .unwrap();
    match trailing.command {
        Command::Sweep(s) => {
            assert_eq!(s.start, Some(0));
            assert_eq!(s.end, Some(-25));
            assert_eq!(s.step, Some(-5));
            assert_eq!(s.command, vec!["stress-ng", "--cpu", "0", "--verify"]);
        }
        other => panic!("unexpected command: {other:?}"),
    }

    // --steps conflicts with --start/--end/--step and --cmd conflicts with trailing --
    assert!(Cli::try_parse_from(["zensmu", "sweep", "--steps", "0,-10", "--end", "-20"]).is_err());
    assert!(Cli::try_parse_from(["zensmu", "sweep", "--cmd", "true", "--", "true"]).is_err());
}

#[test]
fn parses_autotune_floor_and_durations() {
    let cli = Cli::try_parse_from([
        "zensmu",
        "--yes",
        "--json",
        "autotune",
        "--floor",
        "-13",
        "--probe-duration",
        "1500ms",
        "--verify-duration",
        "2m",
        "--progress-json",
        "--cancel-on-stdin-close",
    ])
    .unwrap();
    let Command::Autotune(cmd) = cli.command else {
        panic!("expected autotune command")
    };
    assert!(cli.yes);
    assert_eq!(cmd.floor, Some(-13));
    assert_eq!(cmd.probe_duration, Some(2));
    assert_eq!(cmd.verify_duration, Some(120));
    assert!(cmd.progress_json);
    assert!(cmd.cancel_on_stdin_close);

    for flag in ["--probe-duration", "--verify-duration"] {
        assert!(Cli::try_parse_from(["zensmu", "autotune", flag, "3d"]).is_err());
    }
}

#[test]
fn autotune_help_shows_recovery_options_and_fresh_defaults() {

    let help = Cli::try_parse_from(["zensmu", "autotune", "--help"]).unwrap_err();
    assert_eq!(help.kind(), clap::error::ErrorKind::DisplayHelp);
    let help = help.to_string();
    for flag in [
        "--floor",
        "--probe-duration",
        "--verify-duration",
        "--progress-json",
        "--resume",
        "--recovery-status",
        "--discard-recovery",
    ] {
        assert!(help.contains(flag));
    }
    assert!(help.contains(&format!("{}s", DEFAULT_AUTOTUNE_PROBE_SECS)));
    assert!(help.contains(&format!("{}s", DEFAULT_AUTOTUNE_VERIFY_SECS)));
    assert!(!help.contains("--resume-token"));
    assert!(!help.contains("--cancel-on-stdin-close"));
}

#[test]
fn parses_autotune_recovery_modes() {
    let fresh = Cli::try_parse_from(["zensmu", "autotune"]).unwrap();
    let Command::Autotune(cmd) = fresh.command else {
        panic!("expected autotune command")
    };
    assert_eq!(
        (cmd.floor, cmd.probe_duration, cmd.verify_duration),
        (None, None, None)
    );
    assert!(!cmd.resume && !cmd.recovery_status && !cmd.discard_recovery);

    let preview =
        Cli::try_parse_from(["zensmu", "autotune", "--resume", "--dry-run", "--json"]).unwrap();
    assert!(preview.dry_run && preview.json);
    assert!(matches!(preview.command, Command::Autotune(cmd) if cmd.resume && cmd.resume_token.is_none()));

    let live = Cli::try_parse_from([
        "zensmu", "autotune", "--resume", "--resume-token", "token", "--yes",
        "--json", "--progress-json", "--cancel-on-stdin-close",
    ])
    .unwrap();
    assert!(live.yes && live.json && !live.dry_run);
    let Command::Autotune(cmd) = live.command else {
        panic!("expected autotune command")
    };
    assert!(cmd.resume && cmd.progress_json && cmd.cancel_on_stdin_close);
    assert_eq!(cmd.resume_token.as_deref(), Some("token"));

    let status = Cli::try_parse_from(["zensmu", "autotune", "--recovery-status", "--json"]).unwrap();
    assert!(status.json);
    assert!(matches!(status.command, Command::Autotune(cmd) if cmd.recovery_status));

    let discard = Cli::try_parse_from(["zensmu", "autotune", "--discard-recovery"]).unwrap();
    assert!(matches!(discard.command, Command::Autotune(cmd) if cmd.discard_recovery));
}

#[test]
fn autotune_rejects_conflicting_recovery_options() {
    use clap::error::ErrorKind;

    for (first, second) in [
        ("--recovery-status", "--resume"),
        ("--discard-recovery", "--resume"),
        ("--discard-recovery", "--recovery-status"),
        ("--recovery-status", "--progress-json"),
        ("--recovery-status", "--cancel-on-stdin-close"),
        ("--discard-recovery", "--progress-json"),
        ("--discard-recovery", "--cancel-on-stdin-close"),
        ("--discard-recovery", "--dry-run"),
    ] {
        let err = Cli::try_parse_from(["zensmu", "autotune", first, second]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::ArgumentConflict, "{first} {second}");
    }

    let probe_default = DEFAULT_AUTOTUNE_PROBE_SECS.to_string();
    let verify_default = DEFAULT_AUTOTUNE_VERIFY_SECS.to_string();
    for (flag, value) in [
        ("--floor", "-15"),
        ("--probe-duration", probe_default.as_str()),
        ("--verify-duration", verify_default.as_str()),
    ] {
        let err =
            Cli::try_parse_from(["zensmu", "autotune", "--resume", flag, value]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::ArgumentConflict, "{flag} {value}");
    }

    let err = Cli::try_parse_from(["zensmu", "autotune", "--resume-token", "token"]).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument);
}
