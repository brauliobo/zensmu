//! Per-core CPU Curve Optimizer autotune (`zensmu autotune`) UI card.

use super::autotune_recovery::{interruption_text, render_saved_config, resume_step_text};
use super::theme::*;
use super::widgets::{card_frame, cta_button, grid_header_row};
use crate::app::{AutotuneUiState, ZensmuApp};
use crate::elevate::CliAction;
use eframe::egui::{self, RichText, Ui};
use std::fmt::Write as _;
use zensmu_core::bench::autotune::{
    validate_autotune_config, AutotuneConfig, AutotuneOutcome, AutotunePhase, AutotuneProgress,
    AutotuneRecoveryState, AutotuneReport, AutotuneRestoration, AutotuneResumeStep,
};
use zensmu_core::bench::{MAX_DURATION_PER_CORE_SECS, MIN_DURATION_PER_CORE_SECS};
use zensmu_core::error::Error;
use zensmu_core::hw::identity::HardwareContext;

pub(super) const AUTOTUNE_RISK_WARNING: &str = "Do not change Curve Optimizer from another tool during tuning. Stop and restore requests rollback, but a hang, forced termination (SIGKILL), or power loss can prevent in-process rollback.";

pub(crate) fn render_autotune_card(
    app: &mut ZensmuApp,
    hw: &HardwareContext,
    ui: &mut Ui,
    ctx: &egui::Context,
) {
    render_autotune_card_inner(app, Some(hw), ui, ctx);
}

pub(super) fn render_autotune_without_hardware(app: &mut ZensmuApp, ui: &mut Ui, ctx: &egui::Context) {
    if show_live_panel(&app.autotune, app.runner.is_autotune_running()) {
        ui.add_space(12.0);
        render_autotune_card_inner(app, None, ui, ctx);
    }
}

fn show_live_panel(tune: &AutotuneUiState, running: bool) -> bool {
    running || !tune.progress_log.is_empty() || tune.last_report.is_some() || tune.error.is_some()
}

