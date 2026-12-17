use crate::hw::identity::HardwareContext;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::Command;

/// Human-readable decoded summary of a Linux AMD Machine Check / EDAC log entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodedMce {
    pub reporting_cpu: Option<u32>,
    pub bank: Option<u32>,
    pub subsystem: String,
    pub severity: String,
    pub hint: String,
    pub cpu0_polling_note: bool,
    /// True for uncore / shared subsystems (UMC/DRAM, Data Fabric / Infinity Fabric, SMU, EDAC)
    /// that do NOT belong to a single CPU core and should never be attributed to Core 0.
    #[serde(default)]
    pub is_non_core: bool,
}

/// Core vs. uncore attribution result derived from MCE kernel logs and sysfs counters.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MceAttribution {
    /// Physical core indices positively identified as having core-level MCEs.
    pub core_indices: BTreeSet<u32>,
    /// Human-readable summaries for non-core (UMC/DRAM, Data Fabric/FCLK, SMU, EDAC) MCEs.
    pub uncore_events: Vec<String>,
    /// True if an MCE occurred but neither a specific core nor an uncore bank could be identified.
    pub unattributed: bool,
}

impl DecodedMce {
    pub fn summary_line(&self) -> String {
        let mut parts = Vec::new();
        if let Some(bank) = self.bank {
            parts.push(format!("Bank {bank} ({})", self.subsystem));
        } else {
            parts.push(self.subsystem.clone());
        }
        parts.push(self.severity.clone());
        if let Some(cpu) = self.reporting_cpu {
            parts.push(format!("logged on CPU {cpu}"));
        }
        let mut line = format!("{} — {}", parts.join(" · "), self.hint);
        if self.cpu0_polling_note {
            line.push_str(
                " (Note: Linux commonly logs non-core UMC/DF errors on CPU 0 as the polling CPU, not necessarily Core 0.)",
            );
        }
        line
    }
}

/// Parse and decode AMD MCA / EDAC kernel log lines into user-friendly explanations.
pub fn decode_mce_lines(lines: &[String]) -> Vec<DecodedMce> {
    let mut out = Vec::new();
    let mut current_cpu: Option<u32> = None;
    let mut current_bank: Option<u32> = None;
    let mut current_status: Option<u64> = None;
    let mut current_ipid: Option<u64> = None;

    let mut current_text_hint: Option<(&'static str, &'static str, bool)> = None;

    let flush = |out: &mut Vec<DecodedMce>,
                 cpu: &mut Option<u32>,
                 bank: &mut Option<u32>,
                 status: &mut Option<u64>,
                 ipid: &mut Option<u64>,
                 text_hint: &mut Option<(&'static str, &'static str, bool)>| {
        if bank.is_some() || ipid.is_some() || status.is_some() || text_hint.is_some() {
            out.push(build_decoded_mce(*cpu, *bank, *status, *ipid, *text_hint));
        }
        *cpu = None;
        *bank = None;
        *status = None;
        *ipid = None;
        *text_hint = None;
    };

    for raw in lines {
        let lower = raw.to_ascii_lowercase();
        if lower.contains("edac ") && (lower.contains(" ce ") || lower.contains(" ue ")) {
            flush(
                &mut out,
                &mut current_cpu,
                &mut current_bank,
                &mut current_status,
                &mut current_ipid,
                &mut current_text_hint,
            );
            let is_ue = lower.contains(" ue ");
            out.push(DecodedMce {
                reporting_cpu: extract_cpu_id(raw),
                bank: None,
                subsystem: "EDAC / Memory Controller".into(),
                severity: if is_ue {
                    "Uncorrected (UE)".into()
                } else {
                    "Corrected (CE)".into()
                },
                hint: "DRAM / memory bus error — check RAM timings, DIMM voltage, or FCLK/MCLK stability.".into(),
                cpu0_polling_note: false,
                is_non_core: true,
            });
            continue;
        }

        let line_cpu = extract_cpu_id(raw);
        let (line_bank, line_status) = extract_bank_and_status(raw);
        let line_ipid = extract_hex_after(raw, "IPID");
        let line_text_hint = classify_text_subsystem(&lower);

        if line_bank.is_some() && (current_bank.is_some() || current_ipid.is_some()) {
            flush(
                &mut out,
                &mut current_cpu,
                &mut current_bank,
                &mut current_status,
                &mut current_ipid,
                &mut current_text_hint,
            );
        }
        if let Some(c) = line_cpu {
            current_cpu = Some(c);
        }
        if let Some(b) = line_bank {
            current_bank = Some(b);
            if let Some(st) = line_status {
                current_status = Some(st);
            }
        }
        if let Some(id) = line_ipid {
            current_ipid = Some(id);
        }
        if let Some(hint) = line_text_hint {
            current_text_hint = Some(hint);
        }
    }
    flush(
        &mut out,
        &mut current_cpu,
        &mut current_bank,
        &mut current_status,
        &mut current_ipid,
        &mut current_text_hint,
    );
    out
}

