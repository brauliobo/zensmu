//! Hardware throttling, external `PROCHOT_L`, P-state cap, and `cpufreq` clock diagnostics.
//!
//! Combines unprivileged Linux `cpufreq` + PM table `Fmax` readings with optional
//! privileged AMD SMN thermal registers (`0x00059810` `PROCHOT_L`, `0x00059804` `HTC`)
//! and AMD P-state MSRs (`0xC0010061` `PstateCurLim`, `0xC0010063` `PstateStat`).
//! Privileged probes degrade cleanly to `None` when running unprivileged.

use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::time::Instant;

/// AMD Zen SMN `THM_TCON_HTC` status register (bit 4 = `HtcAct`).
pub const SMN_THM_TCON_HTC: u32 = 0x0005_9804;
/// AMD Zen SMN `THM_TCON_PROCHOT` pin status register (bit 31 = active-low `PROCHOT_L`).
pub const SMN_THM_TCON_PROCHOT: u32 = 0x0005_9810;

/// AMD `MSR_HWCR` (bit 25 = `CpbDis`, Core Performance Boost disabled).
pub const MSR_HWCR: u64 = 0xC001_0015;
/// AMD `MSR_PSTATE_CUR_LIM` (`[2:0]` = `CurPstateLimit`, `[6:4]` = `PstateMaxVal`).
pub const MSR_PSTATE_CUR_LIM: u64 = 0xC001_0061;
/// AMD `MSR_PSTATE_CTL` (`[2:0]` = OS-requested P-state).
pub const MSR_PSTATE_CTL: u64 = 0xC001_0062;
/// AMD `MSR_PSTATE_STAT` (`[2:0]` = `CurPstate`).
pub const MSR_PSTATE_STAT: u64 = 0xC001_0063;

/// Active throttling or hardware-clamp reason detected in a telemetry sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThrottleReason {
    /// External `PROCHOT_L` pin asserted (active-low on `SMN 0x00059810` bit 31).
    /// Typically triggered by motherboard VRM `VRHOT`, PSU/board protection, or EC.
    ProchotExternal,
    /// Hardware Thermal Control active (`SMN 0x00059804` bit 4).
    HtcThermal,
    /// Hardware-imposed P-state ceiling (`MSR 0xC0010061` `CurPstateLimit > 0`).
    PstateHardwareCap,
    /// Core clocks forced well below Linux `cpufreq/scaling_min_freq` (unprivileged clamp signature).
    ClockBelowOsMin,
    /// SMU effective Fmax collapsed below 1000 MHz in PM table.
    FmaxClamped,
    /// CPU junction temperature at or near `Tctl` limit.
    ThermalTctl,
    /// Package power at or near `PPT` limit.
    PowerPpt,
    /// Sustained VRM current at or near `TDC` limit.
    CurrentTdc,
    /// Peak transient current at or near `EDC` limit.
    CurrentEdc,
    /// Mobile APU sustained power at or near `STAPM` limit.
    PowerStapm,
}

impl ThrottleReason {
    /// Short human-readable badge label for CLI, TUI, and GUI.
    pub const fn label(self) -> &'static str {
        match self {
            Self::ProchotExternal => "PROCHOT_L",
            Self::HtcThermal => "HTC",
            Self::PstateHardwareCap => "PstateLim",
            Self::ClockBelowOsMin => "Clock<OSMin",
            Self::FmaxClamped => "FmaxClamp",
            Self::ThermalTctl => "Tctl",
            Self::PowerPpt => "PPT",
            Self::CurrentTdc => "TDC",
            Self::CurrentEdc => "EDC",
            Self::PowerStapm => "STAPM",
        }
    }

    /// Returns `true` for external / hardware clock-clamp causes (distinct from normal PBO limits).
    pub const fn is_hardware_clamp(self) -> bool {
        matches!(
            self,
            Self::ProchotExternal
                | Self::HtcThermal
                | Self::PstateHardwareCap
                | Self::ClockBelowOsMin
                | Self::FmaxClamped
        )
    }
}

