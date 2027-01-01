//! Live SMU telemetry dashboard tab.

mod gauges;
mod recorder;

use crate::app::{Tab, ZensmuApp};
use crate::elevate::CliAction;
use crate::views::theme::*;
use crate::views::widgets::{
    card_frame, cta_button, flag_pill, grid_header_row, muted_pill, optional_fused_pill,
    render_tab_header, split_or_wrap_row, tinted_pill, utilization_color, REPORT_ON_GITHUB_LABEL,
};
use eframe::egui::{self, Color32, RichText, Ui};
use egui_plot::PlotPoints;
use gauges::{
    metric_row, render_apu_limit_row, render_gauge_card, render_rolling_plot_card, RollingPlotSpec,
};
use recorder::render_dashboard_recorder_strip;
use zensmu_core::types::FreqTier;

/// Tab 1 (`Ctrl+1`): Unified System Monitor (Power/Thermal, Charts, Clocks, Voltages, Memory Info & Active SMU State).
pub fn render_monitor(app: &mut ZensmuApp, ui: &mut Ui, ctx: &egui::Context) {
    render_tab_header(
        ui,
        "System Monitor",
        "Live PM table telemetry, fabric clocks, voltage rails, memory timings & active SMU state.",
    );

    render_monitor_overview(app, ui);
    ui.add_space(12.0);
    render_monitor_memory_card(app, ui, ctx);
    ui.add_space(12.0);
    render_monitor_active_smu_card(app, ui, ctx);
}

