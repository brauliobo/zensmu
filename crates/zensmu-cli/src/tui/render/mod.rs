//! Top-level TUI rendering, header/footer bars, and shared widget helpers.

mod bench;
mod memory;
mod modal;
mod overview;
mod system;
mod tune;

pub(super) use tune::format_margin_bounds;
#[cfg(test)]
pub(super) use tune::param_bounds_summary;

use super::app::App;
use super::format::{badge_span, compact_cpu_title, format_opt_f32, styled_block};
use super::history::HistoryBuffer;
use super::palette;
use super::types::{ClickAction, FlashKind, ViewTab};
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Padding, Paragraph, Sparkline};
use ratatui::Frame;
use zensmu_core::hw::identity::HardwareContext;

// ---------------------------------------------------------------------------
// Top-level UI rendering
// ---------------------------------------------------------------------------

pub(super) fn draw_ui(frame: &mut Frame, app: &App, hw: &HardwareContext) {
    *app.hitboxes.borrow_mut() = Default::default();
    let root = frame.area();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(8),
            Constraint::Length(1),
        ])
        .split(root);

    draw_header(frame, chunks[0], app, hw);

    match app.active_tab {
        ViewTab::Monitor => overview::draw_overview_tab(frame, chunks[1], app, hw),
        ViewTab::Cpu => tune::draw_tune_tab(frame, chunks[1], app, hw),
        ViewTab::Memory => memory::draw_memory_tab(frame, chunks[1], app),
        ViewTab::Test => bench::draw_test_sweep_tab(frame, chunks[1], app, hw),
        ViewTab::System => system::draw_system_tab(frame, chunks[1], app, hw),
    }

    draw_footer(frame, chunks[2], app);

    if let Some(ref modal) = app.disclaimer_modal {
        modal::draw_disclaimer_modal(frame, root, app, modal);
    } else if let Some(ref modal) = app.confirm_modal {
        modal::draw_confirm_modal(frame, root, app, modal);
    } else if app.show_help {
        modal::draw_help_popup(frame, root, app.help_scroll);
    }
}

pub(super) fn draw_header(frame: &mut Frame, area: Rect, app: &App, hw: &HardwareContext) {
    let header_block = Block::default()
        .borders(Borders::BOTTOM)
        .border_style(Style::default().fg(palette::BORDER))
        .style(Style::default().bg(palette::BAR_BG));
    let inner = header_block.inner(area);
    frame.render_widget(header_block, area);

    if inner.height < 2 {
        return;
    }

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1)])
        .split(inner);

    draw_header_top_row(frame, rows[0], app, hw);
    draw_header_tabs_row(frame, rows[1], app);
}

pub(super) fn draw_header_top_row(frame: &mut Frame, area: Rect, app: &App, hw: &HardwareContext) {
    let narrow = area.width < 92;
    let mut right_spans = vec![
        Span::styled("SMU ", Style::default().fg(palette::MUTED)),
        Span::styled(
            hw.driver.smu_version.as_str(),
            Style::default().fg(palette::TEAL),
        ),
    ];
    if !narrow {
        right_spans.push(Span::styled(" · drv ", Style::default().fg(palette::MUTED)));
        right_spans.push(Span::styled(
            hw.driver.drv_version.as_str(),
            Style::default().fg(palette::FG),
        ));
    }
    right_spans.extend([
        Span::styled(" · ", Style::default().fg(palette::DIM)),
        Span::styled(
            format!("{}ms", app.interval_ms),
            Style::default().fg(palette::CYAN),
        ),
        Span::raw(" "),
    ]);

    if let Some(ref rec) = app.recorder {
        let elapsed_secs = app
            .record_started
            .map(|t| t.elapsed().as_secs())
            .unwrap_or(0);
        let mins = elapsed_secs / 60;
        let secs = elapsed_secs % 60;
        let samples = rec.stats().samples_written;
        right_spans.push(badge_span(
            format!(" ● REC {mins:02}:{secs:02} ({samples}) "),
            palette::RED,
        ));
        right_spans.push(Span::raw(" "));
    }

    if app.allow_extreme {
        right_spans.push(badge_span(" EXTREME ", palette::ORANGE));
        right_spans.push(Span::raw(" "));
    }

    if app.paused {
        right_spans.push(badge_span(" PAUSED ", palette::YELLOW));
        right_spans.push(Span::raw(" "));
    }

    let (priv_label, priv_bg) = if app.is_root {
        (" ROOT ", palette::GREEN)
    } else if app.has_any_mailbox_data() && app.mailbox_note.is_none() {
        (" SMU:OK ", palette::TEAL)
    } else {
        (" UNPRIV ", palette::YELLOW)
    };
    right_spans.push(badge_span(priv_label, priv_bg));

    let needed_right_w: u16 = right_spans
        .iter()
        .map(|s| s.width() as u16)
        .fold(0u16, u16::saturating_add);
    let max_right_w = area.width.saturating_sub(24);
    let right_w = needed_right_w.min(max_right_w);
    let left_budget = area.width.saturating_sub(right_w).saturating_sub(14) as usize;
    let cpu_title = compact_cpu_title(hw, left_budget.max(10));
    let left_spans = vec![
        badge_span(" zensmu top ", palette::CYAN),
        Span::raw(" "),
        Span::styled(
            cpu_title,
            Style::default()
                .fg(palette::FG)
                .add_modifier(Modifier::BOLD),
        ),
    ];

    let row1_split = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(18), Constraint::Length(right_w)])
        .split(area);

    frame.render_widget(
        Paragraph::new(Line::from(left_spans)).style(Style::default().bg(palette::BAR_BG)),
        row1_split[0],
    );
    frame.render_widget(
        Paragraph::new(Line::from(right_spans))
            .alignment(Alignment::Right)
            .style(Style::default().bg(palette::BAR_BG)),
        row1_split[1],
    );
}

