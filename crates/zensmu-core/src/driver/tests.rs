use super::*;
use std::fs;

fn dkms_output(ok: bool, stdout: &str) -> std::process::Output {
    use std::os::unix::process::ExitStatusExt;
    std::process::Output {
        status: std::process::ExitStatus::from_raw(if ok { 0 } else { 1 << 8 }),
        stdout: stdout.as_bytes().to_vec(),
        stderr: if ok {
            Vec::new()
        } else {
            b"mock failure".to_vec()
        },
    }
}

#[test]
fn dkms_build_failure_does_not_replace_or_unload_the_previous_module() {
    let mut commands = Vec::new();
    let result = dkms::replace_dkms_version(
        "new",
        Some("old"),
        "kernel-new",
        true,
        |bin, args| {
            commands.push(format!("{bin} {}", args.join(" ")));
            Ok(dkms_output(false, ""))
        },
        || panic!("a failed build must never reach activation"),
    );
    assert!(result.unwrap_err().to_string().contains("dkms build"));
    assert_eq!(commands, ["dkms build -m ryzen_smu -v new -k kernel-new"]);
}

#[test]
fn replacing_an_untracked_working_module_requires_a_known_fallback() {
    let status = "ryzen_smu/old, kernel-old, x86_64: installed\n";
    assert!(dkms::previous_for_replacement(true, Some(status), "kernel-new").is_err());
    assert_eq!(
        dkms::previous_for_replacement(true, Some(status), "kernel-old").unwrap(),
        Some("old"),
    );
    assert_eq!(
        dkms::previous_for_replacement(false, None, "kernel-new").unwrap(),
        None
    );
}

#[test]
fn cleanup_never_removes_candidates_installed_on_another_kernel() {
    let fixture = tempfile::tempdir().unwrap();
    let candidate = fixture.path().join("candidate");
    fs::create_dir(&candidate).unwrap();
    let result = dkms::discard_unused_candidate("candidate", &candidate, |_, args| {
        assert_eq!(args[0], "status");
        Ok(dkms_output(
            true,
            "ryzen_smu/candidate, other-kernel, x86_64: installed\n",
        ))
    });
    assert!(result.unwrap_err().to_string().contains("still installed"));
    assert!(candidate.is_dir());
}

#[test]
fn driver_staging_directory_is_private() {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    let preferred = std::env::temp_dir();
    let parent =
        cmd::select_temp_parent(&preferred, Path::new("/tmp"), unsafe { libc::geteuid() }).unwrap();
    let staging = cmd::make_temp_dir("zensmu-test").unwrap();
    let path = staging.path().to_owned();
    let mode = fs::metadata(&path).unwrap().permissions().mode();
    drop(staging);
    assert_eq!(path.parent(), Some(parent));
    assert_eq!(mode & 0o777, 0o700);
    assert!(!path.exists());
}

#[test]
fn temporary_parent_requires_trusted_ancestors_and_fallback() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    // tempfile and create_dir apply the umask, and e.g. Ubuntu gives regular users umask 0002,
    // which makes these directories group-writable and therefore untrusted. Create the fixture
    // private from the start so nobody else can touch its contents, and set the subdirectory
    // modes so the test doesn't depend on the umask.
    let fixture = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")
        .unwrap();
    let parent = fixture.path().join("parent with spaces");
    let fallback = fixture.path().join("fallback");
    let link = fixture.path().join("link");
    let uid = unsafe { libc::geteuid() };
    fs::create_dir(&parent).unwrap();
    fs::create_dir(&fallback).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&fallback, fs::Permissions::from_mode(0o755)).unwrap();
    symlink(fixture.path(), &link).unwrap();
    assert_eq!(
        cmd::select_temp_parent(&parent, &fallback, uid).unwrap(),
        parent,
    );
    assert_eq!(
        cmd::select_temp_parent(&link.join(parent.file_name().unwrap()), &fallback, uid).unwrap(),
        fallback,
    );
    fs::set_permissions(fixture.path(), fs::Permissions::from_mode(0o777)).unwrap();
    assert!(cmd::select_temp_parent(&parent, &fallback, uid).is_err());
    fs::set_permissions(fixture.path(), fs::Permissions::from_mode(0o1700)).unwrap();
}

