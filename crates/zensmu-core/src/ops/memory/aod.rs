//! AMD ACPI AOD WMI reader/writer (`AM01`..`AM09` via `ryzen_smu >= 0.4.2`).

use crate::error::{Error, Result};
use crate::transport::{AodEvalOutput, AodPackageItem, SmuTransport};
use crate::types::{Mailbox, PlannedOp};
use serde::{Deserialize, Serialize};

pub const AOD_METHOD_GET_VER: u32 = 1;
pub const AOD_METHOD_SET_PARAM: u32 = 2;
pub const AOD_METHOD_OBID: u32 = 3;
pub const AOD_METHOD_GET_DISCRETE: u32 = 4;
pub const AOD_METHOD_CMD_BUFFER: u32 = 5;
pub const AOD_METHOD_GET_RANGE: u32 = 6;
pub const AOD_METHOD_GET_SPD: u32 = 7;
pub const AOD_METHOD_OBIE: u32 = 8;

pub const AOD_CMD_BUF_START: u32 = 0x0004_0001;
pub const AOD_CMD_BUF_END: u32 = 0x0004_0002;

/// Parameter constraint descriptor decoded from AOD `AM04` / `AM06`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AodBounds {
    Range { min: u32, max: u32, step: u32 },
    Discrete { options: Vec<u32> },
}

/// Single exposed AMD AOD parameter from SSDT (`OBID`/`OBIE` + `AM04`/`AM06`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AodParameter {
    pub id: u32,
    pub name: String,
    pub current: u32,
    pub bounds: AodBounds,
}

impl AodParameter {
    /// Returns `true` for writable BIOS settings and `false` for read-only `Get ...` queries (`0x0001_xxxx`).
    pub fn is_writable(&self) -> bool {
        (self.id >> 16) != 1 && !self.name.starts_with("Get ")
    }

    /// High-level label with redundant leading `"Set "` stripped for cleaner editor display.
    pub fn display_name(&self) -> &str {
        self.name.strip_prefix("Set ").unwrap_or(&self.name).trim()
    }
}

/// Snapshot of AMD ACPI AOD WMI capability and parameters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AodSnapshot {
    pub available: bool,
    pub version: Option<u64>,
    pub command_buffer_supported: bool,
    pub parameters: Vec<AodParameter>,
}

/// Key DRAM voltages & terminations extracted from AOD parameters.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AodSummary {
    pub mem_vddio_mv: Option<u32>,
    pub mem_vddq_mv: Option<u32>,
    pub mem_vpp_mv: Option<u32>,
    pub apu_vddio_mv: Option<u32>,
    pub vddp_mv: Option<u32>,
    pub rtt_nom_wr: Option<u32>,
    pub rtt_nom_rd: Option<u32>,
    #[serde(default)]
    pub rtt_nom: Option<u32>,
    pub rtt_wr: Option<u32>,
    pub rtt_park: Option<u32>,
    pub rtt_park_dqs: Option<u32>,
    pub proc_odt: Option<u32>,
    pub proc_data_drv: Option<u32>,
    pub dram_data_drv: Option<u32>,
    pub cad_addr_cmd_drv: Option<u32>,
    #[serde(default)]
    pub cad_clk_drv: Option<u32>,
    #[serde(default)]
    pub cad_cs_odt_drv: Option<u32>,
    #[serde(default)]
    pub cad_cke_drv: Option<u32>,
}

