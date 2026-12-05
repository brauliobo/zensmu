use super::super::*;
use crate::elevate::{AutotuneRecoveryActionKind, CliAction, ElevatedResult};
use eframe::egui;
use std::fs;
use zensmu_core::bench::autotune::{
    AutotuneAttempt,
    AutotuneCheckpoint, AutotuneConfig, AutotuneCursor, AutotuneIdentity, AutotuneOutcome,
    AutotunePhase, AutotuneProgress, AutotuneRecoveryPreview, AutotuneRecoveryState,
    AutotuneReport, AutotuneRestoration, AutotuneRestoreSource, AutotuneResumePreview,
    AutotuneResumeStep,
};
use zensmu_core::bench::{BenchWorkload, CoreBenchResult, CoreBenchStatus};
use zensmu_core::config::profile::{Profile, PROFILE_SCHEMA_VERSION};
use zensmu_core::hw::identity::HardwareContext;
use zensmu_core::ops::apu::ApuSetRequest;
use zensmu_core::ops::co::CoreCoMargin;
use zensmu_core::ops::pbo::PboStatus;
use zensmu_core::ops::pm_table::TelemetrySnapshot;
use zensmu_core::recorder::RecordFormat;
use zensmu_core::report::SystemBoardInfo;
use zensmu_core::safety::autotune_checkpoint::{AutotuneCheckpointOwner, AutotuneCheckpointStore};
use zensmu_core::types::{ApuPowerMode, Codename};

#[test]
fn ui_zoom_clamps_and_rounds_cleanly() {
    assert_eq!(clamp_ui_zoom(0.50), UI_ZOOM_MIN);
    assert_eq!(clamp_ui_zoom(UI_ZOOM_MIN), 0.85);
    assert_eq!(clamp_ui_zoom(1.0 + 0.1 + 0.1), 1.2);
    assert_eq!(clamp_ui_zoom(2.25), UI_ZOOM_MAX);
}

#[test]
fn dark_cockpit_theme_sets_legible_typography_and_spacing() {
    let ctx = egui::Context::default();
    configure_dark_cockpit_theme(&ctx);

    let style = ctx.style();
    assert_eq!(
        style.text_styles.get(&egui::TextStyle::Heading),
        Some(&egui::FontId::new(24.0, egui::FontFamily::Proportional))
    );
    assert_eq!(
        style.text_styles.get(&egui::TextStyle::Body),
        Some(&egui::FontId::new(16.0, egui::FontFamily::Proportional))
    );
    assert_eq!(
        style.text_styles.get(&egui::TextStyle::Button),
        Some(&egui::FontId::new(15.5, egui::FontFamily::Proportional))
    );
    assert_eq!(
        style.text_styles.get(&egui::TextStyle::Monospace),
        Some(&egui::FontId::new(15.0, egui::FontFamily::Monospace))
    );
    assert_eq!(
        style.text_styles.get(&egui::TextStyle::Small),
        Some(&egui::FontId::new(13.5, egui::FontFamily::Proportional))
    );
    assert_eq!(style.spacing.item_spacing, egui::vec2(10.0, 8.0));
    assert_eq!(style.spacing.button_padding, egui::vec2(12.0, 6.0));
    assert_eq!(style.spacing.interact_size.y, 26.0);
    assert!(!ctx.options(|o| o.zoom_with_keyboard));
}

#[test]
fn apu_editor_syncs_non_dirty_fields_and_builds_filtered_cli_action() {
    use zensmu_core::hw::profiles::capabilities_for;
    use zensmu_core::hw::topology::CpuTopology;
    use zensmu_core::transport::DriverSysfsInfo;
    use zensmu_core::types::Codename;

    let mut editor = ApuEditorState {
        slow_dirty: true,
        slow_w: 42,
        ..Default::default()
    };

    let snap = TelemetrySnapshot {
        codename: Codename::Phoenix,
        table_version: 0x004C_0008,
        table_size: 0x800,
        ppt_limit_w: Some(54.0),
        ppt_value_w: Some(20.0),
        tdc_limit_a: Some(45.0),
        tdc_value_a: Some(15.0),
        edc_limit_a: Some(75.0),
        edc_value_a: Some(22.0),
        tctl_limit_c: Some(95.0),
        tctl_value_c: Some(55.0),
        stapm_limit_w: Some(28.0),
        stapm_value_w: Some(18.0),
        slow_limit_w: Some(35.0),
        slow_value_w: Some(19.0),
        apu_slow_limit_w: Some(25.0),
        apu_slow_value_w: Some(14.0),
        tdc_soc_limit_a: Some(22.0),
        tdc_soc_value_a: Some(8.0),
        edc_soc_limit_a: Some(40.0),
        edc_soc_value_a: Some(12.0),
        apu_skin_temp_limit_c: Some(48.0),
        apu_skin_temp_value_c: Some(37.0),
        dgpu_skin_temp_limit_c: Some(0.0),
        dgpu_skin_temp_value_c: Some(0.0),
        fclk_mhz: Some(2000.0),
        uclk_mhz: Some(2000.0),
        mclk_mhz: Some(2000.0),
        vddcr_soc_v: Some(1.1),
        vddcr_misc_v: None,
        cldo_vddp_v: None,
        cldo_vddg_iod_v: None,
        cldo_vddg_ccd_v: None,
    };

    editor.sync_from_telemetry(&snap);
    assert_eq!(editor.stapm_w, 28);
    assert_eq!(editor.fast_w, 54);
    // Dirty field stays at user value while live value still updates.
    assert_eq!(editor.slow_w, 42);
    assert_eq!(editor.live_slow_w, Some(35.0));
    assert_eq!(editor.apu_slow_w, 25);
    assert_eq!(editor.tdc_soc_a, 22);
    assert_eq!(editor.edc_soc_a, 40);
    assert_eq!(editor.apu_skin_temp_c, 48);
    // Zero limit leaves default slider untouched.
    assert_eq!(editor.dgpu_skin_temp_c, 60);
    assert_eq!(editor.live_dgpu_skin_temp_c, Some(0.0));

    let phoenix_hw = HardwareContext {
        driver: DriverSysfsInfo {
            drv_version: "0.1.7".into(),
            smu_version: "76.70.0".into(),
            codename_id: Codename::Phoenix as u32,
            mp1_if_version: 13,
            has_rsmu: true,
            has_pm_table: true,
            pm_table_version: Some(0x004C_0008),
            pm_table_size: Some(0x800),
        },
        codename: Codename::Phoenix,
        cpuid: None,
        topology: CpuTopology::synthetic(1, 8, 2),
        capabilities: capabilities_for(Codename::Phoenix).unwrap(),
    };

    assert!(!editor.has_any_enabled_for(&phoenix_hw));
    assert!(editor.build_cli_action_for(&phoenix_hw, true).is_none());

    editor.stapm_enabled = true;
    editor.stapm_w = 110; // above soft max 100
    editor.power_mode = Some(ApuPowerMode::MaxPerformance);
    assert!(editor.has_any_enabled_for(&phoenix_hw));
    assert!(editor.has_any_extreme_for(&phoenix_hw));

    let action = editor.build_cli_action_for(&phoenix_hw, true).unwrap();
    assert_eq!(
        action,
        CliAction::ApuSet {
            req: ApuSetRequest {
                stapm_w: Some(110),
                power_mode: Some(ApuPowerMode::MaxPerformance),
                ..Default::default()
            },
            allow_extreme: false,
            dry_run: true,
        }
    );

    // Capability filtering on PboEditorState (Lucienne has no set_fmax)
    let lucienne_caps = capabilities_for(Codename::Lucienne).unwrap();
    let pbo = PboEditorState {
        fmax_enabled: true,
        fmax_mhz: 4500,
        ..Default::default()
    };
    let pbo_req = pbo.build_request_for(&lucienne_caps);
    assert_eq!(pbo_req.fmax_mhz, None);
}