#[test]
fn dkms_rolls_back_to_the_installed_version_for_the_affected_kernel() {
    let modules = concat!(
        "ryzen_smu/other, kernel-old, x86_64: installed\n",
        "ryzen_smu/candidate, kernel-new, x86_64: built\n",
        "ryzen_smu/old, kernel-new, x86_64: installed (Original modules exist)\n",
    );
    let previous = dkms::installed_version_for_kernel(modules, "kernel-new");
    assert_eq!(previous, Some("old"));
    let commands = std::cell::RefCell::new(Vec::new());
    let mut load_attempts = 0;
    let result = dkms::replace_dkms_version(
        "candidate",
        previous,
        "kernel-new",
        true,
        |bin, args| {
            commands
                .borrow_mut()
                .push(format!("{bin} {}", args.join(" ")));
            let status = "ryzen_smu/candidate, kernel-new, x86_64: installed\n";
            Ok(dkms_output(
                true,
                if args[0] == "status" { status } else { "" },
            ))
        },
        || {
            load_attempts += 1;
            commands.borrow_mut().push("activate".to_string());
            if load_attempts == 1 {
                Err(crate::Error::InvalidInput("candidate did not start".into()))
            } else {
                Ok(())
            }
        },
    );
    let message = result.unwrap_err().to_string();
    assert!(message.contains("candidate did not start"), "{message}");
    assert!(
        message.contains("preserved previous ryzen_smu/old"),
        "{message}"
    );
    assert_eq!(
        commands.into_inner(),
        [
            "dkms build -m ryzen_smu -v candidate -k kernel-new",
            "dkms install -m ryzen_smu -v candidate -k kernel-new --force",
            "modprobe -r ryzen_smu",
            "activate",
            "dkms status -m ryzen_smu -k kernel-new",
            "modprobe -r ryzen_smu",
            "dkms install -m ryzen_smu -v old -k kernel-new --force",
            "activate",
        ]
    );
}

#[test]
fn release_install_requires_the_dkms_checksum_asset() {
    let json = r#"{"assets":[
        {"name":"ryzen-smu-dkms_0.2.1_all.deb","browser_download_url":"https://example.invalid/driver.deb"},
        {"name":"SHA256SUMS.txt","browser_download_url":"https://example.invalid/other-sums"}
    ]}"#;
    let error = select_release_assets(json, ".deb").unwrap_err();
    assert!(error.to_string().contains(RYZEN_SMU_CHECKSUMS_ASSET));
}

#[test]
fn parses_major_linux_distros_from_os_release() {
    let (fam, name) = parse_os_release(
        "NAME=\"CachyOS Linux\"\nID=cachyos\nID_LIKE=arch\nPRETTY_NAME=\"CachyOS\"\n",
    );
    assert_eq!(fam, DistroFamily::Arch);
    assert_eq!(name, "CachyOS");

    let (fam, name) =
        parse_os_release("ID=ubuntu\nID_LIKE=debian\nPRETTY_NAME=\"Ubuntu 24.04.1 LTS\"\n");
    assert_eq!(fam, DistroFamily::Debian);
    assert_eq!(name, "Ubuntu 24.04.1 LTS");

    let (fam, _) = parse_os_release("ID=fedora\nPRETTY_NAME=\"Fedora Linux 41\"\n");
    assert_eq!(fam, DistroFamily::Fedora);

    let (fam, _) = parse_os_release(
        "ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\"\nPRETTY_NAME=\"openSUSE Tumbleweed\"\n",
    );
    assert_eq!(fam, DistroFamily::OpenSuse);

    let (fam, _) = parse_os_release("ID=nixos\nPRETTY_NAME=\"NixOS 25.05\"\n");
    assert_eq!(fam, DistroFamily::Other);
}

