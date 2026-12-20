pub mod apu;
pub mod co;
pub mod memory;
pub mod npu;
pub mod pbo;
pub mod pm_table;
pub mod shaper;

use crate::error::{ClampedLimit, Error, Result};
use crate::hw::identity::HardwareContext;
use crate::hw::profiles::{DualOpcode, OpcodeSpec};
use crate::ops::co::MailboxHealthCache;
use crate::transport::SmuTransport;
use crate::types::{PlannedOp, SmuArgs};

/// Internal execution descriptor shared by batched PBO and APU write operations.
pub(crate) enum ExecOp {
    Single(OpcodeSpec, SmuArgs),
    Dual(DualOpcode, SmuArgs),
}

pub(crate) fn require_dual_op(
    op: Option<DualOpcode>,
    capability: &'static str,
    codename: &str,
) -> Result<DualOpcode> {
    op.ok_or_else(|| Error::UnsupportedCapability {
        capability,
        codename: codename.to_string(),
    })
}

pub(crate) fn require_single_op(
    op: Option<OpcodeSpec>,
    capability: &'static str,
    codename: &str,
) -> Result<OpcodeSpec> {
    op.ok_or_else(|| Error::UnsupportedCapability {
        capability,
        codename: codename.to_string(),
    })
}

/// Queue a single-mailbox write operation into both `planned` and `exec_ops`.
pub(crate) fn push_single_op(
    planned: &mut Vec<PlannedOp>,
    exec_ops: &mut Vec<ExecOp>,
    op: OpcodeSpec,
    args: SmuArgs,
    description: String,
    current: Option<String>,
    target: String,
) {
    planned.push(PlannedOp {
        description,
        mailbox: op.mailbox,
        opcode: op.opcode,
        args,
        current,
        target,
        readback_unavailable: false,
        rollback_target: None,
    });
    exec_ops.push(ExecOp::Single(op, args));
}

/// Queue a dual-mailbox write operation into both the dry-run `planned` list and
/// the executable `exec_ops` queue.
pub(crate) fn push_dual_op(
    planned: &mut Vec<PlannedOp>,
    exec_ops: &mut Vec<ExecOp>,
    op: DualOpcode,
    args: SmuArgs,
    description: String,
    target: String,
) {
    planned.push(PlannedOp {
        description,
        mailbox: op.primary.mailbox,
        opcode: op.primary.opcode,
        args,
        current: None,
        target,
        readback_unavailable: false,
        rollback_target: None,
    });
    exec_ops.push(ExecOp::Dual(op, args));
}

