//! Memory Timings, SMBIOS / SPD EEPROM Profiles, and ACPI AOD / Direct UMC SMN Editor tab.

use crate::app::{ToastLevel, ZensmuApp};
use crate::elevate::CliAction;
use crate::views::theme::*;
use crate::views::widgets::{
    collapsible_card, cta_button, grid_header_row, muted_pill, render_tab_header,
    split_or_wrap_row, tinted_pill,
};
use eframe::egui::{self, RichText, Ui};
use zensmu_core::ops::memory::{umc_editable_fields, AodBounds, MemorySetRequest, MemorySnapshot};

/// Render shared memory overview & voltage pills (reused on both Monitor and Memory tabs).
pub(super) fn render_memory_summary_pills(
    ui: &mut Ui,
    snap: &MemorySnapshot,
    include_clocks: bool,
) {
    ui.horizontal_wrapped(|ui| {
        let dtype = snap.dram_type.as_deref().unwrap_or("DRAM");
        let cap = if snap.total_installed_gb > 0 {
            format!("{dtype} · {} GiB", snap.total_installed_gb)
        } else {
            dtype.to_string()
        };
        tinted_pill(ui, &cap, ACCENT_CYAN, PILL_ALPHA_CYAN);

        if let Some(ch) = snap.umc_channels.first() {
            tinted_pill(
                ui,
                &format!("{} MT/s", ch.data_rate_mts),
                ACCENT_EMERALD,
                PILL_ALPHA_EMERALD,
            );
        }
        if include_clocks {
            if let Some(m) = snap.clocks.mclk_mhz {
                muted_pill(ui, &format!("MCLK {m:.0} MHz"));
            }
            if let Some(u) = snap.clocks.uclk_mhz {
                muted_pill(ui, &format!("UCLK {u:.0} MHz"));
            }
            if let Some(f) = snap.clocks.fclk_mhz {
                muted_pill(ui, &format!("FCLK {f:.0} MHz"));
            }
        }
        if let Some(ref ratio) = snap.clocks.mem_uclk_ratio {
            tinted_pill(
                ui,
                &format!("MCLK:UCLK {ratio}"),
                ACCENT_CYAN,
                PILL_ALPHA_CYAN,
            );
        }
        if let Some(ch) = snap.umc_channels.first() {
            muted_pill(
                ui,
                if ch.cmd_2t {
                    "Command 2T (Cmd)"
                } else {
                    "Command 1T (Cmd)"
                },
            );
            muted_pill(
                ui,
                if ch.gear_down_mode {
                    "Gear Down On (GDM)"
                } else {
                    "Gear Down Off (GDM)"
                },
            );
            if let Some(pd) = ch.power_down_en {
                let mode = ch.power_down_mode.as_deref().unwrap_or("");
                if pd && !mode.is_empty() {
                    muted_pill(ui, &format!("Power Down On ({mode})"));
                } else {
                    muted_pill(
                        ui,
                        if pd {
                            "Power Down On (PD)"
                        } else {
                            "Power Down Off (PD)"
                        },
                    );
                }
            }
            if let Some(ref rf) = ch.refresh_mode {
                muted_pill(ui, rf);
            }
            if let Some(bgs) = ch.bank_group_swap {
                muted_pill(
                    ui,
                    if bgs {
                        "Bank Swap On (BGS)"
                    } else {
                        "Bank Swap Off (BGS)"
                    },
                );
            }
            muted_pill(ui, if ch.ecc_enabled { "ECC On" } else { "ECC Off" });
        }
    });

    let a = &snap.aod_summary;
    let c = &snap.clocks;
    let has_volts = a.mem_vddio_mv.is_some()
        || a.mem_vddq_mv.is_some()
        || a.mem_vpp_mv.is_some()
        || a.apu_vddio_mv.is_some()
        || c.vddcr_soc_v.is_some()
        || c.cldo_vddp_v.is_some();
    if has_volts {
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if let Some(v) = a.mem_vddio_mv {
                muted_pill(ui, &format!("VDDIO {:.3} V", v as f32 / 1000.0));
            }
            if let Some(v) = a.mem_vddq_mv {
                muted_pill(ui, &format!("VDDQ {:.3} V", v as f32 / 1000.0));
            }
            if let Some(v) = a.mem_vpp_mv {
                muted_pill(ui, &format!("VPP {:.3} V", v as f32 / 1000.0));
            }
            if let Some(v) = a.apu_vddio_mv {
                muted_pill(ui, &format!("APU VDDIO {:.3} V", v as f32 / 1000.0));
            }
            if let Some(v) = c.vddcr_soc_v {
                muted_pill(ui, &format!("VDDCR_SOC {v:.3} V"));
            }
            if let Some(v) = c.cldo_vddp_v {
                muted_pill(ui, &format!("VDDP {v:.3} V"));
            } else if let Some(v) = a.vddp_mv {
                muted_pill(ui, &format!("VDDP {:.3} V", v as f32 / 1000.0));
            }
        });
    }
}

/// Tab 3 (`Ctrl+3`): Memory Timings, SPD/SMBIOS, and BIOS AOD / Controller SMN Editor.
pub fn render_memory_page(app: &mut ZensmuApp, ui: &mut Ui, ctx: &egui::Context) {
    render_tab_header(
        ui,
        "Memory Timings & SPD",
        "Inspect active UMC DRAM timings across channels, chip selects, P-states, SPD profiles, and edit via AOD/SMN.",
    );
    render_memory_section(app, ui, ctx);
}

