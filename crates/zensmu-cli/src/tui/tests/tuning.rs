use super::super::app::App;
use super::super::render::draw_ui;
use super::super::types::{
    ConfirmAction, FlashKind, MailboxState, TuneParam, TuneSection, TuneValue, ViewTab,
};
use super::{buffer_text, mock_9700x};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use zensmu_core::error::SmuStatus;
use zensmu_core::hw::identity::{detect_hardware, HardwareContext};
use zensmu_core::hw::profiles::capabilities_for;
use zensmu_core::hw::topology::CpuTopology;
use zensmu_core::ops::apu::ApuSetRequest;
use zensmu_core::ops::co;
use zensmu_core::ops::pm_table::{self, TelemetrySnapshot};
use zensmu_core::safety::snapshot::SnapshotStore;
use zensmu_core::transport::mock::MockTransport;
use zensmu_core::transport::SmuTransport;
use zensmu_core::types::{ApuPowerMode, Codename};

#[test]
fn tune_stage_dry_run_apply_and_rollback_co_and_pbo() {
    let (transport, hw) = mock_9700x();
    let tmp = tempfile::tempdir().unwrap();

    let mut app = App::new(500);
    app.test_allow_writes = true;
    app.snapshot_store = SnapshotStore::new(tmp.path().join("state"));
    app.poll_telemetry(&transport, &hw);
    app.refresh_mailbox(&transport, &hw);

    let press = |code| KeyEvent::new(code, KeyModifiers::NONE);

    // Jump straight to Tune tab via 't' (unselected by default so ←/→ navigate tabs);
    // press Home to enter first parameter (CO All-Core).
    assert!(!app.handle_key(press(KeyCode::Char('t')), &transport, &hw));
    assert_eq!(app.active_tab, ViewTab::Cpu);
    assert_eq!(app.selected_tune_param(&hw), None);
    app.handle_key(press(KeyCode::Home), &transport, &hw);
    assert_eq!(app.selected_tune_param(&hw), Some(TuneParam::CoAll));

    // Stage CO All-Core = -20 via 4 coarse decrements ('H' = -5 each)
    for _ in 0..4 {
        app.handle_key(press(KeyCode::Char('H')), &transport, &hw);
    }
    assert_eq!(
        app.staged.get(&TuneParam::CoAll),
        Some(&TuneValue::Int(-20))
    );

    // Jump sections twice: CurveOptimizer -> CurveShaper -> PBO
    app.handle_key(press(KeyCode::Char(']')), &transport, &hw);
    assert_eq!(
        app.selected_tune_param(&hw).map(TuneParam::section),
        Some(TuneSection::CurveShaper)
    );
    app.handle_key(press(KeyCode::Char(']')), &transport, &hw);
    assert_eq!(app.selected_tune_param(&hw), Some(TuneParam::PboPpt));

    // Live PPT on mock 9700X is 88 W; step +25 W twice -> 138 W
    app.handle_key(press(KeyCode::Char('L')), &transport, &hw);
    app.handle_key(press(KeyCode::Char('L')), &transport, &hw);
    assert_eq!(
        app.staged.get(&TuneParam::PboPpt),
        Some(&TuneValue::Int(138))
    );
    assert_eq!(app.staged_count(), 2);

    // Press 'a' to open Dry-Run Confirmation Modal (must NOT write to hardware yet)
    app.handle_key(press(KeyCode::Char('a')), &transport, &hw);
    let modal = app
        .confirm_modal
        .as_ref()
        .expect("confirm modal should open");
    assert_eq!(modal.ops.len(), 2);
    assert_eq!(modal.ops[0].target, "-20");
    assert_eq!(modal.ops[0].current.as_deref(), Some("0"));
    assert_eq!(modal.ops[1].target, "138 W");
    assert_eq!(modal.ops[1].current.as_deref(), Some("88 W"));

    // Verify hardware is still untouched before confirmation
    assert_eq!(co::get_co(&transport, &hw).unwrap().cores[0].margin, 0);
    assert_eq!(
        pm_table::read_telemetry(&transport, &hw)
            .unwrap()
            .ppt_limit_w,
        Some(88.0)
    );

    // Press 'y' to Confirm & Apply
    app.handle_key(press(KeyCode::Char('y')), &transport, &hw);
    assert!(app.confirm_modal.is_none());
    assert!(app.staged.is_empty());
    let (flash_msg, flash_kind) = app.active_flash().expect("success flash");
    assert_eq!(flash_kind, FlashKind::Success);
    assert!(flash_msg.contains("Applied 2 SMU operation(s)"));

    // Verify real hardware state in MockTransport updated and verified!
    let co_after = co::get_co(&transport, &hw).unwrap();
    assert!(co_after.cores.iter().all(|c| c.margin == -20));
    let telem_after = pm_table::read_telemetry(&transport, &hw).unwrap();
    assert_eq!(telem_after.ppt_limit_w, Some(138.0));

    // Snapshots were saved before mutation
    assert!(app.snapshot_store.load_boot_baseline().unwrap().is_some());
    assert!(app.snapshot_store.load_last_state().unwrap().is_some());

    // Press 'R' (uppercase) to preview Rollback, then confirm with Enter
    app.handle_key(press(KeyCode::Char('R')), &transport, &hw);
    assert!(app.confirm_modal.is_some());
    app.handle_key(press(KeyCode::Enter), &transport, &hw);
    assert!(app.confirm_modal.is_none());

    // Hardware rolled back cleanly to 0 CO and 88 W PPT
    assert!(co::get_co(&transport, &hw)
        .unwrap()
        .cores
        .iter()
        .all(|c| c.margin == 0));
    assert_eq!(
        pm_table::read_telemetry(&transport, &hw)
            .unwrap()
            .ppt_limit_w,
        Some(88.0)
    );
}

