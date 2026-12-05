use super::{
    autotune_targets, has_mce_evidence, AutotuneAttempt, AutotuneConfig, AutotuneCoreResult,
    AutotuneOutcome, AutotunePhase, AutotuneReport, AutotuneRestoration, SAFETY_MARGIN, SEARCH_STEP,
};
use crate::bench::{CoreBenchStatus, MAX_DURATION_PER_CORE_SECS, MIN_DURATION_PER_CORE_SECS};
use crate::error::{Error, Result};
use crate::hw::identity::{CpuidInfo, HardwareContext};
use crate::hw::profiles::capabilities_for;
use crate::safety::autotune_checkpoint::new_session_id;
use crate::types::{Codename, CoreInfo};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

pub const AUTOTUNE_CHECKPOINT_SCHEMA: u32 = 1;

/// CPU and affinity information that must match exactly to continue a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutotuneIdentity {
    pub codename: Codename,
    pub cpuid: Option<CpuidInfo>,
    pub smu_version: String,
    pub topology: Vec<CoreInfo>,
    /// Sorted `(physical core index, selected Linux logical CPU)` pairs.
    pub targets: Vec<(u32, u32)>,
}

impl AutotuneIdentity {
    pub fn from_hardware(hw: &HardwareContext, targets: &[(u32, u32)]) -> Result<Self> {
        if !hw.topology.complete || hw.topology.physical_cores != hw.topology.cores.len() {
            return Err(invalid("the CPU topology is incomplete"));
        }
        let mut topology = hw.topology.cores.clone();
        topology.sort_unstable_by_key(|core| core.index);
        let identity = Self {
            codename: hw.codename,
            cpuid: hw.cpuid.clone(),
            smu_version: hw.driver.smu_version.clone(),
            topology,
            targets: targets.to_vec(),
        };
        identity.validate()?;
        Ok(identity)
    }

    fn validate(&self) -> Result<()> {
        if self.smu_version.trim().is_empty() {
            return Err(invalid("the SMU version is missing"));
        }
        if self.targets.is_empty()
            || self.targets.len() != self.topology.len()
            || !self.targets.windows(2).all(|pair| pair[0].0 < pair[1].0)
        {
            return Err(invalid("the targets must cover the physical topology in sorted order"));
        }
        let mut physical_addresses = HashSet::with_capacity(self.topology.len());
        let mut linux_cpus = HashSet::new();
        for (core, &(index, cpu)) in self.topology.iter().zip(&self.targets) {
            if core.index != index
                || !physical_addresses.insert((core.ccd, core.ccx, core.core_in_ccd))
                || core.linux_cpus.first() != Some(&cpu)
                || !core.linux_cpus.windows(2).all(|pair| pair[0] < pair[1])
                || !core.linux_cpus.iter().all(|&id| linux_cpus.insert(id))
            {
                return Err(invalid("inconsistent physical topology or Linux CPU affinity"));
            }
        }
        Ok(())
    }
}

/// Source of the CPU-only restoration target frozen for this boot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AutotuneRestoreSource {
    Original,
    ActiveProfile,
}

/// An intent was durable but no result was committed. Neither variant asserts a compute failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "kebab-case", deny_unknown_fields)]
pub enum AutotuneInterruption {
    Probe { core_index: u32, candidate: i32 },
    Verify {
        #[serde(with = "pairs")]
        vector: BTreeMap<u32, i32>,
    },
}

