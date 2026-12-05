//! Live SMU telemetry dashboard tab.

mod gauges;
mod recorder;

use crate::app::ZensmuApp;
use crate::views::theme::*;
use crate::views::widgets::{
    card_frame, cta_button, render_tab_header, split_or_wrap_row, tinted_pill, utilization_color,
    REPORT_ON_GITHUB_LABEL,
};
use eframe::egui::{self, Color32, RichText, Ui};
use egui_plot::PlotPoints;
use gauges::{
    metric_row, render_apu_limit_row, render_gauge_card, render_rolling_plot_card, RollingPlotSpec,
};
use recorder::render_dashboard_recorder_strip;

/// Tab 1: Live Dashboard with rolling plots, limit progress bars, clocks, and voltage rails.
pub fn render_dashboard(app: &mut ZensmuApp, ui: &mut Ui) {
    render_tab_header(
        ui,
        "Live SMU Telemetry Dashboard",
        "Live PM table telemetry · unprivileged polling via ryzen_smu",
    );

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
    let gauge_specs = [
        (
            "PPT Power",
            snap.and_then(|s| s.ppt_value_w),
            snap.and_then(|s| s.ppt_limit_w),
            "W",
            ACCENT_CYAN,
        ),
        (
            "Tctl Temp",
            snap.and_then(|s| s.tctl_value_c),
            snap.and_then(|s| s.tctl_limit_c),
            "°C",
            ACCENT_AMBER,
        ),
        (
            "TDC Current",
            snap.and_then(|s| s.tdc_value_a),
            snap.and_then(|s| s.tdc_limit_a),
            "A",
            ACCENT_EMERALD,
        ),
        (
            "EDC Current",
            snap.and_then(|s| s.edc_value_a),
            snap.and_then(|s| s.edc_limit_a),
            "A",
            ACCENT_VIOLET,
        ),
    ];
    if ui.available_width() >= 680.0 {
        ui.columns(4, |cols| {
            for (idx, (title, value, limit, unit, accent)) in gauge_specs.iter().enumerate() {
                render_gauge_card(&mut cols[idx], title, *value, *limit, unit, *accent);
            }
        });
    } else if ui.available_width() >= 360.0 {
        for pair in gauge_specs.chunks(2) {
            ui.columns(2, |cols| {
                for (idx, (title, value, limit, unit, accent)) in pair.iter().enumerate() {
                    render_gauge_card(&mut cols[idx], title, *value, *limit, unit, *accent);
                }
            });
            ui.add_space(8.0);
        }
    } else {
        for (title, value, limit, unit, accent) in &gauge_specs {
            render_gauge_card(ui, title, *value, *limit, unit, *accent);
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

    let ppt_points: PlotPoints<'_> = app
        .samples
        .iter()
        .filter_map(|s| {
            s.snapshot
                .ppt_value_w
                .map(|v| [s.elapsed_s - latest_t, v as f64])
        })
        .collect();
    let tctl_points: PlotPoints<'_> = app
        .samples
        .iter()
        .filter_map(|s| {
            s.snapshot
                .tctl_value_c
                .map(|v| [s.elapsed_s - latest_t, v as f64])
        })
        .collect();

    let ppt_limit = snap.and_then(|s| s.ppt_limit_w).map(f64::from);
    let tctl_limit = snap.and_then(|s| s.tctl_limit_c).map(f64::from);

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

    let ppt_spec = RollingPlotSpec {
        plot_id: "ppt_plot",
        title: "Package Power (PPT)",
        series_name: "PPT (W)",
        limit_name: "PPT Limit",
        unit: "W",
        accent: ACCENT_CYAN,
        current: snap.and_then(|s| s.ppt_value_w),
        limit: ppt_limit,
        window_secs,
        include_y: &[0.0],
        points: ppt_points,
        sub_pills: &[],
    };
    let tctl_spec = RollingPlotSpec {
        plot_id: "tctl_plot",
        title: "CPU Temperature (Tctl)",
        series_name: "Tctl (°C)",
        limit_name: "Tctl Limit",
        unit: "°C",
        accent: ACCENT_AMBER,
        current: snap.and_then(|s| s.tctl_value_c),
        limit: tctl_limit,
        window_secs,
        include_y: &[20.0, 100.0],
        points: tctl_points,
        sub_pills: &ccd_temp_pills,
    };

    if ui.available_width() >= 640.0 {
        ui.columns(2, |cols| {
            render_rolling_plot_card(&mut cols[0], ppt_spec);
            render_rolling_plot_card(&mut cols[1], tctl_spec);
        });
    } else {
        render_rolling_plot_card(ui, ppt_spec);
        ui.add_space(12.0);
        render_rolling_plot_card(ui, tctl_spec);
    }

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
                    if let (Some(uclk), Some(mclk)) =
                        (snap.and_then(|s| s.uclk_mhz), snap.and_then(|s| s.mclk_mhz))
                    {
                        let ratio = if (uclk - mclk).abs() < 25.0 {
                            "UCLK:MCLK 1:1"
                        } else if (uclk * 2.0 - mclk).abs() < 50.0 {
                            "UCLK:MCLK 1:2"
                        } else {
                            "Async"
                        };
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

    ui.add_space(12.0);
    render_dashboard_recorder_strip(app, ui);
}
