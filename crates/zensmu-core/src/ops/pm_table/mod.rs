//! Strictly version-gated PM table decoders for unprivileged SMU telemetry.
//!
//! Unknown PM table versions and tables exceeding the safe sysfs `PAGE_SIZE`
//! limit (4096 bytes) are explicitly refused rather than guessed.

use crate::error::{Error, Result};
use crate::hw::hwmon::BoardSensors;
use crate::hw::identity::HardwareContext;
use crate::hw::throttle::{build_throttle_snapshot, LimitReadings, ThrottleSnapshot};
use crate::safety::map_io_err;
use crate::transport::SmuTransport;
use crate::types::{Codename, Mailbox};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

mod layouts;
#[cfg(test)]
mod tests;

use layouts::{layout_for, EdcC0Scaling};

pub(super) fn has_layout(codename: Codename, version: u32) -> bool {
    layout_for(codename, version).is_some()
}

/// Safe upper bound on PM table sysfs reads for legacy `ryzen_smu 0.1.x` text attributes (`PAGE_SIZE`).
pub const MAX_SAFE_PM_TABLE_SIZE: usize = 4096;

/// Safe upper bound on chunked `bin_attribute` PM table reads for `brauliobo/ryzen_smu >= 0.2.0`
/// (driver `PM_TABLE_MAX_SIZE = 0x2D74` = 11,636 bytes for 16-CCD Shimada Peak).
pub const MAX_SAFE_PM_TABLE_SIZE_BIN: usize = 16_384;

/// Fixed dual-table byte size (`0x608` primary + `0xA4` secondary = `0x6AC` = 1708 bytes)
/// exposed by `ryzen_smu` for Raven Ridge / Raven Ridge 2 / Picasso without requiring
/// `pm_table_version` (e.g. AM4 Ryzen 5 PRO 3400G, GitHub issue #9).
pub const RAVEN_PICASSO_FIXED_TABLE_SIZE: usize = 0x6AC;

/// Synthetic PM table version sentinel for unversioned `0x6AC`-byte Raven/Picasso dumps.
pub const RAVEN_PICASSO_UNVERSIONED: u32 = 0;

/// Resolve the effective PM table version for `codename`.
///
/// Uses the driver's reported `pm_table_version` when present, and otherwise only
/// accepts the exact `0x6AC`-byte fixed-size table exposed by `ryzen_smu` on
/// Raven Ridge / Raven Ridge 2 / Picasso (where `CODENAME_RAVENRIDGE2` omits
/// `pm_table_version` in sysfs).
pub fn resolve_table_version(
    codename: Codename,
    reported_version: Option<u32>,
    raw_len: usize,
) -> Option<u32> {
    if let Some(version) = reported_version {
        return Some(version);
    }
    if matches!(
        codename,
        Codename::RavenRidge | Codename::RavenRidge2 | Codename::Picasso
    ) && raw_len == RAVEN_PICASSO_FIXED_TABLE_SIZE
    {
        Some(RAVEN_PICASSO_UNVERSIONED)
    } else {
        None
    }
}

/// Decoded telemetry snapshot from a verified PM table layout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TelemetrySnapshot {
    pub codename: Codename,
    pub table_version: u32,
    pub table_size: usize,
    pub ppt_limit_w: Option<f32>,
    pub ppt_value_w: Option<f32>,
    pub tdc_limit_a: Option<f32>,
    pub tdc_value_a: Option<f32>,
    pub edc_limit_a: Option<f32>,
    pub edc_value_a: Option<f32>,
    pub tctl_limit_c: Option<f32>,
    pub tctl_value_c: Option<f32>,
    /// Optional per-CCD temperatures in °C keyed by 1-based CCD index
    /// (matching Linux `k10temp` `Tccd1`, `Tccd2`, ...).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ccd_temps_c: BTreeMap<u32, f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stapm_limit_w: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stapm_value_w: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slow_limit_w: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slow_value_w: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apu_slow_limit_w: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apu_slow_value_w: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tdc_soc_limit_a: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tdc_soc_value_a: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edc_soc_limit_a: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edc_soc_value_a: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apu_skin_temp_limit_c: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apu_skin_temp_value_c: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dgpu_skin_temp_limit_c: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dgpu_skin_temp_value_c: Option<f32>,
    pub fclk_mhz: Option<f32>,
    pub uclk_mhz: Option<f32>,
    pub mclk_mhz: Option<f32>,
    pub vddcr_soc_v: Option<f32>,
    pub vddcr_misc_v: Option<f32>,
    pub cldo_vddp_v: Option<f32>,
    pub cldo_vddg_iod_v: Option<f32>,
    pub cldo_vddg_ccd_v: Option<f32>,
    /// Core supply voltage (`VDDCR_VDD` / Vcore) in V when verified for this PM table layout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vcore_v: Option<f32>,
    /// SoC domain power in W when verified for this PM table layout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soc_power_w: Option<f32>,
    /// Optional hardware throttling, external `PROCHOT_L`, P-state cap, and core clock diagnostics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub throttle: Option<ThrottleSnapshot>,
    /// Optional motherboard / VRM / rail / fan sensors from unprivileged Linux `hwmon`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_sensors: Option<BoardSensors>,
}

