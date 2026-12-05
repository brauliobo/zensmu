//! Shared transactional mutation, snapshot capture, and dead-man's switch confirmation helpers.

use super::signal::{install_sigint_handler, INTERRUPTED};
use super::{state_dir, CliOutcome};
use crate::commands::Cli;
use crate::output::{print_json, print_mutation, print_planned_ops, MutationOutput};
use std::fs::File;
use std::io::{self, IsTerminal, Read, Write};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use zensmu_core::error::{Error, Result};
use zensmu_core::hw::identity::HardwareContext;
use zensmu_core::ops::co::CoreCoMargin;
use zensmu_core::safety::snapshot::{SmuStateSnapshot, SnapshotStore};
use zensmu_core::session::{self, ConfirmationRollback, LimitScope};
use zensmu_core::transport::SmuTransport;
use zensmu_core::types::PlannedOp;

// ============================================================================
// Shared Transactional Mutation, Snapshot & Dead-Man's Switch Helpers
// ============================================================================

pub(super) fn emit_mutation(cli: &Cli, out: &MutationOutput, respect_quiet: bool) {
    if cli.json {
        print_json(out);
    } else if !respect_quiet || !cli.quiet {
        print_mutation(out);
    }
}

pub(super) fn execute_mutation<F>(
    cli: &Cli,
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    action: &str,
    confirm_secs: Option<u64>,
    run_ops: F,
) -> Result<CliOutcome>
where
    F: FnMut(bool) -> Result<Vec<PlannedOp>>,
{
    execute_mutation_inner(cli, transport, hw, action, confirm_secs, None, run_ops)
}

pub(super) fn execute_limit_mutation<F>(
    cli: &Cli,
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    action: &str,
    confirm_secs: Option<u64>,
    scope: LimitScope,
    run_ops: F,
) -> Result<CliOutcome>
where
    F: FnMut(bool) -> Result<Vec<PlannedOp>>,
{
    execute_mutation_inner(
        cli,
        transport,
        hw,
        action,
        confirm_secs,
        Some(scope),
        run_ops,
    )
}

fn execute_mutation_inner<F>(
    cli: &Cli,
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    action: &str,
    confirm_secs: Option<u64>,
    limit_scope: Option<LimitScope>,
    mut run_ops: F,
) -> Result<CliOutcome>
where
    F: FnMut(bool) -> Result<Vec<PlannedOp>>,
{
    // Always compute validated plan first (dry_run = true touches zero write sysfs files)
    let planned = run_ops(true)?;

    if cli.dry_run {
        let out = MutationOutput {
            action: action.to_string(),
            dry_run: true,
            applied: false,
            rolled_back: false,
            confirmed: None,
            operations: planned,
            note: None,
        };
        emit_mutation(cli, &out, false);
        return Ok(CliOutcome::Success);
    }

    if !confirm_before_write(cli, &planned, action)? {
        return Ok(CliOutcome::ExitWithCode(1));
    }

    let store = SnapshotStore::new(state_dir(cli));
    let prepared = prepare_confirmation(transport, hw, &planned, confirm_secs)?;
    let (pre_snap, confirmation) = snapshot_for_mutation(cli, transport, hw, &store, prepared)?;

    let ops = run_ops(false).map_err(|error| {
        if let Some((_, rollback)) = &confirmation {
            rollback.recover_after_error(transport, hw, error)
        } else if let Some(scope) = &limit_scope {
            scope.recover(transport, hw, &pre_snap, error)
        } else {
            error
        }
    })?;

    if let Some((secs, rollback)) = confirmation {
        let out =
            wait_for_confirmation_or_rollback(cli, transport, hw, &rollback, secs, action, ops)?;
        return Ok(report_mutation_outcome(cli, &out));
    }

    let out = MutationOutput {
        action: action.to_string(),
        dry_run: false,
        applied: true,
        rolled_back: false,
        confirmed: None,
        operations: ops,
        note: None,
    };
    Ok(report_mutation_outcome(cli, &out))
}

pub(super) fn report_mutation_outcome(cli: &Cli, out: &MutationOutput) -> CliOutcome {
    emit_mutation(cli, out, !out.rolled_back);
    if out.rolled_back {
        CliOutcome::ExitWithCode(1)
    } else {
        CliOutcome::Success
    }
}

