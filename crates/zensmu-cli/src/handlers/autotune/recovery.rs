use super::{
    emit_progress, finish_run, start_live_stop_bridge, sync_interrupt, write_report,
};
use crate::commands::{AutotuneCommand, Cli};
use crate::handlers::mutation::prompt_yes_no;
use crate::handlers::{sysfs_path, CliOutcome};
use serde::Serialize;
use std::collections::BTreeMap;
use std::io::{self, IsTerminal, Write};
use zensmu_core::bench::autotune::{
    prepare_autotune_resume, read_autotune_recovery, AutotuneCheckpoint, AutotuneCursor,
    AutotuneInterruption, AutotuneRecoveryPreview, AutotuneRecoveryState, AutotuneRecoverySummary,
    AutotuneRestoreSource, AutotuneResumeStep,
};
use zensmu_core::error::{Error, Result};
use zensmu_core::hw::identity::HardwareContext;
use zensmu_core::safety::autotune_checkpoint::AutotuneCheckpointStore;
use zensmu_core::transport::SmuTransport;

pub(super) fn status(
    cli: &Cli,
    store: &AutotuneCheckpointStore,
    output: impl Write,
) -> Result<CliOutcome> {
    let summary = read_autotune_recovery(store)?;
    write_recovery(output, cli.json, &summary, |output, summary| write_status(output, summary))?;
    Ok(CliOutcome::Success)
}

