use super::*;
use crate::hw::profiles::capabilities_for;
use crate::hw::topology::CpuTopology;
use crate::transport::mock::MockTransport;

fn write_f32(buf: &mut [u8], offset: usize, val: f32) {
    buf[offset..offset + 4].copy_from_slice(&val.to_le_bytes());
}

#[test]
fn decodes_granite_ridge_9700x_pm_table() {
    let transport = MockTransport::granite_ridge_9700x();
    let driver = transport.read_info().unwrap();
    let hw = HardwareContext {
        driver,
        codename: Codename::GraniteRidge,
        cpuid: None,
        topology: CpuTopology::synthetic(1, 8, 2),
        capabilities: capabilities_for(Codename::GraniteRidge).unwrap(),
    };

    let snap = read_telemetry(&transport, &hw).unwrap();
    assert_eq!(snap.codename, Codename::GraniteRidge);
    assert_eq!(snap.table_version, 0x0062_0105);
    assert_eq!(snap.table_size, 0x724);
    assert_eq!(snap.ppt_limit_w, Some(88.0));
    assert_eq!(snap.ppt_value_w, Some(42.5));
    assert_eq!(snap.tdc_limit_a, Some(75.0));
    assert_eq!(snap.tdc_value_a, Some(21.0));
    assert_eq!(snap.edc_limit_a, Some(150.0));
    assert_eq!(snap.edc_value_a, Some(38.0));
    assert_eq!(snap.tctl_limit_c, Some(95.0));
    assert_eq!(snap.tctl_value_c, Some(54.2));
    assert_eq!(snap.fclk_mhz, Some(2000.0));
    assert_eq!(snap.uclk_mhz, Some(3000.0));
    assert_eq!(snap.mclk_mhz, Some(3000.0));
    assert_eq!(snap.vddcr_soc_v, Some(1.24));
    assert_eq!(snap.vddcr_misc_v, Some(1.10));
    assert_eq!(snap.cldo_vddp_v, Some(1.05));
    assert_eq!(snap.cldo_vddg_iod_v, Some(0.95));
    assert_eq!(snap.cldo_vddg_ccd_v, Some(0.95));
}

#[test]
fn refuses_unknown_version_and_oversized_table() {
    let buf = vec![0u8; 0x724];
    assert!(matches!(
        decode_pm_table(Codename::GraniteRidge, 0xDEAD_BEEF, &buf),
        Err(Error::UnsupportedPmTable {
            version: 0xDEAD_BEEF,
            ..
        })
    ));

    // Valid version for GraniteRidge rejected when paired with Raphael
    assert!(matches!(
        decode_pm_table(Codename::Raphael, 0x0062_0105, &buf),
        Err(Error::UnsupportedPmTable { .. })
    ));

    // Oversized (> 4096 bytes) refused
    let huge = vec![0u8; 4097];
    assert!(matches!(
        decode_pm_table(Codename::GraniteRidge, 0x0062_0105, &huge),
        Err(Error::PmTableTooLarge { size: 4097 })
    ));

    // Truncated buffer refused
    let tiny = vec![0u8; 0x100];
    assert!(matches!(
        decode_pm_table(Codename::GraniteRidge, 0x0062_0105, &tiny),
        Err(Error::UnsupportedPmTable { .. })
    ));
}

#[test]
fn filters_nan_inf_and_absurd_values() {
    let mut raw = vec![0u8; 0x724];
    write_f32(&mut raw, 0x008, f32::NAN);
    write_f32(&mut raw, 0x00C, f32::INFINITY);
    write_f32(&mut raw, 0x0D8, 99.0); // absurd voltage
    write_f32(&mut raw, 0x11C, 2000.0); // valid FCLK
    write_f32(&mut raw, 0x12C, -50.0); // negative clock

    let snap = decode_pm_table(Codename::GraniteRidge, 0x0062_0105, &raw).unwrap();
    assert_eq!(snap.ppt_limit_w, None);
    assert_eq!(snap.ppt_value_w, None);
    assert_eq!(snap.vddcr_soc_v, None);
    assert_eq!(snap.fclk_mhz, Some(2000.0));
    assert_eq!(snap.uclk_mhz, None);
}

#[test]
fn decodes_vermeer_and_phoenix_layouts() {
    let mut vermeer = vec![0u8; 0x300];
    write_f32(&mut vermeer, 0x000, 142.0);
    write_f32(&mut vermeer, 0x0B4, 1.12);
    write_f32(&mut vermeer, 0x0C0, 1800.0);
    write_f32(&mut vermeer, 0x224, 0.90);
    let vsnap = decode_pm_table(Codename::Vermeer, 0x0038_0805, &vermeer).unwrap();
    assert_eq!(vsnap.ppt_limit_w, Some(142.0));
    assert_eq!(vsnap.vddcr_soc_v, Some(1.12));
    assert_eq!(vsnap.fclk_mhz, Some(1800.0));
    assert_eq!(vsnap.cldo_vddp_v, Some(0.90));

    let mut phoenix = vec![0u8; 0x800];
    write_f32(&mut phoenix, 0x008, 45.0);
    write_f32(&mut phoenix, 0x164, 2000.0);
    write_f32(&mut phoenix, 0x1B8, 1.15);
    write_f32(&mut phoenix, 0x768, 0.95);
    let psnap = decode_pm_table(Codename::Phoenix, 0x004C_0008, &phoenix).unwrap();
    assert_eq!(psnap.ppt_limit_w, Some(45.0));
    assert_eq!(psnap.fclk_mhz, Some(2000.0));
    assert_eq!(psnap.vddcr_soc_v, Some(1.15));
    assert_eq!(psnap.cldo_vddp_v, Some(0.95));

    let mut strix = vec![0u8; 0xD54];
    write_f32(&mut strix, 0x000, 28.0);
    write_f32(&mut strix, 0x4E0, 2000.0);
    let ssnap = decode_pm_table(Codename::StrixPoint, 0x005D_0008, &strix).unwrap();
    assert_eq!(ssnap.stapm_limit_w, Some(28.0));
    assert_eq!(ssnap.fclk_mhz, Some(2000.0));

    let mut picasso = vec![0u8; 0x608];
    write_f32(&mut picasso, 0x000, 15.0);
    write_f32(&mut picasso, 0x008, 25.0);
    write_f32(&mut picasso, 0x018, 30.0);
    write_f32(&mut picasso, 0x028, 45.0);
    write_f32(&mut picasso, 0x058, 95.0);
    let picsnap = decode_pm_table(Codename::Picasso, 0x001E_0004, &picasso).unwrap();
    assert_eq!(picsnap.stapm_limit_w, Some(15.0));
    assert_eq!(picsnap.ppt_limit_w, Some(25.0));
    assert_eq!(picsnap.tdc_limit_a, Some(30.0));
    assert_eq!(picsnap.edc_limit_a, Some(45.0));
    assert_eq!(picsnap.tctl_limit_c, Some(95.0));
    assert_eq!(picsnap.fclk_mhz, None);
    assert_eq!(picsnap.vddcr_soc_v, None);

    let mut lucienne = vec![0u8; 0x8C8];
    write_f32(&mut lucienne, 0x008, 30.0);
    write_f32(&mut lucienne, 0x00C, 4.6);
    write_f32(&mut lucienne, 0x020, 33.0);
    write_f32(&mut lucienne, 0x030, 70.0);
    write_f32(&mut lucienne, 0x040, 85.0);
    write_f32(&mut lucienne, 0x044, 44.4);
    write_f32(&mut lucienne, 0x198, 0.725);
    write_f32(&mut lucienne, 0x5E8, 1200.0);
    let lsnap = decode_pm_table(Codename::Lucienne, 0x0037_0005, &lucienne).unwrap();
    assert_eq!(lsnap.ppt_limit_w, Some(30.0));
    assert_eq!(lsnap.tdc_limit_a, Some(33.0));
    assert_eq!(lsnap.edc_limit_a, Some(70.0));
    assert_eq!(lsnap.tctl_limit_c, Some(85.0));
    assert_eq!(lsnap.tctl_value_c, Some(44.4));
    assert_eq!(lsnap.vddcr_soc_v, Some(0.725));
    assert_eq!(lsnap.fclk_mhz, Some(1200.0));
}