type TabsBuild = (Vec<Span<'static>>, u16, Vec<(u16, u16, Option<ViewTab>)>);

fn build_tabs_spans(app: &App, tier: u8) -> TabsBuild {
    let tab_span = |label: &'static str, active: bool| -> Span<'static> {
        let padded = if tier >= 3 {
            label.to_string()
        } else {
            format!(" {label} ")
        };
        if active {
            badge_span(padded, palette::TEAL)
        } else {
            Span::styled(padded, Style::default().fg(palette::MUTED))
        }
    };

    let (l1, l2, l3, l4, l5, lh, sep) = match tier {
        0 => (
            "[1:Monitor]",
            "[2:CPU]",
            "[3:Memory]",
            "[4:Test]",
            "[5:System]",
            "[?:Help]",
            " ",
        ),
        1 => (
            "[1:Mon]", "[2:CPU]", "[3:Mem]", "[4:Test]", "[5:Sys]", "[?:Help]", " ",
        ),
        2 => (
            "[1:Mon]", "[2:CPU]", "[3:Mem]", "[4:Test]", "[5:Sys]", "[?]", "",
        ),
        _ => ("1:Mon", "2:CPU", "3:Mem", "4:Tst", "5:Sys", "?", " "),
    };

    let mut spans = Vec::new();
    let mut tab_ranges = Vec::new();
    let mut cur_x = 0u16;

    let mut push = |sp: Span<'static>, hit: Option<Option<ViewTab>>| {
        let w = sp.width() as u16;
        if let Some(target) = hit {
            tab_ranges.push((cur_x, w, target));
        }
        cur_x = cur_x.saturating_add(w);
        spans.push(sp);
    };

    push(
        tab_span(l1, app.active_tab == ViewTab::Monitor),
        Some(Some(ViewTab::Monitor)),
    );
    push(Span::raw(sep), None);
    push(
        tab_span(l2, app.active_tab == ViewTab::Cpu),
        Some(Some(ViewTab::Cpu)),
    );
    if !app.staged.is_empty() {
        push(
            badge_span(format!(" *{} ", app.staged.len()), palette::ORANGE),
            None,
        );
    }

    push(Span::raw(sep), None);
    push(
        tab_span(l3, app.active_tab == ViewTab::Memory),
        Some(Some(ViewTab::Memory)),
    );
    let mem_n = app.mem_staged.len() + app.mem_smn_staged.len();
    if mem_n > 0 {
        push(badge_span(format!(" *{mem_n} "), palette::ORANGE), None);
    }

    push(Span::raw(sep), None);
    push(
        tab_span(l4, app.active_tab == ViewTab::Test),
        Some(Some(ViewTab::Test)),
    );
    if app.bench.running {
        push(badge_span(" RUN ", palette::CYAN), None);
    }

    push(Span::raw(sep), None);
    push(
        tab_span(l5, app.active_tab == ViewTab::System),
        Some(Some(ViewTab::System)),
    );
    let warn_n = app.acpi_report.warning_count();
    if warn_n > 0 && !app.persist_status.enforce_service_active {
        push(badge_span(format!(" !{warn_n} "), palette::YELLOW), None);
    }

    push(Span::raw(sep), None);
    push(tab_span(lh, app.show_help), Some(None));

    (spans, cur_x, tab_ranges)
}

