//! Core TUI `App` state, polling, mailbox refresh, and live recording.

use super::bench::TuiBenchState;
use super::format::clamp_interval_ms;
use super::history::TelemetryHistory;
use super::types::{
    ConfirmModal, FlashKind, MailboxState, MonitorChartMetric, TuneParam, TuneValue, UiHitboxes,
    ViewTab,
};
use super::{HISTORY_CAPACITY, UNPRIV_MAILBOX_NOTE};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
#[cfg(test)]
use std::path::PathBuf;
use std::time::{Duration, Instant};
use zensmu_core::config::profile::Profile;
#[cfg(not(test))]
use zensmu_core::debug::collect_platform_thermal_report;
use zensmu_core::debug::PlatformThermalConflictReport;
use zensmu_core::hw::identity::HardwareContext;
use zensmu_core::ops::co::{self, CoSnapshot};
use zensmu_core::ops::memory::{
    self, umc_editable_fields, AodBounds, MemorySetRequest, MemorySnapshot,
};
use zensmu_core::ops::pbo::{self, PboStatus};
use zensmu_core::ops::pm_table::{self, TelemetrySnapshot};
use zensmu_core::ops::shaper;
use zensmu_core::recorder::{self, RecordConfig, RecordFormat, TelemetryRecorder};
use zensmu_core::report::SystemBoardInfo;
use zensmu_core::safety::disclaimer;
use zensmu_core::safety::enforce::AppliedLimitsTracker;
use zensmu_core::safety::persist::{self, PersistPaths, PersistStatus};
use zensmu_core::safety::snapshot::SnapshotStore;
use zensmu_core::transport::SmuTransport;
use zensmu_core::types::CurveShaperState;

pub(super) struct App {
    pub(super) active_tab: ViewTab,
    pub(super) show_help: bool,
    pub(super) help_scroll: u16,
    pub(super) paused: bool,
    pub(super) interval_ms: u64,
    pub(super) sample_count: u64,
    pub(super) is_root: bool,
    pub(super) request_elevate: bool,
    #[cfg(test)]
    pub(super) test_allow_writes: bool,
    pub(super) telemetry: Option<TelemetrySnapshot>,
    pub(super) telemetry_error: Option<String>,
    pub(super) history: TelemetryHistory,
    pub(super) throttle_tracker: zensmu_core::hw::throttle::ThrottleTracker,
    pub(super) monitor_chart_left: MonitorChartMetric,
    pub(super) monitor_chart_right: MonitorChartMetric,
    pub(super) co_state: MailboxState<CoSnapshot>,
    pub(super) shaper_state: MailboxState<CurveShaperState>,
    pub(super) pbo_state: MailboxState<PboStatus>,
    pub(super) mailbox_note: Option<String>,
    pub(super) status_flash: Option<(String, FlashKind, Instant)>,
    pub(super) last_alert: Option<(String, FlashKind)>,
    pub(super) board_info: SystemBoardInfo,
    // Interactive CPU Tune state (Tab 2)
    pub(super) tune_cursor_active: bool,
    pub(super) tune_selected: usize,
    pub(super) tune_selected_section: Option<String>,
    pub(super) staged: HashMap<TuneParam, TuneValue>,
    pub(super) board_caps: BTreeMap<TuneParam, u32>,
    pub(super) allow_extreme: bool,
    pub(super) confirm_modal: Option<ConfirmModal>,
    pub(super) disclaimer_accepted: bool,
    pub(super) disclaimer_modal: Option<ConfirmModal>,
    #[cfg(test)]
    pub(super) disclaimer_ack_path_override: Option<PathBuf>,
    pub(super) snapshot_store: SnapshotStore,
    pub(super) worker_transport: std::sync::Arc<dyn SmuTransport>,
    pub(super) persist_paths: PersistPaths,
    pub(super) persist_status: PersistStatus,
    pub(super) acpi_report: PlatformThermalConflictReport,
    pub(super) npu: zensmu_core::ops::npu::NpuSnapshot,
    pub(super) tracked_limits: AppliedLimitsTracker,
    // Live telemetry recording (unprivileged)
    pub(super) recorder: Option<TelemetryRecorder>,
    pub(super) record_started: Option<Instant>,
    pub(super) record_format: RecordFormat,
    #[cfg(test)]
    pub(super) record_dir_override: Option<PathBuf>,
    // Tab 4: Core-Cycler & Undervolt Sweep
    pub(super) bench: TuiBenchState,
    // Tab 3: Memory Timings, SPD & Sectioned Editor + shared section collapse state
    pub(super) memory: Option<MemorySnapshot>,
    pub(super) mem_view_extra: bool,
    /// Active single-channel index (`Some(0)` = ZenTimings-style single channel) or `None` for all-channels comparison.
    pub(super) mem_channel_idx: Option<usize>,
    pub(super) collapsed_sections: BTreeSet<String>,
    pub(super) mem_cursor_active: bool,
    pub(super) mem_selected: usize,
    pub(super) mem_staged: BTreeMap<String, u32>,
    pub(super) mem_smn_staged: BTreeMap<String, u32>,
    pub(super) hitboxes: RefCell<UiHitboxes>,
}