/// Read AOD descriptor table, parameter values, and valid bounds/options.
pub fn read_aod_snapshot(transport: &dyn SmuTransport) -> Result<Option<AodSnapshot>> {
    let ver_res = match transport.aod_eval(AOD_METHOD_GET_VER, 0, 0)? {
        Some(res) => res,
        None => return Ok(None),
    };
    let version = match ver_res.output {
        AodEvalOutput::Int(v) => Some(v),
        _ => None,
    };

    // Read both AM03 (OBID) and overflow extension table AM08 (OBIE), merging all entries.
    let mut entries = match eval_pkg(transport, AOD_METHOD_OBID)? {
        Some(items) => parse_obid_package(&items),
        None => None,
    }
    .unwrap_or_else(|| (Vec::new(), false));

    if let Some(obie_items) = eval_pkg(transport, AOD_METHOD_OBIE)? {
        if let Some((ext_entries, ext_buf)) = parse_obid_package(&obie_items) {
            entries.1 |= ext_buf;
            for entry in ext_entries {
                if !entries.0.iter().any(|e| e.0 == entry.0) {
                    entries.0.push(entry);
                }
            }
        }
    }

    if entries.0.is_empty() {
        return Ok(None);
    }
    let (entries, has_cmd_buf) = entries;

    let mut parameters = Vec::new();
    for (id, flag, name) in entries {
        if id == 0 || id == AOD_CMD_BUF_START || id == AOD_CMD_BUF_END || name.is_empty() {
            continue;
        }
        if flag == 1 {
            if let Ok(Some(res)) = transport.aod_eval(AOD_METHOD_GET_RANGE, id, 0) {
                if let AodEvalOutput::Buffer(buf) = res.output {
                    if let Some((cur, min, max, step)) = decode_am06_range(&buf) {
                        parameters.push(AodParameter {
                            id,
                            name,
                            current: cur,
                            bounds: AodBounds::Range { min, max, step },
                        });
                    }
                }
            }
        } else if let Ok(Some(res)) = transport.aod_eval(AOD_METHOD_GET_DISCRETE, id, 0) {
            if let AodEvalOutput::Buffer(buf) = res.output {
                if let Some((cur, options)) = decode_am04_discrete(&buf) {
                    parameters.push(AodParameter {
                        id,
                        name,
                        current: cur,
                        bounds: AodBounds::Discrete { options },
                    });
                }
            }
        }
    }

    Ok(Some(AodSnapshot {
        available: true,
        version,
        command_buffer_supported: has_cmd_buf,
        parameters,
    }))
}

/// Probe `AM07` (`DSPD`) slots `0..8` for BIOS-exposed SPD EEPROM blobs.
pub fn read_aod_spd_blobs(transport: &dyn SmuTransport) -> Vec<(usize, Vec<u8>)> {
    let mut out = Vec::new();
    for slot in 0u32..8 {
        let Ok(Some(res)) = transport.aod_eval(AOD_METHOD_GET_SPD, slot, 0) else {
            continue;
        };
        if let AodEvalOutput::Buffer(buf) = res.output {
            if buf.iter().any(|&b| b != 0) {
                out.push((slot as usize, buf));
            }
        }
    }
    out
}

pub fn summarize_aod(params: &[AodParameter]) -> AodSummary {
    let get = |names: &[&str]| -> Option<u32> {
        params
            .iter()
            .find(|p| names.iter().any(|n| p.name.eq_ignore_ascii_case(n)))
            .map(|p| p.current)
    };
    AodSummary {
        mem_vddio_mv: get(&["Set VDDIO", "MemVddio"]),
        mem_vddq_mv: get(&["Set DIMM VDDQ", "Set VDDQ", "MemVddq"]),
        mem_vpp_mv: get(&["Set VPP", "MemVpp"]),
        apu_vddio_mv: get(&["Set APU VDDIO", "ApuVddio"]),
        vddp_mv: get(&["Set VDDP", "CldoVddp"]),
        rtt_nom_wr: get(&["Set RttNomWr", "RttNomWr"]),
        rtt_nom_rd: get(&["Set RttNomRd", "RttNomRd"]),
        rtt_nom: get(&["Set RttNom", "RttNom"]),
        rtt_wr: get(&["Set RttWr", "RttWr"]),
        rtt_park: get(&["Set RttPark", "RttPark"]),
        rtt_park_dqs: get(&["Set RttParkDqs", "RttParkDqs"]),
        proc_odt: get(&[
            "Set ProcODT PullUp P0",
            "Set ProcODT",
            "ProcODT",
            "Set ProcOdt",
        ]),
        proc_data_drv: get(&[
            "Set ProcDataDrvStren",
            "Set ProcDataDrvStren P0",
            "ProcDataDrvStren",
        ]),
        dram_data_drv: get(&["Set DramDataDrvStren", "DramDataDrvStren"]),
        cad_addr_cmd_drv: get(&["Set CadBusAddrCmdDrvStren", "CadBusAddrCmdDrvStren"]),
        cad_clk_drv: get(&["Set CadBusClkDrvStren", "CadBusClkDrvStren"]),
        cad_cs_odt_drv: get(&["Set CadBusCsOdtDrvStren", "CadBusCsOdtDrvStren"]),
        cad_cke_drv: get(&["Set CadBusCkeDrvStren", "CadBusCkeDrvStren"]),
    }
}

