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
/// Launch options passed from `zensmu top` CLI flags into the TUI runtime.
pub struct TuiLaunchOptions {
    pub interval_ms: u64,
    pub initial_tab: Option<String>,
    pub auto_driver: bool,
    pub auto_driver_owned: bool,
    pub sysfs_path: Option<std::path::PathBuf>,
}

/// Run the interactive `zensmu top` terminal dashboard.
///
/// Returns `Ok(true)` if the user triggered seamless `sudo` privilege elevation
/// (`'S'` key while unprivileged) and the elevated child process ran to completion.
pub fn run_tui(
    runtime_transport: std::sync::Arc<dyn zensmu_core::transport::SmuTransport>,
    hw: &zensmu_core::hw::identity::HardwareContext,
    opts: TuiLaunchOptions,
    snapshot_store: zensmu_core::safety::snapshot::SnapshotStore,
    persist_paths: zensmu_core::safety::persist::PersistPaths,
) -> zensmu_core::Result<bool> {
    let mut app = App::with_runtime(
        opts.interval_ms,
        runtime_transport.clone(),
        snapshot_store,
        persist_paths,
    );
    if let Some(tab) = opts
        .initial_tab
        .as_deref()
        .and_then(types::ViewTab::from_cli_name)
    {
        app.active_tab = tab;
    }
    let transport = runtime_transport.as_ref();

    let terminal_result = {
        let mut guard = TerminalGuard::new()?;
        // Initial unprivileged PM table read + best-effort mailbox, memory & persistence readback.
        app.poll_telemetry(transport, hw);
        app.refresh_mailbox(transport, hw);
        app.refresh_memory(transport, hw);
        app.refresh_persist_status(hw);
        run_event_loop(&mut guard, &mut app, transport, hw)
    };
    finish_tui(&mut app, terminal_result)?;

    if app.request_elevate {
        let exe = std::env::current_exe().map_err(|e| {
            zensmu_core::Error::InvalidInput(format!("failed to locate zensmu binary: {e}"))
        })?;
        let mut cmd = std::process::Command::new("sudo");
        cmd.arg("--").arg(exe);
        if let Some(ref sysfs_path) = opts.sysfs_path {
            cmd.arg("--sysfs-path").arg(sysfs_path);
        }
        cmd.arg("top")
            .arg("--interval")
            .arg(format!("{}ms", app.interval_ms))
            .arg("--tab")
            .arg(app.active_tab.as_cli_name());
        if opts.auto_driver {
            cmd.arg("--auto-driver");
        }
        if opts.auto_driver_owned {
            cmd.arg("--auto-driver-owned");
        }
        let status = cmd.status().map_err(|e| {
            zensmu_core::Error::InvalidInput(format!("failed to launch sudo elevation: {e}"))
        })?;
        return Ok(status.success());
    }

    Ok(false)
}

fn compute_event_poll_timeout(
    paused: bool,
    bench_running: bool,
    interval_ms: u64,
    elapsed_since_tick: Duration,
) -> Duration {
    if paused {
        // Never busy-spin at Duration::ZERO while paused; wake periodically only
        // for responsive key input (or background bench progress updates).
        return if bench_running {
            Duration::from_millis(100)
        } else {
            Duration::from_millis(250)
        };
    }
    let tick_duration = Duration::from_millis(interval_ms);
    tick_duration
        .checked_sub(elapsed_since_tick)
        .unwrap_or(Duration::ZERO)
        .min(Duration::from_millis(100))
}

fn run_event_loop(
    guard: &mut TerminalGuard,
    app: &mut App,
    transport: &dyn zensmu_core::transport::SmuTransport,
    hw: &zensmu_core::hw::identity::HardwareContext,
) -> std::io::Result<()> {
    let mut last_tick = Instant::now();
    let mut needs_draw = true;

    loop {
        let prev_running = app.bench.running;
        app.drain_bench_events(transport, hw);
        if app.bench.running || prev_running || needs_draw {
            guard.terminal.draw(|frame| draw_ui(frame, app, hw))?;
            needs_draw = false;
        }

        let tick_duration = Duration::from_millis(app.interval_ms);
        let timeout = compute_event_poll_timeout(
            app.paused,
            app.bench.running,
            app.interval_ms,
            last_tick.elapsed(),
        );

        if event::poll(timeout)? {
            match event::read()? {
                Event::Key(key) if app.handle_key(key, transport, hw) => break,
                Event::Mouse(mouse) if app.handle_mouse(mouse, transport, hw) => break,
                _ => {}
            }
            needs_draw = true;
        }

        if app.paused {
            // Keep last_tick fresh so resuming starts cleanly without a burst tick.
            last_tick = Instant::now();
        } else if last_tick.elapsed() >= tick_duration {
            app.poll_telemetry(transport, hw);
            last_tick = Instant::now();
            needs_draw = true;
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

#[cfg(test)]
mod loop_tests {
    use super::compute_event_poll_timeout;
    use std::time::Duration;

    #[test]
    fn paused_event_loop_never_busy_spins_at_zero_timeout() {
        let idle = compute_event_poll_timeout(true, false, 500, Duration::from_secs(60));
        assert!(idle >= Duration::from_millis(200), "got {idle:?}");
        let with_bench = compute_event_poll_timeout(true, true, 500, Duration::from_secs(60));
        assert!(
            with_bench >= Duration::from_millis(50),
            "got {with_bench:?}"
        );
    }
}
