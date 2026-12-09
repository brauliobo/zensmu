//! Dedicated Stability Testing & Undervolt Sweep tab (`Tab::Test`).

use super::bench::render_core_cycler_card;
use super::memtest::render_memory_stress_card;
use super::sweep::render_undervolt_sweep_card;
use super::widgets::render_tab_header;
use crate::app::ZensmuApp;
use eframe::egui::{self, Ui};

/// Tab 4 (`Ctrl+4`): Stability Testing & Automated Undervolt Sweep.
pub fn render_test(app: &mut ZensmuApp, ui: &mut Ui, ctx: &egui::Context) {
    render_tab_header(
        ui,
        "Stability Testing & Sweeps",
        "Run unprivileged per-core Core-Cycler tests, L3-bypassing Memory Stress verification, or automated fail-fast Undervolt Sweeps.",
    );

    render_core_cycler_card(app, ui, ctx);
    ui.add_space(12.0);
    render_memory_stress_card(app, ui, ctx);

    if let Some(hw) = app.hw.clone() {
        ui.add_space(12.0);
        render_undervolt_sweep_card(app, &hw, ui, ctx);
    }
}
