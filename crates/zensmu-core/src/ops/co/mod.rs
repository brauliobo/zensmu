//! Curve Optimizer (per-core, all-core, and iGPU) SMU operations.
//!
//! All write operations validate generation-specific bounds, check mailbox health,
//! verify true hardware RSP status via read-only SMN reads, and perform
//! read-after-write verification whenever readback is supported.

use crate::error::{Error, Result, SmuStatus};
use crate::hw::identity::HardwareContext;
use crate::hw::profiles::{DualOpcode, OpcodeSpec};
use crate::safety::bounds;
use crate::transport::SmuTransport;
use crate::types::{Codename, CoreInfo, Mailbox, PlannedOp, SmuArgs};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Sentinel payload sent to SMU `TestMessage` (`0x01`) for mailbox health checks.
pub const HEALTH_CHECK_ARG: u32 = 0x1337;
/// Expected response from SMU `TestMessage` (`0x01`) (`arg0 + 1`).
pub const HEALTH_CHECK_EXPECTED: u32 = 0x1338;

/// Conservative iGPU Curve Optimizer bounds (unified with [`crate::safety::bounds`]).
pub const IGPU_CO_MIN: i32 = bounds::IGPU_CO_MIN;
pub const IGPU_CO_MAX: i32 = bounds::IGPU_CO_MAX;
pub const IGPU_CO_SOFT_MIN: i32 = bounds::IGPU_CO_SOFT_MIN;

/// Curve Optimizer margin for a single physical core.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreCoMargin {
    pub core_index: u32,
    pub ccd: u32,
    pub core_in_ccd: u32,
    pub linux_cpus: Vec<u32>,
    pub margin: i16,
}

/// Snapshot of current Curve Optimizer margins across all physical cores (and optional iGPU).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoSnapshot {
    pub cores: Vec<CoreCoMargin>,
    pub igpu: Option<i16>,
}

/// Returns true for SMU/mailbox errors that should trigger a dual-opcode fallback
/// or graceful readback skip (as opposed to transport/permission/lock failures).
pub(crate) fn is_mailbox_fallback_err(err: &Error) -> bool {
    matches!(
        err,
        Error::SmuRejected { .. }
            | Error::MailboxUnhealthy { .. }
            | Error::UnsupportedCapability { .. }
    )
}

/// Tracks per-mailbox `TestMessage` health check outcomes within a single
/// operation batch so each distinct mailbox is checked at most once while
/// allowing dual-opcode fallback when the primary mailbox is unhealthy or absent.
#[derive(Default)]
pub(crate) struct MailboxHealthCache {
    rsmu_ok: bool,
    mp1_ok: bool,
}

impl MailboxHealthCache {
    pub(crate) fn ensure_healthy(
        &mut self,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
        mb: Mailbox,
    ) -> Result<()> {
        let flag = match mb {
            Mailbox::Rsmu => &mut self.rsmu_ok,
            Mailbox::Mp1 => &mut self.mp1_ok,
        };
        if !*flag {
            check_mailbox_health(transport, hw, mb)?;
            *flag = true;
        }
        Ok(())
    }

    pub(crate) fn execute_single(
        &mut self,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
        spec: OpcodeSpec,
        args: SmuArgs,
    ) -> Result<SmuArgs> {
        self.ensure_healthy(transport, hw, spec.mailbox)?;
        send_verified(transport, hw, spec, args)
    }

    pub(crate) fn execute_dual(
        &mut self,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
        op: DualOpcode,
        args: SmuArgs,
    ) -> Result<SmuArgs> {
        let primary_res = self
            .ensure_healthy(transport, hw, op.primary.mailbox)
            .and_then(|()| send_verified(transport, hw, op.primary, args));
        match primary_res {
            Ok(out) => Ok(out),
            Err(err) if is_mailbox_fallback_err(&err) => match op.fallback {
                Some(fallback) => {
                    self.ensure_healthy(transport, hw, fallback.mailbox)?;
                    send_verified(transport, hw, fallback, args)
                }
                None => Err(err),
            },
            Err(err) => Err(err),
        }
    }
}

/// Verify that an SMU mailbox is alive and responding accurately by sending
/// `TestMessage` (`0x01`) with `arg0 = 0x1337` and asserting `args[0] == 0x1338`.
pub fn check_mailbox_health(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    mb: Mailbox,
) -> Result<()> {
    if mb == Mailbox::Rsmu && !hw.driver.has_rsmu {
        return Err(Error::UnsupportedCapability {
            capability: "rsmu_mailbox",
            codename: hw.codename.display_name().to_string(),
        });
    }
    let (op, cap_name) = match mb {
        Mailbox::Rsmu => (hw.capabilities.test_message_rsmu, "test_message_rsmu"),
        Mailbox::Mp1 => (hw.capabilities.test_message_mp1, "test_message_mp1"),
    };
    let op = op.ok_or_else(|| Error::UnsupportedCapability {
        capability: cap_name,
        codename: hw.codename.display_name().to_string(),
    })?;

    let out = send_verified(transport, hw, op, [HEALTH_CHECK_ARG, 0, 0, 0, 0, 0])?;
    if out[0] != HEALTH_CHECK_EXPECTED {
        return Err(Error::MailboxUnhealthy {
            mailbox: mb.as_str(),
            expected: HEALTH_CHECK_EXPECTED,
            actual: out[0],
        });
    }
    Ok(())
}

