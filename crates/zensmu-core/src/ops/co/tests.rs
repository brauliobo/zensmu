use super::*;
use crate::error::SmuStatus;
use crate::hw::profiles::capabilities_for;
use crate::hw::topology::CpuTopology;
use crate::transport::mock::MockTransport;
use crate::types::Codename;

fn mock_9700x_ctx() -> (MockTransport, HardwareContext) {
    let transport = MockTransport::granite_ridge_9700x();
    let driver = transport.read_info().unwrap();
    let hw = HardwareContext {
        driver,
        codename: Codename::GraniteRidge,
        cpuid: None,
        topology: CpuTopology::synthetic(1, 8, 2),
        capabilities: capabilities_for(Codename::GraniteRidge).unwrap(),
    };
    (transport, hw)
}

#[test]
fn psm_margin_roundtrip() {
    for m in [-50, -35, -20, -1, 0, 1, 15, 50] {
        let enc = encode_psm_margin(m);
        assert_eq!(decode_psm_margin(enc), m as i16);
    }
    assert_eq!(encode_psm_margin(-20), 0xFFEC);
    assert_eq!(encode_psm_margin(0), 0x0000);
    assert_eq!(encode_psm_margin(10), 0x000A);
}

#[test]
fn health_check_passes_and_detects_rejection() {
    let (transport, hw) = mock_9700x_ctx();
    assert!(check_mailbox_health(&transport, &hw, Mailbox::Rsmu).is_ok());

    transport.set_reject_opcode(0x01, SmuStatus::CmdRejectedBusy);
    let err = check_mailbox_health(&transport, &hw, Mailbox::Rsmu).unwrap_err();
    assert!(matches!(err, Error::SmuRejected { opcode: 0x01, .. }));
}

#[test]
fn detects_false_ok_bug_via_smn_rsp_verification() {
    let (transport, hw) = mock_9700x_ctx();
    transport.set_simulate_false_ok_bug(true);
    // Reject primary RSMU set_co_all_cores (0x07) and MP1 fallback (0x36)
    transport.set_reject_opcode(0x07, SmuStatus::CmdRejectedPrereq);
    transport.set_reject_opcode(0x36, SmuStatus::CmdRejectedPrereq);

    // Even though driver_status returns Ok due to smu.c:213 bug,
    // hw_status via SMN RSP addr catches the rejection.
    let err = set_co_all(&transport, &hw, -15, false, false).unwrap_err();
    assert!(matches!(err, Error::SmuRejected { .. }));
}

#[test]
fn detects_arg_echo_anomaly_when_smn_unavailable() {
    let (transport, mut hw) = mock_9700x_ctx();
    // Disable SMN RSP verification so driver false-OK leaks through
    hw.capabilities.rsp_addrs.rsmu_rsp = None;
    transport.set_simulate_false_ok_bug(true);
    transport.set_reject_opcode(0xD5, SmuStatus::UnknownCmd);

    let err = get_co(&transport, &hw).unwrap_err();
    assert!(matches!(err, Error::SmuRejected { opcode: 0xD5, .. }));
}

#[test]
fn bounds_and_extreme_value_enforcement() {
    let (transport, hw) = mock_9700x_ctx();

    // Out of hard bounds (-50..=50)
    assert!(matches!(
        set_co_all(&transport, &hw, -51, true, false),
        Err(Error::OutOfBounds { .. })
    ));
    assert!(matches!(
        set_co_all(&transport, &hw, 51, true, false),
        Err(Error::OutOfBounds { .. })
    ));

    // Below soft_min (-35) blocked without allow_extreme
    assert!(matches!(
        set_co_all(&transport, &hw, -40, false, false),
        Err(Error::ExtremeValueBlocked { .. })
    ));
    // Zero writes must have happened
    assert!(transport.history().is_empty());

    // Allowed with allow_extreme
    let ops = set_co_all(&transport, &hw, -40, true, false).unwrap();
    assert_eq!(ops.len(), 1);
    let snap = get_co(&transport, &hw).unwrap();
    assert!(snap.cores.iter().all(|c| c.margin == -40));
}

