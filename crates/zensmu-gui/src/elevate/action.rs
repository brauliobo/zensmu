//! Structured CLI action definitions and argument batch builders.

use std::path::PathBuf;
use zensmu_core::bench::BenchWorkload;
use zensmu_core::driver::DriverInstallMethod;
use zensmu_core::ops::apu::ApuSetRequest;
use zensmu_core::ops::memory::MemorySetRequest;
use zensmu_core::ops::pbo::PboSetRequest;
use zensmu_core::types::{ApuPowerMode, CurveShaperState, FreqTier, ShaperTierMargins};

pub const TITLE_RESET_BOOT_BASELINE: &str = "Reset to Boot Baseline";
pub const TITLE_RESET_FACTORY_STOCK: &str = "Revert to Factory Stock";
pub const TITLE_PERSIST_EDITOR_ENABLE: &str = "Persist Editor TOML & Enable Boot Service";
pub const TITLE_PERSIST_LIVE_ENABLE: &str = "Persist Live SMU & Enable Boot Service";
pub const TITLE_ENABLE_BOOT_SERVICE: &str = "Enable Boot Service";
pub const TITLE_DISABLE_BOOT_SERVICE: &str = "Disable Boot Service";
pub const TITLE_ENABLE_ENFORCE_SERVICE: &str = "Enable Limit Enforce Watchdog";
pub const TITLE_DISABLE_ENFORCE_SERVICE: &str = "Disable Limit Enforce Watchdog";
pub const TITLE_COLLECT_HARDWARE_REPORT: &str = "Collect Hardware Report";

/// Structured representation of a `zensmu` CLI invocation requested by the GUI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliAction {
    /// `zensmu status --json`
    Status,
    /// `zensmu co get --json`
    CoGet,
    /// `zensmu shaper get --json`
    ShaperGet,
    /// `zensmu pbo get --json`
    PboGet,
    /// `zensmu memory get --json`
    MemoryGet,
    /// `zensmu co set --all=<margin>`
    CoSetAll {
        margin: i32,
        allow_extreme: bool,
        dry_run: bool,
    },
    /// `zensmu co set --core <spec>`
    CoSetCores {
        updates: Vec<(u32, i32)>,
        allow_extreme: bool,
        dry_run: bool,
    },
    /// `zensmu co set --igpu=<margin>`
    CoSetIgpu {
        margin: i32,
        allow_extreme: bool,
        dry_run: bool,
    },
    /// `zensmu co reset`
    CoReset { dry_run: bool },
    /// `zensmu shaper set --freq <tier> --temp low=..,med=..,high=..`
    ShaperSetTier {
        tier: FreqTier,
        margins: ShaperTierMargins,
        allow_extreme: bool,
        dry_run: bool,
    },
    /// Batch of Curve Shaper tier updates (executed sequentially).
    ShaperSetAll {
        state: CurveShaperState,
        allow_extreme: bool,
        dry_run: bool,
    },
    /// `zensmu shaper reset`
    ShaperReset { dry_run: bool },
    /// `zensmu pbo set ...`
    PboSet {
        req: PboSetRequest,
        allow_extreme: bool,
        dry_run: bool,
    },
    /// `zensmu pbo reset`
    PboReset { dry_run: bool },
    /// `zensmu apu set ...`
    ApuSet {
        req: ApuSetRequest,
        allow_extreme: bool,
        dry_run: bool,
    },
    /// `zensmu memory set ...` (supports AOD, Direct SMN, or both as batches)
    MemorySet {
        aod: Option<MemorySetRequest>,
        smn: Option<MemorySetRequest>,
        dry_run: bool,
    },
    /// `zensmu profile apply <path>`
    ProfileApply {
        path: PathBuf,
        allow_extreme: bool,
        dry_run: bool,
    },
    /// `zensmu profile export <path>`
    ProfileExport { path: PathBuf },
    /// `zensmu rollback`
    Rollback { dry_run: bool },
    /// `zensmu reset`
    Reset { dry_run: bool },
    /// `zensmu reset --stock`
    ResetStock { dry_run: bool },
    /// `zensmu persist save [--from <path>] [--enable] [--allow-extreme] --json`
    PersistSave {
        from_path: Option<String>,
        enable: bool,
        allow_extreme: bool,
    },
    /// `zensmu persist enable|disable [--remove-profile] [--allow-extreme] --json`
    PersistSetService {
        enable: bool,
        remove_profile: bool,
        allow_extreme: bool,
    },
    /// `zensmu persist enforce-enable|enforce-disable --json`
    PersistSetEnforce { enable: bool },
    /// `zensmu conflicts --json` (elevated when scanning DSDT/SSDT AML)
    ConflictsScan { elevate: bool },
    /// `zensmu conflicts unlock-clocks --yes --json`
    ConflictUnlockClocks,
    /// `zensmu conflicts unbind|bind <driver> --yes --json`
    ConflictToggleDriver { driver: String, unbind: bool },
    /// `zensmu conflicts stop-daemon|start-daemon <service> --yes --json`
    ConflictToggleDaemon { service: String, stop: bool },
    /// `zensmu conflicts platform-profile <choice> --yes --json`
    ConflictSetPlatformProfile { choice: String },
    /// `zensmu npu set --power-mode <mode> --json`
    NpuSet {
        power_mode: zensmu_core::ops::npu::NpuPowerMode,
    },
    /// `zensmu conflicts epp <preference> --yes --json`
    ConflictSetEpp { preference: String },
    /// `zensmu conflicts boost <on|off> --yes --json`
    ConflictSetBoost { enable: bool },
    /// `zensmu conflicts governor <governor> --yes --json`
    ConflictSetGovernor { governor: String },
    /// `zensmu conflicts max-freq <mhz> --yes --json`
    ConflictSetMaxFreq { max_mhz: u32 },
    /// `zensmu conflicts power-profile <profile> --yes --json`
    ConflictSetPpdProfile { profile: String },
    /// `zensmu conflicts smt <on|off> --yes --json`
    ConflictSetSmt { enable: bool },
    /// `zensmu profile clear-guard --json`
    ClearBootGuard,
    /// `zensmu driver load --json`
    DriverLoad,
    /// `zensmu driver install --method <method> --yes --json`
    DriverInstall { method: DriverInstallMethod },
    /// `zensmu report --json [--raw-pm-table] [--note <text>]`
    Report {
        raw_pm_table: bool,
        note: Option<String>,
    },
    /// `zensmu sweep --steps=... ... --json`
    Sweep {
        steps: Vec<i32>,
        duration_secs: u64,
        workload: BenchWorkload,
        cooldown_secs: u64,
        keep_last_passed: bool,
        per_core: bool,
        refine_step_one: bool,
        soak: bool,
        memory_percent: Option<u8>,
        allow_extreme: bool,
        custom_cmd: Option<String>,
        dry_run: bool,
    },
}

