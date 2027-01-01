use super::super::app::App;
use super::super::render::draw_ui;
use super::super::types::{CpuRowTarget, FlashKind, MailboxState, ViewTab};
use super::super::UNPRIV_MAILBOX_NOTE;
use super::{buffer_text, mock_9700x};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use zensmu_core::recorder::{self, RecordFormat};

#[test]
fn renders_all_tabs_and_help_without_tty() {
    let (transport, hw) = mock_9700x();
    let mut app = App::new(500);
    app.poll_telemetry(&transport, &hw);
    app.refresh_mailbox(&transport, &hw);

    assert!(app.telemetry.is_some());
    assert!(app.co_state.as_loaded().is_some());
    assert!(app.shaper_state.as_loaded().is_some());
    assert!(app.pbo_state.as_loaded().is_some());

    for (w, h) in [(120u16, 36u16), (80, 24)] {
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();

        for tab in [
            ViewTab::Monitor,
            ViewTab::Cpu,
            ViewTab::Memory,
            ViewTab::Test,
            ViewTab::System,
        ] {
            app.active_tab = tab;
            app.show_help = false;
            terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
        }

        // Render Help overlay
        app.show_help = true;
        terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
    }
}

#[test]
fn handles_unprivileged_mailbox_gracefully() {
    let (transport, hw) = mock_9700x();
    let mut app = App::new(1000);
    app.poll_telemetry(&transport, &hw);

    // Simulate unprivileged PermissionDenied state on all mailbox queries
    app.co_state = MailboxState::PermissionDenied;
    app.shaper_state = MailboxState::PermissionDenied;
    app.pbo_state = MailboxState::PermissionDenied;
    app.mailbox_note = Some(UNPRIV_MAILBOX_NOTE.to_string());

    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    for tab in [
        ViewTab::Monitor,
        ViewTab::Cpu,
        ViewTab::Memory,
        ViewTab::Test,
        ViewTab::System,
    ] {
        app.active_tab = tab;
        terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
    }
}

