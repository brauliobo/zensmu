//! Best-effort Linux `hwmon` helpers for unprivileged AMD CPU/APU sensors
//! (`k10temp`, `zenpower*`, and `amdgpu`).

use crate::debug::{scan_drm_gpu_metrics, GpuMetricsSnapshot};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const AMD_CPU_HWMON_CHIPS: &[&str] = &["k10temp", "zenpower", "zenpower3", "zenpower5"];

/// Known motherboard / Super-I/O / EC `hwmon` chip prefixes exposing VRM, board, rail, and fan sensors.
const BOARD_HWMON_PREFIXES: &[&str] = &[
    "asus_wmi_sensors",
    "asus-ec-sensors",
    "asus_ec_sensors",
    "nct67",
    "nct66",
    "it87",
    "it86",
    "gigabyte_wmi",
    "msi_ec",
    "w83627",
    "f71882",
    "lm78",
];

/// Best-effort motherboard / VRM / rail / fan telemetry read from unprivileged Linux `hwmon`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BoardSensors {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chip: Option<String>,
    /// VRM / MOS temperature in °C (disconnected `<= 0.5°C` or `> 150°C` readings filtered out).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vrm_temp_c: Option<f32>,
    /// Motherboard / SYSTIN temperature in °C.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_temp_c: Option<f32>,
    /// CPU socket temperature in °C.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_temp_c: Option<f32>,
    /// Chipset temperature in °C.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chipset_temp_c: Option<f32>,
    /// `+12V` PSU/motherboard rail voltage in V.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rail_12v_v: Option<f32>,
    /// CPU fan speed in RPM.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_fan_rpm: Option<u32>,
    /// Number of chassis/system fan headers spinning (`> 0` RPM).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chassis_fans_active: Option<u32>,
    /// Total chassis/system fan headers reported by the board sensor chip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chassis_fans_total: Option<u32>,
}

impl BoardSensors {
    pub fn has_any(&self) -> bool {
        self.vrm_temp_c.is_some()
            || self.board_temp_c.is_some()
            || self.socket_temp_c.is_some()
            || self.chipset_temp_c.is_some()
            || self.rail_12v_v.is_some()
            || self.cpu_fan_rpm.is_some()
            || self.chassis_fans_total.is_some()
    }
}

fn is_board_hwmon_chip(chip: &str) -> bool {
    let lower = chip.to_ascii_lowercase();
    BOARD_HWMON_PREFIXES.iter().any(|p| lower.starts_with(p))
}

/// Read unprivileged motherboard / VRM / rail / fan sensors from `/sys/class/hwmon`.
pub fn read_board_sensors() -> Option<BoardSensors> {
    read_board_sensors_from_dir(Path::new("/sys/class/hwmon"))
}