#[test]
fn retrying_a_partial_tui_rollback_uses_the_original_snapshot() {
    use zensmu_core::{
        ops::pbo::{set_pbo, PboSetRequest},
        session::capture_snapshot,
    };

    let (mock, hw) = mock_9700x();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::new(500);
    app.test_allow_writes = true;
    app.active_tab = ViewTab::Cpu;
    app.snapshot_store = SnapshotStore::new(tmp.path().into());
    let original = capture_snapshot(&mock, &hw).unwrap();
    app.snapshot_store.save_last_state(&original).unwrap();
    co::set_co_all(&mock, &hw, -15, false, false).unwrap();
    set_pbo(
        &mock,
        &hw,
        &PboSetRequest {
            ppt_w: Some(120),
            ..Default::default()
        },
        false,
        false,
    )
    .unwrap();
    let rollback = |app: &mut App| {
        let press = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.handle_key(press(KeyCode::Char('R')), &mock, &hw);
        assert!(app.confirm_modal.is_some());
        app.handle_key(press(KeyCode::Enter), &mock, &hw);
    };

    // CO restores successfully, but firmware temporarily clamps the PPT write.
    mock.set_clamp_ppt_w(Some(77));
    rollback(&mut app);
    assert!(co::get_co(&mock, &hw)
        .unwrap()
        .cores
        .iter()
        .all(|c| c.margin == 0));
    assert_eq!(
        pm_table::read_telemetry(&mock, &hw).unwrap().ppt_limit_w,
        Some(77.0)
    );
    let target_after_failure = app.snapshot_store.load_last_state().unwrap().unwrap();

    mock.set_clamp_ppt_w(None);
    rollback(&mut app);
    let restored = pm_table::read_telemetry(&mock, &hw).unwrap().ppt_limit_w;
    assert_eq!(
        (target_after_failure.ppt_w, restored),
        (original.ppt_w, Some(88.0))
    );
    assert!(co::get_co(&mock, &hw)
        .unwrap()
        .cores
        .iter()
        .all(|c| c.margin == 0));
    assert_eq!(
        app.snapshot_store.load_last_state().unwrap().unwrap(),
        original
    );
}

#[test]
fn tune_restores_changed_limits_after_a_partial_apply_failure() {
    let transport = MockTransport::phoenix_apu();
    let hw = detect_hardware(&transport, false).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::new(500);
    app.active_tab = ViewTab::Cpu;
    app.test_allow_writes = true;
    app.snapshot_store = SnapshotStore::new(tmp.path().join("state"));
    app.poll_telemetry(&transport, &hw);
    app.refresh_mailbox(&transport, &hw);
    app.staged.insert(TuneParam::PboTctl, TuneValue::Int(80));
    app.staged.insert(TuneParam::ApuFast, TuneValue::Int(50));
    app.staged.insert(TuneParam::ApuSlow, TuneValue::Int(40));
    transport.set_reject_opcode(0x16, SmuStatus::Failed);
    transport.set_reject_opcode(0x33, SmuStatus::Failed);

    let press = |key| KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE);
    app.handle_key(press('a'), &transport, &hw);
    assert!(app.confirm_modal.is_some());
    app.handle_key(press('y'), &transport, &hw);

    let limits = pm_table::read_telemetry(&transport, &hw).unwrap();
    assert_eq!(limits.tctl_limit_c, Some(85.0));
    assert_eq!(limits.ppt_limit_w, Some(45.0));
    assert_eq!(limits.slow_limit_w, Some(35.0));
    assert_eq!(app.staged.len(), 3);
    let (message, kind) = app.active_flash().unwrap();
    assert_eq!(kind, FlashKind::Error);
    assert!(message.contains("0x33"), "{message}");
    assert!(message.contains("restored previous limits"), "{message}");
}

#[test]
fn tune_does_not_attempt_limit_rollback_before_the_limit_phase() {
    let (transport, hw) = mock_9700x();
    let setter = hw.capabilities.set_co_all_cores.unwrap();
    transport.set_reject_opcode(setter.primary.opcode, SmuStatus::Failed);
    if let Some(fallback) = setter.fallback {
        transport.set_reject_opcode(fallback.opcode, SmuStatus::Failed);
    }

    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::new(500);
    app.active_tab = ViewTab::Cpu;
    app.test_allow_writes = true;
    app.snapshot_store = SnapshotStore::new(tmp.path().join("state"));
    app.poll_telemetry(&transport, &hw);
    app.refresh_mailbox(&transport, &hw);
    app.staged.insert(TuneParam::CoAll, TuneValue::Int(-10));
    app.staged.insert(TuneParam::PboPpt, TuneValue::Int(100));

    let press = |key| KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE);
    app.handle_key(press('a'), &transport, &hw);
    assert!(app.confirm_modal.is_some());
    app.handle_key(press('y'), &transport, &hw);

    let (message, kind) = app.active_flash().unwrap();
    assert_eq!(kind, FlashKind::Error);
    assert!(message.contains("SMU rejected command"), "{message}");
    assert!(!message.contains("limit changes to restore"), "{message}");
    assert_eq!(
        pm_table::read_telemetry(&transport, &hw)
            .unwrap()
            .ppt_limit_w,
        Some(88.0)
    );
}

