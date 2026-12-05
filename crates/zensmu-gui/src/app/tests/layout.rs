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
        }),
        topology: CpuTopology::synthetic(1, 8, 2),
        capabilities: capabilities_for(Codename::Phoenix).unwrap(),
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

fn rendered_texts(output: egui::FullOutput) -> Vec<RenderedText> {
    let mut texts = Vec::new();
    for clipped in &output.shapes {
        collect_texts_from_shape(&clipped.shape, clipped.clip_rect, &mut texts);
    }
    texts
}

fn render_interactive_frame(
    ctx: &egui::Context,
    viewport: Rect,
    events: Vec<egui::Event>,
    render: impl FnMut(&egui::Context),
) -> Vec<RenderedText> {
    rendered_texts(ctx.run(
        egui::RawInput {
            screen_rect: Some(viewport),
            events,
            ..Default::default()
        },
        render,
    ))
}

fn click_layout_button(pos: Pos2, mut draw: impl FnMut(Vec<egui::Event>) -> Vec<RenderedText>) {
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    draw(vec![egui::Event::PointerMoved(pos), button(true)]);
    draw(vec![button(false)]);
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

    last_output.map_or_else(Vec::new, rendered_texts)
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
    let profiles_tab = find_text(&texts, "Profiles & Safety");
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
        ("Dashboard", Tab::Dashboard),
        ("CurveOptimizer", Tab::CurveOptimizer),
        ("CurveShaper", Tab::CurveShaper),
        ("PboLimits", Tab::PboLimits),
        ("ProfilesSafety", Tab::ProfilesSafety),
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
        ("Dashboard", Tab::Dashboard),
        ("CurveOptimizer", Tab::CurveOptimizer),
        ("CurveShaper", Tab::CurveShaper),
        ("PboLimits", Tab::PboLimits),
        ("ProfilesSafety", Tab::ProfilesSafety),
    ];

    for (tab_name, tab) in tabs {
        let mut app = ZensmuApp::new_for_test(Some(hw_9950x3d()), Some(telemetry_9950x3d()));
        app.active_tab = tab;
        app.sweep.last_report = Some(sample_sweep_report.clone());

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

    assert_eq!(app.active_tab, Tab::Dashboard);
    send_ctrl_key(&mut app, egui::Key::Num2);
    assert_eq!(app.active_tab, Tab::CurveOptimizer);
    send_ctrl_key(&mut app, egui::Key::Num3);
    assert_eq!(app.active_tab, Tab::CurveShaper);
    send_ctrl_key(&mut app, egui::Key::Num4);
    assert_eq!(app.active_tab, Tab::PboLimits);
    send_ctrl_key(&mut app, egui::Key::Num5);
    assert_eq!(app.active_tab, Tab::ProfilesSafety);
    send_ctrl_key(&mut app, egui::Key::Num1);
    assert_eq!(app.active_tab, Tab::Dashboard);

    assert!(!app.telemetry_paused);
    send_ctrl_key(&mut app, egui::Key::P);
    assert!(app.telemetry_paused);
    send_ctrl_key(&mut app, egui::Key::P);
    assert!(!app.telemetry_paused);
}

fn autotune_card_texts(
    app: &mut ZensmuApp,
    hw: &HardwareContext,
    ctx: &egui::Context,
    window_size: Vec2,
) -> Vec<RenderedText> {
    // Render with the tab's chrome and content width, but keep the card in view.
    let output = (0..3)
        .map(|_| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, window_size)),
                    ..Default::default()
                },
                |ctx| {
                    views::render_top_bar(app, ctx);
                    views::render_bottom_bar(app, ctx);
                    views::render_sidebar(app, ctx);
                    egui::CentralPanel::default()
                        .frame(
                            egui::Frame::central_panel(&ctx.style())
                                .fill(views::BG_CANVAS)
                                .inner_margin(egui::Margin::same(16)),
                        )
                        .show(ctx, |ui| views::render_autotune_card(app, hw, ui, ctx));
                },
            )
        })
        .last()
        .unwrap();
    let mut texts = Vec::new();
    for clipped in &output.shapes {
        collect_texts_from_shape(&clipped.shape, clipped.clip_rect, &mut texts);
    }
    texts
}

