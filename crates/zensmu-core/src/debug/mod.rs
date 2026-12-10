//! Hardware & SMU debugging primitives: unprivileged system/PCI/DRM probes,
//! `amdgpu` `gpu_metrics` (`v2.x`) decoding, read-only SMN register reads,
//! and explicit single-shot SMU mailbox transactions.

pub mod acpi;
pub mod gpu_metrics;
pub mod probe;

#[cfg(test)]
mod tests;

pub use acpi::{
    collect_platform_thermal_report, format_thermal_table_ranges, smuf_param_label, AcpiGpeStatus,
    AcpiMethodSummary, ConflictActionKind, ConflictSeverity, CpufreqConflictStatus,
    PlatformDriverStatus, PlatformThermalConflictReport, PowerDaemonStatus, ThermalConflict,
    ThermalTableSummary,
};

pub use gpu_metrics::{
    parse_gpu_metrics_bytes, scan_drm_gpu_metrics, GpuMetricsHeader, GpuMetricsSnapshot,
    GpuMetricsV2Decoded,
};
pub use probe::{
    collect_system_debug_probe, detect_cpufreq_summary, detect_drm_power_controls,
    detect_root_complex_pci, execute_debug_smn_dump, execute_debug_smn_read, execute_debug_smu,
    is_readonly_debug_opcode, parse_u32_auto, CpufreqSummary, CyanSkillfishRsmuProbe,
    DrmPowerControlsSummary, LoadedModuleSummary, PciDeviceSummary, SmnDumpResult, SmnReadResult,
    SmuProbeOutcome, SmuRawCallResult, SystemDebugProbe, MAX_SMN_DUMP_COUNT,
};
