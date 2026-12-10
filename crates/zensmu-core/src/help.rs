//! Unified single-line BIOS-style parameter help shared across CLI, TUI, and GUI.

// ============================================================================
// Curve Optimizer & Zen 5 Curve Shaper
// ============================================================================

pub const CO_ALL: &str =
    "All-core V/F curve offset (-=undervolt for lower heat/higher boost; +=more Vcore).";
pub const CO_CORE: &str =
    "Per-core V/F curve offset for this core (-=undervolt; +=extra voltage margin).";
pub const CO_IGPU: &str =
    "Integrated GPU V/F curve offset (-=lower GFX voltage; test 3D and media stability).";
pub const SHAPER_FREQ_TIER: &str =
    "Target Zen 5 Curve Shaper frequency tier (min, low, med, high, max).";
pub const SHAPER_TEMP_BAND: &str =
    "Zen 5 Curve Shaper margin across low/med/high temperature bands for this tier.";
pub const SHAPER_ALL: &str =
    "Uniform Curve Shaper margin applied across all 5 frequency tiers and 3 temp bands.";

// ============================================================================
// Precision Boost Overdrive (PBO)
// ============================================================================

pub const PBO_PPT: &str =
    "Package Power Tracking ceiling (W) across cores, SoC, and I/O before throttling.";
pub const PBO_TDC: &str =
    "Sustained VRM core current ceiling (A) enforced during continuous thermal load.";
pub const PBO_EDC: &str =
    "Peak transient VRM core current ceiling (A) allowed during short boost bursts.";
pub const PBO_TCTL: &str =
    "Maximum CPU junction temperature (C) before SMU thermal throttling engages.";
pub const PBO_SCALAR: &str =
    "Boost voltage-duration multiplier (1x=stock; higher sustains peak boost longer).";
pub const PBO_FMAX: &str =
    "Maximum CPU boost clock ceiling (MHz; BIOS Fmax offset limit on supported CPUs).";

// ============================================================================
// Mobile APU DPTC
// ============================================================================

pub const APU_STAPM: &str =
    "Long-term Skin/Thermal Sustained APU Power limit (W) averaged over STAPM window.";
pub const APU_STAPM_TIME: &str =
    "Time window (s) over which APU power averages down toward the STAPM limit.";
pub const APU_FAST: &str =
    "Short-burst Fast PPT power ceiling (W) for transient CPU and iGPU boost.";
pub const APU_SLOW: &str =
    "Medium-duration Slow PPT power limit (W) bridging Fast burst and STAPM.";
pub const APU_SLOW_TIME: &str =
    "Time window (s) governing Slow PPT power averaging before settling.";
pub const APU_APU_SLOW: &str = "Slow PPT power cap (W) dedicated specifically to the APU package.";
pub const APU_TDC_SOC: &str =
    "Sustained VDDCR_SoC current ceiling (A) feeding memory controller and fabric.";
pub const APU_EDC_SOC: &str =
    "Peak transient VDDCR_SoC current ceiling (A) under heavy memory or iGPU load.";
pub const APU_SKIN_TEMP: &str =
    "APU skin temperature limit (C) capping sustained laptop chassis surface heat.";
pub const APU_DGPU_SKIN_TEMP: &str =
    "Discrete/shared skin temperature target (C) tracked by APU thermal policy.";
pub const APU_POWER_MODE: &str =
    "APU SMU firmware policy switching Max Performance vs Power Saving bias.";

// ============================================================================
// Linux cpufreq / amd-pstate / SMT / ACPI Profiles
// ============================================================================

pub const CPUFREQ_BOOST: &str =
    "Enables or disables CPU turbo boost clocks above nominal base clock via sysfs.";
pub const CPUFREQ_MAX_MHZ: &str =
    "OS cpufreq scaling_max_freq ceiling (max=uncapped; PBO Fmax still boosts above stock CPPC max).";
pub const CPUFREQ_GOVERNOR: &str =
    "Kernel cpufreq scaling governor controlling clock-ramping responsiveness.";
pub const CPUFREQ_EPP: &str =
    "amd-pstate Energy Performance Preference hinting clock speed vs power efficiency.";
pub const CPUFREQ_PPD: &str =
    "power-profiles-daemon mode controlling OS EPP, boost state, and platform profile.";
pub const ACPI_PLATFORM_PROFILE: &str =
    "Firmware ACPI platform_profile selecting OEM fan, thermal, and power tables.";
pub const CPU_SMT: &str =
    "Toggles Simultaneous Multithreading (2 threads per core on/off) live via sysfs.";

// ============================================================================
// Memory Timings, Clocks & Voltages
// ============================================================================

pub const MEM_TCL: &str =
    "CAS Latency (tCL): clock cycles from column read command to first data word.";
pub const MEM_TRCD: &str =
    "RAS-to-CAS Delay (tRCD): cycles between row activate and column read/write.";
