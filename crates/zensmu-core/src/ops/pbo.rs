//! Precision Boost Overdrive (PBO) limits, scalar, Fmax boost limit, fused
//! factory limits, and platform flags.

use crate::error::{Error, Result};
use crate::hw::identity::HardwareContext;
use crate::hw::profiles::OpcodeSpec;
use crate::ops::co::{check_mailbox_health, send_verified};
use crate::ops::{
    execute_ops, mark_missing_readback, push_dual_op, push_single_op, queue_dual_limit,
    require_dual_op, require_single_op, verify_pm_limits, verify_pm_limits_with_retry,
};
use crate::safety::bounds;
use crate::transport::SmuTransport;
use crate::types::{Mailbox, PlannedOp, SmuArgs};
use serde::{Deserialize, Serialize};

// Safe hard and soft limits for desktop PBO tuning (unified with `crate::safety::bounds`).
pub const PPT_MIN_W: u32 = bounds::PPT_MIN_W;
pub const PPT_MAX_W: u32 = bounds::PPT_MAX_W;
pub const PPT_SOFT_MAX_W: u32 = bounds::PPT_SOFT_MAX_W;

pub const TDC_MIN_A: u32 = bounds::TDC_MIN_A;
pub const TDC_MAX_A: u32 = bounds::TDC_MAX_A;
pub const TDC_SOFT_MAX_A: u32 = bounds::TDC_SOFT_MAX_A;

pub const EDC_MIN_A: u32 = bounds::EDC_MIN_A;
pub const EDC_MAX_A: u32 = bounds::EDC_MAX_A;
pub const EDC_SOFT_MAX_A: u32 = bounds::EDC_SOFT_MAX_A;

pub const TCTL_MIN_C: u32 = bounds::TCTL_MIN_C;
pub const TCTL_MAX_C: u32 = bounds::TCTL_MAX_C;
pub const TCTL_SOFT_MAX_C: u32 = bounds::TCTL_SOFT_MAX_C;
pub const APU_TCTL_MAX_C: u32 = bounds::APU_TCTL_MAX_C;

pub use bounds::tctl_max_c_for;

pub const SCALAR_MIN: u32 = bounds::PBO_SCALAR_MIN;
pub const SCALAR_MAX: u32 = bounds::PBO_SCALAR_MAX;
pub const SCALAR_SOFT_MAX: u32 = bounds::PBO_SCALAR_SOFT_MAX;

pub(crate) fn scalar_matches(actual: f32, desired: u32) -> bool {
    (actual - desired as f32).abs() <= 0.05
}

pub const FMAX_MIN_MHZ: u32 = bounds::FMAX_MIN_MHZ;
pub const FMAX_MAX_MHZ: u32 = bounds::FMAX_MAX_MHZ;
pub const FMAX_SOFT_DELTA_MHZ: u32 = bounds::FMAX_SOFT_DELTA_MHZ;

/// Read-only fused factory power/current limits reported by the SMU (normalized to W / A).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FusedLimits {
    pub ppt_w: Option<u32>,
    pub slow_w: Option<u32>,
    pub fast_w: Option<u32>,
    pub apu_slow_w: Option<u32>,
    pub vdd_tdc_a: Option<u32>,
    #[serde(default)]
    pub edc_a: Option<u32>,
    pub soc_tdc_a: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tdp_w: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tjmax_c: Option<u32>,
}

/// Read-only platform capability/mode flags reported by the SMU.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformFlags {
    pub overclockable: Option<bool>,
    pub expo_active: Option<bool>,
    pub ln2_mode: Option<bool>,
}

/// Aggregated read-only PBO status snapshot.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PboStatus {
    pub scalar: Option<f32>,
    pub fmax_mhz: Option<u32>,
    pub fused: FusedLimits,
    pub flags: PlatformFlags,
    /// Preferred core ranking (`(core_index, rank)` where `rank` is 1-based: `1` = fastest core).
    pub core_perf_scores: Vec<(u32, u32)>,
}

/// Request to update one or more PBO parameters atomically (validated up front).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PboSetRequest {
    pub ppt_w: Option<u32>,
    pub tdc_a: Option<u32>,
    pub edc_a: Option<u32>,
    pub tctl_c: Option<u32>,
    pub scalar: Option<u32>,
    pub fmax_mhz: Option<u32>,
}

impl PboSetRequest {
    /// Returns true if no PBO parameters are set in this request.
    pub fn is_empty(&self) -> bool {
        self.ppt_w.is_none()
            && self.tdc_a.is_none()
            && self.edc_a.is_none()
            && self.tctl_c.is_none()
            && self.scalar.is_none()
            && self.fmax_mhz.is_none()
    }
}

fn query_optional(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    op: Option<OpcodeSpec>,
    args: SmuArgs,
) -> Result<Option<SmuArgs>> {
    let Some(spec) = op else {
        return Ok(None);
    };
    if spec.mailbox == Mailbox::Rsmu && !hw.driver.has_rsmu {
        return Ok(None);
    }
    match send_verified(transport, hw, spec, args) {
        Ok(out) => Ok(Some(out)),
        Err(Error::SmuRejected { .. }) => Ok(None),
        Err(other) => Err(other),
    }
}

