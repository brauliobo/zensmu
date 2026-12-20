//! Dry-run planning and confirmation modal builders on `App`.

use super::app::App;
use super::format::format_signed_margin;
use super::types::{
    ConfirmAction, ConfirmModal, FlashKind, MailboxState, SysfsTuneRequest, TuneParam, TuneValue,
};
use zensmu_core::error::Error;
use zensmu_core::hw::identity::HardwareContext;
use zensmu_core::ops::apu::{self, ApuSetRequest};
use zensmu_core::ops::co;
use zensmu_core::ops::pbo::{self, PboSetRequest};
use zensmu_core::ops::shaper;
use zensmu_core::session;
use zensmu_core::transport::SmuTransport;
use zensmu_core::types::{FreqTier, PlannedOp, ShaperTierMargins, TempBand};

impl App {
    // -----------------------------------------------------------------------
    // Dry-run preview & safe execution (flocked transport + snapshot + verify)
    // -----------------------------------------------------------------------

    pub(super) fn current_co_all_summary(&self) -> Option<String> {
        let snap = self.co_state.as_loaded()?;
        let first = snap.cores.first()?;
        if snap.cores.iter().all(|c| c.margin == first.margin) {
            Some(format_signed_margin(first.margin))
        } else {
            Some("mixed".to_string())
        }
    }

    pub(super) fn staged_int(&self, param: TuneParam) -> Option<i32> {
        self.staged.get(&param).and_then(|v| v.as_int())
    }

    pub(super) fn staged_u32(&self, param: TuneParam) -> Option<u32> {
        self.staged_int(param).and_then(|v| u32::try_from(v).ok())
    }

    pub(super) fn enrich_op_current(&self, op: &mut PlannedOp, rules: &[(&str, TuneParam, &str)]) {
        if op.current.is_some() {
            return;
        }
        for &(prefix, param, suffix) in rules {
            if op.description.starts_with(prefix) {
                op.current = self
                    .live_param_value(param)
                    .and_then(TuneValue::as_int)
                    .map(|v| format!("{v}{suffix}"));
                return;
            }
        }
    }

    pub(super) fn collect_staged_shaper_tiers(
        &self,
        hw: &HardwareContext,
    ) -> Vec<(FreqTier, ShaperTierMargins)> {
        if hw.capabilities.set_curve_shaper.is_none()
            || matches!(self.shaper_state, MailboxState::FirmwareUnsupported(_))
        {
            return Vec::new();
        }
        let live_cs = self.shaper_state.as_loaded().copied().unwrap_or_default();
        let mut tiers = Vec::new();
        for tier in FreqTier::ALL {
            let s_low = self.staged_int(TuneParam::Shaper {
                tier,
                band: TempBand::Low,
            });
            let s_med = self.staged_int(TuneParam::Shaper {
                tier,
                band: TempBand::Med,
            });
            let s_high = self.staged_int(TuneParam::Shaper {
                tier,
                band: TempBand::High,
            });
            if s_low.is_some() || s_med.is_some() || s_high.is_some() {
                let base = live_cs.tier(tier);
                tiers.push((
                    tier,
                    ShaperTierMargins {
                        low: s_low.map(|v| v as i8).unwrap_or(base.low),
                        med: s_med.map(|v| v as i8).unwrap_or(base.med),
                        high: s_high.map(|v| v as i8).unwrap_or(base.high),
                    },
                ));
            }
        }
        tiers
    }

    pub(super) fn collect_staged_pbo_request(&self) -> Option<PboSetRequest> {
        let req = PboSetRequest {
            ppt_w: self.staged_u32(TuneParam::PboPpt),
            tdc_a: self.staged_u32(TuneParam::PboTdc),
            edc_a: self.staged_u32(TuneParam::PboEdc),
            tctl_c: self.staged_u32(TuneParam::PboTctl),
            scalar: self.staged_u32(TuneParam::PboScalar),
            fmax_mhz: self.staged_u32(TuneParam::PboFmax),
        };
        (req != PboSetRequest::default()).then_some(req)
    }