/// Unprivileged Linux `cpufreq` core clock aggregate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct CpufreqClocks {
    pub avg_mhz: f32,
    pub min_mhz: f32,
    pub max_mhz: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_min_mhz: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_max_mhz: Option<f32>,
}

/// Privileged (or `ryzen_smu >= 0.4.3` unprivileged ioctl) AMD P-state / HWCR MSR readings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PstateMsrState {
    pub cur_limit: u8,
    pub max_val: u8,
    pub cur_ctl: Option<u8>,
    pub cur_pstate: Option<u8>,
    pub cpb_disabled: Option<bool>,
}

/// Combined hardware throttling, `PROCHOT_L`, P-state cap, and core clock snapshot.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ThrottleSnapshot {
    /// External `PROCHOT_L` pin asserted (`true` = asserted/low, `false` = clear/high).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prochot_asserted: Option<bool>,
    /// Hardware Thermal Control active (`SMN 0x00059804` bit 4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub htc_active: Option<bool>,
    /// Hardware-imposed P-state ceiling (`MSR 0xC0010061` `[2:0]`; `0` = uncapped).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pstate_cur_limit: Option<u8>,
    /// Maximum hardware P-state index (`MSR 0xC0010061` `[6:4]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pstate_max_val: Option<u8>,
    /// OS-requested hardware P-state (`MSR 0xC0010062` `[2:0]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pstate_ctl: Option<u8>,
    /// Current hardware P-state (`MSR 0xC0010063` `[2:0]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pstate_stat: Option<u8>,
    /// Core Performance Boost disabled in hardware (`MSR 0xC0010015` bit 25 `CpbDis`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpb_disabled: Option<bool>,
    /// Mean current core frequency across online CPUs from `cpufreq/scaling_cur_freq`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_core_clock_mhz: Option<f32>,
    /// Minimum current core frequency across online CPUs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_core_clock_mhz: Option<f32>,
    /// Maximum current core frequency across online CPUs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_core_clock_mhz: Option<f32>,
    /// OS minimum frequency floor (`cpufreq/scaling_min_freq`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_min_clock_mhz: Option<f32>,
    /// Effective SMU frequency limit decoded from the PM table (when verified for layout).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fmax_effective_mhz: Option<f32>,
    /// `true` when external `PROCHOT_L`, `HTC`, `PstateCurLim > 0`, `Fmax < 1000 MHz`,
    /// or `avg_core_clock_mhz` forced below `os_min_clock_mhz` is active.
    #[serde(default)]
    pub hardware_clock_clamp: bool,
    /// Active throttling / limit-saturation reasons for this sample.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<ThrottleReason>,
}

impl ThrottleSnapshot {
    /// Returns `true` when any throttle or clock field is populated.
    pub fn has_any_data(&self) -> bool {
        self.prochot_asserted.is_some()
            || self.htc_active.is_some()
            || self.pstate_cur_limit.is_some()
            || self.avg_core_clock_mhz.is_some()
            || self.fmax_effective_mhz.is_some()
            || !self.reasons.is_empty()
    }

    /// Actionable diagnostic hint when a hardware clock clamp is detected.
    pub fn clamp_hint(&self) -> Option<&'static str> {
        if !self.hardware_clock_clamp {
            return None;
        }
        if self.prochot_asserted == Some(true) {
            Some("External PROCHOT_L asserted — check motherboard VRM temperature/airflow, PSU +12V rail, or lower PPT/TDC/EDC.")
        } else if self.reasons.contains(&ThrottleReason::ClockBelowOsMin)
            || self.reasons.contains(&ThrottleReason::PstateHardwareCap)
            || self.reasons.contains(&ThrottleReason::FmaxClamped)
        {
            Some("Hardware clock clamp below OS minimum — likely motherboard VRM VRHOT / PROCHOT_L throttling, not Linux cpufreq.")
        } else {
            Some("Hardware thermal/clock clamp active — check cooling and VRM thermals.")
        }
    }
}