fn render_monitor_overview(app: &mut ZensmuApp, ui: &mut Ui) {
    if let Some(err) = app.telemetry_error.clone() {
        let lower = err.to_ascii_lowercase();
        let is_unsupported_pm = app.telemetry_error_suggests_report
            || lower.contains("unsupported pm table")
            || lower.contains("unsupported");
        let hint = app.telemetry_error_hint;
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new("PM Table Telemetry Unavailable")
                    .strong()
                    .color(ACCENT_AMBER),
            );
            ui.label(&err);
            ui.label(
                RichText::new(
                    hint.unwrap_or(
                        "zensmu strictly refuses to guess unverified PM table layouts or read tables exceeding 4096 bytes.",
                    ),
                )
                .small()
                .color(TEXT_MUTED),
            );
            ui.add_space(6.0);
            if ui
                .add(cta_button(REPORT_ON_GITHUB_LABEL, CTA_EMERALD))
                .on_hover_text(
                    "Collect privacy-safe CPU & non-zero PM table diagnostics to add support",
                )
                .clicked()
            {
                if is_unsupported_pm {
                    app.open_report_modal_for_unsupported();
                } else {
                    app.open_report_modal();
                }
            }
        });
        ui.add_space(12.0);
    }

    let snap = app.latest_telemetry.as_ref();

    // Row 1: Power / Thermal / Current Limit Gauges (4 columns wide, or 2×2 when narrow/zoomed)
    if app.monitor_peaks.has_any() {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Power & Thermal Limits")
                    .small()
                    .strong()
                    .color(TEXT_MUTED),
            );
            if ui
                .small_button("Reset Max")
                .on_hover_text("Reset session peak (max) values and throttle counters")
                .clicked()
            {
                app.monitor_peaks.reset();
                app.throttle_tracker.reset();
            }
        });
        ui.add_space(4.0);
    }

    let gauge_specs = [
        (
            "PPT Power",
            snap.and_then(|s| s.ppt_value_w),
            snap.and_then(|s| s.ppt_limit_w),
            app.monitor_peaks.ppt_w,
            "W",
            ACCENT_CYAN,
        ),
        (
            "Tctl Temp",
            snap.and_then(|s| s.tctl_value_c),
            snap.and_then(|s| s.tctl_limit_c),
            app.monitor_peaks.tctl_c,
            "°C",
            ACCENT_AMBER,
        ),
        (
            "TDC Current",
            snap.and_then(|s| s.tdc_value_a),
            snap.and_then(|s| s.tdc_limit_a),
            app.monitor_peaks.tdc_a,
            "A",
            ACCENT_EMERALD,
        ),
        (
            "EDC Current",
            snap.and_then(|s| s.edc_value_a),
            snap.and_then(|s| s.edc_limit_a),
            app.monitor_peaks.edc_a,
            "A",
            ACCENT_VIOLET,
        ),
    ];
    if ui.available_width() >= 680.0 {
        ui.columns(4, |cols| {
            for (idx, (title, value, limit, peak, unit, accent)) in gauge_specs.iter().enumerate() {
                render_gauge_card(&mut cols[idx], title, *value, *limit, *peak, unit, *accent);
            }
        });
    } else if ui.available_width() >= 360.0 {
        for pair in gauge_specs.chunks(2) {
            ui.columns(2, |cols| {
                for (idx, (title, value, limit, peak, unit, accent)) in pair.iter().enumerate() {
                    render_gauge_card(&mut cols[idx], title, *value, *limit, *peak, unit, *accent);
                }
            });
            ui.add_space(8.0);
        }
    } else {
        for (title, value, limit, peak, unit, accent) in &gauge_specs {
            render_gauge_card(ui, title, *value, *limit, *peak, unit, *accent);
            ui.add_space(8.0);
        }
    }

    // Optional Row 1b: APU DPTC Limits card (only shown when APU telemetry fields are present)
    if let Some(s) = snap {
        struct ApuMetricRow<'a> {
            label: &'a str,
            value: Option<f32>,
            limit: Option<f32>,
            unit: &'a str,
            accent: Color32,
        }

        let apu_metrics = [
            ApuMetricRow {
                label: "STAPM Power",
                value: s.stapm_value_w,
                limit: s.stapm_limit_w,
                unit: "W",
                accent: ACCENT_CYAN,
            },
            ApuMetricRow {
                label: "Slow PPT",
                value: s.slow_value_w,
                limit: s.slow_limit_w,
                unit: "W",
                accent: ACCENT_CYAN,
            },
            ApuMetricRow {
                label: "APU Slow",
                value: s.apu_slow_value_w,
                limit: s.apu_slow_limit_w,
                unit: "W",
                accent: ACCENT_CYAN,
            },
            ApuMetricRow {
                label: "SoC TDC",
                value: s.tdc_soc_value_a,
                limit: s.tdc_soc_limit_a,
                unit: "A",
                accent: ACCENT_EMERALD,
            },
            ApuMetricRow {
                label: "SoC EDC",
                value: s.edc_soc_value_a,
                limit: s.edc_soc_limit_a,
                unit: "A",
                accent: ACCENT_VIOLET,
            },
            ApuMetricRow {
                label: "APU Skin Temp",
                value: s.apu_skin_temp_value_c,
                limit: s.apu_skin_temp_limit_c,
                unit: "°C",
                accent: ACCENT_AMBER,
            },
            ApuMetricRow {
                label: "dGPU Skin Temp",
                value: s.dgpu_skin_temp_value_c,
                limit: s.dgpu_skin_temp_limit_c,
                unit: "°C",
                accent: ACCENT_AMBER,
            },
        ];

        let present_apu: Vec<_> = apu_metrics
            .into_iter()
            .filter(|m| m.limit.is_some() || m.value.is_some())
            .collect();

        if !present_apu.is_empty() {
            ui.add_space(12.0);
            card_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("APU DPTC Limits").strong());
                    tinted_pill(
                        ui,
                        "Mobile Power & Thermal Telemetry",
                        ACCENT_CYAN,
                        PILL_ALPHA_CYAN,
                    );
                });
                ui.add_space(8.0);

                egui::ScrollArea::horizontal()
                    .id_salt("dashboard_apu_dptc_scroll")
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        egui::Grid::new("dashboard_apu_dptc_grid")
                            .num_columns(3)
                            .striped(true)
                            .spacing([14.0, 8.0])
                            .show(ui, |ui| {
                                for m in present_apu {
                                    render_apu_limit_row(
                                        ui, m.label, m.value, m.limit, m.unit, m.accent,
                                    );
                                }
                            });
                    });
            });
        }
    }

    ui.add_space(12.0);

    // Row 2: Live rolling time-series plots (PPT W and Tctl C)
    let latest_t = app.samples.back().map(|s| s.elapsed_s).unwrap_or(0.0);
    let earliest_t = app.samples.front().map(|s| s.elapsed_s).unwrap_or(latest_t);
    let default_window_secs = ((app.poll_interval_ms as f64 / 1000.0) * 120.0).clamp(30.0, 120.0);
    let window_secs = (latest_t - earliest_t).max(default_window_secs).ceil();

    let ccd_temp_pills: Vec<(String, Color32)> = snap
        .filter(|s| s.ccd_temps_c.len() > 1)
        .map(|s| {
            let lim = s.tctl_limit_c.filter(|l| l.is_finite() && *l > 0.0);
            s.ccd_temps_c
                .iter()
                .filter(|(_, &temp)| temp.is_finite())
                .map(|(&ccd, &temp)| {
                    let color = lim.map_or(ACCENT_AMBER, |l| {
                        utilization_color((temp / l).clamp(0.0, 1.0), ACCENT_AMBER)
                    });
                    (format!("Tccd{ccd} {temp:.1} °C"), color)
                })
                .collect()
        })
        .unwrap_or_default();

    let build_plot_spec = |plot_id: &'static str, metric: crate::app::MonitorChartMetric| {
        let points: PlotPoints<'_> = app
            .samples
            .iter()
            .filter_map(|s| {
                let val = match metric {
                    crate::app::MonitorChartMetric::Ppt => s.snapshot.ppt_value_w,
                    crate::app::MonitorChartMetric::Tdc => s.snapshot.tdc_value_a,
                    crate::app::MonitorChartMetric::Edc => s.snapshot.edc_value_a,
                    crate::app::MonitorChartMetric::Tctl => s.snapshot.tctl_value_c,
                    crate::app::MonitorChartMetric::Clock => s
                        .snapshot
                        .throttle
                        .as_ref()
                        .and_then(|t| t.avg_core_clock_mhz),
                };
                val.map(|v| [s.elapsed_s - latest_t, v as f64])
            })
            .collect();
        let (current, limit, accent, limit_name, include_y, sub_pills) = match metric {
            crate::app::MonitorChartMetric::Ppt => (
                snap.and_then(|s| s.ppt_value_w),
                snap.and_then(|s| s.ppt_limit_w).map(f64::from),
                ACCENT_CYAN,
                "PPT Limit",
                &[0.0][..],
                &[][..],
            ),
            crate::app::MonitorChartMetric::Tdc => (
                snap.and_then(|s| s.tdc_value_a),
                snap.and_then(|s| s.tdc_limit_a).map(f64::from),
                ACCENT_EMERALD,
                "TDC Limit",
                &[0.0][..],
                &[][..],
            ),
            crate::app::MonitorChartMetric::Edc => (
                snap.and_then(|s| s.edc_value_a),
                snap.and_then(|s| s.edc_limit_a).map(f64::from),
                ACCENT_VIOLET,
                "EDC Limit",
                &[0.0][..],
                &[][..],
            ),
            crate::app::MonitorChartMetric::Tctl => (
                snap.and_then(|s| s.tctl_value_c),
                snap.and_then(|s| s.tctl_limit_c).map(f64::from),
                ACCENT_AMBER,
                "Tctl Limit",
                &[20.0, 100.0][..],
                ccd_temp_pills.as_slice(),
            ),
            crate::app::MonitorChartMetric::Clock => {
                let th = snap.and_then(|s| s.throttle.as_ref());
                let accent = if th.is_some_and(|t| t.hardware_clock_clamp) {
                    ACCENT_CRIMSON
                } else {
                    ACCENT_CYAN
                };
                (
                    th.and_then(|t| t.avg_core_clock_mhz),
                    th.and_then(|t| t.fmax_effective_mhz).map(f64::from),
                    accent,
                    "Fmax Eff",
                    &[0.0, 5000.0][..],
                    &[][..],
                )
            }
        };
        RollingPlotSpec {
            plot_id,
            title: metric.title(),
            series_name: metric.short_label(),
            limit_name,
            unit: metric.unit(),
            accent,
            current,
            limit,
            window_secs,
            include_y,
            points,
            sub_pills,
        }
    };

    let left_spec = build_plot_spec("left_plot", app.monitor_chart_left);
    let right_spec = build_plot_spec("right_plot", app.monitor_chart_right);
    let mut left_metric = app.monitor_chart_left;
    let mut right_metric = app.monitor_chart_right;

    if ui.available_width() >= 640.0 {
        ui.columns(2, |cols| {
            render_rolling_plot_card(&mut cols[0], left_spec, &mut left_metric);
            render_rolling_plot_card(&mut cols[1], right_spec, &mut right_metric);
        });
    } else {
        render_rolling_plot_card(ui, left_spec, &mut left_metric);
        ui.add_space(12.0);
        render_rolling_plot_card(ui, right_spec, &mut right_metric);
    }
    app.monitor_chart_left = left_metric;
    app.monitor_chart_right = right_metric;

    ui.add_space(12.0);

    // Row 3: Clocks & Voltage Rails cards (equal-height 2 columns wide, stacked when narrow/zoomed)
    let render_clocks_card = |ui: &mut Ui, min_inner_h: Option<f32>| -> f32 {
        let mut inner_h = 0.0_f32;
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let top_y = ui.cursor().top();
            split_or_wrap_row(
                ui,
                "clocks_card_header",
                |ui| {
                    ui.label(RichText::new("Fabric & Memory Clocks").strong());
                },
                |ui| {
                    if let Some(ratio) = zensmu_core::fmt::format_uclk_mclk_badge(
                        snap.and_then(|s| s.uclk_mhz),
                        snap.and_then(|s| s.mclk_mhz),
                    ) {
                        tinted_pill(ui, ratio, ACCENT_CYAN, PILL_ALPHA_CYAN);
                    }
                },
            );
            ui.add_space(8.0);
            let col_w = (ui.available_width() * 0.44).clamp(72.0, 210.0);
            egui::ScrollArea::horizontal()
                .id_salt("clocks_grid_scroll")
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    egui::Grid::new("clocks_grid")
                        .num_columns(2)
                        .striped(true)
                        .min_col_width(col_w)
                        .spacing([14.0, 6.0])
                        .show(ui, |ui| {
                            metric_row(
                                ui,
                                "FCLK (Infinity Fabric)",
                                snap.and_then(|s| s.fclk_mhz),
                                "MHz",
                                0,
                            );
                            metric_row(
                                ui,
                                "UCLK (Memory Controller)",
                                snap.and_then(|s| s.uclk_mhz),
                                "MHz",
                                0,
                            );
                            metric_row(
                                ui,
                                "MCLK (Memory Clock)",
                                snap.and_then(|s| s.mclk_mhz),
                                "MHz",
                                0,
                            );
                        });
                });
            inner_h = (ui.cursor().top() - top_y).max(0.0);
            if let Some(target_h) = min_inner_h {
                let extra = (target_h - inner_h).max(0.0);
                if extra > 0.5 {
                    ui.add_space(extra);
                }
            }
        });
        inner_h
    };

    let render_voltages_card = |ui: &mut Ui, min_inner_h: Option<f32>| -> f32 {
        let mut inner_h = 0.0_f32;
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let top_y = ui.cursor().top();
            ui.label(RichText::new("Voltage Rails (Read-Only)").strong());
            ui.add_space(8.0);
            let col_w = (ui.available_width() * 0.44).clamp(72.0, 210.0);
            egui::ScrollArea::horizontal()
                .id_salt("voltages_grid_scroll")
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    egui::Grid::new("voltages_grid")
                        .num_columns(2)
                        .striped(true)
                        .min_col_width(col_w)
                        .spacing([14.0, 6.0])
                        .show(ui, |ui| {
                            if snap.and_then(|s| s.vcore_v).is_some() {
                                metric_row(
                                    ui,
                                    "VDDCR_VDD (Vcore)",
                                    snap.and_then(|s| s.vcore_v),
                                    "V",
                                    3,
                                );
                            }
                            metric_row(ui, "VDDCR_SOC", snap.and_then(|s| s.vddcr_soc_v), "V", 3);
                            metric_row(ui, "VDDCR_MISC", snap.and_then(|s| s.vddcr_misc_v), "V", 3);
                            metric_row(ui, "CLDO_VDDP", snap.and_then(|s| s.cldo_vddp_v), "V", 3);
                            metric_row(
                                ui,
                                "VDDG IOD",
                                snap.and_then(|s| s.cldo_vddg_iod_v),
                                "V",
                                3,
                            );
                            metric_row(
                                ui,
                                "VDDG CCD",
                                snap.and_then(|s| s.cldo_vddg_ccd_v),
                                "V",
                                3,
                            );
                        });
                });
            inner_h = (ui.cursor().top() - top_y).max(0.0);
            if let Some(target_h) = min_inner_h {
                let extra = (target_h - inner_h).max(0.0);
                if extra > 0.5 {
                    ui.add_space(extra);
                }
            }
        });
        inner_h
    };

    if ui.available_width() >= 640.0 {
        let row3_h_id = ui.make_persistent_id("dashboard_row3_equal_h");
        let cached_h = ui.data(|d| d.get_temp::<f32>(row3_h_id));
        let mut clocks_h = 0.0_f32;
        let mut voltages_h = 0.0_f32;
        ui.columns(2, |cols| {
            clocks_h = render_clocks_card(&mut cols[0], cached_h);
            voltages_h = render_voltages_card(&mut cols[1], cached_h);
        });
        let natural_max = clocks_h.max(voltages_h);
        if cached_h.is_none_or(|prev| (prev - natural_max).abs() > 1.0) {
            ui.data_mut(|d| d.insert_temp(row3_h_id, natural_max));
            ui.ctx().request_repaint();
        }
    } else {
        render_clocks_card(ui, None);
        ui.add_space(12.0);
        render_voltages_card(ui, None);
    }

    if snap.is_some_and(|s| s.throttle.is_some() || s.board_sensors.is_some()) {
        ui.add_space(12.0);
        render_throttle_and_board_card(app, ui);
    }

    ui.add_space(12.0);
    render_dashboard_recorder_strip(app, ui);
}