pub(super) fn draw_header_tabs_row(frame: &mut Frame, area: Rect, app: &App) {
    // Pick the richest tab label tier that fits cleanly alongside the optional right status note.
    let (row2_right_full, row2_right_short) = if let Some(ref err) = app.telemetry_error {
        (
            Line::from(Span::styled(
                format!("PM err: {err}"),
                Style::default().fg(palette::RED),
            )),
            Line::from(Span::styled("PM err", Style::default().fg(palette::RED))),
        )
    } else if app.mailbox_note.is_some() {
        (
            Line::from(Span::styled(
                "PM telemetry live · sudo for mailbox",
                Style::default().fg(palette::YELLOW),
            )),
            Line::from(Span::styled(
                "sudo:SMU",
                Style::default().fg(palette::YELLOW),
            )),
        )
    } else {
        (
            Line::from(vec![
                Span::styled("samples #", Style::default().fg(palette::MUTED)),
                Span::styled(
                    format!("{}", app.sample_count),
                    Style::default().fg(palette::CYAN),
                ),
            ]),
            Line::from(vec![
                Span::styled("#", Style::default().fg(palette::MUTED)),
                Span::styled(
                    format!("{}", app.sample_count),
                    Style::default().fg(palette::CYAN),
                ),
            ]),
        )
    };

    let full_rw = row2_right_full.width() as u16;
    let short_rw = row2_right_short.width() as u16;

    let mut chosen_tabs = None;
    let mut chosen_ranges = Vec::new();
    let mut chosen_right: Option<(Line<'_>, u16)> = None;

    for tier in 0u8..=3 {
        let (spans, tw, ranges) = build_tabs_spans(app, tier);
        if tw + 2 + full_rw <= area.width {
            chosen_tabs = Some(spans);
            chosen_ranges = ranges;
            chosen_right = Some((row2_right_full, full_rw));
            break;
        }
        if tw + 2 + short_rw <= area.width {
            chosen_tabs = Some(spans);
            chosen_ranges = ranges;
            chosen_right = Some((row2_right_short, short_rw));
            break;
        }
        if tw <= area.width || tier == 3 {
            chosen_tabs = Some(spans);
            chosen_ranges = ranges;
            chosen_right = None;
            break;
        }
    }

    let tabs_spans = chosen_tabs.unwrap_or_default();
    let row2_right_w = chosen_right.as_ref().map(|(_, w)| *w).unwrap_or(0);
    let row2_split = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Min(area.width.saturating_sub(row2_right_w)),
            Constraint::Length(row2_right_w),
        ])
        .split(area);

    {
        let mut hb = app.hitboxes.borrow_mut();
        hb.tabs = chosen_ranges
            .into_iter()
            .map(|(rx, rw, target)| {
                (
                    Rect {
                        x: row2_split[0].x.saturating_add(rx),
                        y: row2_split[0].y,
                        width: rw,
                        height: 1,
                    },
                    target,
                )
            })
            .collect();
    }

    frame.render_widget(
        Paragraph::new(Line::from(tabs_spans)).style(Style::default().bg(palette::BAR_BG)),
        row2_split[0],
    );
    if let Some((right_line, _)) = chosen_right {
        frame.render_widget(
            Paragraph::new(right_line)
                .alignment(Alignment::Right)
                .style(Style::default().bg(palette::BAR_BG)),
            row2_split[1],
        );
    }
}

