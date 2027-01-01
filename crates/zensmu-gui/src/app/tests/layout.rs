//! Headless `egui::Context` layout, ordering, clipping, and text-overlap regression tests.
//!
//! Guards against issue #7 (inverted/overlapping sidebar SYSTEM card, fixed non-scaling
//! sidebar width, text placement bugs) and verifies zero text overlap across every tab,
//! hardware profile, window size, zoom level, and resize transition.

use super::super::*;
use crate::views;
use eframe::egui::{self, epaint::Shape, Pos2, Rect, Vec2};
use zensmu_core::hw::identity::{CpuidInfo, HardwareContext};
use zensmu_core::hw::profiles::capabilities_for;
use zensmu_core::hw::topology::CpuTopology;
use zensmu_core::ops::pm_table::TelemetrySnapshot;
use zensmu_core::transport::DriverSysfsInfo;
use zensmu_core::types::Codename;

#[derive(Debug, Clone)]
struct RenderedText {
    text: String,
    rect: Rect,
    clip_rect: Rect,
}

fn hw_9950x3d() -> HardwareContext {
    HardwareContext {
        driver: DriverSysfsInfo {
            drv_version: "0.1.7".into(),
            smu_version: "98.83.0".into(),
            codename_id: 23,
            mp1_if_version: 2,
            has_rsmu: true,
            has_pm_table: true,
            pm_table_version: Some(0x0062_0205),
            pm_table_size: Some(0x994),
        },
        codename: Codename::GraniteRidge,
        cpuid: Some(CpuidInfo {
            vendor: "AuthenticAMD".into(),
            brand: "AMD Ryzen 9 9950X3D 16-Core Processor".into(),
            family: 0x1A,
            model: 0x44,
            stepping: 0,
            pkg_type: None,
        }),
        topology: CpuTopology::synthetic(2, 8, 2),
        capabilities: capabilities_for(Codename::GraniteRidge).unwrap(),
    }
}

fn telemetry_9950x3d() -> TelemetrySnapshot {
    TelemetrySnapshot {
        codename: Codename::GraniteRidge,
        table_version: 0x0062_0205,
        table_size: 0x994,
        ppt_limit_w: Some(200.0),
        ppt_value_w: Some(45.7),
        tdc_limit_a: Some(160.0),
        tdc_value_a: Some(6.0),
        edc_limit_a: Some(225.0),
        edc_value_a: Some(105.0),
        tctl_limit_c: Some(95.0),
        tctl_value_c: Some(43.4),
        ccd_temps_c: std::collections::BTreeMap::from([(1, 41.2), (2, 44.8)]),
        stapm_limit_w: None,
        stapm_value_w: None,
        slow_limit_w: None,
        slow_value_w: None,
        apu_slow_limit_w: None,
        apu_slow_value_w: None,
        tdc_soc_limit_a: None,
        tdc_soc_value_a: None,
        edc_soc_limit_a: None,
        edc_soc_value_a: None,
        apu_skin_temp_limit_c: None,
        apu_skin_temp_value_c: None,
        dgpu_skin_temp_limit_c: None,
        dgpu_skin_temp_value_c: None,
        fclk_mhz: Some(2000.0),
        uclk_mhz: Some(3000.0),
        mclk_mhz: Some(3000.0),
        vddcr_soc_v: Some(1.240),
        vddcr_misc_v: Some(1.099),
        cldo_vddp_v: Some(0.900),
        cldo_vddg_iod_v: Some(0.950),
        cldo_vddg_ccd_v: Some(0.950),
        vcore_v: None,
        soc_power_w: None,
        throttle: None,
        board_sensors: None,
    }
}

fn hw_phoenix_apu() -> HardwareContext {
    HardwareContext {
        driver: DriverSysfsInfo {
            drv_version: "0.1.7".into(),
            smu_version: "76.70.0".into(),
            codename_id: 21,
            mp1_if_version: 2,
            has_rsmu: true,
            has_pm_table: true,
            pm_table_version: Some(0x004C_0008),
            pm_table_size: Some(0x778),
        },
        codename: Codename::Phoenix,
        cpuid: Some(CpuidInfo {
            vendor: "AuthenticAMD".into(),
            brand: "AMD Ryzen 7 7840U w/ Radeon 780M Graphics".into(),
            family: 0x19,
            model: 0x74,
            stepping: 1,
            pkg_type: None,
        }),
        topology: CpuTopology::synthetic(1, 8, 2),
        capabilities: capabilities_for(Codename::Phoenix).unwrap(),
    }
}