/// Directory-parameterized reader for [`read_board_sensors`] (deterministic for tests).
pub fn read_board_sensors_from_dir(hwmon_root: &Path) -> Option<BoardSensors> {
    let mut out = BoardSensors::default();
    let mut chassis_active = 0u32;
    let mut chassis_total = 0u32;

    for dir in sorted_hwmon_dirs(hwmon_root) {
        let Some(chip) = read_trimmed(&dir.join("name")) else {
            continue;
        };
        if !is_board_hwmon_chip(&chip) {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut labels: Vec<(String, String)> = entries
            .flatten()
            .filter_map(|e| {
                let fname = e.file_name().to_string_lossy().into_owned();
                let prefix = fname.strip_suffix("_label")?.to_string();
                let label = read_trimmed(&e.path())?;
                Some((prefix, label))
            })
            .collect();
        labels.sort_by(|a, b| a.0.cmp(&b.0));

        let mut matched_any = false;
        for (prefix, label) in labels {
            let lower = label.to_ascii_lowercase();
            let Some(raw_str) = read_trimmed(&dir.join(format!("{prefix}_input"))) else {
                continue;
            };
            let Ok(raw) = raw_str.parse::<i64>() else {
                continue;
            };

            if prefix.starts_with("temp") {
                let c = raw as f32 / 1000.0;
                // Filter out disconnected/bogus motherboard sensors (e.g. 0.0°C or 216.0°C).
                if !c.is_finite() || !(1.0..=150.0).contains(&c) {
                    continue;
                }
                if out.vrm_temp_c.is_none()
                    && (lower.contains("vrm") || lower.contains("vr_mos") || lower.contains("mos"))
                {
                    out.vrm_temp_c = Some(c);
                    matched_any = true;
                } else if out.board_temp_c.is_none()
                    && (lower.contains("motherboard")
                        || lower == "systin"
                        || lower.contains("mainboard")
                        || lower == "system")
                {
                    out.board_temp_c = Some(c);
                    matched_any = true;
                } else if out.socket_temp_c.is_none() && lower.contains("socket") {
                    out.socket_temp_c = Some(c);
                    matched_any = true;
                } else if out.chipset_temp_c.is_none() && lower.contains("chipset") {
                    out.chipset_temp_c = Some(c);
                    matched_any = true;
                }
            } else if prefix.starts_with("in") {
                let v = raw as f32 / 1000.0;
                if out.rail_12v_v.is_none()
                    && (lower.contains("+12v") || lower == "12v")
                    && v.is_finite()
                    && (6.0..=16.0).contains(&v)
                {
                    out.rail_12v_v = Some(v);
                    matched_any = true;
                }
            } else if prefix.starts_with("fan") && (0..=25_000).contains(&raw) {
                let rpm = raw as u32;
                if out.cpu_fan_rpm.is_none() && lower.starts_with("cpu") && !lower.contains("opt") {
                    out.cpu_fan_rpm = Some(rpm);
                    matched_any = true;
                } else if lower.contains("chassis")
                    || lower.contains("sys")
                    || lower.contains("case")
                {
                    chassis_total = chassis_total.saturating_add(1);
                    if rpm > 0 {
                        chassis_active = chassis_active.saturating_add(1);
                    }
                    matched_any = true;
                }
            }
        }
        if matched_any && out.chip.is_none() {
            out.chip = Some(chip.clone());
        }

        // Gigabyte AM4 `gigabyte_wmi` exposes unlabeled `temp1..temp6` channels
        // (standard mapping: temp1 = Motherboard/System, temp2 = Chipset, temp5 = VRM MOS).
        if chip.eq_ignore_ascii_case("gigabyte_wmi") {
            let read_temp = |idx: u32| -> Option<f32> {
                let raw: i64 = read_trimmed(&dir.join(format!("temp{idx}_input")))?
                    .parse()
                    .ok()?;
                let c = raw as f32 / 1000.0;
                (c.is_finite() && (1.0..=150.0).contains(&c)).then_some(c)
            };
            let mut gb_matched = false;
            if out.board_temp_c.is_none() {
                if let Some(c) = read_temp(1) {
                    out.board_temp_c = Some(c);
                    gb_matched = true;
                }
            }
            if out.chipset_temp_c.is_none() {
                if let Some(c) = read_temp(2) {
                    out.chipset_temp_c = Some(c);
                    gb_matched = true;
                }
            }
            if out.vrm_temp_c.is_none() {
                if let Some(c) = read_temp(5) {
                    out.vrm_temp_c = Some(c);
                    gb_matched = true;
                }
            }
            if gb_matched && out.chip.is_none() {
                out.chip = Some(chip);
            }
        }
    }

    if chassis_total > 0 {
        out.chassis_fans_active = Some(chassis_active);
        out.chassis_fans_total = Some(chassis_total);
    }

    out.has_any().then_some(out)
}

/// Unprivileged `amdgpu` `gpu_metrics` + `hwmon` readings used on semi-custom APUs
/// (such as Cyan Skillfish / AMD BC-250) where SMU telemetry is exposed through
/// `amdgpu` rather than a `ryzen_smu` PM table.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AmdgpuApuTelemetry {
    pub gpu_metrics: Option<GpuMetricsSnapshot>,
    pub k10temp_tctl_c: Option<f32>,
    pub amdgpu_ppt_w: Option<f32>,
    pub amdgpu_edge_c: Option<f32>,
    pub amdgpu_vddnb_v: Option<f32>,
    pub amdgpu_vddgfx_v: Option<f32>,
}