/// Execute a single SMU opcode, passing the platform's read-only SMN response
/// register address so `ryzen_smu`'s `smu.c:213` false-OK bug cannot hide rejections.
pub fn send_verified(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    op: OpcodeSpec,
    args: SmuArgs,
) -> Result<SmuArgs> {
    let rsp_addr = hw.capabilities.rsp_addr(op.mailbox);
    let resp = transport.send_command(op.mailbox, op.opcode, args, rsp_addr)?;
    let status = resp.effective_status();
    if !status.is_ok() {
        return Err(Error::SmuRejected {
            mailbox: op.mailbox.as_str(),
            opcode: op.opcode,
            status: status.label().to_string(),
        });
    }
    Ok(resp.args)
}

/// Execute a primary SMU opcode and, if the SMU rejects it or its mailbox is
/// unavailable and a fallback opcode is configured, retry on the fallback mailbox/opcode.
pub fn send_dual_verified(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    op: DualOpcode,
    args: SmuArgs,
) -> Result<SmuArgs> {
    if op.primary.mailbox == Mailbox::Rsmu && !hw.driver.has_rsmu {
        if let Some(fallback) = op.fallback {
            return send_verified(transport, hw, fallback, args);
        }
        return Err(Error::UnsupportedCapability {
            capability: "rsmu_mailbox",
            codename: hw.codename.display_name().to_string(),
        });
    }
    match send_verified(transport, hw, op.primary, args) {
        Ok(out) => Ok(out),
        Err(err) if is_mailbox_fallback_err(&err) => match op.fallback {
            Some(fallback) => send_verified(transport, hw, fallback, args),
            None => Err(err),
        },
        Err(err) => Err(err),
    }
}

/// Encode a signed Curve Optimizer margin as two's complement in the lower 16 bits.
pub fn encode_psm_margin(margin: i32) -> u32 {
    (margin as i16 as u16) as u32
}

/// Decode a signed 16-bit Curve Optimizer margin from the lower 16 bits of an SMU register.
pub fn decode_psm_margin(raw: u32) -> i16 {
    (raw & 0xFFFF) as u16 as i16
}

/// Validate a CPU core Curve Optimizer margin against the CPU's generation-specific
/// hard and soft bounds.
pub fn validate_co_margin(hw: &HardwareContext, margin: i32, allow_extreme: bool) -> Result<i16> {
    let co_bounds = hw
        .capabilities
        .co_bounds
        .ok_or_else(|| Error::UnsupportedCapability {
            capability: "curve_optimizer",
            codename: hw.codename.display_name().to_string(),
        })?;

    bounds::validate_co_margin("co_margin", margin, co_bounds, allow_extreme)?;
    Ok(margin as i16)
}

fn validate_igpu_co_margin(margin: i32, allow_extreme: bool) -> Result<i16> {
    bounds::validate_igpu_co_margin("igpu_co", margin, allow_extreme)?;
    Ok(margin as i16)
}

fn encode_per_core_arg(mask: u32, is_apu: bool, margin: i32) -> u32 {
    let encoded = encode_psm_margin(margin);
    if is_apu {
        ((mask & 0xFFF) << 20) | encoded
    } else {
        (mask & 0xFFF0_0000) | encoded
    }
}

/// Compute the physical silicon SMU mask for a `(ccd, slot)` probe candidate (`slot` in `0..8`).
fn slot_smu_mask(ccd: u32, slot: u32, is_family_17h: bool, is_apu: bool) -> u32 {
    if is_apu {
        slot
    } else if is_family_17h {
        (ccd << 28) | ((slot / 4) << 24) | ((slot % 4) << 20)
    } else {
        (ccd << 28) | (slot << 20)
    }
}

fn query_core_margin(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    get_op: OpcodeSpec,
    mask: u32,
) -> Result<i16> {
    let out = send_verified(transport, hw, get_op, [mask, 0, 0, 0, 0, 0])?;

    // Detect arg-echo anomaly: when SMN RSP verification is unavailable and
    // ryzen_smu returns a false-OK, the input core mask is echoed back unchanged.
    if (mask & 0xFFFF_0000) != 0 && out[0] == mask {
        return Err(Error::SmuRejected {
            mailbox: get_op.mailbox.as_str(),
            opcode: get_op.opcode,
            status: format!("arg-echo anomaly: SMU echoed input mask 0x{mask:08X} unchanged"),
        });
    }

    Ok(decode_psm_margin(out[0]))
}

