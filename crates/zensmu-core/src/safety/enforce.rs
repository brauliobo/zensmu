//! Continuous SMU limit enforcement loop (`zensmu persist enforce` / `zensmu-enforce.service`).
//!
//! Monitors `pm_table` power, current, and thermal limits against an active TOML profile
//! (`/etc/zensmu/active.toml`) and selectively re-applies only drifted PBO / APU DPTC fields
//! when laptop firmware / EC (`ALIB 0x0C`) or `amd_pmf` overwrites them under thermal/fan steps.

use crate::config::profile::Profile;
use crate::error::{Error, Result};
use crate::hw::identity::HardwareContext;
use crate::ops::apu::{self, ApuSetRequest};
use crate::ops::pbo::{self, PboSetRequest};
use crate::ops::pm_table::{self, TelemetrySnapshot};
use crate::safety::guard::BootLoopGuard;
use crate::session;
use crate::transport::SmuTransport;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Default interval between PM-table limit checks.
pub const DEFAULT_ENFORCE_INTERVAL_MS: u64 = 1000;
/// Minimum allowed enforcement interval.
pub const MIN_ENFORCE_INTERVAL_MS: u64 = 250;
/// Backoff duration after a field appears hardware/BIOS-clamped so SMU is never spammed.
const CLAMP_BACKOFF_SECS: u64 = 60;

#[derive(Debug, Clone, Default)]
pub struct EnforceStats {
    pub iterations: u64,
    pub initial_applied_ops: usize,
    pub drift_restores: u64,
    pub fields_restored: u64,
}

#[derive(Debug, Default)]
pub struct EnforceLoopState {
    /// Fields temporarily backed off until `Instant` due to hardware clamping.
    clamped_until: BTreeMap<&'static str, (u32, Instant)>,
}

impl EnforceLoopState {
    fn is_backed_off(&mut self, key: &'static str, live_val: Option<f32>, now: Instant) -> bool {
        let Some(&(clamped_at, until)) = self.clamped_until.get(key) else {
            return false;
        };
        if now >= until {
            self.clamped_until.remove(key);
            return false;
        }
        // If firmware/EC moved the limit away from the observed hardware clamp, resume monitoring.
        if let Some(lv) = live_val.filter(|v| v.is_finite()) {
            if (lv - clamped_at as f32).abs() > 0.5 {
                self.clamped_until.remove(key);
                return false;
            }
        }
        true
    }

    fn mark_clamped(&mut self, key: &'static str, actual_val: u32, now: Instant) {
        self.clamped_until.insert(
            key,
            (actual_val, now + Duration::from_secs(CLAMP_BACKOFF_SECS)),
        );
    }
}

fn differs(desired: u32, live: Option<f32>) -> bool {
    match live {
        Some(v) if v.is_finite() => (v - desired as f32).abs() > 0.5,
        // If PM table doesn't expose this limit slot, don't blind-write every tick.
        _ => false,
    }
}

