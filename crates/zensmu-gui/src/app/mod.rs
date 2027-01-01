//! Application state, telemetry polling thread, and dark cockpit theme for `zensmu-gui`.

mod actions;
mod helpers;
mod polling;
pub mod prefs;
mod state;
mod tuning;

#[cfg(test)]
mod tests;

pub use helpers::{
    clamp_ui_zoom, configure_dark_cockpit_theme, error_message_suggests_report,
    format_board_summary, open_url_in_browser,
};
pub use prefs::GuiPrefs;
pub use state::{
    BenchUiState, CpufreqUiDraft, DryRunModal, MemTestUiState, MonitorChartMetric, MonitorPeaks,
    PersistConfirmModal, PersistConfirmTarget, ProfileEditorState, RecorderUiState,
    ReportModalState, StatusToast, SweepUiState, Tab, TelemetrySample, ToastLevel,
    POLL_INTERVAL_OPTIONS_MS, TELEMETRY_RING_CAPACITY, UI_ZOOM_DEFAULT, UI_ZOOM_MAX, UI_ZOOM_MIN,
    UI_ZOOM_STEP,
};
pub use tuning::{
    ApuEditorState, CoEditorState, MemoryEditorState, PboEditorState, ShaperEditorState,
};

use crate::elevate::{is_running_as_root, CommandRunner};
use crate::views;
use eframe::egui;
use helpers::default_profile_template;
use state::TelemetryMsg;
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};
use zensmu_core::debug::{collect_platform_thermal_report, PlatformThermalConflictReport};
use zensmu_core::driver::{inspect_driver_status, DriverStatus};
use zensmu_core::hw::identity::{detect_hardware, HardwareContext};
use zensmu_core::metrics::{read_exporter_service_status, ExporterServiceStatus};
use zensmu_core::ops::co::CoSnapshot;
use zensmu_core::ops::memory::MemorySnapshot;
use zensmu_core::ops::pbo::PboStatus;
use zensmu_core::ops::pm_table::TelemetrySnapshot;
use zensmu_core::report::SystemBoardInfo;
use zensmu_core::safety::disclaimer;
use zensmu_core::safety::enforce::AppliedLimitsTracker;
use zensmu_core::safety::guard::BootLoopGuard;
use zensmu_core::safety::persist::{read_persist_status, PersistPaths, PersistStatus};
use zensmu_core::safety::snapshot::SnapshotStore;
use zensmu_core::transport::sysfs::SysfsTransport;
use zensmu_core::types::CurveShaperState;

/// Top-level `eframe` application state.
pub struct ZensmuApp {
    pub is_root: bool,
    pub hw: Option<HardwareContext>,
    pub hw_error: Option<String>,
    pub hw_error_suggests_report: bool,
    pub hw_error_hint: Option<&'static str>,
    pub driver_status: DriverStatus,
    pub board_info: SystemBoardInfo,
    pub board_caps: BTreeMap<String, u32>,
    pub clamp_warning: Option<String>,
    suppress_next_status_toast: bool,
    pub active_tab: Tab,
    pub ui_zoom: f32,
    pub sidebar_width: Option<f32>,
    persist_prefs: bool,

    // Live unprivileged telemetry
    pub samples: VecDeque<TelemetrySample>,
    pub latest_telemetry: Option<TelemetrySnapshot>,
    pub monitor_peaks: MonitorPeaks,
    pub throttle_tracker: zensmu_core::hw::throttle::ThrottleTracker,
    pub monitor_chart_left: MonitorChartMetric,
    pub monitor_chart_right: MonitorChartMetric,
    pub mem_channel_idx: Option<usize>,
    pub telemetry_error: Option<String>,
    pub telemetry_error_suggests_report: bool,
    pub telemetry_error_hint: Option<&'static str>,
    pub poll_interval_ms: u64,
    pub telemetry_paused: bool,
    telemetry_rx: Option<Receiver<TelemetryMsg>>,
    telemetry_stop: Arc<AtomicBool>,
    telemetry_pause_flag: Arc<AtomicBool>,
    telemetry_interval_flag: Arc<AtomicU64>,
    telemetry_repaint_pending: Arc<AtomicBool>,
    telemetry_viewport_hidden: Arc<AtomicBool>,
    start_time: Instant,

