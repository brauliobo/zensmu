//! Boot & suspend persistence helpers (`/etc/zensmu/active.toml`,
//! `/etc/modules-load.d/ryzen_smu.conf`, and `zensmu-apply.service`).

use crate::config::profile::Profile;
use crate::error::{Error, Result};
use crate::safety::guard::{BootLoopGuard, DEFAULT_GUARD_PATH};
use crate::safety::{remove_file_if_exists, write_atomic};
use crate::types::Codename;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const DEFAULT_ACTIVE_PROFILE_PATH: &str = "/etc/zensmu/active.toml";
pub const DEFAULT_MODULES_LOAD_PATH: &str = "/etc/modules-load.d/ryzen_smu.conf";
pub const DEFAULT_SERVICE_NAME: &str = "zensmu-apply.service";
pub const DEFAULT_ENFORCE_SERVICE_NAME: &str = "zensmu-enforce.service";
pub const SYSTEM_SERVICE_PATHS: [&str; 2] = [
    "/usr/lib/systemd/system/zensmu-apply.service",
    "/etc/systemd/system/zensmu-apply.service",
];
pub const ENFORCE_SERVICE_PATHS: [&str; 2] = [
    "/usr/lib/systemd/system/zensmu-enforce.service",
    "/etc/systemd/system/zensmu-enforce.service",
];
pub const DEFAULT_RESUME_HOOK_PATH: &str = "/usr/lib/systemd/system-sleep/zensmu-resume";

/// Read-only status of `zensmu` boot/resume persistence on this machine (works unprivileged).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistStatus {
    pub active_profile_path: String,
    pub active_profile_exists: bool,
    pub active_profile_valid: Option<bool>,
    pub active_profile_error: Option<String>,
    pub active_profile_codename: Option<Codename>,
    pub modules_load_configured: bool,
    pub service_name: String,
    pub service_installed: bool,
    pub service_enabled: bool,
    pub service_state: String,
    pub resume_hook_installed: bool,
    pub boot_guard_tripped: bool,
    #[serde(default = "default_enforce_service_name")]
    pub enforce_service_name: String,
    #[serde(default)]
    pub enforce_service_installed: bool,
    #[serde(default)]
    pub enforce_service_enabled: bool,
    #[serde(default)]
    pub enforce_service_active: bool,
    #[serde(default)]
    pub enforce_service_state: String,
}

fn default_enforce_service_name() -> String {
    DEFAULT_ENFORCE_SERVICE_NAME.to_string()
}

/// Configurable paths for persistence operations (supports testing in temp dirs).
#[derive(Debug, Clone)]
pub struct PersistPaths {
    pub active_profile: PathBuf,
    pub modules_load: PathBuf,
    pub guard_path: PathBuf,
    pub resume_hook: PathBuf,
    pub service_name: String,
    pub enforce_service_name: String,
}

impl Default for PersistPaths {
    fn default() -> Self {
        Self {
            active_profile: PathBuf::from(DEFAULT_ACTIVE_PROFILE_PATH),
            modules_load: PathBuf::from(DEFAULT_MODULES_LOAD_PATH),
            guard_path: PathBuf::from(DEFAULT_GUARD_PATH),
            resume_hook: PathBuf::from(DEFAULT_RESUME_HOOK_PATH),
            service_name: DEFAULT_SERVICE_NAME.to_string(),
            enforce_service_name: DEFAULT_ENFORCE_SERVICE_NAME.to_string(),
        }
    }
}

