//! View state, interactive tuning model, confirmation modal, and mailbox load tracking.

use ratatui::layout::Rect;
use ratatui::style::Color;
use zensmu_core::bench::sweep::SweepConfig;
use zensmu_core::error::Error;
use zensmu_core::ops::apu::ApuSetRequest;
use zensmu_core::ops::memory::MemorySetRequest;
use zensmu_core::ops::pbo::PboSetRequest;
use zensmu_core::safety::snapshot::SmuStateSnapshot;
use zensmu_core::types::{ApuPowerMode, FreqTier, PlannedOp, ShaperTierMargins, TempBand};

// ---------------------------------------------------------------------------
// View state, interactive tuning model & mailbox load tracking
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ViewTab {
    Monitor,
    Cpu,
    Memory,
    Test,
    System,
}

impl ViewTab {
    pub(super) fn next(self) -> Self {
        match self {
            Self::Monitor => Self::Cpu,
            Self::Cpu => Self::Memory,
            Self::Memory => Self::Test,
            Self::Test => Self::System,
            Self::System => Self::Monitor,
        }
    }

    pub(super) fn prev(self) -> Self {
        match self {
            Self::Monitor => Self::System,
            Self::Cpu => Self::Monitor,
            Self::Memory => Self::Cpu,
            Self::Test => Self::Memory,
            Self::System => Self::Test,
        }
    }

