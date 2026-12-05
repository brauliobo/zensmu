use super::{apply_co_recommendation, AutotuneCheckpointStore, CliOutcome, SnapshotStore};
use crate::commands::{Cli, CoAction, Command};
use clap::Parser;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use zensmu_core::bench::autotune::{
    AutotuneCheckpoint, AutotuneConfig, AutotuneCursor, AutotuneIdentity, AutotuneOutcome,
    AutotuneReport, AutotuneRestoration,
};
use zensmu_core::error::{Error, Result, SmuStatus};
use zensmu_core::hw::{identity::HardwareContext, profiles::capabilities_for, topology::CpuTopology};
use zensmu_core::transport::{mock::MockTransport, DriverSysfsInfo, MailboxResponse, SmuTransport};
use zensmu_core::types::{Codename, Mailbox, SmuArgs};

const BASELINE: [(u32, i16); 2] = [(0, -2), (1, -5)];

#[derive(Clone, Copy)]
enum Fault {
    None,
    SecondWrite,
    ChangedUnwrittenCore,
    MissingSlot,
    Readback,
}

struct CoState {
    slots: [Option<i16>; 8],
    writes: Vec<(usize, i16)>,
}

struct Transport {
    other: MockTransport,
    state: Mutex<CoState>,
    fault: Fault,
    required_owner: Option<AutotuneCheckpointStore>,
}

impl Transport {
    fn assert_guarded(&self) {
        if let Some(store) = &self.required_owner {
            assert!(matches!(store.try_lock(), Err(Error::LockFailed { .. })));
        }
    }
}

impl SmuTransport for Transport {
    fn read_info(&self) -> Result<DriverSysfsInfo> {
        self.other.read_info()
    }

    fn read_pm_table(&self) -> Result<Vec<u8>> {
        self.assert_guarded();
        self.other.read_pm_table()
    }

    fn send_command(
        &self,
        mailbox: Mailbox,
        opcode: u32,
        mut args: SmuArgs,
        verify_rsp_smn_addr: Option<u32>,
    ) -> Result<MailboxResponse> {
        let slot = (args[0] >> 20) as usize;
        let status = match (mailbox, opcode) {
            (Mailbox::Rsmu, 0xD5) => {
                self.assert_guarded();
                let state = self.state.lock().unwrap();
                match (self.fault, slot, !state.writes.is_empty()) {
                    (Fault::Readback, 5, true) => {
                        return Err(Error::PermissionDenied { path: "mock readback".into() });
                    }
                    (Fault::MissingSlot, 5, true) => SmuStatus::Failed,
                    _ => match state.slots.get(slot).copied().flatten() {
                        Some(margin) => {
                            args[0] = margin as u16 as u32;
                            SmuStatus::Ok
                        }
                        None => SmuStatus::Failed,
                    },
                }
            }
            (Mailbox::Rsmu, 0x06) | (Mailbox::Mp1, 0x35) => {
                self.assert_guarded();
                let mut state = self.state.lock().unwrap();
                let margin = args[0] as u16 as i16;
                state.writes.push((slot, margin));
                if matches!(self.fault, Fault::SecondWrite) && slot == 5 {
                    return Err(Error::PermissionDenied { path: "mock second write".into() });
                }
                if state.slots[slot].is_none() {
                    return Ok(MailboxResponse {
                        driver_status: SmuStatus::Failed,
                        hw_status: verify_rsp_smn_addr.map(|_| SmuStatus::Failed),
                        args,
                    });
                }
                state.slots[slot] = Some(margin);
                if matches!(self.fault, Fault::ChangedUnwrittenCore) {
                    state.slots[5] = Some(-4);
                }
                SmuStatus::Ok
            }
            _ => return self.other.send_command(mailbox, opcode, args, verify_rsp_smn_addr),
        };
        Ok(MailboxResponse {
            driver_status: status,
            hw_status: verify_rsp_smn_addr.map(|_| status),
            args,
        })
    }

    fn read_smn(&self, addr: u32) -> Result<u32> {
        self.other.read_smn(addr)
    }
}

struct Fixture {
    dir: tempfile::TempDir,
    hw: HardwareContext,
    transport: Transport,
}