pub(super) fn discard(cli: &Cli, store: &AutotuneCheckpointStore) -> Result<CliOutcome> {
    if cli.dry_run {
        return Err(Error::InvalidInput("--discard-recovery conflicts with --dry-run".into()));
    }
    require_consent_mode(cli, "--discard-recovery")?;
    // Hold ownership while asking, so another process cannot replace the journal being discarded.
    let owner = store.try_lock()?;
    eprintln!(
        "Warning: Discarding deletes the saved Auto Tune recovery data and does not change CPU CO. \
         If restoration has not been verified, this loses the saved recovery target and can leave \
         temporary offsets in effect."
    );
    if !cli.yes && !prompt_yes_no("Discard Auto Tune recovery? [y/N]: ", "Recovery kept.")? {
        return Ok(CliOutcome::ExitWithCode(1));
    }
    let discarded = owner.discard()?;
    if cli.json {
        println!(r#"{{"discarded":{discarded}}}"#);
    } else if !cli.quiet {
        println!("{}", if discarded {
            "Auto Tune recovery discarded; CPU CO unchanged."
        } else {
            "No Auto Tune recovery checkpoint to discard."
        });
    }
    Ok(CliOutcome::Success)
}

pub(super) fn resume(
    cli: &Cli,
    transport: &dyn SmuTransport,
    cmd: &AutotuneCommand,
    store: &AutotuneCheckpointStore,
    probe_hardware: impl Fn() -> Result<HardwareContext>,
    output: impl Write,
) -> Result<CliOutcome> {
    if cli.guard_path.is_some() {
        return Err(Error::InvalidInput(
            "--resume does not support --guard-path; it uses the system boot guard".into(),
        ));
    }
    let driver_path = sysfs_path(cli);
    let preview = || -> Result<AutotuneRecoveryPreview> {
        let checkpoint = require_checkpoint(store.load()?)?;
        if matches!(checkpoint.cursor, AutotuneCursor::Finished { .. }) {
            AutotuneRecoveryPreview::finished(&checkpoint)
        } else {
            let hw = probe_hardware()?;
            let prepared = prepare_autotune_resume(transport, &hw, &driver_path, &checkpoint)?;
            Ok(AutotuneRecoveryPreview::Resume(prepared.preview().clone()))
        }
    };
    if cli.dry_run {
        write_recovery(output, cli.json, &preview()?, |output, proposal| write_preview(output, proposal))?;
        return Ok(CliOutcome::Success);
    }

    require_consent_mode(cli, "--resume")?;
    let consented;
    let expected_token = if cli.yes {
        cmd.resume_token.as_deref()
    } else {
        let proposal = preview()?;
        check_token(cmd.resume_token.as_deref(), proposal.token())?;
        write_preview(io::stderr().lock(), &proposal).map_err(|source| Error::Io {
            path: "stderr".into(),
            source,
        })?;
        let prompt = match &proposal {
            AutotuneRecoveryPreview::Finished { .. } => "Acknowledge this saved report and clean up recovery? [y/N]: ",
            AutotuneRecoveryPreview::Resume(plan) if matches!(plan.next, AutotuneResumeStep::RestoreOnly { .. }) => {
                "Restore CPU CO without running a workload? [y/N]: "
            }
            AutotuneRecoveryPreview::Resume(_) => "Restore the shown CPU CO target and continue Auto Tune? [y/N]: ",
        };
        if !prompt_yes_no(prompt, "Aborted; recovery kept and CPU CO unchanged.")? {
            return Ok(CliOutcome::ExitWithCode(1));
        }
        consented = proposal.token().to_owned();
        Some(consented.as_str())
    };

    let sig_bridge = start_live_stop_bridge(cmd)?;
    let stop_flag = sig_bridge.stop_flag();
    let owner = store.try_lock()?;
    let mut checkpoint = require_checkpoint(owner.load()?)?;
    if let AutotuneCursor::Finished { report } = &checkpoint.cursor {
        if expected_token.is_some() {
            check_token(expected_token, AutotuneRecoveryPreview::finished(&checkpoint)?.token())?;
        }
        if sync_interrupt(stop_flag) {
            return Ok(CliOutcome::ExitWithCode(1));
        }
        let outcome = write_report(output, cli.json, report)?;
        owner.discard()?;
        return Ok(outcome);
    }

    let hw = probe_hardware()?;
    let prepared = prepare_autotune_resume(transport, &hw, &driver_path, &checkpoint)?;
    let plan = prepared.preview();
    check_token(expected_token, &plan.token)?;
    if cli.yes {
        if plan.new_boot && plan.restore_source == AutotuneRestoreSource::Original {
            eprintln!("No active profile found; CPU CO will be restored to the original offsets from the saved session.");
        }
        if !matches!(plan.next, AutotuneResumeStep::RestoreOnly { .. }) {
            eprintln!("Warning: Temporary CPU CO offsets can cause instability or a crash. Do not change CO with other tools during Auto Tune.");
        }
    }
    sync_interrupt(stop_flag);
    let report = prepared.run(&mut checkpoint, stop_flag, |next| owner.commit(next), |progress| {
        sync_interrupt(stop_flag);
        emit_progress(cli, cmd, progress);
    })?;
    finish_run(output, cli.json, report, &checkpoint.cursor, &owner)
}

fn require_checkpoint(checkpoint: Option<AutotuneCheckpoint>) -> Result<AutotuneCheckpoint> {
    checkpoint.ok_or_else(|| Error::InvalidInput("no Auto Tune recovery checkpoint found".into()))
}

fn require_consent_mode(cli: &Cli, flag: &str) -> Result<()> {
    if !cli.yes && (cli.json || cli.quiet || !io::stdin().is_terminal() || !io::stderr().is_terminal()) {
        return Err(Error::InvalidInput(format!(
            "autotune {flag} requires --yes in JSON, quiet, or non-interactive mode"
        )));
    }
    Ok(())
}

fn check_token(expected: Option<&str>, current: &str) -> Result<()> {
    if expected.is_some_and(|expected| expected != current) {
        return Err(Error::InvalidInput(
            "the Auto Tune recovery proposal changed; request a new recovery preview before continuing".into(),
        ));
    }
    Ok(())
}

fn write_recovery<T: Serialize, W: Write>(
    mut output: W,
    json: bool,
    value: &T,
    text: impl FnOnce(&mut W, &T) -> io::Result<()>,
) -> Result<()> {
    if json {
        serde_json::to_writer_pretty(&mut output, value)
            .map_err(|error| Error::Serde(error.to_string()))?;
        writeln!(output)
    } else {
        text(&mut output, value)
    }
    .and_then(|()| output.flush())
    .map_err(|source| Error::Io { path: "stdout".into(), source })
}

fn write_status(mut output: impl Write, summary: &AutotuneRecoverySummary) -> io::Result<()> {
    let state = match summary.state {
        AutotuneRecoveryState::None => "none",
        AutotuneRecoveryState::Running => "running",
        AutotuneRecoveryState::Interrupted => "interrupted",
        AutotuneRecoveryState::RestoreOnly => "restore-only",
        AutotuneRecoveryState::Finished => "finished",
    };
    writeln!(output, "Auto Tune recovery: {state}")?;
    if let Some(session) = &summary.session {
        writeln!(output, "Session {} (revision {})", session.session_id, session.revision)?;
        writeln!(output, "Saved search: floor {:+}, {}s per probe, {}s per verification core",
            session.config.floor, session.config.probe_secs, session.config.verify_secs)?;
        write!(output, "Saved passing CO by core:")?;
        let mut completed = session.cores.iter().filter_map(|core| {
            core.deepest_passed.map(|co| (core.index, co))
        }).peekable();
        if completed.peek().is_none() {
            write!(output, " none")?;
        }
        for (index, co) in completed {
            write!(output, " {index}={co:+}")?;
        }
        writeln!(output)?;
        if let Some(interruption) = &session.interruption {
            write_interruption(&mut output, interruption)?;
        }
        if let Some(next) = &session.next {
            write_next(&mut output, next)?;
        }
    }
    Ok(())
}

fn write_preview(mut output: impl Write, proposal: &AutotuneRecoveryPreview) -> io::Result<()> {
    match proposal {
        AutotuneRecoveryPreview::Finished { session_id, revision, report, .. } => {
            writeln!(output, "Session {session_id} (revision {revision}) has finished. Acknowledging it removes the recovery data without changing CPU CO or running a workload.")?;
            super::write_text_report(output, report)
        }
        AutotuneRecoveryPreview::Resume(plan) => {
            writeln!(output, "Auto Tune recovery for session {} (revision {})", plan.session_id, plan.revision)?;
            let source = match (plan.new_boot, plan.restore_source) {
                (true, AutotuneRestoreSource::Original) => "original offsets from the saved session (no active profile found)",
                (true, AutotuneRestoreSource::ActiveProfile) => "active profile over the current CPU CO offsets",
                (false, AutotuneRestoreSource::Original) => "saved original offsets for this boot",
                (false, AutotuneRestoreSource::ActiveProfile) => "saved active-profile target for this boot",
            };
            writeln!(output, "CPU CO restoration target: {source}")?;
            for (index, current) in &plan.current_co {
                writeln!(output, "  Core {index}: {current:+} -> {:+}", plan.restore_co[index])?;
            }
            if let Some(interruption) = &plan.interruption {
                write_interruption(&mut output, interruption)?;
            }
            if matches!(plan.next, AutotuneResumeStep::Search { .. } | AutotuneResumeStep::Verify { .. }) {
                writeln!(output, "After restoration, recheck all cores at neutral CO before continuing from the saved step.")?;
            }
            write_next(&mut output, &plan.next)?;
            if !matches!(plan.next, AutotuneResumeStep::RestoreOnly { .. }) {
                writeln!(output, "Saved search: floor {:+}, {}s per probe, {}s per verification core",
                    plan.config.floor, plan.config.probe_secs, plan.config.verify_secs)?;
                writeln!(output, "Warning: Resuming changes CPU CO and runs a workload after checking restoration. Temporary offsets can cause instability or a crash; do not change CO with other tools during Auto Tune.")?;
            }
            Ok(())
        }
    }
}

fn write_next(mut output: impl Write, next: &AutotuneResumeStep) -> io::Result<()> {
    match next {
        AutotuneResumeStep::Neutral => writeln!(output, "Next: assess all cores at neutral CO."),
        AutotuneResumeStep::Search { core_index, logical_cpu, last_pass, first_fail, candidate } => {
            write!(output, "Next: core {core_index} (CPU {logical_cpu}), last passed {last_pass:+}")?;
            if let Some(bound) = first_fail {
                write!(output, ", excluded boundary {bound:+}")?;
            }
            match candidate {
                Some(co) => writeln!(output, ", next probe {co:+}."),
                None => writeln!(output, ", finish this core from the saved bounds."),
            }
        }
        AutotuneResumeStep::Verify { vector } => write_vector(output, "Next: verify full CPU CO vector:", vector),
        AutotuneResumeStep::RestoreOnly { outcome, error } => {
            writeln!(output, "Next: restore and verify CPU CO without running a workload (saved outcome: {}).", outcome.as_str())?;
            if let Some(error) = error {
                writeln!(output, "Reason: {error}")?;
            }
            Ok(())
        }
    }
}

fn write_interruption(mut output: impl Write, interruption: &AutotuneInterruption) -> io::Result<()> {
    match interruption {
        AutotuneInterruption::Probe { core_index, candidate } => writeln!(output,
            "Interrupted probe: core {core_index} at {candidate:+} will not be repeated (cause unknown)."),
        AutotuneInterruption::Verify { vector } => write_vector(output,
            "Interrupted final verification (cause unknown), previous CPU CO vector:", vector),
    }
}

fn write_vector(mut output: impl Write, label: &str, vector: &BTreeMap<u32, i32>) -> io::Result<()> {
    write!(output, "{label}")?;
    for (index, co) in vector {
        write!(output, " {index}={co:+}")?;
    }
    writeln!(output)
}

#[cfg(test)]
mod tests;