impl CliAction {
    /// Human-readable title for progress indicator and modals.
    pub fn title(&self) -> String {
        match self {
            Self::Status => "Refresh SMU Status".into(),
            Self::CoGet => "Read Curve Optimizer".into(),
            Self::ShaperGet => "Read Curve Shaper".into(),
            Self::PboGet => "Read PBO Status".into(),
            Self::MemoryGet => "Read Memory Timings & SPD".into(),
            Self::CoSetAll {
                margin, dry_run, ..
            } => {
                if *dry_run {
                    format!("Preview All-Core CO ({margin:+})")
                } else {
                    format!("Apply All-Core CO ({margin:+})")
                }
            }
            Self::CoSetCores {
                updates, dry_run, ..
            } => {
                if *dry_run {
                    format!("Preview Per-Core CO ({} cores)", updates.len())
                } else {
                    format!("Apply Per-Core CO ({} cores)", updates.len())
                }
            }
            Self::CoSetIgpu {
                margin, dry_run, ..
            } => {
                if *dry_run {
                    format!("Preview iGPU CO ({margin:+})")
                } else {
                    format!("Apply iGPU CO ({margin:+})")
                }
            }
            Self::CoReset { dry_run } => {
                if *dry_run {
                    "Preview Reset Curve Optimizer to 0".into()
                } else {
                    "Reset Curve Optimizer to 0".into()
                }
            }
            Self::ShaperSetTier { tier, dry_run, .. } => {
                if *dry_run {
                    format!("Preview Curve Shaper ({})", tier.label())
                } else {
                    format!("Apply Curve Shaper ({})", tier.label())
                }
            }
            Self::ShaperSetAll { dry_run, .. } => {
                if *dry_run {
                    "Preview Full Curve Shaper Matrix".into()
                } else {
                    "Apply Full Curve Shaper Matrix".into()
                }
            }
            Self::ShaperReset { dry_run } => {
                if *dry_run {
                    "Preview Reset Curve Shaper to 0".into()
                } else {
                    "Reset Curve Shaper to 0".into()
                }
            }
            Self::PboSet { dry_run, .. } => {
                if *dry_run {
                    "Preview PBO Limits".into()
                } else {
                    "Apply PBO Limits".into()
                }
            }
            Self::PboReset { dry_run } => {
                if *dry_run {
                    "Preview Reset PBO Limits".into()
                } else {
                    "Reset PBO Limits".into()
                }
            }
            Self::ApuSet { dry_run, .. } => {
                if *dry_run {
                    "Preview APU DPTC Limits".into()
                } else {
                    "Apply APU DPTC Limits".into()
                }
            }
            Self::MemorySet { aod, smn, dry_run } => {
                let count = aod.as_ref().map(|r| r.updates.len()).unwrap_or(0)
                    + smn.as_ref().map(|r| r.updates.len()).unwrap_or(0);
                if *dry_run {
                    format!("Preview Memory Change ({count} param(s))")
                } else {
                    format!("Apply Memory Change ({count} param(s))")
                }
            }
            Self::ProfileApply { path, dry_run, .. } => {
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("profile.toml");
                if *dry_run {
                    format!("Preview Profile ({name})")
                } else {
                    format!("Apply Profile ({name})")
                }
            }
            Self::ProfileExport { .. } => "Export Current SMU Profile".into(),
            Self::Rollback { dry_run } => {
                if *dry_run {
                    "Preview Rollback to Last State".into()
                } else {
                    "Rollback to Last State".into()
                }
            }
            Self::Reset { dry_run } => {
                if *dry_run {
                    "Preview Reset to Boot Baseline".into()
                } else {
                    TITLE_RESET_BOOT_BASELINE.into()
                }
            }
            Self::ResetStock { dry_run } => {
                if *dry_run {
                    "Preview Revert to Factory Stock".into()
                } else {
                    TITLE_RESET_FACTORY_STOCK.into()
                }
            }
            Self::PersistSave {
                from_path, enable, ..
            } => match (from_path.is_some(), *enable) {
                (true, true) => TITLE_PERSIST_EDITOR_ENABLE.into(),
                (true, false) => "Persist Editor TOML Profile".into(),
                (false, true) => TITLE_PERSIST_LIVE_ENABLE.into(),
                (false, false) => "Persist Live SMU Profile".into(),
            },
            Self::PersistSetService {
                enable,
                remove_profile,
                ..
            } => match (*enable, *remove_profile) {
                (true, _) => TITLE_ENABLE_BOOT_SERVICE.into(),
                (false, true) => "Disable Boot Service & Remove Profile".into(),
                (false, false) => TITLE_DISABLE_BOOT_SERVICE.into(),
            },
            Self::PersistSetEnforce { enable } => {
                if *enable {
                    TITLE_ENABLE_ENFORCE_SERVICE.into()
                } else {
                    TITLE_DISABLE_ENFORCE_SERVICE.into()
                }
            }
            Self::ConflictsScan { .. } => "Scan ACPI & Thermal Conflicts".into(),
            Self::ConflictUnlockClocks => "Unlock CPU Frequency / ACPI _PPC Cap".into(),
            Self::ConflictToggleDriver { driver, unbind } => {
                if *unbind {
                    format!("Unbind Platform Driver ({driver})")
                } else {
                    format!("Re-bind Platform Driver ({driver})")
                }
            }
            Self::ConflictToggleDaemon { service, stop } => {
                if *stop {
                    format!("Stop Power Daemon ({service})")
                } else {
                    format!("Start Power Daemon ({service})")
                }
            }
            Self::ConflictSetPlatformProfile { choice } => {
                format!("Set Platform Profile ({choice})")
            }
            Self::NpuSet { power_mode } => {
                format!("Set XDNA NPU Power Mode ({})", power_mode.as_str())
            }
            Self::ConflictSetEpp { preference } => {
                format!("Set CPU EPP ({preference})")
            }
            Self::ConflictSetBoost { enable } => {
                format!("Set CPU Boost ({})", if *enable { "ON" } else { "OFF" })
            }
            Self::ConflictSetGovernor { governor } => {
                format!("Set CPU Governor ({governor})")
            }
            Self::ConflictSetMaxFreq { max_mhz } => {
                format!("Set CPU Max Clock ({max_mhz} MHz)")
            }
            Self::ConflictSetPpdProfile { profile } => {
                format!("Set Power Profile ({profile})")
            }
            Self::ConflictSetSmt { enable } => {
                format!("Set CPU SMT ({})", if *enable { "ON" } else { "OFF" })
            }
            Self::ClearBootGuard => "Clear Boot-Loop Crash Guard".into(),
            Self::DriverLoad => "Load ryzen_smu Driver".into(),
            Self::DriverInstall { .. } => "Install ryzen_smu Driver".into(),
            Self::Report { .. } => TITLE_COLLECT_HARDWARE_REPORT.into(),
            Self::Sweep { steps, dry_run, .. } => {
                if *dry_run {
                    format!("Preview Undervolt Sweep ({} steps)", steps.len())
                } else {
                    format!("Run Undervolt Sweep ({} steps)", steps.len())
                }
            }
        }
    }

