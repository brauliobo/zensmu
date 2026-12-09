//! `btop`/`htop`-inspired live terminal UI (`zensmu top`).
//!
//! Works unprivileged out of the box by polling the read-only `pm_table` sysfs
//! endpoint (`0444`). When elevated privileges are available, also reads back
//! Curve Optimizer margins, Zen 5 Curve Shaper matrix, and PBO status/fused
//! limits via the SMU mailbox.

mod actions;
mod app;
mod bench;
mod format;
mod history;
mod input;
mod palette;
mod plan;
mod render;
mod terminal;
mod tuning;
mod types;

#[cfg(test)]
mod tests;

use app::App;
use crossterm::event::{self, Event};
use render::draw_ui;
use std::time::{Duration, Instant};
use terminal::{tty_io_err, TerminalGuard};

/// Minimum allowed telemetry polling interval (ms).
pub const MIN_INTERVAL_MS: u64 = 100;
/// Maximum allowed telemetry polling interval (ms).
pub const MAX_INTERVAL_MS: u64 = 10_000;
/// Number of historical telemetry samples retained per metric.
pub const HISTORY_CAPACITY: usize = 120;

pub(super) const UNPRIV_MAILBOX_NOTE: &str =
    "Run with sudo for Curve Optimizer / Shaper / PBO mailbox readback";

// ---------------------------------------------------------------------------
// TUI entrypoint
// ---------------------------------------------------------------------------

/// Launch the interactive `btop`/`htop`-inspired `zensmu top` live TUI.
pub fn run_tui(
    runtime_transport: std::sync::Arc<dyn zensmu_core::transport::SmuTransport>,
    hw: &zensmu_core::hw::identity::HardwareContext,
    interval_ms: u64,
    snapshot_store: zensmu_core::safety::snapshot::SnapshotStore,
    persist_paths: zensmu_core::safety::persist::PersistPaths,
) -> zensmu_core::Result<()> {
    let mut guard = TerminalGuard::new()?;
    let mut app = App::with_runtime(
        interval_ms,
        runtime_transport.clone(),
        snapshot_store,
        persist_paths,
    );
    let transport = runtime_transport.as_ref();

    // Initial unprivileged PM table read + best-effort mailbox, memory & persistence readback.
    app.poll_telemetry(transport, hw);
    app.refresh_mailbox(transport, hw);
    app.refresh_memory(transport, hw);
    app.refresh_persist_status(hw);

    let terminal_result = run_event_loop(&mut guard, &mut app, transport, hw);
    finish_tui(&mut app, terminal_result)
}

fn run_event_loop(
    guard: &mut TerminalGuard,
    app: &mut App,
    transport: &dyn zensmu_core::transport::SmuTransport,
    hw: &zensmu_core::hw::identity::HardwareContext,
) -> std::io::Result<()> {
    let mut last_tick = Instant::now();

    loop {
        app.drain_bench_events(transport, hw);
        guard.terminal.draw(|frame| draw_ui(frame, app, hw))?;

        let tick_duration = Duration::from_millis(app.interval_ms);
        let timeout = tick_duration
            .checked_sub(last_tick.elapsed())
            .unwrap_or(Duration::ZERO)
            .min(Duration::from_millis(100));

        if event::poll(timeout)? {
            match event::read()? {
                Event::Key(key) if app.handle_key(key, transport, hw) => break,
                Event::Mouse(mouse) if app.handle_mouse(mouse, transport, hw) => break,
                _ => {}
            }
        }

        if !app.paused && last_tick.elapsed() >= tick_duration {
            app.poll_telemetry(transport, hw);
            last_tick = Instant::now();
        }
    }

    Ok(())
}

fn finish_tui(app: &mut App, terminal_result: std::io::Result<()>) -> zensmu_core::Result<()> {
    let shutdown_result = app.bench.stop_and_join();
    if let Some(mut rec) = app.recorder.take() {
        let _ = rec.flush();
    }

    match (terminal_result, shutdown_result) {
        (Err(terminal), Err(shutdown)) => Err(tty_io_err(std::io::Error::new(
            terminal.kind(),
            format!("{terminal}; {shutdown}"),
        ))),
        (Err(terminal), Ok(())) => Err(tty_io_err(terminal)),
        (Ok(()), shutdown) => shutdown,
    }
}
