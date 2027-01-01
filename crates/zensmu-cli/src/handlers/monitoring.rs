//! Telemetry, live TUI, telemetry recorder, and Prometheus exporter handlers.

use super::signal::{
    install_sigint_handler, install_stop_signal_handlers, SignalStopBridge, INTERRUPTED,
};
use super::{probe_hw, CliOutcome};
use crate::commands::{
    Cli, ExportAction, ExportCommand, ExportServiceAction, RecordAction, RecordCommand,
    RecordFormatArg, RecordServiceAction, TelemetryAction,
};
use crate::output::{
    print_exporter_service_action, print_exporter_service_status, print_json, print_json_compact,
    print_record_export_pts, print_record_service_action, print_record_service_status,
    print_record_stats, print_telemetry, ExporterServiceActionOutput, RecordExportPtsOutput,
    RecordServiceActionOutput, TelemetryDumpOutput,
};
use crate::tui;
use std::io::{self, IsTerminal, Write};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};
use zensmu_core::error::{Error, Result};
use zensmu_core::metrics::{self, MetricsServerConfig};
use zensmu_core::ops::pm_table;
use zensmu_core::recorder::{self, RecordConfig, RecordFormat, TelemetryRecorder};
use zensmu_core::safety::bounds;
use zensmu_core::transport::SmuTransport;

const ERR_COMBINE_OUTPUT_AND_PTS: &str = "cannot combine --output and --pts-name";
const MAX_CONSECUTIVE_TRANSIENT_READ_ERRORS: u32 = 5;

fn format_user_service_note(service_name: &str, enable: bool, dry_run: bool) -> String {
    match (enable, dry_run) {
        (true, true) => format!("would run `systemctl --user enable --now {service_name}`"),
        (false, true) => format!("would run `systemctl --user disable --now {service_name}`"),
        (true, false) => format!("enabled and started {service_name}"),
        (false, false) => format!("disabled and stopped {service_name}"),
    }
}

// ============================================================================
// Telemetry & Live TUI (`telemetry`, `top`)
// ============================================================================

pub(super) fn cmd_telemetry(
    cli: &Cli,
    transport: &dyn SmuTransport,
    action: Option<&TelemetryAction>,
) -> Result<CliOutcome> {
    match action {
        None => {
            let hw = probe_hw(cli, transport)?;
            let snap = pm_table::read_telemetry(transport, &hw)?;
            if cli.json {
                print_json(&snap);
            } else {
                print_telemetry(&snap);
            }
            Ok(CliOutcome::Success)
        }
        Some(TelemetryAction::Watch { interval }) => {
            let interval_ms = bounds::parse_duration_ms(interval)?;
            let hw = probe_hw(cli, transport)?;
            let is_tty = io::stdout().is_terminal();

            install_sigint_handler()?;
            let mut consecutive_read_errors = 0u32;
            let mut throttle_tracker = zensmu_core::hw::throttle::ThrottleTracker::default();
            while !INTERRUPTED.load(Ordering::SeqCst) {
                match pm_table::read_telemetry(transport, &hw) {
                    Ok(snap) => {
                        consecutive_read_errors = 0;
                        let now = Instant::now();
                        throttle_tracker.record(snap.throttle.as_ref(), now);
                        if cli.json {
                            print_json_compact(&snap);
                            let _ = io::stdout().flush();
                        } else {
                            if is_tty {
                                print!("\x1b[2J\x1b[H");
                            } else {
                                println!("---");
                            }
                            print_telemetry(&snap);
                            if let Some(summary) = throttle_tracker.summary_line(now) {
                                println!("  Session Clamp : {summary}");
                            }
                            if is_tty {
                                println!();
                                println!("Refreshing every {interval_ms} ms (Ctrl-C to exit)...");
                            }
                            let _ = io::stdout().flush();
                        }
                    }
                    Err(err) if err.is_transient_telemetry_io() => {
                        consecutive_read_errors += 1;
                        if !cli.quiet {
                            eprintln!(
                                "warning: transient telemetry read error (skipping sample; {consecutive_read_errors}/{MAX_CONSECUTIVE_TRANSIENT_READ_ERRORS}): {err}"
                            );
                        }
                        if consecutive_read_errors >= MAX_CONSECUTIVE_TRANSIENT_READ_ERRORS {
                            return Err(err);
                        }
                    }
                    Err(err) => return Err(err),
                }

                let target = Instant::now() + Duration::from_millis(interval_ms);
                while Instant::now() < target && !INTERRUPTED.load(Ordering::SeqCst) {
                    let rem = target.saturating_duration_since(Instant::now());
                    thread::sleep(rem.min(Duration::from_millis(50)));
                }
            }
            Ok(CliOutcome::Success)
        }
        Some(TelemetryAction::Dump { out_path }) => {
            let info = transport.read_info()?;
            let bytes = pm_table::dump_raw_pm_table(transport, out_path)?;
            let out = TelemetryDumpOutput {
                path: out_path.display().to_string(),
                bytes,
                table_version: info.pm_table_version,
            };
            if cli.json {
                print_json(&out);
            } else {
                println!(
                    "Dumped {bytes} raw PM table bytes to {} (version: {})",
                    out.path,
                    out.table_version
                        .map(|v| format!("0x{v:08X}"))
                        .unwrap_or_else(|| "unknown".into())
                );
            }
            Ok(CliOutcome::Success)
        }
    }
}

