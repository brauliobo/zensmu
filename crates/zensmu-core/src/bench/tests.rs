use super::mce::read_mce_sysfs_counters;
use super::workload::{run_workload_batch, CACHE_BUFFER_WORDS};
use super::*;

#[test]
fn decode_mce_lines_explains_umc_cpu0_polling_and_core_ex_errors() {
    let lines = vec![
        "mce: [Hardware Error]: CPU 0: Machine Check: 0 Bank 15: 9c20400000000118".to_string(),
        "mce: [Hardware Error]: TSC 0 ADDR 12345600 IPID 0000009600150f00".to_string(),
        "mce: [Hardware Error]: CPU 4: Machine Check: 0 Bank 5: bea0000000000108".to_string(),
    ];
    let decoded = decode_mce_lines(&lines);
    assert_eq!(decoded.len(), 2);

    assert_eq!(decoded[0].bank, Some(15));
    assert_eq!(decoded[0].reporting_cpu, Some(0));
    assert!(decoded[0].subsystem.contains("UMC"));
    assert!(decoded[0].cpu0_polling_note);
    assert!(decoded[0].summary_line().contains("polling CPU"));

    assert_eq!(decoded[1].bank, Some(5));
    assert_eq!(decoded[1].reporting_cpu, Some(4));
    assert!(decoded[1].subsystem.contains("EX"));
    assert!(!decoded[1].cpu0_polling_note);
    assert!(decoded[1].severity.contains("Uncorrected"));
}
use crate::hw::profiles::capabilities_for;
use crate::hw::topology::CpuTopology;
use crate::transport::mock::MockTransport;
use crate::transport::SmuTransport;
use crate::types::{Codename, CoreInfo};
use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Return the first Linux logical CPU allowed for the current process so
/// affinity tests succeed even inside constrained cgroups/taskset runners.
#[cfg(target_os = "linux")]
fn first_allowed_logical_cpu() -> u32 {
    // SAFETY: `cpu_set_t` is zero-initialized and populated by `sched_getaffinity`
    // for the calling thread (`pid = 0`), then queried for indices `< CPU_SETSIZE`.
    unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        if libc::sched_getaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &mut set) == 0 {
            let max_cpus = usize::try_from(libc::CPU_SETSIZE).unwrap_or(1024);
            for cpu in 0..max_cpus {
                if libc::CPU_ISSET(cpu, &set) {
                    return cpu as u32;
                }
            }
        }
    }
    0
}

#[cfg(not(target_os = "linux"))]
fn first_allowed_logical_cpu() -> u32 {
    0
}

fn mock_hw_9700x(transport: &MockTransport, first_cpu: u32) -> HardwareContext {
    let driver = transport.read_info().unwrap();
    let mut topology = CpuTopology::synthetic(1, 8, 2);
    if let Some(c0) = topology.cores.first_mut() {
        c0.linux_cpus = vec![first_cpu];
    }
    HardwareContext {
        driver,
        codename: Codename::GraniteRidge,
        cpuid: None,
        topology,
        capabilities: capabilities_for(Codename::GraniteRidge).unwrap(),
    }
}

#[test]
fn extract_mce_lines_filters_relevant_kernel_messages() {
    let log = "\
[Thu Nov 26 20:10:01 2026] usb 1-2: device descriptor read/64, error -71
[Thu Nov 26 20:10:05 2026] mce: [Hardware Error]: CPU 3: Machine Check: 0 Bank 5: bea0000000000108
[Thu Nov 26 20:10:05 2026] [Hardware Error]: TSC 0 ADDR 1ffff8123456 MISC d012000100000000
[Thu Nov 26 20:10:06 2026] WHEA: Corrected hardware error on processor core 3
[Thu Nov 26 20:10:07 2026] ext4-fs error (device nvme0n1p2): benign test line
[Thu Nov 26 20:10:08 2026] Machine check events logged
";
    let lines = extract_mce_lines(log);
    assert_eq!(lines.len(), 4);
    assert!(lines[0].contains("mce:"));
    assert!(lines[1].contains("[Hardware Error]"));
    assert!(lines[2].contains("WHEA:"));
    assert!(lines[3].contains("Machine check events logged"));
}

