//! Tab 1: Overview (`btop`-style gauges, sparklines, and tuning summary).

use super::super::app::App;
use super::super::format::{
    badge_span, format_clock_ratio, format_gauge_readout, format_opt_f32, format_opt_u32,
    format_signed_margin, gauge_ratio, mailbox_status_label, margin_color, ratio_color,
    styled_block, thermal_color,
};
use super::super::palette;
use super::super::types::{MailboxState, MonitorChartMetric};
use super::draw_metric_sparkline;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::symbols;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, LineGauge, Padding, Paragraph, Row, Table, Wrap};
use ratatui::Frame;
use zensmu_core::hw::identity::HardwareContext;
use zensmu_core::ops::pm_table::TelemetrySnapshot;
use zensmu_core::types::CurveShaperState;

// ---------------------------------------------------------------------------
// Tab 1: Overview (btop style)
// ---------------------------------------------------------------------------

pub(super) fn has_apu_telemetry(snap: Option<&TelemetrySnapshot>) -> bool {
    snap.is_some_and(TelemetrySnapshot::has_apu_telemetry)
}

pub(super) fn draw_overview_tab(frame: &mut Frame, area: Rect, app: &App, hw: &HardwareContext) {
    let snap = app.telemetry.as_ref();
    let has_ccd_temps = snap.is_some_and(|s| s.ccd_temps_c.len() > 1);
    let gauge_height = if has_apu_telemetry(snap) {
        if area.height >= 28 {
            9
        } else if area.height >= 19 {
            7
        } else {
            6
        }
    } else if has_ccd_temps && area.height >= 18 {
        7
    } else if area.height >= 16 {
        6
    } else {
        5
    };
    let has_clamp_alert = app.throttle_tracker.has_activity() && area.height >= 18;
    let mut constraints = Vec::with_capacity(4);
    if has_clamp_alert {
        constraints.push(Constraint::Length(1));
    }
    constraints.push(Constraint::Length(gauge_height));
    constraints.push(Constraint::Percentage(36));
    constraints.push(Constraint::Min(7));

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area);

    let (gauges_area, charts_area, bottom_area) = if has_clamp_alert {
        draw_throttle_alert_strip(frame, rows[0], app);
        (rows[1], rows[2], rows[3])
    } else {
        (rows[0], rows[1], rows[2])
    };

    draw_power_thermal_gauges(frame, gauges_area, app);

    let spark_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(charts_area);

    let render_monitor_chart =
        |frame: &mut Frame, area: Rect, metric: MonitorChartMetric, key_hint: &str| {
            let (cur, lim, hist, color) = match metric {
                MonitorChartMetric::Ppt => {
                    let c = snap.and_then(|s| s.ppt_value_w);
                    let l = snap.and_then(|s| s.ppt_limit_w);
                    (c, l, &app.history.ppt_w, ratio_color(gauge_ratio(c, l)))
                }
                MonitorChartMetric::Tdc => {
                    let c = snap.and_then(|s| s.tdc_value_a);
                    let l = snap.and_then(|s| s.tdc_limit_a);
                    (c, l, &app.history.tdc_a, ratio_color(gauge_ratio(c, l)))
                }
                MonitorChartMetric::Edc => {
                    let c = snap.and_then(|s| s.edc_value_a);
                    let l = snap.and_then(|s| s.edc_limit_a);
                    (c, l, &app.history.edc_a, ratio_color(gauge_ratio(c, l)))
                }
                MonitorChartMetric::Tctl => {
                    let c = snap.and_then(|s| s.tctl_value_c);
                    let l = snap.and_then(|s| s.tctl_limit_c);
                    (c, l, &app.history.tctl_c, thermal_color(c, l))
                }
                MonitorChartMetric::Clock => {
                    let th = snap.and_then(|s| s.throttle.as_ref());
                    let c = th.and_then(|t| t.avg_core_clock_mhz);
                    let l = th.and_then(|t| t.fmax_effective_mhz);
                    let color = if th.is_some_and(|t| t.hardware_clock_clamp) {
                        palette::RED
                    } else {
                        palette::TEAL
                    };
                    (c, l, &app.history.avg_clock_mhz, color)
                }
            };
            let title = format!("{} [{key_hint}]", metric.label());
            let precision = if matches!(metric, MonitorChartMetric::Clock) {
                0
            } else {
                1
            };
            draw_metric_sparkline(
                frame,
                area,
                &title,
                metric.unit(),
                precision,
                cur,
                lim,
                hist,
                10.0,
                color,
            );
        };

    render_monitor_chart(frame, spark_cols[0], app.monitor_chart_left, "[");
    render_monitor_chart(frame, spark_cols[1], app.monitor_chart_right, "]");

    if bottom_area.width >= 106 {
        let bottom_cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Percentage(34),
                Constraint::Percentage(33),
                Constraint::Percentage(33),
            ])
            .split(bottom_area);

        draw_clocks_voltages_summary(frame, bottom_cols[0], app);
        draw_memory_summary_card(frame, bottom_cols[1], app);
        draw_co_pbo_summary(frame, bottom_cols[2], app, hw);
    } else if bottom_area.width >= 74 {
        let bottom_cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(48), Constraint::Percentage(52)])
            .split(bottom_area);

        if bottom_cols[0].height >= 9 && app.memory.is_some() {
            let left_rows = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(7), Constraint::Min(3)])
                .split(bottom_cols[0]);
            draw_clocks_voltages_summary(frame, left_rows[0], app);
            draw_memory_summary_card(frame, left_rows[1], app);
        } else {
            draw_clocks_voltages_summary(frame, bottom_cols[0], app);
        }
        draw_co_pbo_summary(frame, bottom_cols[1], app, hw);
    } else {
        let bottom_rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
            .split(bottom_area);

        draw_clocks_voltages_summary(frame, bottom_rows[0], app);
        draw_co_pbo_summary(frame, bottom_rows[1], app, hw);
    }
}