struct AutoDriverGuard {
    loaded_by_us: bool,
}

impl AutoDriverGuard {
    fn acquire(auto_driver: bool, auto_driver_owned: bool, sysfs_path: &Path) -> Result<Self> {
        if auto_driver_owned {
            return Ok(Self { loaded_by_us: true });
        }
        if !auto_driver || sysfs_path.exists() {
            return Ok(Self {
                loaded_by_us: false,
            });
        }
        let status = run_modprobe(&["ryzen_smu"])?;
        if !status.success() {
            return Err(zensmu_core::Error::InvalidInput(
                "failed to auto-load `ryzen_smu` via modprobe".into(),
            ));
        }
        Ok(Self { loaded_by_us: true })
    }

    fn disarm(&mut self) {
        self.loaded_by_us = false;
    }
}

impl Drop for AutoDriverGuard {
    fn drop(&mut self) {
        if !self.loaded_by_us {
            return;
        }
        if crate::doctor::is_effective_root() {
            match std::process::Command::new("modprobe")
                .args(["-r", "ryzen_smu"])
                .status()
            {
                Ok(s) if s.success() => {}
                Ok(s) => eprintln!(
                    "zensmu: warning: failed to unload ryzen_smu (modprobe exited with {s})"
                ),
                Err(e) => eprintln!("zensmu: warning: failed to unload ryzen_smu: {e}"),
            }
            return;
        }

        // Try cached sudo credentials silently first; if expired, prompt clearly on stderr.
        let non_interactive_ok = std::process::Command::new("sudo")
            .args(["-n", "modprobe", "-r", "ryzen_smu"])
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if non_interactive_ok {
            return;
        }

        eprintln!("zensmu: sudo credentials expired — enter password to unload ryzen_smu:");
        match std::process::Command::new("sudo")
            .args(["modprobe", "-r", "ryzen_smu"])
            .status()
        {
            Ok(s) if s.success() => {}
            _ => eprintln!(
                "zensmu: warning: could not unload ryzen_smu (run `sudo modprobe -r ryzen_smu` manually)"
            ),
        }
    }
}

fn run_modprobe(args: &[&str]) -> Result<std::process::ExitStatus> {
    let mut cmd = if crate::doctor::is_effective_root() {
        let mut c = std::process::Command::new("modprobe");
        c.args(args);
        c
    } else {
        let mut c = std::process::Command::new("sudo");
        c.arg("modprobe").args(args);
        c
    };
    cmd.status()
        .map_err(|e| zensmu_core::Error::InvalidInput(format!("failed to execute modprobe: {e}")))
}

