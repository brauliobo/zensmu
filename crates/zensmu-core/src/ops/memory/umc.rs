//! Active UMC (Unified Memory Controller) SMN timing & configuration register reader.

use crate::error::Result;
use crate::transport::SmuTransport;
use serde::{Deserialize, Serialize};

/// Maximum UMC channels probed across desktop/HEDT/mobile AMD Ryzen parts (`0..12`).
pub const MAX_UMC_CHANNELS: u32 = 12;

/// DRAM controller generation decoded from UMC `0x50100`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DramType {
    Ddr4,
    Ddr5,
    Lpddr4,
    Lpddr5,
}

impl DramType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ddr4 => "DDR4",
            Self::Ddr5 => "DDR5",
            Self::Lpddr4 => "LPDDR4",
            Self::Lpddr5 => "LPDDR5",
        }
    }

    pub fn is_ddr5_family(self) -> bool {
        matches!(self, Self::Ddr5 | Self::Lpddr5)
    }
}

/// Confidence level of the decoded [`DramType`], used to gate named `--direct-smn` writes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DramTypeConfidence {
    /// Known `UmcConfig[DramType]` code whose clock word agrees with that generation's bounds.
    #[default]
    Confirmed,
    /// Unknown code, unreadable clock word, or clock word contradicting the raw code.
    Unconfirmed,
}

/// Name shown for memory running at `data_rate_mts` on a controller of this generation.
///
/// The UMC reports only the generation, with no separate LPDDR5X code, so the data rate
/// is what tells the two apart: JEDEC specifies LPDDR5 up to 6400 MT/s, and every grade
/// above that (7500, 8000, 8533, 9600) is LPDDR5X.
pub fn dram_label(dram_type: DramType, data_rate_mts: u32) -> &'static str {
    match dram_type {
        DramType::Lpddr5 if data_rate_mts > 6400 => "LPDDR5X",
        other => other.as_str(),
    }
}

/// Per-Chip-Select (rank / DIMM slot) refresh timings from UMC `0x50260..0x5026C` and `0x502C0..0x502CC`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UmcCsRefresh {
    pub cs: u32,
    pub dimm: u32,
    pub trfc1: u32,
    pub trfc2: Option<u32>,
    pub trfcsb_or_4: Option<u32>,
    pub trefsbrd: Option<u32>,
}

/// Summary of an additional configured memory P-state (`P0..P3`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UmcPstateSummary {
    pub pstate: u32,
    pub mclk_mhz: f32,
    pub data_rate_mts: u32,
    pub tcl: u32,
    pub trcd_rd: u32,
    pub trp: u32,
    pub tras: u32,
    pub trc: u32,
}

/// Active timings & controller flags for a single populated UMC channel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UmcChannelTimings {
    pub channel: u32,
    pub base_addr: u32,
    pub pstate: u32,
    pub dram_type: DramType,
    #[serde(default)]
    pub dram_type_confidence: DramTypeConfidence,
    pub ecc_enabled: bool,
    pub mclk_mhz: f32,
    pub data_rate_mts: u32,
    pub uclk_gt_fclk: Option<bool>,
    pub cmd_2t: bool,
    pub gear_down_mode: bool,
    pub power_down_en: Option<bool>,
    pub power_down_mode: Option<String>,
    pub refresh_mode: Option<String>,
    pub bank_group_swap: Option<bool>,
    pub bank_group_swap_alt: Option<bool>,
    // Primary timings
    pub tcl: u32,
    pub trcd_rd: u32,
    pub trcd_wr: u32,
    pub trp: u32,
    #[serde(default)]
    pub trp_pb: Option<u32>,
    pub tras: u32,
    pub trc: u32,
    #[serde(default)]
    pub trc_pb: Option<u32>,
    // Secondary timings
    pub trrds: u32,
    pub trrdl: u32,
    pub tfaw: u32,
    pub twtrs: u32,
    pub twtrl: u32,
    pub twr: u32,
    pub trtp: u32,
    pub tcwl: u32,
    // Refresh
    pub trefi: u32,
    pub trefi_ns: Option<u32>,
    pub trfc1: u32,
    pub trfc2: Option<u32>,
    pub trfcsb_or_4: Option<u32>,
    pub trfc1_ns: Option<f32>,
    #[serde(default)]
    pub trefsbrd: Option<u32>,
    #[serde(default)]
    pub cs_timings: Vec<UmcCsRefresh>,
    // Tertiary / same-different turns & turnaround
    pub trdrdscl: u32,
    pub trdrdsc: u32,
    pub trdrdsd: u32,
    pub trdrddd: u32,
    #[serde(default)]
    pub rdrd_ban: Option<u32>,
    pub twrwrscl: u32,
    pub twrwrsc: u32,
    pub twrwrsd: u32,
    pub twrwrdd: u32,
    #[serde(default)]
    pub wrwr_ban: Option<u32>,
    pub twrrd: u32,
    pub trdwr: u32,
    // Misc / PHY / Mode register / Nitro
    pub tcke: u32,
    pub txp: Option<u32>,
    #[serde(default)]
    pub tcacsh: Option<u32>,
    #[serde(default)]
    pub tcpded: Option<u32>,
    pub tmod: Option<u32>,
    pub tmrd: Option<u32>,
    #[serde(default)]
    pub tmrd_pda: Option<u32>,
    #[serde(default)]
    pub tmod_pda: Option<u32>,
    #[serde(default)]
    pub tstag: Option<u32>,
    #[serde(default)]
    pub tstagsb: Option<u32>,
    #[serde(default)]
    pub tppd: Option<u32>,
    pub trcpage: Option<u32>,
    #[serde(default)]
    pub rddata_en: Option<u32>,
    pub tphywrl: Option<u32>,
    pub tphyrdl: Option<u32>,
    pub tphywrd: Option<u32>,
    pub trdpre: Option<u32>,
    pub twrpre: Option<u32>,
    pub trdpost: Option<u32>,
    pub twrpost: Option<u32>,
    pub nitro_ctrl_line: Option<u32>,
    pub nitro_tx_data: Option<u32>,
    pub nitro_rx_data: Option<u32>,
    #[serde(default)]
    pub pstates: Vec<UmcPstateSummary>,
}

fn bits(v: u32, hi: u32, lo: u32) -> u32 {
    let width = hi - lo + 1;
    let mask = if width >= 32 {
        u32::MAX
    } else {
        (1u32 << width) - 1
    };
    (v >> lo) & mask
}