    /// Returns `true` for live tuning/persistence actions that require a one-time risk disclaimer.
    /// Read-only queries, dry-run previews, and recovery/reset actions bypass the disclaimer.
    pub fn requires_tuning_disclaimer(&self) -> bool {
        matches!(
            self,
            Self::CoSetAll { dry_run: false, .. }
                | Self::CoSetCores { dry_run: false, .. }
                | Self::CoSetIgpu { dry_run: false, .. }
                | Self::ShaperSetTier { dry_run: false, .. }
                | Self::ShaperSetAll { dry_run: false, .. }
                | Self::PboSet { dry_run: false, .. }
                | Self::ApuSet { dry_run: false, .. }
                | Self::MemorySet { dry_run: false, .. }
                | Self::ProfileApply { dry_run: false, .. }
                | Self::Sweep { dry_run: false, .. }
                | Self::PersistSave { .. }
                | Self::PersistSetService { enable: true, .. }
                | Self::PersistSetEnforce { enable: true }
        )
    }

    /// Return the live (non-dry-run) counterpart of a dry-run action.
    pub fn into_live(self) -> Self {
        match self {
            Self::CoSetAll {
                margin,
                allow_extreme,
                ..
            } => Self::CoSetAll {
                margin,
                allow_extreme,
                dry_run: false,
            },
            Self::CoSetCores {
                updates,
                allow_extreme,
                ..
            } => Self::CoSetCores {
                updates,
                allow_extreme,
                dry_run: false,
            },
            Self::CoSetIgpu {
                margin,
                allow_extreme,
                ..
            } => Self::CoSetIgpu {
                margin,
                allow_extreme,
                dry_run: false,
            },
            Self::CoReset { .. } => Self::CoReset { dry_run: false },
            Self::ShaperSetTier {
                tier,
                margins,
                allow_extreme,
                ..
            } => Self::ShaperSetTier {
                tier,
                margins,
                allow_extreme,
                dry_run: false,
            },
            Self::ShaperSetAll {
                state,
                allow_extreme,
                ..
            } => Self::ShaperSetAll {
                state,
                allow_extreme,
                dry_run: false,
            },
            Self::ShaperReset { .. } => Self::ShaperReset { dry_run: false },
            Self::PboSet {
                req, allow_extreme, ..
            } => Self::PboSet {
                req,
                allow_extreme,
                dry_run: false,
            },
            Self::PboReset { .. } => Self::PboReset { dry_run: false },
            Self::ApuSet {
                req, allow_extreme, ..
            } => Self::ApuSet {
                req,
                allow_extreme,
                dry_run: false,
            },
            Self::MemorySet { aod, smn, .. } => Self::MemorySet {
                aod,
                smn,
                dry_run: false,
            },
            Self::ProfileApply {
                path,
                allow_extreme,
                ..
            } => Self::ProfileApply {
                path,
                allow_extreme,
                dry_run: false,
            },
            Self::Rollback { .. } => Self::Rollback { dry_run: false },
            Self::Reset { .. } => Self::Reset { dry_run: false },
            Self::ResetStock { .. } => Self::ResetStock { dry_run: false },
            Self::Sweep {
                steps,
                duration_secs,
                workload,
                cooldown_secs,
                keep_last_passed,
                per_core,
                refine_step_one,
                soak,
                memory_percent,
                allow_extreme,
                custom_cmd,
                ..
            } => Self::Sweep {
                steps,
                duration_secs,
                workload,
                cooldown_secs,
                keep_last_passed,
                per_core,
                refine_step_one,
                soak,
                memory_percent,
                allow_extreme,
                custom_cmd,
                dry_run: false,
            },
            other => other,
        }
    }

