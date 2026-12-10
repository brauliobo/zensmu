//! System, driver, profile, and boot persistence subcommand definitions.

use clap::{Args, Subcommand, ValueEnum};
use std::path::PathBuf;
use zensmu_core::driver::DriverInstallMethod;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum DriverMethodArg {
    /// Standard recommendation: build and install ryzen_smu via DKMS (bundled sources or brauliobo/ryzen_smu, auto-installing headers/dkms)
    Auto,
    /// First-class DKMS build from bundled /usr/share/zensmu/ryzen_smu-dkms (falling back to brauliobo/ryzen_smu)
    Dkms,
    /// Clone fresh brauliobo/ryzen_smu HEAD and build via DKMS
    Source,
    /// Download and install standalone ryzen-smu-dkms .deb or .rpm from GitHub Releases
    Package,
}

impl From<DriverMethodArg> for DriverInstallMethod {
    fn from(arg: DriverMethodArg) -> Self {
        match arg {
            DriverMethodArg::Auto => DriverInstallMethod::Auto,
            DriverMethodArg::Dkms => DriverInstallMethod::Dkms,
            DriverMethodArg::Source => DriverInstallMethod::Source,
            DriverMethodArg::Package => DriverInstallMethod::Package,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum DriverAction {
    /// Inspect ryzen_smu driver, DKMS, kernel headers, autoload, and install guidance (unprivileged)
    Status,

    /// Load ryzen_smu via modprobe and configure /etc/modules-load.d/ryzen_smu.conf (requires root)
    Load {
        /// Skip writing /etc/modules-load.d/ryzen_smu.conf
        #[arg(long)]
        no_autoload: bool,
    },

    /// Build, register, and load ryzen_smu via DKMS (auto-installs headers/dkms; requires root)
    Install {
        /// Installation method (auto/dkms recommended, source for fresh upstream clone, or package for standalone .deb/.rpm)
        #[arg(long, value_enum, default_value_t = DriverMethodArg::Auto)]
        method: DriverMethodArg,

        /// Specific GitHub release tag when using --method package (defaults to latest release)
        #[arg(long, value_name = "TAG")]
        release: Option<String>,

        /// Skip writing /etc/modules-load.d/ryzen_smu.conf
        #[arg(long)]
        no_autoload: bool,

        /// Rebuild/reinstall even if ryzen_smu is already installed for the running kernel
        #[arg(long)]
        force: bool,
    },

    /// Sync bundled ryzen_smu DKMS sources for the running kernel (used by package hooks; requires root)
    Sync {
        /// Package-manager hook mode: report warnings concisely to stderr and always exit 0
        #[arg(long)]
        hook: bool,
    },

    /// Unload and remove zensmu-managed ryzen_smu DKMS module registration (requires root)
    #[command(visible_alias = "remove")]
    Uninstall {
        /// Also remove externally managed ryzen_smu DKMS trees under /usr/src/ryzen_smu-*
        #[arg(long)]
        force: bool,

        /// Package-manager hook mode: never fail package removal transactions
        #[arg(long)]
        hook: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum ProfileAction {
    /// Capture current live SMU state and write a TOML profile
    #[command(visible_alias = "export")]
    Save {
        /// Destination TOML profile path
        #[arg(value_name = "PATH")]
        path: PathBuf,
    },

    /// Validate a TOML profile schema, target CPU, and safety bounds
    Validate {
        /// Path to TOML profile
        #[arg(value_name = "PATH")]
        path: PathBuf,
    },

    /// Show differences between a TOML profile and current live SMU state
    Diff {
        /// Path to TOML profile
        #[arg(value_name = "PATH")]
        path: PathBuf,
    },

    /// Apply a validated TOML profile to hardware
    Apply {
        /// Path to TOML profile
        #[arg(value_name = "PATH")]
        path: PathBuf,

        /// Arm persistent boot-loop crash guard before writing and disarm only after settle period
        #[arg(long)]
        boot_guard: bool,

        /// Seconds to wait after applying before disarming --boot-guard (e.g. 15 from systemd)
        #[arg(long, default_value_t = 0, value_name = "N")]
        settle_secs: u64,
    },

    /// Clear a tripped boot-loop crash guard sentinel
    ClearGuard,

    /// List TOML profiles in a directory
    List {
        /// Directory to scan for .toml profiles
        #[arg(long, default_value = "/etc/zensmu", value_name = "DIR")]
        dir: PathBuf,
    },
}

#[derive(Debug, Args)]
pub struct PersistCommand {
    #[command(subcommand)]
    pub action: PersistAction,
}

#[derive(Debug, Subcommand)]
pub enum PersistAction {
    /// Inspect active boot profile, module autoload, systemd service, resume hook, and boot guard (unprivileged)
    Status,

    /// Save a validated profile to /etc/zensmu/active.toml and configure ryzen_smu autoload
    Save {
        /// Load profile from an existing TOML file instead of capturing current live SMU state
        #[arg(long, value_name = "PATH")]
        from: Option<PathBuf>,

        /// Also enable zensmu-apply.service after saving
        #[arg(long)]
        enable: bool,

        /// Also enable and start zensmu-enforce.service to restore limits overwritten by OEM EC/ALIB
        #[arg(long)]
        enforce: bool,
    },

    /// Enable zensmu-apply.service (requires a valid /etc/zensmu/active.toml)
    Enable {
        /// Also enable and start zensmu-enforce.service to restore limits overwritten by OEM EC/ALIB
        #[arg(long)]
        enforce: bool,
    },

    /// Disable zensmu-apply.service (and zensmu-enforce.service if active; optionally removing /etc/zensmu/active.toml)
    Disable {
        /// Also remove /etc/zensmu/active.toml
        #[arg(long)]
        remove_profile: bool,
    },

    /// Monitor live PM-table limits and re-apply drifted [pbo]/[apu] limits against firmware overwrites
    Enforce {
        /// Profile TOML path to enforce (defaults to /etc/zensmu/active.toml)
        #[arg(long, value_name = "PATH")]
        profile: Option<PathBuf>,

        /// Poll interval between PM-table checks (e.g. 500ms, 1s; min 250ms)
        #[arg(long, default_value = "1s", value_name = "DURATION")]
        interval: String,

        /// Run a single enforcement check pass and exit
        #[arg(long)]
        once: bool,
    },

    /// Enable and start zensmu-enforce.service (requires a valid /etc/zensmu/active.toml)
    EnforceEnable,

    /// Disable and stop zensmu-enforce.service
    EnforceDisable,
}

#[derive(Debug, Args)]
pub struct ConflictsCommand {
    #[command(subcommand)]
    pub action: Option<ConflictsAction>,
}

#[derive(Debug, Subcommand)]
pub enum EnforceAction {
    /// Enable and start zensmu-enforce.service
    Enable,
    /// Disable and stop zensmu-enforce.service
    Disable,
    /// Run the limit enforcer directly in the foreground
    Run {
        /// Profile TOML path to enforce (defaults to /etc/zensmu/active.toml)
        #[arg(long, value_name = "PATH")]
        profile: Option<PathBuf>,

        /// Poll interval between PM-table checks (e.g. 500ms, 1s; min 250ms)
        #[arg(long, default_value = "1s", value_name = "DURATION")]
        interval: String,

        /// Run a single enforcement check pass and exit
        #[arg(long)]
        once: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum ConflictsAction {
    /// Show ACPI AML thermal handlers, competing drivers/daemons, cpufreq caps, and active GPEs
    Status,

    /// Manage continuous SMU limit enforcement (zensmu-enforce.service)
    Enforce {
        #[command(subcommand)]
        action: EnforceAction,
    },

    /// Unbind a competing thermal/WMI platform driver (e.g. amd-pmf, acer-wmi, ideapad_acpi)
    Unbind {
        /// Driver or module name (e.g. amd-pmf, acer-wmi, asus-armoury)
        driver: String,
    },

    /// Re-bind a previously unbound platform driver
    Bind {
        /// Driver or module name
        driver: String,
    },

    /// Unlock external ACPI _PPC / cpufreq scaling_max_freq / boost clock caps
    UnlockClocks,

    #[command(about = zensmu_core::help::CPUFREQ_EPP)]
    Epp {
        /// Target EPP preference from energy_performance_available_preferences
        preference: String,
    },

    #[command(about = zensmu_core::help::CPUFREQ_BOOST)]
    Boost {
        /// Target boost state: on / off (or 1 / 0)
        state: String,
    },

    #[command(about = zensmu_core::help::CPUFREQ_GOVERNOR)]
    Governor {
        /// Target governor from scaling_available_governors
        governor: String,
    },

    #[command(about = zensmu_core::help::CPUFREQ_MAX_MHZ)]
    MaxFreq {
        /// Maximum CPU frequency ceiling in MHz (e.g. 4373)
        max_mhz: u32,
    },

    #[command(about = zensmu_core::help::CPUFREQ_PPD)]
    PowerProfile {
        /// Target profile name
        profile: String,
    },

    #[command(about = zensmu_core::help::CPU_SMT)]
    Smt {
        /// Target SMT state: on / off (or 1 / 0)
        state: String,
    },

    /// Stop a competing userspace power daemon (e.g. power-profiles-daemon, tuned, tlp)
    StopDaemon {
        /// Systemd service name (e.g. power-profiles-daemon)
        service: String,
    },

    /// Start a previously stopped userspace power daemon
    StartDaemon {
        /// Systemd service name (e.g. power-profiles-daemon)
        service: String,
    },

    #[command(about = zensmu_core::help::ACPI_PLATFORM_PROFILE)]
    PlatformProfile {
        /// Target profile choice (e.g. performance, balanced, low-power)
        choice: String,
    },

    /// Mask/disable a specific ACPI GPE under /sys/firmware/acpi/interrupts (advanced)
    DisableGpe {
        /// GPE identifier (e.g. gpe03)
        gpe: String,

        /// Allow masking a shared Embedded Controller GPE (disables battery/AC/lid/hotkey events!)
        #[arg(long)]
        force_ec: bool,
    },

    /// Re-enable an ACPI GPE under /sys/firmware/acpi/interrupts
    EnableGpe {
        /// GPE identifier (e.g. gpe03)
        gpe: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum DebugMailboxArg {
    /// RSMU mailbox (rsmu_cmd)
    Rsmu,
    /// MP1 mailbox (mp1_smu_cmd)
    Mp1,
}

impl From<DebugMailboxArg> for zensmu_core::types::Mailbox {
    fn from(arg: DebugMailboxArg) -> Self {
        match arg {
            DebugMailboxArg::Rsmu => zensmu_core::types::Mailbox::Rsmu,
            DebugMailboxArg::Mp1 => zensmu_core::types::Mailbox::Mp1,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum DebugAction {
    /// Strictly read-only hardware, PCI root complex, module, SMU ping, and DRM gpu_metrics probe (unprivileged)
    Probe {
        /// Include raw hex dumps of /sys/class/drm/card*/device/gpu_metrics
        #[arg(long)]
        raw_gpu_metrics: bool,
    },

    /// Read and decode /sys/class/drm/card*/device/gpu_metrics (v2.x APU metrics, unprivileged)
    #[command(visible_alias = "gpu")]
    GpuMetrics {
        /// Also print raw hex dump of the gpu_metrics binary blob
        #[arg(long)]
        raw: bool,
    },

    /// Perform a read-only 32-bit SMN register read via ryzen_smu (requires root; never writes SMN)
    Smn {
        /// 32-bit SMN register address in hex (0x03B10A80) or decimal
        #[arg(value_name = "ADDR")]
        addr: String,
    },

    /// Read a contiguous block of 32-bit SMN registers via ryzen_smu (requires root; strictly read-only, 1..=64 dwords)
    SmnDump {
        /// 4-byte aligned start SMN address in hex (e.g. 0x0115A870) or decimal
        #[arg(value_name = "ADDR")]
        addr: String,

        /// Number of 32-bit dwords to read (1..=64)
        #[arg(short = 'c', long, default_value_t = 16, value_name = "N")]
        count: u32,
    },

    /// Send a single mutex-serialized SMU mailbox command via ryzen_smu (opcodes outside 0x01/0x02 require root and confirmation/--yes)
    Smu {
        /// Target SMU mailbox
        #[arg(short = 'm', long, value_enum, default_value_t = DebugMailboxArg::Rsmu)]
        mailbox: DebugMailboxArg,

        /// SMU command opcode in hex (e.g. 0x02) or decimal
        #[arg(short = 'o', long, value_name = "OPCODE")]
        op: String,

        /// Up to 6 optional 32-bit input arguments (repeat --arg or comma-separate, hex 0x... or decimal)
        #[arg(short = 'a', long = "arg", value_name = "VAL", value_delimiter = ',')]
        args: Vec<String>,
    },
}
