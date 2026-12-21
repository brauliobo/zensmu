//! Memory timings, SMBIOS Type 17, SPD/EXPO/XMP, and ACPI AOD operations.

pub mod aod;
pub mod smbios;
pub mod spd;
pub mod umc;

use crate::error::{Error, Result};
use crate::hw::identity::HardwareContext;
use crate::ops::pm_table;
use crate::transport::SmuTransport;
use crate::types::{Mailbox, PlannedOp};
use serde::{Deserialize, Serialize};

pub use aod::{AodBounds, AodParameter, AodSnapshot, AodSummary};
pub use smbios::SmbiosMemorySlot;
pub use spd::{SpdModuleInfo, SpdTimingProfile};
pub use umc::{
    dram_label, overlaps_memclk_ratio, umc_editable_fields, DramType, DramTypeConfidence,
    UmcChannelTimings, UmcCsRefresh, UmcFieldLoc, UmcPstateSummary,
};

/// Memory clocks & IMC voltages cross-checked from SMU telemetry when readable.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MemoryClocksSnapshot {
    pub mclk_mhz: Option<f32>,
    pub uclk_mhz: Option<f32>,
    pub fclk_mhz: Option<f32>,
    pub mem_uclk_ratio: Option<String>,
    pub vddcr_soc_v: Option<f32>,
    pub vddcr_misc_v: Option<f32>,
    pub cldo_vddp_v: Option<f32>,
    pub cldo_vddg_iod_v: Option<f32>,
    pub cldo_vddg_ccd_v: Option<f32>,
}

/// Unified snapshot of memory slots (SMBIOS + SPD), active UMC timings, clocks, and AOD state.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MemorySnapshot {
    pub total_installed_gb: u32,
    pub dram_type: Option<String>,
    pub clocks: MemoryClocksSnapshot,
    pub smbios_slots: Vec<SmbiosMemorySlot>,
    pub spd_modules: Vec<SpdModuleInfo>,
    pub umc_channels: Vec<UmcChannelTimings>,
    pub aod: Option<AodSnapshot>,
    pub aod_summary: AodSummary,
    /// When `Some`, named `--direct-smn` writes are refused for safety (e.g. unconfirmed
    /// `DramType`, channel mismatch, or SMBIOS/SPD layout conflict) so TUI/GUI hide named editors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_smn_named_blocked_reason: Option<String>,
    #[serde(default)]
    pub notes: Vec<String>,
}

/// Format a timing in clock cycles alongside its physical latency in nanoseconds
/// (e.g. `"30 (16.7 ns)"` at `1800 MHz`).
pub fn format_cycles_ns(cycles: u32, mclk_mhz: f32) -> String {
    if mclk_mhz > 10.0 {
        format!("{cycles} ({:.1} ns)", cycles as f32 * (1000.0 / mclk_mhz))
    } else {
        cycles.to_string()
    }
}

/// Format optional hardware metadata from an SPD module (`SPD Rev`, die density, DRAM/PMIC vendor, date, XMP rev).
pub fn format_spd_meta_line(m: &SpdModuleInfo) -> Option<String> {
    let mut meta = Vec::new();
    if let Some(ref rev) = m.spd_revision {
        meta.push(format!("SPD {rev}"));
    }
    if let Some(g) = m.die_density_gbit {
        meta.push(format!("{g} Gbit"));
    }
    if let Some(ref dv) = m.dram_vendor {
        meta.push(format!("DRAM {dv}"));
    }
    if let Some(ref pv) = m.pmic_vendor {
        meta.push(format!("PMIC {pv}"));
    }
    if let Some(ref dt) = m.mfg_date {
        meta.push(format!("Mfg {dt}"));
    }
    if let Some(ref xr) = m.xmp_revision {
        meta.push(format!("XMP {xr}"));
    }
    (!meta.is_empty()).then(|| meta.join(" · "))
}

/// Format a single SPD timing profile (`JEDEC` / `XMP` / `EXPO`) with timings, `tRFC1`, and voltages.
pub fn format_spd_profile_line(p: &SpdTimingProfile) -> String {
    let volts = match (p.vdd_v, p.vddq_v, p.vpp_v) {
        (Some(v), Some(q), Some(pp)) => format!(" @ {v:.2}/{q:.2}/{pp:.2}V"),
        (Some(v), _, _) => format!(" @ {v:.2}V"),
        _ => String::new(),
    };
    let trfc = p.trfc1.map(|v| format!(" · tRFC1 {v}")).unwrap_or_default();
    format!(
        "{:<30} {}-{}-{}-{}{trfc}{volts}",
        p.name, p.tcl, p.trcd, p.trp, p.tras
    )
}