/// Build selective PBO and APU limit requests for any configured profile targets that have
/// drifted away from `telem`, respecting per-field hardware-clamp backoffs.
pub fn diff_profile_limits(
    profile: &Profile,
    hw: &HardwareContext,
    telem: &TelemetrySnapshot,
    state: &mut EnforceLoopState,
    now: Instant,
) -> (PboSetRequest, ApuSetRequest, Vec<String>) {
    let caps = &hw.capabilities;
    let mut pbo_req = PboSetRequest::default();
    let mut apu_req = ApuSetRequest::default();
    let mut reasons = Vec::new();

    if let Some(ref pbo) = profile.pbo {
        if let Some(w) = pbo
            .ppt_w
            .filter(|_| caps.set_ppt.is_some() && !caps.supports_apu_dptc())
        {
            if !state.is_backed_off("pbo.ppt_w", telem.ppt_limit_w, now)
                && differs(w, telem.ppt_limit_w)
            {
                pbo_req.ppt_w = Some(w);
                reasons.push(format!(
                    "ppt_w={w}W (was {:.0}W)",
                    telem.ppt_limit_w.unwrap_or(0.0)
                ));
            }
        }
        if let Some(a) = pbo.tdc_a.filter(|_| caps.set_tdc.is_some()) {
            if !state.is_backed_off("pbo.tdc_a", telem.tdc_limit_a, now)
                && differs(a, telem.tdc_limit_a)
            {
                pbo_req.tdc_a = Some(a);
                reasons.push(format!(
                    "tdc_a={a}A (was {:.0}A)",
                    telem.tdc_limit_a.unwrap_or(0.0)
                ));
            }
        }
        if let Some(a) = pbo.edc_a.filter(|_| caps.set_edc.is_some()) {
            if !state.is_backed_off("pbo.edc_a", telem.edc_limit_a, now)
                && differs(a, telem.edc_limit_a)
            {
                pbo_req.edc_a = Some(a);
                reasons.push(format!(
                    "edc_a={a}A (was {:.0}A)",
                    telem.edc_limit_a.unwrap_or(0.0)
                ));
            }
        }
        if let Some(c) = pbo.tctl_c.filter(|_| caps.set_tctl.is_some()) {
            if !state.is_backed_off("pbo.tctl_c", telem.tctl_limit_c, now)
                && differs(c, telem.tctl_limit_c)
            {
                pbo_req.tctl_c = Some(c);
                reasons.push(format!(
                    "tctl_c={c}°C (was {:.0}°C)",
                    telem.tctl_limit_c.unwrap_or(0.0)
                ));
            }
        }
    }

    if let Some(ref apu) = profile.apu {
        if let Some(w) = apu.stapm_w.filter(|_| caps.set_stapm_limit.is_some()) {
            if !state.is_backed_off("apu.stapm_w", telem.stapm_limit_w, now)
                && differs(w, telem.stapm_limit_w)
            {
                apu_req.stapm_w = Some(w);
                reasons.push(format!(
                    "stapm_w={w}W (was {:.0}W)",
                    telem.stapm_limit_w.unwrap_or(0.0)
                ));
            }
        }
        // Fast PPT shares ppt_limit_w in PM table; allow fallback to pbo.ppt_w if apu.fast_w unset.
        let desired_fast = apu
            .fast_w
            .or_else(|| profile.pbo.as_ref().and_then(|p| p.ppt_w));
        if let Some(w) = desired_fast.filter(|_| caps.supports_apu_dptc() && caps.set_ppt.is_some())
        {
            if !state.is_backed_off("apu.fast_w", telem.ppt_limit_w, now)
                && differs(w, telem.ppt_limit_w)
            {
                apu_req.fast_w = Some(w);
                reasons.push(format!(
                    "fast_w={w}W (was {:.0}W)",
                    telem.ppt_limit_w.unwrap_or(0.0)
                ));
            }
        }
        if let Some(w) = apu.slow_w.filter(|_| caps.set_slow_limit.is_some()) {
            if !state.is_backed_off("apu.slow_w", telem.slow_limit_w, now)
                && differs(w, telem.slow_limit_w)
            {
                apu_req.slow_w = Some(w);
                reasons.push(format!(
                    "slow_w={w}W (was {:.0}W)",
                    telem.slow_limit_w.unwrap_or(0.0)
                ));
            }
        }
        if let Some(w) = apu.apu_slow_w.filter(|_| caps.set_apu_slow_limit.is_some()) {
            if !state.is_backed_off("apu.apu_slow_w", telem.apu_slow_limit_w, now)
                && differs(w, telem.apu_slow_limit_w)
            {
                apu_req.apu_slow_w = Some(w);
                reasons.push(format!(
                    "apu_slow_w={w}W (was {:.0}W)",
                    telem.apu_slow_limit_w.unwrap_or(0.0)
                ));
            }
        }
        if let Some(a) = apu.tdc_soc_a.filter(|_| caps.set_tdc_soc.is_some()) {
            if !state.is_backed_off("apu.tdc_soc_a", telem.tdc_soc_limit_a, now)
                && differs(a, telem.tdc_soc_limit_a)
            {
                apu_req.tdc_soc_a = Some(a);
                reasons.push(format!(
                    "tdc_soc_a={a}A (was {:.0}A)",
                    telem.tdc_soc_limit_a.unwrap_or(0.0)
                ));
            }
        }
        if let Some(a) = apu.edc_soc_a.filter(|_| caps.set_edc_soc.is_some()) {
            if !state.is_backed_off("apu.edc_soc_a", telem.edc_soc_limit_a, now)
                && differs(a, telem.edc_soc_limit_a)
            {
                apu_req.edc_soc_a = Some(a);
                reasons.push(format!(
                    "edc_soc_a={a}A (was {:.0}A)",
                    telem.edc_soc_limit_a.unwrap_or(0.0)
                ));
            }
        }
        if let Some(c) = apu
            .apu_skin_temp_c
            .filter(|_| caps.set_apu_skin_temp.is_some())
        {
            if !state.is_backed_off("apu.apu_skin_temp_c", telem.apu_skin_temp_limit_c, now)
                && differs(c, telem.apu_skin_temp_limit_c)
            {
                apu_req.apu_skin_temp_c = Some(c);
                reasons.push(format!(
                    "apu_skin={c}°C (was {:.0}°C)",
                    telem.apu_skin_temp_limit_c.unwrap_or(0.0)
                ));
            }
        }
        if let Some(c) = apu
            .dgpu_skin_temp_c
            .filter(|_| caps.set_dgpu_skin_temp.is_some())
        {
            if !state.is_backed_off("apu.dgpu_skin_temp_c", telem.dgpu_skin_temp_limit_c, now)
                && differs(c, telem.dgpu_skin_temp_limit_c)
            {
                apu_req.dgpu_skin_temp_c = Some(c);
                reasons.push(format!(
                    "dgpu_skin={c}°C (was {:.0}°C)",
                    telem.dgpu_skin_temp_limit_c.unwrap_or(0.0)
                ));
            }
        }
    }

    (pbo_req, apu_req, reasons)
}

