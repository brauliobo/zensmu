//! Unprivileged multi-threaded DRAM / UMC / FCLK stability test card.

use super::theme::*;
use super::widgets::{
    card_frame, cta_button, grid_header_row, split_or_wrap_row, tinted_pill,
    UNPRIVILEGED_NO_PKEXEC_LABEL,
};
use crate::app::ZensmuApp;
use eframe::egui::{self, RichText, Ui};
use zensmu_core::bench::CoreBenchStatus;

pub(super) fn render_memory_stress_card(app: &mut ZensmuApp, ui: &mut Ui, ctx: &egui::Context) {
    let running = app.memtest.running;
    let busy_other = app.bench.running || app.runner.is_busy();
    let logical_cpus = app
        .hw
        .as_ref()
        .map(|h| h.topology.logical_cpus.max(1))
        .unwrap_or(16);
    let physical_cores = app
        .hw
        .as_ref()
        .map(|h| h.topology.physical_cores.max(1))
        .unwrap_or(8);

    let mut thread_opts: Vec<(Option<usize>, String)> = vec![
        (None, format!("All ({logical_cpus})")),
        (Some(1), "1 thread".into()),
    ];
    for n in [2, 4, 8, physical_cores] {
        if n > 1 && n < logical_cpus && !thread_opts.iter().any(|(opt, _)| *opt == Some(n)) {
            thread_opts.push((Some(n), format!("{n} threads")));
        }
    }
    let selected_thr_label = thread_opts
        .iter()
        .find(|(opt, _)| *opt == app.memtest.threads)
        .map(|(_, l)| l.clone())
        .unwrap_or_else(|| {
            app.memtest
                .threads
                .map(|n| format!("{n} threads"))
                .unwrap_or_else(|| format!("All ({logical_cpus})"))
        });

    let mut start_clicked = false;
    let mut stop_clicked = false;

    card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        split_or_wrap_row(
            ui,
            "mem_stress_header",
            |ui| {
                ui.label(RichText::new("Memory Stress Test (DRAM / UMC / FCLK)").strong());
                if running {
                    tinted_pill(ui, "RUNNING", ACCENT_CYAN, PILL_ALPHA_CYAN);
                } else if let Some(report) = &app.memtest.last_report {
                    if report.cancelled {
                        tinted_pill(ui, "CANCELLED", ACCENT_AMBER, PILL_ALPHA_AMBER);
                    } else if report.passed {
                        tinted_pill(ui, "PASSED", ACCENT_EMERALD, PILL_ALPHA_EMERALD);
                    } else {
                        tinted_pill(ui, "FAILED", ACCENT_CRIMSON, PILL_ALPHA_CRIMSON);
                    }
                } else {
                    tinted_pill(
                        ui,
                        UNPRIVILEGED_NO_PKEXEC_LABEL,
                        ACCENT_EMERALD,
                        PILL_ALPHA_EMERALD,
                    );
                }
            },
            |ui| {
                if running {
                    if ui
                        .add(cta_button("Stop Memory Test", CTA_CRIMSON))
                        .on_hover_text("Stop the running DRAM stability test cleanly")
                        .clicked()
                    {
                        stop_clicked = true;
                    }
                } else if ui
                    .add_enabled(
                        app.hw.is_some() && !busy_other,
                        cta_button("Run Memory Test", CTA_EMERALD),
                    )
                    .on_hover_text(
                        "Verify DRAM timings, UMC, and FCLK stability with L3-bypassing memory patterns (no root needed)",
                    )
                    .clicked()
                {
                    start_clicked = true;
                }
            },
        );

        ui.add_space(6.0);
        ui.label(
            RichText::new(
                "Allocates L3-bypassing DRAM buffers across threads using coprime-strided 64-bit alternating patterns, invert+rotate RMW, bit-exact checksums, and MCE/EDAC error checking.",
            )
            .small()
            .color(TEXT_MUTED),
        );

        ui.add_space(8.0);
        ui.add_enabled_ui(!running, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Duration:").small().color(TEXT_MUTED));
                egui::ComboBox::from_id_salt("mem_stress_duration_combo")
                    .width(78.0)
                    .selected_text(format!("{}s", app.memtest.duration_secs))
                    .show_ui(ui, |ui| {
                        for secs in [10u64, 30, 60, 120, 300] {
                            ui.selectable_value(
                                &mut app.memtest.duration_secs,
                                secs,
                                format!("{secs}s"),
                            );
                        }
                    });

                ui.label(RichText::new("Threads:").small().color(TEXT_MUTED));
                egui::ComboBox::from_id_salt("mem_stress_threads_combo")
                    .width(120.0)
                    .selected_text(&selected_thr_label)
                    .show_ui(ui, |ui| {
                        for (opt, lbl) in &thread_opts {
                            ui.selectable_value(&mut app.memtest.threads, *opt, lbl);
                        }
                    });

                super::widgets::render_memory_percent_combo(
                    ui,
                    "mem_stress_ram_combo",
                    74.0,
                    &mut app.memtest.memory_percent,
                );
            });
        });

        if running {
            ui.add_space(8.0);
            if let Some(p) = &app.memtest.progress {
                let frac = (p.elapsed_secs / (p.target_secs.max(1) as f64)).clamp(0.0, 1.0) as f32;
                let mut readout = format!(
                    "{} thr ({} MiB DRAM) · {:.2} GiB verified · {:.1}s / {}s",
                    p.threads, p.total_buffer_mb, p.bytes_verified_gb, p.elapsed_secs, p.target_secs
                );
                if let Some(temp_c) = p.latest_temp_c {
                    readout.push_str(&format!(" · {temp_c:.1} °C"));
                }
                if let Some(power_w) = p.latest_power_w {
                    readout.push_str(&format!(" · {power_w:.1} W"));
                }

                split_or_wrap_row(
                    ui,
                    "mem_stress_progress_caption",
                    |ui| {
                        ui.spinner();
                        ui.label(
                            RichText::new(&readout)
                                .small()
                                .monospace()
                                .color(TEXT_PRIMARY),
                        );
                    },
                    |ui| {
                        ui.label(
                            RichText::new(format!("{:.0}%", frac * 100.0))
                                .small()
                                .strong()
                                .monospace()
                                .color(ACCENT_CYAN),
                        );
                    },
                );
                ui.add_space(4.0);
                ui.add(
                    egui::ProgressBar::new(frac)
                        .desired_height(10.0)
                        .corner_radius(egui::CornerRadius::same(4))
                        .fill(ACCENT_CYAN),
                );
            } else {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(
                        RichText::new("Allocating L3-bypassing DRAM buffers…")
                            .small()
                            .color(TEXT_MUTED),
                    );
                });
            }
        }

        if let Some(err) = &app.memtest.error {
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!("Error: {err}"))
                    .small()
                    .color(ACCENT_CRIMSON),
            );
        }

        if let Some(report) = &app.memtest.last_report {
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);

            egui::ScrollArea::horizontal()
                .id_salt("mem_stress_results_scroll")
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    egui::Grid::new("mem_stress_results_grid")
                        .num_columns(6)
                        .striped(true)
                        .spacing([14.0, 5.0])
                        .show(ui, |ui| {
                            grid_header_row(
                                ui,
                                &[
                                    "Result",
                                    "Duration / Workers",
                                    "Verified",
                                    "Throughput",
                                    "Peak Temp / PPT",
                                    "MCE Delta",
                                ],
                            );

                            let (status_tag, status_color) = match report.status {
                                CoreBenchStatus::Passed => ("PASS", ACCENT_EMERALD),
                                CoreBenchStatus::FailedMce => ("FAIL (MCE)", ACCENT_CRIMSON),
                                CoreBenchStatus::FailedCompute => {
                                    ("FAIL (COMPUTE)", ACCENT_CRIMSON)
                                }
                                CoreBenchStatus::Cancelled => ("CANCELLED", ACCENT_AMBER),
                            };
                            ui.label(
                                RichText::new(status_tag)
                                    .small()
                                    .strong()
                                    .monospace()
                                    .color(status_color),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "{:.2}s · {} thr ({} MiB)",
                                    report.duration_secs, report.threads, report.total_buffer_mb
                                ))
                                .small()
                                .monospace()
                                .color(TEXT_PRIMARY),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "{:.2} GiB ({} iter)",
                                    report.bytes_verified_gb, report.iterations
                                ))
                                .small()
                                .monospace()
                                .color(TEXT_PRIMARY),
                            );
                            ui.label(
                                RichText::new(format!("{:.2} GB/s", report.throughput_gb_s))
                                    .small()
                                    .strong()
                                    .monospace()
                                    .color(ACCENT_CYAN),
                            );
                            let temp_s = report
                                .peak_temp_c
                                .map(|c| format!("{c:.1} °C"))
                                .unwrap_or_else(|| "—".into());
                            let pwr_s = report
                                .peak_power_w
                                .map(|w| format!("{w:.1} W"))
                                .unwrap_or_else(|| "—".into());
                            ui.label(
                                RichText::new(format!("{temp_s} / {pwr_s}"))
                                    .small()
                                    .monospace()
                                    .color(TEXT_PRIMARY),
                            );
                            let has_mce = report.mce_delta_corrected > 0
                                || report.mce_delta_uncorrected > 0
                                || !report.new_mce_lines.is_empty();
                            ui.label(
                                RichText::new(format!(
                                    "CE +{} · UE +{}",
                                    report.mce_delta_corrected, report.mce_delta_uncorrected
                                ))
                                .small()
                                .monospace()
                                .color(if has_mce { ACCENT_CRIMSON } else { TEXT_MUTED }),
                            );
                            ui.end_row();
                        });
                });

            if let Some(err) = &report.error {
                ui.add_space(4.0);
                ui.label(RichText::new(err).small().color(ACCENT_CRIMSON));
            }
            let decoded = zensmu_core::bench::decode_mce_lines(&report.new_mce_lines);
            for d in decoded.iter().take(4) {
                ui.add_space(3.0);
                ui.label(
                    RichText::new(format!("Decoded MCE: {}", d.summary_line()))
                        .small()
                        .strong()
                        .color(ACCENT_AMBER),
                );
            }
            for raw in report.new_mce_lines.iter().take(3) {
                ui.label(RichText::new(raw).small().monospace().color(ACCENT_CRIMSON));
            }
        }
    });

    if start_clicked {
        app.start_memtest(ctx);
    }
    if stop_clicked {
        app.stop_memtest();
    }
}