#[test]
fn selects_deb_and_rpm_assets_from_release_json() {
    let json = r#"{
        "tag_name": "v0.2.1",
        "assets": [
            {"name": "zensmu_0.2.1_amd64.deb", "browser_download_url": "https://example.invalid/zensmu.deb"},
            {"name": "ryzen-smu-dkms_0.1.7.r191.gd298366_all.deb", "browser_download_url": "https://example.invalid/ryzen-smu-dkms.deb"},
            {"name": "ryzen-smu-dkms-0.1.7.r191.gd298366-1.noarch.rpm", "browser_download_url": "https://example.invalid/ryzen-smu-dkms.rpm"},
            {"name": "ryzen-smu-dkms.SHA256SUMS.txt", "browser_download_url": "https://example.invalid/sums.txt"}
        ]
    }"#;

    let (deb, sums) = select_release_assets(json, ".deb").unwrap();
    assert_eq!(deb, "https://example.invalid/ryzen-smu-dkms.deb");
    assert_eq!(sums, "https://example.invalid/sums.txt");

    let (rpm, sums) = select_release_assets(json, ".rpm").unwrap();
    assert_eq!(rpm, "https://example.invalid/ryzen-smu-dkms.rpm");
    assert_eq!(sums, "https://example.invalid/sums.txt");
}

#[test]
fn parses_sha256sum_entries_accurately() {
    let h1 = "a".repeat(64);
    let h2 = "b".repeat(64);
    let txt =
        format!("{h1}  ryzen-smu-dkms_0.1.7_all.deb\n{h2} *ryzen-smu-dkms-0.1.7-1.noarch.rpm\n");
    assert_eq!(
        parse_sha256_for_filename(&txt, "ryzen-smu-dkms_0.1.7_all.deb").as_deref(),
        Some(h1.as_str())
    );
    assert_eq!(
        parse_sha256_for_filename(&txt, "ryzen-smu-dkms-0.1.7-1.noarch.rpm").as_deref(),
        Some(h2.as_str())
    );
    assert!(parse_sha256_for_filename(&txt, "other.deb").is_none());
}

#[test]
fn recommended_command_adapts_to_driver_state_and_distro() {
    assert_eq!(
        recommended_driver_command(true, true, DistroFamily::Debian),
        "zensmu doctor"
    );
    assert_eq!(
        recommended_driver_command(false, true, DistroFamily::Debian),
        "sudo zensmu driver load"
    );
    for fam in [
        DistroFamily::Arch,
        DistroFamily::Debian,
        DistroFamily::Fedora,
        DistroFamily::OpenSuse,
        DistroFamily::Other,
    ] {
        assert_eq!(
            recommended_driver_command(false, false, fam),
            "sudo zensmu driver install"
        );
    }
}

#[test]
fn dkms_prereq_command_targets_distro_headers_and_pkgbase() {
    let (bin, args) =
        dkms_prereq_command(DistroFamily::Debian, "6.8.0-45-generic", None, false).unwrap();
    assert_eq!(bin, "apt-get");
    assert!(args.contains(&"dkms".to_string()));
    assert!(args.contains(&"linux-headers-6.8.0-45-generic".to_string()));
    assert!(!args.contains(&"git".to_string()));

    let (bin, args) =
        dkms_prereq_command(DistroFamily::Fedora, "6.12.5-200.fc41.x86_64", None, true).unwrap();
    assert_eq!(bin, "dnf");
    assert!(args.contains(&"kernel-devel-6.12.5-200.fc41.x86_64".to_string()));
    assert!(args.contains(&"git".to_string()));

    let (bin, args) = dkms_prereq_command(
        DistroFamily::Arch,
        "7.3.6-1-cachyos-bore",
        Some("linux-cachyos-bore"),
        false,
    )
    .unwrap();
    assert_eq!(bin, "pacman");
    assert!(args.contains(&"linux-cachyos-bore-headers".to_string()));
    assert!(args.contains(&"dkms".to_string()));

    let (bin, args) =
        dkms_prereq_command(DistroFamily::OpenSuse, "6.12.0-default", None, false).unwrap();
    assert_eq!(bin, "zypper");
    assert!(args.contains(&"kernel-default-devel".to_string()));

    assert!(dkms_prereq_command(DistroFamily::Other, "6.12.0", None, true).is_none());
}