#[test]
fn tune_refuses_unprivileged_write_and_guards_extreme_values() {
    let (transport, hw) = mock_9700x();
    let mut app = App::new(500);
    app.is_root = false;
    app.test_allow_writes = false;
    app.poll_telemetry(&transport, &hw);
    app.refresh_mailbox(&transport, &hw);

    let press = |code| KeyEvent::new(code, KeyModifiers::NONE);
    app.handle_key(press(KeyCode::Char('t')), &transport, &hw);
    app.handle_key(press(KeyCode::Home), &transport, &hw);

    // Stage CO = -10, open modal, attempt confirm while unprivileged -> must refuse
    app.handle_key(press(KeyCode::Char('H')), &transport, &hw);
    app.handle_key(press(KeyCode::Char('H')), &transport, &hw);
    app.handle_key(press(KeyCode::Enter), &transport, &hw);
    assert!(app.confirm_modal.is_some());

    // Unprivileged preview modal must NOT show misleading "Confirm & Apply" button
    let backend = TestBackend::new(120, 36);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
    let unpriv_modal = buffer_text(&terminal);
    assert!(unpriv_modal.contains("READ-ONLY"));
    assert!(unpriv_modal.contains("Close Preview"));
    assert!(!unpriv_modal.contains("Confirm & Apply"));

    app.handle_key(press(KeyCode::Char('y')), &transport, &hw);
    assert!(app.confirm_modal.is_none());
    let (msg, kind) = app.active_flash().unwrap();
    assert_eq!(kind, FlashKind::Error);
    assert!(msg.contains("root required"));
    let (alert_msg, alert_kind) = app
        .last_alert
        .as_ref()
        .expect("unprivileged refusal must populate Last Event alert card");
    assert_eq!(*alert_kind, FlashKind::Error);
    assert!(alert_msg.contains("root required"));
    assert_eq!(co::get_co(&transport, &hw).unwrap().cores[0].margin, 0);

    // Now test extreme guard: CO = -40 (below soft_min -35) blocked when allow_extreme = false
    app.test_allow_writes = true;
    for _ in 0..6 {
        app.handle_key(press(KeyCode::Char('H')), &transport, &hw);
    }
    assert_eq!(
        app.staged.get(&TuneParam::CoAll),
        Some(&TuneValue::Int(-40))
    );
    app.handle_key(press(KeyCode::Char('a')), &transport, &hw);
    assert!(app.confirm_modal.is_none());
    let (msg, kind) = app.active_flash().unwrap();
    assert_eq!(kind, FlashKind::Error);
    assert!(msg.contains("soft limit"));

    // Toggle Allow Extreme ('x'), now dry-run preview succeeds
    app.handle_key(press(KeyCode::Char('x')), &transport, &hw);
    assert!(app.allow_extreme);
    app.handle_key(press(KeyCode::Char('a')), &transport, &hw);
    assert!(app.confirm_modal.is_some());

    // Cancel with Esc, then 'u' discards all staged changes
    app.handle_key(press(KeyCode::Esc), &transport, &hw);
    assert!(app.confirm_modal.is_none());
    app.handle_key(press(KeyCode::Char('u')), &transport, &hw);
    assert!(app.staged.is_empty());
}

#[test]
fn renders_tune_tab_and_confirm_modal_without_tty() {
    let (transport, hw) = mock_9700x();
    let mut app = App::new(500);
    app.test_allow_writes = true;
    app.poll_telemetry(&transport, &hw);
    app.refresh_mailbox(&transport, &hw);

    let press = |code| KeyEvent::new(code, KeyModifiers::NONE);
    app.handle_key(press(KeyCode::Char('2')), &transport, &hw);
    app.handle_key(press(KeyCode::Home), &transport, &hw);
    app.handle_key(press(KeyCode::Char('H')), &transport, &hw);
    app.handle_key(press(KeyCode::Char(']')), &transport, &hw);
    app.handle_key(press(KeyCode::Char(']')), &transport, &hw);
    app.handle_key(press(KeyCode::Char('L')), &transport, &hw);

    for (w, h) in [(120u16, 36u16), (80, 24)] {
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();

        // Render Tab 2 (CPU) with staged changes
        app.confirm_modal = None;
        terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
        let text = buffer_text(&terminal);
        assert!(text.contains("2:CPU"), "expected 2:CPU tab at {w}x{h}");
        assert!(text.contains("*2"), "expected *2 staged badge at {w}x{h}");
        assert!(
            text.contains("Live Telemetry"),
            "expected Live Telemetry strip at {w}x{h}"
        );
        assert!(text.contains("PPT"), "expected PPT telemetry at {w}x{h}");

        // Open Dry-Run Confirmation Modal and render cleanly
        app.handle_key(press(KeyCode::Char('a')), &transport, &hw);
        assert!(app.confirm_modal.is_some());
        terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
        let modal_text = buffer_text(&terminal);
        assert!(
            modal_text.contains("Dry-Run Preview"),
            "expected modal title at {w}x{h}"
        );
        assert!(
            modal_text.contains("Confirm & Apply"),
            "expected confirm button at {w}x{h}"
        );
        assert!(modal_text.contains("0x"), "expected hex opcode at {w}x{h}");
        assert!(
            modal_text.contains("→"),
            "expected current→target arrow at {w}x{h}"
        );
    }
}