fn bit(v: u32, idx: u32) -> bool {
    ((v >> idx) & 1) != 0
}

fn valid_word(v: u32) -> bool {
    v != 0 && v != u32::MAX
}

/// Probe all active UMC channels via SMN reads (`0..12`).
pub fn read_umc_channels(transport: &dyn SmuTransport) -> Result<Vec<UmcChannelTimings>> {
    let mut out = Vec::new();
    for ch in 0..MAX_UMC_CHANNELS {
        let base = ch << 20;
        let df_probe = match transport.read_smn(base | 0x50DF0) {
            Ok(v) => v,
            Err(_) => continue,
        };
        if df_probe == u32::MAX || bit(df_probe, 19) {
            continue;
        }
        let cs_enabled = (0u32..4).any(|cs| {
            let v = transport.read_smn(base | (0x50000 + cs * 4)).unwrap_or(0);
            v != u32::MAX && (v & 1) != 0
        });
        if cs_enabled {
            if let Some(ch_timings) = read_single_umc_channel(transport, ch) {
                out.push(ch_timings);
            }
        }
    }
    Ok(out)
}

/// Fastest data rate a DDR4-generation part can reach (DDR4-3200 JEDEC, ~4800 MT/s
/// under extreme overclocking; LPDDR4X tops out at 4266 MT/s). A DDR4-family decode
/// implying more than this is proof that the decode itself is wrong.
const MAX_PLAUSIBLE_DDR4_MTS: u32 = 5200;

/// Decode the DRAM generation from UMC `0x50100`, cross-checked against the clock word
/// (`0x50200` or active P-state `0x50200 + ps_off`).
///
/// `DramType` is a 3-bit field, not 2: Zen 2-4 parts report 0..=3, while Strix Halo
/// (Family 1Ah Model 70h) reports 6 for its soldered LPDDR5X. Masking two bits folded
/// that onto `Lpddr4`, selecting the DDR4 register layout for the channel's clock and timings.
pub(crate) fn decode_dram_type(umc_cfg0: u32, clk_word: u32) -> (DramType, DramTypeConfidence) {
    let (decoded, known_code) = match umc_cfg0 & 0x07 {
        0 => (DramType::Ddr4, true),
        1 => (DramType::Ddr5, true),
        2 => (DramType::Lpddr4, true),
        3 => (DramType::Lpddr5, true),
        // Observed on Strix Halo (Ryzen AI Max+ PRO 395, LPDDR5X-8000).
        6 => (DramType::Lpddr5, true),
        _ => (DramType::Ddr5, false),
    };
    if !valid_word(clk_word) {
        return (decoded, DramTypeConfidence::Unconfirmed);
    }

    let ddr4_mts = ((bits(clk_word, 6, 0) as f32 / 3.0) * 100.0 * 2.0).round() as u32;
    let ddr5_mclk = bits(clk_word, 15, 0);

    if !decoded.is_ddr5_family()
        && ddr4_mts > MAX_PLAUSIBLE_DDR4_MTS
        && (400..=4000).contains(&ddr5_mclk)
    {
        // Guard against further unknown encodings on newer silicon: when the DDR4-style
        // clock decode implies a rate no DDR4/LPDDR4 part can run while the DDR5-style
        // decode yields a sane MEMCLK, prefer the DDR5-family layout for display, but
        // mark it Unconfirmed so named SMN writes are refused.
        let flipped = match decoded {
            DramType::Lpddr4 => DramType::Lpddr5,
            _ => DramType::Ddr5,
        };
        return (flipped, DramTypeConfidence::Unconfirmed);
    }

    let clock_fits = if decoded.is_ddr5_family() {
        (100..=6000).contains(&ddr5_mclk)
    } else {
        (400..=MAX_PLAUSIBLE_DDR4_MTS).contains(&ddr4_mts)
    };

    let confidence = if known_code && clock_fits {
        DramTypeConfidence::Confirmed
    } else {
        DramTypeConfidence::Unconfirmed
    };
    (decoded, confidence)
}

/// Returns `true` if `loc` touches any MEMCLK ratio bit in `0x50200` for `dram`.
///
/// Independently of the field catalog, named `--direct-smn` writes must never mutate
/// the MEMCLK ratio bits (`0x50200[15:0]` on DDR5-family, `0x50200[6:0]` on DDR4-family).
pub fn overlaps_memclk_ratio(loc: &UmcFieldLoc, dram: DramType) -> bool {
    if loc.reg_offset != 0x50200 || loc.width == 0 {
        return false;
    }
    let ratio_hi = if dram.is_ddr5_family() { 15u32 } else { 6u32 };
    loc.lo <= ratio_hi
}

