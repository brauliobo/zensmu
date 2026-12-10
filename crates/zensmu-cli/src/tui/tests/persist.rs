use super::super::app::{default_persist_status, App};
use super::super::render::{draw_ui, param_bounds_summary};
use super::super::types::{ConfirmAction, FlashKind, TuneParam, TuneValue, ViewTab};
use super::{buffer_text, mock_9700x};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use zensmu_core::report::SystemBoardInfo;
use zensmu_core::safety::guard::BootLoopGuard;
use zensmu_core::safety::persist::PersistPaths;
use zensmu_core::safety::snapshot::SnapshotStore;
use zensmu_core::types::Codename;

#[test]
fn tune_persist_and_service_modal_transitions_and_rendering() {
    let (transport, hw) = mock_9700x();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::new(500);
    app.persist_paths = PersistPaths {
        active_profile: tmp.path().join("etc/zensmu/active.toml"),
        modules_load: tmp.path().join("etc/modules-load.d/ryzen_smu.conf"),
        guard_path: tmp.path().join("var/lib/zensmu/applying.lock"),
        resume_hook: tmp
            .path()
            .join("usr/lib/systemd/system-sleep/zensmu-resume"),
        service_name: "zensmu-apply.service".to_string(),
        enforce_service_name: "zensmu-enforce.service".to_string(),
    };
    app.persist_status = default_persist_status(&app.persist_paths);
    app.poll_telemetry(&transport, &hw);
    app.refresh_mailbox(&transport, &hw);

    let press = |code| KeyEvent::new(code, KeyModifiers::NONE);
    app.handle_key(press(KeyCode::Char('2')), &transport, &hw);
    assert_eq!(app.active_tab, ViewTab::Cpu);
    assert_eq!(app.selected_tune_param(&hw), None);
    app.handle_key(press(KeyCode::Home), &transport, &hw);

    // 1. Pressing 'P' while staged changes exist must refuse with warning flash and NOT open modal
    app.handle_key(press(KeyCode::Char('H')), &transport, &hw);
    assert_eq!(app.staged_count(), 1);
    app.handle_key(press(KeyCode::Char('P')), &transport, &hw);
    assert!(app.confirm_modal.is_none());
    let (msg, kind) = app.active_flash().expect("warning flash");
    assert_eq!(kind, FlashKind::Warn);
    assert!(msg.contains("Apply (a) or discard (u) staged changes"));

    // Discard staged changes via 'u'
    app.handle_key(press(KeyCode::Char('u')), &transport, &hw);
    assert!(app.staged.is_empty());

    // 2. Pressing 'P' with clean staged state opens PersistLiveAndEnable confirmation modal
    app.handle_key(press(KeyCode::Char('P')), &transport, &hw);
    {
        let modal = app
            .confirm_modal
            .as_ref()
            .expect("persist modal should open");
        assert!(matches!(modal.action, ConfirmAction::PersistLiveAndEnable));
        assert_eq!(modal.steps.len(), 3);
        assert!(modal.steps[0].1.contains("active.toml"));
        assert!(modal.steps[1].1.contains("ryzen_smu"));
        assert!(modal.steps[2].1.contains("zensmu-apply.service"));
    }

    // Render modal at 120x36 and 80x24
    for (w, h) in [(120u16, 36u16), (80, 24)] {
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
        let text = buffer_text(&terminal);
        assert!(
            text.contains("Persist Live State"),
            "expected persist modal title at {w}x{h}"
        );
        assert!(
            text.contains("ryzen_smu"),
            "expected modules-load step at {w}x{h}"
        );
    }

    // Confirming 'P' while unprivileged refuses with helpful sudo error
    app.is_root = false;
    app.test_allow_writes = false;
    app.handle_key(press(KeyCode::Char('y')), &transport, &hw);
    assert!(app.confirm_modal.is_none());
    let (msg, kind) = app.active_flash().expect("unprivileged error flash");
    assert_eq!(kind, FlashKind::Error);
    assert!(msg.contains("root required"));

    // 3. Pressing 'E' when disabled and active.toml missing states it will save live state first + enable
    app.persist_status.service_enabled = false;
    app.persist_status.active_profile_exists = false;
    app.handle_key(press(KeyCode::Char('E')), &transport, &hw);
    {
        let modal = app
            .confirm_modal
            .as_ref()
            .expect("enable modal should open");
        assert!(matches!(
            modal.action,
            ConfirmAction::ToggleBootService { enable: true }
        ));
        assert!(modal.title.contains("Save Live State"));
        assert!(modal.subtitle.contains("save live state first"));
    }
    app.handle_key(press(KeyCode::Esc), &transport, &hw);
    assert!(app.confirm_modal.is_none());

    // 4. Pressing 'E' when disabled and active.toml valid opens Enable modal using existing profile
    app.persist_status.active_profile_exists = true;
    app.persist_status.active_profile_valid = Some(true);
    app.persist_status.active_profile_codename = Some(Codename::GraniteRidge);
    app.handle_key(press(KeyCode::Char('E')), &transport, &hw);
    {
        let modal = app
            .confirm_modal
            .as_ref()
            .expect("enable modal should open");
        assert!(matches!(
            modal.action,
            ConfirmAction::ToggleBootService { enable: true }
        ));
        assert!(modal.subtitle.contains("using existing"));
    }
    app.handle_key(press(KeyCode::Char('n')), &transport, &hw);
    assert!(app.confirm_modal.is_none());

    // 5. Pressing 'E' when enabled opens Disable modal
    app.persist_status.service_enabled = true;
    app.handle_key(press(KeyCode::Char('E')), &transport, &hw);
    {
        let modal = app
            .confirm_modal
            .as_ref()
            .expect("disable modal should open");
        assert!(matches!(
            modal.action,
            ConfirmAction::ToggleBootService { enable: false }
        ));
        assert!(modal.title.contains("Disable"));
    }
    app.handle_key(press(KeyCode::Esc), &transport, &hw);
    assert!(app.confirm_modal.is_none());

    // 6. Test Boot Persistence badges & inspector block rendering on Tab 4 across all 3 states
    for (enabled, exists, expected_badge) in [
        (true, true, "[BOOT:ON]"),
        (false, true, "[BOOT:SAVED]"),
        (false, false, "[BOOT:OFF]"),
    ] {
        app.persist_status.service_enabled = enabled;
        app.persist_status.active_profile_exists = exists;
        let backend = TestBackend::new(120, 36);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
        let text = buffer_text(&terminal);
        assert!(
            text.contains(expected_badge),
            "expected badge {expected_badge} on Tab 4, got:\n{text}"
        );
        assert!(
            text.contains("Boot Persistence"),
            "expected Boot Persistence inspector block on Tab 4"
        );
        assert!(
            text.contains("Persist+Enable"),
            "expected Persist+Enable in Tab 4 footer"
        );
        assert!(
            text.contains("Toggle Service"),
            "expected Toggle Service in Tab 4 footer"
        );
    }

    // 7. Test 'C' clears tripped boot guard after confirmation
    let guard = BootLoopGuard::new(app.persist_paths.guard_path.clone());
    let _armed = guard.check_and_arm("active.toml").unwrap();
    assert!(guard.is_tripped());
    app.persist_status.boot_guard_tripped = true;
    app.test_allow_writes = true;

    app.handle_key(press(KeyCode::Char('C')), &transport, &hw);
    assert!(matches!(
        app.confirm_modal.as_ref().map(|m| &m.action),
        Some(ConfirmAction::ClearBootGuard)
    ));
    app.handle_key(press(KeyCode::Enter), &transport, &hw);
    assert!(app.confirm_modal.is_none());
    assert!(!guard.is_tripped());
    assert!(!app.persist_status.boot_guard_tripped);
    let (msg, kind) = app.active_flash().expect("clear guard success flash");
    assert_eq!(kind, FlashKind::Success);
    assert!(msg.contains("Cleared boot-loop"));
}

