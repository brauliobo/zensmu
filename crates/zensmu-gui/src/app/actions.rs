//! CLI dispatch, profile validation/diffing/persistence, reports, and elevated result handling.

use super::state::{DryRunModal, StatusToast, ToastLevel};
use super::tuning::finite_positive_u32;
use super::ZensmuApp;
use crate::elevate::{
    AutotuneRecoveryActionKind as RecoveryKind, CliAction, ElevatedResult, ReportPayload,
    StatusPayload, TITLE_COLLECT_HARDWARE_REPORT,
};
use eframe::egui;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::Instant;
use zensmu_core::bench::autotune::{AutotuneOutcome, AutotuneRecoveryState, AutotuneRestoration};
use zensmu_core::config::profile::{CoProfile, Profile, ProfileTarget, PROFILE_SCHEMA_VERSION};
use zensmu_core::hw::identity::HardwareContext;
use zensmu_core::ops::co::{validate_co_margin, CoSnapshot};
use zensmu_core::ops::pbo::PboStatus;
use zensmu_core::report::{collect_debug_report, ReportOptions};
use zensmu_core::safety::disclaimer;
use zensmu_core::safety::persist::DEFAULT_ACTIVE_PROFILE_PATH;
use zensmu_core::safety::snapshot::SmuStateSnapshot;
use zensmu_core::transport::sysfs::SysfsTransport;

const ERR_COMMAND_ALREADY_RUNNING: &str = "Another SMU command is already running — please wait.";
const ERR_NO_AUTOTUNE_RECOMMENDATION: &str =
    "No completed Auto Tune recommendation with verified restoration is available.";

fn format_invalid_toml(err: &impl std::fmt::Display) -> String {
    format!("Invalid TOML: {err}")
}