fn render_memory_section(app: &mut ZensmuApp, ui: &mut Ui, ctx: &egui::Context) {
    let busy = app.runner.is_busy();

    collapsible_card(
        ui,
        "mem_overview_card",
        "Memory Overview & Clocks",
        true,
        |ui| {
            split_or_wrap_row(
                ui,
                "memory_overview_hdr",
                |ui| {
                    ui.label(
                        RichText::new("Clocks, command rate, voltages & UMC flags")
                            .small()
                            .color(TEXT_MUTED),
                    );
                },
                |ui| {
                    if ui
                        .add_enabled(!busy, egui::Button::new("Refresh Memory & SPD"))
                        .on_hover_text(
                            "Read UMC SMN registers, DMI Type 17, SPD EEPROMs, and ACPI AOD",
                        )
                        .clicked()
                    {
                        app.dispatch_cli(CliAction::MemoryGet, ctx);
                    }
                },
            );

            let Some(snap) = app.memory_snapshot.clone() else {
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "No memory snapshot loaded yet — click 'Refresh Memory & SPD' above.",
                    )
                    .color(TEXT_MUTED),
                );
                return;
            };

            ui.add_space(8.0);
            render_memory_summary_pills(ui, &snap, true);
        },
    );

    let Some(snap) = app.memory_snapshot.clone() else {
        return;
    };

    // Active UMC Timings Card (ZenTimings single-channel or all-channels side by side + optional JEDEC Stock)
    if !snap.umc_channels.is_empty() {
        ui.add_space(12.0);
        let all_chs = &snap.umc_channels;
        let ref_profile = snap.reference_profile();
        let ref_label = ref_profile.as_ref().map(|(l, _)| l.as_str());
        let jedec_stock = ref_profile.as_ref().map(|(_, p)| p);
        let selected_idx = app.mem_channel_idx.map(|i| i.min(all_chs.len() - 1));
        let ch_list = match selected_idx {
            Some(i) => &all_chs[i..=i],
            None => &all_chs[..],
        };
        let card_title = match selected_idx {
            Some(i) => format!(
                "Active Memory Timings — Ch {} (UMC{})",
                (b'A' + all_chs[i].channel as u8) as char,
                all_chs[i].channel
            ),
            None => format!("Active Memory Timings (UMC · {} Channel(s))", all_chs.len()),
        };

        collapsible_card(ui, "mem_timings_card", card_title, true, |ui| {
            if all_chs.len() > 1 {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Channel:").small().color(TEXT_MUTED));
                    for (idx, ch) in all_chs.iter().enumerate() {
                        let label = format!("Ch {}", (b'A' + ch.channel as u8) as char);
                        ui.selectable_value(&mut app.mem_channel_idx, Some(idx), label);
                    }
                    ui.selectable_value(&mut app.mem_channel_idx, None, "All");
                });
                ui.add_space(6.0);
            }
            if let Some(p) = jedec_stock {
                muted_pill(
                    ui,
                    &format!(
                        "Stock (JEDEC): {} ({}-{}-{}-{})",
                        p.name, p.tcl, p.trcd, p.trp, p.tras
                    ),
                );
                ui.add_space(6.0);
            }
            for insight in snap.topology_insights() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!("{}:", insight.label))
                            .small()
                            .color(TEXT_MUTED),
                    );
                    if insight.is_mixed {
                        tinted_pill(ui, &insight.headline, ACCENT_AMBER, PILL_ALPHA_AMBER);
                    } else {
                        ui.label(RichText::new(&insight.headline).small().strong());
                    }
                    if !insight.detail.is_empty() {
                        ui.label(RichText::new(&insight.detail).small().monospace().color(
                            if insight.is_mixed {
                                TEXT_PRIMARY
                            } else {
                                ACCENT_CYAN
                            },
                        ));
                    }
                });
                ui.add_space(4.0);
            }

            let fmt_with_ns = zensmu_core::ops::memory::format_cycles_ns;

            let rows: Vec<(&str, Vec<String>, Option<String>)> = vec![
                (
                    "MCLK / Data Rate",
                    ch_list
                        .iter()
                        .map(|c| format!("{:.0} MHz / {} MT/s", c.mclk_mhz, c.data_rate_mts))
                        .collect(),
                    jedec_stock.map(|p| format!("{:.0} / {}", p.mclk_mhz, p.data_rate_mts)),
                ),
                (
                    "tCL",
                    ch_list
                        .iter()
                        .map(|c| fmt_with_ns(c.tcl, c.mclk_mhz))
                        .collect(),
                    jedec_stock.map(|p| p.tcl.to_string()),
                ),
                (
                    "tRCDRD / tRCDWR",
                    ch_list
                        .iter()
                        .map(|c| format!("{} / {}", c.trcd_rd, c.trcd_wr))
                        .collect(),
                    jedec_stock.map(|p| p.trcd.to_string()),
                ),
                (
                    "tRP / tRPpb",
                    ch_list
                        .iter()
                        .map(|c| match c.trp_pb {
                            Some(pb) => format!("{} / {pb}", fmt_with_ns(c.trp, c.mclk_mhz)),
                            None => fmt_with_ns(c.trp, c.mclk_mhz),
                        })
                        .collect(),
                    jedec_stock.map(|p| p.trp.to_string()),
                ),
                (
                    "tRAS",
                    ch_list
                        .iter()
                        .map(|c| fmt_with_ns(c.tras, c.mclk_mhz))
                        .collect(),
                    jedec_stock.map(|p| p.tras.to_string()),
                ),
                (
                    "tRC / tRCpb",
                    ch_list
                        .iter()
                        .map(|c| match c.trc_pb {
                            Some(pb) => format!("{} / {pb}", fmt_with_ns(c.trc, c.mclk_mhz)),
                            None => fmt_with_ns(c.trc, c.mclk_mhz),
                        })
                        .collect(),
                    jedec_stock.and_then(|p| p.trc.map(|v| v.to_string())),
                ),
                (
                    "tRRDS / tRRDL",
                    ch_list
                        .iter()
                        .map(|c| format!("{} / {}", c.trrds, c.trrdl))
                        .collect(),
                    None,
                ),
                (
                    "tFAW",
                    ch_list.iter().map(|c| c.tfaw.to_string()).collect(),
                    None,
                ),
                (
                    "tWTRS / tWTRL",
                    ch_list
                        .iter()
                        .map(|c| format!("{} / {}", c.twtrs, c.twtrl))
                        .collect(),
                    None,
                ),
                (
                    "tWR",
                    ch_list.iter().map(|c| c.twr.to_string()).collect(),
                    jedec_stock.and_then(|p| p.twr.map(|v| v.to_string())),
                ),
                (
                    "tRTP / tCWL",
                    ch_list
                        .iter()
                        .map(|c| format!("{} / {}", c.trtp, c.tcwl))
                        .collect(),
                    None,
                ),
                (
                    "tREFI",
                    ch_list
                        .iter()
                        .map(|c| match c.trefi_ns {
                            Some(ns) => format!("{} ({:.2} µs)", c.trefi, ns as f32 / 1000.0),
                            None => c.trefi.to_string(),
                        })
                        .collect(),
                    None,
                ),
                (
                    "tRFC1",
                    ch_list
                        .iter()
                        .map(|c| match c.trfc1_ns {
                            Some(ns) => format!("{} ({ns:.0} ns)", c.trfc1),
                            None => c.trfc1.to_string(),
                        })
                        .collect(),
                    jedec_stock.and_then(|p| p.trfc1.map(|v| v.to_string())),
                ),
                (
                    "tRFC2 / tRFCsb",
                    ch_list
                        .iter()
                        .map(|c| {
                            format!(
                                "{} / {}",
                                c.trfc2.map(|v| v.to_string()).unwrap_or_else(|| "—".into()),
                                c.trfcsb_or_4
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "—".into()),
                            )
                        })
                        .collect(),
                    jedec_stock.map(|p| {
                        format!(
                            "{} / {}",
                            p.trfc2.map(|v| v.to_string()).unwrap_or_else(|| "—".into()),
                            p.trfc_sb_or_4
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "—".into()),
                        )
                    }),
                ),
                (
                    "tRDRD SCL/SC/SD/DD",
                    ch_list
                        .iter()
                        .map(|c| {
                            format!("{}/{}/{}/{}", c.trdrdscl, c.trdrdsc, c.trdrdsd, c.trdrddd)
                        })
                        .collect(),
                    None,
                ),
                (
                    "tWRWR SCL/SC/SD/DD",
                    ch_list
                        .iter()
                        .map(|c| {
                            format!("{}/{}/{}/{}", c.twrwrscl, c.twrwrsc, c.twrwrsd, c.twrwrdd)
                        })
                        .collect(),
                    None,
                ),
                (
                    "tWRRD / tRDWR",
                    ch_list
                        .iter()
                        .map(|c| format!("{} / {}", c.twrrd, c.trdwr))
                        .collect(),
                    None,
                ),
                (
                    "tCKE / tXP / tMOD",
                    ch_list
                        .iter()
                        .map(|c| {
                            format!(
                                "{} / {} / {}",
                                c.tcke,
                                c.txp.map(|v| v.to_string()).unwrap_or_else(|| "—".into()),
                                c.tmod.map(|v| v.to_string()).unwrap_or_else(|| "—".into()),
                            )
                        })
                        .collect(),
                    None,
                ),
                (
                    "tMRD / MRDPDA / MODPDA",
                    ch_list
                        .iter()
                        .map(|c| {
                            format!(
                                "{} / {} / {}",
                                c.tmrd.map(|v| v.to_string()).unwrap_or_else(|| "—".into()),
                                c.tmrd_pda
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "—".into()),
                                c.tmod_pda
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "—".into()),
                            )
                        })
                        .collect(),
                    None,
                ),
                (
                    "tSTAG / sb / CACSH / CPDED",
                    ch_list
                        .iter()
                        .map(|c| {
                            format!(
                                "{}/{}/{}/{}",
                                c.tstag.map(|v| v.to_string()).unwrap_or_else(|| "—".into()),
                                c.tstagsb
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "—".into()),
                                c.tcacsh
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "—".into()),
                                c.tcpded
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "—".into()),
                            )
                        })
                        .collect(),
                    None,
                ),
                (
                    "RDDATA / WRL / RDL / WRD",
                    ch_list
                        .iter()
                        .map(|c| {
                            format!(
                                "{}/{}/{}/{}",
                                c.rddata_en
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "—".into()),
                                c.tphywrl
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "—".into()),
                                c.tphyrdl
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "—".into()),
                                c.tphywrd
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "—".into()),
                            )
                        })
                        .collect(),
                    None,
                ),
                (
                    "RDPRE/POST WRPRE/POST",
                    ch_list
                        .iter()
                        .map(|c| {
                            format!(
                                "{}/{}/{}/{}",
                                c.trdpre
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "—".into()),
                                c.trdpost
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "—".into()),
                                c.twrpre
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "—".into()),
                                c.twrpost
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "—".into()),
                            )
                        })
                        .collect(),
                    None,
                ),
                (
                    "Nitro Ctrl/Tx/Rx",
                    ch_list
                        .iter()
                        .map(|c| {
                            format!(
                                "{}/{}/{}",
                                c.nitro_ctrl_line
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "—".into()),
                                c.nitro_tx_data
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "—".into()),
                                c.nitro_rx_data
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "—".into()),
                            )
                        })
                        .collect(),
                    None,
                ),
            ];

            let col_count = 1 + ch_list.len() + usize::from(jedec_stock.is_some());
            egui::ScrollArea::horizontal()
                .id_salt("umc_timings_grid_scroll")
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    egui::Grid::new("umc_timings_grid")
                        .num_columns(col_count)
                        .striped(true)
                        .spacing([18.0, 6.0])
                        .show(ui, |ui| {
                            let mut headers: Vec<String> = vec!["Timing".into()];
                            for c in ch_list {
                                headers.push(format!(
                                    "Ch {} (UMC{} · P{})",
                                    (b'A' + c.channel as u8) as char,
                                    c.channel,
                                    c.pstate
                                ));
                            }
                            if let Some(lbl) = ref_label {
                                headers.push(lbl.into());
                            }
                            let hdr_refs: Vec<&str> = headers.iter().map(String::as_str).collect();
                            grid_header_row(ui, &hdr_refs);

                            for (name, vals, stock) in rows {
                                ui.label(RichText::new(name).color(TEXT_MUTED));
                                let first = vals.first().cloned().unwrap_or_default();
                                let any_diff = vals.iter().any(|v| v != &first);
                                for v in vals {
                                    let color = if any_diff && v != first {
                                        ACCENT_AMBER
                                    } else {
                                        TEXT_PRIMARY
                                    };
                                    ui.label(RichText::new(v).monospace().strong().color(color));
                                }
                                if jedec_stock.is_some() {
                                    ui.label(
                                        RichText::new(stock.as_deref().unwrap_or("—"))
                                            .monospace()
                                            .color(ACCENT_CYAN),
                                    );
                                }
                                ui.end_row();
                            }
                        });
                });

            let aod = &snap.aod_summary;
            let fmt_opt = |v: Option<u32>| v.map(|x| x.to_string()).unwrap_or_else(|| "—".into());
            let odt_items: Vec<(&str, String)> = vec![
                ("ProcODT", fmt_opt(aod.proc_odt)),
                (
                    "RttNom",
                    if aod.rtt_nom_wr.is_some() || aod.rtt_nom_rd.is_some() {
                        format!(
                            "Wr {} / Rd {}",
                            fmt_opt(aod.rtt_nom_wr),
                            fmt_opt(aod.rtt_nom_rd)
                        )
                    } else {
                        fmt_opt(aod.rtt_nom)
                    },
                ),
                ("RttWr", fmt_opt(aod.rtt_wr)),
                ("RttPark", fmt_opt(aod.rtt_park)),
                ("RttParkDqs", fmt_opt(aod.rtt_park_dqs)),
                ("ProcDataDrv", fmt_opt(aod.proc_data_drv)),
                ("DramDataDrv", fmt_opt(aod.dram_data_drv)),
                ("CAD ClkDrv", fmt_opt(aod.cad_clk_drv)),
                ("CAD AddrCmdDrv", fmt_opt(aod.cad_addr_cmd_drv)),
                ("CAD CsOdtDrv", fmt_opt(aod.cad_cs_odt_drv)),
                ("CAD CkeDrv", fmt_opt(aod.cad_cke_drv)),
            ];
            ui.add_space(10.0);
            ui.label(
                RichText::new("Resistances & ODT (ProcODT / Rtt / CAD_BUS)")
                    .small()
                    .strong()
                    .color(ACCENT_CYAN),
            );
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                for (label, val) in &odt_items {
                    let color = if val == "—" {
                        TEXT_MUTED
                    } else {
                        ACCENT_EMERALD
                    };
                    tinted_pill(
                        ui,
                        &format!("{label}: {val}"),
                        color,
                        if val == "—" { 18 } else { PILL_ALPHA_EMERALD },
                    );
                }
            });

            if ch_list.iter().any(|c| c.cs_timings.len() > 1)
                || ch_list.first().is_some_and(|c| c.pstates.len() > 1)
            {
                ui.add_space(8.0);
                for c in ch_list {
                    if c.cs_timings.len() > 1 {
                        let summary: Vec<String> = c
                            .cs_timings
                            .iter()
                            .map(|cs| {
                                format!(
                                    "DIMM {} Rank {} (CS{})={}/{}/{}",
                                    cs.dimm,
                                    cs.cs,
                                    cs.cs,
                                    cs.trfc1,
                                    cs.trfc2
                                        .map(|v| v.to_string())
                                        .unwrap_or_else(|| "-".into()),
                                    cs.trfcsb_or_4
                                        .map(|v| v.to_string())
                                        .unwrap_or_else(|| "-".into()),
                                )
                            })
                            .collect();
                        ui.label(
                            RichText::new(format!(
                                "Ch {} (UMC{}) Per-Rank Refresh: {}",
                                (b'A' + c.channel as u8) as char,
                                c.channel,
                                summary.join(" · ")
                            ))
                            .small()
                            .monospace()
                            .color(TEXT_MUTED),
                        );
                    }
                }
                if let Some(ch0) = ch_list.first().filter(|c| c.pstates.len() > 1) {
                    let ps_str: Vec<String> = ch0
                        .pstates
                        .iter()
                        .map(|p| {
                            format!(
                                "P{} {:.0}MHz ({}-{}-{}-{})",
                                p.pstate, p.mclk_mhz, p.tcl, p.trcd_rd, p.trp, p.tras
                            )
                        })
                        .collect();
                    ui.label(
                        RichText::new(format!("Memory P-States: {}", ps_str.join(" · ")))
                            .small()
                            .monospace()
                            .color(TEXT_MUTED),
                    );
                }
            }
        });
    }

    // SMBIOS & SPD Card
    if !snap.smbios_slots.is_empty() || !snap.spd_modules.is_empty() {
        ui.add_space(12.0);
        collapsible_card(
            ui,
            "mem_slots_spd_card",
            "Memory Slots (SMBIOS Type 17) & Factory Profiles (SPD)",
            true,
            |ui| {
                if !snap.smbios_slots.is_empty() {
                    egui::ScrollArea::horizontal()
                        .id_salt("smbios_slots_scroll")
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            egui::Grid::new("smbios_slots_grid")
                                .num_columns(5)
                                .striped(true)
                                .spacing([14.0, 5.0])
                                .show(ui, |ui| {
                                    grid_header_row(
                                        ui,
                                        &[
                                            "Slot",
                                            "Capacity",
                                            "Active Speed",
                                            "Manufacturer",
                                            "Part Number / PMIC",
                                        ],
                                    );
                                    for s in &snap.smbios_slots {
                                        let slot_label = if !s.bank_locator.is_empty()
                                            && !s
                                                .bank_locator
                                                .eq_ignore_ascii_case(&s.device_locator)
                                        {
                                            format!("{} / {}", s.bank_locator, s.device_locator)
                                        } else {
                                            s.device_locator.clone()
                                        };
                                        ui.label(RichText::new(slot_label).monospace());
                                        if s.is_populated() {
                                            let rank = s
                                                .rank
                                                .map(|r| format!(" ({r}R)"))
                                                .unwrap_or_default();
                                            ui.label(format!(
                                                "{} GiB {}{rank}",
                                                s.size_mb / 1024,
                                                s.memory_type
                                            ));
                                            let spd = match (s.configured_speed_mts, s.speed_mts) {
                                                (Some(c), Some(r)) if r != c => {
                                                    format!("{c} MT/s (rated {r})")
                                                }
                                                (Some(c), _) => format!("{c} MT/s"),
                                                (None, Some(r)) => format!("{r} MT/s"),
                                                (None, None) => "—".into(),
                                            };
                                            ui.label(RichText::new(spd).monospace());
                                            ui.label(if s.manufacturer.is_empty() {
                                                "—"
                                            } else {
                                                &s.manufacturer
                                            });
                                            let pmic = s
                                                .pmic_vendor
                                                .as_deref()
                                                .map(|p| format!(" (PMIC {p})"))
                                                .unwrap_or_default();
                                            let pn_text = if s.part_number.is_empty() {
                                                "—".to_string()
                                            } else {
                                                format!("{}{pmic}", s.part_number)
                                            };
                                            ui.label(RichText::new(pn_text).monospace());
                                        } else {
                                            ui.label(RichText::new("Empty").color(TEXT_MUTED));
                                            ui.label(RichText::new("—").color(TEXT_MUTED));
                                            ui.label(RichText::new("—").color(TEXT_MUTED));
                                            ui.label(RichText::new("—").color(TEXT_MUTED));
                                        }
                                        ui.end_row();
                                    }
                                });
                        });
                }

                if !snap.spd_modules.is_empty() {
                    ui.add_space(8.0);
                    for m in &snap.spd_modules {
                        let temp = m.temp_c.map(|t| format!(" · {t:.1}°C")).unwrap_or_default();
                        ui.label(
                            RichText::new(format!(
                                "{} [{}] — {} {}{temp}",
                                m.slot,
                                m.source,
                                m.vendor.as_deref().unwrap_or("Unknown"),
                                m.part_number
                            ))
                            .strong(),
                        );
                        if let Some(meta) = zensmu_core::ops::memory::format_spd_meta_line(m) {
                            ui.label(RichText::new(format!("  {meta}")).small().color(TEXT_MUTED));
                        }
                        for p in &m.profiles {
                            ui.label(
                                RichText::new(format!(
                                    "  • {}",
                                    zensmu_core::ops::memory::format_spd_profile_line(p)
                                ))
                                .small()
                                .monospace(),
                            );
                        }
                    }
                } else {
                    ui.add_space(4.0);
                    for note in &snap.notes {
                        ui.label(RichText::new(note).small().color(TEXT_MUTED));
                    }
                }
            },
        );
    }

    // Sectioned AOD + Direct Per-Channel / Per-CS SMN Editor Card
    ui.add_space(12.0);
    collapsible_card(
        ui,
        "mem_editor_card",
        "Edit Memory Timings & Voltages (Sectioned BIOS & Controller)",
        true,
        |ui| {
            split_or_wrap_row(
                ui,
                "mem_edit_hdr",
                |ui| {
                    ui.label(
                        RichText::new(
                            "Stage changes: AOD WMI (global BIOS), Direct SMN All Channels, or UMC channels & CS.",
                        )
                        .small()
                        .color(TEXT_MUTED),
                    );
                },
                |ui| {
                    ui.label(RichText::new("Filter:").small().color(TEXT_MUTED));
                    ui.add(
                        egui::TextEdit::singleline(&mut app.memory_editor.filter)
                            .desired_width(140.0)
                            .hint_text("e.g. tcl, vdd, rfc"),
                    );
                },
            );
            ui.add_space(8.0);

            let filter_lc = app.memory_editor.filter.trim().to_ascii_lowercase();
            let all_aod = snap
                .aod
                .as_ref()
                .map(|a| a.parameters.as_slice())
                .unwrap_or(&[]);
            let aod_writable: Vec<_> = all_aod.iter().filter(|p| p.is_writable()).collect();
            let aod_readonly: Vec<_> = all_aod.iter().filter(|p| !p.is_writable()).collect();

            // Section 1: ACPI AOD WMI (Global BIOS — collapsed by default)
            if !aod_writable.is_empty() {
                let mut body_ui = |ui: &mut Ui| {
                    egui::ScrollArea::horizontal()
                        .id_salt("aod_sec_hscroll")
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("aod_sec_vscroll")
                                .max_height(240.0)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    egui::Grid::new("aod_sec_grid")
                                        .num_columns(5)
                                        .striped(true)
                                        .spacing([12.0, 5.0])
                                        .show(ui, |ui| {
                                            grid_header_row(
                                                ui,
                                                &[
                                                    "BIOS Setting",
                                                    "Live",
                                                    "Bounds / Options",
                                                    "Target",
                                                    "Action",
                                                ],
                                            );
                                            for p in &aod_writable {
                                                let label = p.display_name();
                                                if !filter_lc.is_empty()
                                                    && !label
                                                        .to_ascii_lowercase()
                                                        .contains(&filter_lc)
                                                    && !p
                                                        .name
                                                        .to_ascii_lowercase()
                                                        .contains(&filter_lc)
                                                {
                                                    continue;
                                                }
                                                let b_str = match &p.bounds {
                                                    AodBounds::Range { min, max, step } => {
                                                        format!("{min}..={max} (step {step})")
                                                    }
                                                    AodBounds::Discrete { options } => {
                                                        let shown = options
                                                            .iter()
                                                            .take(5)
                                                            .map(|v| v.to_string())
                                                            .collect::<Vec<_>>()
                                                            .join(",");
                                                        if options.len() > 5 {
                                                            format!(
                                                                "[{shown},..] ({})",
                                                                options.len()
                                                            )
                                                        } else {
                                                            format!("[{shown}]")
                                                        }
                                                    }
                                                };
                                                render_memory_edit_row(
                                                    ui,
                                                    label,
                                                    Some(&format!(
                                                        "{} (AOD 0x{:08X})",
                                                        p.name, p.id
                                                    )),
                                                    p.current,
                                                    &b_str,
                                                    &format!("aod:{}", p.name),
                                                    &p.name,
                                                    &mut app.memory_editor.drafts,
                                                    &mut app.memory_editor.aod_staged,
                                                );
                                            }
                                        });
                                });
                        });
                    if !aod_readonly.is_empty() {
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new("Read-Only BIOS Caps:")
                                    .small()
                                    .color(TEXT_MUTED),
                            );
                            for p in &aod_readonly {
                                muted_pill(ui, &format!("{}: {}", p.name, p.current));
                            }
                        });
                    }
                };
                egui::CollapsingHeader::new(
                    RichText::new(format!(
                        "BIOS Settings — Global (ACPI AOD WMI · {})",
                        aod_writable.len()
                    ))
                    .strong(),
                )
                .default_open(false)
                .show(ui, |ui| body_ui(ui));
                ui.add_space(6.0);
            }

            // Section 2: Direct SMN — All Channels (Sync) & Per-Channel (guarded by DramType confirmation)
            if let Some(ref reason) = snap.direct_smn_named_blocked_reason {
                ui.label(
                    RichText::new(format!("⚠ Named Direct SMN editors hidden: {reason}"))
                        .small()
                        .color(ACCENT_AMBER),
                );
                ui.add_space(6.0);
            } else if let Some(ch0) = snap.umc_channels.first() {
                let fields = umc_editable_fields(ch0.dram_type);
                egui::CollapsingHeader::new(
                    RichText::new(format!(
                        "Controller Registers — All Channels Sync (UMC SMN · {} ch · {} fields)",
                        snap.umc_channels.len(),
                        fields.len()
                    ))
                    .strong(),
                )
                .default_open(false)
                .show(ui, |ui| {
                    render_smn_section_grid(
                        ui,
                        "smn_all_ch",
                        None,
                        ch0,
                        &fields,
                        false,
                        &filter_lc,
                        &mut app.memory_editor.drafts,
                        &mut app.memory_editor.smn_staged,
                    );
                });
                ui.add_space(6.0);

                // Sections 3..N: Per-Channel Direct UMC SMN (with Per-CS refresh rows!)
                for ch in &snap.umc_channels {
                    let ch_letter = (b'A' + ch.channel as u8) as char;
                    let ch_fields = umc_editable_fields(ch.dram_type);
                    egui::CollapsingHeader::new(
                        RichText::new(format!(
                            "Controller Registers — Ch {ch_letter} (UMC{} SMN · P{} · {} MT/s)",
                            ch.channel, ch.pstate, ch.data_rate_mts
                        ))
                        .strong(),
                    )
                    .default_open(false)
                    .show(ui, |ui| {
                        render_smn_section_grid(
                            ui,
                            &format!("smn_ch_{}", ch.channel),
                            Some(ch.channel),
                            ch,
                            &ch_fields,
                            true,
                            &filter_lc,
                            &mut app.memory_editor.drafts,
                            &mut app.memory_editor.smn_staged,
                        );
                    });
                    ui.add_space(6.0);
                }
            }

            // Raw controller register (SMN) section
            egui::CollapsingHeader::new(
                RichText::new("Controller Registers — Raw Address (UMC SMN 0x50xxx)").strong(),
            )
            .default_open(false)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Register Addr (SMN):");
                    ui.add(
                        egui::TextEdit::singleline(&mut app.memory_editor.raw_addr_input)
                            .desired_width(110.0)
                            .hint_text("0x00050230"),
                    );
                    ui.label("Value:");
                    ui.add(
                        egui::TextEdit::singleline(&mut app.memory_editor.raw_val_input)
                            .desired_width(110.0)
                            .hint_text("dec or 0x.."),
                    );
                    let raw_ok = app
                        .memory_editor
                        .raw_addr_input
                        .trim()
                        .to_ascii_lowercase()
                        .starts_with("0x")
                        && parse_u32_dec_or_hex(&app.memory_editor.raw_val_input).is_some();
                    if ui
                        .add_enabled(raw_ok, egui::Button::new("Stage Raw Reg"))
                        .clicked()
                    {
                        if let Some(val) = parse_u32_dec_or_hex(&app.memory_editor.raw_val_input) {
                            let addr_key = app.memory_editor.raw_addr_input.trim().to_string();
                            stage_pair(&mut app.memory_editor.smn_staged, addr_key, val);
                        }
                    }
                });
            });

            // Unified Staged Batch & Apply
            let has_staged = !app.memory_editor.aod_staged.is_empty()
                || !app.memory_editor.smn_staged.is_empty();
            if has_staged {
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Staged:").small().strong());
                    let mut rm_aod = None;
                    for (i, (k, v)) in app.memory_editor.aod_staged.iter().enumerate() {
                        if ui.small_button(format!("BIOS (AOD) {k}={v} ×")).clicked() {
                            rm_aod = Some(i);
                        }
                    }
                    if let Some(i) = rm_aod {
                        app.memory_editor.aod_staged.remove(i);
                    }
                    let mut rm_smn = None;
                    for (i, (k, v)) in app.memory_editor.smn_staged.iter().enumerate() {
                        if ui.small_button(format!("Reg (SMN) {k}={v} ×")).clicked() {
                            rm_smn = Some(i);
                        }
                    }
                    if let Some(i) = rm_smn {
                        app.memory_editor.smn_staged.remove(i);
                    }
                    if ui.small_button("Clear All").clicked() {
                        app.memory_editor.aod_staged.clear();
                        app.memory_editor.smn_staged.clear();
                    }
                });
            }

            ui.add_space(8.0);
            if ui
                .add_enabled(
                    !busy && has_staged,
                    cta_button("Preview (Dry-Run) & Apply Memory Changes", CTA_CRIMSON),
                )
                .clicked()
            {
                let aod = (!app.memory_editor.aod_staged.is_empty()).then(|| MemorySetRequest {
                    updates: app.memory_editor.aod_staged.clone(),
                    direct_smn: false,
                    ..Default::default()
                });
                let smn = (!app.memory_editor.smn_staged.is_empty()).then(|| MemorySetRequest {
                    updates: app.memory_editor.smn_staged.clone(),
                    direct_smn: true,
                    ..Default::default()
                });
                if aod.is_none() && smn.is_none() {
                    app.set_toast(ToastLevel::Info, "Stage at least one memory edit first.");
                } else {
                    app.dispatch_cli(
                        CliAction::MemorySet {
                            aod,
                            smn,
                            dry_run: true,
                        },
                        ctx,
                    );
                }
            }
        },
    );
}