/// Return profile limit keys that are supported on `hw` and requested in `profile`,
/// yet have no live finite limit slot in `telem` (making readback and drift monitoring
/// impossible on this firmware).
pub fn unmonitorable_profile_limits(
    profile: &Profile,
    hw: &HardwareContext,
    telem: &TelemetrySnapshot,
) -> Vec<&'static str> {
    let caps = &hw.capabilities;
    let is_missing = |v: Option<f32>| v.is_none_or(|x| !x.is_finite());
    let mut missing = Vec::new();

    if let Some(ref pbo) = profile.pbo {
        if pbo.ppt_w.is_some()
            && caps.set_ppt.is_some()
            && !caps.supports_apu_dptc()
            && is_missing(telem.ppt_limit_w)
        {
            missing.push("pbo.ppt_w");
        }
        if pbo.tdc_a.is_some() && caps.set_tdc.is_some() && is_missing(telem.tdc_limit_a) {
            missing.push("pbo.tdc_a");
        }
        if pbo.edc_a.is_some() && caps.set_edc.is_some() && is_missing(telem.edc_limit_a) {
            missing.push("pbo.edc_a");
        }
        if pbo.tctl_c.is_some() && caps.set_tctl.is_some() && is_missing(telem.tctl_limit_c) {
            missing.push("pbo.tctl_c");
        }
    }

    if let Some(ref apu) = profile.apu {
        if apu.stapm_w.is_some()
            && caps.set_stapm_limit.is_some()
            && is_missing(telem.stapm_limit_w)
        {
            missing.push("apu.stapm_w");
        }
        let desired_fast = apu
            .fast_w
            .or_else(|| profile.pbo.as_ref().and_then(|p| p.ppt_w));
        if desired_fast.is_some()
            && caps.supports_apu_dptc()
            && caps.set_ppt.is_some()
            && is_missing(telem.ppt_limit_w)
        {
            missing.push("apu.fast_w");
        }
        if apu.slow_w.is_some() && caps.set_slow_limit.is_some() && is_missing(telem.slow_limit_w) {
            missing.push("apu.slow_w");
        }
        if apu.apu_slow_w.is_some()
            && caps.set_apu_slow_limit.is_some()
            && is_missing(telem.apu_slow_limit_w)
        {
            missing.push("apu.apu_slow_w");
        }
        if apu.tdc_soc_a.is_some()
            && caps.set_tdc_soc.is_some()
            && is_missing(telem.tdc_soc_limit_a)
        {
            missing.push("apu.tdc_soc_a");
        }
        if apu.edc_soc_a.is_some()
            && caps.set_edc_soc.is_some()
            && is_missing(telem.edc_soc_limit_a)
        {
            missing.push("apu.edc_soc_a");
        }
        if apu.apu_skin_temp_c.is_some()
            && caps.set_apu_skin_temp.is_some()
            && is_missing(telem.apu_skin_temp_limit_c)
        {
            missing.push("apu.apu_skin_temp_c");
        }
        if apu.dgpu_skin_temp_c.is_some()
            && caps.set_dgpu_skin_temp.is_some()
            && is_missing(telem.dgpu_skin_temp_limit_c)
        {
            missing.push("apu.dgpu_skin_temp_c");
        }
    }

    missing
}

