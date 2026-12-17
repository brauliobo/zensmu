//! Automated Curve Optimizer undervolt sweep (`sweep` / `undervolt-test`) handler.

use super::mutation::{capture_and_store_snapshots, confirm_before_write, emit_mutation};
use super::signal::{SignalStopBridge, INTERRUPTED};
use super::{probe_hw, state_dir, CliOutcome};
use crate::commands::{Cli, SweepCommand};
use crate::output::{format_sweep_report, print_json, MutationOutput};
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::sync::atomic::Ordering;
use zensmu_core::bench::sweep::{
    self, format_sweep_markdown, SweepConfig, SweepPhase, SweepWorkload,
};
use zensmu_core::error::{Error, Result};
use zensmu_core::safety::bounds;
use zensmu_core::safety::snapshot::SnapshotStore;
use zensmu_core::session;
use zensmu_core::transport::SmuTransport;

fn parse_cooldown_secs(raw: &str) -> Result<u64> {
    let trimmed = raw.trim();
    if trimmed == "0" || trimmed.eq_ignore_ascii_case("0s") || trimmed.eq_ignore_ascii_case("0ms") {
        return Ok(0);
    }
    bounds::parse_duration_secs(trimmed)
}

fn resolve_sweep_steps(
    sweep: &SweepCommand,
    hw: &zensmu_core::hw::identity::HardwareContext,
) -> Result<Vec<i32>> {
    if let Some(ref spec) = sweep.steps {
        return sweep::parse_co_steps(spec);
    }
    if sweep.start.is_some() || sweep.end.is_some() || sweep.step.is_some() {
        let default_end = hw
            .capabilities
            .co_bounds
            .map(|b| b.soft_min.max(-30))
            .unwrap_or(-25);
        let start = sweep.start.unwrap_or(0);
        let end = sweep.end.unwrap_or(default_end);
        let step = sweep.step.unwrap_or(5);
        return sweep::build_co_range(start, end, step);
    }
    Ok(sweep::default_co_steps(hw))
}

fn resolve_sweep_workload(sweep: &SweepCommand) -> Result<SweepWorkload> {
    if let Some(ref cmd) = sweep.cmd {
        return Ok(SweepWorkload::ShellCommand {
            command: cmd.clone(),
        });
    }
    if let Some((program, args)) = sweep.command.split_first() {
        return Ok(SweepWorkload::Command {
            program: program.clone(),
            args: args.to_vec(),
        });
    }
    let duration_secs = bounds::parse_duration_secs(&sweep.duration)?;
    Ok(SweepWorkload::BuiltIn {
        workload: sweep.workload.into(),
        duration_secs,
        threads: sweep.threads,
    })
}

