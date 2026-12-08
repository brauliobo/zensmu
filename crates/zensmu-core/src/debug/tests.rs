use super::gpu_metrics::{parse_gpu_metrics_bytes, scan_drm_gpu_metrics};
use super::probe::{
    collect_system_debug_probe_inner, execute_debug_smn_dump, execute_debug_smn_read,
    execute_debug_smu, is_readonly_debug_opcode, parse_relevant_modules, parse_u32_auto,
    read_cpufreq_summary_from_dirs, read_pci_device_dir, scan_drm_power_controls,
    LoadedModuleSummary, PciDeviceSummary,
};
use crate::error::{Error, Result, SmuStatus};
use crate::hw::identity::CpuidInfo;
use crate::transport::{DriverSysfsInfo, MailboxResponse, SmuTransport};
use crate::types::{Codename, Mailbox, SmuArgs};
use std::fs;

struct CyanSkillfishStubTransport;

impl SmuTransport for CyanSkillfishStubTransport {
    fn read_info(&self) -> Result<DriverSysfsInfo> {
        Ok(DriverSysfsInfo {
            drv_version: "0.3.4".into(),
            smu_version: "88.6.0".into(),
            codename_id: Codename::CyanSkillfish as u32,
            mp1_if_version: 5, // IF_VERSION_COUNT (MP1 disabled)
            has_rsmu: true,
            has_pm_table: false,
            pm_table_version: None,
            pm_table_size: None,
        })
    }

    fn read_pm_table(&self) -> Result<Vec<u8>> {
        Err(Error::UnsupportedCapability {
            capability: "pm_table",
            codename: "Cyan Skillfish".into(),
        })
    }

    fn send_command(
        &self,
        mailbox: Mailbox,
        opcode: u32,
        args: SmuArgs,
        _verify_rsp_smn_addr: Option<u32>,
    ) -> Result<MailboxResponse> {
        match (mailbox, opcode) {
            (Mailbox::Rsmu, 0x01) => Ok(MailboxResponse {
                driver_status: SmuStatus::Ok,
                hw_status: None,
                args: [args[0].wrapping_add(1), 0, 0, 0, 0, 0],
            }),
            (Mailbox::Rsmu, 0x02) => Ok(MailboxResponse {
                driver_status: SmuStatus::Ok,
                hw_status: None,
                args: [0x0058_0600, 0, 0, 0, 0, 0],
            }),
            (Mailbox::Rsmu, 0x36) => Ok(MailboxResponse {
                driver_status: SmuStatus::Ok,
                hw_status: None,
                args: [1050, 0, 0, 0, 0, 0],
            }),
            (Mailbox::Rsmu, 0x37) => Ok(MailboxResponse {
                driver_status: SmuStatus::Ok,
                hw_status: None,
                args: [925, 0, 0, 0, 0, 0],
            }),
            (Mailbox::Rsmu, 0x40) => Ok(MailboxResponse {
                driver_status: SmuStatus::Ok,
                hw_status: None,
                args: [100, 0, 0, 0, 0, 0],
            }),
            _ => Ok(MailboxResponse {
                driver_status: SmuStatus::UnknownCmd,
                hw_status: None,
                args: [0; 6],
            }),
        }
    }

    fn read_smn(&self, addr: u32) -> Result<u32> {
        Ok(if addr == 0x03B1_0A80 { 1 } else { 0 })
    }
}