#[test]
fn tune_hardware_clamped_records_board_caps_and_renders_untruncated_warning() {
    let (transport, hw) = mock_9700x();
    transport.set_clamp_tdc_a(Some(100));
    transport.set_clamp_edc_a(Some(120));
    transport.set_sustained_power_thm_raw(0x0069_005A); // 105 W TDP, 90 °C TjMax

    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::new(500);
    app.test_allow_writes = true;
    app.snapshot_store = SnapshotStore::new(tmp.path().join("state"));
    app.board_info = SystemBoardInfo {
        board_vendor: Some("Gigabyte Technology Co., Ltd.".into()),
        board_name: Some("B450M DS3H V2".into()),
        bios_version: Some("F66".into()),
        ..Default::default()
    };
    app.poll_telemetry(&transport, &hw);
    app.refresh_mailbox(&transport, &hw);

    // Verify Monitor tab shows TDP, TjMax, and Board VRM note (board shown in Monitor, not Safety)
    {
        let backend = TestBackend::new(120, 36);
        let mut terminal = Terminal::new(backend).unwrap();
        app.active_tab = ViewTab::Monitor;
        terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
        let over_text = buffer_text(&terminal);
        assert!(
            over_text.contains("105W") && over_text.contains("90°C"),
            "expected TDP/TjMax in Monitor PBO summary:\n{over_text}"
        );
        assert!(
            over_text.contains("B450M")
                && over_text.contains("DS3H V2")
                && over_text.contains("BIOS F66")
                && over_text.contains("PPT/TDC/EDC"),
            "expected Board/BIOS VRM note in Monitor tab:\n{over_text}"
        );
    }

    // Verify Safety & Quick Actions card in CPU tab does NOT repeat the Board line
    app.active_tab = ViewTab::Cpu;
    let params = app.tune_params(&hw);
    app.tune_cursor_active = true;
    app.tune_selected = params.iter().position(|p| *p == TuneParam::PboPpt).unwrap();
    {
        let backend = TestBackend::new(120, 36);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
        let pre_text = buffer_text(&terminal);
        assert!(
            !pre_text.contains("Board: Gigabyte"),
            "Safety / CPU tab should not show Board note:\n{pre_text}"
        );
        assert!(
            pre_text.contains("TDP 105W") && pre_text.contains("TjMax 90°C"),
            "expected fused TDP & TjMax in Tune PBO section header:\n{pre_text}"
        );
    }

    // Stage PBO PPT=142W (not clamped), TDC=140A (clamped to 100A), EDC=220A (clamped to 120A)
    app.active_tab = ViewTab::Cpu;
    app.allow_extreme = true;
    app.staged.insert(TuneParam::PboPpt, TuneValue::Int(142));
    app.staged.insert(TuneParam::PboTdc, TuneValue::Int(140));
    app.staged.insert(TuneParam::PboEdc, TuneValue::Int(220));

    let press = |code| KeyEvent::new(code, KeyModifiers::NONE);
    app.handle_key(press(KeyCode::Char('a')), &transport, &hw);
    assert!(app.confirm_modal.is_some());
    app.handle_key(press(KeyCode::Char('y')), &transport, &hw);

    // Keep the staged request editable after reporting the clamp and attempting rollback.
    assert!(app.confirm_modal.is_none());
    assert_eq!(app.staged.len(), 3);
    assert_eq!(app.board_caps.get(&TuneParam::PboPpt), None);
    assert_eq!(app.board_caps.get(&TuneParam::PboTdc), Some(&100));
    assert_eq!(app.board_caps.get(&TuneParam::PboEdc), Some(&120));

    let expected_msg = "Board/BIOS cap hit: pbo.tdc_a (req 140 A -> cap 100 A), pbo.edc_a (req 220 A -> cap 120 A) (check BIOS PBO Limits)";
    let (flash_msg, flash_kind) = app.active_flash().expect("board-cap warning flash");
    assert_eq!(flash_kind, FlashKind::Warn);
    assert!(flash_msg.starts_with(expected_msg), "{flash_msg}");
    assert!(
        flash_msg.contains("limit rollback incomplete: EDC"),
        "{flash_msg}"
    );
    assert_eq!(
        app.last_alert.as_ref(),
        Some(&(flash_msg.to_string(), FlashKind::Warn))
    );
    let active = zensmu_core::ops::pm_table::read_telemetry(&transport, &hw).unwrap();
    assert_eq!(active.ppt_limit_w, Some(88.0));
    assert_eq!(active.tdc_limit_a, Some(75.0));
    assert_eq!(active.edc_limit_a, Some(120.0));

    // param_bounds_summary includes learned board cap
    let edc_bounds = param_bounds_summary(&app, TuneParam::PboEdc, &hw);
    assert!(
        edc_bounds.contains("board cap ≤120 A"),
        "expected board cap in bounds summary, got: {edc_bounds}"
    );

    // Select PboEdc and render at both 120x36 and 80x24: verify learned cap + full untruncated warning
    app.tune_selected = params.iter().position(|p| *p == TuneParam::PboEdc).unwrap();
    for (w, h) in [(120u16, 36u16), (80, 24)] {
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
        let text = buffer_text(&terminal);
        assert!(
            text.contains("board cap ≤120 A"),
            "expected learned board cap hint at {w}x{h}:\n{text}"
        );
        assert!(
            text.contains("Board/BIOS cap hit:")
                && text.contains("pbo.tdc_a")
                && text.contains("100 A")
                && text.contains("pbo.edc_a")
                && text.contains("120 A")
                && text.contains("BIOS PBO Limits"),
            "expected full board-cap warning without truncation at {w}x{h}:\n{text}"
        );
    }
}

