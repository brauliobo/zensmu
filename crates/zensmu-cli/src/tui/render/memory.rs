//! Tab 6: Active UMC memory timings (all channels side by side + PHY/CS/PStates) and AOD/SMN editor.

use super::super::app::{App, MemEditRow};
use super::super::format::{format_opt_f32, styled_block};
use super::super::palette;
use super::super::types::UiHitboxes;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Paragraph, Row, Table, Wrap};
use ratatui::Frame;
use zensmu_core::ops::memory::AodBounds;

pub(super) fn draw_memory_tab(frame: &mut Frame, area: Rect, app: &App) {
    let Some(snap) = app.memory.as_ref() else {
        let block = styled_block(" Memory Timings, SPD & AOD ", palette::CYAN);
        let msg = Paragraph::new(vec![
            Line::from(""),
            Line::from(Span::styled(
                "  No memory snapshot loaded yet — press `r` to refresh.",
                Style::default().fg(palette::MUTED),
            )),
        ])
        .block(block);
        frame.render_widget(msg, area);
        return;
    };

    let topo_notes = snap.topology_notes();
    let summary_h = 5 + topo_notes.len() as u16;
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(summary_h),
            Constraint::Min(10),
            Constraint::Length(8),
        ])
        .split(area);

    draw_memory_summary_card(frame, rows[0], snap);

    if rows[1].width >= 90 {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(48), Constraint::Percentage(52)])
            .split(rows[1]);
        draw_umc_timings_left(frame, cols[0], app, snap);
        draw_memory_editor_right(frame, cols[1], app, snap);
    } else {
        let stacked = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(52), Constraint::Percentage(48)])
            .split(rows[1]);
        draw_umc_timings_left(frame, stacked[0], app, snap);
        draw_memory_editor_right(frame, stacked[1], app, snap);
    }

    draw_dimm_spd_card(frame, rows[2], snap);
}