#[test]
fn diff_mce_lines_handles_appends_duplicates_and_sliding_windows() {
    let empty: Vec<String> = Vec::new();
    let a = vec!["mce: err 1".to_string(), "mce: err 2".to_string()];
    assert_eq!(diff_mce_lines(&empty, &a), a);
    assert!(diff_mce_lines(&a, &empty).is_empty());
    assert!(diff_mce_lines(&a, &a).is_empty());

    // Normal append including a duplicate of the previous line
    let b = vec![
        "mce: err 1".to_string(),
        "mce: err 2".to_string(),
        "mce: err 2".to_string(),
        "mce: err 3".to_string(),
    ];
    assert_eq!(
        diff_mce_lines(&a, &b),
        vec!["mce: err 2".to_string(), "mce: err 3".to_string()]
    );

    // Sliding ring-buffer window (oldest line rotated out, 1 new line added)
    let rotated = vec![
        "mce: err 2".to_string(),
        "mce: err 2".to_string(),
        "mce: err 3".to_string(),
        "mce: err 4".to_string(),
    ];
    assert_eq!(diff_mce_lines(&b, &rotated), vec!["mce: err 4".to_string()]);

    // Completely disjoint
    let disjoint = vec!["mce: brand new".to_string()];
    assert_eq!(diff_mce_lines(&a, &disjoint), disjoint);
}

#[test]
fn mce_sysfs_reader_sums_machinecheck_error_counts_and_edac() {
    let dir = tempfile::tempdir().unwrap();
    let mc_root = dir.path().join("machinecheck");
    let edac_root = dir.path().join("edac_mc");

    // AMD Zen machinecheck hierarchy: bank0 is a config mask and must be ignored
    let mc0 = mc_root.join("machinecheck0");
    fs::create_dir_all(mc0.join("execution_unit/execution_unit")).unwrap();
    fs::create_dir_all(mc0.join("l2_cache/l2_cache")).unwrap();
    fs::create_dir_all(mc0.join("power")).unwrap();
    fs::write(mc0.join("bank0"), "0xffffffffffffffff\n").unwrap();
    fs::write(mc0.join("execution_unit/execution_unit/error_count"), "2\n").unwrap();
    fs::write(mc0.join("l2_cache/l2_cache/error_count"), "0x3\n").unwrap();

    let edac_mc0 = edac_root.join("mc0");
    fs::create_dir_all(&edac_mc0).unwrap();
    fs::write(edac_mc0.join("ce_count"), "4\n").unwrap();
    fs::write(edac_mc0.join("ue_count"), "1\n").unwrap();

    let (ce, ue) = read_mce_sysfs_counters(&mc_root, &edac_root);
    assert_eq!(ce, 2 + 3 + 4);
    assert_eq!(ue, 1);
}

#[test]
fn all_five_workloads_pass_deterministic_self_check() {
    let mut cache_buf = vec![0u64; CACHE_BUFFER_WORDS];
    for workload in [
        BenchWorkload::Mixed,
        BenchWorkload::Integer,
        BenchWorkload::FloatingPoint,
        BenchWorkload::Cache,
        BenchWorkload::Memory,
        BenchWorkload::Transient,
    ] {
        for batch in 0..3u64 {
            let res = run_workload_batch(workload, &mut cache_buf, batch);
            assert!(
                res.is_ok(),
                "workload {workload} failed deterministic self-check on batch {batch}: {res:?}"
            );
        }
    }
}

#[test]
fn validate_bench_config_checks_bounds_and_core_resolution() {
    let transport = MockTransport::granite_ridge_9700x();
    let hw = mock_hw_9700x(&transport, 0);

    // Default config expands empty `cores` to all 8 physical cores
    let all = validate_bench_config(&BenchConfig::default(), &hw).unwrap();
    assert_eq!(all.len(), 8);
    assert_eq!(all[0], (0, 0));
    assert_eq!(all[7], (7, 7));

    // Explicit subset deduplicates while preserving order
    let subset_cfg = BenchConfig {
        cores: vec![3, 1, 3, 5],
        ..BenchConfig::default()
    };
    let subset = validate_bench_config(&subset_cfg, &hw).unwrap();
    assert_eq!(subset, vec![(3, 3), (1, 1), (5, 5)]);

    // Invalid core index
    let bad_core = BenchConfig {
        cores: vec![99],
        ..BenchConfig::default()
    };
    assert!(matches!(
        validate_bench_config(&bad_core, &hw),
        Err(Error::InvalidInput(_))
    ));

    // Out-of-bounds duration, passes, and sample interval
    for bad_cfg in [
        BenchConfig {
            duration_per_core_secs: 0,
            ..BenchConfig::default()
        },
        BenchConfig {
            duration_per_core_secs: 3601,
            ..BenchConfig::default()
        },
        BenchConfig {
            passes: 0,
            ..BenchConfig::default()
        },
        BenchConfig {
            passes: 101,
            ..BenchConfig::default()
        },
        BenchConfig {
            sample_interval_ms: 50,
            ..BenchConfig::default()
        },
    ] {
        assert!(matches!(
            validate_bench_config(&bad_cfg, &hw),
            Err(Error::OutOfBounds { .. })
        ));
    }

    // Core with no mapped logical CPU is rejected
    let mut broken_hw = hw.clone();
    broken_hw.topology.cores[0] = CoreInfo {
        index: 0,
        ccd: 0,
        ccx: 0,
        core_in_ccd: 0,
        linux_cpus: Vec::new(),
    };
    assert!(matches!(
        validate_bench_config(&BenchConfig::default(), &broken_hw),
        Err(Error::InvalidInput(_))
    ));
}