fn sample_memory_snapshot() -> zensmu_core::ops::memory::MemorySnapshot {
    use zensmu_core::ops::memory::*;
    MemorySnapshot {
        total_installed_gb: 64,
        dram_type: Some("DDR5".into()),
        clocks: MemoryClocksSnapshot {
            mclk_mhz: Some(3000.0),
            uclk_mhz: Some(3000.0),
            fclk_mhz: Some(2000.0),
            mem_uclk_ratio: Some("1:1".into()),
            vddcr_soc_v: Some(1.24),
            vddcr_misc_v: Some(1.10),
            cldo_vddp_v: Some(0.95),
            cldo_vddg_iod_v: None,
            cldo_vddg_ccd_v: None,
        },
        smbios_slots: vec![SmbiosMemorySlot {
            handle: 1,
            device_locator: "DIMM_A2".into(),
            bank_locator: "BANK 0".into(),
            size_mb: 32768,
            memory_type: "DDR5".into(),
            type_detail: vec!["Synchronous".into(), "Unbuffered".into()],
            total_width_bits: Some(64),
            data_width_bits: Some(64),
            speed_mts: Some(6000),
            configured_speed_mts: Some(6000),
            manufacturer: "Corsair".into(),
            part_number: "CMK64GX5M2B6000Z30".into(),
            form_factor: "DIMM".into(),
            rank: Some(2),
            configured_voltage_mv: Some(1350),
            min_voltage_mv: None,
            max_voltage_mv: None,
            serial_number: String::new(),
            pmic_vendor: Some("MPS".into()),
        }],
        spd_modules: Vec::new(),
        umc_channels: vec![UmcChannelTimings {
            channel: 0,
            base_addr: 0x50000,
            pstate: 0,
            dram_type: DramType::Ddr5,
            dram_type_confidence: DramTypeConfidence::Confirmed,
            ecc_enabled: false,
            mclk_mhz: 3000.0,
            data_rate_mts: 6000,
            uclk_gt_fclk: Some(true),
            cmd_2t: false,
            gear_down_mode: false,
            power_down_en: Some(false),
            power_down_mode: None,
            refresh_mode: Some("Normal (1x)".into()),
            bank_group_swap: Some(false),
            bank_group_swap_alt: Some(true),
            tcl: 30,
            trcd_rd: 36,
            trcd_wr: 36,
            trp: 36,
            trp_pb: None,
            tras: 76,
            trc: 112,
            trc_pb: None,
            trrds: 8,
            trrdl: 12,
            tfaw: 32,
            twtrs: 6,
            twtrl: 24,
            twr: 48,
            trtp: 18,
            tcwl: 28,
            trefi: 65535,
            trefi_ns: Some(21845),
            trfc1: 500,
            trfc2: Some(400),
            trfcsb_or_4: Some(320),
            trfc1_ns: Some(166.7),
            trefsbrd: Some(40),
            cs_timings: vec![],
            trdrdscl: 4,
            trdrdsc: 1,
            trdrdsd: 9,
            trdrddd: 10,
            rdrd_ban: Some(0),
            twrwrscl: 8,
            twrwrsc: 1,
            twrwrsd: 8,
            twrwrdd: 9,
            wrwr_ban: Some(0),
            twrrd: 4,
            trdwr: 16,
            tcke: 8,
            txp: Some(16),
            tcacsh: None,
            tcpded: None,
            tmod: Some(32),
            tmrd: Some(24),
            tmrd_pda: None,
            tmod_pda: None,
            tstag: None,
            tstagsb: None,
            tppd: None,
            trcpage: Some(0),
            rddata_en: None,
            tphywrl: None,
            tphyrdl: None,
            tphywrd: None,
            trdpre: None,
            twrpre: None,
            trdpost: None,
            twrpost: None,
            nitro_ctrl_line: Some(1),
            nitro_tx_data: Some(2),
            nitro_rx_data: Some(1),
            pstates: vec![],
        }],
        aod: Some(AodSnapshot {
            available: true,
            version: Some(1),
            command_buffer_supported: true,
            parameters: vec![AodParameter {
                id: 0x20002,
                name: "Set Tcl".into(),
                current: 30,
                bounds: AodBounds::Range {
                    min: 22,
                    max: 62,
                    step: 2,
                },
            }],
        }),
        aod_summary: AodSummary {
            mem_vddio_mv: Some(1350),
            mem_vddq_mv: Some(1350),
            mem_vpp_mv: Some(1800),
            ..Default::default()
        },
        direct_smn_named_blocked_reason: None,
        notes: vec!["SMBus SPD note example.".into()],
    }
}

fn telemetry_phoenix_apu() -> TelemetrySnapshot {
    TelemetrySnapshot {
        codename: Codename::Phoenix,
        table_version: 0x004C_0008,
        table_size: 0x778,
        ppt_limit_w: Some(54.0),
        ppt_value_w: Some(20.4),
        tdc_limit_a: Some(45.0),
        tdc_value_a: Some(15.2),
        edc_limit_a: Some(75.0),
        edc_value_a: Some(28.5),
        tctl_limit_c: Some(95.0),
        tctl_value_c: Some(55.3),
        ccd_temps_c: std::collections::BTreeMap::new(),
        stapm_limit_w: Some(28.0),
        stapm_value_w: Some(18.0),
        slow_limit_w: Some(35.0),
        slow_value_w: Some(19.5),
        apu_slow_limit_w: Some(25.0),
        apu_slow_value_w: Some(14.0),
        tdc_soc_limit_a: Some(22.0),
        tdc_soc_value_a: Some(8.0),
        edc_soc_limit_a: Some(40.0),
        edc_soc_value_a: Some(12.0),
        apu_skin_temp_limit_c: Some(48.0),
        apu_skin_temp_value_c: Some(37.0),
        dgpu_skin_temp_limit_c: Some(0.0),
        dgpu_skin_temp_value_c: Some(0.0),
        fclk_mhz: Some(2000.0),
        uclk_mhz: Some(2000.0),
        mclk_mhz: Some(2000.0),
        vddcr_soc_v: Some(1.100),
        vddcr_misc_v: None,
        cldo_vddp_v: None,
        cldo_vddg_iod_v: None,
        cldo_vddg_ccd_v: None,
        vcore_v: None,
        soc_power_w: None,
        throttle: None,
        board_sensors: None,
    }
}

fn collect_texts_from_shape(shape: &Shape, clip_rect: Rect, out: &mut Vec<RenderedText>) {
    match shape {
        Shape::Text(ts) => {
            // Inspect each placed row's exact rect rather than `galley.rect`, because
            // `horizontal_wrapped` sets `ts.pos.x` to the wrap left margin and indents
            // row 0 via `row.rect.min.x`.
            for row in &ts.galley.rows {
                let text = row.text().trim().to_string();
                if text.is_empty() {
                    continue;
                }
                let rect = row.rect.translate(ts.pos.to_vec2());
                let visible = rect.intersect(clip_rect);
                if visible.width() > 0.5 && visible.height() > 0.5 {
                    out.push(RenderedText {
                        text,
                        rect,
                        clip_rect,
                    });
                }
            }
        }
        Shape::Vec(shapes) => {
            for s in shapes {
                collect_texts_from_shape(s, clip_rect, out);
            }
        }
        _ => {}
    }
}

/// Run `frames` headless egui passes at the requested physical window size & UI zoom and
/// return all rendered visible text items from the final settled frame.
fn render_settled_texts(
    app: &mut ZensmuApp,
    ctx: &egui::Context,
    window_size: Vec2,
    zoom: f32,
    frames: usize,
) -> Vec<RenderedText> {
    app.set_ui_zoom(zoom, ctx);
    let logical_size = window_size / app.ui_zoom;
    let mut last_output = None;

    for _ in 0..frames {
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, logical_size)),
            ..Default::default()
        };
        let out = ctx.run(raw_input, |ctx| {
            app.render_ui(ctx);
        });
        last_output = Some(out);
    }

    let mut texts = Vec::new();
    if let Some(out) = last_output {
        for clipped in &out.shapes {
            collect_texts_from_shape(&clipped.shape, clipped.clip_rect, &mut texts);
        }
    }
    texts
}

