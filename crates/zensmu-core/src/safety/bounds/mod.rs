//! Human-friendly unit and spec parsers plus safe hardware range validators.

use crate::error::{Error, Result, NO_VERIFIED_CAPABILITY_PROFILE};
use crate::hw::profiles::{capabilities_for, CoBounds};
use crate::types::{Codename, TempBand};

// --- iGPU Curve Optimizer bounds ---
pub const IGPU_CO_MIN: i32 = -30;
pub const IGPU_CO_MAX: i32 = 30;
pub const IGPU_CO_SOFT_MIN: i32 = -25;

// --- Curve Shaper bounds (Zen 5) ---
pub const SHAPER_MIN: i32 = -50;
pub const SHAPER_MAX: i32 = 30;
pub const SHAPER_SOFT_MIN: i32 = -35;

// --- PBO limit bounds ---
// Hard ceilings accommodate BIOS "Motherboard/Unlimited" PBO profiles (e.g. PPT=1000W)
// so snapshots and rollbacks never fail, while conservative soft ceilings still require `--allow-extreme`.
pub const PPT_MIN_W: u32 = 10;
pub const PPT_MAX_W: u32 = 1000;
pub const PPT_SOFT_MAX_W: u32 = 230;

pub const TDC_MIN_A: u32 = 10;
pub const TDC_MAX_A: u32 = 500;
pub const TDC_SOFT_MAX_A: u32 = 180;

pub const EDC_MIN_A: u32 = 10;
pub const EDC_MAX_A: u32 = 500;
pub const EDC_SOFT_MAX_A: u32 = 240;

// Thermal throttle limits (Tctl / TjMax):
// - Desktop CPUs: hard safety ceiling of 95°C (never overridden by `--allow-extreme`).
// - Mobile APUs (e.g. Ryzen 5000H/6000H/7040H/8040H/AI 300 with 100–105°C TjMax):
//   conservative soft ceiling of 95°C, hard ceiling of 105°C (`--allow-extreme` or snapshot restore).
pub const TCTL_MIN_C: u32 = 40;
pub const TCTL_MAX_C: u32 = 95;
pub const TCTL_SOFT_MAX_C: u32 = 95;
pub const APU_TCTL_MAX_C: u32 = 105;
/// Cyan Skillfish / AMD BC-250 (`0x8B` `set_cpu_max_temperature`) stock ceiling is `100°C`.
pub const CYAN_SKILLFISH_TCTL_MAX_C: u32 = 100;

pub const PBO_SCALAR_MIN: u32 = 1;
pub const PBO_SCALAR_MAX: u32 = 10;
pub const PBO_SCALAR_SOFT_MAX: u32 = 4;

pub const FMAX_MIN_MHZ: u32 = 2000;
pub const FMAX_MAX_MHZ: u32 = 6500;
pub const FMAX_SOFT_MAX_MHZ: u32 = 6200;
pub const FMAX_SOFT_DELTA_MHZ: u32 = 200;

// --- APU DPTC limit bounds ---
// Hard ceiling accommodates OEM "unlimited / EC-governed" mobile profiles (e.g. Ryzen 9 6900HX
// factory STAPM/Fast PPT = 204W, Slow PPT = 170W, GitHub issue #24) so snapshots, rollbacks,
// and `persist save` never fail, while conservative soft ceilings still require `--allow-extreme`.
pub const APU_POWER_MIN_W: u32 = 5;
pub const APU_POWER_MAX_W: u32 = 500;
pub const APU_POWER_SOFT_MAX_W: u32 = 100;
pub const APU_FAST_POWER_SOFT_MAX_W: u32 = 120;
/// Conservative soft ceiling for sustained/slow limits (STAPM / Slow PPT) on Dragon Range HX (16-core dual-CCD).
pub const DRAGON_RANGE_APU_POWER_SOFT_MAX_W: u32 = 150;

/// Fast PPT and PBO PPT address the same register on an APU.
#[derive(Clone, Copy, Debug)]
pub struct PptLimits {
    pub min_w: u32,
    pub max_w: u32,
    pub soft_max_w: u32,
}