#[allow(clippy::too_many_arguments)]
fn render_memory_edit_row(
    ui: &mut Ui,
    label: &str,
    hover_text: Option<&str>,
    live: u32,
    bounds_label: &str,
    draft_key: &str,
    stage_key: &str,
    drafts: &mut std::collections::BTreeMap<String, String>,
    staged: &mut Vec<(String, u32)>,
) {
    let draft = drafts
        .entry(draft_key.to_string())
        .or_insert_with(|| live.to_string());
    let staged_val = staged
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(stage_key))
        .map(|(_, v)| *v);
    let mem_help = zensmu_core::help::memory_param_help(stage_key);
    let mut lbl = ui
        .label(RichText::new(label).monospace())
        .on_hover_text(match hover_text {
            Some(ht) => format!("{ht}\n{mem_help}"),
            None => mem_help.to_string(),
        });
    let edit_resp = ui.add(egui::TextEdit::singleline(draft).desired_width(72.0));
    let edit_resp = edit_resp.on_hover_text(mem_help);
    if lbl.hovered() || edit_resp.hovered() || edit_resp.has_focus() {
        crate::views::widgets::set_bios_help(ui, label, mem_help);
    }
    let _ = &mut lbl;
    ui.label(
        RichText::new(match staged_val {
            Some(sv) => format!("{live} -> {sv}"),
            None => live.to_string(),
        })
        .monospace()
        .color(if staged_val.is_some() {
            ACCENT_AMBER
        } else {
            ACCENT_CYAN
        }),
    );
    ui.label(RichText::new(bounds_label).small().color(TEXT_MUTED));
    let parsed = parse_u32_dec_or_hex(draft);
    if ui
        .add_enabled(parsed.is_some(), egui::Button::new("Stage"))
        .clicked()
    {
        if let Some(v) = parsed {
            stage_pair(staged, stage_key.to_string(), v);
        }
    }
    ui.end_row();
}

