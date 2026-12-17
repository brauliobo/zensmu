//! Memory timings, SPD/SMBIOS inspection, and experimental AOD/SMN setter handler.

use super::mutation::{confirm_before_write, emit_mutation};
use super::signal::SignalStopBridge;
use super::{probe_hw, CliOutcome};
use crate::commands::{Cli, MemoryAction};
use crate::output::{print_json, print_memory_snapshot, print_memory_spd, MutationOutput};
use std::io::{self, IsTerminal, Write};
use zensmu_core::bench::{self, MemoryTestConfig};
use zensmu_core::error::{Error, Result};
use zensmu_core::ops::memory::{self, MemorySetRequest};
use zensmu_core::safety::bounds;
use zensmu_core::transport::SmuTransport;

pub(super) fn cmd_memory(
    cli: &Cli,
    transport: &dyn SmuTransport,
    top_all_channels: bool,
    top_aod_params: bool,
    action: Option<&MemoryAction>,
) -> Result<CliOutcome> {
    let hw = probe_hw(cli, transport).ok();

    match action {
        None => {
            let snap = memory::read_memory(transport, hw.as_ref())?;
            if cli.json {
                print_json(&snap);
            } else {
                print_memory_snapshot(&snap, top_all_channels, top_aod_params);
            }
            Ok(CliOutcome::Success)
        }
        Some(MemoryAction::Get {
            all_channels,
            aod_params,
        }) => {
            let snap = memory::read_memory(transport, hw.as_ref())?;
            if cli.json {
                print_json(&snap);
            } else {
                print_memory_snapshot(
                    &snap,
                    top_all_channels || *all_channels,
                    top_aod_params || *aod_params,
                );
            }
            Ok(CliOutcome::Success)
        }
        Some(MemoryAction::Spd) => {
            let snap = memory::read_memory(transport, hw.as_ref())?;
            if cli.json {
                print_json(&snap);
            } else {
                print_memory_spd(&snap);
            }
            Ok(CliOutcome::Success)
        }
        Some(MemoryAction::Set {
            params,
            tcl,
            trcd,
            trp,
            tras,
            trc,
            twr,
            trfc,
            trfcsb,
            trefi,
            vddio,
            vddq,
            vpp,
            mclk,
            fclk,
            direct_smn,
            channel,
            cs,
            pstate,
        }) => {
            let mut updates: Vec<(String, u32)> = Vec::new();
            for spec in params {
                let (k, v_str) = spec.split_once('=').ok_or_else(|| {
                    Error::InvalidInput(format!("invalid --param '{spec}' (expected KEY=VALUE)"))
                })?;
                let vs = v_str.trim();
                let val =
                    if let Some(hex) = vs.strip_prefix("0x").or_else(|| vs.strip_prefix("0X")) {
                        u32::from_str_radix(hex, 16)
                    } else {
                        vs.parse::<u32>()
                    }
                    .map_err(|_| {
                        Error::InvalidInput(format!("invalid integer value '{v_str}' for '{k}'"))
                    })?;
                updates.push((k.trim().to_string(), val));
            }
            for (name, val) in [
                ("tcl", *tcl),
                ("trcd", *trcd),
                ("trp", *trp),
                ("tras", *tras),
                ("trc", *trc),
                ("twr", *twr),
                ("trfc1", *trfc),
                ("trfcsb", *trfcsb),
                ("trefi", *trefi),
                ("vddio", *vddio),
                ("vddq", *vddq),
                ("vpp", *vpp),
                ("mclk", *mclk),
                ("fclk", *fclk),
            ] {
                if let Some(v) = val {
                    updates.push((name.to_string(), v));
                }
            }

            let req = MemorySetRequest {
                updates,
                direct_smn: *direct_smn,
                channel: *channel,
                cs: *cs,
                pstate: *pstate,
            };
            let action_label = if req.direct_smn {
                "memory set --direct-smn"
            } else {
                "memory set"
            };

            let plan = memory::set_memory(transport, &req, true)?;
            if cli.dry_run {
                let out = MutationOutput {
                    action: action_label.into(),
                    dry_run: true,
                    applied: false,
                    rolled_back: false,
                    confirmed: None,
                    operations: plan.operations,
                    note: (!plan.notes.is_empty()).then(|| plan.notes.join(" ")),
                };
                emit_mutation(cli, &out, false);
                return Ok(CliOutcome::Success);
            }

            if !confirm_before_write(cli, &plan.operations, action_label)? {
                return Ok(CliOutcome::ExitWithCode(1));
            }

            let res = memory::set_memory(transport, &req, false)?;
            let out = MutationOutput {
                action: action_label.into(),
                dry_run: false,
                applied: true,
                rolled_back: false,
                confirmed: None,
                operations: res.operations,
                note: (!res.notes.is_empty()).then(|| res.notes.join(" ")),
            };
            emit_mutation(cli, &out, true);
            if !cli.json && !cli.quiet {
                for note in &res.notes {
                    eprintln!("note: {note}");
                }
            }
            Ok(CliOutcome::Success)
        }
        Some(MemoryAction::Test {
            duration,
            threads,
            interval,
            mem_percent,
        }) => {
            let hw_ctx = probe_hw(cli, transport)?;
            let duration_secs = bounds::parse_duration_secs(duration)?;
            let sample_interval_ms = bounds::parse_duration_ms(interval)?;
            let cfg = MemoryTestConfig {
                duration_secs,
                threads: *threads,
                sample_interval_ms,
                memory_percent: *mem_percent,
            };
            let sig_bridge = SignalStopBridge::install()?;
            let show_progress = !cli.json && !cli.quiet && io::stderr().is_terminal();
            let report = bench::run_memory_stress(
                transport,
                &hw_ctx,
                &cfg,
                sig_bridge.stop_flag(),
                |p| {
                    if show_progress {
                        let temp = p
                            .latest_temp_c
                            .map(|t| format!(" · {t:.1}°C"))
                            .unwrap_or_default();
                        let pwr = p
                            .latest_power_w
                            .map(|w| format!(" · {w:.1}W"))
                            .unwrap_or_default();
                        eprint!(
                            "\r[DRAM Test] {} thr ({} MiB) · {:.1}s/{}s · {:.1} GiB verified ({} iters){temp}{pwr}   ",
                            p.threads,
                            p.total_buffer_mb,
                            p.elapsed_secs,
                            p.target_secs,
                            p.bytes_verified_gb,
                            p.iterations
                        );
                        let _ = io::stderr().flush();
                    }
                },
            )?;
            if show_progress {
                eprintln!();
            }
            if cli.json {
                print_json(&report);
            } else {
                println!(
                    "Memory Stress Test [{}]: {} ({:.2}s · {} threads · {} MiB buffer · {:.2} GiB @ {:.2} GB/s · MCE CE+{} UE+{})",
                    report.status.as_str().to_uppercase(),
                    report.codename,
                    report.duration_secs,
                    report.threads,
                    report.total_buffer_mb,
                    report.bytes_verified_gb,
                    report.throughput_gb_s,
                    report.mce_delta_corrected,
                    report.mce_delta_uncorrected
                );
                if let Some(ref err) = report.error {
                    eprintln!("error: {err}");
                }
            }
            if report.passed {
                Ok(CliOutcome::Success)
            } else {
                Ok(CliOutcome::ExitWithCode(1))
            }
        }
    }
}