#[test]
fn dry_run_performs_zero_writes() {
    let (transport, hw) = mock_9700x_ctx();
    let ops = set_co_all(&transport, &hw, -20, false, true).unwrap();
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].args[0], encode_psm_margin(-20));
    assert!(transport.history().is_empty());

    let ops = set_co_cores(&transport, &hw, &[(0, -15), (3, -25)], false, true).unwrap();
    assert_eq!(ops.len(), 2);
    assert!(transport.history().is_empty());

    let op = set_igpu_co(&transport, &hw, -10, false, true).unwrap();
    assert_eq!(op.args[0], encode_psm_margin(-10));
    assert!(transport.history().is_empty());
}

#[test]
fn per_core_validates_all_before_writing_any() {
    let (transport, hw) = mock_9700x_ctx();
    // Second entry is invalid core index 99
    let err = set_co_cores(&transport, &hw, &[(0, -15), (99, -10)], false, false).unwrap_err();
    assert!(matches!(err, Error::OutOfBounds { .. }));
    assert!(transport.history().is_empty());

    // Second entry violates soft_min
    let err = set_co_cores(&transport, &hw, &[(0, -15), (1, -45)], false, false).unwrap_err();
    assert!(matches!(err, Error::ExtremeValueBlocked { .. }));
    assert!(transport.history().is_empty());

    // Valid batch writes and verifies cleanly
    let ops = set_co_cores(
        &transport,
        &hw,
        &[(0, -15), (3, -25), (7, -10)],
        false,
        false,
    )
    .unwrap();
    assert_eq!(ops.len(), 3);
    let snap = get_co(&transport, &hw).unwrap();
    assert_eq!(snap.cores[0].margin, -15);
    assert_eq!(snap.cores[1].margin, 0);
    assert_eq!(snap.cores[3].margin, -25);
    assert_eq!(snap.cores[7].margin, -10);
}

#[test]
fn dual_opcode_falls_back_to_mp1_when_rsmu_rejected() {
    let (transport, hw) = mock_9700x_ctx();
    // Reject RSMU 0x07; MP1 0x36 succeeds
    transport.set_reject_opcode(0x07, SmuStatus::CmdRejectedPrereq);
    let ops = set_co_all(&transport, &hw, -18, false, false).unwrap();
    assert_eq!(ops.len(), 1);
    let snap = get_co(&transport, &hw).unwrap();
    assert!(snap.cores.iter().all(|c| c.margin == -18));
}

#[test]
fn igpu_co_set_and_bounds() {
    let (transport, hw) = mock_9700x_ctx();
    assert!(matches!(
        set_igpu_co(&transport, &hw, -31, true, false),
        Err(Error::OutOfBounds { .. })
    ));
    assert!(matches!(
        set_igpu_co(&transport, &hw, -28, false, false),
        Err(Error::ExtremeValueBlocked { .. })
    ));
    set_igpu_co(&transport, &hw, -20, false, false).unwrap();
    let snap = get_co(&transport, &hw).unwrap();
    assert_eq!(snap.igpu, Some(-20));
}

#[test]
fn plan_set_co_all_includes_current_summary() {
    let (transport, hw) = mock_9700x_ctx();
    let snap = get_co(&transport, &hw).unwrap();
    let plan = plan_set_co_all(&hw, -15, false, Some(&snap)).unwrap();
    assert_eq!(plan.current.as_deref(), Some("0"));
    assert_eq!(plan.target, "-15");
}

/// Minimal harvested-die SMU transport simulator for testing fused-off silicon slot discovery.
struct HarvestedMockTransport {
    codename: Codename,
    get_op: u32,
    set_per_core_mp1: u32,
    set_per_core_rsmu: u32,
    set_all_mp1: u32,
    set_all_rsmu: u32,
    get_igpu_op: Option<u32>,
    is_apu: bool,
    margins: std::sync::Mutex<BTreeMap<u32, i16>>,
    igpu_margin: std::sync::Mutex<i16>,
    read_rejections: BTreeMap<u32, SmuStatus>,
    reads: std::sync::Mutex<Vec<u32>>,
    writes: std::sync::Mutex<Vec<u32>>,
}