/// Read all physical core CO margins along with their resolved physical silicon SMU masks.
///
/// Fast path: queries each core using its direct `CoreInfo::smu_mask()` (zero extra overhead
/// on full 8-core CCDs).
/// Harvested-die fallback: if any core returns `Error::SmuRejected` (including arg-echo anomaly),
/// probes read-only `get_co_per_core` across all 8 physical silicon slots (`0..8`) per CCD and
/// maps each CCD's active slots in ascending order to its logical cores.
fn read_co_cores_resolved(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    get_op: OpcodeSpec,
) -> Result<Vec<(CoreCoMargin, u32)>> {
    let is_f17 = hw.capabilities.is_family_17h;
    let is_apu = hw.codename.is_apu();
    let mut direct = Vec::with_capacity(hw.topology.cores.len());
    let mut rejected_err: Option<Error> = None;

    for core in &hw.topology.cores {
        let mask = core.smu_mask(is_f17, is_apu);
        match query_core_margin(transport, hw, get_op, mask) {
            Ok(margin) => direct.push((
                CoreCoMargin {
                    core_index: core.index,
                    ccd: core.ccd,
                    core_in_ccd: core.core_in_ccd,
                    linux_cpus: core.linux_cpus.clone(),
                    margin,
                },
                mask,
            )),
            Err(err @ Error::SmuRejected { .. }) => {
                rejected_err = Some(err);
                break;
            }
            Err(other) => return Err(other),
        }
    }

    let Some(first_err) = rejected_err else {
        return Ok(direct);
    };

    // Group logical cores by CCD in ascending core_index order.
    let mut by_ccd: BTreeMap<u32, Vec<&crate::types::CoreInfo>> = BTreeMap::new();
    for core in &hw.topology.cores {
        by_ccd.entry(core.ccd).or_default().push(core);
    }

    let mut resolved = Vec::with_capacity(hw.topology.cores.len());
    for (ccd, mut ccd_cores) in by_ccd {
        ccd_cores.sort_by_key(|c| c.index);
        let mut active_slots = Vec::new();
        for slot in 0..8u32 {
            let mask = slot_smu_mask(ccd, slot, is_f17, is_apu);
            match query_core_margin(transport, hw, get_op, mask) {
                Ok(margin) => active_slots.push((mask, margin)),
                Err(Error::SmuRejected { .. }) => continue,
                Err(other) => return Err(other),
            }
        }

        if active_slots.len() < ccd_cores.len() {
            return Err(first_err);
        }

        for (core, (mask, margin)) in ccd_cores.into_iter().zip(active_slots) {
            resolved.push((
                CoreCoMargin {
                    core_index: core.index,
                    ccd: core.ccd,
                    core_in_ccd: core.core_in_ccd,
                    linux_cpus: core.linux_cpus.clone(),
                    margin,
                },
                mask,
            ));
        }
    }

    resolved.sort_by_key(|(c, _)| c.core_index);
    Ok(resolved)
}

/// Resolve each logical `core_index` to its active physical silicon SMU mask.
///
/// Automatically detects fused-off silicon slots on harvested 6-core / 12-core dies
/// (e.g. Ryzen 5 5600G, Ryzen 5 5600X) by probing read-only `get_co_per_core` when
/// direct sequential masks are rejected. Falls back to `CoreInfo::smu_mask()` when
/// CO readback is unavailable.
pub fn resolve_active_core_masks(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
) -> Result<BTreeMap<u32, u32>> {
    let is_f17 = hw.capabilities.is_family_17h;
    let is_apu = hw.codename.is_apu();
    let default_masks = || -> BTreeMap<u32, u32> {
        hw.topology
            .cores
            .iter()
            .map(|c| (c.index, c.smu_mask(is_f17, is_apu)))
            .collect()
    };
    if let Some(get_op) = hw.capabilities.get_co_per_core {
        match check_mailbox_health(transport, hw, get_op.mailbox)
            .and_then(|()| read_co_cores_resolved(transport, hw, get_op))
        {
            Ok(resolved) => Ok(resolved
                .into_iter()
                .map(|(c, mask)| (c.core_index, mask))
                .collect()),
            // Some OEM mobile BIOSes lock RSMU CO readback (e.g. 0xC3) while still
            // permitting MP1 CO writes — fall back to sequential topology masks.
            Err(err) if is_mailbox_fallback_err(&err) => Ok(default_masks()),
            Err(err) => Err(err),
        }
    } else {
        Ok(default_masks())
    }
}

/// Read current Curve Optimizer margins for all physical cores (and iGPU if available).
pub fn get_co(transport: &dyn SmuTransport, hw: &HardwareContext) -> Result<CoSnapshot> {
    let mut health = MailboxHealthCache::default();
    let cores = get_cpu_co(transport, hw, &mut health)?;
    let igpu = get_igpu_co(transport, hw, &mut health)?;
    Ok(CoSnapshot { cores, igpu })
}