const DESKTOP_PPT: PptLimits = PptLimits {
    min_w: PPT_MIN_W,
    max_w: PPT_MAX_W,
    soft_max_w: PPT_SOFT_MAX_W,
};
const APU_FAST_PPT: PptLimits = PptLimits {
    min_w: APU_POWER_MIN_W,
    max_w: APU_POWER_MAX_W,
    soft_max_w: APU_FAST_POWER_SOFT_MAX_W,
};

pub fn ppt_limits_for(codename: Codename) -> PptLimits {
    if codename.is_apu() {
        APU_FAST_PPT
    } else {
        DESKTOP_PPT
    }
}

/// A batch can specify both names for Fast PPT only if they request the same limit.
pub fn validate_ppt_aliases(codename: Codename, ppt: Option<u32>, fast: Option<u32>) -> Result<()> {
    if (codename.is_apu() || codename == Codename::Raphael)
        && matches!((ppt, fast), (Some(ppt), Some(fast)) if ppt != fast)
    {
        return Err(Error::InvalidInput(
            "pbo.ppt_w and apu.fast_w must agree on an APU".into(),
        ));
    }
    Ok(())
}

impl PptLimits {
    pub fn validate(self, field: &str, watts: u32, allow_extreme: bool) -> Result<()> {
        validate_u32_with_soft_max(
            field,
            watts,
            self.min_w,
            self.max_w,
            self.soft_max_w,
            "W",
            allow_extreme,
        )
    }
}

pub const APU_TIME_MIN_S: u32 = 1;
pub const APU_TIME_MAX_S: u32 = 600;

pub const APU_SOC_TDC_MIN_A: u32 = 5;
pub const APU_SOC_TDC_MAX_A: u32 = 100;
pub const APU_SOC_TDC_SOFT_MAX_A: u32 = 60;

pub const APU_SOC_EDC_MIN_A: u32 = 5;
pub const APU_SOC_EDC_MAX_A: u32 = 150;
pub const APU_SOC_EDC_SOFT_MAX_A: u32 = 90;

pub const SKIN_TEMP_MIN_C: u32 = 30;
pub const SKIN_TEMP_MAX_C: u32 = 105;
pub const SKIN_TEMP_SOFT_MAX_C: u32 = 80;

const REASON_GT_ZERO: &str = "must be greater than zero";
const REASON_OVERFLOW: &str = "numeric overflow";

fn invalid_value_err(kind: &str, original: &str, reason: &str) -> Error {
    Error::InvalidInput(format!("invalid {kind} value '{original}': {reason}"))
}

fn positive_u32_from_u64(val: u64, original: &str, kind: &str) -> Result<u32> {
    if val == 0 {
        return Err(invalid_value_err(kind, original, REASON_GT_ZERO));
    }
    u32::try_from(val).map_err(|_| invalid_value_err(kind, original, "exceeds maximum u32 range"))
}

/// Parse a positive unsigned integer with no leading sign or non-digit characters.
fn parse_strict_u64(num_str: &str, original: &str, kind: &str) -> Result<u64> {
    let trimmed = num_str.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid_value_err(
            kind,
            original,
            "expected a positive integer",
        ));
    }
    trimmed
        .parse::<u64>()
        .map_err(|_| invalid_value_err(kind, original, REASON_OVERFLOW))
}

fn parse_milli_or_base_unit(
    s: &str,
    kind: &str,
    milli_suffix: &str,
    milli_label: &str,
    base_suffix: char,
    base_label: &str,
) -> Result<u32> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidInput(format!("{kind} value cannot be empty")));
    }

    let lower = trimmed.to_ascii_lowercase();
    let value_u64 = if let Some(num_part) = lower.strip_suffix(milli_suffix) {
        let milli = parse_strict_u64(num_part, s, kind)?;
        if milli < 1000 {
            return Err(invalid_value_err(
                kind,
                s,
                &format!("{milli_label} value must be at least 1000{base_label}"),
            ));
        }
        milli
            .checked_add(500)
            .ok_or_else(|| invalid_value_err(kind, s, REASON_OVERFLOW))?
            / 1000
    } else if let Some(num_part) = lower.strip_suffix(base_suffix) {
        parse_strict_u64(num_part, s, kind)?
    } else {
        parse_strict_u64(trimmed, s, kind)?
    };

    positive_u32_from_u64(value_u64, s, kind)
}