fn classify_text_subsystem(lower: &str) -> Option<(&'static str, &'static str, bool)> {
    if lower.contains("unified memory controller") || lower.contains("dram ecc") {
        Some((
            "UMC / Memory Controller",
            "DRAM / memory controller error — check RAM timings, DIMM voltage, or FCLK/MCLK stability.",
            true,
        ))
    } else if lower.contains("data fabric")
        || lower.contains("coherent slave")
        || lower.contains("coherent master")
        || lower.contains("infinity fabric")
        || lower.contains("cake")
        || lower.contains("power, interrupts, etc")
    {
        Some((
            "Data Fabric / Infinity Fabric",
            "Infinity Fabric / interconnect error — check FCLK, VDDCR_SOC, or VDDG voltage.",
            true,
        ))
    } else {
        None
    }
}

fn build_decoded_mce(
    reporting_cpu: Option<u32>,
    bank: Option<u32>,
    status: Option<u64>,
    ipid: Option<u64>,
    text_hint: Option<(&'static str, &'static str, bool)>,
) -> DecodedMce {
    let hw_id = ipid.map(|v| ((v >> 32) & 0x0FFF) as u16);
    let (subsystem, hint, is_non_core) = match hw_id {
        Some(0x096) => (
            "UMC / Memory Controller",
            "DRAM / memory controller error — check RAM timings, DIMM voltage, or FCLK/MCLK stability.",
            true,
        ),
        Some(0x02E) => (
            "Data Fabric / Infinity Fabric",
            "Infinity Fabric / interconnect error — check FCLK, VDDCR_SOC, or VDDG voltage.",
            true,
        ),
        Some(0x001) => (
            "SMU / Power Management",
            "SMU / firmware power-management error — check BIOS / PBO / undervolt stability.",
            true,
        ),
        _ => match bank {
            Some(0) => (
                "LS / Load-Store Unit",
                "Core load/store error — often unstable Curve Optimizer undervolt on that core.",
                false,
            ),
            Some(1) => (
                "IF / Instruction Fetch",
                "Core instruction-fetch error — often unstable Curve Optimizer undervolt on that core.",
                false,
            ),
            Some(2) => (
                "L2 Cache",
                "Core L2 cache error — often unstable Curve Optimizer undervolt or cache voltage.",
                false,
            ),
            Some(3) => (
                "DE / Decode Unit",
                "Core decode error — often unstable Curve Optimizer undervolt on that core.",
                false,
            ),
            Some(5) => (
                "EX / Execution Unit",
                "Core execution-unit error — classic sign of too-aggressive Curve Optimizer undervolt.",
                false,
            ),
            Some(6) => (
                "FP / Floating-Point Unit",
                "Core FP/SIMD error — often unstable Curve Optimizer undervolt under heavy AVX/FP load.",
                false,
            ),
            Some(7..=14) => (
                "L3 Cache",
                "L3 cache error — check Curve Optimizer undervolt or CCD/Vcore stability.",
                false,
            ),
            Some(15..=18) => (
                "UMC / Memory Controller",
                "DRAM / memory controller error — check RAM timings, DIMM voltage, or FCLK/MCLK stability.",
                true,
            ),
            Some(19..=22) => (
                "Data Fabric / Infinity Fabric",
                "Infinity Fabric / interconnect error — check FCLK, VDDCR_SOC, or VDDG voltage.",
                true,
            ),
            _ => text_hint.unwrap_or((
                "AMD MCA Hardware Error",
                "Hardware Machine Check recorded — check Curve Optimizer, FCLK/SoC, or DRAM stability.",
                false,
            )),
        },
    };

    let severity = match status {
        Some(st) if (st & (1u64 << 61)) != 0 => "Uncorrected (UC)".to_string(),
        Some(_) => "Corrected (CE)".to_string(),
        None => "MCE".to_string(),
    };

    DecodedMce {
        reporting_cpu,
        bank,
        subsystem: subsystem.into(),
        severity,
        hint: hint.into(),
        cpu0_polling_note: is_non_core && reporting_cpu == Some(0),
        is_non_core,
    }
}