#[test]
fn finds_only_zensmu_managed_dkms_trees_unless_all_requested() {
    let dir = tempfile::tempdir().unwrap();
    let ext = dir.path().join("ryzen_smu-191.d298366");
    let managed = dir.path().join("ryzen_smu-0.1.7.r191.gd298366");
    let other = dir.path().join("other_mod-1.0");
    fs::create_dir_all(&ext).unwrap();
    fs::create_dir_all(&managed).unwrap();
    fs::create_dir_all(&other).unwrap();
    fs::write(managed.join(ZENSMU_MANAGED_MARKER), "0.1.7.r191.gd298366\n").unwrap();

    let only_managed = find_managed_dkms_versions(dir.path());
    assert_eq!(only_managed.len(), 1);
    assert_eq!(only_managed[0].0, "0.1.7.r191.gd298366");

    let all = find_all_ryzen_smu_dkms_versions(dir.path());
    assert_eq!(all.len(), 2);
}

#[test]
fn renders_valid_dkms_conf() {
    let conf = render_dkms_conf("0.1.7.r191.gd298366");
    assert!(conf.contains("PACKAGE_NAME=\"ryzen_smu\""));
    assert!(conf.contains("PACKAGE_VERSION=\"0.1.7.r191.gd298366\""));
    assert!(conf.contains("BUILT_MODULE_NAME[0]=\"ryzen_smu\""));
    assert!(conf.contains("AUTOINSTALL=\"yes\""));
}

#[test]
fn parses_secure_boot_efivar_and_mokutil_output() {
    // 4-byte EFI attribute header + payload byte
    assert_eq!(
        parse_secure_boot_efivar(&[0x06, 0x00, 0x00, 0x00, 0x01]),
        Some(true)
    );
    assert_eq!(
        parse_secure_boot_efivar(&[0x06, 0x00, 0x00, 0x00, 0x00]),
        Some(false)
    );
    assert_eq!(
        parse_secure_boot_efivar(&[0x06, 0x00, 0x00, 0x00, 0x02]),
        None
    );
    assert_eq!(parse_secure_boot_efivar(&[0x06, 0x00, 0x00, 0x00]), None);
    assert_eq!(parse_secure_boot_efivar(&[]), None);

    assert_eq!(parse_mokutil_sb_state("SecureBoot enabled\n"), Some(true));
    assert_eq!(
        parse_mokutil_sb_state("SecureBoot disabled\nPlatform is in Setup Mode\n"),
        Some(false)
    );
    assert_eq!(
        parse_mokutil_sb_state("EFI variables are not supported on this system\n"),
        None
    );
}

#[test]
fn parses_kernel_lockdown_modes() {
    assert_eq!(
        parse_lockdown_mode("[none] integrity confidentiality\n").as_deref(),
        Some("none")
    );
    assert_eq!(
        parse_lockdown_mode("none [integrity] confidentiality\n").as_deref(),
        Some("integrity")
    );
    assert_eq!(
        parse_lockdown_mode("none integrity [confidentiality]").as_deref(),
        Some("confidentiality")
    );
    assert_eq!(parse_lockdown_mode("none integrity confidentiality"), None);
    assert_eq!(parse_lockdown_mode("[]"), None);
    assert_eq!(parse_lockdown_mode("[unclosed"), None);
    assert_eq!(parse_lockdown_mode(""), None);
}