pub(super) fn default_persist_status(paths: &PersistPaths) -> PersistStatus {
    PersistStatus {
        active_profile_path: paths.active_profile.display().to_string(),
        active_profile_exists: false,
        active_profile_valid: None,
        active_profile_error: None,
        active_profile_codename: None,
        modules_load_configured: false,
        service_name: paths.service_name.clone(),
        service_installed: false,
        service_enabled: false,
        service_state: "unknown".to_string(),
        resume_hook_installed: false,
        boot_guard_tripped: false,
        enforce_service_name: paths.enforce_service_name.clone(),
        enforce_service_installed: false,
        enforce_service_enabled: false,
        enforce_service_active: false,
        enforce_service_state: "unknown".to_string(),
    }
}

impl App {
    #[cfg(test)]
    pub(super) fn new(interval_ms: u64) -> Self {
        Self::with_runtime(
            interval_ms,
            std::sync::Arc::new(zensmu_core::transport::mock::MockTransport::granite_ridge_9700x()),
            SnapshotStore::default(),
            PersistPaths::default(),
        )
    }

    pub(super) fn with_runtime(
        interval_ms: u64,
        worker_transport: std::sync::Arc<dyn SmuTransport>,
        snapshot_store: SnapshotStore,
        persist_paths: PersistPaths,
    ) -> Self {
        let clamped = clamp_interval_ms(interval_ms);
        let is_root = crate::doctor::is_effective_root();
        let persist_status = default_persist_status(&persist_paths);
        #[cfg(test)]
        let acpi_report = PlatformThermalConflictReport::default();
        #[cfg(not(test))]
        let acpi_report = collect_platform_thermal_report();
        Self {
            active_tab: ViewTab::Monitor,
            show_help: false,
            help_scroll: 0,
            paused: false,
            interval_ms: clamped,
            sample_count: 0,
            is_root,
            request_elevate: false,
            #[cfg(test)]
            test_allow_writes: false,
            telemetry: None,
            telemetry_error: None,
            history: TelemetryHistory::new(HISTORY_CAPACITY),
            throttle_tracker: zensmu_core::hw::throttle::ThrottleTracker::default(),
            monitor_chart_left: MonitorChartMetric::Ppt,
            monitor_chart_right: MonitorChartMetric::Tctl,
            co_state: MailboxState::Unsupported,
            shaper_state: MailboxState::Unsupported,
            pbo_state: MailboxState::Unsupported,
            mailbox_note: None,
            status_flash: None,
            last_alert: None,
            board_info: crate::output::detected_board_info().clone(),
            tune_cursor_active: false,
            tune_selected: 0,
            tune_selected_section: None,
            staged: HashMap::new(),
            board_caps: BTreeMap::new(),
            allow_extreme: false,
            confirm_modal: None,
            #[cfg(test)]
            disclaimer_accepted: true,
            #[cfg(not(test))]
            disclaimer_accepted: disclaimer::is_acknowledged(),
            disclaimer_modal: None,
            #[cfg(test)]
            disclaimer_ack_path_override: None,
            worker_transport,
            snapshot_store,
            persist_paths,
            persist_status,
            acpi_report,
            npu: {
                #[cfg(not(test))]
                {
                    zensmu_core::ops::npu::read_npu_snapshot()
                }
                #[cfg(test)]
                {
                    zensmu_core::ops::npu::NpuSnapshot::default()
                }
            },
            tracked_limits: AppliedLimitsTracker::default(),
            recorder: None,
            record_started: None,
            record_format: RecordFormat::Csv,
            #[cfg(test)]
            record_dir_override: None,
            bench: TuiBenchState::default(),
            memory: None,
            mem_view_extra: false,
            mem_channel_idx: Some(0),
            collapsed_sections: ["mem:aod".to_string()].into_iter().collect(),
            mem_cursor_active: false,
            mem_selected: 0,
            mem_staged: BTreeMap::new(),
            mem_smn_staged: BTreeMap::new(),
            hitboxes: RefCell::new(UiHitboxes::default()),
        }
    }

