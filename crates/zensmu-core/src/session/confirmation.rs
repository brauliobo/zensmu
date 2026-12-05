//! Recovery plan for writes guarded by timed confirmation.

use super::{apply_profile, rollback::settled_snapshot};
use crate::config::profile::Profile;
use crate::error::{Error, Result};
use crate::hw::identity::HardwareContext;
use crate::ops::co::{restore_co_cores, restore_co_cores_strict};
use crate::safety::snapshot::SmuStateSnapshot;
use crate::transport::SmuTransport;
use crate::types::{PlannedOp, RollbackTarget};
use std::collections::BTreeSet;

pub struct ConfirmationRollback(RollbackPlan);

enum RollbackPlan {
    Profiles(Vec<Profile>),
    StrictCpuCo(Vec<(u32, i32)>),
}

impl ConfirmationRollback {
    pub fn plan(
        hw: &HardwareContext,
        snapshot: &SmuStateSnapshot,
        operations: &[PlannedOp],
    ) -> Result<Self> {
        Ok(Self(RollbackPlan::Profiles(Self::plan_profiles(
            hw, snapshot, operations,
        )?)))
    }

    pub(crate) fn plan_strict_cpu_co(
        hw: &HardwareContext,
        snapshot: &SmuStateSnapshot,
        operations: &[PlannedOp],
    ) -> Result<Self> {
        if operations
            .iter()
            .any(|op| !matches!(op.rollback_target, Some(RollbackTarget::CoCore(_))))
        {
            return Err(Error::InvalidInput(
                "strict CPU Curve Optimizer rollback requires per-core targets; no changes were applied"
                    .into(),
            ));
        }
        let updates = Self::plan_profiles(hw, snapshot, operations)?
            .into_iter()
            .filter_map(|profile| profile.curve_optimizer)
            .flat_map(|co| co.per_core)
            .collect();
        Ok(Self(RollbackPlan::StrictCpuCo(updates)))
    }

    fn plan_profiles(
        hw: &HardwareContext,
        snapshot: &SmuStateSnapshot,
        operations: &[PlannedOp],
    ) -> Result<Vec<Profile>> {
        let baseline = Profile::from_snapshot(snapshot);
        let empty = Profile {
            curve_optimizer: None,
            curve_shaper: None,
            pbo: None,
            apu: None,
            schema: baseline.schema,
            target: baseline.target.clone(),
        };
        let mut profiles = Vec::new();
        for op in operations {
            if matches!(op.rollback_target, Some(RollbackTarget::CoAll)) && !hw.topology.complete {
                return Err(Error::InvalidInput(
                    "automatic rollback requires complete CPU topology for an all-core Curve Optimizer change; no changes were applied".into(),
                ));
            }
            let mut recovery = empty.clone();
            if !copy_recovery_target(&mut recovery, &baseline, snapshot, op.rollback_target) {
                return Err(Error::InvalidInput(format!(
                    "automatic rollback is unavailable for '{}': no restorable original value; no changes were applied",
                    op.description,
                )));
            }
            if profiles.contains(&recovery) {
                continue;
            }
            recovery
                .validate_for(hw.codename, hw.topology.physical_cores, true)
                .map_err(|error| {
                    Error::InvalidInput(format!(
                        "automatic rollback profile is not valid: {error}; no changes were applied"
                    ))
                })?;
            profiles.push(recovery);
        }
        Ok(profiles)
    }