/// Exactly one next action associated with the journal's confirmed search prefix.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "kebab-case", deny_unknown_fields)]
pub enum AutotuneCursor {
    Neutral,
    SearchReady {
        core_index: u32,
        last_pass: i32,
        first_fail: Option<i32>,
    },
    ProbeArmed {
        core_index: u32,
        last_pass: i32,
        first_fail: Option<i32>,
        candidate: i32,
    },
    VerifyReady {
        #[serde(with = "pairs")]
        vector: BTreeMap<u32, i32>,
    },
    VerifyArmed {
        #[serde(with = "pairs")]
        vector: BTreeMap<u32, i32>,
    },
    RestorePending {
        outcome: AutotuneOutcome,
        #[serde(with = "pairs::optional")]
        candidate_vector: Option<BTreeMap<u32, i32>>,
        error: Option<String>,
    },
    Finished {
        #[serde(with = "CheckpointReport")]
        report: AutotuneReport,
    },
}

/// The persistent CPU-only state of one system-wide Auto Tune session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutotuneCheckpoint {
    pub schema: u32,
    pub session_id: String,
    /// Zero is used only by an unpublished checkpoint; the first durable revision is one.
    pub revision: u64,
    pub boot_id: String,
    #[serde(with = "pairs")]
    pub original_co: BTreeMap<u32, i32>,
    #[serde(with = "pairs")]
    pub restore_co: BTreeMap<u32, i32>,
    pub restore_source: AutotuneRestoreSource,
    pub config: AutotuneConfig,
    pub identity: AutotuneIdentity,
    pub driver_path: PathBuf,
    pub cores: Vec<AutotuneCoreResult>,
    pub attempts: Vec<AutotuneAttempt>,
    pub interruptions: Vec<AutotuneInterruption>,
    pub cursor: AutotuneCursor,
}

impl AutotuneCheckpoint {
    pub fn new(
        boot_id: String,
        config: AutotuneConfig,
        identity: AutotuneIdentity,
        driver_path: PathBuf,
        original_co: BTreeMap<u32, i32>,
    ) -> Result<Self> {
        let cores = original_co
            .iter()
            .map(|(&index, &original)| AutotuneCoreResult {
                index,
                original,
                deepest_passed: None,
                floor_reached: false,
            })
            .collect();
        let checkpoint = Self {
            schema: AUTOTUNE_CHECKPOINT_SCHEMA,
            session_id: new_session_id()?,
            revision: 0,
            boot_id,
            restore_co: original_co.clone(),
            original_co,
            restore_source: AutotuneRestoreSource::Original,
            config,
            identity,
            driver_path,
            cores,
            attempts: Vec::new(),
            interruptions: Vec::new(),
            cursor: AutotuneCursor::Neutral,
        };
        checkpoint.validate()?;
        Ok(checkpoint)
    }

    /// Match the recorded hardware and driver path against a fresh detection before any writes.
    pub fn validate_for(&self, hw: &HardwareContext, driver_path: &Path) -> Result<()> {
        let targets = autotune_targets(hw, &self.config)?;
        if self.driver_path.as_path() != driver_path
            || self.identity != AutotuneIdentity::from_hardware(hw, &targets)?
        {
            return Err(invalid("the CPU, SMU version, topology, affinity or driver path has changed"));
        }
        Ok(())
    }

    /// Verify checkpoint structure and consistency without reading or writing hardware.
    pub fn validate(&self) -> Result<()> {
        if self.schema != AUTOTUNE_CHECKPOINT_SCHEMA {
            return Err(invalid(format!("unsupported schema {}", self.schema)));
        }
        if [&self.session_id, &self.boot_id]
            .into_iter()
            .any(|id| id.is_empty() || id.chars().any(|ch| ch.is_whitespace() || ch.is_control()))
            || self.driver_path.as_os_str().is_empty()
        {
            return Err(invalid("missing or invalid session, boot or driver identifier"));
        }
        self.identity.validate()?;
        let bounds = capabilities_for(self.identity.codename)
            .and_then(|caps| caps.co_bounds)
            .ok_or_else(|| invalid("the recorded CPU has no supported Curve Optimizer bounds"))?;
        let floor = self.config.floor;
        if !(bounds.soft_min..=-1).contains(&floor)
            || !(MIN_DURATION_PER_CORE_SECS..=MAX_DURATION_PER_CORE_SECS)
                .contains(&self.config.probe_secs)
            || !(self.config.probe_secs..=MAX_DURATION_PER_CORE_SECS)
                .contains(&self.config.verify_secs)
        {
            return Err(invalid("invalid search floor or workload duration"));
        }
        for (label, vector) in [("original", &self.original_co), ("restore", &self.restore_co)] {
            if vector.keys().copied().ne(self.identity.targets.iter().map(|&(index, _)| index))
                || vector.values().any(|co| !(bounds.min..=bounds.max).contains(co))
            {
                return Err(invalid(format!("invalid {label} Curve Optimizer vector")));
            }
        }
        if self.restore_source == AutotuneRestoreSource::Original && self.restore_co != self.original_co {
            return Err(invalid("the original restoration source does not match the original offsets"));
        }
        self.validate_progress()
    }

