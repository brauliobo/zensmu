//! Left navigation sidebar and responsive, top-down hardware summary card.

use crate::app::{Tab, ZensmuApp};
use crate::views::theme::*;
use crate::views::widgets::{card_frame, panel_frame};
use eframe::egui::{self, Color32, FontId, RichText, Stroke, Ui};

const SIDEBAR_MIN_WIDTH: f32 = 216.0;
const SIDEBAR_COMPACT_MIN_WIDTH: f32 = 176.0;
const SIDEBAR_DEFAULT_WIDTH: f32 = 272.0;
const SIDEBAR_MAX_WIDTH: f32 = 340.0;
const SIDEBAR_MAX_VIEWPORT_FRACTION: f32 = 0.28;
const SYSTEM_CARD_MIN_GAP: f32 = 10.0;
const SYSTEM_KV_MIN_GAP: f32 = 8.0;

/// Compute the responsive `(default_width, min_width, max_width)` bounds for the left sidebar
/// given the current logical viewport width.
pub(crate) fn sidebar_width_bounds(viewport_width: f32) -> (f32, f32, f32) {
    let min_w = if viewport_width < 820.0 {
        SIDEBAR_COMPACT_MIN_WIDTH
    } else {
        SIDEBAR_MIN_WIDTH
    };
    let max_frac = if viewport_width < 820.0 {
        0.31
    } else {
        SIDEBAR_MAX_VIEWPORT_FRACTION
    };
    let max_w = (viewport_width * max_frac).clamp(min_w, SIDEBAR_MAX_WIDTH);
    let default_w = (viewport_width * 0.19).clamp(SIDEBAR_DEFAULT_WIDTH.min(max_w), max_w);
    (default_w, min_w, max_w)
}

/// Left sidebar navigation and adaptive hardware summary card.
pub fn render_sidebar(app: &mut ZensmuApp, ctx: &egui::Context) {
    let viewport_w = ctx.screen_rect().width();
    let (auto_default_w, min_w, max_w) = sidebar_width_bounds(viewport_w);
    let default_w = app
        .sidebar_width
        .map(|w| w.clamp(min_w, max_w))
        .unwrap_or(auto_default_w);

    let panel_resp = egui::SidePanel::left("sidebar")
        .resizable(true)
        .default_width(default_w)
        .width_range(min_w..=max_w)
        .frame(panel_frame(egui::Margin::same(12)))
        .show(ctx, |ui| {
            let panel_avail_h = ui.available_height();
            egui::ScrollArea::vertical()
                .id_salt("sidebar_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let top_y = ui.cursor().top();

                    ui.label(
                        RichText::new("NAVIGATION")
                            .small()
                            .strong()
                            .color(TEXT_MUTED),
                    );
                    ui.add_space(6.0);

                    let tabs = [
                        (
                            Tab::Monitor,
                            "Monitor",
                            "Telemetry, clocks & memory",
                            "Ctrl+1",
                        ),
                        (Tab::Cpu, "CPU", "Curve Optimizer, Shaper & PBO", "Ctrl+2"),
                        (Tab::Memory, "Memory", "Timings, SPD & BIOS/SMN", "Ctrl+3"),
                        (Tab::Test, "Test", "Core-Cycler & undervolt sweep", "Ctrl+4"),
                        (
                            Tab::System,
                            "System",
                            "Profiles, persistence & safety",
                            "Ctrl+5",
                        ),
                    ];
                    let _ = app.hw.as_ref();

                    for (tab, title, subtitle, shortcut) in tabs {
                        let selected = app.active_tab == tab;
                        let mut prepared = egui::Frame::NONE
                            .corner_radius(egui::CornerRadius::same(6))
                            .inner_margin(egui::Margin::symmetric(10, 6))
                            .begin(ui);

                        {
                            let inner = &mut prepared.content_ui;
                            inner.set_width(inner.available_width());
                            inner.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.label(RichText::new(title).strong().color(if selected {
                                    TEXT_BRIGHT
                                } else {
                                    TEXT_PRIMARY
                                }));
                                ui.label(RichText::new(subtitle).small().color(TEXT_MUTED));
                            });
                        }

                        let resp = prepared
                            .allocate_space(ui)
                            .interact(egui::Sense::click())
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(format!("Switch to {title} ({shortcut})"));

                        if selected {
                            prepared.frame.fill = tinted_bg(ACCENT_CRIMSON, SIDEBAR_SELECTED_ALPHA);
                            prepared.frame.stroke = Stroke::new(1.0_f32, ACCENT_CRIMSON);
                        } else if resp.hovered() {
                            prepared.frame.fill = BG_HOVERED;
                            prepared.frame.stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
                        } else {
                            prepared.frame.fill = Color32::TRANSPARENT;
                            prepared.frame.stroke = Stroke::NONE;
                        }
                        prepared.paint(ui);

                        if resp.clicked() {
                            app.select_tab(tab);
                        }
                        ui.add_space(3.0);
                    }

                    // Push the SYSTEM card toward the bottom when vertical space permits,
                    // while staying strictly top-down (never using `Layout::bottom_up`) so
                    // labels never invert or collide with navigation tabs on short/zoomed windows.
                    let sys_h_id = ui.make_persistent_id("sidebar_system_card_height");
                    let last_sys_h = ui.data(|d| d.get_temp::<f32>(sys_h_id)).unwrap_or(0.0);
                    let used_nav_h = (ui.cursor().top() - top_y).max(0.0);
                    let spacer = if last_sys_h > 0.0 {
                        (panel_avail_h - used_nav_h - last_sys_h - 2.0).max(SYSTEM_CARD_MIN_GAP)
                    } else {
                        SYSTEM_CARD_MIN_GAP
                    };
                    ui.add_space(spacer);

                    let card_resp =
                        card_frame()
                            .inner_margin(egui::Margin::same(12))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                render_system_card_contents(app, ui);
                            });
                    let measured_h = card_resp.response.rect.height();
                    if (measured_h - last_sys_h).abs() > 1.0 {
                        ui.data_mut(|d| d.insert_temp(sys_h_id, measured_h));
                        ctx.request_repaint();
                    }
                });
        });

    // Persist user-driven sidebar width changes without overwriting preferences on viewport resize.
    let state_id = egui::Id::new("sidebar_last_dims");
    let rendered_w = panel_resp.response.rect.width();
    let prev: Option<(f32, f32)> = ctx.data(|d| d.get_temp(state_id));
    if let Some((prev_panel_w, prev_viewport_w)) = prev {
        if (viewport_w - prev_viewport_w).abs() < 1.0 && (rendered_w - prev_panel_w).abs() > 1.5 {
            app.set_sidebar_width(rendered_w);
        }
    }
    ctx.data_mut(|d| d.insert_temp(state_id, (rendered_w, viewport_w)));
}

