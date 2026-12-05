//! Distro-aware `ryzen_smu` kernel driver inspection, loading, and first-class DKMS lifecycle.
//!
//! `zensmu` ships bundled `ryzen_smu` DKMS sources in `/usr/share/zensmu/ryzen_smu-dkms`
//! (automatically built/installed on package install and cleanly removed on package
//! uninstall unless another `ryzen_smu` provider is already present). This module powers:
//! - Unprivileged `zensmu driver status`, `zensmu doctor` diagnostics, and GUI banners.
//! - Privileged `sudo zensmu driver load` (`modprobe ryzen_smu` + autoload config).
//! - Privileged `sudo zensmu driver install` (first-class DKMS build from bundled sources
//!   or `brauliobo/ryzen_smu`, auto-installing missing DKMS/header prerequisites,
//!   or optional standalone `.deb`/`.rpm` package download — all with `--dry-run`).
//! - Privileged `sudo zensmu driver uninstall` (clean unload + DKMS removal).

mod cmd;
mod distro;
mod dkms;
mod lifecycle;
mod lockdown;
mod package;
mod status;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use std::fmt;

pub use distro::{
    detect_distro, manual_install_commands, parse_os_release, read_kernel_release,
    recommended_driver_command,
};
pub use dkms::{
    dkms_prereq_command, find_all_ryzen_smu_dkms_versions, find_managed_dkms_versions,
    has_external_dkms_tree, is_native_kernel_module, kernel_headers_exist,
    read_arch_kernel_pkgbase, render_dkms_conf,
};
pub use lifecycle::{install_driver, load_driver, sync_driver, uninstall_driver};
pub use lockdown::{
    detect_secure_boot, parse_lockdown_mode, parse_mokutil_sb_state, parse_secure_boot_efivar,
    secure_boot_status_from, SecureBootStatus, BLOCKS_UNSIGNED_MODULES_SUFFIX,
    KERNEL_LOCKDOWN_PATH, SECURE_BOOT_EFIVAR_PATH,
};
pub use package::{parse_sha256_for_filename, select_release_assets};
pub use status::{driver_remediation_hint, format_driver_remediation_hint, inspect_driver_status};

/// Maintained `ryzen_smu` DKMS fork (`brauliobo/ryzen_smu`, v0.2.0+: Zen 5 / Krackan / Gorgon /
/// Fire Range / Shimada Peak, mailbox safety & `bin_attribute` PM table, clang kernel support).
pub const RYZEN_SMU_GITHUB_REPO: &str = "brauliobo/ryzen_smu";
pub const RYZEN_SMU_UPSTREAM_REPO: &str = "https://github.com/brauliobo/ryzen_smu";
pub const RYZEN_SMU_UPSTREAM_GIT: &str = "https://github.com/brauliobo/ryzen_smu.git";
pub const RYZEN_SMU_CHECKSUMS_ASSET: &str = "ryzen-smu-dkms.SHA256SUMS.txt";

const RYZEN_SMU_LOCKFILE: &str = include_str!("../../../../packaging/ryzen_smu.lock");

/// Pinned `brauliobo/ryzen_smu` release metadata parsed from `packaging/ryzen_smu.lock`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedDriverRelease {
    pub repo: &'static str,
    pub version: &'static str,
    pub tag: &'static str,
    pub commit: &'static str,
    pub src_sha256: &'static str,
}

fn lockfile_field(key: &str) -> Option<&'static str> {
    RYZEN_SMU_LOCKFILE.lines().find_map(|line| {
        let trimmed = line.trim();
        let rest = trimmed.strip_prefix(key)?.strip_prefix('=')?;
        Some(rest.trim().trim_matches('"'))
    })
}

/// Return the pinned `ryzen_smu` release coordinates from `packaging/ryzen_smu.lock`.
pub fn pinned_driver_release() -> PinnedDriverRelease {
    PinnedDriverRelease {
        repo: lockfile_field("RYZEN_SMU_REPO").unwrap_or(RYZEN_SMU_GITHUB_REPO),
        version: lockfile_field("RYZEN_SMU_VERSION").unwrap_or("0.3.2"),
        tag: lockfile_field("RYZEN_SMU_TAG").unwrap_or("v0.3.2"),
        commit: lockfile_field("RYZEN_SMU_COMMIT").unwrap_or(""),
        src_sha256: lockfile_field("RYZEN_SMU_SRC_SHA256").unwrap_or(""),
    }
}

/// Bundled `ryzen_smu` DKMS source directory shipped by `zensmu` packages.
pub const BUNDLED_DKMS_SRC_DIR: &str = "/usr/share/zensmu/ryzen_smu-dkms";

/// Marker file placed inside `/usr/src/ryzen_smu-<ver>/` for DKMS trees managed by `zensmu`.
pub const ZENSMU_MANAGED_MARKER: &str = ".zensmu-managed";

/// Header comment written to `/etc/modules-load.d/ryzen_smu.conf` when created by `zensmu`.
pub const ZENSMU_MODULES_LOAD_MARKER: &str = "# Managed by zensmu";

pub(super) const MODPROBE_RYZEN_SMU_CMD: &str = "modprobe ryzen_smu";
pub(super) const SECURE_BOOT_MOK_FALLBACK_HINT: &str =
    "Secure Boot / kernel lockdown blocks unsigned modules; sign with MOK";