    pub(crate) fn validate_progress(&self) -> Result<()> {
        let floor = self.config.floor;
        let passed = self.validate_cores()?;
        for attempt in &self.attempts {
            let target = self.target_position(attempt.core_index)?;
            if self.identity.targets[target].1 != attempt.logical_cpu
                || !(floor..=0).contains(&attempt.co)
                || (attempt.phase == AutotunePhase::Neutral && attempt.co != 0)
                || attempt.result.as_ref().is_some_and(|result| !result.duration_secs.is_finite())
            {
                return Err(invalid("invalid observed workload attempt"));
            }
        }
        let interruptions = self.validate_interruptions(passed)?;
        match &self.cursor {
            AutotuneCursor::Neutral => {
                if passed != 0 || !self.interruptions.is_empty()
                    || self.attempts.iter().any(|attempt| attempt.phase != AutotunePhase::Neutral)
                {
                    return Err(invalid("the neutral cursor has search or verification results"));
                }
            }
            AutotuneCursor::SearchReady { core_index, last_pass, first_fail }
            | AutotuneCursor::ProbeArmed { core_index, last_pass, first_fail, .. } => {
                let position = self.target_position(*core_index)?;
                if position + 1 != passed
                    || self.cores[position].deepest_passed != Some(*last_pass)
                    || first_fail.is_some_and(|offset| !(floor..*last_pass).contains(&offset))
                    || interruptions.verify_offset != 0
                    || interruptions.zero_verify
                    || interruptions.probe.is_some_and(|(index, candidate)| {
                        index > *core_index || (index == *core_index && !first_fail.is_some_and(|failed| failed >= candidate))
                    })
                {
                    return Err(invalid("the search cursor does not match its passing prefix or bounds"));
                }
                if let AutotuneCursor::ProbeArmed { candidate, .. } = &self.cursor {
                    if next_candidate(floor, *last_pass, *first_fail) != Some(*candidate) {
                        return Err(invalid("the armed candidate does not match the search bounds"));
                    }
                }
            }
            AutotuneCursor::VerifyReady { vector } | AutotuneCursor::VerifyArmed { vector } => {
                self.validate_verify_vector(passed, &interruptions, vector)?;
            }
            AutotuneCursor::RestorePending { outcome, candidate_vector, .. } => {
                self.validate_recommendation(passed, &interruptions, *outcome, candidate_vector.as_ref())?;
            }
            AutotuneCursor::Finished { report } => {
                self.validate_recommendation(passed, &interruptions, report.outcome, report.recommendation.as_ref())?;
                if report.restoration == AutotuneRestoration::Failed
                    || report.restore_error.is_some()
                    || report.cores != self.cores
                    || report.attempts != self.attempts
                    || report.restore_co != self.restore_co
                {
                    return Err(invalid("the finished report does not match the restored session"));
                }
            }
        }
        Ok(())
    }

