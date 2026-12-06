//! Unprivileged reader and decoder for Linux `amdgpu` `gpu_metrics` binary blobs
//! (`/sys/class/drm/card*/device/gpu_metrics`), including `gpu_metrics_v2_2`
//! used by Cyan Skillfish (AMD BC-250) and Zen APU platforms.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

/// Maximum `gpu_metrics` blob size we will read from sysfs (64 KiB guard).
const MAX_GPU_METRICS_BYTES: usize = 65_536;

/// `struct metrics_table_header` (4 bytes) at offset 0 of every `gpu_metrics` blob.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuMetricsHeader {
    pub structure_size: u16,
    pub format_revision: u8,
    pub content_revision: u8,
}

/// Decoded APU fields from `struct gpu_metrics_v2_x` (`format_revision == 2`, >= 112 bytes;
/// `v2.2` adds `indep_throttle_status` at 120..128 bytes).
///
/// Unpopulated fields (`0xFFFF` / `0xFFFFFFFF` / `u64::MAX` sentinel written by
/// `smu_cmn_init_soft_gpu_metrics`) are decoded as `None`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GpuMetricsV2Decoded {
    pub temperature_gfx_c: Option<f32>,
    pub temperature_soc_c: Option<f32>,
    pub temperature_core_c: Vec<Option<f32>>,
    pub temperature_l3_c: Vec<Option<f32>>,
    pub average_gfx_activity: Option<u16>,
    pub average_mm_activity: Option<u16>,
    pub system_clock_counter: Option<u64>,
    pub average_socket_power_mw: Option<u16>,
    pub average_cpu_power_mw: Option<u16>,
    pub average_soc_power_mw: Option<u16>,
    pub average_gfx_power_mw: Option<u16>,
    pub average_core_power_mw: Vec<Option<u16>>,
    pub average_gfxclk_mhz: Option<u16>,
    pub average_socclk_mhz: Option<u16>,
    pub average_uclk_mhz: Option<u16>,
    pub average_fclk_mhz: Option<u16>,
    pub average_vclk_mhz: Option<u16>,
    pub average_dclk_mhz: Option<u16>,
    pub current_gfxclk_mhz: Option<u16>,
    pub current_socclk_mhz: Option<u16>,
    pub current_uclk_mhz: Option<u16>,
    pub current_fclk_mhz: Option<u16>,
    pub current_vclk_mhz: Option<u16>,
    pub current_dclk_mhz: Option<u16>,
    pub current_coreclk_mhz: Vec<Option<u16>>,
    pub current_l3clk_mhz: Vec<Option<u16>>,
    pub throttle_status: Option<u32>,
    pub fan_pwm: Option<u16>,
    pub indep_throttle_status: Option<u64>,
}

/// Snapshot of a single DRM card's `gpu_metrics` sysfs attribute.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GpuMetricsSnapshot {
    pub card: String,
    pub path: String,
    pub byte_len: usize,
    pub header: GpuMetricsHeader,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub v2: Option<GpuMetricsV2Decoded>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_hex: Option<String>,
}

impl GpuMetricsSnapshot {
    /// Short summary string like `"card0: v2.2 (128 bytes)"`.
    pub fn summary_line(&self) -> String {
        format!(
            "{}: v{}.{} ({} bytes, header size {})",
            self.card,
            self.header.format_revision,
            self.header.content_revision,
            self.byte_len,
            self.header.structure_size
        )
    }
}

/// Scan `/sys/class/drm/card*/device/gpu_metrics` (unprivileged) and decode each entry.
pub fn scan_drm_gpu_metrics(drm_dir: &Path, include_raw_hex: bool) -> Vec<GpuMetricsSnapshot> {
    let Ok(entries) = fs::read_dir(drm_dir) else {
        return Vec::new();
    };
    let mut cards: Vec<(String, std::path::PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("card") || name.contains('-') {
            continue;
        }
        let metrics_path = entry.path().join("device").join("gpu_metrics");
        if metrics_path.is_file() {
            cards.push((name, metrics_path));
        }
    }
    cards.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = Vec::new();
    for (card, path) in cards {
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        if bytes.len() < 4 || bytes.len() > MAX_GPU_METRICS_BYTES {
            continue;
        }
        if let Some(snap) =
            parse_gpu_metrics_bytes(&card, &path.display().to_string(), &bytes, include_raw_hex)
        {
            out.push(snap);
        }
    }
    out
}

/// Parse raw `gpu_metrics` bytes into header, optional `v2.x` decoded struct, and optional hex dump.
pub fn parse_gpu_metrics_bytes(
    card: &str,
    path: &str,
    bytes: &[u8],
    include_raw_hex: bool,
) -> Option<GpuMetricsSnapshot> {
    if bytes.len() < 4 {
        return None;
    }
    let header = GpuMetricsHeader {
        structure_size: read_u16(bytes, 0)?,
        format_revision: bytes[2],
        content_revision: bytes[3],
    };
    let v2 = if header.format_revision == 2 && bytes.len() >= 114 {
        decode_v2(bytes)
    } else {
        None
    };
    let raw_hex = if include_raw_hex {
        Some(format_hex_dump(bytes))
    } else {
        None
    };
    Some(GpuMetricsSnapshot {
        card: card.to_string(),
        path: path.to_string(),
        byte_len: bytes.len(),
        header,
        v2,
        raw_hex,
    })
}