/// Query current PBO scalar, Fmax boost limit, fused factory limits, platform
/// flags, and per-core CPPC performance scores.
///
/// Any optional query that the BIOS locks or rejects is recorded as `None`
/// while preserving all values that succeeded.
pub fn get_pbo_status(transport: &dyn SmuTransport, hw: &HardwareContext) -> Result<PboStatus> {
    if hw.driver.has_rsmu && hw.capabilities.test_message_rsmu.is_some() {
        check_mailbox_health(transport, hw, Mailbox::Rsmu)?;
    }

    let caps = &hw.capabilities;
    let scalar = query_optional(transport, hw, caps.get_pbo_scalar, [0; 6])?
        .map(|o| f32::from_bits(o[0]))
        .filter(|v| v.is_finite() && (0.0..=100.0).contains(v));

    let fmax_mhz = query_optional(transport, hw, caps.get_fmax, [0; 6])?
        .map(|o| o[0])
        .filter(|&mhz| mhz > 0);

    let norm_milli = |raw: u32| -> u32 {
        if raw >= 1000 {
            raw / 1000
        } else {
            raw
        }
    };

    let sustained = query_optional(transport, hw, caps.get_sustained_power_thm, [0; 6])?;
    let tdp_w = sustained.map(|o| (o[0] >> 16) & 0xFF).filter(|&w| w > 0);
    let tjmax_c = sustained
        .map(|o| o[0] & 0xFF)
        .filter(|c| (40..=115).contains(c));

    let fused = FusedLimits {
        ppt_w: query_optional(transport, hw, caps.get_fused_ppt, [0; 6])?.map(|o| norm_milli(o[0])),
        slow_w: query_optional(transport, hw, caps.get_fused_slow, [0; 6])?
            .map(|o| norm_milli(o[0])),
        fast_w: query_optional(transport, hw, caps.get_fused_fast, [0; 6])?
            .map(|o| norm_milli(o[0])),
        apu_slow_w: query_optional(transport, hw, caps.get_fused_apu_slow, [0; 6])?
            .map(|o| norm_milli(o[0])),
        vdd_tdc_a: query_optional(transport, hw, caps.get_fused_vdd_tdc, [0; 6])?
            .map(|o| norm_milli(o[0])),
        edc_a: query_optional(transport, hw, caps.get_fused_edc, [0; 6])?.map(|o| norm_milli(o[0])),
        soc_tdc_a: query_optional(transport, hw, caps.get_fused_soc_tdc, [0; 6])?
            .map(|o| norm_milli(o[0])),
        tdp_w,
        tjmax_c,
    };

    let flags = PlatformFlags {
        overclockable: query_optional(transport, hw, caps.get_is_overclockable, [0; 6])?
            .map(|o| o[0] != 0),
        expo_active: query_optional(transport, hw, caps.get_expo_active, [0; 6])?
            .map(|o| o[0] != 0),
        ln2_mode: query_optional(transport, hw, caps.get_ln2_mode, [0; 6])?.map(|o| o[0] != 0),
    };

    let mut core_perf_scores = Vec::new();
    if caps.get_perf_data.is_some() {
        // SMU `GetPerfData` (`RSMU 0x5C` on AM5, `RSMU 0x0B` on Strix Point/Halo)
        // takes `arg0 = rank` (`0` = fastest preferred core, `N - 1` = slowest) and
        // returns `(ccd << 16) | core_in_ccd`.
        for rank_idx in 0..hw.topology.cores.len() as u32 {
            if let Some(out) =
                query_optional(transport, hw, caps.get_perf_data, [rank_idx, 0, 0, 0, 0, 0])?
            {
                let ccd = (out[0] >> 16) & 0xFFFF;
                let core_in_ccd = out[0] & 0xFFFF;
                let resolved = hw
                    .topology
                    .cores
                    .iter()
                    .find(|c| c.ccd == ccd && c.core_in_ccd == core_in_ccd)
                    .or_else(|| {
                        (ccd == 0)
                            .then(|| hw.topology.cores.iter().find(|c| c.index == core_in_ccd))
                            .flatten()
                    });
                if let Some(core) = resolved {
                    if !core_perf_scores.iter().any(|(idx, _)| *idx == core.index) {
                        core_perf_scores.push((core.index, rank_idx + 1));
                    }
                }
            }
        }
    }

    Ok(PboStatus {
        scalar,
        fmax_mhz,
        fused,
        flags,
        core_perf_scores,
    })
}