fn render_autotune_card_inner(
    app: &mut ZensmuApp,
    hw: Option<&HardwareContext>,
    ui: &mut Ui,
    ctx: &egui::Context,
) {
    let running = app.runner.is_autotune_running();
    let busy = app.runner.is_busy() || app.bench.running;
    let recovery_blocks_fresh = app.autotune.recovery_error.is_some()
        || app.autotune.recovery.as_ref().is_some_and(|r| r.state != AutotuneRecoveryState::None);
    let mut stop = false;
    let mut preview = None;
    let mut save_profile = false;
    let mut apply_profile = false;

    card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new("Per-core Auto Tune").strong());
        ui.label(
            RichText::new(
                "Starts at neutral CPU CO, searches each physical core independently in steps of 5 CO, refines after a compute failure, and adds a 2 CO margin. The final check tests one core at a time with all candidate offsets set together.",
            )
            .small()
            .color(TEXT_MUTED),
        );
        ui.label(
            RichText::new(
                "The tested offsets are temporary. Auto Tune verifies restoration before issuing a recommendation. A resumed run uses the restoration target shown in its preview.",
            )
            .small()
            .color(TEXT_MUTED),
        );
        ui.label(
            RichText::new(
                "A recommendation reflects only these tests and is never applied automatically.",
            )
            .small()
            .color(TEXT_MUTED),
        );
        ui.label(RichText::new(AUTOTUNE_RISK_WARNING).small().color(ACCENT_AMBER));
        ui.add_space(8.0);

        let mut config = AutotuneConfig {
            floor: app.autotune.floor.unwrap_or_else(|| {
                hw.and_then(|hw| hw.capabilities.co_bounds).map_or(0, |bounds| bounds.soft_min)
            }),
            probe_secs: app.autotune.probe_secs,
            verify_secs: app.autotune.verify_secs,
        };
        if let Some(saved) = app.autotune.resume_config.filter(|_| running) {
            render_saved_config(ui, saved);
        } else if let Some(bounds) = hw
            .and_then(|hw| hw.capabilities.co_bounds)
            .filter(|bounds| bounds.soft_min <= -1 && !recovery_blocks_fresh)
        {
            ui.add_enabled_ui(!busy, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Search floor:").small().color(TEXT_MUTED));
                        if ui
                            .add(
                                egui::DragValue::new(&mut config.floor)
                                    .range(bounds.soft_min..=-1)
                                    .suffix(" CO"),
                            )
                            .changed()
                        {
                            app.autotune.floor = Some(config.floor);
                        }
                    });
                    duration_input(ui, "Probe per core:", &mut config.probe_secs);
                    duration_input(ui, "Verify per core:", &mut config.verify_secs);
                });
            });
            app.autotune.probe_secs = config.probe_secs;
            app.autotune.verify_secs = config.verify_secs;
        }

        if running {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                if app.autotune.stopping {
                    ui.label("Stop requested; waiting for restoration report…");
                } else if app.autotune.resume_config.is_some() {
                    ui.label("Auto Tune recovery in progress…");
                } else {
                    ui.label("Auto Tune in progress…");
                }
                stop = ui
                    .add_enabled(
                        !app.autotune.stopping,
                        cta_button("Stop and restore", CTA_CRIMSON),
                    )
                    .clicked();
            });
        } else if let Some(hw) = hw.filter(|_| !recovery_blocks_fresh) {
            let validation = validate_autotune_config(hw, &config);
            if ui
                .add_enabled(
                    !busy && validation.is_ok(),
                    cta_button("Preview Auto Tune", CTA_EMERALD),
                )
                .on_hover_text("Preview possible writes without changing hardware or running workloads")
                .clicked()
            {
                preview = Some(config);
            }
            if let Err(error) = validation {
                let reason = match error {
                    Error::UnsupportedCapability {
                        capability: "set_co_per_core" | "get_co_per_core",
                        ..
                    } => RichText::new(
                        "Unavailable: The CPU must support both reading and writing per-core CO.",
                    ),
                    error => RichText::new(format!("Cannot preview: {error}")),
                };
                ui.label(reason.small().color(ACCENT_AMBER));
            } else if app.bench.running {
                ui.label(
                    RichText::new("Wait for Core-Cycler to stop before starting Auto Tune.")
                        .small()
                        .color(TEXT_MUTED),
                );
            } else if busy {
                ui.label(
                    RichText::new("Wait for the current CLI command to finish.")
                        .small()
                        .color(TEXT_MUTED),
                );
            }
        }

        if show_live_panel(&app.autotune, running) {
            render_live_panel(ui, hw, &app.autotune, running);
        }

        if let Some(error) = &app.autotune.error {
            ui.label(RichText::new(error).color(ACCENT_CRIMSON));
        }
        if let Some(error) = &app.autotune.co_readback_error {
            ui.label(RichText::new(error).color(ACCENT_CRIMSON));
        }
        if let Some(report) = &app.autotune.last_report {
            render_report_summary(ui, report, app.autotune.recovery_pending);
            if hw.is_some() && app.autotune.savable_recommendation().is_some() {
                (save_profile, apply_profile) =
                    render_profile_actions(ui, &mut app.autotune.profile_save_path, busy);
            }
            render_report_table(ui, report);
        }
    });

    if stop {
        app.request_autotune_stop();
    }
    if let Some(hw) = hw.filter(|_| save_profile) {
        app.save_autotune_profile(hw);
    }
    if apply_profile {
        app.preview_apply_autotune_profile(ctx);
    }
    if let Some(config) = preview {
        app.dispatch_cli(
            CliAction::Autotune {
                floor: config.floor,
                probe_secs: config.probe_secs,
                verify_secs: config.verify_secs,
                dry_run: true,
            },
            ctx,
        );
    }
}