/// Perform a single enforcement pass: read `pm_table`, detect drifted limits, and selectively
/// restore them while backing off any hardware-clamped fields.
pub fn enforce_tick(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    profile: &Profile,
    allow_extreme: bool,
    state: &mut EnforceLoopState,
    now: Instant,
) -> Result<Vec<String>> {
    let telem = pm_table::read_telemetry(transport, hw)?;
    let (pbo_req, apu_req, reasons) = diff_profile_limits(profile, hw, &telem, state, now);
    if pbo_req.is_empty() && apu_req.is_empty() {
        return Ok(Vec::new());
    }

    let mut restored = Vec::new();
    if !pbo_req.is_empty() {
        match pbo::set_pbo(transport, hw, &pbo_req, allow_extreme, false) {
            Ok(_) => {
                restored.extend(
                    reasons
                        .iter()
                        .filter(|r| {
                            r.starts_with("ppt_w")
                                || r.starts_with("tdc_a")
                                || r.starts_with("edc_a")
                                || r.starts_with("tctl_c")
                        })
                        .cloned(),
                );
            }
            Err(Error::HardwareClamped { clamped, .. }) => {
                for c in clamped {
                    if let Some(key) = map_clamped_key(&c.field) {
                        state.mark_clamped(key, c.actual_value, now);
                    }
                }
            }
            Err(err) => return Err(err),
        }
    }

    if !apu_req.is_empty() {
        match apu::set_apu(transport, hw, &apu_req, allow_extreme, false) {
            Ok(_) => {
                restored.extend(
                    reasons
                        .iter()
                        .filter(|r| {
                            !r.starts_with("ppt_w")
                                && !r.starts_with("tdc_a")
                                && !r.starts_with("edc_a")
                                && !r.starts_with("tctl_c")
                        })
                        .cloned(),
                );
            }
            Err(Error::HardwareClamped { clamped, .. }) => {
                for c in clamped {
                    if let Some(key) = map_clamped_key(&c.field) {
                        state.mark_clamped(key, c.actual_value, now);
                    }
                }
            }
            Err(err) => return Err(err),
        }
    }

    Ok(restored)
}

fn map_clamped_key(field: &str) -> Option<&'static str> {
    match field {
        "pbo.ppt_w" => Some("pbo.ppt_w"),
        "pbo.tdc_a" => Some("pbo.tdc_a"),
        "pbo.edc_a" => Some("pbo.edc_a"),
        "pbo.tctl_c" => Some("pbo.tctl_c"),
        "apu.stapm_w" => Some("apu.stapm_w"),
        "apu.fast_w" => Some("apu.fast_w"),
        "apu.slow_w" => Some("apu.slow_w"),
        "apu.apu_slow_w" => Some("apu.apu_slow_w"),
        "apu.tdc_soc_a" => Some("apu.tdc_soc_a"),
        "apu.edc_soc_a" => Some("apu.edc_soc_a"),
        "apu.apu_skin_temp_c" => Some("apu.apu_skin_temp_c"),
        "apu.dgpu_skin_temp_c" => Some("apu.dgpu_skin_temp_c"),
        _ => None,
    }
}

