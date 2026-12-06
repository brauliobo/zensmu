use super::*;

#[test]
fn granite_ridge_opcodes_match_zen5_spec() {
    let caps = capabilities_for(Codename::GraniteRidge).unwrap();
    assert_eq!(caps.get_co_per_core, Some(OpcodeSpec::rsmu(0xD5)));
    assert_eq!(
        caps.set_co_per_core,
        Some(DualOpcode::rsmu_then_mp1(0x06, 0x35))
    );
    assert_eq!(
        caps.set_co_all_cores,
        Some(DualOpcode::rsmu_then_mp1(0x07, 0x36))
    );
    assert_eq!(caps.get_curve_shaper, Some(OpcodeSpec::rsmu(0x84)));
    assert_eq!(caps.set_curve_shaper, Some(OpcodeSpec::rsmu(0xA6)));
    assert_eq!(caps.set_ppt, Some(DualOpcode::rsmu_then_mp1(0x56, 0x3E)));
    assert_eq!(caps.set_tdc, Some(DualOpcode::rsmu_then_mp1(0x57, 0x3C)));
    assert_eq!(caps.set_edc, Some(DualOpcode::rsmu_then_mp1(0x58, 0x3D)));
    assert_eq!(caps.set_tctl, Some(DualOpcode::rsmu_then_mp1(0x59, 0x3F)));
    assert_eq!(caps.rsp_addrs.rsmu_rsp, Some(0x03B1_0570));
}

#[test]
fn raphael_has_no_curve_shaper() {
    let caps = capabilities_for(Codename::Raphael).unwrap();
    assert!(caps.get_curve_shaper.is_none());
    assert!(caps.set_curve_shaper.is_none());
    assert_eq!(caps.get_co_per_core, Some(OpcodeSpec::rsmu(0xD5)));
}

#[test]
fn unknown_codename_returns_none() {
    assert!(capabilities_for(Codename::Undefined).is_none());
    assert!(capabilities_for(Codename::Naples).is_none());
}

#[test]
fn cezanne_and_extended_zen_profiles_have_verified_opcodes() {
    let cez = capabilities_for(Codename::Cezanne).unwrap();
    assert!(!cez.is_family_17h);
    assert_eq!(cez.rsp_addrs.rsmu_rsp, Some(0x03B1_0A80));
    assert_eq!(cez.rsp_addrs.mp1_rsp, Some(0x03B1_0564));
    assert_eq!(
        cez.set_co_per_core,
        Some(DualOpcode::mp1_then_rsmu(0x54, 0x52))
    );
    assert_eq!(
        cez.set_co_all_cores,
        Some(DualOpcode::mp1_then_rsmu(0x55, 0xB1))
    );
    assert_eq!(cez.get_co_per_core, Some(OpcodeSpec::rsmu(0xC3)));
    assert_eq!(cez.get_igpu_co, Some(OpcodeSpec::rsmu(0xC6)));
    assert_eq!(cez.set_igpu_co, Some(DualOpcode::rsmu_then_mp1(0x53, 0x64)));
    assert_eq!(cez.set_ppt, Some(DualOpcode::mp1_then_rsmu(0x15, 0x32)));
    assert_eq!(cez.set_tctl, Some(DualOpcode::mp1_then_rsmu(0x19, 0x37)));
    assert_eq!(
        cez.set_stapm_limit,
        Some(DualOpcode::mp1_then_rsmu(0x14, 0x31))
    );
    assert_eq!(
        cez.set_apu_skin_temp,
        Some(DualOpcode::mp1_then_rsmu(0x38, 0x91))
    );
    assert_eq!(
        cez.set_dgpu_skin_temp,
        Some(DualOpcode::mp1_then_rsmu(0x39, 0x92))
    );

    let vg = capabilities_for(Codename::VanGogh).unwrap();
    assert!(vg.is_family_17h);
    assert_eq!(vg.rsp_addrs.mp1_rsp, Some(0x03B1_0578));
    assert_eq!(vg.set_co_per_core, Some(DualOpcode::mp1_only(0x4B)));
    assert_eq!(vg.set_co_all_cores, Some(DualOpcode::mp1_only(0x4C)));

    let pic = capabilities_for(Codename::Picasso).unwrap();
    assert_eq!(
        pic.set_stapm_limit,
        Some(DualOpcode::mp1_then_rsmu(0x1A, 0x2E))
    );
    assert_eq!(
        pic.set_apu_slow_limit,
        Some(DualOpcode::mp1_then_rsmu(0x54, 0x75))
    );
    assert_eq!(pic.get_fmax, Some(OpcodeSpec::rsmu(0x86)));

    let pr = capabilities_for(Codename::PinnacleRidge).unwrap();
    assert_eq!(pr.rsp_addrs.rsmu_rsp, Some(0x03B1_0568));
    assert_eq!(pr.set_ppt, Some(DualOpcode::rsmu_only(0x64)));

    let cf = capabilities_for(Codename::Colfax).unwrap();
    assert_eq!(cf.set_tdc, Some(DualOpcode::rsmu_only(0x6B)));
    assert_eq!(cf.get_pbo_scalar, Some(OpcodeSpec::rsmu(0x70)));

    let sr = capabilities_for(Codename::SummitRidge).unwrap();
    assert_eq!(sr.set_ppt, Some(DualOpcode::rsmu_then_mp1(0x58, 0x31)));
    assert_eq!(sr.set_edc, Some(DualOpcode::mp1_only(0x2A)));
    assert_eq!(sr.get_sustained_power_thm, Some(OpcodeSpec::rsmu(0x5F)));
}

