//! `[5:Test & Sweep]` tab rendering: Core-Cycler & Undervolt Sweep controls, progress, and tables.

use super::super::app::App;
use super::super::bench::TuiTestMode;
use super::super::format::{badge_span, estimate_wrapped_lines, styled_block};
use super::super::palette;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Gauge, Padding, Paragraph, Row, Table, Wrap};
use ratatui::Frame;
use zensmu_core::bench::sweep::SweepStepStatus;
use zensmu_core::bench::CoreBenchStatus;
use zensmu_core::hw::identity::HardwareContext;

pub(super) fn draw_test_sweep_tab(frame: &mut Frame, area: Rect, app: &App, hw: &HardwareContext) {
    let has_progress = app.bench.running;
    let (control_lines, mode_ranges) = build_controls_lines(app, hw, area.width);
    let inner_w = area.width.saturating_sub(4).max(16) as usize;
    let wrapped_rows: usize = control_lines
        .iter()
        .map(|line| {
            let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
            estimate_wrapped_lines(&text, inner_w)
        })
        .sum();
    let max_controls_h = area
        .height
        .saturating_sub(if has_progress { 9 } else { 6 })
        .max(5);
    let controls_h = (wrapped_rows as u16)
        .saturating_add(2)
        .clamp(5, max_controls_h);
    let constraints = if has_progress {
        vec![
            Constraint::Length(controls_h),
            Constraint::Length(3),
            Constraint::Min(5),
        ]
    } else {
        vec![Constraint::Length(controls_h), Constraint::Min(6)]
    };

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area);

    draw_controls_panel(frame, chunks[0], app, control_lines, mode_ranges);

    let results_area = if has_progress {
        draw_progress_bar(frame, chunks[1], app);
        chunks[2]
    } else {
        chunks[1]
    };

    match app.bench.mode {
        TuiTestMode::CoreCycler => draw_core_cycler_results(frame, results_area, app),
        TuiTestMode::MemoryStress => draw_memory_test_results(frame, results_area, app),
        TuiTestMode::UndervoltSweep => draw_sweep_results(frame, results_area, app),
    }
}