#[test]
fn autotune_populated_card_renders_results_and_restoration_without_overlap() {
    use zensmu_core::bench::autotune::{
        AutotuneAttempt, AutotuneCoreResult,
        AutotuneOutcome::{Cancelled, Completed, Failed},
        AutotunePhase, AutotuneReport,
        AutotuneRestoration::{Failed as RestoreFailed, Verified},
    };
    use zensmu_core::bench::{CoreBenchResult, CoreBenchStatus};

    let window_size = Vec2::new(960.0, 900.0);
    let hw = hw_9950x3d();
    for (outcome, restoration, recommendation_count, show_profile_actions) in [
        (Completed, Verified, Some(hw.topology.cores.len()), true),
        (Failed, RestoreFailed, None, false),
        (Completed, RestoreFailed, Some(1), false),
        (Cancelled, Verified, Some(1), false),
        (Completed, Verified, None, false),
        (Completed, Verified, Some(0), false),
    ] {
        let ctx = egui::Context::default();
        configure_dark_cockpit_theme(&ctx);
        let cores: Vec<_> = hw
            .topology
            .cores
            .iter()
            .map(|core| AutotuneCoreResult {
                index: core.index,
                original: match core.index {
                    0 => 2,
                    1 => -6,
                    _ => 0,
                },
                deepest_passed: Some(if core.index == 0 { -11 } else { -13 }),
                floor_reached: core.index != 0,
            })
            .collect();
        let attempts = hw
            .topology
            .cores
            .iter()
            .map(|core| AutotuneAttempt {
                phase: AutotunePhase::Verify,
                core_index: core.index,
                logical_cpu: core.linux_cpus[0],
                co: if core.index == 0 { -9 } else { -11 },
                result: Some(CoreBenchResult {
                    pass: 1,
                    core_index: core.index,
                    logical_cpu: core.linux_cpus[0],
                    status: CoreBenchStatus::Passed,
                    duration_secs: 120.0,
                    iterations: 40,
                    peak_freq_mhz: Some(5400.0),
                    peak_temp_c: Some(81.0),
                    peak_power_w: None,
                    min_voltage_v: None,
                    max_voltage_v: None,
                    mce_delta_corrected: 0,
                    mce_delta_uncorrected: 0,
                    new_mce_lines: Vec::new(),
                    error: None,
                }),
                dmesg_readable: Some(core.index != 0),
            })
            .collect::<Vec<_>>();
        let report = AutotuneReport {
            outcome,
            recommendation: recommendation_count
                .map(|count| attempts.iter().take(count).map(|a| (a.core_index, a.co)).collect()),
            attempts,
            restore_co: hw.topology.cores.iter().map(|core| (core.index, 0)).collect(),
            cores,
            restoration,
            error: None,
            restore_error: (restoration == RestoreFailed)
                .then(|| "Readback mismatch. Run zensmu rollback.".into()),
        };

        let mut app = ZensmuApp::new_for_test(Some(hw.clone()), Some(telemetry_9950x3d()));
        app.active_tab = Tab::CurveOptimizer;
        app.autotune.floor = Some(-13);
        app.autotune.last_report = Some(report);

        let texts = autotune_card_texts(&mut app, &hw, &ctx, window_size);
        assert_no_text_overlaps(&texts, "populated Auto Tune report");

        let title = find_text(&texts, "Per-core Auto Tune");
        assert!(find_text(&texts, "Original CO").rect.top() > title.rect.bottom());
        find_text(&texts, "Recommended CO");
        find_text(&texts, "+2");
        find_text(&texts, "Reached");
        find_text(
            &texts,
            "Kernel logs were unreadable for at least one check; MCE detection was limited.",
        );
        find_text(
            &texts,
            "A recommendation reflects only these tests and is never applied automatically.",
        );
        if show_profile_actions {
            let path = find_text(&texts, "Profile path:");
            let save = find_text(&texts, "Save Profile");
            let apply = find_text(&texts, "Preview & Apply Profile");
            assert!(path.clip_rect.contains_rect(path.rect));
            assert!(save.clip_rect.contains_rect(save.rect));
            assert!(apply.clip_rect.contains_rect(apply.rect));
            assert!(apply.rect.left() > save.rect.right());
            find_text(&texts, "Tune outcome: Completed");
            find_text(&texts, "Restoration: Verified");
            find_text(&texts, "-9");
        } else {
            assert!(
                !texts
                    .iter()
                    .any(|text| matches!(
                        text.text.as_str(),
                        "Profile path:" | "Save Profile" | "Preview & Apply Profile"
                    )),
                "profile controls shown for {outcome:?}, {restoration:?}, {recommendation_count:?}"
            );
        }
        if outcome == Failed {
            find_text(&texts, "Tune outcome: Failed");
            find_text(&texts, "Restoration: Failed");
            find_text(&texts, "Readback mismatch. Run zensmu rollback.");
            assert!(!texts.iter().any(|text| text.text == "-9"));
        }
    }
}