fn synthetic_gpu_metrics_v2_2() -> Vec<u8> {
    let mut buf = vec![0xFFu8; 128];
    // common_header: size=128, format=2, content=2
    buf[0..2].copy_from_slice(&128u16.to_le_bytes());
    buf[2] = 2;
    buf[3] = 2;
    // temperature_gfx = 67.50 C, temperature_soc = 52.25 C
    buf[4..6].copy_from_slice(&6750u16.to_le_bytes());
    buf[6..8].copy_from_slice(&5225u16.to_le_bytes());
    // 6 populated cores (BC-250 stock) + 2 unpopulated (0xFFFF)
    for i in 0..6 {
        buf[8 + i * 2..10 + i * 2].copy_from_slice(&((6000 + i * 100) as u16).to_le_bytes());
    }
    // L3 temps
    buf[24..26].copy_from_slice(&5800u16.to_le_bytes());
    buf[26..28].copy_from_slice(&5900u16.to_le_bytes());
    // system_clock_counter
    buf[32..40].copy_from_slice(&123_456_789u64.to_le_bytes());
    // socket power = 45100 mW, soc power = 12000 mW, gfx power = 21000 mW
    buf[40..42].copy_from_slice(&45100u16.to_le_bytes());
    buf[44..46].copy_from_slice(&12000u16.to_le_bytes());
    buf[46..48].copy_from_slice(&21000u16.to_le_bytes());
    // current clocks: gfx=1500, soc=800, uclk=1600, fclk=1600
    buf[76..78].copy_from_slice(&1500u16.to_le_bytes());
    buf[78..80].copy_from_slice(&800u16.to_le_bytes());
    buf[80..82].copy_from_slice(&1600u16.to_le_bytes());
    buf[82..84].copy_from_slice(&1600u16.to_le_bytes());
    // current_coreclk[0..6]
    for i in 0..6 {
        buf[88 + i * 2..90 + i * 2].copy_from_slice(&((3200 + i * 50) as u16).to_le_bytes());
    }
    // current_l3clk[0..2]
    buf[104..106].copy_from_slice(&3200u16.to_le_bytes());
    buf[106..108].copy_from_slice(&3200u16.to_le_bytes());
    // throttle_status = 0
    buf[108..112].copy_from_slice(&0u32.to_le_bytes());
    buf
}

#[test]
fn parses_gpu_metrics_v2_2_and_filters_sentinels() {
    let raw = synthetic_gpu_metrics_v2_2();
    let snap = parse_gpu_metrics_bytes(
        "card0",
        "/sys/class/drm/card0/device/gpu_metrics",
        &raw,
        true,
    )
    .expect("v2.2 should parse");

    assert_eq!(snap.header.structure_size, 128);
    assert_eq!(snap.header.format_revision, 2);
    assert_eq!(snap.header.content_revision, 2);
    assert!(snap
        .raw_hex
        .as_deref()
        .unwrap()
        .contains("0000: 80 00 02 02"));

    let v2 = snap.v2.expect("v2 decoded");
    assert_eq!(v2.temperature_gfx_c, Some(67.5));
    assert_eq!(v2.temperature_soc_c, Some(52.25));
    assert_eq!(v2.temperature_core_c[0], Some(60.0));
    assert_eq!(v2.temperature_core_c[5], Some(65.0));
    assert_eq!(v2.temperature_core_c[6], None);
    assert_eq!(v2.temperature_core_c[7], None);
    assert_eq!(v2.average_socket_power_mw, Some(45100));
    assert_eq!(v2.average_cpu_power_mw, None);
    assert_eq!(v2.current_gfxclk_mhz, Some(1500));
    assert_eq!(v2.current_coreclk_mhz[0], Some(3200));
    assert_eq!(v2.current_coreclk_mhz[6], None);
    assert_eq!(v2.throttle_status, Some(0));
    assert_eq!(v2.indep_throttle_status, None);
}

#[test]
fn scans_drm_directory_and_pci_device_summary() {
    let tmp = tempfile::Builder::new()
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir()
        .unwrap();
    let card_dev = tmp.path().join("card0").join("device");
    fs::create_dir_all(&card_dev).unwrap();
    fs::write(card_dev.join("gpu_metrics"), synthetic_gpu_metrics_v2_2()).unwrap();
    // Connector entries like card0-DP-1 must be skipped
    fs::create_dir_all(tmp.path().join("card0-DP-1")).unwrap();

    let found = scan_drm_gpu_metrics(tmp.path(), false);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].card, "card0");
    assert!(found[0].raw_hex.is_none());

    let pci_dir = tmp.path().join("pci0");
    fs::create_dir_all(&pci_dir).unwrap();
    fs::write(pci_dir.join("vendor"), "0x1022\n").unwrap();
    fs::write(pci_dir.join("device"), "0x13e0\n").unwrap();
    fs::write(pci_dir.join("subsystem_vendor"), "0x1022\n").unwrap();
    fs::write(pci_dir.join("subsystem_device"), "0x1450\n").unwrap();
    let pci = read_pci_device_dir(&pci_dir, "0000:00:00.0").unwrap();
    assert_eq!(pci.vendor_device_id(), "1022:13e0");
}

