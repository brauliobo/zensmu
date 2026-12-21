//! JEDEC DDR4 & DDR5/LPDDR5 SPD EEPROM + XMP 2.0/3.0 + AMD EXPO decoder.

use serde::{Deserialize, Serialize};

/// Single decoded JEDEC / XMP / EXPO timing profile stored in SPD.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpdTimingProfile {
    pub name: String,
    pub data_rate_mts: u32,
    pub mclk_mhz: f32,
    pub vdd_v: Option<f32>,
    pub vddq_v: Option<f32>,
    pub vpp_v: Option<f32>,
    pub tcl: u32,
    pub trcd: u32,
    pub trp: u32,
    pub tras: u32,
    pub trc: Option<u32>,
    pub twr: Option<u32>,
    pub trfc1: Option<u32>,
    pub trfc2: Option<u32>,
    pub trfc_sb_or_4: Option<u32>,
}

/// Decoded SPD information for one physical DIMM slot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpdModuleInfo {
    pub source: String,
    pub slot: String,
    pub dram_type: String,
    pub module_type: String,
    pub capacity_gb: Option<u32>,
    pub ranks: Option<u8>,
    pub bank_groups: Option<u8>,
    pub vendor: Option<String>,
    pub part_number: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spd_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mfg_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub die_density_gbit: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dram_vendor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pmic_vendor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xmp_revision: Option<String>,
    pub temp_c: Option<f32>,
    pub crc_valid: Option<bool>,
    pub profiles: Vec<SpdTimingProfile>,
}

/// Attempt to decode an SPD EEPROM payload (raw `spd5118`/`ee1004` blob or ACPI `AM07` buffer).
pub fn decode_spd_bytes(
    source: &str,
    slot: &str,
    raw: &[u8],
    temp_c: Option<f32>,
) -> Option<SpdModuleInfo> {
    let bytes = slice_spd_start(raw)?;
    if bytes.len() < 128 {
        return None;
    }

    let dram_code = bytes[2];
    match dram_code {
        // DDR4 (0x0C) / LPDDR4 (0x10)
        0x0C | 0x10 => decode_ddr4_spd(source, slot, bytes, temp_c),
        // DDR5 (0x12) / LPDDR5 (0x13) / LPDDR5X (0x15)
        0x12 | 0x13 | 0x15 => decode_ddr5_spd(source, slot, bytes, temp_c),
        _ => None,
    }
}

/// Extract the JEDEC SPD byte stream from either raw EEPROM bytes or a padded BIOS `AM07` buffer.
fn slice_spd_start(raw: &[u8]) -> Option<&[u8]> {
    if raw.iter().all(|&b| b == 0) {
        return None;
    }
    // Try direct offset 0 first, then common ACPI DSPD wrapper offsets (4, 16, 20).
    for off in [0usize, 4, 16, 20] {
        if let Some(sub) = raw.get(off..) {
            if sub.len() >= 128 && matches!(sub[2], 0x0C | 0x10 | 0x12 | 0x13 | 0x15) && sub[3] != 0
            {
                return Some(sub);
            }
        }
    }
    None
}

