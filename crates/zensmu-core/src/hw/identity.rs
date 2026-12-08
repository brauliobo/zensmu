use crate::error::{Error, Result};
use crate::hw::profiles::{capabilities_for, CpuCapabilities};
use crate::hw::topology::CpuTopology;
use crate::transport::{DriverSysfsInfo, SmuTransport};
use crate::types::Codename;
use serde::{Deserialize, Serialize};

/// x86 CPUID info cross-checked against `ryzen_smu`'s reported codename.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuidInfo {
    pub vendor: String,
    pub brand: String,
    pub family: u32,
    pub model: u32,
    pub stepping: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pkg_type: Option<u32>,
}

/// Complete verified hardware identity & capabilities for the running system.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareContext {
    pub driver: DriverSysfsInfo,
    pub codename: Codename,
    pub cpuid: Option<CpuidInfo>,
    pub topology: CpuTopology,
    pub capabilities: CpuCapabilities,
}

impl HardwareContext {
    /// Returns `true` when this Raphael (`0x19/0x61`) host is a mobile FL1
    /// Dragon Range chip (`pkg_type == 1` or mobile `0x00540108`/`0x00540208` PM table).
    pub fn is_dragon_range(&self) -> bool {
        self.codename == Codename::Raphael && self.capabilities.supports_apu_dptc()
    }
}

/// Read x86_64 CPUID family/model/stepping and brand string.
#[allow(unused_unsafe)] // `__cpuid` became safe in Rust 1.94; keep `unsafe` for Rust 1.93 (Ubuntu 26.04).
pub fn read_host_cpuid() -> Option<CpuidInfo> {
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::x86_64::__cpuid;
        let leaf0 = unsafe { __cpuid(0) };
        let mut vendor_bytes = [0u8; 12];
        vendor_bytes[0..4].copy_from_slice(&leaf0.ebx.to_le_bytes());
        vendor_bytes[4..8].copy_from_slice(&leaf0.edx.to_le_bytes());
        vendor_bytes[8..12].copy_from_slice(&leaf0.ecx.to_le_bytes());
        let vendor = String::from_utf8_lossy(&vendor_bytes).trim().to_string();

        let leaf1 = unsafe { __cpuid(1) };
        let eax = leaf1.eax;
        let base_family = (eax >> 8) & 0xF;
        let ext_family = (eax >> 20) & 0xFF;
        let family = if base_family == 0xF {
            base_family + ext_family
        } else {
            base_family
        };
        let base_model = (eax >> 4) & 0xF;
        let ext_model = (eax >> 16) & 0xF;
        let model = if base_family == 0x6 || base_family == 0xF {
            (ext_model << 4) | base_model
        } else {
            base_model
        };
        let stepping = eax & 0xF;

        let mut brand_bytes = Vec::with_capacity(48);
        let max_ext = unsafe { __cpuid(0x8000_0000) }.eax;
        if max_ext >= 0x8000_0004 {
            for leaf in 0x8000_0002..=0x8000_0004 {
                let r = unsafe { __cpuid(leaf) };
                brand_bytes.extend_from_slice(&r.eax.to_le_bytes());
                brand_bytes.extend_from_slice(&r.ebx.to_le_bytes());
                brand_bytes.extend_from_slice(&r.ecx.to_le_bytes());
                brand_bytes.extend_from_slice(&r.edx.to_le_bytes());
            }
        }
        let brand = String::from_utf8_lossy(&brand_bytes)
            .trim_matches(char::from(0))
            .trim()
            .to_string();

        let pkg_type = read_host_cpuid_pkg_type();

        Some(CpuidInfo {
            vendor,
            brand,
            family,
            model,
            stepping,
            pkg_type,
        })
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        None
    }
}

/// Read x86_64 CPUID `0x8000_0001` EBX[31:28] `PkgType` (matching `ryzen_smu/smu.c`).
#[allow(unused_unsafe)] // `__cpuid` became safe in Rust 1.94; keep `unsafe` for Rust 1.93.
pub fn read_host_cpuid_pkg_type() -> Option<u32> {
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::x86_64::__cpuid;
        let max_ext = unsafe { __cpuid(0x8000_0000) }.eax;
        if max_ext >= 0x8000_0001 {
            Some(unsafe { __cpuid(0x8000_0001) }.ebx >> 28)
        } else {
            None
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        None
    }
}