#[test]
fn keybindings_and_mouse_navigate_pause_interval_help_and_quit() {
    let (transport, hw) = mock_9700x();
    let mut app = App::new(500);
    app.poll_telemetry(&transport, &hw);
    app.refresh_mailbox(&transport, &hw);
    let press = |code| KeyEvent::new(code, KeyModifiers::NONE);

    assert_eq!(app.active_tab, ViewTab::Monitor);
    assert!(!app.handle_key(press(KeyCode::Tab), &transport, &hw));
    assert_eq!(app.active_tab, ViewTab::Cpu);
    assert!(!app.handle_key(press(KeyCode::Char('3')), &transport, &hw));
    assert_eq!(app.active_tab, ViewTab::Memory);
    assert!(!app.handle_key(press(KeyCode::Char('4')), &transport, &hw));
    assert_eq!(app.active_tab, ViewTab::Test);
    assert!(!app.handle_key(press(KeyCode::Char('5')), &transport, &hw));
    assert_eq!(app.active_tab, ViewTab::System);
    assert!(!app.handle_key(press(KeyCode::BackTab), &transport, &hw));
    assert_eq!(app.active_tab, ViewTab::Test);
    assert!(!app.handle_key(press(KeyCode::Char('1')), &transport, &hw));
    assert_eq!(app.active_tab, ViewTab::Monitor);
    assert!(!app.handle_key(press(KeyCode::Char('t')), &transport, &hw));
    assert_eq!(app.active_tab, ViewTab::Cpu);
    assert!(!app.handle_key(press(KeyCode::Char('M')), &transport, &hw));
    assert_eq!(app.active_tab, ViewTab::Memory);

    // Draw once and verify mouse clicks switch tabs & scroll CPU/Memory lists
    let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
    terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
    let click_tab = |app: &mut App, target: Option<ViewTab>| {
        let rect = app
            .hitboxes
            .borrow()
            .tabs
            .iter()
            .find(|(_, t)| *t == target)
            .map(|(r, _)| *r)
            .expect("tab hitbox missing");
        let me = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: rect.x + 1,
            row: rect.y,
            modifiers: KeyModifiers::NONE,
        };
        assert!(!app.handle_mouse(me, &transport, &hw));
    };
    click_tab(&mut app, Some(ViewTab::Cpu));
    assert_eq!(app.active_tab, ViewTab::Cpu);
    terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
    let target_row = app
        .hitboxes
        .borrow()
        .cpu_rows
        .iter()
        .find(|(_, (_, t))| matches!(t, CpuRowTarget::Param(_)))
        .copied();
    if let Some((row_rect, (_, CpuRowTarget::Param(param_idx)))) = target_row {
        assert!(!app.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: row_rect.x + 1,
                row: row_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            &transport,
            &hw
        ));
        assert_eq!(app.tune_selected, param_idx);
    }
    // Arrow keys collapse/expand CPU section headers
    assert!(!app.handle_key(press(KeyCode::Home), &transport, &hw));
    assert!(!app.handle_key(press(KeyCode::Up), &transport, &hw));
    assert_eq!(app.tune_selected_section.as_deref(), Some("cpu:co"));
    assert!(app.is_section_expanded("cpu:co"));
    assert!(!app.handle_key(press(KeyCode::Left), &transport, &hw));
    assert!(!app.is_section_expanded("cpu:co"));
    assert!(!app.handle_key(press(KeyCode::Right), &transport, &hw));
    assert!(app.is_section_expanded("cpu:co"));

    click_tab(&mut app, Some(ViewTab::Memory));
    assert_eq!(app.active_tab, ViewTab::Memory);
    app.refresh_memory(&transport, &hw);
    if !app.build_mem_rows().is_empty() {
        // Test Left/Right arrow collapse/expand on Memory section header (first section on mock is smn_all)
        assert!(!app.handle_key(press(KeyCode::Home), &transport, &hw));
        assert!(app.is_section_expanded("mem:smn_all"));
        assert!(!app.handle_key(press(KeyCode::Left), &transport, &hw));
        assert!(!app.is_section_expanded("mem:smn_all"));
        assert!(!app.handle_key(press(KeyCode::Right), &transport, &hw));
        assert!(app.is_section_expanded("mem:smn_all"));

        let start = app.mem_selected;
        assert!(!app.handle_key(press(KeyCode::PageDown), &transport, &hw));
        assert!(
            app.mem_selected > start,
            "PageDown must scroll memory list down"
        );
        let after_pgdn = app.mem_selected;
        assert!(!app.handle_key(press(KeyCode::PageUp), &transport, &hw));
        assert!(
            app.mem_selected < after_pgdn,
            "PageUp must scroll memory list up"
        );
        assert!(!app.handle_key(press(KeyCode::End), &transport, &hw));
        assert!(app.mem_selected > start);
        assert!(!app.handle_key(press(KeyCode::Home), &transport, &hw));
        assert_eq!(app.mem_selected, start);
    }
    assert!(!app.handle_key(press(KeyCode::Char('1')), &transport, &hw));
    assert_eq!(app.active_tab, ViewTab::Monitor);

    assert!(!app.paused);
    assert!(!app.handle_key(press(KeyCode::Char('p')), &transport, &hw));
    assert!(app.paused);

    assert!(!app.handle_key(press(KeyCode::Char('+')), &transport, &hw));
    assert_eq!(app.interval_ms, 600);
    assert!(!app.handle_key(press(KeyCode::Char('-')), &transport, &hw));
    assert_eq!(app.interval_ms, 500);

    assert!(!app.handle_key(press(KeyCode::Char('?')), &transport, &hw));
    assert!(app.show_help);
    assert!(!app.handle_key(press(KeyCode::Esc), &transport, &hw));
    assert!(!app.show_help);

    assert!(!app.handle_key(press(KeyCode::Char('r')), &transport, &hw));
    assert!(app.telemetry.is_some());
    assert!(app.co_state.as_loaded().is_some());

    assert!(app.handle_key(press(KeyCode::Char('q')), &transport, &hw));
    assert!(app.handle_key(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        &transport,
        &hw
    ));
}