/// Match a user key (`tcl`, `Set Tcl`, `vddio`, `0x20002`, ...) to an `AodParameter`.
pub fn find_aod_param<'a>(params: &'a [AodParameter], query: &str) -> Option<&'a AodParameter> {
    let trimmed = query.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        if let Ok(id) = u32::from_str_radix(hex, 16) {
            if let Some(p) = params.iter().find(|p| p.id == id) {
                return Some(p);
            }
        }
    }

    let norm = normalize_key(trimmed);
    let mapped_aliases: &[&str] = match norm.as_str() {
        "mclk" | "memclock" | "memclk" => &["setmemclock"],
        "fclk" | "fclkfreq" | "fclkfrequency" => &["setfclkfrequency"],
        "tcl" => &["settcl"],
        "trcd" | "trcdrd" => &["settrcd", "settrcdrd"],
        "trcdwr" => &["settrcdwr"],
        "trp" => &["settrp"],
        "tras" => &["settras"],
        "trc" => &["settrc"],
        "trrds" => &["settrrds"],
        "trrdl" => &["settrrdl"],
        "tfaw" => &["settfaw"],
        "twtrs" => &["settwtrs"],
        "twtrl" => &["settwtrl"],
        "twr" => &["settwr"],
        "trtp" => &["settrtp"],
        "tcwl" => &["settcwl"],
        "trefi" => &["settrefi"],
        "trfc" | "trfc1" => &["settrfc1", "settrfc"],
        "trfc2" => &["settrfc2"],
        "trfcsb" => &["settrfcsb"],
        "tcke" => &["settcke"],
        "vddio" | "memvddio" => &["setvddio"],
        "vddq" | "dimmvddq" | "memvddq" => &["setdimmvddq", "setvddq"],
        "vpp" | "memvpp" => &["setvpp"],
        "apuvddio" => &["setapuvddio"],
        "vddp" => &["setvddp"],
        "powerdown" | "powerdownen" => &["setpowerdwonen", "setpowerdownen"],
        "rttwr" => &["setrttwr"],
        "rttpark" => &["setrttpark"],
        "rttparkdqs" => &["setrttparkdqs"],
        "rttnomwr" => &["setrttnomwr"],
        "rttnomrd" => &["setrttnomrd"],
        _ => &[],
    };

    params.iter().find(|p| {
        let pn = normalize_key(&p.name);
        pn == norm
            || pn.strip_prefix("set") == Some(norm.as_str())
            || mapped_aliases.contains(&pn.as_str())
    })
}

fn normalize_key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