/// Verify that `codename` is consistent with CPUID `family` (and verified `model`s
/// for finalized silicon families), guarding against spoofed/mismatched sysfs.
pub fn verify_codename_against_cpuid(codename: Codename, cpuid: &CpuidInfo) -> Result<()> {
    let expected: Option<(u32, &'static [u32])> = match codename {
        // Family 0x17: Zen / Zen+ / Zen 2
        Codename::SummitRidge | Codename::ThreadRipper | Codename::Naples => Some((0x17, &[0x01])),
        Codename::PinnacleRidge | Codename::Colfax => Some((0x17, &[0x08])),
        Codename::RavenRidge => Some((0x17, &[0x11])),
        Codename::Picasso => Some((0x17, &[0x18])),
        // `ryzen_smu` classifies AM4 desktop Picasso (family 0x17 model 0x18, pkg_type == 2,
        // e.g. Ryzen 5 PRO 3400G, GitHub issue #9) as `CODENAME_RAVENRIDGE2`.
        Codename::RavenRidge2 => Some((0x17, &[0x18, 0x20])),
        Codename::Dali => Some((0x17, &[0x20])),
        Codename::CastlePeak => Some((0x17, &[0x31])),
        // Cyan Skillfish / Oberon (AMD BC-250, semi-custom Zen 2 APU, GitHub issue #36)
        Codename::CyanSkillfish => Some((0x17, &[0x47])),
        Codename::Renoir => Some((0x17, &[0x60])),
        Codename::Lucienne => Some((0x17, &[0x68])),
        Codename::Matisse => Some((0x17, &[0x71])),
        Codename::VanGogh => Some((0x17, &[0x90, 0x91])),

        // Family 0x19: Zen 3 / Zen 3+ / Zen 4
        Codename::Milan => Some((0x19, &[0x01])),
        Codename::Chagall => Some((0x19, &[0x08])),
        Codename::StormPeak => Some((0x19, &[0x18])),
        Codename::Vermeer => Some((0x19, &[0x20, 0x21])),
        Codename::Rembrandt => Some((0x19, &[0x40, 0x44])),
        Codename::Cezanne => Some((0x19, &[0x50])),
        Codename::Raphael => Some((0x19, &[0x61])),
        // Phoenix (0x74), Phoenix 2 (0x78), and Hawk Point (0x75/0x7C); allow overlap
        // across older/newer `ryzen_smu` builds that map Hawk Point to Phoenix.
        Codename::Phoenix => Some((0x19, &[0x74, 0x75, 0x78])),
        Codename::HawkPoint => Some((0x19, &[0x74, 0x75, 0x78, 0x7C])),

        // Family 0x1A: Zen 5 Desktop / 9000X3D / Mobile Chiplet / APUs
        // Granite Ridge Desktop & 9000X3D (0x44) + Fire Range Mobile Chiplet (0x44 / 0x47)
        Codename::GraniteRidge => Some((0x1A, &[0x44, 0x47])),
        // Strix Point (0x24) + Krackan Point (0x60, mapped to StrixPoint by ryzen_smu)
        Codename::StrixPoint => Some((0x1A, &[0x24, 0x60])),
        // Strix Halo (0x70)
        Codename::StrixHalo => Some((0x1A, &[0x70])),
        // Shimada Peak (Threadripper 9000 / PRO 9000WX, 0x08)
        Codename::ShimadaPeak => Some((0x1A, &[0x08])),

        Codename::Undefined => None,
    };

    if let Some((fam, models)) = expected {
        let model_ok = models.is_empty() || models.contains(&cpuid.model);
        if cpuid.family != fam || !model_ok {
            return Err(Error::IdentityMismatch {
                driver_codename: codename.display_name().to_string(),
                family: cpuid.family,
                model: cpuid.model,
            });
        }
    }
    Ok(())
}

