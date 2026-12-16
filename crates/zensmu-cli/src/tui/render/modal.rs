//! Dry-run confirmation modal overlay and keybinding help popup.

use super::super::app::App;
use super::super::format::{
    badge_span, estimate_wrapped_lines, estimate_wrapped_lines_preserve_ws, modal_frame_block,
};
use super::super::palette;
use super::super::types::ConfirmModal;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Clear, Paragraph, Row, Table, Wrap};
use ratatui::Frame;
use zensmu_core::safety::disclaimer::{
    DISCLAIMER_GUARDRAILS_NOTE, DISCLAIMER_SUMMARY, DISCLAIMER_TITLE,
};

// ---------------------------------------------------------------------------
// First-Write Risk Disclaimer Modal Overlay
// ---------------------------------------------------------------------------

pub(super) fn draw_disclaimer_modal(
    frame: &mut Frame,
    root: Rect,
    app: &App,
    pending: &ConfirmModal,
) {
    let pct_x = if root.width < 92 { 92 } else { 72 };
    let max_h = root.height.saturating_sub(2).max(9);
    let desired_h = if root.width < 92 { 17 } else { 15 };
    let popup = centered_fixed_height(pct_x, desired_h.min(max_h), root);
    frame.render_widget(Clear, popup);

    let title = format!(" {DISCLAIMER_TITLE} ");
    let block = modal_frame_block(title.as_str(), palette::ORANGE);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    if inner.height < 5 || inner.width < 20 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(3), Constraint::Length(2)])
        .split(inner);

    {
        let mut hb = app.hitboxes.borrow_mut();
        hb.modal_area = popup;
        let half = chunks[1].width / 2;
        hb.modal_confirm_btn = Rect {
            x: chunks[1].x,
            y: chunks[1].y.saturating_add(1),
            width: half,
            height: 1,
        };
        hb.modal_cancel_btn = Rect {
            x: chunks[1].x.saturating_add(half),
            y: chunks[1].y.saturating_add(1),
            width: chunks[1].width.saturating_sub(half),
            height: 1,
        };
    }

    let body = vec![
        Line::from(Span::styled(
            DISCLAIMER_SUMMARY,
            Style::default()
                .fg(palette::FG)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(Span::styled(
            DISCLAIMER_GUARDRAILS_NOTE,
            Style::default().fg(palette::MUTED),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled("Pending action: ", Style::default().fg(palette::DIM)),
            Span::styled(pending.title.trim(), Style::default().fg(palette::ORANGE)),
        ]),
    ];
    frame.render_widget(Paragraph::new(body).wrap(Wrap { trim: false }), chunks[0]);

    let actions = vec![
        Line::from(""),
        Line::from(vec![
            badge_span(" [y / Enter] I Understand — Continue ", palette::ORANGE),
            Span::raw("   "),
            Span::styled(
                " [n / Esc] Cancel ",
                Style::default()
                    .fg(palette::FG)
                    .bg(palette::ROW_HL)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
    ];
    frame.render_widget(
        Paragraph::new(actions).alignment(Alignment::Center),
        chunks[1],
    );
}

// ---------------------------------------------------------------------------
// Dry-Run Confirmation Modal Overlay
// ---------------------------------------------------------------------------

pub(super) fn draw_confirm_modal(frame: &mut Frame, root: Rect, app: &App, modal: &ConfirmModal) {
    let pct_x = if root.width < 92 { 96 } else { 86 };
    let est_inner_w = ((root.width as u32 * pct_x as u32) / 100)
        .saturating_sub(4)
        .max(20) as usize;
    let badge_extra =
        if !app.can_write() { 22 } else { 0 } + if modal.allow_extreme { 10 } else { 0 };
    let sub_lines_est = estimate_wrapped_lines(
        &modal.subtitle,
        est_inner_w.saturating_sub(badge_extra).max(16),
    )
    .max(estimate_wrapped_lines(
        &format!(
            "{} {}",
            modal.subtitle,
            if !app.can_write() {
                "READ-ONLY · NO ROOT"
            } else {
                ""
            }
        ),
        est_inner_w,
    ));
    let safety_text = confirm_safety_note(app, modal).0;
    let note_lines_est = estimate_wrapped_lines(safety_text, est_inner_w);
    let header_h = (sub_lines_est + note_lines_est).clamp(2, 5) as u16;

    let max_h = ((root.height as u32 * 84) / 100)
        .max(11)
        .min(root.height.saturating_sub(2).max(9) as u32) as u16;
    // 2 border + header_h + 1 table/step header + N items + 2 footer (+1 breathing room)
    let desired_h = (modal.item_count() as u16)
        .saturating_add(header_h)
        .saturating_add(7)
        .clamp(11, max_h);
    let popup = centered_fixed_height(pct_x, desired_h, root);
    frame.render_widget(Clear, popup);

    let border_color = if !app.can_write() {
        palette::RED
    } else if modal.allow_extreme {
        palette::ORANGE
    } else {
        palette::CYAN
    };

    let block = modal_frame_block(modal.title.as_str(), border_color);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    if inner.height < 5 || inner.width < 20 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(header_h.min(inner.height.saturating_sub(4))),
            Constraint::Min(3),
            Constraint::Length(2),
        ])
        .split(inner);

    draw_confirm_modal_header(frame, chunks[0], app, modal);

    let visible_items = chunks[1].height.saturating_sub(1).max(1) as usize;
    let total_items = modal.item_count();
    let start = modal.scroll.min(total_items.saturating_sub(1));

    if !modal.steps.is_empty() {
        draw_confirm_modal_steps(frame, chunks[1], modal, start, visible_items);
    } else {
        draw_confirm_modal_ops_table(frame, chunks[1], modal, start, visible_items);
    }

    {
        let mut hb = app.hitboxes.borrow_mut();
        hb.modal_area = popup;
        let half = chunks[2].width / 2;
        hb.modal_confirm_btn = if app.can_write() {
            Rect {
                x: chunks[2].x,
                y: chunks[2].y.saturating_add(1),
                width: half,
                height: 1,
            }
        } else {
            Rect::default()
        };
        hb.modal_cancel_btn = if app.can_write() {
            Rect {
                x: chunks[2].x.saturating_add(half),
                y: chunks[2].y.saturating_add(1),
                width: chunks[2].width.saturating_sub(half),
                height: 1,
            }
        } else {
            Rect {
                x: chunks[2].x,
                y: chunks[2].y.saturating_add(1),
                width: chunks[2].width,
                height: 1,
            }
        };
    }

    draw_confirm_modal_footer(frame, chunks[2], app, start, visible_items, total_items);
}

fn confirm_safety_note(app: &App, modal: &ConfirmModal) -> (&'static str, Style) {
    if !app.can_write() {
        (
            "Cannot apply without root — close modal and press 'S' to elevate with sudo",
            Style::default()
                .fg(palette::YELLOW)
                .add_modifier(Modifier::BOLD),
        )
    } else if modal.action.is_persist_action() {
        (
            "Boot persistence & systemd control · validated before writing · no SMU registers modified",
            Style::default().fg(palette::DIM),
        )
    } else {
        (
            "Pre-change snapshot saved before writes · flock + SMN RSP + readback verification",
            Style::default().fg(palette::DIM),
        )
    }
}

pub(super) fn draw_confirm_modal_header(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    modal: &ConfirmModal,
) {
    let mut sub_spans = vec![Span::styled(
        modal.subtitle.as_str(),
        Style::default().fg(palette::FG),
    )];
    if modal.allow_extreme {
        sub_spans.push(Span::raw(" "));
        sub_spans.push(badge_span(" EXTREME ", palette::ORANGE));
    }
    if !app.can_write() {
        sub_spans.push(Span::raw(" "));
        sub_spans.push(badge_span(" READ-ONLY · NO ROOT ", palette::RED));
    }

    let (safety_note, note_style) = confirm_safety_note(app, modal);
    let sub_lines = vec![
        Line::from(sub_spans),
        Line::from(Span::styled(safety_note, note_style)),
    ];
    frame.render_widget(Paragraph::new(sub_lines).wrap(Wrap { trim: true }), area);
}

pub(super) fn draw_confirm_modal_steps(
    frame: &mut Frame,
    area: Rect,
    modal: &ConfirmModal,
    start: usize,
    visible_items: usize,
) {
    let mut step_lines: Vec<Line<'_>> = vec![Line::from(Span::styled(
        "Planned System Actions:",
        Style::default()
            .fg(palette::MUTED)
            .add_modifier(Modifier::BOLD),
    ))];
    for (step_label, detail) in modal.steps.iter().skip(start).take(visible_items) {
        step_lines.push(Line::from(vec![
            Span::styled(
                format!("  {step_label:<11} "),
                Style::default()
                    .fg(palette::CYAN)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(detail.as_str(), Style::default().fg(palette::FG)),
        ]));
    }
    frame.render_widget(Paragraph::new(step_lines).wrap(Wrap { trim: false }), area);
}