#[test]
fn autotune_live_panel_distinguishes_current_pending_and_unconfirmed_offsets() {
    use crate::elevate::{CliAction, ElevatedResult};
    use zensmu_core::bench::autotune::{
        AutotuneOutcome, AutotunePhase::{Neutral, Search, Verify}, AutotuneProgress::*,
        AutotuneReport, AutotuneRestoration,
    };

    let hw = hw_9950x3d();
    let core_index = hw.topology.cores[0].index;
    let logical_cpu = hw.topology.cores[0].linux_cpus[0];
    let neutral: BTreeMap<_, _> = hw.topology.cores.iter().map(|core| (core.index, 0)).collect();
    let offsets = |co| {
        let mut values = neutral.clone();
        values.insert(core_index, co);
        values
    };
    let active_core = format!("Active physical core {core_index}");
    let cpu = format!("Logical CPU {logical_cpu}");

    for (width, returns_report) in [(760.0, false), (1300.0, true)] {
        let ctx = egui::Context::default();
        configure_dark_cockpit_theme(&ctx);
        let mut app = ZensmuApp::new_for_test(Some(hw.clone()), None);
        app.active_tab = Tab::CurveOptimizer;
        app.autotune.probe_secs = 17;
        app.autotune.verify_secs = 61;
        app.runner.mark_in_flight_for_test(&CliAction::Autotune {
            floor: -13,
            probe_secs: 17,
            verify_secs: 61,
            dry_run: false,
        });
        let draw = |app: &mut ZensmuApp| {
            // Preserve the narrow layout while leaving room for the stacked activity log.
            let texts = autotune_card_texts(app, &hw, &ctx, Vec2::new(width, 1100.0));
            assert_no_text_overlaps(&texts, "live Auto Tune panel");
            texts
        };

        let texts = draw(&mut app);
        find_text(&texts, "Live tuning panel");
        find_text(&texts, "No offset readback yet");
        find_text(&texts, &format!("Core {core_index}: ?"));

        for event in [
            Started { offsets: offsets(3) },
            Setting { phase: Neutral, updates: vec![(core_index, 0)] },
            OffsetsVerified { offsets: neutral.clone() },
            Testing { phase: Neutral, core_index, logical_cpu, co: 0 },
        ] {
            app.autotune.record_progress(event);
        }
        let texts = draw(&mut app);
        let now = find_text(&texts, "Now");
        let next = find_text_below(&texts, "Next", now.rect.bottom());
        assert!(find_text(&texts, "Neutral baseline test.").rect.top() < next.rect.top());
        find_text(&texts, "If the baseline passes, start the per-core search.");
        find_text(&texts, "Current CO +0");
        find_text(&texts, "17 s per-core target");

        // Fill the activity log with earlier work. The bottom should follow new events.
        for core in &hw.topology.cores[1..] {
            app.autotune.record_progress(Testing {
                phase: Neutral,
                core_index: core.index,
                logical_cpu: core.linux_cpus[0],
                co: 0,
            });
        }
        for event in [
            Setting { phase: Search, updates: vec![(core_index, -5)] },
            OffsetsVerified { offsets: offsets(-5) },
            Testing { phase: Search, core_index, logical_cpu, co: -5 },
            ProbeFinished { core_index, co: -5, passed: true },
            Setting { phase: Search, updates: vec![(core_index, -10)] },
            OffsetsVerified { offsets: offsets(-10) },
            Testing { phase: Search, core_index, logical_cpu, co: -10 },
        ] {
            app.autotune.record_progress(event);
        }
        let texts = draw(&mut app);
        find_text(&texts, "Search step probe.");
        find_text(&texts, &active_core);
        find_text(&texts, &cpu);
        find_text(&texts, "Current CO -10");
        find_text(&texts, &format!("Core {core_index}: -10"));
        find_text(&texts, &format!("Probe: core {core_index} / CPU {logical_cpu} at -10 CO."));

        app.autotune.record_progress(ProbeFinished { core_index, co: -10, passed: false });
        let texts = draw(&mut app);
        find_text(&texts, "Return to the last passing CO; refine if the interval allows.");
        let probe = find_text(&texts, &format!("Probe: core {core_index} / CPU {logical_cpu} at -10 CO."));
        let rejected = find_text(&texts, &format!("Core {core_index}: -10 CO rejected."));
        assert!(rejected.rect.top() > probe.rect.bottom());
        assert!(!texts.iter().any(|text| text.text == active_core));

        app.autotune.record_progress(Setting { phase: Search, updates: vec![(core_index, -5)] });
        let texts = draw(&mut app);
        find_text(&texts, "Readback pending; last verified offsets");
        find_text(&texts, "Read back the offsets before continuing.");
        find_text(&texts, "Requested CO -5");
        find_text(&texts, "Last verified CO -10");
        assert!(!texts.iter().any(|text| text.text.starts_with("Current CO")));

        for event in [
            OffsetsVerified { offsets: offsets(-5) },
            Setting { phase: Search, updates: vec![(core_index, -7)] },
            OffsetsVerified { offsets: offsets(-7) },
            Testing { phase: Search, core_index, logical_cpu, co: -7 },
        ] {
            app.autotune.record_progress(event);
        }
        let texts = draw(&mut app);
        find_text(&texts, "Refinement probe.");
        find_text(&texts, "Current CO -7");

        // Skip the remaining probes and resume as search returns the core to neutral.
        for event in [
            Setting { phase: Search, updates: vec![(core_index, 0)] },
            OffsetsVerified { offsets: neutral.clone() },
            Setting { phase: Verify, updates: vec![(core_index, -5)] },
            OffsetsVerified { offsets: offsets(-5) },
            Testing { phase: Verify, core_index, logical_cpu, co: -5 },
        ] {
            app.autotune.record_progress(event);
        }
        let texts = draw(&mut app);
        find_text(&texts, "Final verification, one core at a time.");
        find_text(&texts, "61 s per-core target");
        find_text(&texts, "After verification, restore the original offsets.");

        app.autotune.stopping = true;
        let texts = draw(&mut app);
        find_text(&texts, "Stopping Auto Tune.");
        assert!(!texts.iter().any(|text| text.text == active_core));
        app.autotune.record_progress(Restoring);
        let texts = draw(&mut app);
        find_text(&texts, "Restoring the original offsets.");
        find_text(&texts, "Verify the restored offsets and finish the report.");
        app.autotune.record_progress(Restored { verified: false });

        app.runner.send_result_for_test(if returns_report {
            ElevatedResult::AutotuneFinished(Box::new(AutotuneReport {
                outcome: AutotuneOutcome::Cancelled,
                restoration: AutotuneRestoration::Failed,
                error: None,
                restore_error: Some("Restoration readback mismatch.".into()),
                attempts: Vec::new(),
                cores: Vec::new(),
                restore_co: [(core_index, 0)].into(),
                recommendation: None,
            }))
        } else {
            ElevatedResult::Error { title: "Per-core Auto Tune".into(), message: "No CLI output.".into() }
        });
        app.drain_cli_results(&ctx);
        let texts = draw(&mut app);
        find_text(&texts, "Current offsets unknown; last verified values below");
        find_text(&texts, &format!("Core {core_index}: -5"));
        find_text(&texts, "Restoration readback not verified.");
        assert!(!texts.iter().any(|text| text.text == active_core));
        assert!(!texts.iter().any(|text| text.text == "Current per-core CO (verified)"));
        if returns_report {
            find_text(&texts, "Check the restoration error before tuning again.");
            find_text(&texts, "Tune outcome: Cancelled");
            find_text(&texts, "Restoration: Failed");
        } else {
            find_text(&texts, "No final Auto Tune report.");
            find_text(&texts, "Check the CPU offsets before tuning again.");
            find_text(&texts, "No CLI output.");
        }
    }
}