fn draw_throttle_alert_strip(frame: &mut Frame, area: Rect, app: &App) {
    let now = std::time::Instant::now();
    let Some(summary) = app.throttle_tracker.summary_line(now) else {
        return;
    };
    let (badge, color) = if app.throttle_tracker.currently_clamped {
        (" CLAMP ", palette::RED)
    } else {
        (" CLAMP ", palette::YELLOW)
    };
    let line = Line::from(vec![
        badge_span(badge, color),
        Span::raw(" "),
        Span::styled(
            summary,
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

pub(super) fn draw_memory_summary_card(frame: &mut Frame, area: Rect, app: &App) {
    let block = styled_block(" Memory (UMC & AOD) ", palette::CYAN).padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(mem) = app.memory.as_ref() else {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "Press '3' (Memory) or 'r' to read UMC timings.",
                Style::default().fg(palette::DIM),
            )))
            .wrap(Wrap { trim: true }),
            inner,
        );
        return;
    };

    let dtype = mem.dram_type.as_deref().unwrap_or("DRAM");
    let rate = mem
        .umc_channels
        .first()
        .map(|u| format!("{} MT/s", u.data_rate_mts))
        .unwrap_or_else(|| "—".into());
    let cap = if mem.total_installed_gb > 0 {
        format!(" · {} GiB", mem.total_installed_gb)
    } else {
        String::new()
    };
    let ratio = mem
        .clocks
        .mem_uclk_ratio
        .as_deref()
        .map(|r| format!(" · {r}"))
        .unwrap_or_default();

    let mut lines = vec![Line::from(vec![
        Span::styled(
            format!("{dtype}{cap}"),
            Style::default()
                .fg(palette::CYAN)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" · {rate}{ratio}"),
            Style::default().fg(palette::GREEN),
        ),
    ])];

    let a = &mem.aod_summary;
    let mut vparts = Vec::new();
    if let Some(v) = a.mem_vddio_mv {
        vparts.push(format!("VDDIO {:.3}V", v as f32 / 1000.0));
    }
    if let Some(v) = a.mem_vddq_mv {
        vparts.push(format!("VDDQ {:.3}V", v as f32 / 1000.0));
    }
    if let Some(v) = a.mem_vpp_mv {
        vparts.push(format!("VPP {:.3}V", v as f32 / 1000.0));
    }
    if !vparts.is_empty() {
        lines.push(Line::from(Span::styled(
            vparts.join(" · "),
            Style::default().fg(palette::TEAL),
        )));
    }

    for ch in mem.umc_channels.iter().take(2) {
        let ch_letter = (b'A' + ch.channel as u8) as char;
        lines.push(Line::from(vec![
            Span::styled(
                format!("Ch {ch_letter} (UMC{}): ", ch.channel),
                Style::default().fg(palette::MUTED),
            ),
            Span::styled(
                format!(
                    "{}-{}-{}-{}-{} · tREFI {}",
                    ch.tcl, ch.trcd_rd, ch.trp, ch.tras, ch.trc, ch.trefi
                ),
                Style::default().fg(palette::FG),
            ),
        ]));
    }
    if let Some(ch0) = mem.umc_channels.first() {
        lines.push(Line::from(Span::styled(
            format!(
                "Cmd {} · GDM {} · ECC {}",
                if ch0.cmd_2t { "2T" } else { "1T" },
                if ch0.gear_down_mode { "On" } else { "Off" },
                if ch0.ecc_enabled { "On" } else { "Off" }
            ),
            Style::default().fg(palette::DIM),
        )));
    }

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
}

pub(super) struct GaugeSpec<'a> {
    label: &'a str,
    value: Option<f32>,
    limit: Option<f32>,
    peak: Option<f32>,
    unit: &'a str,
    is_thermal: bool,
}