    /// Whether this action is a dry-run preview.
    pub fn is_dry_run(&self) -> bool {
        matches!(
            self,
            Self::CoSetAll { dry_run: true, .. }
                | Self::CoSetCores { dry_run: true, .. }
                | Self::CoSetIgpu { dry_run: true, .. }
                | Self::CoReset { dry_run: true }
                | Self::ShaperSetTier { dry_run: true, .. }
                | Self::ShaperSetAll { dry_run: true, .. }
                | Self::ShaperReset { dry_run: true }
                | Self::PboSet { dry_run: true, .. }
                | Self::PboReset { dry_run: true }
                | Self::ApuSet { dry_run: true, .. }
                | Self::MemorySet { dry_run: true, .. }
                | Self::ProfileApply { dry_run: true, .. }
                | Self::Rollback { dry_run: true }
                | Self::Reset { dry_run: true }
                | Self::ResetStock { dry_run: true }
                | Self::Sweep { dry_run: true, .. }
        )
    }

    /// Whether this action requires root privileges via `pkexec` on first attempt.
    ///
    /// Read-only SMU getters (`status`, `co get`, `shaper get`, `pbo get`) and dry-run
    /// previews try running unprivileged first (succeeding directly on `ryzen_smu >= 0.3.2`'s
    /// kernel-allowlisted `O_RDONLY` `/dev/ryzen_smu`, and falling back to `pkexec` only when
    /// the CLI reports permission denied on older drivers).
    pub fn requires_privilege(&self) -> bool {
        match self {
            Self::Status | Self::CoGet | Self::ShaperGet | Self::PboGet | Self::MemoryGet => false,
            Self::ConflictsScan { elevate } => *elevate,
            Self::ProfileExport { .. }
            | Self::Rollback { .. }
            | Self::Reset { .. }
            | Self::PboReset { .. }
            | Self::PersistSave { .. }
            | Self::PersistSetService { .. }
            | Self::PersistSetEnforce { .. }
            | Self::ConflictUnlockClocks
            | Self::ConflictToggleDriver { .. }
            | Self::ConflictToggleDaemon { .. }
            | Self::ConflictSetPlatformProfile { .. }
            | Self::NpuSet { .. }
            | Self::ConflictSetEpp { .. }
            | Self::ConflictSetBoost { .. }
            | Self::ConflictSetGovernor { .. }
            | Self::ConflictSetMaxFreq { .. }
            | Self::ConflictSetPpdProfile { .. }
            | Self::ConflictSetSmt { .. }
            | Self::ClearBootGuard
            | Self::DriverLoad
            | Self::DriverInstall { .. }
            | Self::Report { .. } => true,
            action => !action.is_dry_run(),
        }
    }