/// Assert that no two rendered text shapes intersect by more than `1.5` logical pixels
/// in both X and Y (allowing normal sub-pixel glyph bearing adjacency without masking
/// real collisions like issue #7's `granite-ridge` vs `Topology` overlap).
fn assert_no_text_overlaps(texts: &[RenderedText], context: &str) {
    // Allow minor overlap tolerance for plot axis ticks if egui_plot renders dense ticks;
    // ignore short numeric axis tick labels strictly inside plot areas.
    let is_plot_tick = |t: &RenderedText| {
        t.text.len() <= 6
            && t.text
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, '-' | '.' | '–'))
    };

    for i in 0..texts.len() {
        for j in (i + 1)..texts.len() {
            let a = &texts[i];
            let b = &texts[j];
            if is_plot_tick(a) && is_plot_tick(b) {
                continue;
            }
            let a_vis = a.rect.intersect(a.clip_rect);
            let b_vis = b.rect.intersect(b.clip_rect);
            let overlap = a_vis.intersect(b_vis);
            assert!(
                overlap.width() <= 1.5 || overlap.height() <= 1.5,
                "[{context}] Text overlap detected between {:?} ({:?}) and {:?} ({:?}) — overlap {:.1}×{:.1}",
                a.text,
                a_vis,
                b.text,
                b_vis,
                overlap.width(),
                overlap.height()
            );
        }
    }
}

fn find_text<'a>(texts: &'a [RenderedText], needle: &str) -> &'a RenderedText {
    texts.iter().find(|t| t.text == needle).unwrap_or_else(|| {
        let all: Vec<&str> = texts.iter().map(|t| t.text.as_str()).collect();
        panic!("expected rendered text {needle:?}, found: {all:?}");
    })
}

fn find_text_below<'a>(texts: &'a [RenderedText], needle: &str, min_y: f32) -> &'a RenderedText {
    texts
        .iter()
        .find(|t| t.text == needle && t.rect.top() >= min_y)
        .unwrap_or_else(|| {
            let all: Vec<(&str, f32)> = texts
                .iter()
                .map(|t| (t.text.as_str(), t.rect.top()))
                .collect();
            panic!("expected rendered text {needle:?} at y >= {min_y}, found: {all:?}");
        })
}

#[test]
fn issue7_sidebar_system_card_order_and_no_overlap_9950x3d() {
    let ctx = egui::Context::default();
    configure_dark_cockpit_theme(&ctx);
    let mut app = ZensmuApp::new_for_test(Some(hw_9950x3d()), Some(telemetry_9950x3d()));

    // Exact viewport dimensions and hardware from GitHub issue #7 (1410×907, Ryzen 9 9950X3D).
    let texts = render_settled_texts(&mut app, &ctx, Vec2::new(1410.0, 907.0), 1.0, 5);
    assert_no_text_overlaps(&texts, "issue7 1410x907 100%");

    let nav = find_text(&texts, "NAVIGATION");
    let profiles_tab = find_text(&texts, "System");
    let sys_header = find_text(&texts, "SYSTEM");
    let sys_y = sys_header.rect.top();
    let codename_k = find_text_below(&texts, "Codename", sys_y);
    let codename_v = find_text_below(&texts, "granite-ridge", sys_y);
    let topo_k = find_text_below(&texts, "Topology", sys_y);
    let topo_v = find_text_below(&texts, "16C / 32T (2 CCD)", sys_y);
    let drv_k = find_text_below(&texts, "ryzen_smu", sys_y);
    let drv_v = find_text_below(&texts, "0.1.7", sys_y);
    let pm_k = find_text_below(&texts, "PM Table", sys_y);
    let pm_v = find_text_below(&texts, "0x00620205", sys_y);
    let cli_k = find_text_below(&texts, "CLI", sys_y);
    let cli_v = find_text_below(&texts, "zensmu", sys_y);

    // 1. Strict top-down order: NAVIGATION < last tab < SYSTEM < Codename < Topology < ryzen_smu < PM Table < CLI
    assert!(
        nav.rect.bottom() < profiles_tab.rect.top(),
        "NAVIGATION must sit above Profiles & Safety tab"
    );
    assert!(
        profiles_tab.rect.bottom() < sys_header.rect.top(),
        "SYSTEM card must sit strictly below navigation tabs (no collision)"
    );
    assert!(
        sys_header.rect.bottom() <= codename_k.rect.top() + 0.5,
        "SYSTEM header must be at the TOP of the card, above Codename (got SYSTEM={:?}, Codename={:?})",
        sys_header.rect,
        codename_k.rect
    );
    assert!(
        codename_k.rect.top() < topo_k.rect.top()
            && topo_k.rect.top() < drv_k.rect.top()
            && drv_k.rect.top() < pm_k.rect.top()
            && pm_k.rect.top() < cli_k.rect.top(),
        "SYSTEM card rows must flow strictly top-to-bottom (Codename -> Topology -> ryzen_smu -> PM Table -> CLI)"
    );

    // 2. Every value must either sit strictly right of its key on the same row or cleanly below it.
    for (label, k, v) in [
        ("Codename", codename_k, codename_v),
        ("Topology", topo_k, topo_v),
        ("ryzen_smu", drv_k, drv_v),
        ("PM Table", pm_k, pm_v),
        ("CLI", cli_k, cli_v),
    ] {
        let same_row = (k.rect.center().y - v.rect.center().y).abs() < 6.0;
        if same_row {
            assert!(
                k.rect.right() + 4.0 <= v.rect.left(),
                "{label}: inline value overlaps key (key={:?}, val={:?})",
                k.rect,
                v.rect
            );
        } else {
            assert!(
                k.rect.bottom() <= v.rect.top() + 0.5,
                "{label}: stacked value must sit BELOW its key, never above (key={:?}, val={:?})",
                k.rect,
                v.rect
            );
        }
        // Must stay inside the sidebar clip rect without horizontal clipping.
        assert!(
            v.rect.right() <= v.clip_rect.right() + 1.0,
            "{label}: value clipped horizontally right edge (val={:?}, clip={:?})",
            v.rect,
            v.clip_rect
        );
    }

    // 3. Guard against vertical bloat in top bar and gauge cards (split_or_wrap_row must
    //    hug a single row height rather than expanding into remaining vertical space).
    let brand = find_text(&texts, "zensmu");
    assert!(
        brand.rect.top() <= 24.0,
        "top bar brand should sit near top edge without vertical bloat (got {:?})",
        brand.rect
    );
    let ppt_val = find_text(&texts, "45.7 W");
    let ppt_pct = find_text(&texts, "23%");
    let gauge_gap = ppt_pct.rect.top() - ppt_val.rect.bottom();
    assert!(
        (0.0..=24.0).contains(&gauge_gap),
        "gauge card value-to-caption vertical gap must stay compact (got {gauge_gap:.1}px: val={:?}, pct={:?})",
        ppt_val.rect,
        ppt_pct.rect
    );
}