#[test]
fn computes_blocks_unsigned_modules_and_remediation_hint() {
    let disabled = secure_boot_status_from(Some(false), Some("none".into()));
    assert!(!disabled.blocks_unsigned_modules);
    assert!(disabled.hint.is_none());

    let unknown = secure_boot_status_from(None, None);
    assert!(!unknown.blocks_unsigned_modules);
    assert!(unknown.hint.is_none());

    let sb_only = secure_boot_status_from(Some(true), Some("none".into()));
    assert!(sb_only.blocks_unsigned_modules);
    assert!(sb_only
        .hint
        .as_deref()
        .unwrap()
        .contains("mokutil --import"));

    let integrity_only = secure_boot_status_from(Some(false), Some("integrity".into()));
    assert!(integrity_only.blocks_unsigned_modules);
    assert!(integrity_only
        .hint
        .as_deref()
        .unwrap()
        .contains("integrity"));

    let confidentiality = secure_boot_status_from(None, Some("confidentiality".into()));
    assert!(confidentiality.blocks_unsigned_modules);
    assert!(confidentiality
        .hint
        .as_deref()
        .unwrap()
        .contains("confidentiality"));

    let both = secure_boot_status_from(Some(true), Some("integrity".into()));
    assert!(both.blocks_unsigned_modules);
    let hint = both.hint.as_deref().unwrap();
    assert!(hint.contains("Secure Boot"));
    assert!(hint.contains("integrity"));
    assert!(hint.contains("mokutil --import"));

    // Verify DriverStatus JSON backwards compatibility when `secure_boot` is omitted
    let legacy_json = r#"{
        "sysfs_path": "/sys/kernel/ryzen_smu_drv",
        "loaded": false,
        "module_installed": true,
        "dkms_installed": true,
        "autoload_configured": false,
        "kernel_release": "6.12.0",
        "distro_family": "fedora",
        "distro_name": "Fedora Linux 41",
        "summary": "not loaded",
        "recommended_command": "sudo zensmu driver load",
        "manual_commands": []
    }"#;
    let mut parsed: DriverStatus = serde_json::from_str(legacy_json).unwrap();
    assert_eq!(parsed.secure_boot, SecureBootStatus::default());
    assert!(!format_driver_remediation_hint(&parsed).contains("mokutil"));

    parsed.secure_boot = both;
    let rem = format_driver_remediation_hint(&parsed);
    assert!(rem.contains("Secure Boot"));
    assert!(rem.contains("mokutil --import"));
}

#[test]
fn dkms_installed_version_parses_dkms_2_8_and_3_x_formats() {
    let dkms_2_8 = concat!(
        "ryzen_smu, 0.2.1, 5.15.0-112-generic, x86_64: built\n",
        "ryzen_smu, 0.2.2, 5.15.0-112-generic, x86_64: installed\n",
    );
    assert_eq!(
        dkms::installed_version_for_kernel(dkms_2_8, "5.15.0-112-generic"),
        Some("0.2.2")
    );
    assert_eq!(
        dkms::previous_for_replacement(true, Some(dkms_2_8), "5.15.0-112-generic").unwrap(),
        Some("0.2.2")
    );

    let dkms_3_x = "ryzen_smu/0.2.2, 6.12.0-arch1, x86_64: installed (Original modules exist)\n";
    assert_eq!(
        dkms::installed_version_for_kernel(dkms_3_x, "6.12.0-arch1"),
        Some("0.2.2")
    );
}

#[test]
fn prune_unused_managed_versions_removes_stale_but_keeps_multi_kernel_and_external() {
    let fixture = tempfile::tempdir().unwrap();
    let usr_src = fixture.path();

    let active = usr_src.join("ryzen_smu-0.2.3");
    let stale = usr_src.join("ryzen_smu-0.2.1");
    let other_kernel = usr_src.join("ryzen_smu-0.2.2");
    let external = usr_src.join("ryzen_smu-external");
    for (dir, managed) in [
        (&active, true),
        (&stale, true),
        (&other_kernel, true),
        (&external, false),
    ] {
        fs::create_dir_all(dir).unwrap();
        if managed {
            fs::write(dir.join(ZENSMU_MANAGED_MARKER), "managed\n").unwrap();
        }
    }

    let mut commands = Vec::new();
    let pruned = dkms::prune_unused_managed_versions(usr_src, "0.2.3", |bin, args| {
        commands.push(format!("{bin} {}", args.join(" ")));
        if args[0] == "status" {
            let ver = args[4];
            let stdout = match ver {
                "0.2.1" => "ryzen_smu/0.2.1, 6.12.0, x86_64: built\n",
                "0.2.2" => "ryzen_smu, 0.2.2, 6.6.0-lts, x86_64: installed\n",
                _ => "",
            };
            Ok(dkms_output(true, stdout))
        } else {
            Ok(dkms_output(true, ""))
        }
    });

    assert_eq!(pruned, vec!["0.2.1".to_string()]);
    assert!(!stale.exists(), "stale managed version should be removed");
    assert!(active.is_dir(), "active version must remain");
    assert!(
        other_kernel.is_dir(),
        "version installed on another kernel must remain"
    );
    assert!(external.is_dir(), "unmanaged external version must remain");
    assert!(
        commands
            .iter()
            .any(|c| c == "dkms remove -m ryzen_smu -v 0.2.1 --all"),
        "{commands:?}"
    );
    assert!(
        !commands
            .iter()
            .any(|c| c.contains("0.2.2") && c.contains("remove")),
        "{commands:?}"
    );
}

