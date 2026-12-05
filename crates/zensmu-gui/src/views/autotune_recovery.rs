//! Read-only Auto Tune recovery discovery and explicit confirmation.

use super::autotune::{
    offset_line, render_offset, render_report_summary, render_report_table, AUTOTUNE_RISK_WARNING,
};
use super::theme::*;
use super::widgets::{card_frame, cta_button, grid_header_row};
use crate::app::{Tab, ZensmuApp};
use eframe::egui::{self, RichText, Ui};
use std::fmt::Write as _;
use zensmu_core::bench::autotune::{
    AutotuneConfig, AutotuneInterruption, AutotuneRecoveryPreview, AutotuneRecoverySession,
    AutotuneRecoveryState, AutotuneRestoreSource, AutotuneResumePreview, AutotuneResumeStep,
};
use zensmu_core::safety::persist::DEFAULT_ACTIVE_PROFILE_PATH;

struct RecoveryDialog {
    title: &'static str,
    preview: &'static str,
}

impl RecoveryDialog {
    fn for_state(state: AutotuneRecoveryState) -> Option<Self> {
        match state {
            AutotuneRecoveryState::Interrupted => Some(Self {
                title: "Interrupted Auto Tune",
                preview: "Preview resume",
            }),
            AutotuneRecoveryState::RestoreOnly => Some(Self {
                title: "Auto Tune restoration pending",
                preview: "Preview restore without workload",
            }),
            AutotuneRecoveryState::Finished => Some(Self {
                title: "Saved Auto Tune report",
                preview: "View saved report",
            }),
            AutotuneRecoveryState::None | AutotuneRecoveryState::Running => None,
        }
    }
}

pub(super) fn render_autotune_recovery_card(app: &mut ZensmuApp, ui: &mut Ui) {
    let recovery = app.autotune.recovery.as_ref();
    let state = recovery.map_or(AutotuneRecoveryState::None, |summary| summary.state);
    let dialog = RecoveryDialog::for_state(state);
    let running_elsewhere = state == AutotuneRecoveryState::Running && !app.runner.is_autotune_running();
    if dialog.is_none() && !running_elsewhere && app.autotune.recovery_error.is_none()
        && app.autotune.recovery_action_error.is_none()
    {
        return;
    }

    let busy = app.runner.is_busy() || app.bench.running;
    let wait_reason = "Wait for the current CLI command or Core-Cycler test to finish.";
    let mut refresh = false;
    let preview = card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new("Auto Tune recovery").strong());
        if let Some(error) = &app.autotune.recovery_error {
            ui.label(RichText::new(error).color(ACCENT_CRIMSON));
        }
        if let Some(error) = &app.autotune.recovery_action_error {
            ui.label(RichText::new(error).color(ACCENT_CRIMSON));
        }
        if running_elsewhere {
            ui.label(RichText::new("Another process owns the Auto Tune session. Recovery is unavailable until it releases the session.").small().color(TEXT_MUTED));
            ui.add_space(6.0);
            refresh = ui
                .add_enabled(!busy, cta_button("Refresh recovery status", CTA_EMERALD))
                .on_disabled_hover_text(wait_reason)
                .clicked();
        }
        if let Some(dialog) = dialog {
            if let Some(session) = recovery.and_then(|summary| summary.session.as_ref()) {
                render_session_summary(ui, session);
            }
            if app.autotune.recovery_prompt || app.autotune.recovery_preview.is_some() {
                return false;
            }
            ui.add_space(6.0);
            return ui
                .add_enabled(!busy && app.autotune.recovery_error.is_none(), cta_button(dialog.preview, CTA_EMERALD))
                .on_disabled_hover_text(wait_reason)
                .clicked();
        }
        false
    }).inner;
    ui.add_space(12.0);
    if refresh {
        app.refresh_autotune_recovery(false);
    } else if preview {
        app.autotune.recovery_prompt = false;
        app.preview_autotune_recovery();
    }
}