#[allow(clippy::too_many_arguments)]
fn render_smn_section_grid(
    ui: &mut Ui,
    salt: &str,
    channel: Option<u32>,
    ch: &zensmu_core::ops::memory::UmcChannelTimings,
    fields: &[zensmu_core::ops::memory::UmcFieldLoc],
    include_per_cs: bool,
    filter_lc: &str,
    drafts: &mut std::collections::BTreeMap<String, String>,
    smn_staged: &mut Vec<(String, u32)>,
) {
    let prefix = channel.map(|c| format!("umc{c}:")).unwrap_or_default();
    egui::ScrollArea::horizontal()
        .id_salt(format!("{salt}_h"))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(format!("{salt}_v"))
                .max_height(220.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    egui::Grid::new(format!("{salt}_grid"))
                        .num_columns(5)
                        .striped(true)
                        .spacing([12.0, 5.0])
                        .show(ui, |ui| {
                            grid_header_row(
                                ui,
                                &["Register Field", "Live", "Range (SMN)", "Target", "Action"],
                            );
                            for loc in fields {
                                if !filter_lc.is_empty()
                                    && !loc.canonical.to_ascii_lowercase().contains(filter_lc)
                                {
                                    continue;
                                }
                                let scoped_key = format!("{prefix}{}", loc.canonical);
                                let bounds_lbl = format!(
                                    "0..={} [0x{:X}]",
                                    loc.max_val(),
                                    loc.reg_offset & 0xFFF
                                );
                                render_memory_edit_row(
                                    ui,
                                    loc.canonical,
                                    None,
                                    loc.read_from(ch),
                                    &bounds_lbl,
                                    &format!("{salt}:{scoped_key}"),
                                    &scoped_key,
                                    drafts,
                                    smn_staged,
                                );
                            }

                            if include_per_cs {
                                for cs in &ch.cs_timings {
                                    let rfc_max = if ch.dram_type.is_ddr5_family() {
                                        65535u32
                                    } else {
                                        2047u32
                                    };
                                    let label = format!(
                                        "DIMM {} Rank {} (CS{}) tRFC1",
                                        cs.dimm, cs.cs, cs.cs
                                    );
                                    if !filter_lc.is_empty()
                                        && !label.to_ascii_lowercase().contains(filter_lc)
                                    {
                                        continue;
                                    }
                                    let scoped_key = format!("{prefix}cs{}:tRFC1", cs.cs);
                                    let bounds_lbl =
                                        format!("0..={rfc_max} [0x{:X}]", 0x260 + cs.cs * 4);
                                    render_memory_edit_row(
                                        ui,
                                        &label,
                                        None,
                                        cs.trfc1,
                                        &bounds_lbl,
                                        &format!("{salt}:{scoped_key}"),
                                        &scoped_key,
                                        drafts,
                                        smn_staged,
                                    );
                                }
                            }
                        });
                });
        });
}

fn stage_pair(list: &mut Vec<(String, u32)>, key: String, val: u32) {
    if let Some(existing) = list.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(&key)) {
        existing.1 = val;
    } else {
        list.push((key, val));
    }
}

fn parse_u32_dec_or_hex(raw: &str) -> Option<u32> {
    let s = raw.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else {
        s.parse::<u32>().ok()
    }
}
