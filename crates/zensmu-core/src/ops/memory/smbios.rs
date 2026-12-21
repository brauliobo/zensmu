//! SMBIOS / DMI Type 17 (Memory Device) parser for `/sys/firmware/dmi/tables/DMI`.

use serde::{Deserialize, Serialize};

/// Decoded SMBIOS Type 17 memory slot metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmbiosMemorySlot {
    pub handle: u16,
    pub device_locator: String,
    pub bank_locator: String,
    pub size_mb: u32,
    pub memory_type: String,
    #[serde(default)]
    pub type_detail: Vec<String>,
    #[serde(default)]
    pub total_width_bits: Option<u16>,
    #[serde(default)]
    pub data_width_bits: Option<u16>,
    pub speed_mts: Option<u32>,
    pub configured_speed_mts: Option<u32>,
    pub manufacturer: String,
    pub part_number: String,
    pub form_factor: String,
    pub rank: Option<u8>,
    pub configured_voltage_mv: Option<u32>,
    pub min_voltage_mv: Option<u32>,
    pub max_voltage_mv: Option<u32>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub serial_number: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pmic_vendor: Option<String>,
}

impl SmbiosMemorySlot {
    pub fn is_populated(&self) -> bool {
        self.size_mb > 0
    }
}

/// Parse all SMBIOS Type 17 (Memory Device) structures from raw `/sys/firmware/dmi/tables/DMI`.
pub fn parse_smbios_type17(raw: &[u8]) -> Vec<SmbiosMemorySlot> {
    let mut slots = Vec::new();
    let mut pos = 0usize;

    while pos + 4 <= raw.len() {
        let rec_type = raw[pos];
        let rec_len = raw[pos + 1] as usize;
        let handle = u16::from_le_bytes([raw[pos + 2], raw[pos + 3]]);

        if rec_len < 4 || pos + rec_len > raw.len() {
            break;
        }

        let formatted = &raw[pos..pos + rec_len];
        let strings = parse_string_table(raw, pos + rec_len);
        let next_pos = strings.next_offset;

        if rec_type == 17 && rec_len >= 0x15 {
            slots.push(decode_type17(handle, formatted, &strings.items));
        }

        // Type 127 = End-of-Table
        if rec_type == 127 {
            break;
        }
        if next_pos <= pos {
            break;
        }
        pos = next_pos;
    }

    slots
}

struct ParsedStrings {
    items: Vec<String>,
    next_offset: usize,
}

fn parse_string_table(raw: &[u8], start: usize) -> ParsedStrings {
    let mut items = Vec::new();
    let mut pos = start;

    // If immediately double-NUL, there are zero strings.
    if pos + 1 < raw.len() && raw[pos] == 0 && raw[pos + 1] == 0 {
        return ParsedStrings {
            items,
            next_offset: pos + 2,
        };
    }

    while pos < raw.len() {
        if raw[pos] == 0 {
            return ParsedStrings {
                items,
                next_offset: pos + 1,
            };
        }
        let s_start = pos;
        while pos < raw.len() && raw[pos] != 0 {
            pos += 1;
        }
        let s = String::from_utf8_lossy(&raw[s_start..pos])
            .trim()
            .to_string();
        items.push(s);
        pos += 1;
        if pos < raw.len() && raw[pos] == 0 {
            return ParsedStrings {
                items,
                next_offset: pos + 1,
            };
        }
    }

    ParsedStrings {
        items,
        next_offset: raw.len(),
    }
}