fn render_live_panel(ui: &mut Ui, hw: Option<&HardwareContext>, tune: &AutotuneUiState, running: bool) {
    ui.add_space(8.0);
    egui::Frame::NONE
        .fill(BG_PANEL)
        .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Live tuning panel").strong());

            let step = live_step(tune, running);
            for (label, text, tint) in [
                ("Now", step.now, step.tint),
                ("Next", step.next, ACCENT_VIOLET),
            ] {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(label).small().strong().color(tint));
                    ui.label(RichText::new(text).small());
                });
            }

            if let Some(target) = step.target {
                render_live_target(ui, tune, target);
            }

            if running || !tune.progress_log.is_empty() || !tune.live_offsets.is_empty() || tune.offsets_uncertain {
                ui.add_space(4.0);
                ui.separator();
                if ui.available_width() >= 620.0 {
                    ui.columns(2, |cols| {
                        render_live_offsets(&mut cols[0], hw, tune, running);
                        render_activity_log(&mut cols[1], tune);
                    });
                } else {
                    render_live_offsets(ui, hw, tune, running);
                    ui.add_space(4.0);
                    render_activity_log(ui, tune);
                }
            }
        });
}

#[derive(Clone, Copy)]
enum LiveTarget {
    Testing {
        core: u32,
        cpu: u32,
        phase: AutotunePhase,
    },
    Setting {
        core: u32,
        requested: i32,
    },
}

fn render_live_target(ui: &mut Ui, tune: &AutotuneUiState, target: LiveTarget) {
    use AutotuneProgress::Testing;
    let (core, cpu, heading) = match target {
        LiveTarget::Testing { core, cpu, .. } => (core, Some(cpu), "Active physical core"),
        LiveTarget::Setting { core, .. } => {
            let cpu = tune.progress_log.iter().rev().find_map(|event| match event {
                Testing { core_index, logical_cpu, .. } if *core_index == core => Some(*logical_cpu),
                _ => None,
            });
            (core, cpu, "Target physical core")
        }
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(format!("{heading} {core}")).strong());
        if let Some(cpu) = cpu {
            ui.label(RichText::new(format!("Logical CPU {cpu}")).small().color(TEXT_MUTED));
        }
        let (offset, tint) = match tune.live_offsets.get(&core) {
            Some(co) if !tune.offsets_uncertain => (format!("Current CO {co:+}"), ACCENT_EMERALD),
            Some(co) => (format!("Last verified CO {co:+}"), ACCENT_AMBER),
            None => ("Current CO unknown".into(), ACCENT_AMBER),
        };
        ui.label(RichText::new(offset).monospace().color(tint));
        match target {
            LiveTarget::Testing { phase, .. } => {
                let seconds = match (phase, tune.resume_config) {
                    (AutotunePhase::Verify, Some(config)) => config.verify_secs,
                    (_, Some(config)) => config.probe_secs,
                    (AutotunePhase::Verify, None) => tune.verify_secs,
                    (_, None) => tune.probe_secs,
                };
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("{seconds} s per-core target"))
                            .small()
                            .color(TEXT_MUTED),
                    )
                    .extend(),
                );
            }
            LiveTarget::Setting { requested, .. } => {
                ui.label(
                    RichText::new(format!("Requested CO {requested:+}"))
                        .small()
                        .color(ACCENT_AMBER),
                );
            }
        }
    });
}

struct LiveStep {
    now: &'static str,
    next: &'static str,
    tint: egui::Color32,
    target: Option<LiveTarget>,
}

impl LiveStep {
    fn new(now: &'static str, next: &'static str, tint: egui::Color32) -> Self {
        Self { now, next, tint, target: None }
    }
}

