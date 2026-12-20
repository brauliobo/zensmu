//! AMD XDNA / XDNA2 NPU (`zensmu npu`) CLI handler.

use super::CliOutcome;
use crate::commands::{Cli, NpuAction};
use crate::output::print_json;
use zensmu_core::error::Result;
use zensmu_core::ops::npu::{self, NpuSetRequest, NpuSnapshot};

fn format_npu_snapshot(snap: &NpuSnapshot) -> String {
    if !snap.available {
        return "AMD XDNA NPU: not detected (no /sys/class/accel/accel* bound to amdxdna)\n".into();
    }
    let mut out = String::new();
    let dev = snap.device_node.as_deref().unwrap_or("/dev/accel/accel0");
    let pci = snap.pci_address.as_deref().unwrap_or("n/a");
    let id = snap.pci_id.as_deref().unwrap_or("n/a");
    out.push_str(&format!("AMD XDNA NPU ({dev} · PCI {pci} [{id}])\n"));
    out.push_str("============================================================\n");
    if let Some(ref fw) = snap.fw_version {
        out.push_str(&format!("Firmware      : {fw}\n"));
    }
    if let (Some(cols), Some(rows)) = (snap.aie_cols, snap.aie_rows) {
        let ver = snap
            .aie_version
            .as_deref()
            .map(|v| format!(" (AIE v{v})"))
            .unwrap_or_default();
        out.push_str(&format!("AIE Array     : {cols} cols × {rows} rows{ver}\n"));
    }
    if let Some(mode) = snap.power_mode {
        out.push_str(&format!("Power Mode    : {}\n", mode.label()));
    }
    if snap.mp_npu_clock_mhz.is_some() || snap.h_clock_mhz.is_some() || snap.max_clock_mhz.is_some()
    {
        let mp = snap
            .mp_npu_clock_mhz
            .map(|m| format!("{m} MHz"))
            .unwrap_or_else(|| "n/a".into());
        let hc = snap
            .h_clock_mhz
            .map(|m| format!("{m} MHz"))
            .unwrap_or_else(|| "n/a".into());
        let max = snap
            .max_clock_mhz
            .map(|m| format!(" (max {m} MHz)"))
            .unwrap_or_default();
        out.push_str(&format!(
            "Clocks        : MP-NPU {mp} · H-Clock {hc}{max}\n"
        ));
    }
    if let Some(w) = snap.power_w {
        out.push_str(&format!("Power Draw    : {w:.2} W\n"));
    }
    if snap.max_tops.is_some() || snap.max_tasks.is_some() {
        let tops = match (snap.curr_tops, snap.max_tops) {
            (Some(c), Some(m)) => format!("{c}/{m} TOPS"),
            (None, Some(m)) => format!("{m} TOPS max"),
            _ => "n/a".into(),
        };
        let tasks = match (snap.curr_tasks, snap.max_tasks) {
            (Some(c), Some(m)) => format!("{c}/{m} tasks"),
            (None, Some(m)) => format!("{m} tasks max"),
            _ => "n/a".into(),
        };
        out.push_str(&format!("Utilization   : {tops} · {tasks}\n"));
    }
    if snap.force_preempt.is_some() || snap.frame_boundary_preempt.is_some() {
        let fp = snap
            .force_preempt
            .map(|b| if b { "on" } else { "off" })
            .unwrap_or("n/a");
        let fbp = snap
            .frame_boundary_preempt
            .map(|b| if b { "on" } else { "off" })
            .unwrap_or("n/a");
        out.push_str(&format!(
            "Preemption    : force={fp} · frame-boundary={fbp}\n"
        ));
    }
    if let Some(ref ps) = snap.pci_power_state {
        out.push_str(&format!("PCI Power     : {ps}\n"));
    }
    if !snap.sysfs_entries.is_empty() {
        out.push_str(&format!(
            "Sysfs Entries : {}\n",
            snap.sysfs_entries.join(", ")
        ));
    }
    if !snap.kernel_log_lines.is_empty() {
        out.push_str("Kernel Log (amdxdna):\n");
        for line in &snap.kernel_log_lines {
            out.push_str(&format!("  {line}\n"));
        }
    }
    for note in &snap.notes {
        out.push_str(&format!("Note: {note}\n"));
    }
    out
}

pub(super) fn cmd_npu(cli: &Cli, diag: bool, action: Option<&NpuAction>) -> Result<CliOutcome> {
    match action {
        None | Some(NpuAction::Get) => {
            let snap = if diag {
                npu::read_npu_diagnostics()
            } else {
                npu::read_npu_snapshot()
            };
            if cli.json {
                print_json(&snap);
            } else if !cli.quiet {
                print!("{}", format_npu_snapshot(&snap));
            }
            Ok(CliOutcome::Success)
        }
        Some(NpuAction::Set {
            power_mode,
            force_preempt,
            frame_boundary_preempt,
        }) => {
            let req = NpuSetRequest {
                power_mode: power_mode.map(Into::into),
                force_preempt: *force_preempt,
                frame_boundary_preempt: *frame_boundary_preempt,
            };
            let res = npu::set_npu_state(&req, cli.dry_run)?;
            if cli.json {
                print_json(&res);
            } else if !cli.quiet {
                let prefix = if res.dry_run {
                    "[DRY-RUN] npu set"
                } else {
                    "Applied npu set"
                };
                println!("{prefix} ({}): {}", res.device_node, res.changes.join(", "));
            }
            Ok(CliOutcome::Success)
        }
    }
}