#[test]
fn prune_unused_managed_versions_in_removes_entries_for_uninstalled_kernels() {
    let fixture = tempfile::tempdir().unwrap();
    let usr_src = fixture.path().join("usr_src");
    let modules_root = fixture.path().join("lib_modules");
    fs::create_dir_all(modules_root.join("7.4.0-2-cachyos")).unwrap();
    fs::create_dir_all(modules_root.join("6.18.68-1-cachyos-lts")).unwrap();

    let active = usr_src.join("ryzen_smu-0.4.2");
    let removed_kernel_old = usr_src.join("ryzen_smu-0.3.0");
    let active_lts_old = usr_src.join("ryzen_smu-0.3.2");
    for dir in [&active, &removed_kernel_old, &active_lts_old] {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(ZENSMU_MANAGED_MARKER), "managed\n").unwrap();
    }

    let pruned = dkms::prune_unused_managed_versions_in(
        &usr_src,
        "0.4.2",
        Some(&modules_root),
        |_, args| {
            if args[0] == "status" {
                let stdout = match args[4] {
                    // 7.3.5-2-cachyos is no longer in modules_root -> must be pruned!
                    "0.3.0" => "ryzen_smu/0.3.0, 7.3.5-2-cachyos, x86_64: installed\n",
                    // 6.18.68-1-cachyos-lts still exists in modules_root -> must be kept!
                    "0.3.2" => "ryzen_smu/0.3.2, 6.18.68-1-cachyos-lts, x86_64: installed\n",
                    _ => "",
                };
                Ok(dkms_output(true, stdout))
            } else {
                Ok(dkms_output(true, ""))
            }
        },
    );

    assert_eq!(pruned, vec!["0.3.0".to_string()]);
    assert!(!removed_kernel_old.exists());
    assert!(active.is_dir());
    assert!(active_lts_old.is_dir());
}