#[test]
fn tune_hides_curve_shaper_when_firmware_unsupported() {
    let (transport, hw) = mock_9700x();
    let mut app = App::new(500);
    app.poll_telemetry(&transport, &hw);
    app.refresh_mailbox(&transport, &hw);
    app.shaper_state = MailboxState::FirmwareUnsupported("0xFE".to_string());
    app.active_tab = ViewTab::Cpu;

    // No Shaper params should be exposed as interactive controls
    let params = app.tune_params(&hw);
    assert!(
        !params.iter().any(|p| matches!(p, TuneParam::Shaper { .. })),
        "Curve Shaper controls must be hidden when FirmwareUnsupported"
    );

    // Navigate down near the Curve Shaper banner so it's scrolled into view, and render
    app.tune_cursor_active = true;
    app.tune_selected = params
        .iter()
        .position(|p| matches!(p, TuneParam::PboPpt))
        .unwrap_or(0);

    for (w, h) in [(120u16, 36u16), (80, 24)] {
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
        let text = buffer_text(&terminal);
        assert!(
            text.contains("Not exposed by SMU") && text.contains("0xFE"),
            "expected FirmwareUnsupported banner at {w}x{h}, got:\n{text}"
        );
    }
}

#[test]
fn tune_exposes_apu_dptc_controls_on_apu() {
    let transport = MockTransport::granite_ridge_9700x();
    for codename in [Codename::Lucienne, Codename::Phoenix] {
        let mut driver = transport.read_info().unwrap();
        driver.codename_id = codename as u32;
        let hw = HardwareContext {
            driver,
            codename,
            cpuid: None,
            topology: CpuTopology::synthetic(1, 8, 2),
            capabilities: capabilities_for(codename).unwrap(),
        };

        let mut app = App::new(500);
        app.active_tab = ViewTab::Cpu;
        let params = app.tune_params(&hw);
        for expected in [
            TuneParam::ApuStapm,
            TuneParam::ApuStapmTime,
            TuneParam::ApuFast,
            TuneParam::ApuSlow,
            TuneParam::ApuSlowTime,
            TuneParam::ApuApuSlow,
            TuneParam::ApuTdcSoc,
            TuneParam::ApuEdcSoc,
            TuneParam::ApuSkinTemp,
            TuneParam::ApuDgpuSkinTemp,
            TuneParam::ApuPowerMode,
        ] {
            assert!(
                params.contains(&expected),
                "missing APU control {expected:?} on {codename:?}"
            );
        }

        // Populate live APU telemetry and verify live_param_value reads all APU limits
        app.telemetry = Some(TelemetrySnapshot {
            codename,
            table_version: if codename == Codename::Lucienne {
                0x0037_0005
            } else {
                0x004C_0006
            },
            table_size: 0x8C8,
            ppt_limit_w: Some(30.0),
            ppt_value_w: Some(18.0),
            tdc_limit_a: Some(35.0),
            tdc_value_a: Some(12.0),
            edc_limit_a: Some(50.0),
            edc_value_a: Some(20.0),
            tctl_limit_c: Some(95.0),
            tctl_value_c: Some(61.0),
            ccd_temps_c: std::collections::BTreeMap::new(),
            stapm_limit_w: Some(25.0),
            stapm_value_w: Some(15.0),
            slow_limit_w: Some(28.0),
            slow_value_w: Some(16.0),
            apu_slow_limit_w: Some(22.0),
            apu_slow_value_w: Some(14.0),
            tdc_soc_limit_a: Some(20.0),
            tdc_soc_value_a: Some(8.5),
            edc_soc_limit_a: Some(35.0),
            edc_soc_value_a: Some(14.0),
            apu_skin_temp_limit_c: Some(45.0),
            apu_skin_temp_value_c: Some(39.0),
            dgpu_skin_temp_limit_c: Some(55.0),
            dgpu_skin_temp_value_c: Some(42.0),
            fclk_mhz: Some(1600.0),
            uclk_mhz: Some(1600.0),
            mclk_mhz: Some(1600.0),
            vddcr_soc_v: Some(0.95),
            vddcr_misc_v: None,
            cldo_vddp_v: None,
            cldo_vddg_iod_v: None,
            cldo_vddg_ccd_v: None,
            vcore_v: None,
            soc_power_w: None,
            throttle: None,
            board_sensors: None,
        });

        assert_eq!(
            app.live_param_value(TuneParam::ApuStapm),
            Some(TuneValue::Int(25))
        );
        assert_eq!(app.live_param_value(TuneParam::ApuStapmTime), None);
        assert_eq!(
            app.live_param_value(TuneParam::ApuFast),
            Some(TuneValue::Int(30))
        );
        assert_eq!(
            app.live_param_value(TuneParam::ApuSlow),
            Some(TuneValue::Int(28))
        );
        assert_eq!(app.live_param_value(TuneParam::ApuSlowTime), None);
        assert_eq!(
            app.live_param_value(TuneParam::ApuApuSlow),
            Some(TuneValue::Int(22))
        );
        assert_eq!(
            app.live_param_value(TuneParam::ApuTdcSoc),
            Some(TuneValue::Int(20))
        );
        assert_eq!(
            app.live_param_value(TuneParam::ApuEdcSoc),
            Some(TuneValue::Int(35))
        );
        assert_eq!(
            app.live_param_value(TuneParam::ApuSkinTemp),
            Some(TuneValue::Int(45))
        );
        assert_eq!(
            app.live_param_value(TuneParam::ApuDgpuSkinTemp),
            Some(TuneValue::Int(55))
        );
        assert_eq!(
            app.live_param_value(TuneParam::ApuPowerMode),
            Some(TuneValue::PowerMode(None))
        );

        // Stage EVERY APU parameter and open dry-run preview modal
        app.staged.insert(TuneParam::ApuStapm, TuneValue::Int(35));
        app.staged
            .insert(TuneParam::ApuStapmTime, TuneValue::Int(120));
        app.staged.insert(TuneParam::ApuFast, TuneValue::Int(45));
        app.staged.insert(TuneParam::ApuSlow, TuneValue::Int(38));
        app.staged
            .insert(TuneParam::ApuSlowTime, TuneValue::Int(10));
        app.staged.insert(TuneParam::ApuApuSlow, TuneValue::Int(30));
        app.staged.insert(TuneParam::ApuTdcSoc, TuneValue::Int(25));
        app.staged.insert(TuneParam::ApuEdcSoc, TuneValue::Int(45));
        app.staged
            .insert(TuneParam::ApuSkinTemp, TuneValue::Int(50));
        app.staged
            .insert(TuneParam::ApuDgpuSkinTemp, TuneValue::Int(60));
        app.staged.insert(
            TuneParam::ApuPowerMode,
            TuneValue::PowerMode(Some(ApuPowerMode::MaxPerformance)),
        );

        app.open_staged_dry_run_modal(&transport, &hw);
        let modal = app
            .confirm_modal
            .as_ref()
            .expect("dry-run modal should open for all 11 APU params");
        assert_eq!(
            modal.ops.len(),
            11,
            "expected 11 planned APU ops on {codename:?}"
        );
        match &modal.action {
            ConfirmAction::ApplyStaged { apu: Some(req), .. } => {
                assert_eq!(
                    req,
                    &ApuSetRequest {
                        stapm_w: Some(35),
                        stapm_time_s: Some(120),
                        fast_w: Some(45),
                        slow_w: Some(38),
                        slow_time_s: Some(10),
                        apu_slow_w: Some(30),
                        tdc_soc_a: Some(25),
                        edc_soc_a: Some(45),
                        apu_skin_temp_c: Some(50),
                        dgpu_skin_temp_c: Some(60),
                        power_mode: Some(ApuPowerMode::MaxPerformance),
                    }
                );
            }
            other => panic!("expected ApplyStaged with ApuSetRequest, got {other:?}"),
        }
        // Verify live current enrichment on dry-run ops
        assert_eq!(modal.ops[0].current.as_deref(), Some("25 W"));
        assert_eq!(modal.ops[6].current.as_deref(), Some("20 A"));
        assert_eq!(modal.ops[7].current.as_deref(), Some("35 A"));
        assert_eq!(modal.ops[8].current.as_deref(), Some("45 C"));
        assert_eq!(modal.ops[9].current.as_deref(), Some("55 C"));

        // Render Monitor Overview, ClocksRails, and Tune tabs with APU telemetry at both sizes
        app.confirm_modal = None;
        app.tune_cursor_active = true;
        app.tune_selected = params
            .iter()
            .position(|p| *p == TuneParam::ApuStapm)
            .unwrap();
        for (w, h) in [(120u16, 36u16), (80, 24)] {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).unwrap();

            app.active_tab = ViewTab::Monitor;
            terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
            let overview_text = buffer_text(&terminal);
            assert!(
                overview_text.contains("STAPM"),
                "Monitor should show STAPM on {codename:?} at {w}x{h}"
            );
            assert!(
                overview_text.contains("SoCTD"),
                "Monitor should show SoC TDC on {codename:?} at {w}x{h}"
            );
            assert!(
                overview_text.contains("ASkin"),
                "Monitor should show APU Skin on {codename:?} at {w}x{h}"
            );

            app.active_tab = ViewTab::Cpu;
            terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
            let tune_text = buffer_text(&terminal);
            assert!(
                tune_text.contains("STAPM"),
                "Tune telemetry strip should show STAPM on {codename:?} at {w}x{h}"
            );
        }
    }
}

