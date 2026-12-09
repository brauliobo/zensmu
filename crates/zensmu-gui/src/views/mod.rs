//! Dark cockpit UI panels, plots, tuning controls, and confirmation modals.

mod bench;
mod chrome;
mod cpu;
mod curve;
mod dashboard;
mod memory;
mod memtest;
mod modals;
mod power;
mod profiles;
mod shaper;
mod sweep;
mod test;
mod theme;
mod widgets;

#[cfg(test)]
pub(crate) use chrome::sidebar_width_bounds;
pub use chrome::{render_banners, render_bottom_bar, render_sidebar, render_top_bar};
pub use cpu::render_cpu;
pub use dashboard::render_monitor;
pub use memory::render_memory_page;
pub use modals::{
    render_disclaimer_modal, render_dry_run_modal, render_persist_confirm_modal,
    render_report_modal,
};
pub use profiles::render_system;
pub use test::render_test;
pub use theme::*;
#[cfg(test)]
pub use widgets::compact_cpu_label;
#[cfg(test)]
pub(crate) use widgets::split_or_wrap_row;