#[test]
fn pinned_driver_lockfile_is_well_formed() {
    let pinned = pinned_driver_release();
    assert_eq!(pinned.repo, RYZEN_SMU_GITHUB_REPO);
    assert!(!pinned.version.is_empty());
    assert_eq!(pinned.tag, format!("v{}", pinned.version));
    assert_eq!(pinned.commit.len(), 40);
    assert!(pinned.commit.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(pinned.src_sha256.len(), 64);
    assert!(pinned.src_sha256.chars().all(|c| c.is_ascii_hexdigit()));
}

#[test]
fn stage_dkms_tree_copies_all_headers_atomically_and_protects_external_trees() {
    let fixture = tempfile::tempdir().unwrap();
    let src = fixture.path().join("src_in");
    let usr_src = fixture.path().join("usr_src");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&usr_src).unwrap();

    // Include a new header (ryzen_smu_ioctl.h) and an unrelated file that should be skipped.
    fs::write(src.join("drv.c"), "int drv(void) { return 0; }\n").unwrap();
    fs::write(src.join("smu.c"), "int smu(void) { return 0; }\n").unwrap();
    fs::write(src.join("smu.h"), "#pragma once\n").unwrap();
    fs::write(src.join("ryzen_smu_ioctl.h"), "#pragma once\n").unwrap();
    fs::write(src.join("Makefile"), "VERSION := 0.3.0\n").unwrap();
    fs::write(src.join("LICENSE"), "GPL-2.0\n").unwrap();
    fs::write(src.join("README.md"), "ignored\n").unwrap();

    let staged = dkms::stage_dkms_tree_in(&usr_src, &src, "0.3.0").unwrap();
    assert_eq!(staged, usr_src.join("ryzen_smu-0.3.0"));
    for expected in [
        "drv.c",
        "smu.c",
        "smu.h",
        "ryzen_smu_ioctl.h",
        "Makefile",
        "LICENSE",
        "dkms.conf",
        ZENSMU_MANAGED_MARKER,
    ] {
        assert!(staged.join(expected).is_file(), "missing {expected}");
    }
    assert!(!staged.join("README.md").exists());
    let dkms_conf = fs::read_to_string(staged.join("dkms.conf")).unwrap();
    assert!(dkms_conf.contains("MAKE[0]=\"make TARGET=${kernelver}\""));

    // Re-staging an already-managed directory succeeds cleanly and leaves no temp dirs behind.
    fs::write(src.join("extra_header.h"), "#pragma once\n").unwrap();
    let restaged = dkms::stage_dkms_tree_in(&usr_src, &src, "0.3.0").unwrap();
    assert!(restaged.join("extra_header.h").is_file());
    let entries: Vec<_> = fs::read_dir(&usr_src)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(entries, vec!["ryzen_smu-0.3.0".to_string()]);

    // External (unmanaged) directory must never be overwritten.
    let external = usr_src.join("ryzen_smu-0.3.0-ext");
    fs::create_dir_all(&external).unwrap();
    fs::write(external.join("drv.c"), "external\n").unwrap();
    assert!(has_external_dkms_tree(&usr_src));
    let err = dkms::stage_dkms_tree_in(&usr_src, &src, "0.3.0-ext").unwrap_err();
    assert!(err.to_string().contains("managed outside zensmu"), "{err}");
    assert_eq!(
        fs::read_to_string(external.join("drv.c")).unwrap(),
        "external\n"
    );
}

#[test]
fn detects_native_vs_dkms_kernel_module_paths() {
    assert!(!is_native_kernel_module(None));
    assert!(!is_native_kernel_module(Some("")));
    assert!(!is_native_kernel_module(Some(
        "/lib/modules/6.12.0/updates/dkms/ryzen_smu.ko.zst"
    )));
    assert!(!is_native_kernel_module(Some(
        "/lib/modules/6.12.0/extra/ryzen_smu.ko"
    )));
    assert!(is_native_kernel_module(Some(
        "/lib/modules/7.3.6-cachyos/kernel/drivers/platform/x86/amd/ryzen_smu.ko.zst"
    )));
}

#[test]
fn thin_packaging_hooks_are_consistent_valid_shell_and_delegate_to_zensmu() {
    use std::process::Command;

    let arch_git = include_str!("../../../../packaging/arch/zensmu.install");
    let arch_bin = include_str!("../../../../packaging/arch/zensmu-bin/zensmu.install");
    let nfpm_post = include_str!("../../../../packaging/nfpm/postinstall.sh");
    let nfpm_pre = include_str!("../../../../packaging/nfpm/preremove.sh");
    let copr_spec = include_str!("../../../../packaging/copr/zensmu.spec");

    // Arch source and binary install hooks must stay identical (DRY).
    assert_eq!(arch_git, arch_bin);

    // All hooks delegate to `zensmu driver sync --hook` / `uninstall --hook`.
    for hook in [arch_git, nfpm_post, copr_spec] {
        assert!(hook.contains("driver sync --hook"));
    }
    for hook in [arch_git, nfpm_pre, copr_spec] {
        assert!(hook.contains("driver uninstall --hook"));
    }

    // Validate shell syntax for sh/bash hooks.
    let fixture = tempfile::tempdir().unwrap();
    for (name, shell, content) in [
        ("postinstall.sh", "/bin/sh", nfpm_post),
        ("preremove.sh", "/bin/sh", nfpm_pre),
        ("zensmu.install", "/bin/bash", arch_git),
    ] {
        let p = fixture.path().join(name);
        fs::write(&p, content).unwrap();
        let out = Command::new(shell)
            .args(["-n", &p.to_string_lossy()])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{name} syntax error: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