#[test]
fn autotune_apply_preview_renders_cpu_scope_and_live_confirmation() {
    use crate::elevate::CliAction;
    use zensmu_core::types::{Mailbox, PlannedOp};

    let ctx = egui::Context::default();
    configure_dark_cockpit_theme(&ctx);
    let mut app = ZensmuApp::new_for_test(Some(hw_9950x3d()), Some(telemetry_9950x3d()));
    app.pending_modal = Some(DryRunModal {
        title: "Apply Auto Tune Profile".into(),
        ops: vec![PlannedOp {
            description: "Set CPU CO offset for core 0".into(),
            mailbox: Mailbox::Rsmu,
            opcode: 0x07,
            args: [0xFFF7, 0, 0, 0, 0, 0],
            current: Some("0".into()),
            target: "-9".into(),
            readback_unavailable: false,
            rollback_target: None,
        }],
        live_action: CliAction::AutotuneApply {
            updates: vec![(0, -9)],
            dry_run: false,
        },
    });

    let texts = render_settled_texts(&mut app, &ctx, Vec2::new(960.0, 660.0), 1.0, 5);
    assert!(texts.iter().any(|text| text
        .text
        .contains("Apply only the CPU per-core Curve Optimizer offsets shown below.")));
    assert!(texts
        .iter()
        .any(|text| text.text.contains("Nothing is saved for boot.")));
    let confirm = find_text(&texts, "Confirm & Apply (pkexec)");
    assert!(confirm.clip_rect.contains_rect(confirm.rect));
}