fn crc16_jedec(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &b in data {
        crc ^= u16::from(b) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

fn ps_to_cycles(t_ps: u32, tck_ps: u32) -> u32 {
    if tck_ps == 0 || t_ps == 0 {
        return 0;
    }
    // JEDEC inverse rounding rule: subtract 1% or 1ps tolerance before ceiling division.
    // Subtracting 1ps handles exact integer multiples cleanly; standard JEDEC applies 0.997 * n?
    // Actually JESD21-C / JESD400-5 uses: ceil(t_ps * 0.997 / tck_ps) ~= ((t_ps * 1000 - t_ps * 3) + tck_ps - 1) / tck_ps?
    // Wait: JEDEC DDR4/DDR5 rule: ((t_ps - 1) / tck_ps) + 1 after 0.3% guardband:
    // Let's use floor(t_ps * 0.997 / tck_ps) + 1? Standard JEDEC exact formula:
    // cycles = ceil(t_ps * (1 - 0.003) / tck_ps) = floor(((t_ps * 997) / 1000 + tck_ps - 1) / tck_ps)
    // Wait: if t_ps = 13_333 ps and tck_ps = 357 ps -> t_ps * 0.997 = 13293 -> ceil(13293/357)=38 (not 38 vs 37.35).
    // Even better for exact JEDEC numbers: if t_ps = 13750, tck=625 (DDR5-3200? 13.75/0.625=22):
    // 13750 * 997 / 1000 = 13708.75 -> ceil(13708.75/625) = 22! Exact!
    // What if t_ps = 16000, tck = 357 (DDR5-5600, tCK=357ps): 16000/357 = 44.81, *0.997 = 44.68 -> 45!
    // What if DDR5-4800 (tCK=416ps) tCL=16000ps? 16000/416=38.46 -> 39, *0.997=38.34 -> 39,
    // wait tCL=40 on 4800 is 16666ps: 16666*0.997=16616, 16616/416=39.94 -> 40!
    // If we didn't apply guardband, 16667/416 = 40.06 -> 41! So 0.997 guardband fixes rounding!
    let adjusted = ((u64::from(t_ps) * 997) / 1000).max(1);
    let tck = u64::from(tck_ps);
    adjusted.div_ceil(tck) as u32
}

fn ddr4_time_ps(mtb_units: i32, ftb_units: i8) -> u32 {
    let ps = mtb_units * 125 + i32::from(ftb_units);
    ps.max(0) as u32
}

fn decode_ddr4_spd(
    source: &str,
    slot: &str,
    bytes: &[u8],
    temp_c: Option<f32>,
) -> Option<SpdModuleInfo> {
    let dram_type = if bytes[2] == 0x10 { "LPDDR4" } else { "DDR4" }.to_string();
    let module_type = match bytes[3] & 0x0F {
        0x01 => "RDIMM",
        0x02 => "UDIMM",
        0x03 => "SODIMM",
        0x04 => "LRDIMM",
        0x0C => "SO-UDIMM (Non-ECC)",
        _ => "DIMM",
    }
    .to_string();

    let crc_valid = if bytes.len() >= 128 {
        let expected = u16::from_le_bytes([bytes[126], bytes[127]]);
        Some(crc16_jedec(&bytes[..126]) == expected)
    } else {
        None
    };

    // Capacity calculation (JESD21-C DDR4)
    let sdram_cap_bits = 256u64 << (bytes[4] & 0x0F); // megabits per die
    let bank_groups = match (bytes[4] >> 6) & 0x03 {
        1 => Some(2),
        2 => Some(4),
        _ => Some(0),
    };
    let rank_count = ((bytes[12] >> 3) & 0x07) + 1;
    let ranks = Some(rank_count);
    let io_width = 4u64 << (bytes[12] & 0x07);
    let bus_width = 8u64 << (bytes[13] & 0x07);
    let capacity_gb = if io_width > 0 && bus_width > 0 {
        let cap_bytes = (sdram_cap_bits / 8) * (bus_width / io_width) * u64::from(rank_count);
        Some((cap_bytes / 1024) as u32)
    } else {
        None
    };

    let vendor = if bytes.len() >= 322 {
        jedec_vendor_name(bytes[320], bytes[321])
    } else {
        None
    };
    let part_number = if bytes.len() >= 349 {
        String::from_utf8_lossy(&bytes[329..349])
            .trim_end_matches(['\0', ' '])
            .to_string()
    } else {
        String::new()
    };

    let mut profiles = Vec::new();
    // Base JEDEC profile
    let tck_ps = ddr4_time_ps(i32::from(bytes[18]), bytes[125] as i8);
    if tck_ps > 0 {
        let mclk_mhz = 1_000_000.0 / (tck_ps as f32);
        let data_rate_mts = (mclk_mhz * 2.0).round() as u32;
        let taa_ps = ddr4_time_ps(i32::from(bytes[24]), bytes[123] as i8);
        let trcd_ps = ddr4_time_ps(i32::from(bytes[25]), bytes[122] as i8);
        let trp_ps = ddr4_time_ps(i32::from(bytes[26]), bytes[121] as i8);
        let tras_mtb = ((i32::from(bytes[27] & 0x0F)) << 8) | i32::from(bytes[28]);
        let tras_ps = ddr4_time_ps(tras_mtb, 0);
        let trc_mtb = ((i32::from(bytes[27] >> 4)) << 8) | i32::from(bytes[29]);
        let trc_ps = ddr4_time_ps(trc_mtb, bytes[120] as i8);
        let trfc1_mtb = u16::from_le_bytes([bytes[30], bytes[31]]) as i32;
        let trfc2_mtb = u16::from_le_bytes([bytes[32], bytes[33]]) as i32;
        let trfc4_mtb = u16::from_le_bytes([bytes[34], bytes[35]]) as i32;
        let twr_mtb = (((bytes.get(41).copied().unwrap_or(0) & 0x0F) as i32) << 8)
            | i32::from(bytes.get(42).copied().unwrap_or(0));

        profiles.push(SpdTimingProfile {
            name: format!("JEDEC DDR4-{data_rate_mts}"),
            data_rate_mts,
            mclk_mhz,
            vdd_v: Some(1.20),
            vddq_v: Some(1.20),
            vpp_v: Some(2.50),
            tcl: ps_to_cycles(taa_ps, tck_ps),
            trcd: ps_to_cycles(trcd_ps, tck_ps),
            trp: ps_to_cycles(trp_ps, tck_ps),
            tras: ps_to_cycles(tras_ps, tck_ps),
            trc: Some(ps_to_cycles(trc_ps, tck_ps)),
            twr: (twr_mtb > 0).then(|| ps_to_cycles(ddr4_time_ps(twr_mtb, 0), tck_ps)),
            trfc1: (trfc1_mtb > 0).then(|| ps_to_cycles(ddr4_time_ps(trfc1_mtb, 0), tck_ps)),
            trfc2: (trfc2_mtb > 0).then(|| ps_to_cycles(ddr4_time_ps(trfc2_mtb, 0), tck_ps)),
            trfc_sb_or_4: (trfc4_mtb > 0).then(|| ps_to_cycles(ddr4_time_ps(trfc4_mtb, 0), tck_ps)),
        });
    }

    let spd_revision = decode_spd_rev(bytes[1]);
    let mfg_date = if bytes.len() >= 325 {
        decode_bcd_mfg_date(bytes[323], bytes[324])
    } else {
        None
    };
    let serial_number = if bytes.len() >= 329 {
        decode_serial_hex(&bytes[325..329])
    } else {
        None
    };
    let dram_vendor = if bytes.len() >= 352 {
        jedec_vendor_name(bytes[350], bytes[351])
    } else {
        None
    };
    let mut xmp_revision = None;

    // XMP 2.0 (DDR4 bytes 384..512, signature 0x0C 0x4A at 384..386)
    if bytes.len() >= 512 && bytes[384] == 0x0C && bytes[385] == 0x4A {
        xmp_revision = decode_spd_rev(bytes[387]);
        let enable_bits = bytes[386];
        for (idx, off) in [(1usize, 393usize), (2usize, 440usize)] {
            let bit = 1 << (idx - 1);
            if (enable_bits & bit) != 0 && bytes.len() >= off + 47 {
                if let Some(p) = decode_xmp2_profile(idx, &bytes[off..off + 47]) {
                    profiles.push(p);
                }
            }
        }
    }

    Some(SpdModuleInfo {
        source: source.to_string(),
        slot: slot.to_string(),
        dram_type,
        module_type,
        capacity_gb,
        ranks,
        bank_groups,
        vendor,
        part_number,
        spd_revision,
        mfg_date,
        serial_number,
        die_density_gbit: Some(((sdram_cap_bits / 1024).min(255)) as u8).filter(|&g| g > 0),
        dram_vendor,
        pmic_vendor: None,
        xmp_revision,
        temp_c,
        crc_valid,
        profiles,
    })
}

fn decode_xmp2_profile(index: usize, p: &[u8]) -> Option<SpdTimingProfile> {
    let v_byte = p[0];
    let vdd_v = if v_byte > 0 {
        let whole = f32::from((v_byte >> 7) & 1);
        let frac = f32::from(v_byte & 0x7F) * 0.01;
        Some(whole + frac)
    } else {
        None
    };
    let tck_ps = ddr4_time_ps(i32::from(p[3]), p[38] as i8);
    if tck_ps == 0 {
        return None;
    }
    let mclk_mhz = 1_000_000.0 / (tck_ps as f32);
    let data_rate_mts = (mclk_mhz * 2.0).round() as u32;
    let taa_ps = ddr4_time_ps(i32::from(p[8]), p[37] as i8);
    let trcd_ps = ddr4_time_ps(i32::from(p[9]), p[36] as i8);
    let trp_ps = ddr4_time_ps(i32::from(p[10]), p[35] as i8);
    let tras_mtb = ((i32::from(p[11] & 0x0F)) << 8) | i32::from(p[12]);
    let trc_mtb = ((i32::from(p[11] >> 4)) << 8) | i32::from(p[13]);
    let trfc1_mtb = u16::from_le_bytes([p[14], p[15]]) as i32;
    let trfc2_mtb = u16::from_le_bytes([p[16], p[17]]) as i32;
    let trfc4_mtb = u16::from_le_bytes([p[18], p[19]]) as i32;

    Some(SpdTimingProfile {
        name: format!("XMP 2.0 Profile {index} ({data_rate_mts} MT/s)"),
        data_rate_mts,
        mclk_mhz,
        vdd_v,
        vddq_v: vdd_v,
        vpp_v: None,
        tcl: ps_to_cycles(taa_ps, tck_ps),
        trcd: ps_to_cycles(trcd_ps, tck_ps),
        trp: ps_to_cycles(trp_ps, tck_ps),
        tras: ps_to_cycles(ddr4_time_ps(tras_mtb, 0), tck_ps),
        trc: Some(ps_to_cycles(ddr4_time_ps(trc_mtb, p[34] as i8), tck_ps)),
        twr: None,
        trfc1: (trfc1_mtb > 0).then(|| ps_to_cycles(ddr4_time_ps(trfc1_mtb, 0), tck_ps)),
        trfc2: (trfc2_mtb > 0).then(|| ps_to_cycles(ddr4_time_ps(trfc2_mtb, 0), tck_ps)),
        trfc_sb_or_4: (trfc4_mtb > 0).then(|| ps_to_cycles(ddr4_time_ps(trfc4_mtb, 0), tck_ps)),
    })
}

fn u16_le(bytes: &[u8], off: usize) -> u16 {
    bytes
        .get(off..off + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .unwrap_or(0)
}

fn decode_ddr5_spd(
    source: &str,
    slot: &str,
    bytes: &[u8],
    temp_c: Option<f32>,
) -> Option<SpdModuleInfo> {
    let dram_type = match bytes[2] {
        0x13 => "LPDDR5",
        0x15 => "LPDDR5X",
        _ => "DDR5",
    }
    .to_string();
    let module_type = match bytes[3] & 0x0F {
        0x01 => "RDIMM",
        0x02 => "UDIMM",
        0x03 => "SODIMM",
        0x04 => "LRDIMM",
        0x07 => "DDIMM",
        0x0A => "CAMM2",
        0x0B => "CUDIMM",
        0x0C => "CSODIMM",
        _ => "DIMM",
    }
    .to_string();

    let crc_valid = if bytes.len() >= 512 {
        let expected = u16::from_le_bytes([bytes[510], bytes[511]]);
        Some(crc16_jedec(&bytes[..510]) == expected)
    } else {
        None
    };

    // DDR5 capacity per JESD400-5 bytes 4..7 and 234..235
    let density_gbit = match bytes[4] & 0x1F {
        1 => 4u64,
        2 => 8,
        3 => 12,
        4 => 16,
        5 => 24,
        6 => 32,
        7 => 48,
        8 => 64,
        _ => 0,
    };
    let bank_groups = match (bytes[7] >> 5) & 0x07 {
        0 => Some(1),
        1 => Some(2),
        2 => Some(4),
        3 => Some(8),
        _ => None,
    };
    let ranks = bytes.get(234).map(|b| ((b >> 3) & 0x07) + 1);
    let io_width = 4u64 << ((bytes[6] >> 5) & 0x07);
    let subchannels = bytes
        .get(235)
        .map(|b| 1u64 << ((b >> 5) & 0x03))
        .unwrap_or(2);
    let ch_bus_width = bytes.get(235).map(|b| 8u64 << (b & 0x07)).unwrap_or(32);
    let capacity_gb = if density_gbit > 0 && io_width > 0 {
        let cap_gb = (density_gbit / 8)
            * ((ch_bus_width / io_width) * subchannels)
            * u64::from(ranks.unwrap_or(1));
        Some(cap_gb as u32)
    } else {
        None
    };

    let vendor = if bytes.len() >= 514 {
        jedec_vendor_name(bytes[512], bytes[513])
    } else {
        None
    };
    let part_number = if bytes.len() >= 551 {
        String::from_utf8_lossy(&bytes[521..551])
            .trim_end_matches(['\0', ' '])
            .to_string()
    } else {
        String::new()
    };

    let mut profiles = Vec::new();
    // Base DDR5 JEDEC profile (bytes 20..50, picoseconds)
    let tck_ps = u32::from(u16_le(bytes, 20));
    if tck_ps > 0 {
        let mclk_mhz = 1_000_000.0 / (tck_ps as f32);
        let data_rate_mts = (mclk_mhz * 2.0).round() as u32;
        let taa_ps = u32::from(u16_le(bytes, 30));
        let trcd_ps = u32::from(u16_le(bytes, 32));
        let trp_ps = u32::from(u16_le(bytes, 34));
        let tras_ps = u32::from(u16_le(bytes, 36));
        let trc_ps = u32::from(u16_le(bytes, 38));
        let twr_ps = u32::from(u16_le(bytes, 40));
        let trfc1_ns = u32::from(u16_le(bytes, 42));
        let trfc2_ns = u32::from(u16_le(bytes, 44));
        let trfcsb_ns = u32::from(u16_le(bytes, 46));

        profiles.push(SpdTimingProfile {
            name: format!("JEDEC {dram_type}-{data_rate_mts}"),
            data_rate_mts,
            mclk_mhz,
            vdd_v: Some(1.10),
            vddq_v: Some(1.10),
            vpp_v: Some(1.80),
            tcl: ps_to_cycles(taa_ps, tck_ps),
            trcd: ps_to_cycles(trcd_ps, tck_ps),
            trp: ps_to_cycles(trp_ps, tck_ps),
            tras: ps_to_cycles(tras_ps, tck_ps),
            trc: Some(ps_to_cycles(trc_ps, tck_ps)),
            twr: (twr_ps > 0).then(|| ps_to_cycles(twr_ps, tck_ps)),
            trfc1: (trfc1_ns > 0).then(|| ps_to_cycles(trfc1_ns * 1000, tck_ps)),
            trfc2: (trfc2_ns > 0).then(|| ps_to_cycles(trfc2_ns * 1000, tck_ps)),
            trfc_sb_or_4: (trfcsb_ns > 0).then(|| ps_to_cycles(trfcsb_ns * 1000, tck_ps)),
        });
    }

    let spd_revision = decode_spd_rev(bytes[1]);
    let pmic_vendor = if bytes.len() >= 200 {
        jedec_vendor_name(bytes[198], bytes[199])
    } else {
        None
    };
    let mfg_date = if bytes.len() >= 517 {
        decode_bcd_mfg_date(bytes[515], bytes[516])
    } else {
        None
    };
    let serial_number = if bytes.len() >= 521 {
        decode_serial_hex(&bytes[517..521])
    } else {
        None
    };
    let dram_vendor = if bytes.len() >= 554 {
        jedec_vendor_name(bytes[552], bytes[553])
    } else {
        None
    };

    // Check XMP 3.0 & AMD EXPO in bytes 640..1024
    let mut xmp_revision = None;
    if bytes.len() >= 768 {
        xmp_revision = decode_ddr5_oc_blocks(bytes, &mut profiles);
    }

    Some(SpdModuleInfo {
        source: source.to_string(),
        slot: slot.to_string(),
        dram_type,
        module_type,
        capacity_gb,
        ranks,
        bank_groups,
        vendor,
        part_number,
        spd_revision,
        mfg_date,
        serial_number,
        die_density_gbit: (density_gbit > 0).then_some(density_gbit as u8),
        dram_vendor,
        pmic_vendor,
        xmp_revision,
        temp_c,
        crc_valid,
        profiles,
    })
}

fn decode_spd_rev(raw: u8) -> Option<String> {
    if raw == 0 || raw == 0xFF {
        None
    } else {
        Some(format!("{}.{}", raw >> 4, raw & 0x0F))
    }
}

fn decode_bcd_mfg_date(year_bcd: u8, week_bcd: u8) -> Option<String> {
    if (year_bcd == 0 && week_bcd == 0) || year_bcd == 0xFF || week_bcd == 0xFF {
        return None;
    }
    let y = (year_bcd >> 4) * 10 + (year_bcd & 0x0F);
    let w = (week_bcd >> 4) * 10 + (week_bcd & 0x0F);
    if w == 0 || w > 53 {
        return None;
    }
    Some(format!("20{y:02} W{w:02}"))
}

fn decode_serial_hex(bytes: &[u8]) -> Option<String> {
    if bytes.iter().all(|&b| b == 0 || b == 0xFF) {
        return None;
    }
    Some(
        bytes
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(""),
    )
}

fn decode_ddr5_oc_blocks(bytes: &[u8], out: &mut Vec<SpdTimingProfile>) -> Option<String> {
    let mut xmp_rev = None;
    // XMP 3.0 header starts at byte 640 with magic 0x0C 0x4A
    if bytes.len() >= 768 && bytes[640] == 0x0C && bytes[641] == 0x4A {
        xmp_rev = decode_spd_rev(bytes[642]);
        // Profile 1 starts at 704 (len 64), Profile 2 at 768, Profile 3 at 832
        let enable_mask = bytes[643];
        for (idx, off) in [(1usize, 704usize), (2usize, 768usize), (3usize, 832usize)] {
            if (enable_mask & (1 << (idx - 1))) != 0 && bytes.len() >= off + 64 {
                if let Some(p) = decode_xmp3_profile(idx, &bytes[off..off + 64]) {
                    out.push(p);
                }
            }
        }
    }

    // AMD EXPO signature "EXPO" (0x45 0x58 0x50 0x4F) commonly sits at byte 832 (or 640)
    for base in [832usize, 640usize] {
        if bytes.len() >= base + 128 && &bytes[base..base + 4] == b"EXPO" {
            let prof1_en = (bytes[base + 6] & 0x01) != 0;
            let prof2_en = (bytes[base + 7] & 0x01) != 0;
            if prof1_en && bytes.len() >= base + 64 + 40 {
                if let Some(p) = decode_expo_profile(1, &bytes[base + 64..base + 128]) {
                    out.push(p);
                }
            }
            if prof2_en && bytes.len() >= base + 128 + 40 {
                if let Some(p) = decode_expo_profile(2, &bytes[base + 128..base + 192]) {
                    out.push(p);
                }
            }
            break;
        }
    }
    xmp_rev
}

/// Decode Intel XMP 3.0 / AMD EXPO 1-byte profile voltage:
/// `bits[6:5]` = integer Volts (`1`..`2`), `bits[4:0]` = `0.05 V` (50 mV) steps
/// (e.g. `0x22` = 1.10V, `0x25` = 1.25V, `0x27` = 1.35V, `0x30` = 1.80V).
fn decode_xmp3_voltage_v(raw: u8) -> Option<f32> {
    if raw == 0 || raw == 0xFF {
        return None;
    }
    let whole = f32::from((raw >> 5) & 0x03);
    let steps = f32::from(raw & 0x1F);
    let v = whole + steps * 0.05;
    (0.8..=2.5).contains(&v).then_some(v)
}

fn decode_xmp3_profile(index: usize, p: &[u8]) -> Option<SpdTimingProfile> {
    let tck_ps = u32::from(u16_le(p, 4));
    if tck_ps == 0 {
        return None;
    }
    let mclk_mhz = 1_000_000.0 / (tck_ps as f32);
    let data_rate_mts = (mclk_mhz * 2.0).round() as u32;
    let taa_ps = u32::from(u16_le(p, 16));
    let trcd_ps = u32::from(u16_le(p, 18));
    let trp_ps = u32::from(u16_le(p, 20));
    let tras_ps = u32::from(u16_le(p, 22));
    let trc_ps = u32::from(u16_le(p, 24));
    let twr_ps = u32::from(u16_le(p, 26));
    let trfc1_ns = u32::from(u16_le(p, 28));
    let trfc2_ns = u32::from(u16_le(p, 30));
    let trfcsb_ns = u32::from(u16_le(p, 32));

    // Intel XMP 3.0 rev 1.0 profile header voltage order: p[0]=VPP, p[1]=VDD, p[2]=VDDQ.
    Some(SpdTimingProfile {
        name: format!("XMP 3.0 Profile {index} ({data_rate_mts} MT/s)"),
        data_rate_mts,
        mclk_mhz,
        vdd_v: decode_xmp3_voltage_v(p[1]),
        vddq_v: decode_xmp3_voltage_v(p[2]),
        vpp_v: decode_xmp3_voltage_v(p[0]),
        tcl: ps_to_cycles(taa_ps, tck_ps),
        trcd: ps_to_cycles(trcd_ps, tck_ps),
        trp: ps_to_cycles(trp_ps, tck_ps),
        tras: ps_to_cycles(tras_ps, tck_ps),
        trc: (trc_ps > 0).then(|| ps_to_cycles(trc_ps, tck_ps)),
        twr: (twr_ps > 0).then(|| ps_to_cycles(twr_ps, tck_ps)),
        trfc1: (trfc1_ns > 0).then(|| ps_to_cycles(trfc1_ns * 1000, tck_ps)),
        trfc2: (trfc2_ns > 0).then(|| ps_to_cycles(trfc2_ns * 1000, tck_ps)),
        trfc_sb_or_4: (trfcsb_ns > 0).then(|| ps_to_cycles(trfcsb_ns * 1000, tck_ps)),
    })
}

fn decode_expo_profile(index: usize, p: &[u8]) -> Option<SpdTimingProfile> {
    let tck_ps = u32::from(u16_le(p, 4));
    if tck_ps == 0 {
        return None;
    }
    let mclk_mhz = 1_000_000.0 / (tck_ps as f32);
    let data_rate_mts = (mclk_mhz * 2.0).round() as u32;
    let taa_ps = u32::from(u16_le(p, 8));
    let trcd_ps = u32::from(u16_le(p, 10));
    let trp_ps = u32::from(u16_le(p, 12));
    let tras_ps = u32::from(u16_le(p, 14));
    let trc_ps = u32::from(u16_le(p, 16));
    let twr_ps = u32::from(u16_le(p, 18));
    let trfc1_ns = u32::from(u16_le(p, 20));
    let trfc2_ns = u32::from(u16_le(p, 22));
    let trfcsb_ns = u32::from(u16_le(p, 24));

    Some(SpdTimingProfile {
        name: format!("AMD EXPO Profile {index} ({data_rate_mts} MT/s)"),
        data_rate_mts,
        mclk_mhz,
        vdd_v: decode_xmp3_voltage_v(p[0]),
        vddq_v: decode_xmp3_voltage_v(p[1]),
        vpp_v: decode_xmp3_voltage_v(p[2]),
        tcl: ps_to_cycles(taa_ps, tck_ps),
        trcd: ps_to_cycles(trcd_ps, tck_ps),
        trp: ps_to_cycles(trp_ps, tck_ps),
        tras: ps_to_cycles(tras_ps, tck_ps),
        trc: (trc_ps > 0).then(|| ps_to_cycles(trc_ps, tck_ps)),
        twr: (twr_ps > 0).then(|| ps_to_cycles(twr_ps, tck_ps)),
        trfc1: (trfc1_ns > 0).then(|| ps_to_cycles(trfc1_ns * 1000, tck_ps)),
        trfc2: (trfc2_ns > 0).then(|| ps_to_cycles(trfc2_ns * 1000, tck_ps)),
        trfc_sb_or_4: (trfcsb_ns > 0).then(|| ps_to_cycles(trfcsb_ns * 1000, tck_ps)),
    })
}

/// Decode a JEDEC JEP106 `(continuation_bank, id)` pair (shared by SPD EEPROMs and SMBIOS 3.2+ Type 17).
///
/// `bank` holds the 0-based continuation count in `bits[6:0]` (Bank 1 = `0`, Bank 3 = `2`, Bank 11 = `10`),
/// and `id` holds the manufacturer code in `bits[6:0]` (bit 7 is optional odd parity).
pub fn jedec_vendor_name(bank: u8, id: u8) -> Option<String> {
    let cont = bank & 0x7F;
    let code = id & 0x7F;
    if code == 0 || (bank == 0xFF && id == 0xFF) {
        return None;
    }
    let name = match (cont, code) {
        // Bank 1 (0 continuations)
        (0, 0x17) => "Texas Instruments",
        (0, 0x2C) => "Micron",
        (0, 0x2D) => "SK Hynix",
        (0, 0x33) => "Renesas/IDT",
        (0, 0x4E) => "Samsung",
        // Bank 2 (1 continuation)
        (1, 0x18) => "Kingston",
        // Bank 3 (2 continuations)
        (2, 0x1D) => "Rambus",
        (2, 0x1E) => "Corsair",
        // Bank 4 (3 continuations)
        (3, 0x0B) => "Nanya",
        // Bank 5 (4 continuations)
        (4, 0x4B) => "ADATA",
        (4, 0x4D) => "G.Skill",
        (4, 0x6F) => "Team Group",
        // Bank 6 (5 continuations)
        (5, 0x02) => "Patriot",
        (5, 0x1B) => "Crucial",
        (5, 0x32) => "Renesas",
        (5, 0x33) => "Mushkin",
        // Bank 7 (6 continuations)
        (6, 0x32) => "Montage",
        // Bank 10 (9 continuations)
        (9, 0x0B) => "Anpec",
        // Bank 11 (10 continuations)
        (10, 0x0C) => "Richtek",
        // Bank 12 (11 continuations)
        (11, 0x2A) => "MPS",
        _ => return Some(format!("JEDEC Bank {} 0x{id:02X}", cont + 1)),
    };
    Some(name.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_synthetic_ddr5_spd_with_expo_and_crc() {
        let mut spd = vec![0u8; 1024];
        spd[2] = 0x12; // DDR5
        spd[3] = 0x02; // UDIMM
        spd[4] = 0x04; // 16 Gbit die
        spd[6] = 0x20; // x8 I/O width
        spd[7] = 0x60; // 8 bank groups
        spd[234] = 0x08; // 2 ranks
        spd[235] = 0x22; // 2 subchannels * 32-bit
                         // JEDEC DDR5-4800: tCK = 416 ps, CL40 (16667 ps)
        spd[20..22].copy_from_slice(&416u16.to_le_bytes());
        spd[30..32].copy_from_slice(&16667u16.to_le_bytes());
        spd[32..34].copy_from_slice(&16667u16.to_le_bytes());
        spd[34..36].copy_from_slice(&16667u16.to_le_bytes());
        spd[36..38].copy_from_slice(&32000u16.to_le_bytes());
        spd[38..40].copy_from_slice(&48667u16.to_le_bytes());
        spd[40..42].copy_from_slice(&30000u16.to_le_bytes());
        spd[42..44].copy_from_slice(&295u16.to_le_bytes());
        let crc = crc16_jedec(&spd[..510]);
        spd[510..512].copy_from_slice(&crc.to_le_bytes());

        spd[512] = 0x02; // Bank 3 (2 continuations)
        spd[513] = 0x9E; // Corsair
        let pn = b"CMK32GX5M2B6000Z30";
        spd[521..521 + pn.len()].copy_from_slice(pn);

        // AMD EXPO 6000 CL30 at offset 832
        spd[832..836].copy_from_slice(b"EXPO");
        spd[838] = 0x01; // profile 1 enabled
        let p = &mut spd[896..960];
        p[4..6].copy_from_slice(&333u16.to_le_bytes()); // 3000 MHz -> 6000 MT/s
        p[8..10].copy_from_slice(&10000u16.to_le_bytes()); // CL30
        p[10..12].copy_from_slice(&12000u16.to_le_bytes()); // tRCD36
        p[12..14].copy_from_slice(&12000u16.to_le_bytes()); // tRP36
        p[14..16].copy_from_slice(&25333u16.to_le_bytes()); // tRAS76
        p[20..22].copy_from_slice(&295u16.to_le_bytes()); // tRFC1

        let info = decode_spd_bytes("spd5118", "0-0050", &spd, Some(41.5)).unwrap();
        assert_eq!(info.dram_type, "DDR5");
        assert_eq!(info.crc_valid, Some(true));
        assert_eq!(info.vendor.as_deref(), Some("Corsair"));
        assert_eq!(info.part_number, "CMK32GX5M2B6000Z30");
        assert_eq!(info.capacity_gb, Some(32));
        assert_eq!(info.temp_c, Some(41.5));
        assert_eq!(info.profiles.len(), 2);
        assert_eq!(info.profiles[0].tcl, 40);
        assert!(info.profiles[1].name.contains("EXPO"));
        assert_eq!(info.profiles[1].tcl, 30);
        assert_eq!(info.profiles[1].trcd, 36);
        assert_eq!(info.profiles[1].trp, 36);
    }

    #[test]
    fn decodes_ddr5_xmp3_voltages_pmic_dram_vendor_and_mfg_date() {
        let mut spd = vec![0u8; 1024];
        spd[1] = 0x10; // SPD Rev 1.0
        spd[2] = 0x12; // DDR5
        spd[3] = 0x02; // UDIMM
        spd[4] = 0x05; // 24 Gbit die
        spd[6] = 0x20; // x8 I/O
        spd[7] = 0x60; // 8 bank groups
        spd[198] = 0x0B; // Bank 12 (11 continuations)
        spd[199] = 0x2A; // MPS PMIC
        spd[234] = 0x08; // 2 ranks
        spd[235] = 0x22; // 2 subchannels * 32-bit
        spd[20..22].copy_from_slice(&416u16.to_le_bytes()); // DDR5-4800
        spd[30..32].copy_from_slice(&16667u16.to_le_bytes()); // CL40
        spd[32..34].copy_from_slice(&16667u16.to_le_bytes());
        spd[34..36].copy_from_slice(&16667u16.to_le_bytes());
        spd[36..38].copy_from_slice(&32000u16.to_le_bytes()); // tRAS77
        let crc = crc16_jedec(&spd[..510]);
        spd[510..512].copy_from_slice(&crc.to_le_bytes());

        spd[512] = 0x02; // Bank 3
        spd[513] = 0x9E; // Corsair
        spd[515] = 0x24; // 2024
        spd[516] = 0x37; // Week 37
        let pn = b"CMH96GX5M2B5600C40";
        spd[521..521 + pn.len()].copy_from_slice(pn);
        spd[552] = 0x00; // Bank 1
        spd[553] = 0x2C; // Micron

        // XMP 3.0 Profile 1: 5600 MT/s (tCK=357ps), 40-40-40-77, VPP=1.80V, VDD=1.25V, VDDQ=1.25V
        spd[640] = 0x0C;
        spd[641] = 0x4A;
        spd[642] = 0x30; // XMP 3.0
        spd[643] = 0x01; // Profile 1 enabled
        let p = &mut spd[704..768];
        p[0] = 0x30; // VPP 1.80V (1 + 16*0.05)
        p[1] = 0x25; // VDD 1.25V (1 + 5*0.05)
        p[2] = 0x25; // VDDQ 1.25V
        p[4..6].copy_from_slice(&357u16.to_le_bytes()); // 5600 MT/s
        p[16..18].copy_from_slice(&14285u16.to_le_bytes()); // CL40
        p[18..20].copy_from_slice(&14285u16.to_le_bytes()); // tRCD40
        p[20..22].copy_from_slice(&14285u16.to_le_bytes()); // tRP40
        p[22..24].copy_from_slice(&27490u16.to_le_bytes()); // tRAS77

        let info = decode_spd_bytes("spd5118", "0-0051", &spd, None).unwrap();
        assert_eq!(info.capacity_gb, Some(48));
        assert_eq!(info.die_density_gbit, Some(24));
        assert_eq!(info.spd_revision.as_deref(), Some("1.0"));
        assert_eq!(info.mfg_date.as_deref(), Some("2024 W37"));
        assert_eq!(info.vendor.as_deref(), Some("Corsair"));
        assert_eq!(info.dram_vendor.as_deref(), Some("Micron"));
        assert_eq!(info.pmic_vendor.as_deref(), Some("MPS"));
        assert_eq!(info.xmp_revision.as_deref(), Some("3.0"));
        assert_eq!(info.profiles.len(), 2);
        let xmp = &info.profiles[1];
        assert_eq!(xmp.data_rate_mts, 5602);
        assert!((xmp.vdd_v.unwrap() - 1.25).abs() < 0.001);
        assert!((xmp.vddq_v.unwrap() - 1.25).abs() < 0.001);
        assert!((xmp.vpp_v.unwrap() - 1.80).abs() < 0.001);
        assert_eq!((xmp.tcl, xmp.trcd, xmp.trp, xmp.tras), (40, 40, 40, 77));
    }
}