pub(crate) fn get_cpu_co(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    health: &mut MailboxHealthCache,
) -> Result<Vec<CoreCoMargin>> {
    Ok(read_cpu_co_resolved(transport, hw, health)?
        .into_iter()
        .map(|(core, _mask)| core)
        .collect())
}

fn read_cpu_co_resolved(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    health: &mut MailboxHealthCache,
) -> Result<Vec<(CoreCoMargin, u32)>> {
    let get_op = hw
        .capabilities
        .get_co_per_core
        .ok_or_else(|| Error::UnsupportedCapability {
            capability: "get_co_per_core",
            codename: hw.codename.display_name().to_string(),
        })?;
    health.ensure_healthy(transport, hw, get_op.mailbox)?;
    read_co_cores_resolved(transport, hw, get_op)
}

struct ResolvedCpuCore<'a> {
    core: &'a CoreInfo,
    mask: u32,
    margin: i16,
}

impl ResolvedCpuCore<'_> {
    fn into_margin(self) -> CoreCoMargin {
        CoreCoMargin {
            core_index: self.core.index,
            ccd: self.core.ccd,
            core_in_ccd: self.core.core_in_ccd,
            linux_cpus: self.core.linux_cpus.clone(),
            margin: self.margin,
        }
    }
}

const CO_SLOTS_PER_CCD: usize = 8;

fn read_cpu_co_strict_resolved<'a>(
    transport: &dyn SmuTransport,
    hw: &'a HardwareContext,
    health: &mut MailboxHealthCache,
) -> Result<Vec<ResolvedCpuCore<'a>>> {
    let unsupported = |capability| Error::UnsupportedCapability {
        capability,
        codename: hw.codename.display_name().to_string(),
    };
    let get_op = hw
        .capabilities
        .get_co_per_core
        .ok_or_else(|| unsupported("get_co_per_core"))?;
    // These encodings are established for eight-slot, single-CCX CCDs.
    // The APU opcode carries only a slot, so it cannot distinguish CCDs.
    let is_apu = match hw.codename {
        Codename::Vermeer
        | Codename::Chagall
        | Codename::Raphael
        | Codename::StormPeak
        | Codename::GraniteRidge
        | Codename::ShimadaPeak => false,
        Codename::Cezanne | Codename::Rembrandt | Codename::Phoenix | Codename::HawkPoint => true,
        _ => return Err(unsupported("strict CPU Curve Optimizer addressing")),
    };
    let topology = &hw.topology;
    if !topology.complete
        || topology.cores.is_empty()
        || topology.cores.len() != topology.physical_cores
    {
        return Err(Error::InvalidInput(
            "strict CPU Curve Optimizer requires complete physical core topology".into(),
        ));
    }

    let mut ccd_slots = BTreeMap::<u32, [Option<&CoreInfo>; CO_SLOTS_PER_CCD]>::new();
    for core in &topology.cores {
        let (ccd, slot) = topology.strict_smu_address(core.index).ok_or_else(|| {
            Error::InvalidInput(format!(
                "strict CPU Curve Optimizer has no proven hardware address for core {}",
                core.index
            ))
        })?;
        // The desktop encoding has only four CCD bits; do not truncate an ID
        // into another CCD's mask. APUs must use the only addressable CCD (0).
        if (is_apu && ccd != 0) || ccd >= 16 || slot >= CO_SLOTS_PER_CCD as u32 {
            return Err(Error::InvalidInput(format!(
                "strict CPU Curve Optimizer cannot encode core {} hardware address (CCD {ccd}, slot {slot})",
                core.index
            )));
        }
        let slots = ccd_slots.entry(ccd).or_default();
        if slots[slot as usize].replace(core).is_some() {
            return Err(Error::InvalidInput(format!(
                "strict CPU Curve Optimizer hardware addresses alias at CCD {ccd}, slot {slot}"
            )));
        }
    }
    if ccd_slots.len() != topology.ccd_count as usize {
        return Err(Error::InvalidInput(
            "strict CPU Curve Optimizer hardware addresses do not cover each CCD".into(),
        ));
    }

    health.ensure_healthy(transport, hw, get_op.mailbox)?;
    let rsp_addr = hw.capabilities.rsp_addr(get_op.mailbox);
    let mut resolved = Vec::with_capacity(topology.cores.len());
    let mut unexpected_masks = Vec::new();
    let mut missing = None;
    for (ccd, slots) in ccd_slots {
        for (slot, expected) in slots.into_iter().enumerate() {
            let mask = slot_smu_mask(ccd, slot as u32, false, is_apu);
            let response = transport.send_command(
                get_op.mailbox,
                get_op.opcode,
                [mask, 0, 0, 0, 0, 0],
                rsp_addr,
            )?;
            let status = response.effective_status();
            let rejection = |status| Error::SmuRejected {
                mailbox: get_op.mailbox.as_str(),
                opcode: get_op.opcode,
                status,
            };
            if !status.is_ok() {
                let rejected = || rejection(format!("mask 0x{mask:08X}: {}", status.label()));
                // Only a confirmed slot rejection is absence evidence. Mailbox
                // busy/locked, unknown commands and unreliable reads are errors,
                // even at a slot that Linux does not expect to be present.
                if matches!(status, SmuStatus::Failed | SmuStatus::InvalidArgument)
                    && response.hw_status == Some(status)
                {
                    if expected.is_some() {
                        missing.get_or_insert_with(rejected);
                    }
                    continue;
                }
                return Err(rejected());
            }

            // High bits in a desktop input mask are not a returned margin.
            // For mask zero and APUs even the low bits can be a false-OK echo;
            // accept the ambiguous value only with a hardware-backed status.
            if response.args[0] == mask && (response.hw_status.is_none() || (!is_apu && mask != 0)) {
                return Err(rejection(format!(
                    "arg-echo anomaly: cannot verify the Curve Optimizer margin for mask 0x{mask:08X}"
                )));
            }

            let Some(core) = expected else {
                unexpected_masks.push(mask);
                continue;
            };
            let margin = decode_psm_margin(response.args[0]);
            validate_co_margin(hw, i32::from(margin), true)?;
            resolved.push(ResolvedCpuCore { core, mask, margin });
        }
    }

    // Compare sets, not just cardinality: a missing expected mask cannot
    // be replaced by any additional slot that successfully returned a margin.
    if let Some(error) = missing {
        return Err(error);
    }
    if !unexpected_masks.is_empty() {
        return Err(Error::InvalidInput(format!(
            "strict CPU Curve Optimizer found {} active masks for {} physical cores; unexpected masks: {unexpected_masks:#X?}",
            resolved.len() + unexpected_masks.len(),
            topology.physical_cores
        )));
    }
    resolved.sort_unstable_by_key(|entry| entry.core.index);
    if resolved.windows(2).any(|pair| pair[0].core.index == pair[1].core.index) {
        return Err(Error::InvalidInput(
            "strict CPU Curve Optimizer topology repeats a physical core index".into(),
        ));
    }
    Ok(resolved)
}