impl TelemetrySnapshot {
    /// Returns `true` when any mobile APU DPTC telemetry field is populated.
    pub fn has_apu_telemetry(&self) -> bool {
        self.stapm_value_w.is_some()
            || self.stapm_limit_w.is_some()
            || self.slow_value_w.is_some()
            || self.slow_limit_w.is_some()
            || self.apu_slow_value_w.is_some()
            || self.apu_slow_limit_w.is_some()
            || self.tdc_soc_value_a.is_some()
            || self.tdc_soc_limit_a.is_some()
            || self.edc_soc_value_a.is_some()
            || self.edc_soc_limit_a.is_some()
            || self.apu_skin_temp_value_c.is_some()
            || self.apu_skin_temp_limit_c.is_some()
            || self.dgpu_skin_temp_value_c.is_some()
            || self.dgpu_skin_temp_limit_c.is_some()
    }
}

/// Optional PM-table readings for a physical core.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CoreMetricsSample {
    pub core: u32,
    pub clock_mhz: Option<f32>,
    pub effective_clock_mhz: Option<f32>,
    pub temperature_c: Option<f32>,
    pub voltage_v: Option<f32>,
    pub power_w: Option<f32>,
    pub c0_percent: Option<f32>,
}

fn read_f32_sane(raw: &[u8], offset: Option<usize>, min: f32, max: f32) -> Option<f32> {
    let off = offset?;
    let end = off.checked_add(4)?;
    let bytes: [u8; 4] = raw.get(off..end)?.try_into().ok()?;
    let val = f32::from_le_bytes(bytes);
    if val.is_finite() && val >= min && val <= max {
        Some(val)
    } else {
        None
    }
}

/// Decode a raw PM table buffer using the strict `(codename, version)` allowlist
/// and the legacy 4096-byte `PAGE_SIZE` cap.
///
/// Refuses unknown versions with [`Error::UnsupportedPmTable`] and buffers
/// larger than 4096 bytes with [`Error::PmTableTooLarge`]. Non-finite or
/// physically absurd floats are filtered to `None`.
pub fn decode_pm_table(codename: Codename, version: u32, raw: &[u8]) -> Result<TelemetrySnapshot> {
    decode_pm_table_with_limit(codename, version, raw, MAX_SAFE_PM_TABLE_SIZE)
}