pub const MEM_TRP: &str =
    "Row Precharge (tRP): cycles to close an open DRAM row before opening another.";
pub const MEM_TRAS: &str = "Active-to-Precharge (tRAS): minimum cycles a DRAM row must stay open.";
pub const MEM_TRC: &str =
    "Row Cycle Time (tRC): minimum cycles between row activates to the same bank.";
pub const MEM_TWR: &str =
    "Write Recovery (tWR): cycles after a write burst before row precharge begins.";
pub const MEM_TRFC: &str =
    "Refresh Cycle Time (tRFC/tRFC1): cycles stalled per all-bank DRAM refresh.";
pub const MEM_TRFCSB: &str = "Same-Bank Refresh (tRFCsb): per-bank DDR5 refresh recovery cycles.";
pub const MEM_TREFI: &str =
    "Refresh Interval (tREFI): cycles between refreshes (higher=faster, heat-sensitive).";
pub const MEM_VDDIO: &str = "DRAM and memory controller I/O interface supply voltage (mV).";
pub const MEM_VDDQ: &str = "DIMM I/O DQ data-bus supply voltage (mV).";
pub const MEM_VPP: &str = "DRAM wordline activation internal pump voltage (mV).";
pub const MEM_MCLK: &str = "DRAM memory clock frequency (MHz; half of MT/s data rate).";
pub const MEM_FCLK: &str = "Infinity Fabric interconnect clock frequency (MHz).";
pub const MEM_AOD_GENERIC: &str =
    "BIOS ACPI AOD WMI parameter (writes stage for next reboot / memory retrain).";
pub const MEM_UMC_GENERIC: &str =
    "Active UMC DRAM timing register (runtime SMN writes are often ABL-locked post-POST).";

/// Look up the concise single-line BIOS help for a memory timing/voltage field name.
pub fn memory_param_help(name_or_key: &str) -> &'static str {
    let lower = name_or_key.to_ascii_lowercase();
    let tail = lower.rsplit(':').next().unwrap_or(&lower);
    if tail == "tcl" || tail.contains("cas latency") {
        MEM_TCL
    } else if tail.starts_with("trcd") || tail.contains("ras to cas") {
        MEM_TRCD
    } else if tail == "trp" || tail.contains("row precharge") {
        MEM_TRP
    } else if tail == "tras" || tail.contains("active to precharge") {
        MEM_TRAS
    } else if tail == "trc" || tail.contains("row cycle") {
        MEM_TRC
    } else if tail == "twr" || tail.contains("write recovery") {
        MEM_TWR
    } else if tail == "trfcsb" || tail == "trfc4" {
        MEM_TRFCSB
    } else if tail.starts_with("trfc") || tail.contains("refresh cycle") {
        MEM_TRFC
    } else if tail == "trefi" || tail.contains("refresh interval") {
        MEM_TREFI
    } else if tail.contains("vddio") {
        MEM_VDDIO
    } else if tail.contains("vddq") {
        MEM_VDDQ
    } else if tail.contains("vpp") {
        MEM_VPP
    } else if tail.contains("mclk") || tail.contains("memclk") {
        MEM_MCLK
    } else if tail.contains("fclk") {
        MEM_FCLK
    } else if lower.contains("umc") {
        MEM_UMC_GENERIC
    } else {
        MEM_AOD_GENERIC
    }
}

/// Look up the concise single-line BIOS help for any PBO/APU/cpufreq UI row label.
pub fn limit_label_help(label: &str) -> Option<&'static str> {
    match label {
        "PPT Limit (W)" => Some(PBO_PPT),
        "TDC Limit (A)" => Some(PBO_TDC),
        "EDC Limit (A)" => Some(PBO_EDC),
        "Tctl Max (°C)" | "Tctl / TjMax Limit (°C)" | "Tctl Thermal Max (°C)" => Some(PBO_TCTL),
        "PBO Scalar (x)" | "PBO Scalar (1–10x)" => Some(PBO_SCALAR),
        "Fmax Boost (MHz)" | "Fmax Boost Limit (MHz)" => Some(PBO_FMAX),
        "STAPM Limit (W)" => Some(APU_STAPM),
        "STAPM Time Constant (s)" => Some(APU_STAPM_TIME),
        "Fast PPT (W)" => Some(APU_FAST),
        "Slow PPT (W)" => Some(APU_SLOW),
        "Slow Time Constant (s)" => Some(APU_SLOW_TIME),
        "APU Slow (W)" => Some(APU_APU_SLOW),
        "SoC TDC Limit (A)" => Some(APU_TDC_SOC),
        "SoC EDC Limit (A)" => Some(APU_EDC_SOC),
        "APU Skin Temp (°C)" => Some(APU_SKIN_TEMP),
        "dGPU Skin Temp (°C)" => Some(APU_DGPU_SKIN_TEMP),
        _ => None,
    }
}
