//! Narrow privilege elevation (`pkexec`) and asynchronous `zensmu` CLI bridge.
//!
//! `zensmu-gui` runs unprivileged by default and never touches privileged sysfs
//! mailbox endpoints directly. Instead, privileged mailbox reads and writes are
//! delegated to the `zensmu` CLI binary via PolicyKit (`pkexec`) on a background
//! thread so the UI never blocks, and every write is preceded by a `--dry-run --json`
//! preview before the user confirms.

mod action;
mod parse;
mod protocol;
mod runner;

#[cfg(test)]
mod tests;

pub use action::{
    CliAction, TITLE_COLLECT_HARDWARE_REPORT, TITLE_DISABLE_BOOT_SERVICE,
    TITLE_DISABLE_ENFORCE_SERVICE, TITLE_ENABLE_BOOT_SERVICE, TITLE_ENABLE_ENFORCE_SERVICE,
    TITLE_PERSIST_EDITOR_ENABLE, TITLE_PERSIST_LIVE_ENABLE, TITLE_RESET_BOOT_BASELINE,
    TITLE_RESET_FACTORY_STOCK,
};
#[cfg(test)]
pub use parse::{
    parse_clear_guard_output, parse_cli_error, parse_co_snapshot, parse_conflict_action_output,
    parse_conflicts_report, parse_pbo_status, parse_persist_action_output, parse_planned_ops,
    parse_report_payload, parse_shaper_state, parse_status_payload, parse_sweep_report,
};
#[cfg(test)]
pub use protocol::{
    build_command_spec, find_zensmu_binary_with, parse_is_root_from_proc_status, CliError,
    SYSTEM_ZENSMU_PATH,
};
pub use protocol::{is_running_as_root, ElevatedResult, ReportPayload, StatusPayload};
pub use runner::CommandRunner;