/// Probe hardware context from a transport, optionally cross-checking host CPUID
/// (set `verify_host_cpuid = false` when testing against a mock sysfs on a different host).
pub fn detect_hardware(
    transport: &dyn SmuTransport,
    verify_host_cpuid: bool,
) -> Result<HardwareContext> {
    let driver = transport.read_info()?;
    let codename =
        Codename::from_driver_id(driver.codename_id).ok_or_else(|| Error::UnsupportedCpu {
            codename: format!("id={}", driver.codename_id),
            detail: "codename ID not recognized by zensmu".into(),
        })?;

    let cpuid = if verify_host_cpuid {
        let info = read_host_cpuid();
        if let Some(ref c) = info {
            verify_codename_against_cpuid(codename, c)?;
        }
        info
    } else {
        None
    };

    let is_dragon_range = codename == Codename::Raphael
        && match cpuid.as_ref().and_then(|c| c.pkg_type) {
            // AMD FL1 mobile chiplet package (`pkg_type == 1`, ZenStates-Core Cpu.cs).
            Some(pkg) => pkg == 1,
            // When host CPUID is unavailable (e.g. mock / `--no-cpuid-check`), infer mobile
            // Dragon Range from its FL1 PM table versions (`0x0054_0108` / `0x0054_0208`).
            None => matches!(
                driver.pm_table_version,
                Some(0x0054_0108 | 0x0054_0208)
            ),
        };

    let capabilities = if is_dragon_range {
        crate::hw::profiles::dragon_range_capabilities()
    } else {
        capabilities_for(codename).ok_or_else(|| Error::UnsupportedCpu {
            codename: codename.display_name().to_string(),
            detail: "no verified safe SMU capability table for this CPU generation".into(),
        })?
    };

    let topology = CpuTopology::detect_linux().unwrap_or_else(|_| CpuTopology::fallback(1));

    Ok(HardwareContext {
        driver,
        codename,
        cpuid,
        topology,
        capabilities,
    })
}

/// Detect whether the installed `ryzen_smu` version is known to suffer from `smu.c:213` false-OK bug.
pub fn driver_has_false_ok_bug(drv_version: &str) -> bool {
    let trimmed = drv_version.trim();
    matches!(trimmed, "0.1.5" | "0.1.6" | "0.1.7")
}

/// Detect whether the installed `ryzen_smu` exposes `pm_table` as a multi-page
/// `bin_attribute` (`>= 0.2.0`, e.g. `brauliobo/ryzen_smu`), avoiding the legacy
/// 4096-byte sysfs text-attribute `PAGE_SIZE` overflow.
pub fn driver_supports_large_pm_table(drv_version: &str) -> bool {
    let mut parts = drv_version
        .trim()
        .split(['.', '-', '+'])
        .filter_map(|s| s.parse::<u32>().ok());
    let Some(major) = parts.next() else {
        return false;
    };
    let minor = parts.next().unwrap_or(0);
    major > 0 || minor >= 2
}

