//! Top command bar with CPU identity, global actions, and status strip.

use crate::app::{
    Tab, ZensmuApp, POLL_INTERVAL_OPTIONS_MS, UI_ZOOM_DEFAULT, UI_ZOOM_MAX, UI_ZOOM_MIN,
    UI_ZOOM_STEP,
};
use crate::elevate::CliAction;
use crate::views::theme::*;
use crate::views::widgets::{
    compact_cpu_label, cta_button, format_duration_mmss, format_interval_label,
    format_record_format_short, indicator_icon, panel_frame, split_or_wrap_row, tinted_pill,
    RECORDER_NO_HW_TOOLTIP, REPORT_GITHUB_TOOLTIP,
};
use eframe::egui::{self, RichText, Stroke};

/// Top command bar with brand, compact CPU identity, global actions, and a clean non-overlapping status strip.
pub fn render_top_bar(app: &mut ZensmuApp, ctx: &egui::Context) {
    egui::TopBottomPanel::top("top_bar")
        .frame(panel_frame(egui::Margin::symmetric(14, 8)))
        .show(ctx, |ui| {
            let busy = app.runner.is_busy();
            let has_hw = app.hw.is_some();
            let cpu_badge = app.hw.as_ref().map(|hw| {
                let full_brand = hw
                    .cpuid
                    .as_ref()
                    .map(|c| c.brand.as_str())
                    .filter(|b| !b.is_empty())
                    .unwrap_or_else(|| hw.codename.display_name());
                let short_cpu = compact_cpu_label(full_brand);
                let badge = format!("{short_cpu} · SMU {}", hw.driver.smu_version);
                let ccd_part = if hw.topology.ccd_count > 1 {
                    format!(" ({} CCD)", hw.topology.ccd_count)
                } else {
                    String::new()
                };
                let hover = format!(
                    "{full_brand}\nCodename: {} · {}C/{}T{ccd_part} · SMU {}",
                    hw.codename.slug(),
                    hw.topology.physical_cores,
                    hw.topology.logical_cpus,
                    hw.driver.smu_version
                );
                (badge, hover)
            });

            // Row 1: Brand + compact CPU pill (left) and global telemetry/SMU/zoom controls (right).
            split_or_wrap_row(
                ui,
                "top_bar_primary_row",
                |ui| {
                    ui.label(
                        RichText::new("zensmu")
                            .strong()
                            .size(21.0)
                            .color(ACCENT_CRIMSON),
                    );
                    ui.separator();

                    if let Some((badge, hover)) = &cpu_badge {
                        egui::Frame::NONE
                            .fill(BG_ELEVATED)
                            .stroke(Stroke::new(1.0_f32, BORDER_CONTROL))
                            .corner_radius(egui::CornerRadius::same(12))
                            .inner_margin(egui::Margin::symmetric(9, 3))
                            .show(ui, |ui| {
                                ui.label(RichText::new(badge).small().strong().color(TEXT_PRIMARY))
                                    .on_hover_text(hover);
                            });
                    } else {
                        tinted_pill(ui, "ryzen_smu not detected", ACCENT_AMBER, PILL_ALPHA_AMBER);
                    }
                },
                |ui| {
                    let mut selected_ms = app.poll_interval_ms;
                    egui::ComboBox::from_id_salt("poll_rate_combo")
                        .width(76.0)
                        .selected_text(format_interval_label(selected_ms))
                        .show_ui(ui, |ui| {
                            for ms in POLL_INTERVAL_OPTIONS_MS {
                                ui.selectable_value(
                                    &mut selected_ms,
                                    ms,
                                    format_interval_label(ms),
                                );
                            }
                        });
                    if selected_ms != app.poll_interval_ms {
                        app.set_poll_interval_ms(selected_ms);
                    }

                    let pause_label = if app.telemetry_paused {
                        "Resume"
                    } else {
                        "Pause"
                    };
                    if ui
                        .add_enabled(has_hw, egui::Button::new(pause_label))
                        .on_hover_text("Pause or resume live PM table telemetry polling (Ctrl+P)")
                        .clicked()
                    {
                        app.set_telemetry_paused(!app.telemetry_paused);
                    }

                    ui.separator();

                    if ui
                        .add_enabled(has_hw && !busy, egui::Button::new("Refresh"))
                        .on_hover_text("Read current CO, Curve Shaper, and PBO state")
                        .clicked()
                    {
                        app.dispatch_cli(CliAction::Status, ctx);
                    }

                    if ui
                        .add_enabled(has_hw && !busy, egui::Button::new("Rollback"))
                        .on_hover_text("Preview rollback to last pre-change snapshot (dry-run first)")
                        .clicked()
                    {
                        app.dispatch_cli(CliAction::Rollback { dry_run: true }, ctx);
                    }

                    if ui
                        .add_enabled(has_hw && !busy, egui::Button::new("Reset"))
                        .on_hover_text("Preview reset to boot baseline (dry-run first)")
                        .clicked()
                    {
                        app.dispatch_cli(CliAction::Reset { dry_run: true }, ctx);
                    }

                    ui.separator();

                    if ui
                        .add_enabled(
                            app.ui_zoom > UI_ZOOM_MIN + 0.001,
                            egui::Button::new("A-").small(),
                        )
                        .on_hover_text("Decrease UI scale (Ctrl -)")
                        .clicked()
                    {
                        app.adjust_ui_zoom(-UI_ZOOM_STEP, ctx);
                    }

                    let zoom_pct = format!("{:.0}%", app.ui_zoom * 100.0);
                    if ui
                        .add(egui::Button::new(RichText::new(zoom_pct).monospace()).small())
                        .on_hover_text("Reset UI scale to 100% (Ctrl 0)")
                        .clicked()
                    {
                        app.set_ui_zoom(UI_ZOOM_DEFAULT, ctx);
                    }

                    if ui
                        .add_enabled(
                            app.ui_zoom < UI_ZOOM_MAX - 0.001,
                            egui::Button::new("A+").small(),
                        )
                        .on_hover_text("Increase UI scale (Ctrl +)")
                        .clicked()
                    {
                        app.adjust_ui_zoom(UI_ZOOM_STEP, ctx);
                    }
                },
            );

            ui.add_space(4.0);

            // Row 2: Compact wrapped status strip (privilege, boot persistence, crash guard, topology).
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 4.0);

                if app.is_root {
                    tinted_pill(
                        ui,
                        "ROOT (uid 0) · run unprivileged",
                        ACCENT_CRIMSON,
                        PILL_ALPHA_CRIMSON,
                    );
                } else {
                    tinted_pill(
                        ui,
                        "Unprivileged · pkexec on apply",
                        ACCENT_EMERALD,
                        PILL_ALPHA_EMERALD,
                    );
                }

                if app.co_snapshot.is_some() || app.pbo_status.is_some() {
                    let tuned_n = app.tuned_param_count();
                    let (stock_text, stock_fg, stock_bg, stock_stroke, stock_hover) = if tuned_n > 0
                    {
                        (
                            format!("Tuned: {tuned_n}≠stock"),
                            ACCENT_AMBER,
                            tinted_bg(ACCENT_AMBER, PILL_ALPHA_AMBER),
                            ACCENT_AMBER.linear_multiply(0.55),
                            "One or more CO / Shaper / PBO parameters differ from factory stock. Click to inspect PBO & stock defaults.",
                        )
                    } else {
                        (
                            "Stock".to_string(),
                            ACCENT_EMERALD,
                            tinted_bg(ACCENT_EMERALD, PILL_ALPHA_EMERALD),
                            ACCENT_EMERALD.linear_multiply(0.55),
                            "All readable CO, Shaper, and PBO limits match CPU factory stock defaults.",
                        )
                    };
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(stock_text).small().strong().color(stock_fg),
                            )
                            .fill(stock_bg)
                            .stroke(Stroke::new(1.0_f32, stock_stroke))
                            .corner_radius(egui::CornerRadius::same(12)),
                        )
                        .on_hover_text(stock_hover)
                        .clicked()
                    {
                        app.select_tab(Tab::Cpu);
                    }
                }

                let boot_on = app.persist_status.service_enabled;
                let (boot_text, boot_fg, boot_bg, boot_stroke, boot_hover) = if boot_on {
                    (
                        "Boot: enabled",
                        ACCENT_EMERALD,
                        tinted_bg(ACCENT_EMERALD, PILL_ALPHA_EMERALD),
                        ACCENT_EMERALD.linear_multiply(0.55),
                        if app.persist_status.active_profile_exists {
                            "Boot service enabled. Click to inspect the active profile in System."
                        } else {
                            "Boot service enabled, but there is no active profile to apply. Click to manage in System."
                        },
                    )
                } else {
                    (
                        "Boot: disabled",
                        TEXT_MUTED,
                        BG_ELEVATED,
                        BORDER_CONTROL,
                        "Boot service disabled. Click to configure in System.",
                    )
                };
                if ui
                    .add(
                        egui::Button::new(RichText::new(boot_text).small().strong().color(boot_fg))
                            .fill(boot_bg)
                            .stroke(Stroke::new(1.0_f32, boot_stroke))
                            .corner_radius(egui::CornerRadius::same(12)),
                    )
                    .on_hover_text(boot_hover)
                    .clicked()
                {
                    app.select_tab(Tab::System);
                }

                let (guard_text, guard_fg, guard_bg, guard_stroke, guard_hover) =
                    if app.profile_editor.boot_guard_tripped {
                        (
                            "Guard: TRIPPED",
                            ACCENT_CRIMSON,
                            tinted_bg(ACCENT_CRIMSON, PILL_ALPHA_CRIMSON),
                            ACCENT_CRIMSON.linear_multiply(0.60),
                            "Boot-loop crash guard tripped — auto-apply halted. Click to inspect or clear in System.",
                        )
                    } else {
                        (
                            "Guard: Clean",
                            ACCENT_EMERALD,
                            tinted_bg(ACCENT_EMERALD, PILL_ALPHA_EMERALD),
                            ACCENT_EMERALD.linear_multiply(0.55),
                            "Boot-loop crash guard is armed and clean. Click to view safety status.",
                        )
                    };
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(guard_text).small().strong().color(guard_fg),
                        )
                        .fill(guard_bg)
                        .stroke(Stroke::new(1.0_f32, guard_stroke))
                        .corner_radius(egui::CornerRadius::same(12)),
                    )
                    .on_hover_text(guard_hover)
                    .clicked()
                {
                    app.select_tab(Tab::System);
                }

                let acpi_warns = app.acpi_report.warning_count();
                let clock_capped = app
                    .acpi_report
                    .cpufreq
                    .as_ref()
                    .is_some_and(|c| c.has_cap());
                if app.persist_status.enforce_service_active
                    || acpi_warns > 0
                    || clock_capped
                {
                    let (ctext, cfg, cbg, cstroke, chover) = if app
                        .persist_status
                        .enforce_service_active
                        && !clock_capped
                    {
                        (
                            "Enforce: ON".to_string(),
                            ACCENT_EMERALD,
                            tinted_bg(ACCENT_EMERALD, PILL_ALPHA_EMERALD),
                            ACCENT_EMERALD.linear_multiply(0.55),
                            "zensmu-enforce.service is active and restoring limits overwritten by firmware/ACPI.",
                        )
                    } else {
                        let label = if acpi_warns > 0 && clock_capped {
                            format!("Conflicts: {acpi_warns} + Clock Cap")
                        } else if clock_capped {
                            "Clocks Capped".to_string()
                        } else {
                            format!("Conflicts: {acpi_warns}")
                        };
                        (
                            label,
                            ACCENT_AMBER,
                            tinted_bg(ACCENT_AMBER, PILL_ALPHA_AMBER),
                            ACCENT_AMBER.linear_multiply(0.55),
                            "Firmware ACPI/EC handlers, competing drivers, or cpufreq caps detected. Click to inspect & mitigate in System.",
                        )
                    };
                    if ui
                        .add(
                            egui::Button::new(RichText::new(ctext).small().strong().color(cfg))
                                .fill(cbg)
                                .stroke(Stroke::new(1.0_f32, cstroke))
                                .corner_radius(egui::CornerRadius::same(12)),
                        )
                        .on_hover_text(chover)
                        .clicked()
                    {
                        app.select_tab(Tab::System);
                    }
                }

                if app.recorder.is_recording() {
                    let elapsed = format_duration_mmss(app.recorder.elapsed_secs());
                    let sample_count = app.recorder.live_samples();
                    let label = format!("Stop REC {elapsed} ({sample_count})");
                    let hover = app
                        .recorder
                        .active_path()
                        .map(|p| {
                            format!(
                                "Recording {} telemetry ({sample_count} samples) to {}\nClick to flush and stop.",
                                format_record_format_short(app.recorder.format),
                                p.display()
                            )
                        })
                        .unwrap_or_else(|| "Stop active telemetry recording and flush to disk.".into());
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        indicator_icon(ui, ACCENT_CRIMSON, false);
                        if ui
                            .add(
                                cta_button(label, CTA_CRIMSON)
                                    .small()
                                    .corner_radius(egui::CornerRadius::same(12)),
                            )
                            .on_hover_text(hover)
                            .clicked()
                        {
                            app.toggle_recording();
                        }
                    });
                } else {
                    let hover = if has_hw {
                        format!(
                            "Start unprivileged {} telemetry recording (configure format, tag & daemon in Profiles & Safety)",
                            format_record_format_short(app.recorder.format)
                        )
                    } else {
                        RECORDER_NO_HW_TOOLTIP.into()
                    };
                    if ui
                        .add_enabled(
                            has_hw,
                            egui::Button::new(
                                RichText::new("• Record")
                                    .small()
                                    .strong()
                                    .color(ACCENT_CRIMSON),
                            )
                            .fill(tinted_bg(ACCENT_CRIMSON, PILL_ALPHA_CRIMSON))
                            .stroke(Stroke::new(1.0_f32, ACCENT_CRIMSON.linear_multiply(0.55)))
                            .corner_radius(egui::CornerRadius::same(12)),
                        )
                        .on_hover_text(hover)
                        .clicked()
                    {
                        app.toggle_recording();
                    }
                }

                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("Report CPU / Issue")
                                .small()
                                .strong()
                                .color(ACCENT_CYAN),
                        )
                        .fill(tinted_bg(ACCENT_CYAN, PILL_ALPHA_CYAN))
                        .stroke(Stroke::new(1.0_f32, ACCENT_CYAN.linear_multiply(0.55)))
                        .corner_radius(egui::CornerRadius::same(12)),
                    )
                    .on_hover_text(REPORT_GITHUB_TOOLTIP)
                    .clicked()
                {
                    app.open_report_modal();
                }
            });
        });
}
