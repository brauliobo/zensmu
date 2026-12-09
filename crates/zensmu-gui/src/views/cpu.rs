//! Unified CPU Tuning tab (`Tab::Cpu`): Curve Optimizer, Zen 5 Curve Shaper, PBO & APU limits.

use super::curve::render_curve_optimizer_section;
use super::power::render_power_boost_section;
use super::shaper::render_curve_shaper_section;
use super::widgets::render_tab_header;
use crate::app::ZensmuApp;
use eframe::egui::{self, Ui};

/// Tab 2 (`Ctrl+2`): Unified CPU Tuning (Curve Optimizer, Curve Shaper if supported, PBO & APU limits).
pub fn render_cpu(app: &mut ZensmuApp, ui: &mut Ui, ctx: &egui::Context) {
    render_tab_header(
        ui,
        "CPU Tuning",
        "Curve Optimizer, Zen 5 Curve Shaper (when supported), PBO limits & APU DPTC. Every write previews --dry-run first.",
    );

    render_curve_optimizer_section(app, ui, ctx);
    render_curve_shaper_section(app, ui, ctx);
    ui.add_space(12.0);
    render_power_boost_section(app, ui, ctx);
}