    pub(super) fn refresh_persist_status(&mut self, hw: &HardwareContext) {
        self.persist_status = persist::read_persist_status(
            &self.persist_paths,
            Some(hw.codename),
            Some(hw.topology.physical_cores),
        );
    }

    pub(super) fn refresh_acpi_report(&mut self) {
        #[cfg(not(test))]
        {
            self.acpi_report = collect_platform_thermal_report();
            self.npu = zensmu_core::ops::npu::read_npu_snapshot();
        }
    }

    pub(super) fn sync_tracked_from_active_profile(&mut self) {
        if let Ok(prof) = Profile::load(&self.persist_paths.active_profile) {
            self.tracked_limits.record_profile(&prof);
        }
    }

    pub(super) fn can_write(&self) -> bool {
        #[cfg(test)]
        {
            self.is_root || self.test_allow_writes
        }
        #[cfg(not(test))]
        {
            self.is_root
        }
    }

    pub(super) fn record_disclaimer_ack(&mut self) {
        self.disclaimer_accepted = true;
        #[cfg(test)]
        {
            if let Some(ref path) = self.disclaimer_ack_path_override {
                let _ = disclaimer::record_acknowledgment_at(path);
            }
        }
        #[cfg(not(test))]
        {
            let _ = disclaimer::record_acknowledgment();
        }
    }

    pub(super) fn set_flash(&mut self, msg: impl Into<String>) {
        self.set_flash_kind(msg, FlashKind::Info);
    }

    pub(super) fn set_flash_kind(&mut self, msg: impl Into<String>, kind: FlashKind) {
        self.status_flash = Some((msg.into(), kind, Instant::now()));
    }

    pub(super) fn active_flash(&self) -> Option<(&str, FlashKind)> {
        let (msg, kind, ts) = self.status_flash.as_ref()?;
        let ttl = match kind {
            FlashKind::Info => Duration::from_secs(3),
            FlashKind::Success | FlashKind::Warn | FlashKind::Error => Duration::from_secs(6),
        };
        if ts.elapsed() < ttl {
            Some((msg.as_str(), *kind))
        } else {
            None
        }
    }

    pub(super) fn staged_count(&self) -> usize {
        self.staged.len() + self.mem_staged.len() + self.mem_smn_staged.len()
    }

    pub(super) fn poll_telemetry(&mut self, transport: &dyn SmuTransport, hw: &HardwareContext) {
        match pm_table::read_telemetry(transport, hw) {
            Ok(snap) => {
                let drifted = self.tracked_limits.check_drift(&snap);
                if !drifted.is_empty() {
                    let cause = if self.acpi_report.has_aml_alib_writer() {
                        "EC/ACPI ALIB(0x0C)"
                    } else if self
                        .acpi_report
                        .competing_drivers
                        .iter()
                        .any(|d| d.module_name == "amd_pmf")
                    {
                        "amd_pmf / ACPI"
                    } else {
                        "firmware/ACPI handler"
                    };
                    let msg = format!(
                        "{cause} overwrote limits ({}) — press [5] then [F] to Enforce",
                        drifted.join(", ")
                    );
                    self.last_alert = Some((msg.clone(), FlashKind::Warn));
                    self.set_flash_kind(msg, FlashKind::Warn);
                }
                self.history.record(&snap);
                self.throttle_tracker
                    .record(snap.throttle.as_ref(), Instant::now());
                if let Some(ref mut rec) = self.recorder {
                    if let Err(err) = rec.write_snapshot(&snap) {
                        self.recorder = None;
                        self.record_started = None;
                        self.set_flash_kind(
                            format!("Recording stopped (write error: {err})"),
                            FlashKind::Error,
                        );
                    }
                }
                self.telemetry = Some(snap);
                self.telemetry_error = None;
                self.sample_count = self.sample_count.saturating_add(1);
                #[cfg(not(test))]
                if self.sample_count.is_multiple_of(4) {
                    self.acpi_report.refresh_runtime();
                }
            }
            Err(err) => {
                self.telemetry_error = Some(err.to_string());
            }
        }
    }