/// Parse a positive wattage value.
///
/// Accepts `"88"`, `"88W"`, `"88w"`, `"88000mW"`, `"88000mw"` (optional space before unit).
/// Rejects zero, negative values, non-numeric inputs, overflow, and milliwatt values `< 1000mW`.
pub fn parse_watts(s: &str) -> Result<u32> {
    parse_milli_or_base_unit(s, "wattage", "mw", "milliwatt", 'w', "mW (1W)")
}

/// Parse a positive current value in amperes.
///
/// Accepts `"75"`, `"75A"`, `"75a"`, `"75000mA"`, `"75000ma"` (optional space before unit).
/// Rejects zero, negative values, non-numeric inputs, overflow, and milliamp values `< 1000mA`.
pub fn parse_amps(s: &str) -> Result<u32> {
    parse_milli_or_base_unit(s, "current", "ma", "milliamp", 'a', "mA (1A)")
}

/// Parse a positive temperature value in degrees Celsius.
///
/// Accepts `"85"`, `"85C"`, `"85c"`, `"85°C"`, `"85°c"`.
/// Rejects zero, negative values, non-numeric inputs, and overflow.
pub fn parse_celsius(s: &str) -> Result<u32> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidInput(
            "temperature value cannot be empty".into(),
        ));
    }

    let num_part = trimmed
        .strip_suffix("°C")
        .or_else(|| trimmed.strip_suffix("°c"))
        .or_else(|| trimmed.strip_suffix('C'))
        .or_else(|| trimmed.strip_suffix('c'))
        .unwrap_or(trimmed);

    let temp_u64 = parse_strict_u64(num_part, s, "temperature")?;
    positive_u32_from_u64(temp_u64, s, "temperature")
}

/// Parse a positive frequency value in MHz.
///
/// Accepts `"5550"`, `"5550MHz"`, `"5550mhz"`, `"5.55GHz"`, `"5.55ghz"`.
/// Rejects zero, negative values, non-numeric inputs, NaN/Inf, and overflow.
pub fn parse_mhz(s: &str) -> Result<u32> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidInput(
            "frequency value cannot be empty".into(),
        ));
    }

    let lower = trimmed.to_ascii_lowercase();
    if let Some(num_part) = lower.strip_suffix("ghz") {
        let num_str = num_part.trim();
        if num_str.is_empty()
            || num_str.starts_with('-')
            || num_str.starts_with('+')
            || !num_str.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            || num_str.bytes().filter(|&b| b == b'.').count() > 1
        {
            return Err(invalid_value_err(
                "frequency",
                s,
                "expected positive number before GHz",
            ));
        }

        let ghz: f64 = num_str
            .parse()
            .map_err(|_| Error::InvalidInput(format!("invalid frequency value '{s}'")))?;
        if !ghz.is_finite() || ghz <= 0.0 {
            return Err(invalid_value_err("frequency", s, REASON_GT_ZERO));
        }

        let mhz_f = (ghz * 1000.0).round();
        if !mhz_f.is_finite() || mhz_f < 1.0 || mhz_f > u32::MAX as f64 {
            return Err(invalid_value_err("frequency", s, "out of u32 MHz range"));
        }
        return Ok(mhz_f as u32);
    }

    let num_part = lower.strip_suffix("mhz").unwrap_or(trimmed);
    let mhz_u64 = parse_strict_u64(num_part, s, "frequency")?;
    positive_u32_from_u64(mhz_u64, s, "frequency")
}