/// Rescale raw Zen 2 (`Matisse`) / Zen 3 (`Vermeer`) `EDC_VALUE` (`0x024`) by
/// average core C0 residency and floor at `TDC_VALUE`, matching `ryzen_smu`
/// (`userspace/monitor_cpu.c`) and `hattedsquirrel/ryzen_monitor`.
fn scale_zen23_edc(
    raw: &[u8],
    raw_edc: f32,
    tdc_value: Option<f32>,
    scaling: EdcC0Scaling,
    physical_cores: Option<usize>,
) -> f32 {
    let divisor = physical_cores
        .filter(|&c| c > 0 && c <= scaling.core_slots)
        .unwrap_or(scaling.core_slots) as f32;

    let avg_c0_fraction = {
        let c0_end = scaling
            .core_c0_offset
            .checked_add(scaling.core_slots.saturating_mul(4));
        let from_cores = c0_end.filter(|&end| end <= raw.len()).and_then(|_| {
            let mut sum = 0.0_f32;
            for i in 0..scaling.core_slots {
                let v = read_f32_sane(raw, Some(scaling.core_c0_offset + i * 4), 0.0, 100.5)?;
                sum += v;
            }
            Some((sum / (divisor * 100.0)).clamp(0.0, 1.0))
        });

        from_cores
            .filter(|&fraction| fraction > 0.0)
            .or_else(|| {
                read_f32_sane(
                    raw,
                    Some(scaling.avg_core_count_offset),
                    0.0,
                    scaling.core_slots as f32 + 0.5,
                )
                .map(|avg_cores| (avg_cores / divisor).clamp(0.0, 1.0))
            })
            .or(from_cores)
    };

    match avg_c0_fraction {
        Some(frac) => {
            let scaled = raw_edc * frac;
            tdc_value.map_or(scaled, |tdc| scaled.max(tdc))
        }
        None => raw_edc,
    }
}

/// Decode a raw PM table buffer with an explicit driver-aware maximum byte limit
/// (`4096` for legacy `ryzen_smu 0.1.x`, `16384` for `brauliobo/ryzen_smu >= 0.2.0`).
pub fn decode_pm_table_with_limit(
    codename: Codename,
    version: u32,
    raw: &[u8],
    max_size: usize,
) -> Result<TelemetrySnapshot> {
    decode_pm_table_inner(codename, version, raw, max_size, None)
}