pub(crate) fn render_autotune_recovery_modals(ctx: &egui::Context, app: &mut ZensmuApp) {
    if app.disclaimer_modal.is_some() || app.pending_modal.is_some() || app.persist_confirm.is_some()
        || app.report_modal.open
    {
        return;
    }
    let busy = app.runner.is_busy() || app.bench.running;

    if let Some(preview) = app.autotune.recovery_preview.as_deref() {
        let (title, action, tint) = match preview {
            AutotuneRecoveryPreview::Resume(preview) => match &preview.next {
                AutotuneResumeStep::RestoreOnly { .. } => (
                    "Preview CPU CO restoration",
                    "Confirm & Restore without workload",
                    CTA_CRIMSON,
                ),
                _ => ("Preview Auto Tune resume", "Confirm & Resume", CTA_CRIMSON),
            },
            AutotuneRecoveryPreview::Finished { .. } => (
                "Review saved Auto Tune report",
                "Acknowledge report",
                CTA_EMERALD,
            ),
        };
        if let Some(confirm) = render_dialog(ctx, title, (action, tint), "Cancel", busy, |ui| {
            match preview {
                AutotuneRecoveryPreview::Resume(preview) => render_resume_preview(ui, preview),
                AutotuneRecoveryPreview::Finished { report, .. } => {
                    ui.label("This run has already finished. Acknowledging clears its saved checkpoint; it does not change CPU offsets or run a workload.");
                    render_report_summary(ui, report, false);
                    render_report_table(ui, report);
                }
            }
        }) {
            if let Some(preview) = app.autotune.recovery_preview.take().filter(|_| confirm) {
                if matches!(preview.as_ref(), AutotuneRecoveryPreview::Resume(_)) {
                    app.active_tab = Tab::CurveOptimizer;
                }
                app.confirm_autotune_recovery(*preview);
            }
        }
        return;
    }

    if !app.autotune.recovery_prompt {
        return;
    }
    let Some(summary) = app.autotune.recovery.as_ref() else {
        return;
    };
    let Some(dialog) = RecoveryDialog::for_state(summary.state) else {
        return;
    };
    if let Some(preview) = render_dialog(ctx, dialog.title, (dialog.preview, CTA_EMERALD), "Later", busy, |ui| {
        ui.label("Auto Tune found a saved session. Nothing runs automatically.");
        if let Some(session) = &summary.session {
            render_session_summary(ui, session);
        }
        ui.label(RichText::new("You can return to this session on the Curve Optimizer tab.").small().color(TEXT_MUTED));
    }) {
        app.autotune.recovery_prompt = false;
        if preview {
            app.preview_autotune_recovery();
        }
    }
}

fn render_dialog(
    ctx: &egui::Context,
    title: &str,
    primary: (&str, egui::Color32),
    cancel: &str,
    busy: bool,
    body: impl FnOnce(&mut Ui),
) -> Option<bool> {
    let screen = ctx.screen_rect();
    let width = (screen.width() - 40.0).clamp(1.0, 580.0);
    let body_height = (screen.height() - 144.0).clamp(48.0, 480.0);
    let dialog = egui::Modal::new(egui::Id::new(("autotune_recovery", title)))
        .frame(
            egui::Frame::window(&ctx.style())
                .fill(BG_CARD)
                .stroke(egui::Stroke::new(1.5_f32, ACCENT_AMBER)),
        )
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.heading(title);
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height(body_height)
                .auto_shrink([false, true])
                .show(ui, body);
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if ui.button(cancel).clicked() {
                    Some(false)
                } else if ui
                    .add_enabled(!busy, cta_button(primary.0, primary.1))
                    .on_disabled_hover_text("Wait for the current CLI command or Core-Cycler test to finish.")
                    .clicked()
                {
                    Some(true)
                } else {
                    None
                }
            }).inner
        });
    dialog.inner.or_else(|| dialog.should_close().then_some(false))
}

fn render_session_summary(ui: &mut Ui, session: &AutotuneRecoverySession) {
    let total = session.cores.len();
    let completed = match &session.next {
        Some(AutotuneResumeStep::Neutral) => Some(0),
        Some(AutotuneResumeStep::Search { core_index, .. }) => {
            Some(session.cores.partition_point(|core| core.index < *core_index))
        }
        Some(AutotuneResumeStep::Verify { .. }) => Some(total),
        Some(AutotuneResumeStep::RestoreOnly { .. }) | None => None,
    };
    if let Some(completed) = completed {
        ui.label(format!("Search completed on {completed} of {total} physical cores."));
    } else {
        let passed = session.cores.iter().filter(|core| core.deepest_passed.is_some()).count();
        ui.label(format!("Saved passing CO on {passed} of {total} physical cores."));
    }
    render_saved_config(ui, session.config);
    if let Some(interruption) = &session.interruption {
        ui.label(RichText::new(interruption_text(interruption)).color(ACCENT_AMBER));
    }
    if let Some(next) = &session.next {
        ui.label(format!("Next: {}", resume_step_text(next)));
    }
}

pub(super) fn render_saved_config(ui: &mut Ui, config: AutotuneConfig) {
    ui.label(
        RichText::new(format!(
            "Saved run: floor {:+} CO · probe {} s/core · verify {} s/core",
            config.floor, config.probe_secs, config.verify_secs,
        ))
        .small()
        .color(TEXT_MUTED),
    );
}

pub(super) fn interruption_text(interruption: &AutotuneInterruption) -> String {
    match interruption {
        AutotuneInterruption::Probe { core_index, candidate } => format!(
            "Interrupted probe: physical core {core_index} at {candidate:+} CO. Cause unknown; this is not a recorded compute failure. That candidate will not be retried."
        ),
        AutotuneInterruption::Verify { .. } => {
            "Final verification was interrupted. Cause unknown; no result was recorded for that pass.".into()
        }
    }
}