#[test]
fn pbo_editor_respects_dirty_flags_clamps_full_bounds_and_resyncs() {
    use zensmu_core::hw::profiles::capabilities_for;
    use zensmu_core::types::Codename;

    let mut pbo = PboEditorState {
        ppt_dirty: true,
        ppt_w: 120,
        scalar_dirty: true,
        scalar: 4,
        ..Default::default()
    };

    let snap = TelemetrySnapshot {
        codename: Codename::GraniteRidge,
        table_version: 0x0062_0205,
        table_size: 0x800,
        ppt_limit_w: Some(1000.0), // BIOS Motherboard/Unlimited profile
        ppt_value_w: Some(85.0),
        tdc_limit_a: Some(480.0),
        tdc_value_a: Some(45.0),
        edc_limit_a: Some(f32::NAN), // non-finite ignored
        edc_value_a: Some(60.0),
        tctl_limit_c: Some(95.0),
        tctl_value_c: Some(65.0),
        stapm_limit_w: None,
        stapm_value_w: None,
        slow_limit_w: None,
        slow_value_w: None,
        apu_slow_limit_w: None,
        apu_slow_value_w: None,
        tdc_soc_limit_a: None,
        tdc_soc_value_a: None,
        edc_soc_limit_a: None,
        edc_soc_value_a: None,
        apu_skin_temp_limit_c: None,
        apu_skin_temp_value_c: None,
        dgpu_skin_temp_limit_c: None,
        dgpu_skin_temp_value_c: None,
        fclk_mhz: Some(2000.0),
        uclk_mhz: Some(3000.0),
        mclk_mhz: Some(3000.0),
        vddcr_soc_v: Some(1.2),
        vddcr_misc_v: None,
        cldo_vddp_v: None,
        cldo_vddg_iod_v: None,
        cldo_vddg_ccd_v: None,
    };

    pbo.sync_from_telemetry(&snap);
    // Dirty PPT stays at user value; non-dirty TDC/Tctl sync to full bounds; NaN EDC untouched.
    assert_eq!(pbo.ppt_w, 120);
    assert_eq!(pbo.tdc_a, 480);
    assert_eq!(pbo.edc_a, 150);
    assert_eq!(pbo.tctl_c, 95);

    let caps = capabilities_for(Codename::GraniteRidge).unwrap();
    assert!(pbo.has_any_extreme_for(&caps, None)); // TDC 480 > 180 soft max

    // Status sync respects dirty when force=false, overwrites when force=true.
    let status = PboStatus {
        scalar: Some(2.0),
        fmax_mhz: Some(5650),
        ..PboStatus::default()
    };
    pbo.sync_from_status(&status, false);
    assert_eq!(pbo.scalar, 4);
    assert_eq!(pbo.fmax_mhz, 5650);

    pbo.sync_from_status(&status, true);
    assert_eq!(pbo.scalar, 2);
    assert!(!pbo.scalar_dirty);

    // Clearing dirty allows PPT to resync to live 1000W limit.
    pbo.clear_dirty();
    pbo.sync_from_telemetry(&snap);
    assert_eq!(pbo.ppt_w, 1000);

    // Mobile APU (Cezanne 5800H) preserves live 100°C Tctl without clamping to 95°C
    // and marks it as extreme (> 95°C soft ceiling).
    let mut cez_pbo = PboEditorState::default();
    let mut cez_snap = snap.clone();
    cez_snap.codename = Codename::Cezanne;
    cez_snap.ppt_limit_w = Some(88.0);
    cez_snap.tdc_limit_a = Some(58.0);
    cez_snap.edc_limit_a = Some(110.0);
    cez_snap.tctl_limit_c = Some(100.0);
    cez_pbo.sync_from_telemetry(&cez_snap);
    assert_eq!(cez_pbo.tctl_c, 100);
    let cez_caps = capabilities_for(Codename::Cezanne).unwrap();
    assert_eq!(cez_pbo.build_request_for(&cez_caps).tctl_c, Some(100));
    assert!(cez_pbo.has_any_extreme_for(&cez_caps, None));
}

#[test]
fn format_board_summary_formats_vendor_model_and_bios_cleanly() {
    let full = SystemBoardInfo {
        board_vendor: Some("Gigabyte Technology Co., Ltd.".into()),
        board_name: Some("B450M DS3H V2".into()),
        bios_version: Some("F65b".into()),
        ..SystemBoardInfo::default()
    };
    assert_eq!(
        format_board_summary(&full).as_deref(),
        Some("Gigabyte Technology Co., Ltd. B450M DS3H V2 · BIOS F65b")
    );

    let no_vendor = SystemBoardInfo {
        board_name: Some("ROG STRIX X670E-E".into()),
        bios_version: Some("2401".into()),
        ..SystemBoardInfo::default()
    };
    assert_eq!(
        format_board_summary(&no_vendor).as_deref(),
        Some("ROG STRIX X670E-E · BIOS 2401")
    );

    assert_eq!(format_board_summary(&SystemBoardInfo::default()), None);
}

#[test]
fn open_url_in_browser_rejects_non_http_schemes() {
    let err = open_url_in_browser("file:///etc/passwd").unwrap_err();
    assert!(err.contains("http://"));
    assert!(open_url_in_browser("javascript:alert(1)").is_err());
}

#[test]
fn error_message_suggests_report_matches_smu_and_unsupported_errors() {
    assert!(error_message_suggests_report("SMU rejected command 0x07"));
    assert!(error_message_suggests_report(
        "read-after-write verification failed for pbo.ppt_w"
    ));
    assert!(error_message_suggests_report(
        "unsupported PM table version 0xDEADBEEF"
    ));
    assert!(error_message_suggests_report(
        "CPU identity mismatch: ryzen_smu reports Vermeer"
    ));
    assert!(!error_message_suggests_report(
        "PolicyKit authentication was dismissed or cancelled."
    ));
    assert!(!error_message_suggests_report(
        "CPU/BIOS reports overclocking locked (Overclockable: no), so SMU rejected Curve Optimizer (0xB1 on RSMU: FAILED (0xFF))"
    ));
}

#[test]
fn report_modal_state_defaults_match_expected_path_and_flags() {
    let state = ReportModalState::default();
    assert!(!state.open);
    assert!(!state.include_raw_pm_table);
    assert!(!state.include_privileged_probes);
    assert_eq!(state.save_path, "/tmp/zensmu-report.md");
    assert!(state.payload.is_none());
    assert!(state.status_note.is_none());
}