fn decode_pm_table_inner(
    codename: Codename,
    version: u32,
    raw: &[u8],
    max_size: usize,
    physical_cores: Option<usize>,
) -> Result<TelemetrySnapshot> {
    if raw.len() > max_size {
        return Err(Error::PmTableTooLarge { size: raw.len() });
    }

    let layout = layout_for(codename, version).ok_or_else(|| Error::UnsupportedPmTable {
        codename: codename.display_name().to_string(),
        version,
        size: raw.len(),
    })?;

    if raw.len() < layout.min_size {
        return Err(Error::UnsupportedPmTable {
            codename: codename.display_name().to_string(),
            version,
            size: raw.len(),
        });
    }

    let tdc_value_a = read_f32_sane(raw, layout.tdc_value_a, 0.0, 2000.0);
    let raw_edc_value_a = read_f32_sane(raw, layout.edc_value_a, 0.0, 2000.0);
    let edc_value_a = match (raw_edc_value_a, layout.edc_c0_scaling) {
        (Some(raw_edc), Some(scaling)) => Some(scale_zen23_edc(
            raw,
            raw_edc,
            tdc_value_a,
            scaling,
            physical_cores,
        )),
        (val, _) => val,
    };

    let read_opt_dptc_pair = |lim_off: Option<usize>, val_off: Option<usize>| {
        let lim = read_f32_sane(raw, lim_off, 0.0, 2000.0);
        let val = read_f32_sane(raw, val_off, 0.0, 2000.0);
        if codename == Codename::Raphael && lim.is_none_or(|w| w <= 0.0) {
            (None, None)
        } else {
            (lim, val)
        }
    };
    let (stapm_limit_w, stapm_value_w) =
        read_opt_dptc_pair(layout.stapm_limit_w, layout.stapm_value_w);
    let (slow_limit_w, slow_value_w) = read_opt_dptc_pair(layout.slow_limit_w, layout.slow_value_w);
    let (apu_slow_limit_w, apu_slow_value_w) =
        read_opt_dptc_pair(layout.apu_slow_limit_w, layout.apu_slow_value_w);

    let raw_ppt_limit = read_f32_sane(raw, layout.ppt_limit_w, 0.0, 2000.0);
    let ppt_limit_w = if layout.ppt_actual_w.is_some() || layout.socket_power_w.is_some() {
        raw_ppt_limit.filter(|&w| w > 0.0)
    } else {
        raw_ppt_limit
    };
    let raw_ppt_value = read_f32_sane(raw, layout.ppt_value_w, 0.0, 2000.0);
    let ppt_value_w = if layout.ppt_actual_w.is_some() || layout.socket_power_w.is_some() {
        raw_ppt_value
            .filter(|&w| w > 0.0)
            .or_else(|| read_f32_sane(raw, layout.ppt_actual_w, 0.001, 2000.0))
            .or_else(|| read_f32_sane(raw, layout.socket_power_w, 0.001, 2000.0))
            .or(raw_ppt_value)
    } else {
        raw_ppt_value
    };

    let raw_tctl_limit = read_f32_sane(raw, layout.tctl_limit_c, -40.0, 200.0);
    let tctl_limit_c = if layout.thm_actual_c.is_some() {
        raw_tctl_limit.filter(|&c| c > 0.0)
    } else {
        raw_tctl_limit
    };
    let raw_tctl_value = read_f32_sane(raw, layout.tctl_value_c, -40.0, 200.0);
    let tctl_value_c = if layout.thm_actual_c.is_some() {
        raw_tctl_value
            .filter(|v| v.abs() >= 0.001)
            .or_else(|| {
                read_f32_sane(raw, layout.thm_actual_c, -40.0, 200.0).filter(|v| v.abs() >= 0.001)
            })
            .or(raw_tctl_value)
    } else {
        raw_tctl_value
    };

    let fmax_effective_mhz =
        read_f32_sane(raw, layout.fmax_effective_ghz, 0.1, 10.0).map(|ghz| ghz * 1000.0);

    let mut snap = TelemetrySnapshot {
        codename,
        table_version: version,
        table_size: raw.len(),
        ppt_limit_w,
        ppt_value_w,
        tdc_limit_a: read_f32_sane(raw, layout.tdc_limit_a, 0.0, 2000.0),
        tdc_value_a,
        edc_limit_a: read_f32_sane(raw, layout.edc_limit_a, 0.0, 2000.0),
        edc_value_a,
        tctl_limit_c,
        tctl_value_c,
        ccd_temps_c: BTreeMap::new(),
        stapm_limit_w,
        stapm_value_w,
        slow_limit_w,
        slow_value_w,
        apu_slow_limit_w,
        apu_slow_value_w,
        tdc_soc_limit_a: read_f32_sane(raw, layout.tdc_soc_limit_a, 0.0, 2000.0),
        tdc_soc_value_a: read_f32_sane(raw, layout.tdc_soc_value_a, 0.0, 2000.0),
        edc_soc_limit_a: read_f32_sane(raw, layout.edc_soc_limit_a, 0.0, 2000.0),
        edc_soc_value_a: read_f32_sane(raw, layout.edc_soc_value_a, 0.0, 2000.0),
        apu_skin_temp_limit_c: read_f32_sane(raw, layout.apu_skin_temp_limit_c, -40.0, 200.0),
        apu_skin_temp_value_c: read_f32_sane(raw, layout.apu_skin_temp_value_c, -40.0, 200.0),
        dgpu_skin_temp_limit_c: read_f32_sane(raw, layout.dgpu_skin_temp_limit_c, -40.0, 200.0),
        dgpu_skin_temp_value_c: read_f32_sane(raw, layout.dgpu_skin_temp_value_c, -40.0, 200.0),
        fclk_mhz: read_f32_sane(raw, layout.fclk_mhz, 100.0, 10_000.0),
        uclk_mhz: read_f32_sane(raw, layout.uclk_mhz, 100.0, 10_000.0),
        mclk_mhz: read_f32_sane(raw, layout.mclk_mhz, 100.0, 10_000.0),
        vddcr_soc_v: read_f32_sane(raw, layout.vddcr_soc_v, 0.05, 3.0),
        vddcr_misc_v: read_f32_sane(raw, layout.vddcr_misc_v, 0.05, 3.0),
        cldo_vddp_v: read_f32_sane(raw, layout.cldo_vddp_v, 0.05, 3.0),
        cldo_vddg_iod_v: read_f32_sane(raw, layout.cldo_vddg_iod_v, 0.05, 3.0),
        cldo_vddg_ccd_v: read_f32_sane(raw, layout.cldo_vddg_ccd_v, 0.05, 3.0),
        vcore_v: read_f32_sane(raw, layout.vcore_v, 0.05, 2.5),
        soc_power_w: read_f32_sane(raw, layout.soc_power_w, 0.0, 500.0),
        throttle: None,
        board_sensors: None,
    };
    if let Some(fmax) = fmax_effective_mhz {
        snap.throttle = build_throttle_snapshot(
            None,
            None,
            None,
            None,
            LimitReadings {
                ppt_value_w: snap.ppt_value_w,
                ppt_limit_w: snap.ppt_limit_w,
                tdc_value_a: snap.tdc_value_a,
                tdc_limit_a: snap.tdc_limit_a,
                edc_value_a: snap.edc_value_a,
                edc_limit_a: snap.edc_limit_a,
                tctl_value_c: snap.tctl_value_c,
                tctl_limit_c: snap.tctl_limit_c,
                stapm_value_w: snap.stapm_value_w,
                stapm_limit_w: snap.stapm_limit_w,
                fmax_effective_mhz: Some(fmax),
            },
        );
    }
    Ok(snap)
}