#[test]
fn decodes_zen5_x3d_dual_ccd_and_strix_halo_pm_tables() {
    // 1-CCD 9800X3D / updated AGESA (0x0062_1102, 0x724 bytes)
    let mut x3d_1ccd = vec![0u8; 0x724];
    write_f32(&mut x3d_1ccd, 0x008, 162.0);
    write_f32(&mut x3d_1ccd, 0x00C, 92.5);
    write_f32(&mut x3d_1ccd, 0x0FC, 180.0);
    write_f32(&mut x3d_1ccd, 0x11C, 2000.0);
    let snap_1ccd = decode_pm_table(Codename::GraniteRidge, 0x0062_1102, &x3d_1ccd).unwrap();
    assert_eq!(snap_1ccd.ppt_limit_w, Some(162.0));
    assert_eq!(snap_1ccd.ppt_value_w, Some(92.5));
    assert_eq!(snap_1ccd.edc_limit_a, Some(180.0));
    assert_eq!(snap_1ccd.fclk_mhz, Some(2000.0));

    // 2-CCD 9950X / 9950X3D (0x0062_0205 / 0x0062_1202, 0x994 bytes)
    assert!(matches!(
        decode_pm_table(Codename::GraniteRidge, 0x0062_1202, &x3d_1ccd),
        Err(Error::UnsupportedPmTable { .. })
    ));
    let mut x3d_2ccd = vec![0u8; 0x994];
    write_f32(&mut x3d_2ccd, 0x008, 200.0);
    write_f32(&mut x3d_2ccd, 0x020, 160.0);
    write_f32(&mut x3d_2ccd, 0x0FC, 225.0);
    write_f32(&mut x3d_2ccd, 0x434, 1.05);
    let snap_2ccd = decode_pm_table(Codename::GraniteRidge, 0x0062_1202, &x3d_2ccd).unwrap();
    assert_eq!(snap_2ccd.ppt_limit_w, Some(200.0));
    assert_eq!(snap_2ccd.tdc_limit_a, Some(160.0));
    assert_eq!(snap_2ccd.edc_limit_a, Some(225.0));
    assert_eq!(snap_2ccd.cldo_vddp_v, Some(1.05));

    // Strix Point 0x005D_000B (0xD54 bytes)
    let mut strix_p = vec![0u8; 0xD54];
    write_f32(&mut strix_p, 0x000, 54.0);
    write_f32(&mut strix_p, 0x030, 80.0);
    write_f32(&mut strix_p, 0x040, 95.0);
    write_f32(&mut strix_p, 0x4E0, 2000.0);
    write_f32(&mut strix_p, 0x4E4, 2800.0);
    write_f32(&mut strix_p, 0x4EC, 3750.0);
    let snap_sp = decode_pm_table(Codename::StrixPoint, 0x005D_000B, &strix_p).unwrap();
    assert_eq!(snap_sp.stapm_limit_w, Some(54.0));
    assert_eq!(snap_sp.tdc_limit_a, Some(80.0));
    assert_eq!(snap_sp.tctl_limit_c, Some(95.0));
    assert_eq!(snap_sp.fclk_mhz, Some(2000.0));
    assert_eq!(snap_sp.uclk_mhz, Some(2800.0));
    assert_eq!(snap_sp.mclk_mhz, Some(3750.0));

    // Krackan Point 0x0065_0005 (0xB78 bytes — Ryzen AI 7 350, RyzenAdj #368)
    let mut krackan_05 = vec![0u8; 0xB78];
    write_f32(&mut krackan_05, 0x000, 53.0);
    write_f32(&mut krackan_05, 0x008, 106.0);
    write_f32(&mut krackan_05, 0x010, 65.0);
    write_f32(&mut krackan_05, 0x018, 41.0);
    write_f32(&mut krackan_05, 0x030, 54.0);
    write_f32(&mut krackan_05, 0x034, 2.864);
    write_f32(&mut krackan_05, 0x038, 30.0);
    write_f32(&mut krackan_05, 0x03C, 1.188);
    write_f32(&mut krackan_05, 0x040, 92.0);
    write_f32(&mut krackan_05, 0x044, 34.856);
    let snap_kp05 = decode_pm_table(Codename::StrixPoint, 0x0065_0005, &krackan_05).unwrap();
    assert_eq!(snap_kp05.stapm_limit_w, Some(53.0));
    assert_eq!(snap_kp05.ppt_limit_w, Some(106.0));
    assert_eq!(snap_kp05.tdc_limit_a, Some(54.0));
    assert_eq!(snap_kp05.tdc_soc_limit_a, Some(30.0));
    assert_eq!(snap_kp05.tctl_limit_c, Some(92.0));
    assert_eq!(snap_kp05.tctl_value_c, Some(34.856));

    // Krackan / Gorgon Point 0x0065_0008 (0xD54 bytes — AMD Ryzen AI 7 450GE, issues #10 & #16)
    let mut krackan = vec![0u8; 0xD54];
    write_f32(&mut krackan, 0x000, 35.0);
    write_f32(&mut krackan, 0x004, 9.355);
    write_f32(&mut krackan, 0x008, 42.0);
    write_f32(&mut krackan, 0x00C, 7.783);
    write_f32(&mut krackan, 0x010, 42.0);
    write_f32(&mut krackan, 0x014, 7.758);
    write_f32(&mut krackan, 0x018, 42.0);
    write_f32(&mut krackan, 0x038, 50.0);
    write_f32(&mut krackan, 0x03C, 2.660);
    write_f32(&mut krackan, 0x040, 30.0);
    write_f32(&mut krackan, 0x044, 1.608);
    write_f32(&mut krackan, 0x048, 95.0);
    write_f32(&mut krackan, 0x04C, 45.092);
    write_f32(&mut krackan, 0x050, 95.0);
    write_f32(&mut krackan, 0x054, 45.052);
    write_f32(&mut krackan, 0x2D0, 0.945);
    write_f32(&mut krackan, 0x2E4, 1.100);
    write_f32(&mut krackan, 0x4E0, 1185.322);
    write_f32(&mut krackan, 0x4E4, 1116.79);
    write_f32(&mut krackan, 0x4E8, 2233.58);
    let snap_kp = decode_pm_table(Codename::StrixPoint, 0x0065_0008, &krackan).unwrap();
    assert_eq!(snap_kp.stapm_limit_w, Some(35.0));
    assert_eq!(snap_kp.stapm_value_w, Some(9.355));
    assert_eq!(snap_kp.ppt_limit_w, Some(42.0));
    assert_eq!(snap_kp.ppt_value_w, Some(7.783));
    assert_eq!(snap_kp.slow_limit_w, Some(42.0));
    assert_eq!(snap_kp.apu_slow_limit_w, Some(42.0));
    assert_eq!(snap_kp.tdc_limit_a, Some(50.0));
    assert_eq!(snap_kp.tdc_value_a, Some(2.660));
    assert_eq!(snap_kp.tdc_soc_limit_a, Some(30.0));
    assert_eq!(snap_kp.tdc_soc_value_a, Some(1.608));
    assert_eq!(snap_kp.tctl_limit_c, Some(95.0));
    assert_eq!(snap_kp.tctl_value_c, Some(45.092));
    assert_eq!(snap_kp.apu_skin_temp_limit_c, Some(95.0));
    assert_eq!(snap_kp.apu_skin_temp_value_c, Some(45.052));
    assert_eq!(snap_kp.vddcr_soc_v, Some(0.945));
    assert_eq!(snap_kp.vddcr_misc_v, Some(1.100));
    assert_eq!(snap_kp.fclk_mhz, Some(1185.322));
    assert_eq!(snap_kp.uclk_mhz, Some(1116.79));
    assert_eq!(snap_kp.mclk_mhz, Some(2233.58));

    // Strix Halo 1-CCD 0x0064_010C (min 0xDC0 bytes) + truncated buffer refusal
    assert!(matches!(
        decode_pm_table(Codename::StrixHalo, 0x0064_010C, &strix_p),
        Err(Error::UnsupportedPmTable { .. })
    ));
    let mut strix_h = vec![0u8; 0xDC0];
    write_f32(&mut strix_h, 0x000, 120.0);
    write_f32(&mut strix_h, 0x008, 140.0);
    write_f32(&mut strix_h, 0x030, 160.0);
    write_f32(&mut strix_h, 0x058, 98.0);
    let snap_sh = decode_pm_table(Codename::StrixHalo, 0x0064_010C, &strix_h).unwrap();
    assert_eq!(snap_sh.stapm_limit_w, Some(120.0));
    assert_eq!(snap_sh.ppt_limit_w, Some(140.0));
    assert_eq!(snap_sh.tdc_limit_a, Some(160.0));
    assert_eq!(snap_sh.tctl_limit_c, Some(98.0));
}