impl HarvestedMockTransport {
    fn new_cezanne_5600g() -> Self {
        // Live Ryzen 5 5600G: fused slots 0 and 6; active physical slots [1, 2, 3, 4, 5, 7].
        let mut margins = BTreeMap::new();
        for slot in [1u32, 2, 3, 4, 5, 7] {
            margins.insert(slot, 0);
        }
        Self {
            codename: Codename::Cezanne,
            get_op: 0xC3,
            set_per_core_mp1: 0x54,
            set_per_core_rsmu: 0x52,
            set_all_mp1: 0x55,
            set_all_rsmu: 0xB1,
            get_igpu_op: Some(0xC6),
            is_apu: true,
            margins: std::sync::Mutex::new(margins),
            igpu_margin: std::sync::Mutex::new(-5),
            read_rejections: BTreeMap::new(),
            reads: std::sync::Mutex::new(Vec::new()),
            writes: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn new_vermeer_5600x() -> Self {
        // Live Ryzen 5 5600X: fused slots 3 and 4; active physical slots [0, 1, 2, 5, 6, 7].
        let mut margins = BTreeMap::new();
        for slot in [0u32, 1, 2, 5, 6, 7] {
            margins.insert(slot << 20, 0);
        }
        Self {
            codename: Codename::Vermeer,
            get_op: 0x7C,
            set_per_core_mp1: 0x35,
            set_per_core_rsmu: 0x0A,
            set_all_mp1: 0x36,
            set_all_rsmu: 0x0B,
            get_igpu_op: None,
            is_apu: false,
            margins: std::sync::Mutex::new(margins),
            igpu_margin: std::sync::Mutex::new(0),
            read_rejections: BTreeMap::new(),
            reads: std::sync::Mutex::new(Vec::new()),
            writes: std::sync::Mutex::new(Vec::new()),
        }
    }
}

impl SmuTransport for HarvestedMockTransport {
    fn read_info(&self) -> Result<crate::transport::DriverSysfsInfo> {
        Ok(crate::transport::DriverSysfsInfo {
            drv_version: "0.1.7".into(),
            smu_version: "64.66.0".into(),
            codename_id: self.codename as u32,
            mp1_if_version: 2,
            has_rsmu: true,
            has_pm_table: false,
            pm_table_version: None,
            pm_table_size: None,
        })
    }

    fn read_pm_table(&self) -> Result<Vec<u8>> {
        Ok(Vec::new())
    }

    fn send_command(
        &self,
        mailbox: Mailbox,
        opcode: u32,
        args: SmuArgs,
        verify_rsp_smn_addr: Option<u32>,
    ) -> Result<crate::transport::MailboxResponse> {
        let mut out = args;
        let mut status = SmuStatus::Ok;
        let mut map = self.margins.lock().unwrap();

        if opcode == 0x01 {
            out[0] = args[0].wrapping_add(1);
        } else if mailbox == Mailbox::Rsmu && opcode == self.get_op {
            let key = if self.is_apu {
                args[0]
            } else {
                args[0] & 0xFFF0_0000
            };
            self.reads.lock().unwrap().push(key);
            if let Some(&rejection) = self.read_rejections.get(&key) {
                status = rejection;
            } else if let Some(&m) = map.get(&key) {
                out[0] = (m as u16) as u32;
            } else {
                status = SmuStatus::Failed;
            }
        } else if (mailbox == Mailbox::Mp1 && opcode == self.set_per_core_mp1)
            || (mailbox == Mailbox::Rsmu && opcode == self.set_per_core_rsmu)
        {
            let key = if self.is_apu {
                (args[0] >> 20) & 0xFFF
            } else {
                args[0] & 0xFFF0_0000
            };
            self.writes.lock().unwrap().push(key);
            let margin = (args[0] & 0xFFFF) as u16 as i16;
            if let Some(slot) = map.get_mut(&key) {
                *slot = margin;
            } else {
                status = SmuStatus::Failed;
            }
        } else if (mailbox == Mailbox::Mp1 && opcode == self.set_all_mp1)
            || (mailbox == Mailbox::Rsmu && opcode == self.set_all_rsmu)
        {
            let margin = (args[0] & 0xFFFF) as u16 as i16;
            for v in map.values_mut() {
                *v = margin;
            }
        } else if mailbox == Mailbox::Rsmu && Some(opcode) == self.get_igpu_op {
            out[0] = (*self.igpu_margin.lock().unwrap() as u16) as u32;
        } else {
            status = SmuStatus::UnknownCmd;
        }

        Ok(crate::transport::MailboxResponse {
            driver_status: status,
            hw_status: verify_rsp_smn_addr.map(|_| status),
            args: out,
        })
    }

    fn read_smn(&self, _addr: u32) -> Result<u32> {
        Ok(SmuStatus::Ok as u32)
    }
}

#[test]
fn harvested_cezanne_5600g_discovers_active_slots_for_get_and_set() {
    let transport = HarvestedMockTransport::new_cezanne_5600g();
    let hw = HardwareContext {
        driver: transport.read_info().unwrap(),
        codename: Codename::Cezanne,
        cpuid: None,
        topology: CpuTopology::synthetic(1, 6, 2),
        capabilities: capabilities_for(Codename::Cezanne).unwrap(),
    };

    // Initial read discovers active slots [1, 2, 3, 4, 5, 7] and reads iGPU CO via 0xC6
    let masks = resolve_active_core_masks(&transport, &hw).unwrap();
    let expected_masks: BTreeMap<u32, u32> =
        [(0, 1), (1, 2), (2, 3), (3, 4), (4, 5), (5, 7)].into();
    assert_eq!(masks, expected_masks);

    let snap = get_co(&transport, &hw).unwrap();
    assert_eq!(snap.cores.len(), 6);
    assert!(snap.cores.iter().all(|c| c.margin == 0));
    assert_eq!(snap.igpu, Some(-5));

    // All-core CO write & verification
    set_co_all(&transport, &hw, -15, false, false).unwrap();
    let after_all = get_co(&transport, &hw).unwrap();
    assert!(after_all.cores.iter().all(|c| c.margin == -15));

    // Per-core CO write targets real physical silicon slots (logical core 0 -> slot 1, core 5 -> slot 7)
    set_co_cores(&transport, &hw, &[(0, -20), (5, -10)], false, false).unwrap();
    let after_per = get_co(&transport, &hw).unwrap();
    assert_eq!(after_per.cores[0].margin, -20);
    assert_eq!(after_per.cores[1].margin, -15);
    assert_eq!(after_per.cores[5].margin, -10);
}

#[test]
fn harvested_vermeer_5600x_discovers_active_slots_for_get_and_set() {
    let transport = HarvestedMockTransport::new_vermeer_5600x();
    let hw = HardwareContext {
        driver: transport.read_info().unwrap(),
        codename: Codename::Vermeer,
        cpuid: None,
        topology: CpuTopology::synthetic(1, 6, 2),
        capabilities: capabilities_for(Codename::Vermeer).unwrap(),
    };

    // Active physical slots [0, 1, 2, 5, 6, 7] -> masks slot << 20
    let masks = resolve_active_core_masks(&transport, &hw).unwrap();
    let expected_masks: BTreeMap<u32, u32> = [
        (0, 0 << 20),
        (1, 1 << 20),
        (2, 2 << 20),
        (3, 5 << 20),
        (4, 6 << 20),
        (5, 7 << 20),
    ]
    .into();
    assert_eq!(masks, expected_masks);

    let snap = get_co(&transport, &hw).unwrap();
    assert_eq!(snap.cores.len(), 6);
    assert!(snap.cores.iter().all(|c| c.margin == 0));

    set_co_all(&transport, &hw, -20, false, false).unwrap();
    let after_all = get_co(&transport, &hw).unwrap();
    assert!(after_all.cores.iter().all(|c| c.margin == -20));

    // Logical cores 3 & 4 map to physical slots 5 & 6 (skipping fused 3 & 4)
    set_co_cores(&transport, &hw, &[(3, -15), (4, -25)], false, false).unwrap();
    let after_per = get_co(&transport, &hw).unwrap();
    assert_eq!(after_per.cores[2].margin, -20);
    assert_eq!(after_per.cores[3].margin, -15);
    assert_eq!(after_per.cores[4].margin, -25);
    assert_eq!(after_per.cores[5].margin, -20);
}

#[test]
fn autotune_harvested_masks_are_required_for_writes_and_rollback() {
    use crate::safety::snapshot::SmuStateSnapshot;
    use crate::session::ConfirmationRollback;

    let transport = HarvestedMockTransport::new_vermeer_5600x();
    let hw = HardwareContext {
        driver: transport.read_info().unwrap(),
        codename: Codename::Vermeer,
        cpuid: None,
        topology: CpuTopology::synthetic(1, 6, 2).with_strict_smu_addresses(
            [0, 2, 1, 5, 7, 6].into_iter().enumerate().map(|(index, slot)| (index as u32, (0, slot))),
        ),
        capabilities: capabilities_for(Codename::Vermeer).unwrap(),
    };
    let original = hw.capabilities.co_bounds.unwrap().min;
    // Logical core 3 is physical slot 5 on this harvested CCD.
    transport
        .margins
        .lock()
        .unwrap()
        .insert(5 << 20, original as i16);
    let mut snapshot = SmuStateSnapshot::new(hw.codename, hw.topology.physical_cores);
    let prepared = prepare_co_cores_strict(&transport, &hw, &[(1, 0), (3, -10)]).unwrap();
    assert_eq!(prepared.current()[3].margin, original as i16);
    assert_eq!(prepared.current().len(), 6);
    let preview = prepared.into_operations();
    assert_eq!(preview.iter().map(|op| op.args[0] >> 20).collect::<Vec<_>>(), [5]);
    assert!(transport.writes.lock().unwrap().is_empty());
    snapshot.co_per_core = Some(
        get_cpu_co_strict(&transport, &hw)
            .unwrap()
            .into_iter()
            .map(|core| (core.core_index, core.margin))
            .collect(),
    );
    let updates = [(1, -5), (3, -10)];
    let operations = set_co_cores(&transport, &hw, &updates, false, true).unwrap();
    let rollback = ConfirmationRollback::plan_strict_cpu_co(&hw, &snapshot, &operations).unwrap();

    set_co_cores_strict(&transport, &hw, &updates).unwrap();
    assert_eq!(*transport.writes.lock().unwrap(), [2 << 20, 5 << 20]);
    assert_eq!(transport.margins.lock().unwrap()[&(5 << 20)], -10);

    // An incomplete scan rejects strict writes and strict rollback, even though
    // writing hardware slot 2 would succeed.
    let unreadable = 7 << 20;
    let saved_margin = transport
        .margins
        .lock()
        .unwrap()
        .remove(&unreadable)
        .unwrap();
    assert!(matches!(
        set_co_cores_strict(&transport, &hw, &[(1, -15)]),
        Err(Error::SmuRejected { .. })
    ));
    assert!(rollback.restore(&transport, &hw).is_err());
    assert_eq!(*transport.writes.lock().unwrap(), [2 << 20, 5 << 20]);
    assert_eq!(transport.margins.lock().unwrap()[&(2 << 20)], -5);
    assert_eq!(transport.margins.lock().unwrap()[&(5 << 20)], -10);

    transport
        .margins
        .lock()
        .unwrap()
        .insert(unreadable, saved_margin);
    rollback.restore(&transport, &hw).unwrap();
    let margins = transport.margins.lock().unwrap();
    assert_eq!(*transport.writes.lock().unwrap(), [2 << 20, 5 << 20, 2 << 20, 5 << 20]);
    assert_eq!(margins[&(2 << 20)], 0);
    assert_eq!(margins[&(5 << 20)], original as i16);
}

#[test]
fn autotune_strict_co_rejects_unproven_or_mismatched_masks_before_any_write() {
    let cases: &[(&[u32], Option<[u32; 4]>, &str)] = &[
        (&[0, 1, 2, 5, 6, 7], Some([0, 1, 2, 5]), "unexpected masks"),
        (&[0, 1, 2, 3, 5], Some([0, 1, 2, 3]), "unexpected masks"),
        (&[0, 1, 2], Some([0, 1, 2, 3]), "mask 0x00300000"),
        (&[0, 1, 2, 5], Some([0, 1, 2, 3]), "mask 0x00300000"),
        (&[0, 1, 2, 5], None, "no proven hardware address"),
        (&[0, 1, 2, 5], Some([0, 1, 2, 2]), "hardware addresses alias"),
        (&[0, 1, 2, 5], Some([0, 1, 2, 8]), "cannot encode"),
    ];
    for &(active_slots, addresses, expected_error) in cases {
        let mut transport = HarvestedMockTransport::new_vermeer_5600x();
        *transport.margins.get_mut().unwrap() =
            active_slots.iter().map(|&slot| (slot << 20, 0)).collect();
        let topology = CpuTopology::synthetic(1, 4, 2);
        let topology = match addresses {
            Some(slots) => topology.with_strict_smu_addresses(
                slots.into_iter().enumerate().map(|(index, slot)| (index as u32, (0, slot))),
            ),
            None => topology,
        };
        let hw = HardwareContext {
            driver: transport.read_info().unwrap(),
            codename: Codename::Vermeer,
            cpuid: None,
            topology,
            capabilities: capabilities_for(Codename::Vermeer).unwrap(),
        };

        let updates = [(0, -5), (1, -10)];
        let read_error = get_cpu_co_strict(&transport, &hw).unwrap_err();
        let write_error = set_co_cores_strict(&transport, &hw, &updates).unwrap_err();
        let restore_error = restore_co_cores_strict(&transport, &hw, &updates).unwrap_err();
        for error in [read_error, write_error, restore_error] {
            assert!(error.to_string().contains(expected_error), "{error}");
        }
        assert!(transport.writes.lock().unwrap().is_empty());
        if expected_error.contains("mask") {
            let reads = transport.reads.lock().unwrap();
            assert!(reads.iter().copied().eq((0..3).flat_map(|_| (0..8).map(|slot| slot << 20))));
        }
    }
}

#[test]
fn autotune_strict_co_scans_hardware_ccds_not_discovery_ordinals() {
    let mut transport = HarvestedMockTransport::new_vermeer_5600x();
    *transport.margins.get_mut().unwrap() =
        [(0x10000000, 0), (0x10500000, -2), (0x00100000, -3), (0x00300000, -4)].into();
    let hw = HardwareContext {
        driver: transport.read_info().unwrap(),
        codename: Codename::Vermeer,
        cpuid: None,
        topology: CpuTopology::synthetic(2, 2, 2)
            .with_strict_smu_addresses([(0, (1, 0)), (1, (1, 5)), (2, (0, 1)), (3, (0, 3))]),
        capabilities: capabilities_for(Codename::Vermeer).unwrap(),
    };
    let resolved = get_cpu_co_strict(&transport, &hw).unwrap();
    assert_eq!(resolved.iter().map(|core| core.margin).collect::<Vec<_>>(), [0, -2, -3, -4]);
    assert!(transport.reads.lock().unwrap().iter().copied().eq(
        (0..2).flat_map(|ccd| (0..8).map(move |slot| (ccd << 28) | (slot << 20)))
    ));
    set_co_cores_strict(&transport, &hw, &[(1, -5), (3, -10)]).unwrap();
    assert_eq!(*transport.writes.lock().unwrap(), [0x10500000, 0x00300000]);

    let aliased = HardwareContext {
        topology: hw.topology.clone()
            .with_strict_smu_addresses([(0, (16, 0)), (1, (16, 5)), (2, (0, 1)), (3, (0, 3))]),
        ..hw
    };
    assert!(set_co_cores_strict(&transport, &aliased, &[(0, -15)]).is_err());
    assert!(restore_co_cores_strict(&transport, &aliased, &[(0, -15)]).is_err());
    assert_eq!(*transport.writes.lock().unwrap(), [0x10500000, 0x00300000]);
}

#[test]
fn autotune_strict_co_does_not_treat_busy_or_arg_echo_as_an_inactive_slot() {
    let mut transport = HarvestedMockTransport::new_vermeer_5600x();
    transport.read_rejections.insert(4 << 20, SmuStatus::CmdRejectedBusy);
    let hw = HardwareContext {
        driver: transport.read_info().unwrap(),
        codename: Codename::Vermeer,
        cpuid: None,
        topology: CpuTopology::synthetic(1, 6, 2).with_strict_smu_addresses(
            [0, 1, 2, 5, 6, 7].into_iter().enumerate().map(|(index, slot)| (index as u32, (0, slot))),
        ),
        capabilities: capabilities_for(Codename::Vermeer).unwrap(),
    };
    for result in [
        set_co_cores_strict(&transport, &hw, &[(0, -10)]).map(drop),
        restore_co_cores_strict(&transport, &hw, &[(0, -10)]),
    ] {
        assert!(matches!(result, Err(Error::SmuRejected { status, .. })
            if status.contains("CMD_REJECTED_BUSY") && status.contains("0x00400000")));
    }
    assert!(transport.writes.lock().unwrap().is_empty());

    let (transport, mut hw) = mock_9700x_ctx();
    hw.topology = hw.topology.with_strict_smu_addresses((0..8).map(|index| (index, (0, index))));
    hw.capabilities.rsp_addrs.rsmu_rsp = None;
    transport.set_simulate_false_ok_bug(true);
    transport.set_reject_opcode(0xD5, SmuStatus::Failed);
    assert!(matches!(get_cpu_co_strict(&transport, &hw),
        Err(Error::SmuRejected { status, .. }) if status.contains("arg-echo") && status.contains("0x00000000")));
    assert!(!transport.history().iter().any(|cmd| matches!(cmd.opcode, 0x06 | 0x35)));
}

#[test]
fn cezanne_co_and_igpu_writes_succeed_when_rsmu_readback_or_primary_is_locked() {
    use std::sync::Mutex;

    struct LockedRsmuCezanneTransport {
        writes: Mutex<Vec<(Mailbox, u32, u32)>>,
    }

    impl SmuTransport for LockedRsmuCezanneTransport {
        fn read_info(&self) -> Result<crate::transport::DriverSysfsInfo> {
            Ok(crate::transport::DriverSysfsInfo {
                drv_version: "0.1.7".into(),
                smu_version: "64.72.0".into(),
                codename_id: Codename::Cezanne as u32,
                mp1_if_version: 3,
                has_rsmu: true,
                has_pm_table: false,
                pm_table_version: None,
                pm_table_size: None,
            })
        }

        fn read_pm_table(&self) -> Result<Vec<u8>> {
            Ok(Vec::new())
        }

        fn send_command(
            &self,
            mailbox: Mailbox,
            opcode: u32,
            args: SmuArgs,
            verify_rsp_smn_addr: Option<u32>,
        ) -> Result<crate::transport::MailboxResponse> {
            let mut out = args;
            let status = match (mailbox, opcode) {
                (Mailbox::Mp1, 0x01) | (Mailbox::Rsmu, 0x01) => {
                    out[0] = args[0].wrapping_add(1);
                    SmuStatus::Ok
                }
                // OEM BIOS locks RSMU CO readback (0xC3 / 0xC6) and RSMU iGPU CO write (0x53),
                // while MP1 CO writes (0x55 / 0x54 / 0x64) succeed cleanly.
                (Mailbox::Mp1, 0x55 | 0x54 | 0x64) => {
                    self.writes.lock().unwrap().push((mailbox, opcode, args[0]));
                    SmuStatus::Ok
                }
                _ => SmuStatus::UnknownCmd,
            };
            Ok(crate::transport::MailboxResponse {
                driver_status: status,
                hw_status: verify_rsp_smn_addr.map(|_| status),
                args: out,
            })
        }

        fn read_smn(&self, _addr: u32) -> Result<u32> {
            Ok(SmuStatus::Ok as u32)
        }
    }

    let transport = LockedRsmuCezanneTransport {
        writes: Mutex::new(Vec::new()),
    };
    let hw = HardwareContext {
        driver: transport.read_info().unwrap(),
        codename: Codename::Cezanne,
        cpuid: None,
        topology: CpuTopology::synthetic(1, 8, 2),
        capabilities: capabilities_for(Codename::Cezanne).unwrap(),
    };

    set_co_all(&transport, &hw, -15, false, false).unwrap();
    set_co_cores(&transport, &hw, &[(0, -20), (7, -10)], false, false).unwrap();
    // iGPU CO falls back from RSMU 0x53 -> MP1 0x64 and skips locked RSMU 0xC6 readback
    set_igpu_co(&transport, &hw, -10, false, false).unwrap();

    let writes = transport.writes.lock().unwrap().clone();
    assert_eq!(
        writes,
        vec![
            (Mailbox::Mp1, 0x55, encode_psm_margin(-15)),
            (Mailbox::Mp1, 0x54, encode_psm_margin(-20)),
            (Mailbox::Mp1, 0x54, (7 << 20) | encode_psm_margin(-10)),
            (Mailbox::Mp1, 0x64, encode_psm_margin(-10)),
        ]
    );
}

#[test]
fn locked_cpu_maps_co_smu_rejection_to_overclocking_locked() {
    struct LockedOcCezanneTransport {
        overclockable: bool,
    }

    impl SmuTransport for LockedOcCezanneTransport {
        fn read_info(&self) -> Result<crate::transport::DriverSysfsInfo> {
            Ok(crate::transport::DriverSysfsInfo {
                drv_version: "0.1.7".into(),
                smu_version: "64.72.0".into(),
                codename_id: Codename::Cezanne as u32,
                mp1_if_version: 3,
                has_rsmu: true,
                has_pm_table: false,
                pm_table_version: None,
                pm_table_size: None,
            })
        }

        fn read_pm_table(&self) -> Result<Vec<u8>> {
            Ok(Vec::new())
        }

        fn send_command(
            &self,
            mailbox: Mailbox,
            opcode: u32,
            args: SmuArgs,
            verify_rsp_smn_addr: Option<u32>,
        ) -> Result<crate::transport::MailboxResponse> {
            let mut out = args;
            let status = match (mailbox, opcode) {
                (Mailbox::Mp1, 0x01) | (Mailbox::Rsmu, 0x01) => {
                    out[0] = args[0].wrapping_add(1);
                    SmuStatus::Ok
                }
                // RSMU 0x82 = GetIsOverclockable
                (Mailbox::Rsmu, 0x82) => {
                    out[0] = u32::from(self.overclockable);
                    SmuStatus::Ok
                }
                // RSMU 0xC3 = GetCoPerCore (reads 0 on locked 5800H)
                (Mailbox::Rsmu, 0xC3) => {
                    out[0] = 0;
                    SmuStatus::Ok
                }
                _ => SmuStatus::Failed,
            };
            Ok(crate::transport::MailboxResponse {
                driver_status: status,
                hw_status: verify_rsp_smn_addr.map(|_| status),
                args: out,
            })
        }

        fn read_smn(&self, _addr: u32) -> Result<u32> {
            Ok(SmuStatus::Ok as u32)
        }
    }

    let make_hw = |transport: &dyn SmuTransport| HardwareContext {
        driver: transport.read_info().unwrap(),
        codename: Codename::Cezanne,
        cpuid: None,
        topology: CpuTopology::synthetic(1, 8, 2),
        capabilities: capabilities_for(Codename::Cezanne).unwrap(),
    };

    // Locked non-HX 5800H (oc=false): CO rejections report OverclockingLocked with clear hint.
    let locked = LockedOcCezanneTransport {
        overclockable: false,
    };
    let hw = make_hw(&locked);

    let err_all = set_co_all(&locked, &hw, -10, false, false).unwrap_err();
    assert!(
        matches!(
            err_all,
            Error::OverclockingLocked {
                feature: "Curve Optimizer",
                mailbox: "RSMU",
                opcode: 0xB1,
                ..
            }
        ),
        "{err_all:?}"
    );
    assert!(!err_all.suggests_report());
    assert_eq!(
        err_all.report_hint(),
        Some(crate::error::OVERCLOCKING_LOCKED_HINT)
    );

    let err_core = set_co_cores(&locked, &hw, &[(0, -10)], false, false).unwrap_err();
    assert!(matches!(err_core, Error::OverclockingLocked { .. }));

    let err_igpu = set_igpu_co(&locked, &hw, -10, false, false).unwrap_err();
    assert!(matches!(
        err_igpu,
        Error::OverclockingLocked {
            feature: "iGPU Curve Optimizer",
            ..
        }
    ));

    // Unlocked CPU (oc=true): SMU rejection stays Error::SmuRejected (and still suggests report).
    let unlocked = LockedOcCezanneTransport {
        overclockable: true,
    };
    let hw_unlocked = make_hw(&unlocked);
    let err_unlocked = set_co_all(&unlocked, &hw_unlocked, -10, false, false).unwrap_err();
    assert!(matches!(err_unlocked, Error::SmuRejected { .. }));
    assert!(err_unlocked.suggests_report());
}