/// Parse per-core Curve Optimizer assignment specs into `(core_index, margin)` pairs.
///
/// Supported formats:
/// - Single core: `"0=-25"`
/// - Inclusive core range: `"2..7=-20"`, `"2..=7=-20"`, `"2-7=-20"`
/// - Core list with shared margin: `"0,2,4=-15"`
/// - Multiple clauses separated by `,` or `;`: `"0=-25,1=-20,2..7=-15"` or `"0,2=-25;1,3=-20"`
///
/// Validates every `core_index < max_cores`.
pub fn parse_core_assignments(spec: &str, max_cores: usize) -> Result<Vec<(u32, i32)>> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidInput(
            "core assignment specification cannot be empty".into(),
        ));
    }
    if max_cores == 0 {
        return Err(Error::InvalidInput(
            "cannot assign cores when max_cores is 0".into(),
        ));
    }

    let mut result = Vec::new();

    for clause in trimmed.split(';') {
        let clause = clause.trim();
        if clause.is_empty() {
            return Err(Error::InvalidInput(format!(
                "empty clause in core assignment spec '{spec}'"
            )));
        }

        let mut pending_targets: Vec<&str> = Vec::new();
        for token in clause.split(',') {
            let token = token.trim();
            if token.is_empty() {
                return Err(Error::InvalidInput(format!(
                    "empty item in core assignment spec '{spec}'"
                )));
            }

            if let Some((lhs, rhs)) = split_assignment(token)? {
                let lhs = lhs.trim();
                let rhs = rhs.trim();
                if lhs.is_empty() || rhs.is_empty() {
                    return Err(Error::InvalidInput(format!(
                        "invalid core assignment '{token}': expected <core>=<margin>"
                    )));
                }

                let margin: i32 = rhs.parse().map_err(|_| {
                    Error::InvalidInput(format!(
                        "invalid margin '{rhs}' in core assignment '{token}'"
                    ))
                })?;

                pending_targets.push(lhs);
                for target in pending_targets.drain(..) {
                    for core_idx in expand_core_target(target, max_cores)? {
                        result.push((core_idx, margin));
                    }
                }
            } else {
                pending_targets.push(token);
            }
        }

        if !pending_targets.is_empty() {
            return Err(Error::InvalidInput(format!(
                "missing '=<margin>' for core target(s) '{}' in '{spec}'",
                pending_targets.join(",")
            )));
        }
    }

    if result.is_empty() {
        return Err(Error::InvalidInput(format!(
            "no core assignments found in '{spec}'"
        )));
    }

    Ok(result)
}

fn split_assignment(token: &str) -> Result<Option<(&str, &str)>> {
    let bytes = token.as_bytes();
    let mut eq_pos = None;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'=' {
            let is_inclusive_range = i >= 2 && &bytes[i - 2..i] == b"..";
            if !is_inclusive_range {
                if eq_pos.is_some() {
                    return Err(Error::InvalidInput(format!(
                        "invalid core assignment '{token}': multiple '=' characters"
                    )));
                }
                eq_pos = Some(i);
            }
        }
    }
    Ok(eq_pos.map(|i| (&token[..i], &token[i + 1..])))
}

/// Expand a single core index or inclusive core range (`"0"`, `"2..7"`, `"2..=7"`, `"2-7"`),
/// validating every index `< max_cores`.
pub fn expand_core_target(target: &str, max_cores: usize) -> Result<Vec<u32>> {
    let target = target.trim();
    let range_parts = if let Some((a, b)) = target.split_once("..=") {
        Some((a, b))
    } else if let Some((a, b)) = target.split_once("..") {
        Some((a, b))
    } else {
        target.split_once('-')
    };

    if let Some((start_s, end_s)) = range_parts {
        let start = parse_core_index(start_s, max_cores)?;
        let end = parse_core_index(end_s, max_cores)?;
        if start > end {
            return Err(Error::InvalidInput(format!(
                "invalid core range '{target}': start {start} > end {end}"
            )));
        }
        Ok((start..=end).collect())
    } else {
        let idx = parse_core_index(target, max_cores)?;
        Ok(vec![idx])
    }
}

/// Parse a non-negative physical core index and validate it is `< max_cores`.
pub fn parse_core_index(s: &str, max_cores: usize) -> Result<u32> {
    let trimmed = s.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Error::InvalidInput(format!(
            "invalid core index '{s}': expected non-negative integer"
        )));
    }
    let idx: u32 = trimmed
        .parse()
        .map_err(|_| Error::InvalidInput(format!("invalid core index '{s}': numeric overflow")))?;
    if (idx as usize) >= max_cores {
        return Err(Error::OutOfBounds {
            field: "core_index".into(),
            value: idx.to_string(),
            bounds: format!("0..{max_cores}"),
        });
    }
    Ok(idx)
}

