//! High-level transactional SMU session helpers shared by CLI, TUI, and GUI:
//! snapshot capture, rollback/restore, and validated declarative profile application.

mod confirmation;
mod rollback;

pub use confirmation::ConfirmationRollback;
pub use rollback::LimitScope;

use crate::config::profile::{ApuProfile, PboProfile, Profile};
use crate::error::Result;
use crate::hw::identity::HardwareContext;
use crate::ops::{apu, co, pbo, pm_table, shaper};
use crate::safety::bounds::{PBO_SCALAR_MAX, PBO_SCALAR_MIN};
use crate::safety::snapshot::SmuStateSnapshot;
use crate::transport::SmuTransport;
use crate::types::{PlannedOp, ShaperTierMargins};

/// Return `desired` only when it differs from `current` by more than `0.5`
/// (avoids redundant SMU writes and BIOS Motherboard-PBO rejections).
fn skip_unchanged_u32(desired: Option<u32>, current: Option<f32>) -> Option<u32> {
    let d = desired?;
    if let Some(c) = current {
        if c.is_finite() && (c - d as f32).abs() <= 0.5 {
            return None;
        }
    }
    Some(d)
}

fn skip_unchanged_scalar(desired: Option<u32>, current: Option<f32>) -> Option<u32> {
    match (desired, current) {
        (Some(d), Some(c)) if pbo::scalar_matches(c, d) => None,
        (d, _) => d,
    }
}

fn skip_unchanged_exact(desired: Option<u32>, current: Option<u32>) -> Option<u32> {
    match (desired, current) {
        (Some(d), Some(c)) if d == c => None,
        (d, _) => d,
    }
}

fn cap_if<T>(supported: bool, val: Option<T>) -> Option<T> {
    if supported {
        val
    } else {
        None
    }
}

fn build_pbo_request(
    desired: &PboProfile,
    live_telem: Option<&pm_table::TelemetrySnapshot>,
    live_pbo: Option<&pbo::PboStatus>,
) -> pbo::PboSetRequest {
    pbo::PboSetRequest {
        ppt_w: skip_unchanged_u32(desired.ppt_w, live_telem.and_then(|t| t.ppt_limit_w)),
        tdc_a: skip_unchanged_u32(desired.tdc_a, live_telem.and_then(|t| t.tdc_limit_a)),
        edc_a: skip_unchanged_u32(desired.edc_a, live_telem.and_then(|t| t.edc_limit_a)),
        tctl_c: skip_unchanged_u32(desired.tctl_c, live_telem.and_then(|t| t.tctl_limit_c)),
        scalar: skip_unchanged_scalar(desired.scalar, live_pbo.and_then(|p| p.scalar)),
        fmax_mhz: skip_unchanged_exact(desired.fmax_mhz, live_pbo.and_then(|p| p.fmax_mhz)),
    }
}

fn build_apu_request(
    desired: &ApuProfile,
    live_telem: Option<&pm_table::TelemetrySnapshot>,
) -> apu::ApuSetRequest {
    apu::ApuSetRequest {
        stapm_w: skip_unchanged_u32(desired.stapm_w, live_telem.and_then(|t| t.stapm_limit_w)),
        stapm_time_s: desired.stapm_time_s,
        fast_w: skip_unchanged_u32(desired.fast_w, live_telem.and_then(|t| t.ppt_limit_w)),
        slow_w: skip_unchanged_u32(desired.slow_w, live_telem.and_then(|t| t.slow_limit_w)),
        slow_time_s: desired.slow_time_s,
        apu_slow_w: skip_unchanged_u32(
            desired.apu_slow_w,
            live_telem.and_then(|t| t.apu_slow_limit_w),
        ),
        tdc_soc_a: skip_unchanged_u32(
            desired.tdc_soc_a,
            live_telem.and_then(|t| t.tdc_soc_limit_a),
        ),
        edc_soc_a: skip_unchanged_u32(
            desired.edc_soc_a,
            live_telem.and_then(|t| t.edc_soc_limit_a),
        ),
        apu_skin_temp_c: skip_unchanged_u32(
            desired.apu_skin_temp_c,
            live_telem.and_then(|t| t.apu_skin_temp_limit_c),
        ),
        dgpu_skin_temp_c: skip_unchanged_u32(
            desired.dgpu_skin_temp_c,
            live_telem.and_then(|t| t.dgpu_skin_temp_limit_c),
        ),
        power_mode: desired.power_mode,
    }
}