#[test]
fn sustained_power_and_thm_opcodes_match_platform_profiles() {
    assert_eq!(
        capabilities_for(Codename::SummitRidge)
            .unwrap()
            .get_sustained_power_thm,
        Some(OpcodeSpec::rsmu(0x5F))
    );
    assert_eq!(
        capabilities_for(Codename::ThreadRipper)
            .unwrap()
            .get_sustained_power_thm,
        Some(OpcodeSpec::rsmu(0x5F))
    );
    for codename in [
        Codename::Matisse,
        Codename::CastlePeak,
        Codename::Vermeer,
        Codename::Chagall,
        Codename::Raphael,
        Codename::StormPeak,
        Codename::GraniteRidge,
    ] {
        assert_eq!(
            capabilities_for(codename).unwrap().get_sustained_power_thm,
            Some(OpcodeSpec::mp1(0x23)),
            "{codename:?}"
        );
    }
    for codename in [
        Codename::RavenRidge,
        Codename::RavenRidge2,
        Codename::Dali,
        Codename::Picasso,
    ] {
        assert_eq!(
            capabilities_for(codename).unwrap().get_sustained_power_thm,
            Some(OpcodeSpec::mp1(0x43)),
            "{codename:?}"
        );
    }
    for codename in [Codename::Renoir, Codename::Lucienne, Codename::Cezanne] {
        assert_eq!(
            capabilities_for(codename).unwrap().get_sustained_power_thm,
            Some(OpcodeSpec::mp1(0x5B)),
            "{codename:?}"
        );
    }
    assert_eq!(
        capabilities_for(Codename::VanGogh)
            .unwrap()
            .get_sustained_power_thm,
        Some(OpcodeSpec::mp1(0x54))
    );
    for codename in [
        Codename::Phoenix,
        Codename::HawkPoint,
        Codename::Rembrandt,
        Codename::StrixPoint,
        Codename::StrixHalo,
    ] {
        assert_eq!(
            capabilities_for(codename).unwrap().get_sustained_power_thm,
            Some(OpcodeSpec::mp1(0x5F)),
            "{codename:?}"
        );
    }
    assert_eq!(
        capabilities_for(Codename::PinnacleRidge)
            .unwrap()
            .get_sustained_power_thm,
        None
    );
    assert_eq!(
        capabilities_for(Codename::Colfax)
            .unwrap()
            .get_sustained_power_thm,
        None
    );
}