pub fn validate_aod_value(param: &AodParameter, value: u32) -> Result<()> {
    match &param.bounds {
        AodBounds::Range { min, max, step } => {
            if value < *min || value > *max {
                return Err(Error::OutOfBounds {
                    field: param.name.clone(),
                    value: value.to_string(),
                    bounds: format!("{min}..={max} (step {step})"),
                });
            }
            if *step > 1 && !(value - *min).is_multiple_of(*step) {
                return Err(Error::OutOfBounds {
                    field: param.name.clone(),
                    value: value.to_string(),
                    bounds: format!("{min}..={max} in increments of {step}"),
                });
            }
            Ok(())
        }
        AodBounds::Discrete { options } => {
            if !options.is_empty() && !options.contains(&value) {
                let preview = options
                    .iter()
                    .take(12)
                    .map(|v| v.to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                let suffix = if options.len() > 12 { ", ..." } else { "" };
                return Err(Error::OutOfBounds {
                    field: param.name.clone(),
                    value: value.to_string(),
                    bounds: format!("one of [{preview}{suffix}]"),
                });
            }
            Ok(())
        }
    }
}

/// Apply validated AOD changes wrapped in `Command Buffer Start` / `End` when available.
pub fn apply_aod_updates(
    transport: &dyn SmuTransport,
    snap: &AodSnapshot,
    updates: &[(&AodParameter, u32)],
    dry_run: bool,
) -> Result<Vec<PlannedOp>> {
    let mut ops = Vec::with_capacity(updates.len());
    for (param, target) in updates {
        if !param.is_writable() {
            return Err(Error::InvalidInput(format!(
                "AOD parameter '{}' (0x{:08X}) is read-only",
                param.name, param.id
            )));
        }
        validate_aod_value(param, *target)?;
        ops.push(PlannedOp {
            description: format!("BIOS {} (AOD 0x{:08X})", param.name, param.id),
            mailbox: Mailbox::Mp1,
            opcode: AOD_METHOD_CMD_BUFFER,
            args: [param.id, *target, 0, 0, 0, 0],
            current: Some(param.current.to_string()),
            target: target.to_string(),
            readback_unavailable: false,
            rollback_target: None,
        });
    }

    if dry_run {
        return Ok(ops);
    }

    if snap.command_buffer_supported {
        transport.aod_eval(AOD_METHOD_CMD_BUFFER, AOD_CMD_BUF_START, 0)?;
    }

    for (param, target) in updates {
        let res = transport.aod_eval(AOD_METHOD_CMD_BUFFER, param.id, *target)?;
        if let Some(r) = res {
            if r.status != 0 {
                if snap.command_buffer_supported {
                    let _ = transport.aod_eval(AOD_METHOD_CMD_BUFFER, AOD_CMD_BUF_END, 0);
                }
                return Err(Error::SmuRejected {
                    mailbox: "AOD-WMI",
                    opcode: param.id,
                    status: format!("AOD AM05 status=0x{:X}", r.status),
                });
            }
        }
    }

    if snap.command_buffer_supported {
        transport.aod_eval(AOD_METHOD_CMD_BUFFER, AOD_CMD_BUF_END, 0)?;
    }

    // Check post-commit readback after Command Buffer End so buffered updates are reflected.
    for (i, (param, target)) in updates.iter().enumerate() {
        if matches!(param.bounds, AodBounds::Range { .. }) {
            if let Ok(Some(rb)) = transport.aod_eval(AOD_METHOD_GET_RANGE, param.id, 0) {
                if let AodEvalOutput::Buffer(buf) = rb.output {
                    if let Some((cur, ..)) = decode_am06_range(&buf) {
                        if cur != *target {
                            ops[i].readback_unavailable = true;
                        }
                    }
                }
            }
        } else if let Ok(Some(rb)) = transport.aod_eval(AOD_METHOD_GET_DISCRETE, param.id, 0) {
            if let AodEvalOutput::Buffer(buf) = rb.output {
                if let Some((cur, _)) = decode_am04_discrete(&buf) {
                    if cur != *target {
                        ops[i].readback_unavailable = true;
                    }
                }
            }
        }
    }

    Ok(ops)
}

fn eval_pkg(transport: &dyn SmuTransport, method_id: u32) -> Result<Option<Vec<AodPackageItem>>> {
    match transport.aod_eval(method_id, 0, 0)? {
        Some(res) if res.status == 0 => match res.output {
            AodEvalOutput::Package(items) => Ok(Some(items)),
            _ => Ok(None),
        },
        _ => Ok(None),
    }
}

type ObidEntry = (u32, u32, String);

fn parse_obid_package(items: &[AodPackageItem]) -> Option<(Vec<ObidEntry>, bool)> {
    let count = match items.first()? {
        AodPackageItem::Int(c) => *c as usize,
        _ => return None,
    };
    if count == 0 || items.len() < 1 + 3 * count {
        return None;
    }

    let mut out = Vec::with_capacity(count);
    let mut has_cmd_buf = false;
    for i in 0..count {
        let id = match items[1 + i] {
            AodPackageItem::Int(v) => v as u32,
            _ => 0,
        };
        let flag = match items[1 + count + i] {
            AodPackageItem::Int(v) => v as u32,
            _ => 0,
        };
        let name = match &items[1 + 2 * count + i] {
            AodPackageItem::String(s) => s.trim().to_string(),
            _ => String::new(),
        };
        if id == AOD_CMD_BUF_START || id == AOD_CMD_BUF_END {
            has_cmd_buf = true;
        }
        out.push((id, flag, name));
    }
    Some((out, has_cmd_buf))
}

fn u32_le(buf: &[u8], word_idx: usize) -> Option<u32> {
    let off = word_idx * 4;
    buf.get(off..off + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn decode_am06_range(buf: &[u8]) -> Option<(u32, u32, u32, u32)> {
    if buf.len() < 20 {
        return None;
    }
    let cur = u32_le(buf, 1)?;
    let min = u32_le(buf, 2)?;
    let max = u32_le(buf, 3)?;
    let step = u32_le(buf, 4)?;
    if min > max {
        return None;
    }
    Some((cur, min, max, step))
}

fn decode_am04_discrete(buf: &[u8]) -> Option<(u32, Vec<u32>)> {
    if buf.len() < 12 {
        return None;
    }
    let cur = u32_le(buf, 1)?;
    let count = (u32_le(buf, 2)? as usize).min((buf.len() - 12) / 4);
    let mut options = Vec::with_capacity(count);
    for i in 0..count {
        if let Some(opt) = u32_le(buf, 3 + i) {
            options.push(opt);
        }
    }
    Some((cur, options))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::SmuStatus;
    use crate::transport::{AodEvalResult, DriverSysfsInfo, MailboxResponse};
    use crate::types::SmuArgs;
    use std::sync::Mutex;

    struct MockAodTransport {
        calls: Mutex<Vec<(u32, u32, u32)>>,
        tcl_live_update: bool,
    }

    impl SmuTransport for MockAodTransport {
        fn read_info(&self) -> Result<DriverSysfsInfo> {
            unreachable!()
        }
        fn read_pm_table(&self) -> Result<Vec<u8>> {
            unreachable!()
        }
        fn send_command(
            &self,
            _mailbox: Mailbox,
            _opcode: u32,
            _args: SmuArgs,
            _verify_rsp_smn_addr: Option<u32>,
        ) -> Result<MailboxResponse> {
            Ok(MailboxResponse {
                driver_status: SmuStatus::Ok,
                hw_status: Some(SmuStatus::Ok),
                args: [0; 6],
            })
        }
        fn read_smn(&self, _addr: u32) -> Result<u32> {
            Ok(0)
        }
        fn aod_eval(&self, method_id: u32, arg0: u32, arg1: u32) -> Result<Option<AodEvalResult>> {
            self.calls.lock().unwrap().push((method_id, arg0, arg1));
            match method_id {
                AOD_METHOD_GET_VER => Ok(Some(AodEvalResult {
                    status: 0,
                    output: AodEvalOutput::Int(1),
                })),
                AOD_METHOD_OBID => Ok(Some(AodEvalResult {
                    status: 0,
                    output: AodEvalOutput::Package(vec![
                        AodPackageItem::Int(4),
                        AodPackageItem::Int(AOD_CMD_BUF_START as u64),
                        AodPackageItem::Int(AOD_CMD_BUF_END as u64),
                        AodPackageItem::Int(0x20002),
                        AodPackageItem::Int(0x30001),
                        AodPackageItem::Int(0),
                        AodPackageItem::Int(0),
                        AodPackageItem::Int(1),
                        AodPackageItem::Int(1),
                        AodPackageItem::String("Command Buffer Start".into()),
                        AodPackageItem::String("Command Buffer End".into()),
                        AodPackageItem::String("Set Tcl".into()),
                        AodPackageItem::String("Set VDDIO".into()),
                    ]),
                })),
                AOD_METHOD_GET_RANGE => {
                    let words = match arg0 {
                        0x20002 => [
                            0x20002u32,
                            if self.tcl_live_update { 34 } else { 36 },
                            22,
                            62,
                            2,
                        ],
                        0x30001 => [0x30001u32, 1100, 800, 1650, 10],
                        _ => [0; 5],
                    };
                    let buf: Vec<u8> = words.into_iter().flat_map(|w| w.to_le_bytes()).collect();
                    Ok(Some(AodEvalResult {
                        status: 0,
                        output: AodEvalOutput::Buffer(buf),
                    }))
                }
                AOD_METHOD_SET_PARAM | AOD_METHOD_CMD_BUFFER => Ok(Some(AodEvalResult {
                    status: 0,
                    output: AodEvalOutput::None,
                })),
                _ => Ok(None),
            }
        }
    }

    #[test]
    fn parses_aod_snapshot_and_validates_updates() {
        let t = MockAodTransport {
            calls: Mutex::new(Vec::new()),
            tcl_live_update: false,
        };
        let snap = read_aod_snapshot(&t).unwrap().unwrap();
        assert!(snap.command_buffer_supported);
        assert_eq!(snap.parameters.len(), 2);

        let tcl = find_aod_param(&snap.parameters, "tcl").unwrap();
        assert_eq!(tcl.current, 36);
        assert!(validate_aod_value(tcl, 35).is_err()); // step=2
        assert!(validate_aod_value(tcl, 34).is_ok());

        let summary = summarize_aod(&snap.parameters);
        assert_eq!(summary.mem_vddio_mv, Some(1100));

        // Apply stages command buffer Start -> Set -> End; detects unchanged readback (reboot needed)
        let ops = apply_aod_updates(&t, &snap, &[(tcl, 34)], false).unwrap();
        assert_eq!(ops.len(), 1);
        assert!(ops[0].readback_unavailable);
        let calls = t.calls.lock().unwrap();
        assert!(calls.contains(&(AOD_METHOD_CMD_BUFFER, AOD_CMD_BUF_START, 0)));
        assert!(calls.contains(&(AOD_METHOD_CMD_BUFFER, 0x20002, 34)));
        assert!(calls.contains(&(AOD_METHOD_CMD_BUFFER, AOD_CMD_BUF_END, 0)));
    }

    #[test]
    fn merges_obid_and_obie_overflow_tables() {
        struct ObidObieMock;
        impl SmuTransport for ObidObieMock {
            fn read_info(&self) -> Result<DriverSysfsInfo> {
                unreachable!()
            }
            fn read_pm_table(&self) -> Result<Vec<u8>> {
                unreachable!()
            }
            fn send_command(
                &self,
                _mailbox: Mailbox,
                _opcode: u32,
                _args: SmuArgs,
                _verify_rsp_smn_addr: Option<u32>,
            ) -> Result<MailboxResponse> {
                unreachable!()
            }
            fn read_smn(&self, _addr: u32) -> Result<u32> {
                Ok(0)
            }
            fn aod_eval(
                &self,
                method_id: u32,
                arg0: u32,
                _arg1: u32,
            ) -> Result<Option<AodEvalResult>> {
                match method_id {
                    AOD_METHOD_GET_VER => Ok(Some(AodEvalResult {
                        status: 0,
                        output: AodEvalOutput::Int(6),
                    })),
                    AOD_METHOD_OBID => Ok(Some(AodEvalResult {
                        status: 0,
                        output: AodEvalOutput::Package(vec![
                            AodPackageItem::Int(1),
                            AodPackageItem::Int(0x30001),
                            AodPackageItem::Int(1),
                            AodPackageItem::String("Set VDDIO".into()),
                        ]),
                    })),
                    AOD_METHOD_OBIE => Ok(Some(AodEvalResult {
                        status: 0,
                        output: AodEvalOutput::Package(vec![
                            AodPackageItem::Int(1),
                            AodPackageItem::Int(0x30007),
                            AodPackageItem::Int(1),
                            AodPackageItem::String("Set DIMM VDDQ".into()),
                        ]),
                    })),
                    AOD_METHOD_GET_RANGE => Ok(Some(AodEvalResult {
                        status: 0,
                        output: AodEvalOutput::Buffer(
                            [
                                arg0,
                                if arg0 == 0x30007 { 1120 } else { 1100 },
                                800,
                                1650,
                                10,
                            ]
                            .into_iter()
                            .flat_map(|w| w.to_le_bytes())
                            .collect(),
                        ),
                    })),
                    _ => Ok(None),
                }
            }
        }
        let snap = read_aod_snapshot(&ObidObieMock).unwrap().unwrap();
        assert_eq!(snap.parameters.len(), 2);
        assert!(snap.parameters.iter().all(|p| p.is_writable()));
        assert_eq!(snap.parameters[0].display_name(), "VDDIO");
        let ro = AodParameter {
            id: 0x0001_0004,
            name: "Get OC Voltage Max".into(),
            current: 2800,
            bounds: AodBounds::Range {
                min: 0,
                max: 5000,
                step: 1,
            },
        };
        assert!(!ro.is_writable());
        assert!(apply_aod_updates(&ObidObieMock, &snap, &[(&ro, 2800)], true).is_err());
        let summary = summarize_aod(&snap.parameters);
        assert_eq!(summary.mem_vddio_mv, Some(1100));
        assert_eq!(summary.mem_vddq_mv, Some(1120));
    }
}
