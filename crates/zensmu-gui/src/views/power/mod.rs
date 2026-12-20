//! PBO power/current/thermal limits, scalar, Fmax, and APU DPTC tab.

mod apu;

use crate::app::ZensmuApp;
use crate::elevate::CliAction;
use crate::views::theme::*;
use crate::views::widgets::{
    capability_disabled_hint, collapsible_card, cta_button, flag_pill, format_board_caps_summary,
    fused_soft_note, grid_header_row, opt_f32, optional_fused_pill, render_extreme_warning,
    render_limit_slider_row, render_no_hardware_placeholder, split_or_wrap_row, LimitSliderRow,
};
use apu::render_apu_dptc_card;
use eframe::egui::{self, RichText, Ui};
use zensmu_core::ops::pbo::{
    tctl_max_c_for, EDC_MAX_A, EDC_MIN_A, EDC_SOFT_MAX_A, FMAX_MAX_MHZ, FMAX_MIN_MHZ, SCALAR_MAX,
    SCALAR_MIN, SCALAR_SOFT_MAX, TCTL_MIN_C, TCTL_SOFT_MAX_C, TDC_MAX_A, TDC_MIN_A, TDC_SOFT_MAX_A,
};
use zensmu_core::safety::bounds::{fmax_soft_max_mhz, ppt_limits_for};