#[test]
fn decodes_strix_halo_0x0064020c_ai_max_395_pm_table() {
    // Synthetic 3664-byte (0xE50) PM table populated with real float values
    // captured from AMD Ryzen AI Max+ 395 (GitHub issue #1, SMU 10.100.7.0).
    let mut raw = vec![0u8; 0xE50];
    write_f32(&mut raw, 0x000, 85.000); // STAPM limit
    write_f32(&mut raw, 0x004, 21.725); // STAPM value
    write_f32(&mut raw, 0x008, 120.000); // Fast PPT limit
    write_f32(&mut raw, 0x00C, 6.546); // Fast PPT value
    write_f32(&mut raw, 0x010, 85.000); // Slow PPT limit
    write_f32(&mut raw, 0x014, 6.658); // Slow PPT value
    write_f32(&mut raw, 0x018, 70.000); // APU Slow limit
    write_f32(&mut raw, 0x01C, 0.000); // APU Slow value
    write_f32(&mut raw, 0x030, 160.000); // VDD TDC limit
    write_f32(&mut raw, 0x034, 3.541); // VDD TDC value
                                       // Unverified secondary rails & thermal sensors from issue #1 dump — must NOT
                                       // be mis-decoded into unverified TelemetrySnapshot fields.
    write_f32(&mut raw, 0x038, 80.000);
    write_f32(&mut raw, 0x03C, 1.061);
    write_f32(&mut raw, 0x040, 40.000);
    write_f32(&mut raw, 0x044, 1.778);
    write_f32(&mut raw, 0x048, 98.000);
    write_f32(&mut raw, 0x04C, 36.011);
    write_f32(&mut raw, 0x050, 98.000);
    write_f32(&mut raw, 0x054, 37.073);
    write_f32(&mut raw, 0x058, 98.000); // Tctl limit (matches MP1 0x5F TjMax=98C)
    write_f32(&mut raw, 0x05C, 39.670); // Tctl value (matches k10temp Tctl=39.6C)
    write_f32(&mut raw, 0x060, 98.000);
    write_f32(&mut raw, 0x064, 40.249);
    write_f32(&mut raw, 0x090, 270.000);
    write_f32(&mut raw, 0x0A8, 79.500);
    write_f32(&mut raw, 0x104, 6.547);
    write_f32(&mut raw, 0x2A8, 2000.000);

    let snap = decode_pm_table(Codename::StrixHalo, 0x0064_020C, &raw).unwrap();
    assert_eq!(snap.codename, Codename::StrixHalo);
    assert_eq!(snap.table_version, 0x0064_020C);
    assert_eq!(snap.table_size, 3664);

    // Verified decoded fields
    assert_eq!(snap.stapm_limit_w, Some(85.000));
    assert_eq!(snap.stapm_value_w, Some(21.725));
    assert_eq!(snap.ppt_limit_w, Some(120.000));
    assert_eq!(snap.ppt_value_w, Some(6.546));
    assert_eq!(snap.slow_limit_w, Some(85.000));
    assert_eq!(snap.slow_value_w, Some(6.658));
    assert_eq!(snap.apu_slow_limit_w, Some(70.000));
    assert_eq!(snap.apu_slow_value_w, Some(0.000));
    assert_eq!(snap.tdc_limit_a, Some(160.000));
    assert_eq!(snap.tdc_value_a, Some(3.541));
    assert_eq!(snap.tctl_limit_c, Some(98.000));
    assert_eq!(snap.tctl_value_c, Some(39.670));

    // Ambiguous / unverified fields must remain None
    assert_eq!(snap.tdc_soc_limit_a, None);
    assert_eq!(snap.tdc_soc_value_a, None);
    assert_eq!(snap.edc_limit_a, None);
    assert_eq!(snap.edc_value_a, None);
    assert_eq!(snap.edc_soc_limit_a, None);
    assert_eq!(snap.edc_soc_value_a, None);
    assert_eq!(snap.apu_skin_temp_limit_c, None);
    assert_eq!(snap.apu_skin_temp_value_c, None);
    assert_eq!(snap.dgpu_skin_temp_limit_c, None);
    assert_eq!(snap.dgpu_skin_temp_value_c, None);
    assert_eq!(snap.fclk_mhz, None);
    assert_eq!(snap.uclk_mhz, None);
    assert_eq!(snap.mclk_mhz, None);
    assert_eq!(snap.vddcr_soc_v, None);
    assert_eq!(snap.vddcr_misc_v, None);
    assert_eq!(snap.cldo_vddp_v, None);
    assert_eq!(snap.cldo_vddg_iod_v, None);
    assert_eq!(snap.cldo_vddg_ccd_v, None);

    // Truncated buffer (< 0xE50) refused for 2-CCD 0x0064_020C
    let short = vec![0u8; 0xDC0];
    assert!(matches!(
        decode_pm_table(Codename::StrixHalo, 0x0064_020C, &short),
        Err(Error::UnsupportedPmTable {
            version: 0x0064_020C,
            size: 0xDC0,
            ..
        })
    ));

    // Wrong codename refused even with valid Strix Halo version & size
    assert!(matches!(
        decode_pm_table(Codename::StrixPoint, 0x0064_020C, &raw),
        Err(Error::UnsupportedPmTable { .. })
    ));
}

#[test]
fn decodes_raphael_0x00540004_7950x3d_and_variants() {
    // Synthetic 2236-byte (0x8BC) PM table populated with real float values
    // captured from AMD Ryzen 9 7950X3D (GitHub issue #3, SMU 4.84.4.0).
    let mut raw = vec![0u8; 0x8BC];
    write_f32(&mut raw, 0x008, 1000.000); // PPT limit
    write_f32(&mut raw, 0x00C, 61.358); // PPT value
    write_f32(&mut raw, 0x020, 1000.000); // TDC limit
    write_f32(&mut raw, 0x024, 22.042); // TDC value
    write_f32(&mut raw, 0x028, 89.000); // Tctl limit (matches MP1 0x23 TjMax=89C)
    write_f32(&mut raw, 0x02C, 66.678); // Tctl value (matches k10temp Tctl=66.9C)
    write_f32(&mut raw, 0x0D0, 1.234); // VDDCR_SOC
    write_f32(&mut raw, 0x0E4, 1.092); // VDDCR_MISC
    write_f32(&mut raw, 0x0F4, 1000.000); // EDC limit (float 61)
    write_f32(&mut raw, 0x0F8, 46.500); // EDC value (float 62)
                                        // Adjacent floats from issue #3 dump that must NOT be misread as EDC
    write_f32(&mut raw, 0x0FC, 19.714);
    write_f32(&mut raw, 0x100, 348.000);
    write_f32(&mut raw, 0x118, 2000.000); // FCLK
    write_f32(&mut raw, 0x128, 2800.000); // UCLK
    write_f32(&mut raw, 0x138, 2800.000); // MCLK
    write_f32(&mut raw, 0x430, 0.997); // CLDO_VDDP

    let snap = decode_pm_table(Codename::Raphael, 0x0054_0004, &raw).unwrap();
    assert_eq!(snap.codename, Codename::Raphael);
    assert_eq!(snap.table_version, 0x0054_0004);
    assert_eq!(snap.table_size, 2236);
    assert_eq!(snap.ppt_limit_w, Some(1000.000));
    assert_eq!(snap.ppt_value_w, Some(61.358));
    assert_eq!(snap.tdc_limit_a, Some(1000.000));
    assert_eq!(snap.tdc_value_a, Some(22.042));
    assert_eq!(snap.edc_limit_a, Some(1000.000));
    assert_eq!(snap.edc_value_a, Some(46.500));
    assert_eq!(snap.tctl_limit_c, Some(89.000));
    assert_eq!(snap.tctl_value_c, Some(66.678));
    assert_eq!(snap.fclk_mhz, Some(2000.000));
    assert_eq!(snap.uclk_mhz, Some(2800.000));
    assert_eq!(snap.mclk_mhz, Some(2800.000));
    assert_eq!(snap.vddcr_soc_v, Some(1.234));
    assert_eq!(snap.vddcr_misc_v, Some(1.092));
    assert_eq!(snap.cldo_vddp_v, Some(0.997));
    assert_eq!(snap.cldo_vddg_iod_v, None);
    assert_eq!(snap.cldo_vddg_ccd_v, None);

    // Truncated buffer (< 0x8BC) refused for 2-CCD 0x0054_0004
    let short = vec![0u8; 0x6A8];
    assert!(matches!(
        decode_pm_table(Codename::Raphael, 0x0054_0004, &short),
        Err(Error::UnsupportedPmTable {
            version: 0x0054_0004,
            size: 0x6A8,
            ..
        })
    ));

    // 1-CCD 0x0054_0104 (0x6A8 bytes) shares 0x0F4/0x0F8 EDC layout
    let mut ccd1 = vec![0u8; 0x6A8];
    write_f32(&mut ccd1, 0x008, 142.0);
    write_f32(&mut ccd1, 0x0F4, 180.0);
    write_f32(&mut ccd1, 0x0F8, 52.0);
    write_f32(&mut ccd1, 0x430, 1.05);
    let snap_1ccd = decode_pm_table(Codename::Raphael, 0x0054_0104, &ccd1).unwrap();
    assert_eq!(snap_1ccd.ppt_limit_w, Some(142.0));
    assert_eq!(snap_1ccd.edc_limit_a, Some(180.0));
    assert_eq!(snap_1ccd.edc_value_a, Some(52.0));
    assert_eq!(snap_1ccd.cldo_vddp_v, Some(1.05));

    // 0x0054_0208 (0x8D0 bytes) shifts SVI3/EDC/clocks/VDDP by +4 bytes (EDC @ 0x0F8/0x0FC);
    // zero STAPM/Slow slots on desktop stay None.
    let mut r208 = vec![0u8; 0x8D0];
    write_f32(&mut r208, 0x008, 230.0);
    write_f32(&mut r208, 0x00C, 85.0);
    write_f32(&mut r208, 0x020, 160.0);
    write_f32(&mut r208, 0x024, 40.0);
    write_f32(&mut r208, 0x028, 95.0);
    write_f32(&mut r208, 0x02C, 62.5);
    write_f32(&mut r208, 0x0D4, 1.20);
    write_f32(&mut r208, 0x0E8, 1.10);
    write_f32(&mut r208, 0x0F8, 225.0);
    write_f32(&mut r208, 0x0FC, 71.0);
    write_f32(&mut r208, 0x11C, 2000.0);
    write_f32(&mut r208, 0x12C, 3000.0);
    write_f32(&mut r208, 0x13C, 3000.0);
    write_f32(&mut r208, 0x434, 1.00);
    let snap_208 = decode_pm_table(Codename::Raphael, 0x0054_0208, &r208).unwrap();
    assert_eq!(snap_208.ppt_limit_w, Some(230.0));
    assert_eq!(snap_208.stapm_limit_w, None);
    assert_eq!(snap_208.slow_limit_w, None);
    assert_eq!(snap_208.apu_slow_limit_w, None);
    assert_eq!(snap_208.tdc_limit_a, Some(160.0));
    assert_eq!(snap_208.edc_limit_a, Some(225.0));
    assert_eq!(snap_208.edc_value_a, Some(71.0));
    assert_eq!(snap_208.tctl_limit_c, Some(95.0));
    assert_eq!(snap_208.tctl_value_c, Some(62.5));
    assert_eq!(snap_208.vddcr_soc_v, Some(1.20));
    assert_eq!(snap_208.vddcr_misc_v, Some(1.10));
    assert_eq!(snap_208.fclk_mhz, Some(2000.0));
    assert_eq!(snap_208.uclk_mhz, Some(3000.0));
    assert_eq!(snap_208.mclk_mhz, Some(3000.0));
    assert_eq!(snap_208.cldo_vddp_v, Some(1.00));

    // Dragon Range FL1 mobile 0x0054_0208 (e.g. Ryzen 9 8940HX #44) populates STAPM, Slow, APU Slow.
    write_f32(&mut r208, 0x000, 100.0);
    write_f32(&mut r208, 0x004, 24.5);
    write_f32(&mut r208, 0x010, 115.0);
    write_f32(&mut r208, 0x014, 23.0);
    write_f32(&mut r208, 0x018, 45.0);
    write_f32(&mut r208, 0x01C, 12.0);
    let snap_dr = decode_pm_table(Codename::Raphael, 0x0054_0208, &r208).unwrap();
    assert_eq!(snap_dr.stapm_limit_w, Some(100.0));
    assert_eq!(snap_dr.stapm_value_w, Some(24.5));
    assert_eq!(snap_dr.ppt_limit_w, Some(230.0));
    assert_eq!(snap_dr.slow_limit_w, Some(115.0));
    assert_eq!(snap_dr.slow_value_w, Some(23.0));
    assert_eq!(snap_dr.apu_slow_limit_w, Some(45.0));
    assert_eq!(snap_dr.apu_slow_value_w, Some(12.0));
    assert!(snap_dr.has_apu_telemetry());

    // Early 0x0054_0002 (EDC @ 0x0DC/0x0E0) and 0x0054_0000 (PPT 0x000/0x004, TDC 0x008/0x00C, EDC 0x0A8/0x0AC)
    let mut r002 = vec![0u8; 0x87C];
    write_f32(&mut r002, 0x0DC, 200.0);
    write_f32(&mut r002, 0x0E0, 65.0);
    let snap_002 = decode_pm_table(Codename::Raphael, 0x0054_0002, &r002).unwrap();
    assert_eq!(snap_002.edc_limit_a, Some(200.0));
    assert_eq!(snap_002.edc_value_a, Some(65.0));

    let mut r000 = vec![0u8; 0x828];
    write_f32(&mut r000, 0x000, 142.0);
    write_f32(&mut r000, 0x004, 50.0);
    write_f32(&mut r000, 0x008, 95.0);
    write_f32(&mut r000, 0x00C, 30.0);
    write_f32(&mut r000, 0x0A8, 160.0);
    write_f32(&mut r000, 0x0AC, 42.0);
    let snap_000 = decode_pm_table(Codename::Raphael, 0x0054_0000, &r000).unwrap();
    assert_eq!(snap_000.ppt_limit_w, Some(142.0));
    assert_eq!(snap_000.ppt_value_w, Some(50.0));
    assert_eq!(snap_000.tdc_limit_a, Some(95.0));
    assert_eq!(snap_000.tdc_value_a, Some(30.0));
    assert_eq!(snap_000.edc_limit_a, Some(160.0));
    assert_eq!(snap_000.edc_value_a, Some(42.0));
    assert_eq!(snap_000.tctl_limit_c, None);
    assert_eq!(snap_000.tctl_value_c, None);

    // Unverified 0x0054_0106 (not in ryzen_smu/ZenStates-Core) is refused
    assert!(matches!(
        decode_pm_table(Codename::Raphael, 0x0054_0106, &r208),
        Err(Error::UnsupportedPmTable {
            version: 0x0054_0106,
            ..
        })
    ));
}