/// Structured memory topology / scaling insight for calm, semantic CLI/TUI/GUI rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryTopologyNote {
    /// Short field label (`"Kits"` or `"Scaling"`).
    pub label: &'static str,
    /// Primary summary text (rendered in standard foreground).
    pub headline: String,
    /// Secondary detail text (rendered in subtle accent/muted).
    pub detail: String,
    /// True when the note highlights a noteworthy hardware state (e.g. mixed kits/PMICs).
    pub is_mixed: bool,
}

impl MemorySnapshot {
    /// Structured topology & scaling insights shared across CLI, TUI, and GUI:
    /// - Highlights mixed DIMM kits or mixed PMIC vendors across populated slots.
    /// - Explains 2DPC (4-DIMM) DDR5 clock/cycle scaling (why 40-40-40-77 @ 4800 -> 30-30-30-58 @ 3600).
    pub fn topology_insights(&self) -> Vec<MemoryTopologyNote> {
        let mut out = Vec::new();
        let populated: Vec<&SmbiosMemorySlot> = self
            .smbios_slots
            .iter()
            .filter(|s| s.is_populated())
            .collect();

        if !populated.is_empty() {
            let mut kit_variants: Vec<String> = Vec::new();
            for s in &populated {
                if s.part_number.is_empty() && s.pmic_vendor.is_none() {
                    continue;
                }
                let tag = match (&s.part_number[..], s.pmic_vendor.as_deref()) {
                    ("", Some(pmic)) => format!("PMIC {pmic}"),
                    (pn, Some(pmic)) => format!("{pn} (PMIC {pmic})"),
                    (pn, None) => pn.to_string(),
                };
                if !kit_variants.contains(&tag) {
                    kit_variants.push(tag);
                }
            }
            if kit_variants.len() > 1 {
                out.push(MemoryTopologyNote {
                    label: "Kits",
                    headline: "Mixed DIMM kits/PMICs".into(),
                    detail: kit_variants.join(" + "),
                    is_mixed: true,
                });
            }

            if let Some(ch0) = self.umc_channels.first() {
                if populated.len() >= 2 {
                    let ranks = populated
                        .first()
                        .and_then(|s| s.rank)
                        .map(|r| format!("{r}R"))
                        .unwrap_or_else(|| "DIMM".into());
                    let dpc = if populated.len() >= 4 { "2DPC" } else { "1DPC" };
                    let mut detail =
                        format!("{} MT/s · MCLK {:.0} MHz", ch0.data_rate_mts, ch0.mclk_mhz);
                    if ch0.mclk_mhz > 10.0 {
                        let cl_ns = ch0.tcl as f32 * (1000.0 / ch0.mclk_mhz);
                        detail.push_str(&format!(
                            " · Primary {}-{}-{}-{} (tCL {cl_ns:.1} ns)",
                            ch0.tcl, ch0.trcd_rd, ch0.trp, ch0.tras
                        ));
                    }
                    out.push(MemoryTopologyNote {
                        label: "DIMMs",
                        headline: format!(
                            "{}×{ranks} {} ({dpc})",
                            populated.len(),
                            ch0.dram_type.as_str()
                        ),
                        detail,
                        is_mixed: false,
                    });
                }
            }
        }
        out
    }

    /// Return `(column_label, profile)` for the Memory Timings reference column:
    /// - Uses the exact factory SPD JEDEC profile when SPD EEPROMs are readable.
    /// - Otherwise, for DDR5 running below 4800 MT/s (e.g. 2DPC 3600 MT/s), computes
    ///   equivalent 4800 MT/s cycle counts at the same physical nanosecond latency (`"Ref @ 4800"`).
    pub fn reference_profile(&self) -> Option<(String, SpdTimingProfile)> {
        if let Some(p) = self.spd_modules.first().and_then(|m| m.profiles.first()) {
            return Some(("Stock (JEDEC)".into(), p.clone()));
        }
        let ch0 = self.umc_channels.first()?;
        if ch0.dram_type == DramType::Ddr5
            && ch0.data_rate_mts > 0
            && ch0.data_rate_mts < 4800
            && ch0.mclk_mhz > 10.0
        {
            let inv = 4800.0 / ch0.data_rate_mts as f32;
            let scale = |v: u32| (v as f32 * inv).round() as u32;
            return Some((
                "Ref @ 4800".into(),
                SpdTimingProfile {
                    name: "Ref @ 4800 MT/s".into(),
                    data_rate_mts: 4800,
                    mclk_mhz: 2400.0,
                    vdd_v: None,
                    vddq_v: None,
                    vpp_v: None,
                    tcl: scale(ch0.tcl),
                    trcd: scale(ch0.trcd_rd),
                    trp: scale(ch0.trp),
                    tras: scale(ch0.tras),
                    trc: (ch0.trc > 0).then(|| scale(ch0.trc)),
                    twr: (ch0.twr > 0).then(|| scale(ch0.twr)),
                    trfc1: (ch0.trfc1 > 0).then(|| scale(ch0.trfc1)),
                    trfc2: ch0.trfc2.map(scale),
                    trfc_sb_or_4: ch0.trfcsb_or_4.map(scale),
                },
            ));
        }
        None
    }