/// Apply requested PBO limits, scalar, and/or Fmax boost limit.
///
/// All fields are validated before any SMU command is sent. When `!dry_run`,
/// executes commands with verified RSP status and performs read-after-write
/// verification on scalar, Fmax, and (when PM table decoding is supported)
/// PPT/TDC/EDC/Tctl limits.
pub fn set_pbo(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    req: &PboSetRequest,
    allow_extreme: bool,
    dry_run: bool,
) -> Result<Vec<PlannedOp>> {
    let caps = &hw.capabilities;
    let codename = hw.codename.display_name();
    let to_milli = |v: u32| v.saturating_mul(1000);

    let mut planned = Vec::new();
    let mut exec_ops = Vec::new();
    let mut pm_ops = Vec::new();

    queue_dual_limit(
        &mut planned,
        &mut exec_ops,
        Some((&mut pm_ops, "pbo.ppt_w")),
        req.ppt_w,
        caps.set_ppt,
        "set_ppt",
        codename,
        |v| bounds::ppt_limits_for(hw.codename).validate("pbo.ppt_w", v, allow_extreme),
        to_milli,
        "Set PPT limit",
        "W",
    )?;
    queue_dual_limit(
        &mut planned,
        &mut exec_ops,
        Some((&mut pm_ops, "pbo.tdc_a")),
        req.tdc_a,
        caps.set_tdc,
        "set_tdc",
        codename,
        |v| bounds::validate_tdc_amps(v, allow_extreme),
        to_milli,
        "Set TDC limit",
        "A",
    )?;
    queue_dual_limit(
        &mut planned,
        &mut exec_ops,
        Some((&mut pm_ops, "pbo.edc_a")),
        req.edc_a,
        caps.set_edc,
        "set_edc",
        codename,
        |v| bounds::validate_edc_amps(v, allow_extreme),
        to_milli,
        "Set EDC limit",
        "A",
    )?;
    // Hard ceiling is 95 C on desktop (non-overridable) and 105 C on mobile APUs
    // (soft max 95 C, requiring allow_extreme above 95 C).
    queue_dual_limit(
        &mut planned,
        &mut exec_ops,
        Some((&mut pm_ops, "pbo.tctl_c")),
        req.tctl_c,
        caps.set_tctl,
        "set_tctl",
        codename,
        |v| bounds::validate_tctl_celsius_for(hw.codename, v, allow_extreme),
        |v| v,
        "Set Tctl thermal limit",
        "C",
    )?;

    if let Some(scalar) = req.scalar {
        let op = require_dual_op(caps.set_pbo_scalar, "set_pbo_scalar", codename)?;
        bounds::validate_pbo_scalar_checked(scalar, allow_extreme)?;

        if let Some(en_op) = caps.set_pbo_en {
            push_single_op(
                &mut planned,
                &mut exec_ops,
                en_op,
                [1, 0, 0, 0, 0, 0],
                "Enable PBO scalar override".into(),
                None,
                "enabled".into(),
            );
        }

        let index = planned.len();
        push_dual_op(
            &mut planned,
            &mut exec_ops,
            op,
            [scalar.saturating_mul(100), 0, 0, 0, 0, 0],
            format!("Set PBO scalar to {scalar}x"),
            format!("{scalar}x"),
        );
        planned[index].rollback_target = Some(crate::types::RollbackTarget::Limit("pbo.scalar"));
    }

    if let Some(fmax_mhz) = req.fmax_mhz {
        let op = require_single_op(caps.set_fmax, "set_fmax", codename)?;
        bounds::validate_fmax_hard_mhz(fmax_mhz)?;

        let current_fmax = if dry_run {
            None
        } else {
            caps.get_fmax
                .and_then(|get| send_verified(transport, hw, get, [0; 6]).ok())
                .map(|out| out[0])
                .filter(|value| (FMAX_MIN_MHZ..=FMAX_MAX_MHZ).contains(value))
        };
        // A preview does not read the mailbox. If a getter exists, the live
        // write checks the actual baseline, which may allow clocks above 6200.
        if !dry_run || caps.get_fmax.is_none() {
            let ceiling = bounds::fmax_soft_max_mhz(current_fmax);
            if !allow_extreme && fmax_mhz > ceiling {
                return Err(Error::ExtremeValueBlocked {
                    field: "pbo.fmax_mhz".into(),
                    value: format!("{fmax_mhz} MHz"),
                    threshold: format!("<= {ceiling} MHz"),
                });
            }
        }

        let index = planned.len();
        push_single_op(
            &mut planned,
            &mut exec_ops,
            op,
            [fmax_mhz & 0xF_FFFF, 0, 0, 0, 0, 0],
            format!("Set Fmax boost limit to {fmax_mhz} MHz"),
            current_fmax.map(|c| format!("{c} MHz")),
            format!("{fmax_mhz} MHz"),
        );
        planned[index].rollback_target = Some(crate::types::RollbackTarget::Limit("pbo.fmax_mhz"));
        planned[index].readback_unavailable = !dry_run && caps.get_fmax.is_none();
    }

    if dry_run || exec_ops.is_empty() {
        return Ok(planned);
    }

    execute_ops(transport, hw, exec_ops)?;

    // Read-after-write verification: scalar
    if let (Some(expected), Some(get_op)) = (req.scalar, caps.get_pbo_scalar) {
        let out = send_verified(transport, hw, get_op, [0; 6])?;
        let actual = f32::from_bits(out[0]);
        if !scalar_matches(actual, expected) {
            return Err(Error::VerificationFailed {
                field: "pbo.scalar".into(),
                expected: format!("{expected}x"),
                actual: format!("{actual:.2}x"),
            });
        }
    }

    // Read-after-write verification: Fmax
    if let (Some(expected), Some(get_op)) = (req.fmax_mhz, caps.get_fmax) {
        let out = send_verified(transport, hw, get_op, [0; 6])?;
        let actual = out[0];
        if actual != expected {
            return Err(Error::VerificationFailed {
                field: "pbo.fmax_mhz".into(),
                expected: format!("{expected} MHz"),
                actual: format!("{actual} MHz"),
            });
        }
    }

    // Read-after-write verification: PPT/TDC/EDC/Tctl via PM table when supported & readable
    if !pm_ops.is_empty() {
        let missing = verify_pm_limits_with_retry(transport, hw, |telem| {
            verify_pm_limits(&[
                ("pbo.ppt_w", req.ppt_w, telem.ppt_limit_w, "W"),
                ("pbo.tdc_a", req.tdc_a, telem.tdc_limit_a, "A"),
                ("pbo.edc_a", req.edc_a, telem.edc_limit_a, "A"),
                ("pbo.tctl_c", req.tctl_c, telem.tctl_limit_c, "C"),
            ])
        })?;
        mark_missing_readback(&mut planned, &pm_ops, missing);
    }

    Ok(planned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::SmuStatus;
    use crate::hw::profiles::capabilities_for;
    use crate::hw::topology::CpuTopology;
    use crate::ops::pm_table;
    use crate::transport::mock::MockTransport;
    use crate::types::Codename;

    fn mock_9700x_ctx() -> (MockTransport, HardwareContext) {
        let transport = MockTransport::granite_ridge_9700x();
        let driver = transport.read_info().unwrap();
        let hw = HardwareContext {
            driver,
            codename: Codename::GraniteRidge,
            cpuid: None,
            topology: CpuTopology::synthetic(1, 8, 2),
            capabilities: capabilities_for(Codename::GraniteRidge).unwrap(),
        };
        (transport, hw)
    }

    #[test]
    fn mobile_ppt_aliases_validate_the_same_firmware_limit() {
        use crate::{
            config::profile::Profile,
            ops::apu::{set_apu, ApuSetRequest},
        };

        let mock = MockTransport::phoenix_apu();
        let mut hw = mock_9700x_ctx().1;
        hw.codename = Codename::StrixPoint;
        hw.capabilities = capabilities_for(hw.codename).unwrap();
        hw.driver = mock.read_info().unwrap();
        for (watts, extreme, accepted) in [
            (4, true, false),
            (5, false, true),
            (120, false, true),
            (130, false, false),
            (204, true, true),
            (500, true, true),
            (501, true, false),
        ] {
            let pbo = PboSetRequest {
                ppt_w: Some(watts),
                ..Default::default()
            };
            let apu = ApuSetRequest {
                fast_w: Some(watts),
                ..Default::default()
            };
            let p = set_pbo(&mock, &hw, &pbo, extreme, true);
            let a = set_apu(&mock, &hw, &apu, extreme, true);
            assert_eq!(p.is_ok(), accepted, "PBO PPT {watts}");
            assert_eq!(a.is_ok(), accepted, "APU Fast PPT {watts}");
            if let (Ok(pbo), Ok(apu)) = (p, a) {
                assert_eq!(
                    (pbo[0].mailbox, pbo[0].opcode, pbo[0].args),
                    (apu[0].mailbox, apu[0].opcode, apu[0].args)
                );
            }
            for field in [
                format!("[pbo]\nppt_w={watts}"),
                format!("[apu]\nfast_w={watts}"),
            ] {
                let profile = Profile::from_toml_str(&format!(
                    "schema=1\n[target]\ncodename='strix-point'\n{field}"
                ))
                .unwrap();
                assert_eq!(
                    profile.validate_for(hw.codename, 8, extreme).is_ok(),
                    accepted,
                    "{field}"
                );
            }
        }
        assert!(mock.history().is_empty());
    }

    #[test]
    fn mobile_ppt_recovery_supports_low_and_oem_baselines() {
        use crate::{
            config::profile::Profile,
            session::{capture_snapshot, ConfirmationRollback},
        };
        let mock = MockTransport::phoenix_apu();
        let mut hw = mock_9700x_ctx().1;
        hw.driver = mock.read_info().unwrap();
        hw.codename = Codename::Phoenix;
        hw.capabilities = capabilities_for(hw.codename).unwrap();
        let temporary = PboSetRequest {
            ppt_w: Some(50),
            ..Default::default()
        };
        for watts in [5, 204] {
            let original = PboSetRequest {
                ppt_w: Some(watts),
                ..Default::default()
            };
            set_pbo(&mock, &hw, &original, true, false).unwrap();
            let baseline = capture_snapshot(&mock, &hw).unwrap();
            assert_eq!(baseline.ppt_w, Some(watts));
            Profile::from_snapshot(&baseline)
                .validate_for(hw.codename, hw.topology.physical_cores, true)
                .unwrap();
            let ops = set_pbo(&mock, &hw, &temporary, false, true).unwrap();
            let rollback = ConfirmationRollback::plan(&hw, &baseline, &ops).unwrap();
            set_pbo(&mock, &hw, &temporary, false, false).unwrap();
            rollback.restore(&mock, &hw).unwrap();
            assert_eq!(capture_snapshot(&mock, &hw).unwrap().ppt_w, Some(watts));
        }
    }

    #[test]
    fn getterless_fmax_uses_offline_soft_limit_and_reports_missing_readback() {
        let (mock, mut hw) = mock_9700x_ctx();
        hw.codename = Codename::ShimadaPeak;
        hw.capabilities = capabilities_for(hw.codename).unwrap();
        let set = |mhz, extreme, dry| {
            set_pbo(
                &mock,
                &hw,
                &PboSetRequest {
                    fmax_mhz: Some(mhz),
                    ..Default::default()
                },
                extreme,
                dry,
            )
        };
        for dry in [true, false] {
            assert!(matches!(
                set(6300, false, dry),
                Err(Error::ExtremeValueBlocked { .. })
            ));
            assert!(matches!(
                set(6501, true, dry),
                Err(Error::OutOfBounds { .. })
            ));
        }
        assert!(mock.history().is_empty());
        let profile = crate::config::profile::Profile::from_toml_str(
            "schema=1\n[target]\ncodename='shimada-peak'\n[pbo]\nfmax_mhz=6300",
        )
        .unwrap();
        assert!(matches!(
            crate::session::apply_profile(&mock, &hw, &profile, false, false),
            Err(Error::ExtremeValueBlocked { .. })
        ));
        assert!(mock.history().is_empty());
        assert!(set(6200, false, false).unwrap()[0].readback_unavailable);
        assert!(set(6500, true, false).unwrap()[0].readback_unavailable);
    }

    #[test]
    fn fmax_soft_delta_uses_only_a_valid_live_baseline() {
        let (mock, hw) = mock_9700x_ctx();
        let set = |mhz, extreme, dry| {
            set_pbo(
                &mock,
                &hw,
                &PboSetRequest {
                    fmax_mhz: Some(mhz),
                    ..Default::default()
                },
                extreme,
                dry,
            )
        };
        set(6200, true, false).unwrap();
        let count = mock.history().len();
        set(6350, false, true).unwrap();
        assert_eq!(mock.history().len(), count);
        assert!(!set(6350, false, false).unwrap()[0].readback_unavailable);
        let setter = hw.capabilities.set_fmax.unwrap();
        mock.send_command(setter.mailbox, setter.opcode, [9999, 0, 0, 0, 0, 0], None)
            .unwrap();
        assert!(matches!(
            set(6300, false, false),
            Err(Error::ExtremeValueBlocked { .. })
        ));
        let getter = hw.capabilities.get_fmax.unwrap();
        mock.set_reject_opcode(getter.opcode, SmuStatus::Failed);
        assert!(matches!(
            set(6300, false, false),
            Err(Error::ExtremeValueBlocked { .. })
        ));
    }

    #[test]
    fn set_pbo_marks_only_the_limit_without_readback() {
        use crate::transport::{DriverSysfsInfo, MailboxResponse};
        use crate::types::Mailbox;

        struct MissingEdc(MockTransport);
        impl SmuTransport for MissingEdc {
            fn read_info(&self) -> Result<DriverSysfsInfo> {
                self.0.read_info()
            }
            fn read_pm_table(&self) -> Result<Vec<u8>> {
                let mut raw = self.0.read_pm_table()?;
                raw[0x0FC..0x100].copy_from_slice(&f32::NAN.to_le_bytes());
                Ok(raw)
            }
            fn send_command(
                &self,
                mailbox: Mailbox,
                opcode: u32,
                args: [u32; 6],
                rsp: Option<u32>,
            ) -> Result<MailboxResponse> {
                self.0.send_command(mailbox, opcode, args, rsp)
            }
            fn read_smn(&self, address: u32) -> Result<u32> {
                self.0.read_smn(address)
            }
        }

        let (transport, hw) = mock_9700x_ctx();
        let transport = MissingEdc(transport);
        let request = PboSetRequest {
            edc_a: Some(170),
            tctl_c: Some(85),
            ..PboSetRequest::default()
        };
        let plan = set_pbo(&transport, &hw, &request, false, false).unwrap();
        let json = serde_json::to_value(plan).unwrap();
        assert_eq!(json[0]["readback_unavailable"], true, "{json}");
        assert!(json[1].get("readback_unavailable").is_none(), "{json}");
        let still_readable = pm_table::read_telemetry(&transport, &hw).unwrap();
        assert_eq!(still_readable.tctl_limit_c, Some(85.0));
    }

    #[test]
    fn set_pbo_reports_unavailable_table_without_blocking_the_write() {
        let (transport, mut hw) = mock_9700x_ctx();
        hw.driver.has_pm_table = false;
        let request = PboSetRequest {
            tctl_c: Some(85),
            ..PboSetRequest::default()
        };
        let plan = set_pbo(&transport, &hw, &request, false, true).unwrap();
        assert!(serde_json::to_value(plan).unwrap()[0]
            .get("readback_unavailable")
            .is_none());
        assert!(transport.history().is_empty());
        let applied = set_pbo(&transport, &hw, &request, false, false).unwrap();
        assert_eq!(
            serde_json::to_value(applied).unwrap()[0]["readback_unavailable"],
            true
        );
    }

    #[test]
    fn get_pbo_status_reads_all_fields_and_tolerates_locked_optional() {
        let (transport, hw) = mock_9700x_ctx();
        let status = get_pbo_status(&transport, &hw).unwrap();
        assert_eq!(status.scalar, Some(1.0));
        assert_eq!(status.fmax_mhz, Some(5550));
        assert_eq!(status.fused.ppt_w, Some(88));
        assert_eq!(status.fused.vdd_tdc_a, Some(75));
        assert_eq!(status.fused.edc_a, Some(150));
        assert_eq!(status.fused.apu_slow_w, Some(65));
        assert_eq!(status.flags.overclockable, Some(true));
        assert_eq!(status.flags.expo_active, Some(true));
        assert_eq!(status.flags.ln2_mode, Some(false));
        assert_eq!(status.core_perf_scores.len(), 8);
        assert_eq!(status.core_perf_scores[0], (0, 1));
        assert_eq!(status.core_perf_scores[1], (3, 2));

        // Lock EXPO query in BIOS -> gracefully returns None without failing
        transport.set_reject_opcode(0x35, SmuStatus::CmdRejectedPrereq);
        let status2 = get_pbo_status(&transport, &hw).unwrap();
        assert_eq!(status2.flags.expo_active, None);
        assert_eq!(status2.fmax_mhz, Some(5550));
    }

    #[test]
    fn set_pbo_validates_bounds_and_verifies_via_pm_table() {
        let (transport, hw) = mock_9700x_ctx();

        // Hard Tctl ceiling 95C cannot be bypassed even with allow_extreme
        let bad_tctl = PboSetRequest {
            tctl_c: Some(96),
            ..Default::default()
        };
        assert!(matches!(
            set_pbo(&transport, &hw, &bad_tctl, true, false),
            Err(Error::OutOfBounds { .. })
        ));
        assert!(transport.history().is_empty());

        // Soft PPT limit (> 230W) requires allow_extreme
        let high_ppt = PboSetRequest {
            ppt_w: Some(250),
            ..Default::default()
        };
        assert!(matches!(
            set_pbo(&transport, &hw, &high_ppt, false, false),
            Err(Error::ExtremeValueBlocked { .. })
        ));
        assert!(transport.history().is_empty());

        // Fmax > current + 200 MHz (5550 + 200 = 5750) blocked without allow_extreme
        let high_fmax = PboSetRequest {
            fmax_mhz: Some(5800),
            ..Default::default()
        };
        assert!(matches!(
            set_pbo(&transport, &hw, &high_fmax, false, false),
            Err(Error::ExtremeValueBlocked { .. })
        ));

        // Valid full PBO update
        let req = PboSetRequest {
            ppt_w: Some(142),
            tdc_a: Some(110),
            edc_a: Some(170),
            tctl_c: Some(85),
            scalar: Some(2),
            fmax_mhz: Some(5700),
        };
        let ops = set_pbo(&transport, &hw, &req, false, false).unwrap();
        assert_eq!(ops.len(), 6);

        let telem = pm_table::read_telemetry(&transport, &hw).unwrap();
        assert_eq!(telem.ppt_limit_w, Some(142.0));
        assert_eq!(telem.tdc_limit_a, Some(110.0));
        assert_eq!(telem.edc_limit_a, Some(170.0));
        assert_eq!(telem.tctl_limit_c, Some(85.0));

        let status = get_pbo_status(&transport, &hw).unwrap();
        assert_eq!(status.scalar, Some(2.0));
        assert_eq!(status.fmax_mhz, Some(5700));
    }

    #[test]
    fn set_pbo_dry_run_performs_zero_writes() {
        let (transport, hw) = mock_9700x_ctx();
        let req = PboSetRequest {
            ppt_w: Some(120),
            tdc_a: Some(90),
            edc_a: Some(150),
            tctl_c: Some(85),
            scalar: Some(3),
            fmax_mhz: Some(5600),
        };
        let ops = set_pbo(&transport, &hw, &req, false, true).unwrap();
        assert_eq!(ops.len(), 6);
        assert!(transport.history().is_empty());
    }

    #[test]
    fn set_pbo_catches_false_ok_bug() {
        let (transport, hw) = mock_9700x_ctx();
        transport.set_simulate_false_ok_bug(true);
        transport.set_reject_opcode(0x56, SmuStatus::CmdRejectedPrereq);
        transport.set_reject_opcode(0x3E, SmuStatus::CmdRejectedPrereq);

        let req = PboSetRequest {
            ppt_w: Some(120),
            ..Default::default()
        };
        let err = set_pbo(&transport, &hw, &req, false, false).unwrap_err();
        assert!(matches!(err, Error::SmuRejected { .. }));
    }

    #[test]
    fn get_pbo_status_decodes_sustained_power_and_thm_limit() {
        let (transport, hw) = mock_9700x_ctx();
        // Verified live on Vermeer 5900XT: MP1 0x23 -> 0x0069005A -> 105 W TDP, 90 C TjMax
        transport.set_sustained_power_thm_raw(0x0069_005A);
        let status = get_pbo_status(&transport, &hw).unwrap();
        assert_eq!(status.fused.tdp_w, Some(105));
        assert_eq!(status.fused.tjmax_c, Some(90));

        // Zero TDP and out-of-range TjMax are filtered to None
        transport.set_sustained_power_thm_raw(0x0000_0010);
        let status2 = get_pbo_status(&transport, &hw).unwrap();
        assert_eq!(status2.fused.tdp_w, None);
        assert_eq!(status2.fused.tjmax_c, None);
    }

    #[test]
    fn set_pbo_reports_all_clamped_vrm_limits() {
        let (transport, hw) = mock_9700x_ctx();
        transport.set_clamp_tdc_a(Some(100));
        transport.set_clamp_edc_a(Some(120));

        let req = PboSetRequest {
            ppt_w: Some(142),
            tdc_a: Some(140),
            edc_a: Some(220),
            ..Default::default()
        };
        let err = set_pbo(&transport, &hw, &req, false, false).unwrap_err();
        match err {
            Error::HardwareClamped { summary, clamped } => {
                assert_eq!(clamped.len(), 2);
                assert_eq!(clamped[0].field, "pbo.tdc_a");
                assert_eq!(clamped[0].requested, "140 A");
                assert_eq!(clamped[0].actual, "100 A");
                assert_eq!(clamped[0].actual_value, 100);
                assert_eq!(clamped[0].unit, "A");

                assert_eq!(clamped[1].field, "pbo.edc_a");
                assert_eq!(clamped[1].requested, "220 A");
                assert_eq!(clamped[1].actual, "120 A");
                assert_eq!(clamped[1].actual_value, 120);
                assert_eq!(clamped[1].unit, "A");

                assert_eq!(
                    summary,
                    "pbo.tdc_a (req 140 A -> cap 100 A), pbo.edc_a (req 220 A -> cap 120 A)"
                );
            }
            other => panic!("expected Error::HardwareClamped, got {other:?}"),
        }
    }

    #[test]
    fn get_pbo_status_decodes_multi_ccd_cppc_ranking() {
        use crate::transport::{DriverSysfsInfo, MailboxResponse};

        struct DualCcdPerfTransport;

        impl SmuTransport for DualCcdPerfTransport {
            fn read_info(&self) -> Result<DriverSysfsInfo> {
                Ok(DriverSysfsInfo {
                    drv_version: "0.1.7".into(),
                    smu_version: "10.100.7.0".into(),
                    codename_id: 26,
                    mp1_if_version: 4,
                    has_rsmu: true,
                    has_pm_table: false,
                    pm_table_version: None,
                    pm_table_size: None,
                })
            }

            fn read_pm_table(&self) -> Result<Vec<u8>> {
                Err(Error::UnsupportedCapability {
                    capability: "pm_table",
                    codename: "Strix Halo".into(),
                })
            }

            fn send_command(
                &self,
                mailbox: Mailbox,
                opcode: u32,
                args: SmuArgs,
                _verify_rsp_smn_addr: Option<u32>,
            ) -> Result<MailboxResponse> {
                let mut out = [0u32; 6];
                let status = match (mailbox, opcode) {
                    (Mailbox::Rsmu, 0x01) => {
                        out[0] = args[0].wrapping_add(1);
                        SmuStatus::Ok
                    }
                    // Observed on Strix Halo (#1): rank 0..7 -> CCD1 cores, rank 8..15 -> CCD0 cores
                    (Mailbox::Rsmu, 0x0B) => {
                        const ORDER: [u32; 16] = [
                            0x0001_0006,
                            0x0001_0003,
                            0x0001_0005,
                            0x0001_0000,
                            0x0001_0004,
                            0x0001_0001,
                            0x0001_0002,
                            0x0001_0007,
                            0x0000_0004,
                            0x0000_0001,
                            0x0000_0002,
                            0x0000_0006,
                            0x0000_0005,
                            0x0000_0007,
                            0x0000_0000,
                            0x0000_0003,
                        ];
                        if let Some(&encoded) = ORDER.get(args[0] as usize) {
                            out[0] = encoded;
                            SmuStatus::Ok
                        } else {
                            SmuStatus::CmdRejectedPrereq
                        }
                    }
                    _ => SmuStatus::CmdRejectedPrereq,
                };
                Ok(MailboxResponse {
                    driver_status: status,
                    hw_status: None,
                    args: out,
                })
            }

            fn read_smn(&self, _addr: u32) -> Result<u32> {
                Ok(SmuStatus::Ok as u32)
            }
        }

        let transport = DualCcdPerfTransport;
        let driver = transport.read_info().unwrap();
        let hw = HardwareContext {
            driver,
            codename: Codename::StrixHalo,
            cpuid: None,
            topology: CpuTopology::synthetic(2, 8, 2),
            capabilities: capabilities_for(Codename::StrixHalo).unwrap(),
        };

        let status = get_pbo_status(&transport, &hw).unwrap();
        assert_eq!(status.core_perf_scores.len(), 16);
        // Rank 1 = CCD 1 local core 6 -> physical core index 14
        assert_eq!(status.core_perf_scores[0], (14, 1));
        // Rank 2 = CCD 1 local core 3 -> physical core index 11
        assert_eq!(status.core_perf_scores[1], (11, 2));
        // Rank 9 = CCD 0 local core 4 -> physical core index 4
        assert_eq!(status.core_perf_scores[8], (4, 9));
        // Rank 16 = CCD 0 local core 3 -> physical core index 3
        assert_eq!(status.core_perf_scores[15], (3, 16));
    }

    #[test]
    fn set_pbo_allows_mobile_apu_tctl_up_to_105c_with_allow_extreme() {
        let transport = MockTransport::phoenix_apu();
        let mut driver = transport.read_info().unwrap();
        driver.codename_id = Codename::Cezanne as u32;
        let hw = HardwareContext {
            driver,
            codename: Codename::Cezanne,
            cpuid: None,
            topology: CpuTopology::synthetic(1, 8, 2),
            capabilities: capabilities_for(Codename::Cezanne).unwrap(),
        };

        // 100°C requires allow_extreme on mobile APUs (soft ceiling 95°C, hard 105°C)
        let req_100 = PboSetRequest {
            tctl_c: Some(100),
            ..Default::default()
        };
        assert!(matches!(
            set_pbo(&transport, &hw, &req_100, false, true),
            Err(Error::ExtremeValueBlocked { .. })
        ));
        let ops = set_pbo(&transport, &hw, &req_100, true, true).unwrap();
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].args[0], 100);

        // > 105°C is still hard-blocked
        let req_106 = PboSetRequest {
            tctl_c: Some(106),
            ..Default::default()
        };
        assert!(matches!(
            set_pbo(&transport, &hw, &req_106, true, true),
            Err(Error::OutOfBounds { .. })
        ));
    }

    #[test]
    fn dragon_range_uses_mp1_for_ppt_stapm_and_slow_and_keeps_chiplet_co() {
        use crate::{
            config::profile::Profile,
            ops::apu::{set_apu, ApuSetRequest},
            ops::co::{get_co, set_co_cores},
            safety::snapshot::SmuStateSnapshot,
            transport::MailboxResponse,
            types::{Mailbox, SmuArgs},
        };
        use std::sync::Mutex;

        struct DragonRangeMock {
            pm: Mutex<Vec<u8>>,
            sent: Mutex<Vec<(Mailbox, u32, u32)>>,
        }

        impl SmuTransport for DragonRangeMock {
            fn read_info(&self) -> Result<crate::transport::DriverSysfsInfo> {
                Ok(crate::transport::DriverSysfsInfo {
                    drv_version: "0.4.1".into(),
                    smu_version: "84.110.0".into(),
                    codename_id: Codename::Raphael as u32,
                    mp1_if_version: 2,
                    has_rsmu: true,
                    has_pm_table: true,
                    pm_table_version: Some(0x0054_0208),
                    pm_table_size: Some(0x8D0),
                })
            }

            fn read_pm_table(&self) -> Result<Vec<u8>> {
                Ok(self.pm.lock().unwrap().clone())
            }

            fn send_command(
                &self,
                mailbox: Mailbox,
                opcode: u32,
                args: SmuArgs,
                _verify: Option<u32>,
            ) -> Result<MailboxResponse> {
                self.sent.lock().unwrap().push((mailbox, opcode, args[0]));
                let mut out = [0u32; 6];
                match (mailbox, opcode) {
                    (Mailbox::Rsmu | Mailbox::Mp1, 0x01) => {
                        out[0] = args[0].wrapping_add(1);
                    }
                    // Simulate Dragon Range firmware behavior (#44): MP1 0x3E/0x4F/0x5F update PM table.
                    (Mailbox::Mp1, 0x4F) => {
                        let w = (args[0] as f32) / 1000.0;
                        self.pm.lock().unwrap()[0x000..0x004].copy_from_slice(&w.to_le_bytes());
                    }
                    (Mailbox::Mp1, 0x3E) => {
                        let w = (args[0] as f32) / 1000.0;
                        self.pm.lock().unwrap()[0x008..0x00C].copy_from_slice(&w.to_le_bytes());
                    }
                    (Mailbox::Mp1, 0x5F) => {
                        let w = (args[0] as f32) / 1000.0;
                        self.pm.lock().unwrap()[0x010..0x014].copy_from_slice(&w.to_le_bytes());
                    }
                    (Mailbox::Rsmu, 0xD5 | 0xD7) => {
                        out[0] = (-15i16 as u16) as u32;
                    }
                    (Mailbox::Rsmu, 0x06) => {}
                    other => panic!("unexpected SMU call on Dragon Range: {other:?}"),
                }
                Ok(MailboxResponse {
                    driver_status: SmuStatus::Ok,
                    hw_status: None,
                    args: out,
                })
            }

            fn read_smn(&self, _: u32) -> Result<u32> {
                unreachable!()
            }
        }

        let mut pm = vec![0u8; 0x8D0];
        pm[0x000..0x004].copy_from_slice(&100.0f32.to_le_bytes()); // STAPM
        pm[0x008..0x00C].copy_from_slice(&135.0f32.to_le_bytes()); // Fast PPT
        pm[0x010..0x014].copy_from_slice(&115.0f32.to_le_bytes()); // Slow PPT
        let transport = DragonRangeMock {
            pm: Mutex::new(pm),
            sent: Mutex::new(Vec::new()),
        };

        let hw = crate::hw::identity::detect_hardware(&transport, false).unwrap();
        assert!(hw.is_dragon_range());
        assert!(!hw.codename.is_apu()); // Chiplet CO preserved!

        // 1. `pbo set --ppt` must send MP1 0x3E (NOT RSMU 0x56) and read back from 0x008.
        let ops = set_pbo(
            &transport,
            &hw,
            &PboSetRequest {
                ppt_w: Some(120),
                ..Default::default()
            },
            false,
            false,
        )
        .unwrap();
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].mailbox, Mailbox::Mp1);
        assert_eq!(ops[0].opcode, 0x3E);
        assert_eq!(
            pm_table::read_telemetry(&transport, &hw)
                .unwrap()
                .ppt_limit_w,
            Some(120.0)
        );

        // 2. `apu set --stapm --fast --slow` uses MP1 0x4F / 0x3E / 0x5F and verifies all three
        // without requiring `--allow-extreme` at stock HX wattages (100W/135W/115W).
        set_apu(
            &transport,
            &hw,
            &ApuSetRequest {
                stapm_w: Some(100),
                fast_w: Some(135),
                slow_w: Some(115),
                ..Default::default()
            },
            false,
            false,
        )
        .unwrap();
        let telem = pm_table::read_telemetry(&transport, &hw).unwrap();
        assert_eq!(telem.stapm_limit_w, Some(100.0));
        assert_eq!(telem.ppt_limit_w, Some(135.0));
        assert_eq!(telem.slow_limit_w, Some(115.0));

        // 3. Profile snapshot + validation captures STAPM/Slow on Dragon Range.
        let mut snap = SmuStateSnapshot::new(Codename::Raphael, hw.topology.physical_cores);
        snap.ppt_w = Some(135);
        snap.stapm_w = Some(100);
        snap.slow_w = Some(115);
        let prof = Profile::from_snapshot(&snap);
        assert_eq!(prof.apu.as_ref().and_then(|a| a.stapm_w), Some(100));
        assert_eq!(prof.apu.as_ref().and_then(|a| a.slow_w), Some(115));
        prof.validate_for_capabilities(&hw.capabilities, hw.topology.physical_cores, false)
            .unwrap();
        prof.validate_for(Codename::Raphael, hw.topology.physical_cores, false)
            .unwrap();

        // 4. Chiplet CO encoding still queries `(ccd << 28) | (local << 20)` on RSMU 0xD5 / 0x06.
        let _ = get_co(&transport, &hw).unwrap();
        set_co_cores(&transport, &hw, &[(0, -15)], false, false).unwrap();
        let sent = transport.sent.lock().unwrap();
        assert!(sent
            .iter()
            .any(|&(mb, op, arg)| mb == Mailbox::Rsmu && op == 0xD5 && arg == 0));
        assert!(!sent
            .iter()
            .any(|&(mb, op, _)| mb == Mailbox::Rsmu && op == 0x56));
    }
}