/// Run the continuous SMU limit enforcement loop until `stop` becomes `true` (or one pass if `once`).
#[allow(clippy::too_many_arguments)]
pub fn run_enforce_loop<F>(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    profile_path: &Path,
    guard_path: &Path,
    allow_extreme: bool,
    interval: Duration,
    once: bool,
    stop: &AtomicBool,
    mut on_event: F,
) -> Result<EnforceStats>
where
    F: FnMut(&str),
{
    let guard = BootLoopGuard::new(guard_path.to_path_buf());
    if guard.is_tripped() {
        return Err(Error::BootGuardTripped {
            sentinel: guard_path.display().to_string(),
        });
    }

    let profile = Profile::load(profile_path)?;
    profile.validate_for(hw.codename, hw.topology.physical_cores, allow_extreme)?;

    let mut stats = EnforceStats::default();
    let initial_ops = session::apply_profile(transport, hw, &profile, allow_extreme, false)?;
    stats.initial_applied_ops = initial_ops.len();
    if !initial_ops.is_empty() {
        on_event(&format!(
            "applied {} initial profile op(s) from {}",
            initial_ops.len(),
            profile_path.display()
        ));
    }

    if let Ok(telem) = pm_table::read_telemetry(transport, hw) {
        let missing = unmonitorable_profile_limits(&profile, hw, &telem);
        if !missing.is_empty() {
            if once {
                on_event(&format!(
                    "warning: firmware PM table does not expose live limit slot(s) for {} (enforcement unverified)",
                    missing.join(", ")
                ));
            } else {
                on_event(&format!(
                    "warning: firmware PM table does not expose live limit slot(s) for {} (enforcement unverified; drift monitoring skipped)",
                    missing.join(", ")
                ));
            }
        }
    } else if !once && (profile.pbo.is_some() || profile.apu.is_some()) {
        on_event(
            "warning: PM table telemetry unavailable; limit enforcement unverified and drift monitoring requires readable PM table",
        );
    }

    if once {
        return Ok(stats);
    }

    let mut state = EnforceLoopState::default();
    let step_sleep = Duration::from_millis(100);
    while !stop.load(Ordering::Relaxed) {
        let tick_start = Instant::now();
        stats.iterations += 1;
        match enforce_tick(
            transport,
            hw,
            &profile,
            allow_extreme,
            &mut state,
            tick_start,
        ) {
            Ok(restored) if !restored.is_empty() => {
                stats.drift_restores += 1;
                stats.fields_restored += restored.len() as u64;
                on_event(&format!(
                    "restored drifted SMU limits: {}",
                    restored.join(", ")
                ));
            }
            Ok(_) => {}
            Err(err) => {
                on_event(&format!("enforce tick warning: {err}"));
            }
        }

        while !stop.load(Ordering::Relaxed) {
            let elapsed = tick_start.elapsed();
            if elapsed >= interval {
                break;
            }
            let remaining = interval - elapsed;
            std::thread::sleep(remaining.min(step_sleep));
        }
    }

    Ok(stats)
}

/// Lightweight live drift tracker used by `zensmu top` and `zensmu-gui` to detect when
/// an external ACPI/EC (`ALIB 0x0C`) or `amd_pmf` handler silently overwrites applied
/// PBO / APU power or thermal limits during live telemetry polling.
#[derive(Debug, Clone, Default)]
pub struct AppliedLimitsTracker {
    targets: BTreeMap<&'static str, (u32, bool)>,
}

impl AppliedLimitsTracker {
    pub fn clear(&mut self) {
        self.targets.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.targets.is_empty()
    }

    pub fn record_pbo(&mut self, req: &PboSetRequest) {
        if let Some(v) = req.ppt_w {
            self.targets.insert("PPT", (v, false));
        }
        if let Some(v) = req.tdc_a {
            self.targets.insert("TDC", (v, false));
        }
        if let Some(v) = req.edc_a {
            self.targets.insert("EDC", (v, false));
        }
        if let Some(v) = req.tctl_c {
            self.targets.insert("Tctl", (v, false));
        }
    }

    pub fn record_apu(&mut self, req: &ApuSetRequest) {
        if let Some(v) = req.stapm_w {
            self.targets.insert("STAPM", (v, false));
        }
        if let Some(v) = req.fast_w {
            self.targets.insert("PPT", (v, false));
        }
        if let Some(v) = req.slow_w {
            self.targets.insert("Slow PPT", (v, false));
        }
        if let Some(v) = req.apu_slow_w {
            self.targets.insert("APU Slow", (v, false));
        }
        if let Some(v) = req.tdc_soc_a {
            self.targets.insert("TDC SoC", (v, false));
        }
        if let Some(v) = req.edc_soc_a {
            self.targets.insert("EDC SoC", (v, false));
        }
        if let Some(v) = req.apu_skin_temp_c {
            self.targets.insert("APU Skin", (v, false));
        }
        if let Some(v) = req.dgpu_skin_temp_c {
            self.targets.insert("dGPU Skin", (v, false));
        }
    }

