//! Safe execution of confirmed tuning, persistence, and profile-save actions on `App`.

use super::app::App;
use super::types::{tune_param_from_clamped_field, ConfirmAction, FlashKind, TuneParam};
use std::path::PathBuf;
use zensmu_core::config::profile::Profile;
use zensmu_core::error::Error;
use zensmu_core::hw::identity::HardwareContext;
use zensmu_core::ops::apu::{self, ApuSetRequest};
use zensmu_core::ops::co;
use zensmu_core::ops::memory;
use zensmu_core::ops::pbo::{self, PboSetRequest};
use zensmu_core::ops::shaper;
use zensmu_core::safety::guard::BootLoopGuard;
use zensmu_core::safety::persist;
use zensmu_core::session::{self, LimitScope};
use zensmu_core::transport::SmuTransport;
use zensmu_core::types::{FreqTier, PlannedOp, ShaperTierMargins};

impl App {
    pub(super) fn persist_live_profile_now(
        &self,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
    ) -> zensmu_core::Result<()> {
        let snap = session::capture_snapshot(transport, hw)?;
        let profile = Profile::from_snapshot(&snap);
        // Live hardware state may include BIOS Motherboard-PBO values above
        // interactive soft limits; hard hardware bounds remain strictly enforced.
        persist::persist_profile(
            &self.persist_paths,
            &profile,
            hw.codename,
            hw.topology.physical_cores,
            true,
        )
    }