/// Validate an optional scalar limit field, check capability support, encode its
/// SMU argument, and queue the dual-mailbox operation (recording its index in
/// `pm_op` when PM-table readback verifies that field).
#[allow(clippy::too_many_arguments)]
pub(crate) fn queue_dual_limit<F>(
    planned: &mut Vec<PlannedOp>,
    exec_ops: &mut Vec<ExecOp>,
    pm_op: Option<(&mut Vec<(usize, &'static str)>, &'static str)>,
    value: Option<u32>,
    op: Option<DualOpcode>,
    capability: &'static str,
    codename: &str,
    validate: F,
    encode: fn(u32) -> u32,
    description: &str,
    unit: &str,
) -> Result<()>
where
    F: FnOnce(u32) -> Result<()>,
{
    let Some(val) = value else {
        return Ok(());
    };
    let op = require_dual_op(op, capability, codename)?;
    validate(val)?;
    let index = planned.len();
    push_dual_op(
        planned,
        exec_ops,
        op,
        [encode(val), 0, 0, 0, 0, 0],
        format!("{description} to {val} {unit}"),
        format!("{val} {unit}"),
    );
    if let Some((pm_ops, field)) = pm_op {
        pm_ops.push((index, field));
        planned[index].rollback_target = Some(crate::types::RollbackTarget::Limit(field));
    }
    Ok(())
}

/// Health-check every distinct target mailbox once, then execute all queued operations
/// in order with full SMN RSP verification and dual-opcode mailbox fallback.
pub(crate) fn execute_ops(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    exec_ops: Vec<ExecOp>,
) -> Result<()> {
    let mut health = MailboxHealthCache::default();
    for op in exec_ops {
        match op {
            ExecOp::Single(spec, args) => {
                health.execute_single(transport, hw, spec, args)?;
            }
            ExecOp::Dual(dual, args) => {
                health.execute_dual(transport, hw, dual, args)?;
            }
        }
    }

    Ok(())
}

type MissingPmFields = Vec<&'static str>;

/// Verify all requested PM-table limits against observed hardware telemetry.
///
/// Checks every requested field rather than short-circuiting on the first
/// clamped limit so callers receive the complete list of board/BIOS caps in
/// [`Error::HardwareClamped`]. Non-finite readings or observed values exceeding
/// the requested target still return [`Error::VerificationFailed`]. Returns fields
/// absent from the sample so callers can distinguish those from verified limits.
pub(crate) fn verify_pm_limits(
    checks: &[(&'static str, Option<u32>, Option<f32>, &str)],
) -> Result<MissingPmFields> {
    let mut clamped = Vec::new();
    let mut missing = Vec::new();

    for &(field, requested, observed, unit) in checks {
        let Some(exp) = requested else {
            continue;
        };
        let Some(act) = observed else {
            missing.push(field);
            continue;
        };
        if !act.is_finite() {
            return Err(Error::VerificationFailed {
                field: field.into(),
                expected: format!("{exp} {unit}"),
                actual: format!("{act:.1} {unit}"),
            });
        }
        let exp_f = exp as f32;
        if (act - exp_f).abs() <= 1.0 {
            continue;
        }
        if act < exp_f - 1.0 {
            clamped.push(ClampedLimit {
                field: field.into(),
                requested: format!("{exp} {unit}"),
                actual: format!("{act:.0} {unit}"),
                actual_value: act.round().max(0.0) as u32,
                unit: unit.into(),
            });
        } else {
            return Err(Error::VerificationFailed {
                field: field.into(),
                expected: format!("{exp} {unit}"),
                actual: format!("{act:.1} {unit}"),
            });
        }
    }

    if !clamped.is_empty() {
        let summary = clamped
            .iter()
            .map(|c| format!("{} (req {} -> cap {})", c.field, c.requested, c.actual))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(Error::HardwareClamped { summary, clamped });
    }

    Ok(missing)
}

pub(crate) fn mark_missing_readback(
    planned: &mut [PlannedOp],
    pm_ops: &[(usize, &'static str)],
    missing: Option<MissingPmFields>,
) {
    for &(index, field) in pm_ops {
        planned[index].readback_unavailable = missing
            .as_ref()
            .is_none_or(|fields| fields.contains(&field));
    }
}

/// Backoff delays (ms) when polling the PM table after a PBO/APU limit write.
///
/// `ryzen_smu`'s `smu_read_pm_table()` skips `smu_transfer_table_to_dram()`
/// unless `> 2 jiffies` have elapsed since the previous read, and AMD SMU
/// firmware can take a control-loop tick (~10–50 ms) to flush newly written
/// limits into the DRAM PM table. Retrying with bounded backoff avoids false
/// `VerificationFailed` / `HardwareClamped` failures on stale snapshots.
const PM_VERIFY_RETRY_DELAYS_MS: &[u64] = &[10, 20, 30, 50, 80];

/// Verify newly written PM-table limits, retrying failed or stale reads.
/// `None` means the table is unavailable or unsupported.
pub(crate) fn verify_pm_limits_with_retry<F>(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    mut check_snapshot: F,
) -> Result<Option<MissingPmFields>>
where
    F: FnMut(&pm_table::TelemetrySnapshot) -> Result<MissingPmFields>,
{
    verify_pm_limits_with_delays(
        transport,
        hw,
        PM_VERIFY_RETRY_DELAYS_MS,
        &mut check_snapshot,
    )
}

fn verify_pm_limits_with_delays<F>(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    retry_delays_ms: &[u64],
    check_snapshot: &mut F,
) -> Result<Option<MissingPmFields>>
where
    F: FnMut(&pm_table::TelemetrySnapshot) -> Result<MissingPmFields>,
{
    if !hw.driver.has_pm_table && hw.codename != crate::types::Codename::CyanSkillfish {
        return Ok(None);
    }
    if hw
        .driver
        .pm_table_version
        .is_some_and(|version| !pm_table::has_layout(hw.codename, version))
    {
        return Ok(None);
    }
    let max_size = crate::hw::identity::max_safe_pm_table_size_for(&hw.driver.drv_version);
    if hw.driver.pm_table_size.is_some_and(|sz| sz > max_size) {
        return Ok(None);
    }

    let mut read_error = None;
    let mut mismatch = None;

    for delay_ms in std::iter::once(0).chain(retry_delays_ms.iter().copied()) {
        if delay_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(delay_ms));
        }
        let telem = match pm_table::read_telemetry(transport, hw) {
            Ok(telem) => telem,
            Err(Error::UnsupportedPmTable { version, .. })
                if !pm_table::has_layout(hw.codename, version) =>
            {
                return Ok(None);
            }
            Err(
                Error::UnsupportedCapability {
                    capability: "pm_table" | "pm_table_version",
                    ..
                }
                | Error::PmTableTooLarge { .. },
            ) => return Ok(None),
            Err(err) => {
                read_error = Some(err);
                continue;
            }
        };
        match check_snapshot(&telem) {
            Ok(missing) => return Ok(Some(missing)),
            Err(err @ (Error::VerificationFailed { .. } | Error::HardwareClamped { .. })) => {
                mismatch = Some(err);
            }
            Err(err) => return Err(err),
        }
    }

    if let Some(err) = mismatch {
        return Err(err);
    }
    Err(Error::VerificationUnavailable {
        source: Box::new(read_error.expect("at least one PM table read was attempted")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::profiles::capabilities_for;
    use crate::hw::topology::CpuTopology;
    use crate::transport::{DriverSysfsInfo, MailboxResponse};
    use crate::types::{Codename, Mailbox};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct StalePmTableTransport {
        reads: AtomicUsize,
        failed_reads: usize,
        short_reads: usize,
        stale_reads: usize,
        stale_ppt_w: f32,
        fresh_ppt_w: f32,
    }

    impl Default for StalePmTableTransport {
        fn default() -> Self {
            Self {
                reads: AtomicUsize::new(0),
                failed_reads: 0,
                short_reads: 0,
                stale_reads: 0,
                stale_ppt_w: 88.0,
                fresh_ppt_w: 150.0,
            }
        }
    }

    impl SmuTransport for StalePmTableTransport {
        fn read_info(&self) -> Result<DriverSysfsInfo> {
            Ok(DriverSysfsInfo {
                drv_version: "0.1.7".into(),
                smu_version: "56.76.0".into(),
                codename_id: 12,
                mp1_if_version: 2,
                has_rsmu: true,
                has_pm_table: true,
                pm_table_version: Some(0x0038_0805),
                pm_table_size: Some(0x8F0),
            })
        }

        fn read_pm_table(&self) -> Result<Vec<u8>> {
            let n = self.reads.fetch_add(1, Ordering::SeqCst);
            if n < self.failed_reads {
                return Err(Error::Io {
                    path: "pm_table".into(),
                    source: std::io::Error::other("PM table transfer failed"),
                });
            }
            let ppt = if n < self.stale_reads {
                self.stale_ppt_w
            } else {
                self.fresh_ppt_w
            };
            let mut raw = vec![0u8; 0x8F0];
            raw[0x000..0x004].copy_from_slice(&ppt.to_le_bytes());
            if n < self.short_reads {
                raw.truncate(4);
            }
            Ok(raw)
        }

        fn send_command(
            &self,
            _mailbox: Mailbox,
            _opcode: u32,
            _args: SmuArgs,
            _verify_rsp_smn_addr: Option<u32>,
        ) -> Result<MailboxResponse> {
            unreachable!("not used by pm verify tests")
        }

        fn read_smn(&self, _addr: u32) -> Result<u32> {
            unreachable!("not used by pm verify tests")
        }
    }

    fn vermeer_hw(transport: &dyn SmuTransport) -> HardwareContext {
        HardwareContext {
            driver: transport.read_info().unwrap(),
            codename: Codename::Vermeer,
            cpuid: None,
            topology: CpuTopology::synthetic(2, 8, 2),
            capabilities: capabilities_for(Codename::Vermeer).unwrap(),
        }
    }

    #[test]
    fn verify_pm_limits_retries_failed_reads_before_checking_the_limit() {
        let transport = StalePmTableTransport {
            failed_reads: 1,
            ..Default::default()
        };
        let hw = vermeer_hw(&transport);
        let mut verified = false;

        verify_pm_limits_with_delays(&transport, &hw, &[0], &mut |telem| {
            assert_eq!(telem.ppt_limit_w, Some(150.0));
            verified = true;
            Ok(Vec::new())
        })
        .unwrap();

        assert!(verified, "a read error must not count as verification");
        assert_eq!(transport.reads.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn verify_pm_limits_reports_when_every_read_fails() {
        let transport = StalePmTableTransport {
            failed_reads: 3,
            ..Default::default()
        };
        let hw = vermeer_hw(&transport);

        let err = verify_pm_limits_with_delays(&transport, &hw, &[0, 0], &mut |_| {
            unreachable!("no sample was read")
        })
        .unwrap_err();

        assert!(
            matches!(err, Error::VerificationUnavailable { ref source } if matches!(**source, Error::Io { .. })),
            "{err}"
        );
        assert_eq!(transport.reads.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn verify_pm_limits_keeps_unknown_pm_layouts_optional() {
        let transport = StalePmTableTransport {
            failed_reads: 3,
            ..Default::default()
        };
        let mut hw = vermeer_hw(&transport);
        hw.driver.pm_table_version = Some(0xFFFF);

        verify_pm_limits_with_delays(&transport, &hw, &[0], &mut |_| {
            unreachable!("unknown layouts cannot be checked")
        })
        .unwrap();

        assert_eq!(transport.reads.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn verify_pm_limits_keeps_oversized_pm_tables_optional() {
        let transport = StalePmTableTransport::default();
        let mut hw = vermeer_hw(&transport);
        hw.driver.drv_version = "0.1.7".into();
        hw.driver.pm_table_size = Some(pm_table::MAX_SAFE_PM_TABLE_SIZE + 64);

        verify_pm_limits_with_delays(&transport, &hw, &[0], &mut |_| {
            unreachable!("oversized tables on legacy drivers cannot be checked")
        })
        .unwrap();

        assert_eq!(transport.reads.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn verify_pm_limits_retries_truncated_reads_of_known_layouts() {
        let transport = StalePmTableTransport {
            short_reads: 1,
            ..Default::default()
        };
        let hw = vermeer_hw(&transport);
        let mut verified = false;

        verify_pm_limits_with_delays(&transport, &hw, &[0], &mut |telem| {
            assert_eq!(telem.ppt_limit_w, Some(150.0));
            verified = true;
            Ok(Vec::new())
        })
        .unwrap();

        assert!(verified, "a truncated table must not count as verification");
        assert_eq!(transport.reads.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn verify_pm_limits_reports_truncated_unversioned_tables() {
        let transport = StalePmTableTransport {
            short_reads: 2,
            ..Default::default()
        };
        let mut hw = vermeer_hw(&transport);
        hw.codename = Codename::RavenRidge2;
        hw.driver.pm_table_version = None;
        hw.driver.pm_table_size = Some(pm_table::RAVEN_PICASSO_FIXED_TABLE_SIZE);

        let err = verify_pm_limits_with_delays(&transport, &hw, &[0], &mut |_| {
            unreachable!("no complete sample was read")
        })
        .unwrap_err();

        assert!(
            matches!(err, Error::VerificationUnavailable { .. }),
            "{err}"
        );
        assert_eq!(transport.reads.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn verify_pm_limits_retries_stale_cached_snapshot_until_settled() {
        // Reproduces boot-time race on Vermeer: first 2 PM reads return stale 1000 W
        // before SMU/ryzen_smu refreshes the DRAM table to the newly written 150 W.
        let transport = StalePmTableTransport {
            stale_reads: 2,
            stale_ppt_w: 1000.0,
            ..Default::default()
        };
        let hw = vermeer_hw(&transport);

        let res = verify_pm_limits_with_delays(&transport, &hw, &[0, 0, 0], &mut |telem| {
            verify_pm_limits(&[("pbo.ppt_w", Some(150), telem.ppt_limit_w, "W")])
        });
        assert!(res.is_ok(), "expected stale read to settle: {res:?}");
        assert_eq!(transport.reads.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn verify_pm_limits_retries_stale_lower_value_before_reporting_clamp() {
        // Raising PPT from 88 W -> 150 W: first read still shows 88 W (looks clamped),
        // second read shows settled 150 W.
        let transport = StalePmTableTransport {
            stale_reads: 1,
            ..Default::default()
        };
        let hw = vermeer_hw(&transport);

        let res = verify_pm_limits_with_delays(&transport, &hw, &[0, 0], &mut |telem| {
            verify_pm_limits(&[("pbo.ppt_w", Some(150), telem.ppt_limit_w, "W")])
        });
        assert!(res.is_ok(), "expected stale lower read to settle: {res:?}");
        assert_eq!(transport.reads.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn verify_pm_limits_returns_error_when_mismatch_persists() {
        let transport = StalePmTableTransport {
            stale_reads: 99,
            stale_ppt_w: 1000.0,
            ..Default::default()
        };
        let hw = vermeer_hw(&transport);

        let err = verify_pm_limits_with_delays(&transport, &hw, &[0, 0], &mut |telem| {
            verify_pm_limits(&[("pbo.ppt_w", Some(150), telem.ppt_limit_w, "W")])
        })
        .unwrap_err();
        assert!(matches!(err, Error::VerificationFailed { .. }), "{err:?}");
        assert_eq!(transport.reads.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn execute_ops_dual_falls_back_when_primary_mailbox_health_check_fails() {
        use crate::error::SmuStatus;
        use std::sync::Mutex;

        struct Mp1UnhealthyRsmuOk {
            calls: Mutex<Vec<(Mailbox, u32, u32)>>,
        }

        impl SmuTransport for Mp1UnhealthyRsmuOk {
            fn read_info(&self) -> Result<DriverSysfsInfo> {
                Ok(DriverSysfsInfo {
                    drv_version: "0.1.7".into(),
                    smu_version: "64.72.0".into(),
                    codename_id: Codename::Cezanne as u32,
                    mp1_if_version: 3,
                    has_rsmu: true,
                    has_pm_table: false,
                    pm_table_version: None,
                    pm_table_size: None,
                })
            }

            fn read_pm_table(&self) -> Result<Vec<u8>> {
                Ok(Vec::new())
            }

            fn send_command(
                &self,
                mailbox: Mailbox,
                opcode: u32,
                args: SmuArgs,
                verify_rsp_smn_addr: Option<u32>,
            ) -> Result<MailboxResponse> {
                self.calls.lock().unwrap().push((mailbox, opcode, args[0]));
                let mut out = args;
                let status = match (mailbox, opcode) {
                    (Mailbox::Mp1, 0x01) => SmuStatus::CmdRejectedBusy,
                    (Mailbox::Rsmu, 0x01) => {
                        out[0] = args[0].wrapping_add(1);
                        SmuStatus::Ok
                    }
                    (Mailbox::Rsmu, 0x32) => SmuStatus::Ok,
                    _ => SmuStatus::UnknownCmd,
                };
                Ok(MailboxResponse {
                    driver_status: status,
                    hw_status: verify_rsp_smn_addr.map(|_| status),
                    args: out,
                })
            }

            fn read_smn(&self, _addr: u32) -> Result<u32> {
                Ok(SmuStatus::Ok as u32)
            }
        }

        let transport = Mp1UnhealthyRsmuOk {
            calls: Mutex::new(Vec::new()),
        };
        let hw = HardwareContext {
            driver: transport.read_info().unwrap(),
            codename: Codename::Cezanne,
            cpuid: None,
            topology: CpuTopology::synthetic(1, 8, 2),
            capabilities: capabilities_for(Codename::Cezanne).unwrap(),
        };
        let set_ppt = hw.capabilities.set_ppt.unwrap();

        execute_ops(
            &transport,
            &hw,
            vec![ExecOp::Dual(set_ppt, [65_000, 0, 0, 0, 0, 0])],
        )
        .unwrap();

        let calls = transport.calls.lock().unwrap().clone();
        assert_eq!(
            calls,
            vec![
                (Mailbox::Mp1, 0x01, crate::ops::co::HEALTH_CHECK_ARG),
                (Mailbox::Rsmu, 0x01, crate::ops::co::HEALTH_CHECK_ARG),
                (Mailbox::Rsmu, 0x32, 65_000),
            ]
        );
    }
}