fn render_throttle_and_board_card(app: &ZensmuApp, ui: &mut Ui) {
    let Some(snap) = app.latest_telemetry.as_ref() else {
        return;
    };
    let th = snap.throttle.as_ref();
    let board = snap.board_sensors.as_ref();

    card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        split_or_wrap_row(
            ui,
            "throttle_board_card_header",
            |ui| {
                ui.label(RichText::new("Throttling, Clocks & Board Sensors").strong());
            },
            |ui| {
                if let Some(t) = th {
                    if t.hardware_clock_clamp {
                        tinted_pill(
                            ui,
                            "HARDWARE CLOCK CLAMP",
                            ACCENT_CRIMSON,
                            BANNER_ALPHA_CRIMSON,
                        );
                    } else if t.reasons.is_empty() {
                        tinted_pill(ui, "Unthrottled", ACCENT_EMERALD, PILL_ALPHA_CYAN);
                    }
                    for reason in &t.reasons {
                        let color = if reason.is_hardware_clamp() {
                            ACCENT_CRIMSON
                        } else {
                            ACCENT_AMBER
                        };
                        tinted_pill(ui, reason.label(), color, PILL_ALPHA_AMBER);
                    }
                }
            },
        );
        ui.add_space(8.0);

        let col_w = (ui.available_width() * 0.22).clamp(90.0, 210.0);
        egui::ScrollArea::horizontal()
            .id_salt("throttle_board_grid_scroll")
            .auto_shrink([false, true])
            .show(ui, |ui| {
                egui::Grid::new("throttle_board_grid")
                    .num_columns(2)
                    .striped(true)
                    .min_col_width(col_w)
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        if let Some(t) = th {
                            if let Some(avg) = t.avg_core_clock_mhz {
                                let detail = match (t.min_core_clock_mhz, t.max_core_clock_mhz, t.os_min_clock_mhz) {
                                    (Some(mn), Some(mx), Some(os_min)) => format!(
                                        "{avg:.0} MHz  (min {mn:.0} / max {mx:.0} · OS min {os_min:.0})"
                                    ),
                                    (Some(mn), Some(mx), None) => {
                                        format!("{avg:.0} MHz  (min {mn:.0} / max {mx:.0})")
                                    }
                                    _ => format!("{avg:.0} MHz"),
                                };
                                ui.label(RichText::new("Core Clock (Avg)").color(TEXT_MUTED));
                                ui.label(
                                    RichText::new(detail).monospace().strong().color(
                                        if t.hardware_clock_clamp {
                                            ACCENT_CRIMSON
                                        } else {
                                            TEXT_PRIMARY
                                        },
                                    ),
                                );
                                ui.end_row();
                            }
                            if let Some(fmax) = t.fmax_effective_mhz {
                                metric_row(ui, "Effective Fmax (SMU)", Some(fmax), "MHz", 0);
                            }
                            if let Some(prochot) = t.prochot_asserted {
                                ui.label(RichText::new("PROCHOT_L Pin").color(TEXT_MUTED));
                                ui.label(
                                    RichText::new(if prochot {
                                        "ASSERTED (external throttle)"
                                    } else {
                                        "clear"
                                    })
                                    .monospace()
                                    .strong()
                                    .color(if prochot {
                                        ACCENT_CRIMSON
                                    } else {
                                        ACCENT_EMERALD
                                    }),
                                );
                                ui.end_row();
                            }
                            if let Some(lim) = t.pstate_cur_limit {
                                let s = match (t.pstate_max_val, t.pstate_ctl, t.pstate_stat) {
                                    (Some(mx), Some(req), Some(cur)) => {
                                        format!("P{lim}/{mx} (req P{req}, cur P{cur})")
                                    }
                                    (Some(mx), None, Some(cur)) => format!("P{lim}/{mx} (cur P{cur})"),
                                    (Some(mx), _, None) => format!("P{lim}/{mx}"),
                                    _ => format!("P{lim}"),
                                };
                                ui.label(RichText::new("PstateCurLim (MSR)").color(TEXT_MUTED));
                                ui.label(
                                    RichText::new(s).monospace().strong().color(if lim > 0 {
                                        ACCENT_CRIMSON
                                    } else {
                                        ACCENT_EMERALD
                                    }),
                                );
                                ui.end_row();
                            }
                            if let Some(cpb_dis) = t.cpb_disabled {
                                ui.label(RichText::new("HWCR Boost (CpbDis)").color(TEXT_MUTED));
                                ui.label(
                                    RichText::new(if cpb_dis { "DISABLED" } else { "enabled" })
                                        .monospace()
                                        .strong()
                                        .color(if cpb_dis {
                                            ACCENT_AMBER
                                        } else {
                                            ACCENT_EMERALD
                                        }),
                                );
                                ui.end_row();
                            }
                        }
                        if let Some(b) = board {
                            if b.vrm_temp_c.is_some() {
                                metric_row(ui, "VRM Temperature", b.vrm_temp_c, "°C", 1);
                            }
                            if b.board_temp_c.is_some() {
                                metric_row(ui, "Motherboard Temp", b.board_temp_c, "°C", 1);
                            }
                            if b.socket_temp_c.is_some() {
                                metric_row(ui, "CPU Socket Temp", b.socket_temp_c, "°C", 1);
                            }
                            if b.rail_12v_v.is_some() {
                                metric_row(ui, "+12V Rail", b.rail_12v_v, "V", 2);
                            }
                            if let Some(rpm) = b.cpu_fan_rpm {
                                ui.label(RichText::new("CPU Fan").color(TEXT_MUTED));
                                ui.label(RichText::new(format!("{rpm} RPM")).monospace());
                                ui.end_row();
                            }
                            if let (Some(act), Some(tot)) =
                                (b.chassis_fans_active, b.chassis_fans_total)
                            {
                                ui.label(RichText::new("Chassis Fans").color(TEXT_MUTED));
                                ui.label(
                                    RichText::new(if act == 0 {
                                        format!("0/{tot} spinning (no airflow)")
                                    } else {
                                        format!("{act}/{tot} spinning")
                                    })
                                    .monospace()
                                    .color(if act == 0 { ACCENT_AMBER } else { TEXT_PRIMARY }),
                                );
                                ui.end_row();
                            }
                        }
                    });
            });
    });
}