pub(super) fn resume_step_text(next: &AutotuneResumeStep) -> String {
    match next {
        AutotuneResumeStep::Neutral => "Run the neutral baseline on all physical cores, then start the search.".into(),
        AutotuneResumeStep::Search { core_index, logical_cpu, last_pass, first_fail, candidate } => {
            let mut text = format!(
                "After the neutral baseline, continue on physical core {core_index} (logical CPU {logical_cpu}). Last passing CO: {last_pass:+}."
            );
            if let Some(boundary) = first_fail {
                let _ = write!(text, " Search boundary: {boundary:+} CO.");
            }
            if let Some(candidate) = candidate {
                let _ = write!(text, " Next probe: {candidate:+} CO.");
            } else {
                text.push_str(" Finish this core from the saved bounds without another probe.");
            }
            text
        }
        AutotuneResumeStep::Verify { .. } => {
            "After the neutral baseline, run full verification from the first physical core without repeating the search.".into()
        }
        AutotuneResumeStep::RestoreOnly { .. } => {
            "Restore and verify the target CPU offsets without running a workload.".into()
        }
    }
}

fn render_resume_preview(ui: &mut Ui, preview: &AutotuneResumePreview) {
    let restore_only = matches!(preview.next, AutotuneResumeStep::RestoreOnly { .. });
    if restore_only {
        ui.label("Only the CPU Curve Optimizer offsets below will be restored and verified. No workload will run.");
    } else {
        render_saved_config(ui, preview.config);
        ui.label("The target offsets below will be restored first. Auto Tune then runs the neutral baseline on all physical cores and continues from saved results. After testing, the same restoration target is verified again.");
        ui.label(RichText::new(AUTOTUNE_RISK_WARNING).small().color(ACCENT_AMBER));
    }
    if let Some(interruption) = &preview.interruption {
        ui.label(RichText::new(interruption_text(interruption)).color(ACCENT_AMBER));
        if let AutotuneInterruption::Verify { vector } = interruption {
            ui.label(offset_line("Interrupted final vector:", vector.iter().map(|(&core, &co)| (core, co))));
            if matches!(preview.next, AutotuneResumeStep::Verify { .. }) {
                ui.label("The next final verification moves each negative CO 2 points toward zero, without going above zero.");
            }
        }
    }
    ui.label(format!("Next: {}", resume_step_text(&preview.next)));
    match &preview.next {
        AutotuneResumeStep::Verify { vector } => {
            ui.label(offset_line("Final vector to verify:", vector.iter().map(|(&core, &co)| (core, co))));
        }
        AutotuneResumeStep::RestoreOnly { error: Some(error), .. } => {
            ui.label(RichText::new(error).color(ACCENT_AMBER));
        }
        _ => {}
    }

    ui.add_space(8.0);
    ui.label(RichText::new("CPU CO restoration target").strong());
    let source = match (preview.new_boot, preview.restore_source) {
        (true, AutotuneRestoreSource::ActiveProfile) => format!(
            "Source: active profile ({DEFAULT_ACTIVE_PROFILE_PATH}). Only its CPU CO settings are used. Per-core values override the all-core value; a core keeps its current offset only if neither setting covers it."
        ),
        (true, AutotuneRestoreSource::Original) => format!(
            "Active profile not found ({DEFAULT_ACTIVE_PROFILE_PATH}). The target uses the original offsets saved when this Auto Tune run began."
        ),
        (false, AutotuneRestoreSource::ActiveProfile) => {
            "Source: this boot's saved restoration target, originally derived from the active profile. The profile is not read again for this boot.".into()
        }
        (false, AutotuneRestoreSource::Original) => {
            "Source: this boot's saved restoration target, based on the original offsets at the start of this Auto Tune run.".into()
        }
    };
    ui.label(source);
    if preview.current_co == preview.restore_co {
        ui.label(RichText::new("The current offsets already match the restoration target.").small().color(TEXT_MUTED));
    } else {
        ui.label(RichText::new("Confirmation changes CPU CO on the highlighted physical cores.").color(ACCENT_AMBER));
    }
    ui.label(RichText::new("If the proposal changes before confirmation, a new preview is required.").small().color(TEXT_MUTED));
    egui::ScrollArea::horizontal().id_salt("recovery_co_scroll").show(ui, |ui| {
        egui::Grid::new("recovery_co_preview").num_columns(3).striped(true).show(ui, |ui| {
            grid_header_row(ui, &["Physical core", "Current CO", "Target CO"]);
            for (&core, &target) in &preview.restore_co {
                let current = preview.current_co.get(&core).copied();
                ui.monospace(core.to_string());
                render_offset(ui, current);
                if current == Some(target) {
                    render_offset(ui, Some(target));
                } else {
                    ui.label(RichText::new(format!("{target:+}")).monospace().color(ACCENT_AMBER));
                }
                ui.end_row();
            }
        });
    });
}