fn live_step(tune: &AutotuneUiState, running: bool) -> LiveStep {
    use AutotunePhase::{Neutral, Search, Verify};
    use AutotuneProgress::*;
    let step = LiveStep::new;

    if !running {
        if let Some(report) = &tune.last_report {
            let (now, tint) = match report.outcome {
                AutotuneOutcome::Completed => ("Auto Tune completed.", ACCENT_EMERALD),
                AutotuneOutcome::Failed => ("Auto Tune failed.", ACCENT_CRIMSON),
                AutotuneOutcome::Cancelled => ("Auto Tune was cancelled.", ACCENT_AMBER),
            };
            let next = if report.restoration == AutotuneRestoration::Failed {
                "Check the restoration error before tuning again."
            } else if tune.savable_recommendation().is_some() {
                "Review the recommendation below."
            } else {
                "Review the run report below."
            };
            return step(now, next, tint);
        }
        let next = if tune.offsets_uncertain {
            "Check the CPU offsets before tuning again."
        } else {
            "Review the error below."
        };
        return step("No final Auto Tune report.", next, ACCENT_CRIMSON);
    }
    let resumed = tune.resume_config.is_some();

    let mut newest = tune.progress_log.iter().rev();
    match newest.next() {
        Some(Restoring) => step(
            if resumed { "Restoring the recovery target offsets." } else { "Restoring the original offsets." },
            "Verify the restored offsets and finish the report.",
            ACCENT_AMBER,
        ),
        Some(Restored { verified }) => step(
            if *verified { "Restoration verified." } else { "Restoration was not verified." },
            "Wait for the final report.",
            if *verified { ACCENT_EMERALD } else { ACCENT_CRIMSON },
        ),
        _ if tune.stopping => step(
            "Stopping Auto Tune.",
            "Wait for the CLI to stop and restore any changed offsets.",
            ACCENT_AMBER,
        ),
        None => step(
            "Waiting for the first readback.",
            if resumed {
                "Confirm the saved recovery plan and read current offsets."
            } else {
                "Read the original offsets before starting the baseline."
            },
            ACCENT_CYAN,
        ),
        Some(Started { .. }) if resumed => step(
            "Current offsets read before recovery.",
            if matches!(
                newest.next(),
                Some(Resumed { next: AutotuneResumeStep::RestoreOnly { .. }, .. })
            ) {
                "Restore and verify the target offsets without running a workload."
            } else {
                "Restore and verify the target offsets before the neutral baseline."
            },
            ACCENT_CYAN,
        ),
        Some(Started { .. }) => step(
            "Original offsets read.",
            "Confirm neutral CO and run the baseline one core at a time.",
            ACCENT_CYAN,
        ),
        Some(Resumed { next, .. }) => step(
            "Saved Auto Tune session loaded.",
            if matches!(next, AutotuneResumeStep::RestoreOnly { .. }) {
                "Restore and verify the target offsets without running a workload."
            } else {
                "Verify the restoration target, run the neutral baseline, then continue from the saved step."
            },
            ACCENT_CYAN,
        ),
        Some(Setting { phase, updates }) => {
            let now = match phase {
                Neutral => "Setting neutral baseline offsets.",
                Search => "Setting a search offset.",
                Verify => "Setting the final candidate offsets.",
            };
            let target = match (phase, updates.as_slice()) {
                (Search, &[(core, requested)]) => Some(LiveTarget::Setting { core, requested }),
                _ => None,
            };
            LiveStep { target, ..step(now, "Read back the offsets before continuing.", ACCENT_AMBER) }
        }
        Some(OffsetsVerified { .. }) => step(
            "Offset readback verified.",
            match newest.next() {
                Some(Started { .. }) if resumed => "Run the neutral baseline one core at a time.",
                Some(Setting { phase: Neutral, .. }) => "Run the baseline one core at a time.",
                Some(Setting { phase: Search, .. }) => "Continue the per-core search.",
                Some(Setting { phase: Verify, .. }) => "Verify the candidates one core at a time.",
                _ => "Continue to the next tuning step.",
            },
            ACCENT_EMERALD,
        ),
        Some(Testing { phase, core_index, logical_cpu, .. }) => {
            let (now, next) = match phase {
                Neutral if resumed => ("Neutral baseline test.", "If the baseline passes, continue from the saved checkpoint."),
                Neutral => ("Neutral baseline test.", "If the baseline passes, start the per-core search."),
                Search => {
                    let refining = newest.any(|event| matches!(
                        event,
                        ProbeFinished { core_index: rejected_core, passed: false, .. }
                            if rejected_core == core_index
                    ) || matches!(
                        event,
                        Resumed {
                            next: AutotuneResumeStep::Search {
                                core_index: saved_core, first_fail: Some(_), ..
                            }, ..
                        } if saved_core == core_index
                    ));
                    let now = if refining { "Refinement probe." } else { "Search step probe." };
                    (now, "A pass can advance the search; a rejection narrows the interval.")
                }
                Verify => (
                    "Final verification, one core at a time.",
                    if resumed { "After verification, restore the recovery target offsets." } else { "After verification, restore the original offsets." },
                ),
            };
            let target = LiveTarget::Testing { core: *core_index, cpu: *logical_cpu, phase: *phase };
            LiveStep { target: Some(target), ..step(now, next, ACCENT_CYAN) }
        }
        Some(ProbeFinished { passed: true, .. }) => step(
            "Probe passed.",
            "Continue searching or finish this core at the search limit.",
            ACCENT_EMERALD,
        ),
        Some(ProbeFinished { passed: false, .. }) => step(
            "Probe rejected.",
            "Return to the last passing CO; refine if the interval allows.",
            ACCENT_AMBER,
        ),
    }
}