fn render_monitor_memory_card(app: &mut ZensmuApp, ui: &mut Ui, ctx: &egui::Context) {
    let busy = app.runner.is_busy();
    card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        split_or_wrap_row(
            ui,
            "monitor_mem_hdr",
            |ui| {
                ui.label(RichText::new("Memory Subsystem & Timings (UMC / AOD)").strong());
            },
            |ui| {
                if ui
                    .add_enabled(!busy, egui::Button::new("Refresh Memory"))
                    .clicked()
                {
                    app.dispatch_cli(CliAction::MemoryGet, ctx);
                }
                if ui.button("Open Memory Tab").clicked() {
                    app.select_tab(Tab::Memory);
                }
            },
        );
        ui.add_space(8.0);
        let Some(mem) = app.memory_snapshot.clone() else {
            ui.label(
                RichText::new(
                    "Click 'Refresh Memory' to load UMC channel timings, voltages & SPD.",
                )
                .small()
                .color(TEXT_MUTED),
            );
            return;
        };

        super::memory::render_memory_summary_pills(ui, &mem, false);

        if !mem.umc_channels.is_empty() {
            ui.add_space(8.0);
            egui::ScrollArea::horizontal()
                .id_salt("monitor_mem_umc_scroll")
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    egui::Grid::new("monitor_mem_umc_grid")
                        .num_columns(6)
                        .striped(true)
                        .spacing([14.0, 4.0])
                        .show(ui, |ui| {
                            grid_header_row(
                                ui,
                                &[
                                    "Channel",
                                    "MT/s (P-State)",
                                    "Primary (CL-RCDRD-RCDWR-RP-RAS-RC)",
                                    "tREFI",
                                    "tRFC1 / tRFC2 / tRFCsb",
                                    "Turns (WRRD / RDWR)",
                                ],
                            );
                            for ch in &mem.umc_channels {
                                let ch_letter = (b'A' + ch.channel as u8) as char;
                                ui.label(
                                    RichText::new(format!("Ch {ch_letter} (UMC{})", ch.channel))
                                        .monospace()
                                        .strong(),
                                );
                                ui.label(
                                    RichText::new(format!(
                                        "{} MT/s (P{})",
                                        ch.data_rate_mts, ch.pstate
                                    ))
                                    .monospace()
                                    .color(ACCENT_EMERALD),
                                );
                                ui.label(
                                    RichText::new(format!(
                                        "{}-{}-{}-{}-{}-{}",
                                        ch.tcl, ch.trcd_rd, ch.trcd_wr, ch.trp, ch.tras, ch.trc
                                    ))
                                    .monospace()
                                    .color(ACCENT_CYAN),
                                );
                                ui.label(
                                    RichText::new(match ch.trefi_ns {
                                        Some(ns) => format!("{} ({ns} ns)", ch.trefi),
                                        None => ch.trefi.to_string(),
                                    })
                                    .monospace(),
                                );
                                ui.label(
                                    RichText::new(format!(
                                        "{} / {} / {}",
                                        ch.trfc1,
                                        ch.trfc2
                                            .map(|v| v.to_string())
                                            .unwrap_or_else(|| "—".into()),
                                        ch.trfcsb_or_4
                                            .map(|v| v.to_string())
                                            .unwrap_or_else(|| "—".into())
                                    ))
                                    .monospace(),
                                );
                                ui.label(
                                    RichText::new(format!("{} / {}", ch.twrrd, ch.trdwr))
                                        .monospace(),
                                );
                                ui.end_row();
                            }
                        });
                });
        }
    });
}