fn read_single_umc_channel(transport: &dyn SmuTransport, ch: u32) -> Option<UmcChannelTimings> {
    let base = ch << 20;
    let read = |reg: u32| transport.read_smn(base | reg).unwrap_or(0);

    let _umc_cap = read(0x50DF0);
    let umc_cfg0 = read(0x50100);
    if umc_cfg0 == u32::MAX {
        return None;
    }

    let ecc_enabled = bit(umc_cfg0, 12);

    let pstate_raw = read(0x50D6C);
    let pstate = if pstate_raw != u32::MAX && (pstate_raw & 0x07) <= 3 {
        pstate_raw & 0x07
    } else {
        0
    };
    let ps_off = if pstate > 0 {
        let remapped = read(0x50200 + pstate * 0x100);
        if valid_word(remapped) && (remapped & 0xFFFF) != 0 {
            pstate * 0x100
        } else {
            0
        }
    } else {
        0
    };

    let r200 = read(0x50200 + ps_off);
    if !valid_word(r200) {
        return None;
    }

    // Cross-check DramType against P0's clock word (`0x50200`), falling back to the active
    // P-state's clock word (`r200`) when P0 is unprogrammed.
    let p0_clk = read(0x50200);
    let clk_for_decode = if valid_word(p0_clk) { p0_clk } else { r200 };
    let (dram_type, dram_type_confidence) = decode_dram_type(umc_cfg0, clk_for_decode);

    // Collect configured memory P-states P0..P3
    let mut pstates = Vec::new();
    for ps in 0u32..4 {
        let off = ps * 0x100;
        let p200 = read(0x50200 + off);
        if p200 == u32::MAX {
            continue;
        }
        let mclk = if dram_type.is_ddr5_family() {
            bits(p200, 15, 0) as f32
        } else {
            (bits(p200, 6, 0) as f32 / 3.0) * 100.0
        };
        if mclk <= 0.0 {
            continue;
        }
        let rate = if dram_type == DramType::Lpddr5 {
            match bits(p200, 27, 26) {
                1 => (mclk * 4.0).round() as u32,
                2 => (mclk * 8.0).round() as u32,
                _ => (mclk * 2.0).round() as u32,
            }
        } else {
            (mclk * 2.0).round() as u32
        };
        let p204 = read(0x50204 + off);
        let p208 = read(0x50208 + off);
        pstates.push(UmcPstateSummary {
            pstate: ps,
            mclk_mhz: mclk,
            data_rate_mts: rate,
            tcl: bits(p204, 5, 0),
            trcd_rd: bits(p204, 21, 16),
            trp: bits(p208, 21, 16),
            tras: bits(p204, 14, 8),
            trc: bits(p208, 7, 0),
        });
    }

    let r204 = read(0x50204 + ps_off);
    let r208 = read(0x50208 + ps_off);
    let r20c = read(0x5020C + ps_off);
    let r210 = read(0x50210 + ps_off);
    let r214 = read(0x50214 + ps_off);
    let r218 = read(0x50218 + ps_off);
    let r21c = read(0x5021C + ps_off);
    let r220 = read(0x50220 + ps_off);
    let r224 = read(0x50224 + ps_off);
    let r228 = read(0x50228 + ps_off);
    let r230 = read(0x50230 + ps_off);
    let r234 = read(0x50234 + ps_off);
    let r250 = read(0x50250 + ps_off);
    let r254 = read(0x50254 + ps_off);
    let r258 = read(0x50258 + ps_off);
    let r12c = read(0x5012C);

    let mut cs_timings = Vec::new();
    for cs in 0u32..4 {
        let cs_cfg = read(0x50000 + cs * 4);
        if cs_cfg == u32::MAX || (cs_cfg & 1) == 0 {
            continue;
        }
        let r_rfc = read(0x50260 + cs * 4 + ps_off);
        let r_rfcsb = read(0x502C0 + cs * 4 + ps_off);
        if dram_type.is_ddr5_family() {
            let trfc1 = bits(r_rfc, 15, 0);
            if trfc1 > 0 && r_rfc != u32::MAX {
                cs_timings.push(UmcCsRefresh {
                    cs,
                    dimm: cs / 2,
                    trfc1,
                    trfc2: Some(bits(r_rfc, 31, 16)).filter(|&v| v > 0),
                    trfcsb_or_4: valid_word(r_rfcsb)
                        .then(|| bits(r_rfcsb, 10, 0))
                        .filter(|&v| v > 0),
                    trefsbrd: valid_word(r_rfcsb)
                        .then(|| bits(r_rfcsb, 23, 16))
                        .filter(|&v| v > 0),
                });
            }
        } else {
            let trfc1 = bits(r_rfc, 10, 0);
            if trfc1 > 0 && r_rfc != u32::MAX {
                cs_timings.push(UmcCsRefresh {
                    cs,
                    dimm: cs / 2,
                    trfc1,
                    trfc2: Some(bits(r_rfc, 21, 11)).filter(|&v| v > 0),
                    trfcsb_or_4: Some(bits(r_rfc, 31, 22)).filter(|&v| v > 0),
                    trefsbrd: None,
                });
            }
        }
    }

    if dram_type.is_ddr5_family() {
        let ratio = bits(r200, 15, 0);
        let mclk_mhz = ratio as f32;
        let wck_mult = match bits(r200, 27, 26) {
            1 if dram_type == DramType::Lpddr5 => 4,
            2 if dram_type == DramType::Lpddr5 => 8,
            _ => 2,
        };
        let data_rate_mts = ratio * wck_mult;

        let r284 = read(0x50284 + ps_off);
        let r2a4 = read(0x502A4 + ps_off);

        let trfc1 = cs_timings.first().map(|c| c.trfc1).unwrap_or(0);
        let trfc2 = cs_timings.first().and_then(|c| c.trfc2);
        let trfcsb = cs_timings.first().and_then(|c| c.trfcsb_or_4);
        let trefsbrd = cs_timings.first().and_then(|c| c.trefsbrd);
        let trefi = bits(r230, 15, 0);

        let bgs_bits = read(0x500D0) & 0x3F00_0000;
        let bgs_alt_bits = read(0x500D4) & 0x0000_0F00;
        let bank_group_swap = Some(bgs_bits != 0);
        let bank_group_swap_alt = Some(bgs_alt_bits != 0);

        let fgr = bits(r12c, 18, 16);
        let refresh_mode = Some(match fgr {
            0 => "Normal (1x)".into(),
            1 | 2 => "FGR (2x)".into(),
            _ => format!("FGR ({fgr})"),
        });
        let pd_en = bit(r12c, 28);
        let pd_mode = if pd_en {
            Some(if bit(r12c, 29) {
                "Precharge".into()
            } else {
                "Active".into()
            })
        } else {
            None
        };

        let rdpre_raw = bits(r2a4, 2, 0);
        let wrpre_raw = bits(r2a4, 10, 8);
        let rdpre = if rdpre_raw < 2 {
            rdpre_raw + 1
        } else {
            rdpre_raw
        };
        let wrpre = wrpre_raw + 1;

        Some(UmcChannelTimings {
            channel: ch,
            base_addr: base,
            pstate,
            dram_type,
            dram_type_confidence,
            ecc_enabled,
            mclk_mhz,
            data_rate_mts,
            uclk_gt_fclk: Some(bit(r200, 31)),
            cmd_2t: bit(r200, 17),
            gear_down_mode: bit(r200, 18),
            power_down_en: Some(pd_en),
            power_down_mode: pd_mode,
            refresh_mode,
            bank_group_swap,
            bank_group_swap_alt,
            tcl: bits(r204, 5, 0),
            tras: bits(r204, 14, 8),
            trcd_rd: bits(r204, 21, 16),
            trcd_wr: bits(r204, 29, 24),
            trc: bits(r208, 7, 0),
            trc_pb: valid_word(r208)
                .then(|| bits(r208, 15, 8))
                .filter(|&v| v > 0),
            trp: bits(r208, 21, 16),
            trp_pb: valid_word(r208)
                .then(|| bits(r208, 29, 24))
                .filter(|&v| v > 0),
            trrds: bits(r20c, 4, 0),
            trrdl: bits(r20c, 12, 8),
            trtp: bits(r20c, 28, 24),
            tfaw: bits(r210, 7, 0),
            tcwl: bits(r214, 5, 0),
            twtrs: bits(r214, 12, 8),
            twtrl: bits(r214, 22, 16),
            twr: bits(r218, 7, 0),
            tppd: (r21c != u32::MAX).then(|| bits(r21c, 3, 0)),
            trcpage: valid_word(r21c).then(|| bits(r21c, 31, 20)),
            trdrddd: bits(r220, 3, 0),
            trdrdsd: bits(r220, 11, 8),
            trdrdsc: bits(r220, 19, 16),
            trdrdscl: bits(r220, 29, 24),
            rdrd_ban: (r220 != u32::MAX).then(|| bits(r220, 31, 30)),
            twrwrdd: bits(r224, 3, 0),
            twrwrsd: bits(r224, 11, 8),
            twrwrsc: bits(r224, 19, 16),
            twrwrscl: bits(r224, 29, 24),
            wrwr_ban: (r224 != u32::MAX).then(|| bits(r224, 31, 30)),
            twrrd: bits(r228, 3, 0),
            trdwr: bits(r228, 13, 8),
            trefi,
            trefi_ns: (mclk_mhz > 0.0).then(|| ((trefi as f32 / mclk_mhz) * 1000.0).round() as u32),
            trfc1,
            trfc2,
            trfcsb_or_4: trfcsb,
            trfc1_ns: (mclk_mhz > 0.0).then_some((trfc1 as f32 / mclk_mhz) * 1000.0),
            trefsbrd,
            cs_timings,
            tmrd: valid_word(r234).then(|| bits(r234, 5, 0)),
            tmod: valid_word(r234).then(|| bits(r234, 13, 8)),
            tmrd_pda: valid_word(r234).then(|| bits(r234, 21, 16)),
            tmod_pda: valid_word(r234).then(|| bits(r234, 29, 24)),
            tstagsb: valid_word(r250).then(|| bits(r250, 8, 0)),
            tstag: valid_word(r250).then(|| bits(r250, 26, 16)),
            txp: valid_word(r254).then(|| bits(r254, 5, 0)),
            tcacsh: valid_word(r254).then(|| bits(r254, 13, 8)),
            tcpded: valid_word(r254).then(|| bits(r254, 20, 16)),
            tcke: bits(r254, 28, 24),
            rddata_en: valid_word(r258).then(|| bits(r258, 6, 0)),
            tphywrl: valid_word(r258).then(|| bits(r258, 15, 8)),
            tphyrdl: valid_word(r258).then(|| bits(r258, 23, 16)),
            tphywrd: valid_word(r258).then(|| bits(r258, 26, 24)),
            trdpre: valid_word(r2a4).then_some(rdpre),
            trdpost: valid_word(r2a4).then(|| bits(r2a4, 6, 4)),
            twrpre: valid_word(r2a4).then_some(wrpre),
            twrpost: valid_word(r2a4).then(|| bits(r2a4, 14, 12)),
            nitro_ctrl_line: (r284 != 0 && r284 != u32::MAX).then(|| bits(r284, 2, 0)),
            nitro_tx_data: (r284 != 0 && r284 != u32::MAX).then(|| bits(r284, 6, 4)),
            nitro_rx_data: (r284 != 0 && r284 != u32::MAX).then(|| bits(r284, 10, 8)),
            pstates,
        })
    } else {
        // DDR4 / LPDDR4
        let ratio = bits(r200, 6, 0);
        let mclk_mhz = (ratio as f32 / 3.0) * 100.0;
        let data_rate_mts = (mclk_mhz * 2.0).round() as u32;

        let trfc1 = cs_timings.first().map(|c| c.trfc1).unwrap_or(0);
        let trfc2 = cs_timings.first().and_then(|c| c.trfc2);
        let trfc4 = cs_timings.first().and_then(|c| c.trfcsb_or_4);
        let trefi = bits(r230, 15, 0);

        let r050 = read(0x50050);
        let r058 = read(0x50058);
        let bgs = Some(bit(r050, 0) || bit(r058, 0));
        let bgs_alt = Some(bit(r050, 1) || bit(r058, 1));
        let pd_en = valid_word(r12c).then(|| bit(r12c, 28));

        Some(UmcChannelTimings {
            channel: ch,
            base_addr: base,
            pstate,
            dram_type,
            dram_type_confidence,
            ecc_enabled,
            mclk_mhz,
            data_rate_mts,
            uclk_gt_fclk: None,
            cmd_2t: bit(r200, 10),
            gear_down_mode: bit(r200, 11),
            power_down_en: pd_en,
            power_down_mode: None,
            refresh_mode: None,
            bank_group_swap: bgs,
            bank_group_swap_alt: bgs_alt,
            tcl: bits(r204, 5, 0),
            tras: bits(r204, 14, 8),
            trcd_rd: bits(r204, 21, 16),
            trcd_wr: bits(r204, 29, 24),
            trc: bits(r208, 7, 0),
            trc_pb: None,
            trp: bits(r208, 21, 16),
            trp_pb: None,
            trrds: bits(r20c, 4, 0),
            trrdl: bits(r20c, 12, 8),
            trtp: bits(r20c, 28, 24),
            tfaw: bits(r210, 6, 0),
            tcwl: bits(r214, 5, 0),
            twtrs: bits(r214, 12, 8),
            twtrl: bits(r214, 22, 16),
            twr: bits(r218, 7, 0),
            tppd: (r21c != u32::MAX).then(|| bits(r21c, 3, 0)),
            trcpage: valid_word(r21c).then(|| bits(r21c, 31, 20)),
            trdrddd: bits(r220, 3, 0),
            trdrdsd: bits(r220, 11, 8),
            trdrdsc: bits(r220, 19, 16),
            trdrdscl: bits(r220, 29, 24),
            rdrd_ban: None,
            twrwrdd: bits(r224, 3, 0),
            twrwrsd: bits(r224, 11, 8),
            twrwrsc: bits(r224, 19, 16),
            twrwrscl: bits(r224, 29, 24),
            wrwr_ban: None,
            twrrd: bits(r228, 3, 0),
            trdwr: bits(r228, 13, 8),
            trefi,
            trefi_ns: (mclk_mhz > 0.0).then(|| ((trefi as f32 / mclk_mhz) * 1000.0).round() as u32),
            trfc1,
            trfc2,
            trfcsb_or_4: trfc4,
            trfc1_ns: (mclk_mhz > 0.0).then_some((trfc1 as f32 / mclk_mhz) * 1000.0),
            trefsbrd: None,
            cs_timings,
            tmrd: valid_word(r234).then(|| bits(r234, 5, 0)),
            tmod: valid_word(r234).then(|| bits(r234, 13, 8)),
            tmrd_pda: None,
            tmod_pda: None,
            tstagsb: None,
            tstag: None,
            txp: valid_word(r254).then(|| bits(r254, 5, 0)),
            tcacsh: valid_word(r254).then(|| bits(r254, 13, 8)),
            tcpded: valid_word(r254).then(|| bits(r254, 20, 16)),
            tcke: bits(r254, 28, 24),
            rddata_en: valid_word(r258).then(|| bits(r258, 6, 0)),
            tphywrl: valid_word(r258).then(|| bits(r258, 15, 8)),
            tphyrdl: valid_word(r258).then(|| bits(r258, 23, 16)),
            tphywrd: valid_word(r258).then(|| bits(r258, 26, 24)),
            trdpre: None,
            trdpost: None,
            twrpre: None,
            twrpost: None,
            nitro_ctrl_line: None,
            nitro_tx_data: None,
            nitro_rx_data: None,
            pstates,
        })
    }
}