#[test]
fn tui_recording_toggle_writes_and_saves_valid_csv() {
    let dir = tempfile::tempdir().unwrap();
    let (transport, hw) = mock_9700x();
    let mut app = App::new(500);
    // Explicitly unprivileged: telemetry recording must work without root!
    app.is_root = false;
    app.test_allow_writes = false;
    app.record_dir_override = Some(dir.path().to_path_buf());

    let press = |code| KeyEvent::new(code, KeyModifiers::NONE);

    // Press 'w' to start recording in default CSV format
    assert!(!app.handle_key(press(KeyCode::Char('w')), &transport, &hw));
    assert!(app.recorder.is_some());
    assert!(app.record_started.is_some());
    let rec_path = app.recorder.as_ref().unwrap().path().to_path_buf();
    let (start_flash, start_kind) = app.active_flash().expect("recording start flash");
    assert_eq!(start_kind, FlashKind::Success);
    assert!(
        start_flash.contains("Recording telemetry (CSV) ->"),
        "unexpected start flash: {start_flash}"
    );

    // Pressing Shift+W while recording must not change format
    assert!(!app.handle_key(press(KeyCode::Char('W')), &transport, &hw));
    assert_eq!(app.record_format, RecordFormat::Csv);

    // Poll 3 telemetry samples while recording
    app.poll_telemetry(&transport, &hw);
    app.poll_telemetry(&transport, &hw);
    app.poll_telemetry(&transport, &hw);
    assert_eq!(app.recorder.as_ref().unwrap().stats().samples_written, 3);

    // Render UI and verify red REC badge and w:Rec keycap appear
    let backend = TestBackend::new(120, 36);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
    let rendered = buffer_text(&terminal);
    assert!(
        rendered.contains("● REC") && rendered.contains("(3)"),
        "expected REC badge with sample count in top bar:\n{rendered}"
    );
    assert!(
        rendered.contains("w:Rec"),
        "expected w:Rec keycap in footer:\n{rendered}"
    );

    // Press 'w' again (even from another tab!) to stop, flush, and save
    app.active_tab = ViewTab::Cpu;
    assert!(!app.handle_key(press(KeyCode::Char('w')), &transport, &hw));
    assert!(app.recorder.is_none());
    assert!(app.record_started.is_none());
    let (stop_flash, stop_kind) = app.active_flash().expect("recording stop flash");
    assert_eq!(stop_kind, FlashKind::Success);
    assert!(
        stop_flash.contains("Saved 3 samples ->"),
        "unexpected stop flash: {stop_flash}"
    );

    // Verify saved CSV file contains header + 3 valid rows
    let content = std::fs::read_to_string(&rec_path).unwrap();
    let lines: Vec<&str> = content.lines().collect();
    assert_eq!(lines.len(), 4, "expected CSV header + 3 rows:\n{content}");
    assert_eq!(lines[0], recorder::CSV_HEADER);
    let expected_cols = recorder::CSV_HEADER.split(',').count();
    for row in &lines[1..] {
        assert_eq!(row.split(',').count(), expected_cols);
        assert!(row.contains("granite-ridge"), "row missing codename: {row}");
    }

    // When idle, Shift+W cycles CSV -> JSONL -> PTS -> CSV
    assert!(!app.handle_key(press(KeyCode::Char('W')), &transport, &hw));
    assert_eq!(app.record_format, RecordFormat::Jsonl);
    assert!(!app.handle_key(press(KeyCode::Char('W')), &transport, &hw));
    assert_eq!(app.record_format, RecordFormat::Pts);
    assert!(!app.handle_key(press(KeyCode::Char('W')), &transport, &hw));
    assert_eq!(app.record_format, RecordFormat::Csv);
}