fn draw_memory_summary_card(
    frame: &mut Frame,
    area: Rect,
    snap: &zensmu_core::ops::memory::MemorySnapshot,
) {
    let dtype = snap.dram_type.as_deref().unwrap_or("DRAM");
    let cap = if snap.total_installed_gb > 0 {
        format!(" · {} GiB", snap.total_installed_gb)
    } else {
        String::new()
    };
    let rate = snap
        .umc_channels
        .first()
        .map(|u| format!(" · {} MT/s", u.data_rate_mts))
        .unwrap_or_default();

    let title = format!(" Memory Overview — {dtype}{cap}{rate} ");
    let block = styled_block(title, palette::CYAN);

    let c = &snap.clocks;
    let a = &snap.aod_summary;
    let line1 = Line::from(vec![
        Span::styled(" Clocks  : ", Style::default().fg(palette::MUTED)),
        Span::styled(
            format!(
                "MCLK {} · UCLK {} · FCLK {}{}",
                format_opt_f32(c.mclk_mhz, 0, "MHz"),
                format_opt_f32(c.uclk_mhz, 0, "MHz"),
                format_opt_f32(c.fclk_mhz, 0, "MHz"),
                c.mem_uclk_ratio
                    .as_deref()
                    .map(|r| format!(" ({r})"))
                    .unwrap_or_default(),
            ),
            Style::default()
                .fg(palette::FG)
                .add_modifier(Modifier::BOLD),
        ),
    ]);

    let mut volt_parts = Vec::new();
    if let Some(v) = a.mem_vddio_mv {
        volt_parts.push(format!("VDDIO {:.3}V", v as f32 / 1000.0));
    }
    if let Some(v) = a.mem_vddq_mv {
        volt_parts.push(format!("VDDQ {:.3}V", v as f32 / 1000.0));
    }
    if let Some(v) = a.mem_vpp_mv {
        volt_parts.push(format!("VPP {:.3}V", v as f32 / 1000.0));
    }
    if let Some(v) = c.vddcr_soc_v {
        volt_parts.push(format!("VDDCR_SOC {v:.3}V"));
    }
    if let Some(v) = c.cldo_vddp_v {
        volt_parts.push(format!("VDDP {v:.3}V"));
    } else if let Some(v) = a.vddp_mv {
        volt_parts.push(format!("VDDP {:.3}V", v as f32 / 1000.0));
    }
    let volt_text = if volt_parts.is_empty() {
        "—".into()
    } else {
        volt_parts.join(" · ")
    };
    let line2 = Line::from(vec![
        Span::styled(" Voltages: ", Style::default().fg(palette::MUTED)),
        Span::styled(volt_text, Style::default().fg(palette::TEAL)),
    ]);

    let ctrl_text = if let Some(ch) = snap.umc_channels.first() {
        format!(
            "P{} · Cmd {} · GDM {} · PD {} · {} · BGS {} · ECC {}",
            ch.pstate,
            if ch.cmd_2t { "2T" } else { "1T" },
            if ch.gear_down_mode { "On" } else { "Off" },
            match ch.power_down_en {
                Some(true) => "On",
                Some(false) => "Off",
                None => "—",
            },
            ch.refresh_mode.as_deref().unwrap_or("—"),
            match ch.bank_group_swap {
                Some(true) => "On",
                Some(false) => "Off",
                None => "—",
            },
            if ch.ecc_enabled { "On" } else { "Off" },
        )
    } else {
        "UMC registers unavailable".into()
    };
    let line3 = Line::from(vec![
        Span::styled(" Control : ", Style::default().fg(palette::MUTED)),
        Span::styled(ctrl_text, Style::default().fg(palette::FG)),
    ]);

    let mut summary_lines = vec![line1, line2, line3];
    for insight in snap.topology_insights() {
        let label = format!(" {:<8}: ", insight.label);
        let mut spans = vec![Span::styled(label, Style::default().fg(palette::MUTED))];
        if insight.is_mixed {
            spans.push(Span::styled(
                insight.headline,
                Style::default().fg(palette::YELLOW),
            ));
        } else {
            spans.push(Span::styled(
                insight.headline,
                Style::default()
                    .fg(palette::FG)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        if !insight.detail.is_empty() {
            spans.push(Span::styled(" · ", Style::default().fg(palette::DIM)));
            spans.push(Span::styled(
                insight.detail,
                Style::default().fg(if insight.is_mixed {
                    palette::FG
                } else {
                    palette::CYAN
                }),
            ));
        }
        summary_lines.push(Line::from(spans));
    }

    frame.render_widget(Paragraph::new(summary_lines).block(block), area);
}

fn draw_umc_timings_left(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    snap: &zensmu_core::ops::memory::MemorySnapshot,
) {
    let chs = &snap.umc_channels;
    if chs.is_empty() {
        let block = styled_block(" Active UMC Timings ", palette::GREEN);
        frame.render_widget(
            Paragraph::new("  UMC SMN timing registers unavailable.")
                .style(Style::default().fg(palette::MUTED))
                .block(block),
            area,
        );
        return;
    }

    let ref_profile = snap.reference_profile();
    let ref_label = ref_profile.as_ref().map(|(l, _)| l.as_str());
    let jedec_stock = ref_profile.as_ref().map(|(_, p)| p);
    let single_ch = app.mem_channel_idx.map(|i| &chs[i.min(chs.len() - 1)]);
    let ch_tag = match single_ch {
        Some(ch) if chs.len() > 1 => format!("Ch{} · c:ch", ch.channel),
        Some(ch) => format!("Ch{}", ch.channel),
        None => format!("All {} ch · c:ch", chs.len()),
    };
    let view_tag = if app.mem_view_extra {
        "PHY / PDA / CS / PStates"
    } else if single_ch.is_some() {
        "ZenTimings & ODT"
    } else {
        "Primary & Turns"
    };
    let title = format!(" Memory Timings (UMC · {ch_tag} · {view_tag} · v:view) ");
    let block = styled_block(title, palette::GREEN);

    if let (Some(ch), false) = (single_ch, app.mem_view_extra) {
        let inner = block.inner(area);
        frame.render_widget(block, area);
        draw_single_channel_zentimings(frame, inner, ch, &snap.aod_summary, ref_label, jedec_stock);
        return;
    }

    let make_row =
        |label: &'static str, vals: Vec<String>, stock: Option<String>| -> Row<'static> {
            let first = vals.first().cloned().unwrap_or_default();
            let mut cells = vec![Cell::from(label).style(Style::default().fg(palette::MUTED))];
            for v in vals {
                let color = if v != first {
                    palette::YELLOW
                } else {
                    palette::FG
                };
                cells.push(Cell::from(v).style(Style::default().fg(color)));
            }
            if jedec_stock.is_some() {
                cells.push(
                    Cell::from(stock.unwrap_or_else(|| "—".into()))
                        .style(Style::default().fg(palette::CYAN)),
                );
            }
            Row::new(cells)
        };

    let rows = if !app.mem_view_extra {
        vec![
            make_row(
                "tCL / tCWL",
                chs.iter()
                    .map(|c| {
                        format!(
                            "{}/{}",
                            zensmu_core::ops::memory::format_cycles_ns(c.tcl, c.mclk_mhz),
                            c.tcwl
                        )
                    })
                    .collect(),
                jedec_stock.map(|p| p.tcl.to_string()),
            ),
            make_row(
                "tRCDRD / WR",
                chs.iter()
                    .map(|c| format!("{}/{}", c.trcd_rd, c.trcd_wr))
                    .collect(),
                jedec_stock.map(|p| p.trcd.to_string()),
            ),
            make_row(
                "tRP / tRAS / tRC",
                chs.iter()
                    .map(|c| format!("{}/{}/{}", c.trp, c.tras, c.trc))
                    .collect(),
                jedec_stock.map(|p| {
                    format!(
                        "{}/{}/{}",
                        p.trp,
                        p.tras,
                        p.trc.map(|v| v.to_string()).unwrap_or_else(|| "-".into())
                    )
                }),
            ),
            make_row(
                "tRRDS / L / FAW",
                chs.iter()
                    .map(|c| format!("{}/{}/{}", c.trrds, c.trrdl, c.tfaw))
                    .collect(),
                None,
            ),
            make_row(
                "tWTRS / L / tWR",
                chs.iter()
                    .map(|c| format!("{}/{}/{}", c.twtrs, c.twtrl, c.twr))
                    .collect(),
                jedec_stock.and_then(|p| p.twr.map(|v| v.to_string())),
            ),
            make_row(
                "tRTP / tCKE",
                chs.iter()
                    .map(|c| format!("{}/{}", c.trtp, c.tcke))
                    .collect(),
                None,
            ),
            make_row(
                "tREFI",
                chs.iter().map(|c| c.trefi.to_string()).collect(),
                None,
            ),
            make_row(
                "tRFC1 / 2 / sb",
                chs.iter()
                    .map(|c| {
                        format!(
                            "{}/{}/{}",
                            c.trfc1,
                            c.trfc2.map(|v| v.to_string()).unwrap_or_else(|| "-".into()),
                            c.trfcsb_or_4
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                        )
                    })
                    .collect(),
                jedec_stock.and_then(|p| p.trfc1.map(|v| v.to_string())),
            ),
            make_row(
                "tRDRD SCL/SC/SD/DD",
                chs.iter()
                    .map(|c| format!("{}/{}/{}/{}", c.trdrdscl, c.trdrdsc, c.trdrdsd, c.trdrddd))
                    .collect(),
                None,
            ),
            make_row(
                "tWRWR SCL/SC/SD/DD",
                chs.iter()
                    .map(|c| format!("{}/{}/{}/{}", c.twrwrscl, c.twrwrsc, c.twrwrsd, c.twrwrdd))
                    .collect(),
                None,
            ),
            make_row(
                "tWRRD / tRDWR",
                chs.iter()
                    .map(|c| format!("{} / {}", c.twrrd, c.trdwr))
                    .collect(),
                None,
            ),
        ]
    } else {
        let mut extra_rows = vec![
            make_row(
                "tRPpb / tRCpb",
                chs.iter()
                    .map(|c| {
                        format!(
                            "{} / {}",
                            c.trp_pb
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                            c.trc_pb
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                        )
                    })
                    .collect(),
                None,
            ),
            make_row(
                "tMRD / tMOD",
                chs.iter()
                    .map(|c| {
                        format!(
                            "{} / {}",
                            c.tmrd.map(|v| v.to_string()).unwrap_or_else(|| "-".into()),
                            c.tmod.map(|v| v.to_string()).unwrap_or_else(|| "-".into()),
                        )
                    })
                    .collect(),
                None,
            ),
            make_row(
                "tMRD/MOD PDA",
                chs.iter()
                    .map(|c| {
                        format!(
                            "{} / {}",
                            c.tmrd_pda
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                            c.tmod_pda
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                        )
                    })
                    .collect(),
                None,
            ),
            make_row(
                "tSTAG / sb / CACSH",
                chs.iter()
                    .map(|c| {
                        format!(
                            "{}/{}/{}",
                            c.tstag.map(|v| v.to_string()).unwrap_or_else(|| "-".into()),
                            c.tstagsb
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                            c.tcacsh
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                        )
                    })
                    .collect(),
                None,
            ),
            make_row(
                "tXP / CPDED / PPD",
                chs.iter()
                    .map(|c| {
                        format!(
                            "{}/{}/{}",
                            c.txp.map(|v| v.to_string()).unwrap_or_else(|| "-".into()),
                            c.tcpded
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                            c.tppd.map(|v| v.to_string()).unwrap_or_else(|| "-".into()),
                        )
                    })
                    .collect(),
                None,
            ),
            make_row(
                "RDDATA / WRL / RDL",
                chs.iter()
                    .map(|c| {
                        format!(
                            "{}/{}/{}",
                            c.rddata_en
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                            c.tphywrl
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                            c.tphyrdl
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                        )
                    })
                    .collect(),
                None,
            ),
            make_row(
                "RDPRE/POST WR",
                chs.iter()
                    .map(|c| {
                        format!(
                            "{}/{}/{}/{}",
                            c.trdpre
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                            c.trdpost
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                            c.twrpre
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                            c.twrpost
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                        )
                    })
                    .collect(),
                None,
            ),
            make_row(
                "Nitro Ctrl/Tx/Rx",
                chs.iter()
                    .map(|c| {
                        format!(
                            "{}/{}/{}",
                            c.nitro_ctrl_line
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                            c.nitro_tx_data
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                            c.nitro_rx_data
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                        )
                    })
                    .collect(),
                None,
            ),
        ];
        if let Some(c0) = chs.first() {
            for ps in &c0.pstates {
                let label: &'static str = match ps.pstate {
                    0 => "P0 Clock/Primary",
                    1 => "P1 Clock/Primary",
                    2 => "P2 Clock/Primary",
                    _ => "P3 Clock/Primary",
                };
                extra_rows.push(make_row(
                    label,
                    chs.iter()
                        .map(|c| {
                            c.pstates
                                .iter()
                                .find(|p| p.pstate == ps.pstate)
                                .map(|p| {
                                    format!("{:.0} {}-{}-{}", p.mclk_mhz, p.tcl, p.trcd_rd, p.trp)
                                })
                                .unwrap_or_else(|| "—".into())
                        })
                        .collect(),
                    None,
                ));
            }
        }
        extra_rows
    };

    let mut hdr_cells: Vec<String> = vec!["Timing".into()];
    for c in chs {
        hdr_cells.push(format!(
            "Ch {} (UMC{})",
            (b'A' + c.channel as u8) as char,
            c.channel
        ));
    }
    if let Some(lbl) = ref_label {
        hdr_cells.push(lbl.into());
    }
    let header = Row::new(hdr_cells).style(
        Style::default()
            .fg(palette::MUTED)
            .add_modifier(Modifier::BOLD),
    );

    let mut widths = vec![Constraint::Length(19)];
    for _ in chs {
        widths.push(Constraint::Min(11));
    }
    if jedec_stock.is_some() {
        widths.push(Constraint::Min(13));
    }
    let table = Table::new(rows, widths)
        .header(header)
        .block(block)
        .column_spacing(1);
    frame.render_widget(table, area);
}

fn draw_memory_editor_right(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    snap: &zensmu_core::ops::memory::MemorySnapshot,
) {
    let staged_cnt = app.mem_staged.len() + app.mem_smn_staged.len();
    let title = if staged_cnt > 0 {
        format!(" Edit Memory ({staged_cnt} staged · []:sec · Enter:preview) ")
    } else {
        " Edit Memory ([]:section · ↑↓:sel · ←→:step) ".into()
    };
    let border_color = if staged_cnt > 0 {
        palette::ORANGE
    } else {
        palette::PURPLE
    };
    let block = styled_block(title, border_color);

    let all_rows = app.build_mem_rows();
    if all_rows.is_empty() {
        frame.render_widget(
            Paragraph::new("  No AOD WMI or UMC SMN parameters available.")
                .style(Style::default().fg(palette::MUTED))
                .block(block),
            area,
        );
        return;
    }

    let inner_outer = block.inner(area);
    frame.render_widget(block, area);
    let total = all_rows.len();
    let sel = app.mem_selected.min(total.saturating_sub(1));
    let selected_help = if !app.mem_cursor_active {
        Some("Use ←/→ to switch tabs, or ↓ / ] / Click to edit memory parameters.")
    } else {
        match all_rows.get(sel) {
            Some(MemEditRow::AodParam(p_idx)) => snap
                .aod
                .as_ref()
                .and_then(|a| a.parameters.get(*p_idx))
                .map(|p| zensmu_core::help::memory_param_help(&p.name)),
            Some(MemEditRow::SmnField { scoped_key, .. }) => {
                Some(zensmu_core::help::memory_param_help(scoped_key))
            }
            Some(MemEditRow::Section { title, .. }) => {
                Some(zensmu_core::help::memory_param_help(title))
            }
            None => None,
        }
    };
    let help_h = selected_help
        .map(|h| {
            crate::tui::format::estimate_wrapped_lines(
                &format!(" Help: {h}"),
                inner_outer.width.max(12) as usize,
            )
            .clamp(1, 3) as u16
        })
        .unwrap_or(0);
    let mem_chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(3), Constraint::Length(help_h)])
        .split(inner_outer);
    let inner_rect = mem_chunks[0];
    let inner_h = inner_rect.height.saturating_sub(1).max(1) as usize;
    let start = if app.mem_cursor_active {
        sel.saturating_sub(inner_h / 2)
            .min(total.saturating_sub(inner_h))
    } else {
        0
    };

    {
        let mut hb = app.hitboxes.borrow_mut();
        hb.mem_list_area = inner_rect;
        hb.mem_rows.clear();
        for (vis_idx, (idx, _entry)) in all_rows
            .iter()
            .enumerate()
            .skip(start)
            .take(inner_h)
            .enumerate()
        {
            UiHitboxes::push_row_rect(&mut hb.mem_rows, inner_rect, vis_idx, idx);
        }
    }

    let rows: Vec<Row<'_>> =
        all_rows
            .iter()
            .enumerate()
            .skip(start)
            .take(inner_h)
            .map(|(idx, entry)| match entry {
                MemEditRow::Section {
                    expanded,
                    title,
                    subtitle,
                    ..
                } => {
                    let is_sel = app.mem_cursor_active && idx == sel;
                    let arrow = if *expanded { "▾" } else { "▸" };
                    let bg = if is_sel {
                        palette::ROW_HL
                    } else {
                        palette::BAR_BG
                    };
                    Row::new(vec![
                        Cell::from(format!("{arrow} {title}")).style(
                            Style::default()
                                .fg(if is_sel { palette::CYAN } else { palette::TEAL })
                                .add_modifier(Modifier::BOLD),
                        ),
                        Cell::from("").style(Style::default().bg(bg)),
                        Cell::from(subtitle.as_str()).style(Style::default().fg(palette::DIM)),
                    ])
                    .style(Style::default().bg(bg))
                }
                MemEditRow::AodParam(p_idx) => {
                    let p = &snap.aod.as_ref().unwrap().parameters[*p_idx];
                    let is_sel = app.mem_cursor_active && idx == sel;
                    let staged = app.mem_staged.get(&p.name).copied();
                    let marker = if is_sel { "▸ " } else { "  " };
                    let val_str = match staged {
                        Some(v) => format!("{} → {v}", p.current),
                        None => p.current.to_string(),
                    };
                    let bounds_str = match &p.bounds {
                        AodBounds::Range { min, max, step } => format!("{min}..{max} ({step})"),
                        AodBounds::Discrete { options } => format!("[{} opts]", options.len()),
                    };
                    let row_style = if is_sel {
                        Style::default().bg(palette::ROW_HL)
                    } else {
                        Style::default()
                    };
                    let val_style = if staged.is_some() {
                        Style::default()
                            .fg(palette::ORANGE)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(palette::CYAN)
                    };
                    Row::new(vec![
                        Cell::from(format!("{marker}{}", p.display_name())).style(
                            Style::default().fg(if is_sel { palette::FG } else { palette::MUTED }),
                        ),
                        Cell::from(val_str).style(val_style),
                        Cell::from(bounds_str).style(Style::default().fg(palette::DIM)),
                    ])
                    .style(row_style)
                }
                MemEditRow::SmnField {
                    scoped_key,
                    label,
                    live,
                    max_val,
                    reg_offset,
                } => {
                    let is_sel = app.mem_cursor_active && idx == sel;
                    let staged = app.mem_smn_staged.get(scoped_key).copied();
                    let marker = if is_sel { "▸ " } else { "  " };
                    let val_str = match staged {
                        Some(v) => format!("{live} → {v}"),
                        None => live.to_string(),
                    };
                    let bounds_str = format!("0..={max_val} [0x{:X}]", reg_offset & 0xFFF);
                    let row_style = if is_sel {
                        Style::default().bg(palette::ROW_HL)
                    } else {
                        Style::default()
                    };
                    let val_style = if staged.is_some() {
                        Style::default()
                            .fg(palette::ORANGE)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(palette::CYAN)
                    };
                    Row::new(vec![
                        Cell::from(format!("{marker}{label}")).style(
                            Style::default().fg(if is_sel { palette::FG } else { palette::MUTED }),
                        ),
                        Cell::from(val_str).style(val_style),
                        Cell::from(bounds_str).style(Style::default().fg(palette::DIM)),
                    ])
                    .style(row_style)
                }
            })
            .collect();

    let header = Row::new(vec![" Section / Field", "Live / Staged", "Bounds / Reg"]).style(
        Style::default()
            .fg(palette::MUTED)
            .add_modifier(Modifier::BOLD),
    );
    let val_w = all_rows
        .iter()
        .skip(start)
        .take(inner_h)
        .map(|entry| match entry {
            MemEditRow::AodParam(p_idx) => {
                let p = &snap.aod.as_ref().unwrap().parameters[*p_idx];
                match app.mem_staged.get(&p.name).copied() {
                    Some(v) => format!("{} → {v}", p.current).chars().count(),
                    None => p.current.to_string().chars().count(),
                }
            }
            MemEditRow::SmnField {
                scoped_key, live, ..
            } => match app.mem_smn_staged.get(scoped_key).copied() {
                Some(v) => format!("{live} → {v}").chars().count(),
                None => live.to_string().chars().count(),
            },
            MemEditRow::Section { .. } => 0,
        })
        .max()
        .unwrap_or(0)
        .max("Live / Staged".chars().count()) as u16;
    let bounds_w = all_rows
        .iter()
        .skip(start)
        .take(inner_h)
        .map(|entry| match entry {
            MemEditRow::AodParam(p_idx) => {
                let p = &snap.aod.as_ref().unwrap().parameters[*p_idx];
                match &p.bounds {
                    AodBounds::Range { min, max, step } => {
                        format!("{min}..{max} ({step})").chars().count()
                    }
                    AodBounds::Discrete { options } => {
                        format!("[{} opts]", options.len()).chars().count()
                    }
                }
            }
            MemEditRow::SmnField {
                max_val,
                reg_offset,
                ..
            } => format!("0..={max_val} [0x{:X}]", reg_offset & 0xFFF)
                .chars()
                .count(),
            MemEditRow::Section { .. } => 0,
        })
        .max()
        .unwrap_or(0)
        .max("Bounds / Reg".chars().count()) as u16;
    let widths = [
        Constraint::Min(18),
        Constraint::Length(val_w),
        Constraint::Length(bounds_w),
    ];
    let table = Table::new(rows, widths).header(header).column_spacing(1);
    frame.render_widget(table, mem_chunks[0]);
    if let Some(help_text) = selected_help {
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(" Help: ", Style::default().fg(palette::MUTED)),
                Span::styled(help_text, Style::default().fg(palette::FG)),
            ]))
            .wrap(Wrap { trim: true }),
            mem_chunks[1],
        );
    }
}