pub(super) struct PreparedConfirmation {
    snapshot: SmuStateSnapshot,
    rollback: ConfirmationRollback,
    timeout_secs: u64,
}

pub(super) fn prepare_confirmation(
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    planned: &[PlannedOp],
    timeout_secs: Option<u64>,
) -> Result<Option<PreparedConfirmation>> {
    let Some(timeout_secs) = timeout_secs else {
        return Ok(None);
    };
    let snapshot = session::capture_snapshot(transport, hw)?;
    let rollback = ConfirmationRollback::plan(hw, &snapshot, planned)?;
    Ok(Some(PreparedConfirmation {
        snapshot,
        rollback,
        timeout_secs,
    }))
}

pub(super) fn snapshot_for_mutation(
    cli: &Cli,
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    store: &SnapshotStore,
    prepared: Option<PreparedConfirmation>,
) -> Result<(SmuStateSnapshot, Option<(u64, ConfirmationRollback)>)> {
    let (snapshot, confirmation) = match prepared {
        Some(prepared) => (
            prepared.snapshot,
            Some((prepared.timeout_secs, prepared.rollback)),
        ),
        None => (session::capture_snapshot(transport, hw)?, None),
    };
    store_snapshots(cli, &snapshot, store, LastStatePolicy::BestEffort)?;
    Ok((snapshot, confirmation))
}

pub(super) enum LastStatePolicy {
    BestEffort,
    Required,
}

pub(super) fn capture_and_store_snapshots(
    cli: &Cli,
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    store: &SnapshotStore,
    last_state: LastStatePolicy,
) -> Result<SmuStateSnapshot> {
    let snap = session::capture_snapshot(transport, hw)?;
    store_snapshots(cli, &snap, store, last_state)?;
    Ok(snap)
}

pub(super) fn capture_and_store_snapshots_with_cpu_co(
    cli: &Cli,
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    store: &SnapshotStore,
    last_state: LastStatePolicy,
    cpu_co: &[CoreCoMargin],
) -> Result<SmuStateSnapshot> {
    let snap = session::capture_snapshot_with_cpu_co(transport, hw, cpu_co);
    store_snapshots(cli, &snap, store, last_state)?;
    Ok(snap)
}

fn store_snapshots(
    cli: &Cli,
    snap: &SmuStateSnapshot,
    store: &SnapshotStore,
    last_state: LastStatePolicy,
) -> Result<()> {
    let state_dirs = store.dir().ancestors().map(|dir| {
        if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        }
    });
    // In required mode, sync newly created directories and the first existing parent.
    // Record the chain before either snapshot write can create it.
    let required_syncs = match last_state {
        LastStatePolicy::BestEffort => 0,
        LastStatePolicy::Required => state_dirs.clone().take_while(|dir| !dir.exists()).count() + 1,
    };

    if let Err(err) = store.ensure_boot_baseline(snap) {
        if cli.verbose > 0 && !cli.json {
            eprintln!("warning: could not persist boot-baseline snapshot: {err}");
        }
    }
    let saved = store.save_last_state(snap);
    match last_state {
        LastStatePolicy::BestEffort => {
            if let Err(err) = saved {
                if cli.verbose > 0 && !cli.json {
                    eprintln!("warning: could not persist last-state snapshot: {err}");
                }
            }
            Ok(())
        }
        LastStatePolicy::Required => {
            saved?;
            // SnapshotStore syncs the file before rename, but its directory sync is best effort.
            for dir in state_dirs.take(required_syncs) {
                File::open(dir)
                    .and_then(|file| file.sync_all())
                    .map_err(|source| Error::Io {
                        path: dir.display().to_string(),
                        source,
                    })?;
            }
            Ok(())
        }
    }
}

pub(super) fn prompt_yes_no(prompt: &str, abort_message: &str) -> Result<bool> {
    eprint!("{prompt}");
    let _ = io::stderr().flush();

    let mut line = String::new();
    io::stdin()
        .read_line(&mut line)
        .map_err(|source| Error::Io {
            path: "stdin".into(),
            source,
        })?;
    let trimmed = line.trim();
    if trimmed.eq_ignore_ascii_case("y") || trimmed.eq_ignore_ascii_case("yes") {
        Ok(true)
    } else {
        eprintln!("{abort_message}");
        Ok(false)
    }
}