/// Read and decode the unprivileged PM table from `transport`.
pub fn read_telemetry(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
) -> Result<TelemetrySnapshot> {
    read_telemetry_with_cores(transport, hw, false).map(|(snapshot, _)| snapshot)
}

pub(crate) fn read_telemetry_with_cores(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    include_per_core: bool,
) -> Result<(TelemetrySnapshot, Vec<CoreMetricsSample>)> {
    if !hw.driver.has_pm_table {
        if hw.codename == Codename::CyanSkillfish {
            if let Some(apu) = transport.read_amdgpu_apu_telemetry() {
                let ccd_hwmon = if hw.topology.ccd_count > 1 {
                    transport.read_ccd_temps_c()
                } else {
                    BTreeMap::new()
                };
                let (mut snapshot, cores) = decode_cyan_skillfish_telemetry(
                    &apu,
                    hw.topology.ccd_count,
                    ccd_hwmon,
                    include_per_core,
                );
                let verify_rsp =
                    crate::hw::identity::driver_has_false_ok_bug(&hw.driver.drv_version)
                        .then_some(hw.capabilities.rsp_addrs.rsmu_rsp)
                        .flatten();
                snapshot.tctl_limit_c =
                    read_cyan_skillfish_tctl_limit_c(transport, hw.driver.has_rsmu, verify_rsp);
                return Ok((snapshot, cores));
            }
        }
        return Err(Error::UnsupportedCapability {
            capability: "pm_table",
            codename: hw.codename.display_name().to_string(),
        });
    }
    let max_size = crate::hw::identity::max_safe_pm_table_size_for(&hw.driver.drv_version);
    if let Some(sz) = hw.driver.pm_table_size {
        if sz > max_size {
            return Err(Error::PmTableTooLarge { size: sz });
        }
    }

    if hw.driver.pm_table_version.is_none()
        && !matches!(
            hw.codename,
            Codename::RavenRidge | Codename::RavenRidge2 | Codename::Picasso
        )
    {
        return Err(Error::UnsupportedCapability {
            capability: "pm_table_version",
            codename: hw.codename.display_name().to_string(),
        });
    }

    let raw = transport.read_pm_table()?;
    if let Some(expected) = hw.driver.pm_table_size.filter(|&expected| {
        hw.driver.pm_table_version.is_none()
            && resolve_table_version(hw.codename, None, expected).is_some()
            && raw.len() < expected
    }) {
        return Err(Error::Io {
            path: "pm_table".into(),
            source: std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                format!("expected {expected} bytes, got {}", raw.len()),
            ),
        });
    }
    let version = resolve_table_version(hw.codename, hw.driver.pm_table_version, raw.len())
        .ok_or_else(|| Error::UnsupportedCapability {
            capability: "pm_table_version",
            codename: hw.codename.display_name().to_string(),
        })?;
    let mut snapshot = decode_pm_table_inner(
        hw.codename,
        version,
        &raw,
        max_size,
        Some(hw.topology.physical_cores),
    )?;
    if snapshot.tctl_value_c.is_none_or(|v| v.abs() < 0.001) {
        if let Some(hwmon_tctl) = transport.read_tctl_temp_c() {
            snapshot.tctl_value_c = Some(hwmon_tctl);
        }
    }
    snapshot.ccd_temps_c = if hw.topology.ccd_count > 1 {
        let temps = transport.read_ccd_temps_c();
        if temps.len() > 1 {
            temps
        } else {
            BTreeMap::new()
        }
    } else {
        BTreeMap::new()
    };
    enrich_throttle_and_board(transport, &mut snapshot);
    let cores = if include_per_core {
        decode_core_samples(hw, version, &raw)
    } else {
        Vec::new()
    };
    Ok((snapshot, cores))
}

