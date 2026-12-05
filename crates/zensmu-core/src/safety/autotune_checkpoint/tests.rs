use super::*;
use crate::bench::autotune::{
    AutotuneInterruption, AutotuneOutcome, AutotuneReport, AutotuneRestoration,
};
use crate::hw::identity::HardwareContext;
use crate::hw::profiles::capabilities_for;
use crate::hw::topology::CpuTopology;
use crate::transport::DriverSysfsInfo;
use crate::types::Codename;
use serde_json::json;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};

fn hardware() -> HardwareContext {
    let codename = Codename::GraniteRidge;
    HardwareContext {
        driver: DriverSysfsInfo {
            drv_version: "0.2.0".into(),
            smu_version: "98.79.0".into(),
            codename_id: codename as u32,
            mp1_if_version: 2,
            has_rsmu: true,
            has_pm_table: false,
            pm_table_version: None,
            pm_table_size: None,
        },
        codename,
        cpuid: None,
        topology: CpuTopology::synthetic(1, 3, 2),
        capabilities: capabilities_for(codename).unwrap(),
    }
}

fn checkpoint() -> AutotuneCheckpoint {
    let hw = hardware();
    let targets: Vec<_> = hw.topology.cores.iter()
        .map(|core| (core.index, core.linux_cpus[0]))
        .collect();
    AutotuneCheckpoint::new(
        "boot-a".into(),
        AutotuneConfig { floor: -25, probe_secs: 2, verify_secs: 4 },
        AutotuneIdentity::from_hardware(&hw, &targets).unwrap(),
        "/fixture/driver".into(),
        BTreeMap::from([(0, -3), (1, 0), (2, -1)]),
    ).unwrap()
}

#[test]
fn autotune_discovery_does_not_create_files_and_lock_survives_discard() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path().join("autotune");
    let store = AutotuneCheckpointStore::new(&dir);
    assert_eq!(store.load().unwrap(), None);
    assert!(!store.is_locked().unwrap());
    assert!(!dir.exists());

    let lock = dir.join(LOCK_FILE);
    let owner = store.try_lock().unwrap();
    let inode = fs::metadata(&lock).unwrap().ino();
    assert_eq!(permissions(&fs::metadata(&dir).unwrap()), DIRECTORY_MODE);
    assert_eq!(permissions(&fs::metadata(&lock).unwrap()), PUBLIC_FILE_MODE);
    assert!(store.is_locked().unwrap());
    assert!(matches!(store.try_lock(), Err(Error::LockFailed { reason, .. }) if reason.contains("another Auto Tune")));
    assert_eq!(store.load().unwrap(), None);

    owner.start(&mut checkpoint()).unwrap();
    assert!(owner.discard().unwrap());
    assert!(!owner.discard().unwrap());
    assert!(store.is_locked().unwrap());
    drop(owner);
    assert!(!store.is_locked().unwrap());
    let _replacement = store.try_lock().unwrap();
    assert_eq!(fs::metadata(&lock).unwrap().ino(), inode);
}

#[test]
fn autotune_process_death_releases_lock() {
    const FIXTURE: &str = "ZENSMU_AUTOTUNE_CHECKPOINT_LOCK_CHILD_TEST_DIR";
    const HELD: &str = "fixtures: exclusive recovery lock acquired";
    if let Some(dir) = std::env::var_os(FIXTURE) {
        let store = AutotuneCheckpointStore::new(PathBuf::from(dir));
        let _owner = store.try_lock().unwrap();
        println!("{HELD}");
        std::io::stdout().flush().unwrap();
        // The parent holds stdin open until the child is killed.
        let _ = std::io::stdin().lock().read(&mut [0]);
        return;
    }

    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path().join("autotune");
    let store = AutotuneCheckpointStore::new(&dir);
    let (_, module) = module_path!().split_once("::").unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg(format!("{module}::autotune_process_death_releases_lock"))
        .arg("--nocapture")
        .env(FIXTURE, &dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn().unwrap();

    let held = BufReader::new(child.stdout.take().unwrap()).lines()
        .any(|line| line.is_ok_and(|line| line.contains(HELD)));
    let lock_status = store.is_locked();
    let competitor = store.try_lock();
    let kill = child.kill();
    let status = child.wait().unwrap();
    assert!(held, "subprocess did not acquire the fixture lock");
    assert!(lock_status.unwrap());
    assert!(matches!(competitor, Err(Error::LockFailed { .. })));
    kill.unwrap();
    assert!(!status.success());
    assert!(!store.is_locked().unwrap());
    let _owner = store.try_lock().unwrap();
}

#[test]
fn autotune_publication_preserves_original_and_never_reuses_a_revision() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path().join("autotune");
    let store = AutotuneCheckpointStore::new(&dir);
    let owner = store.try_lock().unwrap();
    let mut first = checkpoint();
    let mut foreign = checkpoint();
    owner.start(&mut first).unwrap();
    assert_eq!(first.revision, 1);
    assert_ne!(first.session_id, foreign.session_id);
    assert!(owner.start(&mut foreign).is_err());
    assert_eq!(foreign.revision, 0);

    let path = dir.join(SESSION_FILE);
    let old_file = File::open(&path).unwrap();
    assert_eq!(permissions(&old_file.metadata().unwrap()), PUBLIC_FILE_MODE);
    let mut next = first.clone();
    next.revision = 2;
    next.restore_source = AutotuneRestoreSource::ActiveProfile;
    next.restore_co = BTreeMap::from([(0, -8), (1, -8), (2, -10)]);
    assert!(owner.commit(&next).is_err(), "same-boot restoration target must stay frozen");
    assert_eq!(store.load().unwrap(), Some(first.clone()));
    next.boot_id = "boot-b".into();
    owner.commit(&next).unwrap();
    assert_eq!(serde_json::from_reader::<_, AutotuneCheckpoint>(old_file).unwrap(), first);
    assert_eq!(store.load().unwrap(), Some(next.clone()));
    assert!(owner.commit(&next).is_err(), "an old revision cannot be republished");
    next.revision = 3;
    next.original_co.insert(0, -17);
    next.cores[0].original = -17;
    assert!(owner.commit(&next).is_err(), "the historical baseline is immutable");
    let retained = store.load().unwrap().unwrap();
    assert_eq!(retained.revision, 2);
    assert_eq!(retained.original_co, first.original_co);
    assert_eq!(retained.restore_co, next.restore_co);
}