pub(super) fn ensure_modules_load_step() -> String {
    format!(
        "Ensure 'ryzen_smu' in {}",
        crate::safety::persist::DEFAULT_MODULES_LOAD_PATH
    )
}

pub(super) fn append_secure_boot_hint_if_blocked(status: &DriverStatus, notes: &mut Vec<String>) {
    if !status.loaded && status.secure_boot.blocks_unsigned_modules {
        if let Some(ref hint) = status.secure_boot.hint {
            notes.push(hint.clone());
        }
    }
}

/// Configure `/etc/modules-load.d/ryzen_smu.conf` (if requested) and load `ryzen_smu`
/// via `modprobe`, returning a contextual `DriverNotLoaded` error on failure.
pub(super) fn configure_autoload_and_modprobe(
    sysfs_path: &std::path::Path,
    opts: &DriverInstallOptions,
    before: &DriverStatus,
    installed_desc: &str,
    fallback_hint: &str,
) -> crate::error::Result<()> {
    if opts.configure_autoload {
        crate::safety::persist::ensure_modules_load_conf(std::path::Path::new(
            crate::safety::persist::DEFAULT_MODULES_LOAD_PATH,
        ))?;
    }
    let mod_out = cmd::run_cmd("modprobe", &["ryzen_smu"], &[])?;
    if !mod_out.status.success() {
        let extra = if before.secure_boot.blocks_unsigned_modules {
            before
                .secure_boot
                .hint
                .as_deref()
                .unwrap_or(SECURE_BOOT_MOK_FALLBACK_HINT)
        } else {
            fallback_hint
        };
        return Err(crate::error::Error::DriverNotLoaded {
            path: format!(
                "{} ({installed_desc}, but `modprobe ryzen_smu` failed: {}; {extra})",
                sysfs_path.display(),
                String::from_utf8_lossy(&mod_out.stderr).trim()
            ),
        });
    }
    Ok(())
}

/// Detected Linux distribution family for `ryzen_smu` installation guidance and packaging.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DistroFamily {
    Arch,
    Debian,
    Fedora,
    OpenSuse,
    Other,
}

impl DistroFamily {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Arch => "arch",
            Self::Debian => "debian",
            Self::Fedora => "fedora",
            Self::OpenSuse => "opensuse",
            Self::Other => "other",
        }
    }

    pub fn package_extension(self) -> Option<&'static str> {
        match self {
            Self::Debian => Some(".deb"),
            Self::Fedora | Self::OpenSuse => Some(".rpm"),
            Self::Arch | Self::Other => None,
        }
    }
}

impl fmt::Display for DistroFamily {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Strategy for `zensmu driver install`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DriverInstallMethod {
    /// Standard recommendation: build and register `ryzen_smu` via DKMS (prefers bundled
    /// `/usr/share/zensmu/ryzen_smu-dkms` sources, falls back to `brauliobo/ryzen_smu`,
    /// and auto-installs missing DKMS / kernel-header prerequisites).
    #[default]
    Auto,
    /// First-class DKMS build from bundled `/usr/share/zensmu/ryzen_smu-dkms` sources
    /// (falling back to `brauliobo/ryzen_smu` when bundled sources are absent).
    Dkms,
    /// Clone fresh `brauliobo/ryzen_smu` HEAD and build/register via DKMS.
    Source,
    /// Download and install the standalone `ryzen-smu-dkms` `.deb` or `.rpm` from GitHub Releases.
    Package,
}

impl DriverInstallMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Dkms => "dkms",
            Self::Source => "source",
            Self::Package => "package",
        }
    }
}

impl fmt::Display for DriverInstallMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Unprivileged snapshot of `ryzen_smu` driver, DKMS, autoload, and distro state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriverStatus {
    pub sysfs_path: String,
    pub loaded: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drv_version: Option<String>,
    pub module_installed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub module_path: Option<String>,
    pub dkms_installed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dkms_status: Option<String>,
    #[serde(default)]
    pub bundled_dkms_available: bool,
    #[serde(default)]
    pub zensmu_managed_dkms: bool,
    #[serde(default)]
    pub kernel_headers_installed: bool,
    pub autoload_configured: bool,
    pub kernel_release: String,
    pub distro_family: DistroFamily,
    pub distro_name: String,
    pub summary: String,
    pub recommended_command: String,
    pub manual_commands: Vec<String>,
    #[serde(default)]
    pub secure_boot: SecureBootStatus,
}

/// Options controlling `zensmu driver install`.
#[derive(Debug, Clone)]
pub struct DriverInstallOptions {
    pub method: DriverInstallMethod,
    pub release_tag: Option<String>,
    pub configure_autoload: bool,
    pub force: bool,
    pub dry_run: bool,
}

impl Default for DriverInstallOptions {
    fn default() -> Self {
        Self {
            method: DriverInstallMethod::Auto,
            release_tag: None,
            configure_autoload: true,
            force: false,
            dry_run: false,
        }
    }
}

/// Structured output returned by `load_driver` and `install_driver`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriverActionOutput {
    pub action: String,
    pub dry_run: bool,
    pub method: String,
    pub changed: bool,
    pub loaded: bool,
    pub autoload_configured: bool,
    pub steps: Vec<String>,
    pub notes: Vec<String>,
    pub status: DriverStatus,
}