/// Read unprivileged `amdgpu` `gpu_metrics` + `k10temp`/`amdgpu` `hwmon` readings
/// from standard Linux `/sys/class/hwmon` and `/sys/class/drm`.
pub fn read_amdgpu_apu_telemetry() -> Option<AmdgpuApuTelemetry> {
    read_amdgpu_apu_telemetry_from_dirs(Path::new("/sys/class/hwmon"), Path::new("/sys/class/drm"))
}

fn sorted_hwmon_dirs(hwmon_root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(hwmon_root) else {
        return Vec::new();
    };
    let mut dirs: Vec<(u32, String, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let num = name
                .strip_prefix("hwmon")?
                .parse::<u32>()
                .unwrap_or(u32::MAX);
            Some((num, name, e.path()))
        })
        .collect();
    dirs.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    dirs.into_iter().map(|(_, _, p)| p).collect()
}

/// Read unprivileged CPU `Tctl` temperature in °C from `/sys/class/hwmon`
/// (`k10temp`, `zenpower`, `zenpower3`, `zenpower5`).
pub fn read_cpu_tctl_c() -> Option<f32> {
    read_cpu_tctl_c_from_dir(Path::new("/sys/class/hwmon"))
}

/// Deterministic directory-parameterized reader for [`read_cpu_tctl_c`].
pub fn read_cpu_tctl_c_from_dir(hwmon_root: &Path) -> Option<f32> {
    for dir in sorted_hwmon_dirs(hwmon_root) {
        let Some(chip) = read_trimmed(&dir.join("name")) else {
            continue;
        };
        if AMD_CPU_HWMON_CHIPS.contains(&chip.as_str()) {
            if let Some(t) =
                read_labeled_sensor(&dir, "temp", "_input", "tctl", 1000.0, -40.0..=200.0)
            {
                return Some(t);
            }
        }
    }
    None
}

/// Deterministic directory-parameterized reader for [`AmdgpuApuTelemetry`].
pub fn read_amdgpu_apu_telemetry_from_dirs(
    hwmon_root: &Path,
    drm_root: &Path,
) -> Option<AmdgpuApuTelemetry> {
    let gpu_metrics = scan_drm_gpu_metrics(drm_root, false)
        .into_iter()
        .find(|s| s.header.format_revision == 2 && s.v2.is_some());

    let mut out = AmdgpuApuTelemetry {
        gpu_metrics,
        k10temp_tctl_c: read_cpu_tctl_c_from_dir(hwmon_root),
        ..Default::default()
    };

    for dir in sorted_hwmon_dirs(hwmon_root) {
        let Some(chip) = read_trimmed(&dir.join("name")) else {
            continue;
        };
        if chip == "amdgpu" {
            if out.amdgpu_ppt_w.is_none() {
                out.amdgpu_ppt_w = read_labeled_sensor(
                    &dir,
                    "power",
                    "_average",
                    "ppt",
                    1_000_000.0,
                    0.0..=2000.0,
                )
                .or_else(|| {
                    read_labeled_sensor(&dir, "power", "_input", "ppt", 1_000_000.0, 0.0..=2000.0)
                });
            }
            if out.amdgpu_edge_c.is_none() {
                out.amdgpu_edge_c =
                    read_labeled_sensor(&dir, "temp", "_input", "edge", 1000.0, -40.0..=200.0);
            }
            if out.amdgpu_vddnb_v.is_none() {
                out.amdgpu_vddnb_v =
                    read_labeled_sensor(&dir, "in", "_input", "vddnb", 1000.0, 0.05..=3.0);
            }
            if out.amdgpu_vddgfx_v.is_none() {
                out.amdgpu_vddgfx_v =
                    read_labeled_sensor(&dir, "in", "_input", "vddgfx", 1000.0, 0.05..=3.0);
            }
        }
    }

    let has_any = out.gpu_metrics.is_some()
        || out.k10temp_tctl_c.is_some()
        || out.amdgpu_ppt_w.is_some()
        || out.amdgpu_vddnb_v.is_some();
    has_any.then_some(out)
}