pub(super) fn cmd_top(
    cli: &Cli,
    transport: &zensmu_core::transport::sysfs::SysfsTransport,
    interval: &str,
    auto_driver: bool,
    auto_driver_owned: bool,
    tab: Option<&str>,
) -> Result<CliOutcome> {
    let interval_ms = bounds::parse_duration_ms(interval)?;
    let effective_sysfs = cli
        .sysfs_path
        .as_deref()
        .unwrap_or_else(|| Path::new(zensmu_core::transport::sysfs::DEFAULT_SYSFS_PATH));
    let mut driver_guard =
        AutoDriverGuard::acquire(auto_driver, auto_driver_owned, effective_sysfs)?;
    let hw = probe_hw(cli, transport)?;
    let elevated = tui::run_tui(
        std::sync::Arc::new(transport.clone()),
        &hw,
        tui::TuiLaunchOptions {
            interval_ms,
            initial_tab: tab.map(str::to_string),
            auto_driver,
            auto_driver_owned: driver_guard.loaded_by_us,
            sysfs_path: cli.sysfs_path.clone(),
        },
        zensmu_core::safety::snapshot::SnapshotStore::new(super::state_dir(cli)),
        super::persist_paths(cli),
    )?;
    if elevated {
        // Elevated root child took ownership of unloading ryzen_smu on exit.
        driver_guard.disarm();
    }
    Ok(CliOutcome::Success)
}

// ============================================================================
// Telemetry Recording (`record`) — Zero Root Required
// ============================================================================

pub(super) fn resolved_pts_result_name(output: &Path, requested: &str) -> String {
    output
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| requested.to_string())
}

pub(super) fn emit_record_service_action(
    cli: &Cli,
    action: &str,
    dry_run: bool,
    status: recorder::RecordServiceStatus,
    note: String,
) {
    let out = RecordServiceActionOutput {
        action: action.to_string(),
        dry_run,
        status,
        note: Some(note),
    };
    if cli.json {
        print_json(&out);
    } else if dry_run || !cli.quiet {
        print_record_service_action(&out);
    }
}

pub(super) fn cmd_record(
    cli: &Cli,
    transport: &dyn SmuTransport,
    rec: &RecordCommand,
) -> Result<CliOutcome> {
    match &rec.action {
        Some(RecordAction::Service { action }) => match action {
            RecordServiceAction::Status => {
                let status = recorder::read_record_service_status();
                if cli.json {
                    print_json(&status);
                } else {
                    print_record_service_status(&status);
                }
                Ok(CliOutcome::Success)
            }
            RecordServiceAction::Enable | RecordServiceAction::Disable => {
                let enable = matches!(action, RecordServiceAction::Enable);
                let action_name = if enable {
                    "record service enable"
                } else {
                    "record service disable"
                };
                let status = if cli.dry_run {
                    recorder::read_record_service_status()
                } else {
                    recorder::set_record_service_enabled(enable)?
                };
                emit_record_service_action(
                    cli,
                    action_name,
                    cli.dry_run,
                    status,
                    format_user_service_note(
                        recorder::USER_RECORD_SERVICE_NAME,
                        enable,
                        cli.dry_run,
                    ),
                );
                Ok(CliOutcome::Success)
            }
        },
        Some(RecordAction::ExportPts {
            input,
            output,
            pts_name,
            title,
            identifier,
        }) => {
            if output.is_some() && pts_name.is_some() {
                return Err(Error::InvalidInput(ERR_COMBINE_OUTPUT_AND_PTS.into()));
            }
            let output_path = if let Some(name) = pts_name {
                recorder::pts_result_path(name)
            } else if let Some(path) = output {
                path.clone()
            } else {
                let stem = input
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("telemetry");
                input.with_file_name(format!("{stem}-pts.xml"))
            };

            let samples = recorder::convert_jsonl_or_csv_to_pts(
                input,
                &output_path,
                title.as_deref(),
                identifier.as_deref(),
            )?;

            let resolved_pts = pts_name
                .as_deref()
                .map(|name| resolved_pts_result_name(&output_path, name));
            let out = RecordExportPtsOutput {
                input: input.display().to_string(),
                output: output_path.display().to_string(),
                samples,
                pts_name: resolved_pts,
            };
            if cli.json {
                print_json(&out);
            } else if !cli.quiet {
                print_record_export_pts(&out);
            }
            Ok(CliOutcome::Success)
        }
        None => cmd_record_live(cli, transport, rec),
    }
}