    /// Plain-text topology & scaling lines for CLI output.
    pub fn topology_notes(&self) -> Vec<String> {
        self.topology_insights()
            .into_iter()
            .map(|n| {
                if n.detail.is_empty() {
                    format!("{}: {}", n.label, n.headline)
                } else {
                    format!("{}: {} — {}", n.label, n.headline, n.detail)
                }
            })
            .collect()
    }
}

fn has_unbound_amd_fch_smbus() -> bool {
    let Ok(entries) = std::fs::read_dir("/sys/bus/pci/devices") else {
        return false;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let vendor = std::fs::read_to_string(p.join("vendor")).unwrap_or_default();
        let device = std::fs::read_to_string(p.join("device")).unwrap_or_default();
        if vendor.trim().eq_ignore_ascii_case("0x1022")
            && device.trim().eq_ignore_ascii_case("0x790b")
            && !p.join("driver").exists()
        {
            return true;
        }
    }
    false
}

fn label_ddr5_family(label: &str) -> Option<bool> {
    let up = label.to_ascii_uppercase();
    if up.contains("DDR5") {
        Some(true)
    } else if up.contains("DDR4") {
        Some(false)
    } else {
        None
    }
}

/// Validate that named `--direct-smn` writes can safely resolve UMC register bit layouts.
///
/// Requires:
/// - at least one populated UMC channel,
/// - every channel's `DramType` is [`DramTypeConfidence::Confirmed`],
/// - all populated channels decode to the same [`DramType`],
/// - readable SMBIOS Type 17 slots and SPD EEPROMs do not contradict the DDR4 vs. DDR5 layout.
pub fn validate_direct_smn_named_writes(
    umc_channels: &[UmcChannelTimings],
    smbios_slots: &[SmbiosMemorySlot],
    spd_modules: &[SpdModuleInfo],
) -> std::result::Result<DramType, String> {
    let Some(first) = umc_channels.first() else {
        return Err("no populated UMC channels detected".into());
    };
    for ch in umc_channels {
        if ch.dram_type_confidence != DramTypeConfidence::Confirmed {
            return Err(format!(
                "UMC{} DRAM type ({}) is unconfirmed (unknown DramType code or clock-word mismatch); \
                 refusing named --direct-smn writes to avoid corrupting register bits (raw 0xADDR writes remain allowed)",
                ch.channel,
                ch.dram_type.as_str()
            ));
        }
        if ch.dram_type != first.dram_type {
            return Err(format!(
                "UMC channels disagree on DRAM type (UMC{}={}, UMC{}={}); refusing named --direct-smn writes",
                first.channel,
                first.dram_type.as_str(),
                ch.channel,
                ch.dram_type.as_str()
            ));
        }
    }

    let expected_ddr5 = first.dram_type.is_ddr5_family();
    for slot in smbios_slots.iter().filter(|s| s.is_populated()) {
        if let Some(slot_ddr5) = label_ddr5_family(&slot.memory_type) {
            if slot_ddr5 != expected_ddr5 {
                return Err(format!(
                    "SMBIOS Type 17 reports '{}' while UMC decoded '{}'; \
                     refusing named --direct-smn writes due to layout conflict",
                    slot.memory_type,
                    first.dram_type.as_str()
                ));
            }
        }
    }
    for spd in spd_modules {
        if let Some(spd_ddr5) = label_ddr5_family(&spd.dram_type) {
            if spd_ddr5 != expected_ddr5 {
                return Err(format!(
                    "SPD EEPROM reports '{}' while UMC decoded '{}'; \
                     refusing named --direct-smn writes due to layout conflict",
                    spd.dram_type,
                    first.dram_type.as_str()
                ));
            }
        }
    }

    Ok(first.dram_type)
}

/// Request to edit memory timings or voltages via AOD WMI or experimental direct UMC SMN write.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySetRequest {
    /// Parameter `key=value` assignments resolved against AOD parameters (or UMC SMN fields/raw `0xADDR` with `direct_smn`).
    pub updates: Vec<(String, u32)>,
    /// Attempt direct UMC SMN register writes (`RYZEN_SMU_SMN_WRITE`) instead of AOD WMI.
    pub direct_smn: bool,
    /// Optional target UMC channel (`0..11`) for `--direct-smn` (default: all populated channels).
    #[serde(default)]
    pub channel: Option<u32>,
    /// Optional target Chip Select (`0..3`) for per-CS refresh registers in `--direct-smn` (default: all populated CS).
    #[serde(default)]
    pub cs: Option<u32>,
    /// Optional target UMC memory P-state (`0..3`) in `--direct-smn` (default: channel's current active P-state).
    #[serde(default)]
    pub pstate: Option<u32>,
}