impl Fixture {
    fn new(fault: Fault, check_live_guard: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let cpu_root = dir.path().join("cpus");
        for (cpu, slot) in [(0, 0), (1, 5)] {
            let path = cpu_root.join(format!("cpu{cpu}"));
            fs::create_dir_all(path.join("topology")).unwrap();
            fs::create_dir_all(path.join("cache/index3")).unwrap();
            for (name, value) in [
                ("topology/core_id", slot.to_string()),
                ("topology/physical_package_id", "0".into()),
                ("topology/die_id", "0".into()),
                ("topology/thread_siblings_list", cpu.to_string()),
                ("cache/index3/level", "3".into()),
                ("cache/index3/type", "Unified".into()),
                ("cache/index3/shared_cpu_list", "0-1".into()),
                ("cache/index3/id", "0".into()),
            ] {
                fs::write(path.join(name), value).unwrap();
            }
        }
        let other = MockTransport::granite_ridge_9700x();
        let codename = Codename::GraniteRidge;
        let hw = HardwareContext {
            driver: other.read_info().unwrap(),
            codename,
            cpuid: None,
            topology: CpuTopology::detect_from_path(&cpu_root).unwrap(),
            capabilities: capabilities_for(codename).unwrap(),
        };
        let mut slots = [None; 8];
        slots[0] = Some(BASELINE[0].1);
        slots[5] = Some(BASELINE[1].1);
        let transport = Transport {
            other,
            state: Mutex::new(CoState { slots, writes: Vec::new() }),
            fault,
            required_owner: check_live_guard.then(|| {
                AutotuneCheckpointStore::new(dir.path().join("recovery"))
            }),
        };
        Self { dir, hw, transport }
    }

    fn snapshots(&self) -> SnapshotStore {
        SnapshotStore::new(self.dir.path().join("snapshots"))
    }

    fn recovery_dir(&self) -> PathBuf {
        self.dir.path().join("recovery")
    }

    fn recovery(&self) -> AutotuneCheckpointStore {
        AutotuneCheckpointStore::new(self.recovery_dir())
    }

    fn invoke(&self, args: &[&str]) -> Result<CliOutcome> {
        let store = self.snapshots();
        let cli = Cli::try_parse_from(
            [
                "zensmu",
                "--yes",
                "--state-dir",
                store.dir().to_str().unwrap(),
                "co",
                "apply-recommendation",
            ]
            .into_iter()
            .chain(args.iter().copied()),
        )
        .unwrap();
        let Command::Co {
            action: CoAction::ApplyRecommendation { cores },
        } = &cli.command
        else {
            panic!("expected recommendation command");
        };
        apply_co_recommendation(&cli, &self.transport, &self.hw, cores, || self.recovery())
    }

    fn assert_no_changes(&self) {
        assert!(self.transport.state.lock().unwrap().writes.is_empty());
        assert!(!self.snapshots().dir().exists());
    }
}

#[test]
fn autotune_recommendation_requires_complete_bounded_cpu_vector() {
    let fixture = Fixture::new(Fault::None, false);
    for (args, reason) in [
        (&["--core", "0=-6"][..], "every physical core"),
        (&["--core", "0=-6,1=-9", "--core", "0=-6"], "more than once"),
        (&["--core", "0=-6,2=-9"], "0..2"),
        (&["--core", "0=-6,1=1"], "<= 0"),
        (&["--core", "0=-6,1=-36"], ">= -35"),
        (&["--core", "0=-6,1=-9", "--allow-extreme"], "--allow-extreme"),
        (&["--core", "0=-6,1=-9", "--confirm-within", "5s"], "--confirm"),
    ] {
        let error = fixture.invoke(args).err().expect("must reject invalid recommendation");
        assert!(error.to_string().contains(reason), "{error}");
    }
    fixture.assert_no_changes();
    assert!(!fixture.recovery_dir().exists());
}

#[test]
fn autotune_recommendation_dry_run_creates_no_state_and_live_rechecks_ownership() {
    let fixture = Fixture::new(Fault::None, false);
    let preview = ["--core", "0=-6,1=-9", "--json", "--dry-run"];
    assert!(matches!(fixture.invoke(&preview), Ok(CliOutcome::Success)));
    fixture.assert_no_changes();
    assert!(!fixture.recovery_dir().exists());

    let store = fixture.recovery();
    let owner = store.try_lock().unwrap();
    assert!(matches!(fixture.invoke(&preview), Ok(CliOutcome::Success)));
    assert!(matches!(fixture.invoke(&["--core", "0=-6,1=-9"]), Err(Error::LockFailed { .. })));
    fixture.assert_no_changes();
    drop(owner);
    assert!(store.try_lock().is_ok());
}