/// Capture all currently readable SMU state into a `SmuStateSnapshot`.
/// Optional subsystems (e.g. Curve Shaper on Zen 4, PM table on unverified versions)
/// are recorded as `None` rather than failing the snapshot.
pub fn capture_snapshot(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
) -> Result<SmuStateSnapshot> {
    let mut snap = SmuStateSnapshot::new(hw.codename, hw.topology.physical_cores);
    let mut health = co::MailboxHealthCache::default();

    if hw.capabilities.get_co_per_core.is_some() {
        if let Ok(cores) = co::get_cpu_co(transport, hw, &mut health) {
            snap.co_per_core = Some(
                cores
                    .into_iter()
                    .map(|c| (c.core_index, c.margin))
                    .collect(),
            );
        }
    }
    snap.igpu_co = co::get_igpu_co(transport, hw, &mut health).ok().flatten();

    if hw.capabilities.get_curve_shaper.is_some() {
        if let Ok(cs) = shaper::get_curve_shaper(transport, hw) {
            snap.curve_shaper = Some(cs);
        }
    }

    if let Ok(pbo_st) = pbo::get_pbo_status(transport, hw) {
        snap.pbo_scalar = pbo_st.scalar;
        snap.fmax_mhz = pbo_st.fmax_mhz;
    }

    if let Ok(telem) = pm_table::read_telemetry(transport, hw) {
        let pos_u32 = |opt: Option<f32>| {
            opt.filter(|&v| v.is_finite() && v >= 1.0)
                .map(|v| v.round() as u32)
        };
        snap.ppt_w = pos_u32(telem.ppt_limit_w);
        snap.tdc_a = pos_u32(telem.tdc_limit_a);
        snap.edc_a = pos_u32(telem.edc_limit_a);
        snap.tctl_c = pos_u32(telem.tctl_limit_c);
        snap.stapm_w = pos_u32(telem.stapm_limit_w);
        snap.slow_w = pos_u32(telem.slow_limit_w);
        snap.apu_slow_w = pos_u32(telem.apu_slow_limit_w);
        snap.tdc_soc_a = pos_u32(telem.tdc_soc_limit_a);
        snap.edc_soc_a = pos_u32(telem.edc_soc_limit_a);
        snap.apu_skin_temp_c = pos_u32(telem.apu_skin_temp_limit_c);
        snap.dgpu_skin_temp_c = pos_u32(telem.dgpu_skin_temp_limit_c);
    }

    Ok(snap)
}

/// Restore hardware state from a previously captured `SmuStateSnapshot` (rollback / reset).
pub fn apply_snapshot(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    snap: &SmuStateSnapshot,
    allow_extreme: bool,
    dry_run: bool,
) -> Result<Vec<PlannedOp>> {
    if snap.codename != hw.codename || snap.physical_cores != hw.topology.physical_cores {
        return Err(crate::Error::ProfileTargetMismatch {
            expected: format!("{} ({} cores)", snap.codename, snap.physical_cores),
            actual: format!("{} ({} cores)", hw.codename, hw.topology.physical_cores),
        });
    }
    let mut ops = Vec::new();
    let caps = &hw.capabilities;

    if let Some(ref cores) = snap.co_per_core {
        if !cores.is_empty() && caps.set_co_per_core.is_some() {
            let updates: Vec<(u32, i32)> = cores.iter().map(|&(idx, m)| (idx, m as i32)).collect();
            ops.extend(co::set_co_cores(
                transport,
                hw,
                &updates,
                allow_extreme,
                dry_run,
            )?);
        }
    }

    if let Some(igpu) = snap.igpu_co {
        if caps.set_igpu_co.is_some() {
            ops.push(co::set_igpu_co(
                transport,
                hw,
                igpu as i32,
                allow_extreme,
                dry_run,
            )?);
        }
    }

    if let Some(ref cs) = snap.curve_shaper {
        if caps.set_curve_shaper.is_some() {
            ops.extend(shaper::set_curve_shaper_all(
                transport,
                hw,
                cs,
                allow_extreme,
                dry_run,
            )?);
        }
    }

    // Compare against live hardware so rollback/reset skips unchanged PBO/APU limits
    // (avoids redundant SMU writes and prevents failing on BIOS Motherboard-PBO limits).
    let live_telem = pm_table::read_telemetry(transport, hw).ok();
    let live_pbo = pbo::get_pbo_status(transport, hw).ok();
    let desired_scalar = snap
        .pbo_scalar
        .filter(|s| s.is_finite() && *s >= PBO_SCALAR_MIN as f32)
        .map(|s| {
            s.round()
                .clamp(PBO_SCALAR_MIN as f32, PBO_SCALAR_MAX as f32) as u32
        });

    let (ppt_w, fast_w) =
        Profile::snapshot_ppt_fields(hw.codename, cap_if(caps.set_ppt.is_some(), snap.ppt_w));
    let pbo_desired = PboProfile {
        ppt_w,
        tdc_a: cap_if(caps.set_tdc.is_some(), snap.tdc_a),
        edc_a: cap_if(caps.set_edc.is_some(), snap.edc_a),
        tctl_c: cap_if(caps.set_tctl.is_some(), snap.tctl_c),
        scalar: cap_if(caps.set_pbo_scalar.is_some(), desired_scalar),
        fmax_mhz: cap_if(caps.set_fmax.is_some(), snap.fmax_mhz),
    };
    let pbo_req = build_pbo_request(&pbo_desired, live_telem.as_ref(), live_pbo.as_ref());
    if !pbo_req.is_empty() {
        // Restoring a captured hardware snapshot permits BIOS-configured baseline limits.
        ops.extend(pbo::set_pbo(transport, hw, &pbo_req, true, dry_run)?);
    }

    if caps.supports_apu_dptc() {
        let apu_desired = ApuProfile {
            fast_w,
            stapm_w: cap_if(caps.set_stapm_limit.is_some(), snap.stapm_w),
            slow_w: cap_if(caps.set_slow_limit.is_some(), snap.slow_w),
            apu_slow_w: cap_if(caps.set_apu_slow_limit.is_some(), snap.apu_slow_w),
            tdc_soc_a: cap_if(caps.set_tdc_soc.is_some(), snap.tdc_soc_a),
            edc_soc_a: cap_if(caps.set_edc_soc.is_some(), snap.edc_soc_a),
            apu_skin_temp_c: cap_if(caps.set_apu_skin_temp.is_some(), snap.apu_skin_temp_c),
            dgpu_skin_temp_c: cap_if(caps.set_dgpu_skin_temp.is_some(), snap.dgpu_skin_temp_c),
            ..ApuProfile::default()
        };
        let apu_req = build_apu_request(&apu_desired, live_telem.as_ref());
        if !apu_req.is_empty() {
            ops.extend(apu::set_apu(transport, hw, &apu_req, true, dry_run)?);
        }
    }

    Ok(ops)
}