pub(super) fn draw_confirm_modal_ops_table(
    frame: &mut Frame,
    area: Rect,
    modal: &ConfirmModal,
    start: usize,
    visible_items: usize,
) {
    let op_rows: Vec<Row<'_>> = modal
        .ops
        .iter()
        .enumerate()
        .skip(start)
        .take(visible_items)
        .map(|(idx, op)| {
            let cur = op.current.as_deref().unwrap_or("—");
            let change = format!("{cur} → {}", op.target);
            Row::new(vec![
                Cell::from(format!("{}", idx + 1)).style(Style::default().fg(palette::DIM)),
                Cell::from(op.mailbox.as_str()).style(Style::default().fg(palette::TEAL)),
                Cell::from(format!("0x{:02X}", op.opcode)).style(
                    Style::default()
                        .fg(palette::CYAN)
                        .add_modifier(Modifier::BOLD),
                ),
                Cell::from(format!("0x{:08X}", op.args[0]))
                    .style(Style::default().fg(palette::MUTED)),
                Cell::from(change).style(
                    Style::default()
                        .fg(palette::ORANGE)
                        .add_modifier(Modifier::BOLD),
                ),
                Cell::from(op.description.as_str()).style(Style::default().fg(palette::FG)),
            ])
        })
        .collect();

    let header = Row::new(vec![
        "#",
        "MB",
        "Opcode",
        "Arg0",
        "Current → Target",
        "Description",
    ])
    .style(
        Style::default()
            .fg(palette::MUTED)
            .add_modifier(Modifier::BOLD),
    );

    let cur_tgt_w = modal
        .ops
        .iter()
        .skip(start)
        .take(visible_items)
        .map(|op| {
            let cur = op.current.as_deref().unwrap_or("—");
            format!("{cur} → {}", op.target).chars().count()
        })
        .max()
        .unwrap_or(0)
        .clamp(13, 24) as u16;
    let widths = if area.width < 72 {
        [
            Constraint::Length(2),
            Constraint::Length(4),
            Constraint::Length(6),
            Constraint::Length(10),
            Constraint::Length(cur_tgt_w.min(18)),
            Constraint::Min(14),
        ]
    } else {
        [
            Constraint::Length(2),
            Constraint::Length(4),
            Constraint::Length(6),
            Constraint::Length(10),
            Constraint::Length(cur_tgt_w.max(16)),
            Constraint::Min(22),
        ]
    };

    let table = Table::new(op_rows, widths).header(header).column_spacing(1);
    frame.render_widget(table, area);
}