    pub(super) fn collect_staged_apu_request(&self) -> Option<ApuSetRequest> {
        let req = ApuSetRequest {
            stapm_w: self.staged_u32(TuneParam::ApuStapm),
            stapm_time_s: self.staged_u32(TuneParam::ApuStapmTime),
            fast_w: self.staged_u32(TuneParam::ApuFast),
            slow_w: self.staged_u32(TuneParam::ApuSlow),
            slow_time_s: self.staged_u32(TuneParam::ApuSlowTime),
            apu_slow_w: self.staged_u32(TuneParam::ApuApuSlow),
            tdc_soc_a: self.staged_u32(TuneParam::ApuTdcSoc),
            edc_soc_a: self.staged_u32(TuneParam::ApuEdcSoc),
            apu_skin_temp_c: self.staged_u32(TuneParam::ApuSkinTemp),
            dgpu_skin_temp_c: self.staged_u32(TuneParam::ApuDgpuSkinTemp),
            power_mode: self
                .staged
                .get(&TuneParam::ApuPowerMode)
                .and_then(|v| v.as_power_mode()),
        };
        (!req.is_empty()).then_some(req)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn plan_staged_ops(
        &self,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
        co_all: Option<i32>,
        co_cores: &[(u32, i32)],
        co_igpu: Option<i32>,
        shaper_tiers: &[(FreqTier, ShaperTierMargins)],
        pbo_req: Option<&PboSetRequest>,
        apu_req: Option<&ApuSetRequest>,
        allow_extreme: bool,
    ) -> zensmu_core::Result<Vec<PlannedOp>> {
        const PBO_ENRICH_RULES: &[(&str, TuneParam, &str)] = &[
            ("Set PPT", TuneParam::PboPpt, " W"),
            ("Set TDC", TuneParam::PboTdc, " A"),
            ("Set EDC", TuneParam::PboEdc, " A"),
            ("Set Tctl", TuneParam::PboTctl, " C"),
            ("Set PBO scalar", TuneParam::PboScalar, "x"),
            ("Set Fmax", TuneParam::PboFmax, " MHz"),
        ];
        const APU_ENRICH_RULES: &[(&str, TuneParam, &str)] = &[
            ("Set APU STAPM limit", TuneParam::ApuStapm, " W"),
            ("Set APU Fast PPT", TuneParam::ApuFast, " W"),
            ("Set APU Slow PPT limit", TuneParam::ApuSlow, " W"),
            ("Set APU-only Slow PPT", TuneParam::ApuApuSlow, " W"),
            ("Set APU SoC TDC", TuneParam::ApuTdcSoc, " A"),
            ("Set APU SoC EDC", TuneParam::ApuEdcSoc, " A"),
            ("Set APU skin", TuneParam::ApuSkinTemp, " C"),
            ("Set dGPU skin", TuneParam::ApuDgpuSkinTemp, " C"),
        ];

        zensmu_core::safety::bounds::validate_ppt_aliases(
            hw.codename,
            pbo_req.and_then(|req| req.ppt_w),
            apu_req.and_then(|req| req.fast_w),
        )?;
        let mut ops = Vec::new();
        if let Some(m) = co_all {
            let mut v = co::set_co_all(transport, hw, m, allow_extreme, true)?;
            for op in &mut v {
                if op.current.is_none() {
                    op.current = self.current_co_all_summary();
                }
            }
            ops.extend(v);
        }
        if !co_cores.is_empty() {
            let mut v = co::set_co_cores(transport, hw, co_cores, allow_extreme, true)?;
            for (op, &(idx, _)) in v.iter_mut().zip(co_cores.iter()) {
                if op.current.is_none() {
                    op.current = self
                        .live_param_value(TuneParam::CoCore(idx))
                        .and_then(TuneValue::as_int)
                        .map(|m| format_signed_margin(m as i16));
                }
            }
            ops.extend(v);
        }
        if let Some(m) = co_igpu {
            let mut op = co::set_igpu_co(transport, hw, m, allow_extreme, true)?;
            if op.current.is_none() {
                op.current = self
                    .live_param_value(TuneParam::CoIgpu)
                    .and_then(TuneValue::as_int)
                    .map(|v| format_signed_margin(v as i16));
            }
            ops.push(op);
        }
        for &(tier, margins) in shaper_tiers {
            let mut op =
                shaper::set_curve_shaper_tier(transport, hw, tier, margins, allow_extreme, true)?;
            if op.current.is_none() {
                op.current = self.shaper_state.as_loaded().map(|cs| {
                    let cur = cs.tier(tier);
                    format!("low={},med={},high={}", cur.low, cur.med, cur.high)
                });
            }
            ops.push(op);
        }
        if let Some(req) = pbo_req {
            let mut v = pbo::set_pbo(transport, hw, req, allow_extreme, true)?;
            for op in &mut v {
                self.enrich_op_current(op, PBO_ENRICH_RULES);
            }
            ops.extend(v);
        }
        if let Some(req) = apu_req {
            let mut v = apu::set_apu(transport, hw, req, allow_extreme, true)?;
            for op in &mut v {
                self.enrich_op_current(op, APU_ENRICH_RULES);
            }
            ops.extend(v);
        }
        Ok(ops)
    }

    pub(super) fn open_staged_dry_run_modal(
        &mut self,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
    ) {
        if self.staged.is_empty() {
            self.set_flash_kind("No staged changes to preview", FlashKind::Warn);
            return;
        }

        let co_all = self.staged_int(TuneParam::CoAll);
        let co_cores: Vec<(u32, i32)> = hw
            .topology
            .cores
            .iter()
            .filter_map(|core| {
                self.staged_int(TuneParam::CoCore(core.index))
                    .map(|val| (core.index, val))
            })
            .collect();
        let co_igpu = self.staged_int(TuneParam::CoIgpu);
        let shaper_tiers = self.collect_staged_shaper_tiers(hw);
        let pbo_req = self.collect_staged_pbo_request();
        let apu_req = self.collect_staged_apu_request();
        let sysfs_req = self.collect_staged_sysfs_request();

        // Check Fmax soft delta in dry-run (since pbo::set_pbo skips live get_fmax in dry_run)
        if let Some(fmax) = pbo_req.as_ref().and_then(|r| r.fmax_mhz) {
            if !self.allow_extreme {
                if let Some(cur) = self.pbo_state.as_loaded().and_then(|p| p.fmax_mhz) {
                    let ceiling = zensmu_core::safety::bounds::fmax_soft_max_mhz(Some(cur));
                    if fmax > ceiling {
                        self.set_flash_kind(
                            format!(
                                "Extreme blocked: fmax {fmax} > {ceiling} MHz (press 'x' for Allow Extreme)"
                            ),
                            FlashKind::Error,
                        );
                        return;
                    }
                }
            }
        }

        let allow_extreme = self.allow_extreme;
        match self.plan_staged_ops(
            transport,
            hw,
            co_all,
            &co_cores,
            co_igpu,
            &shaper_tiers,
            pbo_req.as_ref(),
            apu_req.as_ref(),
            allow_extreme,
        ) {
            Ok(mut ops) => {
                if let Some(ref sr) = sysfs_req {
                    match self.plan_sysfs_ops(sr) {
                        Ok(sys_ops) => ops.extend(sys_ops),
                        Err(err) => {
                            self.set_flash_kind(
                                format!("Sysfs plan error: {err}"),
                                FlashKind::Error,
                            );
                            return;
                        }
                    }
                }
                if ops.is_empty() {
                    self.set_flash_kind("No operations to apply", FlashKind::Warn);
                    return;
                }
                let subtitle = format!(
                    "{} operation(s) validated · dry-run passed · zero writes sent yet",
                    ops.len()
                );
                self.confirm_modal = Some(ConfirmModal::ops_modal(
                    " Dry-Run Preview — Apply Staged Tuning ",
                    subtitle,
                    ConfirmAction::ApplyStaged {
                        co_all,
                        co_cores,
                        co_igpu,
                        shaper_tiers,
                        pbo: pbo_req,
                        apu: apu_req,
                        sysfs: sysfs_req,
                    },
                    ops,
                    allow_extreme,
                ));
            }
            Err(Error::ExtremeValueBlocked {
                field,
                value,
                threshold,
            }) => {
                self.set_flash_kind(
                    format!(
                        "Blocked: {field}={value} violates soft limit {threshold} (press 'x' for Extreme)"
                    ),
                    FlashKind::Error,
                );
            }
            Err(err) => {
                self.set_flash_kind(format!("Dry-run failed: {err}"), FlashKind::Error);
            }
        }
    }

    pub(super) fn open_snapshot_restore_modal(
        &mut self,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
        boot_baseline: bool,
    ) {
        let (label, loaded) = if boot_baseline {
            (
                "boot-baseline.json",
                self.snapshot_store.load_boot_baseline(),
            )
        } else {
            ("last-state.json", self.snapshot_store.load_last_state())
        };

        let snap = match loaded {
            Ok(Some(s)) => s,
            Ok(None) => {
                self.set_flash_kind(format!("No {label} snapshot found"), FlashKind::Warn);
                return;
            }
            Err(err) => {
                self.set_flash_kind(format!("Failed to load {label}: {err}"), FlashKind::Error);
                return;
            }
        };

        match session::apply_snapshot(transport, hw, &snap, true, true) {
            Ok(ops) if ops.is_empty() => {
                self.set_flash_kind(format!("Hardware already matches {label}"), FlashKind::Info);
            }
            Ok(ops) => {
                let (title, action) = if boot_baseline {
                    (
                        " Dry-Run Preview — Reset to Boot Baseline ",
                        ConfirmAction::ResetBootBaseline(snap),
                    )
                } else {
                    (
                        " Dry-Run Preview — Rollback to Last State ",
                        ConfirmAction::Rollback(snap),
                    )
                };
                let subtitle =
                    format!("Restoring {label} · {} SMU operation(s) planned", ops.len());
                self.confirm_modal =
                    Some(ConfirmModal::ops_modal(title, subtitle, action, ops, true));
            }
            Err(err) => {
                self.set_flash_kind(format!("Snapshot dry-run failed: {err}"), FlashKind::Error);
            }
        }
    }

    pub(super) fn plan_reset_co_zero_ops(
        &self,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
    ) -> zensmu_core::Result<Vec<PlannedOp>> {
        let mut ops = Vec::new();
        if hw.capabilities.set_co_all_cores.is_some() {
            let mut v = co::set_co_all(transport, hw, 0, false, true)?;
            for op in &mut v {
                if op.current.is_none() {
                    op.current = self.current_co_all_summary();
                }
            }
            ops.extend(v);
        } else if hw.capabilities.set_co_per_core.is_some() {
            let pairs: Vec<(u32, i32)> = hw.topology.cores.iter().map(|c| (c.index, 0)).collect();
            let mut v = co::set_co_cores(transport, hw, &pairs, false, true)?;
            for (op, &(idx, _)) in v.iter_mut().zip(pairs.iter()) {
                if op.current.is_none() {
                    op.current = self
                        .live_param_value(TuneParam::CoCore(idx))
                        .and_then(TuneValue::as_int)
                        .map(|m| format_signed_margin(m as i16));
                }
            }
            ops.extend(v);
        } else {
            return Err(Error::UnsupportedCapability {
                capability: "curve_optimizer",
                codename: hw.codename.display_name().to_string(),
            });
        }

        if hw.capabilities.set_igpu_co.is_some() {
            let mut op = co::set_igpu_co(transport, hw, 0, false, true)?;
            if op.current.is_none() {
                op.current = self
                    .live_param_value(TuneParam::CoIgpu)
                    .and_then(TuneValue::as_int)
                    .map(|v| format_signed_margin(v as i16));
            }
            ops.push(op);
        }
        Ok(ops)
    }

    pub(super) fn open_reset_co_zero_modal(
        &mut self,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
    ) {
        match self.plan_reset_co_zero_ops(transport, hw) {
            Ok(ops) => {
                let subtitle = format!("{} SMU operation(s) to reset CO margins to 0", ops.len());
                self.confirm_modal = Some(ConfirmModal::ops_modal(
                    " Dry-Run Preview — Reset Curve Optimizer to 0 ",
                    subtitle,
                    ConfirmAction::ResetCoZero,
                    ops,
                    false,
                ));
            }
            Err(err) => {
                self.set_flash_kind(format!("CO reset unavailable: {err}"), FlashKind::Error);
            }
        }
    }

    pub(super) fn open_reset_stock_modal(
        &mut self,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
    ) {
        match session::reset_to_stock(transport, hw, true) {
            Ok(ops) if ops.is_empty() => {
                self.set_flash_kind(
                    "Hardware already matches factory stock defaults",
                    FlashKind::Info,
                );
            }
            Ok(ops) => {
                let subtitle = format!(
                    "{} SMU operation(s) to revert to factory stock (CO=0 · fused PBO limits)",
                    ops.len()
                );
                self.confirm_modal = Some(ConfirmModal::ops_modal(
                    " Dry-Run Preview — Revert to Factory Stock ",
                    subtitle,
                    ConfirmAction::ResetStock,
                    ops,
                    false,
                ));
            }
            Err(err) => {
                self.set_flash_kind(format!("Stock reset unavailable: {err}"), FlashKind::Error);
            }
        }
    }

    pub(super) fn collect_staged_sysfs_request(&self) -> Option<SysfsTuneRequest> {
        let discrete = |p: TuneParam| -> Option<String> {
            let idx = self.staged.get(&p)?.as_discrete_idx()?;
            self.discrete_options(p).get(idx).cloned()
        };
        let req = SysfsTuneRequest {
            boost: self.staged_int(TuneParam::CpufreqBoost).map(|v| v != 0),
            max_mhz: self.staged_u32(TuneParam::CpufreqMaxMhz),
            governor: discrete(TuneParam::CpufreqGovernor),
            epp: discrete(TuneParam::CpufreqEpp),
            ppd_profile: discrete(TuneParam::PpdProfile),
            acpi_platform_profile: discrete(TuneParam::AcpiPlatformProfile),
            npu_power_mode: discrete(TuneParam::NpuPowerMode)
                .as_deref()
                .and_then(zensmu_core::ops::npu::NpuPowerMode::parse),
            smt: self.staged_int(TuneParam::CpuSmt).map(|v| v != 0),
        };
        (!req.is_empty()).then_some(req)
    }

    pub(super) fn plan_sysfs_ops(
        &self,
        req: &SysfsTuneRequest,
    ) -> zensmu_core::Result<Vec<PlannedOp>> {
        use zensmu_core::safety::conflicts;
        let mut ops = Vec::new();
        let push_sysfs =
            |ops: &mut Vec<PlannedOp>, desc: &str, current: Option<String>, target: String| {
                ops.push(PlannedOp {
                    mailbox: zensmu_core::types::Mailbox::Mp1,
                    opcode: 0,
                    args: [0; 6],
                    description: desc.to_string(),
                    current,
                    target,
                    readback_unavailable: false,
                    rollback_target: None,
                });
            };
        if let Some(b) = req.boost {
            let _ = conflicts::set_cpufreq_boost(b, true)?;
            push_sysfs(
                &mut ops,
                "Set cpufreq boost (sysfs)",
                self.acpi_report
                    .cpufreq
                    .as_ref()
                    .and_then(|c| c.boost)
                    .map(|v| if v { "on (1)".into() } else { "off (0)".into() }),
                if b { "on (1)".into() } else { "off (0)".into() },
            );
        }
        if let Some(mhz) = req.max_mhz {
            let _ = conflicts::set_cpufreq_max_freq_mhz(mhz, true)?;
            push_sysfs(
                &mut ops,
                "Set cpufreq scaling_max_freq",
                self.acpi_report
                    .cpufreq
                    .as_ref()
                    .and_then(|c| c.scaling_max_khz)
                    .map(|k| format!("{} MHz", k / 1000)),
                format!("{mhz} MHz"),
            );
        }
        if let Some(ref gov) = req.governor {
            let _ = conflicts::set_cpufreq_governor(gov, true)?;
            push_sysfs(
                &mut ops,
                "Set cpufreq scaling_governor",
                self.acpi_report
                    .cpufreq
                    .as_ref()
                    .and_then(|c| c.governor.clone()),
                gov.clone(),
            );
        }
        if let Some(ref epp) = req.epp {
            let _ = conflicts::set_cpufreq_epp(epp, true)?;
            push_sysfs(
                &mut ops,
                "Set energy_performance_preference (EPP)",
                self.acpi_report
                    .cpufreq
                    .as_ref()
                    .and_then(|c| c.epp.clone()),
                epp.clone(),
            );
        }
        if let Some(ref ppd) = req.ppd_profile {
            let _ = conflicts::set_ppd_profile(ppd, true)?;
            push_sysfs(
                &mut ops,
                "Set power-profiles-daemon profile",
                self.acpi_report
                    .active_daemons
                    .iter()
                    .find(|d| d.service == "power-profiles-daemon.service")
                    .and_then(|d| d.active_profile.clone()),
                ppd.clone(),
            );
        }
        if let Some(ref plat) = req.acpi_platform_profile {
            let _ = conflicts::set_acpi_platform_profile(plat, true)?;
            push_sysfs(
                &mut ops,
                "Set ACPI platform_profile",
                self.acpi_report.platform_profile.clone(),
                plat.clone(),
            );
        }
        if let Some(mode) = req.npu_power_mode {
            let npu_req = zensmu_core::ops::npu::NpuSetRequest {
                power_mode: Some(mode),
                ..Default::default()
            };
            let _ = zensmu_core::ops::npu::set_npu_state(&npu_req, true)?;
            push_sysfs(
                &mut ops,
                "Set AMD XDNA NPU power mode (amdxdna)",
                self.npu.power_mode.map(|m| m.as_str().to_string()),
                mode.as_str().to_string(),
            );
        }
        if let Some(smt) = req.smt {
            let _ = conflicts::set_cpu_smt(smt, true)?;
            push_sysfs(
                &mut ops,
                "Set CPU SMT (Threads)",
                self.acpi_report
                    .cpufreq
                    .as_ref()
                    .and_then(|c| c.smt_active)
                    .map(|a| if a { "on (1)".into() } else { "off (0)".into() }),
                if smt {
                    "on (1)".into()
                } else {
                    "off (0)".into()
                },
            );
        }
        Ok(ops)
    }

    pub(super) fn persist_enable_steps(&self, profile_step: String) -> Vec<(String, String)> {
        vec![
            ("1. Profile".to_string(), profile_step),
            (
                "2. Module".to_string(),
                format!(
                    "Ensure {} contains ryzen_smu",
                    self.persist_paths.modules_load.display()
                ),
            ),
            (
                "3. Service".to_string(),
                format!(
                    "Enable {} (boot + suspend resume with boot-loop guard)",
                    self.persist_paths.service_name
                ),
            ),
        ]
    }

    pub(super) fn open_persist_live_modal(&mut self) {
        if !self.staged.is_empty() {
            self.set_flash_kind(
                "Apply (a) or discard (u) staged changes before persisting live state",
                FlashKind::Warn,
            );
            return;
        }

        let steps = self.persist_enable_steps(format!(
            "Capture live SMU state → {}",
            self.persist_paths.active_profile.display()
        ));
        self.confirm_modal = Some(ConfirmModal::steps_modal(
            " Confirm — Persist Live State & Enable Boot Service ",
            "Save tested live SMU tuning for boot & suspend resume",
            ConfirmAction::PersistLiveAndEnable,
            steps,
            self.allow_extreme,
        ));
    }

    pub(super) fn open_toggle_service_modal(&mut self, hw: &HardwareContext) {
        if self.persist_status.service_enabled {
            let steps = vec![
                (
                    "1. Service".to_string(),
                    format!("Disable {} via systemctl", self.persist_paths.service_name),
                ),
                (
                    "2. Profile".to_string(),
                    format!(
                        "Keep {} untouched on disk (live SMU unchanged)",
                        self.persist_paths.active_profile.display()
                    ),
                ),
            ];
            self.confirm_modal = Some(ConfirmModal::steps_modal(
                " Confirm — Disable Boot Persistence Service ",
                format!(
                    "Disable {} on boot and suspend resume",
                    self.persist_paths.service_name
                ),
                ConfirmAction::ToggleBootService { enable: false },
                steps,
                false,
            ));
            return;
        }

        let needs_save = !self.persist_status.active_profile_exists
            || self.persist_status.active_profile_valid == Some(false);

        if needs_save {
            let steps = self.persist_enable_steps(format!(
                "Capture & save live SMU state → {}",
                self.persist_paths.active_profile.display()
            ));
            self.confirm_modal = Some(ConfirmModal::steps_modal(
                " Confirm — Save Live State & Enable Boot Service ",
                format!(
                    "{} not ready yet — will save live state first, then enable {}",
                    self.persist_paths.active_profile.display(),
                    self.persist_paths.service_name
                ),
                ConfirmAction::ToggleBootService { enable: true },
                steps,
                self.allow_extreme,
            ));
        } else {
            let steps = self.persist_enable_steps(format!(
                "Validate {} for {}",
                self.persist_paths.active_profile.display(),
                hw.codename.display_name()
            ));
            self.confirm_modal = Some(ConfirmModal::steps_modal(
                " Confirm — Enable Boot Persistence Service ",
                format!(
                    "Enable {} using existing {}",
                    self.persist_paths.service_name,
                    self.persist_paths.active_profile.display()
                ),
                ConfirmAction::ToggleBootService { enable: true },
                steps,
                self.allow_extreme,
            ));
        }
    }

    pub(super) fn open_clear_boot_guard_modal(&mut self) {
        if !self.persist_status.boot_guard_tripped {
            self.set_flash("Boot-loop guard is already clear");
            return;
        }
        let steps = vec![
            (
                "1. Guard".to_string(),
                format!(
                    "Remove tripped sentinel {}",
                    self.persist_paths.guard_path.display()
                ),
            ),
            (
                "2. Boot".to_string(),
                format!(
                    "Allow {} to auto-apply on next boot",
                    self.persist_paths.service_name
                ),
            ),
        ];
        self.confirm_modal = Some(ConfirmModal::steps_modal(
            " Confirm — Clear Boot-Loop Crash Guard ",
            "Clear tripped sentinel after confirming system stability",
            ConfirmAction::ClearBootGuard,
            steps,
            false,
        ));
    }

    pub(super) fn open_toggle_enforce_modal(&mut self, hw: &HardwareContext) {
        if self.persist_status.enforce_service_enabled || self.persist_status.enforce_service_active
        {
            let steps = vec![
                (
                    "1. Service".to_string(),
                    format!(
                        "Disable and stop {} via systemctl",
                        self.persist_paths.enforce_service_name
                    ),
                ),
                (
                    "2. Profile".to_string(),
                    format!(
                        "Keep {} intact on disk",
                        self.persist_paths.active_profile.display()
                    ),
                ),
            ];
            self.confirm_modal = Some(ConfirmModal::steps_modal(
                " Confirm — Disable Limit Enforce Watchdog ",
                format!(
                    "Stop automatically restoring drifted limits via {}",
                    self.persist_paths.enforce_service_name
                ),
                ConfirmAction::ToggleEnforceService { enable: false },
                steps,
                false,
            ));
            return;
        }

        let needs_save = !self.persist_status.active_profile_exists
            || self.persist_status.active_profile_valid == Some(false);
        let first_step = if needs_save {
            format!(
                "Capture & save live SMU state → {}",
                self.persist_paths.active_profile.display()
            )
        } else {
            format!(
                "Validate {} for {}",
                self.persist_paths.active_profile.display(),
                hw.codename.display_name()
            )
        };
        let steps = vec![
            ("1. Profile".to_string(), first_step),
            (
                "2. Watch".to_string(),
                format!(
                    "Enable & start {} (re-applies drifted [pbo]/[apu] limits every 1s)",
                    self.persist_paths.enforce_service_name
                ),
            ),
        ];
        self.confirm_modal = Some(ConfirmModal::steps_modal(
            " Confirm — Enable SMU Limit Enforce Watchdog ",
            "Continuously restore [pbo]/[apu] limits overwritten by ACPI EC / ALIB / PMF",
            ConfirmAction::ToggleEnforceService { enable: true },
            steps,
            self.allow_extreme,
        ));
    }

    pub(super) fn open_unlock_cpufreq_modal(&mut self) {
        match zensmu_core::safety::conflicts::unlock_cpufreq_caps(true) {
            Ok(preview)
                if preview
                    .steps
                    .iter()
                    .any(|s| s.starts_with("Write") || s.starts_with("Restore")) =>
            {
                let steps: Vec<(String, String)> = preview
                    .steps
                    .into_iter()
                    .enumerate()
                    .map(|(i, s)| (format!("{}. Sysfs", i + 1), s))
                    .collect();
                self.confirm_modal = Some(ConfirmModal::steps_modal(
                    " Confirm — Unlock CPU Frequency Cap ",
                    "Enable boost, clear any _PPC / stale amd-pstate-epp clamp, and restore scaling_max_freq",
                    ConfirmAction::UnlockCpufreq,
                    steps,
                    false,
                ));
            }
            Ok(_) => {
                self.set_flash("No external cpufreq or ACPI _PPC clock caps detected");
            }
            Err(err) => {
                self.set_flash_kind(format!("Unlock plan failed: {err}"), FlashKind::Error);
            }
        }
    }

    pub(super) fn open_toggle_driver_modal(&mut self) {
        let Some(drv) = self
            .acpi_report
            .competing_drivers
            .iter()
            .find(|d| d.can_unbind && d.sysfs_driver.is_some())
            .or_else(|| {
                self.acpi_report
                    .competing_drivers
                    .iter()
                    .find(|d| d.sysfs_driver.is_some())
            })
            .cloned()
        else {
            self.set_flash("No bindable conflicting thermal/WMI driver detected");
            return;
        };
        let Some(sysfs_drv) = drv.sysfs_driver else {
            return;
        };
        let unbind = drv.can_unbind;
        let verb = if unbind { "Unbind" } else { "Re-bind" };
        let preview_res = if unbind {
            zensmu_core::safety::conflicts::unbind_platform_driver(&sysfs_drv, true)
        } else {
            zensmu_core::safety::conflicts::bind_platform_driver(&sysfs_drv, true)
        };
        match preview_res {
            Ok(preview) => {
                let steps: Vec<(String, String)> = preview
                    .steps
                    .into_iter()
                    .enumerate()
                    .map(|(i, s)| (format!("{}. Driver", i + 1), s))
                    .collect();
                let subtitle = preview
                    .warning
                    .unwrap_or_else(|| format!("{verb} conflicting platform driver {sysfs_drv}"));
                self.confirm_modal = Some(ConfirmModal::steps_modal(
                    format!(" Confirm — {verb} Platform Driver ({sysfs_drv}) "),
                    subtitle,
                    ConfirmAction::TogglePlatformDriver {
                        driver: sysfs_drv,
                        unbind,
                    },
                    steps,
                    false,
                ));
            }
            Err(err) => {
                self.set_flash_kind(format!("Driver action failed: {err}"), FlashKind::Error);
            }
        }
    }
}