/// Decode active-low `PROCHOT_L` from raw `SMN 0x00059810`.
/// Rejects `0x0000_0000` and `0xFFFF_FFFF` as unimplemented/invalid reads.
pub fn decode_smn_prochot(raw: u32) -> Option<bool> {
    if raw == 0 || raw == u32::MAX {
        return None;
    }
    Some((raw & (1u32 << 31)) == 0)
}

/// Decode `HtcAct` (bit 4) from raw `SMN 0x00059804`.
pub fn decode_smn_htc(raw: u32) -> Option<bool> {
    if raw == 0 || raw == u32::MAX {
        return None;
    }
    Some((raw & (1u32 << 4)) != 0)
}

/// Read unprivileged Linux `cpufreq` core clocks from `/sys/devices/system/cpu`.
pub fn read_cpufreq_clocks() -> Option<CpufreqClocks> {
    read_cpufreq_clocks_from_dir(Path::new("/sys/devices/system/cpu"))
}

/// Directory-parameterized reader for [`read_cpufreq_clocks`] (deterministic for tests).
pub fn read_cpufreq_clocks_from_dir(cpu_root: &Path) -> Option<CpufreqClocks> {
    let entries = fs::read_dir(cpu_root).ok()?;
    let mut sum = 0.0_f64;
    let mut count = 0usize;
    let mut min_mhz = f32::INFINITY;
    let mut max_mhz = 0.0_f32;
    let mut os_min_mhz: Option<f32> = None;
    let mut os_max_mhz: Option<f32> = None;

    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(rest) = name.strip_prefix("cpu") else {
            continue;
        };
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let cpufreq = entry.path().join("cpufreq");
        if let Some(cur_khz) = read_u64_file(&cpufreq.join("scaling_cur_freq")) {
            let mhz = cur_khz as f32 / 1000.0;
            if mhz.is_finite() && (100.0..=10_000.0).contains(&mhz) {
                sum += f64::from(mhz);
                count += 1;
                min_mhz = min_mhz.min(mhz);
                max_mhz = max_mhz.max(mhz);
            }
        }
        if os_min_mhz.is_none() {
            os_min_mhz = read_u64_file(&cpufreq.join("scaling_min_freq"))
                .map(|khz| khz as f32 / 1000.0)
                .filter(|v| v.is_finite() && (100.0..=10_000.0).contains(v));
        }
        if os_max_mhz.is_none() {
            os_max_mhz = read_u64_file(&cpufreq.join("scaling_max_freq"))
                .map(|khz| khz as f32 / 1000.0)
                .filter(|v| v.is_finite() && (100.0..=10_000.0).contains(v));
        }
    }

    if count == 0 {
        return None;
    }

    Some(CpufreqClocks {
        avg_mhz: (sum / count as f64) as f32,
        min_mhz,
        max_mhz,
        os_min_mhz,
        os_max_mhz,
    })
}

/// Read AMD P-state limit/status MSRs from `/dev/cpu/0/msr` (privileged; returns `None` if unavailable).
pub fn read_pstate_msr() -> Option<PstateMsrState> {
    read_pstate_msr_from_path(Path::new("/dev/cpu/0/msr"))
}

/// Path-parameterized reader for [`read_pstate_msr`].
pub fn read_pstate_msr_from_path(msr_path: &Path) -> Option<PstateMsrState> {
    let file = File::open(msr_path).ok()?;
    let lim_raw = read_msr_u64(&file, MSR_PSTATE_CUR_LIM)?;
    let ctl_raw = read_msr_u64(&file, MSR_PSTATE_CTL);
    let stat_raw = read_msr_u64(&file, MSR_PSTATE_STAT);
    let hwcr_raw = read_msr_u64(&file, MSR_HWCR);
    Some(PstateMsrState {
        cur_limit: (lim_raw & 0x7) as u8,
        max_val: ((lim_raw >> 4) & 0x7) as u8,
        cur_ctl: ctl_raw.map(|v| (v & 0x7) as u8),
        cur_pstate: stat_raw.map(|v| (v & 0x7) as u8),
        cpb_disabled: hwcr_raw.map(|v| (v & (1u64 << 25)) != 0),
    })
}