/// Extract a Linux logical CPU number from either `CPU 5` (`mce_print_record`)
/// or `CPU:5` (`edac_mce_amd` / `amd_decode_mce`).
fn extract_cpu_id(s: &str) -> Option<u32> {
    extract_decimal_after(s, "CPU ").or_else(|| extract_decimal_after(s, "CPU:"))
}

/// Extract `(bank, status)` from either `Bank 5: bea0000000000108` (`mce_print_record`)
/// or `MC5_STATUS[...]: 0x9c2040000000011b` (`edac_mce_amd`).
fn extract_bank_and_status(s: &str) -> (Option<u32>, Option<u64>) {
    if let Some(bank) = extract_decimal_after(s, "Bank ") {
        return (Some(bank), extract_bank_status(s));
    }
    if let Some(idx) = s.find("MC") {
        let rest = &s[idx + 2..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() && rest[digits.len()..].starts_with("_STATUS") {
            if let Ok(bank) = digits.parse::<u32>() {
                let status = rest[digits.len() + 7..]
                    .find(':')
                    .and_then(|colon| parse_hex_prefix(&rest[digits.len() + 7 + colon + 1..], 8));
                return (Some(bank), status);
            }
        }
    }
    (None, None)
}

fn parse_hex_prefix(raw: &str, min_digits: usize) -> Option<u64> {
    let after = raw.trim_start();
    let after = after
        .strip_prefix("0x")
        .or_else(|| after.strip_prefix("0X"))
        .unwrap_or(after);
    let hex: String = after
        .chars()
        .take_while(|c| c.is_ascii_hexdigit())
        .collect();
    if hex.len() < min_digits {
        return None;
    }
    u64::from_str_radix(&hex, 16).ok()
}

fn extract_decimal_after(s: &str, needle: &str) -> Option<u32> {
    let idx = s.find(needle)?;
    let rest = s[idx + needle.len()..].trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

fn extract_hex_after(s: &str, needle: &str) -> Option<u64> {
    let idx = s.find(needle)?;
    let rest = &s[idx + needle.len()..];
    let rest = rest.strip_prefix(':').unwrap_or(rest);
    if !rest.starts_with(char::is_whitespace) && !rest.starts_with("0x") && !rest.starts_with("0X")
    {
        return None;
    }
    parse_hex_prefix(rest, 1)
}

fn extract_bank_status(s: &str) -> Option<u64> {
    let idx = s.find("Bank ")?;
    let rest = &s[idx + 5..];
    let colon = rest.find(':')?;
    parse_hex_prefix(&rest[colon + 1..], 8)
}

/// Attribute newly observed MCEs into specific physical cores vs. uncore/FCLK/DRAM events.
///
/// Non-core banks (UMC/DRAM, Data Fabric / Infinity Fabric, SMU, EDAC) are never blamed on Core 0
/// even when Linux polls them on logical CPU 0.
pub fn attribute_mce_errors(
    hw: &HardwareContext,
    before: &MceCounters,
    after: &MceCounters,
    new_lines: &[String],
) -> MceAttribution {
    let mut attr = MceAttribution::default();

    for d in decode_mce_lines(new_lines) {
        if d.is_non_core {
            let summary = d.summary_line();
            if !attr.uncore_events.contains(&summary) {
                attr.uncore_events.push(summary);
            }
        } else if let Some(cpu) = d.reporting_cpu {
            if let Some(core_idx) = super::system::physical_core_for_cpu(hw, cpu) {
                attr.core_indices.insert(core_idx);
            }
        }
    }

    for (&cpu, &after_cnt) in &after.per_cpu_core_errors {
        let before_cnt = before.per_cpu_core_errors.get(&cpu).copied().unwrap_or(0);
        if after_cnt > before_cnt {
            if let Some(core_idx) = super::system::physical_core_for_cpu(hw, cpu) {
                attr.core_indices.insert(core_idx);
            }
        }
    }

    if after.non_core_errors > before.non_core_errors && attr.uncore_events.is_empty() {
        attr.uncore_events.push(
            "Uncore / UMC / Data Fabric MCE (sysfs threshold/EDAC counter) — check FCLK, SoC, or DRAM stability.".into(),
        );
    }

    let ce = after
        .corrected_errors
        .saturating_sub(before.corrected_errors);
    let ue = after
        .uncorrected_errors
        .saturating_sub(before.uncorrected_errors);
    if (ce > 0 || ue > 0 || !new_lines.is_empty())
        && attr.core_indices.is_empty()
        && attr.uncore_events.is_empty()
    {
        attr.unattributed = true;
    }

    attr
}

/// Snapshot of Linux hardware Machine Check / EDAC counters and kernel error lines.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MceCounters {
    /// Sum of corrected error counts from `machinecheck` threshold blocks and EDAC `ce_count`.
    pub corrected_errors: u64,
    /// Sum of uncorrected error counts from EDAC `ue_count`.
    pub uncorrected_errors: u64,
    /// Per-logical-CPU core-level threshold error counts (AMD MCA banks 0..=14).
    #[serde(default)]
    pub per_cpu_core_errors: BTreeMap<u32, u64>,
    /// Non-core / uncore threshold error counts (AMD MCA banks >= 15 + EDAC CE/UE).
    #[serde(default)]
    pub non_core_errors: u64,
    /// Matching MCE / WHEA / Hardware Error lines from `dmesg` or `journalctl -k`.
    pub dmesg_mce_lines: Vec<String>,
    /// Whether `dmesg` or `journalctl -k` was readable in this execution context.
    pub dmesg_readable: bool,
}

/// Extract MCE / WHEA / Hardware Error lines from kernel log text.
pub fn extract_mce_lines(log: &str) -> Vec<String> {
    log.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && is_mce_log_line(line))
        .map(str::to_string)
        .collect()
}

