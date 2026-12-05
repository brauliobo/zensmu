//! Non-blocking background command dispatcher and process execution helpers.

use super::action::CliAction;
use super::parse::{
    parse_autotune_recovery_preview, parse_autotune_report, parse_clear_guard_output,
    parse_cli_error, parse_co_snapshot, parse_driver_action_output, parse_pbo_status,
    parse_persist_action_output, parse_planned_ops, parse_report_payload, parse_shaper_state,
    parse_status_payload, parse_sweep_report,
};
use super::protocol::{
    build_command_spec, find_zensmu_binary, CliError, CommandSpec, ElevatedResult,
};
use eframe::egui;
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use zensmu_core::bench::autotune::{AutotuneProgress, AUTOTUNE_PROGRESS_PREFIX};

/// Non-blocking background command dispatcher using `std::sync::mpsc`.
pub struct CommandRunner {
    tx: Sender<ElevatedResult>,
    rx: Receiver<ElevatedResult>,
    in_flight: Option<String>,
    autotune_stdin: Option<Arc<AutotuneStdin>>,
    autotune_apply_dry_run: Option<bool>,
    zensmu_bin: PathBuf,
    is_root: bool,
    #[cfg(test)]
    fixture_queues_results: bool,
}

impl CommandRunner {
    pub fn new(is_root: bool) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            in_flight: None,
            autotune_stdin: None,
            autotune_apply_dry_run: None,
            zensmu_bin: find_zensmu_binary(),
            is_root,
            #[cfg(test)]
            fixture_queues_results: false,
        }
    }

    pub fn is_busy(&self) -> bool {
        self.in_flight.is_some()
    }

    /// Whether a live autotune is in flight, including a requested stop or restore.
    pub fn is_autotune_running(&self) -> bool {
        self.autotune_stdin.is_some()
    }

    /// Whether a live Auto Tune recommendation apply is in flight.
    pub fn is_applying_autotune(&self) -> bool {
        self.autotune_apply_dry_run == Some(false)
    }

    /// Whether a preview or live Auto Tune recommendation apply is in flight.
    pub fn is_autotune_apply_in_flight(&self) -> bool {
        self.autotune_apply_dry_run.is_some()
    }

    /// Request cancellation by closing stdin. The process reports restoration when it exits.
    pub fn stop_autotune(&self) {
        if let Some(stdin) = &self.autotune_stdin {
            stdin.close();
        }
    }

    pub fn in_flight_label(&self) -> Option<&str> {
        self.in_flight.as_deref()
    }

    pub fn zensmu_bin(&self) -> &Path {
        &self.zensmu_bin
    }

    /// Spawn a `CliAction` on a background thread and repaint on progress or completion.
    pub fn dispatch(&mut self, action: CliAction, ctx: egui::Context) {
        if !self.start_tracking(&action) {
            return;
        }
        #[cfg(test)]
        if self.fixture_queues_results {
            return;
        }
        let autotune_stdin = self.autotune_stdin.clone();
        let tx = self.tx.clone();
        let zensmu_bin = self.zensmu_bin.clone();
        let is_root = self.is_root;

        thread::spawn(move || {
            let result = execute_action(
                &zensmu_bin,
                is_root,
                action,
                autotune_stdin.as_deref(),
                |event| {
                    let _ = tx.send(ElevatedResult::AutotuneProgress(event));
                    ctx.request_repaint();
                },
            );
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    fn start_tracking(&mut self, action: &CliAction) -> bool {
        if self.is_busy() {
            return false;
        }
        self.in_flight = Some(action.title());
        self.autotune_apply_dry_run = match action {
            CliAction::AutotuneApply { dry_run, .. } => Some(*dry_run),
            _ => None,
        };
        if action.is_cancellable_autotune() {
            self.autotune_stdin = Some(Arc::new(AutotuneStdin::default()));
        }
        true
    }

    #[cfg(test)]
    pub(crate) fn set_cli_fixture_for_test(&mut self, zensmu_bin: PathBuf, is_root: bool) {
        self.zensmu_bin = zensmu_bin;
        self.is_root = is_root;
    }

    #[cfg(test)]
    pub(crate) fn use_queued_results_for_test(&mut self) {
        self.fixture_queues_results = true;
    }

    #[cfg(test)]
    pub(crate) fn mark_in_flight_for_test(&mut self, action: &CliAction) {
        assert!(self.start_tracking(action));
    }

    #[cfg(test)]
    pub(crate) fn send_result_for_test(&self, result: ElevatedResult) {
        self.tx.send(result).unwrap();
    }

    /// Drain progress and terminal results in order. Only terminal results release the command.
    pub fn poll_results(&mut self) -> Vec<ElevatedResult> {
        let mut results = Vec::new();
        while let Ok(res) = self.rx.try_recv() {
            if !matches!(res, ElevatedResult::AutotuneProgress(_)) {
                self.in_flight = None;
                self.autotune_stdin = None;
                self.autotune_apply_dry_run = None;
            }
            results.push(res);
        }
        results
    }
}

impl Drop for CommandRunner {
    fn drop(&mut self) {
        self.stop_autotune();
    }
}

#[derive(Default)]
enum AutotunePipe {
    #[default]
    AwaitingPipe,
    Open { _writer: ChildStdin },
    Closed,
}

/// Owns the only stdin writer. A stop before spawn is remembered until the
/// child can receive EOF; the worker never holds the mutex while spawning or waiting.
#[derive(Default)]
struct AutotuneStdin(Mutex<AutotunePipe>);

impl AutotuneStdin {
    fn publish(&self, writer: ChildStdin) {
        let mut pipe = self.0.lock().unwrap();
        if matches!(*pipe, AutotunePipe::AwaitingPipe) {
            *pipe = AutotunePipe::Open { _writer: writer };
        }
    }

    fn close(&self) {
        *self.0.lock().unwrap() = AutotunePipe::Closed;
    }
}

fn execute_action(
    zensmu_bin: &Path,
    is_root: bool,
    action: CliAction,
    autotune_stdin: Option<&AutotuneStdin>,
    on_progress: impl FnMut(AutotuneProgress) + Send,
) -> ElevatedResult {
    let title = action.title();
    let batches = action.to_arg_batches();
    let elevate = action.requires_privilege();

    if action.is_autotune() && !action.is_dry_run() {
        let spec = build_command_spec(zensmu_bin, &batches[0], elevate, is_root);
        // Never retry: a failed invocation may have changed CO before restoring.
        return run_autotune_command(&spec, title, autotune_stdin, on_progress);
    }

    // Live `zensmu sweep --yes --json` exits with code 1 when a step fails while still
    // emitting the complete structured `SweepReport` JSON to stdout.
    if matches!(action, CliAction::Sweep { dry_run: false, .. }) {
        let Some(batch) = batches.first() else {
            return ElevatedResult::Error {
                title,
                message: "Empty sweep command batch".into(),
            };
        };
        let spec = build_command_spec(zensmu_bin, batch, elevate, is_root);
        let output = match Command::new(&spec.program).args(&spec.args).output() {
            Ok(out) => out,
            Err(e) => {
                let message = command_io_error(&spec, &e);
                return ElevatedResult::Error { title, message };
            }
        };
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if let Ok(report) = parse_sweep_report(&stdout) {
            return ElevatedResult::SweepFinished(Box::new(report));
        }
        return match parse_cli_error(&stdout, &stderr, output.status.code(), spec.uses_pkexec) {
            CliError::HardwareClamped { message, caps } => {
                ElevatedResult::HardwareClamped { message, caps }
            }
            CliError::Generic(message) => ElevatedResult::Error { title, message },
        };
    }

    let mut stdouts = Vec::with_capacity(batches.len());
    for batch in &batches {
        match run_cli_with_fallback(zensmu_bin, batch, elevate, is_root) {
            Ok(out) => stdouts.push(out),
            Err(CliError::HardwareClamped { message, caps }) => {
                return ElevatedResult::HardwareClamped { message, caps };
            }
            Err(CliError::Generic(message)) => return ElevatedResult::Error { title, message },
        }
    }

    let first = stdouts.first().map(String::as_str).unwrap_or("");
    match action {
        CliAction::Status => match parse_status_payload(first) {
            Ok(payload) => ElevatedResult::Status(Box::new(payload)),
            Err(message) => ElevatedResult::Error { title, message },
        },
        CliAction::CoGet => match parse_co_snapshot(first) {
            Ok(snap) => ElevatedResult::Co(snap),
            Err(message) => ElevatedResult::Error { title, message },
        },
        CliAction::ShaperGet => match parse_shaper_state(first) {
            Ok(state) => ElevatedResult::Shaper(state),
            Err(message) => ElevatedResult::Error { title, message },
        },
        CliAction::PboGet => match parse_pbo_status(first) {
            Ok(status) => ElevatedResult::Pbo(status),
            Err(message) => ElevatedResult::Error { title, message },
        },
        CliAction::Report { .. } => match parse_report_payload(first) {
            Ok(payload) => ElevatedResult::Report(Box::new(payload)),
            Err(message) => ElevatedResult::Error { title, message },
        },
        CliAction::ProfileExport { path } => match fs::read_to_string(&path) {
            Ok(toml) => ElevatedResult::ProfileExported { path, toml },
            Err(e) => ElevatedResult::Error {
                title,
                message: format!(
                    "Export succeeded, but reading '{}' failed: {e}",
                    path.display()
                ),
            },
        },
        CliAction::PersistSave { .. } | CliAction::PersistSetService { .. } => {
            match parse_persist_action_output(first) {
                Ok(out) => ElevatedResult::PersistUpdated {
                    action: out.action,
                    status: out.status,
                    note: out.note,
                },
                Err(message) => ElevatedResult::Error { title, message },
            }
        }
        CliAction::ClearBootGuard => match parse_clear_guard_output(first) {
            Ok(cleared) => ElevatedResult::GuardCleared { cleared },
            Err(message) => ElevatedResult::Error { title, message },
        },
        CliAction::DriverLoad | CliAction::DriverInstall { .. } => {
            match parse_driver_action_output(first) {
                Ok(out) => ElevatedResult::DriverLoaded(Box::new(out)),
                Err(message) => ElevatedResult::Error { title, message },
            }
        }
        CliAction::AutotuneResume { .. } => match parse_autotune_recovery_preview(first) {
            Ok(preview) => ElevatedResult::AutotuneRecoveryPreview(Box::new(preview)),
            Err(message) => ElevatedResult::Error { title, message },
        },
        write_action => {
            let mut all_ops = Vec::new();
            for out in &stdouts {
                match parse_planned_ops(out) {
                    Ok(ops) => all_ops.extend(ops),
                    Err(message) => return ElevatedResult::Error { title, message },
                }
            }
            if write_action.is_dry_run() {
                ElevatedResult::DryRunPlan {
                    title,
                    live_action: write_action.into_live(),
                    ops: all_ops,
                }
            } else {
                ElevatedResult::Applied {
                    title,
                    ops: all_ops,
                }
            }
        }
    }
}

fn spawn_autotune(spec: &CommandSpec, stdin: Option<&AutotuneStdin>) -> io::Result<Child> {
    let mut child = Command::new(&spec.program)
        .args(&spec.args)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(stdin) = stdin {
        stdin.publish(child.stdin.take().expect("autotune stdin was piped"));
    }
    Ok(child)
}

fn run_autotune_command(
    spec: &CommandSpec,
    title: String,
    stdin: Option<&AutotuneStdin>,
    on_progress: impl FnMut(AutotuneProgress) + Send,
) -> ElevatedResult {
    let output = spawn_autotune(spec, stdin).and_then(|mut child| {
        let stderr = child.stderr.take().expect("autotune stderr was piped");
        thread::scope(|scope| {
            let stderr =
                scope.spawn(move || read_autotune_stderr(BufReader::new(stderr), on_progress));
            // Drain stdout concurrently and join the stderr reader before sending the result.
            let output = child.wait_with_output();
            let stderr = stderr.join().expect("autotune stderr reader panicked");
            let mut output = output?;
            output.stderr = stderr?;
            Ok(output)
        })
    });
    if let Some(stdin) = stdin {
        stdin.close();
    }
    let output = match output {
        Ok(output) => output,
        Err(e) => {
            let message = command_io_error(spec, &e);
            return ElevatedResult::Error { title, message };
        }
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let explicit_error = if output.status.success() {
        None
    } else {
        // Cleanup can fail after the report has already been written. The CLI appends
        // an error envelope in that case, unlike a failed or cancelled assessment.
        stderr.trim_end().lines().next_back().filter(|line| {
            serde_json::from_str::<serde_json::Value>(line).is_ok_and(|payload| {
                payload["ok"].as_bool() == Some(false) && payload["error"].is_string()
            })
        })
    };
    if explicit_error.is_none() {
        match parse_autotune_report(&stdout) {
            Ok(report) => return ElevatedResult::AutotuneFinished(Box::new(report)),
            Err(mut message) if output.status.success() => {
                if !stderr.trim().is_empty() {
                    message.push('\n');
                    message.push_str(stderr.trim());
                }
                return ElevatedResult::Error { title, message };
            }
            Err(_) => {}
        }
    }
    let (stdout, stderr) = explicit_error.map_or((stdout.trim(), stderr.trim()), |error| ("", error));
    match parse_cli_error(stdout, stderr, output.status.code(), spec.uses_pkexec) {
        CliError::HardwareClamped { message, caps } => {
            ElevatedResult::HardwareClamped { message, caps }
        }
        CliError::Generic(message) => ElevatedResult::Error { title, message },
    }
}

fn read_autotune_stderr(
    mut reader: impl BufRead,
    mut on_progress: impl FnMut(AutotuneProgress),
) -> io::Result<Vec<u8>> {
    let mut diagnostics = Vec::new();
    loop {
        let start = diagnostics.len();
        if reader.read_until(b'\n', &mut diagnostics)? == 0 {
            return Ok(diagnostics);
        }
        let event = diagnostics[start..]
            .strip_prefix(AUTOTUNE_PROGRESS_PREFIX.as_bytes())
            .and_then(|json| serde_json::from_slice(json).ok());
        if let Some(event) = event {
            diagnostics.truncate(start);
            on_progress(event);
        }
    }
}

fn run_cli_with_fallback(
    zensmu_bin: &Path,
    cli_args: &[String],
    elevate: bool,
    is_root: bool,
) -> Result<String, CliError> {
    let spec = build_command_spec(zensmu_bin, cli_args, elevate, is_root);
    match run_command_spec(&spec) {
        Ok(stdout) => Ok(stdout),
        Err(CliError::Generic(err))
            if !elevate && !is_root && looks_like_permission_error(&err) =>
        {
            let elevated = build_command_spec(zensmu_bin, cli_args, true, false);
            run_command_spec(&elevated)
        }
        Err(err) => Err(err),
    }
}

fn run_command_spec(spec: &CommandSpec) -> Result<String, CliError> {
    let output = Command::new(&spec.program)
        .args(&spec.args)
        .output()
        .map_err(|e| CliError::Generic(command_io_error(spec, &e)))?;

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();

    if output.status.success() {
        Ok(stdout)
    } else {
        Err(parse_cli_error(
            &stdout,
            &stderr,
            output.status.code(),
            spec.uses_pkexec,
        ))
    }
}

fn command_io_error(spec: &CommandSpec, e: &std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::NotFound {
        format!(
            "Could not find executable '{}'. Ensure `zensmu` and `polkit` (`pkexec`) are installed.",
            spec.program.display()
        )
    } else {
        format!("Failed to run '{}': {e}", spec.program.display())
    }
}

fn looks_like_permission_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("permission denied")
        || lower.contains("access denied")
        || lower.contains("operation not permitted")
        || lower.contains("eacces")
        || lower.contains("requires root")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::elevate::AutotuneRecoveryActionKind;
    use std::os::unix::fs::PermissionsExt;
    use zensmu_core::bench::autotune::{
        AutotuneOutcome, AutotuneRecoveryPreview, AutotuneRestoration, AutotuneResumeStep,
    };

    fn autotune_helper(script: &str, args: &[&str], uses_pkexec: bool) -> CommandSpec {
        CommandSpec {
            program: "/bin/bash".into(),
            args: ["-c", script, "autotune-helper"]
                .into_iter()
                .chain(args.iter().copied())
                .map(String::from)
                .collect(),
            uses_pkexec,
        }
    }

    fn autotune_pending_runner() -> CommandRunner {
        let mut runner = CommandRunner::new(true);
        runner.mark_in_flight_for_test(&CliAction::Autotune {
            floor: -13,
            probe_secs: 17,
            verify_secs: 61,
            dry_run: false,
        });
        runner
    }

    #[test]
    fn autotune_apply_in_flight_distinguishes_preview_and_live_until_result_is_drained() {
        let mut runner = CommandRunner::new(true);
        let preview = CliAction::AutotuneApply {
            updates: vec![(0, -9)],
            dry_run: true,
        };
        runner.mark_in_flight_for_test(&preview);
        assert!(runner.is_autotune_apply_in_flight());
        assert!(!runner.is_applying_autotune());
        let live = preview.clone().into_live();
        runner
            .tx
            .send(ElevatedResult::DryRunPlan {
                title: preview.title(),
                live_action: live.clone(),
                ops: Vec::new(),
            })
            .unwrap();
        runner.poll_results();
        assert!(!runner.is_autotune_apply_in_flight());

        runner.mark_in_flight_for_test(&live);
        assert!(runner.is_autotune_apply_in_flight());
        assert!(runner.is_applying_autotune());
        assert!(!runner.is_autotune_running());
        runner
            .tx
            .send(ElevatedResult::Error {
                title: live.title(),
                message: "Authorization canceled".into(),
            })
            .unwrap();
        assert!(runner.is_applying_autotune());
        runner.poll_results();
        assert!(!runner.is_applying_autotune());
        assert!(!runner.is_autotune_apply_in_flight());
    }

    fn autotune_spawn_eof_helper(stdin: &AutotuneStdin) -> Child {
        // Bash's read returns 1 on EOF, 0 for input, and >128 on timeout.
        // Bound the test if a regression leaves a writer open.
        let spec = autotune_helper(
            "IFS= read -r -t 5 line; [ \"$?\" -eq 1 ] && printf 'stdin closed\\n'",
            &[],
            false,
        );
        spawn_autotune(&spec, Some(stdin)).unwrap()
    }

    fn assert_autotune_helper_saw_eof(child: Child) {
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(0));
        assert_eq!(output.stdout, b"stdin closed\n");
    }

    #[test]
    fn autotune_stop_closes_published_child_stdin() {
        let runner = autotune_pending_runner();
        let child = autotune_spawn_eof_helper(runner.autotune_stdin.as_deref().unwrap());

        runner.stop_autotune();

        assert_autotune_helper_saw_eof(child);
        assert!(runner.is_autotune_running());
    }

    #[test]
    fn autotune_early_stop_closes_stdin_when_published() {
        let runner = autotune_pending_runner();
        runner.stop_autotune();

        let child = autotune_spawn_eof_helper(runner.autotune_stdin.as_deref().unwrap());

        assert_autotune_helper_saw_eof(child);
    }

    #[test]
    fn autotune_runner_drop_closes_stdin_without_waiting_for_worker() {
        let runner = autotune_pending_runner();
        let worker_stdin = runner.autotune_stdin.clone().unwrap();
        let child = autotune_spawn_eof_helper(&worker_stdin);

        drop(runner);

        assert_autotune_helper_saw_eof(child);
    }

    #[test]
    fn autotune_exit_one_preserves_failure_and_restore_diagnostics() {
        let report_json = r#"{
            "outcome": "failed",
            "attempts": [],
            "cores": [{"index": 2, "original": -6, "deepest_passed": -11, "floor_reached": false}],
            "recommendation": null,
            "restoration": "failed",
            "error": "verify readback disagreed",
            "restore_error": "original offsets not restored"
        }"#;
        let spec = autotune_helper("printf '%s\\n' \"$1\"; exit 1", &[report_json], true);
        let result = run_autotune_command(
            &spec,
            "Autotune".into(),
            Some(&AutotuneStdin::default()),
            |_| {},
        );

        let ElevatedResult::AutotuneFinished(report) = result else {
            panic!("expected failed autotune report, got {result:?}");
        };
        assert_eq!(report.outcome, AutotuneOutcome::Failed);
        assert_eq!(report.cores[0].deepest_passed, Some(-11));
        assert!(report.recommendation.is_none());
        assert_eq!(report.restoration, AutotuneRestoration::Failed);
        assert_eq!(report.error.as_deref(), Some("verify readback disagreed"));
        assert_eq!(
            report.restore_error.as_deref(),
            Some("original offsets not restored")
        );
    }

    #[test]
    fn autotune_polkit_dismissal_without_report_is_an_error() {
        let spec = autotune_helper("exit 126", &[], true);
        let result = run_autotune_command(
            &spec,
            "Autotune".into(),
            Some(&AutotuneStdin::default()),
            |_| {},
        );

        let ElevatedResult::Error { message, .. } = result else {
            panic!("expected PolicyKit error, got {result:?}");
        };
        assert_eq!(message, "PolicyKit authentication was dismissed or cancelled.");
    }

    #[test]
    fn autotune_streams_before_child_exit_and_preserves_stderr_diagnostics() {
        use std::time::Duration;

        let runner_started = AutotuneProgress::Started {
            offsets: [(2, -6)].into_iter().collect(),
        };
        let started = format!(
            "{AUTOTUNE_PROGRESS_PREFIX}{}",
            serde_json::to_string(&runner_started).unwrap()
        );
        let restoring = format!(
            "{AUTOTUNE_PROGRESS_PREFIX}{}",
            serde_json::to_string(&AutotuneProgress::Restoring).unwrap()
        );
        let malformed = format!("{AUTOTUNE_PROGRESS_PREFIX}not JSON");
        let spec = autotune_helper(
            r#"printf '%262144s\n' ''
printf '%s\n' "$1" "$2" 'SMU disconnected' >&2
IFS= read -r -t 5 line
if [ "$?" -ne 1 ]; then exit 2; fi
printf '%s\n' "$3" >&2
exit 1"#,
            &[&started, &malformed, &restoring],
            false,
        );
        let mut runner = autotune_pending_runner();
        let stdin = runner.autotune_stdin.clone().unwrap();
        let tx = runner.tx.clone();
        let (ready_tx, ready_rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            let result = run_autotune_command(&spec, "Autotune".into(), Some(&stdin), |event| {
                tx.send(ElevatedResult::AutotuneProgress(event)).unwrap();
                let _ = ready_tx.send(());
            });
            tx.send(result).unwrap();
        });

        // The child cannot exit normally until we close stdin after polling progress.
        ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(
            runner.poll_results().as_slice(),
            [ElevatedResult::AutotuneProgress(event)] if event == &runner_started
        ));
        assert!(runner.is_busy());
        assert!(runner.is_autotune_running());

        runner.stop_autotune();
        worker.join().unwrap();
        assert!(matches!(
            runner.poll_results().as_slice(),
            [
                ElevatedResult::AutotuneProgress(AutotuneProgress::Restoring),
                ElevatedResult::Error { message, .. },
            ] if message == &format!("{malformed}\nSMU disconnected")
        ));
        assert!(!runner.is_busy());
        assert!(!runner.is_autotune_running());
    }

    #[test]
    fn autotune_recovery_runs_typed_preview_then_streams_confirmed_resume_until_stop() {
        let dir = std::env::temp_dir().join(format!(
            "zensmu-gui-autotune-recovery-{}",
            std::process::id()
        ));
        fs::create_dir(&dir).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(dir.clone());
        let bin = dir.join("zensmu");
        fs::write(
            &bin,
            r#"#!/bin/bash
set -eu
[[ "$1" == autotune && "$2" == --resume ]]
case "$3" in
    --dry-run)
        [[ "$#" == 4 && "$4" == --json ]]
        cat <<'JSON'
{"kind":"resume","data":{"session_id":"fixture","revision":9,"config":{"floor":-23,"probe_secs":17,"verify_secs":61},"current_co":{"7":-20},"restore_co":{"7":-8},"restore_source":"active-profile","new_boot":true,"interruption":null,"next":{"kind":"search","data":{"core_index":7,"logical_cpu":11,"last_pass":-15,"first_fail":-20,"candidate":-17}},"token":"resume fixture token"}}
JSON
        ;;
    --resume-token)
        case "$4" in
            'resume fixture token')
                [[ "$#" == 8 && "$5" == --yes && "$6" == --cancel-on-stdin-close && "$7" == --progress-json && "$8" == --json ]]
                printf '%s\n' 'zensmu-autotune-progress {"event":"resumed","data":{"config":{"floor":-23,"probe_secs":17,"verify_secs":61},"restore_co":{"7":-8},"next":{"kind":"search","data":{"core_index":7,"logical_cpu":11,"last_pass":-15,"first_fail":-20,"candidate":-17}},"interruption":null}}' >&2
                rc=0
                IFS= read -r -t 5 line || rc=$?
                [[ "$rc" == 1 ]]
                printf '%s\n' 'zensmu-autotune-progress {"event":"restoring"}' >&2
                printf '%s\n' '{"outcome":"cancelled","attempts":[],"cores":[],"restore_co":{"7":-8},"restoration":"verified"}'
                exit 1
                ;;
            'finished fixture token')
                [[ "$#" == 6 && "$5" == --yes && "$6" == --json ]]
                printf '%s\n' '{"outcome":"completed","attempts":[],"cores":[],"restore_co":{"7":-8},"restoration":"verified","recommendation":{"7":-15}}'
                ;;
        esac
        ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
        let mut runner = CommandRunner::new(false);
        runner.set_cli_fixture_for_test(bin.clone(), false);
        let preview = CliAction::AutotuneResume {
            kind: AutotuneRecoveryActionKind::Resume,
            token: None,
        };
        let result = execute_action(runner.zensmu_bin(), runner.is_root, preview, None, |_| {});
        let ElevatedResult::AutotuneRecoveryPreview(preview) = result else {
            panic!("expected typed recovery preview, got {result:?}");
        };
        let AutotuneRecoveryPreview::Resume(plan) = *preview else {
            panic!("expected a resumable plan");
        };
        assert_eq!(plan.config.probe_secs, 17);
        assert_eq!(plan.restore_co[&7], -8);
        assert!(matches!(
            plan.next,
            AutotuneResumeStep::Search {
                core_index: 7,
                candidate: Some(-17),
                ..
            }
        ));

        runner.set_cli_fixture_for_test(bin, true);
        let resume = CliAction::AutotuneResume {
            kind: AutotuneRecoveryActionKind::Resume,
            token: Some(plan.token),
        };
        runner.mark_in_flight_for_test(&resume);
        assert!(runner.is_autotune_running());
        let stdin = runner.autotune_stdin.as_deref().unwrap();
        let mut progress = Vec::new();
        let result = execute_action(
            runner.zensmu_bin(), runner.is_root, resume, Some(stdin), |event| {
                if matches!(event, AutotuneProgress::Resumed { .. }) {
                    stdin.close();
                }
                progress.push(event);
            },
        );
        assert!(matches!(
            progress.as_slice(),
            [AutotuneProgress::Resumed { .. }, AutotuneProgress::Restoring]
        ));
        let ElevatedResult::AutotuneFinished(report) = &result else {
            panic!("expected the cancelled report, got {result:?}");
        };
        assert_eq!(report.outcome, AutotuneOutcome::Cancelled);
        assert_eq!(report.restoration, AutotuneRestoration::Verified);
        assert_eq!(report.restore_co[&7], -8);
        runner.send_result_for_test(result);
        runner.poll_results();
        assert!(!runner.is_busy());

        let finished = CliAction::AutotuneResume {
            kind: AutotuneRecoveryActionKind::Finished,
            token: Some("finished fixture token".into()),
        };
        runner.mark_in_flight_for_test(&finished);
        assert!(!runner.is_autotune_running());
        let result = execute_action(
            runner.zensmu_bin(),
            runner.is_root,
            finished,
            runner.autotune_stdin.as_deref(),
            |event| panic!("Finished acknowledgement emitted unexpected progress: {event:?}"),
        );
        assert!(matches!(
            result,
            ElevatedResult::AutotuneFinished(report)
                if report.recommendation.as_ref().is_some_and(|co| co.get(&7) == Some(&-15))
        ));
    }

    #[test]
    fn autotune_recovery_elevation_fallback_requires_a_permission_error() {
        assert!(looks_like_permission_error("Permission denied accessing CPU CO"));
        assert!(looks_like_permission_error("Operation not permitted (os error 1)"));
        assert!(!looks_like_permission_error(
            "Boot guard tripped; clear it explicitly with `sudo zensmu profile clear-guard`"
        ));
        assert!(!looks_like_permission_error(
            "Could not find executable 'zensmu'. Ensure zensmu and pkexec are installed."
        ));
    }

    #[test]
    fn autotune_acknowledgement_reports_cleanup_error_even_after_emitting_saved_report() {
        let report = r#"{"outcome":"failed","attempts":[],"cores":[],"restoration":"verified","error":"verification failed"}"#;
        let cleanup_error = r#"{"ok":false,"kind":"io","error":"could not sync recovery directory"}"#;
        let spec = autotune_helper(
            r#"printf '%s\n' "$1"; printf '%s\n' "$2" >&2; exit 1"#,
            &[report, cleanup_error],
            false,
        );
        let result = run_autotune_command(&spec, "Acknowledge".into(), None, |_| {});
        assert!(matches!(
            result,
            ElevatedResult::Error { message, .. } if message == "could not sync recovery directory"
        ));
    }
}