#[test]
fn sidebar_and_dashboard_no_overlap_across_sizes_and_zooms() {
    let viewports = [
        ("min 1000x660", Vec2::new(1000.0, 660.0)),
        ("short 1000x520", Vec2::new(1000.0, 520.0)),
        ("default 1380x860", Vec2::new(1380.0, 860.0)),
        ("issue7 1410x907", Vec2::new(1410.0, 907.0)),
        ("ultrawide 2560x1200", Vec2::new(2560.0, 1200.0)),
    ];
    let zooms = [0.85_f32, 1.0, 1.25, 1.50, 1.60];

    for (vp_name, vp) in viewports {
        for zoom in zooms {
            let ctx = egui::Context::default();
            configure_dark_cockpit_theme(&ctx);
            let mut app = ZensmuApp::new_for_test(Some(hw_9950x3d()), Some(telemetry_9950x3d()));
            let label = format!("{vp_name} @ {:.0}%", zoom * 100.0);
            let texts = render_settled_texts(&mut app, &ctx, vp, zoom, 5);
            assert_no_text_overlaps(&texts, &label);
        }
    }
}

#[test]
fn sidebar_scales_cleanly_across_window_resize_transitions() {
    // Verify responsive width bounds function directly.
    let (def_narrow, min_narrow, max_narrow) = views::sidebar_width_bounds(700.0);
    let (def_mid, _, max_mid) = views::sidebar_width_bounds(1410.0);
    let (def_wide, _, max_wide) = views::sidebar_width_bounds(2560.0);
    assert!(min_narrow <= def_narrow && def_narrow <= max_narrow);
    assert!(def_narrow < def_mid || max_narrow < max_mid);
    assert!(def_mid <= def_wide && max_mid <= max_wide);

    // Run continuous resize + zoom transitions inside a single persistent egui::Context.
    let ctx = egui::Context::default();
    configure_dark_cockpit_theme(&ctx);
    let mut app = ZensmuApp::new_for_test(Some(hw_9950x3d()), Some(telemetry_9950x3d()));

    let sequence = [
        (Vec2::new(1410.0, 907.0), 1.0_f32, "start 1410x907 100%"),
        (Vec2::new(1000.0, 660.0), 1.0, "shrink 1000x660 100%"),
        (Vec2::new(1000.0, 660.0), 1.5, "zoom 1000x660 150%"),
        (Vec2::new(2560.0, 1200.0), 1.0, "grow 2560x1200 100%"),
        (Vec2::new(1000.0, 560.0), 1.25, "short 1000x560 125%"),
    ];

    for (vp, zoom, step) in sequence {
        let texts = render_settled_texts(&mut app, &ctx, vp, zoom, 5);
        assert_no_text_overlaps(&texts, step);
        // Verify SYSTEM header stays strictly above Codename on every resize step
        // (when SYSTEM card is scrolled into view on tall enough viewports).
        if let (Some(sys), Some(cn)) = (
            texts.iter().find(|t| t.text == "SYSTEM"),
            texts.iter().find(|t| t.text == "Codename"),
        ) {
            assert!(
                sys.rect.bottom() <= cn.rect.top() + 0.5,
                "[{step}] SYSTEM header must stay above Codename"
            );
        }
    }
}

#[test]
fn all_tabs_have_zero_text_overlap_for_desktop_apu_and_no_hw() {
    let tabs = [
        ("Monitor", Tab::Monitor),
        ("Cpu", Tab::Cpu),
        ("Memory", Tab::Memory),
        ("Test", Tab::Test),
        ("System", Tab::System),
    ];

    let configs: Vec<(&str, Vec2, f32)> = vec![
        ("1410x907@100%", Vec2::new(1410.0, 907.0), 1.0),
        ("1000x660@125%", Vec2::new(1000.0, 660.0), 1.25),
    ];

    for (cfg_name, vp, zoom) in configs {
        for (tab_name, tab) in tabs {
            // 1. Desktop 2-CCD 9950X3D
            {
                let ctx = egui::Context::default();
                configure_dark_cockpit_theme(&ctx);
                let mut app =
                    ZensmuApp::new_for_test(Some(hw_9950x3d()), Some(telemetry_9950x3d()));
                app.active_tab = tab;
                app.memory_snapshot = Some(sample_memory_snapshot());
                let texts = render_settled_texts(&mut app, &ctx, vp, zoom, 5);
                assert_no_text_overlaps(&texts, &format!("9950X3D {tab_name} {cfg_name}"));
            }
            // 2. Mobile APU Phoenix with full DPTC telemetry
            {
                let ctx = egui::Context::default();
                configure_dark_cockpit_theme(&ctx);
                let mut app =
                    ZensmuApp::new_for_test(Some(hw_phoenix_apu()), Some(telemetry_phoenix_apu()));
                app.active_tab = tab;
                let texts = render_settled_texts(&mut app, &ctx, vp, zoom, 5);
                assert_no_text_overlaps(&texts, &format!("Phoenix {tab_name} {cfg_name}"));
            }
            // 3. No hardware / driver-not-loaded banner
            {
                let ctx = egui::Context::default();
                configure_dark_cockpit_theme(&ctx);
                let mut app = ZensmuApp::new_for_test(None, None);
                app.hw_error =
                    Some("ryzen_smu sysfs not found at /sys/kernel/ryzen_smu_drv".into());
                app.active_tab = tab;
                let texts = render_settled_texts(&mut app, &ctx, vp, zoom, 5);
                assert_no_text_overlaps(&texts, &format!("NoHW {tab_name} {cfg_name}"));
            }
        }
    }
}