/// Read the full CPU Curve Optimizer vector using only proven physical addresses.
///
/// Rejects unverified topology, unexpected active slots, and unreadable required slots.
pub fn get_cpu_co_strict(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
) -> Result<Vec<CoreCoMargin>> {
    Ok(read_cpu_co_strict_resolved(transport, hw, &mut MailboxHealthCache::default())?
        .into_iter()
        .map(ResolvedCpuCore::into_margin)
        .collect())
}

pub(crate) fn get_cpu_co_strict_vector(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
) -> Result<BTreeMap<u32, i32>> {
    Ok(read_cpu_co_strict_resolved(transport, hw, &mut MailboxHealthCache::default())?
        .into_iter()
        .map(|entry| (entry.core.index, i32::from(entry.margin)))
        .collect())
}

pub(crate) fn get_igpu_co(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    health: &mut MailboxHealthCache,
) -> Result<Option<i16>> {
    let Some(igpu_op) = hw.capabilities.get_igpu_co else {
        return Ok(None);
    };

    match health.execute_single(transport, hw, igpu_op, [0; 6]) {
        Ok(out) => Ok(Some(decode_psm_margin(out[0]))),
        Err(err) if is_mailbox_fallback_err(&err) => Ok(None),
        Err(err) => Err(err),
    }
}

/// Build a validated [`PlannedOp`] for setting an all-core Curve Optimizer margin.
pub fn plan_set_co_all(
    hw: &HardwareContext,
    margin: i32,
    allow_extreme: bool,
    current: Option<&CoSnapshot>,
) -> Result<PlannedOp> {
    let validated = validate_co_margin(hw, margin, allow_extreme)?;
    let op = hw
        .capabilities
        .set_co_all_cores
        .ok_or_else(|| Error::UnsupportedCapability {
            capability: "set_co_all_cores",
            codename: hw.codename.display_name().to_string(),
        })?;

    let current_summary = current.and_then(|snap| {
        let first = snap.cores.first()?;
        if snap.cores.iter().all(|c| c.margin == first.margin) {
            Some(first.margin.to_string())
        } else {
            Some(
                snap.cores
                    .iter()
                    .map(|c| format!("c{}:{}", c.core_index, c.margin))
                    .collect::<Vec<_>>()
                    .join(", "),
            )
        }
    });

    Ok(PlannedOp {
        description: format!("Set all-core Curve Optimizer margin to {validated}"),
        mailbox: op.primary.mailbox,
        opcode: op.primary.opcode,
        args: [encode_psm_margin(i32::from(validated)), 0, 0, 0, 0, 0],
        current: current_summary,
        target: validated.to_string(),
        readback_unavailable: false,
        rollback_target: Some(crate::types::RollbackTarget::CoAll),
    })
}