fn profile_parent(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn is_active_profile_path(destination: &Path, active: &Path) -> io::Result<bool> {
    let mut link_target;
    let mut active = active;
    // Check the directory entry even when the active file (or its symlink target) does not exist.
    for _ in 0..=40 {
        let parent = match profile_parent(active).canonicalize() {
            Ok(parent) => parent,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(err),
        };
        if destination.parent() == Some(parent.as_path())
            && destination.file_name() == active.file_name()
        {
            return Ok(true);
        }
        match fs::read_link(active) {
            Ok(next) => {
                link_target = parent.join(next);
                active = &link_target;
            }
            Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::InvalidInput) => {
                return Ok(false);
            }
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::other("too many active profile symlinks"))
}

fn standalone_autotune_destination(path: &Path, configured_active: &str) -> Result<PathBuf, String> {
    let name = path.file_name().ok_or("Enter a new TOML file path.")?;
    let destination = profile_parent(path)
        .canonicalize()
        .map_err(|err| format!("Cannot resolve destination directory: {err}"))?
        .join(name);
    let active = if configured_active.is_empty() {
        DEFAULT_ACTIVE_PROFILE_PATH
    } else {
        configured_active
    };
    if is_active_profile_path(&destination, Path::new(active))
        .map_err(|err| format!("Cannot check active profile path '{active}': {err}"))?
    {
        return Err("Choose a standalone file, not the active boot profile.".into());
    }
    Ok(destination)
}

impl ZensmuApp {
    pub fn set_toast(&mut self, level: ToastLevel, message: impl Into<String>) {
        self.toast = Some(StatusToast {
            level,
            message: message.into(),
            created_at: Instant::now(),
        });
    }

    /// Dispatch a `zensmu` CLI action on the background thread.
    ///
    /// Live tuning/persistence writes are intercepted once by the hardware risk disclaimer modal
    /// until the user acknowledges it.
    pub fn dispatch_cli(&mut self, action: CliAction, ctx: &egui::Context) {
        if let Some(action) = self.admit_cli_action(action) {
            self.runner.dispatch(action, ctx.clone());
        }
    }

    pub(super) fn admit_cli_action(&mut self, action: CliAction) -> Option<CliAction> {
        let autotune = action.is_autotune();
        let recovery = match &action {
            CliAction::AutotuneResume { kind, token } => Some((*kind, token.is_some())),
            _ => None,
        };
        let apply_autotune = matches!(action, CliAction::AutotuneApply { .. });
        let blocked = if self.runner.is_busy() {
            Some(ERR_COMMAND_ALREADY_RUNNING)
        } else if self.bench.running && autotune {
            match recovery {
                Some((RecoveryKind::Finished, _)) => None,
                Some((RecoveryKind::RestoreOnly, _)) => Some("Stop Core-Cycler before restoring CPU CO."),
                _ => Some("Stop Core-Cycler before starting Per-core Auto Tune."),
            }
        } else if apply_autotune && self.bench.running {
            Some("Stop Core-Cycler before applying the Auto Tune recommendation.")
        } else {
            None
        };
        if let Some(message) = blocked {
            if recovery.is_some() {
                self.autotune.recovery_action_error = Some(message.into());
            } else if autotune || apply_autotune {
                self.autotune.error = Some(message.into());
            }
            self.set_toast(ToastLevel::Warning, message);
            return None;
        }
        if matches!(action, CliAction::Autotune { .. }) {
            self.refresh_autotune_recovery(false);
            let blocked = if self.autotune.recovery_error.is_some() {
                Some("Cannot start a new Auto Tune without reading recovery status.")
            } else {
                self.autotune.recovery.as_ref().map(|summary| match summary.state {
                    AutotuneRecoveryState::Running => "Another Auto Tune or guarded profile apply is running.",
                    _ => "Handle the saved Auto Tune recovery session before starting a new one.",
                })
            };
            if let Some(message) = blocked {
                self.autotune.error = Some(message.into());
                self.set_toast(ToastLevel::Warning, message);
                return None;
            }
        }
        if let CliAction::AutotuneApply { updates, .. } = &action {
            if let Err(message) = self.validate_autotune_apply(updates) {
                self.autotune.error = Some(message.clone());
                self.set_toast(ToastLevel::Warning, message);
                return None;
            }
        }
        if !self.disclaimer_accepted && action.requires_tuning_disclaimer() {
            self.disclaimer_modal = Some(action);
            return None;
        }
        if matches!(action, CliAction::Autotune { dry_run: false, .. })
            || matches!(recovery, Some((RecoveryKind::Resume | RecoveryKind::RestoreOnly, true)))
        {
            self.autotune.reset_run();
        }
        if let Some((kind, _)) = recovery {
            self.autotune_recovery_in_flight = Some(kind);
            self.autotune.recovery_action_error = None;
        }
        if apply_autotune {
            self.autotune.error = None;
        }
        Some(action)
    }

    fn validate_autotune_apply(&self, updates: &[(u32, i32)]) -> Result<(), String> {
        let recommendation = self
            .autotune
            .savable_recommendation()
            .ok_or_else(|| ERR_NO_AUTOTUNE_RECOMMENDATION.to_owned())?;
        if !recommendation.iter().map(|(&core, &co)| (core, co)).eq(updates.iter().copied()) {
            return Err("The Auto Tune recommendation has changed. Preview it again before applying.".into());
        }

        let hw = self.hw.as_ref().ok_or_else(|| {
            "Cannot apply the Auto Tune recommendation: no Ryzen SMU hardware detected.".to_owned()
        })?;
        if hw.capabilities.set_co_per_core.is_none() || hw.capabilities.get_co_per_core.is_none() {
            return Err("Applying the Auto Tune recommendation requires both reading and writing per-core CO.".into());
        }
        let topology = &hw.topology;
        if !topology.complete
            || topology.cores.len() != topology.physical_cores
            || updates.len() != topology.cores.len()
            || updates.iter().any(|&(index, _)| {
                topology.core(index).is_none_or(|core| core.linux_cpus.is_empty())
            })
        {
            return Err("The Auto Tune recommendation requires a complete CPU topology with matching physical core indices.".into());
        }
        for &(core, margin) in updates {
            validate_co_margin(hw, margin, false)
                .map_err(|err| format!("Cannot apply the Auto Tune recommendation for core {core}: {err}"))?;
        }
        Ok(())
    }

    /// Decline the first-write risk disclaimer modal and clean up any staged temporary files.
    pub fn dismiss_disclaimer_modal(&mut self) {
        if self.disclaimer_modal.take().is_some_and(|action| {
            action.is_autotune() || matches!(action, CliAction::AutotuneApply { .. })
        }) {
            return;
        }
        self.cleanup_staging_profile();
        self.cleanup_staging_persist();
    }

    /// Acknowledge the first-write risk disclaimer, persist acceptance, and dispatch the pending action.
    pub fn accept_disclaimer_modal(&mut self, ctx: &egui::Context) {
        let Some(action) = self.disclaimer_modal.take() else {
            return;
        };
        self.disclaimer_accepted = true;
        if self.persist_prefs {
            let _ = disclaimer::record_acknowledgment();
        }
        self.dispatch_cli(action, ctx);
    }

    /// Stop the live run without terminating the CLI before it can restore the target offsets.
    pub fn request_autotune_stop(&mut self) {
        if self.runner.is_autotune_running() && !self.autotune.stopping {
            self.runner.stop_autotune();
            self.autotune.stopping = true;
            self.set_toast(
                ToastLevel::Info,
                "Stopping Per-core Auto Tune; waiting for the result and restoration status…",
            );
        }
    }

    /// Validate the TOML buffer in-process against the detected hardware without root.
    pub fn validate_profile_buffer(&mut self) {
        let Some(hw) = &self.hw else {
            self.profile_editor.validation = Some(Err(
                "Cannot validate profile: no Ryzen SMU hardware detected.".into(),
            ));
            return;
        };
        match Profile::from_toml_str(&self.profile_editor.toml_text) {
            Ok(profile) => match profile.validate_for(
                hw.codename,
                hw.topology.physical_cores,
                self.profile_editor.allow_extreme,
            ) {
                Ok(()) => {
                    let msg = format!(
                        "Valid profile for {} ({} cores).",
                        hw.codename.display_name(),
                        hw.topology.physical_cores
                    );
                    self.profile_editor.validation = Some(Ok(msg.clone()));
                    self.set_toast(ToastLevel::Success, msg);
                }
                Err(e) => {
                    let msg = e.to_string();
                    self.profile_editor.validation = Some(Err(msg.clone()));
                    self.set_toast(ToastLevel::Error, msg);
                }
            },
            Err(e) => {
                let msg = format!("TOML syntax/schema error: {e}");
                self.profile_editor.validation = Some(Err(msg.clone()));
                self.set_toast(ToastLevel::Error, msg);
            }
        }
    }

    /// Compute a diff between the TOML buffer and the latest known hardware state.
    pub fn compute_profile_diff(&mut self) {
        let Some(hw) = &self.hw else {
            self.set_toast(ToastLevel::Warning, "No hardware detected to diff against.");
            return;
        };
        let profile = match Profile::from_toml_str(&self.profile_editor.toml_text) {
            Ok(p) => p,
            Err(e) => {
                self.set_toast(ToastLevel::Error, format_invalid_toml(&e));
                return;
            }
        };

        let mut snap = SmuStateSnapshot::new(hw.codename, hw.topology.physical_cores);
        if let Some(co) = &self.co_snapshot {
            snap.co_per_core = Some(co.cores.iter().map(|c| (c.core_index, c.margin)).collect());
            snap.igpu_co = co.igpu;
        }
        snap.curve_shaper = self.shaper_state;
        if let Some(pbo) = &self.pbo_status {
            snap.pbo_scalar = pbo.scalar;
            snap.fmax_mhz = pbo.fmax_mhz;
        }
        if let Some(telem) = &self.latest_telemetry {
            snap.ppt_w = finite_positive_u32(telem.ppt_limit_w);
            snap.tdc_a = finite_positive_u32(telem.tdc_limit_a);
            snap.edc_a = finite_positive_u32(telem.edc_limit_a);
            snap.tctl_c = finite_positive_u32(telem.tctl_limit_c);
            snap.stapm_w = finite_positive_u32(telem.stapm_limit_w);
            snap.slow_w = finite_positive_u32(telem.slow_limit_w);
            snap.apu_slow_w = finite_positive_u32(telem.apu_slow_limit_w);
            snap.tdc_soc_a = finite_positive_u32(telem.tdc_soc_limit_a);
            snap.edc_soc_a = finite_positive_u32(telem.edc_soc_limit_a);
            snap.apu_skin_temp_c = finite_positive_u32(telem.apu_skin_temp_limit_c);
            snap.dgpu_skin_temp_c = finite_positive_u32(telem.dgpu_skin_temp_limit_c);
        }

        let diffs = profile.diff_against(&snap);
        let count = diffs.len();
        self.profile_editor.diff_entries = diffs;
        self.set_toast(
            ToastLevel::Info,
            if count == 0 {
                "Profile matches current known SMU state (0 differences).".into()
            } else {
                format!("Computed {count} difference(s) against current state.")
            },
        );
    }

    /// Load a TOML file from `profile_editor.path` into the editor.
    pub fn load_profile_from_disk(&mut self) {
        let path = PathBuf::from(self.profile_editor.path.trim());
        match fs::read_to_string(&path) {
            Ok(content) => {
                self.profile_editor.toml_text = content;
                self.profile_editor.validation = None;
                self.profile_editor.diff_entries.clear();
                self.set_toast(
                    ToastLevel::Success,
                    format!("Loaded profile from '{}'.", path.display()),
                );
            }
            Err(e) => {
                self.set_toast(
                    ToastLevel::Error,
                    format!("Failed to read '{}': {e}", path.display()),
                );
            }
        }
    }

    /// Export only the verified per-core recommendation to a new standalone TOML file.
    pub fn save_autotune_profile(&mut self, hw: &HardwareContext) {
        let Some(recommendation) = self.autotune.savable_recommendation() else {
            self.set_toast(ToastLevel::Error, "No verified Auto Tune recommendation to save.");
            return;
        };
        let input = self.autotune.profile_save_path.trim();
        if matches!(input.rsplit('/').next(), Some("" | "." | "..")) {
            self.set_toast(ToastLevel::Error, "Enter a new TOML file path.");
            return;
        }
        let result = (|| {
            let destination = standalone_autotune_destination(
                Path::new(input),
                &self.persist_status.active_profile_path,
            )?;
            let profile = Profile {
                schema: PROFILE_SCHEMA_VERSION,
                target: ProfileTarget {
                    codename: hw.codename,
                    physical_cores: Some(hw.topology.physical_cores),
                },
                curve_optimizer: Some(CoProfile {
                    per_core: recommendation.clone(),
                    ..CoProfile::default()
                }),
                curve_shaper: None,
                pbo: None,
                apu: None,
            };
            profile
                .validate_for(hw.codename, hw.topology.physical_cores, false)
                .and_then(|()| profile.save_new(&destination))
                .map_err(|err| err.to_string())
        })();
        match result {
            Ok(true) => self.set_toast(
                ToastLevel::Success,
                format!("Saved Auto Tune profile to '{input}'."),
            ),
            Ok(false) => self.set_toast(
                ToastLevel::Error,
                format!("Cannot save Auto Tune profile to '{input}': file already exists."),
            ),
            Err(err) => self.set_toast(
                ToastLevel::Error,
                format!("Cannot save Auto Tune profile to '{input}': {err}"),
            ),
        }
    }

    fn stage_temp_profile(&mut self, prefix: &str) -> Option<PathBuf> {
        let tmp_path = std::env::temp_dir().join(format!("{prefix}-{}.toml", std::process::id()));
        if let Err(e) = fs::write(&tmp_path, &self.profile_editor.toml_text) {
            self.set_toast(
                ToastLevel::Error,
                format!(
                    "Failed to stage temporary profile '{}': {e}",
                    tmp_path.display()
                ),
            );
            return None;
        }
        Some(tmp_path)
    }

    /// Write the editor TOML buffer to a temporary file and run `profile apply --dry-run --json`.
    pub fn preview_apply_profile(&mut self, ctx: &egui::Context) {
        // Validate locally first so malformed TOML never spawns pkexec.
        if !self.validate_editor_toml_for_persist() {
            return;
        }

        let Some(tmp_path) = self.stage_temp_profile("zensmu-gui-profile") else {
            return;
        };

        self.staging_profile_path = Some(tmp_path.clone());
        self.dispatch_cli(
            CliAction::ProfileApply {
                path: tmp_path,
                allow_extreme: self.profile_editor.allow_extreme,
                dry_run: true,
            },
            ctx,
        );
    }
    /// Preview the current Auto Tune recommendation directly, without saving a profile.
    pub fn preview_apply_autotune_profile(&mut self, ctx: &egui::Context) {
        let Some(action) = self.autotune_apply_preview_action() else {
            self.autotune.error = Some(ERR_NO_AUTOTUNE_RECOMMENDATION.into());
            self.set_toast(ToastLevel::Warning, ERR_NO_AUTOTUNE_RECOMMENDATION);
            return;
        };
        self.dispatch_cli(action, ctx);
    }

    pub(super) fn autotune_apply_preview_action(&self) -> Option<CliAction> {
        Some(CliAction::AutotuneApply {
            updates: self
                .autotune
                .savable_recommendation()?
                .iter()
                .map(|(&core, &margin)| (core, margin))
                .collect(),
            dry_run: true,
        })
    }


    /// Close the dry-run confirmation modal and clean up any staged profile file.
    pub fn dismiss_dry_run_modal(&mut self) {
        if self.pending_modal.take().is_some_and(|modal| {
            matches!(modal.live_action, CliAction::AutotuneApply { .. })
        }) {
            return;
        }
        self.cleanup_staging_profile();
    }

    pub(super) fn cleanup_staging_profile(&mut self) {
        if let Some(tmp) = self.staging_profile_path.take() {
            let _ = fs::remove_file(tmp);
        }
    }

    pub(super) fn cleanup_staging_persist(&mut self) {
        if let Some(tmp) = self.staging_persist_path.take() {
            let _ = fs::remove_file(tmp);
        }
    }

    /// Validate the TOML editor buffer against detected hardware; updates inline validation & toast on failure.
    pub fn validate_editor_toml_for_persist(&mut self) -> bool {
        let profile = match Profile::from_toml_str(&self.profile_editor.toml_text) {
            Ok(p) => p,
            Err(e) => {
                let msg = format_invalid_toml(&e);
                self.profile_editor.validation = Some(Err(msg.clone()));
                self.set_toast(ToastLevel::Error, msg);
                return false;
            }
        };

        if let Some(hw) = &self.hw {
            if let Err(e) = profile.validate_for(
                hw.codename,
                hw.topology.physical_cores,
                self.profile_editor.allow_extreme,
            ) {
                let msg = e.to_string();
                self.profile_editor.validation = Some(Err(msg.clone()));
                self.set_toast(ToastLevel::Error, msg);
                return false;
            }
        }
        true
    }

    /// Validate the editor TOML buffer, stage it to `/tmp/zensmu-gui-persist-<pid>.toml`,
    /// and dispatch `zensmu persist save --from <tmp>` via `pkexec`.
    pub fn persist_editor_toml(&mut self, enable: bool, ctx: &egui::Context) {
        if !self.validate_editor_toml_for_persist() {
            return;
        }

        let Some(tmp_path) = self.stage_temp_profile("zensmu-gui-persist") else {
            return;
        };

        self.staging_persist_path = Some(tmp_path.clone());
        self.dispatch_cli(
            CliAction::PersistSave {
                from_path: Some(tmp_path.display().to_string()),
                enable,
                allow_extreme: self.profile_editor.allow_extreme,
            },
            ctx,
        );
    }

    /// Preview enabled APU DPTC limit changes via `zensmu apu set --dry-run --json`.
    pub fn preview_apply_apu(&mut self, ctx: &egui::Context) {
        let Some(hw) = self.hw.as_ref() else {
            self.set_toast(ToastLevel::Warning, "No Ryzen SMU hardware detected.");
            return;
        };
        let Some(action) = self.apu_editor.build_cli_action_for(hw, true) else {
            self.set_toast(
                ToastLevel::Info,
                "Enable at least one APU DPTC parameter or power mode to preview.",
            );
            return;
        };
        self.dispatch_cli(action, ctx);
    }

    /// Open the GitHub CPU Support / Bug Report modal and immediately pre-generate
    /// an unprivileged diagnostic report so the Markdown preview is never empty.
    pub fn open_report_modal(&mut self) {
        self.report_modal.open = true;
        self.report_modal.status_note = None;
        self.generate_unprivileged_report();
    }

    /// Open the report modal pre-configured with raw PM table float dumps enabled
    /// (ideal for unsupported CPUs or unrecognized PM table versions).
    pub fn open_report_modal_for_unsupported(&mut self) {
        self.report_modal.include_raw_pm_table = true;
        self.open_report_modal();
    }

    /// Synchronously collect an unprivileged, strictly read-only diagnostic report.
    pub fn generate_unprivileged_report(&mut self) {
        let note = self.report_modal.note.trim();
        let opts = ReportOptions {
            include_raw_pm_table: self.report_modal.include_raw_pm_table,
            include_mailbox_probes: false,
            user_note: (!note.is_empty()).then(|| note.to_string()),
            no_cpuid_check: false,
        };
        let report = collect_debug_report(&SysfsTransport::default(), &opts);
        self.report_modal.payload = Some(ReportPayload::from_report(report));
    }

    /// Refresh diagnostics in the report modal — either synchronously (unprivileged)
    /// or asynchronously via `pkexec zensmu report --json` when privileged probes are enabled.
    pub fn refresh_report(&mut self, ctx: &egui::Context) {
        if self.report_modal.include_privileged_probes {
            if self.runner.is_busy() {
                self.report_modal.status_note = Some((ERR_COMMAND_ALREADY_RUNNING.into(), false));
                return;
            }
            let note = self.report_modal.note.trim();
            let action = CliAction::Report {
                raw_pm_table: self.report_modal.include_raw_pm_table,
                note: (!note.is_empty()).then(|| note.to_string()),
            };
            self.report_modal.status_note = Some((
                if self.is_root {
                    "Collecting privileged SMU diagnostics…".into()
                } else {
                    "Collecting privileged SMU diagnostics via pkexec…".into()
                },
                true,
            ));
            self.dispatch_cli(action, ctx);
        } else {
            self.generate_unprivileged_report();
            self.report_modal.status_note =
                Some(("Refreshed unprivileged hardware diagnostics.".into(), true));
        }
    }

    /// Save the currently generated Markdown report to `report_modal.save_path`.
    pub fn save_report_to_disk(&mut self) {
        let Some(markdown) = self
            .report_modal
            .payload
            .as_ref()
            .map(|p| p.markdown.clone())
        else {
            self.report_modal.status_note = Some((
                "No report generated yet — click Refresh Diagnostics.".into(),
                false,
            ));
            return;
        };
        let path = self.report_modal.save_path.trim().to_string();
        if path.is_empty() {
            self.report_modal.status_note =
                Some(("Please enter a destination file path.".into(), false));
            return;
        }
        match fs::write(&path, markdown) {
            Ok(()) => {
                self.report_modal.status_note = Some((format!("Saved to {path}"), true));
            }
            Err(e) => {
                self.report_modal.status_note =
                    Some((format!("Failed to save '{path}': {e}"), false));
            }
        }
    }

    /// Export current live hardware state via `zensmu profile export` to a temp file and display it.
    pub fn export_current_profile(&mut self, ctx: &egui::Context) {
        let tmp_path =
            std::env::temp_dir().join(format!("zensmu-gui-export-{}.toml", std::process::id()));
        self.dispatch_cli(CliAction::ProfileExport { path: tmp_path }, ctx);
    }

    pub(super) fn drain_cli_results(&mut self, ctx: &egui::Context) {
        let autotune_was_running = self.runner.is_autotune_running();
        let autotune_apply_was_live = self.runner.is_applying_autotune();
        let autotune_apply_was_in_flight = self.runner.is_autotune_apply_in_flight();
        for result in self.runner.poll_results() {
            match result {
                ElevatedResult::Status(payload) => {
                    self.apply_status_payload(*payload);
                    self.refresh_safety_files();
                    self.refresh_persist_status();
                    if self.suppress_next_status_toast {
                        self.suppress_next_status_toast = false;
                    } else {
                        self.set_toast(ToastLevel::Success, "Refreshed live SMU state.");
                    }
                }
                ElevatedResult::Co(snap) => {
                    self.autotune_co_readback_in_flight = false;
                    self.sync_co_from_snapshot(snap);
                    self.set_toast(ToastLevel::Success, "Read current Curve Optimizer margins.");
                }
                ElevatedResult::Shaper(state) => {
                    self.shaper_state = Some(state);
                    self.shaper_editor.draft = state;
                    self.set_toast(ToastLevel::Success, "Read current Curve Shaper matrix.");
                }
                ElevatedResult::Pbo(status) => {
                    self.sync_pbo_from_status(status, true);
                    self.set_toast(
                        ToastLevel::Success,
                        "Read current PBO status & fused limits.",
                    );
                }
                ElevatedResult::Report(payload) => {
                    self.report_modal.payload = Some(*payload);
                    self.report_modal.status_note = Some((
                        "Refreshed diagnostics with privileged SMU probes.".into(),
                        true,
                    ));
                    self.set_toast(
                        ToastLevel::Success,
                        "Collected privileged hardware diagnostic report.",
                    );
                }
                ElevatedResult::DryRunPlan {
                    title,
                    live_action,
                    ops,
                } => {
                    self.pending_modal = Some(DryRunModal {
                        title,
                        ops,
                        live_action,
                    });
                }
                ElevatedResult::Applied { title, ops } => {
                    if !autotune_apply_was_in_flight {
                        self.cleanup_staging_profile();
                        self.clamp_warning = None;
                        self.pbo_editor.clear_dirty();
                        self.apu_editor.clear_dirty();
                        self.refresh_safety_files();
                        self.refresh_persist_status();
                    }
                    let mut message = format!("{title}: applied {} SMU operation(s).", ops.len());
                    let missing: Vec<_> = ops
                        .iter()
                        .filter(|op| op.readback_unavailable)
                        .map(|op| op.description.as_str())
                        .collect();
                    let level = if missing.is_empty() {
                        ToastLevel::Success
                    } else {
                        message.push_str(" Readback unavailable: ");
                        message.push_str(&missing.join(", "));
                        ToastLevel::Warning
                    };
                    self.set_toast(level, message);
                    // Refresh live SMU state after a successful mutation so sliders stay in sync.
                    if autotune_apply_was_live {
                        self.refresh_autotune_co(ctx);
                    } else {
                        self.dispatch_cli(CliAction::Status, ctx);
                    }
                }
                ElevatedResult::ProfileExported { path, toml } => {
                    self.profile_editor.toml_text = toml;
                    self.profile_editor.validation = None;
                    let _ = fs::remove_file(path);
                    self.set_toast(
                        ToastLevel::Success,
                        "Exported current SMU state into the TOML editor.",
                    );
                }
                ElevatedResult::PersistUpdated {
                    action,
                    status,
                    note,
                } => {
                    self.cleanup_staging_persist();
                    self.persist_status = status;
                    self.refresh_safety_files();
                    self.refresh_persist_status();
                    let msg = match note {
                        Some(n) if !n.trim().is_empty() => format!("{action}: {n}"),
                        _ => format!(
                            "{action}: boot service is now {}.",
                            if self.persist_status.service_enabled {
                                "enabled"
                            } else {
                                "disabled"
                            }
                        ),
                    };
                    self.set_toast(ToastLevel::Success, msg);
                }
                ElevatedResult::GuardCleared { cleared } => {
                    self.refresh_safety_files();
                    self.refresh_persist_status();
                    if cleared {
                        self.set_toast(
                            ToastLevel::Success,
                            "Boot-loop crash guard cleared — auto-apply is re-armed.",
                        );
                    } else {
                        self.set_toast(
                            ToastLevel::Info,
                            "Boot-loop crash guard was already clean.",
                        );
                    }
                }
                ElevatedResult::DriverLoaded(out) => {
                    let action_verb = if out.action == "install" {
                        "Installed and loaded"
                    } else {
                        "Loaded"
                    };
                    self.driver_status = out.status;
                    self.set_toast(
                        ToastLevel::Success,
                        format!(
                            "{action_verb} ryzen_smu kernel driver — probing Ryzen SMU hardware."
                        ),
                    );
                    self.probe_hardware(ctx);
                }
                ElevatedResult::SweepFinished(report) => {
                    let (level, summary) = if report.cancelled {
                        (
                            ToastLevel::Warning,
                            format!(
                                "Undervolt sweep cancelled ({} step(s) recorded).",
                                report.results.len()
                            ),
                        )
                    } else if report.passed {
                        let deepest = report
                            .last_passed_co
                            .map(|c| format!("deepest passing CO {c:+}"))
                            .unwrap_or_else(|| "all steps passed".into());
                        (
                            ToastLevel::Success,
                            format!(
                                "Undervolt sweep PASSED ({} step(s), {deepest}).",
                                report.results.len()
                            ),
                        )
                    } else {
                        let deepest = report
                            .last_passed_co
                            .map(|c| format!("last passing CO {c:+}"))
                            .unwrap_or_else(|| "no passing step".into());
                        (
                            ToastLevel::Warning,
                            format!(
                                "Undervolt sweep stopped on first issue ({} step(s), {deepest}).",
                                report.results.len()
                            ),
                        )
                    };
                    self.sweep.error = None;
                    self.sweep.last_report = Some(*report);
                    self.refresh_safety_files();
                    self.set_toast(level, summary);
                    self.suppress_next_status_toast = true;
                    self.dispatch_cli(CliAction::Status, ctx);
                }
                ElevatedResult::AutotuneProgress(event) => self.autotune.record_progress(event),
                ElevatedResult::AutotuneRecoveryPreview(preview) => {
                    self.present_autotune_recovery_preview(preview);
                }
                ElevatedResult::AutotuneFinished(report) => {
                    let recovery = self.autotune_recovery_in_flight.take();
                    self.refresh_autotune_recovery(false);
                    if recovery == Some(RecoveryKind::Finished) {
                        // This report was committed by an earlier process. It says nothing about
                        // live offsets and must never enable saving or applying a recommendation.
                        let (level, message) = if self.autotune.recovery.is_none()
                            && self.autotune.recovery_error.is_none()
                        {
                            (ToastLevel::Success, "Saved Auto Tune report acknowledged; CPU CO unchanged.")
                        } else {
                            (ToastLevel::Warning, "Could not confirm cleanup of the saved Auto Tune report.")
                        };
                        self.set_toast(level, message);
                        continue;
                    }
                    let live_recovery = autotune_was_running
                        && matches!(recovery, Some(RecoveryKind::Resume | RecoveryKind::RestoreOnly));
                    let recovery_pending = live_recovery
                        && report.outcome == AutotuneOutcome::Cancelled
                        && report.restoration == AutotuneRestoration::NotNeeded
                        && (self.autotune.recovery.is_some() || self.autotune.recovery_error.is_some());
                    let refresh_co = live_recovery && report.restoration == AutotuneRestoration::Verified;
                    let (level, summary) = match (report.outcome, report.restoration) {
                        (_, AutotuneRestoration::Failed) => (
                            ToastLevel::Error,
                            "Per-core Auto Tune could not verify the CPU CO restoration target.",
                        ),
                        (_, AutotuneRestoration::Verified) if recovery == Some(RecoveryKind::RestoreOnly) => (
                            ToastLevel::Success,
                            "CPU CO restoration target verified; no workload ran.",
                        ),
                        (AutotuneOutcome::Completed, AutotuneRestoration::Verified) => (
                            ToastLevel::Success,
                            "Per-core Auto Tune completed; restored CPU CO offsets verified.",
                        ),
                        (AutotuneOutcome::Cancelled, _) => {
                            (ToastLevel::Warning, "Per-core Auto Tune cancelled.")
                        }
                        _ => (
                            ToastLevel::Warning,
                            "Per-core Auto Tune did not produce a recommendation.",
                        ),
                    };
                    self.autotune.finish_run(&report, recovery_pending);
                    self.autotune.last_report = Some(*report);
                    self.refresh_safety_files();
                    self.set_toast(level, summary);
                    if refresh_co {
                        self.refresh_autotune_co(ctx);
                    }
                }
                ElevatedResult::Error { message, .. } | ElevatedResult::HardwareClamped { message, .. }
                    if self.autotune_co_readback_in_flight =>
                {
                    self.autotune_co_readback_in_flight = false;
                    let message = format!("Could not read current CPU CO: {message}");
                    self.autotune.co_readback_error = Some(message.clone());
                    self.set_toast(ToastLevel::Error, message);
                }
                ElevatedResult::HardwareClamped { message, caps } => {
                    if autotune_apply_was_in_flight {
                        self.autotune.error = Some(message.clone());
                        self.set_toast(ToastLevel::Error, message);
                        if autotune_apply_was_live {
                            self.refresh_autotune_co(ctx);
                        }
                        continue;
                    }
                    if autotune_was_running {
                        self.autotune.fail_run_without_report(message.clone());
                    }
                    let recovery_failed = self.fail_autotune_recovery_action(&message);
                    if recovery_failed || autotune_was_running {
                        if !recovery_failed {
                            self.refresh_autotune_recovery(false);
                        }
                        self.set_toast(ToastLevel::Error, message);
                        continue;
                    }
                    self.cleanup_staging_persist();
                    self.cleanup_staging_profile();
                    self.pbo_editor.clear_dirty();
                    self.apu_editor.clear_dirty();
                    for (field, cap) in caps {
                        self.board_caps.insert(field, cap);
                    }
                    self.clamp_warning = Some(message.clone());
                    self.set_toast(
                        ToastLevel::Warning,
                        format!("Board/BIOS clamped limit — check BIOS PBO Limits: {message}"),
                    );
                    // Immediately resync sliders to the actual clamped hardware values.
                    self.suppress_next_status_toast = true;
                    self.dispatch_cli(CliAction::Status, ctx);
                }
                ElevatedResult::Error { title, message } => {
                    let recovery_failed = self.fail_autotune_recovery_action(&message);
                    if autotune_apply_was_in_flight {
                        self.autotune.error = Some(message.clone());
                    } else if !recovery_failed {
                        self.cleanup_staging_persist();
                        self.cleanup_staging_profile();
                    }
                    if autotune_was_running {
                        self.autotune.fail_run_without_report(message.clone());
                        if !recovery_failed {
                            self.refresh_autotune_recovery(false);
                        }
                    }
                    if self.report_modal.open && title == TITLE_COLLECT_HARDWARE_REPORT {
                        self.report_modal.status_note =
                            Some((format!("Privileged report failed: {message}"), false));
                    }
                    self.set_toast(ToastLevel::Error, format!("{title}: {message}"));
                    if autotune_apply_was_live {
                        self.refresh_autotune_co(ctx);
                    }
                }
            }
        }
    }

    fn refresh_autotune_co(&mut self, ctx: &egui::Context) {
        self.co_snapshot = None;
        self.autotune.co_readback_error = None;
        self.dispatch_cli(CliAction::CoGet, ctx);
        self.autotune_co_readback_in_flight = true;
    }

    fn apply_status_payload(&mut self, payload: StatusPayload) {
        if let Some(co) = payload.co {
            self.sync_co_from_snapshot(co);
        }
        if let Some(cs) = payload.shaper {
            self.shaper_state = Some(cs);
            self.shaper_editor.draft = cs;
        }
        if let Some(pbo) = payload.pbo {
            self.sync_pbo_from_status(pbo, true);
        }
        if let Some(telem) = payload.telemetry {
            self.pbo_editor.sync_from_telemetry(&telem);
            self.apu_editor.sync_from_telemetry(&telem);
            self.latest_telemetry = Some(telem);
        }
    }

    fn sync_co_from_snapshot(&mut self, snap: CoSnapshot) {
        let count = self
            .hw
            .as_ref()
            .map(|h| h.topology.physical_cores)
            .unwrap_or(snap.cores.len())
            .max(snap.cores.len());
        self.co_editor.per_core.resize(count, 0);
        for c in &snap.cores {
            if let Some(slot) = self.co_editor.per_core.get_mut(c.core_index as usize) {
                *slot = i32::from(c.margin);
            }
        }
        if let Some(first) = snap.cores.first() {
            if snap.cores.iter().all(|c| c.margin == first.margin) {
                self.co_editor.all_core = i32::from(first.margin);
            }
        }
        if let Some(igpu) = snap.igpu {
            self.co_editor.igpu = i32::from(igpu);
        }
        self.co_snapshot = Some(snap);
        self.autotune.co_readback_error = None;
    }

    fn sync_pbo_from_status(&mut self, status: PboStatus, force: bool) {
        self.pbo_editor.sync_from_status(&status, force);
        self.pbo_status = Some(status);
    }
}