/// Inspect boot persistence & systemd service status (read-only, unprivileged).
pub fn read_persist_status(
    paths: &PersistPaths,
    host_codename: Option<Codename>,
    host_physical_cores: Option<usize>,
) -> PersistStatus {
    let active_profile_exists = paths.active_profile.exists();
    let mut active_profile_valid = None;
    let mut active_profile_error = None;
    let mut active_profile_codename = None;

    if active_profile_exists {
        match Profile::load(&paths.active_profile) {
            Ok(prof) => {
                active_profile_codename = Some(prof.target.codename);
                let live_hw = host_codename.zip(host_physical_cores);
                let (cn, cores) = live_hw.unwrap_or((
                    prof.target.codename,
                    prof.target.physical_cores.unwrap_or(usize::MAX),
                ));
                match prof.validate_for(cn, cores, true) {
                    Ok(()) => active_profile_valid = live_hw.map(|_| true),
                    Err(e) => {
                        active_profile_valid = Some(false);
                        active_profile_error = Some(e.to_string());
                    }
                }
            }
            Err(e) => {
                active_profile_valid = Some(false);
                active_profile_error = Some(e.to_string());
            }
        }
    }

    let modules_load_configured = modules_load_configured(&paths.modules_load);

    let service_installed = SYSTEM_SERVICE_PATHS.iter().any(|p| Path::new(p).exists());
    let (service_enabled, service_state) = query_systemd_enabled(&paths.service_name);
    let enforce_installed_file = ENFORCE_SERVICE_PATHS.iter().any(|p| Path::new(p).exists());
    let (enforce_service_enabled, enforce_enabled_state) =
        query_systemd_enabled(&paths.enforce_service_name);
    let (enforce_active_ok, enforce_active_state) = run_systemctl_query(
        &["is-active", &paths.enforce_service_name],
        "active",
        "inactive",
    );
    let enforce_service_active =
        enforce_active_ok && matches!(enforce_active_state.as_str(), "active" | "activating");
    let enforce_service_installed = enforce_installed_file
        || !matches!(
            enforce_enabled_state.as_str(),
            "not-found" | "systemctl-unavailable"
        );
    let enforce_service_state = if enforce_service_active {
        "active".to_string()
    } else {
        enforce_enabled_state
    };
    let resume_hook_installed = paths.resume_hook.exists();
    let boot_guard_tripped = BootLoopGuard::new(paths.guard_path.clone()).is_tripped();

    PersistStatus {
        active_profile_path: paths.active_profile.display().to_string(),
        active_profile_exists,
        active_profile_valid,
        active_profile_error,
        active_profile_codename,
        modules_load_configured,
        service_name: paths.service_name.clone(),
        service_installed: service_installed
            || !matches!(
                service_state.as_str(),
                "not-found" | "systemctl-unavailable"
            ),
        service_enabled,
        service_state,
        resume_hook_installed,
        boot_guard_tripped,
        enforce_service_name: paths.enforce_service_name.clone(),
        enforce_service_installed,
        enforce_service_enabled,
        enforce_service_active,
        enforce_service_state,
    }
}

fn run_systemctl_query(args: &[&str], ok_fallback: &str, err_fallback: &str) -> (bool, String) {
    match Command::new("systemctl").args(args).output() {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let state = if !stdout.is_empty() {
                stdout
            } else if !stderr.is_empty() {
                stderr
            } else if out.status.success() {
                ok_fallback.to_string()
            } else {
                err_fallback.to_string()
            };
            (out.status.success(), state)
        }
        Err(_) => (false, "systemctl-unavailable".to_string()),
    }
}

fn query_systemd_enabled(service: &str) -> (bool, String) {
    let (ok, state) = run_systemctl_query(&["is-enabled", service], "enabled", "disabled");
    (ok && state == "enabled", state)
}

/// Ensure `/etc/modules-load.d/ryzen_smu.conf` contains `ryzen_smu` (idempotent, atomic).
pub fn ensure_modules_load_conf(path: &Path) -> Result<bool> {
    let mut contents = match fs::read(path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            b"# Autoload AMD Ryzen SMU driver for zensmu\n".to_vec()
        }
        Err(error) => return Err(crate::safety::map_io_err(path, error)),
    };
    if contains_ryzen_smu_entry(&contents) {
        return Ok(false);
    }
    if !contents.is_empty() && !contents.ends_with(b"\n") {
        contents.push(b'\n');
    }
    contents.extend_from_slice(b"ryzen_smu\n");
    write_atomic(path, &contents)?;
    Ok(true)
}

fn contains_ryzen_smu_entry(contents: &[u8]) -> bool {
    contents
        .split(|&b| b == b'\n')
        .any(|line| line.trim_ascii() == b"ryzen_smu")
}

pub(crate) fn modules_load_configured(path: &Path) -> bool {
    fs::read(path).is_ok_and(|contents| contains_ryzen_smu_entry(&contents))
}