pub(super) fn cmd_record_live(
    cli: &Cli,
    transport: &dyn SmuTransport,
    rec: &RecordCommand,
) -> Result<CliOutcome> {
    if rec.pts_name.is_some() && rec.output.is_some() {
        return Err(Error::InvalidInput(ERR_COMBINE_OUTPUT_AND_PTS.into()));
    }
    if rec.pts_name.is_some() && rec.format.is_some_and(|f| f != RecordFormatArg::Pts) {
        return Err(Error::InvalidInput(
            "--pts-name can only be used with --format pts".into(),
        ));
    }

    let interval_ms = bounds::parse_duration_ms(&rec.interval)?.max(100);
    let duration_ms = rec
        .duration
        .as_deref()
        .map(bounds::parse_duration_ms)
        .transpose()?;

    if rec.samples == Some(0) {
        return Err(Error::InvalidInput(
            "--samples must be greater than zero".into(),
        ));
    }

    let max_file_bytes =
        match rec.max_size {
            Some(0) => {
                return Err(Error::InvalidInput(
                    "--max-size must be greater than zero (in MiB)".into(),
                ));
            }
            Some(mb) => Some(mb.checked_mul(1024 * 1024).ok_or_else(|| {
                Error::InvalidInput("--max-size value overflows byte count".into())
            })?),
            None => None,
        };

    let hw = probe_hw(cli, transport)?;

    let (path, format, resolved_pts_name) = if let Some(ref pts_name) = rec.pts_name {
        let p = recorder::pts_result_path(pts_name);
        let resolved = resolved_pts_result_name(&p, pts_name);
        (p, RecordFormat::Pts, Some(resolved))
    } else if let Some(ref out_path) = rec.output {
        let fmt = rec
            .format
            .map(Into::into)
            .unwrap_or_else(|| RecordFormat::from_path(out_path));
        (out_path.clone(), fmt, None)
    } else if rec.append {
        let fmt = rec.format.map(Into::into).unwrap_or(RecordFormat::Csv);
        let default_daemon = recorder::default_daemon_recording_path();
        let p = if fmt == RecordFormat::Csv {
            default_daemon
        } else {
            default_daemon.with_extension(fmt.extension())
        };
        (p, fmt, None)
    } else {
        let fmt = rec.format.map(Into::into).unwrap_or(RecordFormat::Csv);
        (
            recorder::default_recording_path(hw.codename, fmt),
            fmt,
            None,
        )
    };

    let config = RecordConfig {
        path,
        format,
        append: rec.append,
        max_file_bytes,
        max_rotated_files: rec.rotate,
        flush_every: 1,
        tag: rec.tag.clone(),
    };

    let mut recorder = TelemetryRecorder::open(config)?;
    install_stop_signal_handlers()?;

    if !cli.json && !cli.quiet {
        let mut details = vec![
            format!("format={}", recorder.format().as_str()),
            format!("interval={interval_ms}ms"),
        ];
        if let Some(mb) = rec.max_size {
            details.push(format!("max-size={mb}MiB"));
            details.push(format!("rotate={}", rec.rotate));
        }
        if let Some(ref dur) = rec.duration {
            details.push(format!("duration={dur}"));
        }
        if let Some(n) = rec.samples {
            details.push(format!("samples={n}"));
        }
        if let Some(ref tag) = rec.tag {
            details.push(format!("tag={tag}"));
        }
        println!(
            "Recording {} telemetry to {} ({}) — press Ctrl-C to stop...",
            hw.codename.display_name(),
            recorder.path().display(),
            details.join(", ")
        );
        let _ = io::stdout().flush();
    }

    let started = Instant::now();
    let deadline = duration_ms.map(|ms| started + Duration::from_millis(ms));
    let interval = Duration::from_millis(interval_ms);
    let mut consecutive_read_errors = 0u32;
    let mut skipped_samples = 0u64;

    while !INTERRUPTED.load(Ordering::SeqCst) {
        match pm_table::read_telemetry(transport, &hw) {
            Ok(snap) => {
                consecutive_read_errors = 0;
                recorder.write_snapshot(&snap)?;
            }
            Err(err) if err.is_transient_telemetry_io() => {
                consecutive_read_errors += 1;
                skipped_samples += 1;
                if !cli.quiet {
                    eprintln!(
                        "warning: transient telemetry read error (skipping sample; {consecutive_read_errors}/{MAX_CONSECUTIVE_TRANSIENT_READ_ERRORS}): {err}"
                    );
                }
                if consecutive_read_errors >= MAX_CONSECUTIVE_TRANSIENT_READ_ERRORS {
                    let _ = recorder.flush();
                    return Err(err);
                }
            }
            Err(err) => {
                let _ = recorder.flush();
                return Err(err);
            }
        }

        if let Some(max_samples) = rec.samples {
            if recorder.stats().samples_written >= max_samples {
                break;
            }
        }
        if let Some(dl) = deadline {
            if Instant::now() >= dl {
                break;
            }
        }

        let next_tick = Instant::now() + interval;
        let sleep_until = match deadline {
            Some(dl) => next_tick.min(dl),
            None => next_tick,
        };
        while Instant::now() < sleep_until && !INTERRUPTED.load(Ordering::SeqCst) {
            let rem = sleep_until.saturating_duration_since(Instant::now());
            thread::sleep(rem.min(Duration::from_millis(50)));
        }
        if let Some(dl) = deadline {
            if Instant::now() >= dl {
                break;
            }
        }
    }

    recorder.flush()?;
    let stats = recorder.stats();

    if cli.json {
        print_json(&stats);
    } else if !cli.quiet {
        print_record_stats(&stats, resolved_pts_name.as_deref());
        if skipped_samples > 0 {
            eprintln!(
                "Skipped {skipped_samples} sample(s) due to transient telemetry read errors."
            );
        }
    }

    Ok(CliOutcome::Success)
}