#[test]
fn tune_reports_accepted_limit_without_pm_readback() {
    let (transport, mut hw) = mock_9700x();
    hw.driver.has_pm_table = false;
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::new(500);
    app.active_tab = ViewTab::Cpu;
    app.test_allow_writes = true;
    app.snapshot_store = SnapshotStore::new(tmp.path().join("state"));
    app.refresh_mailbox(&transport, &hw);
    app.staged.insert(TuneParam::PboTctl, TuneValue::Int(85));

    let press = |key| KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE);
    app.handle_key(press('a'), &transport, &hw);
    assert!(app.confirm_modal.is_some());
    app.handle_key(press('y'), &transport, &hw);

    assert!(app.staged.is_empty());
    let (message, kind) = app.active_flash().unwrap();
    assert_eq!(kind, FlashKind::Warn);
    assert!(message.contains("readback unavailable"), "{message}");
    assert!(message.contains("Tctl"), "{message}");
}

#[test]
fn tune_first_write_shows_disclaimer_and_persists_ack() {
    let (transport, hw) = mock_9700x();
    let tmp = tempfile::tempdir().unwrap();
    let ack_path = tmp.path().join("disclaimer.ack");
    let mut app = App::new(500);
    app.active_tab = ViewTab::Cpu;
    app.test_allow_writes = true;
    app.disclaimer_accepted = false;
    app.disclaimer_ack_path_override = Some(ack_path.clone());
    app.snapshot_store = SnapshotStore::new(tmp.path().join("state"));
    app.refresh_mailbox(&transport, &hw);
    app.staged.insert(TuneParam::CoAll, TuneValue::Int(-15));

    let press = |key| KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE);

    // Confirming dry-run modal triggers the first-write disclaimer without writing yet
    app.handle_key(press('a'), &transport, &hw);
    assert!(app.confirm_modal.is_some());
    app.handle_key(press('y'), &transport, &hw);
    assert!(app.confirm_modal.is_none());
    assert!(app.disclaimer_modal.is_some());
    assert!(!ack_path.exists());
    assert_eq!(
        app.staged.get(&TuneParam::CoAll),
        Some(&TuneValue::Int(-15))
    );

    // Render disclaimer modal cleanly at narrow and wide terminal sizes
    for (w, h) in [(80u16, 24u16), (120, 36)] {
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
        let rendered = buffer_text(&terminal);
        assert!(rendered.contains("Hardware Tuning Risk Disclaimer"));
    }

    // Declining keeps disclaimer unaccepted and sends no SMU writes
    app.handle_key(press('n'), &transport, &hw);
    assert!(app.disclaimer_modal.is_none());
    assert!(!app.disclaimer_accepted);
    assert!(!ack_path.exists());

    // Accepting persists the marker file and executes the staged write immediately
    app.handle_key(press('a'), &transport, &hw);
    app.handle_key(press('y'), &transport, &hw);
    assert!(app.disclaimer_modal.is_some());
    app.handle_key(press('y'), &transport, &hw);
    assert!(app.disclaimer_modal.is_none());
    assert!(app.disclaimer_accepted);
    assert!(ack_path.is_file());
    assert!(app.staged.is_empty());

    // Subsequent writes no longer show the disclaimer
    app.staged.insert(TuneParam::CoAll, TuneValue::Int(-10));
    app.handle_key(press('a'), &transport, &hw);
    app.handle_key(press('y'), &transport, &hw);
    assert!(app.disclaimer_modal.is_none());
    assert!(app.staged.is_empty());

    // Reset/recovery actions bypass the disclaimer even when unaccepted
    app.disclaimer_accepted = false;
    app.handle_key(press('Z'), &transport, &hw);
    assert!(app.confirm_modal.is_some());
    app.handle_key(press('y'), &transport, &hw);
    assert!(app.disclaimer_modal.is_none());
}