fn read_labeled_sensor(
    dir: &Path,
    kind_prefix: &str,
    value_suffix: &str,
    expected_label_lower: &str,
    scale: f64,
    valid_range: std::ops::RangeInclusive<f32>,
) -> Option<f32> {
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let fname = entry.file_name().to_string_lossy().into_owned();
        let Some(prefix) = fname.strip_suffix("_label") else {
            continue;
        };
        let Some(rest) = prefix.strip_prefix(kind_prefix) else {
            continue;
        };
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Some(label) = read_trimmed(&entry.path()) else {
            continue;
        };
        if !label.eq_ignore_ascii_case(expected_label_lower) {
            continue;
        }
        let raw_str = read_trimmed(&dir.join(format!("{prefix}{value_suffix}")))?;
        let raw: i64 = raw_str.parse().ok()?;
        let val = (raw as f64 / scale) as f32;
        if val.is_finite() && valid_range.contains(&val) {
            return Some(val);
        }
    }
    None
}

/// Read per-CCD temperatures (`Tccd1`, `Tccd2`, ...) in °C from Linux
/// `/sys/class/hwmon` (`k10temp` / `zenpower*`), keyed by 1-based CCD number.
pub fn read_ccd_temps_c() -> BTreeMap<u32, f32> {
    read_ccd_temps_c_from_dir(Path::new("/sys/class/hwmon"))
}

/// Read per-CCD temperatures (`Tccd1`, `Tccd2`, ...) in °C from an explicit
/// `hwmon` root directory (deterministic for tests).
pub fn read_ccd_temps_c_from_dir(hwmon_root: &Path) -> BTreeMap<u32, f32> {
    let Ok(entries) = fs::read_dir(hwmon_root) else {
        return BTreeMap::new();
    };

    let mut dirs: Vec<(u32, String, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let num = name
                .strip_prefix("hwmon")?
                .parse::<u32>()
                .unwrap_or(u32::MAX);
            Some((num, name, e.path()))
        })
        .collect();
    dirs.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    for (_, _, dir) in dirs {
        let Some(chip) = read_trimmed(&dir.join("name")) else {
            continue;
        };
        if !AMD_CPU_HWMON_CHIPS.contains(&chip.as_str()) {
            continue;
        }
        let temps = read_ccd_temps_from_chip_dir(&dir);
        if !temps.is_empty() {
            return temps;
        }
    }

    BTreeMap::new()
}

fn read_ccd_temps_from_chip_dir(dir: &Path) -> BTreeMap<u32, f32> {
    let Ok(files) = fs::read_dir(dir) else {
        return BTreeMap::new();
    };

    let mut temps = BTreeMap::new();
    for entry in files.flatten() {
        let fname = entry.file_name().to_string_lossy().into_owned();
        let Some(prefix) = fname.strip_suffix("_label") else {
            continue;
        };
        if !prefix.starts_with("temp")
            || prefix.len() <= 4
            || !prefix[4..].bytes().all(|b| b.is_ascii_digit())
        {
            continue;
        }
        let Some(label) = read_trimmed(&entry.path()) else {
            continue;
        };
        let Some(ccd) = parse_tccd_index(&label) else {
            continue;
        };
        let Some(raw_str) = read_trimmed(&dir.join(format!("{prefix}_input"))) else {
            continue;
        };
        let Ok(millideg) = raw_str.parse::<i64>() else {
            continue;
        };
        let temp_c = millideg as f32 / 1000.0;
        if temp_c.is_finite() && (-40.0..=200.0).contains(&temp_c) {
            temps.entry(ccd).or_insert(temp_c);
        }
    }
    temps
}

fn parse_tccd_index(label: &str) -> Option<u32> {
    let rest = label.strip_prefix("Tccd")?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let idx: u32 = rest.parse().ok()?;
    (1..=64).contains(&idx).then_some(idx)
}