/// Complete UMC SMN bitfield descriptor for direct SMN inspection & write probes (`--direct-smn`).
#[derive(Debug, Clone, Copy)]
pub struct UmcFieldLoc {
    pub canonical: &'static str,
    pub reg_offset: u32,
    pub lo: u32,
    pub width: u32,
    pub pstate_mapped: bool,
    pub per_cs_stride: bool,
}

impl UmcFieldLoc {
    pub fn max_val(self) -> u32 {
        if self.width >= 32 {
            u32::MAX
        } else {
            (1u32 << self.width) - 1
        }
    }

    pub fn read_from(self, ch: &UmcChannelTimings) -> u32 {
        match self.canonical {
            "tCL" => ch.tcl,
            "tRAS" => ch.tras,
            "tRCDRD" => ch.trcd_rd,
            "tRCDWR" => ch.trcd_wr,
            "tRC" => ch.trc,
            "tRCpb" => ch.trc_pb.unwrap_or(0),
            "tRP" => ch.trp,
            "tRPpb" => ch.trp_pb.unwrap_or(0),
            "tRRDS" => ch.trrds,
            "tRRDL" => ch.trrdl,
            "tRTP" => ch.trtp,
            "tFAW" => ch.tfaw,
            "tCWL" => ch.tcwl,
            "tWTRS" => ch.twtrs,
            "tWTRL" => ch.twtrl,
            "tWR" => ch.twr,
            "tPPD" => ch.tppd.unwrap_or(0),
            "tRCPAGE" => ch.trcpage.unwrap_or(0),
            "tRDRDDD" => ch.trdrddd,
            "tRDRDSD" => ch.trdrdsd,
            "tRDRDSC" => ch.trdrdsc,
            "tRDRDSCL" => ch.trdrdscl,
            "tWRWRDD" => ch.twrwrdd,
            "tWRWRSD" => ch.twrwrsd,
            "tWRWRSC" => ch.twrwrsc,
            "tWRWRSCL" => ch.twrwrscl,
            "tWRRD" => ch.twrrd,
            "tRDWR" => ch.trdwr,
            "tREFI" => ch.trefi,
            "tMRD" => ch.tmrd.unwrap_or(0),
            "tMOD" => ch.tmod.unwrap_or(0),
            "tMRDPDA" => ch.tmrd_pda.unwrap_or(0),
            "tMODPDA" => ch.tmod_pda.unwrap_or(0),
            "tSTAGsb" => ch.tstagsb.unwrap_or(0),
            "tSTAG" => ch.tstag.unwrap_or(0),
            "tXP" => ch.txp.unwrap_or(0),
            "tCACSH" => ch.tcacsh.unwrap_or(0),
            "tCPDED" => ch.tcpded.unwrap_or(0),
            "tCKE" => ch.tcke,
            "RDDATA_EN" => ch.rddata_en.unwrap_or(0),
            "tPHYWRL" => ch.tphywrl.unwrap_or(0),
            "tPHYRDL" => ch.tphyrdl.unwrap_or(0),
            "tPHYWRD" => ch.tphywrd.unwrap_or(0),
            "tRFC1" => ch.trfc1,
            "tRFC2" => ch.trfc2.unwrap_or(0),
            "tRFC4" | "tRFCsb" => ch.trfcsb_or_4.unwrap_or(0),
            "tREFSBRD" => ch.trefsbrd.unwrap_or(0),
            "Cmd2T" => u32::from(ch.cmd_2t),
            "GDM" => u32::from(ch.gear_down_mode),
            "PowerDownEn" => u32::from(ch.power_down_en.unwrap_or(false)),
            _ => 0,
        }
    }
}