fn is_mce_log_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("mce:")
        || lower.contains("hardware error")
        || lower.contains("whea")
        || lower.contains("machine check")
}

/// Compute newly appended MCE log lines between a `before` and `after` snapshot.
///
/// Uses longest suffix-prefix overlap so both normal appends, repeated identical
/// MCE lines, and sliding kernel ring-buffer windows (e.g. `journalctl -n 200`)
/// are handled accurately.
pub fn diff_mce_lines(before: &[String], after: &[String]) -> Vec<String> {
    if after.is_empty() {
        return Vec::new();
    }
    if before.is_empty() {
        return after.to_vec();
    }
    let max_overlap = before.len().min(after.len());
    for overlap in (1..=max_overlap).rev() {
        let before_start = before.len() - overlap;
        if let (Some(b_tail), Some(a_head)) = (before.get(before_start..), after.get(..overlap)) {
            if b_tail == a_head {
                return after
                    .get(overlap..)
                    .map(<[String]>::to_vec)
                    .unwrap_or_default();
            }
        }
    }
    after.to_vec()
}

/// Lightweight sysfs-only snapshot of `(corrected_errors, uncorrected_errors)` without
/// spawning `dmesg`/`journalctl`, suitable for fast mid-run polling.
pub(super) fn read_live_mce_sysfs_counts() -> (u64, u64) {
    read_mce_sysfs_counters(
        Path::new("/sys/devices/system/machinecheck"),
        Path::new("/sys/devices/system/edac/mc"),
    )
}

/// Snapshot Linux MCE / EDAC sysfs counters and kernel log MCE lines (best-effort).
pub fn read_mce_counters() -> MceCounters {
    let (corrected_errors, uncorrected_errors, per_cpu_core_errors, non_core_errors) =
        read_mce_sysfs_counters_detailed(
            Path::new("/sys/devices/system/machinecheck"),
            Path::new("/sys/devices/system/edac/mc"),
        );
    let (dmesg_readable, dmesg_mce_lines) = read_kernel_mce_log();

    MceCounters {
        corrected_errors,
        uncorrected_errors,
        per_cpu_core_errors,
        non_core_errors,
        dmesg_mce_lines,
        dmesg_readable,
    }
}