#[test]
fn autotune_recommendation_live_rejects_saved_finished_and_corrupt_journals() {
    let fixture = Fixture::new(Fault::None, false);
    let store = fixture.recovery();
    let mut saved = AutotuneCheckpoint::new(
        "fixture-boot".into(),
        AutotuneConfig { floor: -30, probe_secs: 1, verify_secs: 3 },
        AutotuneIdentity::from_hardware(&fixture.hw, &[(0, 0), (1, 1)]).unwrap(),
        "/fixture/driver".into(),
        BASELINE.map(|(core, margin)| (core, i32::from(margin))).into(),
    )
    .unwrap();
    let owner = store.try_lock().unwrap();
    owner.start(&mut saved).unwrap();
    saved.revision += 1;
    saved.cursor = AutotuneCursor::Finished { report: AutotuneReport {
        outcome: AutotuneOutcome::Cancelled,
        attempts: saved.attempts.clone(),
        cores: saved.cores.clone(),
        recommendation: None,
        restore_co: saved.restore_co.clone(),
        restoration: AutotuneRestoration::NotNeeded,
        error: None,
        restore_error: None,
    }};
    owner.commit(&saved).unwrap();
    drop(owner);

    let args = ["--core", "0=-6,1=-9"];
    let error = fixture.invoke(&args).err().expect("finished journal still blocks live apply");
    assert!(error.to_string().contains("checkpoint already exists"), "{error}");
    assert_eq!(store.load().unwrap(), Some(saved));

    let journal = fixture.recovery_dir().join("session.json");
    fs::write(&journal, b"{broken").unwrap();
    assert!(matches!(fixture.invoke(&args), Err(Error::Serde(_))));
    assert_eq!(fs::read(journal).unwrap(), b"{broken");
    fixture.assert_no_changes();
    assert!(store.try_lock().is_ok());
}

#[test]
fn autotune_recommendation_live_rechecks_strict_slot_map_after_preview() {
    let fixture = Fixture::new(Fault::None, false);
    assert!(matches!(
        fixture.invoke(&["--core", "0=-6,1=-9", "--dry-run"]),
        Ok(CliOutcome::Success)
    ));
    fixture.transport.state.lock().unwrap().slots[7] = Some(-1);
    let error = fixture.invoke(&["--core", "0=-6,1=-9"]).err().expect("unexpected physical slot");
    assert!(!matches!(error, Error::CoRecommendationApplyFailed { .. }));
    fixture.assert_no_changes();
    assert!(fixture.recovery().try_lock().is_ok());
}

#[test]
fn autotune_recommendation_applies_harvested_slots_and_stores_complete_baselines() {
    let fixture = Fixture::new(Fault::None, true);
    assert!(matches!(fixture.invoke(&["--core", "1=-9,0=-6"]), Ok(CliOutcome::Success)));
    let state = fixture.transport.state.lock().unwrap();
    assert_eq!(state.writes, [(0, -6), (5, -9)]);
    assert_eq!([state.slots[0], state.slots[5]], [Some(-6), Some(-9)]);
    let store = fixture.snapshots();
    for snapshot in [store.load_boot_baseline(), store.load_last_state()] {
        let snapshot = snapshot.unwrap().unwrap();
        assert_eq!(snapshot.co_per_core.as_deref(), Some(BASELINE.as_slice()));
        assert_eq!(snapshot.ppt_w, Some(88));
    }
    let owner = fixture.recovery().try_lock().unwrap();
    assert_eq!(owner.load().unwrap(), None);
}

#[test]
fn autotune_recommendation_reports_uncertainty_after_write_or_readback_failure() {
    for (fault, spec, diagnostic, expected_slots) in [
        (Fault::SecondWrite, "0=-6,1=-9", "mock second write", [Some(-6), Some(-5)]),
        (Fault::ChangedUnwrittenCore, "0=-6,1=-5", "CPU CO core 1", [Some(-6), Some(-4)]),
        (Fault::MissingSlot, "0=-6,1=-9", "", [Some(-6), Some(-9)]),
        (Fault::Readback, "0=-6,1=-9", "mock readback", [Some(-6), Some(-9)]),
    ] {
        let fixture = Fixture::new(fault, true);
        let error = fixture.invoke(&["--core", spec]).err().expect("must not report success");
        assert!(matches!(error, Error::CoRecommendationApplyFailed { .. }), "{error}");
        let message = error.to_string();
        assert!(message.contains("CPU CO offsets may have changed"), "{message}");
        if !diagnostic.is_empty() {
            assert!(message.contains(diagnostic), "{message}");
        }
        let state = fixture.transport.state.lock().unwrap();
        assert_eq!([state.slots[0], state.slots[5]], expected_slots);
        if matches!(fault, Fault::ChangedUnwrittenCore) {
            assert_eq!(state.writes, [(0, -6)]);
        }
        assert!(fixture.recovery().try_lock().is_ok());
    }
}