#[test]
fn autotune_refresh_recovers_action_after_external_owner_releases_lock() {
    use super::editors::{autotune_recovery_fixture, release_autotune_fixture_lock};
    use crate::elevate::{CliAction, ElevatedResult};
    use zensmu_core::bench::autotune::AutotuneRecoveryState;

    let (_dir, store, _) = autotune_recovery_fixture();
    let owner = store.try_lock().unwrap();
    let mut app = ZensmuApp::new_for_test(None, None);
    app.set_autotune_recovery_store_for_test(store.clone());
    let ctx = egui::Context::default();
    configure_dark_cockpit_theme(&ctx);
    let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 650.0));
    let draw = |app: &mut ZensmuApp, events| {
        render_interactive_frame(&ctx, viewport, events, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                views::render_curve_optimizer(app, ui, ctx);
            });
            views::render_autotune_recovery_modals(ctx, app);
        })
    };
    let refresh_label = "Refresh recovery status";
    find_text(&draw(&mut app, vec![]), refresh_label);
    assert_eq!(
        app.autotune.recovery.as_ref().unwrap().state,
        AutotuneRecoveryState::Running
    );
    release_autotune_fixture_lock(owner, &store);

    let click_refresh = |app: &mut ZensmuApp| {
        let texts = draw(app, vec![]);
        let button = find_text(&texts, refresh_label);
        assert!(button.clip_rect.intersect(viewport).contains_rect(button.rect));
        click_layout_button(button.rect.center(), |events| draw(app, events));
    };
    // The stale external-owner banner stays visible until an idle user explicitly refreshes it.
    app.bench.running = true;
    click_refresh(&mut app);
    assert_eq!(
        app.autotune.recovery.as_ref().unwrap().state,
        AutotuneRecoveryState::Running
    );
    app.bench.running = false;
    app.runner.mark_in_flight_for_test(&CliAction::CoGet);
    click_refresh(&mut app);
    assert_eq!(
        app.autotune.recovery.as_ref().unwrap().state,
        AutotuneRecoveryState::Running
    );
    app.runner.send_result_for_test(ElevatedResult::Error {
        title: "Read CPU CO".into(),
        message: "Fixture command done.".into(),
    });
    app.runner.poll_results();

    click_refresh(&mut app);
    let texts = draw(&mut app, vec![]);
    find_text(&texts, "Preview resume");
    assert!(!texts.iter().any(|text| text.text == refresh_label));
    assert!(!app.autotune.recovery_prompt);
    assert!(app.autotune.recovery_preview.is_none());
    assert!(app.pending_autotune_recovery_action.is_none());
    assert!(!app.runner.is_busy());
}