fn map_oc_locked_err(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    feature: &'static str,
    err: Error,
) -> Error {
    let Error::SmuRejected {
        mailbox,
        opcode,
        status,
    } = err
    else {
        return err;
    };

    if hw.driver.has_rsmu {
        if let Some(oc_op) = hw.capabilities.get_is_overclockable {
            if let Ok(out) = send_verified(transport, hw, oc_op, [0; 6]) {
                if out[0] == 0 {
                    return Error::OverclockingLocked {
                        feature,
                        mailbox,
                        opcode,
                        status,
                    };
                }
            }
        }
    }

    Error::SmuRejected {
        mailbox,
        opcode,
        status,
    }
}

/// Set an all-core Curve Optimizer margin, with bounds validation, health check,
/// dry-run support, and read-after-write verification across all cores.
pub fn set_co_all(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    margin: i32,
    allow_extreme: bool,
    dry_run: bool,
) -> Result<Vec<PlannedOp>> {
    let planned = plan_set_co_all(hw, margin, allow_extreme, None)?;
    if dry_run {
        return Ok(vec![planned]);
    }

    let op = hw
        .capabilities
        .set_co_all_cores
        .ok_or_else(|| Error::UnsupportedCapability {
            capability: "set_co_all_cores",
            codename: hw.codename.display_name().to_string(),
        })?;
    let validated = margin as i16;

    let mut health = MailboxHealthCache::default();
    health
        .execute_dual(transport, hw, op, planned.args)
        .map_err(|err| map_oc_locked_err(transport, hw, "Curve Optimizer", err))?;

    if hw.capabilities.get_co_per_core.is_some() {
        match get_co(transport, hw) {
            Ok(after) => {
                for core in &after.cores {
                    if core.margin != validated {
                        return Err(Error::VerificationFailed {
                            field: format!("co.core{}", core.core_index),
                            expected: validated.to_string(),
                            actual: core.margin.to_string(),
                        });
                    }
                }
            }
            // Some OEM mobile BIOSes lock RSMU CO readback (0xC3) while permitting
            // verified MP1 CO writes — do not fail when the write itself succeeded.
            Err(err) if is_mailbox_fallback_err(&err) => {}
            Err(err) => return Err(err),
        }
    }

    Ok(vec![planned])
}

/// Set per-core Curve Optimizer margins for the specified `(core_index, margin)` pairs.
///
/// Validates every core index and margin BEFORE sending any command to hardware.
/// When `!dry_run`, performs a mailbox health check, writes all updates, and
/// read-after-write verifies every updated core when readback is supported.
pub fn set_co_cores(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    updates: &[(u32, i32)],
    allow_extreme: bool,
    dry_run: bool,
) -> Result<Vec<PlannedOp>> {
    let mode = if dry_run {
        CoreCoWriteMode::Preview { allow_extreme }
    } else {
        CoreCoWriteMode::Manual { allow_extreme }
    };
    set_co_cores_inner(transport, hw, updates, mode)
}

/// A complete, read-only CPU CO preflight and the writes for the changed offsets.
///
/// Prepare again for live use under the Auto Tune recovery owner, not during an
/// earlier preview. After executing, independently verify the entire CPU vector.
pub struct PreparedStrictCo<'a> {
    writes: PlannedStrictCo<'a>,
    current: Vec<CoreCoMargin>,
}

impl PreparedStrictCo<'_> {
    pub fn current(&self) -> &[CoreCoMargin] {
        &self.current
    }

    pub fn operations(&self) -> &[PlannedOp] {
        &self.writes.operations
    }

    pub fn into_operations(self) -> Vec<PlannedOp> {
        self.writes.operations
    }

    pub fn execute(self) -> Result<Vec<PlannedOp>> {
        self.writes.execute(false)
    }
}

/// Validate soft-bound updates, read the full vector, and plan the physical writes.
/// This does not mutate CPU settings.
pub fn prepare_co_cores_strict<'a>(
    transport: &'a dyn SmuTransport,
    hw: &'a HardwareContext,
    updates: &[(u32, i32)],
) -> Result<PreparedStrictCo<'a>> {
    let (resolved, writes) = plan_strict_co(transport, hw, updates, StrictCoMode::Apply)?;
    let current = resolved.into_iter().map(ResolvedCpuCore::into_margin).collect();
    Ok(PreparedStrictCo { writes, current })
}

#[derive(Clone, Copy)]
enum StrictCoMode {
    Search,
    Apply,
    Restore,
}

struct PlannedStrictCo<'a> {
    transport: &'a dyn SmuTransport,
    hw: &'a HardwareContext,
    op: DualOpcode,
    health: MailboxHealthCache,
    operations: Vec<PlannedOp>,
}