/// Return the full ordered catalog of direct UMC SMN editable bitfields for `dram`.
pub fn umc_editable_fields(dram: DramType) -> Vec<UmcFieldLoc> {
    let mut fields = vec![
        UmcFieldLoc {
            canonical: "tCL",
            reg_offset: 0x50204,
            lo: 0,
            width: 6,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tRAS",
            reg_offset: 0x50204,
            lo: 8,
            width: 7,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tRCDRD",
            reg_offset: 0x50204,
            lo: 16,
            width: 6,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tRCDWR",
            reg_offset: 0x50204,
            lo: 24,
            width: 6,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tRC",
            reg_offset: 0x50208,
            lo: 0,
            width: 8,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tRP",
            reg_offset: 0x50208,
            lo: 16,
            width: 6,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tRRDS",
            reg_offset: 0x5020C,
            lo: 0,
            width: 5,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tRRDL",
            reg_offset: 0x5020C,
            lo: 8,
            width: 5,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tRTP",
            reg_offset: 0x5020C,
            lo: 24,
            width: 5,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tFAW",
            reg_offset: 0x50210,
            lo: 0,
            width: if dram.is_ddr5_family() { 8 } else { 7 },
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tCWL",
            reg_offset: 0x50214,
            lo: 0,
            width: 6,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tWTRS",
            reg_offset: 0x50214,
            lo: 8,
            width: 5,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tWTRL",
            reg_offset: 0x50214,
            lo: 16,
            width: 7,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tWR",
            reg_offset: 0x50218,
            lo: 0,
            width: 8,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tPPD",
            reg_offset: 0x5021C,
            lo: 0,
            width: 4,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tRCPAGE",
            reg_offset: 0x5021C,
            lo: 20,
            width: 12,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tRDRDDD",
            reg_offset: 0x50220,
            lo: 0,
            width: 4,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tRDRDSD",
            reg_offset: 0x50220,
            lo: 8,
            width: 4,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tRDRDSC",
            reg_offset: 0x50220,
            lo: 16,
            width: 4,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tRDRDSCL",
            reg_offset: 0x50220,
            lo: 24,
            width: 6,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tWRWRDD",
            reg_offset: 0x50224,
            lo: 0,
            width: 4,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tWRWRSD",
            reg_offset: 0x50224,
            lo: 8,
            width: 4,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tWRWRSC",
            reg_offset: 0x50224,
            lo: 16,
            width: 4,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tWRWRSCL",
            reg_offset: 0x50224,
            lo: 24,
            width: 6,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tWRRD",
            reg_offset: 0x50228,
            lo: 0,
            width: 4,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tRDWR",
            reg_offset: 0x50228,
            lo: 8,
            width: 6,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tREFI",
            reg_offset: 0x50230,
            lo: 0,
            width: 16,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tMRD",
            reg_offset: 0x50234,
            lo: 0,
            width: 6,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tMOD",
            reg_offset: 0x50234,
            lo: 8,
            width: 6,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tXP",
            reg_offset: 0x50254,
            lo: 0,
            width: 6,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tCACSH",
            reg_offset: 0x50254,
            lo: 8,
            width: 6,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tCPDED",
            reg_offset: 0x50254,
            lo: 16,
            width: 5,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tCKE",
            reg_offset: 0x50254,
            lo: 24,
            width: 5,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "RDDATA_EN",
            reg_offset: 0x50258,
            lo: 0,
            width: 7,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tPHYWRL",
            reg_offset: 0x50258,
            lo: 8,
            width: 8,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tPHYRDL",
            reg_offset: 0x50258,
            lo: 16,
            width: 8,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "tPHYWRD",
            reg_offset: 0x50258,
            lo: 24,
            width: 3,
            pstate_mapped: true,
            per_cs_stride: false,
        },
        UmcFieldLoc {
            canonical: "PowerDownEn",
            reg_offset: 0x5012C,
            lo: 28,
            width: 1,
            pstate_mapped: false,
            per_cs_stride: false,
        },
    ];
    if dram.is_ddr5_family() {
        fields.extend([
            UmcFieldLoc {
                canonical: "tRCpb",
                reg_offset: 0x50208,
                lo: 8,
                width: 8,
                pstate_mapped: true,
                per_cs_stride: false,
            },
            UmcFieldLoc {
                canonical: "tRPpb",
                reg_offset: 0x50208,
                lo: 24,
                width: 6,
                pstate_mapped: true,
                per_cs_stride: false,
            },
            UmcFieldLoc {
                canonical: "tMRDPDA",
                reg_offset: 0x50234,
                lo: 16,
                width: 6,
                pstate_mapped: true,
                per_cs_stride: false,
            },
            UmcFieldLoc {
                canonical: "tMODPDA",
                reg_offset: 0x50234,
                lo: 24,
                width: 6,
                pstate_mapped: true,
                per_cs_stride: false,
            },
            UmcFieldLoc {
                canonical: "tSTAGsb",
                reg_offset: 0x50250,
                lo: 0,
                width: 9,
                pstate_mapped: true,
                per_cs_stride: false,
            },
            UmcFieldLoc {
                canonical: "tSTAG",
                reg_offset: 0x50250,
                lo: 16,
                width: 11,
                pstate_mapped: true,
                per_cs_stride: false,
            },
            UmcFieldLoc {
                canonical: "tRFC1",
                reg_offset: 0x50260,
                lo: 0,
                width: 16,
                pstate_mapped: true,
                per_cs_stride: true,
            },
            UmcFieldLoc {
                canonical: "tRFC2",
                reg_offset: 0x50260,
                lo: 16,
                width: 16,
                pstate_mapped: true,
                per_cs_stride: true,
            },
            UmcFieldLoc {
                canonical: "tRFCsb",
                reg_offset: 0x502C0,
                lo: 0,
                width: 11,
                pstate_mapped: true,
                per_cs_stride: true,
            },
            UmcFieldLoc {
                canonical: "tREFSBRD",
                reg_offset: 0x502C0,
                lo: 16,
                width: 8,
                pstate_mapped: true,
                per_cs_stride: true,
            },
            UmcFieldLoc {
                canonical: "Cmd2T",
                reg_offset: 0x50200,
                lo: 17,
                width: 1,
                pstate_mapped: true,
                per_cs_stride: false,
            },
            UmcFieldLoc {
                canonical: "GDM",
                reg_offset: 0x50200,
                lo: 18,
                width: 1,
                pstate_mapped: true,
                per_cs_stride: false,
            },
        ]);
    } else {
        fields.extend([
            UmcFieldLoc {
                canonical: "tRFC1",
                reg_offset: 0x50260,
                lo: 0,
                width: 11,
                pstate_mapped: true,
                per_cs_stride: true,
            },
            UmcFieldLoc {
                canonical: "tRFC2",
                reg_offset: 0x50260,
                lo: 11,
                width: 11,
                pstate_mapped: true,
                per_cs_stride: true,
            },
            UmcFieldLoc {
                canonical: "tRFC4",
                reg_offset: 0x50260,
                lo: 22,
                width: 10,
                pstate_mapped: true,
                per_cs_stride: true,
            },
            UmcFieldLoc {
                canonical: "Cmd2T",
                reg_offset: 0x50200,
                lo: 10,
                width: 1,
                pstate_mapped: true,
                per_cs_stride: false,
            },
            UmcFieldLoc {
                canonical: "GDM",
                reg_offset: 0x50200,
                lo: 11,
                width: 1,
                pstate_mapped: true,
                per_cs_stride: false,
            },
        ]);
    }
    fields
}