fn render_live_offsets(ui: &mut Ui, hw: Option<&HardwareContext>, tune: &AutotuneUiState, running: bool) {
    let (heading, tint) = if tune.offsets_uncertain {
        let pending = running
            && match tune.progress_log.back() {
                Some(AutotuneProgress::Resumed { .. } | AutotuneProgress::Setting { .. } | AutotuneProgress::Restoring) => true,
                Some(AutotuneProgress::Started { .. }) => tune.resume_config.is_some(),
                _ => false,
            };
        let heading = match (pending, tune.live_offsets.is_empty()) {
            (true, false) => "Readback pending; last verified offsets",
            (true, true) => "Readback pending; offsets unknown",
            (false, false) => "Current offsets unknown; last verified values below",
            (false, true) => "Current offsets unknown",
        };
        (heading, ACCENT_AMBER)
    } else if tune.live_offsets.is_empty() {
        ("No offset readback yet", TEXT_MUTED)
    } else if running {
        ("Current per-core CO (verified)", ACCENT_EMERALD)
    } else {
        ("Last verified per-core CO", TEXT_MUTED)
    };
    ui.label(RichText::new(heading).small().strong().color(tint));
    egui::ScrollArea::vertical()
        .id_salt("autotune_live_offsets")
        .max_height(60.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let mut render_core = |index| {
                    let (label, tint) = match tune.live_offsets.get(&index) {
                        Some(co) => (format!("Core {index}: {co:+}"), tint),
                        None => (format!("Core {index}: ?"), TEXT_MUTED),
                    };
                    ui.add(egui::Label::new(RichText::new(label).small().monospace().color(tint)).extend());
                };
                if let Some(hw) = hw {
                    for core in &hw.topology.cores {
                        render_core(core.index);
                    }
                } else {
                    for &index in tune.live_offsets.keys() {
                        render_core(index);
                    }
                }
            });
        });
}