/// Parse Curve Shaper temperature-band assignments.
///
/// Accepts `"low=-10,med=-15,high=-5"` or `"all=-10"` (case-insensitive; `"medium"` is also accepted).
/// Later entries override earlier entries for the same band (e.g. `"all=-10,high=-5"`).
pub fn parse_shaper_temps(spec: &str) -> Result<Vec<(TempBand, i32)>> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidInput(
            "curve shaper temperature spec cannot be empty".into(),
        ));
    }

    let mut entries: Vec<(TempBand, i32)> = Vec::new();

    for part in trimmed.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(Error::InvalidInput(format!(
                "empty item in curve shaper temperature spec '{spec}'"
            )));
        }
        let Some((band_raw, margin_raw)) = part.split_once('=') else {
            return Err(Error::InvalidInput(format!(
                "invalid curve shaper item '{part}': expected <low|med|high|all>=<margin>"
            )));
        };
        if margin_raw.contains('=') {
            return Err(Error::InvalidInput(format!(
                "invalid curve shaper item '{part}': multiple '=' characters"
            )));
        }

        let band_str = band_raw.trim();
        let margin_str = margin_raw.trim();
        let margin: i32 = margin_str.parse().map_err(|_| {
            Error::InvalidInput(format!(
                "invalid curve shaper margin '{margin_str}' in '{part}'"
            ))
        })?;

        if band_str.eq_ignore_ascii_case("all") {
            for band in TempBand::ALL {
                upsert_temp_band(&mut entries, band, margin);
            }
        } else if let Some(band) = TempBand::parse(band_str) {
            upsert_temp_band(&mut entries, band, margin);
        } else {
            return Err(Error::InvalidInput(format!(
                "unknown temperature band '{band_str}' in '{part}' (expected low, med, high, or all)"
            )));
        }
    }

    Ok(entries)
}

fn upsert_temp_band(entries: &mut Vec<(TempBand, i32)>, band: TempBand, margin: i32) {
    if let Some((_, existing)) = entries.iter_mut().find(|(b, _)| *b == band) {
        *existing = margin;
    } else {
        entries.push((band, margin));
    }
}

/// Parse a positive duration into milliseconds.
///
/// Accepts `"500ms"`, `"30"`, `"30s"`, `"1m"`, `"1h"` (case-insensitive).
/// Rejects zero, negative values, non-numeric inputs, and overflow.
pub fn parse_duration_ms(s: &str) -> Result<u64> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidInput("duration value cannot be empty".into()));
    }

    let lower = trimmed.to_ascii_lowercase();
    let (num_part, multiplier): (&str, u64) = if let Some(n) = lower.strip_suffix("ms") {
        (n, 1)
    } else if let Some(n) = lower.strip_suffix('s') {
        (n, 1_000)
    } else if let Some(n) = lower.strip_suffix('m') {
        (n, 60_000)
    } else if let Some(n) = lower.strip_suffix('h') {
        (n, 3_600_000)
    } else {
        (trimmed, 1_000)
    };

    let raw = parse_strict_u64(num_part, s, "duration")?;
    if raw == 0 {
        return Err(invalid_value_err("duration", s, REASON_GT_ZERO));
    }

    raw.checked_mul(multiplier)
        .ok_or_else(|| invalid_value_err("duration", s, REASON_OVERFLOW))
}

/// Parse a positive duration into whole seconds (minimum 1 second for sub-second values like `"500ms"`).
///
/// Accepts `"30"`, `"30s"`, `"1m"`, `"500ms"`, `"1h"`.
pub fn parse_duration_secs(s: &str) -> Result<u64> {
    let ms = parse_duration_ms(s)?;
    Ok(ms.div_ceil(1_000).max(1))
}

// ============================================================================
// Safe hardware range validators
// ============================================================================