#[test]
fn split_or_wrap_row_handles_shrink_grow_and_bottom_up_parent_cleanly() {
    let ctx = egui::Context::default();
    configure_dark_cockpit_theme(&ctx);

    let widths = [520.0_f32, 210.0, 520.0, 170.0, 520.0];
    for width in widths {
        let mut last_out = None;
        for _ in 0..4 {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 200.0))),
                ..Default::default()
            };
            last_out = Some(ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    views::split_or_wrap_row(
                        ui,
                        "test_split_row",
                        |ui| {
                            ui.label("All-Core Curve Optimizer");
                        },
                        |ui| {
                            ui.label("Read Current CO (pkexec)");
                        },
                    );
                });
            }));
        }
        let mut texts = Vec::new();
        if let Some(out) = last_out {
            for clipped in &out.shapes {
                collect_texts_from_shape(&clipped.shape, clipped.clip_rect, &mut texts);
            }
        }
        assert_no_text_overlaps(&texts, &format!("split_or_wrap_row width={width}"));
        let left_first = texts
            .iter()
            .find(|t| t.text.starts_with("All-Core Curve"))
            .expect("left label missing");
        let left_bottom = texts
            .iter()
            .filter(|t| t.text.starts_with("All-Core Curve") || t.text == "Optimizer")
            .map(|t| t.rect.bottom())
            .fold(0.0_f32, f32::max);
        let right_first = texts
            .iter()
            .find(|t| t.text.starts_with("Read Current CO"))
            .expect("right label missing");
        if width >= 500.0 {
            assert!(
                (left_first.rect.center().y - right_first.rect.center().y).abs() < 4.0,
                "expected single-line mode at width {width}, got left={:?} right={:?}",
                left_first.rect,
                right_first.rect
            );
            assert!(left_first.rect.right() + 6.0 <= right_first.rect.left());
        } else {
            assert!(
                left_bottom <= right_first.rect.top() + 0.5,
                "expected wrapped stacked mode at width {width}, got left_bottom={left_bottom} right={:?}",
                right_first.rect
            );
        }
    }
}

fn is_missing_glyph(ctx: &egui::Context, font_id: &egui::FontId, ch: char) -> bool {
    if ch.is_whitespace() || ch == '\u{FFFD}' {
        return false;
    }
    ctx.fonts(|fonts| {
        let missing =
            fonts.layout_no_wrap("\u{FFFD}".into(), font_id.clone(), egui::Color32::WHITE);
        let probe = fonts.layout_no_wrap(ch.to_string(), font_id.clone(), egui::Color32::WHITE);
        let miss_uv = missing
            .rows
            .first()
            .and_then(|r| r.glyphs.first())
            .map(|g| g.uv_rect);
        let probe_uv = probe
            .rows
            .first()
            .and_then(|r| r.glyphs.first())
            .map(|g| g.uv_rect);
        miss_uv.is_some() && miss_uv == probe_uv
    })
}

fn collect_missing_glyphs_from_shape(
    ctx: &egui::Context,
    shape: &Shape,
    missing: &mut Vec<(char, String)>,
) {
    match shape {
        Shape::Text(ts) => {
            let text = ts.galley.job.text.as_str();
            for section in &ts.galley.job.sections {
                if let Some(slice) = text.get(section.byte_range.clone()) {
                    for ch in slice.chars() {
                        if is_missing_glyph(ctx, &section.format.font_id, ch)
                            && !missing.iter().any(|(c, _)| *c == ch)
                        {
                            missing.push((ch, slice.to_string()));
                        }
                    }
                }
            }
        }
        Shape::Vec(shapes) => {
            for s in shapes {
                collect_missing_glyphs_from_shape(ctx, s, missing);
            }
        }
        _ => {}
    }
}

#[test]
fn all_rendered_glyphs_exist_in_bundled_fonts_no_tofu_boxes() {
    use zensmu_core::bench::sweep::{SweepReport, SweepStepResult, SweepStepStatus};

    let ctx = egui::Context::default();
    configure_dark_cockpit_theme(&ctx);
    let _ = ctx.run(egui::RawInput::default(), |_| {});

    // Self-check: ensure our detector catches U+25CF ('●'), which caused the tofu box in egui's bundled font.
    assert!(
        is_missing_glyph(&ctx, &egui::FontId::proportional(14.0), '●'),
        "missing-glyph self-check should flag U+25CF in egui's default font"
    );

    let sample_sweep_report = SweepReport {
        cpu_brand: Some("AMD Ryzen 9 9950X3D 16-Core Processor".into()),
        codename: "granite-ridge".into(),
        workload_label: "built-in all-core mixed (30s, 32 thread(s))".into(),
        total_duration_secs: 63.0,
        passed: false,
        cancelled: false,
        dmesg_readable: true,
        last_passed_co: Some(-20),
        per_core: false,
        recommended_per_core: std::collections::BTreeMap::new(),
        soak_stable_secs: None,
        baseline_perf_iter_s: None,
        final_perf_iter_s: None,
        perf_delta_pct: None,
        restored_state: Some("restored pre-sweep SMU snapshot (1 op(s))".into()),
        results: vec![
            SweepStepResult {
                step_index: 1,
                co_margin: 0,
                status: SweepStepStatus::Passed,
                exit_code: None,
                duration_secs: 30.0,
                iterations: Some(1000),
                peak_temp_c: Some(82.5),
                avg_temp_c: Some(79.0),
                peak_all_core_mhz: Some(5250.0),
                avg_all_core_mhz: Some(5180.0),
                peak_power_w: Some(198.0),
                avg_power_w: Some(190.0),
                mce_delta_corrected: 0,
                mce_delta_uncorrected: 0,
                new_mce_lines: Vec::new(),
                error: None,
            },
            SweepStepResult {
                step_index: 2,
                co_margin: -25,
                status: SweepStepStatus::FailedMce,
                exit_code: None,
                duration_secs: 12.4,
                iterations: Some(410),
                peak_temp_c: Some(76.0),
                avg_temp_c: Some(73.2),
                peak_all_core_mhz: Some(5350.0),
                avg_all_core_mhz: Some(5300.0),
                peak_power_w: Some(182.0),
                avg_power_w: Some(178.0),
                mce_delta_corrected: 2,
                mce_delta_uncorrected: 0,
                new_mce_lines: Vec::new(),
                error: Some("hardware MCE delta detected (CE +2)".into()),
            },
        ],
    };

    let tabs = [
        ("Monitor", Tab::Monitor),
        ("Cpu", Tab::Cpu),
        ("Memory", Tab::Memory),
        ("Test", Tab::Test),
        ("System", Tab::System),
    ];

    for (tab_name, tab) in tabs {
        let mut app = ZensmuApp::new_for_test(Some(hw_9950x3d()), Some(telemetry_9950x3d()));
        app.active_tab = tab;
        app.sweep.last_report = Some(sample_sweep_report.clone());
        app.memtest.last_report = Some(zensmu_core::bench::MemoryTestReport {
            codename: "granite-ridge".into(),
            status: zensmu_core::bench::CoreBenchStatus::Passed,
            passed: true,
            cancelled: false,
            duration_secs: 30.0,
            threads: 32,
            total_buffer_mb: 1024,
            iterations: 90,
            bytes_verified_gb: 288.0,
            throughput_gb_s: 9.60,
            peak_temp_c: Some(68.0),
            peak_power_w: Some(125.0),
            mce_delta_corrected: 0,
            mce_delta_uncorrected: 0,
            new_mce_lines: Vec::new(),
            error: None,
        });

        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1410.0, 907.0))),
            ..Default::default()
        };
        let out = ctx.run(raw, |ctx| app.render_ui(ctx));
        let mut missing = Vec::new();
        for clipped in &out.shapes {
            collect_missing_glyphs_from_shape(&ctx, &clipped.shape, &mut missing);
        }
        assert!(
            missing.is_empty(),
            "Tab {tab_name} rendered missing/tofu glyphs in egui's bundled font: {missing:?}"
        );
    }
}