#[test]
fn decodes_cezanne_0x00400005_5800h_pm_table() {
    // Synthetic 2372-byte (0x944) PM table populated with real float values
    // captured from AMD Ryzen 7 5800H (Lenovo Legion 5, GitHub issue #4, SMU 64.72.0).
    let mut raw = vec![0u8; 0x944];
    write_f32(&mut raw, 0x000, 80.0); // STAPM limit
    write_f32(&mut raw, 0x004, 7.1); // STAPM value
    write_f32(&mut raw, 0x008, 87.8); // Fast PPT limit
    write_f32(&mut raw, 0x00C, 10.2); // Fast PPT value
    write_f32(&mut raw, 0x010, 87.8); // Slow PPT limit
    write_f32(&mut raw, 0x014, 12.9); // Slow PPT value
    write_f32(&mut raw, 0x018, 54.0); // APU Slow limit
    write_f32(&mut raw, 0x01C, 15.7); // APU Slow value
    write_f32(&mut raw, 0x020, 58.0); // VDD TDC limit
    write_f32(&mut raw, 0x024, 6.9); // VDD TDC value
    write_f32(&mut raw, 0x028, 15.0); // SoC TDC limit
    write_f32(&mut raw, 0x02C, 2.9); // SoC TDC value
    write_f32(&mut raw, 0x030, 110.0); // VDD EDC limit
    write_f32(&mut raw, 0x034, 85.4); // VDD EDC value
    write_f32(&mut raw, 0x038, 20.0); // SoC EDC limit
    write_f32(&mut raw, 0x03C, 0.0); // SoC EDC value
    write_f32(&mut raw, 0x040, 100.0); // Tctl limit
    write_f32(&mut raw, 0x044, 44.5); // Tctl value
    write_f32(&mut raw, 0x048, 100.0); // APU Skin limit
    write_f32(&mut raw, 0x04C, 43.6); // APU Skin value
    write_f32(&mut raw, 0x050, 100.0); // dGPU Skin limit
    write_f32(&mut raw, 0x054, 43.4); // dGPU Skin value
    write_f32(&mut raw, 0x19C, 0.938); // VDDCR_SOC
    write_f32(&mut raw, 0x664, 1575.0); // FCLK
    write_f32(&mut raw, 0x668, 1575.0); // UCLK
    write_f32(&mut raw, 0x66C, 1583.0); // MCLK

    let snap = decode_pm_table(Codename::Cezanne, 0x0040_0005, &raw).unwrap();
    assert_eq!(snap.codename, Codename::Cezanne);
    assert_eq!(snap.table_version, 0x0040_0005);
    assert_eq!(snap.table_size, 2372);
    assert_eq!(snap.stapm_limit_w, Some(80.0));
    assert_eq!(snap.stapm_value_w, Some(7.1));
    assert_eq!(snap.ppt_limit_w, Some(87.8));
    assert_eq!(snap.ppt_value_w, Some(10.2));
    assert_eq!(snap.slow_limit_w, Some(87.8));
    assert_eq!(snap.slow_value_w, Some(12.9));
    assert_eq!(snap.apu_slow_limit_w, Some(54.0));
    assert_eq!(snap.apu_slow_value_w, Some(15.7));
    assert_eq!(snap.tdc_limit_a, Some(58.0));
    assert_eq!(snap.tdc_value_a, Some(6.9));
    assert_eq!(snap.tdc_soc_limit_a, Some(15.0));
    assert_eq!(snap.tdc_soc_value_a, Some(2.9));
    assert_eq!(snap.edc_limit_a, Some(110.0));
    assert_eq!(snap.edc_value_a, Some(85.4));
    assert_eq!(snap.edc_soc_limit_a, Some(20.0));
    assert_eq!(snap.edc_soc_value_a, Some(0.0));
    assert_eq!(snap.tctl_limit_c, Some(100.0));
    assert_eq!(snap.tctl_value_c, Some(44.5));
    assert_eq!(snap.apu_skin_temp_limit_c, Some(100.0));
    assert_eq!(snap.apu_skin_temp_value_c, Some(43.6));
    assert_eq!(snap.dgpu_skin_temp_limit_c, Some(100.0));
    assert_eq!(snap.dgpu_skin_temp_value_c, Some(43.4));
    assert_eq!(snap.vddcr_soc_v, Some(0.938));
    assert_eq!(snap.fclk_mhz, Some(1575.0));
    assert_eq!(snap.uclk_mhz, Some(1575.0));
    assert_eq!(snap.mclk_mhz, Some(1583.0));
}