fn build_controls_lines(
    app: &App,
    hw: &HardwareContext,
    total_w: u16,
) -> (Vec<Line<'static>>, [(u16, u16); 3]) {
    let compact_mode = total_w < 74;
    let medium_mode = total_w < 88;
    let (core_lbl, mem_lbl, sweep_lbl) = if compact_mode {
        (" Core-Cycler ", " Memory ", " Sweep ")
    } else if medium_mode {
        (" Core-Cycler ", " Memory Stress ", " Undervolt Sweep ")
    } else {
        (
            " Core-Cycler (unpriv) ",
            " Memory Stress (unpriv) ",
            " Undervolt Sweep (fail-fast) ",
        )
    };

    let mut mode_spans = Vec::new();
    let mut cur_x = 0u16;
    let mut push_mode = |sp: Span<'static>| -> (u16, u16) {
        let w = sp.width() as u16;
        let range = (cur_x, w);
        cur_x = cur_x.saturating_add(w);
        mode_spans.push(sp);
        range
    };

    push_mode(Span::styled(
        "Mode [m]: ",
        Style::default().fg(palette::MUTED),
    ));
    let r_core = push_mode(if app.bench.mode == TuiTestMode::CoreCycler {
        badge_span(core_lbl, palette::TEAL)
    } else {
        Span::styled(core_lbl, Style::default().fg(palette::DIM))
    });
    push_mode(Span::raw(" "));
    let r_mem = push_mode(if app.bench.mode == TuiTestMode::MemoryStress {
        badge_span(mem_lbl, palette::CYAN)
    } else {
        Span::styled(mem_lbl, Style::default().fg(palette::DIM))
    });
    push_mode(Span::raw(" "));
    let r_sweep = push_mode(if app.bench.mode == TuiTestMode::UndervoltSweep {
        badge_span(sweep_lbl, palette::ORANGE)
    } else {
        Span::styled(sweep_lbl, Style::default().fg(palette::DIM))
    });
    let mode_line = Line::from(mode_spans);

    let config_line = match app.bench.mode {
        TuiTestMode::CoreCycler => Line::from(vec![
            Span::styled("Workload [c]: ", Style::default().fg(palette::MUTED)),
            Span::styled(
                format!("{}", app.bench.workload),
                Style::default()
                    .fg(palette::FG)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("  Per-Core [d]: ", Style::default().fg(palette::MUTED)),
            Span::styled(
                format!("{}s", app.bench.core_duration_secs),
                Style::default().fg(palette::CYAN),
            ),
            Span::styled("  Passes [n]: ", Style::default().fg(palette::MUTED)),
            Span::styled(
                format!("{}", app.bench.passes),
                Style::default().fg(palette::CYAN),
            ),
            Span::styled("  Stop-err [v]: ", Style::default().fg(palette::MUTED)),
            Span::styled(
                if app.bench.stop_on_error { "ON" } else { "OFF" },
                Style::default().fg(if app.bench.stop_on_error {
                    palette::GREEN
                } else {
                    palette::YELLOW
                }),
            ),
        ]),
        TuiTestMode::MemoryStress => {
            let thr_label = app
                .bench
                .memtest_threads
                .map(|n| format!("{n}"))
                .unwrap_or_else(|| format!("All ({})", hw.topology.logical_cpus));
            let mem_label =
                zensmu_core::bench::format_memory_percent_label(app.bench.memory_percent);
            if compact_mode {
                Line::from(vec![
                    Span::styled("Thr [c]: ", Style::default().fg(palette::MUTED)),
                    Span::styled(
                        thr_label,
                        Style::default()
                            .fg(palette::FG)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled("  Dur [d]: ", Style::default().fg(palette::MUTED)),
                    Span::styled(
                        format!("{}s", app.bench.memtest_duration_secs),
                        Style::default().fg(palette::CYAN),
                    ),
                    Span::styled("  RAM[M]: ", Style::default().fg(palette::MUTED)),
                    Span::styled(mem_label, Style::default().fg(palette::TEAL)),
                ])
            } else {
                Line::from(vec![
                    Span::styled("Threads [c]: ", Style::default().fg(palette::MUTED)),
                    Span::styled(
                        thr_label,
                        Style::default()
                            .fg(palette::FG)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled("  Duration [d]: ", Style::default().fg(palette::MUTED)),
                    Span::styled(
                        format!("{}s", app.bench.memtest_duration_secs),
                        Style::default().fg(palette::CYAN),
                    ),
                    Span::styled("  RAM [M]: ", Style::default().fg(palette::MUTED)),
                    Span::styled(mem_label, Style::default().fg(palette::TEAL)),
                    Span::styled("  Target: ", Style::default().fg(palette::MUTED)),
                    Span::styled(
                        "L3-bypass DRAM · UMC · FCLK · MCE/EDAC",
                        Style::default().fg(palette::TEAL),
                    ),
                ])
            }
        }
        TuiTestMode::UndervoltSweep => {
            let (preset_name, steps) = app.bench.sweep_preset(hw);
            let step_list = steps
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
                .join(",");
            Line::from(vec![
                Span::styled("Steps [v]: ", Style::default().fg(palette::MUTED)),
                Span::styled(
                    format!("{preset_name} ({step_list})"),
                    Style::default()
                        .fg(palette::FG)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled("  Work [c]: ", Style::default().fg(palette::MUTED)),
                Span::styled(
                    format!("{}", app.bench.workload),
                    Style::default().fg(palette::CYAN),
                ),
                Span::styled("  Dur [d]: ", Style::default().fg(palette::MUTED)),
                Span::styled(
                    format!("{}s", app.bench.sweep_duration_secs),
                    Style::default().fg(palette::CYAN),
                ),
                Span::styled("  Cool [n]: ", Style::default().fg(palette::MUTED)),
                Span::styled(
                    format!("{}s", app.bench.sweep_cooldown_secs),
                    Style::default().fg(palette::CYAN),
                ),
                Span::styled("  Post[k]: ", Style::default().fg(palette::MUTED)),
                Span::styled(
                    if app.bench.keep_last_passed {
                        "Keep best"
                    } else {
                        "Restore"
                    },
                    Style::default().fg(if app.bench.keep_last_passed {
                        palette::ORANGE
                    } else {
                        palette::GREEN
                    }),
                ),
                Span::styled("  Scope[P]: ", Style::default().fg(palette::MUTED)),
                Span::styled(
                    if app.bench.sweep_per_core {
                        "Per-Core"
                    } else {
                        "All-Core"
                    },
                    Style::default().fg(if app.bench.sweep_per_core {
                        palette::TEAL
                    } else {
                        palette::FG
                    }),
                ),
                Span::styled("  Refine[f]: ", Style::default().fg(palette::MUTED)),
                Span::styled(
                    if app.bench.sweep_refine {
                        "Step-1"
                    } else {
                        "Off"
                    },
                    Style::default().fg(if app.bench.sweep_refine {
                        palette::CYAN
                    } else {
                        palette::DIM
                    }),
                ),
                Span::styled("  Soak[o]: ", Style::default().fg(palette::MUTED)),
                Span::styled(
                    if app.bench.sweep_soak { "Burst" } else { "Off" },
                    Style::default().fg(if app.bench.sweep_soak {
                        palette::YELLOW
                    } else {
                        palette::DIM
                    }),
                ),
                Span::styled("  RAM[M]: ", Style::default().fg(palette::MUTED)),
                Span::styled(
                    zensmu_core::bench::format_memory_percent_label(app.bench.memory_percent),
                    Style::default().fg(if app.bench.memory_percent.is_some() {
                        palette::TEAL
                    } else {
                        palette::DIM
                    }),
                ),
            ])
        }
    };

    let hint_line = if let Some(ref err) = app.bench.error {
        Line::from(Span::styled(
            format!("Error: {err}"),
            Style::default().fg(palette::RED),
        ))
    } else if app.bench.running {
        Line::from(Span::styled(
            "Running in background — live PM telemetry stays active. Press 's' or Esc to stop.",
            Style::default().fg(palette::TEAL),
        ))
    } else if app.bench.mode == TuiTestMode::UndervoltSweep && !app.can_write() {
        Line::from(Span::styled(
            "Press 'S' to elevate with sudo for Undervolt Sweep (Core-Cycler & Memory Stress work unprivileged).",
            Style::default().fg(palette::YELLOW),
        ))
    } else if compact_mode {
        Line::from(Span::styled(
            "Ent/'g': Run · m/[]: Mode · c: Param · d: Dur",
            Style::default().fg(palette::DIM),
        ))
    } else {
        Line::from(Span::styled(
            "Enter / 'g' to run · 'm' / [] switches mode · 'e' exports sweep Markdown",
            Style::default().fg(palette::DIM),
        ))
    };

    let mut lines = vec![mode_line, config_line];
    if app.bench.mode == TuiTestMode::CoreCycler {
        let total = hw.topology.physical_cores.max(1) as u32;
        let cursor = app.bench.core_cursor.min(total - 1);
        let mut core_spans = vec![Span::styled(
            "Cores [↑/↓ o:toggle a:all N:none]: ",
            Style::default().fg(palette::MUTED),
        )];
        for core in 0..total {
            let enabled = !app.bench.excluded_cores.contains(&core);
            let focused = core == cursor;
            let label = if enabled {
                format!("[✓{core}]")
            } else {
                format!("[ {core}]")
            };
            let style = if focused {
                Style::default()
                    .fg(if enabled {
                        palette::CYAN
                    } else {
                        palette::YELLOW
                    })
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            } else if enabled {
                Style::default().fg(palette::GREEN)
            } else {
                Style::default().fg(palette::DIM)
            };
            core_spans.push(Span::styled(label, style));
            if core + 1 < total {
                core_spans.push(Span::raw(" "));
            }
        }
        lines.push(Line::from(core_spans));
    }
    lines.push(hint_line);

    (lines, [r_core, r_mem, r_sweep])
}

fn draw_controls_panel(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    lines: Vec<Line<'static>>,
    mode_ranges: [(u16, u16); 3],
) {
    let (status_label, status_bg) = if app.bench.running {
        (" RUNNING ", palette::CYAN)
    } else {
        match app.bench.mode {
            TuiTestMode::CoreCycler => match app.bench.core_report.as_ref() {
                Some(r) if r.cancelled => (" CANCELLED ", palette::YELLOW),
                Some(r) if r.passed => (" PASSED ", palette::GREEN),
                Some(_) => (" FAILED ", palette::RED),
                None => (" UNPRIVILEGED ", palette::GREEN),
            },
            TuiTestMode::MemoryStress => match app.bench.memtest_report.as_ref() {
                Some(r) if r.cancelled => (" CANCELLED ", palette::YELLOW),
                Some(r) if r.passed => (" PASSED ", palette::GREEN),
                Some(_) => (" FAILED ", palette::RED),
                None => (" UNPRIVILEGED ", palette::GREEN),
            },
            TuiTestMode::UndervoltSweep => match app.bench.sweep_report.as_ref() {
                Some(r) if r.cancelled => (" CANCELLED ", palette::YELLOW),
                Some(r) if r.passed => (" PASSED ", palette::GREEN),
                Some(_) => (" STOPPED ON ISSUE ", palette::RED),
                None if app.can_write() => (" FAIL-FAST ", palette::TEAL),
                None => (" SUDO REQUIRED ", palette::YELLOW),
            },
        }
    };

    let heading = if area.width < 64 {
        " Test & Sweep "
    } else {
        " Stability Testing & Undervolt Sweep "
    };
    let title = Line::from(vec![
        Span::styled(
            heading,
            Style::default()
                .fg(palette::CYAN)
                .add_modifier(Modifier::BOLD),
        ),
        badge_span(status_label, status_bg),
    ]);
    let block = styled_block(title, palette::CYAN).padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height >= 1 && inner.width > 10 {
        let mk_rect = |(rx, rw): (u16, u16)| {
            let max_end = inner.x.saturating_add(inner.width);
            let x = inner.x.saturating_add(rx).min(max_end);
            Rect {
                x,
                y: inner.y,
                width: rw.min(max_end.saturating_sub(x)),
                height: 1,
            }
        };
        let mut hb = app.hitboxes.borrow_mut();
        hb.test_mode_core = mk_rect(mode_ranges[0]);
        hb.test_mode_memory = mk_rect(mode_ranges[1]);
        hb.test_mode_sweep = mk_rect(mode_ranges[2]);
    }

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
}

fn draw_progress_bar(frame: &mut Frame, area: Rect, app: &App) {
    let (label, ratio) = match app.bench.mode {
        TuiTestMode::CoreCycler => {
            if let Some(ref p) = app.bench.core_progress {
                let total = (p.total_cores.max(1) as f64) * (p.total_passes.max(1) as f64);
                let done =
                    ((p.pass.saturating_sub(1) as usize) * p.total_cores + p.core_pos) as f64;
                let cur = if p.target_secs > 0 {
                    (p.elapsed_secs / (p.target_secs as f64)).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let frac = ((done + cur) / total).clamp(0.0, 1.0);
                let freq = p
                    .latest_freq_mhz
                    .map(|m| format!(" · {m:.0} MHz"))
                    .unwrap_or_default();
                let temp = p
                    .latest_temp_c
                    .map(|c| format!(" · {c:.1}°C"))
                    .unwrap_or_default();
                (
                    format!(
                        "Pass {}/{} · C{} ({}/{}) · {:.1}s/{}s{freq}{temp}",
                        p.pass,
                        p.total_passes,
                        p.core_index,
                        p.core_pos + 1,
                        p.total_cores,
                        p.elapsed_secs,
                        p.target_secs
                    ),
                    frac,
                )
            } else {
                ("Initializing Core-Cycler worker…".into(), 0.0)
            }
        }
        TuiTestMode::MemoryStress => {
            if let Some(ref p) = app.bench.memtest_progress {
                let frac = (p.elapsed_secs / (p.target_secs.max(1) as f64)).clamp(0.0, 1.0);
                let temp = p
                    .latest_temp_c
                    .map(|c| format!(" · {c:.1}°C"))
                    .unwrap_or_default();
                let pwr = p
                    .latest_power_w
                    .map(|w| format!(" · {w:.1}W"))
                    .unwrap_or_default();
                (
                    format!(
                        "DRAM Test · {} thr ({} MiB) · {:.2} GiB verified · {:.1}s/{}s{temp}{pwr}",
                        p.threads,
                        p.total_buffer_mb,
                        p.bytes_verified_gb,
                        p.elapsed_secs,
                        p.target_secs
                    ),
                    frac,
                )
            } else {
                ("Allocating DRAM test buffers…".into(), 0.0)
            }
        }
        TuiTestMode::UndervoltSweep => {
            if let Some(ref p) = app.bench.sweep_progress {
                let total = p.total_steps.max(1) as f64;
                let done = p.step_index.saturating_sub(1) as f64;
                let cur = p
                    .target_secs
                    .filter(|&t| t > 0)
                    .map(|t| (p.elapsed_secs / t as f64).clamp(0.0, 1.0))
                    .unwrap_or(0.0);
                let frac = ((done + cur) / total).clamp(0.0, 1.0);
                let freq = p
                    .latest_all_core_mhz
                    .map(|m| format!(" · {m:.0} MHz"))
                    .unwrap_or_default();
                let temp = p
                    .latest_temp_c
                    .map(|c| format!(" · {c:.1}°C"))
                    .unwrap_or_default();
                let pwr = p
                    .latest_power_w
                    .map(|w| format!(" · {w:.1} W"))
                    .unwrap_or_default();
                let label = if let Some(stable) = p.stable_secs {
                    let stable_fmt = zensmu_core::bench::sweep::format_duration_mm_ss(stable);
                    let curve = zensmu_core::bench::sweep::format_per_core_curve(&p.per_core_curve);
                    format!(
                        "Soak Burst #{} · stable {stable_fmt} · [{curve}]{freq}{temp}{pwr}",
                        p.step_index
                    )
                } else {
                    format!(
                        "Step {}/{} · CO {:+} · {} · {:.1}s{freq}{temp}{pwr}",
                        p.step_index,
                        p.total_steps,
                        p.co_margin,
                        p.phase.as_str(),
                        p.elapsed_secs
                    )
                };
                (label, frac)
            } else {
                ("Initializing fail-fast Undervolt Sweep…".into(), 0.0)
            }
        }
    };

    let gauge = Gauge::default()
        .block(styled_block(" Live Progress ", palette::TEAL))
        .gauge_style(
            Style::default()
                .fg(palette::CYAN)
                .add_modifier(Modifier::BOLD),
        )
        .ratio(ratio)
        .label(label);
    frame.render_widget(gauge, area);
}

fn draw_core_cycler_results(frame: &mut Frame, area: Rect, app: &App) {
    let block =
        styled_block(" Core-Cycler Results ", palette::BORDER).padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(ref report) = app.bench.core_report else {
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(Span::styled(
                    "No Core-Cycler results yet.",
                    Style::default().fg(palette::MUTED),
                )),
                Line::from(Span::styled(
                    "Press Enter or 'g' to cycle deterministic self-checking stress threads core-by-core without root.",
                    Style::default().fg(palette::DIM),
                )),
            ])
            .wrap(Wrap { trim: false }),
            inner,
        );
        return;
    };

    let rows: Vec<Row<'_>> = report
        .results
        .iter()
        .map(|r| {
            let (status, color) = match r.status {
                CoreBenchStatus::Passed => ("PASS", palette::GREEN),
                CoreBenchStatus::FailedMce => ("FAIL (MCE)", palette::RED),
                CoreBenchStatus::FailedCompute => ("FAIL (COMPUTE)", palette::RED),
                CoreBenchStatus::Cancelled => ("CANCELLED", palette::YELLOW),
            };
            let freq = r
                .peak_freq_mhz
                .map(|m| format!("{m:.0} MHz"))
                .unwrap_or_else(|| "—".into());
            let temp = r
                .peak_temp_c
                .map(|c| format!("{c:.1}°C"))
                .unwrap_or_else(|| "—".into());
            let mce = format!(
                "CE+{} UE+{}",
                r.mce_delta_corrected, r.mce_delta_uncorrected
            );
            let detail = r
                .error
                .clone()
                .unwrap_or_else(|| format!("{:.1}s · {} iter", r.duration_secs, r.iterations));
            Row::new(vec![
                Cell::from(format!("P{} C{}", r.pass, r.core_index))
                    .style(Style::default().fg(palette::FG)),
                Cell::from(status).style(Style::default().fg(color).add_modifier(Modifier::BOLD)),
                Cell::from(freq).style(Style::default().fg(palette::CYAN)),
                Cell::from(temp).style(Style::default().fg(palette::YELLOW)),
                Cell::from(mce).style(Style::default().fg(
                    if r.mce_delta_corrected > 0 || r.mce_delta_uncorrected > 0 {
                        palette::RED
                    } else {
                        palette::MUTED
                    },
                )),
                Cell::from(detail).style(Style::default().fg(palette::DIM)),
            ])
        })
        .collect();

    let compact_cc = inner.width < 74;
    let header = if compact_cc {
        Row::new(vec!["Core", "Status", "Clock", "Temp", "MCE", "Detail"])
    } else {
        Row::new(vec![
            "Core",
            "Status",
            "Peak Clock",
            "Peak Temp",
            "MCE Delta",
            "Detail",
        ])
    }
    .style(
        Style::default()
            .fg(palette::MUTED)
            .add_modifier(Modifier::BOLD),
    );
    let widths = if compact_cc {
        [
            Constraint::Length(6),
            Constraint::Length(10),
            Constraint::Length(9),
            Constraint::Length(7),
            Constraint::Length(9),
            Constraint::Min(10),
        ]
    } else {
        [
            Constraint::Length(8),
            Constraint::Length(14),
            Constraint::Length(11),
            Constraint::Length(10),
            Constraint::Length(12),
            Constraint::Min(14),
        ]
    };
    let table = Table::new(rows, widths).header(header).column_spacing(1);
    frame.render_widget(table, inner);
}

fn draw_memory_test_results(frame: &mut Frame, area: Rect, app: &App) {
    let block =
        styled_block(" Memory Stress Results ", palette::BORDER).padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(ref report) = app.bench.memtest_report else {
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(Span::styled(
                    "No Memory Stress results yet.",
                    Style::default().fg(palette::MUTED),
                )),
                Line::from(Span::styled(
                    "Press Enter or 'g' to run multi-threaded L3-bypassing DRAM / UMC / FCLK verification (no root needed).",
                    Style::default().fg(palette::DIM),
                )),
            ])
            .wrap(Wrap { trim: false }),
            inner,
        );
        return;
    };

    let (status_label, status_color) = match report.status {
        CoreBenchStatus::Passed => ("PASS", palette::GREEN),
        CoreBenchStatus::FailedMce => ("FAIL (MCE)", palette::RED),
        CoreBenchStatus::FailedCompute => ("FAIL (COMPUTE)", palette::RED),
        CoreBenchStatus::Cancelled => ("CANCELLED", palette::YELLOW),
    };
    let peak_temp = report
        .peak_temp_c
        .map(|c| format!("{c:.1}°C"))
        .unwrap_or_else(|| "—".into());
    let peak_power = report
        .peak_power_w
        .map(|w| format!("{w:.1} W"))
        .unwrap_or_else(|| "—".into());
    let has_mce = report.mce_delta_corrected > 0
        || report.mce_delta_uncorrected > 0
        || !report.new_mce_lines.is_empty();

    let mut lines = if inner.width < 66 {
        vec![
            Line::from(vec![
                Span::styled(
                    status_label,
                    Style::default()
                        .fg(status_color)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(" · {:.2}s · ", report.duration_secs),
                    Style::default().fg(palette::FG),
                ),
                Span::styled(
                    format!("{} thr ({} MiB)", report.threads, report.total_buffer_mb),
                    Style::default().fg(palette::CYAN),
                ),
            ]),
            Line::from(vec![
                Span::styled(
                    format!(
                        "{:.2} GiB · {} iter · ",
                        report.bytes_verified_gb, report.iterations
                    ),
                    Style::default().fg(palette::TEAL),
                ),
                Span::styled(
                    format!("{:.2} GB/s", report.throughput_gb_s),
                    Style::default()
                        .fg(palette::CYAN)
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::from(vec![
                Span::styled(
                    format!("Peak {peak_temp}/{peak_power} · "),
                    Style::default().fg(palette::YELLOW),
                ),
                Span::styled(
                    format!(
                        "CE+{} UE+{}",
                        report.mce_delta_corrected, report.mce_delta_uncorrected
                    ),
                    Style::default().fg(if has_mce {
                        palette::RED
                    } else {
                        palette::MUTED
                    }),
                ),
            ]),
        ]
    } else {
        vec![
            Line::from(vec![
                Span::styled("Status: ", Style::default().fg(palette::MUTED)),
                Span::styled(
                    status_label,
                    Style::default()
                        .fg(status_color)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled("   Duration: ", Style::default().fg(palette::MUTED)),
                Span::styled(
                    format!("{:.2}s", report.duration_secs),
                    Style::default().fg(palette::FG),
                ),
                Span::styled("   Workers: ", Style::default().fg(palette::MUTED)),
                Span::styled(
                    format!(
                        "{} thr ({} MiB DRAM)",
                        report.threads, report.total_buffer_mb
                    ),
                    Style::default().fg(palette::CYAN),
                ),
            ]),
            Line::from(vec![
                Span::styled("Verified: ", Style::default().fg(palette::MUTED)),
                Span::styled(
                    format!(
                        "{:.2} GiB ({} batches)",
                        report.bytes_verified_gb, report.iterations
                    ),
                    Style::default().fg(palette::TEAL),
                ),
                Span::styled("   Throughput: ", Style::default().fg(palette::MUTED)),
                Span::styled(
                    format!("{:.2} GB/s", report.throughput_gb_s),
                    Style::default()
                        .fg(palette::CYAN)
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::from(vec![
                Span::styled("Peak Temp / PPT: ", Style::default().fg(palette::MUTED)),
                Span::styled(
                    format!("{peak_temp} / {peak_power}"),
                    Style::default().fg(palette::YELLOW),
                ),
                Span::styled("   MCE Delta: ", Style::default().fg(palette::MUTED)),
                Span::styled(
                    format!(
                        "CE+{} UE+{}",
                        report.mce_delta_corrected, report.mce_delta_uncorrected
                    ),
                    Style::default().fg(if has_mce {
                        palette::RED
                    } else {
                        palette::MUTED
                    }),
                ),
            ]),
        ]
    };

    if let Some(ref err) = report.error {
        lines.push(Line::from(Span::styled(
            format!("Error: {err}"),
            Style::default()
                .fg(palette::RED)
                .add_modifier(Modifier::BOLD),
        )));
    }
    let decoded = zensmu_core::bench::decode_mce_lines(&report.new_mce_lines);
    for d in decoded.iter().take(3) {
        lines.push(Line::from(Span::styled(
            format!("Decoded MCE: {}", d.summary_line()),
            Style::default()
                .fg(palette::YELLOW)
                .add_modifier(Modifier::BOLD),
        )));
    }
    for mce_line in report.new_mce_lines.iter().take(3) {
        lines.push(Line::from(Span::styled(
            mce_line.clone(),
            Style::default().fg(palette::RED),
        )));
    }

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn draw_sweep_results(frame: &mut Frame, area: Rect, app: &App) {
    let block =
        styled_block(" Undervolt Sweep Results ", palette::BORDER).padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(ref report) = app.bench.sweep_report else {
        if !app.bench.sweep_events.is_empty() {
            let mut lines = vec![Line::from(Span::styled(
                "Soak Event Log (errors & stability timer resets):",
                Style::default()
                    .fg(palette::YELLOW)
                    .add_modifier(Modifier::BOLD),
            ))];
            for ev in &app.bench.sweep_events {
                lines.push(Line::from(Span::styled(
                    ev.clone(),
                    Style::default().fg(palette::RED),
                )));
            }
            frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
            return;
        }
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(Span::styled(
                    "No Undervolt Sweep results yet.",
                    Style::default().fg(palette::MUTED),
                )),
                Line::from(Span::styled(
                    "Press Enter or 'g' to preview dry-run SMU steps and run an automated fail-fast all-core CO sweep.",
                    Style::default().fg(palette::DIM),
                )),
            ])
            .wrap(Wrap { trim: false }),
            inner,
        );
        return;
    };

    let has_per_core_curve = report.per_core && !report.recommended_per_core.is_empty();
    let perf_line = zensmu_core::bench::sweep::format_perf_summary(report);
    let summary_rows = 2u16 + u16::from(has_per_core_curve) + u16::from(perf_line.is_some());
    let split = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(3), Constraint::Length(summary_rows)])
        .split(inner);

    let compact_cols = inner.width < 84;
    let rows: Vec<Row<'_>> = report
        .results
        .iter()
        .map(|r| {
            let color = match r.status {
                SweepStepStatus::Passed => palette::GREEN,
                SweepStepStatus::Cancelled => palette::YELLOW,
                _ => palette::RED,
            };
            let mhz_cell = if compact_cols {
                r.avg_all_core_mhz
                    .map(|m| format!("{m:.0}"))
                    .unwrap_or_else(|| "—".into())
            } else {
                format_pair(r.avg_all_core_mhz, r.peak_all_core_mhz, 0, "MHz")
            };
            let temp_cell = if compact_cols {
                r.peak_temp_c
                    .map(|t| format!("{t:.1}°"))
                    .unwrap_or_else(|| "—".into())
            } else {
                format_pair(r.avg_temp_c, r.peak_temp_c, 1, "°C")
            };
            let pwr_cell = if compact_cols {
                r.peak_power_w
                    .map(|w| format!("{w:.0}W"))
                    .unwrap_or_else(|| "—".into())
            } else {
                format_pair(r.avg_power_w, r.peak_power_w, 1, "W")
            };
            let mce_cell = if compact_cols {
                format!("{}/{}", r.mce_delta_corrected, r.mce_delta_uncorrected)
            } else {
                format!(
                    "CE+{} UE+{}",
                    r.mce_delta_corrected, r.mce_delta_uncorrected
                )
            };
            Row::new(vec![
                Cell::from(format!("{:+}", r.co_margin)).style(
                    Style::default()
                        .fg(palette::FG)
                        .add_modifier(Modifier::BOLD),
                ),
                Cell::from(r.status.table_label(r.exit_code))
                    .style(Style::default().fg(color).add_modifier(Modifier::BOLD)),
                Cell::from(mhz_cell).style(Style::default().fg(palette::CYAN)),
                Cell::from(temp_cell).style(Style::default().fg(palette::YELLOW)),
                Cell::from(pwr_cell).style(Style::default().fg(palette::TEAL)),
                Cell::from(mce_cell).style(Style::default().fg(
                    if r.mce_delta_corrected > 0 || r.mce_delta_uncorrected > 0 {
                        palette::RED
                    } else {
                        palette::MUTED
                    },
                )),
            ])
        })
        .collect();

    let header = if compact_cols {
        Row::new(vec!["CO", "Status", "MHz", "Peak°C", "PeakW", "CE/UE"])
    } else {
        Row::new(vec![
            "CO",
            "Status",
            "Avg/Peak MHz",
            "Avg/Peak °C",
            "Avg/Peak W",
            "MCE Delta",
        ])
    }
    .style(
        Style::default()
            .fg(palette::MUTED)
            .add_modifier(Modifier::BOLD),
    );
    let widths = if compact_cols {
        [
            Constraint::Length(5),
            Constraint::Length(12),
            Constraint::Length(6),
            Constraint::Length(7),
            Constraint::Length(6),
            Constraint::Min(6),
        ]
    } else {
        [
            Constraint::Length(6),
            Constraint::Length(14),
            Constraint::Length(17),
            Constraint::Length(15),
            Constraint::Length(15),
            Constraint::Min(11),
        ]
    };
    let table = Table::new(rows, widths).header(header).column_spacing(1);
    frame.render_widget(table, split[0]);

    let deepest = report
        .last_passed_co
        .map(|c| format!("{c:+}"))
        .unwrap_or_else(|| "none".into());
    let restored = report
        .restored_state
        .as_deref()
        .unwrap_or("pre-sweep state unchanged");
    let mut summary = vec![
        Line::from(vec![
            Span::styled("Deepest PASS: ", Style::default().fg(palette::MUTED)),
            Span::styled(
                deepest,
                Style::default()
                    .fg(palette::GREEN)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    "  ·  {:.1}s total  ·  {}",
                    report.total_duration_secs,
                    if inner.width < 66 {
                        "[e] MD"
                    } else {
                        "[e] Export Markdown"
                    }
                ),
                Style::default().fg(palette::DIM),
            ),
        ]),
        Line::from(Span::styled(
            format!("Post-sweep: {restored}"),
            Style::default().fg(palette::MUTED),
        )),
    ];
    if has_per_core_curve {
        let curve = zensmu_core::bench::sweep::format_per_core_curve(&report.recommended_per_core);
        let stable_tag = report
            .soak_stable_secs
            .map(|s| {
                format!(
                    "  (stable {})",
                    zensmu_core::bench::sweep::format_duration_mm_ss(s)
                )
            })
            .unwrap_or_default();
        summary.push(Line::from(vec![
            Span::styled("Per-Core CO: ", Style::default().fg(palette::MUTED)),
            Span::styled(
                format!("{curve}{stable_tag}"),
                Style::default()
                    .fg(palette::TEAL)
                    .add_modifier(Modifier::BOLD),
            ),
        ]));
    }
    if let Some(perf) = perf_line {
        let stretched = report.perf_delta_pct.is_some_and(|d| d < -2.0);
        summary.push(Line::from(vec![
            Span::styled("Perf: ", Style::default().fg(palette::MUTED)),
            Span::styled(
                perf,
                Style::default().fg(if stretched {
                    palette::YELLOW
                } else {
                    palette::GREEN
                }),
            ),
        ]));
    }
    frame.render_widget(Paragraph::new(summary), split[1]);
}

fn format_pair(avg: Option<f32>, peak: Option<f32>, decimals: usize, unit: &str) -> String {
    zensmu_core::fmt::format_opt_pair(avg, peak, decimals, "/", unit, "—")
}
