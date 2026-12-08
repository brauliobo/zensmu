//! Mobile APU Dynamic Power and Thermal Configuration (DPTC) SMU controls.

use crate::error::Result;
use crate::hw::identity::HardwareContext;
use crate::ops::{
    execute_ops, mark_missing_readback, push_single_op, queue_dual_limit, require_single_op,
    verify_pm_limits, verify_pm_limits_with_retry,
};
use crate::safety::bounds;
use crate::transport::SmuTransport;
use crate::types::{ApuPowerMode, PlannedOp};
use serde::{Deserialize, Serialize};

// Conservative mobile APU bounds (unified with `crate::safety::bounds`).
pub const APU_POWER_MIN_W: u32 = bounds::APU_POWER_MIN_W;
pub const APU_POWER_MAX_W: u32 = bounds::APU_POWER_MAX_W;
pub const APU_POWER_SOFT_MAX_W: u32 = bounds::APU_POWER_SOFT_MAX_W;
pub const APU_FAST_POWER_SOFT_MAX_W: u32 = bounds::APU_FAST_POWER_SOFT_MAX_W;

pub const APU_TIME_MIN_S: u32 = bounds::APU_TIME_MIN_S;
pub const APU_TIME_MAX_S: u32 = bounds::APU_TIME_MAX_S;

pub const APU_SOC_TDC_MIN_A: u32 = bounds::APU_SOC_TDC_MIN_A;
pub const APU_SOC_TDC_MAX_A: u32 = bounds::APU_SOC_TDC_MAX_A;
pub const APU_SOC_TDC_SOFT_MAX_A: u32 = bounds::APU_SOC_TDC_SOFT_MAX_A;

pub const APU_SOC_EDC_MIN_A: u32 = bounds::APU_SOC_EDC_MIN_A;
pub const APU_SOC_EDC_MAX_A: u32 = bounds::APU_SOC_EDC_MAX_A;
pub const APU_SOC_EDC_SOFT_MAX_A: u32 = bounds::APU_SOC_EDC_SOFT_MAX_A;

pub const APU_SKIN_TEMP_MIN_C: u32 = bounds::SKIN_TEMP_MIN_C;
pub const APU_SKIN_TEMP_MAX_C: u32 = bounds::SKIN_TEMP_MAX_C;
pub const APU_SKIN_TEMP_SOFT_MAX_C: u32 = bounds::SKIN_TEMP_SOFT_MAX_C;

/// Request to update one or more mobile APU DPTC parameters.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApuSetRequest {
    pub stapm_w: Option<u32>,
    pub stapm_time_s: Option<u32>,
    pub fast_w: Option<u32>,
    pub slow_w: Option<u32>,
    pub slow_time_s: Option<u32>,
    pub apu_slow_w: Option<u32>,
    pub tdc_soc_a: Option<u32>,
    pub edc_soc_a: Option<u32>,
    pub apu_skin_temp_c: Option<u32>,
    pub dgpu_skin_temp_c: Option<u32>,
    pub power_mode: Option<ApuPowerMode>,
}

impl ApuSetRequest {
    /// Returns true if no APU limit or power-mode fields are set.
    pub fn is_empty(&self) -> bool {
        self.stapm_w.is_none()
            && self.stapm_time_s.is_none()
            && self.fast_w.is_none()
            && self.slow_w.is_none()
            && self.slow_time_s.is_none()
            && self.apu_slow_w.is_none()
            && self.tdc_soc_a.is_none()
            && self.edc_soc_a.is_none()
            && self.apu_skin_temp_c.is_none()
            && self.dgpu_skin_temp_c.is_none()
            && self.power_mode.is_none()
    }
}