impl PlannedStrictCo<'_> {
    fn execute(mut self, continue_on_error: bool) -> Result<Vec<PlannedOp>> {
        execute_core_co_writes(
            self.transport,
            self.hw,
            self.op,
            &mut self.health,
            &self.operations,
            continue_on_error,
        )?;
        Ok(self.operations)
    }
}

fn plan_strict_co<'a>(
    transport: &'a dyn SmuTransport,
    hw: &'a HardwareContext,
    updates: &[(u32, i32)],
    mode: StrictCoMode,
) -> Result<(Vec<ResolvedCpuCore<'a>>, PlannedStrictCo<'a>)> {
    let op = core_co_setter(hw)?;
    let mut validated_updates = Vec::with_capacity(updates.len());
    for &(core_index, margin) in updates {
        let core = co_core(hw, core_index)?;
        let validated = validate_co_margin(hw, margin, matches!(mode, StrictCoMode::Restore))?;
        validated_updates.push((core, validated));
    }

    let mut health = MailboxHealthCache::default();
    let resolved = read_cpu_co_strict_resolved(transport, hw, &mut health)?;
    let mut operations = Vec::with_capacity(validated_updates.len());
    for (core, validated) in validated_updates {
        let entry = resolved
            .binary_search_by_key(&core.index, |entry| entry.core.index)
            .map(|index| &resolved[index])
            .map_err(|_| Error::InvalidInput(format!(
                "CPU readback did not resolve a Curve Optimizer mask for core {}", core.index
            )))?;
        if !matches!(mode, StrictCoMode::Search) && entry.margin == validated {
            continue;
        }
        operations.push(core_co_write(
            core, op, entry.mask, hw.codename.is_apu(), validated, Some(entry.margin),
        ));
    }
    Ok((resolved, PlannedStrictCo { transport, hw, op, health, operations }))
}

fn core_co_setter(hw: &HardwareContext) -> Result<DualOpcode> {
    hw.capabilities.set_co_per_core.ok_or_else(|| Error::UnsupportedCapability {
        capability: "set_co_per_core",
        codename: hw.codename.display_name().to_string(),
    })
}

fn co_core(hw: &HardwareContext, core_index: u32) -> Result<&CoreInfo> {
    hw.topology.core(core_index).ok_or_else(|| Error::OutOfBounds {
        field: "core_index".into(),
        value: core_index.to_string(),
        bounds: format!("0..{}", hw.topology.physical_cores),
    })
}

fn core_co_write(
    core: &CoreInfo,
    op: DualOpcode,
    mask: u32,
    is_apu: bool,
    margin: i16,
    current: Option<i16>,
) -> PlannedOp {
    let arg0 = encode_per_core_arg(mask, is_apu, i32::from(margin));
    PlannedOp {
        description: format!(
            "Set core {} (CCD {}, local {}) Curve Optimizer margin to {margin}",
            core.index, core.ccd, core.core_in_ccd
        ),
        mailbox: op.primary.mailbox,
        opcode: op.primary.opcode,
        args: [arg0, 0, 0, 0, 0, 0],
        current: current.map(|value| value.to_string()),
        target: margin.to_string(),
        readback_unavailable: false,
        rollback_target: Some(crate::types::RollbackTarget::CoCore(core.index)),
    }
}

fn execute_core_co_writes(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    op: DualOpcode,
    health: &mut MailboxHealthCache,
    planned: &[PlannedOp],
    continue_on_error: bool,
) -> Result<()> {
    let mut write_errors = Vec::new();
    for p in planned {
        if let Err(error) = health.execute_dual(transport, hw, op, p.args) {
            let error = map_oc_locked_err(transport, hw, "Curve Optimizer", error);
            if !continue_on_error {
                return Err(error);
            }
            write_errors.push(format!("{}: {error}", p.description));
        }
    }

    if !write_errors.is_empty() {
        return Err(Error::InvalidInput(write_errors.join("; ")));
    }
    Ok(())
}

/// Write soft-bound autotune updates only after a complete CPU preflight.
/// The caller independently verifies the entire CPU vector after every write.
pub(crate) fn set_co_cores_strict(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    updates: &[(u32, i32)],
) -> Result<Vec<PlannedOp>> {
    let (_, writes) = plan_strict_co(transport, hw, updates, StrictCoMode::Search)?;
    writes.execute(false)
}

pub(crate) fn restore_co_cores(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    updates: &[(u32, i32)],
) -> Result<()> {
    set_co_cores_inner(transport, hw, updates, CoreCoWriteMode::Restore).map(drop)
}

pub(crate) fn restore_co_cores_strict(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    updates: &[(u32, i32)],
) -> Result<()> {
    let (_, writes) = plan_strict_co(transport, hw, updates, StrictCoMode::Restore)?;
    writes.execute(true).map(drop)
}

#[derive(Clone, Copy)]
enum CoreCoWriteMode {
    Preview { allow_extreme: bool },
    Manual { allow_extreme: bool },
    Restore,
}