/// Validate a Curve Optimizer margin against explicit generation `CoBounds`.
pub fn validate_co_margin(
    field: &str,
    margin: i32,
    bounds: CoBounds,
    allow_extreme: bool,
) -> Result<()> {
    if margin < bounds.min || margin > bounds.max {
        return Err(Error::OutOfBounds {
            field: field.to_string(),
            value: margin.to_string(),
            bounds: format!("{}..={}", bounds.min, bounds.max),
        });
    }
    if !allow_extreme && margin < bounds.soft_min {
        return Err(Error::ExtremeValueBlocked {
            field: field.to_string(),
            value: margin.to_string(),
            threshold: format!(">= {}", bounds.soft_min),
        });
    }
    Ok(())
}

/// Validate a Curve Optimizer margin for a given `Codename`.
pub fn validate_co_margin_for_codename(
    field: &str,
    margin: i32,
    codename: Codename,
    allow_extreme: bool,
) -> Result<()> {
    let caps = capabilities_for(codename).ok_or_else(|| Error::UnsupportedCpu {
        codename: codename.to_string(),
        detail: NO_VERIFIED_CAPABILITY_PROFILE.into(),
    })?;
    let bounds = caps.co_bounds.ok_or_else(|| Error::UnsupportedCapability {
        capability: "curve_optimizer",
        codename: codename.to_string(),
    })?;
    validate_co_margin(field, margin, bounds, allow_extreme)
}

/// Validate an iGPU Curve Optimizer margin (`-30..=30`, conservative soft limit `>= -25`).
pub fn validate_igpu_co_margin(field: &str, margin: i32, allow_extreme: bool) -> Result<()> {
    validate_co_margin(
        field,
        margin,
        CoBounds {
            min: IGPU_CO_MIN,
            max: IGPU_CO_MAX,
            soft_min: IGPU_CO_SOFT_MIN,
        },
        allow_extreme,
    )
}

/// Validate a Zen 5 Curve Shaper margin (`-50..=30`, conservative soft limit `>= -35`).
pub fn validate_shaper_margin(field: &str, margin: i32, allow_extreme: bool) -> Result<()> {
    validate_co_margin(
        field,
        margin,
        CoBounds {
            min: SHAPER_MIN,
            max: SHAPER_MAX,
            soft_min: SHAPER_SOFT_MIN,
        },
        allow_extreme,
    )
}

/// Validate PBO Package Power Tracking (PPT) limit in watts.
pub fn validate_ppt_watts(watts: u32, allow_extreme: bool) -> Result<()> {
    DESKTOP_PPT.validate("pbo.ppt_w", watts, allow_extreme)
}

/// Validate PBO Thermal Design Current (TDC) limit in amps.
pub fn validate_tdc_amps(amps: u32, allow_extreme: bool) -> Result<()> {
    validate_u32_with_soft_max(
        "pbo.tdc_a",
        amps,
        TDC_MIN_A,
        TDC_MAX_A,
        TDC_SOFT_MAX_A,
        "A",
        allow_extreme,
    )
}

/// Validate PBO Electrical Design Current (EDC) limit in amps.
pub fn validate_edc_amps(amps: u32, allow_extreme: bool) -> Result<()> {
    validate_u32_with_soft_max(
        "pbo.edc_a",
        amps,
        EDC_MIN_A,
        EDC_MAX_A,
        EDC_SOFT_MAX_A,
        "A",
        allow_extreme,
    )
}

/// Return the hard maximum Tctl/TjMax thermal ceiling in °C for a given CPU codename
/// (`95°C` on desktop CPUs, `100°C` on Cyan Skillfish / BC-250, `105°C` on mobile APUs
/// whose factory TjMax is 100–105°C).
pub fn tctl_max_c_for(codename: Codename) -> u32 {
    if codename == Codename::CyanSkillfish {
        CYAN_SKILLFISH_TCTL_MAX_C
    } else if codename.is_apu() {
        APU_TCTL_MAX_C
    } else {
        TCTL_MAX_C
    }
}

/// Validate PBO thermal throttle limit (Tctl / TjMax) in degrees Celsius for desktop CPUs.
///
/// Hard ceiling is `95°C` (`TCTL_MAX_C`) and is never overridden by `allow_extreme`.
pub fn validate_tctl_celsius(temp_c: u32, _allow_extreme: bool) -> Result<()> {
    validate_u32_hard_range("pbo.tctl_c", temp_c, TCTL_MIN_C, TCTL_MAX_C, "°C")
}