fn draw_dimm_spd_card(
    frame: &mut Frame,
    area: Rect,
    snap: &zensmu_core::ops::memory::MemorySnapshot,
) {
    let block = styled_block(
        " Memory Slots (SMBIOS) & Factory Profiles (SPD) ",
        palette::TEAL,
    );

    if !snap.spd_modules.is_empty() {
        let mut lines = Vec::new();
        for m in &snap.spd_modules {
            let cap = m
                .capacity_gb
                .map(|g| format!("{g} GiB"))
                .unwrap_or_else(|| "? GiB".into());
            let temp = m.temp_c.map(|t| format!(" {t:.1}°C")).unwrap_or_default();
            let meta = zensmu_core::ops::memory::format_spd_meta_line(m)
                .map(|s| format!(" · {s}"))
                .unwrap_or_default();
            let prof = m
                .profiles
                .last()
                .map(|p| {
                    format!(
                        " · {}",
                        zensmu_core::ops::memory::format_spd_profile_line(p)
                    )
                })
                .unwrap_or_default();
            lines.push(Line::from(vec![
                Span::styled(format!(" {} ", m.slot), Style::default().fg(palette::CYAN)),
                Span::styled(
                    format!(
                        "{} {} {cap} {}{temp}{meta}{prof}",
                        m.vendor.as_deref().unwrap_or("Unknown"),
                        m.part_number,
                        m.dram_type,
                    ),
                    Style::default().fg(palette::FG),
                ),
            ]));
        }
        frame.render_widget(
            Paragraph::new(lines)
                .block(block)
                .wrap(Wrap { trim: false }),
            area,
        );
        return;
    }

    if !snap.smbios_slots.is_empty() {
        let mut slot_w = 10usize;
        let mut cap_w = 10usize;
        let mut spd_w = 9usize;
        let rows: Vec<Row<'_>> = snap
            .smbios_slots
            .iter()
            .map(|s| {
                let slot = if !s.bank_locator.is_empty()
                    && !s.bank_locator.eq_ignore_ascii_case(&s.device_locator)
                {
                    format!("{} / {}", s.bank_locator, s.device_locator)
                } else {
                    s.device_locator.clone()
                };
                slot_w = slot_w.max(slot.chars().count());
                if s.is_populated() {
                    let speed = match (s.configured_speed_mts, s.speed_mts) {
                        (Some(c), Some(r)) if r != c => format!("{c} MT/s (rated {r})"),
                        (Some(c), _) => format!("{c} MT/s"),
                        (None, Some(r)) => format!("{r} MT/s"),
                        (None, None) => "—".into(),
                    };
                    let rank = s.rank.map(|r| format!("{r}R")).unwrap_or_default();
                    let cap = format!("{} GiB {} {rank}", s.size_mb / 1024, s.memory_type);
                    cap_w = cap_w.max(cap.chars().count());
                    spd_w = spd_w.max(speed.chars().count());
                    let pmic = s
                        .pmic_vendor
                        .as_deref()
                        .map(|p| format!(" · PMIC {p}"))
                        .unwrap_or_default();
                    Row::new(vec![
                        Cell::from(slot).style(Style::default().fg(palette::CYAN)),
                        Cell::from(cap).style(Style::default().fg(palette::FG)),
                        Cell::from(speed).style(Style::default().fg(palette::TEAL)),
                        Cell::from(format!("{} {}{pmic}", s.manufacturer, s.part_number))
                            .style(Style::default().fg(palette::FG)),
                    ])
                } else {
                    Row::new(vec![
                        Cell::from(slot).style(Style::default().fg(palette::DIM)),
                        Cell::from("Empty").style(Style::default().fg(palette::DIM)),
                        Cell::from("—").style(Style::default().fg(palette::DIM)),
                        Cell::from("—").style(Style::default().fg(palette::DIM)),
                    ])
                }
            })
            .collect();

        let widths = [
            Constraint::Length(slot_w.min(28) as u16),
            Constraint::Length(cap_w.min(20) as u16),
            Constraint::Length(spd_w.min(22) as u16),
            Constraint::Min(16),
        ];
        if let Some(note) = snap.notes.first() {
            let inner = block.inner(area);
            frame.render_widget(block, area);
            if inner.height >= 2 {
                let parts = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([Constraint::Min(1), Constraint::Length(1)])
                    .split(inner);
                let table = Table::new(rows, widths).column_spacing(1);
                frame.render_widget(table, parts[0]);
                frame.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        format!(" • {note}"),
                        Style::default().fg(palette::DIM),
                    ))),
                    parts[1],
                );
            } else {
                let table = Table::new(rows, widths).column_spacing(1);
                frame.render_widget(table, inner);
            }
        } else {
            let table = Table::new(rows, widths).block(block).column_spacing(1);
            frame.render_widget(table, area);
        }
        return;
    }

    let lines: Vec<Line<'_>> = if snap.notes.is_empty() {
        vec![Line::from(Span::styled(
            "  No SMBIOS or SPD EEPROM modules detected.",
            Style::default().fg(palette::MUTED),
        ))]
    } else {
        snap.notes
            .iter()
            .map(|n| {
                Line::from(Span::styled(
                    format!("  • {n}"),
                    Style::default().fg(palette::MUTED),
                ))
            })
            .collect()
    };
    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn fmt_opt_u32_dash(v: Option<u32>) -> String {
    v.map(|x| x.to_string()).unwrap_or_else(|| "—".into())
}