    pub(super) fn from_cli_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "monitor" | "overview" | "1" => Some(Self::Monitor),
            "cpu" | "tune" | "2" => Some(Self::Cpu),
            "memory" | "mem" | "3" => Some(Self::Memory),
            "test" | "sweep" | "bench" | "4" => Some(Self::Test),
            "system" | "persist" | "5" => Some(Self::System),
            _ => None,
        }
    }

    pub(super) fn as_cli_name(self) -> &'static str {
        match self {
            Self::Monitor => "monitor",
            Self::Cpu => "cpu",
            Self::Memory => "memory",
            Self::Test => "test",
            Self::System => "system",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MonitorChartMetric {
    Ppt,
    Tdc,
    Edc,
    Tctl,
    Clock,
}

impl MonitorChartMetric {
    pub(super) fn next(self) -> Self {
        match self {
            Self::Ppt => Self::Tdc,
            Self::Tdc => Self::Edc,
            Self::Edc => Self::Tctl,
            Self::Tctl => Self::Clock,
            Self::Clock => Self::Ppt,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Ppt => "PPT Power",
            Self::Tdc => "TDC Current",
            Self::Edc => "EDC Current",
            Self::Tctl => "Tctl Temp",
            Self::Clock => "Core Clock",
        }
    }

    pub(super) fn unit(self) -> &'static str {
        match self {
            Self::Ppt => "W",
            Self::Tdc | Self::Edc => "A",
            Self::Tctl => "°C",
            Self::Clock => "MHz",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ClickAction {
    SwitchTab(ViewTab),
    ToggleHelp,
    ApplyOrPreview,
    UndoStaged,
    ToggleMemView,
    TogglePause,
    ToggleRecord,
    Refresh,
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CpuRowTarget {
    Param(usize),
    Section,
}

/// Per-frame rendered bounding boxes used to route TUI mouse clicks & wheel scrolling.
#[derive(Debug, Clone, Default)]
pub(super) struct UiHitboxes {
    pub(super) tabs: Vec<(Rect, Option<ViewTab>)>,
    pub(super) cpu_list_area: Rect,
    pub(super) cpu_rows: Vec<(Rect, (usize, CpuRowTarget))>,
    pub(super) mem_list_area: Rect,
    pub(super) mem_rows: Vec<(Rect, usize)>,
    pub(super) test_mode_core: Rect,
    pub(super) test_mode_memory: Rect,
    pub(super) test_mode_sweep: Rect,
    pub(super) modal_area: Rect,
    pub(super) modal_confirm_btn: Rect,
    pub(super) modal_cancel_btn: Rect,
    pub(super) footer_actions: Vec<(Rect, ClickAction)>,
}

impl UiHitboxes {
    pub(super) fn push_row_rect<T>(
        out: &mut Vec<(Rect, T)>,
        inner: Rect,
        visual_row: usize,
        val: T,
    ) {
        out.push((
            Rect {
                x: inner.x,
                y: inner.y.saturating_add(1).saturating_add(visual_row as u16),
                width: inner.width,
                height: 1,
            },
            val,
        ));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FlashKind {
    Info,
    Success,
    Warn,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TuneSection {
    CurveOptimizer,
    CurveShaper,
    Pbo,
    Apu,
    Cpufreq,
}

impl TuneSection {
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::CurveOptimizer => "Curve Optimizer",
            Self::CurveShaper => "Curve Shaper (Zen 5)",
            Self::Pbo => "PBO Limits & Boost",
            Self::Apu => "APU DPTC Controls",
            Self::Cpufreq => "CPU Clocks, Boost & EPP (sysfs)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum TuneParam {
    CoAll,
    CoCore(u32),
    CoIgpu,
    Shaper { tier: FreqTier, band: TempBand },
    PboPpt,
    PboTdc,
    PboEdc,
    PboTctl,
    PboScalar,
    PboFmax,
    ApuStapm,
    ApuStapmTime,
    ApuFast,
    ApuSlow,
    ApuSlowTime,
    ApuApuSlow,
    ApuTdcSoc,
    ApuEdcSoc,
    ApuSkinTemp,
    ApuDgpuSkinTemp,
    ApuPowerMode,
    CpufreqBoost,
    CpufreqMaxMhz,
    CpufreqGovernor,
    CpufreqEpp,
    PpdProfile,
    AcpiPlatformProfile,
    NpuPowerMode,
    CpuSmt,
}

impl TuneParam {
    pub(super) fn section(self) -> TuneSection {
        match self {
            Self::CoAll | Self::CoCore(_) | Self::CoIgpu => TuneSection::CurveOptimizer,
            Self::Shaper { .. } => TuneSection::CurveShaper,
            Self::PboPpt
            | Self::PboTdc
            | Self::PboEdc
            | Self::PboTctl
            | Self::PboScalar
            | Self::PboFmax => TuneSection::Pbo,
            Self::ApuStapm
            | Self::ApuStapmTime
            | Self::ApuFast
            | Self::ApuSlow
            | Self::ApuSlowTime
            | Self::ApuApuSlow
            | Self::ApuTdcSoc
            | Self::ApuEdcSoc
            | Self::ApuSkinTemp
            | Self::ApuDgpuSkinTemp
            | Self::ApuPowerMode => TuneSection::Apu,
            Self::CpufreqBoost
            | Self::CpufreqMaxMhz
            | Self::CpufreqGovernor
            | Self::CpufreqEpp
            | Self::PpdProfile
            | Self::AcpiPlatformProfile
            | Self::NpuPowerMode
            | Self::CpuSmt => TuneSection::Cpufreq,
        }
    }

    pub(super) fn sort_key(self) -> (u8, u32, u8) {
        match self {
            Self::CoAll => (0, 0, 0),
            Self::CoCore(idx) => (1, idx, 0),
            Self::CoIgpu => (2, 0, 0),
            Self::Shaper { tier, band } => {
                let b = match band {
                    TempBand::Low => 0,
                    TempBand::Med => 1,
                    TempBand::High => 2,
                };
                (3, tier.as_u32(), b)
            }
            Self::PboPpt => (4, 0, 0),
            Self::PboTdc => (5, 0, 0),
            Self::PboEdc => (6, 0, 0),
            Self::PboTctl => (7, 0, 0),
            Self::PboScalar => (8, 0, 0),
            Self::PboFmax => (9, 0, 0),
            Self::ApuStapm => (10, 0, 0),
            Self::ApuStapmTime => (11, 0, 0),
            Self::ApuFast => (12, 0, 0),
            Self::ApuSlow => (13, 0, 0),
            Self::ApuSlowTime => (14, 0, 0),
            Self::ApuApuSlow => (15, 0, 0),
            Self::ApuTdcSoc => (16, 0, 0),
            Self::ApuEdcSoc => (17, 0, 0),
            Self::ApuSkinTemp => (18, 0, 0),
            Self::ApuDgpuSkinTemp => (19, 0, 0),
            Self::ApuPowerMode => (20, 0, 0),
            Self::CpufreqBoost => (21, 0, 0),
            Self::CpufreqMaxMhz => (22, 0, 0),
            Self::CpufreqGovernor => (23, 0, 0),
            Self::CpufreqEpp => (24, 0, 0),
            Self::PpdProfile => (25, 0, 0),
            Self::AcpiPlatformProfile => (26, 0, 0),
            Self::NpuPowerMode => (27, 0, 0),
            Self::CpuSmt => (28, 0, 0),
        }
    }
}

impl PartialOrd for TuneParam {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for TuneParam {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.sort_key().cmp(&other.sort_key())
    }
}

pub(super) fn tune_param_from_clamped_field(field: &str) -> Option<TuneParam> {
    match field {
        "pbo.ppt_w" => Some(TuneParam::PboPpt),
        "pbo.tdc_a" => Some(TuneParam::PboTdc),
        "pbo.edc_a" => Some(TuneParam::PboEdc),
        "pbo.tctl_c" => Some(TuneParam::PboTctl),
        "apu.stapm_w" => Some(TuneParam::ApuStapm),
        "apu.fast_w" => Some(TuneParam::ApuFast),
        "apu.slow_w" => Some(TuneParam::ApuSlow),
        "apu.apu_slow_w" => Some(TuneParam::ApuApuSlow),
        "apu.tdc_soc_a" => Some(TuneParam::ApuTdcSoc),
        "apu.edc_soc_a" => Some(TuneParam::ApuEdcSoc),
        "apu.apu_skin_temp_c" => Some(TuneParam::ApuSkinTemp),
        "apu.dgpu_skin_temp_c" => Some(TuneParam::ApuDgpuSkinTemp),
        _ => None,
    }
}

pub(super) fn param_unit(param: TuneParam) -> &'static str {
    match param {
        TuneParam::PboPpt
        | TuneParam::ApuStapm
        | TuneParam::ApuFast
        | TuneParam::ApuSlow
        | TuneParam::ApuApuSlow => "W",
        TuneParam::PboTdc | TuneParam::PboEdc | TuneParam::ApuTdcSoc | TuneParam::ApuEdcSoc => "A",
        TuneParam::PboTctl | TuneParam::ApuSkinTemp | TuneParam::ApuDgpuSkinTemp => "°C",
        TuneParam::ApuStapmTime | TuneParam::ApuSlowTime => "s",
        TuneParam::PboScalar => "x",
        TuneParam::PboFmax | TuneParam::CpufreqMaxMhz => "MHz",
        TuneParam::CoAll
        | TuneParam::CoCore(_)
        | TuneParam::CoIgpu
        | TuneParam::Shaper { .. }
        | TuneParam::ApuPowerMode
        | TuneParam::CpufreqBoost
        | TuneParam::CpufreqGovernor
        | TuneParam::CpufreqEpp
        | TuneParam::PpdProfile
        | TuneParam::AcpiPlatformProfile
        | TuneParam::NpuPowerMode
        | TuneParam::CpuSmt => "",
    }
}

pub(super) fn format_board_cap(param: TuneParam, cap: u32) -> String {
    let unit = param_unit(param);
    if unit.is_empty() {
        format!("board cap ≤{cap}")
    } else {
        format!("board cap ≤{cap} {unit}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TuneValue {
    Int(i32),
    PowerMode(Option<ApuPowerMode>),
    DiscreteIdx(usize),
}

impl TuneValue {
    pub(super) fn as_int(self) -> Option<i32> {
        match self {
            Self::Int(v) => Some(v),
            Self::PowerMode(_) | Self::DiscreteIdx(_) => None,
        }
    }

    pub(super) fn as_power_mode(self) -> Option<ApuPowerMode> {
        match self {
            Self::PowerMode(m) => m,
            Self::Int(_) | Self::DiscreteIdx(_) => None,
        }
    }

    pub(super) fn as_discrete_idx(self) -> Option<usize> {
        match self {
            Self::DiscreteIdx(idx) => Some(idx),
            Self::Int(_) | Self::PowerMode(_) => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct SysfsTuneRequest {
    pub(super) boost: Option<bool>,
    pub(super) max_mhz: Option<u32>,
    pub(super) governor: Option<String>,
    pub(super) epp: Option<String>,
    pub(super) ppd_profile: Option<String>,
    pub(super) acpi_platform_profile: Option<String>,
    pub(super) npu_power_mode: Option<zensmu_core::ops::npu::NpuPowerMode>,
    pub(super) smt: Option<bool>,
}

impl SysfsTuneRequest {
    pub(super) fn is_empty(&self) -> bool {
        self.boost.is_none()
            && self.max_mhz.is_none()
            && self.governor.is_none()
            && self.epp.is_none()
            && self.ppd_profile.is_none()
            && self.acpi_platform_profile.is_none()
            && self.npu_power_mode.is_none()
            && self.smt.is_none()
    }
}

#[derive(Debug, Clone)]
pub(super) enum TuneRow {
    SectionHeader {
        section_id: String,
        expanded: bool,
        title: String,
        hint: String,
    },
    InfoBanner(String, String, String, Color),
    Param(TuneParam),
}

#[derive(Debug, Clone)]
pub(super) enum ConfirmAction {
    ApplyStaged {
        co_all: Option<i32>,
        co_cores: Vec<(u32, i32)>,
        co_igpu: Option<i32>,
        shaper_tiers: Vec<(FreqTier, ShaperTierMargins)>,
        pbo: Option<PboSetRequest>,
        apu: Option<ApuSetRequest>,
        sysfs: Option<SysfsTuneRequest>,
    },
    Rollback(SmuStateSnapshot),
    ResetBootBaseline(SmuStateSnapshot),
    ResetCoZero,
    ResetStock,
    PersistLiveAndEnable,
    ToggleBootService {
        enable: bool,
    },
    ToggleEnforceService {
        enable: bool,
    },
    ClearBootGuard,
    UnlockCpufreq,
    TogglePlatformDriver {
        driver: String,
        unbind: bool,
    },
    RunSweep {
        config: SweepConfig,
        keep_last_passed: bool,
    },
    MemorySet {
        aod: Option<MemorySetRequest>,
        smn: Option<MemorySetRequest>,
    },
}

impl ConfirmAction {
    pub(super) fn is_persist_action(&self) -> bool {
        matches!(
            self,
            Self::PersistLiveAndEnable
                | Self::ToggleBootService { .. }
                | Self::ToggleEnforceService { .. }
                | Self::ClearBootGuard
                | Self::UnlockCpufreq
                | Self::TogglePlatformDriver { .. }
        )
    }

    /// Returns `true` for live tuning/persistence actions that require a one-time risk disclaimer.
    /// Recovery/reset/disable actions bypass the disclaimer so restoring stock state is never blocked.
    pub(super) fn requires_tuning_disclaimer(&self) -> bool {
        matches!(
            self,
            Self::ApplyStaged { .. }
                | Self::RunSweep { .. }
                | Self::MemorySet { .. }
                | Self::PersistLiveAndEnable
                | Self::ToggleBootService { enable: true }
                | Self::ToggleEnforceService { enable: true }
        )
    }
}

#[derive(Debug, Clone)]
pub(super) struct ConfirmModal {
    pub(super) title: String,
    pub(super) subtitle: String,
    pub(super) action: ConfirmAction,
    pub(super) ops: Vec<PlannedOp>,
    pub(super) steps: Vec<(String, String)>,
    pub(super) scroll: usize,
    pub(super) allow_extreme: bool,
}

impl ConfirmModal {
    pub(super) fn ops_modal(
        title: impl Into<String>,
        subtitle: impl Into<String>,
        action: ConfirmAction,
        ops: Vec<PlannedOp>,
        allow_extreme: bool,
    ) -> Self {
        Self {
            title: title.into(),
            subtitle: subtitle.into(),
            action,
            ops,
            steps: Vec::new(),
            scroll: 0,
            allow_extreme,
        }
    }

    pub(super) fn steps_modal(
        title: impl Into<String>,
        subtitle: impl Into<String>,
        action: ConfirmAction,
        steps: Vec<(String, String)>,
        allow_extreme: bool,
    ) -> Self {
        Self {
            title: title.into(),
            subtitle: subtitle.into(),
            action,
            ops: Vec::new(),
            steps,
            scroll: 0,
            allow_extreme,
        }
    }

    pub(super) fn item_count(&self) -> usize {
        if self.steps.is_empty() {
            self.ops.len()
        } else {
            self.steps.len()
        }
    }
}

#[derive(Debug, Clone)]
pub(super) enum MailboxState<T> {
    Loaded(T),
    PermissionDenied,
    Unsupported,
    FirmwareUnsupported(String),
    Error(String),
}

impl<T> MailboxState<T> {
    pub(super) fn from_result(res: zensmu_core::Result<T>) -> Self {
        match res {
            Ok(v) => Self::Loaded(v),
            Err(Error::PermissionDenied { .. }) => Self::PermissionDenied,
            Err(Error::UnsupportedCapability { .. }) => Self::Unsupported,
            Err(Error::SmuRejected { status, .. })
                if status.contains("0xFE") || status.contains("0xFD") =>
            {
                let code = if status.contains("0xFE") {
                    "0xFE"
                } else {
                    "0xFD"
                };
                Self::FirmwareUnsupported(code.to_string())
            }
            Err(err) => Self::Error(err.to_string()),
        }
    }

    pub(super) fn as_loaded(&self) -> Option<&T> {
        match self {
            Self::Loaded(v) => Some(v),
            _ => None,
        }
    }

    pub(super) fn is_permission_denied(&self) -> bool {
        matches!(self, Self::PermissionDenied)
    }
}
