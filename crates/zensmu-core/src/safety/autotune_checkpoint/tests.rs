use super::*;
use crate::bench::autotune::{
    AutotuneAttempt, AutotuneOutcome, AutotunePhase, AutotuneReport, AutotuneRestoration,
};
use crate::bench::{CoreBenchResult, CoreBenchStatus};
use crate::hw::identity::HardwareContext;
use crate::hw::profiles::capabilities_for;
use crate::hw::topology::CpuTopology;
use crate::transport::DriverSysfsInfo;
use crate::types::Codename;
use serde_json::json;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::Barrier;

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

// A procfs page can skip a held lock while other fixtures acquire or release
// unrelated locks. Only affirmative observations may wait for a clearer snapshot.
fn see_held_lock(store: &AutotuneCheckpointStore) -> Result<bool> {
    for _ in 0..8 {
        if store.is_locked()? {
            return Ok(true);
        }
    }
    Ok(false)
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
    assert_eq!(permissions(&fs::metadata(&lock).unwrap()), LOCK_FILE_MODE);
    assert!(see_held_lock(&store).unwrap());
    assert!(matches!(store.try_lock(), Err(Error::LockFailed { reason, .. }) if reason.contains("another Auto Tune")));
    assert_eq!(store.load().unwrap(), None);

    owner.start(&mut checkpoint()).unwrap();
    assert!(owner.discard().unwrap());
    assert!(!owner.discard().unwrap());
    assert!(see_held_lock(&store).unwrap());
    drop(owner);
    assert!(!store.is_locked().unwrap());
    let _replacement = store.try_lock().unwrap();
    assert_eq!(fs::metadata(&lock).unwrap().ino(), inode);
}

#[test]
fn autotune_legacy_shared_lock_is_visible_and_hardened_without_replacing_it() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path().join("autotune");
    DirBuilder::new().mode(DIRECTORY_MODE).create(&dir).unwrap();
    let store = AutotuneCheckpointStore::new(&dir);
    let lock = dir.join(LOCK_FILE);
    fs::write(&lock, []).unwrap();
    fs::set_permissions(&lock, fs::Permissions::from_mode(PUBLIC_FILE_MODE)).unwrap();
    let legacy_reader = File::open(&lock).unwrap();
    let inode = legacy_reader.metadata().unwrap().ino();
    // SAFETY: The descriptor stays open until the legacy reader is released.
    assert_eq!(unsafe { libc::flock(legacy_reader.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) }, 0);

    assert!(see_held_lock(&store).unwrap(), "a legacy shared holder blocks a writer");
    assert!(matches!(store.try_lock(), Err(Error::LockFailed { .. })));
    let migrated = legacy_reader.metadata().unwrap();
    assert_eq!(permissions(&migrated), LOCK_FILE_MODE);
    assert_eq!(fs::metadata(&lock).unwrap().ino(), inode);
    assert!(see_held_lock(&store).unwrap(), "chmod did not revoke the legacy holder");
    drop(legacy_reader);

    assert!(!store.is_locked().unwrap());
    let _owner = store.try_lock().unwrap();
    assert_eq!(fs::metadata(&lock).unwrap().ino(), inode);
}

#[test]
fn autotune_lock_status_matches_only_active_flocks_on_the_same_device_and_inode() {
    let key = (0x1a, 0xf2, 4201);
    let unrelated = b"1: FLOCK ADVISORY WRITE 12 00:f2:4201 0 EOF\n\
        2: FLOCK ADVISORY READ 13 1a:0f:4201 0 EOF\n\
        3: FLOCK ADVISORY WRITE 14 1a:f2:4202 0 EOF\n\
        4: -> FLOCK ADVISORY WRITE 15 1a:f2:4201 0 EOF\n\
        5: POSIX ADVISORY WRITE 16 1a:f2:4201 0 EOF\n";
    assert!(matches!(active_flock(unrelated.as_slice(), key).unwrap(), LockObservation::NotSeen { .. }));
    for own_lock in [
        b"6: FLOCK ADVISORY WRITE 17 1a:f2:4201 0 EOF\n".as_slice(),
        b"6: FLOCK ADVISORY READ 17 1A:F2:4201 0 EOF\n".as_slice(),
    ] {
        assert!(matches!(
            active_flock(unrelated.as_slice().chain(own_lock), key).unwrap(),
            LockObservation::Held,
        ));
    }
    for malformed in [
        b"6: FLOCK ADVISORY UNKNOWN 17 1a:f2:4201 0 EOF\n".as_slice(),
        b"6: FLOCK ADVISORY WRITE 17 1a:f2:??? 0 EOF\n".as_slice(),
        b"6: FLOCK ADVISORY WRITE ??? 1a:f2:4201 0 EOF\n".as_slice(),
    ] {
        let error = active_flock(unrelated.as_slice().chain(malformed), key).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
    }
}