pub(super) fn confirm_before_write(cli: &Cli, planned: &[PlannedOp], action: &str) -> Result<bool> {
    if cli.yes || cli.json || !io::stdin().is_terminal() {
        return Ok(true);
    }

    print_planned_ops(
        planned,
        &format!("Planned SMU operations for '{action}' ({}):", planned.len()),
    );
    prompt_yes_no(
        "Apply these SMU changes? [y/N]: ",
        "Aborted; no SMU registers were modified.",
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ConfirmOutcome {
    Confirmed,
    Rejected,
    InputUnavailable,
    TimedOut,
    Interrupted,
}

impl ConfirmOutcome {
    pub(super) fn rollback_reason(self) -> Option<&'static str> {
        match self {
            Self::Confirmed => None,
            Self::Rejected => Some("rejected by user"),
            Self::InputUnavailable => Some("confirmation input unavailable"),
            Self::TimedOut => Some("confirmation timed out"),
            Self::Interrupted => Some("interrupted (Ctrl-C)"),
        }
    }

    pub(super) fn from_input_error(error: io::Error) -> Option<Self> {
        (error.kind() != io::ErrorKind::Interrupted).then_some(Self::InputUnavailable)
    }
}

pub(super) fn poll_confirmation(input: &mut (impl AsRawFd + Read)) -> Option<ConfirmOutcome> {
    let mut pfd = libc::pollfd {
        fd: input.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let rc = unsafe { libc::poll(&mut pfd, 1, 100) };
    if rc < 0 {
        return ConfirmOutcome::from_input_error(io::Error::last_os_error());
    }
    // A closing pipe can still hold the user's answer (POLLIN | POLLHUP).
    if pfd.revents & libc::POLLIN == 0 {
        return (pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0)
            .then_some(ConfirmOutcome::InputUnavailable);
    }

    let mut buf = [0u8; 64];
    let n = match input.read(&mut buf) {
        Ok(0) => return Some(ConfirmOutcome::InputUnavailable),
        Ok(n) => n,
        Err(error) => return ConfirmOutcome::from_input_error(error),
    };
    let input = String::from_utf8_lossy(&buf[..n]);
    let trimmed = input.trim();
    Some(
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("y")
            || trimmed.eq_ignore_ascii_case("yes")
        {
            ConfirmOutcome::Confirmed
        } else {
            ConfirmOutcome::Rejected
        },
    )
}

pub(super) fn wait_for_confirmation_or_rollback(
    cli: &Cli,
    transport: &dyn SmuTransport,
    hw: &HardwareContext,
    rollback: &ConfirmationRollback,
    timeout_secs: u64,
    action: &str,
    ops: Vec<PlannedOp>,
) -> Result<MutationOutput> {
    install_sigint_handler();
    if !cli.quiet && !cli.json {
        let missing: Vec<_> = ops
            .iter()
            .filter(|op| op.readback_unavailable)
            .map(|op| op.description.as_str())
            .collect();
        if !missing.is_empty() {
            eprintln!("Readback unavailable: {}", missing.join(", "));
        }
    }
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let mut last_shown = u64::MAX;

    let outcome = loop {
        if INTERRUPTED.load(Ordering::SeqCst) {
            break ConfirmOutcome::Interrupted;
        }

        let now = Instant::now();
        if now >= deadline {
            break ConfirmOutcome::TimedOut;
        }

        let rem_secs = deadline.saturating_duration_since(now).as_secs() + 1;
        if rem_secs != last_shown && !cli.quiet && !cli.json {
            eprint!(
                "\rApplied '{action}'. Press Enter or 'y' within {rem_secs:>3}s to keep, or 'n'/Ctrl-C to rollback... "
            );
            let _ = io::stderr().flush();
            last_shown = rem_secs;
        }

        if let Some(decision) = poll_confirmation(&mut io::stdin()) {
            break decision;
        }
    };

    if !cli.quiet && !cli.json {
        eprintln!();
    }

    let reason = outcome.rollback_reason();
    let note = if let Some(reason) = reason {
        rollback.restore(transport, hw)?;
        format!("automatically rolled back ({reason})")
    } else {
        "confirmed by user".into()
    };
    Ok(MutationOutput {
        action: action.into(),
        dry_run: false,
        applied: true,
        rolled_back: reason.is_some(),
        confirmed: Some(reason.is_none()),
        operations: ops,
        note: Some(note),
    })
}