fn set_co_cores_inner(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    updates: &[(u32, i32)],
    mode: CoreCoWriteMode,
) -> Result<Vec<PlannedOp>> {
    let op = core_co_setter(hw)?;

    let is_f17 = hw.capabilities.is_family_17h;
    let is_apu = hw.codename.is_apu();
    let allow_extreme = match mode {
        CoreCoWriteMode::Preview { allow_extreme } | CoreCoWriteMode::Manual { allow_extreme } => {
            allow_extreme
        }
        CoreCoWriteMode::Restore => true,
    };
    let verify_manual =
        matches!(mode, CoreCoWriteMode::Manual { .. }) && hw.capabilities.get_co_per_core.is_some();

    // Validate all inputs up front before touching hardware.
    let mut validated_updates = Vec::with_capacity(updates.len());
    let mut expected_final: BTreeMap<u32, i16> = BTreeMap::new();

    for &(core_index, margin) in updates {
        let core = co_core(hw, core_index)?;
        let validated = validate_co_margin(hw, margin, allow_extreme)?;
        validated_updates.push((core, validated));
        if verify_manual {
            expected_final.insert(core_index, validated);
        }
    }

    if validated_updates.is_empty() {
        return Ok(Vec::new());
    }

    let mut health = MailboxHealthCache::default();
    // Dry-run needs no mailbox access; manual writes retain their legacy fallback.
    let resolved_masks = match mode {
        CoreCoWriteMode::Preview { .. } => None,
        CoreCoWriteMode::Manual { .. } | CoreCoWriteMode::Restore => {
            Some(resolve_active_core_masks(transport, hw)?)
        }
    };

    let mut planned = Vec::with_capacity(validated_updates.len());
    for (core, validated) in validated_updates {
        let mask = resolved_masks
            .as_ref()
            .and_then(|m| m.get(&core.index).copied())
            .unwrap_or_else(|| core.smu_mask(is_f17, is_apu));
        planned.push(core_co_write(core, op, mask, is_apu, validated, None));
    }

    if matches!(mode, CoreCoWriteMode::Preview { .. }) {
        return Ok(planned);
    }

    execute_core_co_writes(
        transport,
        hw,
        op,
        &mut health,
        &planned,
        matches!(mode, CoreCoWriteMode::Restore),
    )?;

    if verify_manual {
        match get_co(transport, hw) {
            Ok(after) => {
                for (core_index, expected) in expected_final {
                    let actual = after
                        .cores
                        .iter()
                        .find(|c| c.core_index == core_index)
                        .map(|c| c.margin);
                    if actual != Some(expected) {
                        return Err(Error::VerificationFailed {
                            field: format!("co.core{core_index}"),
                            expected: expected.to_string(),
                            actual: actual
                                .map(|m| m.to_string())
                                .unwrap_or_else(|| "missing".into()),
                        });
                    }
                }
            }
            Err(err) if is_mailbox_fallback_err(&err) => {}
            Err(err) => return Err(err),
        }
    }

    Ok(planned)
}

/// Set the iGPU Curve Optimizer margin (bounded `-30..=30`, soft `-25`), with
/// read-after-write verification when `get_igpu_co` is supported and readable.
pub fn set_igpu_co(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    margin: i32,
    allow_extreme: bool,
    dry_run: bool,
) -> Result<PlannedOp> {
    let op = hw
        .capabilities
        .set_igpu_co
        .ok_or_else(|| Error::UnsupportedCapability {
            capability: "set_igpu_co",
            codename: hw.codename.display_name().to_string(),
        })?;
    let validated = validate_igpu_co_margin(margin, allow_extreme)?;

    let planned = PlannedOp {
        description: format!("Set iGPU Curve Optimizer margin to {validated}"),
        mailbox: op.primary.mailbox,
        opcode: op.primary.opcode,
        args: [encode_psm_margin(i32::from(validated)), 0, 0, 0, 0, 0],
        current: None,
        target: validated.to_string(),
        readback_unavailable: false,
        rollback_target: Some(crate::types::RollbackTarget::CoIgpu),
    };

    if dry_run {
        return Ok(planned);
    }

    let mut health = MailboxHealthCache::default();
    health
        .execute_dual(transport, hw, op, planned.args)
        .map_err(|err| map_oc_locked_err(transport, hw, "iGPU Curve Optimizer", err))?;

    if let Some(get_op) = hw.capabilities.get_igpu_co {
        match health.execute_single(transport, hw, get_op, [0; 6]) {
            Ok(out) => {
                let actual = decode_psm_margin(out[0]);
                if actual != validated {
                    return Err(Error::VerificationFailed {
                        field: "co.igpu".into(),
                        expected: validated.to_string(),
                        actual: actual.to_string(),
                    });
                }
            }
            Err(err) if is_mailbox_fallback_err(&err) => {}
            Err(err) => return Err(err),
        }
    }

    Ok(planned)
}

#[cfg(test)]
mod tests;