pub fn umc_field_loc(key: &str, dram: DramType) -> Option<UmcFieldLoc> {
    let raw_norm = key.trim().to_ascii_lowercase().replace(['-', '_', ' '], "");
    let norm = raw_norm.strip_prefix("set").unwrap_or(&raw_norm);
    let alias = match norm {
        "trcd" => "trcdrd",
        "trfc" => "trfc1",
        "powerdwonen" | "powerdown" => "powerdownen",
        "geardownmode" => "gdm",
        other => other,
    };
    umc_editable_fields(dram)
        .into_iter()
        .find(|f| f.canonical.to_ascii_lowercase().replace('_', "") == alias)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::SmuStatus;
    use crate::transport::{DriverSysfsInfo, MailboxResponse};
    use crate::types::{Mailbox, SmuArgs};
    use std::collections::BTreeMap;

    struct FakeUmcTransport {
        regs: BTreeMap<u32, u32>,
    }

    impl SmuTransport for FakeUmcTransport {
        fn read_info(&self) -> Result<DriverSysfsInfo> {
            unreachable!()
        }
        fn read_pm_table(&self) -> Result<Vec<u8>> {
            unreachable!()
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
            Ok(self.regs.get(&addr).copied().unwrap_or(u32::MAX))
        }
    }

    #[test]
    fn decodes_live_ryzen_9700x_ddr5_capture_with_per_cs() {
        let mut regs = BTreeMap::new();
        for (ch, trdwr_word) in [(0u32, 0x0000_0F08u32), (1u32, 0x0000_1008u32)] {
            let b = ch << 20;
            regs.insert(b | 0x50DF0, 0x0000_0000);
            regs.insert(b | 0x50000, 0x0000_0001);
            regs.insert(b | 0x50004, 0x0000_0401);
            regs.insert(b | 0x50008, 0x0000_0801);
            regs.insert(b | 0x5000C, 0x0000_0C01);
            regs.insert(b | 0x50100, 0x8000_0701); // DDR5
            regs.insert(b | 0x50D6C, 0);
            regs.insert(b | 0x50200, 0x0005_07D0); // 2000 MHz -> 4000 MT/s
            regs.insert(b | 0x50204, 0x2222_4024); // CL36, tRCD34, tRAS64
            regs.insert(b | 0x50208, 0x0022_0062); // tRP34, tRC98
            regs.insert(b | 0x5020C, 0x0F00_0A08); // tRRDS8, tRRDL10, tRTP15
            regs.insert(b | 0x50210, 0x0000_0020); // tFAW32
            regs.insert(b | 0x50214, 0x0014_0522); // tCWL34, tWTRS5, tWTRL20
            regs.insert(b | 0x50218, 0x0000_003C); // tWR60
            regs.insert(b | 0x50220, 0x0301_0A0A);
            regs.insert(b | 0x50224, 0x0D01_0809);
            regs.insert(b | 0x50228, trdwr_word);
            regs.insert(b | 0x50230, 0x00C0_1E61);
            for cs in 0..4u32 {
                regs.insert(b | (0x50260 + cs * 4), 0x01B7_0332);
                regs.insert(b | (0x502C0 + cs * 4), 0x003C_017B);
            }
            regs.insert(b | 0x5012C, 0x0000_0000);
        }

        let transport = FakeUmcTransport { regs };
        let channels = read_umc_channels(&transport).unwrap();
        assert_eq!(channels.len(), 2);

        let c0 = &channels[0];
        assert_eq!(c0.dram_type, DramType::Ddr5);
        assert_eq!(c0.data_rate_mts, 4000);
        assert_eq!(c0.cs_timings.len(), 4);
        assert_eq!(c0.cs_timings[3].dimm, 1);
        assert_eq!(c0.cs_timings[3].trefsbrd, Some(0x3C));
        assert_eq!(
            (c0.tcl, c0.trcd_rd, c0.trcd_wr, c0.trp, c0.tras, c0.trc),
            (36, 34, 34, 34, 64, 98)
        );
        assert_eq!(
            (c0.trrds, c0.trrdl, c0.tfaw, c0.twtrs, c0.twtrl, c0.twr, c0.trtp),
            (8, 10, 32, 5, 20, 60, 15)
        );
        assert_eq!(c0.trefi, 7777);
        assert_eq!(c0.trfc1, 818);
        assert_eq!(c0.trfc2, Some(439));
        assert_eq!(c0.trfcsb_or_4, Some(379));
        assert_eq!((c0.trdwr, channels[1].trdwr), (15, 16));
    }

    #[test]
    fn decodes_ddr4_capture_and_pstate_remap() {
        let mut regs = BTreeMap::new();
        let b = 0;
        regs.insert(b | 0x50DF0, 0);
        regs.insert(b | 0x50000, 1);
        regs.insert(b | 0x50100, 0); // DDR4
        regs.insert(b | 0x50D6C, 1); // MemPstate = 1
        regs.insert(b | 0x50300, 54 | (1 << 11));
        regs.insert(b | 0x50304, 16 | (36 << 8) | (16 << 16) | (16 << 24));
        regs.insert(b | 0x50308, 52 | (16 << 16));
        regs.insert(b | 0x50330, 14040);
        regs.insert(b | 0x50360, 560 | (416 << 11) | (256 << 22));
        regs.insert(b | 0x50050, 1);

        let transport = FakeUmcTransport { regs };
        let channels = read_umc_channels(&transport).unwrap();
        assert_eq!(channels.len(), 1);
        let c = &channels[0];
        assert_eq!(c.dram_type, DramType::Ddr4);
        assert_eq!(c.pstate, 1);
        assert_eq!(c.data_rate_mts, 3600);
        assert!(c.gear_down_mode);
        assert!(!c.cmd_2t);
        assert_eq!(
            (c.tcl, c.trcd_rd, c.trp, c.tras, c.trc),
            (16, 16, 16, 36, 52)
        );
        assert_eq!(c.trfc1, 560);
        assert_eq!(c.trfc2, Some(416));
        assert_eq!(c.trfcsb_or_4, Some(256));
        assert_eq!(c.bank_group_swap, Some(true));
        assert_eq!(c.dram_type_confidence, DramTypeConfidence::Confirmed);
    }

    /// Live SMN capture from an HP ZBook Ultra G1a (Ryzen AI Max+ PRO 395, Strix Halo)
    /// with soldered LPDDR5X-8000. Its `0x50100` reports DRAM type 6, which a 2-bit mask
    /// folded onto LPDDR4 and forced the DDR4 register layout.
    #[test]
    fn decodes_live_strix_halo_lpddr5x_capture() {
        let mut regs = BTreeMap::new();
        regs.insert(0x50DF0, 0x0003_00F0);
        regs.insert(0x50000, 0x0000_0001);
        regs.insert(0x50004, 0x0000_0081);
        regs.insert(0x50008, 0x0000_0000);
        regs.insert(0x5000C, 0x0000_0000);
        regs.insert(0x50100, 0x8000_0306); // DRAM type 6 = LPDDR5 on Strix Halo
        regs.insert(0x50D6C, 0x10D0_00F8);
        regs.insert(0x50200, 0x7A09_03E8); // MEMCLK 1000 MHz, WCK:CK selector 2 (x8)
        regs.insert(0x50204, 0x0812_2A1C);
        regs.insert(0x50208, 0x1215_3C3F);
        regs.insert(0x5020C, 0x0800_0404);
        regs.insert(0x50210, 0x0000_000F);
        regs.insert(0x50214, 0x0012_0D0C);
        regs.insert(0x50218, 0x0000_0028);
        regs.insert(0x5021C, 0x0000_0002);
        regs.insert(0x50220, 0x0301_0404);
        regs.insert(0x50224, 0x0301_0707);
        regs.insert(0x50228, 0x0100_1701);
        regs.insert(0x50230, 0x0030_0F42);
        regs.insert(0x50234, 0x2020_0E0E);
        regs.insert(0x50250, 0x0004_0000);
        regs.insert(0x50254, 0x0805_0207);
        regs.insert(0x50258, 0x0261_2B63);
        regs.insert(0x50284, 0x0000_0000);
        regs.insert(0x502A4, 0x0000_0102);
        regs.insert(0x5012C, 0x0148_1462);
        regs.insert(0x500D0, 0x0000_0000);
        regs.insert(0x500D4, 0x0000_0000);
        regs.insert(0x50260, 0x0000_0118);
        regs.insert(0x50264, 0x0000_0118);
        regs.insert(0x50268, 0x00C0_0138);
        regs.insert(0x5026C, 0x00C0_0138);
        regs.insert(0x502C0, 0x0008_008C);
        regs.insert(0x502C4, 0x0008_008C);

        let transport = FakeUmcTransport { regs };
        let channels = read_umc_channels(&transport).unwrap();
        assert_eq!(channels.len(), 1);
        let c0 = &channels[0];

        assert_eq!(c0.dram_type, DramType::Lpddr5);
        assert_eq!(c0.dram_type_confidence, DramTypeConfidence::Confirmed);
        assert_eq!(dram_label(c0.dram_type, c0.data_rate_mts), "LPDDR5X");
        assert_eq!(c0.mclk_mhz, 1000.0);
        assert_eq!(c0.data_rate_mts, 8000);

        // JEDEC LPDDR5: tREFIab 3.906 us, tRFCab 280 ns for a 16 Gb die.
        assert_eq!(c0.trefi, 3906);
        assert_eq!(c0.trefi_ns, Some(3906));
        assert_eq!(c0.trfc1, 280);
        assert_eq!(c0.trfc1_ns, Some(280.0));

        assert_eq!(
            (c0.tcl, c0.trcd_rd, c0.trcd_wr, c0.trp, c0.tras, c0.trc),
            (28, 18, 8, 21, 42, 63)
        );
        assert_eq!(
            (c0.trrds, c0.trrdl, c0.tfaw, c0.tcwl, c0.twr, c0.trtp),
            (4, 4, 15, 12, 40, 8)
        );
        assert_eq!(c0.cs_timings.len(), 2);
    }

    #[test]
    fn dram_type_decode_covers_known_codes_and_confidence() {
        let clk = 0x7A09_03E8; // 1000 MHz DDR5-family; 6933 MT/s if misread as DDR4
        assert_eq!(
            decode_dram_type(0x8000_0701, clk),
            (DramType::Ddr5, DramTypeConfidence::Confirmed)
        );
        assert_eq!(
            decode_dram_type(0x8000_0303, clk),
            (DramType::Lpddr5, DramTypeConfidence::Confirmed)
        );
        assert_eq!(
            decode_dram_type(0x8000_0306, clk),
            (DramType::Lpddr5, DramTypeConfidence::Confirmed)
        );
        // Unknown codes (4, 5, 7) are never Confirmed.
        for code in [4u32, 5, 7] {
            assert_eq!(
                decode_dram_type(0x8000_0300 | code, clk).1,
                DramTypeConfidence::Unconfirmed
            );
        }
        // Types 0 and 2 against an impossible DDR4 rate: flipped for display, Unconfirmed for writes.
        assert_eq!(
            decode_dram_type(0x8000_0302, clk),
            (DramType::Lpddr5, DramTypeConfidence::Unconfirmed)
        );
        assert_eq!(
            decode_dram_type(0x8000_0300, clk),
            (DramType::Ddr5, DramTypeConfidence::Unconfirmed)
        );
        // Real DDR4/LPDDR4X channel keeps Confirmed decode (64/3*100*2 = 4267 MT/s).
        let lp4_clk = 0x0000_0040;
        assert_eq!(
            decode_dram_type(0x8000_0302, lp4_clk),
            (DramType::Lpddr4, DramTypeConfidence::Confirmed)
        );
        assert_eq!(
            decode_dram_type(0x8000_0300, lp4_clk),
            (DramType::Ddr4, DramTypeConfidence::Confirmed)
        );
        // Unreadable clock word never flips, but is always Unconfirmed.
        assert_eq!(
            decode_dram_type(0x8000_0302, u32::MAX),
            (DramType::Lpddr4, DramTypeConfidence::Unconfirmed)
        );
        assert_eq!(
            decode_dram_type(0x8000_0302, 0),
            (DramType::Lpddr4, DramTypeConfidence::Unconfirmed)
        );
    }

    #[test]
    fn no_editable_field_overlaps_memclk_ratio_in_its_own_layout() {
        for dram in [
            DramType::Ddr4,
            DramType::Lpddr4,
            DramType::Ddr5,
            DramType::Lpddr5,
        ] {
            for loc in umc_editable_fields(dram) {
                assert!(
                    !overlaps_memclk_ratio(&loc, dram),
                    "field {} overlaps MEMCLK ratio in {} layout",
                    loc.canonical,
                    dram.as_str()
                );
            }
        }
        // Cross-layout sanity: DDR4 GDM / Cmd2T sit inside DDR5's 0x50200[15:0] MEMCLK ratio!
        let ddr4_gdm = umc_field_loc("gdm", DramType::Ddr4).unwrap();
        let ddr4_cmd2t = umc_field_loc("cmd2t", DramType::Ddr4).unwrap();
        assert!(overlaps_memclk_ratio(&ddr4_gdm, DramType::Ddr5));
        assert!(overlaps_memclk_ratio(&ddr4_cmd2t, DramType::Lpddr5));
    }
}