#[test]
fn closing_sweep_joins_workload_and_restores_the_configured_transport() {
    check_closing_sweep(false, false);
}

#[test]
fn closing_sweep_reports_failed_recovery_even_when_cancelled() {
    check_closing_sweep(true, false);
}

#[test]
fn terminal_io_failure_reports_and_waits_for_failed_sweep_recovery() {
    check_closing_sweep(true, true);
}

fn check_closing_sweep(reject_recovery: bool, terminal_failure: bool) {
    use std::{
        sync::Arc,
        thread,
        time::{Duration, Instant},
    };
    use zensmu_core::{
        bench::sweep::{SweepConfig, SweepWorkload},
        safety::persist::PersistPaths,
    };
    let (mock, hw) = mock_9700x();
    let mock = Arc::new(mock);
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("chosen-state");
    let guard_path = temp.path().join("chosen-guard");
    let paths = PersistPaths {
        guard_path: guard_path.clone(),
        ..Default::default()
    };
    let mut app = App::with_runtime(100, mock.clone(), SnapshotStore::new(state.clone()), paths);
    assert_eq!(app.persist_paths.guard_path, guard_path);
    let marker = temp.path().join("workload-started");
    let command = SweepWorkload::Command {
        program: "sh".into(),
        args: vec![
            "-c".into(),
            r#"sleep 15 & printf '%s\n' "$!" > "$1.tmp"; mv "$1.tmp" "$1"; wait"#.into(),
            "sweep".into(),
            marker.display().to_string(),
        ],
    };
    let cfg = SweepConfig {
        steps: vec![-5],
        workload: command,
        sample_interval_ms: 100,
        cooldown_secs: 0,
        allow_extreme: false,
        inherit_cmd_output: false,
        per_core: false,
        refine_step_one: false,
        soak: false,
        memory_percent: None,
    };
    app.start_undervolt_sweep(mock.as_ref(), &hw, cfg, false);
    assert!(app.bench.running, "{:?}", app.status_flash);
    let start = Instant::now();
    while !marker.is_file() && start.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(marker.is_file());
    assert_eq!(co::get_co(mock.as_ref(), &hw).unwrap().cores[0].margin, -5);
    let pid: u32 = std::fs::read_to_string(&marker)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let descendant_running = || match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        // A killed descendant can remain a zombie until the system reaper collects it.
        Ok(stat) => !matches!(stat.rsplit_once(") ").unwrap().1.as_bytes()[0], b'Z' | b'X'),
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound
                || error.raw_os_error() == Some(libc::ESRCH) =>
        {
            false
        }
        Err(error) => panic!("could not read workload state: {error}"),
    };
    assert!(descendant_running());
    if reject_recovery {
        let setter = hw.capabilities.set_co_per_core.unwrap();
        mock.set_reject_opcode(setter.primary.opcode, SmuStatus::Failed);
        if let Some(fallback) = setter.fallback {
            mock.set_reject_opcode(fallback.opcode, SmuStatus::Failed);
        }
    }

    let start = Instant::now();
    let terminal_result = if terminal_failure {
        Err(std::io::Error::other("terminal disconnected"))
    } else {
        Ok(())
    };
    let result = super::super::finish_tui(&mut app, terminal_result);
    if reject_recovery {
        let message = result.unwrap_err().to_string();
        assert!(message.contains("failed to restore"), "{message}");
        assert_eq!(message.contains("terminal disconnected"), terminal_failure);
    } else {
        result.unwrap();
    }
    while descendant_running() && start.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(!descendant_running());
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(state.join("last-state.json").is_file());
    assert_eq!(
        co::get_co(mock.as_ref(), &hw).unwrap().cores[0].margin,
        if reject_recovery { -5 } else { 0 }
    );
}