fn read_msr_u64(file: &File, reg: u64) -> Option<u64> {
    let mut buf = [0u8; 8];
    file.read_exact_at(&mut buf, reg).ok()?;
    Some(u64::from_le_bytes(buf))
}

fn read_u64_file(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse::<u64>().ok()
}

/// Limit-saturation inputs from the PM table used to classify normal PBO limit throttling
/// alongside hardware clock clamps.
#[derive(Debug, Clone, Copy, Default)]
pub struct LimitReadings {
    pub ppt_value_w: Option<f32>,
    pub ppt_limit_w: Option<f32>,
    pub tdc_value_a: Option<f32>,
    pub tdc_limit_a: Option<f32>,
    pub edc_value_a: Option<f32>,
    pub edc_limit_a: Option<f32>,
    pub tctl_value_c: Option<f32>,
    pub tctl_limit_c: Option<f32>,
    pub stapm_value_w: Option<f32>,
    pub stapm_limit_w: Option<f32>,
    pub fmax_effective_mhz: Option<f32>,
}

/// Assemble and classify a [`ThrottleSnapshot`] from raw SMN, MSR, `cpufreq`, and PM-table inputs.
pub fn build_throttle_snapshot(
    prochot_raw: Option<u32>,
    htc_raw: Option<u32>,
    pstate: Option<PstateMsrState>,
    clocks: Option<CpufreqClocks>,
    limits: LimitReadings,
) -> Option<ThrottleSnapshot> {
    let prochot_asserted = prochot_raw.and_then(decode_smn_prochot);
    let htc_active = htc_raw.and_then(decode_smn_htc);
    let pstate_cur_limit = pstate.map(|p| p.cur_limit);
    let pstate_max_val = pstate.map(|p| p.max_val);
    let pstate_ctl = pstate.and_then(|p| p.cur_ctl);
    let pstate_stat = pstate.and_then(|p| p.cur_pstate);
    let cpb_disabled = pstate.and_then(|p| p.cpb_disabled);
    let avg_core_clock_mhz = clocks.map(|c| c.avg_mhz);
    let min_core_clock_mhz = clocks.map(|c| c.min_mhz);
    let max_core_clock_mhz = clocks.map(|c| c.max_mhz);
    let os_min_clock_mhz = clocks.and_then(|c| c.os_min_mhz);
    let fmax_effective_mhz = limits.fmax_effective_mhz;

    let mut reasons = Vec::new();
    let mut hardware_clock_clamp = false;

    if prochot_asserted == Some(true) {
        reasons.push(ThrottleReason::ProchotExternal);
        hardware_clock_clamp = true;
    }
    if htc_active == Some(true) {
        reasons.push(ThrottleReason::HtcThermal);
        hardware_clock_clamp = true;
    }
    // Normal TDC/EDC current limiting can step PstateCurLim to intermediate P1 (~3.3 GHz);
    // only treat capping to the lowest hardware P-state (e.g. P2/2) as an emergency hardware clamp.
    if pstate_cur_limit.is_some_and(|l| l > 0 && pstate_max_val.is_none_or(|mx| mx == 0 || l >= mx))
    {
        reasons.push(ThrottleReason::PstateHardwareCap);
        hardware_clock_clamp = true;
    }
    if let (Some(avg), Some(os_min)) = (avg_core_clock_mhz, os_min_clock_mhz) {
        if os_min >= 1200.0 && avg < (os_min * 0.85).min(1000.0) {
            reasons.push(ThrottleReason::ClockBelowOsMin);
            hardware_clock_clamp = true;
        }
    }
    if fmax_effective_mhz.is_some_and(|f| f > 0.0 && f < 1000.0) {
        reasons.push(ThrottleReason::FmaxClamped);
        hardware_clock_clamp = true;
    }

    if let (Some(val), Some(lim)) = (limits.tctl_value_c, limits.tctl_limit_c) {
        if lim > 20.0 && val >= lim - 1.0 {
            reasons.push(ThrottleReason::ThermalTctl);
        }
    }
    if is_saturated(limits.ppt_value_w, limits.ppt_limit_w) {
        reasons.push(ThrottleReason::PowerPpt);
    }
    if is_saturated(limits.tdc_value_a, limits.tdc_limit_a) {
        reasons.push(ThrottleReason::CurrentTdc);
    }
    if is_saturated(limits.edc_value_a, limits.edc_limit_a) {
        reasons.push(ThrottleReason::CurrentEdc);
    }
    if is_saturated(limits.stapm_value_w, limits.stapm_limit_w) {
        reasons.push(ThrottleReason::PowerStapm);
    }

    let snap = ThrottleSnapshot {
        prochot_asserted,
        htc_active,
        pstate_cur_limit,
        pstate_max_val,
        pstate_ctl,
        pstate_stat,
        cpb_disabled,
        avg_core_clock_mhz,
        min_core_clock_mhz,
        max_core_clock_mhz,
        os_min_clock_mhz,
        fmax_effective_mhz,
        hardware_clock_clamp,
        reasons,
    };

    snap.has_any_data().then_some(snap)
}