#[test]
fn recorder_ui_state_records_and_flushes_csv_jsonl_and_pts_cleanly() {
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
    use zensmu_core::recorder::CSV_HEADER;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = TEST_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let test_dir = std::env::temp_dir().join(format!(
        "zensmu-gui-recorder-test-{}-{seq}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&test_dir);
    fs::create_dir_all(&test_dir).unwrap();

    struct CleanupDir(PathBuf);
    impl Drop for CleanupDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = CleanupDir(test_dir.clone());

    let sample_a = TelemetrySnapshot {
        codename: Codename::GraniteRidge,
        table_version: 0x0062_0205,
        table_size: 0x800,
        ppt_limit_w: Some(142.0),
        ppt_value_w: Some(88.5),
        tdc_limit_a: Some(110.0),
        tdc_value_a: Some(62.0),
        edc_limit_a: Some(170.0),
        edc_value_a: Some(95.0),
        tctl_limit_c: Some(95.0),
        tctl_value_c: Some(71.25),
        stapm_limit_w: None,
        stapm_value_w: None,
        slow_limit_w: None,
        slow_value_w: None,
        apu_slow_limit_w: None,
        apu_slow_value_w: None,
        tdc_soc_limit_a: None,
        tdc_soc_value_a: None,
        edc_soc_limit_a: None,
        edc_soc_value_a: None,
        apu_skin_temp_limit_c: None,
        apu_skin_temp_value_c: None,
        dgpu_skin_temp_limit_c: None,
        dgpu_skin_temp_value_c: None,
        fclk_mhz: Some(2000.0),
        uclk_mhz: Some(3000.0),
        mclk_mhz: Some(3000.0),
        vddcr_soc_v: Some(1.24),
        vddcr_misc_v: Some(1.10),
        cldo_vddp_v: Some(0.95),
        cldo_vddg_iod_v: Some(0.95),
        cldo_vddg_ccd_v: Some(0.95),
    };
    let mut sample_b = sample_a.clone();
    sample_b.ppt_value_w = Some(102.0);
    sample_b.tctl_value_c = Some(76.5);

    let mut ui_state = RecorderUiState::default();
    assert!(!ui_state.is_recording());
    assert_eq!(ui_state.format, RecordFormat::Csv);

    // 1. CSV recording
    ui_state.format = RecordFormat::Csv;
    ui_state.tag = "co-20".into();
    let csv_path = test_dir.join("run.csv");
    let opened = ui_state.start_with_path(csv_path.clone()).unwrap();
    assert_eq!(opened, csv_path);
    assert!(ui_state.is_recording());
    assert!(ui_state.started_at.is_some());
    ui_state.write_snapshot(&sample_a).unwrap();
    ui_state.write_snapshot(&sample_b).unwrap();
    assert_eq!(ui_state.live_samples(), 2);

    let stopped = ui_state.stop().unwrap().unwrap();
    assert_eq!(stopped, (csv_path.clone(), 2));
    assert!(!ui_state.is_recording());
    assert!(ui_state.started_at.is_none());
    assert_eq!(ui_state.last_saved_path.as_ref(), Some(&csv_path));
    assert_eq!(ui_state.last_saved_samples, 2);

    let csv_text = fs::read_to_string(&csv_path).unwrap();
    let csv_lines: Vec<&str> = csv_text.lines().collect();
    assert_eq!(csv_lines.len(), 3, "expected header + 2 rows");
    assert_eq!(csv_lines[0], CSV_HEADER);
    assert!(csv_lines[1].contains("granite-ridge,co-20,88.50,142.00"));
    assert!(csv_lines[2].contains("granite-ridge,co-20,102.00,142.00"));

    // 2. JSONL recording
    ui_state.format = RecordFormat::Jsonl;
    ui_state.tag = "gaming".into();
    let jsonl_path = test_dir.join("run.jsonl");
    ui_state.start_with_path(jsonl_path.clone()).unwrap();
    ui_state.write_snapshot(&sample_a).unwrap();
    ui_state.write_snapshot(&sample_b).unwrap();
    let stopped = ui_state.stop().unwrap().unwrap();
    assert_eq!(stopped, (jsonl_path.clone(), 2));
    assert_eq!(ui_state.last_saved_path.as_ref(), Some(&jsonl_path));
    assert_eq!(ui_state.last_saved_samples, 2);

    let jsonl_text = fs::read_to_string(&jsonl_path).unwrap();
    let jsonl_lines: Vec<&str> = jsonl_text.lines().collect();
    assert_eq!(jsonl_lines.len(), 2);
    let parsed0: serde_json::Value = serde_json::from_str(jsonl_lines[0]).unwrap();
    let parsed1: serde_json::Value = serde_json::from_str(jsonl_lines[1]).unwrap();
    assert_eq!(parsed0["tag"], "gaming");
    assert_eq!(parsed0["ppt_value_w"], 88.5);
    assert_eq!(parsed1["ppt_value_w"], 102.0);

    // 3. PTS composite.xml recording + PTS result path resolution
    ui_state.format = RecordFormat::Pts;
    ui_state.tag = "prime95".into();
    ui_state.pts_result_name = "my-bench-run".into();
    let resolved_pts = ui_state.resolve_output_path(Codename::GraniteRidge);
    assert!(
        resolved_pts.ends_with("test-results/my-bench-run/composite.xml"),
        "unexpected resolved PTS path: {}",
        resolved_pts.display()
    );

    let pts_path = test_dir.join("composite.xml");
    ui_state.start_with_path(pts_path.clone()).unwrap();
    ui_state.write_snapshot(&sample_a).unwrap();
    ui_state.write_snapshot(&sample_b).unwrap();
    let stopped = ui_state.stop().unwrap().unwrap();
    assert_eq!(stopped, (pts_path.clone(), 2));
    assert_eq!(ui_state.last_saved_path.as_ref(), Some(&pts_path));
    assert_eq!(ui_state.last_saved_samples, 2);

    let xml = fs::read_to_string(&pts_path).unwrap();
    assert!(xml.contains("<PhoronixTestSuite>"));
    assert!(xml.contains("<Identifier>zensmu/ppt</Identifier>"));
    assert!(xml.contains("<Identifier>zensmu/tctl</Identifier>"));
    assert!(xml.contains("88.50:102.00"));
    assert!(xml.contains("</PhoronixTestSuite>"));
}

#[test]
fn bench_ui_state_defaults_match_spec() {
    let state = BenchUiState::default();
    assert!(!state.running);
    assert_eq!(state.duration_per_core_secs, 15);
    assert_eq!(state.passes, 1);
    assert_eq!(state.workload, BenchWorkload::Mixed);
    assert!(state.stop_on_error);
    assert!(state.progress.is_none());
    assert!(state.last_report.is_none());
    assert!(state.error.is_none());
    assert!(!state.stop_flag.load(Ordering::Relaxed));
    assert!(state.rx.is_none());
}

#[test]
fn sweep_ui_state_defaults_match_spec() {
    let state = SweepUiState::default();
    assert_eq!(state.steps_input, "0,-10,-15,-20,-25,-30");
    assert_eq!(state.duration_secs, 30);
    assert_eq!(state.cooldown_secs, 3);
    assert_eq!(state.workload, BenchWorkload::Mixed);
    assert!(!state.use_custom_cmd);
    assert!(state.custom_cmd.is_empty());
    assert!(!state.keep_last_passed);
    assert!(!state.allow_extreme);
    assert!(state.last_report.is_none());
    assert!(state.error.is_none());
}

fn autotune_action(dry_run: bool) -> CliAction {
    CliAction::Autotune {
        floor: -13,
        probe_secs: 30,
        verify_secs: 120,
        dry_run,
    }
}

fn autotune_previous_report() -> AutotuneReport {
    AutotuneReport {
        outcome: AutotuneOutcome::Completed,
        attempts: Vec::new(),
        cores: Vec::new(),
        recommendation: Some([(0, -9)].into_iter().collect()),
        restoration: AutotuneRestoration::Verified,
        restore_co: [(0, 0)].into(),
        error: None,
        restore_error: None,
    }
}

pub(super) struct AutotuneSaveDir(PathBuf);

impl AutotuneSaveDir {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let seq = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "zensmu-gui-autotune-save-{}-{seq}",
                std::process::id()
            ));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("create test directory '{}': {err}", dir.display()),
            }
        }
    }

    fn app(&self) -> ZensmuApp {
        let mut app = ZensmuApp::new_for_test(None, None);
        app.persist_status.active_profile_path = self.0.join("active.toml").to_str().unwrap().into();
        app
    }
}

impl Drop for AutotuneSaveDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn autotune_profile_hardware() -> HardwareContext {
    use zensmu_core::hw::profiles::capabilities_for;
    use zensmu_core::hw::topology::CpuTopology;
    use zensmu_core::transport::DriverSysfsInfo;

    let codename = Codename::GraniteRidge;
    HardwareContext {
        driver: DriverSysfsInfo {
            drv_version: "0.1.7".into(),
            smu_version: "0.0.0".into(),
            codename_id: codename as u32,
            mp1_if_version: 0,
            has_rsmu: true,
            has_pm_table: false,
            pm_table_version: None,
            pm_table_size: None,
        },
        codename,
        cpuid: None,
        topology: CpuTopology::synthetic(1, 2, 2),
        capabilities: capabilities_for(codename).unwrap(),
    }
}