#[test]
fn sweep_refuses_to_mutate_if_cpu_curve_cannot_be_restored() {
    use zensmu_core::bench::sweep::{SweepConfig, SweepWorkload};
    let mock = std::sync::Arc::new(MockTransport::phoenix_apu());
    let mut hw = detect_hardware(mock.as_ref(), false).unwrap();
    hw.codename = Codename::StrixPoint;
    hw.topology = CpuTopology::synthetic(1, 8, 2);
    hw.capabilities = capabilities_for(hw.codename).unwrap();
    let cfg = SweepConfig {
        steps: vec![-5],
        workload: SweepWorkload::Command {
            program: "true".into(),
            args: vec![],
        },
        sample_interval_ms: 100,
        cooldown_secs: 0,
        allow_extreme: false,
        inherit_cmd_output: false,
        per_core: false,
        refine_step_one: false,
        soak: false,
        memory_percent: None,
    };
    zensmu_core::bench::sweep::validate_sweep_config(mock.as_ref(), &cfg, &hw).unwrap();
    let fixture = tempfile::tempdir().unwrap();
    let mut app = App::with_runtime(
        100,
        mock.clone(),
        SnapshotStore::new(fixture.path().into()),
        Default::default(),
    );
    app.start_undervolt_sweep(mock.as_ref(), &hw, cfg, false);
    assert!(!app.bench.running);
    let op = hw.capabilities.set_co_all_cores.unwrap().primary;
    assert!(!mock
        .history()
        .iter()
        .any(|entry| entry.mailbox == op.mailbox && entry.opcode == op.opcode));
    assert!(app
        .status_flash
        .unwrap()
        .0
        .contains("no restorable original value"));
}

#[test]
fn retry_keeps_the_original_sweep_baseline_until_verified() {
    use std::{
        sync::Arc,
        thread,
        time::{Duration, Instant},
    };
    use zensmu_core::bench::sweep::{SweepConfig, SweepWorkload};

    let (mock, hw) = mock_9700x();
    let mock = Arc::new(mock);
    let temp = tempfile::tempdir().unwrap();
    let mut app = App::with_runtime(
        100,
        mock.clone(),
        SnapshotStore::new(temp.path().into()),
        Default::default(),
    );
    let mut config = SweepConfig {
        steps: vec![-5],
        workload: SweepWorkload::Command {
            program: "true".into(),
            args: vec![],
        },
        sample_interval_ms: 100,
        cooldown_secs: 0,
        allow_extreme: false,
        inherit_cmd_output: false,
        per_core: false,
        refine_step_one: false,
        soak: false,
        memory_percent: None,
    };
    let setter = hw.capabilities.set_co_per_core.unwrap();
    mock.set_reject_opcode(setter.primary.opcode, SmuStatus::Failed);
    if let Some(alternate) = setter.fallback {
        mock.set_reject_opcode(alternate.opcode, SmuStatus::Failed);
    }
    let complete = |app: &mut App| {
        let start = Instant::now();
        while app.bench.running && start.elapsed() < Duration::from_secs(5) {
            app.drain_bench_events(mock.as_ref(), &hw);
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!app.bench.running);
    };
    app.start_undervolt_sweep(mock.as_ref(), &hw, config.clone(), false);
    complete(&mut app);
    assert_eq!(co::get_co(mock.as_ref(), &hw).unwrap().cores[0].margin, -5);
    let original_file = std::fs::read(app.snapshot_store.last_state_path()).unwrap();
    let original_error = app.bench.stop_and_join().unwrap_err().to_string();

    config.steps = vec![0];
    app.start_undervolt_sweep(mock.as_ref(), &hw, config.clone(), false);
    assert!(!app.bench.running);
    assert_eq!(
        app.bench.stop_and_join().unwrap_err().to_string(),
        original_error
    );
    assert_eq!(
        std::fs::read(app.snapshot_store.last_state_path()).unwrap(),
        original_file
    );
    assert_eq!(co::get_co(mock.as_ref(), &hw).unwrap().cores[0].margin, -5);

    // A user restored the original CPU CO through the independent all-core setter.
    co::set_co_all(mock.as_ref(), &hw, 0, false, false).unwrap();
    app.start_undervolt_sweep(mock.as_ref(), &hw, config, false);
    assert!(app.bench.running);
    complete(&mut app);
    app.bench.stop_and_join().unwrap();
    assert!(app.bench.sweep_report.as_ref().unwrap().passed);
}

#[test]
fn staged_mobile_ppt_aliases_must_agree_before_any_write() {
    let mock = MockTransport::phoenix_apu();
    let mut hw = detect_hardware(&mock, false).unwrap();
    hw.codename = Codename::StrixPoint;
    hw.capabilities = capabilities_for(hw.codename).unwrap();
    hw.topology = CpuTopology::synthetic(1, 8, 2);
    let mut app = App::new(100);
    app.staged.insert(TuneParam::PboPpt, TuneValue::Int(50));
    for (fast, agrees) in [(60, false), (50, true)] {
        app.staged.insert(TuneParam::ApuFast, TuneValue::Int(fast));
        let pbo = app.collect_staged_pbo_request().unwrap();
        let apu = app.collect_staged_apu_request().unwrap();
        let before = mock.history().len();
        let preview = app.plan_staged_ops(
            &mock,
            &hw,
            Some(-5),
            &[],
            None,
            &[],
            Some(&pbo),
            Some(&apu),
            false,
        );
        let applied = App::apply_staged_tuning(
            &mock,
            &hw,
            Some(-5),
            &[],
            None,
            &[],
            Some(&pbo),
            Some(&apu),
            &mut Default::default(),
            false,
        );
        if agrees {
            preview.unwrap();
            applied.unwrap();
        } else {
            assert!(
                preview.is_err() && applied.is_err(),
                "preview={preview:?}, applied={applied:?}"
            );
            assert_eq!(
                mock.history().len(),
                before,
                "conflicting PPT aliases must be rejected before the preceding CO operation"
            );
        }
    }
}