/// Result summary for a `memory set` invocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySetResult {
    pub operations: Vec<PlannedOp>,
    pub reboot_recommended: bool,
    pub notes: Vec<String>,
}

/// Collect unified memory state: active UMC SMN timings, clocks, SMBIOS slots, SPD EEPROMs, and AOD.
pub fn read_memory(
    transport: &dyn SmuTransport,
    hw: Option<&HardwareContext>,
) -> Result<MemorySnapshot> {
    let mut notes = Vec::new();

    let smbios_slots = match transport.read_dmi_table() {
        Some(raw) => smbios::parse_smbios_type17(&raw),
        None => {
            notes.push(
                "SMBIOS Type 17 DMI table is root-only (run with `sudo zensmu memory` for DIMM slot info)."
                    .into(),
            );
            Vec::new()
        }
    };

    let total_installed_mb: u32 = smbios_slots
        .iter()
        .filter(|s| s.is_populated())
        .map(|s| s.size_mb)
        .sum();
    let total_installed_gb = total_installed_mb / 1024;

    let umc_channels = match umc::read_umc_channels(transport) {
        Ok(chs) => chs,
        Err(err) => {
            notes.push(format!("UMC SMN timing read unavailable: {err}"));
            Vec::new()
        }
    };

    let aod = match aod::read_aod_snapshot(transport) {
        Ok(snap) => snap,
        Err(err) => {
            notes.push(format!("ACPI AOD WMI read unavailable: {err}"));
            None
        }
    };
    let aod_summary = aod
        .as_ref()
        .map(|a| aod::summarize_aod(&a.parameters))
        .unwrap_or_default();

    // Decode SPD EEPROMs from Linux sysfs first (`spd5118` / `ee1004`), then fallback to AOD `AM07`.
    let mut spd_modules = Vec::new();
    for blob in transport.read_spd_eeproms() {
        if let Some(decoded) =
            spd::decode_spd_bytes(&blob.driver, &blob.device_name, &blob.bytes, blob.temp_c)
        {
            spd_modules.push(decoded);
        }
    }
    if spd_modules.is_empty() && aod.as_ref().is_some_and(|a| a.available) {
        for (slot, raw) in aod::read_aod_spd_blobs(transport) {
            if let Some(decoded) =
                spd::decode_spd_bytes("AOD AM07", &format!("Slot {slot}"), &raw, None)
            {
                spd_modules.push(decoded);
            }
        }
    }
    if spd_modules.is_empty() {
        let mut reason_parts = Vec::new();
        if has_unbound_amd_fch_smbus() {
            reason_parts.push(
                "AMD FCH SMBus (1022:790b) has no bound `i2c_piix4` driver (often caused by a BIOS ACPI resource conflict; kernel `acpi_enforce_resources=lax` or `ryzen_smu >= 0.4.2` AOD AM07 unlocks SPD)",
            );
        } else {
            reason_parts.push("kernel `spd5118`/`ee1004` not bound to any DIMM");
        }
        if aod.is_none() {
            reason_parts.push("ACPI AOD WMI (`AM07`) unavailable (requires `ryzen_smu >= 0.4.2`)");
        }
        notes.push(format!(
            "SPD EEPROMs unavailable ({}; SMBIOS Type 17 & UMC registers still decoded).",
            reason_parts.join("; ")
        ));
    }

    // PM table clocks & voltages when HW context is present
    let mut clocks = MemoryClocksSnapshot::default();
    if let Some(hw) = hw {
        if let Ok(t) = pm_table::read_telemetry(transport, hw) {
            clocks.mclk_mhz = t.mclk_mhz;
            clocks.uclk_mhz = t.uclk_mhz;
            clocks.fclk_mhz = t.fclk_mhz;
            clocks.vddcr_soc_v = t.vddcr_soc_v;
            clocks.vddcr_misc_v = t.vddcr_misc_v;
            clocks.cldo_vddp_v = t.cldo_vddp_v;
            clocks.cldo_vddg_iod_v = t.cldo_vddg_iod_v;
            clocks.cldo_vddg_ccd_v = t.cldo_vddg_ccd_v;
        }
    }
    if clocks.mclk_mhz.is_none() {
        clocks.mclk_mhz = umc_channels.first().map(|c| c.mclk_mhz);
    }
    if clocks.fclk_mhz.is_none() {
        if let Some(ref a) = aod {
            if let Some(fclk) = aod::find_aod_param(&a.parameters, "fclk") {
                if fclk.current > 0 {
                    clocks.fclk_mhz = Some(fclk.current as f32);
                }
            }
        }
    }
    if let (Some(mclk), Some(uclk)) = (clocks.mclk_mhz, clocks.uclk_mhz) {
        if mclk > 10.0 && uclk > 10.0 {
            let ratio = mclk / uclk;
            clocks.mem_uclk_ratio = Some(if (ratio - 1.0).abs() < 0.08 {
                "1:1".into()
            } else if (ratio - 2.0).abs() < 0.12 {
                "2:1".into()
            } else {
                format!("{ratio:.2}:1")
            });
        }
    }

    let dram_type = umc_channels
        .first()
        .map(|c| umc::dram_label(c.dram_type, c.data_rate_mts).to_string())
        .or_else(|| spd_modules.first().map(|s| s.dram_type.clone()))
        .or_else(|| {
            smbios_slots
                .iter()
                .find(|s| s.is_populated())
                .map(|s| s.memory_type.clone())
        });

    let direct_smn_named_blocked_reason = if umc_channels.is_empty() {
        None
    } else {
        validate_direct_smn_named_writes(&umc_channels, &smbios_slots, &spd_modules).err()
    };

    Ok(MemorySnapshot {
        total_installed_gb,
        dram_type,
        clocks,
        smbios_slots,
        spd_modules,
        umc_channels,
        aod,
        aod_summary,
        direct_smn_named_blocked_reason,
        notes,
    })
}

