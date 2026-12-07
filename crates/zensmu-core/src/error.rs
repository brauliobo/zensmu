use thiserror::Error;

/// Shared user-facing title shown when a CPU/BIOS reports `Overclockable: no`.
pub const OVERCLOCKING_LOCKED_TITLE: &str = "Overclocking locked by CPU/BIOS (Overclockable: no)";

/// Shared user-facing explanation shown when a CPU/BIOS reports `Overclockable: no`.
pub const OVERCLOCKING_LOCKED_HINT: &str = "Curve Optimizer is fused off or locked by your CPU/OEM BIOS (e.g. non-HX mobile Ryzen). Power and thermal limits (PBO / APU limits) usually still work.";

/// Shared detail string when a CPU codename has no verified capability profile.
pub const NO_VERIFIED_CAPABILITY_PROFILE: &str = "no verified capability profile for this CPU";

/// Shared actionable hint suggesting a raw PM table hardware-support report.
pub const REPORT_PM_TABLE_HINT: &str =
    "Help add support for this PM table layout by running: zensmu report --raw-pm-table --open";

/// Shared user-facing heading when motherboard/BIOS firmware clamps a limit below requested.
pub const BOARD_BIOS_CLAMPED_TITLE: &str =
    "Board/BIOS firmware clamped limit — check BIOS PBO Limits";

/// SMU hardware return codes (see ryzen_smu `smu.h`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[repr(u32)]
pub enum SmuStatus {
    Ok = 0x01,
    Failed = 0xFF,
    UnknownCmd = 0xFE,
    CmdRejectedPrereq = 0xFD,
    CmdRejectedBusy = 0xFC,
    CommandTimeout = 0xFB,
    InvalidArgument = 0xFA,
    Unsupported = 0xF9,
    InsufficientSize = 0xF8,
    MappedError = 0xF7,
    PciFailed = 0xF6,
}

impl SmuStatus {
    pub fn from_raw(code: u32) -> std::result::Result<Self, u32> {
        match code {
            0x01 => Ok(Self::Ok),
            0xFF => Ok(Self::Failed),
            0xFE => Ok(Self::UnknownCmd),
            0xFD => Ok(Self::CmdRejectedPrereq),
            0xFC => Ok(Self::CmdRejectedBusy),
            0xFB => Ok(Self::CommandTimeout),
            0xFA => Ok(Self::InvalidArgument),
            0xF9 => Ok(Self::Unsupported),
            0xF8 => Ok(Self::InsufficientSize),
            0xF7 => Ok(Self::MappedError),
            0xF6 => Ok(Self::PciFailed),
            other => Err(other),
        }
    }

    pub fn is_ok(self) -> bool {
        matches!(self, Self::Ok)
    }

    pub fn raw_code(self) -> u32 {
        self as u32
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Ok => "OK",
            Self::Failed => "FAILED (0xFF)",
            Self::UnknownCmd => "UNKNOWN_CMD (0xFE)",
            Self::CmdRejectedPrereq => "CMD_REJECTED_PREREQ (0xFD)",
            Self::CmdRejectedBusy => "CMD_REJECTED_BUSY (0xFC)",
            Self::CommandTimeout => "COMMAND_TIMEOUT (0xFB)",
            Self::InvalidArgument => "INVALID_ARGUMENT (0xFA)",
            Self::Unsupported => "UNSUPPORTED (0xF9)",
            Self::InsufficientSize => "INSUFFICIENT_SIZE (0xF8)",
            Self::MappedError => "MAPPED_ERROR (0xF7)",
            Self::PciFailed => "PCI_FAILED (0xF6)",
        }
    }
}