#[test]
fn autotune_bad_checkpoint_is_reported_without_overwrite_and_can_be_discarded() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path().join("autotune");
    let store = AutotuneCheckpointStore::new(&dir);
    let owner = store.try_lock().unwrap();
    let mut valid = checkpoint();
    owner.start(&mut valid).unwrap();
    let file = dir.join(SESSION_FILE);
    let json = serde_json::to_value(&valid).unwrap();
    assert_eq!(json["original_co"], json!([[0, -3], [1, 0], [2, -1]]));

    let mut duplicate = json.clone();
    duplicate["original_co"] = json!([[0, -3], [0, 0], [2, -1]]);
    let mut incomplete = json;
    incomplete["restore_co"] = json!([[0, -3], [1, 0]]);
    for (corrupt, expected) in [
        (duplicate, "duplicate Curve Optimizer offset for core 0"),
        (incomplete, "invalid restore Curve Optimizer vector"),
        (json!({"schema": 99, "future-layout": []}), "unsupported schema 99"),
    ] {
        let bytes = serde_json::to_vec(&corrupt).unwrap();
        fs::write(&file, &bytes).unwrap();
        assert!(store.load().unwrap_err().to_string().contains(expected));
        assert!(owner.start(&mut checkpoint()).is_err());
        assert_eq!(fs::read(&file).unwrap(), bytes);
    }
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
    assert!(store.load().is_err(), "unreadable journal is not equivalent to an absent session");
    assert!(owner.discard().unwrap());
    assert_eq!(store.load().unwrap(), None);
    owner.start(&mut checkpoint()).unwrap();
}

#[test]
fn autotune_rejects_symlinks_and_retains_previous_destination_on_rename_error() {
    use std::os::unix::fs::symlink;

    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path().join("autotune");
    let store = AutotuneCheckpointStore::new(&dir);
    drop(store.try_lock().unwrap());
    let external = fixture.path().join("external");
    fs::write(&external, b"outside the journal").unwrap();
    let lock = dir.join(LOCK_FILE);
    fs::remove_file(&lock).unwrap();
    symlink(&external, &lock).unwrap();
    assert!(store.try_lock().is_err());
    fs::remove_file(&lock).unwrap();
    let owner = store.try_lock().unwrap();
    let path = dir.join(SESSION_FILE);
    symlink(&external, &path).unwrap();
    assert!(store.load().is_err());
    assert!(owner.start(&mut checkpoint()).is_err());
    assert!(owner.discard().unwrap());
    assert_eq!(fs::read(&external).unwrap(), b"outside the journal");

    fs::create_dir(&path).unwrap();
    let marker = path.join("retained");
    fs::write(&marker, b"old contents").unwrap();
    assert!(write_atomic_durable(&path, b"new contents", PUBLIC_FILE_MODE, store.gid).is_err());
    assert_eq!(fs::read(marker).unwrap(), b"old contents");
    assert!(fs::read_dir(&dir).unwrap().all(|entry| !entry.unwrap().file_name().to_string_lossy().ends_with(".tmp")));
}

