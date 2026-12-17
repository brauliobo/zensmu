//! Automated Curve Optimizer undervolt sweep (`zensmu sweep`) UI card.

use super::theme::*;
use super::widgets::{
    card_frame, cta_button, grid_header_row, render_extreme_warning, render_workload_combo,
    split_or_wrap_row, tinted_pill,
};
use crate::app::{ToastLevel, ZensmuApp};
use crate::elevate::CliAction;
use eframe::egui::{self, RichText, Ui};
use zensmu_core::bench::sweep::{
    default_co_steps, format_sweep_markdown, parse_co_steps, SweepStepStatus,
};
use zensmu_core::hw::identity::HardwareContext;

pub(super) fn render_undervolt_sweep_card(
    app: &mut ZensmuApp,
    hw: &HardwareContext,
    ui: &mut Ui,
    ctx: &egui::Context,
) {
    let Some(bounds) = hw.capabilities.co_bounds else {
        return;
    };
    if hw.capabilities.set_co_all_cores.is_none() {
        return;
    }

    let busy = app.runner.is_busy() || app.bench.running || app.memtest.running;
    let parsed_steps = parse_co_steps(&app.sweep.steps_input);
    let any_below_soft = parsed_steps
        .as_ref()
        .is_ok_and(|steps| steps.iter().any(|&v| v < bounds.soft_min));
    let any_out_of_bounds = parsed_steps
        .as_ref()
        .is_ok_and(|steps| steps.iter().any(|&v| v < bounds.min || v > bounds.max));
    let custom_cmd_trimmed = app.sweep.custom_cmd.trim().to_string();
    let custom_cmd_invalid = app.sweep.use_custom_cmd && custom_cmd_trimmed.is_empty();

    let can_run = !busy
        && parsed_steps.is_ok()
        && !any_out_of_bounds
        && (!any_below_soft || app.sweep.allow_extreme)
        && !custom_cmd_invalid;

    let mut preview_clicked = false;
    let mut copy_md_text: Option<String> = None;

    card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        split_or_wrap_row(
            ui,
            "co_undervolt_sweep_header",
            |ui| {
                ui.label(RichText::new("Automated Undervolt Sweep").strong());
                if let Some(report) = &app.sweep.last_report {
                    if report.cancelled {
                        tinted_pill(ui, "CANCELLED", ACCENT_AMBER, PILL_ALPHA_AMBER);
                    } else if report.passed {
                        tinted_pill(ui, "PASSED", ACCENT_EMERALD, PILL_ALPHA_EMERALD);
                    } else {
                        tinted_pill(ui, "STOPPED ON ISSUE", ACCENT_CRIMSON, PILL_ALPHA_CRIMSON);
                    }
                } else {
                    tinted_pill(
                        ui,
                        "Fail-fast · pkexec on run",
                        ACCENT_CYAN,
                        PILL_ALPHA_CYAN,
                    );
                }
            },
            |ui| {
                if ui
                    .add_enabled(
                        can_run,
                        cta_button("Preview (Dry-Run) & Run Sweep", CTA_CRIMSON),
                    )
                    .on_hover_text(
                        "Preview planned SMU CO steps (--dry-run) and run an automated fail-fast undervolt sweep",
                    )
                    .clicked()
                {
                    preview_clicked = true;
                }
            },
        );

        ui.add_space(6.0);
        ui.label(
            RichText::new(
                "Steps through all-core Curve Optimizer offsets, measures sustained clocks, Tctl, PPT, and MCE deltas, stops on the first issue, and restores your pre-sweep state unless configured to keep the deepest passing offset.",
            )
            .small()
            .color(TEXT_MUTED),
        );

        ui.add_space(8.0);
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("CO Steps:").small().color(TEXT_MUTED));
                let steps_w = ui.available_width().clamp(120.0, 210.0);
                ui.add(
                    egui::TextEdit::singleline(&mut app.sweep.steps_input)
                        .desired_width(steps_w)
                        .font(egui::TextStyle::Monospace)
                        .hint_text("0,-10,-15,-20,-25,-30"),
                );
                if ui
                    .button("Default")
                    .on_hover_text("Reset step sequence to safe defaults for this CPU")
                    .clicked()
                {
                    app.sweep.steps_input = default_co_steps(hw)
                        .into_iter()
                        .map(|s| s.to_string())
                        .collect::<Vec<_>>()
                        .join(",");
                }
                if ui
                    .button("Fine 1-step")
                    .on_hover_text("Populate 1-unit steps down to this CPU's soft floor")
                    .clicked()
                {
                    let start = (bounds.soft_min + 10).min(-15);
                    if let Ok(steps) = zensmu_core::bench::sweep::build_co_range(
                        start,
                        bounds.soft_min,
                        1,
                    ) {
                        app.sweep.steps_input = steps
                            .into_iter()
                            .map(|s| s.to_string())
                            .collect::<Vec<_>>()
                            .join(",");
                    }
                }

                ui.label(RichText::new("Cooldown:").small().color(TEXT_MUTED));
                egui::ComboBox::from_id_salt("co_sweep_cooldown_combo")
                    .width(68.0)
                    .selected_text(format!("{}s", app.sweep.cooldown_secs))
                    .show_ui(ui, |ui| {
                        for secs in [0u64, 3, 5, 10] {
                            ui.selectable_value(
                                &mut app.sweep.cooldown_secs,
                                secs,
                                format!("{secs}s"),
                            );
                        }
                    });
            });

            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut app.sweep.use_custom_cmd, false, "Built-in Stress");
                ui.selectable_value(&mut app.sweep.use_custom_cmd, true, "Custom Command");

                if app.sweep.use_custom_cmd {
                    let cmd_w = ui.available_width().clamp(140.0, 280.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut app.sweep.custom_cmd)
                            .desired_width(cmd_w)
                            .font(egui::TextStyle::Monospace)
                            .hint_text("stress-ng --cpu 0 --timeout 30s"),
                    );
                } else {
                    render_workload_combo(ui, "co_sweep_workload_combo", 122.0, &mut app.sweep.workload);
                    if app.sweep.workload == zensmu_core::bench::BenchWorkload::Memory {
                        super::widgets::render_memory_percent_combo(
                            ui,
                            "co_sweep_ram_combo",
                            74.0,
                            &mut app.sweep.memory_percent,
                        );
                    }

                    ui.label(RichText::new("Duration:").small().color(TEXT_MUTED));
                    egui::ComboBox::from_id_salt("co_sweep_duration_combo")
                        .width(74.0)
                        .selected_text(format!("{}s", app.sweep.duration_secs))
                        .show_ui(ui, |ui| {
                            for secs in [10u64, 30, 60, 120] {
                                ui.selectable_value(
                                    &mut app.sweep.duration_secs,
                                    secs,
                                    format!("{secs}s"),
                                );
                            }
                        });
                }
            });

            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(
                    &mut app.sweep.per_core,
                    "Per-Core Auto-Tune (back off failing cores individually)",
                );
                ui.checkbox(
                    &mut app.sweep.refine_step_one,
                    "Step-1 Refine (auto-refine failing coarse gaps by 1)",
                );
                ui.checkbox(
                    &mut app.sweep.soak,
                    "Burst Soak (continuous +0.5s gap, +1 per-core back-off)",
                );
                ui.checkbox(
                    &mut app.sweep.keep_last_passed,
                    "Keep deepest passing CO after sweep",
                );
                ui.checkbox(
                    &mut app.sweep.allow_extreme,
                    format!("Allow Extreme (< {} soft floor)", bounds.soft_min),
                );
            });
        });

        if let Err(err) = &parsed_steps {
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!("Invalid steps: {err}"))
                    .small()
                    .color(ACCENT_CRIMSON),
            );
        } else if any_out_of_bounds {
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!(
                    "Every CO step must be within hardware bounds {}..=+{}.",
                    bounds.min, bounds.max
                ))
                .small()
                .color(ACCENT_CRIMSON),
            );
        } else if any_below_soft && !app.sweep.allow_extreme {
            ui.add_space(4.0);
            render_extreme_warning(
                ui,
                &format!(
                    "One or more steps are below the conservative soft floor ({}); enable 'Allow Extreme' to proceed.",
                    bounds.soft_min
                ),
            );
        }
        if custom_cmd_invalid {
            ui.add_space(4.0);
            ui.label(
                RichText::new("Enter a custom benchmark command or switch back to Built-in Stress.")
                    .small()
                    .color(ACCENT_AMBER),
            );
        }
        if let Some(err) = &app.sweep.error {
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!("Error: {err}"))
                    .small()
                    .color(ACCENT_CRIMSON),
            );
        }

        if let Some(report) = &app.sweep.last_report {
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);

            split_or_wrap_row(
                ui,
                "co_sweep_report_summary",
                |ui| {
                    let deepest = report
                        .last_passed_co
                        .map(|c| format!("Deepest PASS: {c:+}"))
                        .unwrap_or_else(|| "Deepest PASS: none".into());
                    ui.label(
                        RichText::new(format!(
                            "{} · {:.1}s total · {deepest}",
                            report.workload_label, report.total_duration_secs
                        ))
                        .small()
                        .color(TEXT_MUTED),
                    );
                },
                |ui| {
                    if ui
                        .button("Copy Markdown Table")
                        .on_hover_text("Copy a GitHub-Flavored Markdown comparison table to clipboard")
                        .clicked()
                    {
                        copy_md_text = Some(format_sweep_markdown(report));
                    }
                },
            );

            if report.per_core && !report.recommended_per_core.is_empty() {
                ui.add_space(4.0);
                let curve =
                    zensmu_core::bench::sweep::format_per_core_curve(&report.recommended_per_core);
                let stable_tag = report
                    .soak_stable_secs
                    .map(|s| {
                        format!(
                            "  ·  Error-free: {}",
                            zensmu_core::bench::sweep::format_duration_mm_ss(s)
                        )
                    })
                    .unwrap_or_default();
                ui.label(
                    RichText::new(format!("Recommended Per-Core CO: {curve}{stable_tag}"))
                        .small()
                        .strong()
                        .monospace()
                        .color(ACCENT_EMERALD),
                );
            }
            if let Some(perf) = zensmu_core::bench::sweep::format_perf_summary(report) {
                ui.add_space(3.0);
                let stretched = report.perf_delta_pct.is_some_and(|d| d < -2.0);
                ui.label(
                    RichText::new(format!("Performance (baseline → final): {perf}"))
                        .small()
                        .monospace()
                        .color(if stretched {
                            ACCENT_AMBER
                        } else {
                            ACCENT_CYAN
                        }),
                );
            }

            if let Some(restored) = &report.restored_state {
                ui.add_space(3.0);
                ui.label(
                    RichText::new(format!("Post-sweep state: {restored}"))
                        .small()
                        .color(TEXT_MUTED),
                );
            }

            if !report.results.is_empty() {
                ui.add_space(6.0);
                egui::ScrollArea::horizontal()
                    .id_salt("co_sweep_results_scroll")
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        egui::Grid::new("co_sweep_results_grid")
                            .num_columns(6)
                            .striped(true)
                            .spacing([12.0, 5.0])
                            .show(ui, |ui| {
                                grid_header_row(
                                    ui,
                                    &[
                                        "CO",
                                        "Status",
                                        "Avg / Peak MHz",
                                        "Avg / Peak Temp",
                                        "Avg / Peak PPT",
                                        "MCE Delta",
                                    ],
                                );

                                for row in &report.results {
                                    let status_color = match row.status {
                                        SweepStepStatus::Passed => ACCENT_EMERALD,
                                        SweepStepStatus::Cancelled => ACCENT_AMBER,
                                        _ => ACCENT_CRIMSON,
                                    };
                                    ui.label(
                                        RichText::new(format!("{:+}", row.co_margin))
                                            .small()
                                            .strong()
                                            .monospace()
                                            .color(TEXT_BRIGHT),
                                    );
                                    ui.label(
                                        RichText::new(row.status.table_label(row.exit_code))
                                            .small()
                                            .strong()
                                            .monospace()
                                            .color(status_color),
                                    );
                                    ui.label(
                                        RichText::new(format_pair(
                                            row.avg_all_core_mhz,
                                            row.peak_all_core_mhz,
                                            0,
                                            "MHz",
                                        ))
                                        .small()
                                        .monospace()
                                        .color(TEXT_PRIMARY),
                                    );
                                    ui.label(
                                        RichText::new(format_pair(
                                            row.avg_temp_c,
                                            row.peak_temp_c,
                                            1,
                                            "°C",
                                        ))
                                        .small()
                                        .monospace()
                                        .color(TEXT_PRIMARY),
                                    );
                                    ui.label(
                                        RichText::new(format_pair(
                                            row.avg_power_w,
                                            row.peak_power_w,
                                            1,
                                            "W",
                                        ))
                                        .small()
                                        .monospace()
                                        .color(TEXT_PRIMARY),
                                    );
                                    let has_mce = row.mce_delta_corrected > 0
                                        || row.mce_delta_uncorrected > 0
                                        || !row.new_mce_lines.is_empty();
                                    ui.label(
                                        RichText::new(format!(
                                            "CE +{} · UE +{}",
                                            row.mce_delta_corrected, row.mce_delta_uncorrected
                                        ))
                                        .small()
                                        .monospace()
                                        .color(if has_mce { ACCENT_CRIMSON } else { TEXT_MUTED }),
                                    );
                                    ui.end_row();
                                }
                            });
                    });
            }

            if let Some(failed) = report
                .results
                .iter()
                .find(|r| r.status != SweepStepStatus::Passed)
            {
                if let Some(err) = &failed.error {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("CO {:+} detail: {err}", failed.co_margin))
                            .small()
                            .color(ACCENT_CRIMSON),
                    );
                }
            }
        }
    });

    if let Some(md) = copy_md_text {
        ctx.copy_text(md);
        app.set_toast(
            ToastLevel::Success,
            "Copied undervolt sweep Markdown table to clipboard.",
        );
    }

    if preview_clicked {
        if let Ok(steps) = parsed_steps {
            app.dispatch_cli(
                CliAction::Sweep {
                    steps,
                    duration_secs: app.sweep.duration_secs,
                    workload: app.sweep.workload,
                    cooldown_secs: app.sweep.cooldown_secs,
                    keep_last_passed: app.sweep.keep_last_passed,
                    per_core: app.sweep.per_core,
                    refine_step_one: app.sweep.refine_step_one,
                    soak: app.sweep.soak,
                    memory_percent: app.sweep.memory_percent,
                    allow_extreme: app.sweep.allow_extreme,
                    custom_cmd: app
                        .sweep
                        .use_custom_cmd
                        .then_some(custom_cmd_trimmed)
                        .filter(|s| !s.is_empty()),
                    dry_run: true,
                },
                ctx,
            );
        }
    }
}

fn format_pair(avg: Option<f32>, peak: Option<f32>, decimals: usize, unit: &str) -> String {
    zensmu_core::fmt::format_opt_pair(avg, peak, decimals, " / ", unit, "—")
}