    /// Build the CLI argument list(s) passed to `zensmu`.
    ///
    /// Most actions produce a single CLI invocation; `ShaperSetAll` expands to one
    /// `shaper set` invocation per frequency tier so every tier is planned and verified.
    pub fn to_arg_batches(&self) -> Vec<Vec<String>> {
        match self {
            Self::Status => vec![vec!["status".into(), "--json".into()]],
            Self::CoGet => vec![vec!["co".into(), "get".into(), "--json".into()]],
            Self::ShaperGet => vec![vec!["shaper".into(), "get".into(), "--json".into()]],
            Self::PboGet => vec![vec!["pbo".into(), "get".into(), "--json".into()]],
            Self::MemoryGet => vec![vec!["memory".into(), "get".into(), "--json".into()]],
            Self::CoSetAll {
                margin,
                allow_extreme,
                dry_run,
            } => {
                let mut args = vec!["co".into(), "set".into(), format!("--all={margin}")];
                append_write_flags(&mut args, *allow_extreme, *dry_run);
                args.push("--json".into());
                vec![args]
            }
            Self::CoSetCores {
                updates,
                allow_extreme,
                dry_run,
            } => {
                let spec = updates
                    .iter()
                    .map(|(core, margin)| format!("{core}={margin}"))
                    .collect::<Vec<_>>()
                    .join(",");
                let mut args = vec!["co".into(), "set".into(), "--core".into(), spec];
                append_write_flags(&mut args, *allow_extreme, *dry_run);
                args.push("--json".into());
                vec![args]
            }
            Self::CoSetIgpu {
                margin,
                allow_extreme,
                dry_run,
            } => {
                let mut args = vec!["co".into(), "set".into(), format!("--igpu={margin}")];
                append_write_flags(&mut args, *allow_extreme, *dry_run);
                args.push("--json".into());
                vec![args]
            }
            Self::CoReset { dry_run } => {
                let mut args = vec!["co".into(), "reset".into()];
                append_write_flags(&mut args, false, *dry_run);
                args.push("--json".into());
                vec![args]
            }
            Self::ShaperSetTier {
                tier,
                margins,
                allow_extreme,
                dry_run,
            } => {
                vec![build_shaper_tier_args(
                    *tier,
                    *margins,
                    *allow_extreme,
                    *dry_run,
                )]
            }
            Self::ShaperSetAll {
                state,
                allow_extreme,
                dry_run,
            } => FreqTier::ALL
                .into_iter()
                .map(|tier| {
                    build_shaper_tier_args(tier, state.tier(tier), *allow_extreme, *dry_run)
                })
                .collect(),
            Self::ShaperReset { dry_run } => {
                let mut args = vec!["shaper".into(), "reset".into()];
                append_write_flags(&mut args, false, *dry_run);
                args.push("--json".into());
                vec![args]
            }
            Self::PboSet {
                req,
                allow_extreme,
                dry_run,
            } => {
                let mut args = vec!["pbo".into(), "set".into()];
                if let Some(ppt) = req.ppt_w {
                    args.push("--ppt".into());
                    args.push(ppt.to_string());
                }
                if let Some(tdc) = req.tdc_a {
                    args.push("--tdc".into());
                    args.push(tdc.to_string());
                }
                if let Some(edc) = req.edc_a {
                    args.push("--edc".into());
                    args.push(edc.to_string());
                }
                if let Some(tctl) = req.tctl_c {
                    args.push("--tctl".into());
                    args.push(tctl.to_string());
                }
                if let Some(scalar) = req.scalar {
                    args.push("--scalar".into());
                    args.push(scalar.to_string());
                }
                if let Some(fmax) = req.fmax_mhz {
                    args.push("--fmax".into());
                    args.push(fmax.to_string());
                }
                append_write_flags(&mut args, *allow_extreme, *dry_run);
                args.push("--json".into());
                vec![args]
            }
            Self::PboReset { dry_run } => {
                let mut args = vec!["pbo".into(), "reset".into()];
                append_write_flags(&mut args, false, *dry_run);
                args.push("--json".into());
                vec![args]
            }
            Self::ApuSet {
                req,
                allow_extreme,
                dry_run,
            } => {
                let mut args = vec!["apu".into(), "set".into()];
                if let Some(stapm) = req.stapm_w {
                    args.push("--stapm".into());
                    args.push(format!("{stapm}W"));
                }
                if let Some(stapm_time) = req.stapm_time_s {
                    args.push("--stapm-time".into());
                    args.push(format!("{stapm_time}s"));
                }
                if let Some(fast) = req.fast_w {
                    args.push("--fast".into());
                    args.push(format!("{fast}W"));
                }
                if let Some(slow) = req.slow_w {
                    args.push("--slow".into());
                    args.push(format!("{slow}W"));
                }
                if let Some(slow_time) = req.slow_time_s {
                    args.push("--slow-time".into());
                    args.push(format!("{slow_time}s"));
                }
                if let Some(apu_slow) = req.apu_slow_w {
                    args.push("--apu-slow".into());
                    args.push(format!("{apu_slow}W"));
                }
                if let Some(tdc_soc) = req.tdc_soc_a {
                    args.push("--tdc-soc".into());
                    args.push(format!("{tdc_soc}A"));
                }
                if let Some(edc_soc) = req.edc_soc_a {
                    args.push("--edc-soc".into());
                    args.push(format!("{edc_soc}A"));
                }
                if let Some(apu_skin) = req.apu_skin_temp_c {
                    args.push("--apu-skin".into());
                    args.push(format!("{apu_skin}C"));
                }
                if let Some(dgpu_skin) = req.dgpu_skin_temp_c {
                    args.push("--dgpu-skin".into());
                    args.push(format!("{dgpu_skin}C"));
                }
                if let Some(mode) = req.power_mode {
                    args.push("--mode".into());
                    args.push(match mode {
                        ApuPowerMode::MaxPerformance => "max-performance".into(),
                        ApuPowerMode::PowerSaving => "power-saving".into(),
                    });
                }
                append_write_flags(&mut args, *allow_extreme, *dry_run);
                args.push("--json".into());
                vec![args]
            }
            Self::MemorySet { aod, smn, dry_run } => {
                let mut batches = Vec::new();
                for req in [aod.as_ref(), smn.as_ref()].into_iter().flatten() {
                    if req.updates.is_empty() {
                        continue;
                    }
                    let mut args = vec!["memory".into(), "set".into()];
                    for (key, val) in &req.updates {
                        args.push("--param".into());
                        args.push(format!("{key}={val}"));
                    }
                    if req.direct_smn {
                        args.push("--direct-smn".into());
                    }
                    if let Some(ch) = req.channel {
                        args.push("--channel".into());
                        args.push(ch.to_string());
                    }
                    if let Some(cs) = req.cs {
                        args.push("--cs".into());
                        args.push(cs.to_string());
                    }
                    if let Some(ps) = req.pstate {
                        args.push("--pstate".into());
                        args.push(ps.to_string());
                    }
                    append_write_flags(&mut args, false, *dry_run);
                    args.push("--json".into());
                    batches.push(args);
                }
                batches
            }
            Self::ProfileApply {
                path,
                allow_extreme,
                dry_run,
            } => {
                let mut args = vec!["profile".into(), "apply".into(), path.display().to_string()];
                append_write_flags(&mut args, *allow_extreme, *dry_run);
                args.push("--json".into());
                vec![args]
            }
            Self::ProfileExport { path } => vec![vec![
                "profile".into(),
                "export".into(),
                path.display().to_string(),
                "--json".into(),
            ]],
            Self::Rollback { dry_run } => {
                let mut args = vec!["rollback".into()];
                append_write_flags(&mut args, false, *dry_run);
                args.push("--json".into());
                vec![args]
            }
            Self::Reset { dry_run } => {
                let mut args = vec!["reset".into()];
                append_write_flags(&mut args, false, *dry_run);
                args.push("--json".into());
                vec![args]
            }
            Self::ResetStock { dry_run } => {
                let mut args = vec!["reset".into(), "--stock".into()];
                append_write_flags(&mut args, false, *dry_run);
                args.push("--json".into());
                vec![args]
            }
            Self::PersistSave {
                from_path,
                enable,
                allow_extreme,
            } => {
                let mut args = vec!["persist".into(), "save".into()];
                if let Some(path) = from_path {
                    args.push("--from".into());
                    args.push(path.clone());
                }
                if *enable {
                    args.push("--enable".into());
                }
                if *allow_extreme {
                    args.push("--allow-extreme".into());
                }
                args.push("--json".into());
                vec![args]
            }
            Self::PersistSetService {
                enable,
                remove_profile,
                allow_extreme,
            } => {
                let mut args = vec![
                    "persist".into(),
                    if *enable {
                        "enable".into()
                    } else {
                        "disable".into()
                    },
                ];
                if !*enable && *remove_profile {
                    args.push("--remove-profile".into());
                }
                if *enable && *allow_extreme {
                    args.push("--allow-extreme".into());
                }
                args.push("--json".into());
                vec![args]
            }
            Self::PersistSetEnforce { enable } => vec![vec![
                "persist".into(),
                if *enable {
                    "enforce-enable".into()
                } else {
                    "enforce-disable".into()
                },
                "--json".into(),
            ]],
            Self::ConflictsScan { .. } => vec![vec!["conflicts".into(), "--json".into()]],
            Self::ConflictUnlockClocks => vec![vec![
                "conflicts".into(),
                "unlock-clocks".into(),
                "--yes".into(),
                "--json".into(),
            ]],
            Self::ConflictToggleDriver { driver, unbind } => vec![vec![
                "conflicts".into(),
                if *unbind { "unbind" } else { "bind" }.into(),
                driver.clone(),
                "--yes".into(),
                "--json".into(),
            ]],
            Self::ConflictToggleDaemon { service, stop } => vec![vec![
                "conflicts".into(),
                if *stop { "stop-daemon" } else { "start-daemon" }.into(),
                service.clone(),
                "--yes".into(),
                "--json".into(),
            ]],
            Self::ConflictSetPlatformProfile { choice } => vec![vec![
                "conflicts".into(),
                "platform-profile".into(),
                choice.clone(),
                "--yes".into(),
                "--json".into(),
            ]],
            Self::NpuSet { power_mode } => vec![vec![
                "npu".into(),
                "set".into(),
                "--power-mode".into(),
                power_mode.as_str().into(),
                "--json".into(),
            ]],
            Self::ConflictSetEpp { preference } => vec![vec![
                "conflicts".into(),
                "epp".into(),
                preference.clone(),
                "--yes".into(),
                "--json".into(),
            ]],
            Self::ConflictSetBoost { enable } => vec![vec![
                "conflicts".into(),
                "boost".into(),
                if *enable { "on" } else { "off" }.into(),
                "--yes".into(),
                "--json".into(),
            ]],
            Self::ConflictSetGovernor { governor } => vec![vec![
                "conflicts".into(),
                "governor".into(),
                governor.clone(),
                "--yes".into(),
                "--json".into(),
            ]],
            Self::ConflictSetMaxFreq { max_mhz } => vec![vec![
                "conflicts".into(),
                "max-freq".into(),
                max_mhz.to_string(),
                "--yes".into(),
                "--json".into(),
            ]],
            Self::ConflictSetPpdProfile { profile } => vec![vec![
                "conflicts".into(),
                "power-profile".into(),
                profile.clone(),
                "--yes".into(),
                "--json".into(),
            ]],
            Self::ConflictSetSmt { enable } => vec![vec![
                "conflicts".into(),
                "smt".into(),
                if *enable { "on" } else { "off" }.into(),
                "--yes".into(),
                "--json".into(),
            ]],
            Self::ClearBootGuard => vec![vec![
                "profile".into(),
                "clear-guard".into(),
                "--json".into(),
            ]],
            Self::DriverLoad => vec![vec!["driver".into(), "load".into(), "--json".into()]],
            Self::DriverInstall { method } => vec![vec![
                "driver".into(),
                "install".into(),
                "--method".into(),
                method.as_str().into(),
                "--yes".into(),
                "--json".into(),
            ]],
            Self::Report { raw_pm_table, note } => {
                let mut args = vec!["report".into(), "--json".into()];
                if *raw_pm_table {
                    args.push("--raw-pm-table".into());
                }
                if let Some(text) = note.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    args.push("--note".into());
                    args.push(text.to_string());
                }
                vec![args]
            }
            Self::Sweep {
                steps,
                duration_secs,
                workload,
                cooldown_secs,
                keep_last_passed,
                per_core,
                refine_step_one,
                soak,
                memory_percent,
                allow_extreme,
                custom_cmd,
                dry_run,
            } => {
                let step_list = steps
                    .iter()
                    .map(|s| s.to_string())
                    .collect::<Vec<_>>()
                    .join(",");
                let mut args = vec!["sweep".into(), format!("--steps={step_list}")];
                if let Some(cmd) = custom_cmd
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    args.push("--cmd".into());
                    args.push(cmd.to_string());
                } else {
                    args.push("--workload".into());
                    args.push(workload.cli_flag().into());
                    args.push("--duration".into());
                    args.push(format!("{duration_secs}s"));
                    if let Some(pct) = memory_percent {
                        args.push("--mem-percent".into());
                        args.push(pct.to_string());
                    }
                }
                args.push("--cooldown".into());
                args.push(format!("{cooldown_secs}s"));
                if *per_core {
                    args.push("--per-core".into());
                }
                if *refine_step_one {
                    args.push("--refine".into());
                }
                if *soak {
                    args.push("--soak".into());
                }
                if *keep_last_passed {
                    args.push("--keep-last-passed".into());
                }
                append_write_flags(&mut args, *allow_extreme, *dry_run);
                args.push("--json".into());
                vec![args]
            }
        }
    }
}

fn append_write_flags(args: &mut Vec<String>, allow_extreme: bool, dry_run: bool) {
    if allow_extreme {
        args.push("--allow-extreme".into());
    }
    if dry_run {
        args.push("--dry-run".into());
    } else {
        args.push("--yes".into());
    }
}

fn build_shaper_tier_args(
    tier: FreqTier,
    margins: ShaperTierMargins,
    allow_extreme: bool,
    dry_run: bool,
) -> Vec<String> {
    let mut args = vec![
        "shaper".into(),
        "set".into(),
        "--freq".into(),
        tier.label().into(),
        "--temp".into(),
        format!(
            "low={},med={},high={}",
            margins.low, margins.med, margins.high
        ),
    ];
    append_write_flags(&mut args, allow_extreme, dry_run);
    args.push("--json".into());
    args
}
