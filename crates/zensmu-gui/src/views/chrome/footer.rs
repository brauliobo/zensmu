//! Bottom status bar showing toasts, spinner, and telemetry polling cadence.

use crate::app::{error_message_suggests_report, ToastLevel, ZensmuApp, TELEMETRY_RING_CAPACITY};
use crate::views::theme::*;
use crate::views::widgets::{
    format_interval_label, panel_frame, REPORT_GITHUB_TOOLTIP, REPORT_ON_GITHUB_LABEL,
};
use eframe::egui::{self, text::LayoutJob, RichText, Stroke, TextFormat};

/// Bottom status bar showing last command toast / BIOS help / spinner and telemetry sampling status.
pub fn render_bottom_bar(app: &mut ZensmuApp, ctx: &egui::Context) {
    egui::TopBottomPanel::bottom("bottom_bar")
        .frame(panel_frame(egui::Margin::symmetric(14, 6)))
        .show(ctx, |ui| {
            let rate_text = if app.hw.is_none() {
                "Telemetry offline".into()
            } else if app.telemetry_paused {
                format!(
                    "Paused · {}/{} samples",
                    app.samples.len(),
                    TELEMETRY_RING_CAPACITY
                )
            } else {
                let hz = 1000.0 / (app.poll_interval_ms.max(1) as f64);
                format!(
                    "{hz:.1} Hz ({}) · {}/{} samples",
                    format_interval_label(app.poll_interval_ms),
                    app.samples.len(),
                    TELEMETRY_RING_CAPACITY
                )
            };

            let mut open_report_from_toast: Option<bool> = None;
            let mut dismiss_toast = false;

            let avail = ui.available_width();
            let rate_rich = RichText::new(&rate_text)
                .small()
                .monospace()
                .color(TEXT_MUTED);
            let rate_galley = egui::WidgetText::from(rate_rich.clone()).into_galley(
                ui,
                Some(egui::TextWrapMode::Extend),
                f32::INFINITY,
                egui::TextStyle::Small,
            );
            let rate_w = rate_galley.size().x;
            let stacked = avail < rate_w + 220.0;
            let left_w = if stacked {
                avail
            } else {
                (avail - rate_w - 16.0).max(160.0)
            };

            let bios_help = ctx.data(|d| {
                d.get_temp::<(String, &'static str)>(egui::Id::new("zensmu_bios_help_cur"))
            });

            let mut render_left = |ui: &mut egui::Ui| {
                if let Some(label) = app.runner.in_flight_label() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("Running: {label}…")).color(ACCENT_CYAN),
                            )
                            .wrap(),
                        );
                    });
                } else if let Some((h_title, h_summary)) = bios_help.as_ref() {
                    let mut job = LayoutJob::default();
                    let font_small = egui::TextStyle::Small.resolve(ui.style());
                    job.append(
                        &format!("{h_title}: "),
                        0.0,
                        TextFormat {
                            font_id: font_small.clone(),
                            color: ACCENT_CYAN,
                            ..Default::default()
                        },
                    );
                    job.append(
                        h_summary,
                        0.0,
                        TextFormat {
                            font_id: font_small,
                            color: TEXT_PRIMARY,
                            ..Default::default()
                        },
                    );
                    ui.add(egui::Label::new(job).wrap());
                } else if let Some(toast) = &app.toast {
                    let color = match toast.level {
                        ToastLevel::Info => ACCENT_CYAN,
                        ToastLevel::Success => ACCENT_EMERALD,
                        ToastLevel::Warning => ACCENT_AMBER,
                        ToastLevel::Error => ACCENT_CRIMSON,
                    };
                    let age = toast.created_at.elapsed().as_secs();
                    ui.horizontal_wrapped(|ui| {
                        ui.add(egui::Label::new(RichText::new(&toast.message).color(color)).wrap());
                        if age > 2 {
                            ui.label(
                                RichText::new(format!("({age}s ago)"))
                                    .small()
                                    .color(TEXT_MUTED),
                            );
                        }
                        if toast.level == ToastLevel::Error
                            && error_message_suggests_report(&toast.message)
                        {
                            let raw_pm = toast.message.to_ascii_lowercase().contains("pm table");
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(REPORT_ON_GITHUB_LABEL)
                                            .small()
                                            .strong()
                                            .color(ACCENT_CYAN),
                                    )
                                    .fill(tinted_bg(ACCENT_CYAN, PILL_ALPHA_CYAN))
                                    .stroke(Stroke::new(1.0_f32, ACCENT_CYAN.linear_multiply(0.55)))
                                    .corner_radius(egui::CornerRadius::same(10)),
                                )
                                .on_hover_text(REPORT_GITHUB_TOOLTIP)
                                .clicked()
                            {
                                open_report_from_toast = Some(raw_pm);
                            }
                        }
                        if ui
                            .add(egui::Button::new(RichText::new("×").small()).small())
                            .on_hover_text("Dismiss status message")
                            .clicked()
                        {
                            dismiss_toast = true;
                        }
                    });
                } else {
                    ui.add(
                        egui::Label::new(
                            RichText::new("Ready — telemetry reads sysfs without root.")
                                .color(TEXT_MUTED),
                        )
                        .wrap(),
                    );
                }
            };

            if stacked {
                ui.vertical(|ui| {
                    ui.set_width(avail);
                    render_left(ui);
                    ui.label(rate_rich);
                });
            } else {
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(left_w, 0.0),
                        egui::Layout::top_down(egui::Align::LEFT),
                        |ui| {
                            ui.set_width(left_w);
                            render_left(ui);
                        },
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(rate_rich);
                    });
                });
            }

            if let Some(raw_pm) = open_report_from_toast {
                if raw_pm {
                    app.open_report_modal_for_unsupported();
                } else {
                    app.open_report_modal();
                }
            }
            if dismiss_toast {
                app.toast = None;
            }
        });
}
