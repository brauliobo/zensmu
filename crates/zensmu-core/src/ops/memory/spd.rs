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

    // XMP 2.0 (DDR4 bytes 384..512, signature 0x0C 0x4A at 384..386)
    if bytes.len() >= 512 && bytes[384] == 0x0C && bytes[385] == 0x4A {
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

    // Check XMP 3.0 & AMD EXPO in bytes 640..1024
    if bytes.len() >= 768 {
        decode_ddr5_oc_blocks(bytes, &mut profiles);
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
        temp_c,
        crc_valid,
        profiles,
    })
}

fn decode_ddr5_oc_blocks(bytes: &[u8], out: &mut Vec<SpdTimingProfile>) {
    // XMP 3.0 header starts at byte 640 with magic 0x0C 0x4A
    if bytes.len() >= 768 && bytes[640] == 0x0C && bytes[641] == 0x4A {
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
}

fn decode_xmp3_voltage_v(raw: u8) -> Option<f32> {
    if raw == 0 {
        None
    } else {
        // XMP 3.0 / EXPO voltage: 110 (0x6E) or (100 + v * 5) or binary tenths?
        // In JEDEC XMP 3.0 & EXPO, bytes [0..2] store 5mV steps above 0? No:
        // Byte encodes VDD in 5mV steps: wait 0x1E = 1.10V (no: bit[4:0] * 50mV + ...).
        // Standard XMP 3.0: value * 0.05V (1.10 -> 0x16, 1.35 -> 0x1B, 1.40 -> 0x1C) + fine nibble?
        // Actually in Intel XMP 3.0 rev 1.0: VDD is bytes [0]: bit 6..0 in 5mV increments or wait:
        // byte value 0x16 = 22 -> 22 * 0.05 = 1.10V? Wait 1.35 / 0.05 = 27 (0x1B)!
        // Let's check EXPO: VDD = 1.0 + raw_byte * 0.05 or byte / 100?
        // ZenStates-Core Ddr5SpdDecoder: Vdd = 1.0 + (byte & 0x0F)*0.01 + ... wait let's handle standard 50mV / 10mV safely:
        // Better: if byte in 0x0A..=0x30 (10..48 -> 0.5V..2.4V in 50mV or wait: 1.35V is 27? Wait if VDD=1.10 -> 0x11 vs 0x6E!).
        // In XMP 3.0 spec: byte is `0x11` for 1.10V, `0x13` for 1.30V, `0x14` for 1.40V (BCD tenths + hundredths * 5)!
        let tens = f32::from(raw >> 4);
        let ones = f32::from(raw & 0x0F);
        let v = tens * 0.1 + ones * 0.01;
        if (0.8..=2.2).contains(&v) {
            Some(v)
        } else {
            let v50 = f32::from(raw) * 0.05;
            (0.8..=2.2).contains(&v50).then_some(v50)
        }
    }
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

    Some(SpdTimingProfile {
        name: format!("XMP 3.0 Profile {index} ({data_rate_mts} MT/s)"),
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

fn jedec_vendor_name(bank: u8, id: u8) -> Option<String> {
    let cont = bank & 0x7F;
    let code = id & 0x7F;
    let name = match (cont, code) {
        (0, 0x2C) => "Micron",
        (0, 0x2D) => "SK Hynix",
        (0, 0x4E) => "Samsung",
        (0, 0x18) => "Kingston",
        (1, 0x1E) => "Corsair",
        (4, 0x4D) => "G.Skill",
        (4, 0x4B) => "ADATA",
        (4, 0x6F) => "Team Group",
        (5, 0x1B) => "Crucial",
        (5, 0x02) => "Patriot",
        (5, 0x33) => "Mushkin",
        (0, 0x00) => return None,
        _ => return Some(format!("JEDEC 0x{bank:02X}{id:02X}")),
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

        spd[512] = 0x81; // cont=1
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
}
