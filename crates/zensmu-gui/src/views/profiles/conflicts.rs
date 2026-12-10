//! Platform ACPI AML thermal handler, competing driver, daemon & cpufreq conflict card.

use crate::app::{PersistConfirmModal, PersistConfirmTarget, ZensmuApp};
use crate::elevate::{CliAction, TITLE_ENABLE_ENFORCE_SERVICE};
use crate::views::theme::*;
use crate::views::widgets::{card_frame, cta_button, muted_pill, split_or_wrap_row, tinted_pill};
use eframe::egui::{self, RichText, Ui};
use zensmu_core::debug::{
    collect_platform_thermal_report, format_thermal_table_ranges, ConflictActionKind,
    ConflictSeverity,
};
use zensmu_core::safety::persist::DEFAULT_ENFORCE_SERVICE_NAME;

pub(super) fn render_conflicts_card(
    app: &mut ZensmuApp,
    ui: &mut Ui,
    ctx: &egui::Context,
    has_hw: bool,
    busy: bool,
) {
    let report = app.acpi_report.clone();
    let warns = report.warning_count();
    let status = app.persist_status.clone();

    card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        split_or_wrap_row(
            ui,
            "acpi_conflicts_header",
            |ui| {
                ui.label(RichText::new("Platform ACPI, Thermal & Clock Conflicts").strong());
                if warns > 0 {
                    tinted_pill(
                        ui,
                        &format!("{warns} WARNING(S)"),
                        ACCENT_AMBER,
                        PILL_ALPHA_AMBER,
                    );
                } else if !report.conflicts.is_empty() {
                    tinted_pill(
                        ui,
                        &format!("{} NOTICE(S)", report.conflicts.len()),
                        ACCENT_CYAN,
                        PILL_ALPHA_CYAN,
                    );
                } else if report.acpi_tables_accessible {
                    tinted_pill(ui, "CLEAR", ACCENT_EMERALD, PILL_ALPHA_EMERALD);
                } else {
                    muted_pill(ui, "UNPRIV · AML LOCKED");
                }
            },
            |ui| {
                let scan_label = if report.acpi_tables_accessible || app.is_root {
                    "Refresh Conflicts"
                } else {
                    "Scan DSDT/SSDT AML (pkexec)"
                };
                if ui
                    .add_enabled(!busy, egui::Button::new(scan_label))
                    .on_hover_text(
                        "Inspect /sys/firmware/acpi/tables (mode 0400) for EC _Qxx / ALIB(0x0C) / DYTC handlers alongside drivers, daemons & cpufreq caps",
                    )
                    .clicked()
                {
                    if report.acpi_tables_accessible || app.is_root {
                        app.acpi_report = collect_platform_thermal_report();
                    } else {
                        app.dispatch_cli(CliAction::ConflictsScan { elevate: true }, ctx);
                    }
                }
            },
        );

        ui.add_space(6.0);
        if let Some(ref drift) = app.live_drift_warning {
            ui.label(
                RichText::new(format!("Live Overwrite Detected: {drift}"))
                    .small()
                    .strong()
                    .color(ACCENT_CRIMSON),
            );
            ui.add_space(4.0);
        }

        if let Some(ref note) = report.acpi_scan_note {
            ui.label(RichText::new(note).small().color(TEXT_MUTED));
            ui.add_space(4.0);
        }

        // Concise platform conflict context grid (shows runtime facts even before AML scan)
        egui::ScrollArea::horizontal()
            .id_salt("acpi_runtime_context_scroll")
            .auto_shrink([false, true])
            .show(ui, |ui| {
                egui::Grid::new("acpi_runtime_context_grid")
                    .num_columns(2)
                    .striped(true)
                    .spacing([14.0, 4.0])
                    .show(ui, |ui| {
                ui.label(RichText::new("ACPI AML Scan").small().color(TEXT_MUTED));
                let aml_txt = if report.acpi_tables_accessible {
                    let gpe_str = report
                        .ec_gpe
                        .map(|g| format!(", EC GPE=0x{g:02X}"))
                        .unwrap_or_default();
                    format!("{} table(s) scanned{gpe_str}", report.acpi_tables_scanned)
                } else {
                    "Locked (mode 0400) — click 'Scan DSDT/SSDT AML (pkexec)'".into()
                };
                ui.label(RichText::new(aml_txt).small().monospace());
                ui.end_row();

                if let Some(ref cf) = report.cpufreq {
                    let hw_mhz = cf.cpuinfo_max_khz.map(|k| k / 1000).unwrap_or(0);
                    let sc_mhz = cf.scaling_max_khz.map(|k| k / 1000).unwrap_or(0);
                    let mut flags = Vec::new();
                    if cf.boost_disabled {
                        flags.push("boost=0");
                    }
                    if cf.ppc_capped {
                        flags.push("_PPC cap");
                    }
                    if let Some(ref epp) = cf.epp {
                        flags.push(epp.as_str());
                    }
                    ui.label(RichText::new("CPU Frequency").small().color(TEXT_MUTED));
                    ui.label(
                        RichText::new(format!(
                            "{sc_mhz} / {hw_mhz} MHz{}",
                            if flags.is_empty() {
                                String::new()
                            } else {
                                format!(" ({})", flags.join(", "))
                            }
                        ))
                        .small()
                        .monospace()
                        .color(if cf.has_cap() {
                            ACCENT_AMBER
                        } else {
                            TEXT_PRIMARY
                        }),
                    );
                    ui.end_row();
                }

                if !report.competing_drivers.is_empty() {
                    let list: Vec<String> = report
                        .competing_drivers
                        .iter()
                        .map(|d| format!("{} [{}]", d.module_name, d.risk_level))
                        .collect();
                    ui.label(RichText::new("Platform Drivers").small().color(TEXT_MUTED));
                    ui.label(RichText::new(list.join(", ")).small().monospace());
                    ui.end_row();
                }

                if !report.active_daemons.is_empty() {
                    let list: Vec<&str> = report
                        .active_daemons
                        .iter()
                        .map(|d| d.service.as_str())
                        .collect();
                    ui.label(RichText::new("Power Daemons").small().color(TEXT_MUTED));
                    ui.label(RichText::new(list.join(", ")).small().monospace());
                    ui.end_row();
                }

                if !report.active_gpes.is_empty() {
                    let list: Vec<String> = report
                        .active_gpes
                        .iter()
                        .take(4)
                        .map(|g| {
                            format!(
                                "{}: {}{}",
                                g.name,
                                g.count,
                                if g.is_ec_gpe { " [EC0]" } else { "" }
                            )
                        })
                        .collect();
                    ui.label(RichText::new("Active GPEs").small().color(TEXT_MUTED));
                    ui.label(RichText::new(list.join(", ")).small().monospace());
                    ui.end_row();
                }
                    });
            });
        ui.add_space(6.0);

        if !report.aml_methods.is_empty() || !report.thermal_tables.is_empty() {
            for m in &report.aml_methods {
                ui.label(
                    RichText::new(format!("AML {}.{}: {} ({})", m.table, m.name, m.kind, m.detail))
                        .small()
                        .monospace()
                        .color(if m.calls_alib_0c {
                            ACCENT_AMBER
                        } else {
                            TEXT_PRIMARY
                        }),
                );
            }
            for tt in &report.thermal_tables {
                ui.label(
                    RichText::new(format!(
                        "OEM Table {}.{} ({} entries): {}",
                        tt.table,
                        tt.prefix,
                        tt.entry_count,
                        format_thermal_table_ranges(tt)
                    ))
                    .small()
                    .monospace()
                    .color(TEXT_MUTED),
                );
            }
            ui.add_space(4.0);
        }

        if report.conflicts.is_empty() {
            let msg = if report.acpi_tables_accessible {
                format!(
                    "Scanned {} ACPI table(s): no ALIB(0x0C), PMF, daemon, or cpufreq conflicts detected.",
                    report.acpi_tables_scanned
                )
            } else {
                "No unprivileged runtime conflicts detected. Click 'Scan DSDT/SSDT AML (pkexec)' above to inspect laptop EC/ACPI firmware handlers.".into()
            };
            ui.label(RichText::new(msg).small().color(TEXT_MUTED));
            return;
        }

        for conflict in &report.conflicts {
            let color = match conflict.severity {
                ConflictSeverity::Warning => ACCENT_AMBER,
                ConflictSeverity::Info => ACCENT_CYAN,
            };
            ui.label(
                RichText::new(format!("[{}] {}", conflict.source, conflict.title))
                    .small()
                    .strong()
                    .color(color),
            );
            ui.label(RichText::new(&conflict.detail).small().color(TEXT_MUTED));

            if !conflict.actions.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    for action in &conflict.actions {
                        match action {
                            ConflictActionKind::EnableEnforceService => {
                                let can_enable = has_hw
                                    && !busy
                                    && status.active_profile_exists
                                    && !status.enforce_service_active;
                                let label = if status.enforce_service_active {
                                    "Enforce Watchdog Active"
                                } else {
                                    TITLE_ENABLE_ENFORCE_SERVICE
                                };
                                if ui
                                    .add_enabled(can_enable, cta_button(label, CTA_EMERALD).small())
                                    .on_hover_text(if !status.active_profile_exists {
                                        "Save an active profile above first (`Persist Live SMU & Enable Service`)"
                                    } else {
                                        "Enable & start zensmu-enforce.service to restore drifted limits"
                                    })
                                    .clicked()
                                {
                                    app.persist_confirm = Some(PersistConfirmModal {
                                        title: TITLE_ENABLE_ENFORCE_SERVICE.into(),
                                        summary: "Enable zensmu-enforce.service to automatically restore [pbo]/[apu] limits overwritten by ACPI EC / ALIB / PMF.".into(),
                                        changes: vec![format!("Run `systemctl enable --now {DEFAULT_ENFORCE_SERVICE_NAME}`")],
                                        confirm_label: "Enable Watchdog".into(),
                                        is_destructive: false,
                                        target: PersistConfirmTarget::Cli(CliAction::PersistSetEnforce {
                                            enable: true,
                                        }),
                                    });
                                }
                            }
                            ConflictActionKind::UnlockCpufreq => {
                                if ui
                                    .add_enabled(
                                        !busy,
                                        cta_button("Unlock CPU Clocks", CTA_CRIMSON).small(),
                                    )
                                    .clicked()
                                {
                                    app.dispatch_cli(CliAction::ConflictUnlockClocks, ctx);
                                }
                            }
                            ConflictActionKind::UnbindDriver { driver, .. } => {
                                if ui
                                    .add_enabled(
                                        !busy,
                                        egui::Button::new(format!("Unbind {driver}")).small(),
                                    )
                                    .clicked()
                                {
                                    app.dispatch_cli(
                                        CliAction::ConflictToggleDriver {
                                            driver: driver.clone(),
                                            unbind: true,
                                        },
                                        ctx,
                                    );
                                }
                            }
                            ConflictActionKind::BindDriver { driver, .. } => {
                                if ui
                                    .add_enabled(
                                        !busy,
                                        egui::Button::new(format!("Re-bind {driver}")).small(),
                                    )
                                    .clicked()
                                {
                                    app.dispatch_cli(
                                        CliAction::ConflictToggleDriver {
                                            driver: driver.clone(),
                                            unbind: false,
                                        },
                                        ctx,
                                    );
                                }
                            }
                            ConflictActionKind::StopDaemon { service } => {
                                let short = service.strip_suffix(".service").unwrap_or(service);
                                if ui
                                    .add_enabled(
                                        !busy,
                                        egui::Button::new(format!("Stop {short}")).small(),
                                    )
                                    .clicked()
                                {
                                    app.dispatch_cli(
                                        CliAction::ConflictToggleDaemon {
                                            service: service.clone(),
                                            stop: true,
                                        },
                                        ctx,
                                    );
                                }
                            }
                            ConflictActionKind::SetPlatformProfile { choice } => {
                                if ui
                                    .add_enabled(
                                        !busy,
                                        egui::Button::new(format!("Set Profile: {choice}")).small(),
                                    )
                                    .clicked()
                                {
                                    app.dispatch_cli(
                                        CliAction::ConflictSetPlatformProfile {
                                            choice: choice.clone(),
                                        },
                                        ctx,
                                    );
                                }
                            }
                            ConflictActionKind::SetEpp { preference } => {
                                if ui
                                    .add_enabled(
                                        !busy,
                                        egui::Button::new(format!("Set EPP: {preference}")).small(),
                                    )
                                    .clicked()
                                {
                                    app.dispatch_cli(
                                        CliAction::ConflictSetEpp {
                                            preference: preference.clone(),
                                        },
                                        ctx,
                                    );
                                }
                            }
                            ConflictActionKind::DisableEnforceService => {}
                        }
                    }
                });
            }
            ui.add_space(4.0);
        }
    });
}