/// Revert all supported SMU tuning controls to factory stock defaults:
/// - Curve Optimizer (all CPU cores + active iGPU) → `0`
/// - Curve Shaper (when supported and exposed by firmware) → `0`
/// - PBO limits (PPT, VDD TDC, EDC, TjMax) → CPU's fused factory limits, PBO Scalar → `1x`
/// - Mobile APU DPTC limits (STAPM, Fast, Slow, APU Slow, SoC TDC) → fused factory limits
///
/// Any parameter already matching factory stock is skipped to avoid redundant SMU writes.
pub fn reset_to_stock(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    dry_run: bool,
) -> Result<Vec<PlannedOp>> {
    let mut ops = Vec::new();
    let caps = &hw.capabilities;

    let live_co = co::get_co(transport, hw).ok();
    let live_shaper = if caps.get_curve_shaper.is_some() {
        shaper::get_curve_shaper(transport, hw).ok()
    } else {
        None
    };
    let live_pbo = pbo::get_pbo_status(transport, hw).ok();
    let live_telem = pm_table::read_telemetry(transport, hw).ok();

    // 1. Curve Optimizer → 0
    let co_needs_reset = live_co
        .as_ref()
        .is_none_or(|snap| snap.cores.iter().any(|c| c.margin != 0));
    if co_needs_reset {
        if caps.set_co_all_cores.is_some() {
            let mut planned = co::set_co_all(transport, hw, 0, false, dry_run)?;
            if let Some(ref snap) = live_co {
                let summary = snap.cores.first().map(|first| {
                    if snap.cores.iter().all(|c| c.margin == first.margin) {
                        crate::fmt::format_signed(i32::from(first.margin))
                    } else {
                        "mixed".to_string()
                    }
                });
                for op in &mut planned {
                    if op.current.is_none() {
                        op.current.clone_from(&summary);
                    }
                }
            }
            ops.extend(planned);
        } else if caps.set_co_per_core.is_some() {
            let updates: Vec<(u32, i32)> = match &live_co {
                Some(snap) => snap
                    .cores
                    .iter()
                    .filter(|c| c.margin != 0)
                    .map(|c| (c.core_index, 0))
                    .collect(),
                None => hw.topology.cores.iter().map(|c| (c.index, 0)).collect(),
            };
            if !updates.is_empty() {
                let mut planned = co::set_co_cores(transport, hw, &updates, false, dry_run)?;
                if let Some(ref snap) = live_co {
                    for (op, &(idx, _)) in planned.iter_mut().zip(updates.iter()) {
                        if op.current.is_none() {
                            op.current = snap
                                .cores
                                .iter()
                                .find(|c| c.core_index == idx)
                                .map(|c| crate::fmt::format_signed(i32::from(c.margin)));
                        }
                    }
                }
                ops.extend(planned);
            }
        }
    }

    // iGPU CO → 0 (only when live iGPU CO is non-zero, or when live CO could not be read)
    let igpu_needs_reset = match live_co.as_ref() {
        Some(snap) => snap.igpu.is_some_and(|v| v != 0),
        None => true,
    };
    if caps.set_igpu_co.is_some() && igpu_needs_reset {
        match co::set_igpu_co(transport, hw, 0, false, dry_run) {
            Ok(mut op) => {
                if op.current.is_none() {
                    op.current = live_co
                        .as_ref()
                        .and_then(|s| s.igpu)
                        .map(|v| crate::fmt::format_signed(i32::from(v)));
                }
                ops.push(op);
            }
            Err(crate::Error::SmuRejected { .. }) if !dry_run => {
                // iGPU may be disabled in BIOS; match `co reset` tolerance.
            }
            Err(err) => return Err(err),
        }
    }

    // 2. Curve Shaper → 0 (only for tiers that are currently non-zero)
    if caps.set_curve_shaper.is_some() {
        if let Some(cs) = live_shaper {
            let zero_tier = ShaperTierMargins::default();
            for tier in crate::types::FreqTier::ALL {
                let cur = cs.tier(tier);
                if cur != zero_tier {
                    let mut op = shaper::set_curve_shaper_tier(
                        transport, hw, tier, zero_tier, false, dry_run,
                    )?;
                    if op.current.is_none() {
                        op.current =
                            Some(format!("low={},med={},high={}", cur.low, cur.med, cur.high));
                    }
                    ops.push(op);
                }
            }
        }
    }

    // 3. PBO Limits → Fused factory defaults & Scalar → 1x
    let fused = live_pbo.as_ref().map(|p| &p.fused);
    let stock_tctl_c = fused.and_then(|f| f.tjmax_c).or_else(|| {
        (hw.codename == crate::types::Codename::CyanSkillfish)
            .then_some(crate::safety::bounds::CYAN_SKILLFISH_TCTL_MAX_C)
    });
    let pbo_desired = PboProfile {
        ppt_w: cap_if(
            caps.set_ppt.is_some() && !caps.supports_apu_dptc(),
            fused.and_then(|f| f.ppt_w),
        ),
        tdc_a: cap_if(caps.set_tdc.is_some(), fused.and_then(|f| f.vdd_tdc_a)),
        edc_a: cap_if(caps.set_edc.is_some(), fused.and_then(|f| f.edc_a)),
        tctl_c: cap_if(caps.set_tctl.is_some(), stock_tctl_c),
        scalar: cap_if(caps.set_pbo_scalar.is_some(), Some(1)),
        fmax_mhz: None,
    };
    let pbo_req = build_pbo_request(&pbo_desired, live_telem.as_ref(), live_pbo.as_ref());
    if !pbo_req.is_empty() {
        // Factory fused limits (e.g. TjMax=95°C or Threadripper PPT) may exceed soft guards.
        let mut planned = pbo::set_pbo(transport, hw, &pbo_req, true, dry_run)?;
        for op in &mut planned {
            if op.current.is_some() {
                continue;
            }
            op.current = if op.description.starts_with("Set PPT") {
                live_telem
                    .as_ref()
                    .and_then(|t| t.ppt_limit_w)
                    .map(|v| format!("{} W", v.round() as u32))
            } else if op.description.starts_with("Set TDC") {
                live_telem
                    .as_ref()
                    .and_then(|t| t.tdc_limit_a)
                    .map(|v| format!("{} A", v.round() as u32))
            } else if op.description.starts_with("Set EDC") {
                live_telem
                    .as_ref()
                    .and_then(|t| t.edc_limit_a)
                    .map(|v| format!("{} A", v.round() as u32))
            } else if op.description.starts_with("Set Tctl") {
                live_telem
                    .as_ref()
                    .and_then(|t| t.tctl_limit_c)
                    .map(|v| format!("{} C", v.round() as u32))
            } else if op.description.starts_with("Set PBO scalar") {
                live_pbo
                    .as_ref()
                    .and_then(|p| p.scalar)
                    .map(|v| format!("{}x", v.round() as u32))
            } else {
                None
            };
        }
        ops.extend(planned);
    }

    // 4. Mobile APU DPTC → Fused factory defaults
    if caps.supports_apu_dptc() {
        let apu_desired = ApuProfile {
            stapm_w: cap_if(
                caps.set_stapm_limit.is_some(),
                fused.and_then(|f| f.tdp_w.or(f.slow_w)),
            ),
            fast_w: cap_if(
                caps.set_ppt.is_some(),
                fused.and_then(|f| f.fast_w.or(f.ppt_w)),
            ),
            slow_w: cap_if(caps.set_slow_limit.is_some(), fused.and_then(|f| f.slow_w)),
            apu_slow_w: cap_if(
                caps.set_apu_slow_limit.is_some(),
                fused.and_then(|f| f.apu_slow_w),
            ),
            tdc_soc_a: cap_if(caps.set_tdc_soc.is_some(), fused.and_then(|f| f.soc_tdc_a)),
            ..ApuProfile::default()
        };
        let apu_req = build_apu_request(&apu_desired, live_telem.as_ref());
        if !apu_req.is_empty() {
            let mut planned = apu::set_apu(transport, hw, &apu_req, true, dry_run)?;
            for op in &mut planned {
                if op.current.is_some() {
                    continue;
                }
                op.current = if op.description.starts_with("Set APU STAPM limit") {
                    live_telem
                        .as_ref()
                        .and_then(|t| t.stapm_limit_w)
                        .map(|v| format!("{} W", v.round() as u32))
                } else if op.description.starts_with("Set APU Fast PPT") {
                    live_telem
                        .as_ref()
                        .and_then(|t| t.ppt_limit_w)
                        .map(|v| format!("{} W", v.round() as u32))
                } else if op.description.starts_with("Set APU Slow PPT limit") {
                    live_telem
                        .as_ref()
                        .and_then(|t| t.slow_limit_w)
                        .map(|v| format!("{} W", v.round() as u32))
                } else if op.description.starts_with("Set APU-only Slow PPT") {
                    live_telem
                        .as_ref()
                        .and_then(|t| t.apu_slow_limit_w)
                        .map(|v| format!("{} W", v.round() as u32))
                } else if op.description.starts_with("Set APU SoC TDC") {
                    live_telem
                        .as_ref()
                        .and_then(|t| t.tdc_soc_limit_a)
                        .map(|v| format!("{} A", v.round() as u32))
                } else {
                    None
                };
            }
            ops.extend(planned);
        }
    }

    Ok(ops)
}