fn read_trimmed(path: &Path) -> Option<String> {
    let s = fs::read_to_string(path).ok()?;
    let trimmed = s.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn reads_sorted_tccd_temperatures_and_ignores_other_sensors() {
        let tmp = tempdir().unwrap();

        let other = tmp.path().join("hwmon0");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("name"), "amdgpu\n").unwrap();
        fs::write(other.join("temp1_label"), "Tccd1\n").unwrap();
        fs::write(other.join("temp1_input"), "99000\n").unwrap();

        let k10 = tmp.path().join("hwmon1");
        fs::create_dir(&k10).unwrap();
        fs::write(k10.join("name"), "k10temp\n").unwrap();
        fs::write(k10.join("temp1_label"), "Tctl\n").unwrap();
        fs::write(k10.join("temp1_input"), "63400\n").unwrap();
        fs::write(k10.join("temp3_label"), "Tccd1\n").unwrap();
        fs::write(k10.join("temp3_input"), "65200\n").unwrap();
        fs::write(k10.join("temp4_label"), "Tccd2\n").unwrap();
        fs::write(k10.join("temp4_input"), "54800\n").unwrap();
        fs::write(k10.join("temp5_label"), "Tccd12\n").unwrap();
        fs::write(k10.join("temp5_input"), "48100\n").unwrap();
        fs::write(k10.join("temp6_label"), "Tccd0\n").unwrap();
        fs::write(k10.join("temp6_input"), "40000\n").unwrap();
        fs::write(k10.join("temp7_label"), "Tccd3\n").unwrap();
        fs::write(k10.join("temp7_input"), "not-a-number\n").unwrap();

        let temps = read_ccd_temps_c_from_dir(tmp.path());
        assert_eq!(temps.len(), 3);
        assert_eq!(temps.get(&1), Some(&65.2));
        assert_eq!(temps.get(&2), Some(&54.8));
        assert_eq!(temps.get(&12), Some(&48.1));
    }

    #[test]
    fn returns_empty_when_no_tccd_sensors_exist() {
        let tmp = tempdir().unwrap();
        let k10 = tmp.path().join("hwmon0");
        fs::create_dir(&k10).unwrap();
        fs::write(k10.join("name"), "k10temp\n").unwrap();
        fs::write(k10.join("temp1_label"), "Tctl\n").unwrap();
        fs::write(k10.join("temp1_input"), "42000\n").unwrap();

        assert!(read_ccd_temps_c_from_dir(tmp.path()).is_empty());
    }

    #[test]
    fn reads_amdgpu_apu_telemetry_from_hwmon_and_drm_dirs() {
        let tmp = tempfile::Builder::new()
            .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .tempdir()
            .unwrap();
        let hwmon = tmp.path().join("hwmon");
        let drm = tmp.path().join("drm");

        let k10 = hwmon.join("hwmon0");
        fs::create_dir_all(&k10).unwrap();
        fs::write(k10.join("name"), "k10temp\n").unwrap();
        fs::write(k10.join("temp1_label"), "Tctl\n").unwrap();
        fs::write(k10.join("temp1_input"), "60600\n").unwrap();

        let gpu = hwmon.join("hwmon1");
        fs::create_dir_all(&gpu).unwrap();
        fs::write(gpu.join("name"), "amdgpu\n").unwrap();
        fs::write(gpu.join("temp1_label"), "edge\n").unwrap();
        fs::write(gpu.join("temp1_input"), "59000\n").unwrap();
        fs::write(gpu.join("power1_label"), "PPT\n").unwrap();
        // 120.5 W (> 65.535 W u16 wrap limit of gpu_metrics_v2_2)
        fs::write(gpu.join("power1_average"), "120500000\n").unwrap();
        fs::write(gpu.join("in0_label"), "vddgfx\n").unwrap();
        fs::write(gpu.join("in0_input"), "693\n").unwrap();
        fs::write(gpu.join("in1_label"), "vddnb\n").unwrap();
        fs::write(gpu.join("in1_input"), "818\n").unwrap();

        let card0 = drm.join("card0").join("device");
        fs::create_dir_all(&card0).unwrap();
        let mut metrics = vec![0xFFu8; 128];
        metrics[0..2].copy_from_slice(&128u16.to_le_bytes());
        metrics[2] = 2;
        metrics[3] = 2;
        metrics[78..80].copy_from_slice(&1254u16.to_le_bytes());
        metrics[80..82].copy_from_slice(&450u16.to_le_bytes());
        metrics[82..84].copy_from_slice(&450u16.to_le_bytes());
        fs::write(card0.join("gpu_metrics"), &metrics).unwrap();

        let apu = read_amdgpu_apu_telemetry_from_dirs(&hwmon, &drm).unwrap();
        assert_eq!(apu.k10temp_tctl_c, Some(60.6));
        assert_eq!(read_cpu_tctl_c_from_dir(&hwmon), Some(60.6));
        assert_eq!(apu.amdgpu_edge_c, Some(59.0));
        assert_eq!(apu.amdgpu_ppt_w, Some(120.5));
        assert_eq!(apu.amdgpu_vddgfx_v, Some(0.693));
        assert_eq!(apu.amdgpu_vddnb_v, Some(0.818));
        assert_eq!(apu.gpu_metrics.as_ref().unwrap().header.content_revision, 2);
    }

    #[test]
    fn reads_board_sensors_and_filters_disconnected_vrm_readings() {
        let tmp = tempdir().unwrap();
        let asus = tmp.path().join("hwmon3");
        fs::create_dir(&asus).unwrap();
        fs::write(asus.join("name"), "asus_wmi_sensors\n").unwrap();
        fs::write(asus.join("in2_label"), "+12V Voltage\n").unwrap();
        fs::write(asus.join("in2_input"), "10080\n").unwrap();
        fs::write(asus.join("temp2_label"), "CPU Socket Temperature\n").unwrap();
        fs::write(asus.join("temp2_input"), "38000\n").unwrap();
        fs::write(asus.join("temp3_label"), "Motherboard Temperature\n").unwrap();
        fs::write(asus.join("temp3_input"), "55000\n").unwrap();
        fs::write(asus.join("temp4_label"), "Chipset Temperature\n").unwrap();
        fs::write(asus.join("temp4_input"), "47000\n").unwrap();
        fs::write(asus.join("temp5_label"), "Tsensor 1 Temperature\n").unwrap();
        fs::write(asus.join("temp5_input"), "216000\n").unwrap();
        fs::write(asus.join("temp6_label"), "CPU VRM Temperature\n").unwrap();
        fs::write(asus.join("temp6_input"), "0\n").unwrap();
        fs::write(asus.join("fan1_label"), "CPU Fan\n").unwrap();
        fs::write(asus.join("fan1_input"), "1261\n").unwrap();
        fs::write(asus.join("fan2_label"), "Chassis Fan 1\n").unwrap();
        fs::write(asus.join("fan2_input"), "0\n").unwrap();
        fs::write(asus.join("fan3_label"), "Chassis Fan 2\n").unwrap();
        fs::write(asus.join("fan3_input"), "0\n").unwrap();

        let board = read_board_sensors_from_dir(tmp.path()).unwrap();
        assert_eq!(board.chip.as_deref(), Some("asus_wmi_sensors"));
        assert_eq!(board.vrm_temp_c, None); // 0°C filtered out
        assert_eq!(board.board_temp_c, Some(55.0));
        assert_eq!(board.socket_temp_c, Some(38.0));
        assert_eq!(board.chipset_temp_c, Some(47.0));
        assert_eq!(board.rail_12v_v, Some(10.08));
        assert_eq!(board.cpu_fan_rpm, Some(1261));
        assert_eq!(board.chassis_fans_active, Some(0));
        assert_eq!(board.chassis_fans_total, Some(2));
    }

    #[test]
    fn reads_unlabeled_gigabyte_wmi_vrm_and_board_temps() {
        let tmp = tempdir().unwrap();
        let gb = tmp.path().join("hwmon3");
        fs::create_dir(&gb).unwrap();
        fs::write(gb.join("name"), "gigabyte_wmi\n").unwrap();
        fs::write(gb.join("temp1_input"), "45000\n").unwrap();
        fs::write(gb.join("temp2_input"), "54000\n").unwrap();
        fs::write(gb.join("temp5_input"), "112000\n").unwrap();

        let board = read_board_sensors_from_dir(tmp.path()).unwrap();
        assert_eq!(board.chip.as_deref(), Some("gigabyte_wmi"));
        assert_eq!(board.board_temp_c, Some(45.0));
        assert_eq!(board.chipset_temp_c, Some(54.0));
        assert_eq!(board.vrm_temp_c, Some(112.0));
    }
}