/// Plan and apply memory timing/voltage edits via AOD WMI or experimental direct UMC SMN write.
pub fn set_memory(
    transport: &dyn SmuTransport,
    req: &MemorySetRequest,
    dry_run: bool,
) -> Result<MemorySetResult> {
    if req.updates.is_empty() {
        return Err(Error::InvalidInput(
            "specify at least one memory parameter to change".into(),
        ));
    }

    if req.direct_smn {
        return set_memory_direct_smn(transport, req, dry_run);
    }
    if req.channel.is_some() || req.cs.is_some() || req.pstate.is_some() {
        return Err(Error::InvalidInput(
            "--channel, --cs, and --pstate targeting only apply with --direct-smn (ACPI AOD WMI firmware parameters are global)."
                .into(),
        ));
    }

    let aod_snap =
        aod::read_aod_snapshot(transport)?.ok_or_else(|| Error::UnsupportedCapability {
            capability: "aod_wmi",
            codename: "BIOS/driver".into(),
        })?;

    let mut resolved = Vec::with_capacity(req.updates.len());
    for (key, val) in &req.updates {
        let param = aod::find_aod_param(&aod_snap.parameters, key).ok_or_else(|| {
            Error::InvalidInput(format!(
                "AOD parameter '{key}' is not exposed by this BIOS (run `zensmu memory --json` to list available AOD parameters, or try `--direct-smn` for experimental SMN writes)"
            ))
        })?;
        resolved.push((param, *val));
    }

    let ops = aod::apply_aod_updates(transport, &aod_snap, &resolved, dry_run)?;
    let reboot_recommended = !dry_run && ops.iter().any(|op| op.readback_unavailable);
    let mut notes = Vec::new();
    if reboot_recommended {
        notes.push(
            "AOD WMI SMM command (AM05) succeeded, but ACPI/BIOS table values stayed unchanged; on desktop boards AGESA AOD either stages settings in NVRAM for next reboot/ABL training or firmware ignores live AOD writes."
                .into(),
        );
    }

    Ok(MemorySetResult {
        operations: ops,
        reboot_recommended,
        notes,
    })
}

fn parse_scoped_smn_key(mut raw: &str) -> (Option<u32>, Option<u32>, Option<u32>, &str) {
    let mut ch = None;
    let mut cs = None;
    let mut ps = None;
    while let Some((head, rest)) = raw.split_once(':') {
        let h = head.trim().to_ascii_lowercase();
        if let Some(num) = h.strip_prefix("umc") {
            if let Ok(v) = num.parse::<u32>() {
                ch = Some(v);
                raw = rest;
                continue;
            }
        }
        if let Some(num) = h.strip_prefix("cs") {
            if let Ok(v) = num.parse::<u32>() {
                cs = Some(v);
                raw = rest;
                continue;
            }
        }
        if let Some(num) = h.strip_prefix('p') {
            if let Ok(v) = num.parse::<u32>() {
                ps = Some(v);
                raw = rest;
                continue;
            }
        }
        break;
    }
    (ch, cs, ps, raw.trim())
}