/// Validate and save a `Profile` to the active boot persistence path (`/etc/zensmu/active.toml`),
/// also configuring `ryzen_smu` module autoload.
pub fn persist_profile(
    paths: &PersistPaths,
    profile: &Profile,
    host_codename: Codename,
    host_physical_cores: usize,
    allow_extreme: bool,
) -> Result<()> {
    profile.validate_for(host_codename, host_physical_cores, allow_extreme)?;
    ensure_modules_load_conf(&paths.modules_load)?;
    profile.save(&paths.active_profile)
}

/// Validate that the active boot profile exists and passes validation for this CPU
/// before enabling `zensmu-apply.service`.
pub fn validate_active_profile_for_enable(
    paths: &PersistPaths,
    host_codename: Codename,
    host_physical_cores: usize,
    allow_extreme: bool,
) -> Result<()> {
    if !paths.active_profile.exists() {
        return Err(Error::InvalidInput(format!(
            "cannot enable {} because {} does not exist yet (save a profile first)",
            paths.service_name,
            paths.active_profile.display()
        )));
    }
    let prof = Profile::load(&paths.active_profile)?;
    prof.validate_for(host_codename, host_physical_cores, allow_extreme)
}

/// Enable or disable `zensmu-apply.service` via `systemctl`.
///
/// Enabling refuses if `/etc/zensmu/active.toml` is missing or invalid for this CPU.
pub fn set_service_enabled(
    paths: &PersistPaths,
    enable: bool,
    host_codename: Codename,
    host_physical_cores: usize,
    allow_extreme: bool,
) -> Result<String> {
    if enable {
        validate_active_profile_for_enable(
            paths,
            host_codename,
            host_physical_cores,
            allow_extreme,
        )?;
        ensure_modules_load_conf(&paths.modules_load)?;
    }

    let verb = if enable { "enable" } else { "disable" };
    let out = Command::new("systemctl")
        .args([verb, &paths.service_name])
        .output()
        .map_err(|source| Error::Io {
            path: "systemctl".into(),
            source,
        })?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let msg = if !stderr.is_empty() { stderr } else { stdout };
        let lower = msg.to_ascii_lowercase();
        if lower.contains("permission denied")
            || lower.contains("access denied")
            || lower.contains("authentication")
        {
            return Err(Error::PermissionDenied {
                path: format!("systemctl {verb} {}", paths.service_name),
            });
        }
        return Err(Error::InvalidInput(format!(
            "systemctl {verb} {} failed: {msg}",
            paths.service_name
        )));
    }

    Ok(if enable {
        "enabled".to_string()
    } else {
        "disabled".to_string()
    })
}

/// Enable (`enable --now`) or disable (`disable --now`) `zensmu-enforce.service` via `systemctl`.
pub fn set_enforce_service_enabled(
    paths: &PersistPaths,
    enable: bool,
    host_codename: Codename,
    host_physical_cores: usize,
    allow_extreme: bool,
) -> Result<String> {
    if enable {
        validate_active_profile_for_enable(
            paths,
            host_codename,
            host_physical_cores,
            allow_extreme,
        )?;
        ensure_modules_load_conf(&paths.modules_load)?;
    }

    let verb = if enable { "enable" } else { "disable" };
    let out = Command::new("systemctl")
        .args([verb, "--now", &paths.enforce_service_name])
        .output()
        .map_err(|source| Error::Io {
            path: "systemctl".into(),
            source,
        })?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let msg = if !stderr.is_empty() { stderr } else { stdout };
        let lower = msg.to_ascii_lowercase();
        if lower.contains("permission denied")
            || lower.contains("access denied")
            || lower.contains("authentication")
        {
            return Err(Error::PermissionDenied {
                path: format!("systemctl {verb} --now {}", paths.enforce_service_name),
            });
        }
        return Err(Error::InvalidInput(format!(
            "systemctl {verb} --now {} failed: {msg}",
            paths.enforce_service_name
        )));
    }

    Ok(if enable {
        "enabled".to_string()
    } else {
        "disabled".to_string()
    })
}

/// Remove the active boot profile (`/etc/zensmu/active.toml`) if present.
pub fn remove_active_profile(paths: &PersistPaths) -> Result<bool> {
    remove_file_if_exists(&paths.active_profile)
}

/// Snapshot of an unprivileged `systemctl --user` service unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UserServiceInspection {
    pub installed: bool,
    pub enabled: bool,
    pub active: bool,
    pub state: String,
}