fn is_saturated(val: Option<f32>, lim: Option<f32>) -> bool {
    match (val, lim) {
        (Some(v), Some(l)) if v.is_finite() && l.is_finite() && l > 1.0 => v >= l * 0.98,
        _ => false,
    }
}

/// Session-level hardware throttle / `PROCHOT_L` oscillation tracker for TUI, GUI, and CLI watch.
#[derive(Debug, Clone, Default)]
pub struct ThrottleTracker {
    pub total_samples: u64,
    pub clamped_samples: u64,
    pub trip_count: u64,
    pub currently_clamped: bool,
    state_since: Option<Instant>,
    pub last_clear_secs: Option<f32>,
    pub last_clamp_secs: Option<f32>,
    pub last_clamp_reasons: Vec<ThrottleReason>,
}

impl ThrottleTracker {
    /// Record one telemetry sample at timestamp `now`.
    pub fn record(&mut self, throttle: Option<&ThrottleSnapshot>, now: Instant) {
        let clamped = throttle.is_some_and(|t| t.hardware_clock_clamp);
        self.total_samples = self.total_samples.saturating_add(1);
        if clamped {
            self.clamped_samples = self.clamped_samples.saturating_add(1);
            if let Some(t) = throttle {
                let hw_reasons: Vec<ThrottleReason> = t
                    .reasons
                    .iter()
                    .copied()
                    .filter(|r| r.is_hardware_clamp())
                    .collect();
                if !hw_reasons.is_empty() {
                    self.last_clamp_reasons = hw_reasons;
                }
            }
        }

        match self.state_since {
            None => {
                self.currently_clamped = clamped;
                self.state_since = Some(now);
                if clamped {
                    self.trip_count = self.trip_count.saturating_add(1);
                }
            }
            Some(since) if clamped != self.currently_clamped => {
                let elapsed = now.saturating_duration_since(since).as_secs_f32();
                if clamped {
                    self.last_clear_secs = Some(elapsed);
                    self.trip_count = self.trip_count.saturating_add(1);
                } else {
                    self.last_clamp_secs = Some(elapsed);
                }
                self.currently_clamped = clamped;
                self.state_since = Some(now);
            }
            Some(_) => {}
        }
    }