pub(super) fn draw_footer(frame: &mut Frame, area: Rect, app: &App) {
    let compact_footer = area.width < 96;
    let mut left = vec![Span::raw(" ")];
    let mut left_cur_x = 1u16;
    let mut footer_clicks: Vec<(u16, u16, ClickAction)> = Vec::new();
    let mut push_cap = |action: Option<ClickAction>, k: &'static str, desc: &'static str| {
        let s1 = Span::styled(
            k,
            Style::default()
                .fg(palette::CYAN)
                .add_modifier(Modifier::BOLD),
        );
        let s2 = Span::styled(format!(":{desc} "), Style::default().fg(palette::MUTED));
        let w = (s1.width() + s2.width()) as u16;
        if let Some(act) = action {
            footer_clicks.push((left_cur_x, w, act));
        }
        left_cur_x = left_cur_x.saturating_add(w);
        left.push(s1);
        left.push(s2);
    };

    if app.confirm_modal.is_some() {
        if app.can_write() {
            push_cap(None, "y/Enter", "Confirm & Apply");
            push_cap(None, "n/Esc", "Cancel");
        } else {
            push_cap(None, "n/Esc", "Close Preview");
            push_cap(None, "sudo", "Relaunch to Apply");
        }
        push_cap(None, "↑↓", "Scroll");
    } else if app.active_tab == ViewTab::Cpu {
        if app.tune_cursor_active {
            push_cap(None, "↑↓←→", "Sel/Step");
            push_cap(None, "Esc", "Tab");
        } else {
            push_cap(None, "←→", "Tabs");
            push_cap(None, "↓", "Select");
        }
        push_cap(
            Some(ClickAction::ApplyOrPreview),
            "a/Ent",
            if app.can_write() { "Apply" } else { "Preview" },
        );
        push_cap(Some(ClickAction::UndoStaged), "u", "Undo");
        push_cap(None, "x", "Ext");
        push_cap(None, "[]", "Sec");
        push_cap(
            None,
            "P",
            if compact_footer {
                "Persist"
            } else {
                "Persist+Enable"
            },
        );
        push_cap(
            None,
            "E",
            if compact_footer {
                "Svc"
            } else {
                "Toggle Service"
            },
        );
        push_cap(Some(ClickAction::ToggleRecord), "w", "Rec");
    } else if app.active_tab == ViewTab::Memory {
        if app.mem_cursor_active {
            push_cap(None, "↑↓←→", "Edit");
            push_cap(None, "Esc", "Tabs");
        } else {
            push_cap(None, "←→", "Tabs");
            push_cap(None, "↓", "Edit");
        }
        push_cap(None, "[]", "Sec");
        push_cap(
            Some(ClickAction::ApplyOrPreview),
            "Ent",
            if app.can_write() { "Apply" } else { "Preview" },
        );
        push_cap(Some(ClickAction::ToggleMemView), "v", "View");
        push_cap(Some(ClickAction::UndoStaged), "u", "Undo");
        push_cap(Some(ClickAction::Refresh), "r", "Ref");
    } else if app.active_tab == ViewTab::Test {
        if app.bench.running {
            push_cap(None, "s/Esc", "Stop");
            push_cap(None, "Tab/1-5", "Views");
            push_cap(Some(ClickAction::ToggleRecord), "w", "Rec");
            push_cap(Some(ClickAction::Quit), "q", "Quit");
        } else {
            push_cap(None, "m/[]", "Mode");
            push_cap(None, "g/Ent", "Run");
            push_cap(
                None,
                "c",
                if app.bench.mode == super::bench::TuiTestMode::MemoryStress {
                    "Thr"
                } else {
                    "Work"
                },
            );
            push_cap(None, "d", "Dur");
            push_cap(None, "n", if compact_footer { "Pass" } else { "Pass/Cool" });
            push_cap(
                None,
                "v",
                if compact_footer {
                    "Preset"
                } else {
                    "Preset/StopErr"
                },
            );
            push_cap(None, "k", "Keep");
            push_cap(None, "e", if compact_footer { "MD" } else { "Export MD" });
        }
    } else if app.active_tab == ViewTab::System {
        push_cap(None, "P", "Persist+Svc");
        push_cap(None, "E", "Svc");
        push_cap(None, "F", "Enforce");
        push_cap(None, "s", "Save");
        push_cap(None, "R/B/Z/D", "Reset");
        push_cap(Some(ClickAction::ToggleRecord), "w/W", "Rec/Fmt");
        push_cap(None, "Tab/1-5", "Views");
        push_cap(Some(ClickAction::ToggleHelp), "?", "Help");
    } else {
        push_cap(Some(ClickAction::Quit), "q", "Quit");
        push_cap(None, "Tab/1-5", "Views");
        push_cap(Some(ClickAction::SwitchTab(ViewTab::Cpu)), "t", "CPU");
        push_cap(Some(ClickAction::SwitchTab(ViewTab::Memory)), "M", "Mem");
        push_cap(Some(ClickAction::TogglePause), "p", "Pause");
        push_cap(Some(ClickAction::ToggleRecord), "w", "Rec");
        push_cap(Some(ClickAction::Refresh), "r", "Refresh");
        push_cap(Some(ClickAction::ToggleHelp), "?", "Help");
    }

    let right_text = if let Some((flash, kind)) = app.active_flash() {
        let color = match kind {
            FlashKind::Info => palette::TEAL,
            FlashKind::Success => palette::GREEN,
            FlashKind::Warn => palette::YELLOW,
            FlashKind::Error => palette::RED,
        };
        Line::from(vec![
            Span::styled(
                flash,
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
        ])
    } else if matches!(app.active_tab, ViewTab::Cpu | ViewTab::Memory) {
        let staged_n = app.staged_count();
        if staged_n > 0 {
            Line::from(vec![Span::styled(
                format!("{staged_n} staged · Enter to preview "),
                Style::default()
                    .fg(palette::ORANGE)
                    .add_modifier(Modifier::BOLD),
            )])
        } else {
            Line::from(vec![Span::styled(
                format!("hist {}s ", app.history.ppt_w.samples.len()),
                Style::default().fg(palette::DIM),
            )])
        }
    } else {
        Line::from(vec![Span::styled(
            format!("hist {}s ", app.history.ppt_w.samples.len()),
            Style::default().fg(palette::DIM),
        )])
    };

    let (left_min, right_w) = if let Some((flash, kind)) = app.active_flash() {
        let needed = (flash.chars().count() as u16).saturating_add(2);
        match kind {
            FlashKind::Warn | FlashKind::Error => {
                let max_w = area.width.saturating_sub(12).max(16);
                (12u16.min(area.width), needed.clamp(16, max_w))
            }
            FlashKind::Info | FlashKind::Success => {
                (30u16, needed.clamp(16, (area.width / 2).clamp(24, 58)))
            }
        }
    } else if matches!(app.active_tab, ViewTab::Cpu | ViewTab::Memory) && app.staged_count() > 0 {
        (30u16, 28)
    } else {
        (30u16, 16)
    };
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(left_min), Constraint::Length(right_w)])
        .split(area);

    app.hitboxes.borrow_mut().footer_actions = footer_clicks
        .into_iter()
        .map(|(fx, fw, act)| {
            (
                Rect {
                    x: cols[0].x.saturating_add(fx),
                    y: cols[0].y,
                    width: fw,
                    height: 1,
                },
                act,
            )
        })
        .collect();

    frame.render_widget(
        Paragraph::new(Line::from(left)).style(Style::default().bg(palette::BAR_BG)),
        cols[0],
    );
    frame.render_widget(
        Paragraph::new(right_text)
            .alignment(Alignment::Right)
            .style(Style::default().bg(palette::BAR_BG)),
        cols[1],
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_metric_sparkline(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    unit: &str,
    decimals: usize,
    current: Option<f32>,
    limit: Option<f32>,
    history: &HistoryBuffer,
    scale: f64,
    color: Color,
) {
    let live_str = format_opt_f32(current, decimals, unit);
    let title_line = Line::from(vec![
        Span::styled(
            format!(" {title} "),
            Style::default()
                .fg(palette::CYAN)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("· ", Style::default().fg(palette::DIM)),
        Span::styled(
            format!("{live_str} "),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ),
    ]);

    let block = styled_block(title_line, palette::CYAN).padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height < 2 || inner.width == 0 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(1)])
        .split(inner);

    let stats_line = if let Some((min, avg, max)) = history.stats() {
        let mut spans = vec![
            Span::styled("min ", Style::default().fg(palette::MUTED)),
            Span::styled(
                format!("{min:.decimals$}"),
                Style::default().fg(palette::FG),
            ),
            Span::styled("  avg ", Style::default().fg(palette::MUTED)),
            Span::styled(
                format!("{avg:.decimals$}"),
                Style::default().fg(palette::TEAL),
            ),
            Span::styled("  max ", Style::default().fg(palette::MUTED)),
            Span::styled(
                format!("{max:.decimals$}"),
                Style::default().fg(palette::YELLOW),
            ),
        ];
        if let Some(lim) = limit {
            spans.push(Span::styled("  lim ", Style::default().fg(palette::MUTED)));
            spans.push(Span::styled(
                format!("{lim:.decimals$}{unit}"),
                Style::default().fg(palette::DIM),
            ));
        }
        Line::from(spans)
    } else {
        Line::from(Span::styled(
            "waiting for telemetry samples...",
            Style::default().fg(palette::DIM),
        ))
    };
    frame.render_widget(Paragraph::new(stats_line), chunks[0]);

    let data = history.sparkline_window(chunks[1].width as usize, scale);
    let observed_max = data.iter().copied().max().unwrap_or(0);
    let lim_scaled = limit
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| (f64::from(v) * scale).round() as u64)
        .unwrap_or(0);
    let spark_max = observed_max.max(lim_scaled).max(1);

    let sparkline = Sparkline::default()
        .data(&data)
        .max(spark_max)
        .bar_set(symbols::bar::NINE_LEVELS)
        .style(Style::default().fg(color));
    frame.render_widget(sparkline, chunks[1]);
}