pub(super) fn render_gauge_line(frame: &mut Frame, area: Rect, label_w: u16, spec: &GaugeSpec<'_>) {
    let ratio = gauge_ratio(spec.value, spec.limit);
    let color = if spec.is_thermal {
        thermal_color(spec.value, spec.limit)
    } else {
        ratio_color(ratio)
    };
    let compact = area.width < 48;
    let show_peak = !compact && area.width >= 64 && spec.peak.is_some_and(f32::is_finite);
    let readout = if compact {
        match (spec.value, spec.limit) {
            (Some(v), Some(l)) if v.is_finite() && l.is_finite() => {
                format!("{v:4.1}/{l:4.0}{}", spec.unit)
            }
            (Some(v), _) if v.is_finite() => format!("{v:4.1}/—{}", spec.unit),
            (_, Some(l)) if l.is_finite() => format!("—/{l:4.0}{}", spec.unit),
            _ => format!("—/—{}", spec.unit),
        }
    } else if show_peak {
        let base = format_gauge_readout(spec.value, spec.limit, spec.unit);
        let pk = spec.peak.unwrap_or(0.0);
        format!("{base}  max {pk:5.1}{}", spec.unit)
    } else {
        format_gauge_readout(spec.value, spec.limit, spec.unit)
    };
    let readout_w = if compact {
        14
    } else if show_peak {
        39
    } else {
        25
    };

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length(label_w),
            Constraint::Min(6),
            Constraint::Length(readout_w),
        ])
        .split(area);

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            format!(" {}", spec.label),
            Style::default()
                .fg(palette::MUTED)
                .add_modifier(Modifier::BOLD),
        ))),
        cols[0],
    );

    let gauge = LineGauge::default()
        .filled_style(Style::default().fg(color).add_modifier(Modifier::BOLD))
        .unfilled_style(Style::default().fg(palette::GAUGE_TRACK))
        .line_set(symbols::line::THICK)
        .ratio(ratio)
        .label("");
    frame.render_widget(gauge, cols[1]);

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            readout,
            Style::default().fg(color),
        )))
        .alignment(Alignment::Right),
        cols[2],
    );
}

pub(super) fn render_gauge_column(
    frame: &mut Frame,
    area: Rect,
    label_w: u16,
    specs: &[GaugeSpec<'_>],
) {
    let row_count = specs.len().min(area.height as usize);
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints(vec![Constraint::Length(1); row_count])
        .split(area);
    for (spec, &row_area) in specs.iter().zip(rows.iter()) {
        render_gauge_line(frame, row_area, label_w, spec);
    }
}

pub(super) fn push_optional_gauge<'a>(
    out: &mut Vec<GaugeSpec<'a>>,
    label: &'a str,
    value: Option<f32>,
    limit: Option<f32>,
    unit: &'a str,
    is_thermal: bool,
) {
    if value.is_some() || limit.is_some() {
        out.push(GaugeSpec {
            label,
            value,
            limit,
            peak: None,
            unit,
            is_thermal,
        });
    }
}

