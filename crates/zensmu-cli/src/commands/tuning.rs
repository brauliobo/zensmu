//! Tuning subcommand definitions (`co`, `shaper`, `pbo`, `apu`).

use clap::{Subcommand, ValueEnum};
use zensmu_core::help;
use zensmu_core::types::ApuPowerMode;

#[derive(Debug, Subcommand)]
pub enum CoAction {
    /// Read current per-core and iGPU Curve Optimizer margins
    Get,

    /// Set all-core, per-core, and/or iGPU Curve Optimizer margins
    Set {
        #[arg(long, allow_hyphen_values = true, value_name = "MARGIN", help = help::CO_ALL)]
        all: Option<i32>,

        #[arg(long = "core", allow_hyphen_values = true, value_name = "SPEC", help = help::CO_CORE)]
        cores: Vec<String>,

        #[arg(long, allow_hyphen_values = true, value_name = "MARGIN", help = help::CO_IGPU)]
        igpu: Option<i32>,
    },

    /// Reset all Curve Optimizer margins (and iGPU if supported) to 0
    Reset,
}

#[derive(Debug, Subcommand)]
pub enum ShaperAction {
    /// Read the full 5x3 Zen 5 Curve Shaper matrix
    Get,

    /// Set Curve Shaper margins for a specific frequency tier or across all tiers
    Set {
        #[arg(long, value_name = "TIER", help = help::SHAPER_FREQ_TIER)]
        freq: Option<String>,

        #[arg(long, allow_hyphen_values = true, value_name = "SPEC", help = help::SHAPER_TEMP_BAND)]
        temp: Option<String>,

        #[arg(long, allow_hyphen_values = true, value_name = "MARGIN", help = help::SHAPER_ALL)]
        all: Option<i32>,
    },

    /// Reset all 5 Curve Shaper frequency tiers to (0, 0, 0)
    Reset,
}

#[derive(Debug, Subcommand)]
pub enum PboAction {
    /// Read active PM table limits, fused factory limits, scalar, Fmax, flags, and CPPC scores
    Get,

    /// Set PBO power/current/thermal limits, scalar, and/or Fmax boost clock
    Set {
        #[arg(long, value_name = "WATTS", help = help::PBO_PPT)]
        ppt: Option<String>,

        #[arg(long, value_name = "AMPS", help = help::PBO_TDC)]
        tdc: Option<String>,

        #[arg(long, value_name = "AMPS", help = help::PBO_EDC)]
        edc: Option<String>,

        #[arg(long, alias = "tjmax", value_name = "CELSIUS", help = help::PBO_TCTL)]
        tctl: Option<String>,

        #[arg(long, value_name = "1..=10", help = help::PBO_SCALAR)]
        scalar: Option<u32>,

        #[arg(long, value_name = "FREQ", help = help::PBO_FMAX)]
        fmax: Option<String>,
    },

    /// Restore fused factory PBO limits (and boot baseline PBO state if available)
    Reset,
}

#[derive(Debug, Subcommand)]
pub enum ApuAction {
    /// Set mobile APU DPTC power, current, thermal skin, and power mode parameters
    Set {
        #[arg(long, value_name = "WATTS", help = help::APU_STAPM)]
        stapm: Option<String>,

        #[arg(long, value_name = "SECS", help = help::APU_STAPM_TIME)]
        stapm_time: Option<String>,

        #[arg(long, value_name = "WATTS", help = help::APU_FAST)]
        fast: Option<String>,

        #[arg(long, value_name = "WATTS", help = help::APU_SLOW)]
        slow: Option<String>,

        #[arg(long, value_name = "SECS", help = help::APU_SLOW_TIME)]
        slow_time: Option<String>,

        #[arg(long, value_name = "WATTS", help = help::APU_APU_SLOW)]
        apu_slow: Option<String>,

        #[arg(long, value_name = "AMPS", help = help::APU_TDC_SOC)]
        tdc_soc: Option<String>,

        #[arg(long, value_name = "AMPS", help = help::APU_EDC_SOC)]
        edc_soc: Option<String>,

        #[arg(long, alias = "apu-skin-temp", value_name = "CELSIUS", help = help::APU_SKIN_TEMP)]
        apu_skin: Option<String>,

        #[arg(long, alias = "dgpu-skin-temp", value_name = "CELSIUS", help = help::APU_DGPU_SKIN_TEMP)]
        dgpu_skin: Option<String>,

        #[arg(long, value_enum, help = help::APU_POWER_MODE)]
        mode: Option<ApuModeArg>,
    },
}

#[derive(Debug, Subcommand)]
pub enum MemoryAction {
    /// Read active UMC timings, clocks, SMBIOS slots, SPD profiles, and ACPI AOD state
    Get {
        /// Display every populated UMC channel side by side instead of a unified summary
        #[arg(long)]
        all_channels: bool,

        /// Include the full list of BIOS ACPI AOD tunable parameters and bounds
        #[arg(long)]
        aod_params: bool,
    },

    /// Display decoded SPD EEPROM timings (JEDEC / XMP / EXPO) and SMBIOS Type 17 slots
    Spd,