#[test]
fn tui_test_sweep_tab_controls_dry_run_modal_results_and_markdown_export() {
    use super::super::bench::{TuiBenchMsg, TuiTestMode};
    use std::sync::mpsc;
    use zensmu_core::bench::sweep::{SweepReport, SweepStepResult, SweepStepStatus};
    use zensmu_core::bench::{BenchReport, BenchWorkload, CoreBenchResult, CoreBenchStatus};

    let dir = tempfile::tempdir().unwrap();
    let md_path = dir.path().join("sweep-report.md");
    let (transport, hw) = mock_9700x();
    let mut app = App::new(500);
    app.test_allow_writes = true;
    app.bench.markdown_export_path_override = Some(md_path.clone());
    let press = |code| KeyEvent::new(code, KeyModifiers::NONE);

    // Jump to [4:Test]
    assert!(!app.handle_key(press(KeyCode::Char('4')), &transport, &hw));
    assert_eq!(app.active_tab, ViewTab::Test);
    assert_eq!(app.bench.mode, TuiTestMode::CoreCycler);

    // Cycle workload, duration, passes, stop-on-error in Core-Cycler mode
    assert!(!app.handle_key(press(KeyCode::Char('c')), &transport, &hw));
    assert_eq!(app.bench.workload, BenchWorkload::Integer);
    assert!(!app.handle_key(press(KeyCode::Char('d')), &transport, &hw));
    assert_eq!(app.bench.core_duration_secs, 30);
    assert!(!app.handle_key(press(KeyCode::Char('n')), &transport, &hw));
    assert_eq!(app.bench.passes, 2);
    assert!(!app.handle_key(press(KeyCode::Char('v')), &transport, &hw));
    assert!(!app.bench.stop_on_error);

    // Switch through Memory Stress mode and verify thread/duration keys + click hitbox + results render
    assert!(!app.handle_key(press(KeyCode::Char('m')), &transport, &hw));
    assert_eq!(app.bench.mode, TuiTestMode::MemoryStress);
    assert!(!app.handle_key(press(KeyCode::Char('c')), &transport, &hw));
    assert_eq!(app.bench.memtest_threads, Some(1));
    assert!(!app.handle_key(press(KeyCode::Char('d')), &transport, &hw));
    assert_eq!(app.bench.memtest_duration_secs, 60);

    // Switch to Undervolt Sweep mode and adjust preset/duration/cooldown/keep
    assert!(!app.handle_key(press(KeyCode::Char('m')), &transport, &hw));
    assert_eq!(app.bench.mode, TuiTestMode::UndervoltSweep);
    assert!(!app.handle_key(press(KeyCode::Char('v')), &transport, &hw));
    assert_eq!(app.bench.sweep_preset_idx, 1);
    assert!(!app.handle_key(press(KeyCode::Char('d')), &transport, &hw));
    assert_eq!(app.bench.sweep_duration_secs, 60);
    assert!(!app.handle_key(press(KeyCode::Char('n')), &transport, &hw));
    assert_eq!(app.bench.sweep_cooldown_secs, 5);
    assert!(!app.handle_key(press(KeyCode::Char('k')), &transport, &hw));
    assert!(app.bench.keep_last_passed);

    // Press Enter -> must open dry-run confirmation modal first (never skip preview!)
    assert!(!app.handle_key(press(KeyCode::Enter), &transport, &hw));
    let modal = app
        .confirm_modal
        .as_ref()
        .expect("sweep dry-run modal must open on Enter");
    assert!(modal.title.contains("Undervolt Sweep"));
    assert_eq!(modal.ops.len(), 4); // Conservative preset: 0, -10, -15, -20
                                    // Cancel modal cleanly
    assert!(!app.handle_key(press(KeyCode::Esc), &transport, &hw));
    assert!(app.confirm_modal.is_none());

    // Deliver a completed SweepReport via channel and verify drain + render + Markdown export
    let (tx, rx) = mpsc::channel();
    app.bench.running = true;
    app.bench.rx = Some(rx);
    tx.send(TuiBenchMsg::SweepFinished(Ok(SweepReport {
        cpu_brand: Some("AMD Ryzen 7 9700X".into()),
        codename: "granite-ridge".into(),
        workload_label: "built-in all-core integer (60s, 16 thread(s))".into(),
        total_duration_secs: 125.0,
        passed: true,
        cancelled: false,
        dmesg_readable: true,
        last_passed_co: Some(-20),
        per_core: false,
        recommended_per_core: std::collections::BTreeMap::new(),
        soak_stable_secs: None,
        baseline_perf_iter_s: None,
        final_perf_iter_s: None,
        perf_delta_pct: None,
        restored_state: Some("kept deepest passing CO -20 (--keep-last-passed)".into()),
        results: vec![SweepStepResult {
            step_index: 1,
            co_margin: -20,
            status: SweepStepStatus::Passed,
            exit_code: None,
            duration_secs: 60.0,
            iterations: Some(1200),
            peak_temp_c: Some(74.2),
            avg_temp_c: Some(72.0),
            peak_all_core_mhz: Some(5320.0),
            avg_all_core_mhz: Some(5260.0),
            peak_power_w: Some(88.0),
            avg_power_w: Some(86.4),
            mce_delta_corrected: 0,
            mce_delta_uncorrected: 0,
            new_mce_lines: Vec::new(),
            error: None,
        }],
    })))
    .unwrap();
    app.drain_bench_events(&transport, &hw);
    assert!(!app.bench.running);
    assert!(app.bench.sweep_report.is_some());

    // Render Sweep results at both 120x36 and 80x24
    for (w, h) in [(120u16, 36u16), (80, 24)] {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
        let text = buffer_text(&terminal);
        assert!(
            text.contains("Undervolt Sweep"),
            "missing sweep heading at {w}x{h}"
        );
        assert!(text.contains("-20"), "missing CO step -20 at {w}x{h}");
    }

    // Export Markdown via 'e'
    assert!(!app.handle_key(press(KeyCode::Char('e')), &transport, &hw));
    let md = std::fs::read_to_string(&md_path).unwrap();
    assert!(md.contains("| CO (all-core) |"));
    assert!(md.contains("-20"));

    // Workload completion and restoration are separate outcomes.
    let successful = app.bench.sweep_report.take().unwrap();
    let mut report = successful.clone();
    report.passed = false;
    report.restored_state = Some("failed to restore the previous CPU CO".into());
    let (tx, rx) = mpsc::channel();
    app.bench.rx = Some(rx);
    let snapshot = zensmu_core::session::capture_snapshot(&transport, &hw).unwrap();
    let rollback = zensmu_core::session::ConfirmationRollback::plan(&hw, &snapshot, &[]).unwrap();
    tx.send(TuiBenchMsg::SweepRecoveryFailed(
        report,
        std::sync::Arc::new(rollback),
    ))
    .unwrap();
    app.drain_bench_events(&transport, &hw);
    let (message, kind, _) = app.status_flash.as_ref().unwrap();
    assert_eq!(*kind, FlashKind::Error);
    assert_eq!(message, "failed to restore the previous CPU CO");
    assert!(app
        .bench
        .stop_and_join()
        .unwrap_err()
        .to_string()
        .contains(message));
    let (tx, rx) = mpsc::channel();
    app.bench.rx = Some(rx);
    tx.send(TuiBenchMsg::SweepFinished(Ok(successful))).unwrap();
    app.drain_bench_events(&transport, &hw);
    assert!(
        app.bench.stop_and_join().is_err(),
        "another completion cannot clear the original recovery error"
    );

    // Also render populated Core-Cycler report
    app.bench.mode = TuiTestMode::CoreCycler;
    app.bench.core_report = Some(BenchReport {
        codename: "granite-ridge".into(),
        workload: BenchWorkload::Integer,
        passes_completed: 1,
        total_duration_secs: 15.0,
        passed: true,
        cancelled: false,
        dmesg_readable: true,
        failed_cores: Vec::new(),
        results: vec![CoreBenchResult {
            pass: 1,
            core_index: 0,
            logical_cpu: 0,
            status: CoreBenchStatus::Passed,
            duration_secs: 15.0,
            iterations: 500,
            peak_freq_mhz: Some(5450.0),
            peak_temp_c: Some(68.0),
            peak_power_w: Some(55.0),
            min_voltage_v: None,
            max_voltage_v: None,
            mce_delta_corrected: 0,
            mce_delta_uncorrected: 0,
            new_mce_lines: Vec::new(),
            error: None,
        }],
    });
    let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
    terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
    let text = buffer_text(&terminal);
    assert!(text.contains("P1 C0"));
    assert!(text.contains("PASS"));

    // Click Memory Stress mode badge and verify MemoryStress results rendering across narrow/wide
    let mem_rect = app.hitboxes.borrow().test_mode_memory;
    assert!(mem_rect.width > 0);
    assert!(!app.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: mem_rect.x + 1,
            row: mem_rect.y,
            modifiers: KeyModifiers::NONE,
        },
        &transport,
        &hw
    ));
    assert_eq!(app.bench.mode, TuiTestMode::MemoryStress);
    app.bench.memtest_report = Some(zensmu_core::bench::MemoryTestReport {
        codename: "granite-ridge".into(),
        status: CoreBenchStatus::Passed,
        passed: true,
        cancelled: false,
        duration_secs: 30.0,
        threads: 16,
        total_buffer_mb: 512,
        iterations: 120,
        bytes_verified_gb: 193.2,
        throughput_gb_s: 6.44,
        peak_temp_c: Some(67.5),
        peak_power_w: Some(88.2),
        mce_delta_corrected: 0,
        mce_delta_uncorrected: 0,
        new_mce_lines: Vec::new(),
        error: None,
    });
    for (w, h) in [(60u16, 18u16), (80, 24), (120, 36)] {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
        let t = buffer_text(&terminal);
        assert!(
            t.contains("Memory Stress Results"),
            "missing Memory Stress Results at {w}x{h}:\n{t}"
        );
        assert!(t.contains("6.44 GB/s"), "missing throughput at {w}x{h}");
    }
}