/// Apply mobile APU DPTC power, current, thermal skin, and power-mode settings.
///
/// All requested fields and platform capabilities are validated BEFORE any SMU
/// command is sent. When `dry_run` is true, returns the planned operations
/// without touching hardware.
pub fn set_apu(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    req: &ApuSetRequest,
    allow_extreme: bool,
    dry_run: bool,
) -> Result<Vec<PlannedOp>> {
    let caps = &hw.capabilities;
    let codename = hw.codename.display_name();
    let supports_dptc = caps.supports_apu_dptc();
    let to_milli = |v: u32| v.saturating_mul(1000);
    // AMD APU skin temp uses Q8.8 fixed-point encoding (temp_c << 8).
    let to_q8_8 = |v: u32| v << 8;

    let mut planned = Vec::new();
    let mut exec_ops = Vec::new();
    let mut pm_ops = Vec::new();

    queue_dual_limit(
        &mut planned,
        &mut exec_ops,
        Some((&mut pm_ops, "apu.stapm_w")),
        req.stapm_w,
        caps.set_stapm_limit,
        "set_stapm_limit",
        codename,
        |v| bounds::validate_apu_watts_for(hw.codename, "apu.stapm_w", v, allow_extreme),
        to_milli,
        "Set APU STAPM limit",
        "W",
    )?;
    queue_dual_limit(
        &mut planned,
        &mut exec_ops,
        None,
        req.stapm_time_s,
        caps.set_stapm_time,
        "set_stapm_time",
        codename,
        |v| bounds::validate_apu_time_secs("apu.stapm_time_s", v),
        |v| v,
        "Set APU STAPM time constant",
        "s",
    )?;
    queue_dual_limit(
        &mut planned,
        &mut exec_ops,
        Some((&mut pm_ops, "apu.fast_w")),
        req.fast_w,
        supports_dptc.then_some(caps.set_ppt).flatten(),
        "set_apu_fast_limit",
        codename,
        |v| bounds::validate_apu_fast_watts_for(hw.codename, "apu.fast_w", v, allow_extreme),
        to_milli,
        "Set APU Fast PPT limit",
        "W",
    )?;
    queue_dual_limit(
        &mut planned,
        &mut exec_ops,
        Some((&mut pm_ops, "apu.slow_w")),
        req.slow_w,
        supports_dptc.then_some(caps.set_slow_limit).flatten(),
        "set_slow_limit",
        codename,
        |v| bounds::validate_apu_watts_for(hw.codename, "apu.slow_w", v, allow_extreme),
        to_milli,
        "Set APU Slow PPT limit",
        "W",
    )?;
    queue_dual_limit(
        &mut planned,
        &mut exec_ops,
        None,
        req.slow_time_s,
        caps.set_slow_time,
        "set_slow_time",
        codename,
        |v| bounds::validate_apu_time_secs("apu.slow_time_s", v),
        |v| v,
        "Set APU Slow PPT time constant",
        "s",
    )?;
    queue_dual_limit(
        &mut planned,
        &mut exec_ops,
        Some((&mut pm_ops, "apu.apu_slow_w")),
        req.apu_slow_w,
        caps.set_apu_slow_limit,
        "set_apu_slow_limit",
        codename,
        |v| bounds::validate_apu_watts_for(hw.codename, "apu.apu_slow_w", v, allow_extreme),
        to_milli,
        "Set APU-only Slow PPT limit",
        "W",
    )?;
    queue_dual_limit(
        &mut planned,
        &mut exec_ops,
        Some((&mut pm_ops, "apu.tdc_soc_a")),
        req.tdc_soc_a,
        caps.set_tdc_soc,
        "set_tdc_soc",
        codename,
        |v| bounds::validate_apu_soc_tdc_amps("apu.tdc_soc_a", v, allow_extreme),
        to_milli,
        "Set APU SoC TDC limit",
        "A",
    )?;
    queue_dual_limit(
        &mut planned,
        &mut exec_ops,
        Some((&mut pm_ops, "apu.edc_soc_a")),
        req.edc_soc_a,
        caps.set_edc_soc,
        "set_edc_soc",
        codename,
        |v| bounds::validate_apu_soc_edc_amps("apu.edc_soc_a", v, allow_extreme),
        to_milli,
        "Set APU SoC EDC limit",
        "A",
    )?;
    queue_dual_limit(
        &mut planned,
        &mut exec_ops,
        Some((&mut pm_ops, "apu.apu_skin_temp_c")),
        req.apu_skin_temp_c,
        caps.set_apu_skin_temp,
        "set_apu_skin_temp",
        codename,
        |v| bounds::validate_skin_temp_celsius("apu.apu_skin_temp_c", v, allow_extreme),
        to_q8_8,
        "Set APU skin temperature limit",
        "C",
    )?;
    queue_dual_limit(
        &mut planned,
        &mut exec_ops,
        Some((&mut pm_ops, "apu.dgpu_skin_temp_c")),
        req.dgpu_skin_temp_c,
        caps.set_dgpu_skin_temp,
        "set_dgpu_skin_temp",
        codename,
        |v| bounds::validate_skin_temp_celsius("apu.dgpu_skin_temp_c", v, allow_extreme),
        to_q8_8,
        "Set dGPU skin temperature limit",
        "C",
    )?;

    if let Some(mode) = req.power_mode {
        let (op, cap_name, label) = match mode {
            ApuPowerMode::MaxPerformance => (
                caps.set_max_performance,
                "set_max_performance",
                "max-performance",
            ),
            ApuPowerMode::PowerSaving => {
                (caps.set_power_saving, "set_power_saving", "power-saving")
            }
        };
        let op = require_single_op(op, cap_name, codename)?;
        push_single_op(
            &mut planned,
            &mut exec_ops,
            op,
            [0; 6],
            format!("Set APU power mode to {label}"),
            None,
            label.into(),
        );
    }

    if dry_run || exec_ops.is_empty() {
        return Ok(planned);
    }

    execute_ops(transport, hw, exec_ops)?;

    if !pm_ops.is_empty() {
        let missing = verify_pm_limits_with_retry(transport, hw, |telem| {
            verify_pm_limits(&[
                ("apu.stapm_w", req.stapm_w, telem.stapm_limit_w, "W"),
                ("apu.fast_w", req.fast_w, telem.ppt_limit_w, "W"),
                ("apu.slow_w", req.slow_w, telem.slow_limit_w, "W"),
                (
                    "apu.apu_slow_w",
                    req.apu_slow_w,
                    telem.apu_slow_limit_w,
                    "W",
                ),
                ("apu.tdc_soc_a", req.tdc_soc_a, telem.tdc_soc_limit_a, "A"),
                ("apu.edc_soc_a", req.edc_soc_a, telem.edc_soc_limit_a, "A"),
                (
                    "apu.apu_skin_temp_c",
                    req.apu_skin_temp_c,
                    telem.apu_skin_temp_limit_c,
                    "C",
                ),
                (
                    "apu.dgpu_skin_temp_c",
                    req.dgpu_skin_temp_c,
                    telem.dgpu_skin_temp_limit_c,
                    "C",
                ),
            ])
        })?;
        mark_missing_readback(&mut planned, &pm_ops, missing);
    }

    Ok(planned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;
    use crate::hw::profiles::capabilities_for;
    use crate::hw::topology::CpuTopology;
    use crate::transport::mock::MockTransport;
    use crate::types::Codename;

    fn mock_desktop_ctx() -> (MockTransport, HardwareContext) {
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

    fn mock_phoenix_ctx() -> (MockTransport, HardwareContext) {
        let transport = MockTransport::phoenix_apu();
        let driver = transport.read_info().unwrap();
        let hw = HardwareContext {
            driver,
            codename: Codename::Phoenix,
            cpuid: None,
            topology: CpuTopology::synthetic(1, 8, 2),
            capabilities: capabilities_for(Codename::Phoenix).unwrap(),
        };
        (transport, hw)
    }

    #[test]
    fn set_apu_marks_the_limit_without_marking_an_interleaved_time_setting() {
        let (transport, mut hw) = mock_phoenix_ctx();
        hw.driver.has_pm_table = false;
        let req = ApuSetRequest {
            stapm_time_s: Some(120),
            fast_w: Some(50),
            ..ApuSetRequest::default()
        };
        let applied = set_apu(&transport, &hw, &req, false, false).unwrap();

        assert_eq!(applied.len(), 2);
        assert!(!applied[0].readback_unavailable);
        assert!(applied[1].readback_unavailable);
    }

    #[test]
    fn desktop_rejects_apu_only_controls() {
        let (transport, hw) = mock_desktop_ctx();
        let req = ApuSetRequest {
            stapm_w: Some(45),
            ..Default::default()
        };
        assert!(matches!(
            set_apu(&transport, &hw, &req, false, true),
            Err(Error::UnsupportedCapability {
                capability: "set_stapm_limit",
                ..
            })
        ));
        assert!(transport.history().is_empty());
    }

    #[test]
    fn phoenix_apu_validates_bounds_and_dry_run_encodes_properly() {
        let (transport, hw) = mock_phoenix_ctx();

        // Out of hard bounds
        let bad_power = ApuSetRequest {
            stapm_w: Some(APU_POWER_MAX_W + 1),
            ..Default::default()
        };
        assert!(matches!(
            set_apu(&transport, &hw, &bad_power, true, true),
            Err(Error::OutOfBounds { .. })
        ));

        // High OEM factory STAPM/Fast limits (e.g. 204W on Rembrandt 6900HX, #24) require allow_extreme
        let oem_power = ApuSetRequest {
            stapm_w: Some(204),
            ..Default::default()
        };
        assert!(matches!(
            set_apu(&transport, &hw, &oem_power, false, true),
            Err(Error::ExtremeValueBlocked { .. })
        ));
        assert!(set_apu(&transport, &hw, &oem_power, true, true).is_ok());

        let bad_skin = ApuSetRequest {
            apu_skin_temp_c: Some(106),
            ..Default::default()
        };
        assert!(matches!(
            set_apu(&transport, &hw, &bad_skin, true, true),
            Err(Error::OutOfBounds { .. })
        ));

        let bad_time = ApuSetRequest {
            stapm_time_s: Some(0),
            ..Default::default()
        };
        assert!(matches!(
            set_apu(&transport, &hw, &bad_time, true, true),
            Err(Error::OutOfBounds { .. })
        ));

        // Soft max requires allow_extreme
        let soft_skin = ApuSetRequest {
            apu_skin_temp_c: Some(85),
            ..Default::default()
        };
        assert!(matches!(
            set_apu(&transport, &hw, &soft_skin, false, true),
            Err(Error::ExtremeValueBlocked { .. })
        ));

        // Valid full APU request in dry_run performs zero writes and encodes units
        let req = ApuSetRequest {
            stapm_w: Some(45),
            stapm_time_s: Some(120),
            fast_w: Some(54),
            slow_w: Some(45),
            slow_time_s: Some(10),
            apu_slow_w: Some(35),
            tdc_soc_a: Some(30),
            edc_soc_a: Some(50),
            apu_skin_temp_c: Some(55),
            dgpu_skin_temp_c: Some(60),
            power_mode: Some(ApuPowerMode::MaxPerformance),
        };
        let ops = set_apu(&transport, &hw, &req, false, true).unwrap();
        assert_eq!(ops.len(), 11);
        assert_eq!(ops[0].args[0], 45_000); // STAPM mW
        assert_eq!(ops[1].args[0], 120); // STAPM time s
        assert_eq!(ops[8].args[0], 55 << 8); // APU skin temp Q8.8
        assert_eq!(ops[9].args[0], 60 << 8); // dGPU skin temp Q8.8
        assert!(transport.history().is_empty());
    }

    #[test]
    fn phoenix_apu_detects_pm_table_stapm_clamp() {
        let (transport, hw) = mock_phoenix_ctx();
        transport.set_clamp_stapm_w(Some(30));

        let req = ApuSetRequest {
            stapm_w: Some(45),
            ..Default::default()
        };
        let err = set_apu(&transport, &hw, &req, false, false).unwrap_err();
        match err {
            Error::HardwareClamped { summary, clamped } => {
                assert_eq!(clamped.len(), 1);
                assert_eq!(clamped[0].field, "apu.stapm_w");
                assert_eq!(clamped[0].requested, "45 W");
                assert_eq!(clamped[0].actual, "30 W");
                assert_eq!(clamped[0].actual_value, 30);
                assert_eq!(clamped[0].unit, "W");
                assert!(summary.contains("apu.stapm_w (req 45 W -> cap 30 W)"));
            }
            other => panic!("expected Error::HardwareClamped, got {other:?}"),
        }
    }
}