/// Power & Boost section: PBO Power/Thermal Limits, Scalar, Fmax Boost Limit, and APU DPTC.
pub(in crate::views) fn render_power_boost_section(
    app: &mut ZensmuApp,
    ui: &mut Ui,
    ctx: &egui::Context,
) {
    let Some(hw) = app.hw.clone() else {
        render_no_hardware_placeholder(app, ui);
        return;
    };

    let busy = app.runner.is_busy();
    let fused = app.pbo_status.as_ref().map(|s| s.fused.clone());
    let telem = app.latest_telemetry.clone();
    let caps = &hw.capabilities;
    let ppt = ppt_limits_for(hw.codename);
    let current_fmax = app.pbo_status.as_ref().and_then(|status| status.fmax_mhz);
    let ppt_cap = app.board_caps.get("pbo.ppt_w").copied();
    let tdc_cap = app.board_caps.get("pbo.tdc_a").copied();
    let edc_cap = app.board_caps.get("pbo.edc_a").copied();
    let tctl_cap = app.board_caps.get("pbo.tctl_c").copied();
    let learned_caps_summary = if app.board_caps.is_empty() {
        None
    } else {
        Some(format_board_caps_summary(&app.board_caps))
    };

    render_cpufreq_controls_card(app, ui, ctx, busy);

    collapsible_card(
        ui,
        "pbo_controls_card",
        "Precision Boost Overdrive (PBO) Limits",
        true,
        |ui| {
            split_or_wrap_row(
                ui,
                "pbo_controls_header",
                |ui| {
                    ui.label(
                        RichText::new("PPT, TDC, EDC, Tctl, Scalar & Fmax")
                            .small()
                            .color(TEXT_MUTED),
                    );
                },
                |ui| {
                    if ui
                        .button("Sync from Live")
                        .on_hover_text(
                            "Reset edited PBO sliders to live telemetry and mailbox values",
                        )
                        .clicked()
                    {
                        app.pbo_editor.clear_dirty();
                        if let Some(snap) = app.latest_telemetry.clone() {
                            app.pbo_editor.sync_from_telemetry(&snap);
                        }
                        if let Some(status) = app.pbo_status.clone() {
                            app.pbo_editor.sync_from_status(&status, true);
                        }
                    }
                    if ui
                    .add_enabled(fused.is_some(), egui::Button::new("Load Stock Defaults"))
                    .on_hover_text(
                        "Populate PBO sliders with the CPU's fused factory defaults and Scalar 1x",
                    )
                    .clicked()
                {
                    if let Some(ref f) = fused {
                        if let Some(v) = f.ppt_w {
                            app.pbo_editor.ppt_w = v;
                            app.pbo_editor.ppt_enabled = true;
                            app.pbo_editor.ppt_dirty = true;
                        }
                        if let Some(v) = f.vdd_tdc_a {
                            app.pbo_editor.tdc_a = v;
                            app.pbo_editor.tdc_enabled = true;
                            app.pbo_editor.tdc_dirty = true;
                        }
                        if let Some(v) = f.edc_a {
                            app.pbo_editor.edc_a = v;
                            app.pbo_editor.edc_enabled = true;
                            app.pbo_editor.edc_dirty = true;
                        }
                        if let Some(v) = f.tjmax_c {
                            app.pbo_editor.tctl_c = v.clamp(TCTL_MIN_C, tctl_max_c_for(hw.codename));
                            app.pbo_editor.tctl_enabled = true;
                            app.pbo_editor.tctl_dirty = true;
                        }
                        if caps.set_pbo_scalar.is_some() {
                            app.pbo_editor.scalar = 1;
                            app.pbo_editor.scalar_enabled = true;
                            app.pbo_editor.scalar_dirty = true;
                        }
                    }
                }
                    if ui
                        .add_enabled(!busy, egui::Button::new("Read PBO Status & Fused Limits"))
                        .clicked()
                    {
                        app.dispatch_cli(CliAction::PboGet, ctx);
                    }
                },
            );

            ui.add_space(6.0);
            if let Some(ref drift) = app.live_drift_warning {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("Live Overwrite Warning: {drift}"))
                        .small()
                        .strong()
                        .color(ACCENT_CRIMSON),
                );
            } else if app.acpi_report.warning_count() > 0
                && !app.persist_status.enforce_service_active
            {
                let first_title = app
                    .acpi_report
                    .conflicts
                    .iter()
                    .find(|c| c.severity == zensmu_core::debug::ConflictSeverity::Warning)
                    .map(|c| c.title.clone())
                    .unwrap_or_else(|| "Platform thermal/clock conflict detected".to_string());
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "Platform Notice: {first_title} — configure mitigation in System tab."
                        ))
                        .small()
                        .color(ACCENT_AMBER),
                    );
                    if ui.button("Open System Conflicts").clicked() {
                        app.select_tab(crate::app::Tab::System);
                    }
                    if app
                        .acpi_report
                        .cpufreq
                        .as_ref()
                        .is_some_and(|c| c.has_cap())
                        && ui
                            .add_enabled(!busy, egui::Button::new("Unlock Clocks").small())
                            .clicked()
                    {
                        app.dispatch_cli(CliAction::ConflictUnlockClocks, ctx);
                    }
                });
            }
            if let Some(ref learned) = learned_caps_summary {
                ui.add_space(4.0);
                ui.label(
                RichText::new(format!(
                    "Detected board/BIOS ceiling(s): {learned} — set BIOS PBO Limits to Manual/Motherboard to raise VRM caps."
                ))
                .small()
                .strong()
                .color(ACCENT_AMBER),
            );
            }

            ui.add_space(8.0);

            egui::ScrollArea::horizontal()
            .id_salt("pbo_controls_scroll")
            .auto_shrink([false, true])
            .show(ui, |ui| {
                egui::Grid::new("pbo_controls_grid")
                    .num_columns(4)
                    .striped(true)
                    .spacing([14.0, 10.0])
                    .show(ui, |ui| {
                grid_header_row(
                    ui,
                    &[
                        "Parameter",
                        "Target Value",
                        "Current Live",
                        "Stock Default / Guard",
                    ],
                );

                let stock_delta_note = |live: Option<f32>,
                                        stock: Option<u32>,
                                        soft_max: u32,
                                        unit: &str|
                 -> (String, egui::Color32) {
                    let Some(sv) = stock else {
                        return (fused_soft_note(None, "Stock", soft_max, unit), TEXT_MUTED);
                    };
                    if let Some(lv) = live.filter(|v| v.is_finite()) {
                        let diff = (lv.round() as i64) - i64::from(sv);
                        if diff != 0 {
                            return (
                                format!("Stock: {sv} {unit} ({diff:+}{unit}) · soft <= {soft_max} {unit}"),
                                ACCENT_AMBER,
                            );
                        }
                    }
                    (
                        format!("Stock: {sv} {unit} · soft <= {soft_max} {unit}"),
                        TEXT_MUTED,
                    )
                };

                // PPT
                let ppt_supported = caps.set_ppt.is_some();
                let ppt_live = telem.as_ref().and_then(|t| t.ppt_limit_w);
                let (ppt_note, ppt_note_color) = if ppt_supported {
                    stock_delta_note(
                        ppt_live,
                        fused.as_ref().and_then(|f| f.ppt_w),
                        ppt.soft_max_w,
                        "W",
                    )
                } else {
                    (capability_disabled_hint(ppt_live.is_some()).into(), TEXT_MUTED)
                };
                render_limit_slider_row(
                    ui,
                    LimitSliderRow {
                        label: "PPT Limit (W)",
                        supported: ppt_supported,
                        enabled: &mut app.pbo_editor.ppt_enabled,
                        value: &mut app.pbo_editor.ppt_w,
                        dirty: Some(&mut app.pbo_editor.ppt_dirty),
                        range: ppt.min_w..=ppt.max_w,
                        step_by: None,
                        suffix: " W",
                        live_display: opt_f32(ppt_live, "W"),
                        live_is_muted: false,
                        note: ppt_note,
                        note_color: ppt_note_color,
                        board_cap: ppt_cap,
                    },
                );

                // TDC
                let tdc_supported = caps.set_tdc.is_some();
                let tdc_live = telem.as_ref().and_then(|t| t.tdc_limit_a);
                let (tdc_note, tdc_note_color) = if tdc_supported {
                    stock_delta_note(
                        tdc_live,
                        fused.as_ref().and_then(|f| f.vdd_tdc_a),
                        TDC_SOFT_MAX_A,
                        "A",
                    )
                } else {
                    (capability_disabled_hint(tdc_live.is_some()).into(), TEXT_MUTED)
                };
                render_limit_slider_row(
                    ui,
                    LimitSliderRow {
                        label: "TDC Limit (A)",
                        supported: tdc_supported,
                        enabled: &mut app.pbo_editor.tdc_enabled,
                        value: &mut app.pbo_editor.tdc_a,
                        dirty: Some(&mut app.pbo_editor.tdc_dirty),
                        range: TDC_MIN_A..=TDC_MAX_A,
                        step_by: None,
                        suffix: " A",
                        live_display: opt_f32(tdc_live, "A"),
                        live_is_muted: false,
                        note: tdc_note,
                        note_color: tdc_note_color,
                        board_cap: tdc_cap,
                    },
                );

                // EDC
                let edc_supported = caps.set_edc.is_some();
                let edc_live = telem.as_ref().and_then(|t| t.edc_limit_a);
                let (edc_note, edc_note_color) = if edc_supported {
                    stock_delta_note(
                        edc_live,
                        fused.as_ref().and_then(|f| f.edc_a),
                        EDC_SOFT_MAX_A,
                        "A",
                    )
                } else {
                    (capability_disabled_hint(edc_live.is_some()).into(), TEXT_MUTED)
                };
                render_limit_slider_row(
                    ui,
                    LimitSliderRow {
                        label: "EDC Limit (A)",
                        supported: edc_supported,
                        enabled: &mut app.pbo_editor.edc_enabled,
                        value: &mut app.pbo_editor.edc_a,
                        dirty: Some(&mut app.pbo_editor.edc_dirty),
                        range: EDC_MIN_A..=EDC_MAX_A,
                        step_by: None,
                        suffix: " A",
                        live_display: opt_f32(edc_live, "A"),
                        live_is_muted: false,
                        note: edc_note,
                        note_color: edc_note_color,
                        board_cap: edc_cap,
                    },
                );

                // Tctl Max (95°C desktop hard ceiling; up to 105°C on mobile APUs)
                let tctl_supported = caps.set_tctl.is_some();
                let tctl_live = telem.as_ref().and_then(|t| t.tctl_limit_c);
                let tctl_max = tctl_max_c_for(hw.codename);
                let fused_tj = fused.as_ref().and_then(|f| f.tjmax_c);
                let tctl_differs = match (tctl_live.filter(|v| v.is_finite()), fused_tj) {
                    (Some(lv), Some(sv)) => (lv.round() as i64) != i64::from(sv),
                    _ => false,
                };
                let tctl_delta_str = match (tctl_live.filter(|v| v.is_finite()), fused_tj) {
                    (Some(lv), Some(sv)) if (lv.round() as i64) != i64::from(sv) => {
                        format!(" ({:+}°C)", (lv.round() as i64) - i64::from(sv))
                    }
                    _ => String::new(),
                };
                render_limit_slider_row(
                    ui,
                    LimitSliderRow {
                        label: "Tctl Thermal Max (°C)",
                        supported: tctl_supported,
                        enabled: &mut app.pbo_editor.tctl_enabled,
                        value: &mut app.pbo_editor.tctl_c,
                        dirty: Some(&mut app.pbo_editor.tctl_dirty),
                        range: TCTL_MIN_C..=tctl_max,
                        step_by: None,
                        suffix: " °C",
                        live_display: opt_f32(tctl_live, "°C"),
                        live_is_muted: false,
                        note: if tctl_supported {
                            match (hw.codename.is_apu(), fused_tj) {
                                (true, Some(tj)) => format!(
                                    "Stock: {tj} °C{tctl_delta_str} · soft <= {TCTL_SOFT_MAX_C} °C · hard {tctl_max} °C"
                                ),
                                (true, None) => format!(
                                    "Soft max <= {TCTL_SOFT_MAX_C} °C · hard ceiling {tctl_max} °C"
                                ),
                                (false, Some(tj)) => format!(
                                    "Stock: {tj} °C{tctl_delta_str} · hard ceiling {tctl_max} °C"
                                ),
                                (false, None) => {
                                    format!("Hard safety ceiling: {tctl_max} °C (non-overridable)")
                                }
                            }
                        } else {
                            capability_disabled_hint(tctl_live.is_some()).into()
                        },
                        note_color: if tctl_supported && tctl_differs {
                            ACCENT_AMBER
                        } else {
                            TEXT_MUTED
                        },
                        board_cap: tctl_cap,
                    },
                );

                // PBO Scalar
                let scalar_supported = caps.set_pbo_scalar.is_some();
                let scalar_live_val = app.pbo_status.as_ref().and_then(|s| s.scalar);
                let scalar_live = scalar_live_val
                    .map(|s| format!("{s:.1}x"))
                    .unwrap_or_else(|| "—".into());
                let scalar_differs = scalar_live_val
                    .is_some_and(|s| s.is_finite() && (s - 1.0).abs() > 0.05);
                render_limit_slider_row(
                    ui,
                    LimitSliderRow {
                        label: "PBO Scalar (1–10x)",
                        supported: scalar_supported,
                        enabled: &mut app.pbo_editor.scalar_enabled,
                        value: &mut app.pbo_editor.scalar,
                        dirty: Some(&mut app.pbo_editor.scalar_dirty),
                        range: SCALAR_MIN..=SCALAR_MAX,
                        step_by: None,
                        suffix: "x",
                        live_display: scalar_live,
                        live_is_muted: false,
                        note: if scalar_supported {
                            format!("Stock: 1x · soft <= {SCALAR_SOFT_MAX}x")
                        } else {
                            capability_disabled_hint(caps.get_pbo_scalar.is_some()).into()
                        },
                        note_color: if scalar_supported && scalar_differs {
                            ACCENT_AMBER
                        } else {
                            TEXT_MUTED
                        },
                        board_cap: None,
                    },
                );

                // Fmax Boost Limit
                let fmax_supported = caps.set_fmax.is_some();
                let fmax_live = app
                    .pbo_status
                    .as_ref()
                    .and_then(|s| s.fmax_mhz)
                    .map(|m| format!("{m} MHz"))
                    .unwrap_or_else(|| "—".into());
                render_limit_slider_row(
                    ui,
                    LimitSliderRow {
                        label: "Fmax Boost Limit (MHz)",
                        supported: fmax_supported,
                        enabled: &mut app.pbo_editor.fmax_enabled,
                        value: &mut app.pbo_editor.fmax_mhz,
                        dirty: Some(&mut app.pbo_editor.fmax_dirty),
                        range: FMAX_MIN_MHZ..=FMAX_MAX_MHZ,
                        step_by: Some(25.0),
                        suffix: " MHz",
                        live_display: fmax_live,
                        live_is_muted: false,
                        note: if fmax_supported {
                            format!("BIOS stock · soft ceiling {} MHz", fmax_soft_max_mhz(current_fmax))
                        } else {
                            capability_disabled_hint(caps.get_fmax.is_some()).into()
                        },
                        note_color: TEXT_MUTED,
                        board_cap: None,
                    },
                );
                    });
            });

            ui.add_space(10.0);
            let tctl_ceiling = tctl_max_c_for(hw.codename);
            let extreme_label = format!(
            "Allow Extreme PBO values (above conservative soft limits; {tctl_ceiling}°C Tctl ceiling still enforced)"
        );
            ui.checkbox(&mut app.pbo_editor.allow_extreme, extreme_label);

            if app.pbo_editor.has_any_extreme_for(caps, current_fmax)
                && !app.pbo_editor.allow_extreme
            {
                render_extreme_warning(
                ui,
                "One or more enabled PBO values exceed conservative soft limits; enable 'Allow Extreme' to override.",
            );
            }

            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
            let can_apply = !busy && app.pbo_editor.has_any_enabled_for(caps);
            if ui
                .add_enabled(
                    can_apply,
                    cta_button("Preview (Dry-Run) & Apply PBO", CTA_CRIMSON),
                )
                .clicked()
            {
                app.dispatch_cli(
                    CliAction::PboSet {
                        req: app.pbo_editor.build_request_for(caps),
                        allow_extreme: app.pbo_editor.allow_extreme,
                        dry_run: true,
                    },
                    ctx,
                );
            }

            if ui
                .add_enabled(!busy, egui::Button::new("Reset PBO"))
                .on_hover_text("Preview restoring fused factory / boot baseline PBO limits")
                .clicked()
            {
                app.dispatch_cli(CliAction::PboReset { dry_run: true }, ctx);
            }

            if ui
                .add_enabled(!busy, egui::Button::new("Revert All to Stock"))
                .on_hover_text(
                    "Preview reverting CO/Shaper to 0, Scalar to 1x, and PBO/APU limits to CPU fused defaults",
                )
                .clicked()
            {
                app.dispatch_cli(CliAction::ResetStock { dry_run: true }, ctx);
            }
        });
        },
    );

    if hw.codename.is_apu() || caps.set_stapm_limit.is_some() {
        ui.add_space(12.0);
        render_apu_dptc_card(app, ui, ctx, &hw, fused.as_ref(), busy);
    }

    if let Some(status) = &app.pbo_status {
        ui.add_space(12.0);
        collapsible_card(
            ui,
            "pbo_flags_card",
            "Platform Flags & Fused Factory Telemetry",
            true,
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    flag_pill(ui, "Overclockable", status.flags.overclockable);
                    flag_pill(ui, "EXPO Active", status.flags.expo_active);
                    flag_pill(ui, "LN2 Mode", status.flags.ln2_mode);
                    optional_fused_pill(ui, "Fused TDP", status.fused.tdp_w, "W");
                    optional_fused_pill(ui, "Fused TjMax", status.fused.tjmax_c, "°C");
                    optional_fused_pill(ui, "Fused PPT", status.fused.ppt_w, "W");
                    optional_fused_pill(ui, "Fused Fast", status.fused.fast_w, "W");
                    optional_fused_pill(ui, "Fused Slow", status.fused.slow_w, "W");
                    optional_fused_pill(ui, "Fused SoC TDC", status.fused.soc_tdc_a, "A");
                    optional_fused_pill(ui, "Fused APU Slow", status.fused.apu_slow_w, "W");
                });
            },
        );
    }
}