#[test]
fn tui_responsive_across_ultra_narrow_standard_and_wide_terminals() {
    use super::super::bench::TuiTestMode;
    use zensmu_core::bench::sweep::{SweepReport, SweepStepResult, SweepStepStatus};

    let (transport, hw) = mock_9700x();
    let mut app = App::new(500);
    app.test_allow_writes = true;
    app.poll_telemetry(&transport, &hw);
    app.refresh_mailbox(&transport, &hw);
    app.refresh_memory(&transport, &hw);
    app.bench.mode = TuiTestMode::UndervoltSweep;
    app.bench.sweep_report = Some(SweepReport {
        cpu_brand: Some("AMD Ryzen 7 9700X".into()),
        codename: "granite-ridge".into(),
        workload_label: "built-in all-core mixed (30s, 16 thread(s))".into(),
        total_duration_secs: 63.0,
        passed: true,
        cancelled: false,
        dmesg_readable: true,
        last_passed_co: Some(-20),
        per_core: false,
        recommended_per_core: std::collections::BTreeMap::new(),
        soak_stable_secs: None,
        baseline_perf_iter_s: None,
        final_perf_iter_s: None,
        perf_delta_pct: None,
        restored_state: Some("restored pre-sweep SMU snapshot (1 op(s))".into()),
        results: vec![SweepStepResult {
            step_index: 1,
            co_margin: -20,
            status: SweepStepStatus::Passed,
            exit_code: None,
            duration_secs: 30.0,
            iterations: Some(900),
            peak_temp_c: Some(74.2),
            avg_temp_c: Some(72.0),
            peak_all_core_mhz: Some(5320.0),
            avg_all_core_mhz: Some(5260.0),
            peak_power_w: Some(88.0),
            avg_power_w: Some(86.4),
            mce_delta_corrected: 0,
            mce_delta_uncorrected: 0,
            new_mce_lines: Vec::new(),
            error: None,
        }],
    });

    for (w, h) in [(60u16, 18u16), (80, 24), (100, 30), (120, 36), (180, 48)] {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();

        for tab in [
            ViewTab::Monitor,
            ViewTab::Cpu,
            ViewTab::Memory,
            ViewTab::Test,
            ViewTab::System,
        ] {
            app.active_tab = tab;
            app.show_help = false;
            terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
            let text = buffer_text(&terminal);

            // Header must always show Tab 4 and Tab 5 without clipping off the right edge.
            assert!(
                text.contains("4:Tst") || text.contains("[4:Test]"),
                "Tab 4 clipped from header at {w}x{h} on {tab:?}:\n{text}"
            );
            assert!(
                text.contains("5:Sys") || text.contains("[5:Sys]") || text.contains("[5:System]"),
                "Tab 5 clipped from header at {w}x{h} on {tab:?}:\n{text}"
            );

            match tab {
                ViewTab::Monitor => {
                    assert!(text.contains("PPT"), "missing PPT gauge at {w}x{h}");
                    assert!(text.contains("Tctl"), "missing Tctl gauge at {w}x{h}");
                    assert!(text.contains("FCLK"), "missing FCLK summary at {w}x{h}");
                }
                ViewTab::Test => {
                    assert!(
                        text.contains("Post[k]:"),
                        "Sweep controls clipped Post[k] at {w}x{h}:\n{text}"
                    );
                    assert!(
                        text.contains("CE/UE") || text.contains("MCE Delta"),
                        "Sweep results MCE column clipped at {w}x{h}:\n{text}"
                    );
                }
                ViewTab::Memory => {
                    assert!(
                        text.contains("Memory Overview"),
                        "Memory overview header missing at {w}x{h}:\n{text}"
                    );
                    assert!(
                        text.contains("Edit Memory"),
                        "Memory editor panel missing at {w}x{h}:\n{text}"
                    );
                }
                ViewTab::System => {
                    assert!(
                        text.contains("Boot & Resume Persistence"),
                        "System persistence panel missing at {w}x{h}:\n{text}"
                    );
                }
                _ => {}
            }
        }

        // Help overlay must render cleanly at every size.
        app.show_help = true;
        terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
    }
}