#[test]
fn decodes_granite_ridge_0x00620205_9950x3d_pm_table() {
    // Synthetic 2452-byte (0x994) PM table populated with real float values
    // captured from AMD Ryzen 9 9950X3D (2-CCD Granite Ridge, GitHub issue #6, SMU 98.84.0).
    let mut raw = vec![0u8; 0x994];
    write_f32(&mut raw, 0x008, 200.0); // PPT limit
    write_f32(&mut raw, 0x00C, 39.103); // PPT value
    write_f32(&mut raw, 0x020, 160.0); // VDD TDC limit
    write_f32(&mut raw, 0x024, 6.218); // VDD TDC value
    write_f32(&mut raw, 0x028, 95.0); // Tctl limit
    write_f32(&mut raw, 0x02C, 45.028); // Tctl value
    write_f32(&mut raw, 0x0D8, 1.250); // VDDCR_SOC
    write_f32(&mut raw, 0x0EC, 1.099); // VDDCR_MISC
    write_f32(&mut raw, 0x0FC, 225.0); // VDD EDC limit
    write_f32(&mut raw, 0x100, 96.0); // VDD EDC value
    write_f32(&mut raw, 0x11C, 2000.0); // FCLK
    write_f32(&mut raw, 0x12C, 3000.0); // UCLK
    write_f32(&mut raw, 0x13C, 3000.0); // MCLK
    write_f32(&mut raw, 0x40C, 1.048); // CLDO_VDDG_IOD
    write_f32(&mut raw, 0x414, 1.048); // CLDO_VDDG_CCD
    write_f32(&mut raw, 0x434, 0.900); // CLDO_VDDP

    let snap = decode_pm_table(Codename::GraniteRidge, 0x0062_0205, &raw).unwrap();
    assert_eq!(snap.codename, Codename::GraniteRidge);
    assert_eq!(snap.table_version, 0x0062_0205);
    assert_eq!(snap.table_size, 2452);
    assert_eq!(snap.ppt_limit_w, Some(200.0));
    assert_eq!(snap.ppt_value_w, Some(39.103));
    assert_eq!(snap.tdc_limit_a, Some(160.0));
    assert_eq!(snap.tdc_value_a, Some(6.218));
    assert_eq!(snap.tctl_limit_c, Some(95.0));
    assert_eq!(snap.tctl_value_c, Some(45.028));
    assert_eq!(snap.edc_limit_a, Some(225.0));
    assert_eq!(snap.edc_value_a, Some(96.0));
    assert_eq!(snap.vddcr_soc_v, Some(1.250));
    assert_eq!(snap.vddcr_misc_v, Some(1.099));
    assert_eq!(snap.fclk_mhz, Some(2000.0));
    assert_eq!(snap.uclk_mhz, Some(3000.0));
    assert_eq!(snap.mclk_mhz, Some(3000.0));
    assert_eq!(snap.cldo_vddg_iod_v, Some(1.048));
    assert_eq!(snap.cldo_vddg_ccd_v, Some(1.048));
    assert_eq!(snap.cldo_vddp_v, Some(0.900));
}

#[test]
fn decodes_raven_ridge2_0x6ac_3400g_unversioned_pm_table() {
    // Synthetic 1708-byte (0x6AC) PM table populated with real float values
    // captured from AMD Ryzen 5 PRO 3400G (GitHub issue #9, SMU 4.30.87.0,
    // `ryzen_smu` codename RavenRidge2 with absent `pm_table_version` sysfs file).
    let mut raw = vec![0u8; RAVEN_PICASSO_FIXED_TABLE_SIZE];
    write_f32(&mut raw, 0x000, 65.000); // STAPM limit
    write_f32(&mut raw, 0x004, 0.569); // STAPM value
    write_f32(&mut raw, 0x008, 88.000); // Fast PPT limit
    write_f32(&mut raw, 0x00C, 0.577); // Fast PPT value
    write_f32(&mut raw, 0x010, 88.000); // Slow PPT limit
    write_f32(&mut raw, 0x014, 0.565); // Slow PPT value
    write_f32(&mut raw, 0x018, 65.000); // VDD TDC limit
    write_f32(&mut raw, 0x01C, 0.045); // VDD TDC value
    write_f32(&mut raw, 0x020, 50.000); // SoC TDC limit
    write_f32(&mut raw, 0x024, 0.261); // SoC TDC value
    write_f32(&mut raw, 0x028, 95.000); // VDD EDC limit
    write_f32(&mut raw, 0x02C, 76.434); // VDD EDC value
    write_f32(&mut raw, 0x034, 75.000); // SoC EDC limit
    write_f32(&mut raw, 0x038, 11.932); // SoC EDC value
    write_f32(&mut raw, 0x058, 95.000); // Tctl limit
                                        // Uncalibrated / unverified values from issue #9 dump — must stay None.
    write_f32(&mut raw, 0x05C, 4.079);
    write_f32(&mut raw, 0x0F0, 0.900);
    write_f32(&mut raw, 0x104, 0.127);
    write_f32(&mut raw, 0x298, 465.258);

    let mut transport = MockTransport::granite_ridge_9700x();
    transport.info.codename_id = Codename::RavenRidge2 as u32;
    transport.info.smu_version = "4.30.87.0".into();
    transport.info.pm_table_version = None;
    transport.info.pm_table_size = Some(raw.len());
    transport.set_pm_table(raw.clone());

    let hw = HardwareContext {
        driver: transport.read_info().unwrap(),
        codename: Codename::RavenRidge2,
        cpuid: None,
        topology: CpuTopology::synthetic(1, 4, 2),
        capabilities: capabilities_for(Codename::RavenRidge2).unwrap(),
    };

    let snap = read_telemetry(&transport, &hw).unwrap();
    assert_eq!(snap.codename, Codename::RavenRidge2);
    assert_eq!(snap.table_version, RAVEN_PICASSO_UNVERSIONED);
    assert_eq!(snap.table_size, 1708);
    assert_eq!(snap.stapm_limit_w, Some(65.000));
    assert_eq!(snap.stapm_value_w, Some(0.569));
    assert_eq!(snap.ppt_limit_w, Some(88.000));
    assert_eq!(snap.ppt_value_w, Some(0.577));
    assert_eq!(snap.slow_limit_w, Some(88.000));
    assert_eq!(snap.slow_value_w, Some(0.565));
    assert_eq!(snap.tdc_limit_a, Some(65.000));
    assert_eq!(snap.tdc_value_a, Some(0.045));
    assert_eq!(snap.tdc_soc_limit_a, Some(50.000));
    assert_eq!(snap.tdc_soc_value_a, Some(0.261));
    assert_eq!(snap.edc_limit_a, Some(95.000));
    assert_eq!(snap.edc_value_a, Some(76.434));
    assert_eq!(snap.edc_soc_limit_a, Some(75.000));
    assert_eq!(snap.edc_soc_value_a, Some(11.932));
    assert_eq!(snap.tctl_limit_c, Some(95.000));
    assert_eq!(snap.tctl_value_c, None);
    assert_eq!(snap.apu_slow_limit_w, None);
    assert_eq!(snap.fclk_mhz, None);
    assert_eq!(snap.vddcr_soc_v, None);
    assert_eq!(snap.cldo_vddp_v, None);

    // Wrong size without pm_table_version is still refused
    assert_eq!(
        resolve_table_version(Codename::RavenRidge2, None, 0x608),
        None
    );
    // Unversioned 0x6AC on unrelated codenames (e.g. Dali / GraniteRidge) is refused
    assert_eq!(resolve_table_version(Codename::Dali, None, 0x6AC), None);
    assert_eq!(
        resolve_table_version(Codename::GraniteRidge, None, 0x6AC),
        None
    );
    assert!(matches!(
        decode_pm_table(Codename::Dali, RAVEN_PICASSO_UNVERSIONED, &raw),
        Err(Error::UnsupportedPmTable { .. })
    ));
}

#[test]
fn vermeer_and_matisse_edc_scales_by_c0_residency_and_floors_at_tdc() {
    // Reproduces GitHub issue #11 (Ryzen 9 5950X, 0x0038_0805, 0x8F0 bytes):
    // raw 0x024 = 129.88 A while TDC = 30.09 A and AVG_CORE_COUNT = 1.136 / 16.
    let mut raw = vec![0u8; 0x8F0];
    write_f32(&mut raw, 0x008, 95.0);
    write_f32(&mut raw, 0x00C, 30.09);
    write_f32(&mut raw, 0x020, 140.0);
    write_f32(&mut raw, 0x024, 129.88);
    write_f32(&mut raw, 0x248, 1.136); // AVG_CORE_COUNT fallback

    let light = decode_pm_table(Codename::Vermeer, 0x0038_0805, &raw).unwrap();
    assert_eq!(light.edc_limit_a, Some(140.0));
    // 129.88 * (1.136 / 16) = 9.22 A -> floored to TDC 30.09 A
    assert!((light.edc_value_a.unwrap() - 30.09).abs() < 0.01);

    // Half-loaded 16-core 5950X (8 cores @ 100% C0, raw EDC 140 A, TDC 55 A -> 70 A)
    write_f32(&mut raw, 0x00C, 55.0);
    write_f32(&mut raw, 0x024, 140.0);
    for core in 0..8 {
        write_f32(&mut raw, 0x470 + core * 4, 100.0);
    }
    let half = decode_pm_table(Codename::Vermeer, 0x0038_0805, &raw).unwrap();
    assert!((half.edc_value_a.unwrap() - 70.0).abs() < 0.01);

    // 12-core 5900X on 16-slot 0x0038_0805: 12 active cores @ 100% C0 should scale to 100% (140 A)
    for core in 0..12 {
        write_f32(&mut raw, 0x470 + core * 4, 100.0);
    }
    let mut transport = MockTransport::granite_ridge_9700x();
    transport.info.codename_id = Codename::Vermeer as u32;
    transport.info.pm_table_version = Some(0x0038_0805);
    transport.info.pm_table_size = Some(raw.len());
    transport.set_pm_table(raw);
    let hw_5900x = HardwareContext {
        driver: transport.read_info().unwrap(),
        codename: Codename::Vermeer,
        cpuid: None,
        topology: CpuTopology::synthetic(2, 6, 2), // 12 physical cores
        capabilities: capabilities_for(Codename::Vermeer).unwrap(),
    };
    let full_12c = read_telemetry(&transport, &hw_5900x).unwrap();
    assert!((full_12c.edc_value_a.unwrap() - 140.0).abs() < 0.01);

    // 8-core Vermeer 0x0038_0905 (5800X3D live reference: EDC 76.79 A, TDC 8.04 A, AVG 1.195 -> 11.47 A)
    let mut raw_8c = vec![0u8; 0x5D0];
    write_f32(&mut raw_8c, 0x00C, 8.04);
    write_f32(&mut raw_8c, 0x020, 140.0);
    write_f32(&mut raw_8c, 0x024, 76.79);
    write_f32(&mut raw_8c, 0x248, 1.195);
    let snap_8c = decode_pm_table(Codename::Vermeer, 0x0038_0905, &raw_8c).unwrap();
    assert!((snap_8c.edc_value_a.unwrap() - (76.79 * 1.195 / 8.0)).abs() < 0.05);
}

