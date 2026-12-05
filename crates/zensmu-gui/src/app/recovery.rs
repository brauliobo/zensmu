//! Read-only checkpoint discovery and explicit recovery confirmation.

use super::{ToastLevel, ZensmuApp};
use crate::elevate::{AutotuneRecoveryActionKind as RecoveryKind, CliAction};
use zensmu_core::bench::autotune::{
    read_autotune_recovery, AutotuneRecoveryPreview, AutotuneRecoveryState,
    AutotuneRecoverySummary, AutotuneResumeStep,
};
use zensmu_core::safety::autotune_checkpoint::AutotuneCheckpointStore;

const PREVIEW_CHANGED: &str = "The Auto Tune recovery session changed. Open a new preview before continuing.";

fn recovery_kind(summary: &AutotuneRecoverySummary) -> Option<RecoveryKind> {
    match summary.state {
        AutotuneRecoveryState::Interrupted => Some(RecoveryKind::Resume),
        AutotuneRecoveryState::RestoreOnly => Some(RecoveryKind::RestoreOnly),
        AutotuneRecoveryState::Finished => Some(RecoveryKind::Finished),
        AutotuneRecoveryState::Running | AutotuneRecoveryState::None => None,
    }
}

fn preview_kind(preview: &AutotuneRecoveryPreview) -> RecoveryKind {
    match preview {
        AutotuneRecoveryPreview::Finished { .. } => RecoveryKind::Finished,
        AutotuneRecoveryPreview::Resume(plan) => match &plan.next {
            AutotuneResumeStep::RestoreOnly { .. } => RecoveryKind::RestoreOnly,
            _ => RecoveryKind::Resume,
        },
    }
}

fn preview_matches(summary: &AutotuneRecoverySummary, preview: &AutotuneRecoveryPreview) -> bool {
    let Some(session) = &summary.session else {
        return false;
    };
    let (id, revision) = match preview {
        AutotuneRecoveryPreview::Resume(plan) => (&plan.session_id, plan.revision),
        AutotuneRecoveryPreview::Finished { session_id, revision, .. } => (session_id, *revision),
    };
    recovery_kind(summary) == Some(preview_kind(preview))
        && id == &session.session_id
        && revision == session.revision
}

impl ZensmuApp {
    pub(crate) fn refresh_autotune_recovery(&mut self, offer_prompt: bool) {
        #[cfg(not(test))]
        let result = read_autotune_recovery(&AutotuneCheckpointStore::default());
        #[cfg(test)]
        let result = {
            let Some(store) = &self.autotune_recovery_store else {
                return;
            };
            read_autotune_recovery(store)
        };

        let state = &mut self.autotune;
        match result {
            Ok(summary) => {
                state.recovery_error = None;
                state.recovery = (summary.state != AutotuneRecoveryState::None).then_some(summary);
            }
            Err(error) => {
                state.recovery = None;
                state.recovery_error = Some(error.to_string());
            }
        }
        let actionable = state.recovery.as_ref().and_then(recovery_kind).is_some();
        if !actionable {
            state.recovery_prompt = false;
        } else if offer_prompt && !self.autotune_recovery_prompt_offered {
            self.autotune_recovery_prompt_offered = true;
            state.recovery_prompt = true;
        }
        if state.recovery_preview.as_ref().is_some_and(|preview| {
            !state.recovery.as_ref().is_some_and(|summary| preview_matches(summary, preview))
        }) {
            state.recovery_preview = None;
        }
    }

    #[cfg(test)]
    pub(crate) fn set_autotune_recovery_store_for_test(&mut self, store: AutotuneCheckpointStore) {
        self.autotune_recovery_store = Some(store);
        self.refresh_autotune_recovery(true);
    }

    /// Request a fresh read-only proposal; the frame dispatches it through normal admission.
    pub(crate) fn preview_autotune_recovery(&mut self) {
        self.refresh_autotune_recovery(false);
        let Some(kind) = self.autotune.recovery.as_ref().and_then(recovery_kind) else {
            let message = match &self.autotune.recovery_error {
                Some(error) => error.clone(),
                None if self.autotune.recovery.is_some() => {
                    "Another Auto Tune or guarded profile apply is running.".into()
                }
                None => "No saved Auto Tune recovery session is available.".into(),
            };
            self.show_autotune_recovery_error(message);
            return;
        };
        self.autotune.recovery_preview = None;
        self.pending_autotune_recovery_action = Some(CliAction::AutotuneResume { kind, token: None });
    }

    /// Accept only the proposal that was shown, then let the CLI recheck its token under lock.
    pub(crate) fn confirm_autotune_recovery(&mut self, preview: AutotuneRecoveryPreview) {
        self.autotune.recovery_preview = None;
        self.refresh_autotune_recovery(false);
        if !self.autotune.recovery.as_ref().is_some_and(|summary| preview_matches(summary, &preview)) {
            self.show_autotune_recovery_error(PREVIEW_CHANGED.into());
            return;
        }
        self.pending_autotune_recovery_action = Some(CliAction::AutotuneResume {
            kind: preview_kind(&preview),
            token: Some(preview.token().to_owned()),
        });
    }

    pub(super) fn present_autotune_recovery_preview(&mut self, preview: Box<AutotuneRecoveryPreview>) {
        let kind = self.autotune_recovery_in_flight.take();
        self.refresh_autotune_recovery(false);
        if kind != Some(preview_kind(&preview))
            || !self.autotune.recovery.as_ref().is_some_and(|summary| preview_matches(summary, &preview))
        {
            self.show_autotune_recovery_error(PREVIEW_CHANGED.into());
            return;
        }
        self.autotune.recovery_prompt = false;
        self.autotune.recovery_preview = Some(preview);
    }

    pub(super) fn fail_autotune_recovery_action(&mut self, message: &str) -> bool {
        if self.autotune_recovery_in_flight.take().is_none() {
            return false;
        }
        self.refresh_autotune_recovery(false);
        self.autotune.recovery_action_error = Some(message.to_owned());
        true
    }

    fn show_autotune_recovery_error(&mut self, message: String) {
        self.set_toast(ToastLevel::Warning, message.clone());
        self.autotune.recovery_action_error = Some(message);
    }
}