/// Safe upper bound on PM table sysfs reads for the running `ryzen_smu` version.
///
/// Legacy `0.1.x` drivers use a single-page sysfs text attribute (`4096` bytes max);
/// `0.2.0+` (`brauliobo/ryzen_smu`) serves `pm_table` via a chunked `bin_attribute`
/// supporting tables up to `0x2D74` bytes (capped at `16384` bytes here).
pub fn max_safe_pm_table_size_for(drv_version: &str) -> usize {
    if driver_supports_large_pm_table(drv_version) {
        crate::ops::pm_table::MAX_SAFE_PM_TABLE_SIZE_BIN
    } else {
        crate::ops::pm_table::MAX_SAFE_PM_TABLE_SIZE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpuid_verification_accepts_granite_ridge() {
        let cpuid = CpuidInfo {
            vendor: "AuthenticAMD".into(),
            brand: "AMD Ryzen 7 9700X 8-Core Processor".into(),
            family: 0x1A,
            model: 0x44,
            stepping: 0,
            pkg_type: None,
        };
        assert!(verify_codename_against_cpuid(Codename::GraniteRidge, &cpuid).is_ok());
        assert!(verify_codename_against_cpuid(Codename::Vermeer, &cpuid).is_err());
    }

    #[test]
    fn cpuid_verification_checks_zen1_zenplus_and_apu0_models() {
        let mk = |family, model| CpuidInfo {
            vendor: "AuthenticAMD".into(),
            brand: "AMD Test".into(),
            family,
            model,
            stepping: 0,
            pkg_type: None,
        };
        assert!(verify_codename_against_cpuid(Codename::SummitRidge, &mk(0x17, 0x01)).is_ok());
        assert!(verify_codename_against_cpuid(Codename::ThreadRipper, &mk(0x17, 0x01)).is_ok());
        assert!(verify_codename_against_cpuid(Codename::PinnacleRidge, &mk(0x17, 0x08)).is_ok());
        assert!(verify_codename_against_cpuid(Codename::Colfax, &mk(0x17, 0x08)).is_ok());
        assert!(verify_codename_against_cpuid(Codename::RavenRidge, &mk(0x17, 0x11)).is_ok());
        assert!(verify_codename_against_cpuid(Codename::Picasso, &mk(0x17, 0x18)).is_ok());
        // Verified live on AMD Ryzen 5 PRO 3400G (GitHub issue #9: AM4 pkg_type=2 mapped to RavenRidge2)
        assert!(verify_codename_against_cpuid(Codename::RavenRidge2, &mk(0x17, 0x18)).is_ok());
        assert!(verify_codename_against_cpuid(Codename::RavenRidge2, &mk(0x17, 0x20)).is_ok());
        assert!(verify_codename_against_cpuid(Codename::Dali, &mk(0x17, 0x20)).is_ok());
        assert!(verify_codename_against_cpuid(Codename::Dali, &mk(0x17, 0x18)).is_err());
        assert!(verify_codename_against_cpuid(Codename::VanGogh, &mk(0x17, 0x90)).is_ok());
        assert!(verify_codename_against_cpuid(Codename::VanGogh, &mk(0x17, 0x91)).is_ok());

        // Cross-model mismatch within family 0x17 is rejected
        assert!(verify_codename_against_cpuid(Codename::Picasso, &mk(0x17, 0x08)).is_err());
        assert!(verify_codename_against_cpuid(Codename::VanGogh, &mk(0x17, 0x11)).is_err());
    }

    #[test]
    fn cpuid_verification_checks_zen5_and_zen2_to_zen4_models() {
        let mk = |family, model| CpuidInfo {
            vendor: "AuthenticAMD".into(),
            brand: "AMD Test".into(),
            family,
            model,
            stepping: 0,
            pkg_type: None,
        };

        // Zen 5 Desktop / 9000X3D (Granite Ridge 0x44) & Fire Range (0x44 / 0x47)
        assert!(verify_codename_against_cpuid(Codename::GraniteRidge, &mk(0x1A, 0x44)).is_ok());
        assert!(verify_codename_against_cpuid(Codename::GraniteRidge, &mk(0x1A, 0x47)).is_ok());
        // Zen 5 Strix Point (0x24) & Krackan Point (0x60)
        assert!(verify_codename_against_cpuid(Codename::StrixPoint, &mk(0x1A, 0x24)).is_ok());
        assert!(verify_codename_against_cpuid(Codename::StrixPoint, &mk(0x1A, 0x60)).is_ok());
        // Zen 5 Strix Halo (0x70, e.g. AMD RYZEN AI MAX+ 395 w/ Radeon 8060S)
        let strix_halo_395 = CpuidInfo {
            vendor: "AuthenticAMD".into(),
            brand: "AMD RYZEN AI MAX+ 395 w/ Radeon 8060S".into(),
            family: 0x1A,
            model: 0x70,
            stepping: 0,
            pkg_type: None,
        };
        assert!(verify_codename_against_cpuid(Codename::StrixHalo, &strix_halo_395).is_ok());
        // Zen 5 Shimada Peak (Threadripper 9000 / PRO 9000WX, 0x08)
        assert!(verify_codename_against_cpuid(Codename::ShimadaPeak, &mk(0x1A, 0x08)).is_ok());
        assert!(verify_codename_against_cpuid(Codename::ShimadaPeak, &mk(0x1A, 0x44)).is_err());

        // Driver version feature checks
        assert!(driver_has_false_ok_bug("0.1.7"));
        assert!(!driver_has_false_ok_bug("0.2.0"));
        assert!(!driver_has_false_ok_bug("0.3.0"));
        assert!(!driver_has_false_ok_bug("0.4.0"));
        assert!(!driver_supports_large_pm_table("0.1.7"));
        assert!(driver_supports_large_pm_table("0.2.0"));
        assert!(driver_supports_large_pm_table("0.2.0.r204.g3cf6597"));
        assert!(driver_supports_large_pm_table("0.3.0"));
        assert!(driver_supports_large_pm_table("0.4.0"));
        assert_eq!(max_safe_pm_table_size_for("0.1.7"), 4096);
        assert_eq!(max_safe_pm_table_size_for("0.2.0"), 16384);
        assert_eq!(max_safe_pm_table_size_for("0.3.0"), 16384);
        assert_eq!(max_safe_pm_table_size_for("0.4.0"), 16384);

        // Cross-model mismatch within family 0x1A is rejected
        assert!(verify_codename_against_cpuid(Codename::GraniteRidge, &mk(0x1A, 0x24)).is_err());
        assert!(verify_codename_against_cpuid(Codename::StrixPoint, &mk(0x1A, 0x70)).is_err());
        assert!(verify_codename_against_cpuid(Codename::StrixHalo, &mk(0x1A, 0x44)).is_err());

        // Zen 2 / Zen 3 / Zen 4 model spot checks
        assert!(verify_codename_against_cpuid(Codename::Matisse, &mk(0x17, 0x71)).is_ok());
        assert!(verify_codename_against_cpuid(Codename::CastlePeak, &mk(0x17, 0x31)).is_ok());
        assert!(verify_codename_against_cpuid(Codename::Renoir, &mk(0x17, 0x60)).is_ok());
        assert!(verify_codename_against_cpuid(Codename::Lucienne, &mk(0x17, 0x68)).is_ok());
        assert!(verify_codename_against_cpuid(Codename::Vermeer, &mk(0x19, 0x20)).is_ok());
        assert!(verify_codename_against_cpuid(Codename::Vermeer, &mk(0x19, 0x21)).is_ok());
        assert!(verify_codename_against_cpuid(Codename::Chagall, &mk(0x19, 0x08)).is_ok());
        assert!(verify_codename_against_cpuid(Codename::Cezanne, &mk(0x19, 0x50)).is_ok());
        assert!(verify_codename_against_cpuid(Codename::Rembrandt, &mk(0x19, 0x44)).is_ok());
        assert!(verify_codename_against_cpuid(Codename::Raphael, &mk(0x19, 0x61)).is_ok());
        // Verified live on AMD Ryzen 9 7950X3D (GitHub issue #3: family 0x19, model 0x61, stepping 0x2)
        let raphael_7950x3d = CpuidInfo {
            vendor: "AuthenticAMD".into(),
            brand: "AMD Ryzen 9 7950X3D 16-Core Processor".into(),
            family: 0x19,
            model: 0x61,
            stepping: 0x2,
            pkg_type: None,
        };
        assert!(verify_codename_against_cpuid(Codename::Raphael, &raphael_7950x3d).is_ok());
        assert!(verify_codename_against_cpuid(Codename::Phoenix, &mk(0x19, 0x74)).is_ok());
        assert!(verify_codename_against_cpuid(Codename::HawkPoint, &mk(0x19, 0x75)).is_ok());
        assert!(verify_codename_against_cpuid(Codename::StormPeak, &mk(0x19, 0x18)).is_ok());
        assert!(verify_codename_against_cpuid(Codename::Raphael, &mk(0x19, 0x21)).is_err());
    }

    #[test]
    fn detect_hardware_selects_dragon_range_mp1_dptc_profile_without_cpuid_or_from_pkg1() {
        use crate::transport::{DriverSysfsInfo, MailboxResponse, SmuTransport};
        use crate::types::{Mailbox, SmuArgs};

        struct DummyTransport(Option<u32>);
        impl SmuTransport for DummyTransport {
            fn read_info(&self) -> Result<DriverSysfsInfo> {
                Ok(DriverSysfsInfo {
                    drv_version: "0.4.1".into(),
                    smu_version: "84.110.0".into(),
                    codename_id: 20, // Raphael
                    mp1_if_version: 2,
                    has_rsmu: true,
                    has_pm_table: true,
                    pm_table_version: self.0,
                    pm_table_size: Some(0x8D0),
                })
            }
            fn read_pm_table(&self) -> Result<Vec<u8>> {
                unreachable!()
            }
            fn send_command(
                &self,
                _: Mailbox,
                _: u32,
                _: SmuArgs,
                _: Option<u32>,
            ) -> Result<MailboxResponse> {
                unreachable!()
            }
            fn read_smn(&self, _: u32) -> Result<u32> {
                unreachable!()
            }
        }

        let dr = detect_hardware(&DummyTransport(Some(0x0054_0208)), false).unwrap();
        assert!(dr.is_dragon_range());
        assert_eq!(
            dr.capabilities.set_ppt,
            Some(crate::hw::profiles::DualOpcode::mp1_only(0x3E))
        );
        assert_eq!(
            dr.capabilities.set_stapm_limit,
            Some(crate::hw::profiles::DualOpcode::mp1_only(0x4F))
        );
        assert_eq!(
            dr.capabilities.set_slow_limit,
            Some(crate::hw::profiles::DualOpcode::mp1_only(0x5F))
        );

        let desktop = detect_hardware(&DummyTransport(Some(0x0054_0004)), false).unwrap();
        assert!(!desktop.is_dragon_range());
        assert_eq!(
            desktop.capabilities.set_ppt,
            Some(crate::hw::profiles::DualOpcode::rsmu_then_mp1(0x56, 0x3E))
        );
        assert!(desktop.capabilities.set_stapm_limit.is_none());
    }
}
