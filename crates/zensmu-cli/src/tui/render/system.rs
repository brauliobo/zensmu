//! `[4:System]` tab: Boot persistence, TOML profile snapshot, safety mitigations & telemetry recorder.

use super::super::app::App;
use super::super::format::{badge_span, styled_block};
use super::super::palette;
use super::tune::tune_key_line;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Padding, Paragraph, Wrap};
use ratatui::Frame;
use zensmu_core::hw::identity::{driver_has_false_ok_bug, HardwareContext};
use zensmu_core::transport::sysfs::{DEFAULT_LOCK_PATH, DEFAULT_SYSFS_PATH};

pub(super) fn draw_system_tab(frame: &mut Frame, area: Rect, app: &App, hw: &HardwareContext) {
    if area.width >= 88 {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(48), Constraint::Percentage(52)])
            .split(area);

        let left = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(58), Constraint::Percentage(42)])
            .split(cols[0]);
        draw_persistence_card(frame, left[0], app);
        draw_recorder_card(frame, left[1], app);

        let right = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Min(9),
                Constraint::Length(7),
                Constraint::Length(8),
            ])
            .split(cols[1]);
        draw_acpi_conflicts_card(frame, right[0], app);
        draw_safety_driver_card(frame, right[1], app, hw);
        draw_recovery_actions_card(frame, right[2], app);
    } else {
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Percentage(30),
                Constraint::Percentage(24),
                Constraint::Percentage(24),
                Constraint::Percentage(22),
            ])
            .split(area);
        draw_persistence_card(frame, rows[0], app);
        draw_acpi_conflicts_card(frame, rows[1], app);
        draw_safety_driver_card(frame, rows[2], app, hw);
        draw_recovery_actions_card(frame, rows[3], app);
    }
}

fn draw_persistence_card(frame: &mut Frame, area: Rect, app: &App) {
    let ps = &app.persist_status;
    let accent = if ps.boot_guard_tripped {
        palette::RED
    } else if ps.service_enabled {
        palette::GREEN
    } else {
        palette::CYAN
    };
    let badge = if ps.boot_guard_tripped {
        badge_span(" GUARD TRIPPED ", palette::RED)
    } else if ps.service_enabled {
        badge_span(" BOOT ON ", palette::GREEN)
    } else {
        badge_span(" BOOT OFF ", palette::DIM)
    };
    let title = Line::from(vec![
        Span::styled(
            " Boot & Resume Persistence (systemd) ",
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        ),
        badge,
    ]);
    let block = styled_block(title, accent).padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let prof_status = if !ps.active_profile_exists {
        format!("not saved ({})", ps.active_profile_path)
    } else {
        match ps.active_profile_valid {
            Some(true) => format!("valid ({})", ps.active_profile_path),
            Some(false) => format!(
                "INVALID ({})",
                ps.active_profile_error.as_deref().unwrap_or("error")
            ),
            None => format!("present ({})", ps.active_profile_path),
        }
    };
    let svc_status = if ps.service_enabled {
        format!("enabled ({})", ps.service_name)
    } else if !ps.service_installed {
        format!("not installed ({})", ps.service_name)
    } else {
        format!("disabled ({})", ps.service_name)
    };
    let enforce_status = if ps.enforce_service_active {
        format!("ACTIVE ({})", ps.enforce_service_name)
    } else if ps.enforce_service_enabled {
        format!("enabled ({})", ps.enforce_service_name)
    } else if !ps.enforce_service_installed {
        format!("not installed ({})", ps.enforce_service_name)
    } else {
        format!("{} ({})", ps.enforce_service_state, ps.enforce_service_name)
    };

    let mut lines = vec![
        Line::from(vec![
            Span::styled("Profile:  ", Style::default().fg(palette::MUTED)),
            Span::styled(prof_status, Style::default().fg(palette::FG)),
        ]),
        Line::from(vec![
            Span::styled("Autoload: ", Style::default().fg(palette::MUTED)),
            Span::styled(
                if ps.modules_load_configured {
                    "ryzen_smu configured"
                } else {
                    "not configured"
                },
                Style::default().fg(if ps.modules_load_configured {
                    palette::GREEN
                } else {
                    palette::MUTED
                }),
            ),
        ]),
        Line::from(vec![
            Span::styled("Service:  ", Style::default().fg(palette::MUTED)),
            Span::styled(svc_status, Style::default().fg(palette::TEAL)),
        ]),
        Line::from(vec![
            Span::styled("Enforce:  ", Style::default().fg(palette::MUTED)),
            Span::styled(
                enforce_status,
                Style::default().fg(if ps.enforce_service_active {
                    palette::GREEN
                } else if app.acpi_report.warning_count() > 0 {
                    palette::YELLOW
                } else {
                    palette::MUTED
                }),
            ),
        ]),
        Line::from(vec![
            Span::styled("Resume:   ", Style::default().fg(palette::MUTED)),
            Span::styled(
                if ps.resume_hook_installed {
                    "zensmu-resume installed"
                } else {
                    "missing"
                },
                Style::default().fg(if ps.resume_hook_installed {
                    palette::GREEN
                } else {
                    palette::YELLOW
                }),
            ),
        ]),
        Line::from(""),
        tune_key_line("P", "Persist live SMU profile & enable boot service"),
        tune_key_line("E", "Enable / disable boot persistence service"),
        tune_key_line("F", "Enable / disable limit enforce watchdog service"),
        tune_key_line("s", "Export live SMU profile TOML to disk"),
    ];
    if ps.boot_guard_tripped {
        lines.push(tune_key_line("C", "Clear tripped boot-loop crash guard"));
    }

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
}