    // Privileged SMU state read via pkexec
    pub co_snapshot: Option<CoSnapshot>,
    pub shaper_state: Option<CurveShaperState>,
    pub pbo_status: Option<PboStatus>,
    pub memory_snapshot: Option<MemorySnapshot>,

    // Per-tab editor buffers
    pub co_editor: CoEditorState,
    pub shaper_editor: ShaperEditorState,
    pub pbo_editor: PboEditorState,
    pub apu_editor: ApuEditorState,
    pub memory_editor: MemoryEditorState,
    pub profile_editor: ProfileEditorState,

    // Unprivileged telemetry recording, Prometheus exporter, Core-Cycler, Memory Stress & Sweep
    pub recorder: RecorderUiState,
    pub exporter_status: ExporterServiceStatus,
    pub bench: BenchUiState,
    pub memtest: MemTestUiState,
    pub sweep: SweepUiState,

    // Unprivileged boot/resume persistence status & confirmation modal
    pub persist_status: PersistStatus,
    pub persist_confirm: Option<PersistConfirmModal>,
    pub acpi_report: PlatformThermalConflictReport,
    pub cpufreq_draft: CpufreqUiDraft,
    pub npu: zensmu_core::ops::npu::NpuSnapshot,
    pub npu_power_mode: zensmu_core::ops::npu::NpuPowerMode,
    pub tracked_limits: AppliedLimitsTracker,
    pub live_drift_warning: Option<String>,
    pub(super) last_dispatched_write: Option<crate::elevate::CliAction>,
    staging_persist_path: Option<PathBuf>,
    staging_profile_path: Option<PathBuf>,

    // Dry-run confirmation modal, first-write risk disclaimer, report modal & async pkexec runner
    pub disclaimer_accepted: bool,
    pub disclaimer_modal: Option<crate::elevate::CliAction>,
    pub pending_modal: Option<DryRunModal>,
    pub report_modal: ReportModalState,
    pub runner: CommandRunner,
    pub toast: Option<StatusToast>,
}

