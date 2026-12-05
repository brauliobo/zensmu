//! Best-effort Linux `hwmon` helpers for unprivileged AMD CPU sensors
//! (`k10temp` / `zenpower*`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const AMD_CPU_HWMON_CHIPS: &[&str] = &["k10temp", "zenpower", "zenpower3", "zenpower5"];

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
}