// ============================================================================
// Prometheus / OpenMetrics Telemetry Exporter (`export`) — Zero Root Required
// ============================================================================

pub(super) fn emit_exporter_service_action(
    cli: &Cli,
    action: &str,
    dry_run: bool,
    status: metrics::ExporterServiceStatus,
    note: String,
) {
    let out = ExporterServiceActionOutput {
        action: action.to_string(),
        dry_run,
        status,
        note: Some(note),
    };
    if cli.json {
        print_json(&out);
    } else if dry_run || !cli.quiet {
        print_exporter_service_action(&out);
    }
}

pub(super) fn cmd_export(
    cli: &Cli,
    transport: &dyn SmuTransport,
    export: &ExportCommand,
) -> Result<CliOutcome> {
    match &export.action {
        Some(ExportAction::Service { action }) => match action {
            ExportServiceAction::Status => {
                let status = metrics::read_exporter_service_status();
                if cli.json {
                    print_json(&status);
                } else {
                    print_exporter_service_status(&status);
                }
                Ok(CliOutcome::Success)
            }
            ExportServiceAction::Enable | ExportServiceAction::Disable => {
                let enable = matches!(action, ExportServiceAction::Enable);
                let action_name = if enable {
                    "export service enable"
                } else {
                    "export service disable"
                };
                let status = if cli.dry_run {
                    metrics::read_exporter_service_status()
                } else {
                    metrics::set_exporter_service_enabled(enable)?
                };
                emit_exporter_service_action(
                    cli,
                    action_name,
                    cli.dry_run,
                    status,
                    format_user_service_note(
                        metrics::USER_EXPORTER_SERVICE_NAME,
                        enable,
                        cli.dry_run,
                    ),
                );
                Ok(CliOutcome::Success)
            }
        },
        None => {
            let hw = probe_hw(cli, transport)?;
            let cfg = MetricsServerConfig {
                listen_addr: export.listen.clone(),
                include_per_core: !export.no_per_core,
            };
            let sig_bridge = SignalStopBridge::install()?;
            metrics::serve_metrics(transport, &hw, &cfg, sig_bridge.stop_flag(), |addr| {
                if !cli.json && !cli.quiet {
                    eprintln!("Listening on http://{addr}/metrics (Ctrl-C to stop)");
                }
            })?;
            Ok(CliOutcome::Success)
        }
    }
}