#[test]
fn tui_detects_live_limit_drift_and_renders_acpi_conflicts_on_system_tab() {
    use zensmu_core::debug::{
        AcpiMethodSummary, ConflictActionKind, ConflictSeverity, CpufreqConflictStatus,
        PlatformThermalConflictReport, ThermalConflict,
    };
    use zensmu_core::ops::pbo::{self, PboSetRequest};

    let (transport, hw) = mock_9700x();
    let mut app = App::new(500);
    app.acpi_report = PlatformThermalConflictReport {
        acpi_tables_scanned: 15,
        acpi_tables_accessible: true,
        aml_methods: vec![AcpiMethodSummary {
            table: "DSDT".into(),
            name: "MTHA".into(),
            kind: "ALIB(0x0C) Thermal/Power Writer".into(),
            calls_alib_0c: true,
            smuf_targets: vec!["Tctl Max (0x03)".into()],
            callers: vec!["UPTM".into()],
            callees: Vec::new(),
            detail: "calls ALIB(0x0C)".into(),
        }],
        cpufreq: Some(CpufreqConflictStatus {
            cpuinfo_max_khz: Some(4373858),
            scaling_max_khz: Some(1801000),
            boost_disabled: true,
            scaling_capped: true,
            ..Default::default()
        }),
        conflicts: vec![
            ThermalConflict {
                id: "acpi_alib_writer".into(),
                severity: ConflictSeverity::Warning,
                source: "ACPI Firmware AML".into(),
                title: "EC ALIB(0x0C) overwrites limits".into(),
                detail: "_QE4 -> UPTM -> MTHA".into(),
                affected_params: vec!["tctl_c".into(), "ppt_w".into()],
                suggested_commands: vec!["sudo zensmu persist save --enable --enforce".into()],
                actions: vec![ConflictActionKind::EnableEnforceService],
            },
            ThermalConflict {
                id: "cpufreq_cap".into(),
                severity: ConflictSeverity::Warning,
                source: "CPU Frequency / ACPI _PPC".into(),
                title: "CPU clock capped".into(),
                detail: "1801 MHz < 4373 MHz".into(),
                affected_params: vec!["max_clock_mhz".into()],
                suggested_commands: vec!["sudo zensmu conflicts unlock-clocks".into()],
                actions: vec![ConflictActionKind::UnlockCpufreq],
            },
        ],
        ..Default::default()
    };
    app.poll_telemetry(&transport, &hw);
    app.refresh_mailbox(&transport, &hw);
    app.tracked_limits.record_pbo(&PboSetRequest {
        tctl_c: Some(75),
        ..Default::default()
    });

    pbo::set_pbo(
        &transport,
        &hw,
        &PboSetRequest {
            tctl_c: Some(85),
            ..Default::default()
        },
        false,
        false,
    )
    .unwrap();
    app.poll_telemetry(&transport, &hw);
    let (flash, kind) = app.active_flash().expect("drift alert flash");
    assert_eq!(kind, FlashKind::Warn);
    assert!(flash.contains("Tctl 75 -> 85°C"), "{flash}");

    // 1. Monitor shows Conflicts summary line + !2 badge
    app.active_tab = ViewTab::Monitor;
    let backend = TestBackend::new(120, 36);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
    let mon_text = buffer_text(&terminal);
    assert!(mon_text.contains("Conflicts:"), "{mon_text}");
    assert!(mon_text.contains("EC ALIB(0x0C)"), "{mon_text}");

    // 2. CPU shows [CONFLICT:2] and inline PBO conflict banner when scrolled to PBO
    app.active_tab = ViewTab::Cpu;
    app.jump_tune_section(&hw, true);
    app.jump_tune_section(&hw, true);
    app.jump_tune_section(&hw, true);
    app.move_tune_selection(&hw, 1);
    terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
    let cpu_text = buffer_text(&terminal);
    assert!(cpu_text.contains("[CONFLICT:2]"), "{cpu_text}");
    assert!(
        cpu_text.contains("EC ALIB(0x0C)") && cpu_text.contains("CPU clocks capped"),
        "{cpu_text}"
    );

    // 3. System shows dedicated ACPI, Thermal & Clock Conflicts card
    app.active_tab = ViewTab::System;
    terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
    let text = buffer_text(&terminal);
    assert!(text.contains("Enforce:"), "{text}");
    assert!(text.contains("ACPI, Thermal & Clock Conflicts"), "{text}");
    assert!(text.contains("ALIB(0x0C)"), "{text}");
    assert!(text.contains("1801 / 4373 MHz"), "{text}");
}