#[test]
fn autotune_lock_status_reobserves_a_negative_multi_page_scan() {
    let key = (0x1a, 0xf2, 4201);
    let first_page = b"1: FLOCK ADVISORY WRITE 12 00:f2:4201 0 EOF\n";
    let missing = b"1: FLOCK ADVISORY WRITE 12 00:f2:4201 0 EOF\n\
        2: FLOCK ADVISORY READ 13 1a:0f:4201 0 EOF\n";
    let held = b"1: FLOCK ADVISORY WRITE 17 1a:f2:4201 0 EOF\n";
    let malformed = b"1: FLOCK ADVISORY WRITE 17 1a:f2:??? 0 EOF\n";
    let page_size = 64;

    let mut observations = [missing.as_slice(), held.as_slice()].into_iter();
    assert!(observe_flock(|| Ok(observations.next().unwrap()), key, page_size).unwrap());
    let mut observations = [first_page.as_slice(), held.as_slice()].into_iter();
    assert!(!observe_flock(|| Ok(observations.next().unwrap()), key, page_size).unwrap());
    let mut observations = [missing.as_slice(), malformed.as_slice()].into_iter();
    let error = observe_flock(|| Ok(observations.next().unwrap()), key, page_size).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
}

fn lock_test_command(name: &str, fixture: &str, directory: &Path) -> Command {
    let (_, module) = module_path!().split_once("::").unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.arg("--exact")
        .arg(format!("{module}::{name}"))
        .arg("--nocapture")
        .env(fixture, directory);
    command
}

#[test]
fn autotune_parallel_status_does_not_contend_with_exclusive_owner() {
    const FIXTURE: &str = "ZENSMU_AUTOTUNE_PARALLEL_STATUS_TEST_DIR";
    const CHECKED: &str = "fixtures: parallel recovery status checked";
    let Some(dir) = std::env::var_os(FIXTURE) else {
        let fixture = tempfile::tempdir().unwrap();
        let dir = fixture.path().join("autotune");
        // Open test locks only after exec. Sibling tests in the parent may
        // spawn children that briefly inherit its open lock descriptions.
        let output = lock_test_command(
            "autotune_parallel_status_does_not_contend_with_exclusive_owner", FIXTURE, &dir,
        ).output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains(CHECKED),
            "parallel status subprocess exited with {}:\n{stdout}\n{}",
            output.status, String::from_utf8_lossy(&output.stderr),
        );
        return;
    };
    let store = AutotuneCheckpointStore::new(PathBuf::from(dir));
    drop(store.try_lock().unwrap());

    let start = Barrier::new(3);
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                start.wait();
                for _ in 0..256 {
                    store.is_locked().unwrap();
                    std::thread::yield_now();
                }
            });
        }
        start.wait();
        for _ in 0..256 {
            let owner = store.try_lock().expect("status readers must never block an owner");
            std::thread::yield_now();
            drop(owner);
        }
    });
    println!("{CHECKED}");
}

#[test]
fn autotune_discovery_reports_inaccessible_ancestor_without_opening_it_up() {
    let fixture = tempfile::tempdir().unwrap();
    let parent = fixture.path().join("zensmu");
    let mut store = AutotuneCheckpointStore::new(parent.join("autotune"));
    if store.uid == 0 {
        return; // This test needs the kernel to enforce directory permissions.
    }
    store.system = true;
    fs::create_dir(&parent).unwrap();
    let set_parent_mode = |mode| {
        fs::set_permissions(&parent, fs::Permissions::from_mode(mode)).unwrap();
    };
    set_parent_mode(0o700);
    store.try_lock().unwrap().start(&mut checkpoint()).unwrap();
    assert_eq!(permissions(&fs::metadata(&parent).unwrap()), 0o700);
    set_parent_mode(0o000);
    let journal = store.load();
    let status = store.is_locked();
    set_parent_mode(0o700);

    for error in [journal.unwrap_err(), status.unwrap_err()] {
        let text = error.to_string();
        assert!(matches!(error, Error::Io { path, source }
            if Path::new(&path) == parent && source.kind() == ErrorKind::PermissionDenied));
        assert!(text.contains("sudo zensmu autotune --recovery-status"));
    }
    assert!(store.load().unwrap().is_some(), "inaccessible did not mean missing");
}