    pub fn restore(&self, transport: &dyn SmuTransport, hw: &HardwareContext) -> Result<()> {
        let profiles = match &self.0 {
            RollbackPlan::Profiles(profiles) => profiles,
            // Autotune verifies the original full CPU vector independently after this
            // write attempt, even when one of the targeted writes fails.
            RollbackPlan::StrictCpuCo(updates) => {
                return restore_co_cores_strict(transport, hw, updates).map_err(|error| {
                    Error::InvalidInput(format!("automatic rollback incomplete: {error}"))
                });
            }
        };
        let before = settled_snapshot(transport, hw)?;
        let mut issues = Vec::new();
        let mut wrote = false;
        for desired in profiles {
            if desired.diff_against(&before).is_empty() {
                continue;
            }
            let mut requested = desired.clone();
            if let (Some(co), Some(current)) = (&mut requested.curve_optimizer, &before.co_per_core)
            {
                for (index, margin) in current {
                    if co.per_core.get(index) == Some(&i32::from(*margin)) {
                        co.per_core.remove(index);
                    }
                }
            }
            wrote = true;
            let result = match &requested.curve_optimizer {
                Some(co) if !co.per_core.is_empty() => {
                    let updates: Vec<_> = co
                        .per_core
                        .iter()
                        .map(|(&core, &value)| (core, value))
                        .collect();
                    restore_co_cores(transport, hw, &updates)
                }
                _ => apply_profile(transport, hw, &requested, true, false).map(drop),
            };
            if let Err(error) = result {
                issues.push(error.to_string());
            }
        }
        if !wrote {
            return Ok(());
        }
        match settled_snapshot(transport, hw) {
            Ok(current) => {
                let unresolved = profiles
                    .iter()
                    .flat_map(|profile| profile.diff_against(&current))
                    .map(|diff| diff.field)
                    .collect::<BTreeSet<_>>();
                if !unresolved.is_empty() {
                    issues.push(format!(
                        "could not verify {}",
                        unresolved.into_iter().collect::<Vec<_>>().join(", ")
                    ));
                }
            }
            Err(error) => issues.push(format!("could not read restored state: {error}")),
        }
        if issues.is_empty() {
            return Ok(());
        }
        Err(Error::InvalidInput(format!(
            "automatic rollback incomplete: {}",
            issues.join("; ")
        )))
    }

    pub fn recover_after_error(
        &self,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
        source: Error,
    ) -> Error {
        let recovery = match self.restore(transport, hw) {
            Ok(()) => "restored previous settings".to_string(),
            Err(error) => error.to_string(),
        };
        Error::LimitApplyFailed {
            source: Box::new(source),
            recovery,
        }
    }
}