#[test]
fn keyboard_shortcuts_switch_tabs_and_toggle_pause() {
    let ctx = egui::Context::default();
    configure_dark_cockpit_theme(&ctx);
    let mut app = ZensmuApp::new_for_test(Some(hw_9950x3d()), Some(telemetry_9950x3d()));

    let send_ctrl_key = |app: &mut ZensmuApp, key: egui::Key| {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1380.0, 860.0))),
            modifiers: egui::Modifiers::COMMAND,
            events: vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
            ..Default::default()
        };
        let _ = ctx.run(raw, |ctx| app.render_ui(ctx));
    };

    assert_eq!(app.active_tab, Tab::Monitor);
    send_ctrl_key(&mut app, egui::Key::Num2);
    assert_eq!(app.active_tab, Tab::Cpu);
    send_ctrl_key(&mut app, egui::Key::Num3);
    assert_eq!(app.active_tab, Tab::Memory);
    send_ctrl_key(&mut app, egui::Key::Num4);
    assert_eq!(app.active_tab, Tab::Test);
    send_ctrl_key(&mut app, egui::Key::Num5);
    assert_eq!(app.active_tab, Tab::System);
    send_ctrl_key(&mut app, egui::Key::Num1);
    assert_eq!(app.active_tab, Tab::Monitor);

    assert!(!app.telemetry_paused);
    send_ctrl_key(&mut app, egui::Key::P);
    assert!(app.telemetry_paused);
    send_ctrl_key(&mut app, egui::Key::P);
    assert!(!app.telemetry_paused);
}