fn decode_v2(bytes: &[u8]) -> Option<GpuMetricsV2Decoded> {
    let temperature_gfx_c = read_centi_c(bytes, 4);
    let temperature_soc_c = read_centi_c(bytes, 6);
    let temperature_core_c = (0..8)
        .map(|i| read_centi_c(bytes, 8 + i * 2))
        .collect::<Vec<_>>();
    let temperature_l3_c = (0..2)
        .map(|i| read_centi_c(bytes, 24 + i * 2))
        .collect::<Vec<_>>();
    let average_gfx_activity = read_opt_u16(bytes, 28);
    let average_mm_activity = read_opt_u16(bytes, 30);
    let system_clock_counter = read_opt_u64(bytes, 32);
    let average_socket_power_mw = read_opt_u16(bytes, 40);
    let average_cpu_power_mw = read_opt_u16(bytes, 42);
    let average_soc_power_mw = read_opt_u16(bytes, 44);
    let average_gfx_power_mw = read_opt_u16(bytes, 46);
    let average_core_power_mw = (0..8)
        .map(|i| read_opt_u16(bytes, 48 + i * 2))
        .collect::<Vec<_>>();

    let average_gfxclk_mhz = read_opt_u16(bytes, 64);
    let average_socclk_mhz = read_opt_u16(bytes, 66);
    let average_uclk_mhz = read_opt_u16(bytes, 68);
    let average_fclk_mhz = read_opt_u16(bytes, 70);
    let average_vclk_mhz = read_opt_u16(bytes, 72);
    let average_dclk_mhz = read_opt_u16(bytes, 74);

    let current_gfxclk_mhz = read_opt_u16(bytes, 76);
    let current_socclk_mhz = read_opt_u16(bytes, 78);
    let current_uclk_mhz = read_opt_u16(bytes, 80);
    let current_fclk_mhz = read_opt_u16(bytes, 82);
    let current_vclk_mhz = read_opt_u16(bytes, 84);
    let current_dclk_mhz = read_opt_u16(bytes, 86);
    let current_coreclk_mhz = (0..8)
        .map(|i| read_opt_u16(bytes, 88 + i * 2))
        .collect::<Vec<_>>();
    let current_l3clk_mhz = (0..2)
        .map(|i| read_opt_u16(bytes, 104 + i * 2))
        .collect::<Vec<_>>();

    let throttle_status = read_opt_u32(bytes, 108);
    let fan_pwm = read_opt_u16(bytes, 112);
    let indep_throttle_status = if bytes.len() >= 128 {
        read_opt_u64(bytes, 120)
    } else {
        None
    };

    Some(GpuMetricsV2Decoded {
        temperature_gfx_c,
        temperature_soc_c,
        temperature_core_c,
        temperature_l3_c,
        average_gfx_activity,
        average_mm_activity,
        system_clock_counter,
        average_socket_power_mw,
        average_cpu_power_mw,
        average_soc_power_mw,
        average_gfx_power_mw,
        average_core_power_mw,
        average_gfxclk_mhz,
        average_socclk_mhz,
        average_uclk_mhz,
        average_fclk_mhz,
        average_vclk_mhz,
        average_dclk_mhz,
        current_gfxclk_mhz,
        current_socclk_mhz,
        current_uclk_mhz,
        current_fclk_mhz,
        current_vclk_mhz,
        current_dclk_mhz,
        current_coreclk_mhz,
        current_l3clk_mhz,
        throttle_status,
        fan_pwm,
        indep_throttle_status,
    })
}

fn read_u16(bytes: &[u8], off: usize) -> Option<u16> {
    let chunk: [u8; 2] = bytes.get(off..off + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(chunk))
}

fn read_opt_u16(bytes: &[u8], off: usize) -> Option<u16> {
    read_u16(bytes, off).filter(|&v| v != u16::MAX)
}

fn read_centi_c(bytes: &[u8], off: usize) -> Option<f32> {
    read_opt_u16(bytes, off).map(|raw| raw as f32 / 100.0)
}

fn read_opt_u32(bytes: &[u8], off: usize) -> Option<u32> {
    let chunk: [u8; 4] = bytes.get(off..off + 4)?.try_into().ok()?;
    let val = u32::from_le_bytes(chunk);
    (val != u32::MAX).then_some(val)
}

fn read_opt_u64(bytes: &[u8], off: usize) -> Option<u64> {
    let chunk: [u8; 8] = bytes.get(off..off + 8)?.try_into().ok()?;
    let val = u64::from_le_bytes(chunk);
    (val != u64::MAX).then_some(val)
}

fn format_hex_dump(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for (row, chunk) in bytes.chunks(16).enumerate() {
        let _ = write!(out, "{:04x}:", row * 16);
        for b in chunk {
            let _ = write!(out, " {b:02x}");
        }
        out.push('\n');
    }
    out
}