#[test]
fn tune_hides_single_ccd_clutter_shows_stock_defaults_and_reverts_to_stock() {
    use zensmu_core::ops::pbo::{self, PboSetRequest};

    let (transport, hw) = mock_9700x();
    assert_eq!(hw.topology.ccd_count, 1);
    let tmp = tempfile::tempdir().unwrap();

    // Tune CO=-10 and PPT=110W / Tctl=75°C so live differs from stock
    co::set_co_all(&transport, &hw, -10, false, false).unwrap();
    pbo::set_pbo(
        &transport,
        &hw,
        &PboSetRequest {
            ppt_w: Some(110),
            tctl_c: Some(75),
            ..Default::default()
        },
        false,
        false,
    )
    .unwrap();

    let mut app = App::new(500);
    app.test_allow_writes = true;
    app.snapshot_store = SnapshotStore::new(tmp.path().join("state"));
    app.poll_telemetry(&transport, &hw);
    app.refresh_mailbox(&transport, &hw);

    let press = |code| KeyEvent::new(code, KeyModifiers::NONE);

    // Tab 2 (CPU): omit "(CCD0" labels, show Stock column + [TUNED:...] badge
    app.active_tab = ViewTab::Cpu;
    let backend = TestBackend::new(120, 36);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
    let tune_text = buffer_text(&terminal);
    assert!(tune_text.contains("CO Core 0"), "{tune_text}");
    assert!(!tune_text.contains("(CCD0"), "{tune_text}");
    assert!(tune_text.contains("Stock"), "{tune_text}");
    assert!(tune_text.contains("TUNED:"), "{tune_text}");

    // Pressing '0' on PPT Limit stages fused stock 88 W
    let params = app.tune_params(&hw);
    app.tune_cursor_active = true;
    app.tune_selected = params.iter().position(|p| *p == TuneParam::PboPpt).unwrap();
    app.handle_key(press(KeyCode::Char('0')), &transport, &hw);
    assert_eq!(
        app.staged.get(&TuneParam::PboPpt),
        Some(&TuneValue::Int(88))
    );

    // Pressing 'D' previews Revert to Factory Stock and applies cleanly
    app.handle_key(press(KeyCode::Char('D')), &transport, &hw);
    let modal = app
        .confirm_modal
        .as_ref()
        .expect("D should open Revert to Factory Stock preview");
    assert!(modal.title.contains("Revert to Factory Stock"));
    assert!(modal.ops.len() >= 3);

    app.handle_key(press(KeyCode::Char('y')), &transport, &hw);
    assert!(app.confirm_modal.is_none());
    assert!(app.staged.is_empty());
    assert!(
        app.acpi_report.cpufreq.is_none(),
        "refresh_acpi_report() must remain hermetic in tests and not read host cpufreq/boost"
    );
    assert_eq!(app.tuned_param_count(&hw), 0);
    assert!(co::get_co(&transport, &hw)
        .unwrap()
        .cores
        .iter()
        .all(|c| c.margin == 0));
    let telem = pm_table::read_telemetry(&transport, &hw).unwrap();
    assert_eq!(telem.ppt_limit_w, Some(88.0));
    assert_eq!(telem.tctl_limit_c, Some(95.0));
}

#[test]
fn responsive_header_menu_tab5_and_scrollable_help_never_clip() {
    let (transport, hw) = mock_9700x();
    let mut app = App::new(500);
    app.poll_telemetry(&transport, &hw);
    app.refresh_mailbox(&transport, &hw);
    app.staged.insert(TuneParam::CoAll, TuneValue::Int(-10));

    let press = |code| KeyEvent::new(code, KeyModifiers::NONE);

    // Menu bar must keep all 5 tabs + help key visible across narrow, medium, and wide sizes
    for (w, h) in [(60u16, 20u16), (78, 28), (88, 30), (128, 36)] {
        app.show_help = false;
        app.active_tab = ViewTab::Test;
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
        let text = buffer_text(&terminal);
        assert!(text.contains("5:"), "missing tab 5 at {w}x{h}:\n{text}");
        assert!(text.contains('?'), "missing help tab at {w}x{h}:\n{text}");
        assert!(
            !text.contains("[?:He\n") && !text.contains("[?:He "),
            "help tab clipped at {w}x{h}:\n{text}"
        );

        // Help popup opens cleanly and scrolls on short terminals without panicking
        app.handle_key(press(KeyCode::Char('?')), &transport, &hw);
        assert!(app.show_help);
        terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
        let help_top = buffer_text(&terminal);
        assert!(
            help_top.contains("Navigation & Telemetry"),
            "help top missing at {w}x{h}:\n{help_top}"
        );
        app.handle_key(press(KeyCode::End), &transport, &hw);
        terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
        let help_bottom = buffer_text(&terminal);
        assert!(
            help_bottom.contains("Safety & Privileges"),
            "help bottom unreachable via scroll at {w}x{h}:\n{help_bottom}"
        );
        app.handle_key(press(KeyCode::Esc), &transport, &hw);
        assert!(!app.show_help);
        assert_eq!(app.help_scroll, 0);
    }
}