    /// Experimental: stage or attempt memory timing / voltage edits via ACPI AOD or UMC SMN
    Set {
        /// Generic key=value assignment(s), e.g. --param tcl=34 --param vddio=1250
        #[arg(long = "param", value_name = "KEY=VALUE")]
        params: Vec<String>,

        #[arg(long, value_name = "CLK", help = help::MEM_TCL)]
        tcl: Option<u32>,

        #[arg(long, value_name = "CLK", help = help::MEM_TRCD)]
        trcd: Option<u32>,

        #[arg(long, value_name = "CLK", help = help::MEM_TRP)]
        trp: Option<u32>,

        #[arg(long, value_name = "CLK", help = help::MEM_TRAS)]
        tras: Option<u32>,

        #[arg(long, value_name = "CLK", help = help::MEM_TRC)]
        trc: Option<u32>,

        #[arg(long, value_name = "CLK", help = help::MEM_TWR)]
        twr: Option<u32>,

        #[arg(long, alias = "trfc1", value_name = "CLK", help = help::MEM_TRFC)]
        trfc: Option<u32>,

        #[arg(long, value_name = "CLK", help = help::MEM_TRFCSB)]
        trfcsb: Option<u32>,

        #[arg(long, value_name = "CLK", help = help::MEM_TREFI)]
        trefi: Option<u32>,

        #[arg(long, value_name = "MV", help = help::MEM_VDDIO)]
        vddio: Option<u32>,

        #[arg(long, value_name = "MV", help = help::MEM_VDDQ)]
        vddq: Option<u32>,

        #[arg(long, value_name = "MV", help = help::MEM_VPP)]
        vpp: Option<u32>,

        #[arg(long, value_name = "MHZ", help = help::MEM_MCLK)]
        mclk: Option<u32>,

        #[arg(long, value_name = "MHZ", help = help::MEM_FCLK)]
        fclk: Option<u32>,

        /// Experimental: attempt direct UMC SMN register writes instead of ACPI AOD WMI
        #[arg(long)]
        direct_smn: bool,

        /// Target a single UMC channel (0..11) when using --direct-smn (default: all populated channels)
        #[arg(long, value_name = "CH")]
        channel: Option<u32>,

        /// Target a single Chip Select / rank (0..3) for per-CS refresh registers with --direct-smn
        #[arg(long, value_name = "CS")]
        cs: Option<u32>,

        /// Target a specific memory P-state (0..3) when using --direct-smn (default: active P-state)
        #[arg(long, value_name = "PSTATE")]
        pstate: Option<u32>,
    },

    /// Run an unprivileged multi-threaded DRAM / UMC / FCLK stress test with bit-exact & MCE verification
    Test {
        /// Stress test duration (e.g. 30s, 2m, 5m; 1s..=3600s)
        #[arg(short = 'd', long, default_value = "30s", value_name = "DURATION")]
        duration: String,

        /// Worker thread count (default: all logical CPUs across SMT-interleaved topology)
        #[arg(short = 't', long, value_name = "N")]
        threads: Option<usize>,

        /// Telemetry and progress poll interval (e.g. 500ms, 1s; minimum 100ms)
        #[arg(short = 'i', long, default_value = "500ms", value_name = "DURATION")]
        interval: String,

        /// Target percentage of available RAM to allocate (1..=75; default: auto ~32 MiB/thread)
        #[arg(long, alias = "memory-percent", value_name = "PCT")]
        mem_percent: Option<u8>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ApuModeArg {
    #[value(name = "max-performance")]
    MaxPerformance,
    #[value(name = "power-saving")]
    PowerSaving,
}

impl From<ApuModeArg> for ApuPowerMode {
    fn from(value: ApuModeArg) -> Self {
        match value {
            ApuModeArg::MaxPerformance => ApuPowerMode::MaxPerformance,
            ApuModeArg::PowerSaving => ApuPowerMode::PowerSaving,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum NpuPowerModeArg {
    Default,
    Low,
    Medium,
    High,
    Turbo,
}

impl From<NpuPowerModeArg> for zensmu_core::ops::npu::NpuPowerMode {
    fn from(value: NpuPowerModeArg) -> Self {
        match value {
            NpuPowerModeArg::Default => Self::Default,
            NpuPowerModeArg::Low => Self::Low,
            NpuPowerModeArg::Medium => Self::Medium,
            NpuPowerModeArg::High => Self::High,
            NpuPowerModeArg::Turbo => Self::Turbo,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum NpuAction {
    /// Read AMD XDNA / XDNA2 NPU clocks, power draw, AIE topology, and firmware power mode
    Get,

    /// Configure AMD XDNA / XDNA2 NPU firmware power mode or preemption via Linux amdxdna
    Set {
        /// Firmware DPM power mode (default, low, medium, high, turbo)
        #[arg(long, value_enum)]
        power_mode: Option<NpuPowerModeArg>,

        /// Toggle hardware force preemption (true/false)
        #[arg(long, value_name = "BOOL")]
        force_preempt: Option<bool>,

        /// Toggle frame-boundary preemption (true/false)
        #[arg(long, value_name = "BOOL")]
        frame_boundary_preempt: Option<bool>,
    },
}