/// Single limit field that the SMU accepted but motherboard/BIOS firmware clamped below the requested value.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClampedLimit {
    pub field: String,
    pub requested: String,
    pub actual: String,
    pub actual_value: u32,
    pub unit: String,
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("ryzen_smu sysfs not found at {path} (is the ryzen_smu kernel module loaded? try: sudo modprobe ryzen_smu)")]
    DriverNotLoaded { path: String },

    #[error(
        "permission denied accessing {path} (mailbox operations require root / sudo or pkexec)"
    )]
    PermissionDenied { path: String },

    #[error("failed to acquire exclusive SMU transaction lock {path}: {reason}")]
    LockFailed { path: String, reason: String },

    #[error("unsupported CPU codename: {codename:?} ({detail})")]
    UnsupportedCpu { codename: String, detail: String },

    #[error("CPU identity mismatch: ryzen_smu reports {driver_codename} but CPUID reports family 0x{family:X} model 0x{model:X}")]
    IdentityMismatch {
        driver_codename: String,
        family: u32,
        model: u32,
    },

    #[error("capability '{capability}' is not supported on {codename}")]
    UnsupportedCapability {
        capability: &'static str,
        codename: String,
    },

    #[error("SMU rejected command 0x{opcode:02X} on {mailbox}: {status}")]
    SmuRejected {
        mailbox: &'static str,
        opcode: u32,
        status: String,
    },

    #[error("CPU/BIOS reports overclocking locked (Overclockable: no), so SMU rejected {feature} (0x{opcode:02X} on {mailbox}: {status})")]
    OverclockingLocked {
        feature: &'static str,
        mailbox: &'static str,
        opcode: u32,
        status: String,
    },

    #[error(
        "SMU mailbox health check failed on {mailbox}: expected {expected:#X}, got {actual:#X}"
    )]
    MailboxUnhealthy {
        mailbox: &'static str,
        expected: u32,
        actual: u32,
    },

    #[error("read-after-write verification failed for {field}: requested {expected}, hardware reports {actual}")]
    VerificationFailed {
        field: String,
        expected: String,
        actual: String,
    },

    #[error(
        "SMU accepted the write, but the PM table could not be read to verify the result: {source}"
    )]
    VerificationUnavailable {
        #[source]
        source: Box<Error>,
    },

    #[error("motherboard/BIOS firmware clamped {summary} (SMU accepted the command but capped the limit at the board VRM/BIOS ceiling; check BIOS PBO Limits)")]
    HardwareClamped {
        summary: String,
        clamped: Vec<ClampedLimit>,
    },

    #[error("value out of safe bounds for {field}: {value} (allowed: {bounds})")]
    OutOfBounds {
        field: String,
        value: String,
        bounds: String,
    },

    #[error("value {value} for {field} exceeds conservative safety threshold ({threshold}); pass --allow-extreme to override")]
    ExtremeValueBlocked {
        field: String,
        value: String,
        threshold: String,
    },

    #[error("unsupported PM table version 0x{version:08X} (size 0x{size:X}) for {codename}")]
    UnsupportedPmTable {
        codename: String,
        version: u32,
        size: usize,
    },

    #[error("PM table size {size} exceeds safe sysfs PAGE_SIZE limit (4096 bytes)")]
    PmTableTooLarge { size: usize },

    #[error("invalid argument: {0}")]
    InvalidInput(String),

    #[error("boot-loop safety guard triggered: previous apply did not finish cleanly ({sentinel}); refusing to auto-apply")]
    BootGuardTripped { sentinel: String },

    #[error("profile target mismatch: profile targets {expected}, running on {actual}")]
    ProfileTargetMismatch { expected: String, actual: String },

    #[error("I/O error on {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },

    #[error("serialization error: {0}")]
    Serde(String),

    #[error("{source}; {recovery}")]
    LimitApplyFailed {
        #[source]
        source: Box<Error>,
        recovery: String,
    },
}

impl Error {
    /// Returns true when an I/O error is a transient PM-table read hiccup
    /// (`EIO` from a busy/timed-out SMU under heavy load, or `EAGAIN`/`WouldBlock`
    /// from a concurrent snapshot refresh).
    pub fn is_transient_telemetry_io(&self) -> bool {
        matches!(
            self,
            Self::Io { source, .. }
                if source.raw_os_error() == Some(libc::EIO)
                    || source.kind() == std::io::ErrorKind::WouldBlock
        )
    }

    /// Returns true when this error indicates an untested CPU, unrecognized PM table
    /// version, CPUID mismatch, or unexpected SMU/verification error where a
    /// privacy-safe GitHub diagnostic report helps add hardware support or fix a bug.
    pub fn suggests_report(&self) -> bool {
        match self {
            Self::LimitApplyFailed { source, .. } => source.suggests_report(),
            Self::UnsupportedCpu { .. }
            | Self::UnsupportedPmTable { .. }
            | Self::IdentityMismatch { .. }
            | Self::SmuRejected { .. }
            | Self::MailboxUnhealthy { .. }
            | Self::VerificationFailed { .. } => true,
            _ => false,
        }
    }

    /// Optional actionable CLI hint suggesting `zensmu report` on hardware-support or
    /// unexpected SMU errors.
    pub fn report_hint(&self) -> Option<&'static str> {
        match self {
            Self::LimitApplyFailed { source, .. } => source.report_hint(),
            Self::UnsupportedCpu { .. } | Self::IdentityMismatch { .. } => Some(
                "Help add support for this CPU by filing a privacy-safe report: zensmu report --open (or sudo zensmu report --create)",
            ),
            Self::UnsupportedPmTable { .. } => Some(REPORT_PM_TABLE_HINT),
            Self::SmuRejected { .. }
            | Self::MailboxUnhealthy { .. }
            | Self::VerificationFailed { .. } => Some(
                "Unexpected SMU behavior? Share diagnostics with: sudo zensmu report --open",
            ),
            Self::OverclockingLocked { .. } => Some(OVERCLOCKING_LOCKED_HINT),
            _ => None,
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;