#[test]
fn dump_raw_pm_table_writes_file() {
    let transport = MockTransport::granite_ridge_9700x();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("pm_table.bin");
    let n = dump_raw_pm_table(&transport, &out).unwrap();
    assert_eq!(n, 0x724);
    assert_eq!(std::fs::read(&out).unwrap().len(), 0x724);
}

#[test]
fn dump_raw_pm_table_keeps_previous_file_on_a_size_mismatch() {
    use std::{fs, io::ErrorKind};

    let transport = MockTransport::granite_ridge_9700x();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("pm_table.bin");
    dump_raw_pm_table(&transport, &out).unwrap();
    let previous = fs::read(&out).unwrap();
    let expected = previous.len();
    for (size, kind) in [
        (expected - 1, ErrorKind::UnexpectedEof),
        (0, ErrorKind::UnexpectedEof),
        (expected + 1, ErrorKind::InvalidData),
    ] {
        transport.set_pm_table(vec![0x2a; size]);
        let error = dump_raw_pm_table(&transport, &out).unwrap_err();
        assert!(matches!(error, Error::Io { source, .. } if source.kind() == kind));
        assert_eq!(fs::read(&out).unwrap(), previous);
    }
}

#[test]
fn dump_raw_pm_table_preserves_unknown_layouts_and_output_aliases() {
    use std::{
        fs,
        os::unix::fs::{symlink, PermissionsExt},
    };

    let mut transport = MockTransport::granite_ridge_9700x();
    transport.info.pm_table_version = Some(0xdead_beef);
    // Private from the start so the output can't be swapped for a symlink before the chmod.
    let dir = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let out = dir.path().join("pm_table.bin");
    let alias = dir.path().join("alias.bin");
    fs::write(&out, b"previous").unwrap();
    fs::set_permissions(&out, fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&out, &alias).unwrap();

    for reported in [Some(17), Some(0), None] {
        let raw = vec![0x2a; 17];
        transport.info.pm_table_size = reported;
        transport.set_pm_table(raw.clone());
        assert_eq!(dump_raw_pm_table(&transport, &alias).unwrap(), raw.len());
        assert_eq!(fs::read(&out).unwrap(), raw);
    }
    assert!(fs::symlink_metadata(&alias)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(
        fs::metadata(&out).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn dump_raw_pm_table_reports_output_write_errors() {
    use std::fs;

    let transport = MockTransport::granite_ridge_9700x();
    let directory_sink = tempfile::tempdir().unwrap();
    let previous = directory_sink.path().join("kept");
    fs::write(&previous, b"previous").unwrap();

    let error = dump_raw_pm_table(&transport, directory_sink.path()).unwrap_err();
    assert!(
        matches!(error, Error::Io { source, .. } if source.raw_os_error() == Some(libc::EISDIR))
    );
    assert_eq!(fs::read(previous).unwrap(), b"previous");
}

#[test]
fn idle_vermeer_floors_edc_at_tdc() {
    let mut raw = vec![0; 0x8f0];
    write_f32(&mut raw, 0x00c, 12.0);
    write_f32(&mut raw, 0x024, 125.0);
    let snapshot = decode_pm_table(Codename::Vermeer, 0x0038_0805, &raw).unwrap();
    assert_eq!(snapshot.edc_value_a, Some(12.0));
}

#[test]
fn shimada_peak_0x00730c04_decodes_verified_telemetry_and_omits_vddg_edc() {
    // Reproduces Threadripper PRO 9995WX live load snapshot (GitHub issue #23, 0x00730C04, 0x23A4 B).
    let mut raw = vec![0u8; 0x23A4];
    write_f32(&mut raw, 0x000, 350.0); // PPT limit
    write_f32(&mut raw, 0x004, 863.0); // PPT value (matches RAPL 863 W)
    write_f32(&mut raw, 0x008, 175.0); // Core rail 0 TDC limit
    write_f32(&mut raw, 0x00C, 287.0); // Core rail 0 TDC value
    write_f32(&mut raw, 0x018, 95.0); // Tctl limit
    write_f32(&mut raw, 0x01C, 50.6); // Flat slot — must NOT be read as Tctl
    write_f32(&mut raw, 0x05C, 47.0); // Die temp (matches BMC ~46°C)
    write_f32(&mut raw, 0x1A4, 0.936); // VDDCR_SOC
    write_f32(&mut raw, 0x1B8, 1.096); // VDDCR_MISC
    write_f32(&mut raw, 0x1C8, 0.0); // Untested EDC candidate
    write_f32(&mut raw, 0x1CC, 301.0); // Untested EDC candidate
    write_f32(&mut raw, 0x20C, 2167.0); // FCLK
    write_f32(&mut raw, 0x21C, 1600.0); // UCLK
    write_f32(&mut raw, 0x22C, 3200.0); // MCLK
    write_f32(&mut raw, 0x5CC, 1.150); // CLDO_VDDP
                                       // Per-core power array indices 56/58 (ZenStates-Core VDDG offsets): must stay None.
    write_f32(&mut raw, 0x714, 0.3);
    write_f32(&mut raw, 0x71C, 0.3);

    // Requires chunked bin_attribute limit (>4096 B) from ryzen_smu >= 0.2.0
    assert!(matches!(
        decode_pm_table(Codename::ShimadaPeak, 0x0073_0C04, &raw),
        Err(Error::PmTableTooLarge { size: 0x23A4 })
    ));

    let snap = decode_pm_table_with_limit(
        Codename::ShimadaPeak,
        0x0073_0C04,
        &raw,
        MAX_SAFE_PM_TABLE_SIZE_BIN,
    )
    .unwrap();
    assert_eq!(snap.ppt_limit_w, Some(350.0));
    assert_eq!(snap.ppt_value_w, Some(863.0));
    assert_eq!(snap.tdc_limit_a, Some(175.0));
    assert_eq!(snap.tdc_value_a, Some(287.0));
    assert_eq!(snap.tctl_limit_c, Some(95.0));
    assert_eq!(snap.tctl_value_c, Some(47.0));
    assert_eq!(snap.edc_limit_a, None);
    assert_eq!(snap.edc_value_a, None);
    assert_eq!(snap.vddcr_soc_v, Some(0.936));
    assert_eq!(snap.vddcr_misc_v, Some(1.096));
    assert_eq!(snap.fclk_mhz, Some(2167.0));
    assert_eq!(snap.uclk_mhz, Some(1600.0));
    assert_eq!(snap.mclk_mhz, Some(3200.0));
    assert_eq!(snap.cldo_vddp_v, Some(1.150));
    assert_eq!(snap.cldo_vddg_iod_v, None);
    assert_eq!(snap.cldo_vddg_ccd_v, None);

    // End-to-end read_telemetry with ryzen_smu 0.3.0 accepts the 9124-byte table
    let mut transport = MockTransport::granite_ridge_9700x();
    transport.info.drv_version = "0.3.0".into();
    transport.info.codename_id = Codename::ShimadaPeak as u32;
    transport.info.pm_table_version = Some(0x0073_0C04);
    transport.info.pm_table_size = Some(raw.len());
    transport.set_pm_table(raw);
    let hw = HardwareContext {
        driver: transport.read_info().unwrap(),
        codename: Codename::ShimadaPeak,
        cpuid: None,
        topology: CpuTopology::synthetic(12, 8, 2),
        capabilities: capabilities_for(Codename::ShimadaPeak).unwrap(),
    };
    let live = read_telemetry(&transport, &hw).unwrap();
    assert_eq!(live.ppt_value_w, Some(863.0));
    assert_eq!(live.tctl_value_c, Some(47.0));
}

#[test]
fn shimada_peak_0x00730c04_real_hardware_fixtures_decode_header_and_96_cores() {
    // Real MIT-licensed 9,124-byte PM table captures from Threadripper PRO 9995WX
    // (12 CCDs / 96 cores, SMU 115.46.0, GitHub issue #23).
    const IDLE: &[u8] = include_bytes!("fixtures/shimada_peak_0x00730C04_idle.bin");
    const LOAD: &[u8] = include_bytes!("fixtures/shimada_peak_0x00730C04_load.bin");
    assert_eq!(IDLE.len(), 0x23A4);
    assert_eq!(LOAD.len(), 0x23A4);

    let decode_fixture = |bytes: &[u8]| {
        let mut transport = MockTransport::granite_ridge_9700x();
        transport.info.drv_version = "0.3.0".into();
        transport.info.codename_id = Codename::ShimadaPeak as u32;
        transport.info.pm_table_version = Some(0x0073_0C04);
        transport.info.pm_table_size = Some(bytes.len());
        transport.set_pm_table(bytes.to_vec());
        let hw = HardwareContext {
            driver: transport.read_info().unwrap(),
            codename: Codename::ShimadaPeak,
            cpuid: None,
            topology: CpuTopology::synthetic(12, 8, 2),
            capabilities: capabilities_for(Codename::ShimadaPeak).unwrap(),
        };
        read_telemetry_with_cores(&transport, &hw, true).unwrap()
    };

    let (idle, idle_cores) = decode_fixture(IDLE);
    assert_eq!(idle.ppt_limit_w, Some(350.0));
    assert!((idle.ppt_value_w.unwrap() - 176.987_03).abs() < 1e-3);
    assert_eq!(idle.tdc_limit_a, Some(175.0));
    assert!((idle.tdc_value_a.unwrap() - 26.473_787).abs() < 1e-3);
    assert_eq!(idle.tctl_limit_c, Some(95.0));
    assert!((idle.tctl_value_c.unwrap() - 25.238_33).abs() < 1e-3);
    assert!((idle.vddcr_soc_v.unwrap() - 0.936_368_35).abs() < 1e-4);
    assert!((idle.vddcr_misc_v.unwrap() - 1.095_740_4).abs() < 1e-4);
    assert!((idle.fclk_mhz.unwrap() - 2_166.999_5).abs() < 1e-2);
    assert_eq!(idle.uclk_mhz, Some(1600.0));
    assert_eq!(idle.mclk_mhz, Some(3200.0));
    assert!((idle.cldo_vddp_v.unwrap() - 1.15).abs() < 1e-3);
    assert_eq!(idle.edc_limit_a, None);
    assert_eq!(idle.edc_value_a, None);
    assert_eq!(idle.cldo_vddg_iod_v, None);
    assert_eq!(idle.cldo_vddg_ccd_v, None);
    assert_eq!(idle_cores.len(), 96);
    assert!(idle_cores.iter().all(|c| {
        c.voltage_v.is_none()
            && c.power_w.is_none()
            && c.c0_percent.is_some_and(|v| (0.0..=5.0).contains(&v))
            && c.temperature_c.is_some_and(|t| (10.0..=20.0).contains(&t))
    }));

    let (load, load_cores) = decode_fixture(LOAD);
    assert_eq!(load.ppt_limit_w, Some(350.0));
    assert!((load.ppt_value_w.unwrap() - 863.767_5).abs() < 1e-2);
    assert_eq!(load.tdc_limit_a, Some(175.0));
    assert!((load.tdc_value_a.unwrap() - 286.921_5).abs() < 1e-2);
    assert_eq!(load.tctl_limit_c, Some(95.0));
    assert!((load.tctl_value_c.unwrap() - 46.879_79).abs() < 1e-3);
    assert_eq!(load_cores.len(), 96);
    // BIOS ratios on capture: CCD0 = 4.5 GHz, CCD1 = 4.3 GHz, CCD2..11 = 4.4 GHz
    assert_eq!(load_cores[0].clock_mhz, Some(4500.0));
    assert!((load_cores[8].clock_mhz.unwrap() - 4300.0).abs() < 0.1);
    assert!((load_cores[95].clock_mhz.unwrap() - 4400.0).abs() < 0.1);
    assert!(load_cores.iter().all(|c| {
        c.voltage_v.is_none()
            && c.power_w.is_none()
            && c.c0_percent.is_some_and(|v| v >= 99.99)
            && c.effective_clock_mhz
                .is_some_and(|f| (4290.0..=4520.0).contains(&f))
            && c.temperature_c.is_some_and(|t| (35.0..=48.0).contains(&t))
    }));
}

#[test]
fn cyan_skillfish_bc250_real_gpu_metrics_v2_2_capture_decodes_telemetry_and_cores() {
    // Real 128-byte amdgpu gpu_metrics v2.2 capture from AMD BC-250
    // (Cyan Skillfish, BIOS P3.00, SMU 88.6.0, GitHub issue #36).
    const BC250_GPU_METRICS_V2_2: [u8; 128] = [
        0x80, 0x00, 0x02, 0x02, 0xf3, 0x16, 0x89, 0x17, 0xe0, 0x15, 0x37, 0x14, 0xcd, 0x14, 0xd3,
        0x13, 0xa1, 0x13, 0x56, 0x13, 0xff, 0xff, 0xff, 0xff, 0xff, 0x14, 0xba, 0x13, 0x00, 0x00,
        0xff, 0xff, 0xc6, 0x22, 0x34, 0xa2, 0xca, 0x00, 0x00, 0x00, 0x90, 0x9b, 0xff, 0xff, 0xf3,
        0x03, 0x93, 0x33, 0x3a, 0x00, 0x03, 0x00, 0x03, 0x00, 0x03, 0x00, 0x03, 0x00, 0x03, 0x00,
        0xff, 0xff, 0xff, 0xff, 0x97, 0x04, 0xe6, 0x04, 0xc2, 0x01, 0xc2, 0x01, 0x00, 0x00, 0x57,
        0x04, 0x97, 0x04, 0xe6, 0x04, 0xc2, 0x01, 0xc2, 0x01, 0x00, 0x00, 0x57, 0x04, 0x40, 0x06,
        0xd8, 0x03, 0xd8, 0x03, 0x20, 0x03, 0x20, 0x03, 0x20, 0x03, 0xff, 0xff, 0xff, 0xff, 0x40,
        0x06, 0x20, 0x03, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    ];

    let gm = crate::debug::parse_gpu_metrics_bytes(
        "card0",
        "/sys/class/drm/card0/device/gpu_metrics",
        &BC250_GPU_METRICS_V2_2,
        false,
    )
    .expect("real BC-250 gpu_metrics v2.2 should parse");

    let apu = crate::hw::hwmon::AmdgpuApuTelemetry {
        gpu_metrics: Some(gm.clone()),
        k10temp_tctl_c: Some(60.6),
        amdgpu_ppt_w: Some(40.5),
        amdgpu_edge_c: Some(59.0),
        amdgpu_vddnb_v: Some(0.818),
        amdgpu_vddgfx_v: Some(0.693),
    };

    struct Bc250Transport(crate::hw::hwmon::AmdgpuApuTelemetry);
    impl SmuTransport for Bc250Transport {
        fn read_info(&self) -> Result<crate::transport::DriverSysfsInfo> {
            Ok(crate::transport::DriverSysfsInfo {
                drv_version: "0.3.4".into(),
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
        fn send_command(
            &self,
            _mailbox: crate::types::Mailbox,
            _opcode: u32,
            _args: crate::types::SmuArgs,
            _verify_rsp_smn_addr: Option<u32>,
        ) -> Result<crate::transport::MailboxResponse> {
            Err(Error::UnsupportedCapability {
                capability: "mailbox",
                codename: "Cyan Skillfish".into(),
            })
        }
        fn read_smn(&self, _addr: u32) -> Result<u32> {
            Ok(0)
        }
        fn read_amdgpu_apu_telemetry(&self) -> Option<crate::hw::hwmon::AmdgpuApuTelemetry> {
            Some(self.0.clone())
        }
    }

    let transport = Bc250Transport(apu.clone());
    let hw = HardwareContext {
        driver: transport.read_info().unwrap(),
        codename: Codename::CyanSkillfish,
        cpuid: None,
        topology: CpuTopology::synthetic(2, 3, 2),
        capabilities: capabilities_for(Codename::CyanSkillfish).unwrap(),
    };

    let (snap, cores) = read_telemetry_with_cores(&transport, &hw, true).unwrap();
    assert_eq!(snap.codename, Codename::CyanSkillfish);
    assert_eq!(snap.table_version, 0x0002_0002);
    assert_eq!(snap.table_size, 128);
    assert_eq!(snap.ppt_value_w, Some(40.5));
    assert_eq!(snap.tctl_value_c, Some(60.6));
    assert_eq!(snap.ccd_temps_c.get(&1), Some(&53.75));
    assert_eq!(snap.ccd_temps_c.get(&2), Some(&50.5));
    assert_eq!(snap.fclk_mhz, Some(450.0));
    assert_eq!(snap.uclk_mhz, Some(450.0));
    assert_eq!(snap.mclk_mhz, Some(450.0));
    assert_eq!(snap.vddcr_soc_v, Some(0.818));

    assert_eq!(cores.len(), 6);
    assert_eq!(cores[0].clock_mhz, Some(1600.0));
    assert_eq!(cores[0].temperature_c, Some(56.0));
    assert!((cores[0].power_w.unwrap() - 0.058).abs() < 1e-4);
    assert_eq!(cores[5].clock_mhz, Some(800.0));
    assert_eq!(cores[5].temperature_c, Some(49.5));
    assert!((cores[5].power_w.unwrap() - 0.003).abs() < 1e-4);

    // Without amdgpu hwmon PPT, falls back cleanly to gpu_metrics average_socket_power_mw (39.824 W)
    let fallback_apu = crate::hw::hwmon::AmdgpuApuTelemetry {
        gpu_metrics: Some(gm),
        ..Default::default()
    };
    let (fb_snap, _) = decode_cyan_skillfish_telemetry(&fallback_apu, 2, BTreeMap::new(), false);
    assert!((fb_snap.ppt_value_w.unwrap() - 39.824).abs() < 1e-3);
    assert_eq!(fb_snap.tctl_value_c, Some(60.25));
}

#[test]
fn vermeer_0x00380905_falls_back_to_actual_power_thermal_and_hwmon_tctl() {
    // Live Vermeer 5800X (0x00380905, SMU 56.78.0, MSI B450, issue #46) leaves
    // 0x000/0x004 (PPT) and 0x010/0x014 (THM) at 0.0 while 0x034/0x074 (PPT_ACTUAL /
    // SOCKET_POWER) and 0x044 (THM_ACTUAL) report live telemetry.
    let mut raw = vec![0u8; 0x5D0];
    write_f32(&mut raw, 0x008, 82.000); // TDC limit
    write_f32(&mut raw, 0x00C, 6.508); // TDC value
    write_f32(&mut raw, 0x020, 180.000); // EDC limit
    write_f32(&mut raw, 0x024, 89.207); // EDC raw
    write_f32(&mut raw, 0x034, 31.136); // PPT_ACTUAL
    write_f32(&mut raw, 0x044, 27.274); // THM_ACTUAL
    write_f32(&mut raw, 0x074, 31.136); // SOCKET_POWER
    write_f32(&mut raw, 0x0B4, 1.062); // VDDCR_SOC
    write_f32(&mut raw, 0x0C0, 1964.868); // FCLK
    write_f32(&mut raw, 0x0C8, 1964.868); // UCLK
    write_f32(&mut raw, 0x0CC, 1964.868); // MCLK
    write_f32(&mut raw, 0x248, 0.403); // AVG_CORE_COUNT

    let snap = decode_pm_table(Codename::Vermeer, 0x0038_0905, &raw).unwrap();
    assert_eq!(snap.ppt_limit_w, None);
    assert_eq!(snap.ppt_value_w, Some(31.136));
    assert_eq!(snap.tdc_limit_a, Some(82.0));
    assert_eq!(snap.tdc_value_a, Some(6.508));
    assert_eq!(snap.edc_limit_a, Some(180.0));
    assert_eq!(snap.tctl_limit_c, None);
    assert_eq!(snap.tctl_value_c, Some(27.274));
    assert_eq!(snap.fclk_mhz, Some(1964.868));
    assert_eq!(snap.vddcr_soc_v, Some(1.062));

    // When 0x034 PPT_ACTUAL is also 0.0, SOCKET_POWER (0x074) provides package power.
    write_f32(&mut raw, 0x034, 0.0);
    let snap2 = decode_pm_table(Codename::Vermeer, 0x0038_0905, &raw).unwrap();
    assert_eq!(snap2.ppt_value_w, Some(31.136));

    // When both 0x014 and 0x044 are 0.0, read_telemetry falls back to hwmon Tctl.
    write_f32(&mut raw, 0x044, 0.0);
    struct HwmonTctlTransport(Vec<u8>);
    impl SmuTransport for HwmonTctlTransport {
        fn read_info(&self) -> Result<crate::transport::DriverSysfsInfo> {
            Ok(crate::transport::DriverSysfsInfo {
                drv_version: "0.4.2".into(),
                smu_version: "56.78.0".into(),
                codename_id: Codename::Vermeer as u32,
                mp1_if_version: 2,
                has_rsmu: true,
                has_pm_table: true,
                pm_table_version: Some(0x0038_0905),
                pm_table_size: Some(0x5D0),
            })
        }
        fn read_pm_table(&self) -> Result<Vec<u8>> {
            Ok(self.0.clone())
        }
        fn send_command(
            &self,
            _m: crate::types::Mailbox,
            _op: u32,
            _a: crate::types::SmuArgs,
            _v: Option<u32>,
        ) -> Result<crate::transport::MailboxResponse> {
            unreachable!()
        }
        fn read_smn(&self, _addr: u32) -> Result<u32> {
            Ok(0)
        }
        fn read_tctl_temp_c(&self) -> Option<f32> {
            Some(42.5)
        }
    }
    let transport = HwmonTctlTransport(raw);
    let hw = HardwareContext {
        driver: transport.read_info().unwrap(),
        codename: Codename::Vermeer,
        cpuid: None,
        topology: CpuTopology::synthetic(1, 8, 2),
        capabilities: capabilities_for(Codename::Vermeer).unwrap(),
    };
    let live = read_telemetry(&transport, &hw).unwrap();
    assert_eq!(live.ppt_value_w, Some(31.136));
    assert_eq!(live.tctl_value_c, Some(42.5));
}

#[test]
fn chagall_0x00380005_decodes_limits_and_configured_fabric_clocks() {
    // Live Threadripper PRO 5995WX (8 CCDs / 64 cores, SMU 4.56.35.0, 0x0038_0005, 0x1BB0 bytes,
    // ASUS Pro WS WRX80E-SAGE SE WIFI II, DDR4-2933, issue #51), idle capture.
    // 0x1BB0 bytes is above the legacy 4096-byte cap, like Shimada Peak (`brauliobo/ryzen_smu >= 0.2.0`).
    let decode = |raw: &[u8]| {
        decode_pm_table_with_limit(
            Codename::Chagall,
            0x0038_0005,
            raw,
            MAX_SAFE_PM_TABLE_SIZE_BIN,
        )
        .unwrap()
    };
    let mut raw = vec![0u8; 0x1BB0];
    write_f32(&mut raw, 0x000, 280.0); // PPT limit
    write_f32(&mut raw, 0x004, 46.24);
    write_f32(&mut raw, 0x008, 240.0); // TDC limit
    write_f32(&mut raw, 0x00C, 2.60);
    write_f32(&mut raw, 0x010, 95.0); // THM limit
    write_f32(&mut raw, 0x014, 32.80);
    write_f32(&mut raw, 0x020, 300.0); // EDC limit
    write_f32(&mut raw, 0x024, 231.38); // raw, unscaled EDC at idle
    write_f32(&mut raw, 0x0B4, 0.96);
    // Residency-weighted averages: the fabric idles in a lower P-state on this platform.
    write_f32(&mut raw, 0x0C0, 1066.03); // FCLK  = 39.86% * 1467 + 60.14% * 800
    write_f32(&mut raw, 0x0C8, 945.73); // UCLK  = 39.86% * 1467 + 60.14% * 600
    write_f32(&mut raw, 0x0CC, 1306.63); // MEMCLK = 39.86% * 1467 + 60.14% * 1200
    write_f32(&mut raw, 0x118, 39.86); // fabric P-state residency [0]
    write_f32(&mut raw, 0x120, 60.14); // fabric P-state residency [2]
    for (i, mhz) in [1467.0, 1200.0, 800.0].into_iter().enumerate() {
        write_f32(&mut raw, 0x128 + i * 4, mhz); // FCLK per fabric P-state
    }
    for (i, mhz) in [1467.0, 1200.0, 600.0].into_iter().enumerate() {
        write_f32(&mut raw, 0x138 + i * 4, mhz); // UCLK per fabric P-state
    }
    for (i, mhz) in [1467.0, 1200.0, 1200.0].into_iter().enumerate() {
        write_f32(&mut raw, 0x148 + i * 4, mhz); // MEMCLK per fabric P-state
    }
    write_f32(&mut raw, 0x224, 0.90);
    write_f32(&mut raw, 0x228, 0.93);
    write_f32(&mut raw, 0x22C, 0.93);
    write_f32(&mut raw, 0x248, 0.11); // AVG_CORE_COUNT

    let idle = decode(&raw);
    assert_eq!(idle.ppt_limit_w, Some(280.0));
    assert_eq!(idle.ppt_value_w, Some(46.24));
    assert_eq!(idle.tdc_limit_a, Some(240.0));
    assert_eq!(idle.tctl_limit_c, Some(95.0));
    assert_eq!(idle.tctl_value_c, Some(32.80));
    assert_eq!(idle.edc_limit_a, Some(300.0));
    assert_eq!(idle.vddcr_soc_v, Some(0.96));
    assert_eq!(idle.cldo_vddp_v, Some(0.90));
    assert_eq!(idle.cldo_vddg_iod_v, Some(0.93));
    assert_eq!(idle.cldo_vddg_ccd_v, Some(0.93));
    // The configured (P-state 0) clocks, not the idle averages at 0x0C0/0x0C8/0x0CC.
    assert_eq!(idle.fclk_mhz, Some(1467.0));
    assert_eq!(idle.uclk_mhz, Some(1467.0));
    assert_eq!(idle.mclk_mhz, Some(1467.0));
    // 231.38 A * (0.11 / 64) = 0.40 A -> floored to TDC 2.60 A
    assert!((idle.edc_value_a.unwrap() - 2.60).abs() < 0.01);

    // Same machine under an all-core load: 64 cores at 100% C0 (CORE_C0 at 0x9B0), raw EDC 299.96 A.
    write_f32(&mut raw, 0x00C, 224.98);
    write_f32(&mut raw, 0x024, 299.96);
    for core in 0..64 {
        write_f32(&mut raw, 0x9B0 + core * 4, 100.0);
    }
    let loaded = decode(&raw);
    assert!((loaded.edc_value_a.unwrap() - 299.96).abs() < 0.01);

    // Half the cores busy scales to half the raw value.
    for core in 32..64 {
        write_f32(&mut raw, 0x9B0 + core * 4, 0.0);
    }
    write_f32(&mut raw, 0x00C, 100.0);
    let half = decode(&raw);
    assert!((half.edc_value_a.unwrap() - 149.98).abs() < 0.01);

    // Truncated buffers lacking AVG_CORE_COUNT / CORE_C0 must be rejected rather than
    // silently returning raw unscaled EDC.
    for truncated_len in [0x230usize, 0x1BAFusize] {
        assert!(
            decode_pm_table_with_limit(
                Codename::Chagall,
                0x0038_0005,
                &raw[..truncated_len],
                MAX_SAFE_PM_TABLE_SIZE_BIN,
            )
            .is_err(),
            "truncated Chagall 0x0038_0005 table of {truncated_len:#x} bytes must be rejected"
        );
    }
}