fn draw_single_channel_zentimings(
    frame: &mut Frame,
    area: Rect,
    ch: &zensmu_core::ops::memory::UmcChannelTimings,
    aod: &zensmu_core::ops::memory::AodSummary,
    ref_label: Option<&str>,
    jedec: Option<&zensmu_core::ops::memory::SpdTimingProfile>,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let ns_tag = |clk: u32| -> String {
        if ch.mclk_mhz > 10.0 {
            format!(" ({:.1}ns)", clk as f32 * (1000.0 / ch.mclk_mhz))
        } else {
            String::new()
        }
    };
    let mut left_items: Vec<(&str, String)> = vec![
        (
            "tCL / tCWL",
            format!("{}/{}{}", ch.tcl, ch.tcwl, ns_tag(ch.tcl)),
        ),
        (
            "tRCDRD / WR",
            format!("{}/{}{}", ch.trcd_rd, ch.trcd_wr, ns_tag(ch.trcd_rd)),
        ),
        (
            "tRP / tRAS",
            format!("{}/{}{}", ch.trp, ch.tras, ns_tag(ch.tras)),
        ),
        ("tRC", format!("{}{}", ch.trc, ns_tag(ch.trc))),
        ("tRRDS / tRRDL", format!("{}/{}", ch.trrds, ch.trrdl)),
        ("tFAW", ch.tfaw.to_string()),
        ("tWTRS / tWTRL", format!("{}/{}", ch.twtrs, ch.twtrl)),
        ("tWR / tRTP", format!("{}/{}", ch.twr, ch.trtp)),
        ("tCKE", ch.tcke.to_string()),
        (
            "tREFI",
            match ch.trefi_ns {
                Some(ns) => format!("{} ({ns}ns)", ch.trefi),
                None => ch.trefi.to_string(),
            },
        ),
        (
            "tRFC1/2/sb",
            format!(
                "{}/{}/{}",
                ch.trfc1,
                fmt_opt_u32_dash(ch.trfc2),
                fmt_opt_u32_dash(ch.trfcsb_or_4)
            ),
        ),
    ];

    let mut right_items: Vec<(&str, String)> = vec![
        ("tRDRD SCL/SC", format!("{}/{}", ch.trdrdscl, ch.trdrdsc)),
        ("tRDRD SD/DD", format!("{}/{}", ch.trdrdsd, ch.trdrddd)),
        ("tWRWR SCL/SC", format!("{}/{}", ch.twrwrscl, ch.twrwrsc)),
        ("tWRWR SD/DD", format!("{}/{}", ch.twrwrsd, ch.twrwrdd)),
        ("tWRRD / tRDWR", format!("{}/{}", ch.twrrd, ch.trdwr)),
        ("ProcODT", fmt_opt_u32_dash(aod.proc_odt)),
    ];

    if aod.rtt_nom_wr.is_some() || aod.rtt_nom_rd.is_some() {
        right_items.push((
            "RttNom Wr/Rd",
            format!(
                "{}/{}",
                fmt_opt_u32_dash(aod.rtt_nom_wr),
                fmt_opt_u32_dash(aod.rtt_nom_rd)
            ),
        ));
    } else {
        right_items.push(("RttNom", fmt_opt_u32_dash(aod.rtt_nom)));
    }
    right_items.push((
        "RttWr / Park",
        format!(
            "{}/{}",
            fmt_opt_u32_dash(aod.rtt_wr),
            fmt_opt_u32_dash(aod.rtt_park)
        ),
    ));
    if aod.rtt_park_dqs.is_some() {
        right_items.push(("RttParkDqs", fmt_opt_u32_dash(aod.rtt_park_dqs)));
    }
    if aod.proc_data_drv.is_some() || aod.dram_data_drv.is_some() {
        right_items.push((
            "DataDrv P/D",
            format!(
                "{}/{}",
                fmt_opt_u32_dash(aod.proc_data_drv),
                fmt_opt_u32_dash(aod.dram_data_drv)
            ),
        ));
    }
    right_items.push((
        "CAD Clk/Cmd",
        format!(
            "{}/{}",
            fmt_opt_u32_dash(aod.cad_clk_drv),
            fmt_opt_u32_dash(aod.cad_addr_cmd_drv)
        ),
    ));
    if aod.cad_cs_odt_drv.is_some() || aod.cad_cke_drv.is_some() {
        right_items.push((
            "CAD Cs/Cke",
            format!(
                "{}/{}",
                fmt_opt_u32_dash(aod.cad_cs_odt_drv),
                fmt_opt_u32_dash(aod.cad_cke_drv)
            ),
        ));
    }
    if let (Some(lbl), Some(p)) = (ref_label, jedec) {
        left_items.push((lbl, format!("{}-{}-{}-{}", p.tcl, p.trcd, p.trp, p.tras)));
        right_items.push((
            "Ref tRC/WR/RFC",
            format!(
                "{}/{}/{}",
                fmt_opt_u32_dash(p.trc),
                fmt_opt_u32_dash(p.twr),
                fmt_opt_u32_dash(p.trfc1)
            ),
        ));
    }

    let row_count = left_items.len().max(right_items.len());
    let two_col = area.width >= 44;

    if two_col {
        let mut rows = Vec::with_capacity(row_count);
        for i in 0..row_count {
            let (l_k, l_v) = left_items
                .get(i)
                .map(|(k, v)| (*k, v.as_str()))
                .unwrap_or(("", ""));
            let (r_k, r_v) = right_items
                .get(i)
                .map(|(k, v)| (*k, v.as_str()))
                .unwrap_or(("", ""));
            rows.push(Row::new(vec![
                Cell::from(l_k).style(Style::default().fg(palette::MUTED)),
                Cell::from(l_v).style(Style::default().fg(
                    if l_k.starts_with("Ref") || l_k.starts_with("Stock") {
                        palette::CYAN
                    } else {
                        palette::FG
                    },
                )),
                Cell::from(r_k).style(Style::default().fg(palette::MUTED)),
                Cell::from(r_v).style(Style::default().fg(if r_k.starts_with("Ref") {
                    palette::CYAN
                } else if r_k.starts_with("Proc")
                    || r_k.starts_with("Rtt")
                    || r_k.starts_with("CAD")
                    || r_k.starts_with("DataDrv")
                {
                    palette::TEAL
                } else {
                    palette::FG
                })),
            ]));
        }
        let widths = [
            Constraint::Length(14),
            Constraint::Length(15),
            Constraint::Length(13),
            Constraint::Min(7),
        ];
        frame.render_widget(Table::new(rows, widths).column_spacing(1), area);
    } else {
        let mut rows = Vec::with_capacity(left_items.len() + right_items.len());
        for (k, v) in left_items.into_iter().chain(right_items) {
            rows.push(Row::new(vec![
                Cell::from(k).style(Style::default().fg(palette::MUTED)),
                Cell::from(v).style(Style::default().fg(palette::FG)),
            ]));
        }
        let widths = [Constraint::Length(14), Constraint::Min(10)];
        frame.render_widget(Table::new(rows, widths).column_spacing(1), area);
    }
}
