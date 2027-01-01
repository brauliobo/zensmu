pub mod mock;
pub mod sysfs;

use crate::error::{Error, Result, SmuStatus};
use crate::types::{Mailbox, SmuArgs};
use std::path::PathBuf;

/// Metadata read from read-only sysfs attributes (unprivileged, `0444`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DriverSysfsInfo {
    pub drv_version: String,
    pub smu_version: String,
    pub codename_id: u32,
    pub mp1_if_version: u32,
    pub has_rsmu: bool,
    pub has_pm_table: bool,
    pub pm_table_version: Option<u32>,
    pub pm_table_size: Option<usize>,
}

/// Raw result of a single SMU mailbox command execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailboxResponse {
    /// Status returned by `ryzen_smu`'s `*_cmd` file.
    pub driver_status: SmuStatus,
    /// Optional true hardware RSP status read via read-only SMN register check
    /// (defeats the `smu.c:213` false-OK bug in `ryzen_smu 0.1.7`).
    pub hw_status: Option<SmuStatus>,
    /// Output arguments read back from `smu_args`.
    pub args: SmuArgs,
}

impl MailboxResponse {
    /// Firmware may reject an apparently successful legacy driver transaction.
    pub fn effective_status(&self) -> SmuStatus {
        if self.driver_status.is_ok() {
            self.hw_status.unwrap_or(self.driver_status)
        } else {
            self.driver_status
        }
    }
}

/// Decoded output payload from an ACPI AOD WMI evaluation (`RYZEN_SMU_AOD_EVAL`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AodPackageItem {
    Int(u64),
    String(String),
    Buffer(Vec<u8>),
    Unknown,
}

/// Output value returned by `SmuTransport::aod_eval`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AodEvalOutput {
    None,
    Int(u64),
    Buffer(Vec<u8>),
    Package(Vec<AodPackageItem>),
}

/// Response from evaluating a method on AMD's ACPI AOD WMI interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AodEvalResult {
    pub status: u32,
    pub output: AodEvalOutput,
}

/// Raw DIMM SPD EEPROM discovered via Linux `ee1004` / `spd5118` sysfs.
#[derive(Debug, Clone, PartialEq)]
pub struct SpdEepromBlob {
    pub device_name: String,
    pub driver: String,
    pub bytes: Vec<u8>,
    pub temp_c: Option<f32>,
}

/// Hardware transport abstraction for `ryzen_smu` sysfs access.
///
/// Implementations MUST ensure:
/// - Exclusive transaction locking across `write(smu_args) -> write(cmd) -> read(rsp) -> read(smu_args)`.
/// - All 6 `u32` arguments (24 bytes) are written before every command.
/// - Read-only SMN reads only (4-byte writes to `smn`); NEVER arbitrary SMN writes.
pub trait SmuTransport: Send + Sync {
    /// Read unprivileged (`0444`) driver metadata files.
    fn read_info(&self) -> Result<DriverSysfsInfo>;

    /// Read raw PM table bytes (`0444`, unprivileged).
    fn read_pm_table(&self) -> Result<Vec<u8>>;

    /// Execute an SMU mailbox command under an exclusive transaction lock.
    /// If `verify_rsp_smn_addr` is `Some(addr)`, also reads that SMN register
    /// (read-only 4-byte SMN read) inside the same lock to get the true hardware RSP.
    fn send_command(
        &self,
        mailbox: Mailbox,
        opcode: u32,
        args: SmuArgs,
        verify_rsp_smn_addr: Option<u32>,
    ) -> Result<MailboxResponse>;

    /// Perform a read-only 32-bit SMN register read (4-byte write to `smn` + 4-byte read).
    fn read_smn(&self, addr: u32) -> Result<u32>;

    /// Perform a privileged 32-bit SMN register write (`RYZEN_SMU_SMN_WRITE`).
    fn write_smn(&self, _addr: u32, _value: u32) -> Result<()> {
        Err(Error::UnsupportedCapability {
            capability: "smn_write",
            codename: "transport".into(),
        })
    }

    /// Evaluate an AMD AOD ACPI WMI method (`AM01`..`AM09`), returning `Ok(None)`
    /// when AOD WMI is not exposed by the driver/BIOS.
    fn aod_eval(&self, _method_id: u32, _arg0: u32, _arg1: u32) -> Result<Option<AodEvalResult>> {
        Ok(None)
    }

    /// Read raw SMBIOS DMI table bytes when readable (`/sys/firmware/dmi/tables/DMI`).
    fn read_dmi_table(&self) -> Option<Vec<u8>> {
        let _ = PathBuf::new();
        None
    }

    /// Read Linux `ee1004` / `spd5118` DIMM SPD EEPROMs when exposed by the kernel.
    fn read_spd_eeproms(&self) -> Vec<SpdEepromBlob> {
        Vec::new()
    }

    /// Read optional per-CCD temperatures in °C keyed by 1-based CCD index
    /// (matching Linux `k10temp` `Tccd1`, `Tccd2`, ...).
    fn read_ccd_temps_c(&self) -> std::collections::BTreeMap<u32, f32> {
        std::collections::BTreeMap::new()
    }

    /// Read optional CPU `Tctl` temperature in °C from Linux `hwmon`
    /// (`k10temp`/`zenpower*`) as a fallback when a PM table leaves `THM_VALUE` at `0.0`.
    fn read_tctl_temp_c(&self) -> Option<f32> {
        None
    }

    /// Read optional unprivileged `amdgpu` `gpu_metrics` + `hwmon` telemetry
    /// (used for semi-custom APUs such as Cyan Skillfish / AMD BC-250 where SMU
    /// telemetry is served by `amdgpu` rather than a `ryzen_smu` PM table).
    fn read_amdgpu_apu_telemetry(&self) -> Option<crate::hw::hwmon::AmdgpuApuTelemetry> {
        None
    }

    /// Read optional unprivileged motherboard / VRM / rail / fan sensors from Linux `hwmon`.
    fn read_board_sensors(&self) -> Option<crate::hw::hwmon::BoardSensors> {
        None
    }

    /// Read optional unprivileged Linux `cpufreq` core clock aggregate.
    fn read_cpufreq_clocks(&self) -> Option<crate::hw::throttle::CpufreqClocks> {
        None
    }

    /// Read optional privileged AMD P-state limit/status MSRs (`0xC0010061` / `0xC0010063`).
    fn read_pstate_msr(&self) -> Option<crate::hw::throttle::PstateMsrState> {
        None
    }

    /// Read optional privileged AMD SMN thermal/PROCHOT status registers
    /// (`0x00059810` `PROCHOT_L`, `0x00059804` `HTC`).
    fn read_throttle_smn(&self) -> (Option<u32>, Option<u32>) {
        (None, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_hardware_success_cannot_clear_a_driver_error() {
        let response = MailboxResponse {
            driver_status: SmuStatus::PciFailed,
            hw_status: Some(SmuStatus::Ok),
            args: [0; 6],
        };
        assert_eq!(response.effective_status(), SmuStatus::PciFailed);
    }

    #[test]
    fn a_firmware_rejection_overrides_legacy_false_ok() {
        let response = MailboxResponse {
            driver_status: SmuStatus::Ok,
            hw_status: Some(SmuStatus::UnknownCmd),
            args: [0; 6],
        };
        assert_eq!(response.effective_status(), SmuStatus::UnknownCmd);
    }
}