    pub(super) fn toggle_recording(&mut self, hw: &HardwareContext) {
        if let Some(mut rec) = self.recorder.take() {
            self.record_started = None;
            let flush_res = rec.flush();
            let stats = rec.stats();
            match flush_res {
                Ok(()) => {
                    self.set_flash_kind(
                        format!(
                            "Saved {} samples -> {}",
                            stats.samples_written,
                            stats.path.display()
                        ),
                        FlashKind::Success,
                    );
                }
                Err(err) => {
                    self.set_flash_kind(format!("Recording flush error: {err}"), FlashKind::Error);
                }
            }
            return;
        }

        #[cfg(test)]
        let path = if let Some(ref dir) = self.record_dir_override {
            dir.join(format!(
                "zensmu-{}.{}",
                hw.codename.slug(),
                self.record_format.extension()
            ))
        } else {
            recorder::default_recording_path(hw.codename, self.record_format)
        };
        #[cfg(not(test))]
        let path = recorder::default_recording_path(hw.codename, self.record_format);

        let config = RecordConfig {
            path,
            format: self.record_format,
            append: false,
            max_file_bytes: None,
            max_rotated_files: 0,
            flush_every: 1,
            tag: None,
        };

        match TelemetryRecorder::open(config) {
            Ok(rec) => {
                let path_str = rec.path().display().to_string();
                let fmt_label = self.record_format.as_str().to_ascii_uppercase();
                self.recorder = Some(rec);
                self.record_started = Some(Instant::now());
                self.set_flash_kind(
                    format!("Recording telemetry ({fmt_label}) -> {path_str}"),
                    FlashKind::Success,
                );
            }
            Err(err) => {
                self.set_flash_kind(
                    format!("Failed to start recording: {err}"),
                    FlashKind::Error,
                );
            }
        }
    }

    pub(super) fn cycle_record_format(&mut self) {
        if self.recorder.is_some() {
            self.set_flash_kind("Stop recording (w) before changing format", FlashKind::Warn);
            return;
        }
        self.record_format = match self.record_format {
            RecordFormat::Csv => RecordFormat::Jsonl,
            RecordFormat::Jsonl => RecordFormat::Pts,
            RecordFormat::Pts => RecordFormat::Csv,
        };
        self.set_flash(format!(
            "Record format: {}",
            self.record_format.as_str().to_ascii_uppercase()
        ));
    }

    pub(super) fn refresh_mailbox(&mut self, transport: &dyn SmuTransport, hw: &HardwareContext) {
        self.co_state = MailboxState::from_result(co::get_co(transport, hw));
        self.shaper_state = MailboxState::from_result(shaper::get_curve_shaper(transport, hw));
        self.pbo_state = MailboxState::from_result(pbo::get_pbo_status(transport, hw));

        let any_denied = self.co_state.is_permission_denied()
            || self.shaper_state.is_permission_denied()
            || self.pbo_state.is_permission_denied();

        if any_denied {
            self.mailbox_note = Some(UNPRIV_MAILBOX_NOTE.to_string());
        } else {
            self.mailbox_note = None;
        }

        // Remove any staged Curve Shaper points if firmware doesn't expose it
        if matches!(self.shaper_state, MailboxState::FirmwareUnsupported(_)) {
            self.staged
                .retain(|p, _| !matches!(p, TuneParam::Shaper { .. }));
        }

        self.clamp_tune_selection(hw);
    }

    pub(super) fn refresh_memory(&mut self, transport: &dyn SmuTransport, hw: &HardwareContext) {
        if let Ok(snap) = memory::read_memory(transport, Some(hw)) {
            self.memory = Some(snap);
            self.clamp_mem_selection();
        }
    }