pub(super) fn cmd_sweep(
    cli: &Cli,
    transport: &dyn SmuTransport,
    sweep: &SweepCommand,
) -> Result<CliOutcome> {
    let sample_interval_ms = bounds::parse_duration_ms(&sweep.interval)?;
    let cooldown_secs = parse_cooldown_secs(&sweep.cooldown)?;
    let hw = probe_hw(cli, transport)?;

    let steps = resolve_sweep_steps(sweep, &hw)?;
    let workload = resolve_sweep_workload(sweep)?;

    let config = SweepConfig {
        steps,
        workload,
        sample_interval_ms,
        cooldown_secs,
        allow_extreme: cli.allow_extreme,
        inherit_cmd_output: sweep.show_cmd_output,
        per_core: sweep.per_core,
        refine_step_one: sweep.refine,
        soak: sweep.soak,
        memory_percent: sweep.mem_percent,
    };

    // Upfront dry-run validation of every CO step + bounds + capability checks.
    let planned = sweep::validate_sweep_config(transport, &config, &hw)?;

    if cli.dry_run {
        let step_list = config
            .steps
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let out = MutationOutput {
            action: "sweep".into(),
            dry_run: true,
            applied: false,
            rolled_back: false,
            confirmed: None,
            operations: planned,
            note: Some(format!(
                "steps=[{step_list}], workload='{}', cooldown={}s, requires a restorable CPU CO baseline",
                config
                    .workload
                    .label_with_mem(hw.topology.logical_cpus, config.memory_percent),
                config.cooldown_secs
            )),
        };
        emit_mutation(cli, &out, false);
        return Ok(CliOutcome::Success);
    }

    if !confirm_before_write(cli, &planned, "undervolt sweep")? {
        return Ok(CliOutcome::ExitWithCode(1));
    }

    let store = SnapshotStore::new(state_dir(cli));
    let pre_snap = capture_and_store_snapshots(cli, transport, &hw, &store)?
        .ok_or_else(|| Error::InvalidInput("no pre-sweep snapshot available".into()))?;
    let rollback = session::ConfirmationRollback::plan(&hw, &pre_snap, &planned)?;

    let show_progress = !cli.json && !cli.quiet && !sweep.show_cmd_output;
    let stderr_is_tty = io::stderr().is_terminal();
    if !cli.json && !cli.quiet {
        let step_list = config
            .steps
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let mode_hint = if config.soak {
            "continuous burst soak (+1 per-core back-off), Ctrl-C to stop..."
        } else if config.per_core {
            "per-core auto-tune, Ctrl-C to abort..."
        } else {
            "stops on first issue, Ctrl-C to abort..."
        };
        eprintln!(
            "Sweeping {} (CO: [{step_list}], workload: {}) — {mode_hint}",
            hw.codename.display_name(),
            config
                .workload
                .label_with_mem(hw.topology.logical_cpus, config.memory_percent),
        );
    }

    let sig_bridge = SignalStopBridge::install()?;
    let stop_flag = sig_bridge.stop_flag();
    let mut saw_progress = false;
    let mut last_logged_step: Option<usize> = None;

    let mut report = sweep::run_undervolt_sweep(transport, &hw, &config, stop_flag, |p| {
        if INTERRUPTED.load(Ordering::SeqCst) {
            stop_flag.store(true, Ordering::Release);
        }
        if !show_progress {
            return;
        }
        if let Some(ref note) = p.event_note {
            if stderr_is_tty {
                eprint!("\r\x1b[2K{note}\n");
                let _ = io::stderr().flush();
            } else {
                eprintln!("{note}");
            }
            return;
        }
        saw_progress = true;
        let freq = p
            .latest_all_core_mhz
            .map(|m| format!("{m:.0} MHz"))
            .unwrap_or_else(|| "n/a".into());
        let temp = p
            .latest_temp_c
            .map(|t| format!("{t:.1}°C"))
            .unwrap_or_else(|| "n/a".into());
        let pwr = p
            .latest_power_w
            .map(|w| format!("{w:.1} W"))
            .unwrap_or_else(|| "n/a".into());

        if stderr_is_tty {
            let time_part = match p.target_secs {
                Some(t) => format!("{:>5.1}/{t}s", p.elapsed_secs),
                None => format!("{:>5.1}s", p.elapsed_secs),
            };
            if let Some(stable) = p.stable_secs {
                let stable_fmt = sweep::format_duration_mm_ss(stable);
                let curve = if p.per_core_curve.is_empty() {
                    format!("CO {:>3}", p.co_margin)
                } else {
                    sweep::format_per_core_curve(&p.per_core_curve)
                };
                eprint!(
                    "\rBurst #{} | {} | stable {stable_fmt} | {} | {} | {} | {}   ",
                    p.step_index, curve, time_part, freq, temp, pwr
                );
            } else {
                eprint!(
                    "\rStep {}/{} | CO {:>3} | {:<8} | {} | {} | {} | {}   ",
                    p.step_index,
                    p.total_steps,
                    p.co_margin,
                    p.phase.as_str(),
                    time_part,
                    freq,
                    temp,
                    pwr
                );
            }
            let _ = io::stderr().flush();
        } else if p.phase == SweepPhase::Applying && last_logged_step != Some(p.step_index) {
            last_logged_step = Some(p.step_index);
            eprintln!(
                "Step {}/{} | Applying CO {}...",
                p.step_index, p.total_steps, p.co_margin
            );
        }
    })?;

    drop(sig_bridge);

    if show_progress && saw_progress && stderr_is_tty {
        eprintln!();
    }

    sweep::finish_sweep(
        transport,
        &hw,
        &mut report,
        sweep.keep_last_passed,
        cli.allow_extreme,
        &rollback,
    );

    let rendered = if cli.json {
        serde_json::to_string_pretty(&report).unwrap_or_default()
    } else if sweep.markdown {
        format_sweep_markdown(&report)
    } else {
        format_sweep_report(&report)
    };

    if let Some(ref out_path) = sweep.output {
        fs::write(out_path, &rendered).map_err(|source| Error::Io {
            path: out_path.display().to_string(),
            source,
        })?;
        if !cli.json && !cli.quiet {
            eprintln!("Saved sweep report to {}", out_path.display());
        }
    }

    if cli.json {
        print_json(&report);
    } else {
        print!("{rendered}");
    }

    if report.passed {
        Ok(CliOutcome::Success)
    } else {
        Ok(CliOutcome::ExitWithCode(1))
    }
}