#[test]
fn autotune_save_profile_roundtrips_as_standalone_per_core_toml() {
    let dir = AutotuneSaveDir::new();
    let path = dir.0.join("recommended.toml");
    let hw = autotune_profile_hardware();
    let mut app = dir.app();
    let mut report = autotune_previous_report();
    let expected = [(0, -9), (1, -11)].into_iter().collect::<BTreeMap<_, _>>();
    report.recommendation = Some(expected.clone());
    app.autotune.last_report = Some(report);
    app.autotune.profile_save_path = path.to_str().unwrap().into();
    app.profile_editor.toml_text = "unsaved editor draft".into();
    let persist_status = app.persist_status.clone();

    app.save_autotune_profile(&hw);

    let profile = Profile::load(&path).unwrap();
    profile
        .validate_for(hw.codename, hw.topology.physical_cores, false)
        .unwrap();
    assert_eq!(profile.schema, PROFILE_SCHEMA_VERSION);
    assert_eq!(profile.target.codename, Codename::GraniteRidge);
    assert_eq!(profile.target.physical_cores, Some(2));
    let co = profile.curve_optimizer.unwrap();
    assert_eq!(co.per_core, expected);
    assert_eq!(co.all, None);
    assert_eq!(co.igpu, None);
    assert!(profile.curve_shaper.is_none() && profile.pbo.is_none() && profile.apu.is_none());
    assert_eq!(app.profile_editor.toml_text, "unsaved editor draft");
    assert_eq!(app.persist_status, persist_status);
    let toast = app.toast.as_ref().unwrap();
    assert!(matches!(toast.level, ToastLevel::Success));
    assert!(toast.message.contains(path.to_str().unwrap()));
}

#[test]
fn autotune_save_profile_rejects_failed_cancelled_unrestored_and_empty_reports() {
    let dir = AutotuneSaveDir::new();
    let path = dir.0.join("recommended.toml");
    let hw = autotune_profile_hardware();
    let mut app = dir.app();
    app.autotune.profile_save_path = path.to_str().unwrap().into();
    for (outcome, restoration) in [
        (AutotuneOutcome::Failed, AutotuneRestoration::Verified),
        (AutotuneOutcome::Cancelled, AutotuneRestoration::Verified),
        (AutotuneOutcome::Completed, AutotuneRestoration::Failed),
        (AutotuneOutcome::Completed, AutotuneRestoration::NotNeeded),
    ] {
        app.autotune.last_report = Some(AutotuneReport {
            outcome,
            restoration,
            ..autotune_previous_report()
        });
        app.save_autotune_profile(&hw);
    }
    app.autotune.last_report = Some(AutotuneReport {
        recommendation: Some(BTreeMap::new()),
        ..autotune_previous_report()
    });
    app.save_autotune_profile(&hw);
    assert!(!path.exists());
}

#[test]
fn autotune_save_profile_preserves_existing_destination() {
    let dir = AutotuneSaveDir::new();
    let path = dir.0.join("already-saved.toml");
    fs::write(&path, b"leave existing profile bytes alone").unwrap();
    let mut app = dir.app();
    app.autotune.last_report = Some(autotune_previous_report());
    app.autotune.profile_save_path = path.to_str().unwrap().into();

    app.save_autotune_profile(&autotune_profile_hardware());

    assert_eq!(fs::read(&path).unwrap(), b"leave existing profile bytes alone");
    let toast = app.toast.as_ref().unwrap();
    assert!(matches!(toast.level, ToastLevel::Error));
    assert!(toast.message.contains("already exists"));
    assert!(toast.message.contains(path.to_str().unwrap()));
}

#[test]
fn autotune_save_profile_rejects_active_profile_alias_and_dangling_target() {
    use std::os::unix::fs::symlink;

    let dir = AutotuneSaveDir::new();
    let active_parent = dir.0.join("persistence");
    let alias_parent = dir.0.join("alias");
    fs::create_dir(&active_parent).unwrap();
    symlink(&active_parent, &alias_parent).unwrap();
    let active_path = active_parent.join("active.toml");
    let active_target = dir.0.join("target.toml");
    let mut app = ZensmuApp::new_for_test(None, None);
    app.autotune.last_report = Some(autotune_previous_report());
    app.persist_status.active_profile_path = active_path.to_str().unwrap().into();
    let hw = autotune_profile_hardware();

    app.autotune.profile_save_path = alias_parent.join("active.toml").to_str().unwrap().into();
    app.save_autotune_profile(&hw);
    assert!(!active_path.exists());
    assert!(app.toast.as_ref().unwrap().message.contains("active boot profile"));

    symlink("../target.toml", &active_path).unwrap();
    app.autotune.profile_save_path = active_target.to_str().unwrap().into();
    app.save_autotune_profile(&hw);
    assert!(!active_target.exists());
    assert!(app.toast.as_ref().unwrap().message.contains("active boot profile"));
}

#[test]
fn autotune_only_admitted_live_run_clears_previous_result() {
    let mut app = ZensmuApp::new_for_test(None, None);
    let ctx = egui::Context::default();
    let previous = autotune_previous_report();
    app.autotune.last_report = Some(previous.clone());
    let started = AutotuneProgress::Started { offsets: [(2, -6)].into() };
    app.autotune.record_progress(started.clone());
    let preview = app.admit_cli_action(autotune_action(true)).unwrap();
    app.runner.mark_in_flight_for_test(&preview);
    let live = preview.clone().into_live();
    app.runner.send_result_for_test(ElevatedResult::DryRunPlan {
        title: preview.title(),
        live_action: live.clone(),
        ops: Vec::new(),
    });
    app.drain_cli_results(&ctx);
    assert!(app.pending_modal.is_some());
    app.dismiss_dry_run_modal();
    assert_eq!(app.autotune.last_report.as_ref(), Some(&previous));
    assert_eq!(app.autotune.progress_log.back(), Some(&started));

    app.disclaimer_accepted = false;
    assert!(app.admit_cli_action(live.clone()).is_none());
    assert!(app.disclaimer_modal.is_some());
    app.dismiss_disclaimer_modal();
    assert_eq!(app.autotune.last_report.as_ref(), Some(&previous));
    assert_eq!(app.autotune.live_offsets.get(&2), Some(&-6));
    assert!(!app.runner.is_busy());

    app.disclaimer_accepted = true;
    assert!(app.admit_cli_action(live).is_some());
    assert!(app.autotune.last_report.is_none());
    assert!(app.autotune.progress_log.is_empty());
    assert!(app.autotune.live_offsets.is_empty());
    assert!(!app.autotune.offsets_uncertain);
}

#[test]
fn autotune_rejects_preview_and_live_when_core_cycler_or_runner_is_busy() {
    for dry_run in [true, false] {
        let mut app = ZensmuApp::new_for_test(None, None);
        let previous = autotune_previous_report();
        app.autotune.last_report = Some(previous.clone());
        let event = AutotuneProgress::Started {
            offsets: [(2, -6)].into_iter().collect(),
        };
        app.autotune.record_progress(event.clone());

        app.bench.running = true;
        assert!(app.admit_cli_action(autotune_action(dry_run)).is_none());
        assert_eq!(app.autotune.last_report.as_ref(), Some(&previous));
        assert_eq!(app.autotune.progress_log.back(), Some(&event));
        assert!(app.autotune.error.as_deref().unwrap().contains("Core-Cycler"));

        app.bench.running = false;
        app.runner.mark_in_flight_for_test(&CliAction::Status);
        assert!(app.admit_cli_action(autotune_action(dry_run)).is_none());
        assert_eq!(app.autotune.last_report.as_ref(), Some(&previous));
        assert_eq!(app.autotune.progress_log.back(), Some(&event));
        assert!(app.autotune.error.as_deref().unwrap().contains("already running"));
    }
}