    pub(super) fn build_mem_rows(&self) -> Vec<MemEditRow> {
        let Some(ref snap) = self.memory else {
            return Vec::new();
        };
        let mut rows = Vec::new();

        if let Some(ref aod) = snap.aod {
            let writable_idxs: Vec<usize> = aod
                .parameters
                .iter()
                .enumerate()
                .filter_map(|(i, p)| p.is_writable().then_some(i))
                .collect();
            if !writable_idxs.is_empty() {
                let sec_id = "mem:aod".to_string();
                let expanded = self.is_section_expanded(&sec_id);
                rows.push(MemEditRow::Section {
                    section_id: sec_id,
                    expanded,
                    title: "BIOS Settings (ACPI AOD WMI)".into(),
                    subtitle: format!(
                        "{} params · {}",
                        writable_idxs.len(),
                        if expanded {
                            "←/Ent: collapse"
                        } else {
                            "→/Ent: expand"
                        }
                    ),
                });
                if expanded {
                    for i in writable_idxs {
                        rows.push(MemEditRow::AodParam(i));
                    }
                }
            }
        }

        if let Some(ref reason) = snap.direct_smn_named_blocked_reason {
            rows.push(MemEditRow::Section {
                section_id: "mem:smn_blocked".into(),
                expanded: false,
                title: "Direct SMN Named Editors Disabled (Safety Guard)".into(),
                subtitle: reason.clone(),
            });
        } else if let Some(ch0) = snap.umc_channels.first() {
            let fields = umc_editable_fields(ch0.dram_type);
            let sync_id = "mem:smn_all".to_string();
            let sync_expanded = self.is_section_expanded(&sync_id);
            rows.push(MemEditRow::Section {
                section_id: sync_id,
                expanded: sync_expanded,
                title: "All Channels Sync (Direct SMN)".into(),
                subtitle: format!(
                    "{} ch · Active P{}{}",
                    snap.umc_channels.len(),
                    ch0.pstate,
                    if sync_expanded { "" } else { " · collapsed" }
                ),
            });
            if sync_expanded {
                for loc in &fields {
                    rows.push(MemEditRow::SmnField {
                        scoped_key: loc.canonical.to_string(),
                        label: loc.canonical.to_string(),
                        live: loc.read_from(ch0),
                        max_val: loc.max_val(),
                        reg_offset: loc.reg_offset,
                    });
                }
            }

            for ch in &snap.umc_channels {
                let ch_letter = (b'A' + ch.channel as u8) as char;
                let ch_id = format!("mem:umc{}", ch.channel);
                let ch_expanded = self.is_section_expanded(&ch_id);
                rows.push(MemEditRow::Section {
                    section_id: ch_id,
                    expanded: ch_expanded,
                    title: format!("Ch {ch_letter} (UMC{} SMN)", ch.channel),
                    subtitle: format!(
                        "P{} · {} MT/s{}",
                        ch.pstate,
                        ch.data_rate_mts,
                        if ch_expanded { "" } else { " · collapsed" }
                    ),
                });
                if !ch_expanded {
                    continue;
                }
                let ch_fields = umc_editable_fields(ch.dram_type);
                for loc in &ch_fields {
                    rows.push(MemEditRow::SmnField {
                        scoped_key: format!("umc{}:{}", ch.channel, loc.canonical),
                        label: loc.canonical.to_string(),
                        live: loc.read_from(ch),
                        max_val: loc.max_val(),
                        reg_offset: loc.reg_offset,
                    });
                }
                for cs in &ch.cs_timings {
                    let rfc_max = if ch.dram_type.is_ddr5_family() {
                        65535
                    } else {
                        2047
                    };
                    rows.push(MemEditRow::SmnField {
                        scoped_key: format!("umc{}:cs{}:tRFC1", ch.channel, cs.cs),
                        label: format!("DIMM{} R{} (CS{}) tRFC1", cs.dimm, cs.cs, cs.cs),
                        live: cs.trfc1,
                        max_val: rfc_max,
                        reg_offset: 0x50260 + cs.cs * 4,
                    });
                    if let Some(v) = cs.trfc2 {
                        rows.push(MemEditRow::SmnField {
                            scoped_key: format!("umc{}:cs{}:tRFC2", ch.channel, cs.cs),
                            label: format!("DIMM{} R{} (CS{}) tRFC2", cs.dimm, cs.cs, cs.cs),
                            live: v,
                            max_val: rfc_max,
                            reg_offset: 0x50260 + cs.cs * 4,
                        });
                    }
                    if let Some(v) = cs.trfcsb_or_4 {
                        let fname = if ch.dram_type.is_ddr5_family() {
                            "tRFCsb"
                        } else {
                            "tRFC4"
                        };
                        rows.push(MemEditRow::SmnField {
                            scoped_key: format!("umc{}:cs{}:{fname}", ch.channel, cs.cs),
                            label: format!("DIMM{} R{} (CS{}) {fname}", cs.dimm, cs.cs, cs.cs),
                            live: v,
                            max_val: if ch.dram_type.is_ddr5_family() {
                                2047
                            } else {
                                1023
                            },
                            reg_offset: if ch.dram_type.is_ddr5_family() {
                                0x502C0 + cs.cs * 4
                            } else {
                                0x50260 + cs.cs * 4
                            },
                        });
                    }
                }
            }
        }
        rows
    }