#[test]
fn issue46_monitor_peaks_charts_core_picker_memory_channel_and_elevate() {
    use crate::tui::bench::TuiTestMode;
    use crate::tui::types::MonitorChartMetric;

    let (transport, hw) = mock_9700x();
    let mut app = App::new(500);
    app.poll_telemetry(&transport, &hw);
    app.refresh_memory(&transport, &hw);

    let press = |code| KeyEvent::new(code, KeyModifiers::NONE);

    // Phase 1: Monitor session peaks and chart metric cycling
    assert!(app.history.peak_ppt_w.is_some());
    assert!(app.history.peak_tctl_c.is_some());
    assert_eq!(app.monitor_chart_left, MonitorChartMetric::Ppt);
    assert_eq!(app.monitor_chart_right, MonitorChartMetric::Tctl);

    app.handle_key(press(KeyCode::Char('[')), &transport, &hw);
    assert_eq!(app.monitor_chart_left, MonitorChartMetric::Tdc);
    app.handle_key(press(KeyCode::Char(']')), &transport, &hw);
    assert_eq!(app.monitor_chart_right, MonitorChartMetric::Clock);
    app.handle_key(press(KeyCode::Char(']')), &transport, &hw);
    assert_eq!(app.monitor_chart_right, MonitorChartMetric::Ppt);

    app.handle_key(press(KeyCode::Char('x')), &transport, &hw);
    assert!(app.history.peak_ppt_w.is_none());
    assert!(app.history.peak_tctl_c.is_none());

    // Phase 2: Core-Cycler per-core selection
    app.active_tab = ViewTab::Test;
    app.bench.mode = TuiTestMode::CoreCycler;
    assert_eq!(app.bench.selected_cores(&hw).len(), 8);
    app.handle_key(press(KeyCode::Char('o')), &transport, &hw);
    assert_eq!(app.bench.selected_cores(&hw).len(), 7);
    assert!(app.bench.excluded_cores.contains(&0));
    app.handle_key(press(KeyCode::Down), &transport, &hw);
    app.handle_key(press(KeyCode::Char('o')), &transport, &hw);
    assert_eq!(app.bench.selected_cores(&hw).len(), 6);
    app.handle_key(press(KeyCode::Char('a')), &transport, &hw);
    assert_eq!(app.bench.selected_cores(&hw).len(), 8);
    app.handle_key(press(KeyCode::Char('N')), &transport, &hw);
    assert!(app.bench.selected_cores(&hw).is_empty());
    app.handle_key(press(KeyCode::Char('g')), &transport, &hw);
    assert!(!app.bench.running);
    app.handle_key(press(KeyCode::Char('a')), &transport, &hw);
    assert_eq!(app.bench.selected_cores(&hw).len(), 8);

    // Phase 4: Memory ZenTimings single-channel view + channel cycling
    app.active_tab = ViewTab::Memory;
    assert_eq!(app.mem_channel_idx, Some(0));
    let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
    terminal.draw(|f| draw_ui(f, &app, &hw)).unwrap();
    let mem_text = buffer_text(&terminal);
    assert!(mem_text.contains("ZenTimings & ODT"), "{mem_text}");
    assert!(mem_text.contains("ProcODT"), "{mem_text}");

    // Phase 3: Unprivileged 'S' triggers clean elevation request
    app.is_root = false;
    app.test_allow_writes = false;
    let should_quit = app.handle_key(press(KeyCode::Char('S')), &transport, &hw);
    assert!(should_quit);
    assert!(app.request_elevate);
}
