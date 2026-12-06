use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

/// Privacy-safe OS, kernel, motherboard, and BIOS metadata.
///
/// Only reads non-identifying fields; never reads serial numbers, UUIDs,
/// hostnames, usernames, or network addresses.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemBoardInfo {
    pub kernel_release: Option<String>,
    pub os_pretty_name: Option<String>,
    pub board_vendor: Option<String>,
    pub board_name: Option<String>,
    pub bios_version: Option<String>,
    pub bios_date: Option<String>,
    /// Privacy-safe PCI vendor:device ID of the host root complex (`0000:00:00.0`, e.g. `1022:13e0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_complex_pci_id: Option<String>,
}

impl SystemBoardInfo {
    /// Collect OS, kernel, and non-identifying DMI board/BIOS strings from Linux sysfs/procfs.
    pub fn detect_linux() -> Self {
        Self {
            kernel_release: read_trimmed_file(Path::new("/proc/sys/kernel/osrelease")),
            os_pretty_name: fs::read_to_string("/etc/os-release")
                .ok()
                .and_then(|s| parse_os_release_pretty_name(&s)),
            board_vendor: read_trimmed_file(Path::new("/sys/devices/virtual/dmi/id/board_vendor")),
            board_name: read_trimmed_file(Path::new("/sys/devices/virtual/dmi/id/board_name")),
            bios_version: read_trimmed_file(Path::new("/sys/devices/virtual/dmi/id/bios_version")),
            bios_date: read_trimmed_file(Path::new("/sys/devices/virtual/dmi/id/bios_date")),
            root_complex_pci_id: crate::debug::detect_root_complex_pci()
                .map(|p| p.vendor_device_id()),
        }
    }

    /// Trimmed non-empty board vendor and model label with duplicate vendor prefixes removed.
    pub fn board_label(&self) -> Option<String> {
        let vendor = trimmed_non_empty(self.board_vendor.as_deref());
        let name = trimmed_non_empty(self.board_name.as_deref());
        match (vendor, name) {
            (Some(v), Some(n)) => {
                if n.to_ascii_lowercase().starts_with(&v.to_ascii_lowercase()) {
                    Some(n.to_string())
                } else {
                    Some(format!("{v} {n}"))
                }
            }
            (Some(v), None) => Some(v.to_string()),
            (None, Some(n)) => Some(n.to_string()),
            (None, None) => None,
        }
    }

    /// Trimmed non-empty BIOS version string.
    pub fn trimmed_bios_version(&self) -> Option<&str> {
        trimmed_non_empty(self.bios_version.as_deref())
    }

    /// Trimmed non-empty BIOS date string.
    pub fn trimmed_bios_date(&self) -> Option<&str> {
        trimmed_non_empty(self.bios_date.as_deref())
    }

    /// Format a compact board & BIOS summary joined by `sep` (e.g. `" · "`).
    pub fn format_summary(&self, sep: &str) -> Option<String> {
        match (self.board_label(), self.trimmed_bios_version()) {
            (Some(b), Some(v)) => Some(format!("{b}{sep}BIOS {v}")),
            (Some(b), None) => Some(b),
            (None, Some(v)) => Some(format!("BIOS {v}")),
            (None, None) => None,
        }
    }

    /// Format board & BIOS with parenthesized BIOS details (optionally including BIOS date).
    pub fn format_parenthesized_bios(&self, include_date: bool) -> Option<String> {
        let mut bios_parts = Vec::new();
        if let Some(ver) = self.trimmed_bios_version() {
            bios_parts.push(format!("BIOS {ver}"));
        }
        if include_date {
            if let Some(date) = self.trimmed_bios_date() {
                bios_parts.push(date.to_string());
            }
        }
        let bios = (!bios_parts.is_empty()).then(|| bios_parts.join(", "));
        match (self.board_label(), bios) {
            (Some(b), Some(v)) => Some(format!("{b} ({v})")),
            (Some(b), None) => Some(b),
            (None, Some(v)) => Some(v),
            (None, None) => None,
        }
    }
}

fn trimmed_non_empty(val: Option<&str>) -> Option<&str> {
    val.map(str::trim).filter(|s| !s.is_empty())
}

pub(super) fn read_trimmed_file(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub(super) fn parse_os_release_pretty_name(contents: &str) -> Option<String> {
    for line in contents.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("PRETTY_NAME=") {
            let unquoted = rest
                .trim()
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .or_else(|| {
                    rest.trim()
                        .strip_prefix('\'')
                        .and_then(|s| s.strip_suffix('\''))
                })
                .unwrap_or_else(|| rest.trim());
            let clean = unquoted.trim();
            if !clean.is_empty() {
                return Some(clean.to_string());
            }
        }
    }
    None
}