    pub(super) fn is_section_expanded(&self, section_id: &str) -> bool {
        !self.collapsed_sections.contains(section_id)
    }

    pub(super) fn set_section_collapsed(&mut self, section_id: &str, collapsed: bool) {
        if collapsed {
            self.collapsed_sections.insert(section_id.to_string());
        } else {
            self.collapsed_sections.remove(section_id);
        }
        self.clamp_mem_selection();
    }

    pub(super) fn toggle_mem_section(&mut self, section_id: &str) {
        if !self.collapsed_sections.remove(section_id) {
            self.collapsed_sections.insert(section_id.to_string());
        }
        self.clamp_mem_selection();
    }

    fn clamp_mem_selection(&mut self) {
        let rows = self.build_mem_rows();
        if rows.is_empty() {
            self.mem_selected = 0;
        } else if self.mem_selected >= rows.len() {
            self.mem_selected = rows.len() - 1;
        }
    }

    pub(super) fn move_mem_selection(&mut self, delta: i32) {
        let rows = self.build_mem_rows();
        if rows.is_empty() || delta == 0 {
            return;
        }
        if !self.mem_cursor_active {
            if delta > 0 {
                self.mem_cursor_active = true;
                self.mem_selected = ((delta - 1) as usize).min(rows.len() - 1);
            }
            return;
        }
        if delta < 0 && self.mem_selected == 0 {
            self.mem_cursor_active = false;
            return;
        }
        let next = (self.mem_selected as isize + delta as isize).clamp(0, (rows.len() - 1) as isize)
            as usize;
        self.mem_selected = next;
    }

    pub(super) fn move_mem_edge(&mut self, to_end: bool) {
        let rows = self.build_mem_rows();
        if rows.is_empty() {
            return;
        }
        self.mem_cursor_active = true;
        self.mem_selected = if to_end { rows.len() - 1 } else { 0 };
    }