#[test]
fn parse_u32_auto_and_modules_and_debug_calls() {
    assert_eq!(parse_u32_auto("0x02").unwrap(), 2);
    assert_eq!(parse_u32_auto("0X03B10A80").unwrap(), 0x03B1_0A80);
    assert_eq!(parse_u32_auto("42").unwrap(), 42);
    assert!(parse_u32_auto("not_a_num").is_err());
    assert!(is_readonly_debug_opcode(0x01));
    assert!(is_readonly_debug_opcode(0x02));
    assert!(!is_readonly_debug_opcode(0x98));

    let mods = parse_relevant_modules(
        "ryzen_smu 45056 0 - Live 0x0\namdgpu 12345678 12 - Live 0x0\next4 999 1 - Live 0x0\nk10temp 16384 0 - Live 0x0\n",
    );
    assert_eq!(
        mods.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(),
        vec!["amdgpu", "k10temp", "ryzen_smu"]
    );

    let mock = CyanSkillfishStubTransport;

    let smn = execute_debug_smn_read(&mock, 0x03B1_0A80).unwrap();
    assert_eq!(smn.value, 1);

    let raw = execute_debug_smu(&mock, Mailbox::Rsmu, 0x02, [1, 0, 0, 0, 0, 0], None).unwrap();
    assert_eq!(raw.effective_status, SmuStatus::Ok);
    assert_eq!(raw.output_args[0], 0x0058_0600);

    let probe = collect_system_debug_probe_inner(
        &mock,
        Some(CpuidInfo {
            vendor: "AuthenticAMD".into(),
            brand: "AMD BC-250".into(),
            family: 0x17,
            model: 0x47,
            stepping: 0,
            pkg_type: None,
        }),
        Some(0),
        Some(PciDeviceSummary {
            slot: "0000:00:00.0".into(),
            vendor: "0x1022".into(),
            device: "0x13e0".into(),
            subsystem_vendor: None,
            subsystem_device: None,
            driver: None,
        }),
        vec![LoadedModuleSummary {
            name: "ryzen_smu".into(),
            size_bytes: Some(45056),
        }],
        vec![],
    );
    assert_eq!(probe.codename, Some(Codename::CyanSkillfish));
    assert!(probe.capabilities_supported);
    assert!(probe.rsmu_test_message.as_ref().unwrap().ok);
    assert!(probe
        .rsmu_smu_version
        .as_ref()
        .unwrap()
        .detail
        .contains("88.6.0"));
    assert!(probe.mp1_test_message.is_none());
    let q3 = probe
        .cyan_skillfish_rsmu
        .as_ref()
        .expect("cyan skillfish Q3 RSMU probe should be populated");
    assert_eq!(q3.cpu_voltage_mv, Some(1050));
    assert_eq!(q3.gpu_voltage_mv, Some(925));
    assert_eq!(q3.cpu_temp_max_c, Some(100));

    let dump = execute_debug_smn_dump(&mock, 0x03B1_0A80, 2).unwrap();
    assert_eq!(dump.entries.len(), 2);
    assert_eq!(dump.entries[0].value, 1);
    assert_eq!(dump.entries[1].addr, 0x03B1_0A84);
    assert!(execute_debug_smn_dump(&mock, 0x03B1_0A81, 2).is_err());
    assert!(execute_debug_smn_dump(&mock, 0x03B1_0A80, 0).is_err());
    assert!(execute_debug_smn_dump(&mock, 0x03B1_0A80, 65).is_err());
}