pub(super) fn draw_confirm_modal_footer(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    start: usize,
    visible_items: usize,
    total_items: usize,
) {
    let scroll_hint = if total_items > visible_items {
        format!(
            "  [{}-{}/{} · ↑/↓ Scroll]",
            start + 1,
            (start + visible_items).min(total_items),
            total_items
        )
    } else {
        String::new()
    };

    let action_spans = if app.can_write() {
        vec![
            badge_span(" [y / Enter] Confirm & Apply ", palette::GREEN),
            Span::raw("   "),
            Span::styled(
                " [n / Esc] Cancel ",
                Style::default()
                    .fg(palette::FG)
                    .bg(palette::ROW_HL)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(scroll_hint, Style::default().fg(palette::DIM)),
        ]
    } else {
        vec![
            Span::styled(
                " [n / Esc] Close Preview ",
                Style::default()
                    .fg(palette::FG)
                    .bg(palette::ROW_HL)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("   "),
            Span::styled(
                "Run with sudo zensmu top to apply",
                Style::default()
                    .fg(palette::YELLOW)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(scroll_hint, Style::default().fg(palette::DIM)),
        ]
    };
    let actions = vec![Line::from(""), Line::from(action_spans)];
    frame.render_widget(Paragraph::new(actions).alignment(Alignment::Center), area);
}

// ---------------------------------------------------------------------------
// Help Modal Overlay
// ---------------------------------------------------------------------------

pub(super) fn draw_help_popup(frame: &mut Frame, root: Rect, scroll: u16) {
    let pct_x = if root.width < 92 { 96 } else { 78 };

    let help_lines =
        vec![
        Line::from(Span::styled(
            "Navigation & Telemetry",
            Style::default()
                .fg(palette::TEAL)
                .add_modifier(Modifier::BOLD),
        )),
        help_entry("1..5 / Tab", "Switch tabs (Monitor, CPU, Memory, Test, System)"),
        help_entry("t / M", "Jump straight to [2:CPU] or [3:Memory]"),
        help_entry("Mouse", "Click tabs/rows/buttons · Scroll lists & modals"),
        help_entry("p / Space", "Pause or resume live PM table polling"),
        help_entry("w / W", "Start/stop recording · Cycle CSV / JSONL / PTS"),
        help_entry("r", "Force refresh PM telemetry, memory & SMU mailbox"),
        help_entry("+ / -", "Adjust polling interval (100ms..10000ms)"),
        help_entry("? / Esc / q", "Toggle/close help · Quit cleanly"),
        Line::from(""),
        Line::from(Span::styled(
            "Tuning ([2:CPU] & [3:Memory])",
            Style::default()
                .fg(palette::TEAL)
                .add_modifier(Modifier::BOLD),
        )),
        help_entry(
            "↑↓ / PgUp/Dn",
            "Select parameter · Page/Home/End scroll · [ / ] section",
        ),
        help_entry("←→ / h / l", "Fine step · Shift or H/L coarse step"),
        help_entry(
            "v (Memory)",
            "Toggle Extra PHY / PDA / P-States timing view",
        ),
        help_entry(
            "0 / Backspace",
            "Stage stock default · Revert param to live",
        ),
        help_entry("u / x", "Undo staged · Toggle Allow Extreme ([2:CPU])"),
        help_entry("a / Enter", "Dry-run preview & Confirmation Modal"),
        Line::from(""),
        Line::from(Span::styled(
            "Testing ([4:Test]) & System ([5:System])",
            Style::default()
                .fg(palette::TEAL)
                .add_modifier(Modifier::BOLD),
        )),
        help_entry(
            "m / [] / g",
            "Test: switch Core/Memory/Sweep · Start run · s/Esc to stop",
        ),
        help_entry(
            "c / d / n / v",
            "Test: cycle workload/threads, duration, passes/cool, preset",
        ),
        help_entry("[ / ] / x", "Monitor: Left/Right chart metric · Reset session max peaks"),
        help_entry("c / v / b", "Memory: Cycle channel (ZenTimings/All) · Extra view · BIOS AOD"),
        help_entry(
            "↑/↓ / o / a / N",
            "Test (Core-Cycler): Select · Toggle · All · None",
        ),
        help_entry(
            "P / f / o / k / e",
            "Test (Sweep): Per-Core · Step-1 Refine · Burst Soak · Keep best · Export MD",
        ),
        help_entry(
            "P / E / s / C",
            "System: Persist+Enable · Toggle Svc · Save TOML · Clear Guard",
        ),
        help_entry(
            "R / B / Z / D",
            "System: Rollback · Baseline · CO=0 · Revert to Stock",
        ),
        Line::from(""),
        Line::from(Span::styled(
            "Safety & Privileges",
            Style::default()
                .fg(palette::TEAL)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            "  Telemetry & read-only SMU queries work unprivileged (ryzen_smu >= 0.3.2).",
            Style::default().fg(palette::MUTED),
        )),
        Line::from(Span::styled(
            "  Press 'S' to elevate via sudo (or launch with --auto-driver). Every write previews opcodes.",
            Style::default().fg(palette::MUTED),
        )),
    ];

    let count_help_lines = |w: usize| -> u16 {
        help_lines
            .iter()
            .map(|line| {
                let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
                estimate_wrapped_lines_preserve_ws(&text, w) as u16
            })
            .sum()
    };
    let est_inner_w = ((root.width as u32 * pct_x as u32) / 100)
        .saturating_sub(4)
        .max(20) as usize;
    let total_visual_lines = count_help_lines(est_inner_w);
    let max_h = root.height.saturating_sub(2).max(10);
    let desired_h = total_visual_lines.saturating_add(2).min(max_h);
    let popup = centered_fixed_height(pct_x, desired_h, root);
    frame.render_widget(Clear, popup);

    let actual_inner_w = popup.width.saturating_sub(4).max(1) as usize;
    let exact_lines = count_help_lines(actual_inner_w);
    let visible_h = popup.height.saturating_sub(2).max(1);
    let max_scroll = exact_lines.saturating_sub(visible_h);
    let clamped_scroll = scroll.min(max_scroll);

    let mut block = modal_frame_block(" zensmu top — Help & Keybindings ", palette::CYAN);
    if max_scroll > 0 {
        block = block.title_bottom(
            Line::from(Span::styled(
                " [↑/↓ Scroll · Esc Close] ",
                Style::default().fg(palette::MUTED),
            ))
            .alignment(Alignment::Right),
        );
    } else {
        block = block.title_bottom(
            Line::from(Span::styled(
                " [? / Esc Close] ",
                Style::default().fg(palette::MUTED),
            ))
            .alignment(Alignment::Right),
        );
    }

    frame.render_widget(
        Paragraph::new(help_lines)
            .block(block)
            .scroll((clamped_scroll, 0))
            .wrap(Wrap { trim: false }),
        popup,
    );
}

pub(super) fn help_entry<'a>(key: &'a str, desc: &'a str) -> Line<'a> {
    Line::from(vec![
        Span::styled(
            format!("  {key:<15}"),
            Style::default()
                .fg(palette::CYAN)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(desc, Style::default().fg(palette::FG)),
    ])
}

pub(super) fn centered_fixed_height(percent_x: u16, height: u16, area: Rect) -> Rect {
    let clamped_h = height.min(area.height);
    let top_pad = area.height.saturating_sub(clamped_h) / 2;
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(top_pad),
            Constraint::Length(clamped_h),
            Constraint::Min(0),
        ])
        .split(area);

    let pad_x = 100u16.saturating_sub(percent_x) / 2;
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(pad_x),
            Constraint::Percentage(percent_x.min(100)),
            Constraint::Percentage(pad_x),
        ])
        .split(vertical[1])[1]
}