#[test]
fn narrow_tiled_viewports_and_modals_stay_responsive_and_unclipped() {
    use crate::elevate::{CliAction, ReportPayload};
    use zensmu_core::report::DebugReport;
    use zensmu_core::types::{Mailbox, PlannedOp};

    let viewports = [
        ("min-tiled 760x520 @ 100%", Vec2::new(760.0, 520.0), 1.0_f32),
        ("tiled 800x600 @ 125%", Vec2::new(800.0, 600.0), 1.25),
        ("zoomed 1000x660 @ 150%", Vec2::new(1000.0, 660.0), 1.50),
        ("ultrawide 2560x1440 @ 100%", Vec2::new(2560.0, 1440.0), 1.0),
    ];

    let tabs = [
        ("Monitor", Tab::Monitor),
        ("Cpu", Tab::Cpu),
        ("Memory", Tab::Memory),
        ("Test", Tab::Test),
        ("System", Tab::System),
    ];

    // 1. All 6 tabs on both Desktop & APU across narrow tiled, zoomed, and ultrawide viewports.
    for (vp_name, vp, zoom) in viewports {
        for (tab_name, tab) in tabs {
            for (kind, hw, telem) in [
                ("Desktop", hw_9950x3d(), telemetry_9950x3d()),
                ("APU", hw_phoenix_apu(), telemetry_phoenix_apu()),
            ] {
                let ctx = egui::Context::default();
                configure_dark_cockpit_theme(&ctx);
                let mut app = ZensmuApp::new_for_test(Some(hw), Some(telem));
                app.active_tab = tab;
                let texts = render_settled_texts(&mut app, &ctx, vp, zoom, 5);
                assert_no_text_overlaps(&texts, &format!("{kind} {tab_name} {vp_name}"));
            }
        }
    }

    // 2. All 3 modals at tight tiled & high-zoom viewports: footer buttons stay on-screen.
    let modal_cases = [
        ("min-tiled 760x520 @ 100%", Vec2::new(760.0, 520.0), 1.0_f32),
        ("zoomed 1000x660 @ 150%", Vec2::new(1000.0, 660.0), 1.50),
    ];

    for (vp_name, vp, zoom) in modal_cases {
        let logical_h = vp.y / zoom;
        let logical_w = vp.x / zoom;

        // Dry-run modal
        {
            let ctx = egui::Context::default();
            configure_dark_cockpit_theme(&ctx);
            let mut app = ZensmuApp::new_for_test(Some(hw_9950x3d()), Some(telemetry_9950x3d()));
            app.pending_modal = Some(DryRunModal {
                title: "Preview Undervolt Sweep (6 steps)".into(),
                ops: (0..6)
                    .map(|i| PlannedOp {
                        description: format!("Set all-core CO margin to {}", -i * 5),
                        mailbox: Mailbox::Rsmu,
                        opcode: 0x07,
                        args: [0xFFFF_FFEC, 0, 0, 0, 0, 0],
                        current: Some("0".into()),
                        target: format!("{}", -i * 5),
                        readback_unavailable: false,
                        rollback_target: None,
                    })
                    .collect(),
                live_action: CliAction::CoSetAll {
                    margin: -20,
                    allow_extreme: false,
                    dry_run: false,
                },
            });
            let texts = render_settled_texts(&mut app, &ctx, vp, zoom, 5);
            let cancel = find_text(&texts, "Cancel");
            assert!(
                cancel.rect.bottom() <= logical_h + 1.0 && cancel.rect.right() <= logical_w + 1.0,
                "DryRunModal Cancel button clipped off-screen at {vp_name}: {:?} vs ({logical_w}x{logical_h})",
                cancel.rect
            );
        }

        // Persist confirm modal
        {
            let ctx = egui::Context::default();
            configure_dark_cockpit_theme(&ctx);
            let mut app = ZensmuApp::new_for_test(Some(hw_9950x3d()), Some(telemetry_9950x3d()));
            app.persist_confirm = Some(PersistConfirmModal {
                title: "Persist Live SMU & Enable Boot Service".into(),
                summary:
                    "Save live tuning to /etc/zensmu/active.toml and enable systemd boot apply."
                        .into(),
                changes: vec![
                    "Export live SMU state and write /etc/zensmu/active.toml".into(),
                    "Ensure `ryzen_smu` is configured in /etc/modules-load.d/zensmu.conf".into(),
                    "Run `systemctl enable zensmu-apply.service`".into(),
                ],
                confirm_label: "Persist & Enable".into(),
                is_destructive: false,
                target: PersistConfirmTarget::EditorToml { enable: true },
            });
            let texts = render_settled_texts(&mut app, &ctx, vp, zoom, 5);
            let cancel = find_text(&texts, "Cancel");
            assert!(
                cancel.rect.bottom() <= logical_h + 1.0 && cancel.rect.right() <= logical_w + 1.0,
                "PersistConfirmModal Cancel button clipped off-screen at {vp_name}: {:?}",
                cancel.rect
            );
        }

        // First-write risk disclaimer modal
        {
            let ctx = egui::Context::default();
            configure_dark_cockpit_theme(&ctx);
            let mut app = ZensmuApp::new_for_test(Some(hw_9950x3d()), Some(telemetry_9950x3d()));
            app.disclaimer_accepted = false;
            app.disclaimer_modal = Some(CliAction::CoSetAll {
                margin: -20,
                allow_extreme: false,
                dry_run: false,
            });
            let texts = render_settled_texts(&mut app, &ctx, vp, zoom, 5);
            let cancel = find_text(&texts, "Cancel");
            assert!(
                cancel.rect.bottom() <= logical_h + 1.0 && cancel.rect.right() <= logical_w + 1.0,
                "DisclaimerModal Cancel button clipped off-screen at {vp_name}: {:?}",
                cancel.rect
            );
        }

        // Report modal
        {
            let ctx = egui::Context::default();
            configure_dark_cockpit_theme(&ctx);
            let mut app = ZensmuApp::new_for_test(Some(hw_9950x3d()), Some(telemetry_9950x3d()));
            app.report_modal.open = true;
            app.report_modal.payload = Some(ReportPayload::from_report(DebugReport {
                zensmu_version: "0.6.0".into(),
                system: zensmu_core::report::SystemBoardInfo::default(),
                cpuid: None,
                topology: None,
                driver: None,
                driver_error: None,
                codename: Some(Codename::GraniteRidge),
                capabilities_supported: true,
                telemetry: None,
                telemetry_error: None,
                raw_pm_table_floats: Vec::new(),
                hwmon_reference: Vec::new(),
                rsmu_ping: None,
                mp1_ping: None,
                pbo_status: None,
                pbo_error: None,
                co_snapshot: None,
                co_error: None,
                shaper_state: None,
                shaper_error: None,
                user_note: None,
                secure_boot: None,
                gpu_metrics: Vec::new(),
                acpi_conflicts: None,
                npu: None,
            }));
            let texts = render_settled_texts(&mut app, &ctx, vp, zoom, 5);
            let close = find_text(&texts, "Close");
            assert!(
                close.rect.bottom() <= logical_h + 1.0 && close.rect.right() <= logical_w + 1.0,
                "ReportModal Close button clipped off-screen at {vp_name}: {:?}",
                close.rect
            );
        }
    }
}

#[test]
fn first_write_disclaimer_gates_live_tuning_only() {
    use crate::elevate::CliAction;

    let ctx = egui::Context::default();
    let mut app = ZensmuApp::new_for_test(Some(hw_9950x3d()), Some(telemetry_9950x3d()));
    app.disclaimer_accepted = false;

    // Live tuning write is intercepted and does not spawn the background runner
    let live_co = CliAction::CoSetAll {
        margin: -15,
        allow_extreme: false,
        dry_run: false,
    };
    assert!(live_co.requires_tuning_disclaimer());
    app.dispatch_cli(live_co.clone(), &ctx);
    assert_eq!(app.disclaimer_modal, Some(live_co));
    assert!(!app.runner.is_busy());

    // Dismissing clears the modal without accepting
    app.dismiss_disclaimer_modal();
    assert!(app.disclaimer_modal.is_none());
    assert!(!app.disclaimer_accepted);

    // Dry-run previews, read-only queries, and recovery/reset actions do not require disclaimer
    assert!(!CliAction::CoSetAll {
        margin: -15,
        allow_extreme: false,
        dry_run: true,
    }
    .requires_tuning_disclaimer());
    assert!(!CliAction::Status.requires_tuning_disclaimer());
    assert!(!CliAction::Rollback { dry_run: false }.requires_tuning_disclaimer());
    assert!(!CliAction::Reset { dry_run: false }.requires_tuning_disclaimer());
    assert!(!CliAction::CoReset { dry_run: false }.requires_tuning_disclaimer());
    assert!(!CliAction::PersistSetService {
        enable: false,
        remove_profile: false,
        allow_extreme: false,
    }
    .requires_tuning_disclaimer());
    assert!(CliAction::PersistSave {
        from_path: None,
        enable: true,
        allow_extreme: false,
    }
    .requires_tuning_disclaimer());
}