pub(super) fn draw_power_thermal_gauges(frame: &mut Frame, area: Rect, app: &App) {
    let snap = app.telemetry.as_ref();
    let is_apu_telem = has_apu_telemetry(snap);
    let title = if is_apu_telem {
        " Power, Current & Thermal Limits (APU DPTC) [x: reset max] "
    } else {
        " Power & Thermal Limits [x: reset max] "
    };
    let block = styled_block(title, palette::CYAN);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height == 0 || inner.width == 0 {
        return;
    }

    if !is_apu_telem {
        let specs = [
            GaugeSpec {
                label: "PPT ",
                value: snap.and_then(|s| s.ppt_value_w),
                limit: snap.and_then(|s| s.ppt_limit_w),
                peak: app.history.peak_ppt_w,
                unit: "W",
                is_thermal: false,
            },
            GaugeSpec {
                label: "TDC ",
                value: snap.and_then(|s| s.tdc_value_a),
                limit: snap.and_then(|s| s.tdc_limit_a),
                peak: app.history.peak_tdc_a,
                unit: "A",
                is_thermal: false,
            },
            GaugeSpec {
                label: "EDC ",
                value: snap.and_then(|s| s.edc_value_a),
                limit: snap.and_then(|s| s.edc_limit_a),
                peak: app.history.peak_edc_a,
                unit: "A",
                is_thermal: false,
            },
            GaugeSpec {
                label: "Tctl",
                value: snap.and_then(|s| s.tctl_value_c),
                limit: snap.and_then(|s| s.tctl_limit_c),
                peak: app.history.peak_tctl_c,
                unit: "°C",
                is_thermal: true,
            },
        ];
        let ccd_temps = snap.map(|s| &s.ccd_temps_c).filter(|m| m.len() > 1);
        if let (Some(ccds), true) = (ccd_temps, inner.height >= 5) {
            let split = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(4), Constraint::Length(1)])
                .split(inner);
            render_gauge_column(frame, split[0], 6, &specs);
            let tctl_lim = snap.and_then(|s| s.tctl_limit_c);
            let mut spans = vec![Span::styled(
                " CCDs  ",
                Style::default()
                    .fg(palette::MUTED)
                    .add_modifier(Modifier::BOLD),
            )];
            for (idx, (&ccd, &temp_c)) in ccds.iter().enumerate() {
                if idx > 0 {
                    spans.push(Span::styled("  ", Style::default().fg(palette::MUTED)));
                }
                spans.push(Span::styled(
                    format!("Tccd{ccd} "),
                    Style::default().fg(palette::MUTED),
                ));
                spans.push(Span::styled(
                    format!("{temp_c:.1}°C"),
                    Style::default()
                        .fg(thermal_color(Some(temp_c), tctl_lim))
                        .add_modifier(Modifier::BOLD),
                ));
            }
            frame.render_widget(Paragraph::new(Line::from(spans)), split[1]);
        } else {
            render_gauge_column(frame, inner, 6, &specs);
        }
        return;
    }

    // APU 2-column compact layout: Left = Power & Skin Thermal, Right = Currents & Tctl
    let mut left_specs: Vec<GaugeSpec<'_>> = Vec::new();
    push_optional_gauge(
        &mut left_specs,
        "STAPM",
        snap.and_then(|s| s.stapm_value_w),
        snap.and_then(|s| s.stapm_limit_w),
        "W",
        false,
    );
    left_specs.push(GaugeSpec {
        label: "Fast ",
        value: snap.and_then(|s| s.ppt_value_w),
        limit: snap.and_then(|s| s.ppt_limit_w),
        peak: app.history.peak_ppt_w,
        unit: "W",
        is_thermal: false,
    });
    push_optional_gauge(
        &mut left_specs,
        "Slow ",
        snap.and_then(|s| s.slow_value_w),
        snap.and_then(|s| s.slow_limit_w),
        "W",
        false,
    );
    push_optional_gauge(
        &mut left_specs,
        "APUSl",
        snap.and_then(|s| s.apu_slow_value_w),
        snap.and_then(|s| s.apu_slow_limit_w),
        "W",
        false,
    );
    push_optional_gauge(
        &mut left_specs,
        "ASkin",
        snap.and_then(|s| s.apu_skin_temp_value_c),
        snap.and_then(|s| s.apu_skin_temp_limit_c),
        "°C",
        true,
    );
    push_optional_gauge(
        &mut left_specs,
        "dSkin",
        snap.and_then(|s| s.dgpu_skin_temp_value_c),
        snap.and_then(|s| s.dgpu_skin_temp_limit_c),
        "°C",
        true,
    );

    let mut right_specs: Vec<GaugeSpec<'_>> = vec![GaugeSpec {
        label: "TDC  ",
        value: snap.and_then(|s| s.tdc_value_a),
        limit: snap.and_then(|s| s.tdc_limit_a),
        peak: app.history.peak_tdc_a,
        unit: "A",
        is_thermal: false,
    }];
    push_optional_gauge(
        &mut right_specs,
        "SoCTD",
        snap.and_then(|s| s.tdc_soc_value_a),
        snap.and_then(|s| s.tdc_soc_limit_a),
        "A",
        false,
    );
    right_specs.push(GaugeSpec {
        label: "EDC  ",
        value: snap.and_then(|s| s.edc_value_a),
        limit: snap.and_then(|s| s.edc_limit_a),
        peak: app.history.peak_edc_a,
        unit: "A",
        is_thermal: false,
    });
    push_optional_gauge(
        &mut right_specs,
        "SoCED",
        snap.and_then(|s| s.edc_soc_value_a),
        snap.and_then(|s| s.edc_soc_limit_a),
        "A",
        false,
    );
    right_specs.push(GaugeSpec {
        label: "Tctl ",
        value: snap.and_then(|s| s.tctl_value_c),
        limit: snap.and_then(|s| s.tctl_limit_c),
        peak: app.history.peak_tctl_c,
        unit: "°C",
        is_thermal: true,
    });

    if inner.width < 68 {
        let mut combined = left_specs;
        combined.extend(right_specs);
        render_gauge_column(frame, inner, 7, &combined);
    } else {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
            .split(inner);

        render_gauge_column(frame, cols[0], 7, &left_specs);
        render_gauge_column(frame, cols[1], 7, &right_specs);
    }
}