fn copy_recovery_target(
    recovery: &mut Profile,
    baseline: &Profile,
    snapshot: &SmuStateSnapshot,
    target: Option<RollbackTarget>,
) -> bool {
    use RollbackTarget::*;
    macro_rules! copy_limit {
        ($group:ident . $field:ident) => {
            if let Some(value) = baseline.$group.as_ref().and_then(|section| section.$field) {
                recovery.$group.get_or_insert_default().$field = Some(value);
                true
            } else {
                false
            }
        };
    }

    match target {
        Some(Limit("pbo.ppt_w" | "apu.fast_w")) => {
            copy_limit!(pbo.ppt_w) || copy_limit!(apu.fast_w)
        }
        Some(Limit("pbo.tdc_a")) => copy_limit!(pbo.tdc_a),
        Some(Limit("pbo.edc_a")) => copy_limit!(pbo.edc_a),
        Some(Limit("pbo.tctl_c")) => copy_limit!(pbo.tctl_c),
        Some(Limit("pbo.scalar")) => {
            if !snapshot
                .pbo_scalar
                .is_some_and(|s| s.fract().abs() <= 0.0001)
            {
                return false;
            }
            copy_limit!(pbo.scalar)
        }
        Some(Limit("pbo.fmax_mhz")) => copy_limit!(pbo.fmax_mhz),
        Some(Limit("apu.stapm_w")) => copy_limit!(apu.stapm_w),
        Some(Limit("apu.slow_w")) => copy_limit!(apu.slow_w),
        Some(Limit("apu.apu_slow_w")) => copy_limit!(apu.apu_slow_w),
        Some(Limit("apu.tdc_soc_a")) => copy_limit!(apu.tdc_soc_a),
        Some(Limit("apu.edc_soc_a")) => copy_limit!(apu.edc_soc_a),
        Some(Limit("apu.apu_skin_temp_c")) => copy_limit!(apu.apu_skin_temp_c),
        Some(Limit("apu.dgpu_skin_temp_c")) => copy_limit!(apu.dgpu_skin_temp_c),
        Some(CoAll) => {
            let Some(co) = &baseline.curve_optimizer else {
                return false;
            };
            if co.per_core.is_empty() || co.per_core.len() != snapshot.physical_cores {
                return false;
            }
            recovery.curve_optimizer.get_or_insert_default().per_core = co.per_core.clone();
            true
        }
        Some(CoCore(index)) => {
            let Some(value) = baseline
                .curve_optimizer
                .as_ref()
                .and_then(|co| co.per_core.get(&index))
            else {
                return false;
            };
            recovery
                .curve_optimizer
                .get_or_insert_default()
                .per_core
                .insert(index, *value);
            true
        }
        Some(CoIgpu) => copy_limit!(curve_optimizer.igpu),
        Some(ShaperTier(tier)) => {
            let Some(margins) = baseline
                .curve_shaper
                .as_ref()
                .and_then(|shaper| shaper.get(&tier))
            else {
                return false;
            };
            recovery
                .curve_shaper
                .get_or_insert_default()
                .insert(tier, margins.clone());
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::identity::detect_hardware;
    use crate::ops::{
        pbo::{set_pbo, PboSetRequest},
        pm_table,
    };
    use crate::session::capture_snapshot;
    use crate::transport::mock::MockTransport;

    #[test]
    fn timed_all_core_confirmation_rejects_fallback_cpu_topology() {
        let mock = MockTransport::granite_ridge_9700x();
        let mut hw = detect_hardware(&mock, false).unwrap();
        hw.topology = crate::hw::topology::CpuTopology::fallback(1);
        let before = capture_snapshot(&mock, &hw).unwrap();
        let planned = crate::ops::co::set_co_all(&mock, &hw, -5, false, true).unwrap();
        let Err(error) = ConfirmationRollback::plan(&hw, &before, &planned) else {
            panic!("fallback topology cannot authorize an all-core write")
        };
        assert!(
            error.to_string().contains("complete CPU topology"),
            "{error}"
        );
    }

    #[test]
    fn timed_all_core_rollback_continues_after_one_core_rejects_its_restore() {
        use crate::ops::co;
        use crate::transport::{DriverSysfsInfo, MailboxResponse};
        use crate::types::{Mailbox, SmuArgs};

        struct RejectFirstCore<'a> {
            inner: &'a MockTransport,
            reject: PlannedOp,
        }

        impl SmuTransport for RejectFirstCore<'_> {
            fn read_info(&self) -> Result<DriverSysfsInfo> {
                self.inner.read_info()
            }

            fn read_pm_table(&self) -> Result<Vec<u8>> {
                self.inner.read_pm_table()
            }

            fn send_command(
                &self,
                mailbox: Mailbox,
                opcode: u32,
                args: SmuArgs,
                verify_rsp_smn_addr: Option<u32>,
            ) -> Result<MailboxResponse> {
                if (mailbox, opcode, args[0])
                    == (self.reject.mailbox, self.reject.opcode, self.reject.args[0])
                {
                    return Err(Error::Io {
                        path: "mock core restore".into(),
                        source: std::io::ErrorKind::Other.into(),
                    });
                }
                self.inner
                    .send_command(mailbox, opcode, args, verify_rsp_smn_addr)
            }

            fn read_smn(&self, addr: u32) -> Result<u32> {
                self.inner.read_smn(addr)
            }
        }

        let mock = MockTransport::granite_ridge_9700x();
        let mut hw = detect_hardware(&mock, false).unwrap();
        hw.topology = crate::hw::topology::CpuTopology::synthetic(1, 8, 2);
        let before = capture_snapshot(&mock, &hw).unwrap();
        let planned = co::set_co_all(&mock, &hw, -5, false, true).unwrap();
        let rollback = ConfirmationRollback::plan(&hw, &before, &planned).unwrap();
        let reject = co::set_co_cores(&mock, &hw, &[(0, 0)], false, true)
            .unwrap()
            .remove(0);
        co::set_co_all(&mock, &hw, -5, false, false).unwrap();

        let transport = RejectFirstCore {
            inner: &mock,
            reject,
        };
        let error = rollback.restore(&transport, &hw).unwrap_err();
        assert!(error.to_string().contains("automatic rollback incomplete"));
        let after = capture_snapshot(&mock, &hw).unwrap().co_per_core.unwrap();
        assert_eq!(after[0], (0, -5));
        assert_eq!(after[1], (1, 0));
    }

    #[test]
    fn timed_rollback_restores_only_requested_values() {
        let mock = MockTransport::granite_ridge_9700x();
        let hw = detect_hardware(&mock, false).unwrap();
        let before = capture_snapshot(&mock, &hw).unwrap();
        let request = PboSetRequest {
            ppt_w: Some(100),
            ..PboSetRequest::default()
        };
        let planned = set_pbo(&mock, &hw, &request, false, true).unwrap();
        let rollback = ConfirmationRollback::plan(&hw, &before, &planned).unwrap();

        set_pbo(&mock, &hw, &request, false, false).unwrap();
        let unrelated = PboSetRequest {
            tctl_c: Some(85),
            ..PboSetRequest::default()
        };
        set_pbo(&mock, &hw, &unrelated, false, false).unwrap();
        rollback.restore(&mock, &hw).unwrap();

        let after = pm_table::read_telemetry(&mock, &hw).unwrap();
        assert_eq!(after.ppt_limit_w, Some(88.0));
        assert_eq!(after.tctl_limit_c, Some(85.0));
    }

    #[test]
    fn timed_rollback_reports_a_limited_restoration() {
        let mock = MockTransport::granite_ridge_9700x();
        let hw = detect_hardware(&mock, false).unwrap();
        let before = capture_snapshot(&mock, &hw).unwrap();
        let request = PboSetRequest {
            ppt_w: Some(75),
            tctl_c: Some(85),
            ..PboSetRequest::default()
        };
        let planned = set_pbo(&mock, &hw, &request, false, false).unwrap();
        let rollback = ConfirmationRollback::plan(&hw, &before, &planned).unwrap();

        mock.set_clamp_ppt_w(Some(80));
        let error = rollback.restore(&mock, &hw).unwrap_err();
        assert!(
            error.to_string().contains("automatic rollback incomplete"),
            "{error}"
        );
        let after = pm_table::read_telemetry(&mock, &hw).unwrap();
        assert_eq!(after.ppt_limit_w, Some(80.0));
        assert_eq!(after.tctl_limit_c, Some(95.0));
    }

    #[test]
    fn timed_rollback_preserves_low_tdp_apu_fast_ppt_range() {
        let mock = MockTransport::phoenix_apu();
        let hw = detect_hardware(&mock, false).unwrap();
        let mut before = capture_snapshot(&mock, &hw).unwrap();
        before.ppt_w = Some(8);
        let request = crate::ops::apu::ApuSetRequest {
            fast_w: Some(15),
            ..crate::ops::apu::ApuSetRequest::default()
        };
        let planned = crate::ops::apu::set_apu(&mock, &hw, &request, false, false).unwrap();
        let rollback = ConfirmationRollback::plan(&hw, &before, &planned).unwrap();
        rollback.restore(&mock, &hw).unwrap();
        let after = pm_table::read_telemetry(&mock, &hw).unwrap();
        assert_eq!(after.ppt_limit_w, Some(8.0));
    }
}