    pub fn record_profile(&mut self, prof: &Profile) {
        if let Some(ref pbo) = prof.pbo {
            if let Some(v) = pbo.ppt_w {
                self.targets.insert("PPT", (v, false));
            }
            if let Some(v) = pbo.tdc_a {
                self.targets.insert("TDC", (v, false));
            }
            if let Some(v) = pbo.edc_a {
                self.targets.insert("EDC", (v, false));
            }
            if let Some(v) = pbo.tctl_c {
                self.targets.insert("Tctl", (v, false));
            }
        }
        if let Some(ref apu) = prof.apu {
            if let Some(v) = apu.stapm_w {
                self.targets.insert("STAPM", (v, false));
            }
            if let Some(v) = apu.fast_w {
                self.targets.insert("PPT", (v, false));
            }
            if let Some(v) = apu.slow_w {
                self.targets.insert("Slow PPT", (v, false));
            }
            if let Some(v) = apu.apu_slow_w {
                self.targets.insert("APU Slow", (v, false));
            }
            if let Some(v) = apu.tdc_soc_a {
                self.targets.insert("TDC SoC", (v, false));
            }
            if let Some(v) = apu.edc_soc_a {
                self.targets.insert("EDC SoC", (v, false));
            }
            if let Some(v) = apu.apu_skin_temp_c {
                self.targets.insert("APU Skin", (v, false));
            }
            if let Some(v) = apu.dgpu_skin_temp_c {
                self.targets.insert("dGPU Skin", (v, false));
            }
        }
    }