fn render_monitor_active_smu_card(app: &mut ZensmuApp, ui: &mut Ui, ctx: &egui::Context) {
    let busy = app.runner.is_busy();
    let has_hw = app.hw.is_some();

    card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        split_or_wrap_row(
            ui,
            "monitor_active_co_hdr",
            |ui| {
                ui.label(RichText::new("Active Curve Optimizer, Shaper & Fused PBO").strong());
            },
            |ui| {
                if ui
                    .add_enabled(has_hw && !busy, egui::Button::new("Refresh SMU State"))
                    .clicked()
                {
                    app.dispatch_cli(CliAction::Status, ctx);
                }
                if ui.button("Open CPU Tab").clicked() {
                    app.select_tab(Tab::Cpu);
                }
            },
        );
        ui.add_space(8.0);

        if let Some(co) = &app.co_snapshot {
            ui.horizontal_wrapped(|ui| {
                for c in &co.cores {
                    if c.margin == 0 {
                        muted_pill(ui, &format!("Core {}: 0", c.core_index));
                    } else {
                        let color = if c.margin < 0 {
                            ACCENT_CYAN
                        } else {
                            ACCENT_CRIMSON
                        };
                        tinted_pill(
                            ui,
                            &format!("Core {}: {:+}", c.core_index, c.margin),
                            color,
                            PILL_ALPHA_CYAN,
                        );
                    }
                }
                if let Some(igpu) = co.igpu {
                    tinted_pill(
                        ui,
                        &format!("iGPU: {igpu:+}"),
                        ACCENT_EMERALD,
                        PILL_ALPHA_EMERALD,
                    );
                }
            });
        } else {
            ui.label(
                RichText::new("Curve Optimizer margins not yet read (click Refresh SMU State).")
                    .small()
                    .color(TEXT_MUTED),
            );
        }

        if let Some(pbo) = &app.pbo_status {
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                flag_pill(ui, "Overclockable", pbo.flags.overclockable);
                flag_pill(ui, "EXPO Active", pbo.flags.expo_active);
                flag_pill(ui, "LN2 Mode", pbo.flags.ln2_mode);
                optional_fused_pill(ui, "Fused TDP", pbo.fused.tdp_w, "W");
                optional_fused_pill(ui, "Fused TjMax", pbo.fused.tjmax_c, "°C");
                optional_fused_pill(ui, "Fused PPT", pbo.fused.ppt_w, "W");
                optional_fused_pill(ui, "Fused TDC", pbo.fused.vdd_tdc_a, "A");
                optional_fused_pill(ui, "Fused EDC", pbo.fused.edc_a, "A");
            });
        }

        if let Some(board) = crate::app::format_board_summary(&app.board_info) {
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!(
                    "Board: {board} — BIOS PBO Limits / VRM firmware may cap PPT/TDC/EDC."
                ))
                .small()
                .color(TEXT_MUTED),
            );
        }

        let acpi_warns = app.acpi_report.warning_count();
        let has_clock_cap = app
            .acpi_report
            .cpufreq
            .as_ref()
            .is_some_and(|c| c.has_cap());
        if acpi_warns > 0
            || has_clock_cap
            || !app.acpi_report.competing_drivers.is_empty()
            || !app.acpi_report.active_gpes.is_empty()
            || app.persist_status.enforce_service_active
        {
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("Platform / ACPI:")
                        .small()
                        .strong()
                        .color(TEXT_MUTED),
                );
                if app.acpi_report.has_aml_alib_writer() {
                    tinted_pill(ui, "EC ALIB(0x0C) writer", ACCENT_AMBER, PILL_ALPHA_AMBER);
                } else if !app.acpi_report.acpi_tables_accessible
                    && !app.acpi_report.active_gpes.is_empty()
                {
                    muted_pill(ui, "EC GPE active (scan AML in System)");
                }
                if let Some(cf) = app.acpi_report.cpufreq.as_ref().filter(|c| c.has_cap()) {
                    let sc = cf.scaling_max_khz.map(|k| k / 1000).unwrap_or(0);
                    let hw = cf.cpuinfo_max_khz.map(|k| k / 1000).unwrap_or(0);
                    tinted_pill(
                        ui,
                        &format!("Clocks capped: {sc}/{hw} MHz"),
                        ACCENT_AMBER,
                        PILL_ALPHA_AMBER,
                    );
                }
                if app.persist_status.enforce_service_active {
                    tinted_pill(ui, "Enforce Active", ACCENT_EMERALD, PILL_ALPHA_EMERALD);
                }
                if ui.button("Inspect in System").clicked() {
                    app.select_tab(Tab::System);
                }
            });
        }

        if let (Some(hw), Some(shaper)) = (&app.hw, &app.shaper_state) {
            if hw.capabilities.set_curve_shaper.is_some() {
                ui.add_space(8.0);
                egui::CollapsingHeader::new(
                    RichText::new("Zen 5 Curve Shaper (5×3 Matrix)").strong(),
                )
                .default_open(false)
                .show(ui, |ui| {
                    egui::Grid::new("monitor_shaper_summary")
                        .num_columns(4)
                        .striped(true)
                        .spacing([16.0, 4.0])
                        .show(ui, |ui| {
                            grid_header_row(
                                ui,
                                &["Freq Tier", "Low Temp", "Med Temp", "High Temp"],
                            );
                            for tier in FreqTier::ALL {
                                let m = shaper.tier(tier);
                                ui.label(
                                    RichText::new(tier.label().to_uppercase())
                                        .monospace()
                                        .strong(),
                                );
                                for v in [m.low, m.med, m.high] {
                                    ui.label(RichText::new(format!("{v:+}")).monospace());
                                }
                                ui.end_row();
                            }
                        });
                });
            }
        }
    });
}