#[test]
fn tui_cpu_tab_exposes_and_stages_cpufreq_boost_governor_epp_and_ppd_controls() {
    use zensmu_core::debug::{CpufreqConflictStatus, PowerDaemonStatus};

    let (transport, hw) = mock_9700x();
    let mut app = App::new(500);
    app.acpi_report.cpufreq = Some(CpufreqConflictStatus {
        driver: Some("amd-pstate-epp".into()),
        governor: Some("powersave".into()),
        available_governors: vec!["powersave".into(), "performance".into()],
        epp: Some("power".into()),
        available_epp: vec![
            "power".into(),
            "balance_performance".into(),
            "performance".into(),
        ],
        cpuinfo_min_khz: Some(400_000),
        cpuinfo_max_khz: Some(4_373_858),
        scaling_max_khz: Some(1_801_000),
        boost: Some(false),
        ..Default::default()
    });
    app.acpi_report.active_daemons = vec![PowerDaemonStatus {
        service: "power-profiles-daemon.service".into(),
        active: true,
        state: "active".into(),
        active_profile: Some("power-saver".into()),
        available_profiles: vec![
            "power-saver".into(),
            "balanced".into(),
            "performance".into(),
        ],
    }];
    app.poll_telemetry(&transport, &hw);
    app.refresh_mailbox(&transport, &hw);

    app.active_tab = ViewTab::Cpu;
    app.jump_tune_section(&hw, false);
    assert_eq!(app.selected_tune_param(&hw), Some(TuneParam::CpufreqBoost));
    // Live boost=false (0): pressing Left wraps to on (1), Right wraps back to off (0 -> unstages), Right again -> 1
    app.adjust_selected_param(&hw, -1, false);
    assert_eq!(
        app.staged.get(&TuneParam::CpufreqBoost),
        Some(&TuneValue::Int(1))
    );
    app.adjust_selected_param(&hw, 1, false);
    assert_eq!(app.staged.get(&TuneParam::CpufreqBoost), None);
    app.adjust_selected_param(&hw, 1, false);
    assert_eq!(
        app.staged.get(&TuneParam::CpufreqBoost),
        Some(&TuneValue::Int(1))
    );

    app.move_tune_selection(&hw, 1);
    assert_eq!(app.selected_tune_param(&hw), Some(TuneParam::CpufreqMaxMhz));
    app.move_tune_selection(&hw, 1);
    assert_eq!(
        app.selected_tune_param(&hw),
        Some(TuneParam::CpufreqGovernor)
    );
    app.move_tune_selection(&hw, 1);
    assert_eq!(app.selected_tune_param(&hw), Some(TuneParam::CpufreqEpp));
    // Live EPP is index 0 ("power"): Left wraps to last ("performance"), Right wraps to "power", Right -> "balance_performance"
    app.adjust_selected_param(&hw, -1, false);
    assert_eq!(
        app.staged.get(&TuneParam::CpufreqEpp),
        Some(&TuneValue::DiscreteIdx(2))
    );
    app.adjust_selected_param(&hw, 1, false);
    assert_eq!(app.staged.get(&TuneParam::CpufreqEpp), None);
    app.adjust_selected_param(&hw, 1, false);
    assert_eq!(
        app.staged.get(&TuneParam::CpufreqEpp),
        Some(&TuneValue::DiscreteIdx(1))
    );

    let req = app.collect_staged_sysfs_request().unwrap();
    assert_eq!(req.boost, Some(true));
    assert_eq!(req.epp.as_deref(), Some("balance_performance"));

    let backend = TestBackend::new(120, 36);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
    let text = buffer_text(&terminal);
    assert!(text.contains("CPU EPP Profile"), "{text}");
    assert!(text.contains("balance_performance"), "{text}");

    // Verify long Live values (`performance` & `balance_performance`) render untruncated in Live column
    // even though `CPU Clocks, Boost & EPP (sysfs)` section title is wider than value labels.
    app.staged.clear();
    if let Some(ref mut cf) = app.acpi_report.cpufreq {
        cf.governor = Some("performance".into());
        cf.epp = Some("balance_performance".into());
    }
    terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
    let live_text = buffer_text(&terminal);
    assert!(
        live_text.contains("performance") && live_text.contains("balance_performance"),
        "expected full live governor and EPP without truncation:\n{live_text}"
    );
}