#[test]
fn autotune_process_death_releases_lock() {
    const FIXTURE: &str = "ZENSMU_AUTOTUNE_CHECKPOINT_LOCK_CHILD_TEST_DIR";
    const HELD: &str = "fixtures: exclusive recovery lock acquired";
    if let Some(dir) = std::env::var_os(FIXTURE) {
        // SAFETY: The isolated subprocess tests fd mode under a restrictive umask.
        unsafe { libc::umask(0o777) };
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
    DirBuilder::new().mode(DIRECTORY_MODE).create(&dir).unwrap();
    assert!(!store.is_locked().unwrap());
    assert!(fs::read_dir(&dir).unwrap().next().is_none());
    let mut child = lock_test_command("autotune_process_death_releases_lock", FIXTURE, &dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn().unwrap();

    let held = BufReader::new(child.stdout.take().unwrap()).lines()
        .any(|line| line.is_ok_and(|line| line.contains(HELD)));
    let lock_status = see_held_lock(&store);
    let lock_mode = fs::metadata(dir.join(LOCK_FILE)).map(|metadata| permissions(&metadata));
    let competitor = store.try_lock();
    let kill = child.kill();
    let status = child.wait().unwrap();
    assert!(held, "subprocess did not acquire the fixture lock");
    assert!(lock_status.unwrap());
    assert_eq!(lock_mode.unwrap(), LOCK_FILE_MODE);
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
fn autotune_committed_interruptions_are_append_only_even_across_boots() {
    let fixture = tempfile::tempdir().unwrap();
    let store = AutotuneCheckpointStore::new(fixture.path().join("autotune"));
    let owner = store.try_lock().unwrap();
    let mut saved = checkpoint();
    owner.start(&mut saved).unwrap();
    saved.cores[0].deepest_passed = Some(-15);
    for (first_fail, candidate) in [(None, -20), (Some(-20), -17)] {
        saved.revision += 1;
        saved.cursor = AutotuneCursor::ProbeArmed { core_index: 0, last_pass: -15, first_fail, candidate };
        owner.commit(&saved).unwrap();
        saved.revision += 1;
        saved.cursor = AutotuneCursor::SearchReady { core_index: 0, last_pass: -15, first_fail: Some(candidate) };
        saved.interruptions.push(AutotuneInterruption::Probe { core_index: 0, candidate });
        owner.commit(&saved).unwrap();
    }
    drop(owner);
    let owner = store.try_lock().unwrap();
    assert_eq!(owner.load().unwrap(), Some(saved.clone()));

    for boot in ["boot-a", "boot-b"] {
        let mut base = saved.clone();
        base.revision += 1;
        base.boot_id = boot.into();
        let mut remove = base.clone();
        remove.interruptions.clear();
        remove.cursor = AutotuneCursor::ProbeArmed {
            core_index: 0, last_pass: -15, first_fail: None, candidate: -20,
        };
        remove.validate().unwrap(); // Looks valid in isolation and retries a lost probe.
        let mut replace = base.clone();
        replace.interruptions[0] = AutotuneInterruption::Probe { core_index: 0, candidate: -21 };
        replace.validate().unwrap();
        let mut reorder = base;
        reorder.interruptions.swap(0, 1);
        for rewrite in [remove, replace, reorder] {
            let error = owner.commit(&rewrite).unwrap_err();
            assert!(error.to_string().contains("cannot rewrite the Auto Tune interruption history"));
            assert_eq!(store.load().unwrap().as_ref(), Some(&saved));
        }
    }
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
    let error = store.is_locked().unwrap_err().to_string();
    assert!(error.contains("untrusted Auto Tune storage"));
    assert!(!error.contains("sudo"));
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
    let fixture = tempfile::tempdir().unwrap();
    let store = AutotuneCheckpointStore::new(fixture.path().join("autotune"));
    let owner = store.try_lock().unwrap();
    let mut saved = checkpoint();
    owner.start(&mut saved).unwrap();
    saved.revision += 1;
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
    saved.attempts = saved.identity.targets.iter().map(|&(core_index, logical_cpu)| AutotuneAttempt {
        phase: AutotunePhase::Verify,
        core_index,
        logical_cpu,
        co: verified[&core_index],
        result: Some(CoreBenchResult {
            pass: 1,
            core_index,
            logical_cpu,
            status: CoreBenchStatus::Passed,
            duration_secs: 4.0,
            iterations: 1,
            peak_freq_mhz: None,
            peak_temp_c: None,
            peak_power_w: None,
            min_voltage_v: None,
            max_voltage_v: None,
            mce_delta_corrected: 0,
            mce_delta_uncorrected: 0,
            new_mce_lines: Vec::new(),
            error: None,
        }),
        dmesg_readable: Some(true),
    }).collect();

    let mut report = AutotuneReport {
        outcome: AutotuneOutcome::Completed,
        attempts: saved.attempts.clone(),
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
    owner.commit(&saved).unwrap();
    assert_eq!(store.load().unwrap().as_ref(), Some(&saved));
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