fn render_cpufreq_controls_card(app: &mut ZensmuApp, ui: &mut Ui, ctx: &egui::Context, busy: bool) {
    let report = app.acpi_report.clone();
    let Some(ref cf) = report.cpufreq else {
        if report.platform_profile_choices.is_empty() {
            return;
        }
        return;
    };
    if !app.cpufreq_draft.initialized {
        app.cpufreq_draft.sync_from_report(&report);
    }

    collapsible_card(
        ui,
        "cpufreq_sysfs_card",
        "CPU Clocks, Boost, Governor & EPP (sysfs)",
        true,
        |ui| {
            split_or_wrap_row(
                ui,
                "cpufreq_sysfs_hdr",
                |ui| {
                    ui.label(
                        RichText::new(format!(
                            "Driver: {} · Adjust boost, frequency ceiling, governor, EPP & power profile",
                            cf.driver.as_deref().unwrap_or("cpufreq")
                        ))
                        .small()
                        .color(TEXT_MUTED),
                    );
                },
                |ui| {
                    if ui.button("Sync Live").clicked() {
                        app.acpi_report = zensmu_core::debug::collect_platform_thermal_report();
                        app.cpufreq_draft.sync_from_report(&app.acpi_report);
                    }
                    if cf.has_cap()
                        && ui
                            .add_enabled(!busy, cta_button("Unlock Clocks", CTA_EMERALD))
                            .on_hover_text(
                                "Enable boost=1, ignore_ppc=1, and restore scaling_max_freq to hardware maximum",
                            )
                            .clicked()
                    {
                        app.dispatch_cli(CliAction::ConflictUnlockClocks, ctx);
                    }
                },
            );
            ui.add_space(8.0);

            egui::ScrollArea::horizontal()
                .id_salt("cpufreq_sysfs_scroll")
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    egui::Grid::new("cpufreq_sysfs_grid")
                        .num_columns(3)
                        .striped(true)
                        .spacing([14.0, 8.0])
                        .show(ui, |ui| {
                            grid_header_row(ui, &["Control", "Target", "Action / Live"]);

                            if let Some(live_boost) = cf.boost {
                                let lbl = ui
                                    .label("CPU Boost (sysfs)")
                                    .on_hover_text(zensmu_core::help::CPUFREQ_BOOST);
                                if lbl.hovered() {
                                    crate::views::widgets::set_bios_help(
                                        ui,
                                        "CPU Boost",
                                        zensmu_core::help::CPUFREQ_BOOST,
                                    );
                                }
                                let boost_label = if app.cpufreq_draft.boost {
                                    "ON (1)"
                                } else {
                                    "OFF (0)"
                                };
                                ui.horizontal(|ui| {
                                    let r = ui
                                        .checkbox(&mut app.cpufreq_draft.boost, boost_label)
                                        .on_hover_text(zensmu_core::help::CPUFREQ_BOOST);
                                    if r.hovered() || r.changed() {
                                        crate::views::widgets::set_bios_help(
                                            ui,
                                            "CPU Boost",
                                            zensmu_core::help::CPUFREQ_BOOST,
                                        );
                                    }
                                });
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(if live_boost {
                                            "Live: ON"
                                        } else {
                                            "Live: OFF"
                                        })
                                        .small()
                                        .color(
                                            if live_boost {
                                                ACCENT_EMERALD
                                            } else {
                                                ACCENT_AMBER
                                            },
                                        ),
                                    );
                                    let apply_btn = ui
                                        .add_enabled(
                                            !busy,
                                            egui::Button::new("Apply Boost").small(),
                                        )
                                        .on_hover_text(zensmu_core::help::CPUFREQ_BOOST);
                                    if apply_btn.hovered() {
                                        crate::views::widgets::set_bios_help(
                                            ui,
                                            "CPU Boost",
                                            zensmu_core::help::CPUFREQ_BOOST,
                                        );
                                    }
                                    if apply_btn.clicked() {
                                        app.dispatch_cli(
                                            CliAction::ConflictSetBoost {
                                                enable: app.cpufreq_draft.boost,
                                            },
                                            ctx,
                                        );
                                    }
                                });
                                ui.end_row();
                            }

                            if let (Some(hw_min_khz), Some(hw_max_khz)) =
                                (cf.cpuinfo_min_khz, cf.cpuinfo_max_khz)
                            {
                                let lo = (hw_min_khz / 1000).max(400);
                                let hi = (hw_max_khz / 1000).max(lo);
                                app.cpufreq_draft.max_mhz = app.cpufreq_draft.max_mhz.clamp(lo, hi);
                                let lbl = ui
                                    .label("Max Clock Ceiling (MHz)")
                                    .on_hover_text(zensmu_core::help::CPUFREQ_MAX_MHZ);
                                let sr = ui
                                    .add(
                                        egui::Slider::new(&mut app.cpufreq_draft.max_mhz, lo..=hi)
                                            .suffix(" MHz"),
                                    )
                                    .on_hover_text(zensmu_core::help::CPUFREQ_MAX_MHZ);
                                if lbl.hovered() || sr.hovered() || sr.changed() {
                                    crate::views::widgets::set_bios_help(
                                        ui,
                                        "CPU Max Clock",
                                        zensmu_core::help::CPUFREQ_MAX_MHZ,
                                    );
                                }
                                ui.horizontal(|ui| {
                                    let live_mhz =
                                        cf.scaling_max_khz.map(|k| k / 1000).unwrap_or(hi);
                                    ui.label(
                                        RichText::new(format!("Live: {live_mhz} / {hi} MHz"))
                                            .small()
                                            .color(if cf.scaling_capped {
                                                ACCENT_AMBER
                                            } else {
                                                TEXT_MUTED
                                            }),
                                    );
                                    if ui
                                        .add_enabled(!busy, egui::Button::new("Apply Max").small())
                                        .clicked()
                                    {
                                        app.dispatch_cli(
                                            CliAction::ConflictSetMaxFreq {
                                                max_mhz: app.cpufreq_draft.max_mhz,
                                            },
                                            ctx,
                                        );
                                    }
                                });
                                ui.end_row();
                            }

                            if !cf.available_governors.is_empty() {
                                let lbl = ui
                                    .label("Scaling Governor")
                                    .on_hover_text(zensmu_core::help::CPUFREQ_GOVERNOR);
                                let gov_combo_w = crate::views::widgets::combo_min_width_for_items(
                                    ui,
                                    cf.available_governors.iter().map(String::as_str),
                                    130.0,
                                );
                                let cb = egui::ComboBox::from_id_salt("cpufreq_gov_combo")
                                    .width(gov_combo_w)
                                    .selected_text(&app.cpufreq_draft.governor)
                                    .show_ui(ui, |ui| {
                                        for g in &cf.available_governors {
                                            ui.selectable_value(
                                                &mut app.cpufreq_draft.governor,
                                                g.clone(),
                                                g,
                                            );
                                        }
                                    });
                                if lbl.hovered() || cb.response.hovered() {
                                    crate::views::widgets::set_bios_help(
                                        ui,
                                        "Scaling Governor",
                                        zensmu_core::help::CPUFREQ_GOVERNOR,
                                    );
                                }
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "Live: {}",
                                            cf.governor.as_deref().unwrap_or("—")
                                        ))
                                        .small()
                                        .color(TEXT_MUTED),
                                    );
                                    if ui
                                        .add_enabled(
                                            !busy && !app.cpufreq_draft.governor.is_empty(),
                                            egui::Button::new("Apply Gov").small(),
                                        )
                                        .clicked()
                                    {
                                        app.dispatch_cli(
                                            CliAction::ConflictSetGovernor {
                                                governor: app.cpufreq_draft.governor.clone(),
                                            },
                                            ctx,
                                        );
                                    }
                                });
                                ui.end_row();
                            }

                            if !cf.available_epp.is_empty() {
                                let lbl = ui
                                    .label("EPP Preference")
                                    .on_hover_text(zensmu_core::help::CPUFREQ_EPP);
                                let epp_combo_w = crate::views::widgets::combo_min_width_for_items(
                                    ui,
                                    cf.available_epp.iter().map(String::as_str),
                                    140.0,
                                );
                                let cb = egui::ComboBox::from_id_salt("cpufreq_epp_combo")
                                    .width(epp_combo_w)
                                    .selected_text(&app.cpufreq_draft.epp)
                                    .show_ui(ui, |ui| {
                                        for e in &cf.available_epp {
                                            ui.selectable_value(
                                                &mut app.cpufreq_draft.epp,
                                                e.clone(),
                                                e,
                                            );
                                        }
                                    });
                                if lbl.hovered() || cb.response.hovered() {
                                    crate::views::widgets::set_bios_help(
                                        ui,
                                        "EPP Preference",
                                        zensmu_core::help::CPUFREQ_EPP,
                                    );
                                }
                                ui.horizontal(|ui| {
                                    let live_epp = cf.epp.as_deref().unwrap_or("—");
                                    ui.label(
                                        RichText::new(format!("Live: {live_epp}")).small().color(
                                            if live_epp == "power" {
                                                ACCENT_AMBER
                                            } else {
                                                TEXT_MUTED
                                            },
                                        ),
                                    );
                                    if ui
                                        .add_enabled(
                                            !busy && !app.cpufreq_draft.epp.is_empty(),
                                            egui::Button::new("Apply EPP").small(),
                                        )
                                        .clicked()
                                    {
                                        app.dispatch_cli(
                                            CliAction::ConflictSetEpp {
                                                preference: app.cpufreq_draft.epp.clone(),
                                            },
                                            ctx,
                                        );
                                    }
                                });
                                ui.end_row();
                            }

                            if let Some(ppd) = report.active_daemons.iter().find(|d| {
                                d.service == "power-profiles-daemon.service"
                                    && !d.available_profiles.is_empty()
                            }) {
                                let lbl = ui
                                    .label("Power Profiles Daemon")
                                    .on_hover_text(zensmu_core::help::CPUFREQ_PPD);
                                let ppd_combo_w = crate::views::widgets::combo_min_width_for_items(
                                    ui,
                                    ppd.available_profiles.iter().map(String::as_str),
                                    130.0,
                                );
                                let cb = egui::ComboBox::from_id_salt("cpufreq_ppd_combo")
                                    .width(ppd_combo_w)
                                    .selected_text(&app.cpufreq_draft.ppd_profile)
                                    .show_ui(ui, |ui| {
                                        for p in &ppd.available_profiles {
                                            ui.selectable_value(
                                                &mut app.cpufreq_draft.ppd_profile,
                                                p.clone(),
                                                p,
                                            );
                                        }
                                    });
                                if lbl.hovered() || cb.response.hovered() {
                                    crate::views::widgets::set_bios_help(
                                        ui,
                                        "PPD Profile",
                                        zensmu_core::help::CPUFREQ_PPD,
                                    );
                                }
                                ui.horizontal(|ui| {
                                    let live_ppd =
                                        ppd.active_profile.as_deref().unwrap_or("active");
                                    ui.label(
                                        RichText::new(format!("Live: {live_ppd}")).small().color(
                                            if live_ppd == "power-saver" {
                                                ACCENT_AMBER
                                            } else {
                                                TEXT_MUTED
                                            },
                                        ),
                                    );
                                    if ui
                                        .add_enabled(
                                            !busy && !app.cpufreq_draft.ppd_profile.is_empty(),
                                            egui::Button::new("Apply PPD").small(),
                                        )
                                        .clicked()
                                    {
                                        app.dispatch_cli(
                                            CliAction::ConflictSetPpdProfile {
                                                profile: app.cpufreq_draft.ppd_profile.clone(),
                                            },
                                            ctx,
                                        );
                                    }
                                });
                                ui.end_row();
                            }

                            if !report.platform_profile_choices.is_empty() {
                                let lbl = ui
                                    .label("ACPI Platform Profile")
                                    .on_hover_text(zensmu_core::help::ACPI_PLATFORM_PROFILE);
                                let plat_combo_w = crate::views::widgets::combo_min_width_for_items(
                                    ui,
                                    report.platform_profile_choices.iter().map(String::as_str),
                                    130.0,
                                );
                                let cb = egui::ComboBox::from_id_salt("cpufreq_plat_prof_combo")
                                    .width(plat_combo_w)
                                    .selected_text(&app.cpufreq_draft.platform_profile)
                                    .show_ui(ui, |ui| {
                                        for c in &report.platform_profile_choices {
                                            ui.selectable_value(
                                                &mut app.cpufreq_draft.platform_profile,
                                                c.clone(),
                                                c,
                                            );
                                        }
                                    });
                                if lbl.hovered() || cb.response.hovered() {
                                    crate::views::widgets::set_bios_help(
                                        ui,
                                        "ACPI Platform Profile",
                                        zensmu_core::help::ACPI_PLATFORM_PROFILE,
                                    );
                                }
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "Live: {}",
                                            report.platform_profile.as_deref().unwrap_or("—")
                                        ))
                                        .small()
                                        .color(TEXT_MUTED),
                                    );
                                    if ui
                                        .add_enabled(
                                            !busy && !app.cpufreq_draft.platform_profile.is_empty(),
                                            egui::Button::new("Apply Platform").small(),
                                        )
                                        .clicked()
                                    {
                                        app.dispatch_cli(
                                            CliAction::ConflictSetPlatformProfile {
                                                choice: app.cpufreq_draft.platform_profile.clone(),
                                            },
                                            ctx,
                                        );
                                    }
                                });
                                ui.end_row();
                            }

                            if let Some(ref smt_ctrl) = cf.smt_control {
                                if smt_ctrl == "on" || smt_ctrl == "off" {
                                    let lbl = ui
                                        .label("CPU SMT (Threads)")
                                        .on_hover_text(zensmu_core::help::CPU_SMT);
                                    if lbl.hovered() {
                                        crate::views::widgets::set_bios_help(
                                            ui,
                                            "CPU SMT",
                                            zensmu_core::help::CPU_SMT,
                                        );
                                    }
                                    let smt_label = if app.cpufreq_draft.smt {
                                        "ON (2T/core)"
                                    } else {
                                        "OFF (1T/core)"
                                    };
                                    ui.horizontal(|ui| {
                                        let r = ui
                                            .checkbox(&mut app.cpufreq_draft.smt, smt_label)
                                            .on_hover_text(zensmu_core::help::CPU_SMT);
                                        if r.hovered() || r.changed() {
                                            crate::views::widgets::set_bios_help(
                                                ui,
                                                "CPU SMT",
                                                zensmu_core::help::CPU_SMT,
                                            );
                                        }
                                    });
                                    let live_smt = cf.smt_active.unwrap_or(true);
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(if live_smt {
                                                "Live: ON"
                                            } else {
                                                "Live: OFF"
                                            })
                                            .small()
                                            .color(
                                                if live_smt { ACCENT_CYAN } else { ACCENT_AMBER },
                                            ),
                                        );
                                        let apply_btn = ui
                                            .add_enabled(
                                                !busy,
                                                egui::Button::new("Apply SMT").small(),
                                            )
                                            .on_hover_text(zensmu_core::help::CPU_SMT);
                                        if apply_btn.hovered() {
                                            crate::views::widgets::set_bios_help(
                                                ui,
                                                "CPU SMT",
                                                zensmu_core::help::CPU_SMT,
                                            );
                                        }
                                        if apply_btn.clicked() {
                                            app.dispatch_cli(
                                                CliAction::ConflictSetSmt {
                                                    enable: app.cpufreq_draft.smt,
                                                },
                                                ctx,
                                            );
                                        }
                                    });
                                    ui.end_row();
                                }
                            }
                        });
                });
        },
    );
    ui.add_space(12.0);

    if app.npu.available {
        let npu = app.npu.clone();
        collapsible_card(
            ui,
            "amdxdna_npu_card",
            "AMD XDNA NPU (amdxdna)",
            true,
            |ui| {
                ui.label(
                    RichText::new("Firmware DPM power mode and live NPU telemetry via /dev/accel (manual clock/voltage OC is not exposed by amdxdna).")
                        .small()
                        .color(TEXT_MUTED),
                );
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    let dev = npu.device_node.as_deref().unwrap_or("/dev/accel/accel0");
                    let pci = npu.pci_id.as_deref().unwrap_or("n/a");
                    let fw = npu.fw_version.as_deref().unwrap_or("n/a");
                    ui.label(
                        RichText::new(format!("{dev} · PCI {pci} · FW {fw}"))
                            .small()
                            .monospace()
                            .color(TEXT_MUTED),
                    );
                    if let (Some(cols), Some(rows)) = (npu.aie_cols, npu.aie_rows) {
                        ui.label(
                            RichText::new(format!("· AIE {cols}×{rows}"))
                                .small()
                                .monospace()
                                .color(ACCENT_CYAN),
                        );
                    }
                    if let Some(hc) = npu.h_clock_mhz {
                        ui.label(
                            RichText::new(format!("· H-Clk {hc} MHz"))
                                .small()
                                .monospace()
                                .color(ACCENT_EMERALD),
                        );
                    }
                    if let Some(w) = npu.power_w {
                        ui.label(
                            RichText::new(format!("· {w:.2} W"))
                                .small()
                                .monospace()
                                .color(ACCENT_AMBER),
                        );
                    }
                });
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Power Mode:").small().color(TEXT_MUTED));
                    egui::ComboBox::from_id_salt("npu_power_mode_combo")
                        .width(170.0)
                        .selected_text(app.npu_power_mode.label())
                        .show_ui(ui, |ui| {
                            for mode in zensmu_core::ops::npu::NpuPowerMode::ALL {
                                ui.selectable_value(&mut app.npu_power_mode, mode, mode.label());
                            }
                        });
                    if ui
                        .add_enabled(!busy, egui::Button::new("Apply NPU Mode"))
                        .clicked()
                    {
                        app.dispatch_cli(
                            CliAction::NpuSet {
                                power_mode: app.npu_power_mode,
                            },
                            ctx,
                        );
                    }
                });
            },
        );
        ui.add_space(12.0);
    }
}