    pub(super) fn jump_mem_section(&mut self, forward: bool) {
        let rows = self.build_mem_rows();
        let headers: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| matches!(r, MemEditRow::Section { .. }).then_some(i))
            .collect();
        if headers.is_empty() {
            return;
        }
        if !self.mem_cursor_active {
            self.mem_cursor_active = true;
            self.mem_selected = if forward {
                headers[0]
            } else {
                *headers.last().unwrap()
            };
            return;
        }
        let cur = self.mem_selected;
        let target_hdr = if forward {
            headers
                .iter()
                .copied()
                .find(|&h| h > cur)
                .unwrap_or(headers[0])
        } else {
            headers
                .iter()
                .copied()
                .rfind(|&h| h < cur)
                .unwrap_or(*headers.last().unwrap())
        };
        self.mem_selected = target_hdr;
    }

    pub(super) fn adjust_mem_param(&mut self, steps: i32) {
        let rows = self.build_mem_rows();
        let Some(row) = rows.get(self.mem_selected).cloned() else {
            return;
        };
        let Some(ref snap) = self.memory else {
            return;
        };
        match row {
            MemEditRow::Section { .. } => {}
            MemEditRow::AodParam(p_idx) => {
                let Some(param) = snap
                    .aod
                    .as_ref()
                    .and_then(|a| a.parameters.get(p_idx))
                    .cloned()
                else {
                    return;
                };
                let cur = self
                    .mem_staged
                    .get(&param.name)
                    .copied()
                    .unwrap_or(param.current);
                let next = match &param.bounds {
                    AodBounds::Range { min, max, step } => {
                        let s = i64::from((*step).max(1));
                        let raw = i64::from(cur) + i64::from(steps) * s;
                        let clamped = raw.clamp(i64::from(*min), i64::from(*max));
                        let offset = ((clamped - i64::from(*min)) / s) * s;
                        (i64::from(*min) + offset).clamp(i64::from(*min), i64::from(*max)) as u32
                    }
                    AodBounds::Discrete { options } => {
                        if options.is_empty() {
                            cur
                        } else {
                            let idx = options.iter().position(|&v| v == cur).unwrap_or(0) as i32;
                            let next_idx =
                                (idx + steps).clamp(0, (options.len() - 1) as i32) as usize;
                            options[next_idx]
                        }
                    }
                };
                if next == param.current {
                    self.mem_staged.remove(&param.name);
                } else {
                    self.mem_staged.insert(param.name, next);
                }
            }
            MemEditRow::SmnField {
                scoped_key,
                live,
                max_val,
                ..
            } => {
                let cur = self
                    .mem_smn_staged
                    .get(&scoped_key)
                    .copied()
                    .unwrap_or(live);
                let next = (i64::from(cur) + i64::from(steps)).clamp(0, i64::from(max_val)) as u32;
                if next == live {
                    self.mem_smn_staged.remove(&scoped_key);
                } else {
                    self.mem_smn_staged.insert(scoped_key, next);
                }
            }
        }
    }

    pub(super) fn reset_selected_mem_param(&mut self) {
        let rows = self.build_mem_rows();
        let Some(row) = rows.get(self.mem_selected).cloned() else {
            return;
        };
        match row {
            MemEditRow::Section { .. } => {}
            MemEditRow::AodParam(p_idx) => {
                if let Some(name) = self
                    .memory
                    .as_ref()
                    .and_then(|m| m.aod.as_ref())
                    .and_then(|a| a.parameters.get(p_idx))
                    .map(|p| p.name.clone())
                {
                    self.mem_staged.remove(&name);
                }
            }
            MemEditRow::SmnField { scoped_key, .. } => {
                self.mem_smn_staged.remove(&scoped_key);
            }
        }
    }

    pub(super) fn open_mem_dry_run_modal(&mut self, transport: &dyn SmuTransport) {
        if self.mem_staged.is_empty() && self.mem_smn_staged.is_empty() {
            self.set_flash("No staged memory changes (use ←/→ to adjust any item)");
            return;
        }
        let aod_req = (!self.mem_staged.is_empty()).then(|| MemorySetRequest {
            updates: self
                .mem_staged
                .iter()
                .map(|(k, v)| (k.clone(), *v))
                .collect(),
            direct_smn: false,
            ..Default::default()
        });
        let smn_req = (!self.mem_smn_staged.is_empty()).then(|| MemorySetRequest {
            updates: self
                .mem_smn_staged
                .iter()
                .map(|(k, v)| (k.clone(), *v))
                .collect(),
            direct_smn: true,
            ..Default::default()
        });

        let mut ops = Vec::new();
        if let Some(ref req) = aod_req {
            match memory::set_memory(transport, req, true) {
                Ok(plan) => ops.extend(plan.operations),
                Err(err) => {
                    self.set_flash_kind(format!("AOD memory plan error: {err}"), FlashKind::Error);
                    return;
                }
            }
        }
        if let Some(ref req) = smn_req {
            match memory::set_memory(transport, req, true) {
                Ok(plan) => ops.extend(plan.operations),
                Err(err) => {
                    self.set_flash_kind(format!("SMN memory plan error: {err}"), FlashKind::Error);
                    return;
                }
            }
        }

        let subtitle = match (aod_req.is_some(), smn_req.is_some()) {
            (true, true) => format!("{} mixed AOD WMI + Direct SMN operation(s)", ops.len()),
            (true, false) => format!("{} ACPI AOD WMI staged operation(s)", ops.len()),
            _ => format!("{} experimental Direct UMC SMN write(s)", ops.len()),
        };
        self.confirm_modal = Some(ConfirmModal::ops_modal(
            " Preview Memory Changes ",
            subtitle,
            super::types::ConfirmAction::MemorySet {
                aod: aod_req,
                smn: smn_req,
            },
            ops,
            false,
        ));
    }

    pub(super) fn has_any_mailbox_data(&self) -> bool {
        self.co_state.as_loaded().is_some()
            || self.shaper_state.as_loaded().is_some()
            || self.pbo_state.as_loaded().is_some()
    }
}

#[derive(Debug, Clone)]
pub(super) enum MemEditRow {
    Section {
        section_id: String,
        expanded: bool,
        title: String,
        subtitle: String,
    },
    AodParam(usize),
    SmnField {
        scoped_key: String,
        label: String,
        live: u32,
        max_val: u32,
        reg_offset: u32,
    },
}