    /// Compare live telemetry against user-applied target limits and return newly drifted
    /// descriptors (e.g. `"Tctl 75 -> 85°C"`), firing once per drift transition.
    pub fn check_drift(&mut self, telem: &TelemetrySnapshot) -> Vec<String> {
        let mut drifted = Vec::new();
        for (&label, (target, alerted)) in &mut self.targets {
            let (live, unit) = match label {
                "PPT" => (telem.ppt_limit_w, "W"),
                "TDC" => (telem.tdc_limit_a, "A"),
                "EDC" => (telem.edc_limit_a, "A"),
                "Tctl" => (telem.tctl_limit_c, "°C"),
                "STAPM" => (telem.stapm_limit_w, "W"),
                "Slow PPT" => (telem.slow_limit_w, "W"),
                "APU Slow" => (telem.apu_slow_limit_w, "W"),
                "TDC SoC" => (telem.tdc_soc_limit_a, "A"),
                "EDC SoC" => (telem.edc_soc_limit_a, "A"),
                "APU Skin" => (telem.apu_skin_temp_limit_c, "°C"),
                "dGPU Skin" => (telem.dgpu_skin_temp_limit_c, "°C"),
                _ => (None, ""),
            };
            let Some(lv) = live.filter(|v| v.is_finite()) else {
                continue;
            };
            if (lv - *target as f32).abs() > 0.5 {
                if !*alerted {
                    *alerted = true;
                    drifted.push(format!("{label} {target} -> {:.0}{unit}", lv.round()));
                }
            } else {
                *alerted = false;
            }
        }
        drifted
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::identity::detect_hardware;
    use crate::hw::topology::CpuTopology;
    use crate::transport::mock::MockTransport;

    #[test]
    fn enforce_tick_restores_ec_overwritten_tctl_and_fast_ppt_only() {
        let transport = MockTransport::phoenix_apu();
        let mut hw = detect_hardware(&transport, false).unwrap();
        hw.topology = CpuTopology::synthetic(1, 8, 2);

        let profile = Profile::from_toml_str(
            "schema = 1\n[target]\ncodename = 'phoenix'\n[pbo]\ntctl_c = 75\nppt_w = 45\n[apu]\nstapm_w = 25\nslow_w = 35\n",
        )
        .unwrap();

        let mut state = EnforceLoopState::default();
        // Apply initial baseline
        let ops = session::apply_profile(&transport, &hw, &profile, false, false).unwrap();
        assert!(!ops.is_empty());

        let t0 = pm_table::read_telemetry(&transport, &hw).unwrap();
        assert_eq!(t0.tctl_limit_c, Some(75.0));
        assert_eq!(t0.ppt_limit_w, Some(45.0));

        // Clean tick -> nothing restored
        let clean =
            enforce_tick(&transport, &hw, &profile, false, &mut state, Instant::now()).unwrap();
        assert!(clean.is_empty());

        // Simulate Acer/OEM EC ALIB(0x0C) resetting Tctl -> 85°C and PPT -> 30W
        let before_cmds = transport.history().len();
        apu::set_apu(
            &transport,
            &hw,
            &ApuSetRequest {
                fast_w: Some(30),
                ..Default::default()
            },
            false,
            false,
        )
        .unwrap();
        pbo::set_pbo(
            &transport,
            &hw,
            &PboSetRequest {
                tctl_c: Some(85),
                ..Default::default()
            },
            false,
            false,
        )
        .unwrap();
        let before_restore_cmds = transport.history().len();
        assert!(before_restore_cmds > before_cmds);

        let restored =
            enforce_tick(&transport, &hw, &profile, false, &mut state, Instant::now()).unwrap();
        assert!(!restored.is_empty());
        assert!(restored.iter().any(|r| r.contains("tctl_c=75")));
        assert!(restored.iter().any(|r| r.contains("fast_w=45")));

        let after = pm_table::read_telemetry(&transport, &hw).unwrap();
        assert_eq!(after.tctl_limit_c, Some(75.0));
        assert_eq!(after.ppt_limit_w, Some(45.0));
    }

    #[test]
    fn clamp_backoff_prevents_repeated_writes_when_board_clamps() {
        let transport = MockTransport::phoenix_apu();
        let mut hw = detect_hardware(&transport, false).unwrap();
        hw.topology = CpuTopology::synthetic(1, 8, 2);

        let profile = Profile::from_toml_str(
            "schema = 1\n[target]\ncodename = 'phoenix'\n[pbo]\ntctl_c = 75\n",
        )
        .unwrap();
        let mut state = EnforceLoopState::default();
        let now = Instant::now();
        state.mark_clamped("pbo.tctl_c", 85, now);

        // Live hardware is at clamped 85°C while backoff is active -> skip
        let mut telem = pm_table::read_telemetry(&transport, &hw).unwrap();
        telem.tctl_limit_c = Some(85.0);
        let (pbo_req, apu_req, _) = diff_profile_limits(&profile, &hw, &telem, &mut state, now);
        assert!(pbo_req.is_empty() && apu_req.is_empty());

        // If EC moves it away from clamped value (e.g. 85 -> 90), resume enforcing!
        telem.tctl_limit_c = Some(90.0);
        let (pbo_req2, _, reasons) = diff_profile_limits(
            &profile,
            &hw,
            &telem,
            &mut state,
            now + Duration::from_secs(1),
        );
        assert_eq!(pbo_req2.tctl_c, Some(75));
        assert_eq!(reasons.len(), 1);
    }

    #[test]
    fn run_enforce_loop_warns_when_pm_table_omits_configured_limit_slot() {
        let transport = MockTransport::phoenix_apu();
        let mut hw = detect_hardware(&transport, false).unwrap();
        hw.topology = CpuTopology::synthetic(1, 8, 2);
        // Simulate firmware leaving PPT limit slot unexposed (e.g. Vermeer 0x00380905)
        let mut telem = pm_table::read_telemetry(&transport, &hw).unwrap();
        telem.ppt_limit_w = None;

        let profile = Profile::from_toml_str(
            "schema = 1\n[target]\ncodename = 'phoenix'\n[pbo]\ntctl_c = 75\n[apu]\nfast_w = 45\n",
        )
        .unwrap();
        let missing = unmonitorable_profile_limits(&profile, &hw, &telem);
        assert_eq!(missing, vec!["apu.fast_w"]);

        let tmp = tempfile::tempdir().unwrap();
        let prof_path = tmp.path().join("active.toml");
        let guard_path = tmp.path().join("guard");
        std::fs::write(
            &prof_path,
            "schema = 1\n[target]\ncodename = 'phoenix'\n[pbo]\ntctl_c = 75\n",
        )
        .unwrap();
        hw.driver.has_pm_table = false;
        let stop = AtomicBool::new(false);
        let mut events = Vec::new();
        run_enforce_loop(
            &transport,
            &hw,
            &prof_path,
            &guard_path,
            false,
            Duration::from_millis(250),
            true,
            &stop,
            |msg| events.push(msg.to_string()),
        )
        .unwrap();
        assert!(!events.is_empty());
    }
}