#[test]
fn workload_and_status_display_parse_and_serde_roundtrip() {
    assert_eq!(BenchWorkload::default(), BenchWorkload::Mixed);
    assert_eq!(BenchWorkload::Mixed.to_string(), "mixed");
    assert_eq!(BenchWorkload::Integer.to_string(), "integer");
    assert_eq!(BenchWorkload::FloatingPoint.to_string(), "floating-point");
    assert_eq!(BenchWorkload::Cache.to_string(), "cache");
    assert_eq!(BenchWorkload::Memory.to_string(), "memory");
    assert_eq!(BenchWorkload::Transient.to_string(), "transient");
    assert_eq!(BenchWorkload::parse("fft"), Some(BenchWorkload::Transient));
    assert_eq!(BenchWorkload::parse("avx2"), Some(BenchWorkload::Transient));

    assert_eq!(
        BenchWorkload::parse("FP"),
        Some(BenchWorkload::FloatingPoint)
    );
    assert_eq!(BenchWorkload::parse("int"), Some(BenchWorkload::Integer));
    assert_eq!(BenchWorkload::parse("cache"), Some(BenchWorkload::Cache));
    assert_eq!(BenchWorkload::parse("mem"), Some(BenchWorkload::Memory));
    assert_eq!(BenchWorkload::parse("dram"), Some(BenchWorkload::Memory));
    assert_eq!(BenchWorkload::parse("unknown"), None);

    let cfg = BenchConfig::default();
    let json = serde_json::to_string(&cfg).unwrap();
    let decoded: BenchConfig = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, cfg);
}

#[test]
fn run_core_cycler_one_second_mock_transport() {
    let transport = MockTransport::granite_ridge_9700x();
    let cpu = first_allowed_logical_cpu();
    let hw = mock_hw_9700x(&transport, cpu);

    let config = BenchConfig {
        cores: vec![0],
        duration_per_core_secs: 1,
        passes: 1,
        workload: BenchWorkload::Mixed,
        sample_interval_ms: 200,
        stop_on_error: true,
    };
    let stop_flag = Arc::new(AtomicBool::new(false));
    let mut progress_events = Vec::new();

    let report = run_core_cycler(&transport, &hw, &config, &stop_flag, |p| {
        progress_events.push(p.clone());
    })
    .unwrap();

    assert_eq!(report.codename, Codename::GraniteRidge.display_name());
    assert_eq!(report.workload, BenchWorkload::Mixed);
    assert_eq!(report.passes_completed, 1);
    assert!(!report.cancelled);
    assert_eq!(report.results.len(), 1);
    assert!(!progress_events.is_empty());
    assert!(
        progress_events[0].elapsed_secs >= 0.05,
        "expected initial progress sample to wait for worker pin + warmup, got {:.3}s",
        progress_events[0].elapsed_secs
    );

    let r = &report.results[0];
    assert_eq!(r.pass, 1);
    assert_eq!(r.core_index, 0);
    assert_eq!(r.logical_cpu, cpu);
    assert!(
        r.iterations > 0,
        "expected worker to complete stress batches"
    );
    assert!(r.duration_secs >= 0.9);
    assert_eq!(r.peak_temp_c, Some(54.2));
    assert_eq!(r.peak_power_w, Some(42.5));

    if r.status == CoreBenchStatus::Passed {
        assert!(report.passed);
        assert!(report.failed_cores.is_empty());
    }
}