    fn validate_cores(&self) -> Result<usize> {
        if self.cores.len() != self.original_co.len() {
            return Err(invalid("the core results do not cover all targets"));
        }
        let mut passed = 0;
        for (position, (core, (&index, &original))) in self.cores.iter().zip(&self.original_co).enumerate() {
            if core.index != index || core.original != original || core.floor_reached != (core.deepest_passed == Some(self.config.floor)) {
                return Err(invalid("the core results do not match their original offsets or floor"));
            }
            if let Some(offset) = core.deepest_passed {
                if position != passed || !(self.config.floor..=0).contains(&offset) {
                    return Err(invalid("the passing core results must form a sorted prefix within the search bounds"));
                }
                passed += 1;
            }
        }
        Ok(passed)
    }

    fn target_position(&self, core_index: u32) -> Result<usize> {
        self.identity.targets.binary_search_by_key(&core_index, |&(index, _)| index)
            .map_err(|_| invalid(format!("unknown physical core {core_index}")))
    }

    fn validate_interruptions(&self, passed: usize) -> Result<InterruptionState> {
        let mut state = InterruptionState::default();
        for interruption in &self.interruptions {
            match interruption {
                AutotuneInterruption::Probe { core_index, candidate } => {
                    let position = self.target_position(*core_index)?;
                    if state.verify_offset != 0 || state.zero_verify
                        || position >= passed
                        || !(self.config.floor..self.cores[position].deepest_passed.unwrap_or(0)).contains(candidate)
                        || state.probe.is_some_and(|(index, previous)| {
                            index > *core_index || (index == *core_index && previous >= *candidate)
                        })
                    {
                        return Err(invalid("an interrupted probe does not match the search bounds"));
                    }
                    state.probe = Some((*core_index, *candidate));
                }
                AutotuneInterruption::Verify { vector } => {
                    self.validate_verify_vector(passed, &state, vector)?;
                    state.zero_verify = vector.values().all(|&co| co == 0);
                    if !state.zero_verify {
                        state.verify_offset += SAFETY_MARGIN;
                    }
                }
            }
        }
        Ok(state)
    }

    fn validate_verify_vector(&self, passed: usize, interruptions: &InterruptionState, vector: &BTreeMap<u32, i32>) -> Result<()> {
        if passed != self.cores.len() || vector.len() != passed || interruptions.zero_verify {
            return Err(invalid("invalid verification vector or incomplete search prefix"));
        }
        for (core, (&index, &offset)) in self.cores.iter().zip(vector) {
            let expected = (core.deepest_passed.unwrap_or(0) + SAFETY_MARGIN + interruptions.verify_offset).min(0);
            if index != core.index || offset != expected {
                return Err(invalid("the verification vector does not match the search results and interruptions"));
            }
        }
        Ok(())
    }

    fn validate_recommendation(
        &self,
        passed: usize,
        interruptions: &InterruptionState,
        outcome: AutotuneOutcome,
        vector: Option<&BTreeMap<u32, i32>>,
    ) -> Result<()> {
        match (outcome, vector) {
            (AutotuneOutcome::Completed, Some(vector)) => {
                self.validate_verify_vector(passed, interruptions, vector)?;
                self.validate_final_verification(vector)
            }
            (AutotuneOutcome::Failed | AutotuneOutcome::Cancelled, None) => Ok(()),
            _ => Err(invalid("only a completed session can carry a verified recommendation")),
        }
    }