fn render_activity_log(ui: &mut Ui, tune: &AutotuneUiState) {
    use AutotuneProgress::*;
    ui.label(RichText::new("Activity log").small().strong().color(TEXT_MUTED));
    egui::ScrollArea::vertical()
        .id_salt("autotune_activity_log")
        .max_height(116.0)
        .auto_shrink([false, true])
        .stick_to_bottom(true)
        .show(ui, |ui| {
            if tune.progress_log.is_empty() {
                ui.label(RichText::new("Waiting for tuning activity.").small().color(TEXT_MUTED));
            }
            for event in &tune.progress_log {
                let (line, tint) = match event {
                    Started { offsets } => (
                        offset_line(
                            if tune.resume_config.is_some() { "Current CO before recovery:" } else { "Original CO read:" },
                            offsets.iter().map(|(&core, &co)| (core, co)),
                        ),
                        TEXT_MUTED,
                    ),
                    Resumed { config, restore_co, next, interruption } => {
                        let mut line = format!(
                            "Recovering saved Auto Tune: floor {:+} CO, probe {} s/core, verify {} s/core.",
                            config.floor, config.probe_secs, config.verify_secs,
                        );
                        if let Some(interruption) = interruption {
                            let _ = write!(line, " {}", interruption_text(interruption));
                        }
                        let _ = write!(line, " {}", resume_step_text(next));
                        if let AutotuneResumeStep::Verify { vector } = next {
                            let _ = write!(line, " {}", offset_line(
                                "Final vector to verify:",
                                vector.iter().map(|(&core, &co)| (core, co)),
                            ));
                        }
                        let _ = write!(line, " {}", offset_line(
                            "Restoration target:",
                            restore_co.iter().map(|(&core, &co)| (core, co)),
                        ));
                        (line, ACCENT_CYAN)
                    }
                    Setting { phase, updates } => (
                        offset_line(
                            match phase {
                                AutotunePhase::Neutral => "Request baseline CO:",
                                AutotunePhase::Search => "Request search CO:",
                                AutotunePhase::Verify => "Request final candidate CO:",
                            },
                            updates.iter().copied(),
                        ),
                        ACCENT_AMBER,
                    ),
                    OffsetsVerified { .. } => ("CO readback verified.".into(), ACCENT_EMERALD),
                    Testing { phase, core_index, logical_cpu, co } => (
                        format!(
                            "{}: core {core_index} / CPU {logical_cpu} at {co:+} CO.",
                            match phase {
                                AutotunePhase::Neutral => "Baseline",
                                AutotunePhase::Search => "Probe",
                                AutotunePhase::Verify => "Final check",
                            },
                        ),
                        ACCENT_CYAN,
                    ),
                    ProbeFinished { core_index, co, passed } => {
                        let result = if *passed { "passed" } else { "rejected" };
                        let tint = if *passed { ACCENT_EMERALD } else { ACCENT_AMBER };
                        (format!("Core {core_index}: {co:+} CO {result}."), tint)
                    }
                    Restoring => (
                        if tune.resume_config.is_some() { "Restoring recovery target CO." } else { "Restoring original CO." }.into(),
                        ACCENT_AMBER,
                    ),
                    Restored { verified: true } => (
                        if tune.resume_config.is_some() { "Recovery target CO restored and verified." } else { "Original CO restored and verified." }.into(),
                        ACCENT_EMERALD,
                    ),
                    Restored { verified: false } => ("Restoration readback not verified.".into(), ACCENT_CRIMSON),
                };
                ui.label(RichText::new(line).small().color(tint));
            }
        });
}

pub(super) fn offset_line(heading: &str, values: impl Iterator<Item = (u32, i32)>) -> String {
    let mut line = String::from(heading);
    for (core, co) in values {
        let _ = write!(line, " C{core} {co:+}");
    }
    line
}

fn duration_input(ui: &mut Ui, label: &str, secs: &mut u64) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).small().color(TEXT_MUTED));
        ui.add(
            egui::DragValue::new(secs)
                .range(MIN_DURATION_PER_CORE_SECS..=MAX_DURATION_PER_CORE_SECS)
                .suffix(" s"),
        );
    });
}