impl ZensmuApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        configure_dark_cockpit_theme(&cc.egui_ctx);

        let is_root = is_running_as_root();
        let runner = CommandRunner::new(is_root);
        let prefs = GuiPrefs::load_default();

        let acpi_report = collect_platform_thermal_report();
        let mut cpufreq_draft = CpufreqUiDraft::default();
        cpufreq_draft.sync_from_report(&acpi_report);
        let npu = zensmu_core::ops::npu::read_npu_snapshot();
        let npu_power_mode = npu
            .power_mode
            .unwrap_or(zensmu_core::ops::npu::NpuPowerMode::Default);
        let mut app = Self {
            is_root,
            hw: None,
            hw_error: None,
            hw_error_suggests_report: false,
            hw_error_hint: None,
            driver_status: inspect_driver_status(Path::new(
                zensmu_core::transport::sysfs::DEFAULT_SYSFS_PATH,
            )),
            board_info: SystemBoardInfo::detect_linux(),
            board_caps: BTreeMap::new(),
            clamp_warning: None,
            suppress_next_status_toast: false,
            active_tab: prefs.active_tab,
            ui_zoom: prefs.ui_zoom,
            sidebar_width: prefs.sidebar_width,
            persist_prefs: true,
            samples: VecDeque::with_capacity(TELEMETRY_RING_CAPACITY),
            latest_telemetry: None,
            monitor_peaks: MonitorPeaks::default(),
            throttle_tracker: zensmu_core::hw::throttle::ThrottleTracker::default(),
            monitor_chart_left: MonitorChartMetric::Ppt,
            monitor_chart_right: MonitorChartMetric::Tctl,
            mem_channel_idx: Some(0),
            telemetry_error: None,
            telemetry_error_suggests_report: false,
            telemetry_error_hint: None,
            poll_interval_ms: prefs.poll_interval_ms,
            telemetry_paused: false,
            telemetry_rx: None,
            telemetry_stop: Arc::new(AtomicBool::new(false)),
            telemetry_pause_flag: Arc::new(AtomicBool::new(false)),
            telemetry_interval_flag: Arc::new(AtomicU64::new(prefs.poll_interval_ms)),
            telemetry_repaint_pending: Arc::new(AtomicBool::new(false)),
            telemetry_viewport_hidden: Arc::new(AtomicBool::new(false)),
            start_time: Instant::now(),
            co_snapshot: None,
            shaper_state: None,
            pbo_status: None,
            memory_snapshot: None,
            co_editor: CoEditorState::default(),
            shaper_editor: ShaperEditorState::default(),
            pbo_editor: PboEditorState::default(),
            apu_editor: ApuEditorState::default(),
            memory_editor: MemoryEditorState::default(),
            profile_editor: ProfileEditorState::default(),
            recorder: RecorderUiState::with_detected_daemon_status(),
            exporter_status: read_exporter_service_status(),
            bench: BenchUiState::default(),
            memtest: MemTestUiState::default(),
            sweep: SweepUiState::default(),
            persist_status: read_persist_status(&PersistPaths::default(), None, None),
            persist_confirm: None,
            acpi_report,
            cpufreq_draft,
            npu,
            npu_power_mode,
            tracked_limits: AppliedLimitsTracker::default(),
            live_drift_warning: None,
            last_dispatched_write: None,
            staging_persist_path: None,
            staging_profile_path: None,
            disclaimer_accepted: disclaimer::is_acknowledged(),
            disclaimer_modal: None,
            pending_modal: None,
            report_modal: ReportModalState::default(),
            runner,
            toast: None,
        };

        app.set_ui_zoom(app.ui_zoom, &cc.egui_ctx);
        app.probe_hardware(&cc.egui_ctx);
        app.refresh_safety_files();
        app.refresh_persist_status();
        app
    }

    /// Count how many readable CO, Curve Shaper, and PBO parameters currently differ
    /// from the CPU's known factory stock defaults (parity with `zensmu top`).
    pub fn tuned_param_count(&self) -> usize {
        let mut count = 0usize;
        if let Some(co) = &self.co_snapshot {
            count += co.cores.iter().filter(|c| c.margin != 0).count();
            if co.igpu.is_some_and(|v| v != 0) {
                count += 1;
            }
        }
        if let Some(cs) = &self.shaper_state {
            for tier in zensmu_core::types::FreqTier::ALL {
                let m = cs.tier(tier);
                if m.low != 0 {
                    count += 1;
                }
                if m.med != 0 {
                    count += 1;
                }
                if m.high != 0 {
                    count += 1;
                }
            }
        }
        if let Some(pbo) = &self.pbo_status {
            let diff_f32 = |live: Option<f32>, stock: Option<u32>| -> bool {
                match (live, stock) {
                    (Some(l), Some(s)) if l.is_finite() => (l.round() as i64) != i64::from(s),
                    _ => false,
                }
            };
            if let Some(t) = &self.latest_telemetry {
                if diff_f32(t.ppt_limit_w, pbo.fused.ppt_w) {
                    count += 1;
                }
                if diff_f32(t.tdc_limit_a, pbo.fused.vdd_tdc_a) {
                    count += 1;
                }
                if diff_f32(t.edc_limit_a, pbo.fused.edc_a) {
                    count += 1;
                }
                if diff_f32(t.tctl_limit_c, pbo.fused.tjmax_c) {
                    count += 1;
                }
            }
            if pbo
                .scalar
                .is_some_and(|s| s.is_finite() && (s - 1.0).abs() > 0.05)
            {
                count += 1;
            }
        }
        count
    }

    /// Snapshot current persistent GUI preferences.
    pub fn current_prefs(&self) -> GuiPrefs {
        GuiPrefs {
            ui_zoom: self.ui_zoom,
            poll_interval_ms: self.poll_interval_ms,
            sidebar_width: self.sidebar_width,
            active_tab: self.active_tab,
        }
    }

    /// Persist GUI preferences to `~/.config/zensmu/gui.toml` when persistence is enabled.
    pub fn save_prefs(&self) {
        if !self.persist_prefs {
            return;
        }
        if let Some(path) = GuiPrefs::default_path() {
            let _ = self.current_prefs().save_to(&path);
        }
    }

    /// Switch active navigation tab, refreshing safety/daemon state for System.
    pub fn select_tab(&mut self, tab: Tab) {
        self.active_tab = tab;
        if tab == Tab::System {
            self.refresh_safety_files();
            self.refresh_persist_status();
            self.refresh_record_daemon_status();
            self.refresh_exporter_daemon_status();
            if !self.acpi_report.acpi_tables_accessible {
                self.acpi_report = collect_platform_thermal_report();
            }
        }
        self.save_prefs();
    }

    /// Record a user-chosen sidebar width and persist preferences.
    pub fn set_sidebar_width(&mut self, width: f32) {
        if width.is_finite() {
            self.sidebar_width = Some(width.clamp(176.0, 340.0));
            self.save_prefs();
        }
    }

    /// Set the interactive UI zoom factor (clamped to `0.85..=1.60`) and apply it to `egui`.
    pub fn set_ui_zoom(&mut self, zoom: f32, ctx: &egui::Context) {
        let clamped = clamp_ui_zoom(zoom);
        let changed = (self.ui_zoom - clamped).abs() > 0.0001;
        self.ui_zoom = clamped;
        ctx.set_zoom_factor(clamped);
        if changed {
            self.save_prefs();
        }
    }

    /// Adjust the interactive UI zoom factor by `delta` (e.g. `±UI_ZOOM_STEP`).
    pub fn adjust_ui_zoom(&mut self, delta: f32, ctx: &egui::Context) {
        self.set_ui_zoom(self.ui_zoom + delta, ctx);
    }

    /// Handle global keyboard shortcuts (`Ctrl +`/`=`, `Ctrl -`, `Ctrl 0`, `Ctrl 1..5`, `Ctrl P`).
    fn handle_keyboard_shortcuts(&mut self, ctx: &egui::Context) {
        let mut delta = 0.0_f32;
        let mut reset = false;
        let mut target_tab: Option<Tab> = None;
        let mut toggle_pause = false;
        let allow_nav_shortcuts = !ctx.wants_keyboard_input();

        ctx.input_mut(|i| {
            let cmd = egui::Modifiers::COMMAND;
            let cmd_shift = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;

            if i.consume_key(cmd, egui::Key::Plus)
                || i.consume_key(cmd_shift, egui::Key::Plus)
                || i.consume_key(cmd, egui::Key::Equals)
                || i.consume_key(cmd_shift, egui::Key::Equals)
            {
                delta += UI_ZOOM_STEP;
            }
            if i.consume_key(cmd, egui::Key::Minus) {
                delta -= UI_ZOOM_STEP;
            }
            if i.consume_key(cmd, egui::Key::Num0) {
                reset = true;
            }

            if allow_nav_shortcuts {
                if i.consume_key(cmd, egui::Key::Num1) {
                    target_tab = Some(Tab::Monitor);
                } else if i.consume_key(cmd, egui::Key::Num2) {
                    target_tab = Some(Tab::Cpu);
                } else if i.consume_key(cmd, egui::Key::Num3) {
                    target_tab = Some(Tab::Memory);
                } else if i.consume_key(cmd, egui::Key::Num4) {
                    target_tab = Some(Tab::Test);
                } else if i.consume_key(cmd, egui::Key::Num5) {
                    target_tab = Some(Tab::System);
                }
                if i.consume_key(cmd, egui::Key::P) {
                    toggle_pause = true;
                }
            }
        });

        if reset {
            self.set_ui_zoom(UI_ZOOM_DEFAULT, ctx);
        } else if delta != 0.0 {
            self.adjust_ui_zoom(delta, ctx);
        }
        if let Some(tab) = target_tab {
            self.select_tab(tab);
        }
        if toggle_pause && self.hw.is_some() {
            self.set_telemetry_paused(!self.telemetry_paused);
        }
    }

    /// Probe `/sys/kernel/ryzen_smu_drv/` read-only attributes without root.
    pub fn probe_hardware(&mut self, ctx: &egui::Context) {
        self.stop_telemetry_thread();
        self.board_caps.clear();
        self.clamp_warning = None;

        let transport = SysfsTransport::default();
        self.driver_status = inspect_driver_status(transport.sysfs_dir());
        match detect_hardware(&transport, true) {
            Ok(hw) => {
                let core_count = hw.topology.physical_cores;
                self.co_editor.per_core = vec![0; core_count];
                self.pbo_editor.clear_dirty();
                self.apu_editor.clear_dirty();
                if self.profile_editor.toml_text.is_empty() {
                    self.profile_editor.toml_text = default_profile_template(&hw);
                }
                if self.sweep.steps_input.trim().is_empty() {
                    self.sweep.steps_input = zensmu_core::bench::sweep::default_co_steps(&hw)
                        .into_iter()
                        .map(|s| s.to_string())
                        .collect::<Vec<_>>()
                        .join(",");
                }
                self.hw_error = None;
                self.hw_error_suggests_report = false;
                self.hw_error_hint = None;
                self.telemetry_error = None;
                self.telemetry_error_suggests_report = false;
                self.telemetry_error_hint = None;
                self.start_telemetry_thread(hw.clone(), ctx.clone());
                self.hw = Some(hw);
                self.runner.dispatch_unprivileged_status_probe(ctx.clone());
                self.set_toast(
                    ToastLevel::Success,
                    "Detected Ryzen SMU hardware (unprivileged telemetry active).",
                );
            }
            Err(err) => {
                self.hw = None;
                self.hw_error_suggests_report = err.suggests_report();
                self.hw_error_hint = err.report_hint();
                self.hw_error = Some(err.to_string());
                self.set_toast(
                    ToastLevel::Warning,
                    "ryzen_smu hardware probe unavailable — see banner above.",
                );
            }
        }
        self.refresh_persist_status();
    }

    /// Refresh read-only boot/resume persistence and systemd service status (unprivileged).
    pub fn refresh_persist_status(&mut self) {
        let host_codename = self.hw.as_ref().map(|h| h.codename);
        let host_cores = self.hw.as_ref().map(|h| h.topology.physical_cores);
        self.persist_status =
            read_persist_status(&PersistPaths::default(), host_codename, host_cores);
        self.profile_editor.boot_guard_tripped = self.persist_status.boot_guard_tripped;
    }

    /// Refresh on-disk snapshot and boot-loop guard indicators (read-only).
    pub fn refresh_safety_files(&mut self) {
        let guard = BootLoopGuard::default();
        self.profile_editor.boot_guard_tripped = guard.is_tripped();
        self.profile_editor.boot_guard_sentinel = guard.read_sentinel().ok().flatten();

        let store = SnapshotStore::default();
        self.profile_editor.has_boot_baseline = store.boot_baseline_path().exists();
        self.profile_editor.has_last_state = store.last_state_path().exists();
    }

    /// Render one full application frame into `ctx` (shared by `eframe::App::update` and
    /// headless `egui::Context` layout regression tests).
    pub(crate) fn render_ui(&mut self, ctx: &egui::Context) {
        self.telemetry_repaint_pending
            .store(false, Ordering::Release);
        let viewport_hidden = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        self.telemetry_viewport_hidden
            .store(viewport_hidden, Ordering::Relaxed);

        self.handle_keyboard_shortcuts(ctx);
        self.drain_telemetry();
        self.drain_bench();
        self.drain_memtest();
        self.drain_cli_results(ctx);

        if !viewport_hidden {
            if self.recorder.is_recording() {
                ctx.request_repaint_after(Duration::from_millis(500));
            }
            if self.bench.running || self.memtest.running {
                ctx.request_repaint_after(Duration::from_millis(250));
            }
        }

        ctx.data_mut(|d| {
            let next = d.get_temp::<(String, &'static str)>(egui::Id::new("zensmu_bios_help_next"));
            d.remove::<(String, &'static str)>(egui::Id::new("zensmu_bios_help_next"));
            if let Some(val) = next {
                d.insert_temp(egui::Id::new("zensmu_bios_help_cur"), val);
            } else {
                d.remove::<(String, &'static str)>(egui::Id::new("zensmu_bios_help_cur"));
            }
        });

        views::render_top_bar(self, ctx);
        views::render_bottom_bar(self, ctx);
        views::render_sidebar(self, ctx);

        egui::CentralPanel::default()
            .frame(
                egui::Frame::central_panel(&ctx.style())
                    .fill(views::BG_CANVAS)
                    .inner_margin(egui::Margin::same(16)),
            )
            .show(ctx, |ui| {
                views::render_banners(self, ui, ctx);

                egui::ScrollArea::vertical()
                    .id_salt(("main_scroll", self.active_tab))
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.active_tab {
                        Tab::Monitor => views::render_monitor(self, ui, ctx),
                        Tab::Cpu => views::render_cpu(self, ui, ctx),
                        Tab::Memory => views::render_memory_page(self, ui, ctx),
                        Tab::Test => views::render_test(self, ui, ctx),
                        Tab::System => views::render_system(self, ui, ctx),
                    });
            });

        views::render_dry_run_modal(self, ctx);
        views::render_persist_confirm_modal(self, ctx);
        views::render_disclaimer_modal(self, ctx);
        views::render_report_modal(self, ctx);
    }

    /// Construct a deterministic `ZensmuApp` for headless layout tests without spawning
    /// background sysfs threads or touching host hardware.
    #[cfg(test)]
    pub(crate) fn new_for_test(
        hw: Option<HardwareContext>,
        latest_telemetry: Option<TelemetrySnapshot>,
    ) -> Self {
        let mut co_editor = CoEditorState::default();
        if let Some(ref h) = hw {
            co_editor.per_core = vec![0; h.topology.physical_cores];
        }
        let mut samples = VecDeque::with_capacity(TELEMETRY_RING_CAPACITY);
        let mut monitor_peaks = MonitorPeaks::default();
        let mut throttle_tracker = zensmu_core::hw::throttle::ThrottleTracker::default();
        if let Some(ref snap) = latest_telemetry {
            monitor_peaks.record(snap);
            throttle_tracker.record(snap.throttle.as_ref(), std::time::Instant::now());
            for i in 0..4 {
                samples.push_back(TelemetrySample {
                    elapsed_s: i as f64 * 0.5,
                    snapshot: snap.clone(),
                });
            }
        }
        let hw_loaded = hw.is_some();
        let hw_drv_version = hw.as_ref().map(|h| h.driver.drv_version.clone());
        Self {
            is_root: false,
            hw,
            hw_error: None,
            hw_error_suggests_report: false,
            hw_error_hint: None,
            driver_status: DriverStatus {
                sysfs_path: zensmu_core::transport::sysfs::DEFAULT_SYSFS_PATH.into(),
                loaded: hw_loaded,
                drv_version: hw_drv_version,
                module_installed: hw_loaded,
                module_path: None,
                dkms_installed: false,
                dkms_status: None,
                bundled_dkms_available: true,
                zensmu_managed_dkms: false,
                kernel_headers_installed: true,
                autoload_configured: false,
                kernel_release: "7.3.6-3-cachyos".into(),
                distro_family: zensmu_core::driver::DistroFamily::Arch,
                distro_name: "CachyOS".into(),
                summary: "test".into(),
                recommended_command: "sudo zensmu driver install".into(),
                manual_commands: Vec::new(),
                secure_boot: zensmu_core::driver::SecureBootStatus::default(),
            },
            board_info: SystemBoardInfo::default(),
            board_caps: BTreeMap::new(),
            clamp_warning: None,
            suppress_next_status_toast: false,
            active_tab: Tab::Monitor,
            ui_zoom: UI_ZOOM_DEFAULT,
            sidebar_width: None,
            persist_prefs: false,
            samples,
            latest_telemetry,
            monitor_peaks,
            throttle_tracker,
            monitor_chart_left: MonitorChartMetric::Ppt,
            monitor_chart_right: MonitorChartMetric::Tctl,
            mem_channel_idx: Some(0),
            telemetry_error: None,
            telemetry_error_suggests_report: false,
            telemetry_error_hint: None,
            poll_interval_ms: 500,
            telemetry_paused: false,
            telemetry_rx: None,
            telemetry_stop: Arc::new(AtomicBool::new(false)),
            telemetry_pause_flag: Arc::new(AtomicBool::new(false)),
            telemetry_interval_flag: Arc::new(AtomicU64::new(500)),
            telemetry_repaint_pending: Arc::new(AtomicBool::new(false)),
            telemetry_viewport_hidden: Arc::new(AtomicBool::new(false)),
            start_time: Instant::now(),
            co_snapshot: None,
            shaper_state: None,
            pbo_status: None,
            memory_snapshot: None,
            co_editor,
            shaper_editor: ShaperEditorState::default(),
            pbo_editor: PboEditorState::default(),
            apu_editor: ApuEditorState::default(),
            memory_editor: MemoryEditorState::default(),
            profile_editor: ProfileEditorState::default(),
            recorder: RecorderUiState::default(),
            exporter_status: ExporterServiceStatus {
                service_name: zensmu_core::metrics::USER_EXPORTER_SERVICE_NAME.into(),
                installed: true,
                enabled: false,
                active: false,
                state: "disabled".into(),
                endpoint: format!(
                    "http://{}/metrics",
                    zensmu_core::metrics::DEFAULT_METRICS_LISTEN
                ),
            },
            bench: BenchUiState::default(),
            memtest: MemTestUiState::default(),
            sweep: SweepUiState::default(),
            persist_status: PersistStatus {
                active_profile_path: zensmu_core::safety::persist::DEFAULT_ACTIVE_PROFILE_PATH
                    .into(),
                active_profile_exists: false,
                active_profile_valid: None,
                active_profile_error: None,
                active_profile_codename: None,
                modules_load_configured: true,
                service_name: zensmu_core::safety::persist::DEFAULT_SERVICE_NAME.into(),
                service_installed: true,
                service_enabled: false,
                service_state: "disabled".into(),
                resume_hook_installed: true,
                boot_guard_tripped: false,
                enforce_service_name: zensmu_core::safety::persist::DEFAULT_ENFORCE_SERVICE_NAME
                    .into(),
                enforce_service_installed: true,
                enforce_service_enabled: false,
                enforce_service_active: false,
                enforce_service_state: "disabled".into(),
            },
            persist_confirm: None,
            acpi_report: PlatformThermalConflictReport::default(),
            cpufreq_draft: CpufreqUiDraft::default(),
            npu: zensmu_core::ops::npu::NpuSnapshot::default(),
            npu_power_mode: zensmu_core::ops::npu::NpuPowerMode::Default,
            tracked_limits: AppliedLimitsTracker::default(),
            live_drift_warning: None,
            last_dispatched_write: None,
            staging_persist_path: None,
            staging_profile_path: None,
            disclaimer_accepted: true,
            disclaimer_modal: None,
            pending_modal: None,
            report_modal: ReportModalState::default(),
            runner: CommandRunner::new(false),
            toast: None,
        }
    }
}

impl Drop for ZensmuApp {
    fn drop(&mut self) {
        self.save_prefs();
        let _ = self.recorder.stop();
        self.telemetry_stop.store(true, Ordering::Relaxed);
        self.bench.stop_flag.store(true, Ordering::Relaxed);
        self.memtest.stop_flag.store(true, Ordering::Relaxed);
        self.cleanup_staging_persist();
        self.cleanup_staging_profile();
    }
}

impl eframe::App for ZensmuApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.render_ui(ctx);
    }
}