#[test]
fn strix_point_and_strix_halo_profiles_match_zen5_apu_spec() {
    // Strix Point / Krackan Point (verified against Ryzen AI 7 450GE report, issue #10):
    // RSMU 0xAF returns bogus 600 across all cores so get_co_per_core is disabled;
    // CO writes prefer MP1 0x4C/0x4B with RSMU 0x5D/0x53 fallback.
    let sp = capabilities_for(Codename::StrixPoint).unwrap();
    assert!(!sp.is_family_17h);
    assert_eq!(sp.rsp_addrs.rsmu_rsp, Some(0x03B1_0A80));
    assert_eq!(sp.rsp_addrs.mp1_rsp, Some(0x03B1_0978));
    assert_eq!(
        sp.co_bounds,
        Some(CoBounds {
            min: -50,
            max: 50,
            soft_min: -35,
        })
    );
    assert_eq!(sp.get_co_per_core, None);
    assert_eq!(
        sp.set_co_per_core,
        Some(DualOpcode::mp1_then_rsmu(0x4B, 0x53))
    );
    assert_eq!(
        sp.set_co_all_cores,
        Some(DualOpcode::mp1_then_rsmu(0x4C, 0x5D))
    );
    assert_eq!(
        sp.set_apu_slow_limit,
        Some(DualOpcode::mp1_then_rsmu(0x23, 0x34))
    );
    assert_eq!(sp.get_igpu_co, Some(OpcodeSpec::rsmu(0x20)));
    assert_eq!(sp.set_igpu_co, Some(DualOpcode::rsmu_only(0x1F)));
    assert!(sp.get_curve_shaper.is_none());
    assert!(sp.set_curve_shaper.is_none());
    assert!(sp.set_stapm_limit.is_some());
    assert!(sp.set_apu_skin_temp.is_some());

    // Strix Halo (verified against Ryzen AI Max+ 395 reports, issues #1 & #2):
    // RSMU 0xAF returns bogus 525 across all cores so get_co_per_core is disabled;
    // CO writes prefer MP1 0x4C/0x4B with RSMU 0x5D/0x53 fallback.
    let sh = capabilities_for(Codename::StrixHalo).unwrap();
    assert!(!sh.is_family_17h);
    assert_eq!(sh.rsp_addrs.rsmu_rsp, Some(0x03B1_0A80));
    assert_eq!(sh.rsp_addrs.mp1_rsp, Some(0x03B1_0978));
    assert_eq!(
        sh.co_bounds,
        Some(CoBounds {
            min: -50,
            max: 50,
            soft_min: -35,
        })
    );
    assert_eq!(sh.get_co_per_core, None);
    assert_eq!(
        sh.set_co_per_core,
        Some(DualOpcode::mp1_then_rsmu(0x4B, 0x53))
    );
    assert_eq!(
        sh.set_co_all_cores,
        Some(DualOpcode::mp1_then_rsmu(0x4C, 0x5D))
    );
    assert_eq!(
        sh.set_apu_slow_limit,
        Some(DualOpcode::mp1_then_rsmu(0x23, 0x34))
    );
    assert_eq!(sh.get_igpu_co, Some(OpcodeSpec::rsmu(0x20)));
    assert_eq!(sh.set_igpu_co, Some(DualOpcode::rsmu_only(0x1F)));
    assert_eq!(sh.get_pbo_scalar, Some(OpcodeSpec::rsmu(0x0F)));
    assert_eq!(sh.get_fmax, Some(OpcodeSpec::rsmu(0x42)));
    assert_eq!(sh.get_fused_ppt, Some(OpcodeSpec::rsmu(0x11)));
    assert_eq!(sh.get_fused_vdd_tdc, Some(OpcodeSpec::rsmu(0x15)));
    assert_eq!(sh.get_sustained_power_thm, Some(OpcodeSpec::mp1(0x5F)));
    assert_eq!(sh.get_is_overclockable, Some(OpcodeSpec::rsmu(0x82)));
    assert_eq!(sh.get_perf_data, Some(OpcodeSpec::rsmu(0x0B)));
    assert!(sh.get_curve_shaper.is_none());
    assert!(sh.set_curve_shaper.is_none());
    assert!(sh.set_stapm_limit.is_some());
    assert!(sh.set_apu_skin_temp.is_some());

    // Shimada Peak (Threadripper 9000 / PRO 9000WX, RSMU-only, GitHub issue #23)
    let sm = capabilities_for(Codename::ShimadaPeak).unwrap();
    assert!(!sm.is_family_17h);
    assert_eq!(sm.rsp_addrs.rsmu_rsp, Some(0x03B1_0970));
    assert_eq!(sm.rsp_addrs.mp1_rsp, None);
    assert_eq!(
        sm.co_bounds,
        Some(CoBounds {
            min: -50,
            max: 50,
            soft_min: -35,
        })
    );
    assert_eq!(sm.test_message_rsmu, Some(OpcodeSpec::rsmu(0x01)));
    assert_eq!(sm.test_message_mp1, None);
    assert_eq!(sm.get_co_per_core, Some(OpcodeSpec::rsmu(0xA3)));
    assert_eq!(sm.set_co_per_core, Some(DualOpcode::rsmu_only(0x06)));
    assert_eq!(sm.set_co_all_cores, Some(DualOpcode::rsmu_only(0x07)));
    assert_eq!(sm.set_ppt, Some(DualOpcode::rsmu_only(0x56)));
    assert_eq!(sm.set_tdc, Some(DualOpcode::rsmu_only(0x57)));
    assert_eq!(sm.set_edc, Some(DualOpcode::rsmu_only(0x58)));
    assert_eq!(sm.set_tctl, Some(DualOpcode::rsmu_only(0x59)));
    assert_eq!(sm.get_pbo_scalar, Some(OpcodeSpec::rsmu(0x6D)));
    assert_eq!(sm.set_pbo_scalar, Some(DualOpcode::rsmu_only(0x5B)));
    assert_eq!(sm.set_fmax, Some(OpcodeSpec::rsmu(0x70)));
    assert_eq!(sm.get_is_overclockable, Some(OpcodeSpec::rsmu(0x6F)));
    assert_eq!(sm.get_perf_data, Some(OpcodeSpec::rsmu(0x5C)));
    // 0xA6 is GetLN2Mode on Shimada Peak — must never be wired to Curve Shaper
    assert_eq!(sm.get_ln2_mode, Some(OpcodeSpec::rsmu(0xA6)));
    assert!(sm.get_curve_shaper.is_none());
    assert!(sm.set_curve_shaper.is_none());
    assert!(sm.get_igpu_co.is_none());
    assert!(sm.set_igpu_co.is_none());
    assert!(sm.get_fmax.is_none());
    assert!(sm.get_expo_active.is_none());
    assert!(sm.get_fused_ppt.is_none());
    assert!(sm.get_sustained_power_thm.is_none());

    // Cyan Skillfish (AMD BC-250, RSMU-only safe Queue 3 profile, GitHub issue #36)
    let cs = capabilities_for(Codename::CyanSkillfish).unwrap();
    assert!(cs.is_family_17h);
    assert_eq!(cs.rsp_addrs.rsmu_rsp, Some(0x03B1_0A80));
    assert_eq!(cs.rsp_addrs.mp1_rsp, None);
    assert_eq!(
        cs.co_bounds,
        Some(CoBounds {
            min: -50,
            max: 0,
            soft_min: -35,
        })
    );
    assert_eq!(cs.test_message_rsmu, Some(OpcodeSpec::rsmu(0x01)));
    assert_eq!(cs.test_message_mp1, None);
    assert_eq!(cs.get_co_per_core, None);
    assert_eq!(cs.set_co_per_core, None);
    assert_eq!(cs.set_co_all_cores, Some(DualOpcode::rsmu_only(0x50)));
    assert_eq!(cs.set_tdc, Some(DualOpcode::rsmu_only(0x77)));
    assert_eq!(cs.set_tctl, Some(DualOpcode::rsmu_only(0x8B)));
    assert!(cs.set_ppt.is_none());
    assert!(cs.set_edc.is_none());
    // High-risk uncapped boost clock OC (0x8F) must remain intentionally excluded.
    assert!(cs.set_fmax.is_none());
    assert!(cs.set_stapm_limit.is_none());
}