fn draw_recorder_card(frame: &mut Frame, area: Rect, app: &App) {
    let is_rec = app.recorder.is_some();
    let title = Line::from(vec![
        Span::styled(
            " Live Telemetry Recording (Unpriv) ",
            Style::default()
                .fg(if is_rec { palette::RED } else { palette::TEAL })
                .add_modifier(Modifier::BOLD),
        ),
        if is_rec {
            badge_span(" REC ", palette::RED)
        } else {
            badge_span(" IDLE ", palette::TEAL)
        },
    ]);
    let block = styled_block(title, palette::TEAL).padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines = vec![Line::from(vec![
        Span::styled("Format:   ", Style::default().fg(palette::MUTED)),
        Span::styled(
            app.record_format.as_str().to_ascii_uppercase(),
            Style::default()
                .fg(palette::CYAN)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "  ·  Samples buffered: ",
            Style::default().fg(palette::MUTED),
        ),
        Span::styled(
            format!("{}", app.history.ppt_w.samples.len()),
            Style::default().fg(palette::FG),
        ),
    ])];
    if let Some(ref rec) = app.recorder {
        lines.push(Line::from(vec![
            Span::styled("Writing:  ", Style::default().fg(palette::MUTED)),
            Span::styled(
                format!(
                    "{} ({} samples)",
                    rec.path().display(),
                    rec.stats().samples_written
                ),
                Style::default().fg(palette::RED),
            ),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(tune_key_line("w", "Start / stop live telemetry recording"));
    lines.push(tune_key_line(
        "W",
        "Cycle recording format (CSV / JSONL / PTS)",
    ));
    lines.push(Line::from(Span::styled(
        "Tip: Use `zensmu record` or systemd `--user` units for background logging & Prometheus.",
        Style::default().fg(palette::DIM),
    )));

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
}

fn draw_acpi_conflicts_card(frame: &mut Frame, area: Rect, app: &App) {
    let r = &app.acpi_report;
    let warns = r.warning_count();
    let accent = if warns > 0 {
        palette::YELLOW
    } else if !r.conflicts.is_empty() {
        palette::CYAN
    } else if r.acpi_tables_accessible {
        palette::GREEN
    } else {
        palette::MUTED
    };
    let badge = if warns > 0 {
        badge_span(format!(" {warns} WARN "), palette::YELLOW)
    } else if !r.conflicts.is_empty() {
        badge_span(format!(" {} INFO ", r.conflicts.len()), palette::CYAN)
    } else if r.acpi_tables_accessible {
        badge_span(" CLEAR ", palette::GREEN)
    } else {
        badge_span(" UNPRIV ", palette::DIM)
    };
    let title = Line::from(vec![
        Span::styled(
            " ACPI, Thermal & Clock Conflicts ",
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        ),
        badge,
    ]);
    let block = styled_block(title, accent).padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines = Vec::new();
    let aml_line = if r.acpi_tables_accessible {
        let alib_writers: Vec<&str> = r
            .aml_methods
            .iter()
            .filter(|m| m.calls_alib_0c)
            .map(|m| m.name.as_str())
            .collect();
        let chains = r.ec_query_chains();
        if !alib_writers.is_empty() {
            let chain_note = if chains.is_empty() {
                String::new()
            } else {
                format!(" via {}", chains.join(", "))
            };
            format!(
                "{} tbls · ALIB(0x0C) [{}]{chain_note}",
                r.acpi_tables_scanned,
                alib_writers.join(",")
            )
        } else {
            format!("{} ACPI tables scanned · clean", r.acpi_tables_scanned)
        }
    } else {
        "DSDT/SSDT 0400 locked — run `sudo zensmu top` or `sudo zensmu conflicts`".to_string()
    };
    lines.push(Line::from(vec![
        Span::styled("AML:      ", Style::default().fg(palette::MUTED)),
        Span::styled(
            aml_line,
            Style::default().fg(if r.has_aml_alib_writer() {
                palette::YELLOW
            } else if r.acpi_tables_accessible {
                palette::GREEN
            } else {
                palette::DIM
            }),
        ),
    ]));

    if let Some(tt) = r.thermal_tables.first() {
        lines.push(Line::from(vec![
            Span::styled("OEM Table:", Style::default().fg(palette::MUTED)),
            Span::styled(
                format!(
                    " {} ({} entries): {}",
                    tt.prefix,
                    tt.entry_count,
                    zensmu_core::debug::format_thermal_table_ranges(tt)
                ),
                Style::default().fg(palette::FG),
            ),
        ]));
    }

    if let Some(ref cf) = r.cpufreq {
        let hw_mhz = cf.cpuinfo_max_khz.map(|k| k / 1000).unwrap_or(0);
        let sc_mhz = cf.scaling_max_khz.map(|k| k / 1000).unwrap_or(0);
        let cap_col = if cf.has_cap() {
            palette::YELLOW
        } else {
            palette::GREEN
        };
        let mut extras = Vec::new();
        if cf.boost_disabled {
            extras.push("boost=0");
        }
        if cf.ppc_capped {
            extras.push("_PPC cap");
        }
        let extra_str = if extras.is_empty() {
            String::new()
        } else {
            format!(" ({})", extras.join(", "))
        };
        lines.push(Line::from(vec![
            Span::styled("Clocks:   ", Style::default().fg(palette::MUTED)),
            Span::styled(
                format!("{sc_mhz} / {hw_mhz} MHz{extra_str}"),
                Style::default().fg(cap_col),
            ),
        ]));
    }

    let drv_names: Vec<&str> = r
        .competing_drivers
        .iter()
        .map(|d| d.module_name.as_str())
        .collect();
    let daemon_names: Vec<&str> = r
        .active_daemons
        .iter()
        .map(|d| d.service.strip_suffix(".service").unwrap_or(&d.service))
        .collect();
    let gpe_str: Vec<String> = r
        .active_gpes
        .iter()
        .take(2)
        .map(|g| {
            format!(
                "{}({}{})",
                g.name,
                g.count,
                if g.is_ec_gpe { " EC0" } else { "" }
            )
        })
        .collect();
    let runtime_parts = [
        (!drv_names.is_empty()).then(|| format!("drv={}", drv_names.join(","))),
        (!daemon_names.is_empty()).then(|| format!("svc={}", daemon_names.join(","))),
        (!gpe_str.is_empty()).then(|| gpe_str.join(",")),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();
    if !runtime_parts.is_empty() {
        lines.push(Line::from(vec![
            Span::styled("Runtime:  ", Style::default().fg(palette::MUTED)),
            Span::styled(
                runtime_parts.join(" · "),
                Style::default().fg(palette::CYAN),
            ),
        ]));
    }

    if r.has_aml_alib_writer() || warns > 0 {
        lines.push(tune_key_line(
            "F",
            "Enable / disable zensmu-enforce watchdog",
        ));
    }
    if r.cpufreq.as_ref().is_some_and(|c| c.has_cap()) {
        lines.push(tune_key_line("U", "Unlock cpufreq / _PPC / boost cap"));
    }
    if !r.competing_drivers.is_empty() {
        lines.push(tune_key_line("M", "Unbind / rebind thermal/WMI driver"));
    }

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
}

fn draw_safety_driver_card(frame: &mut Frame, area: Rect, app: &App, hw: &HardwareContext) {
    let block = styled_block(" Driver Safety & Mitigations ", palette::PURPLE)
        .padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let affected = driver_has_false_ok_bug(&hw.driver.drv_version);
    let rsmu_rsp = hw
        .capabilities
        .rsp_addrs
        .rsmu_rsp
        .map(|a| format!("0x{a:08X}"))
        .unwrap_or_else(|| "none".into());
    let mp1_rsp = hw
        .capabilities
        .rsp_addrs
        .mp1_rsp
        .map(|a| format!("0x{a:08X}"))
        .unwrap_or_else(|| "none".into());
    let last_present = app.snapshot_store.last_state_path().exists();
    let boot_present = app.snapshot_store.boot_baseline_path().exists();

    let (conflict_summary, conflict_color) = if app.acpi_report.conflicts.is_empty() {
        if app.acpi_report.acpi_tables_accessible {
            (
                format!(
                    "clear ({} ACPI tables)",
                    app.acpi_report.acpi_tables_scanned
                ),
                palette::GREEN,
            )
        } else {
            (
                "unpriv runtime clear (sudo for DSDT/SSDT)".into(),
                palette::MUTED,
            )
        }
    } else {
        let labels: Vec<String> = app
            .acpi_report
            .conflicts
            .iter()
            .take(3)
            .map(|c| c.title.clone())
            .collect();
        let color = if app.acpi_report.warning_count() > 0 {
            palette::YELLOW
        } else {
            palette::CYAN
        };
        (labels.join(" · "), color)
    };

    let mut lines = vec![
        Line::from(vec![
            Span::styled("Driver:   ", Style::default().fg(palette::MUTED)),
            Span::styled(
                format!("ryzen_smu {} ({DEFAULT_SYSFS_PATH})", hw.driver.drv_version),
                Style::default().fg(palette::FG),
            ),
        ]),
        Line::from(vec![
            Span::styled("SMN RSP:  ", Style::default().fg(palette::MUTED)),
            Span::styled(
                format!(
                    "RSMU={rsmu_rsp} · MP1={mp1_rsp} ({})",
                    if affected {
                        "false-OK mitigated"
                    } else {
                        "verified + readback"
                    }
                ),
                Style::default().fg(palette::GREEN),
            ),
        ]),
        Line::from(vec![
            Span::styled("Lock:     ", Style::default().fg(palette::MUTED)),
            Span::styled(
                format!("flock ({DEFAULT_LOCK_PATH})"),
                Style::default().fg(palette::FG),
            ),
        ]),
        Line::from(vec![
            Span::styled("Snapshots:", Style::default().fg(palette::MUTED)),
            Span::styled(
                format!(
                    " last={} · boot-baseline={}",
                    if last_present { "present" } else { "none" },
                    if boot_present {
                        "present"
                    } else {
                        "on first write"
                    }
                ),
                Style::default().fg(palette::CYAN),
            ),
        ]),
        Line::from(vec![
            Span::styled("ACPI/Therm:", Style::default().fg(palette::MUTED)),
            Span::styled(
                format!(" {conflict_summary}"),
                Style::default().fg(conflict_color),
            ),
        ]),
        Line::from(vec![
            Span::styled("Board:    ", Style::default().fg(palette::MUTED)),
            Span::styled(
                crate::output::format_board_vrm_note(&app.board_info),
                Style::default().fg(palette::DIM),
            ),
        ]),
    ];
    if app
        .acpi_report
        .cpufreq
        .as_ref()
        .is_some_and(|c| c.has_cap())
    {
        lines.push(tune_key_line(
            "U",
            "Unlock external ACPI _PPC / cpufreq clock cap",
        ));
    }
    if !app.acpi_report.competing_drivers.is_empty() && inner.height > 7 {
        lines.push(tune_key_line(
            "M",
            "Unbind / rebind competing platform WMI/PMF driver",
        ));
    }

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
}

fn draw_recovery_actions_card(frame: &mut Frame, area: Rect, app: &App) {
    let block =
        styled_block(" Recovery & Reset Actions ", palette::ORANGE).padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let priv_note = if app.can_write() {
        Span::styled(
            "Write mode active (root) — all actions preview dry-run ops first.",
            Style::default().fg(palette::GREEN),
        )
    } else {
        Span::styled(
            "Read-only preview mode — relaunch with `sudo zensmu top` to apply.",
            Style::default().fg(palette::YELLOW),
        )
    };

    let lines = vec![
        Line::from(priv_note),
        Line::from(""),
        tune_key_line("R", "Rollback to last pre-change snapshot"),
        tune_key_line("B", "Reset to boot baseline snapshot"),
        tune_key_line("Z", "Reset Curve Optimizer & iGPU CO to 0"),
        tune_key_line("D", "Revert all CO/Shaper/Scalar/PBO to factory stock"),
        tune_key_line("r", "Refresh telemetry, SMU mailbox, memory & status"),
    ];

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
}