#[test]
fn run_core_cycler_cancels_cleanly_via_stop_flag() {
    let transport = MockTransport::granite_ridge_9700x();
    let cpu = first_allowed_logical_cpu();
    let hw = mock_hw_9700x(&transport, cpu);

    let config = BenchConfig {
        cores: vec![0],
        duration_per_core_secs: 10,
        passes: 1,
        workload: BenchWorkload::Integer,
        sample_interval_ms: 100,
        stop_on_error: true,
    };
    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_from_cb = Arc::clone(&stop_flag);

    let report = run_core_cycler(&transport, &hw, &config, &stop_flag, |_| {
        stop_from_cb.store(true, Ordering::Relaxed);
    })
    .unwrap();

    assert!(report.cancelled);
    assert!(!report.passed);
    assert_eq!(report.passes_completed, 0);
    assert_eq!(report.results.len(), 1);
    assert_eq!(report.results[0].status, CoreBenchStatus::Cancelled);
    assert!(report.total_duration_secs < 2.0);
}

#[test]
fn run_core_cycler_separates_worker_panic_and_pin_failures_with_partial_report() {
    use super::runner::run_core_cycler_with_worker;
    use std::sync::atomic::AtomicU32;

    let transport = MockTransport::granite_ridge_9700x();
    let mut hw = mock_hw_9700x(&transport, 0);
    hw.topology = CpuTopology::synthetic(1, 2, 1);

    let config = BenchConfig {
        cores: vec![0, 1],
        duration_per_core_secs: 1,
        passes: 1,
        workload: BenchWorkload::Integer,
        sample_interval_ms: 100,
        stop_on_error: true,
    };

    // Case 1: core 0 completes, core 1 worker panics -> partial report + BenchWorkerFailure
    let panic_on_pin = Arc::new(AtomicU32::new(u32::MAX));
    let panic_ref = Arc::clone(&panic_on_pin);
    let stop_flag = Arc::new(AtomicBool::new(false));
    let (report, failure) = run_core_cycler_with_worker(
        &transport,
        &hw,
        &config,
        &stop_flag,
        |_| {},
        move |cpu| {
            panic_ref.store(cpu, Ordering::Release);
            Ok(())
        },
        move |_, _, _| {
            if panic_on_pin.load(Ordering::Acquire) == 1 {
                panic!("simulated worker panic");
            }
            Ok(1)
        },
    )
    .unwrap();
    assert!(!report.passed);
    assert_eq!(report.results.len(), 1);
    assert!(report.failed_cores.is_empty());
    assert!(failure.is_some_and(|f| f.core_index == 1 && f.error.to_string().contains("join")));

    // Case 2: pin error on second core preserves core 0 result and fails on core 1
    let stop_flag = Arc::new(AtomicBool::new(false));
    let (report, failure) = run_core_cycler_with_worker(
        &transport,
        &hw,
        &config,
        &stop_flag,
        |_| {},
        |cpu| {
            if cpu == 0 {
                Ok(())
            } else {
                Err(Error::InvalidInput("affinity denied".into()))
            }
        },
        |_, _, _| Ok(1),
    )
    .unwrap();
    assert!(!report.passed);
    assert_eq!(report.results.len(), 1);
    assert!(failure.is_some_and(|f| f.core_index == 1 && f.error.to_string().contains("pin")));
}

#[test]
fn run_memory_stress_validates_bounds_and_passes_one_second_mock_run() {
    let transport = MockTransport::granite_ridge_9700x();
    let cpu = first_allowed_logical_cpu();
    let hw = mock_hw_9700x(&transport, cpu);

    for bad in [
        MemoryTestConfig {
            duration_secs: 0,
            ..Default::default()
        },
        MemoryTestConfig {
            duration_secs: MAX_DURATION_PER_CORE_SECS + 1,
            ..Default::default()
        },
        MemoryTestConfig {
            threads: Some(0),
            ..Default::default()
        },
        MemoryTestConfig {
            threads: Some(513),
            ..Default::default()
        },
        MemoryTestConfig {
            sample_interval_ms: 50,
            ..Default::default()
        },
    ] {
        let stop = Arc::new(AtomicBool::new(false));
        assert!(matches!(
            run_memory_stress(&transport, &hw, &bad, &stop, |_| {}),
            Err(Error::OutOfBounds { .. })
        ));
    }

    let cfg = MemoryTestConfig {
        duration_secs: 1,
        threads: Some(2),
        sample_interval_ms: 200,
        memory_percent: None,
    };
    let stop = Arc::new(AtomicBool::new(false));
    let mut progress_seen = 0usize;
    let report = run_memory_stress(&transport, &hw, &cfg, &stop, |p| {
        progress_seen += 1;
        assert_eq!(p.threads, 2);
        assert!(p.total_buffer_mb >= 64);
    })
    .unwrap();

    assert!(progress_seen > 0);
    assert_eq!(report.threads, 2);
    assert!(report.total_buffer_mb >= 64);
    assert!(report.iterations > 0);
    assert!(report.bytes_verified_gb > 0.0);
    assert!(report.throughput_gb_s > 0.0);
    if report.status == CoreBenchStatus::Passed {
        assert!(report.passed);
        assert!(!report.cancelled);
    }
}