    /// Fraction of observed samples spent under hardware clock clamp (`0.0..=100.0`).
    pub fn duty_cycle_pct(&self) -> f32 {
        if self.total_samples == 0 {
            0.0
        } else {
            (self.clamped_samples as f64 / self.total_samples as f64 * 100.0) as f32
        }
    }

    /// Elapsed seconds in the current clear/clamped state.
    pub fn current_state_secs(&self, now: Instant) -> f32 {
        self.state_since
            .map(|s| now.saturating_duration_since(s).as_secs_f32())
            .unwrap_or(0.0)
    }

    /// Returns `true` if a hardware clamp is currently active or occurred during this session.
    pub fn has_activity(&self) -> bool {
        self.currently_clamped || self.trip_count > 0
    }

    /// Reset all session counters.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Highest-priority root cause among recorded hardware-clamp reasons
    /// (`PROCHOT_L` > `HTC` > `PstateLim` > `FmaxClamp` > `Clock<OSMin>`).
    pub fn primary_clamp_reason(&self) -> Option<ThrottleReason> {
        const PRIORITY: [ThrottleReason; 5] = [
            ThrottleReason::ProchotExternal,
            ThrottleReason::HtcThermal,
            ThrottleReason::PstateHardwareCap,
            ThrottleReason::FmaxClamped,
            ThrottleReason::ClockBelowOsMin,
        ];
        PRIORITY
            .into_iter()
            .find(|r| self.last_clamp_reasons.contains(r))
    }