pub(super) fn read_mce_sysfs_counters(machinecheck_root: &Path, edac_mc_root: &Path) -> (u64, u64) {
    let (ce, ue, _, _) = read_mce_sysfs_counters_detailed(machinecheck_root, edac_mc_root);
    (ce, ue)
}

pub(super) fn read_mce_sysfs_counters_detailed(
    machinecheck_root: &Path,
    edac_mc_root: &Path,
) -> (u64, u64, BTreeMap<u32, u64>, u64) {
    let mut corrected = 0u64;
    let mut uncorrected = 0u64;
    let mut per_cpu_core: BTreeMap<u32, u64> = BTreeMap::new();
    let mut non_core = 0u64;

    if let Ok(entries) = fs::read_dir(machinecheck_root) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let s = name.to_string_lossy();
            let Some(cpu_str) = s.strip_prefix("machinecheck") else {
                continue;
            };
            let cpu_id = cpu_str.parse::<u32>().ok();
            if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                let mut core_cnt = 0u64;
                let mut uncore_cnt = 0u64;
                collect_machinecheck_error_counts(
                    &entry.path(),
                    0,
                    None,
                    &mut core_cnt,
                    &mut uncore_cnt,
                );
                corrected = corrected
                    .saturating_add(core_cnt)
                    .saturating_add(uncore_cnt);
                non_core = non_core.saturating_add(uncore_cnt);
                if let Some(cpu) = cpu_id {
                    if core_cnt > 0 {
                        *per_cpu_core.entry(cpu).or_insert(0) += core_cnt;
                    }
                }
            }
        }
    }

    if let Ok(entries) = fs::read_dir(edac_mc_root) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let s = name.to_string_lossy();
            let Some(rest) = s.strip_prefix("mc") else {
                continue;
            };
            if rest.parse::<u32>().is_err() {
                continue;
            }
            let path = entry.path();
            if let Some(ce) = read_u64_file(&path.join("ce_count")) {
                corrected = corrected.saturating_add(ce);
                non_core = non_core.saturating_add(ce);
            }
            if let Some(ue) = read_u64_file(&path.join("ue_count")) {
                uncorrected = uncorrected.saturating_add(ue);
                non_core = non_core.saturating_add(ue);
            }
        }
    }

    (corrected, uncorrected, per_cpu_core, non_core)
}

/// Recursively scan real subdirectories (never following symlinks) under a
/// `machinecheck<N>` directory up to depth 3 for AMD threshold `error_count` files,
/// separating core banks (`0..=14`) from uncore banks (`>= 15`).
fn collect_machinecheck_error_counts(
    dir: &Path,
    depth: usize,
    bank: Option<u32>,
    core_total: &mut u64,
    uncore_total: &mut u64,
) {
    if depth > 3 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if ft.is_dir() {
            if name_str == "power" {
                continue;
            }
            let next_bank = name_str
                .strip_prefix("threshold_bank")
                .and_then(|s| s.parse::<u32>().ok())
                .or(bank);
            collect_machinecheck_error_counts(
                &entry.path(),
                depth + 1,
                next_bank,
                core_total,
                uncore_total,
            );
        } else if ft.is_file() && (name_str == "error_count" || name_str == "ce_count") {
            if let Some(val) = read_u64_file(&entry.path()) {
                if bank.is_some_and(|b| b >= 15) {
                    *uncore_total = uncore_total.saturating_add(val);
                } else {
                    *core_total = core_total.saturating_add(val);
                }
            }
        }
    }
}

fn read_u64_file(path: &Path) -> Option<u64> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16).ok()
    } else {
        trimmed.parse::<u64>().ok()
    }
}

fn read_kernel_mce_log() -> (bool, Vec<String>) {
    if let Ok(output) = Command::new("dmesg")
        .args(["-T", "--level=warn,err,crit,alert,emerg"])
        .output()
    {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            return (true, extract_mce_lines(&text));
        }
    }

    if let Ok(output) = Command::new("journalctl")
        .args(["-k", "-b", "-p", "warning", "--no-pager", "-n", "200"])
        .output()
    {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            return (true, extract_mce_lines(&text));
        }
    }

    (false, Vec::new())
}