#[test]
fn reads_cpufreq_and_drm_power_controls_from_dirs() {
    let tmp = tempfile::Builder::new()
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir()
        .unwrap();

    let cpufreq_dir = tmp.path().join("cpufreq");
    fs::create_dir_all(&cpufreq_dir).unwrap();
    fs::write(cpufreq_dir.join("scaling_driver"), "acpi-cpufreq\n").unwrap();
    fs::write(cpufreq_dir.join("scaling_governor"), "schedutil\n").unwrap();
    fs::write(cpufreq_dir.join("cpuinfo_min_freq"), "800000\n").unwrap();
    fs::write(cpufreq_dir.join("cpuinfo_max_freq"), "3200000\n").unwrap();
    fs::write(cpufreq_dir.join("scaling_min_freq"), "800000\n").unwrap();
    fs::write(cpufreq_dir.join("scaling_max_freq"), "3200000\n").unwrap();
    fs::write(
        cpufreq_dir.join("scaling_available_frequencies"),
        "3200000 2200000 800000\n",
    )
    .unwrap();
    let boost_file = tmp.path().join("boost");
    fs::write(&boost_file, "1\n").unwrap();

    let cf = read_cpufreq_summary_from_dirs(&cpufreq_dir, &boost_file).unwrap();
    assert_eq!(cf.driver.as_deref(), Some("acpi-cpufreq"));
    assert_eq!(cf.governor.as_deref(), Some("schedutil"));
    assert_eq!(cf.cpuinfo_max_khz, Some(3_200_000));
    assert_eq!(cf.boost, Some(true));
    assert_eq!(
        cf.available_frequencies_khz,
        vec![3_200_000, 2_200_000, 800_000]
    );

    let drm_dir = tmp.path().join("drm");
    let dev_dir = drm_dir.join("card0").join("device");
    let hwmon_dir = dev_dir.join("hwmon").join("hwmon1");
    fs::create_dir_all(&hwmon_dir).unwrap();
    fs::write(dev_dir.join("power_dpm_force_performance_level"), "auto\n").unwrap();
    fs::write(
        dev_dir.join("pp_od_clk_voltage"),
        "OD_SCLK:\n0: 1000Mhz\n1: 2000Mhz\n",
    )
    .unwrap();
    fs::write(dev_dir.join("pp_dpm_sclk"), "0: 1000Mhz *\n1: 1500Mhz\n").unwrap();
    fs::write(hwmon_dir.join("power1_cap"), "120000000\n").unwrap();
    fs::write(hwmon_dir.join("power1_cap_max"), "200000000\n").unwrap();

    let ctrls = scan_drm_power_controls(&drm_dir);
    assert_eq!(ctrls.len(), 1);
    assert_eq!(ctrls[0].card, "card0");
    assert_eq!(ctrls[0].performance_level.as_deref(), Some("auto"));
    assert_eq!(ctrls[0].power_cap_w, Some(120.0));
    assert_eq!(ctrls[0].power_cap_max_w, Some(200.0));
    assert_eq!(ctrls[0].pp_od_clk_voltage.len(), 3);
    assert_eq!(ctrls[0].pp_dpm_sclk.len(), 2);
}