fn autotune_testing_fixture() -> (ZensmuApp, egui::Context) {
    let mut app = ZensmuApp::new_for_test(None, None);
    let ctx = egui::Context::default();
    app.runner.mark_in_flight_for_test(&autotune_action(false));
    for event in [
        AutotuneProgress::Started {
            offsets: [(2, -6)].into_iter().collect(),
        },
        AutotuneProgress::Setting {
            phase: AutotunePhase::Search,
            updates: vec![(2, -10)],
        },
    ] {
        app.runner
            .send_result_for_test(ElevatedResult::AutotuneProgress(event));
    }
    app.drain_cli_results(&ctx);
    assert_eq!(app.autotune.live_offsets.get(&2), Some(&-6));
    assert!(app.autotune.offsets_uncertain);

    for event in [
        AutotuneProgress::OffsetsVerified {
            offsets: [(2, -10)].into_iter().collect(),
        },
        AutotuneProgress::Testing {
            phase: AutotunePhase::Search,
            core_index: 2,
            logical_cpu: 3,
            co: -10,
        },
    ] {
        app.runner
            .send_result_for_test(ElevatedResult::AutotuneProgress(event));
    }
    app.drain_cli_results(&ctx);
    assert_eq!(app.autotune.live_offsets.get(&2), Some(&-10));
    assert!(!app.autotune.offsets_uncertain);
    (app, ctx)
}

#[test]
fn autotune_retains_progress_and_recovers_originals_when_stop_restores() {
    let (mut app, ctx) = autotune_testing_fixture();
    app.request_autotune_stop();
    for _ in 0..200 {
        app.runner
            .send_result_for_test(ElevatedResult::AutotuneProgress(AutotuneProgress::ProbeFinished {
                core_index: 2,
                co: -10,
                passed: true,
            }));
    }
    app.runner
        .send_result_for_test(ElevatedResult::AutotuneProgress(AutotuneProgress::Restoring));
    app.drain_cli_results(&ctx);
    assert!(app.runner.is_autotune_running());
    assert!(app.autotune.stopping);
    assert!(app.autotune.offsets_uncertain);
    assert!(!app.autotune.progress_log.iter().any(|event| matches!(
        event,
        AutotuneProgress::Started { .. }
    )));

    let restored = AutotuneProgress::Restored { verified: true };
    app.runner
        .send_result_for_test(ElevatedResult::AutotuneProgress(restored.clone()));
    app.drain_cli_results(&ctx);
    assert!(app.runner.is_autotune_running());
    assert!(app.autotune.stopping);
    assert_eq!(app.autotune.live_offsets.get(&2), Some(&-6));
    assert!(!app.autotune.offsets_uncertain);

    let mut report = autotune_previous_report();
    report.outcome = AutotuneOutcome::Cancelled;
    report.recommendation = None;
    report.restore_co = [(2, -6)].into();
    app.runner
        .send_result_for_test(ElevatedResult::AutotuneFinished(Box::new(report)));
    app.drain_cli_results(&ctx);
    assert!(!app.runner.is_busy());
    assert!(!app.autotune.stopping);
    assert_eq!(app.autotune.progress_log.back(), Some(&restored));
    assert_eq!(app.autotune.live_offsets.get(&2), Some(&-6));
    assert!(!app.autotune.offsets_uncertain);
}

#[test]
fn autotune_marks_last_probe_offset_unknown_if_result_is_lost_after_writes() {
    let (mut app, ctx) = autotune_testing_fixture();
    app.request_autotune_stop();
    app.runner.send_result_for_test(ElevatedResult::Error {
        title: autotune_action(false).title(),
        message: "SMU disconnected".into(),
    });
    app.drain_cli_results(&ctx);

    assert!(!app.runner.is_busy());
    assert!(!app.autotune.stopping);
    assert!(app.autotune.offsets_uncertain);
    assert!(matches!(
        app.autotune.progress_log.back(),
        Some(AutotuneProgress::Testing { co: -10, .. })
    ));
}

#[test]
fn autotune_live_error_without_write_progress_leaves_offsets_unknown() {
    let ctx = egui::Context::default();
    for with_started in [false, true] {
        let mut app = ZensmuApp::new_for_test(None, None);
        let action = autotune_action(false);
        app.runner.mark_in_flight_for_test(&action);
        if with_started {
            app.runner.send_result_for_test(ElevatedResult::AutotuneProgress(
                AutotuneProgress::Started { offsets: [(2, -6)].into() },
            ));
        }
        let message = "SMU disconnected".to_owned();
        let result = if with_started {
            ElevatedResult::HardwareClamped { message, caps: Vec::new() }
        } else {
            ElevatedResult::Error { title: action.title(), message }
        };
        app.runner.send_result_for_test(result);
        app.drain_cli_results(&ctx);

        assert!(!app.runner.is_busy());
        assert!(app.autotune.offsets_uncertain);
        assert_eq!(app.autotune.error.as_deref(), Some("SMU disconnected"));
        assert!(app.autotune.savable_recommendation().is_none());
    }
}