    /// Compact one-line summary for CLI/TUI/GUI banners.
    pub fn summary_line(&self, now: Instant) -> Option<String> {
        if !self.has_activity() {
            return None;
        }
        let cause = self
            .primary_clamp_reason()
            .map(ThrottleReason::label)
            .unwrap_or("HW Clamp");
        let trips = if self.trip_count == 1 {
            "1 trip".to_string()
        } else {
            format!("{} trips", self.trip_count)
        };
        let cycle = match (self.last_clear_secs, self.last_clamp_secs) {
            (Some(clr), Some(clp)) => format!(" · {clr:.0}s/{clp:.0}s"),
            (Some(clr), None) => format!(" · {clr:.0}s ok"),
            (None, Some(clp)) => format!(" · {clp:.0}s clamp"),
            (None, None) => String::new(),
        };
        if self.currently_clamped {
            Some(format!(
                "{cause} ACTIVE {:.1}s · {trips} ({:.0}%){cycle}",
                self.current_state_secs(now),
                self.duty_cycle_pct()
            ))
        } else {
            Some(format!(
                "{cause} · {trips} ({:.0}%){cycle}",
                self.duty_cycle_pct()
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tempfile::tempdir;

    #[test]
    fn decodes_vermeer_prochot_and_htc_registers() {
        assert_eq!(decode_smn_prochot(0x8000_00F9), Some(false));
        assert_eq!(decode_smn_prochot(0x0000_00F9), Some(true));
        assert_eq!(decode_smn_prochot(0x0000_0000), None);
        assert_eq!(decode_smn_prochot(0xFFFF_FFFF), None);

        assert_eq!(decode_smn_htc(0x017F_1221), Some(false));
        assert_eq!(decode_smn_htc(0x017F_1235), Some(true));
        assert_eq!(decode_smn_htc(0x0000_0000), None);
    }

    #[test]
    fn classifies_unprivileged_clock_below_os_min_as_hardware_clamp() {
        let snap = build_throttle_snapshot(
            None,
            None,
            None,
            Some(CpufreqClocks {
                avg_mhz: 525.0,
                min_mhz: 525.0,
                max_mhz: 600.0,
                os_min_mhz: Some(1740.0),
                os_max_mhz: Some(4981.0),
            }),
            LimitReadings {
                ppt_value_w: Some(36.5),
                ppt_limit_w: Some(122.0),
                tctl_value_c: Some(45.4),
                tctl_limit_c: Some(75.0),
                fmax_effective_mhz: Some(550.0),
                ..Default::default()
            },
        )
        .unwrap();

        assert!(snap.hardware_clock_clamp);
        assert!(snap.reasons.contains(&ThrottleReason::ClockBelowOsMin));
        assert!(snap.reasons.contains(&ThrottleReason::FmaxClamped));
        assert!(!snap.reasons.contains(&ThrottleReason::ThermalTctl));
        assert!(snap.clamp_hint().is_some());
    }

    #[test]
    fn classifies_prochot_and_pstate_limit_with_normal_limits() {
        let snap = build_throttle_snapshot(
            Some(0x0000_00F9),
            Some(0x017F_1235),
            Some(PstateMsrState {
                cur_limit: 2,
                max_val: 2,
                cur_ctl: Some(0),
                cur_pstate: Some(2),
                cpb_disabled: Some(false),
            }),
            Some(CpufreqClocks {
                avg_mhz: 601.0,
                min_mhz: 525.0,
                max_mhz: 677.0,
                os_min_mhz: Some(1740.0),
                os_max_mhz: Some(4981.0),
            }),
            LimitReadings::default(),
        )
        .unwrap();

        assert!(snap.hardware_clock_clamp);
        assert_eq!(snap.prochot_asserted, Some(true));
        assert_eq!(snap.htc_active, Some(true));
        assert_eq!(snap.pstate_cur_limit, Some(2));
        assert!(snap.reasons.contains(&ThrottleReason::ProchotExternal));
        assert!(snap.reasons.contains(&ThrottleReason::HtcThermal));
        assert!(snap.reasons.contains(&ThrottleReason::PstateHardwareCap));
    }

    #[test]
    fn reads_cpufreq_clocks_from_synthetic_sysfs() {
        let tmp = tempdir().unwrap();
        for (idx, khz) in [(0, 4200000), (1, 4400000)] {
            let dir = tmp.path().join(format!("cpu{idx}/cpufreq"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("scaling_cur_freq"), format!("{khz}\n")).unwrap();
            fs::write(dir.join("scaling_min_freq"), "1740000\n").unwrap();
            fs::write(dir.join("scaling_max_freq"), "4981000\n").unwrap();
        }
        let clocks = read_cpufreq_clocks_from_dir(tmp.path()).unwrap();
        assert!((clocks.avg_mhz - 4300.0).abs() < 0.1);
        assert!((clocks.min_mhz - 4200.0).abs() < 0.1);
        assert!((clocks.max_mhz - 4400.0).abs() < 0.1);
        assert_eq!(clocks.os_min_mhz, Some(1740.0));
    }

    #[test]
    fn throttle_tracker_measures_hysteresis_cycles() {
        let t0 = Instant::now();
        let mut tracker = ThrottleTracker::default();
        let clear = ThrottleSnapshot {
            hardware_clock_clamp: false,
            ..Default::default()
        };
        let clamped = ThrottleSnapshot {
            hardware_clock_clamp: true,
            prochot_asserted: Some(true),
            reasons: vec![ThrottleReason::ProchotExternal],
            ..Default::default()
        };

        tracker.record(Some(&clear), t0);
        assert!(!tracker.has_activity());

        tracker.record(Some(&clamped), t0 + Duration::from_secs(18));
        assert!(tracker.currently_clamped);
        assert_eq!(tracker.trip_count, 1);
        assert_eq!(tracker.last_clear_secs, Some(18.0));

        tracker.record(Some(&clear), t0 + Duration::from_secs(24));
        assert!(!tracker.currently_clamped);
        assert_eq!(tracker.trip_count, 1);
        assert_eq!(tracker.last_clamp_secs, Some(6.0));
        assert!(tracker
            .summary_line(t0 + Duration::from_secs(25))
            .unwrap()
            .contains("PROCHOT_L"));
    }
}