fn env_path_opt(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn user_unit_candidate_paths(service_name: &str) -> Vec<PathBuf> {
    let mut paths = vec![
        PathBuf::from("/usr/lib/systemd/user").join(service_name),
        PathBuf::from("/etc/systemd/user").join(service_name),
    ];
    if let Some(xdg_config) = env_path_opt("XDG_CONFIG_HOME") {
        paths.push(xdg_config.join("systemd").join("user").join(service_name));
    }
    if let Some(home) = env_path_opt("HOME") {
        paths.push(
            home.join(".config")
                .join("systemd")
                .join("user")
                .join(service_name),
        );
    }
    paths
}

fn query_user_systemctl(service_name: &str, subcommand: &str) -> (bool, String) {
    run_systemctl_query(&["--user", subcommand, service_name], "ok", "unknown")
}

fn is_installed_unit_file_state(state: &str) -> bool {
    matches!(
        state,
        "enabled"
            | "enabled-runtime"
            | "linked"
            | "linked-runtime"
            | "alias"
            | "masked"
            | "masked-runtime"
            | "static"
            | "indirect"
            | "disabled"
            | "generated"
            | "transient"
    )
}

/// Inspect an unprivileged `systemctl --user` service unit.
pub(crate) fn inspect_user_service(service_name: &str) -> UserServiceInspection {
    let unit_file_exists = user_unit_candidate_paths(service_name)
        .iter()
        .any(|p| p.exists());
    let (enabled_ok, enabled_state) = query_user_systemctl(service_name, "is-enabled");
    let (active_ok, active_state) = query_user_systemctl(service_name, "is-active");

    let installed = unit_file_exists || is_installed_unit_file_state(&enabled_state);
    let enabled =
        enabled_ok && matches!(enabled_state.as_str(), "enabled" | "enabled-runtime" | "ok");
    let active = active_ok && matches!(active_state.as_str(), "active" | "ok");

    let state = if active {
        "active".to_string()
    } else if matches!(
        active_state.as_str(),
        "activating" | "deactivating" | "reloading" | "failed"
    ) {
        active_state
    } else if enabled {
        "enabled".to_string()
    } else if installed {
        if is_installed_unit_file_state(&enabled_state) {
            enabled_state
        } else {
            "disabled".to_string()
        }
    } else if enabled_state == "systemctl-unavailable" {
        "systemctl-unavailable".to_string()
    } else {
        "not-installed".to_string()
    };

    UserServiceInspection {
        installed,
        enabled,
        active,
        state,
    }
}

/// Enable (`enable --now`) or disable (`disable --now`) a `systemctl --user` unit.
pub(crate) fn set_user_service_enabled(service_name: &str, enable: bool) -> Result<()> {
    let current = inspect_user_service(service_name);
    if !current.installed {
        return Err(Error::InvalidInput(format!(
            "{service_name} is not installed (expected in /usr/lib/systemd/user/ or ~/.config/systemd/user/)"
        )));
    }

    let verb = if enable { "enable" } else { "disable" };
    let out = Command::new("systemctl")
        .args(["--user", verb, "--now", service_name])
        .output()
        .map_err(|e| {
            Error::InvalidInput(format!(
                "failed to execute systemctl --user {verb} --now {service_name}: {e}"
            ))
        })?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let msg = if !stderr.is_empty() { stderr } else { stdout };
        return Err(Error::InvalidInput(format!(
            "systemctl --user {verb} --now {service_name} failed: {msg}"
        )));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::profile::{CoProfile, ProfileTarget, PROFILE_SCHEMA_VERSION};
    use std::collections::BTreeMap;

    #[test]
    fn non_utf8_comments_do_not_hide_or_duplicate_an_autoload_entry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ryzen_smu.conf");
        let original = b"# \xff ryzen_smu\nother_module\n";
        fs::write(&path, original).unwrap();
        assert!(!modules_load_configured(&path));
        assert!(ensure_modules_load_conf(&path).unwrap());
        assert!(modules_load_configured(&path));
        assert!(!ensure_modules_load_conf(&path).unwrap());
        assert_eq!(
            fs::read(&path).unwrap(),
            [original.as_slice(), b"ryzen_smu\n"].concat()
        );
    }

    #[test]
    fn autoload_preserves_existing_entries_and_comments() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ryzen_smu.conf");
        fs::write(&path, "# local modules\nother_module").unwrap();
        assert!(ensure_modules_load_conf(&path).unwrap());
        assert!(!ensure_modules_load_conf(&path).unwrap());
        assert_eq!(
            fs::read_to_string(path).unwrap(),
            "# local modules\nother_module\nryzen_smu\n"
        );
    }

    #[test]
    fn status_without_driver_rejects_an_unsupported_schema() {
        let dir = tempfile::tempdir().unwrap();
        let paths = PersistPaths {
            active_profile: dir.path().join("active.toml"),
            ..PersistPaths::default()
        };
        fs::write(
            &paths.active_profile,
            "schema=900\n[target]\ncodename='phoenix'",
        )
        .unwrap();
        let status = read_persist_status(&paths, None, None);
        assert_eq!(status.active_profile_valid, Some(false));
        assert!(status.active_profile_error.unwrap().contains("schema"));
    }

    #[test]
    fn autoload_failure_keeps_the_previous_boot_profile() {
        let dir = tempfile::tempdir().unwrap();
        let paths = PersistPaths {
            active_profile: dir.path().join("active.toml"),
            modules_load: dir.path().join("modules-load.conf"),
            ..PersistPaths::default()
        };
        let old = "schema = 1\n[target]\ncodename = 'granite-ridge'\n[pbo]\ntctl_c = 80\n";
        fs::write(&paths.active_profile, old).unwrap();
        fs::create_dir(&paths.modules_load).unwrap();
        let updated = Profile::from_toml_str(&old.replace("80", "85")).unwrap();

        assert!(persist_profile(&paths, &updated, Codename::GraniteRidge, 8, false).is_err());
        assert_eq!(fs::read_to_string(&paths.active_profile).unwrap(), old);
    }

    #[test]
    fn persist_profile_writes_active_toml_and_modules_load() {
        let dir = tempfile::tempdir().unwrap();
        let paths = PersistPaths {
            active_profile: dir.path().join("etc/zensmu/active.toml"),
            modules_load: dir.path().join("etc/modules-load.d/ryzen_smu.conf"),
            guard_path: dir.path().join("var/lib/zensmu/applying.lock"),
            resume_hook: dir
                .path()
                .join("usr/lib/systemd/system-sleep/zensmu-resume"),
            service_name: DEFAULT_SERVICE_NAME.to_string(),
            enforce_service_name: DEFAULT_ENFORCE_SERVICE_NAME.to_string(),
        };

        let profile = Profile {
            schema: PROFILE_SCHEMA_VERSION,
            target: ProfileTarget {
                codename: Codename::GraniteRidge,
                physical_cores: Some(8),
            },
            curve_optimizer: Some(CoProfile {
                all: Some(-15),
                per_core: BTreeMap::new(),
                igpu: None,
            }),
            curve_shaper: None,
            pbo: None,
            apu: None,
        };

        persist_profile(&paths, &profile, Codename::GraniteRidge, 8, false).unwrap();
        assert!(paths.active_profile.exists());
        assert!(paths.modules_load.exists());

        let status = read_persist_status(&paths, Some(Codename::GraniteRidge), Some(8));
        assert!(status.active_profile_exists);
        assert_eq!(status.active_profile_valid, Some(true));
        assert_eq!(status.active_profile_codename, Some(Codename::GraniteRidge));
        assert!(status.modules_load_configured);
        assert!(!status.boot_guard_tripped);

        // Removing active profile cleans it up
        assert!(remove_active_profile(&paths).unwrap());
        assert!(!paths.active_profile.exists());
    }

    #[test]
    fn enable_refuses_when_active_profile_missing() {
        let dir = tempfile::tempdir().unwrap();
        let paths = PersistPaths {
            active_profile: dir.path().join("missing.toml"),
            modules_load: dir.path().join("ryzen_smu.conf"),
            guard_path: dir.path().join("applying.lock"),
            resume_hook: dir.path().join("resume"),
            service_name: DEFAULT_SERVICE_NAME.to_string(),
            enforce_service_name: DEFAULT_ENFORCE_SERVICE_NAME.to_string(),
        };

        let err = set_service_enabled(&paths, true, Codename::GraniteRidge, 8, false).unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)));
    }
}