#[test]
fn autotune_checkpoint_cannot_resume_on_changed_hardware_or_affinity() {
    let saved = checkpoint();
    let mut hw = hardware();
    assert!(saved.validate_for(&hw, &saved.driver_path).is_ok());
    hw.topology.cores[1].linux_cpus.reverse();
    assert!(saved.validate_for(&hw, &saved.driver_path).is_err());
    hw.topology.cores[1].linux_cpus.reverse();
    hw.driver.smu_version.push_str("-changed");
    assert!(saved.validate_for(&hw, &saved.driver_path).is_err());
    assert!(saved.validate_for(&hardware(), Path::new("/fixture/other-driver")).is_err());
}

#[test]
fn autotune_checkpoint_rejects_armed_probe_outside_saved_prefix_or_bounds() {
    let mut saved = checkpoint();
    saved.cores[0].deepest_passed = Some(-13);
    saved.cores[1].deepest_passed = Some(-15);
    saved.cursor = AutotuneCursor::ProbeArmed {
        core_index: 1, last_pass: -15, first_fail: None, candidate: -20,
    };
    saved.validate().unwrap();
    let mut bad_prefix = saved.clone();
    bad_prefix.cores[0].deepest_passed = None;
    assert!(bad_prefix.validate().is_err());

    saved.interruptions.push(AutotuneInterruption::Probe { core_index: 1, candidate: -20 });
    assert!(saved.validate().is_err(), "the interrupted candidate cannot be re-armed");
    saved.cursor = AutotuneCursor::SearchReady {
        core_index: 1, last_pass: -15, first_fail: Some(-20),
    };
    saved.validate().unwrap();
    saved.cursor = AutotuneCursor::ProbeArmed {
        core_index: 1, last_pass: -15, first_fail: Some(-20), candidate: -17,
    };
    saved.validate().unwrap();
}

#[test]
fn autotune_finished_checkpoint_keeps_only_the_verified_vector() {
    let mut saved = checkpoint();
    for (core, offset) in saved.cores.iter_mut().zip([-13, -7, 0]) {
        core.deepest_passed = Some(offset);
    }
    let interrupted = BTreeMap::from([(0, -11), (1, -5), (2, 0)]);
    let verified = BTreeMap::from([(0, -9), (1, -3), (2, 0)]);
    saved.interruptions.push(AutotuneInterruption::Verify { vector: interrupted.clone() });
    saved.cursor = AutotuneCursor::VerifyReady { vector: interrupted.clone() };
    assert!(saved.validate().is_err(), "the interrupted vector cannot be re-verified unchanged");
    saved.cursor = AutotuneCursor::VerifyReady { vector: verified.clone() };
    saved.validate().unwrap();

    let mut report = AutotuneReport {
        outcome: AutotuneOutcome::Completed,
        attempts: Vec::new(),
        cores: saved.cores.clone(),
        recommendation: Some(interrupted),
        restore_co: saved.restore_co.clone(),
        restoration: AutotuneRestoration::Verified,
        error: None,
        restore_error: None,
    };
    saved.cursor = AutotuneCursor::Finished { report: report.clone() };
    assert!(saved.validate().is_err(), "the final report may not recommend the pre-interruption vector");
    report.recommendation = Some(verified);
    assert!(serde_json::to_value(&report).unwrap()["recommendation"].is_object());
    saved.cursor = AutotuneCursor::Finished { report };
    saved.validate().unwrap();
    let mut wire = serde_json::to_value(&saved).unwrap();
    assert_eq!(wire["cursor"]["kind"], "finished");
    assert_eq!(wire["cursor"]["data"]["report"]["recommendation"], json!([[0, -9], [1, -3], [2, 0]]));
    assert_eq!(serde_json::from_value::<AutotuneCheckpoint>(wire.clone()).unwrap(), saved);
    wire["cursor"]["data"]["report"]["restore_co"] = json!([[0, -3], [0, -3], [2, -1]]);
    assert!(serde_json::from_value::<AutotuneCheckpoint>(wire).is_err());
}

#[test]
fn autotune_interrupted_zero_verification_allows_only_terminal_recovery() {
    let mut saved = checkpoint();
    for core in &mut saved.cores {
        core.deepest_passed = Some(0);
    }
    let zero: BTreeMap<_, _> = saved.original_co.keys().map(|&core| (core, 0)).collect();
    saved.interruptions.push(AutotuneInterruption::Verify { vector: zero.clone() });
    saved.cursor = AutotuneCursor::VerifyReady { vector: zero };
    assert!(saved.validate().is_err());
    saved.cursor = AutotuneCursor::RestorePending {
        outcome: AutotuneOutcome::Failed,
        candidate_vector: None,
        error: Some("zero verification interrupted".into()),
    };
    saved.validate().unwrap();
}