/// Validate PBO thermal throttle limit (Tctl / TjMax) in degrees Celsius for a specific CPU codename.
///
/// - Desktop CPUs: hard ceiling `95°C` (never overridden by `allow_extreme`).
/// - Cyan Skillfish (AMD BC-250): conservative soft ceiling `95°C`, hard ceiling `100°C`
///   (matching stock firmware `88.6.0` `0x8B` max `100°C`).
/// - Mobile APUs (e.g. Cezanne 5800H with 100°C factory Tctl / 105°C TjMax): conservative soft
///   ceiling `95°C`, hard ceiling `105°C` (requires `allow_extreme` above `95°C`, allowing
///   snapshot restore and boot persistence on 100°C laptops).
pub fn validate_tctl_celsius_for(
    codename: Codename,
    temp_c: u32,
    allow_extreme: bool,
) -> Result<()> {
    if codename.is_apu() {
        validate_u32_with_soft_max(
            "pbo.tctl_c",
            temp_c,
            TCTL_MIN_C,
            tctl_max_c_for(codename),
            TCTL_SOFT_MAX_C,
            "°C",
            allow_extreme,
        )
    } else {
        validate_tctl_celsius(temp_c, false)
    }
}

/// Validate PBO scalar hard range (`1..=10`).
pub fn validate_pbo_scalar(scalar: u32) -> Result<()> {
    validate_u32_hard_range("pbo.scalar", scalar, PBO_SCALAR_MIN, PBO_SCALAR_MAX, "x")
}

/// Validate PBO scalar against hard range (`1..=10`) and soft limit (`<= 4x`).
pub fn validate_pbo_scalar_checked(scalar: u32, allow_extreme: bool) -> Result<()> {
    validate_u32_with_soft_max(
        "pbo.scalar",
        scalar,
        PBO_SCALAR_MIN,
        PBO_SCALAR_MAX,
        PBO_SCALAR_SOFT_MAX,
        "x",
        allow_extreme,
    )
}

/// A live Fmax baseline permits a +200 MHz increase. Use the offline soft
/// ceiling if the baseline is absent or outside the supported clock range.
pub fn fmax_soft_max_mhz(current: Option<u32>) -> u32 {
    current
        .filter(|value| (FMAX_MIN_MHZ..=FMAX_MAX_MHZ).contains(value))
        .map_or(FMAX_SOFT_MAX_MHZ, |value| {
            (value + FMAX_SOFT_DELTA_MHZ).min(FMAX_MAX_MHZ)
        })
}

/// Validate Fmax boost clock ceiling in MHz (hard range `2000..=6500` + offline soft ceiling `6200`).
pub fn validate_fmax_mhz(mhz: u32, allow_extreme: bool) -> Result<()> {
    validate_u32_with_soft_max(
        "pbo.fmax_mhz",
        mhz,
        FMAX_MIN_MHZ,
        FMAX_MAX_MHZ,
        FMAX_SOFT_MAX_MHZ,
        "MHz",
        allow_extreme,
    )
}

/// Validate Fmax boost clock ceiling hard range (`2000..=6500 MHz`), used when live
/// relative soft-delta (`current + 200 MHz`) checking is performed separately.
pub fn validate_fmax_hard_mhz(mhz: u32) -> Result<()> {
    validate_u32_hard_range("pbo.fmax_mhz", mhz, FMAX_MIN_MHZ, FMAX_MAX_MHZ, "MHz")
}

pub fn apu_power_soft_max_for(codename: Codename) -> u32 {
    if codename == Codename::Raphael {
        DRAGON_RANGE_APU_POWER_SOFT_MAX_W
    } else {
        APU_POWER_SOFT_MAX_W
    }
}

/// Validate an APU sustained/slow power limit (STAPM, Slow, APU Slow) in watts.
pub fn validate_apu_watts(field: &str, watts: u32, allow_extreme: bool) -> Result<()> {
    validate_u32_with_soft_max(
        field,
        watts,
        APU_POWER_MIN_W,
        APU_POWER_MAX_W,
        APU_POWER_SOFT_MAX_W,
        "W",
        allow_extreme,
    )
}