#[test]
fn tui_selected_param_omits_section_and_wraps_full_help_with_board_and_conflict_notes() {
    use zensmu_core::debug::{ConflictActionKind, ConflictSeverity, ThermalConflict};

    let (transport, hw) = mock_9700x();
    let mut app = App::new(500);
    app.board_info = SystemBoardInfo {
        board_vendor: Some("Acer".into()),
        board_name: Some("LN Calla_LC".into()),
        bios_version: Some("V1.52".into()),
        ..Default::default()
    };
    app.acpi_report.conflicts.push(ThermalConflict {
        id: "acpi_alib_writer".into(),
        severity: ConflictSeverity::Warning,
        source: "ACPI Firmware AML".into(),
        title: "Firmware ACPI EC / ALIB(0x0C) dynamically overwrites SMU limits".into(),
        detail: "_QE4 -> UPTM -> MTHA".into(),
        affected_params: vec!["tctl_c".into()],
        suggested_commands: vec!["sudo zensmu persist save --enable --enforce".into()],
        actions: vec![ConflictActionKind::EnableEnforceService],
    });
    app.poll_telemetry(&transport, &hw);
    app.refresh_mailbox(&transport, &hw);
    app.active_tab = ViewTab::Cpu;
    let params = app.tune_params(&hw);
    app.tune_cursor_active = true;
    app.tune_selected = params
        .iter()
        .position(|p| *p == TuneParam::PboTctl)
        .unwrap();

    for (w, h) in [(120u16, 36u16), (100, 30)] {
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
        let text = buffer_text(&terminal);
        assert!(
            !text.contains("Section:"),
            "redundant Section row should be omitted at {w}x{h}:\n{text}"
        );
        assert!(
            text.contains("Maximum CPU junction")
                && text.contains("before SMU thermal")
                && text.contains("throttling engages."),
            "full BIOS help summary should not truncate at {w}x{h}:\n{text}"
        );
    }
}