    fn validate_final_verification(&self, vector: &BTreeMap<u32, i32>) -> Result<()> {
        let unproven = || invalid("the final Verify results do not prove the recommended offsets");
        let first = self.attempts.len().checked_sub(vector.len()).ok_or_else(unproven)?;
        let (history, verification) = self.attempts.split_at(first);
        // A whole Verify pass is committed at once. Interrupted passes only leave intents,
        // never partial results that could be combined with those of a later pass.
        if history.iter().any(|attempt| attempt.phase == AutotunePhase::Verify) {
            return Err(unproven());
        }
        let mut seen = HashSet::with_capacity(vector.len());
        for attempt in verification {
            let result = attempt.result.as_ref().ok_or_else(unproven)?;
            if attempt.phase != AutotunePhase::Verify
                || vector.get(&attempt.core_index) != Some(&attempt.co)
                || !seen.insert(attempt.core_index)
                || result.core_index != attempt.core_index
                || result.logical_cpu != attempt.logical_cpu
                || result.pass != 1
                || result.status != CoreBenchStatus::Passed
                || result.iterations == 0
                || has_mce_evidence(result)
            {
                return Err(unproven());
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct InterruptionState {
    probe: Option<(u32, i32)>,
    verify_offset: i32,
    zero_verify: bool,
}

pub(super) fn next_candidate(floor: i32, last_pass: i32, first_fail: Option<i32>) -> Option<i32> {
    if last_pass <= floor {
        return None;
    }
    match first_fail {
        Some(rejected) if last_pass - rejected > 1 => Some(last_pass - (last_pass - rejected) / 2),
        Some(_) => None,
        None => Some(last_pass.saturating_sub(SEARCH_STEP).max(floor)),
    }
}

fn invalid(reason: impl std::fmt::Display) -> Error {
    Error::InvalidInput(format!("Auto Tune checkpoint: {reason}"))
}

// Keep ordinary report JSON compatible. In the checkpoint, including the embedded report,
// all maps of core offsets are pairs so duplicate keys cannot be silently overwritten.
#[derive(Deserialize, Serialize)]
#[serde(remote = "AutotuneReport", deny_unknown_fields)]
struct CheckpointReport {
    outcome: AutotuneOutcome,
    attempts: Vec<AutotuneAttempt>,
    cores: Vec<AutotuneCoreResult>,
    #[serde(with = "pairs::optional")]
    recommendation: Option<BTreeMap<u32, i32>>,
    #[serde(with = "pairs")]
    restore_co: BTreeMap<u32, i32>,
    restoration: AutotuneRestoration,
    error: Option<String>,
    restore_error: Option<String>,
}

mod pairs {
    use serde::de::{Error, SeqAccess, Visitor};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::collections::BTreeMap;
    use std::fmt;

    pub(super) fn serialize<S: Serializer>(value: &BTreeMap<u32, i32>, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(value)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<BTreeMap<u32, i32>, D::Error> {
        struct OffsetPairs;

        impl<'de> Visitor<'de> for OffsetPairs {
            type Value = BTreeMap<u32, i32>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("pairs of physical core index and Curve Optimizer offset")
            }

            fn visit_seq<S: SeqAccess<'de>>(self, mut sequence: S) -> Result<Self::Value, S::Error> {
                let mut offsets = BTreeMap::new();
                while let Some((core, co)) = sequence.next_element()? {
                    if offsets.insert(core, co).is_some() {
                        return Err(S::Error::custom(format_args!("duplicate Curve Optimizer offset for core {core}")));
                    }
                }
                Ok(offsets)
            }
        }

        deserializer.deserialize_seq(OffsetPairs)
    }

    pub(super) mod optional {
        use super::*;

        #[derive(Serialize)]
        struct BorrowedPairs<'a>(#[serde(serialize_with = "super::serialize")] &'a BTreeMap<u32, i32>);

        #[derive(Deserialize)]
        struct OwnedPairs(#[serde(deserialize_with = "super::deserialize")] BTreeMap<u32, i32>);

        pub(in super::super) fn serialize<S: Serializer>(value: &Option<BTreeMap<u32, i32>>, serializer: S) -> Result<S::Ok, S::Error> {
            value.as_ref().map(BorrowedPairs).serialize(serializer)
        }

        pub(in super::super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<BTreeMap<u32, i32>>, D::Error> {
            Ok(Option::<OwnedPairs>::deserialize(deserializer)?.map(|pairs| pairs.0))
        }
    }
}