fn enrich_throttle_and_board(transport: &dyn SmuTransport, snapshot: &mut TelemetrySnapshot) {
    let fmax_effective_mhz = snapshot
        .throttle
        .as_ref()
        .and_then(|t| t.fmax_effective_mhz);
    let (prochot_raw, htc_raw) = transport.read_throttle_smn();
    let pstate = transport.read_pstate_msr();
    let clocks = transport.read_cpufreq_clocks();

    snapshot.throttle = build_throttle_snapshot(
        prochot_raw,
        htc_raw,
        pstate,
        clocks,
        LimitReadings {
            ppt_value_w: snapshot.ppt_value_w,
            ppt_limit_w: snapshot.ppt_limit_w,
            tdc_value_a: snapshot.tdc_value_a,
            tdc_limit_a: snapshot.tdc_limit_a,
            edc_value_a: snapshot.edc_value_a,
            edc_limit_a: snapshot.edc_limit_a,
            tctl_value_c: snapshot.tctl_value_c,
            tctl_limit_c: snapshot.tctl_limit_c,
            stapm_value_w: snapshot.stapm_value_w,
            stapm_limit_w: snapshot.stapm_limit_w,
            fmax_effective_mhz,
        },
    );
    snapshot.board_sensors = transport.read_board_sensors();
}

/// Best-effort read-only RSMU Queue 3 query (`0x40` `get_cpu_temp_max`) on Cyan Skillfish
/// (AMD BC-250, firmware `88.6.0`). Returns `None` cleanly if RSMU is unavailable or denied
/// (e.g. unprivileged on `ryzen_smu < 0.3.5`).
pub(crate) fn read_cyan_skillfish_tctl_limit_c(
    transport: &dyn SmuTransport,
    has_rsmu: bool,
    verify_rsp: Option<u32>,
) -> Option<f32> {
    if !has_rsmu {
        return None;
    }
    let resp = transport
        .send_command(Mailbox::Rsmu, 0x40, [0; 6], verify_rsp)
        .ok()?;
    if !resp.effective_status().is_ok() {
        return None;
    }
    let temp_c = resp.args[0];
    if (40..=105).contains(&temp_c) {
        Some(temp_c as f32)
    } else {
        None
    }
}