pub(super) fn draw_clocks_voltages_summary(frame: &mut Frame, area: Rect, app: &App) {
    let block = styled_block(" Clocks & Voltages ", palette::TEAL).padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let snap = app.telemetry.as_ref();
    let fclk = snap.and_then(|s| s.fclk_mhz);
    let uclk = snap.and_then(|s| s.uclk_mhz);
    let mclk = snap.and_then(|s| s.mclk_mhz);

    let ratio_badge = format_clock_ratio(uclk, mclk).unwrap_or("");
    let mut rows = vec![
        Row::new(vec![
            Cell::from("FCLK").style(Style::default().fg(palette::MUTED)),
            Cell::from(format_opt_f32(fclk, 0, "MHz")).style(
                Style::default()
                    .fg(palette::TEAL)
                    .add_modifier(Modifier::BOLD),
            ),
            Cell::from("VDDCR_SOC").style(Style::default().fg(palette::MUTED)),
            Cell::from(format_opt_f32(snap.and_then(|s| s.vddcr_soc_v), 3, "V")).style(
                Style::default()
                    .fg(palette::PURPLE)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Row::new(vec![
            Cell::from("UCLK").style(Style::default().fg(palette::MUTED)),
            Cell::from(format_opt_f32(uclk, 0, "MHz")).style(
                Style::default()
                    .fg(palette::CYAN)
                    .add_modifier(Modifier::BOLD),
            ),
            Cell::from("VDDCR_MISC").style(Style::default().fg(palette::MUTED)),
            Cell::from(format_opt_f32(snap.and_then(|s| s.vddcr_misc_v), 3, "V"))
                .style(Style::default().fg(palette::FG)),
        ]),
        Row::new(vec![
            Cell::from("MCLK").style(Style::default().fg(palette::MUTED)),
            Cell::from(format_opt_f32(mclk, 0, "MHz")).style(
                Style::default()
                    .fg(palette::PURPLE)
                    .add_modifier(Modifier::BOLD),
            ),
            Cell::from("CLDO_VDDP").style(Style::default().fg(palette::MUTED)),
            Cell::from(format_opt_f32(snap.and_then(|s| s.cldo_vddp_v), 3, "V"))
                .style(Style::default().fg(palette::FG)),
        ]),
        Row::new(vec![
            Cell::from("Ratio").style(Style::default().fg(palette::MUTED)),
            Cell::from(if ratio_badge.is_empty() {
                "—"
            } else {
                ratio_badge
            })
            .style(Style::default().fg(palette::GREEN)),
            Cell::from("VDDG IOD").style(Style::default().fg(palette::MUTED)),
            Cell::from(format_opt_f32(snap.and_then(|s| s.cldo_vddg_iod_v), 3, "V"))
                .style(Style::default().fg(palette::FG)),
        ]),
        Row::new(vec![
            Cell::from("PM Ver").style(Style::default().fg(palette::MUTED)),
            Cell::from(
                snap.map(|s| format!("0x{:08X}", s.table_version))
                    .unwrap_or_else(|| "—".to_string()),
            )
            .style(Style::default().fg(palette::DIM)),
            Cell::from("VDDG CCD").style(Style::default().fg(palette::MUTED)),
            Cell::from(format_opt_f32(snap.and_then(|s| s.cldo_vddg_ccd_v), 3, "V"))
                .style(Style::default().fg(palette::FG)),
        ]),
    ];
    if let Some(ref cf) = app.acpi_report.cpufreq {
        let boost_str = cf
            .boost
            .map(|b| if b { "on" } else { "OFF" })
            .unwrap_or("—");
        let epp_str = cf.epp.as_deref().unwrap_or("—");
        rows.push(Row::new(vec![
            Cell::from("Boost").style(Style::default().fg(palette::MUTED)),
            Cell::from(boost_str.to_string()).style(Style::default().fg(
                if cf.boost == Some(false) {
                    palette::YELLOW
                } else {
                    palette::GREEN
                },
            )),
            Cell::from("EPP").style(Style::default().fg(palette::MUTED)),
            Cell::from(epp_str.to_string()).style(Style::default().fg(if epp_str == "power" {
                palette::YELLOW
            } else {
                palette::CYAN
            })),
        ]));
    }
    if let Some(vcore) = snap.and_then(|s| s.vcore_v) {
        rows.push(Row::new(vec![
            Cell::from("Vcore").style(Style::default().fg(palette::MUTED)),
            Cell::from(format!("{vcore:.3} V")).style(
                Style::default()
                    .fg(palette::CYAN)
                    .add_modifier(Modifier::BOLD),
            ),
            Cell::from("SoC Pwr").style(Style::default().fg(palette::MUTED)),
            Cell::from(format_opt_f32(snap.and_then(|s| s.soc_power_w), 1, "W"))
                .style(Style::default().fg(palette::FG)),
        ]));
    }
    if let Some(th) = snap.and_then(|s| s.throttle.as_ref()) {
        if th.avg_core_clock_mhz.is_some() || th.fmax_effective_mhz.is_some() {
            let clk_color = if th.hardware_clock_clamp {
                palette::RED
            } else {
                palette::TEAL
            };
            rows.push(Row::new(vec![
                Cell::from("Core").style(Style::default().fg(palette::MUTED)),
                Cell::from(format_opt_f32(th.avg_core_clock_mhz, 0, "MHz"))
                    .style(Style::default().fg(clk_color).add_modifier(Modifier::BOLD)),
                Cell::from("Fmax Eff").style(Style::default().fg(palette::MUTED)),
                Cell::from(format_opt_f32(th.fmax_effective_mhz, 0, "MHz"))
                    .style(Style::default().fg(clk_color)),
            ]));
        }
        if th.prochot_asserted.is_some() || th.pstate_cur_limit.is_some() {
            let prochot_str = match th.prochot_asserted {
                Some(true) => "ASSERTED",
                Some(false) => "clear",
                None => "—",
            };
            let prochot_col = if th.prochot_asserted == Some(true) {
                palette::RED
            } else {
                palette::GREEN
            };
            let pstate_str = th
                .pstate_cur_limit
                .map(|l| format!("P{l}"))
                .unwrap_or_else(|| "—".to_string());
            let pstate_col = if th.pstate_cur_limit.is_some_and(|l| l > 0) {
                palette::RED
            } else {
                palette::GREEN
            };
            rows.push(Row::new(vec![
                Cell::from("PROCHOT").style(Style::default().fg(palette::MUTED)),
                Cell::from(prochot_str).style(
                    Style::default()
                        .fg(prochot_col)
                        .add_modifier(Modifier::BOLD),
                ),
                Cell::from("PstateLim").style(Style::default().fg(palette::MUTED)),
                Cell::from(pstate_str)
                    .style(Style::default().fg(pstate_col).add_modifier(Modifier::BOLD)),
            ]));
        }
    }
    if let Some(board) = snap.and_then(|s| s.board_sensors.as_ref()) {
        if board.vrm_temp_c.is_some() || board.board_temp_c.is_some() || board.rail_12v_v.is_some()
        {
            let temp_label = if board.vrm_temp_c.is_some() {
                "VRM"
            } else {
                "Board"
            };
            let temp_val = board.vrm_temp_c.or(board.board_temp_c);
            rows.push(Row::new(vec![
                Cell::from(temp_label).style(Style::default().fg(palette::MUTED)),
                Cell::from(format_opt_f32(temp_val, 0, "°C"))
                    .style(Style::default().fg(palette::YELLOW)),
                Cell::from("+12V Rail").style(Style::default().fg(palette::MUTED)),
                Cell::from(format_opt_f32(board.rail_12v_v, 2, "V"))
                    .style(Style::default().fg(palette::FG)),
            ]));
        }
    }

    let compact_cv = inner.width < 40;
    let widths = if compact_cv {
        [
            Constraint::Length(5),
            Constraint::Min(8),
            Constraint::Length(9),
            Constraint::Min(7),
        ]
    } else {
        [
            Constraint::Length(7),
            Constraint::Percentage(42),
            Constraint::Length(11),
            Constraint::Percentage(40),
        ]
    };

    let table = Table::new(rows, widths).column_spacing(1);
    frame.render_widget(table, inner);
}

pub(super) fn draw_co_pbo_summary(frame: &mut Frame, area: Rect, app: &App, hw: &HardwareContext) {
    let block = styled_block(" Active Curve Optimizer / PBO ", palette::CYAN)
        .padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if let Some(ref note) = app.mailbox_note {
        if !app.has_any_mailbox_data() {
            draw_locked_mailbox_banner(frame, inner, note);
            return;
        }
    }

    let mut lines: Vec<Line<'_>> = Vec::new();
    lines.push(build_pbo_summary_line(app, hw));
    build_co_summary_lines(app, hw, &mut lines);
    lines.push(build_shaper_summary_line(app, hw));
    if let Some(conflict_line) = build_acpi_conflict_summary_line(app) {
        lines.push(conflict_line);
    }
    if app.board_info.format_parenthesized_bios(false).is_some() {
        lines.push(Line::from(Span::styled(
            crate::output::format_board_vrm_note(&app.board_info),
            Style::default().fg(palette::DIM),
        )));
    }

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
}

fn build_acpi_conflict_summary_line(app: &App) -> Option<Line<'static>> {
    let warns = app.acpi_report.warning_count();
    let cap = app.acpi_report.cpufreq.as_ref().filter(|c| c.has_cap());
    if warns == 0 && cap.is_none() && !app.persist_status.enforce_service_active {
        return None;
    }
    let mut parts = Vec::new();
    if app.acpi_report.has_aml_alib_writer() {
        parts.push("EC ALIB(0x0C)".to_string());
    } else if warns > 0 {
        parts.push(format!("{warns} platform warn"));
    }
    if let Some(cf) = cap {
        let sc = cf.scaling_max_khz.map(|k| k / 1000).unwrap_or(0);
        let hw = cf.cpuinfo_max_khz.map(|k| k / 1000).unwrap_or(0);
        parts.push(format!("Clocks {sc}/{hw}MHz"));
    }
    let (status_tag, color) = if app.persist_status.enforce_service_active {
        ("ENFORCED", palette::GREEN)
    } else {
        ("[5:System]", palette::YELLOW)
    };
    if parts.is_empty() {
        parts.push("Limit Watchdog".to_string());
    }
    Some(Line::from(vec![
        Span::styled("Conflicts: ", Style::default().fg(palette::MUTED)),
        Span::styled(
            format!("{} · {status_tag}", parts.join(" · ")),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ),
    ]))
}

pub(super) fn draw_locked_mailbox_banner(frame: &mut Frame, area: Rect, note: &str) {
    let lines = vec![
        Line::from(""),
        Line::from(vec![
            badge_span(" [LOCKED] ", palette::YELLOW),
            Span::raw(" "),
            Span::styled(note, Style::default().fg(palette::YELLOW)),
        ]),
        Line::from(""),
        Line::from(vec![
            Span::styled("Tip: ", Style::default().fg(palette::MUTED)),
            Span::styled("sudo zensmu top", Style::default().fg(palette::CYAN)),
            Span::styled("  ·  or press ", Style::default().fg(palette::MUTED)),
            Span::styled(
                "r",
                Style::default()
                    .fg(palette::TEAL)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" to retry SMU mailbox", Style::default().fg(palette::MUTED)),
        ]),
    ];
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), area);
}