fn measure_text_width(ui: &Ui, text: &str, font: &FontId) -> f32 {
    ui.fonts(|fonts| {
        fonts
            .layout_no_wrap(text.to_string(), font.clone(), TEXT_PRIMARY)
            .size()
            .x
    })
}

fn render_system_card_contents(app: &ZensmuApp, ui: &mut Ui) {
    ui.label(RichText::new("SYSTEM").small().strong().color(TEXT_MUTED));
    ui.add_space(6.0);

    let cli_name = app
        .runner
        .zensmu_bin()
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("zensmu")
        .to_string();

    let mut rows: Vec<(&'static str, String)> = Vec::with_capacity(5);
    if let Some(hw) = &app.hw {
        rows.push(("Codename", hw.codename.slug().to_string()));
        rows.push((
            "Topology",
            format!(
                "{}C / {}T ({} CCD)",
                hw.topology.physical_cores, hw.topology.logical_cpus, hw.topology.ccd_count
            ),
        ));
        rows.push(("ryzen_smu", hw.driver.drv_version.clone()));
        if let Some(ver) = hw.driver.pm_table_version {
            rows.push(("PM Table", format!("0x{ver:08X}")));
        }
    } else {
        ui.label(RichText::new("No SMU hardware").small().color(ACCENT_AMBER));
        ui.add_space(4.0);
    }
    rows.push(("CLI", cli_name));

    let small_size = ui
        .style()
        .text_styles
        .get(&egui::TextStyle::Small)
        .map(|f| f.size)
        .unwrap_or(13.5);
    let key_font = FontId::proportional(small_size);
    let val_font = FontId::monospace(small_size);

    let avail_w = ui.available_width();
    let row_widths: Vec<(f32, f32)> = rows
        .iter()
        .map(|(k, v)| {
            (
                measure_text_width(ui, k, &key_font),
                measure_text_width(ui, v, &val_font),
            )
        })
        .collect();

    // Use a consistent layout across all rows in the card: inline key/value when
    // every row comfortably fits on one line, otherwise a clean stacked layout.
    let all_fit_inline = row_widths
        .iter()
        .all(|&(kw, vw)| kw + SYSTEM_KV_MIN_GAP + vw + 4.0 <= avail_w);

    if all_fit_inline {
        for (idx, ((key, val), (kw, vw))) in rows.iter().zip(row_widths.iter()).enumerate() {
            if idx > 0 {
                ui.add_space(2.0);
            }
            let gap = (avail_w - kw - vw).max(SYSTEM_KV_MIN_GAP);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.add(
                    egui::Label::new(RichText::new(*key).font(key_font.clone()).color(TEXT_MUTED))
                        .extend(),
                );
                ui.add_space(gap);
                ui.add(
                    egui::Label::new(
                        RichText::new(val)
                            .font(val_font.clone())
                            .color(TEXT_PRIMARY),
                    )
                    .extend(),
                );
            });
        }
    } else {
        for (idx, (key, val)) in rows.iter().enumerate() {
            if idx > 0 {
                ui.add_space(4.0);
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(RichText::new(*key).font(key_font.clone()).color(TEXT_MUTED));
                ui.add(
                    egui::Label::new(
                        RichText::new(val)
                            .font(val_font.clone())
                            .color(TEXT_PRIMARY),
                    )
                    .wrap(),
                );
            });
        }
    }
}