/// Build a [`TelemetrySnapshot`] (and optional per-core [`CoreMetricsSample`]s) for
/// Cyan Skillfish / AMD BC-250 from unprivileged `amdgpu` `gpu_metrics v2.2` + `hwmon`.
///
/// Prefers `amdgpu` hwmon `PPT` (in µW) over `gpu_metrics_v2_2.average_socket_power`
/// (`u16` mW, which wraps above 65.535 W on unlocked 8-core parts under load).
pub fn decode_cyan_skillfish_telemetry(
    apu: &crate::hw::hwmon::AmdgpuApuTelemetry,
    ccd_count: u32,
    ccd_hwmon: BTreeMap<u32, f32>,
    include_per_core: bool,
) -> (TelemetrySnapshot, Vec<CoreMetricsSample>) {
    let v2 = apu.gpu_metrics.as_ref().and_then(|s| s.v2.as_ref());
    let (table_version, table_size) = match apu.gpu_metrics.as_ref() {
        Some(s) => (
            ((s.header.format_revision as u32) << 16) | (s.header.content_revision as u32),
            s.byte_len,
        ),
        None => (0, 0),
    };

    let ppt_value_w = apu.amdgpu_ppt_w.or_else(|| {
        v2.and_then(|m| m.average_socket_power_mw)
            .map(|mw| mw as f32 / 1000.0)
    });
    let tctl_value_c = apu
        .k10temp_tctl_c
        .or_else(|| v2.and_then(|m| m.temperature_soc_c));

    let mut ccd_temps_c = if ccd_count > 1 && ccd_hwmon.len() > 1 {
        ccd_hwmon
    } else {
        BTreeMap::new()
    };
    if ccd_count > 1 && ccd_temps_c.is_empty() {
        if let Some(m) = v2 {
            let l3_temps: BTreeMap<u32, f32> = m
                .temperature_l3_c
                .iter()
                .enumerate()
                .filter_map(|(i, t)| t.map(|val| (i as u32 + 1, val)))
                .collect();
            if l3_temps.len() > 1 {
                ccd_temps_c = l3_temps;
            }
        }
    }

    let fclk_mhz = v2
        .and_then(|m| m.current_fclk_mhz.or(m.average_fclk_mhz))
        .filter(|&c| c > 0)
        .map(f32::from);
    let uclk_mhz = v2
        .and_then(|m| m.current_uclk_mhz.or(m.average_uclk_mhz))
        .filter(|&c| c > 0)
        .map(f32::from);
    // In Linux `cyan_skillfish_ppt.c`, `current_uclk` and `current_fclk` are populated
    // from `metrics.Current.MemclkFrequency`.
    let mclk_mhz = uclk_mhz;

    let snapshot = TelemetrySnapshot {
        codename: Codename::CyanSkillfish,
        table_version,
        table_size,
        ppt_limit_w: None,
        ppt_value_w,
        tdc_limit_a: None,
        tdc_value_a: None,
        edc_limit_a: None,
        edc_value_a: None,
        tctl_limit_c: None,
        tctl_value_c,
        ccd_temps_c,
        stapm_limit_w: None,
        stapm_value_w: None,
        slow_limit_w: None,
        slow_value_w: None,
        apu_slow_limit_w: None,
        apu_slow_value_w: None,
        tdc_soc_limit_a: None,
        tdc_soc_value_a: None,
        edc_soc_limit_a: None,
        edc_soc_value_a: None,
        apu_skin_temp_limit_c: None,
        apu_skin_temp_value_c: None,
        dgpu_skin_temp_limit_c: None,
        dgpu_skin_temp_value_c: None,
        fclk_mhz,
        uclk_mhz,
        mclk_mhz,
        vddcr_soc_v: apu.amdgpu_vddnb_v,
        vddcr_misc_v: None,
        cldo_vddp_v: None,
        cldo_vddg_iod_v: None,
        cldo_vddg_ccd_v: None,
        vcore_v: None,
        soc_power_w: None,
        throttle: None,
        board_sensors: None,
    };

    let cores = if include_per_core {
        v2.map(|m| {
            let slots = m
                .current_coreclk_mhz
                .len()
                .max(m.temperature_core_c.len())
                .max(m.average_core_power_mw.len());
            (0..slots)
                .filter_map(|i| {
                    let clock_mhz = m
                        .current_coreclk_mhz
                        .get(i)
                        .copied()
                        .flatten()
                        .map(f32::from);
                    let temperature_c = m.temperature_core_c.get(i).copied().flatten();
                    let power_w = m
                        .average_core_power_mw
                        .get(i)
                        .copied()
                        .flatten()
                        .map(|mw| mw as f32 / 1000.0);
                    if clock_mhz.is_none() && temperature_c.is_none() && power_w.is_none() {
                        return None;
                    }
                    Some(CoreMetricsSample {
                        core: i as u32,
                        clock_mhz,
                        effective_clock_mhz: None,
                        temperature_c,
                        voltage_v: None,
                        power_w,
                        c0_percent: None,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
    } else {
        Vec::new()
    };

    (snapshot, cores)
}

struct CoreArrayLayout {
    expected_size: usize,
    ccd_count: u32,
    clock_ghz_offset: Option<usize>,
    effective_clock_ghz_offset: Option<usize>,
    temperature_c_offset: Option<usize>,
    voltage_v_offset: Option<usize>,
    power_w_offset: Option<usize>,
    c0_percent_offset: Option<usize>,
}

fn core_array_layout_for(codename: Codename, version: u32) -> Option<CoreArrayLayout> {
    match (codename, version) {
        // ryzen_smu v0.3.0 userspace/monitor_cpu.c, pm_table_0x620205, verified on a 9950X.
        (Codename::GraniteRidge, 0x0062_0205) => Some(CoreArrayLayout {
            expected_size: 0x994,
            ccd_count: 2,
            clock_ghz_offset: Some(349 * 4),
            effective_clock_ghz_offset: None,
            temperature_c_offset: Some(333 * 4),
            voltage_v_offset: Some(317 * 4),
            power_w_offset: Some(365 * 4),
            c0_percent_offset: None,
        }),
        // Verified live on Threadripper PRO 9995WX (12 CCDs / 96 cores, SMU 115.46.0,
        // PM table 0x00730C04, GitHub issue #23). Unverified voltage/power slots stay None.
        (Codename::ShimadaPeak, 0x0073_0C04) => Some(CoreArrayLayout {
            expected_size: 0x23A4,
            ccd_count: 12,
            clock_ghz_offset: Some(0x0AB4),
            effective_clock_ghz_offset: Some(0x0C34),
            temperature_c_offset: Some(0x0934),
            voltage_v_offset: None,
            power_w_offset: None,
            c0_percent_offset: Some(0x0DB4),
        }),
        _ => None,
    }
}

fn is_full_ccd_topology(topology: &crate::hw::topology::CpuTopology, ccds: u32) -> bool {
    let expected_cores = (ccds as usize) * 8;
    topology.complete
        && topology.ccd_count == ccds
        && topology.physical_cores == expected_cores
        && topology.cores.len() == expected_cores
        && topology
            .cores
            .iter()
            .enumerate()
            .all(|(i, core)| core.ccd as usize == i / 8 && core.core_in_ccd as usize == i % 8)
}

fn decode_core_samples(hw: &HardwareContext, version: u32, raw: &[u8]) -> Vec<CoreMetricsSample> {
    let Some(layout) = core_array_layout_for(hw.codename, version) else {
        return Vec::new();
    };
    // Harvested CCDs cannot be mapped to fixed firmware slots from core counts alone.
    if raw.len() != layout.expected_size || !is_full_ccd_topology(&hw.topology, layout.ccd_count) {
        return Vec::new();
    }
    hw.topology
        .cores
        .iter()
        .enumerate()
        .map(|(slot, core)| {
            let read = |base: Option<usize>, min, max| {
                read_f32_sane(raw, base.and_then(|b| b.checked_add(slot * 4)), min, max)
            };
            CoreMetricsSample {
                core: core.index,
                clock_mhz: read(layout.clock_ghz_offset, 0.0, 10.0).map(|ghz| ghz * 1000.0),
                effective_clock_mhz: read(layout.effective_clock_ghz_offset, 0.0, 10.0)
                    .map(|ghz| ghz * 1000.0),
                temperature_c: read(layout.temperature_c_offset, -40.0, 200.0),
                voltage_v: read(layout.voltage_v_offset, 0.0, 3.0),
                power_w: read(layout.power_w_offset, 0.0, 2000.0),
                c0_percent: read(layout.c0_percent_offset, 0.0, 100.5),
            }
        })
        .collect()
}

/// Dump raw PM table bytes to `out_path` (for offline reverse-engineering / bug reports).
///
/// Checks the payload against the driver's safe sysfs limit and any positive
/// reported size before opening the output.
pub fn dump_raw_pm_table(transport: &dyn SmuTransport, out_path: &Path) -> Result<usize> {
    let info = transport.read_info()?;
    let max_size = crate::hw::identity::max_safe_pm_table_size_for(&info.drv_version);
    let expected_size = info.pm_table_size.unwrap_or_default();
    if expected_size > max_size {
        return Err(Error::PmTableTooLarge {
            size: expected_size,
        });
    }
    let raw = transport.read_pm_table()?;
    let size = raw.len();
    if size > max_size {
        return Err(Error::PmTableTooLarge { size });
    }
    if size == 0 || (expected_size != 0 && size != expected_size) {
        let kind = if size <= expected_size {
            std::io::ErrorKind::UnexpectedEof
        } else {
            std::io::ErrorKind::InvalidData
        };
        let detail = if expected_size == 0 {
            "PM table returned no bytes".into()
        } else {
            format!("expected {expected_size} bytes, got {size}")
        };
        return Err(map_io_err(
            Path::new("pm_table"),
            std::io::Error::new(kind, detail),
        ));
    }
    std::fs::write(out_path, &raw).map_err(|source| map_io_err(out_path, source))?;
    Ok(size)
}