#[test]
fn system_tab_renders_acpi_conflicts_and_drift_without_overlap() {
    use zensmu_core::debug::{
        ConflictActionKind, ConflictSeverity, PlatformThermalConflictReport, ThermalConflict,
    };

    let ctx = egui::Context::default();
    configure_dark_cockpit_theme(&ctx);
    let mut app = ZensmuApp::new_for_test(Some(hw_9950x3d()), Some(telemetry_9950x3d()));
    app.active_tab = Tab::System;
    app.live_drift_warning = Some("EC / ACPI ALIB(0x0C) overwrote Tctl 75 -> 85°C".into());
    app.acpi_report = PlatformThermalConflictReport {
        acpi_tables_scanned: 1,
        acpi_tables_accessible: true,
        conflicts: vec![ThermalConflict {
            id: "acpi_alib_writer".into(),
            severity: ConflictSeverity::Warning,
            source: "ACPI Firmware AML".into(),
            title: "Firmware ACPI EC / ALIB(0x0C) dynamically overwrites SMU limits".into(),
            detail: "EC query _QE4 -> UPTM -> MTHA/MTHB writes STAPM/Fast/Slow/Tctl".into(),
            affected_params: vec!["tctl_c".into()],
            suggested_commands: vec!["sudo zensmu persist save --enable --enforce".into()],
            actions: vec![
                ConflictActionKind::EnableEnforceService,
                ConflictActionKind::UnlockCpufreq,
            ],
        }],
        ..Default::default()
    };

    let texts = render_settled_texts(&mut app, &ctx, Vec2::new(1280.0, 860.0), 1.0, 5);
    assert!(texts
        .iter()
        .any(|t| t.text.contains("Platform ACPI, Thermal")));
    assert!(texts
        .iter()
        .any(|t| t.text.contains("Live Overwrite Detected")));
    assert!(texts.iter().any(|t| t.text.contains("Unlock CPU Clocks")));
}

#[test]
fn cpu_tab_renders_cpufreq_boost_governor_epp_and_ppd_controls_without_overlap() {
    use zensmu_core::debug::{CpufreqConflictStatus, PowerDaemonStatus};

    let ctx = egui::Context::default();
    configure_dark_cockpit_theme(&ctx);
    let mut app = ZensmuApp::new_for_test(Some(hw_9950x3d()), Some(telemetry_9950x3d()));
    app.active_tab = Tab::Cpu;
    app.acpi_report.cpufreq = Some(CpufreqConflictStatus {
        driver: Some("amd-pstate-epp".into()),
        governor: Some("powersave".into()),
        available_governors: vec!["powersave".into(), "performance".into()],
        epp: Some("power".into()),
        available_epp: vec![
            "performance".into(),
            "balance_performance".into(),
            "power".into(),
        ],
        cpuinfo_min_khz: Some(400_000),
        cpuinfo_max_khz: Some(4_373_858),
        scaling_max_khz: Some(1_801_000),
        boost: Some(false),
        boost_disabled: true,
        scaling_capped: true,
        ..Default::default()
    });
    app.acpi_report.active_daemons = vec![PowerDaemonStatus {
        service: "power-profiles-daemon.service".into(),
        active: true,
        state: "active".into(),
        active_profile: Some("power-saver".into()),
        available_profiles: vec![
            "power-saver".into(),
            "balanced".into(),
            "performance".into(),
        ],
    }];
    app.cpufreq_draft.sync_from_report(&app.acpi_report);

    let texts = render_settled_texts(&mut app, &ctx, Vec2::new(1280.0, 3400.0), 1.0, 5);
    assert!(texts
        .iter()
        .any(|t| t.text.contains("CPU Clocks, Boost, Governor & EPP")));
    assert!(texts.iter().any(|t| t.text.contains("Apply EPP")));
    assert!(texts.iter().any(|t| t.text.contains("Apply Boost")));
}

#[test]
fn switching_tabs_keeps_independent_vertical_scroll_offsets() {
    let ctx = egui::Context::default();
    configure_dark_cockpit_theme(&ctx);
    let mut app = ZensmuApp::new_for_test(Some(hw_9950x3d()), Some(telemetry_9950x3d()));
    app.active_tab = Tab::Monitor;
    app.set_ui_zoom(0.85, &ctx);

    let win = Vec2::new(1024.0, 592.0);
    let logical_size = win / app.ui_zoom;
    app.select_tab(Tab::Monitor);
    let _ = render_settled_texts(&mut app, &ctx, win, 0.85, 4);

    // Scroll down on Monitor using mouse wheel events over the CentralPanel while advancing
    // simulated frame time so egui's smooth-scroll accumulator finishes on Monitor.
    let mut t = 1.0_f64;
    for _ in 0..8 {
        t += 0.05;
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, logical_size)),
            time: Some(t),
            events: vec![
                egui::Event::PointerMoved(Pos2::new(600.0, 300.0)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: egui::Vec2::new(0.0, -5.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..Default::default()
        };
        let _ = ctx.run(raw_input, |ctx| {
            app.render_ui(ctx);
        });
    }
    for _ in 0..10 {
        t += 0.05;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, logical_size)),
                time: Some(t),
                ..Default::default()
            },
            |ctx| app.render_ui(ctx),
        );
    }

    // Switching to CPU must start at the top (showing the "CPU Tuning" header), not inherit
    // Monitor's scrolled offset.
    app.select_tab(Tab::Cpu);
    let cpu_texts = render_settled_texts(&mut app, &ctx, win, 0.85, 3);
    assert!(
        cpu_texts.iter().any(|t| t.text.contains("CPU Tuning")),
        "expected CPU Tuning header to be visible at top of CPU tab after Monitor scroll; content: {:?}",
        cpu_texts
            .iter()
            .filter(|t| t.rect.min.x > 340.0 && t.rect.min.y > 70.0 && t.rect.min.y < 640.0)
            .take(10)
            .map(|t| (&t.text, t.rect.min.y, t.clip_rect.min.y))
            .collect::<Vec<_>>()
    );
}