fn dmi_str(strings: &[String], idx: u8) -> String {
    if idx == 0 {
        return String::new();
    }
    strings
        .get((idx as usize).saturating_sub(1))
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn u16_at(buf: &[u8], off: usize) -> Option<u16> {
    buf.get(off..off + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
}

fn u32_at(buf: &[u8], off: usize) -> Option<u32> {
    buf.get(off..off + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn decode_type17(handle: u16, f: &[u8], strings: &[String]) -> SmbiosMemorySlot {
    let total_width_bits = u16_at(f, 0x08).filter(|&w| w > 0 && w != 0xFFFF);
    let data_width_bits = u16_at(f, 0x0A).filter(|&w| w > 0 && w != 0xFFFF);

    let size_raw = u16_at(f, 0x0C).unwrap_or(0);
    let mut size_mb: u32 = if size_raw == 0 || size_raw == 0xFFFF {
        0
    } else if size_raw == 0x7FFF {
        u32_at(f, 0x1C).unwrap_or(0) & 0x7FFF_FFFF
    } else if (size_raw & 0x8000) != 0 {
        u32::from(size_raw & 0x7FFF) / 1024
    } else {
        u32::from(size_raw)
    };
    if size_raw == 0x7FFF && size_mb == 0 {
        size_mb = 0;
    }

    let form_factor_code = f.get(0x0E).copied().unwrap_or(0);
    let device_locator = dmi_str(strings, f.get(0x10).copied().unwrap_or(0));
    let bank_locator = dmi_str(strings, f.get(0x11).copied().unwrap_or(0));
    let mem_type_code = f.get(0x12).copied().unwrap_or(0);
    let type_detail = decode_type_detail(u16_at(f, 0x13).unwrap_or(0));

    let speed_raw = u16_at(f, 0x15).unwrap_or(0);
    let speed_mts = if speed_raw > 0 && speed_raw < 0xFFFF {
        Some(u32::from(speed_raw))
    } else if speed_raw == 0xFFFF {
        u32_at(f, 0x54).filter(|&v| v > 0)
    } else {
        None
    };

    let mut manufacturer = clean_dmi_field(&dmi_str(strings, f.get(0x17).copied().unwrap_or(0)));
    let serial_number = clean_dmi_field(&dmi_str(strings, f.get(0x18).copied().unwrap_or(0)));
    let part_number = clean_dmi_field(&dmi_str(strings, f.get(0x1A).copied().unwrap_or(0)));

    // SMBIOS 3.2+ Module Manufacturer ID (0x2C, 2 bytes JEP106: [bank_cont, id]) fallback.
    if manufacturer.is_empty() && f.len() >= 0x2E {
        if let Some(name) = super::spd::jedec_vendor_name(f[0x2C], f[0x2D]) {
            manufacturer = name;
        }
    }
    // SMBIOS 3.7+ PMIC0 Manufacturer ID (0x5C, 2 bytes JEP106: [bank_cont, id]).
    let pmic_vendor = if f.len() >= 0x5E {
        super::spd::jedec_vendor_name(f[0x5C], f[0x5D])
    } else {
        None
    };

    let rank = f
        .get(0x1B)
        .copied()
        .map(|attr| attr & 0x0F)
        .filter(|&r| r > 0);

    let cfg_speed_raw = u16_at(f, 0x20).unwrap_or(0);
    let configured_speed_mts = if cfg_speed_raw > 0 && cfg_speed_raw < 0xFFFF {
        Some(u32::from(cfg_speed_raw))
    } else if cfg_speed_raw == 0xFFFF {
        u32_at(f, 0x58).filter(|&v| v > 0)
    } else {
        None
    };

    let min_voltage_mv = u16_at(f, 0x22).filter(|&v| v > 0).map(u32::from);
    let max_voltage_mv = u16_at(f, 0x24).filter(|&v| v > 0).map(u32::from);
    let configured_voltage_mv = u16_at(f, 0x26).filter(|&v| v > 0).map(u32::from);

    SmbiosMemorySlot {
        handle,
        device_locator,
        bank_locator,
        size_mb,
        memory_type: memory_type_label(mem_type_code).into(),
        type_detail,
        total_width_bits,
        data_width_bits,
        speed_mts,
        configured_speed_mts,
        manufacturer,
        part_number,
        form_factor: form_factor_label(form_factor_code).into(),
        rank,
        configured_voltage_mv,
        min_voltage_mv,
        max_voltage_mv,
        serial_number,
        pmic_vendor,
    }
}

fn decode_type_detail(bits: u16) -> Vec<String> {
    let flags = [
        (7, "Synchronous"),
        (13, "Registered"),
        (14, "Unbuffered"),
        (15, "LRDIMM"),
    ];
    flags
        .into_iter()
        .filter(|&(bit, _)| ((bits >> bit) & 1) != 0)
        .map(|(_, name)| name.to_string())
        .collect()
}

fn clean_dmi_field(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.eq_ignore_ascii_case("Unknown")
        || trimmed.eq_ignore_ascii_case("Not Specified")
        || trimmed.eq_ignore_ascii_case("To Be Filled By O.E.M.")
    {
        String::new()
    } else {
        trimmed.to_string()
    }
}

fn form_factor_label(code: u8) -> &'static str {
    match code {
        0x09 => "DIMM",
        0x0D => "SODIMM",
        0x0E => "SRIMM",
        0x0F => "FB-DIMM",
        0x10 => "Die",
        0x11 => "CAMM",
        _ => "Unknown",
    }
}

fn memory_type_label(code: u8) -> &'static str {
    match code {
        0x12 => "DDR",
        0x13 => "DDR2",
        0x18 => "DDR3",
        0x1A => "DDR4",
        0x1B => "LPDDR",
        0x1C => "LPDDR2",
        0x1D => "LPDDR3",
        0x1E => "LPDDR4",
        0x22 => "DDR5",
        0x23 => "LPDDR5",
        _ => "Unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::too_many_arguments)]
    fn build_type17_record(
        handle: u16,
        size_u16: u16,
        ext_size: u32,
        speed: u16,
        cfg_speed: u16,
        mem_type: u8,
        rank: u8,
        volt_mv: u16,
        strings: &[&str],
    ) -> Vec<u8> {
        let mut rec = vec![0u8; 0x5C];
        rec[0] = 17;
        rec[1] = 0x5C;
        rec[2..4].copy_from_slice(&handle.to_le_bytes());
        rec[0x08..0x0A].copy_from_slice(&64u16.to_le_bytes());
        rec[0x0A..0x0C].copy_from_slice(&64u16.to_le_bytes());
        rec[0x0C..0x0E].copy_from_slice(&size_u16.to_le_bytes());
        rec[0x0E] = 0x09; // DIMM
        rec[0x10] = 1; // device locator
        rec[0x11] = 2; // bank locator
        rec[0x12] = mem_type;
        rec[0x13..0x15].copy_from_slice(&((1u16 << 7) | (1u16 << 14)).to_le_bytes());
        rec[0x15..0x17].copy_from_slice(&speed.to_le_bytes());
        rec[0x17] = 3; // manufacturer
        rec[0x1A] = 4; // part number
        rec[0x1B] = rank & 0x0F;
        rec[0x1C..0x20].copy_from_slice(&ext_size.to_le_bytes());
        rec[0x20..0x22].copy_from_slice(&cfg_speed.to_le_bytes());
        rec[0x26..0x28].copy_from_slice(&volt_mv.to_le_bytes());
        for s in strings {
            rec.extend_from_slice(s.as_bytes());
            rec.push(0);
        }
        if strings.is_empty() {
            rec.push(0);
        }
        rec.push(0);
        rec
    }

    #[test]
    fn parses_ddr5_extended_size_and_empty_slots() {
        let mut dmi = Vec::new();
        dmi.extend_from_slice(&build_type17_record(
            0x0010,
            0x7FFF,
            49152, // 48 GiB in MiB
            5600,
            4000,
            0x22, // DDR5
            2,    // Dual Rank
            1100,
            &["DIMM_A1", "BANK 0", "Corsair", "CMK96GX5M2B5600C40"],
        ));
        dmi.extend_from_slice(&build_type17_record(
            0x0011,
            0,
            0,
            0,
            0,
            0x02,
            0,
            0,
            &["DIMM_A2", "BANK 0", "Unknown", "Not Specified"],
        ));
        dmi.extend_from_slice(&[127, 4, 0xFF, 0x00, 0, 0]);

        let parsed = parse_smbios_type17(&dmi);
        assert_eq!(parsed.len(), 2);

        assert!(parsed[0].is_populated());
        assert_eq!(parsed[0].device_locator, "DIMM_A1");
        assert_eq!(parsed[0].size_mb, 49152);
        assert_eq!(parsed[0].memory_type, "DDR5");
        assert_eq!(parsed[0].total_width_bits, Some(64));
        assert_eq!(parsed[0].data_width_bits, Some(64));
        assert_eq!(parsed[0].type_detail, vec!["Synchronous", "Unbuffered"]);
        assert_eq!(parsed[0].speed_mts, Some(5600));
        assert_eq!(parsed[0].configured_speed_mts, Some(4000));
        assert_eq!(parsed[0].manufacturer, "Corsair");
        assert_eq!(parsed[0].part_number, "CMK96GX5M2B5600C40");
        assert_eq!(parsed[0].rank, Some(2));
        assert_eq!(parsed[0].configured_voltage_mv, Some(1100));

        assert!(!parsed[1].is_populated());
        assert_eq!(parsed[1].manufacturer, "");
        assert_eq!(parsed[1].part_number, "");
    }
}