pub(super) fn build_pbo_summary_line<'a>(app: &'a App, hw: &'a HardwareContext) -> Line<'a> {
    if let Some(pbo) = app.pbo_state.as_loaded() {
        let mut spans = vec![
            Span::styled("Scalar ", Style::default().fg(palette::MUTED)),
            Span::styled(
                format_opt_f32(pbo.scalar, 2, "x"),
                Style::default()
                    .fg(palette::CYAN)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("  Fmax ", Style::default().fg(palette::MUTED)),
            Span::styled(
                format_opt_u32(pbo.fmax_mhz, "MHz"),
                Style::default()
                    .fg(palette::TEAL)
                    .add_modifier(Modifier::BOLD),
            ),
        ];
        if let Some(tdp) = pbo.fused.tdp_w {
            spans.push(Span::styled("  TDP ", Style::default().fg(palette::MUTED)));
            spans.push(Span::styled(
                format!("{tdp}W"),
                Style::default()
                    .fg(palette::CYAN)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        if let Some(tjmax) = pbo.fused.tjmax_c {
            spans.push(Span::styled(
                "  TjMax ",
                Style::default().fg(palette::MUTED),
            ));
            spans.push(Span::styled(
                format!("{tjmax}°C"),
                Style::default()
                    .fg(palette::ORANGE)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        spans.extend([
            Span::raw("  "),
            flag_pill("OC", pbo.flags.overclockable),
            Span::raw(" "),
            flag_pill("EXPO", pbo.flags.expo_active),
            Span::raw(" "),
            flag_pill("LN2", pbo.flags.ln2_mode),
        ]);
        Line::from(spans)
    } else {
        Line::from(vec![
            Span::styled("PBO: ", Style::default().fg(palette::MUTED)),
            Span::styled(
                mailbox_status_label(&app.pbo_state, &hw.driver.smu_version),
                Style::default().fg(palette::DIM),
            ),
        ])
    }
}

pub(super) fn build_co_summary_lines<'a>(
    app: &'a App,
    hw: &'a HardwareContext,
    lines: &mut Vec<Line<'a>>,
) {
    match &app.co_state {
        MailboxState::Loaded(co_snap) => {
            let uniform_margin = co_snap
                .cores
                .first()
                .map(|c| c.margin)
                .filter(|&first| co_snap.cores.iter().all(|c| c.margin == first));

            if co_snap.cores.len() > 8 {
                // On high-core-count dual-CCD CPUs (e.g. 16-core 5900XT/9950X),
                // show a concise all-equal summary or CCD-grouped compact lines so nothing clips.
                if let Some(first) = uniform_margin {
                    let mut spans = vec![
                        Span::styled("CO: ", Style::default().fg(palette::MUTED)),
                        Span::styled(
                            if hw.topology.ccd_count > 1 {
                                format!(
                                    "all {} ({} cores across {} CCDs)",
                                    format_signed_margin(first),
                                    co_snap.cores.len(),
                                    hw.topology.ccd_count
                                )
                            } else {
                                format!(
                                    "all {} ({} cores)",
                                    format_signed_margin(first),
                                    co_snap.cores.len(),
                                )
                            },
                            Style::default()
                                .fg(margin_color(first))
                                .add_modifier(Modifier::BOLD),
                        ),
                    ];
                    if let Some(igpu) = co_snap.igpu {
                        spans.push(Span::raw("  "));
                        spans.push(Span::styled(
                            format!("iGPU:{}", format_signed_margin(igpu)),
                            Style::default()
                                .fg(margin_color(igpu))
                                .add_modifier(Modifier::BOLD),
                        ));
                    }
                    lines.push(Line::from(spans));
                } else {
                    for (chunk_idx, chunk) in co_snap.cores.chunks(8).enumerate() {
                        let label = if chunk_idx == 0 { "CO: " } else { "    " };
                        let mut pill_spans =
                            vec![Span::styled(label, Style::default().fg(palette::MUTED))];
                        for core in chunk {
                            pill_spans.push(Span::styled(
                                format!(
                                    "C{}:{}",
                                    core.core_index,
                                    format_signed_margin(core.margin)
                                ),
                                Style::default()
                                    .fg(margin_color(core.margin))
                                    .add_modifier(Modifier::BOLD),
                            ));
                            pill_spans.push(Span::raw(" "));
                        }
                        lines.push(Line::from(pill_spans));
                    }
                }
            } else {
                let mut pill_spans =
                    vec![Span::styled("CO: ", Style::default().fg(palette::MUTED))];
                for core in &co_snap.cores {
                    pill_spans.push(Span::styled(
                        format!("C{}:{}", core.core_index, format_signed_margin(core.margin)),
                        Style::default()
                            .fg(margin_color(core.margin))
                            .add_modifier(Modifier::BOLD),
                    ));
                    pill_spans.push(Span::raw(" "));
                }
                if let Some(igpu) = co_snap.igpu {
                    pill_spans.push(Span::styled(
                        format!("iGPU:{}", format_signed_margin(igpu)),
                        Style::default()
                            .fg(margin_color(igpu))
                            .add_modifier(Modifier::BOLD),
                    ));
                }
                lines.push(Line::from(pill_spans));
            }
        }
        MailboxState::Unsupported
            if hw.capabilities.set_co_per_core.is_some()
                || hw.capabilities.set_co_all_cores.is_some() =>
        {
            lines.push(Line::from(vec![
                Span::styled("CO: ", Style::default().fg(palette::MUTED)),
                Span::styled(
                    "write-only on this CPU (no read opcode)",
                    Style::default().fg(palette::DIM),
                ),
            ]));
        }
        other => {
            lines.push(Line::from(vec![
                Span::styled("CO: ", Style::default().fg(palette::MUTED)),
                Span::styled(
                    mailbox_status_label(other, &hw.driver.smu_version),
                    Style::default().fg(palette::DIM),
                ),
            ]));
        }
    }
}

pub(super) fn build_shaper_summary_line<'a>(app: &'a App, hw: &'a HardwareContext) -> Line<'a> {
    match &app.shaper_state {
        MailboxState::Loaded(shaper) => {
            let all_vals = shaper_all_values(shaper);
            let min_v = all_vals.iter().copied().min().unwrap_or(0);
            let max_v = all_vals.iter().copied().max().unwrap_or(0);
            let active_count = all_vals.iter().filter(|&&v| v != 0).count();
            Line::from(vec![
                Span::styled("Shaper: ", Style::default().fg(palette::MUTED)),
                if active_count == 0 {
                    Span::styled("all 0 (stock)", Style::default().fg(palette::DIM))
                } else {
                    Span::styled(
                        format!(
                            "{active_count}/15 tuned (range {} .. {})",
                            format_signed_margin(i16::from(min_v)),
                            format_signed_margin(i16::from(max_v))
                        ),
                        Style::default().fg(palette::GREEN),
                    )
                },
            ])
        }
        MailboxState::Unsupported => Line::from(vec![
            Span::styled("Shaper: ", Style::default().fg(palette::MUTED)),
            Span::styled(
                format!("N/A on {}", hw.codename.display_name()),
                Style::default().fg(palette::DIM),
            ),
        ]),
        other => Line::from(vec![
            Span::styled("Shaper: ", Style::default().fg(palette::MUTED)),
            Span::styled(
                mailbox_status_label(other, &hw.driver.smu_version),
                Style::default().fg(palette::DIM),
            ),
        ]),
    }
}

pub(super) fn flag_pill(name: &str, state: Option<bool>) -> Span<'static> {
    match state {
        Some(true) => Span::styled(
            format!("[{name}:ON]"),
            Style::default()
                .fg(palette::GREEN)
                .add_modifier(Modifier::BOLD),
        ),
        Some(false) => Span::styled(format!("[{name}:OFF]"), Style::default().fg(palette::DIM)),
        None => Span::styled(format!("[{name}:—]"), Style::default().fg(palette::DIM)),
    }
}

pub(super) fn shaper_all_values(s: &CurveShaperState) -> [i8; 15] {
    [
        s.min.low,
        s.min.med,
        s.min.high,
        s.low.low,
        s.low.med,
        s.low.high,
        s.med.low,
        s.med.med,
        s.med.high,
        s.high.low,
        s.high.med,
        s.high.high,
        s.max.low,
        s.max.med,
        s.max.high,
    ]
}