fn set_memory_direct_smn(
    transport: &dyn SmuTransport,
    req: &MemorySetRequest,
    dry_run: bool,
) -> Result<MemorySetResult> {
    let channels = umc::read_umc_channels(transport)?;
    if channels.is_empty() {
        return Err(Error::UnsupportedCapability {
            capability: "umc_channels",
            codename: "host".into(),
        });
    }

    // Lazily validate named-write safety once only if the request contains any named field
    // (raw `0xADDR=value` writes do not depend on DramType and remain allowed).
    let mut verified_named_dram: Option<DramType> = None;

    let mut planned = Vec::new();
    let mut pending_writes = Vec::new();
    for (raw_key, val) in &req.updates {
        let (item_ch, item_cs, item_ps, key) = parse_scoped_smn_key(raw_key);
        let eff_ch = item_ch.or(req.channel);
        let eff_cs = item_cs.or(req.cs);
        let eff_ps = item_ps.or(req.pstate);

        if let Some(cs) = eff_cs {
            if cs >= 4 {
                return Err(Error::OutOfBounds {
                    field: "cs".into(),
                    value: cs.to_string(),
                    bounds: "0..=3".into(),
                });
            }
        }
        if let Some(ps) = eff_ps {
            if ps >= 4 {
                return Err(Error::OutOfBounds {
                    field: "pstate".into(),
                    value: ps.to_string(),
                    bounds: "0..=3".into(),
                });
            }
        }

        // Allow raw UMC SMN address writes (0x00050xxx / 0x00150xxx) for full hardware control
        if let Some(hex) = key.strip_prefix("0x").or_else(|| key.strip_prefix("0X")) {
            let addr = u32::from_str_radix(hex, 16)
                .map_err(|_| Error::InvalidInput(format!("invalid raw SMN hex address '{key}'")))?;
            let reg = addr & 0x000F_FFFF;
            let ch_idx = addr >> 20;
            if ch_idx >= umc::MAX_UMC_CHANNELS || !(0x50000..=0x50FFF).contains(&reg) {
                return Err(Error::OutOfBounds {
                    field: "raw_umc_smn_addr".into(),
                    value: format!("0x{addr:08X}"),
                    bounds: "UMC ch 0..11 offset 0x50000..=0x50FFF".into(),
                });
            }
            let cur_reg = transport.read_smn(addr)?;
            planned.push(PlannedOp {
                description: format!("Raw UMC SMN 0x{addr:08X}"),
                mailbox: Mailbox::Rsmu,
                opcode: 0x04,
                args: [addr, *val, 0, 0, 0, 0],
                current: Some(format!("0x{cur_reg:08X}")),
                target: format!("0x{val:08X}"),
                readback_unavailable: false,
                rollback_target: None,
            });
            pending_writes.push((addr, u32::MAX, 0u32, *val, *val));
            continue;
        }

        let dram = match verified_named_dram {
            Some(d) => d,
            None => {
                let smbios_slots = transport
                    .read_dmi_table()
                    .map(|raw| smbios::parse_smbios_type17(&raw))
                    .unwrap_or_default();
                let spd_modules: Vec<SpdModuleInfo> = transport
                    .read_spd_eeproms()
                    .into_iter()
                    .filter_map(|blob| {
                        spd::decode_spd_bytes(
                            &blob.driver,
                            &blob.device_name,
                            &blob.bytes,
                            blob.temp_c,
                        )
                    })
                    .collect();
                let d = validate_direct_smn_named_writes(&channels, &smbios_slots, &spd_modules)
                    .map_err(Error::InvalidInput)?;
                verified_named_dram = Some(d);
                d
            }
        };

        let target_channels: Vec<&UmcChannelTimings> = match eff_ch {
            Some(target_ch) => {
                let matched: Vec<_> = channels.iter().filter(|c| c.channel == target_ch).collect();
                if matched.is_empty() {
                    return Err(Error::InvalidInput(format!(
                        "UMC channel {target_ch} is not populated or readable on this host"
                    )));
                }
                matched
            }
            None => channels.iter().collect(),
        };

        let loc = umc::umc_field_loc(key, dram).ok_or_else(|| {
            Error::InvalidInput(format!(
                "unknown or unsupported UMC SMN timing field '{key}' for {}",
                dram.as_str()
            ))
        })?;
        if umc::overlaps_memclk_ratio(&loc, dram) {
            return Err(Error::InvalidInput(format!(
                "refusing named --direct-smn write to '{}': bitfield overlaps 0x50200 MEMCLK ratio bits",
                loc.canonical
            )));
        }
        let mask = if loc.width >= 32 {
            u32::MAX
        } else {
            ((1u32 << loc.width) - 1) << loc.lo
        };
        if *val > loc.max_val() {
            return Err(Error::OutOfBounds {
                field: loc.canonical.into(),
                value: val.to_string(),
                bounds: format!("0..={}", loc.max_val()),
            });
        }
        for ch in &target_channels {
            let ps = eff_ps.unwrap_or(ch.pstate);
            let ps_off = if loc.pstate_mapped && ps > 0 {
                ps * 0x100
            } else {
                0
            };
            let cs_targets: Vec<u32> = if loc.per_cs_stride {
                if let Some(explicit_cs) = eff_cs {
                    vec![explicit_cs]
                } else if ch.cs_timings.is_empty() {
                    vec![0]
                } else {
                    ch.cs_timings.iter().map(|c| c.cs).collect()
                }
            } else {
                vec![0]
            };

            for cs_idx in cs_targets {
                let cs_off = if loc.per_cs_stride { cs_idx * 4 } else { 0 };
                let addr = ch.base_addr | (loc.reg_offset + cs_off + ps_off);
                let cur_reg = transport.read_smn(addr)?;
                let cur_val = (cur_reg & mask) >> loc.lo;
                let next_reg = (cur_reg & !mask) | ((*val << loc.lo) & mask);
                let ch_letter = (b'A' + (ch.channel as u8 % 26)) as char;
                let scope = if loc.per_cs_stride {
                    format!(
                        "Ch {ch_letter} DIMM {} Rank {} (UMC{} CS{cs_idx} P{ps})",
                        cs_idx / 2,
                        cs_idx,
                        ch.channel
                    )
                } else if loc.pstate_mapped {
                    format!("Ch {ch_letter} (UMC{} P{ps})", ch.channel)
                } else {
                    format!("Ch {ch_letter} (UMC{})", ch.channel)
                };
                planned.push(PlannedOp {
                    description: format!("{scope} {} (SMN 0x{addr:08X})", loc.canonical),
                    mailbox: Mailbox::Rsmu,
                    opcode: 0x04, // TX_KIND_SMN_WRITE marker
                    args: [addr, next_reg, 0, 0, 0, 0],
                    current: Some(cur_val.to_string()),
                    target: val.to_string(),
                    readback_unavailable: false,
                    rollback_target: None,
                });
                pending_writes.push((addr, mask, loc.lo, *val, next_reg));
            }
        }
    }

    if dry_run {
        return Ok(MemorySetResult {
            operations: planned,
            reboot_recommended: false,
            notes: vec!["Experimental direct UMC SMN read-modify-write preview.".into()],
        });
    }

    let mut locked_count = 0usize;
    for (i, (addr, mask, lo, expected, next_reg)) in pending_writes.into_iter().enumerate() {
        transport.write_smn(addr, next_reg)?;
        let readback_reg = transport.read_smn(addr)?;
        let observed = (readback_reg & mask) >> lo;
        if observed != expected {
            planned[i].readback_unavailable = true;
            locked_count += 1;
        }
    }

    let mut notes = Vec::new();
    if locked_count > 0 {
        notes.push(format!(
            "{locked_count} of {} UMC SMN write(s) did not stick (hardware UMC registers are commonly write-locked by ABL after DRAM training).",
            planned.len()
        ));
    }

    Ok(MemorySetResult {
        operations: planned,
        reboot_recommended: false,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::SmuStatus;
    use crate::transport::{
        AodEvalOutput, AodEvalResult, AodPackageItem, DriverSysfsInfo, MailboxResponse,
        SpdEepromBlob,
    };
    use crate::types::SmuArgs;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    struct FullMockTransport {
        regs: Mutex<BTreeMap<u32, u32>>,
        lock_umc_writes: bool,
    }

    impl SmuTransport for FullMockTransport {
        fn read_info(&self) -> Result<DriverSysfsInfo> {
            Ok(DriverSysfsInfo {
                drv_version: "0.4.2".into(),
                smu_version: "98.83.0".into(),
                codename_id: 23,
                mp1_if_version: 2,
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
            _mailbox: Mailbox,
            _opcode: u32,
            _args: SmuArgs,
            _verify_rsp_smn_addr: Option<u32>,
        ) -> Result<MailboxResponse> {
            Ok(MailboxResponse {
                driver_status: SmuStatus::Ok,
                hw_status: Some(SmuStatus::Ok),
                args: [0; 6],
            })
        }
        fn read_smn(&self, addr: u32) -> Result<u32> {
            Ok(self
                .regs
                .lock()
                .unwrap()
                .get(&addr)
                .copied()
                .unwrap_or(u32::MAX))
        }
        fn write_smn(&self, addr: u32, value: u32) -> Result<()> {
            if !self.lock_umc_writes {
                self.regs.lock().unwrap().insert(addr, value);
            }
            Ok(())
        }
        fn aod_eval(&self, method_id: u32, arg0: u32, _arg1: u32) -> Result<Option<AodEvalResult>> {
            match method_id {
                aod::AOD_METHOD_GET_VER => Ok(Some(AodEvalResult {
                    status: 0,
                    output: AodEvalOutput::Int(1),
                })),
                aod::AOD_METHOD_OBID => Ok(Some(AodEvalResult {
                    status: 0,
                    output: AodEvalOutput::Package(vec![
                        AodPackageItem::Int(1),
                        AodPackageItem::Int(0x20002),
                        AodPackageItem::Int(1),
                        AodPackageItem::String("Set Tcl".into()),
                    ]),
                })),
                aod::AOD_METHOD_GET_RANGE if arg0 == 0x20002 => Ok(Some(AodEvalResult {
                    status: 0,
                    output: AodEvalOutput::Buffer(
                        [0x20002u32, 36, 22, 62, 2]
                            .into_iter()
                            .flat_map(|w| w.to_le_bytes())
                            .collect(),
                    ),
                })),
                aod::AOD_METHOD_SET_PARAM | aod::AOD_METHOD_CMD_BUFFER => Ok(Some(AodEvalResult {
                    status: 0,
                    output: AodEvalOutput::None,
                })),
                _ => Ok(None),
            }
        }
        fn read_spd_eeproms(&self) -> Vec<SpdEepromBlob> {
            Vec::new()
        }
    }

    #[test]
    fn direct_smn_reports_write_locked_umc_registers_honestly() {
        let mut regs = BTreeMap::new();
        regs.insert(0x50DF0, 0);
        regs.insert(0x50000, 1);
        regs.insert(0x50100, 1);
        regs.insert(0x50200, 0x0005_07D0);
        regs.insert(0x50230, 0x00C0_1E61);

        let t = FullMockTransport {
            regs: Mutex::new(regs),
            lock_umc_writes: true,
        };

        let snap = read_memory(&t, None).unwrap();
        assert_eq!(snap.umc_channels.len(), 1);
        assert_eq!(snap.umc_channels[0].trefi, 7777);

        let res = set_memory(
            &t,
            &MemorySetRequest {
                updates: vec![("trefi".into(), 65535)],
                direct_smn: true,
                ..Default::default()
            },
            false,
        )
        .unwrap();
        assert_eq!(res.operations.len(), 1);
        assert!(res.operations[0].readback_unavailable);
        assert!(!res.notes.is_empty());
    }

    #[test]
    fn direct_smn_refuses_named_writes_on_unconfirmed_dram_type_but_allows_raw_addr() {
        let mut regs = BTreeMap::new();
        regs.insert(0x50DF0, 0);
        regs.insert(0x50000, 1);
        regs.insert(0x50100, 0x8000_0305); // Unknown DramType code 5 -> Unconfirmed
        regs.insert(0x50200, 0x7A09_03E8);
        regs.insert(0x50230, 0x0030_0F42);

        let t = FullMockTransport {
            regs: Mutex::new(regs),
            lock_umc_writes: false,
        };

        let snap = read_memory(&t, None).unwrap();
        assert!(snap.direct_smn_named_blocked_reason.is_some());

        // Named write refused on both dry-run and live, leaving registers untouched.
        for dry_run in [true, false] {
            let err = set_memory(
                &t,
                &MemorySetRequest {
                    updates: vec![("gdm".into(), 1)],
                    direct_smn: true,
                    ..Default::default()
                },
                dry_run,
            )
            .unwrap_err();
            assert!(
                err.to_string().contains("unconfirmed"),
                "unexpected error: {err}"
            );
        }
        assert_eq!(t.read_smn(0x50200).unwrap(), 0x7A09_03E8);

        // Raw address write still works regardless of DramType confidence.
        let raw_res = set_memory(
            &t,
            &MemorySetRequest {
                updates: vec![("0x00050230".into(), 0x0030_0F50)],
                direct_smn: true,
                ..Default::default()
            },
            false,
        )
        .unwrap();
        assert_eq!(raw_res.operations.len(), 1);
        assert_eq!(t.read_smn(0x50230).unwrap(), 0x0030_0F50);
    }

    #[test]
    fn validate_direct_smn_named_writes_rejects_smbios_layout_conflict() {
        let mut regs = BTreeMap::new();
        regs.insert(0x50DF0, 0);
        regs.insert(0x50000, 1);
        regs.insert(0x50100, 0x8000_0701); // Confirmed DDR5
        regs.insert(0x50200, 0x0005_07D0);
        let t = FullMockTransport {
            regs: Mutex::new(regs),
            lock_umc_writes: false,
        };
        let channels = umc::read_umc_channels(&t).unwrap();
        let conflicting_slot = SmbiosMemorySlot {
            handle: 1,
            device_locator: "DIMM_A1".into(),
            bank_locator: String::new(),
            size_mb: 16384,
            memory_type: "DDR4".into(),
            type_detail: Vec::new(),
            total_width_bits: Some(64),
            data_width_bits: Some(64),
            speed_mts: Some(3200),
            configured_speed_mts: Some(3200),
            manufacturer: String::new(),
            part_number: String::new(),
            form_factor: "DIMM".into(),
            rank: None,
            configured_voltage_mv: Some(1200),
            min_voltage_mv: None,
            max_voltage_mv: None,
            serial_number: String::new(),
            pmic_vendor: None,
        };
        let err =
            validate_direct_smn_named_writes(&channels, &[conflicting_slot], &[]).unwrap_err();
        assert!(err.contains("layout conflict"), "unexpected error: {err}");
    }
}