#[test]
fn tui_left_right_arrows_navigate_tabs_when_nothing_preselected_on_cpu_and_memory() {
    let (transport, hw) = mock_9700x();
    let mut app = App::new(500);
    app.poll_telemetry(&transport, &hw);
    app.refresh_mailbox(&transport, &hw);
    app.refresh_memory(&transport, &hw);
    let press = |code| KeyEvent::new(code, KeyModifiers::NONE);

    // Starting at Monitor: Right switches to CPU without preselecting CO All-Core
    assert_eq!(app.active_tab, ViewTab::Monitor);
    app.handle_key(press(KeyCode::Right), &transport, &hw);
    assert_eq!(app.active_tab, ViewTab::Cpu);
    assert!(!app.tune_cursor_active);
    assert_eq!(app.selected_tune_param(&hw), None);
    assert!(app.staged.is_empty());

    // Pressing Right again navigates cleanly to Memory (never mutates CO All-Core!)
    app.handle_key(press(KeyCode::Right), &transport, &hw);
    assert_eq!(app.active_tab, ViewTab::Memory);
    assert!(!app.mem_cursor_active);
    assert!(app.staged.is_empty());

    // Pressing Right again navigates cleanly to Test
    app.handle_key(press(KeyCode::Right), &transport, &hw);
    assert_eq!(app.active_tab, ViewTab::Test);

    // Back to CPU via Left -> Left: still unselected; pressing Down twice enters CO All-Core,
    // and pressing Esc exits back to tab navigation.
    app.handle_key(press(KeyCode::Left), &transport, &hw);
    app.handle_key(press(KeyCode::Left), &transport, &hw);
    assert_eq!(app.active_tab, ViewTab::Cpu);
    assert!(!app.tune_cursor_active);

    app.handle_key(press(KeyCode::Down), &transport, &hw);
    assert!(app.tune_cursor_active);
    assert_eq!(app.tune_selected_section.as_deref(), Some("cpu:co"));
    app.handle_key(press(KeyCode::Down), &transport, &hw);
    assert_eq!(app.selected_tune_param(&hw), Some(TuneParam::CoAll));
    app.handle_key(press(KeyCode::Left), &transport, &hw);
    assert_eq!(app.staged.get(&TuneParam::CoAll), Some(&TuneValue::Int(-1)));

    app.handle_key(press(KeyCode::Esc), &transport, &hw);
    assert!(!app.tune_cursor_active);
    app.handle_key(press(KeyCode::Left), &transport, &hw);
    assert_eq!(app.active_tab, ViewTab::Monitor);
}