#[test]
fn decode_mce_handles_edac_mce_amd_colon_syntax_and_non_core_attribution() {
    use crate::bench::mce::{attribute_mce_errors, decode_mce_lines, MceCounters};

    let lines = vec![
        "[Hardware Error]: CPU:5 (19:21:0) MC5_STATUS[-|CE|MiscV|AddrV|-|-|SyndV|CECC|-|-|-]: 0x9c2040000000011b".to_string(),
        "[Hardware Error]: IPID: 0x000000b000000000, Syndrome: 0x000000005a000000".to_string(),
    ];
    let decoded = decode_mce_lines(&lines);
    assert_eq!(decoded.len(), 1);
    assert_eq!(decoded[0].reporting_cpu, Some(5));
    assert_eq!(decoded[0].bank, Some(5));
    assert!(!decoded[0].is_non_core);

    let fclk_lines = vec![
        "[Hardware Error]: CPU:0 (19:21:0) MC20_STATUS[-|CE|-|-|-|-|-|-|-|-]: 0x9c2040000000011b"
            .to_string(),
        "[Hardware Error]: IPID: 0x0000002e00150f00, Syndrome: 0x000000005a000000".to_string(),
    ];
    let fclk_decoded = decode_mce_lines(&fclk_lines);
    assert_eq!(fclk_decoded.len(), 1);
    assert!(fclk_decoded[0].is_non_core);
    assert!(fclk_decoded[0].cpu0_polling_note);

    let transport = MockTransport::granite_ridge_9700x();
    let mut hw = mock_hw_9700x(&transport, 0);
    hw.topology = CpuTopology::synthetic(1, 8, 2);
    for (i, core) in hw.topology.cores.iter_mut().enumerate() {
        core.linux_cpus = vec![i as u32, (i + 8) as u32];
    }

    // Core 5 MCE attributes strictly to core 5 (never C0).
    let before = MceCounters::default();
    let mut after = MceCounters {
        corrected_errors: 1,
        ..Default::default()
    };
    let attr_core = attribute_mce_errors(&hw, &before, &after, &lines);
    assert_eq!(
        attr_core.core_indices.iter().copied().collect::<Vec<_>>(),
        vec![5]
    );
    assert!(attr_core.uncore_events.is_empty());

    // FCLK/Data Fabric MCE polled on CPU 0 must NOT blame Core 0.
    let attr_fclk = attribute_mce_errors(&hw, &before, &after, &fclk_lines);
    assert!(attr_fclk.core_indices.is_empty());
    assert_eq!(attr_fclk.uncore_events.len(), 1);

    // Per-CPU sysfs core error on SMT sibling CPU 13 maps back to physical Core 5.
    after.per_cpu_core_errors.insert(13, 1);
    let attr_sysfs = attribute_mce_errors(&hw, &before, &after, &[]);
    assert_eq!(
        attr_sysfs.core_indices.iter().copied().collect::<Vec<_>>(),
        vec![5]
    );
}

#[test]
fn memory_buffer_words_and_non_power_of_two_batch_work_accurately() {
    use crate::bench::workload::{
        memory_buffer_words_with_avail, parse_available_memory_bytes, run_workload_batch,
    };

    let meminfo =
        "MemTotal:       32768000 kB\nMemFree:         8000000 kB\nMemAvailable:   24576000 kB\n";
    let avail = parse_available_memory_bytes(meminfo).unwrap();
    assert_eq!(avail, 24_576_000 * 1024);

    // 20% of ~24 GiB across 16 threads ≈ 300 MiB/thread.
    let words = memory_buffer_words_with_avail(16, Some(20), Some(avail));
    let mib_per_worker = (words * 8) / (1024 * 1024);
    assert!((295..=305).contains(&mib_per_worker));

    // Non-power-of-2 buffer (6 MiB = 786_432 u64 words) passes bit-exact verification.
    let mut buf = vec![0u64; 6 * 1024 * 1024 / 8];
    assert!(run_workload_batch(BenchWorkload::Memory, &mut buf, 0).is_ok());
    assert!(run_workload_batch(BenchWorkload::Memory, &mut buf, 1).is_ok());
}