/// Codename-aware variant of [`validate_apu_watts`] accounting for high-wattage HX parts (Dragon Range).
pub fn validate_apu_watts_for(
    codename: Codename,
    field: &str,
    watts: u32,
    allow_extreme: bool,
) -> Result<()> {
    validate_u32_with_soft_max(
        field,
        watts,
        APU_POWER_MIN_W,
        APU_POWER_MAX_W,
        apu_power_soft_max_for(codename),
        "W",
        allow_extreme,
    )
}

/// Validate an APU Fast PPT power limit in watts (soft ceiling `120W`, hard ceiling `500W`).
pub fn validate_apu_fast_watts(field: &str, watts: u32, allow_extreme: bool) -> Result<()> {
    APU_FAST_PPT.validate(field, watts, allow_extreme)
}

/// Codename-aware variant of [`validate_apu_fast_watts`] aligning Fast PPT with `ppt_limits_for(codename)`.
pub fn validate_apu_fast_watts_for(
    codename: Codename,
    field: &str,
    watts: u32,
    allow_extreme: bool,
) -> Result<()> {
    validate_u32_with_soft_max(
        field,
        watts,
        APU_POWER_MIN_W,
        APU_POWER_MAX_W,
        ppt_limits_for(codename).soft_max_w,
        "W",
        allow_extreme,
    )
}

/// Validate an APU STAPM/Slow time constant in seconds (`1..=600s`).
pub fn validate_apu_time_secs(field: &str, secs: u32) -> Result<()> {
    validate_u32_hard_range(field, secs, APU_TIME_MIN_S, APU_TIME_MAX_S, "s")
}

/// Validate an APU SoC TDC current limit in amps (`5..=100A`, soft `<= 60A`).
pub fn validate_apu_soc_tdc_amps(field: &str, amps: u32, allow_extreme: bool) -> Result<()> {
    validate_u32_with_soft_max(
        field,
        amps,
        APU_SOC_TDC_MIN_A,
        APU_SOC_TDC_MAX_A,
        APU_SOC_TDC_SOFT_MAX_A,
        "A",
        allow_extreme,
    )
}

/// Validate an APU SoC EDC current limit in amps (`5..=150A`, soft `<= 90A`).
pub fn validate_apu_soc_edc_amps(field: &str, amps: u32, allow_extreme: bool) -> Result<()> {
    validate_u32_with_soft_max(
        field,
        amps,
        APU_SOC_EDC_MIN_A,
        APU_SOC_EDC_MAX_A,
        APU_SOC_EDC_SOFT_MAX_A,
        "A",
        allow_extreme,
    )
}

/// Validate an APU or dGPU skin temperature limit in degrees Celsius (`30..=105°C`, soft `<= 80°C`).
pub fn validate_skin_temp_celsius(field: &str, temp_c: u32, allow_extreme: bool) -> Result<()> {
    validate_u32_with_soft_max(
        field,
        temp_c,
        SKIN_TEMP_MIN_C,
        SKIN_TEMP_MAX_C,
        SKIN_TEMP_SOFT_MAX_C,
        "°C",
        allow_extreme,
    )
}

fn validate_u32_hard_range(field: &str, value: u32, min: u32, max: u32, unit: &str) -> Result<()> {
    if value < min || value > max {
        return Err(Error::OutOfBounds {
            field: field.to_string(),
            value: format!("{value}{unit}"),
            bounds: format!("{min}{unit}..={max}{unit}"),
        });
    }
    Ok(())
}

fn validate_u32_with_soft_max(
    field: &str,
    value: u32,
    min: u32,
    max: u32,
    soft_max: u32,
    unit: &str,
    allow_extreme: bool,
) -> Result<()> {
    validate_u32_hard_range(field, value, min, max, unit)?;
    if !allow_extreme && value > soft_max {
        return Err(Error::ExtremeValueBlocked {
            field: field.to_string(),
            value: format!("{value}{unit}"),
            threshold: format!("<= {soft_max}{unit}"),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests;