pub(super) fn render_report_summary(ui: &mut Ui, report: &AutotuneReport, recovery_pending: bool) {
    ui.add_space(8.0);
    ui.separator();
    ui.horizontal_wrapped(|ui| {
        let (outcome, tint) = match report.outcome {
            AutotuneOutcome::Completed => ("Tune outcome: Completed", ACCENT_EMERALD),
            AutotuneOutcome::Failed => ("Tune outcome: Failed", ACCENT_CRIMSON),
            AutotuneOutcome::Cancelled => ("Tune outcome: Cancelled", ACCENT_AMBER),
        };
        ui.label(RichText::new(outcome).strong().color(tint));
        let (restoration, tint) = match report.restoration {
            AutotuneRestoration::NotNeeded if recovery_pending => (
                "Restoration not performed; recovery is still pending.",
                ACCENT_AMBER,
            ),
            AutotuneRestoration::NotNeeded => ("Restoration: Not needed", TEXT_MUTED),
            AutotuneRestoration::Verified => ("Restoration: Verified", ACCENT_EMERALD),
            AutotuneRestoration::Failed => ("Restoration: Failed", ACCENT_CRIMSON),
        };
        ui.label(RichText::new(restoration).strong().color(tint));
    });
    if let Some(error) = &report.error {
        ui.label(RichText::new(error).color(ACCENT_CRIMSON));
    }
    if let Some(error) = &report.restore_error {
        ui.label(RichText::new(error).color(ACCENT_CRIMSON));
    }
    let verification = if report.recommendation.is_some() {
        "Verification passed on every core with the full candidate vector set."
    } else {
        "No recommendation is available from this run."
    };
    ui.label(RichText::new(verification).small().color(TEXT_MUTED));
    if report.attempts.iter().any(|a| a.dmesg_readable == Some(false)) {
        ui.label(
            RichText::new(
                "Kernel logs were unreadable for at least one check; MCE detection was limited.",
            )
                .small()
                .color(ACCENT_AMBER),
        );
    }
}

fn render_profile_actions(ui: &mut Ui, path: &mut String, busy: bool) -> (bool, bool) {
    ui.add_space(8.0);
    ui.label(
        RichText::new(
            "Save Profile exports a standalone .toml file without applying settings or saving them for boot.",
        )
        .small()
        .color(TEXT_MUTED),
    );
    ui.label(RichText::new("Profile path:").small().color(TEXT_MUTED));
    let path_width = (ui.available_width() - 8.0).clamp(0.0, 360.0);
    ui.add(
        egui::TextEdit::singleline(path)
            .desired_width(path_width)
            .hint_text("autotune.toml"),
    );
    let actions = ui
        .horizontal_wrapped(|ui| {
            let save = ui
                .add_enabled(!path.trim().is_empty(), egui::Button::new("Save Profile"))
                .clicked();
            let apply = ui
                .add_enabled(!busy, cta_button("Preview & Apply Profile", CTA_EMERALD))
                .on_hover_text("Preview live CPU offsets without exporting a profile")
                .on_disabled_hover_text(
                    "Wait for the current CLI command or Core-Cycler test to finish",
                )
                .clicked();
            (save, apply)
        })
        .inner;
    ui.add_space(8.0);
    actions
}

pub(super) fn render_report_table(ui: &mut Ui, report: &AutotuneReport) {
    egui::ScrollArea::horizontal()
        .id_salt("per_core_autotune_results")
        .show(ui, |ui| {
            egui::Grid::new("per_core_autotune_table")
                .num_columns(6)
                .striped(true)
                .spacing([12.0, 4.0])
                .show(ui, |ui| {
                    grid_header_row(
                        ui,
                        &["Core", "Original CO", "Restore target CO", "Deepest passed", "Recommended CO", "Search floor"],
                    );
                    for core in &report.cores {
                        let recommended = report
                            .recommendation
                            .as_ref()
                            .and_then(|values| values.get(&core.index))
                            .copied();
                        ui.label(RichText::new(core.index.to_string()).monospace());
                        render_offset(ui, Some(core.original));
                        render_offset(ui, report.restore_co.get(&core.index).copied());
                        render_offset(ui, core.deepest_passed);
                        render_offset(ui, recommended);
                        ui.label(if core.floor_reached { "Reached" } else { "—" });
                        ui.end_row();
                    }
                });
        });
}

pub(super) fn render_offset(ui: &mut Ui, offset: Option<i32>) {
    if let Some(offset) = offset {
        ui.label(RichText::new(format!("{offset:+}")).monospace());
    } else {
        ui.label("—");
    }
}