    pub(super) fn execute_persist_modal_action(
        &mut self,
        action: &ConfirmAction,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
    ) {
        match action {
            ConfirmAction::PersistLiveAndEnable => {
                let res = self.persist_live_profile_now(transport, hw).and_then(|()| {
                    persist::set_service_enabled(
                        &self.persist_paths,
                        true,
                        hw.codename,
                        hw.topology.physical_cores,
                        true,
                    )
                });
                self.refresh_persist_status(hw);
                match res {
                    Ok(_) => self.set_flash_kind(
                        format!(
                            "Persisted live state & enabled {}",
                            self.persist_paths.service_name
                        ),
                        FlashKind::Success,
                    ),
                    Err(err) => {
                        self.set_flash_kind(format!("Persist failed: {err}"), FlashKind::Error);
                    }
                }
            }
            ConfirmAction::ToggleBootService { enable } => {
                let enable = *enable;
                let needs_save = enable
                    && (!self.persist_paths.active_profile.exists()
                        || self.persist_status.active_profile_valid == Some(false));
                let res = (if needs_save {
                    self.persist_live_profile_now(transport, hw)
                } else {
                    Ok(())
                })
                .and_then(|()| {
                    persist::set_service_enabled(
                        &self.persist_paths,
                        enable,
                        hw.codename,
                        hw.topology.physical_cores,
                        true,
                    )
                });
                self.refresh_persist_status(hw);
                match res {
                    Ok(_) => self.set_flash_kind(
                        if enable {
                            format!("Enabled {}", self.persist_paths.service_name)
                        } else {
                            format!("Disabled {}", self.persist_paths.service_name)
                        },
                        FlashKind::Success,
                    ),
                    Err(err) => {
                        self.set_flash_kind(
                            format!("Service toggle failed: {err}"),
                            FlashKind::Error,
                        );
                    }
                }
            }
            ConfirmAction::ClearBootGuard => {
                let res = BootLoopGuard::new(self.persist_paths.guard_path.clone()).clear();
                self.refresh_persist_status(hw);
                match res {
                    Ok(()) => self.set_flash_kind(
                        "Cleared boot-loop crash guard sentinel",
                        FlashKind::Success,
                    ),
                    Err(err) => {
                        self.set_flash_kind(format!("Clear guard failed: {err}"), FlashKind::Error);
                    }
                }
            }
            ConfirmAction::ApplyStaged { .. }
            | ConfirmAction::Rollback(_)
            | ConfirmAction::ResetBootBaseline(_)
            | ConfirmAction::ResetCoZero
            | ConfirmAction::ResetStock
            | ConfirmAction::RunSweep { .. }
            | ConfirmAction::MemorySet { .. } => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_staged_tuning(
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
        co_all: Option<i32>,
        co_cores: &[(u32, i32)],
        co_igpu: Option<i32>,
        shaper_tiers: &[(FreqTier, ShaperTierMargins)],
        pbo: Option<&PboSetRequest>,
        apu: Option<&ApuSetRequest>,
        limits: &mut LimitScope,
        allow_extreme: bool,
    ) -> zensmu_core::Result<Vec<PlannedOp>> {
        zensmu_core::safety::bounds::validate_ppt_aliases(
            hw.codename,
            pbo.and_then(|req| req.ppt_w),
            apu.and_then(|req| req.fast_w),
        )?;
        let mut applied = Vec::new();
        if let Some(m) = co_all {
            applied.extend(co::set_co_all(transport, hw, m, allow_extreme, false)?);
        }
        if !co_cores.is_empty() {
            applied.extend(co::set_co_cores(
                transport,
                hw,
                co_cores,
                allow_extreme,
                false,
            )?);
        }
        if let Some(m) = co_igpu {
            applied.push(co::set_igpu_co(transport, hw, m, allow_extreme, false)?);
        }
        for &(tier, margins) in shaper_tiers {
            applied.push(shaper::set_curve_shaper_tier(
                transport,
                hw,
                tier,
                margins,
                allow_extreme,
                false,
            )?);
        }
        limits.record_curve_settings(
            co_all.is_some()
                || !co_cores.is_empty()
                || co_igpu.is_some()
                || !shaper_tiers.is_empty(),
        );
        limits.record_pbo(pbo);
        if let Some(req) = pbo {
            applied.extend(pbo::set_pbo(transport, hw, req, allow_extreme, false)?);
        }
        limits.record_apu(apu);
        if let Some(req) = apu {
            applied.extend(apu::set_apu(transport, hw, req, allow_extreme, false)?);
        }
        Ok(applied)
    }

    pub(super) fn apply_reset_co_zero(
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
    ) -> zensmu_core::Result<Vec<PlannedOp>> {
        let mut applied = Vec::new();
        if hw.capabilities.set_co_all_cores.is_some() {
            applied.extend(co::set_co_all(transport, hw, 0, false, false)?);
        } else if hw.capabilities.set_co_per_core.is_some() {
            let pairs: Vec<(u32, i32)> = hw.topology.cores.iter().map(|c| (c.index, 0)).collect();
            applied.extend(co::set_co_cores(transport, hw, &pairs, false, false)?);
        }
        if hw.capabilities.set_igpu_co.is_some() {
            match co::set_igpu_co(transport, hw, 0, false, false) {
                Ok(op) => applied.push(op),
                Err(Error::SmuRejected { .. }) => {
                    // iGPU may be disabled in BIOS; match CLI `co reset` tolerance
                }
                Err(err) => return Err(err),
            }
        }
        Ok(applied)
    }

    pub(super) fn execute_confirmed_modal(
        &mut self,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
    ) {
        let Some(modal) = self.confirm_modal.take() else {
            return;
        };

        if !self.can_write() {
            let msg = if modal.action.is_persist_action() {
                "Refused: root required to persist boot config & control service (relaunch with: sudo zensmu top)"
            } else {
                "Refused: root required to write SMU (relaunch with: sudo zensmu top)"
            };
            self.last_alert = Some((msg.to_string(), FlashKind::Error));
            self.set_flash_kind(msg, FlashKind::Error);
            return;
        }

        if !self.disclaimer_accepted && modal.action.requires_tuning_disclaimer() {
            self.disclaimer_modal = Some(modal);
            return;
        }

        if modal.action.is_persist_action() {
            self.execute_persist_modal_action(&modal.action, transport, hw);
            return;
        }

        if let ConfirmAction::RunSweep {
            config,
            keep_last_passed,
        } = modal.action
        {
            self.start_undervolt_sweep(transport, hw, config, keep_last_passed);
            return;
        }

        let mut limits = LimitScope::default();
        let before = session::capture_snapshot(transport, hw);
        if let Ok(pre) = &before {
            let _ = self.snapshot_store.ensure_boot_baseline(pre);
            // Rollback reads last-state.json; retries must see the original target.
            if !matches!(modal.action, ConfirmAction::Rollback(_)) {
                let _ = self.snapshot_store.save_last_state(pre);
            }
        }

        let exec_res = match &modal.action {
            ConfirmAction::ApplyStaged {
                co_all,
                co_cores,
                co_igpu,
                shaper_tiers,
                pbo,
                apu,
            } => Self::apply_staged_tuning(
                transport,
                hw,
                *co_all,
                co_cores,
                *co_igpu,
                shaper_tiers,
                pbo.as_ref(),
                apu.as_ref(),
                &mut limits,
                modal.allow_extreme,
            ),
            ConfirmAction::Rollback(snap) | ConfirmAction::ResetBootBaseline(snap) => {
                session::apply_snapshot(transport, hw, snap, true, false)
            }
            ConfirmAction::ResetCoZero => Self::apply_reset_co_zero(transport, hw),
            ConfirmAction::ResetStock => session::reset_to_stock(transport, hw, false),
            ConfirmAction::MemorySet { aod, smn } => (|| {
                let mut ops = Vec::new();
                if let Some(req) = aod {
                    ops.extend(memory::set_memory(transport, req, false)?.operations);
                }
                if let Some(req) = smn {
                    ops.extend(memory::set_memory(transport, req, false)?.operations);
                }
                Ok(ops)
            })(),
            ConfirmAction::PersistLiveAndEnable
            | ConfirmAction::ToggleBootService { .. }
            | ConfirmAction::ClearBootGuard
            | ConfirmAction::RunSweep { .. } => Ok(Vec::new()),
        };

        let exec_res = exec_res.map_err(|error| {
            if limits.is_empty() {
                return error;
            }
            match &before {
                Ok(pre) => limits.recover(transport, hw, pre, error),
                Err(snapshot_error) => Error::LimitApplyFailed {
                    source: Box::new(error),
                    recovery: format!("limit rollback unavailable: {snapshot_error}"),
                },
            }
        });

        // Always refresh live mailbox + telemetry + memory right after write attempts
        self.refresh_mailbox(transport, hw);
        self.refresh_memory(transport, hw);
        self.poll_telemetry(transport, hw);

        match exec_res {
            Ok(ops) => {
                match modal.action {
                    ConfirmAction::ResetCoZero => {
                        self.staged.retain(|p, _| {
                            !matches!(
                                p,
                                TuneParam::CoAll | TuneParam::CoCore(_) | TuneParam::CoIgpu
                            )
                        });
                    }
                    ConfirmAction::MemorySet { .. } => {
                        self.mem_staged.clear();
                        self.mem_smn_staged.clear();
                    }
                    _ => {
                        self.staged.clear();
                    }
                }
                let missing: Vec<_> = ops
                    .iter()
                    .filter(|op| op.readback_unavailable)
                    .map(|op| op.description.as_str())
                    .collect();
                let (message, kind) = if missing.is_empty() {
                    self.last_alert = None;
                    (
                        format!("Applied {} SMU operation(s)", ops.len()),
                        FlashKind::Success,
                    )
                } else if matches!(modal.action, ConfirmAction::MemorySet { .. }) {
                    let has_aod = ops
                        .iter()
                        .any(|op| op.readback_unavailable && op.opcode == 5);
                    let has_smn = ops
                        .iter()
                        .any(|op| op.readback_unavailable && op.opcode == 4);
                    let msg = match (has_aod, has_smn) {
                        (true, false) => format!(
                            "Sent {} BIOS (AOD AM05) op(s) · staged for next reboot (table unchanged)",
                            ops.len()
                        ),
                        (false, true) => {
                            "UMC SMN write did not stick (registers write-locked by ABL post-POST)"
                                .into()
                        }
                        _ => format!(
                            "Applied {} op(s) · unchanged live (reboot/ABL lock): {}",
                            ops.len(),
                            missing.join(", ")
                        ),
                    };
                    self.last_alert = Some((msg.clone(), FlashKind::Warn));
                    (msg, FlashKind::Warn)
                } else {
                    let msg = format!(
                        "Applied {} SMU operation(s) · readback unavailable: {}",
                        ops.len(),
                        missing.join(", ")
                    );
                    self.last_alert = Some((msg.clone(), FlashKind::Warn));
                    (msg, FlashKind::Warn)
                };
                self.set_flash_kind(message, kind);
            }
            Err(err) => {
                let (original, recovery) = match &err {
                    Error::LimitApplyFailed { source, recovery } => {
                        (source.as_ref(), Some(recovery))
                    }
                    _ => (&err, None),
                };
                let (msg, kind) = if let Error::HardwareClamped { summary, clamped } = original {
                    for item in clamped {
                        if let Some(param) = tune_param_from_clamped_field(&item.field) {
                            self.board_caps.insert(param, item.actual_value);
                        }
                    }
                    self.refresh_all(transport, hw);
                    let mut msg = format!("Board/BIOS cap hit: {summary} (check BIOS PBO Limits)");
                    if let Some(recovery) = recovery {
                        msg.push_str(" · ");
                        msg.push_str(recovery);
                    } else {
                        self.staged.clear();
                    }
                    (msg, FlashKind::Warn)
                } else if err.suggests_report() {
                    (
                        format!("SMU apply failed: {err} · run 'zensmu report --open'"),
                        FlashKind::Error,
                    )
                } else {
                    (format!("SMU apply failed: {err}"), FlashKind::Error)
                };
                self.last_alert = Some((msg.clone(), kind));
                self.set_flash_kind(msg, kind);
            }
        }
    }

    pub(super) fn save_live_profile(&mut self, transport: &dyn SmuTransport, hw: &HardwareContext) {
        let path = if self.is_root {
            PathBuf::from("/etc/zensmu/top-saved.toml")
        } else {
            PathBuf::from("/tmp/zensmu-top-profile.toml")
        };

        match session::capture_snapshot(transport, hw)
            .and_then(|snap| Profile::from_snapshot(&snap).save(&path))
        {
            Ok(()) => {
                self.set_flash_kind(
                    format!("Saved profile: {}", path.display()),
                    FlashKind::Success,
                );
            }
            Err(err) => {
                self.set_flash_kind(format!("Save failed: {err}"), FlashKind::Error);
            }
        }
    }
}