#[test]
fn autotune_dry_run_scrolls_to_cancel_on_short_viewport() {
    use crate::elevate::CliAction;
    use zensmu_core::types::{Mailbox, PlannedOp};

    for (size, needs_scroll) in [
        (Vec2::new(360.0, 208.0), true),
        (Vec2::new(960.0, 660.0), false),
    ] {
        let ctx = egui::Context::default();
        configure_dark_cockpit_theme(&ctx);
        let mut app = ZensmuApp::new_for_test(None, None);
        app.pending_modal = Some(DryRunModal {
            title: "Auto Tune".into(),
            ops: vec![PlannedOp {
                description: "Potential CPU CO probe for core 0".into(),
                mailbox: Mailbox::Rsmu,
                opcode: 0x07,
                args: [0xFFE7, 0, 0, 0, 0, 0],
                current: Some("0".into()),
                target: "-25".into(),
                readback_unavailable: false,
                rollback_target: None,
            }],
            live_action: CliAction::Autotune {
                floor: -25,
                probe_secs: 19,
                verify_secs: 47,
                dry_run: false,
            },
        });
        let viewport = Rect::from_min_size(Pos2::ZERO, size);
        let mut draw = |events| {
            render_interactive_frame(&ctx, viewport, events, |ctx| {
                views::render_dry_run_modal(&mut app, ctx);
            })
        };
        let fully_visible = |text: &RenderedText| {
            text.clip_rect.intersect(viewport).contains_rect(text.rect)
        };
        let actions_visible = |texts: &[RenderedText]| {
            ["Cancel", "Start Auto Tune (pkexec)"].iter().all(|label| {
                texts.iter().any(|text| text.text == *label && fully_visible(text))
            })
        };
        let mut texts = Vec::new();
        for _ in 0..5 {
            texts = draw(vec![]);
        }
        if needs_scroll {
            assert!(!actions_visible(&texts), "short viewport should need scrolling");
            let intro = texts
                .iter()
                .find(|text| text.text.starts_with("These rows show"))
                .expect("Auto Tune explanation is visible above the actions");
            draw(vec![
                egui::Event::PointerMoved(intro.rect.center()),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: Vec2::new(0.0, -600.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
            for _ in 0..8 {
                texts = draw(vec![]);
            }
        }

        for label in ["Cancel", "Start Auto Tune (pkexec)"] {
            let button = find_text(&texts, label);
            assert!(
                fully_visible(button),
                "{label} at {:?} is clipped by {:?} at {size:?}",
                button.rect,
                button.clip_rect.intersect(viewport)
            );
        }
        click_layout_button(find_text(&texts, "Cancel").rect.center(), draw);
        assert!(app.pending_modal.is_none());
        assert!(!app.runner.is_busy());
    }
}

#[test]
fn autotune_pending_restoration_and_readback_errors_are_visible() {
    use zensmu_core::bench::autotune::{AutotuneOutcome, AutotuneReport, AutotuneRestoration};

    let hw = hw_9950x3d();
    let mut app = ZensmuApp::new_for_test(Some(hw.clone()), None);
    app.autotune.last_report = Some(AutotuneReport {
        outcome: AutotuneOutcome::Cancelled,
        restoration: AutotuneRestoration::NotNeeded,
        error: None,
        restore_error: None,
        attempts: Vec::new(),
        cores: Vec::new(),
        restore_co: BTreeMap::new(),
        recommendation: None,
    });
    let ctx = egui::Context::default();
    configure_dark_cockpit_theme(&ctx);
    let draw = |app: &mut ZensmuApp| autotune_card_texts(app, &hw, &ctx, Vec2::new(1300.0, 800.0));
    find_text(&draw(&mut app), "Restoration: Not needed");

    app.autotune.recovery_pending = true;
    app.autotune.error = Some("The tuning operation failed.".into());
    app.autotune.co_readback_error = Some("Could not read current CPU CO: mailbox unavailable".into());
    let texts = draw(&mut app);
    find_text(&texts, "Restoration not performed; recovery is still pending.");
    assert!(!texts.iter().any(|text| text.text == "Restoration: Not needed"));
    find_text(&texts, "The tuning operation failed.");
    find_text(&texts, "Could not read current CPU CO: mailbox unavailable");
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
        ("Dashboard", Tab::Dashboard),
        ("CurveOptimizer", Tab::CurveOptimizer),
        ("CurveShaper", Tab::CurveShaper),
        ("PboLimits", Tab::PboLimits),
        ("ProfilesSafety", Tab::ProfilesSafety),
    ];

    // 1. All 5 tabs on both Desktop & APU across narrow tiled, zoomed, and ultrawide viewports.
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