/// Validate and apply a declarative `Profile` cleanly (supports `--dry-run`).
pub fn apply_profile(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    profile: &Profile,
    allow_extreme: bool,
    dry_run: bool,
) -> Result<Vec<PlannedOp>> {
    profile.validate_for_capabilities(
        &hw.capabilities,
        hw.topology.physical_cores,
        allow_extreme,
    )?;
    // Resolve every partial tier before a write to any section of the profile.
    let mut baseline = None;
    let mut shaper_plan = Vec::new();
    if let Some(tiers) = &profile.curve_shaper {
        for (&tier, update) in tiers {
            let margins = match (update.low, update.med, update.high) {
                (None, None, None) => continue,
                (Some(low), Some(med), Some(high)) => ShaperTierMargins { low, med, high },
                _ => {
                    let state = match baseline {
                        Some(state) => state,
                        None => *baseline.insert(shaper::get_curve_shaper(transport, hw)?),
                    };
                    let before = state.tier(tier);
                    ShaperTierMargins {
                        low: update.low.unwrap_or(before.low),
                        med: update.med.unwrap_or(before.med),
                        high: update.high.unwrap_or(before.high),
                    }
                }
            };
            let planned =
                shaper::set_curve_shaper_tier(transport, hw, tier, margins, allow_extreme, true)?;
            shaper_plan.push((tier, margins, planned));
        }
    }

    let mut ops = Vec::new();

    if let Some(ref co_prof) = profile.curve_optimizer {
        if let Some(all_margin) = co_prof.all {
            ops.extend(co::set_co_all(
                transport,
                hw,
                all_margin,
                allow_extreme,
                dry_run,
            )?);
        }
        if !co_prof.per_core.is_empty() {
            let updates: Vec<(u32, i32)> = co_prof.per_core.iter().map(|(&k, &v)| (k, v)).collect();
            ops.extend(co::set_co_cores(
                transport,
                hw,
                &updates,
                allow_extreme,
                dry_run,
            )?);
        }
        if let Some(igpu) = co_prof.igpu {
            ops.push(co::set_igpu_co(
                transport,
                hw,
                igpu,
                allow_extreme,
                dry_run,
            )?);
        }
    }

    for (tier, margins, planned) in shaper_plan {
        ops.push(if dry_run {
            planned
        } else {
            shaper::set_curve_shaper_tier(transport, hw, tier, margins, allow_extreme, false)?
        });
    }

    if let Some(ref pbo_prof) = profile.pbo {
        // When applying live, skip PBO fields already matching hardware so BIOS-set
        // Motherboard-PBO values don't trigger unnecessary SMU writes or rejections.
        let (live_telem, live_pbo) = if dry_run {
            (None, None)
        } else {
            (
                pm_table::read_telemetry(transport, hw).ok(),
                pbo::get_pbo_status(transport, hw).ok(),
            )
        };

        let req = build_pbo_request(pbo_prof, live_telem.as_ref(), live_pbo.as_ref());
        if !req.is_empty() {
            ops.extend(pbo::set_pbo(transport, hw, &req, allow_extreme, dry_run)?);
        }
    }

    if let Some(ref apu_prof) = profile.apu {
        // Re-read telemetry after `[pbo]` so `apu.fast_w` sees any updated `ppt_limit_w`.
        let live_telem = if dry_run {
            None
        } else {
            pm_table::read_telemetry(transport, hw).ok()
        };
        let req = build_apu_request(apu_prof, live_telem.as_ref());
        if !req.is_empty() {
            ops.extend(apu::set_apu(transport, hw, &req, allow_extreme, dry_run)?);
        }
    }

    Ok(ops)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::identity::detect_hardware;
    use crate::hw::topology::CpuTopology;
    use crate::transport::mock::MockTransport;
    use crate::types::FreqTier;

    fn mock_hw(transport: &MockTransport) -> HardwareContext {
        let mut hw = detect_hardware(transport, false).unwrap();
        hw.topology = CpuTopology::synthetic(1, 8, 2);
        hw
    }

    #[test]
    fn snapshot_restores_low_apu_ppt_through_fast_limit() {
        let transport = MockTransport::phoenix_apu();
        let hw = mock_hw(&transport);
        let mut saved = SmuStateSnapshot::new(hw.codename, hw.topology.physical_cores);
        saved.ppt_w = Some(7);
        assert_ne!(
            pm_table::read_telemetry(&transport, &hw)
                .unwrap()
                .ppt_limit_w,
            Some(7.0)
        );
        let ops = apply_snapshot(&transport, &hw, &saved, false, false).unwrap();
        assert_eq!(ops.len(), 1);
        assert_eq!(
            pm_table::read_telemetry(&transport, &hw)
                .unwrap()
                .ppt_limit_w,
            Some(7.0)
        );
    }

    #[test]
    fn failed_pbo_batch_restores_a_low_apu_fast_limit() {
        let transport = MockTransport::phoenix_apu();
        let hw = mock_hw(&transport);
        let mut saved = SmuStateSnapshot::new(hw.codename, hw.topology.physical_cores);
        saved.ppt_w = Some(7);
        let scope = LimitScope::pbo(&pbo::PboSetRequest {
            ppt_w: Some(50),
            ..Default::default()
        });
        let original = crate::Error::InvalidInput("later write failed".into());
        let crate::Error::LimitApplyFailed { recovery, .. } =
            scope.recover(&transport, &hw, &saved, original)
        else {
            panic!("expected a partial-apply failure");
        };
        assert_eq!(
            pm_table::read_telemetry(&transport, &hw)
                .unwrap()
                .ppt_limit_w,
            Some(7.0),
            "{recovery}"
        );
    }

    #[test]
    fn partial_shaper_plan_preserves_other_bands_and_matches_the_write() {
        let transport = MockTransport::granite_ridge_9700x();
        let hw = mock_hw(&transport);
        let tier = FreqTier::High;
        let original = ShaperTierMargins {
            low: -10,
            med: -12,
            high: -14,
        };
        shaper::set_curve_shaper_tier(&transport, &hw, tier, original, false, false).unwrap();
        let profile = Profile::from_toml_str(
            "schema=1\n[target]\ncodename='granite-ridge'\n[curve_shaper.high]\nlow=-4\n",
        )
        .unwrap();

        let plan = apply_profile(&transport, &hw, &profile, false, true).unwrap();
        assert_eq!(
            shaper::get_curve_shaper(&transport, &hw)
                .unwrap()
                .tier(tier),
            original
        );
        let actual = apply_profile(&transport, &hw, &profile, false, false).unwrap();
        let expected = ShaperTierMargins {
            low: -4,
            ..original
        };
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].args[0], shaper::encode_shaper_tier(tier, expected));
        assert_eq!(actual[0].args, plan[0].args);
        assert_eq!(
            shaper::get_curve_shaper(&transport, &hw)
                .unwrap()
                .tier(tier),
            expected
        );
    }

    #[test]
    fn empty_and_fully_specified_shaper_tiers_do_not_need_a_baseline() {
        let transport = MockTransport::granite_ridge_9700x();
        let mut hw = mock_hw(&transport);
        hw.capabilities.get_curve_shaper = None;
        let profile = Profile::from_toml_str("schema=1\n[target]\ncodename='granite-ridge'\n[curve_shaper.min]\n[curve_shaper.high]\nlow=-1\nmed=-2\nhigh=-3\n").unwrap();
        let planned = apply_profile(&transport, &hw, &profile, false, true).unwrap();
        assert!(transport.history().is_empty());
        let applied = apply_profile(&transport, &hw, &profile, false, false).unwrap();
        assert_eq!(applied, planned);
        assert_eq!(planned.len(), 1);
    }

    #[test]
    fn missing_partial_shaper_baseline_aborts_before_co_writes() {
        let transport = MockTransport::granite_ridge_9700x();
        let hw = mock_hw(&transport);
        let getter = hw.capabilities.get_curve_shaper.unwrap();
        transport.set_reject_opcode(getter.opcode, crate::SmuStatus::Failed);
        let profile = Profile::from_toml_str("schema=1\n[target]\ncodename='granite-ridge'\n[curve_optimizer]\nall=-2\n[curve_shaper.high]\nlow=-4\n").unwrap();

        for dry_run in [true, false] {
            let start = transport.history().len();
            assert!(apply_profile(&transport, &hw, &profile, false, dry_run).is_err());
            let history = transport.history();
            assert!(history[start..]
                .iter()
                .all(|c| c.opcode == 1 || c.opcode == getter.opcode));
        }
    }

    #[test]
    fn snapshot_keeps_igpu_co_on_strix_without_cpu_co_readback() {
        let transport = MockTransport::phoenix_apu();
        let mut hw = mock_hw(&transport);
        hw.codename = crate::types::Codename::StrixPoint;
        hw.capabilities = crate::hw::profiles::capabilities_for(hw.codename).unwrap();
        co::set_igpu_co(&transport, &hw, -5, false, false).unwrap();

        let snapshot = capture_snapshot(&transport, &hw).unwrap();
        assert!(snapshot.co_per_core.is_none());
        assert_eq!(snapshot.igpu_co, Some(-5));
        assert_eq!(
            Profile::from_snapshot(&snapshot)
                .curve_optimizer
                .unwrap()
                .igpu,
            Some(-5)
        );
    }

    #[test]
    fn snapshot_omits_igpu_co_when_rsmu_health_check_fails() {
        let transport = MockTransport::phoenix_apu();
        let mut hw = mock_hw(&transport);
        hw.codename = crate::types::Codename::StrixPoint;
        hw.capabilities = crate::hw::profiles::capabilities_for(hw.codename).unwrap();
        co::set_igpu_co(&transport, &hw, -5, false, false).unwrap();
        let test_message = hw.capabilities.test_message_rsmu.unwrap();
        transport.set_reject_opcode(test_message.opcode, crate::SmuStatus::Failed);

        assert_eq!(capture_snapshot(&transport, &hw).unwrap().igpu_co, None);
    }

    #[test]
    fn snapshot_keeps_cpu_co_when_optional_igpu_readback_fails() {
        use crate::transport::{DriverSysfsInfo, MailboxResponse};
        use crate::types::{Mailbox, SmuArgs};

        struct IgpuReadError {
            inner: MockTransport,
            getter: (Mailbox, u32),
        }

        impl SmuTransport for IgpuReadError {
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
                if (mailbox, opcode) == self.getter {
                    return Err(crate::Error::Io {
                        path: "mock iGPU CO getter".into(),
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

        let inner = MockTransport::phoenix_apu();
        let hw = mock_hw(&inner);
        let getter = hw.capabilities.get_igpu_co.unwrap();
        let transport = IgpuReadError {
            inner,
            getter: (getter.mailbox, getter.opcode),
        };
        let snapshot = capture_snapshot(&transport, &hw).unwrap();
        assert_eq!(
            snapshot.co_per_core.unwrap().len(),
            hw.topology.physical_cores
        );
        assert_eq!(snapshot.igpu_co, None);
    }

    #[test]
    fn profile_apply_and_snapshot_rollback_roundtrip() {
        let transport = MockTransport::granite_ridge_9700x();
        let hw = mock_hw(&transport);

        let baseline = capture_snapshot(&transport, &hw).unwrap();
        assert_eq!(baseline.ppt_w, Some(88));
        assert_eq!(baseline.co_per_core.as_ref().unwrap()[0].1, 0);

        let toml = r#"
schema = 1
[target]
codename = "granite-ridge"
physical_cores = 8

[curve_optimizer]
all = -20
per_core = { 0 = -15, 3 = -25 }

[curve_shaper.high]
low = -10
med = -15
high = -5

[pbo]
ppt_w = 105
tdc_a = 80
edc_a = 160
tctl_c = 85
scalar = 1
"#;
        let profile = Profile::from_toml_str(toml).unwrap();

        // Dry run must leave hardware untouched
        let dry_ops = apply_profile(&transport, &hw, &profile, false, true).unwrap();
        assert!(!dry_ops.is_empty());
        let still_baseline = capture_snapshot(&transport, &hw).unwrap();
        assert_eq!(still_baseline.ppt_w, Some(88));
        assert_eq!(still_baseline.co_per_core.as_ref().unwrap()[0].1, 0);

        // Live apply
        let live_ops = apply_profile(&transport, &hw, &profile, false, false).unwrap();
        assert!(!live_ops.is_empty());
        let after = capture_snapshot(&transport, &hw).unwrap();
        assert_eq!(after.ppt_w, Some(105));
        assert_eq!(after.tctl_c, Some(85));
        assert_eq!(after.co_per_core.as_ref().unwrap()[0].1, -15);
        assert_eq!(after.co_per_core.as_ref().unwrap()[1].1, -20);
        assert_eq!(after.co_per_core.as_ref().unwrap()[3].1, -25);
        assert_eq!(after.curve_shaper.unwrap().high.med, -15);

        // Rollback to baseline
        apply_snapshot(&transport, &hw, &baseline, false, false).unwrap();
        let restored = capture_snapshot(&transport, &hw).unwrap();
        assert_eq!(restored.ppt_w, Some(88));
        assert_eq!(restored.tctl_c, Some(95));
        assert_eq!(restored.co_per_core.as_ref().unwrap()[0].1, 0);
        assert_eq!(restored.curve_shaper.unwrap().high.med, 0);
    }

    #[test]
    fn apu_snapshot_profile_apply_and_rollback_roundtrip() {
        let transport = MockTransport::phoenix_apu();
        let hw = mock_hw(&transport);

        // 1. Capture baseline APU snapshot
        let baseline = capture_snapshot(&transport, &hw).unwrap();
        assert_eq!(baseline.stapm_w, Some(28));
        assert_eq!(baseline.ppt_w, Some(45));
        assert_eq!(baseline.slow_w, Some(35));
        assert_eq!(baseline.apu_slow_w, Some(30));
        assert_eq!(baseline.tdc_soc_a, Some(20));
        assert_eq!(baseline.edc_soc_a, Some(35));
        assert_eq!(baseline.apu_skin_temp_c, Some(70));
        assert_eq!(baseline.dgpu_skin_temp_c, Some(65));
        assert_eq!(baseline.co_per_core.as_ref().unwrap()[0].1, 0);
        assert_eq!(baseline.igpu_co, Some(0));

        // 2. Snapshot -> Profile roundtrip validates cleanly and diffs empty
        let baseline_profile = Profile::from_snapshot(&baseline);
        assert!(baseline_profile
            .validate_for(hw.codename, hw.topology.physical_cores, false)
            .is_ok());
        assert!(baseline_profile.diff_against(&baseline).is_empty());

        // 3. Build a tuned APU profile
        let tuned_toml = r#"
schema = 1
[target]
codename = "phoenix"
physical_cores = 8

[curve_optimizer]
all = -15
per_core = { 0 = -20 }
igpu = -10

[pbo]
ppt_w = 54
tdc_a = 48
edc_a = 85
tctl_c = 80
scalar = 2

[apu]
stapm_w = 35
stapm_time_s = 120
slow_w = 42
slow_time_s = 10
apu_slow_w = 34
tdc_soc_a = 25
edc_soc_a = 45
apu_skin_temp_c = 75
dgpu_skin_temp_c = 70
power_mode = "max-performance"
"#;
        let tuned = Profile::from_toml_str(tuned_toml).unwrap();

        // 4. Dry-run apply leaves mock APU state untouched
        let dry_ops = apply_profile(&transport, &hw, &tuned, false, true).unwrap();
        assert!(!dry_ops.is_empty());
        let still_baseline = capture_snapshot(&transport, &hw).unwrap();
        assert_eq!(still_baseline.stapm_w, Some(28));
        assert_eq!(still_baseline.ppt_w, Some(45));
        assert_eq!(still_baseline.igpu_co, Some(0));

        // 5. Live apply updates CO, PBO, and all APU DPTC limits
        let live_ops = apply_profile(&transport, &hw, &tuned, false, false).unwrap();
        assert!(!live_ops.is_empty());
        let after = capture_snapshot(&transport, &hw).unwrap();
        assert_eq!(after.stapm_w, Some(35));
        assert_eq!(after.ppt_w, Some(54));
        assert_eq!(after.slow_w, Some(42));
        assert_eq!(after.apu_slow_w, Some(34));
        assert_eq!(after.tdc_a, Some(48));
        assert_eq!(after.edc_a, Some(85));
        assert_eq!(after.tdc_soc_a, Some(25));
        assert_eq!(after.edc_soc_a, Some(45));
        assert_eq!(after.tctl_c, Some(80));
        assert_eq!(after.apu_skin_temp_c, Some(75));
        assert_eq!(after.dgpu_skin_temp_c, Some(70));
        assert_eq!(after.pbo_scalar, Some(2.0));
        assert_eq!(after.co_per_core.as_ref().unwrap()[0].1, -20);
        assert_eq!(after.co_per_core.as_ref().unwrap()[1].1, -15);
        assert_eq!(after.igpu_co, Some(-10));

        // 6. Rollback to baseline snapshot restores all APU limits and CO margins
        let rb_ops = apply_snapshot(&transport, &hw, &baseline, false, false).unwrap();
        assert!(!rb_ops.is_empty());
        let restored = capture_snapshot(&transport, &hw).unwrap();
        assert_eq!(restored.stapm_w, Some(28));
        assert_eq!(restored.ppt_w, Some(45));
        assert_eq!(restored.slow_w, Some(35));
        assert_eq!(restored.apu_slow_w, Some(30));
        assert_eq!(restored.tdc_a, Some(40));
        assert_eq!(restored.edc_a, Some(75));
        assert_eq!(restored.tdc_soc_a, Some(20));
        assert_eq!(restored.edc_soc_a, Some(35));
        assert_eq!(restored.tctl_c, Some(85));
        assert_eq!(restored.apu_skin_temp_c, Some(70));
        assert_eq!(restored.dgpu_skin_temp_c, Some(65));
        assert_eq!(restored.pbo_scalar, Some(1.0));
        assert_eq!(restored.co_per_core.as_ref().unwrap()[0].1, 0);
        assert_eq!(restored.co_per_core.as_ref().unwrap()[1].1, 0);
        assert_eq!(restored.igpu_co, Some(0));
        assert!(baseline_profile.diff_against(&restored).is_empty());
    }

    #[test]
    fn reset_to_stock_reverts_co_shaper_pbo_and_is_idempotent() {
        let transport = MockTransport::granite_ridge_9700x();
        let hw = mock_hw(&transport);

        // Already at factory stock -> zero planned ops
        let initial_ops = reset_to_stock(&transport, &hw, true).unwrap();
        assert!(
            initial_ops.is_empty(),
            "expected no stock-reset ops when already at stock, got {initial_ops:?}"
        );

        // Tune CO, Curve Shaper, and PBO limits away from stock
        co::set_co_all(&transport, &hw, -15, false, false).unwrap();
        shaper::set_curve_shaper_tier(
            &transport,
            &hw,
            FreqTier::High,
            ShaperTierMargins {
                low: -5,
                med: -10,
                high: -15,
            },
            false,
            false,
        )
        .unwrap();
        pbo::set_pbo(
            &transport,
            &hw,
            &pbo::PboSetRequest {
                ppt_w: Some(120),
                tctl_c: Some(75),
                scalar: Some(3),
                ..Default::default()
            },
            false,
            false,
        )
        .unwrap();

        // Dry-run plans CO, Shaper High, PPT, Tctl, and Scalar without modifying hardware
        let planned = reset_to_stock(&transport, &hw, true).unwrap();
        assert!(
            planned.len() >= 4,
            "expected stock reset ops, got {planned:?}"
        );
        assert_eq!(co::get_co(&transport, &hw).unwrap().cores[0].margin, -15);
        assert_eq!(
            pm_table::read_telemetry(&transport, &hw)
                .unwrap()
                .ppt_limit_w,
            Some(120.0)
        );

        // Live apply reverts everything to fused factory stock
        let applied = reset_to_stock(&transport, &hw, false).unwrap();
        assert!(!applied.is_empty());
        assert!(co::get_co(&transport, &hw)
            .unwrap()
            .cores
            .iter()
            .all(|c| c.margin == 0));
        assert_eq!(
            shaper::get_curve_shaper(&transport, &hw)
                .unwrap()
                .tier(FreqTier::High),
            ShaperTierMargins::default()
        );
        let telem = pm_table::read_telemetry(&transport, &hw).unwrap();
        assert_eq!(telem.ppt_limit_w, Some(88.0));
        assert_eq!(telem.tctl_limit_c, Some(95.0));
        assert_eq!(
            pbo::get_pbo_status(&transport, &hw).unwrap().scalar,
            Some(1.0)
        );

        // Second dry-run is cleanly empty (idempotent)
        assert!(reset_to_stock(&transport, &hw, true).unwrap().is_empty());
    }

    #[test]
    fn telemetry_suppresses_ccd_temps_on_single_ccd_and_keeps_multi_ccd() {
        let transport = MockTransport::granite_ridge_9700x();
        transport.set_ccd_temps_c(std::collections::BTreeMap::from([(1, 58.5)]));

        let single_ccd_hw = mock_hw(&transport);
        assert_eq!(single_ccd_hw.topology.ccd_count, 1);
        let single_snap = pm_table::read_telemetry(&transport, &single_ccd_hw).unwrap();
        assert!(
            single_snap.ccd_temps_c.is_empty(),
            "single-CCD CPU must suppress redundant Tccd1"
        );

        transport.set_ccd_temps_c(std::collections::BTreeMap::from([(1, 61.0), (2, 54.0)]));
        let mut dual_ccd_hw = detect_hardware(&transport, false).unwrap();
        dual_ccd_hw.topology = CpuTopology::synthetic(2, 8, 2);
        let dual_snap = pm_table::read_telemetry(&transport, &dual_ccd_hw).unwrap();
        assert_eq!(dual_snap.ccd_temps_c.len(), 2);
        assert_eq!(dual_snap.ccd_temps_c.get(&1), Some(&61.0));
        assert_eq!(dual_snap.ccd_temps_c.get(&2), Some(&54.0));
    }
}