#[test]
fn cyan_skillfish_safe_controls_bounds_readback_and_stock_reset() {
    use crate::hw::hwmon::AmdgpuApuTelemetry;
    use crate::hw::identity::HardwareContext;
    use crate::hw::profiles::capabilities_for;
    use crate::hw::topology::CpuTopology;
    use crate::ops::{co, pbo, pm_table};
    use crate::safety::bounds::{
        tctl_max_c_for, validate_co_margin_for_codename, validate_tctl_celsius_for,
    };
    use crate::session::reset_to_stock;
    use std::sync::Mutex;

    // 1. Bounds: CO is strictly undervolt-only (-50..=0, soft -35); Tctl max is 100 C (soft 95 C).
    assert!(matches!(
        validate_co_margin_for_codename("co_margin", 1, Codename::CyanSkillfish, true),
        Err(Error::OutOfBounds { .. })
    ));
    assert!(
        validate_co_margin_for_codename("co_margin", 0, Codename::CyanSkillfish, false).is_ok()
    );
    assert!(
        validate_co_margin_for_codename("co_margin", -20, Codename::CyanSkillfish, false).is_ok()
    );
    assert!(matches!(
        validate_co_margin_for_codename("co_margin", -40, Codename::CyanSkillfish, false),
        Err(Error::ExtremeValueBlocked { .. })
    ));
    assert!(
        validate_co_margin_for_codename("co_margin", -40, Codename::CyanSkillfish, true).is_ok()
    );
    assert_eq!(tctl_max_c_for(Codename::CyanSkillfish), 100);
    assert!(matches!(
        validate_tctl_celsius_for(Codename::CyanSkillfish, 101, true),
        Err(Error::OutOfBounds { .. })
    ));
    assert!(validate_tctl_celsius_for(Codename::CyanSkillfish, 85, false).is_ok());
    assert!(matches!(
        validate_tctl_celsius_for(Codename::CyanSkillfish, 100, false),
        Err(Error::ExtremeValueBlocked { .. })
    ));
    assert!(validate_tctl_celsius_for(Codename::CyanSkillfish, 100, true).is_ok());

    // 2. Stateful mock BC-250 transport tracking RSMU 0x50, 0x77, 0x8B, and live 0x40 readback.
    struct StatefulBc250Transport {
        tctl_c: Mutex<u32>,
        calls: Mutex<Vec<(Mailbox, u32, SmuArgs)>>,
    }

    impl SmuTransport for StatefulBc250Transport {
        fn read_info(&self) -> Result<DriverSysfsInfo> {
            Ok(DriverSysfsInfo {
                drv_version: "0.3.5".into(),
                smu_version: "88.6.0".into(),
                codename_id: Codename::CyanSkillfish as u32,
                mp1_if_version: 5,
                has_rsmu: true,
                has_pm_table: false,
                pm_table_version: None,
                pm_table_size: None,
            })
        }

        fn read_pm_table(&self) -> Result<Vec<u8>> {
            Err(Error::UnsupportedCapability {
                capability: "pm_table",
                codename: "Cyan Skillfish".into(),
            })
        }

        fn read_amdgpu_apu_telemetry(&self) -> Option<AmdgpuApuTelemetry> {
            let snap = parse_gpu_metrics_bytes(
                "card0",
                "/sys/class/drm/card0/device/gpu_metrics",
                &synthetic_gpu_metrics_v2_2(),
                false,
            );
            Some(AmdgpuApuTelemetry {
                gpu_metrics: snap,
                k10temp_tctl_c: Some(54.0),
                amdgpu_edge_c: Some(52.0),
                amdgpu_ppt_w: Some(45.1),
                amdgpu_vddgfx_v: Some(0.92),
                amdgpu_vddnb_v: Some(0.85),
            })
        }

        fn send_command(
            &self,
            mailbox: Mailbox,
            opcode: u32,
            args: SmuArgs,
            _verify_rsp_smn_addr: Option<u32>,
        ) -> Result<MailboxResponse> {
            self.calls.lock().unwrap().push((mailbox, opcode, args));
            match (mailbox, opcode) {
                (Mailbox::Rsmu, 0x01) => Ok(MailboxResponse {
                    driver_status: SmuStatus::Ok,
                    hw_status: None,
                    args: [args[0].wrapping_add(1), 0, 0, 0, 0, 0],
                }),
                (Mailbox::Rsmu, 0x40) => Ok(MailboxResponse {
                    driver_status: SmuStatus::Ok,
                    hw_status: None,
                    args: [*self.tctl_c.lock().unwrap(), 0, 0, 0, 0, 0],
                }),
                (Mailbox::Rsmu, 0x8B) => {
                    *self.tctl_c.lock().unwrap() = args[0];
                    Ok(MailboxResponse {
                        driver_status: SmuStatus::Ok,
                        hw_status: None,
                        args,
                    })
                }
                (Mailbox::Rsmu, 0x50 | 0x77) => Ok(MailboxResponse {
                    driver_status: SmuStatus::Ok,
                    hw_status: None,
                    args,
                }),
                _ => Ok(MailboxResponse {
                    driver_status: SmuStatus::UnknownCmd,
                    hw_status: None,
                    args: [0; 6],
                }),
            }
        }

        fn read_smn(&self, _addr: u32) -> Result<u32> {
            Ok(1)
        }
    }

    let transport = StatefulBc250Transport {
        tctl_c: Mutex::new(100),
        calls: Mutex::new(Vec::new()),
    };
    let hw = HardwareContext {
        driver: transport.read_info().unwrap(),
        codename: Codename::CyanSkillfish,
        cpuid: None,
        topology: CpuTopology::fallback(6),
        capabilities: capabilities_for(Codename::CyanSkillfish).unwrap(),
    };

    // Telemetry populates live tctl_limit_c from RSMU 0x40.
    let telem = pm_table::read_telemetry(&transport, &hw).unwrap();
    assert_eq!(telem.tctl_limit_c, Some(100.0));
    assert_eq!(telem.tctl_value_c, Some(54.0));

    // All-core CO -15 encodes signed 16-bit in low 16 bits (0x0000_FFF1) on RSMU 0x50.
    let co_ops = co::set_co_all(&transport, &hw, -15, false, false).unwrap();
    assert_eq!(co_ops.len(), 1);
    assert_eq!(co_ops[0].opcode, 0x50);
    assert_eq!(co_ops[0].args[0], 0x0000_FFF1);

    // PBO Tctl 85 C writes RSMU 0x8B and verifies live readback via RSMU 0x40.
    let tctl_ops = pbo::set_pbo(
        &transport,
        &hw,
        &pbo::PboSetRequest {
            tctl_c: Some(85),
            ..Default::default()
        },
        false,
        false,
    )
    .unwrap();
    assert_eq!(tctl_ops.len(), 1);
    assert_eq!(tctl_ops[0].opcode, 0x8B);
    assert_eq!(tctl_ops[0].args[0], 85);
    assert!(!tctl_ops[0].readback_unavailable);
    assert_eq!(
        pm_table::read_telemetry(&transport, &hw)
            .unwrap()
            .tctl_limit_c,
        Some(85.0)
    );

    // PBO TDC 90 A writes 90_000 mA to RSMU 0x77 (readback unavailable, succeeds cleanly).
    let tdc_ops = pbo::set_pbo(
        &transport,
        &hw,
        &pbo::PboSetRequest {
            tdc_a: Some(90),
            ..Default::default()
        },
        false,
        false,
    )
    .unwrap();
    assert_eq!(tdc_ops.len(), 1);
    assert_eq!(tdc_ops[0].opcode, 0x77);
    assert_eq!(tdc_ops[0].args[0], 90_000);
    assert!(tdc_ops[0].readback_unavailable);

    // reset_to_stock reverts CO -> 0 (0x50) and Tctl -> 100 C (0x8B).
    let reset_ops = reset_to_stock(&transport, &hw, false).unwrap();
    assert!(reset_ops
        .iter()
        .any(|op| op.opcode == 0x50 && op.args[0] == 0));
    assert!(reset_ops
        .iter()
        .any(|op| op.opcode == 0x8B && op.args[0] == 100));
    assert_eq!(*transport.tctl_c.lock().unwrap(), 100);

    // Second reset_to_stock sees Tctl already at stock 100 C and skips 0x8B.
    let reset_ops2 = reset_to_stock(&transport, &hw, false).unwrap();
    assert!(reset_ops2
        .iter()
        .any(|op| op.opcode == 0x50 && op.args[0] == 0));
    assert!(!reset_ops2.iter().any(|op| op.opcode == 0x8B));
}