pub(super) fn release_autotune_fixture_lock(owner: AutotuneCheckpointOwner, store: &AutotuneCheckpointStore) {
    drop(owner);
    // Other GUI tests spawn subprocesses. A concurrent fork can briefly hold
    // the inherited descriptor until it execs, even though it is close-on-exec.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while store.is_locked().unwrap() {
        assert!(std::time::Instant::now() < deadline, "fixture lock did not release");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

pub(super) fn autotune_recovery_fixture() -> (AutotuneSaveDir, AutotuneCheckpointStore, AutotuneCheckpoint) {
    let dir = AutotuneSaveDir::new();
    let store = AutotuneCheckpointStore::new(dir.0.join("recovery"));
    let hw = autotune_profile_hardware();
    let targets = hw.topology.cores.iter().map(|core| (core.index, core.linux_cpus[0])).collect();
    let mut saved = AutotuneCheckpoint::new(
        "previous-boot".into(),
        AutotuneConfig { floor: -25, probe_secs: 19, verify_secs: 47 },
        AutotuneIdentity {
            codename: hw.codename,
            cpuid: hw.cpuid,
            smu_version: hw.driver.smu_version,
            topology: hw.topology.cores,
            targets,
        },
        "/fixture/driver".into(),
        [(0, -3), (1, -4)].into(),
    ).unwrap();
    let owner = store.try_lock().unwrap();
    owner.start(&mut saved).unwrap();
    saved.revision += 1;
    saved.cores[0].deepest_passed = Some(-12);
    saved.cores[1].deepest_passed = Some(-15);
    saved.cursor = AutotuneCursor::ProbeArmed {
        core_index: 1, last_pass: -15, first_fail: None, candidate: -20,
    };
    owner.commit(&saved).unwrap();
    release_autotune_fixture_lock(owner, &store);
    (dir, store, saved)
}

fn autotune_dispatch_queued_recovery_for_test(app: &mut ZensmuApp) -> CliAction {
    let queued = app.pending_autotune_recovery_action.take().expect("recovery action was queued");
    let action = app.admit_cli_action(queued).expect("recovery action was admitted");
    app.runner.mark_in_flight_for_test(&action);
    action
}

#[test]
fn autotune_recovery_startup_skips_running_and_later_keeps_card_access() {
    let (_dir, store, saved) = autotune_recovery_fixture();
    let owner = store.try_lock().unwrap();
    let mut app = ZensmuApp::new_for_test(None, None);
    app.set_autotune_recovery_store_for_test(store.clone());
    assert_eq!(app.autotune.recovery.as_ref().unwrap().state, AutotuneRecoveryState::Running);
    assert!(!app.autotune.recovery_prompt);
    app.preview_autotune_recovery();
    assert!(app.pending_autotune_recovery_action.is_none());
    release_autotune_fixture_lock(owner, &store);

    app.select_tab(Tab::CurveOptimizer);
    assert!(app.autotune.recovery_prompt);
    assert_eq!(
        app.autotune.recovery.as_ref().unwrap().session.as_ref().unwrap().next,
        Some(AutotuneResumeStep::Search {
            core_index: 1, logical_cpu: saved.identity.targets[1].1,
            last_pass: -15, first_fail: Some(-20), candidate: Some(-17),
        }),
    );
    app.autotune.recovery_prompt = false; // Later
    app.select_tab(Tab::Dashboard);
    app.select_tab(Tab::CurveOptimizer);
    assert!(!app.autotune.recovery_prompt);
    assert!(app.admit_cli_action(autotune_action(true)).is_none());
    app.preview_autotune_recovery();
    assert!(matches!(
        app.pending_autotune_recovery_action,
        Some(CliAction::AutotuneResume { kind: AutotuneRecoveryActionKind::Resume, token: None }),
    ));
    assert_eq!(store.load().unwrap(), Some(saved));
}

#[test]
fn autotune_recovery_denial_keeps_checkpoint_and_changed_revision_requires_new_preview() {
    let (_dir, store, mut saved) = autotune_recovery_fixture();
    let mut app = ZensmuApp::new_for_test(None, None);
    let ctx = egui::Context::default();
    app.set_autotune_recovery_store_for_test(store.clone());

    let session = app.autotune.recovery.as_ref().unwrap().session.as_ref().unwrap();
    let preview = AutotuneRecoveryPreview::Resume(AutotuneResumePreview {
        session_id: session.session_id.clone(),
        revision: session.revision,
        config: session.config,
        current_co: [(0, 0), (1, 0)].into(),
        restore_co: [(0, -8), (1, -10)].into(),
        restore_source: AutotuneRestoreSource::ActiveProfile,
        new_boot: true,
        interruption: session.interruption.clone(),
        next: session.next.clone().unwrap(),
        token: "checked-fixture-plan".into(),
    });
    app.preview_autotune_recovery();
    autotune_dispatch_queued_recovery_for_test(&mut app);
    app.runner.send_result_for_test(ElevatedResult::AutotuneRecoveryPreview(Box::new(preview.clone())));
    app.drain_cli_results(&ctx);
    assert_eq!(app.autotune.recovery_preview.as_deref(), Some(&preview));
    assert!(!app.runner.is_autotune_running());

    app.confirm_autotune_recovery(preview.clone());
    let live = autotune_dispatch_queued_recovery_for_test(&mut app);
    assert!(matches!(&live, CliAction::AutotuneResume { token: Some(token), .. } if token == preview.token()));
    assert!(app.runner.is_autotune_running());
    app.runner.send_result_for_test(ElevatedResult::Error {
        title: live.title(),
        message: "PolicyKit authentication was dismissed.".into(),
    });
    app.drain_cli_results(&ctx);
    assert_eq!(app.autotune.recovery.as_ref().unwrap().state, AutotuneRecoveryState::Interrupted);
    assert!(app.autotune.recovery_action_error.as_deref().unwrap().contains("authentication"));
    assert!(!app.autotune.recovery_prompt);
    assert!(!app.runner.is_busy());
    assert_eq!(store.load().unwrap().as_ref(), Some(&saved));

    app.preview_autotune_recovery();
    autotune_dispatch_queued_recovery_for_test(&mut app);
    app.runner.send_result_for_test(ElevatedResult::AutotuneRecoveryPreview(Box::new(preview.clone())));
    app.drain_cli_results(&ctx);
    let owner = store.try_lock().unwrap();
    saved.revision += 1;
    owner.commit(&saved).unwrap();
    release_autotune_fixture_lock(owner, &store);
    app.confirm_autotune_recovery(preview);
    assert!(app.pending_autotune_recovery_action.is_none());
    assert!(app.autotune.recovery_preview.is_none());
    assert!(app.autotune.recovery_action_error.as_deref().unwrap().contains("new preview"));
}

#[test]
fn autotune_recovery_acknowledging_finished_report_never_installs_historical_offsets() {
    let (_dir, store, mut saved) = autotune_recovery_fixture();
    let recommendation = BTreeMap::from([(0, -10), (1, -13)]);
    saved.attempts = saved.identity.targets.iter().map(|&(core_index, logical_cpu)| {
        AutotuneAttempt {
            phase: AutotunePhase::Verify,
            core_index,
            logical_cpu,
            co: recommendation[&core_index],
            result: Some(CoreBenchResult {
                pass: 1,
                core_index,
                logical_cpu,
                status: CoreBenchStatus::Passed,
                duration_secs: saved.config.verify_secs as f64,
                iterations: 1,
                peak_freq_mhz: None,
                peak_temp_c: None,
                peak_power_w: None,
                min_voltage_v: None,
                max_voltage_v: None,
                mce_delta_corrected: 0,
                mce_delta_uncorrected: 0,
                new_mce_lines: Vec::new(),
                error: None,
            }),
            dmesg_readable: Some(true),
        }
    }).collect();
    let report = AutotuneReport {
        attempts: saved.attempts.clone(),
        cores: saved.cores.clone(),
        restore_co: saved.restore_co.clone(),
        recommendation: Some(recommendation),
        ..autotune_previous_report()
    };
    let owner = store.try_lock().unwrap();
    saved.revision += 1;
    saved.cursor = AutotuneCursor::Finished { report: report.clone() };
    owner.commit(&saved).unwrap();
    release_autotune_fixture_lock(owner, &store);
    let proposal = AutotuneRecoveryPreview::finished(&saved).unwrap();
    let mut app = ZensmuApp::new_for_test(None, None);
    let ctx = egui::Context::default();
    app.autotune.live_offsets = [(0, -5), (1, -6)].into();
    let previous = autotune_previous_report();
    let current = autotune_co_snapshot([-5, -6]);
    app.autotune.last_report = Some(previous.clone());
    app.co_snapshot = Some(current.clone());
    app.runner.use_queued_results_for_test();
    app.disclaimer_accepted = false;
    app.set_autotune_recovery_store_for_test(store.clone());

    app.preview_autotune_recovery();
    assert!(matches!(
        autotune_dispatch_queued_recovery_for_test(&mut app),
        CliAction::AutotuneResume { kind: AutotuneRecoveryActionKind::Finished, token: None },
    ));
    app.runner.send_result_for_test(ElevatedResult::AutotuneRecoveryPreview(Box::new(proposal.clone())));
    app.drain_cli_results(&ctx);
    assert_eq!(app.autotune.recovery_preview.as_deref(), Some(&proposal));
    assert_eq!(app.autotune.last_report.as_ref(), Some(&previous));
    assert!(store.load().unwrap().is_some());

    app.confirm_autotune_recovery(proposal);
    assert!(matches!(
        autotune_dispatch_queued_recovery_for_test(&mut app),
        CliAction::AutotuneResume { kind: AutotuneRecoveryActionKind::Finished, token: Some(_) },
    ));
    assert!(!app.runner.is_autotune_running());
    let owner = store.try_lock().unwrap();
    owner.discard().unwrap();
    release_autotune_fixture_lock(owner, &store);
    app.runner.send_result_for_test(ElevatedResult::AutotuneFinished(Box::new(report)));
    app.drain_cli_results(&ctx);
    assert!(app.autotune.recovery.is_none());
    assert_eq!(app.autotune.last_report.as_ref(), Some(&previous));
    assert_eq!(app.autotune.live_offsets, [(0, -5), (1, -6)].into());
    assert_eq!(app.co_snapshot.as_ref(), Some(&current));
    assert!(!app.runner.is_busy());
}

#[test]
fn autotune_resumed_progress_and_report_use_restore_target_not_starting_offsets() {
    let mut app = ZensmuApp::new_for_test(None, None);
    let state = &mut app.autotune;
    let config = AutotuneConfig { floor: -25, probe_secs: 19, verify_secs: 47 };
    let restore_co = BTreeMap::from([(0, -8), (1, -10)]);
    state.record_progress(AutotuneProgress::Resumed {
        config,
        restore_co: restore_co.clone(),
        next: AutotuneResumeStep::Neutral,
        interruption: None,
    });
    state.record_progress(AutotuneProgress::Started { offsets: [(0, 3), (1, 3)].into() });
    assert!(state.offsets_uncertain, "the initial restoration has not been verified");
    state.record_progress(AutotuneProgress::OffsetsVerified { offsets: [(0, 0), (1, 0)].into() });
    assert!(!state.offsets_uncertain);
    state.record_progress(AutotuneProgress::Restoring);
    state.record_progress(AutotuneProgress::Restored { verified: true });
    assert_eq!(state.live_offsets, restore_co);
    assert_eq!(state.resume_config, Some(config));
    assert_ne!(state.probe_secs, config.probe_secs, "do not rewrite the new-run draft");

    state.live_offsets = [(0, -17), (1, 0)].into();
    state.finish_run(
        &AutotuneReport { restore_co: restore_co.clone(), ..autotune_previous_report() },
        false,
    );
    assert_eq!(state.live_offsets, restore_co);

    state.reset_run();
    let mut legacy = autotune_previous_report();
    legacy.restore_co.clear();
    legacy.cores = vec![zensmu_core::bench::autotune::AutotuneCoreResult {
        index: 1, original: -3, deepest_passed: Some(-15), floor_reached: false,
    }];
    state.finish_run(&legacy, false);
    assert_eq!(state.live_offsets, [(1, -3)].into());
}

#[test]
fn autotune_cancelled_before_restoring_keeps_recovery_pending() {
    use AutotuneRecoveryActionKind::{RestoreOnly, Resume};

    let ctx = egui::Context::default();
    for kind in [None, Some(Resume), Some(RestoreOnly)] {
        let mut app = ZensmuApp::new_for_test(None, None);
        let fixture = kind.map(|_| autotune_recovery_fixture());
        if let Some((dir, store, _)) = &fixture {
            app.set_autotune_recovery_store_for_test(store.clone());
            if kind == Some(RestoreOnly) {
                fs::write(dir.0.join("recovery/session.json"), "invalid JSON").unwrap();
            }
        }
        let action = kind.map_or_else(|| autotune_action(false), |kind| CliAction::AutotuneResume {
            kind,
            token: Some("fixture-token".into()),
        });
        let admitted = app.admit_cli_action(action).unwrap();
        app.runner.mark_in_flight_for_test(&admitted);
        let report = AutotuneReport {
            outcome: AutotuneOutcome::Cancelled,
            restoration: AutotuneRestoration::NotNeeded,
            recommendation: None,
            ..autotune_previous_report()
        };
        app.runner.send_result_for_test(ElevatedResult::AutotuneFinished(Box::new(report.clone())));
        app.drain_cli_results(&ctx);

        assert!(!app.runner.is_busy());
        assert_eq!(app.autotune.last_report.as_ref(), Some(&report));
        assert_eq!(app.autotune.recovery_pending, kind.is_some());
        assert_eq!(app.autotune.offsets_uncertain, kind.is_some());
        if kind == Some(RestoreOnly) {
            assert!(app.autotune.recovery_error.is_some());
        }
    }
}

fn autotune_co_snapshot(margins: [i16; 2]) -> CoSnapshot {
    CoSnapshot {
        cores: margins.into_iter().enumerate().map(|(core, margin)| CoreCoMargin {
            core_index: core as u32,
            ccd: 0,
            core_in_ccd: core as u32,
            linux_cpus: vec![core as u32],
            margin,
        }).collect(),
        igpu: None,
    }
}

#[test]
fn autotune_verified_recovery_invalidates_current_co_until_readback() {
    let (_dir, store, _) = autotune_recovery_fixture();
    let ctx = egui::Context::default();
    let mut app = ZensmuApp::new_for_test(Some(autotune_profile_hardware()), None);
    app.set_autotune_recovery_store_for_test(store.clone());
    app.runner.use_queued_results_for_test();
    app.co_snapshot = Some(autotune_co_snapshot([-20, -21]));
    app.co_editor.per_core = vec![-20, -21];

    app.dispatch_cli(CliAction::AutotuneResume {
        kind: AutotuneRecoveryActionKind::RestoreOnly,
        token: Some("fixture-token".into()),
    }, &ctx);
    let owner = store.try_lock().unwrap();
    owner.discard().unwrap();
    release_autotune_fixture_lock(owner, &store);
    app.runner.send_result_for_test(ElevatedResult::AutotuneFinished(Box::new(AutotuneReport {
        outcome: AutotuneOutcome::Cancelled,
        recommendation: None,
        restore_co: [(0, -8), (1, -10)].into(),
        ..autotune_previous_report()
    })));
    app.drain_cli_results(&ctx);

    assert!(app.co_snapshot.is_none());
    assert!(!app.autotune.offsets_uncertain);
    assert!(!app.autotune.recovery_pending);
    assert_eq!(app.runner.in_flight_label().unwrap(), CliAction::CoGet.title());

    let readback = autotune_co_snapshot([-8, -10]);
    app.runner.send_result_for_test(ElevatedResult::Co(readback.clone()));
    app.drain_cli_results(&ctx);
    assert_eq!(app.co_snapshot.as_ref(), Some(&readback));
    assert_eq!(app.co_editor.per_core, [-8, -10]);
    assert!(!app.runner.is_busy());
}

#[test]
fn autotune_live_run_blocks_core_cycler_start() {
    let mut app = ZensmuApp::new_for_test(None, None);
    app.runner.mark_in_flight_for_test(&autotune_action(false));
    app.start_bench(&egui::Context::default());

    assert!(!app.bench.running);
    assert!(app.bench.error.as_deref().unwrap().contains("Per-core Auto Tune"));
}

const AUTOTUNE_RECOMMENDATION: [(u32, i32); 2] = [(0, -9), (1, -11)];

fn autotune_apply_app() -> ZensmuApp {
    let mut app = ZensmuApp::new_for_test(Some(autotune_profile_hardware()), None);
    app.autotune.last_report = Some(AutotuneReport {
        recommendation: Some(AUTOTUNE_RECOMMENDATION.into_iter().collect()),
        ..autotune_previous_report()
    });
    app
}

fn autotune_apply_action(dry_run: bool) -> CliAction {
    CliAction::AutotuneApply {
        updates: AUTOTUNE_RECOMMENDATION.to_vec(),
        dry_run,
    }
}

#[test]
fn autotune_apply_selects_a_preview_without_staging_a_profile_or_requesting_consent() {
    let mut app = autotune_apply_app();
    app.disclaimer_accepted = false;
    app.autotune.profile_save_path = "unused.toml".into();
    app.profile_editor.toml_text = "unsaved invalid TOML draft".into();
    let persist_status = app.persist_status.clone();

    let preview = app.autotune_apply_preview_action().unwrap();
    let admitted = app.admit_cli_action(preview).unwrap();
    assert!(matches!(
        admitted,
        CliAction::AutotuneApply { updates, dry_run: true }
            if updates == AUTOTUNE_RECOMMENDATION
    ));
    assert!(app.disclaimer_modal.is_none());
    assert!(app.staging_profile_path.is_none());
    assert_eq!(app.autotune.profile_save_path, "unused.toml");
    assert_eq!(app.profile_editor.toml_text, "unsaved invalid TOML draft");
    assert_eq!(app.persist_status, persist_status);
}

#[test]
fn autotune_apply_rejects_unverified_failed_missing_or_empty_recommendations() {
    let mut app = autotune_apply_app();
    let report = app.autotune.last_report.take().unwrap();
    for candidate in [
        None,
        Some(AutotuneReport { outcome: AutotuneOutcome::Failed, ..report.clone() }),
        Some(AutotuneReport { outcome: AutotuneOutcome::Cancelled, ..report.clone() }),
        Some(AutotuneReport { restoration: AutotuneRestoration::Failed, ..report.clone() }),
        Some(AutotuneReport { recommendation: Some(BTreeMap::new()), ..report }),
    ] {
        app.autotune.last_report = candidate;
        assert!(app.autotune_apply_preview_action().is_none());
        for dry_run in [true, false] {
            assert!(app.admit_cli_action(autotune_apply_action(dry_run)).is_none());
            assert!(app.autotune.error.as_deref().unwrap().contains("verified restoration"));
        }
    }
}

#[test]
fn autotune_apply_rejects_unsupported_incomplete_or_mismatched_topology() {
    for change in [
        (|hw: &mut HardwareContext| hw.capabilities.get_co_per_core = None) as fn(&mut HardwareContext),
        |hw| hw.capabilities.set_co_per_core = None,
        |hw| hw.topology.complete = false,
        |hw| { hw.topology.cores.pop(); },
        |hw| hw.topology.cores[1].index = 2,
    ] {
        let mut app = autotune_apply_app();
        change(app.hw.as_mut().unwrap());
        for dry_run in [true, false] {
            assert!(app.admit_cli_action(autotune_apply_action(dry_run)).is_none());
        }
    }
}

#[test]
fn autotune_apply_rejects_recommendations_outside_soft_bounds() {
    let mut app = autotune_apply_app();
    let bounds = app.hw.as_ref().unwrap().capabilities.co_bounds.unwrap();
    for margin in [bounds.soft_min - 1, bounds.max + 1] {
        app.autotune.last_report.as_mut().unwrap().recommendation.as_mut().unwrap().insert(1, margin);
        let preview = app.autotune_apply_preview_action().unwrap();
        assert!(app.admit_cli_action(preview.clone()).is_none());
        assert!(app.admit_cli_action(preview.into_live()).is_none());
        assert!(app.autotune.error.as_deref().unwrap().contains("core 1"));
    }
}

#[test]
fn autotune_apply_rejects_preview_and_live_when_core_cycler_or_runner_is_busy() {
    for dry_run in [true, false] {
        let mut app = autotune_apply_app();
        let previous = app.autotune.last_report.clone();
        app.disclaimer_accepted = false;
        app.bench.running = true;
        assert!(app.admit_cli_action(autotune_apply_action(dry_run)).is_none());
        assert!(app.autotune.error.as_deref().unwrap().contains("Core-Cycler"));

        app.bench.running = false;
        app.runner.mark_in_flight_for_test(&CliAction::Status);
        assert!(app.admit_cli_action(autotune_apply_action(dry_run)).is_none());
        assert!(app.autotune.error.as_deref().unwrap().contains("already running"));
        assert!(app.disclaimer_modal.is_none());
        assert_eq!(app.autotune.last_report, previous);
    }
}

#[test]
fn autotune_apply_rechecks_obsolete_actions_at_confirmation_and_after_disclaimer() {
    let mut app = autotune_apply_app();
    app.disclaimer_accepted = false;
    app.persist_prefs = false;
    app.runner.use_queued_results_for_test();
    let preview = app.autotune_apply_preview_action().unwrap();
    let live = app.admit_cli_action(preview).unwrap().into_live();

    // Confirming a preview of a changed recommendation must not open the first-write disclaimer.
    let mut changed = app.autotune.last_report.clone().unwrap();
    changed.recommendation.as_mut().unwrap().insert(0, -8);
    let original = app.autotune.last_report.replace(changed.clone()).unwrap();
    assert!(app.admit_cli_action(live.clone()).is_none());
    assert!(app.disclaimer_modal.is_none());
    assert!(app.autotune.error.as_deref().unwrap().contains("Preview it again"));

    app.autotune.last_report = Some(original);
    assert!(app.admit_cli_action(live).is_none());
    let pending = app.disclaimer_modal.as_ref().unwrap();
    assert!(matches!(
        pending,
        CliAction::AutotuneApply { updates, dry_run: false }
            if updates == &AUTOTUNE_RECOMMENDATION
    ));

    // Accept the real pending disclaimer after the displayed recommendation became stale.
    app.autotune.last_report = Some(changed);
    app.accept_disclaimer_modal(&egui::Context::default());
    assert!(app.disclaimer_accepted);
    assert!(!app.runner.is_busy());
    assert!(app.disclaimer_modal.is_none());
    assert!(app.autotune.error.as_deref().unwrap().contains("Preview it again"));
}

#[test]
fn autotune_apply_error_refreshes_current_co_only_for_live_changes() {
    let ctx = egui::Context::default();
    let message = "Failed writing the second core; offsets may have changed.";
    let original = autotune_co_snapshot([-20, -21]);
    for (dry_run, readback_succeeds) in [(true, false), (false, true), (false, false)] {
        let mut app = autotune_apply_app();
        app.runner.use_queued_results_for_test();
        app.co_snapshot = Some(original.clone());
        app.co_editor.per_core = vec![-20, -21];
        let action = autotune_apply_action(dry_run);
        let result = if !dry_run && !readback_succeeds {
            ElevatedResult::HardwareClamped { message: message.into(), caps: Vec::new() }
        } else {
            ElevatedResult::Error { title: action.title(), message: message.into() }
        };
        app.dispatch_cli(action, &ctx);
        app.runner.send_result_for_test(result);
        app.drain_cli_results(&ctx);
        assert_eq!(app.autotune.error.as_deref(), Some(message));

        if dry_run {
            assert_eq!(app.co_snapshot.as_ref(), Some(&original));
            assert!(!app.autotune.offsets_uncertain);
            assert!(!app.runner.is_busy());
            continue;
        }
        assert!(app.co_snapshot.is_none());
        assert_eq!(app.runner.in_flight_label().unwrap(), CliAction::CoGet.title());

        if readback_succeeds {
            let actual = autotune_co_snapshot([-9, -21]);
            app.runner.send_result_for_test(ElevatedResult::Co(actual.clone()));
            app.drain_cli_results(&ctx);
            assert_eq!(app.co_snapshot.as_ref(), Some(&actual));
            assert_eq!(app.co_editor.per_core, [-9, -21]);
            assert!(app.autotune.co_readback_error.is_none());
        } else {
            app.runner.send_result_for_test(ElevatedResult::Error {
                title: CliAction::CoGet.title(),
                message: "SMU read failed".into(),
            });
            app.drain_cli_results(&ctx);
            assert!(app.co_snapshot.is_none());
            assert!(app.autotune.co_readback_error.as_deref().unwrap().contains("SMU read failed"));
        }
        assert_eq!(app.autotune.error.as_deref(), Some(message));
        assert!(!app.runner.is_busy());
    }
}

#[test]
fn autotune_live_apply_blocks_core_cycler_start() {
    let mut app = ZensmuApp::new_for_test(None, None);
    app.runner.mark_in_flight_for_test(&autotune_apply_action(false));
    app.start_bench(&egui::Context::default());

    assert!(!app.bench.running);
    assert!(app.bench.error.as_deref().unwrap().contains("recommendation"));
}

#[test]
fn gui_prefs_roundtrip_sanitization_and_corrupt_fallback() {
    let dir = std::env::temp_dir().join(format!("zensmu-gui-prefs-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let path = dir.join("nested/gui.toml");

    let saved = GuiPrefs {
        ui_zoom: 1.25,
        poll_interval_ms: 1000,
        sidebar_width: Some(296.0),
        active_tab: Tab::CurveOptimizer,
    };
    saved.save_to(&path).unwrap();
    let loaded = GuiPrefs::load_from(&path);
    assert_eq!(loaded, saved);

    // Out-of-bounds and non-finite values are clamped/reset safely.
    let dirty = GuiPrefs {
        ui_zoom: f32::NAN,
        poll_interval_ms: 999_999,
        sidebar_width: Some(9999.0),
        active_tab: Tab::PboLimits,
    }
    .sanitized();
    assert_eq!(dirty.ui_zoom, UI_ZOOM_DEFAULT);
    assert_eq!(dirty.poll_interval_ms, 500);
    assert_eq!(dirty.sidebar_width, Some(340.0));
    assert_eq!(dirty.active_tab, Tab::PboLimits);

    // Corrupt TOML falls back cleanly to defaults without panicking.
    fs::write(&path, "not valid toml = [[[").unwrap();
    assert_eq!(GuiPrefs::load_from(&path), GuiPrefs::default());

    let _ = fs::remove_dir_all(&dir);
}
