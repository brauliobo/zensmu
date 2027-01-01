//! Keyboard input handling for tabs, tuning controls, and confirmation modals.

use super::app::App;
use super::format::adjust_interval_ms;
use super::types::{ClickAction, CpuRowTarget, FlashKind, ViewTab};
use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use zensmu_core::hw::identity::HardwareContext;
use zensmu_core::transport::SmuTransport;

impl App {
    pub(super) fn switch_tab(
        &mut self,
        tab: ViewTab,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
    ) {
        self.show_help = false;
        self.active_tab = tab;
        match tab {
            ViewTab::Monitor => {}
            ViewTab::Cpu => {
                self.tune_cursor_active = false;
                self.tune_selected_section = None;
                self.clamp_tune_selection(hw);
            }
            ViewTab::Memory => {
                self.mem_cursor_active = false;
                if self.memory.is_none() {
                    self.refresh_memory(transport, hw);
                }
            }
            ViewTab::Test => {}
            ViewTab::System => self.refresh_persist_status(hw),
        }
    }

    pub(super) fn toggle_pause(&mut self) {
        self.paused = !self.paused;
        self.set_flash(if self.paused {
            "Telemetry paused"
        } else {
            "Telemetry resumed"
        });
    }

    pub(super) fn refresh_all(&mut self, transport: &dyn SmuTransport, hw: &HardwareContext) {
        self.poll_telemetry(transport, hw);
        self.refresh_mailbox(transport, hw);
        self.refresh_memory(transport, hw);
        self.refresh_persist_status(hw);
        self.refresh_acpi_report();
        if self.mailbox_note.is_some() {
            self.set_flash("Telemetry refreshed (SMU mailbox requires sudo)");
        } else {
            self.set_flash("SMU mailbox, memory, telemetry & persistence refreshed");
        }
    }

    pub(super) fn handle_disclaimer_modal_key(
        &mut self,
        code: KeyCode,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
    ) {
        match code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                if let Some(pending) = self.disclaimer_modal.take() {
                    self.record_disclaimer_ack();
                    self.confirm_modal = Some(pending);
                    self.execute_confirmed_modal(transport, hw);
                }
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                self.disclaimer_modal = None;
                self.set_flash("Disclaimer declined (no SMU writes sent)");
            }
            _ => {}
        }
    }

    pub(super) fn handle_modal_key(
        &mut self,
        code: KeyCode,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
    ) {
        match code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                self.execute_confirmed_modal(transport, hw);
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                let was_persist = self
                    .confirm_modal
                    .as_ref()
                    .is_some_and(|m| m.action.is_persist_action());
                self.confirm_modal = None;
                if was_persist {
                    self.set_flash("Persistence action cancelled");
                } else {
                    self.set_flash("Dry-run cancelled (no SMU writes sent)");
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if let Some(m) = self.confirm_modal.as_mut() {
                    m.scroll = m.scroll.saturating_sub(1);
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if let Some(m) = self.confirm_modal.as_mut() {
                    let max_scroll = m.item_count().saturating_sub(1);
                    m.scroll = (m.scroll + 1).min(max_scroll);
                }
            }
            KeyCode::PageUp => {
                if let Some(m) = self.confirm_modal.as_mut() {
                    m.scroll = m.scroll.saturating_sub(8);
                }
            }
            KeyCode::PageDown => {
                if let Some(m) = self.confirm_modal.as_mut() {
                    let max_scroll = m.item_count().saturating_sub(1);
                    m.scroll = (m.scroll + 8).min(max_scroll);
                }
            }
            KeyCode::Home => {
                if let Some(m) = self.confirm_modal.as_mut() {
                    m.scroll = 0;
                }
            }
            KeyCode::End => {
                if let Some(m) = self.confirm_modal.as_mut() {
                    m.scroll = m.item_count().saturating_sub(1);
                }
            }
            _ => {}
        }
    }

    /// Returns `Some(should_quit)` if the key was handled as a global command.
    pub(super) fn handle_global_key(
        &mut self,
        code: KeyCode,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
    ) -> Option<bool> {
        match code {
            KeyCode::Char('q') | KeyCode::Char('Q') => return Some(true),
            KeyCode::Char('S') if !self.can_write() && !self.bench.running => {
                self.request_elevate = true;
                return Some(true);
            }
            KeyCode::Char('?') => {
                self.show_help = !self.show_help;
                self.help_scroll = 0;
            }
            KeyCode::Esc => {
                if self.show_help {
                    self.show_help = false;
                    self.help_scroll = 0;
                } else if self.active_tab == ViewTab::Cpu && self.tune_cursor_active {
                    self.tune_cursor_active = false;
                    self.tune_selected_section = None;
                } else if self.active_tab == ViewTab::Memory && self.mem_cursor_active {
                    self.mem_cursor_active = false;
                }
            }
            KeyCode::Tab => {
                let next = self.active_tab.next();
                self.switch_tab(next, transport, hw);
            }
            KeyCode::BackTab => {
                let prev = self.active_tab.prev();
                self.switch_tab(prev, transport, hw);
            }
            KeyCode::Char('1') => self.switch_tab(ViewTab::Monitor, transport, hw),
            KeyCode::Char('2') | KeyCode::Char('t') => self.switch_tab(ViewTab::Cpu, transport, hw),
            KeyCode::Char('3') | KeyCode::Char('M') => {
                self.switch_tab(ViewTab::Memory, transport, hw)
            }
            KeyCode::Char('4') => self.switch_tab(ViewTab::Test, transport, hw),
            KeyCode::Char('5') => self.switch_tab(ViewTab::System, transport, hw),
            KeyCode::Char('p') | KeyCode::Char(' ') => self.toggle_pause(),
            KeyCode::Char('w') => self.toggle_recording(hw),
            KeyCode::Char('W') => self.cycle_record_format(),
            KeyCode::Char('r') => self.refresh_all(transport, hw),
            KeyCode::Char('+') | KeyCode::Char('=') => {
                self.interval_ms = adjust_interval_ms(self.interval_ms, true);
                self.set_flash(format!("Interval: {}ms", self.interval_ms));
            }
            KeyCode::Char('-') | KeyCode::Char('_') => {
                self.interval_ms = adjust_interval_ms(self.interval_ms, false);
                self.set_flash(format!("Interval: {}ms", self.interval_ms));
            }
            _ => return None,
        }
        Some(false)
    }

    pub(super) fn handle_tune_key(
        &mut self,
        key: KeyEvent,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
    ) {
        let shifted = key.modifiers.contains(KeyModifiers::SHIFT);
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.move_tune_selection(hw, -1),
            KeyCode::Down | KeyCode::Char('j') => self.move_tune_selection(hw, 1),
            KeyCode::PageUp => self.move_tune_selection(hw, -10),
            KeyCode::PageDown => self.move_tune_selection(hw, 10),
            KeyCode::Home => self.move_tune_edge(hw, false),
            KeyCode::End => self.move_tune_edge(hw, true),
            KeyCode::Char('[') => self.jump_tune_section(hw, false),
            KeyCode::Char(']') => self.jump_tune_section(hw, true),
            KeyCode::Char('H') => self.adjust_selected_param(hw, -1, true),
            KeyCode::Char('L') => self.adjust_selected_param(hw, 1, true),
            KeyCode::Left | KeyCode::Char('h') => {
                if !self.tune_cursor_active {
                    self.handle_non_tune_key(key.code, transport, hw);
                } else if let Some(sec_id) = self.tune_selected_section.clone() {
                    self.set_cpu_section_collapsed(hw, &sec_id, true);
                } else {
                    self.adjust_selected_param(hw, -1, shifted && key.code == KeyCode::Left);
                }
            }
            KeyCode::Right | KeyCode::Char('l') => {
                if !self.tune_cursor_active {
                    self.handle_non_tune_key(key.code, transport, hw);
                } else if let Some(sec_id) = self.tune_selected_section.clone() {
                    self.set_cpu_section_collapsed(hw, &sec_id, false);
                } else {
                    self.adjust_selected_param(hw, 1, shifted && key.code == KeyCode::Right);
                }
            }
            KeyCode::Backspace => self.reset_selected_param(hw, false),
            KeyCode::Char('0') => self.reset_selected_param(hw, true),
            KeyCode::Char('u') => {
                let n = self.staged.len();
                self.staged.clear();
                if n > 0 {
                    self.set_flash(format!("Discarded {n} staged change(s)"));
                } else {
                    self.set_flash("No staged changes to discard");
                }
            }
            KeyCode::Char('x') => {
                self.allow_extreme = !self.allow_extreme;
                if self.allow_extreme {
                    self.set_flash_kind(
                        format!(
                            "Allow Extreme ON (hard bounds & {}°C Tctl still enforced)",
                            zensmu_core::ops::pbo::tctl_max_c_for(hw.codename)
                        ),
                        FlashKind::Warn,
                    );
                } else {
                    self.set_flash("Allow Extreme OFF (soft safety thresholds active)");
                }
            }
            KeyCode::Char('a') => self.open_staged_dry_run_modal(transport, hw),
            KeyCode::Enter => {
                if let Some(sec_id) = self.tune_selected_section.clone() {
                    self.toggle_cpu_section(hw, &sec_id);
                } else {
                    self.open_staged_dry_run_modal(transport, hw);
                }
            }
            KeyCode::Char('R') => self.open_snapshot_restore_modal(transport, hw, false),
            KeyCode::Char('B') => self.open_snapshot_restore_modal(transport, hw, true),
            KeyCode::Char('Z') => self.open_reset_co_zero_modal(transport, hw),
            KeyCode::Char('D') => self.open_reset_stock_modal(transport, hw),
            KeyCode::Char('s') => self.save_live_profile(transport, hw),
            KeyCode::Char('P') => self.open_persist_live_modal(),
            KeyCode::Char('E') => self.open_toggle_service_modal(hw),
            KeyCode::Char('C') => self.open_clear_boot_guard_modal(),
            _ => {}
        }
    }

    pub(super) fn handle_non_tune_key(
        &mut self,
        code: KeyCode,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
    ) {
        match code {
            KeyCode::Right | KeyCode::Char('l') => {
                let next = self.active_tab.next();
                self.switch_tab(next, transport, hw);
            }
            KeyCode::Left | KeyCode::Char('h') => {
                let prev = self.active_tab.prev();
                self.switch_tab(prev, transport, hw);
            }
            KeyCode::Char('P') => self.toggle_pause(),
            KeyCode::Char('R') => self.refresh_all(transport, hw),
            _ => {}
        }
    }

    /// Handle a key press. Returns `true` when the application should exit.
    pub(super) fn handle_key(
        &mut self,
        key: KeyEvent,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
    ) -> bool {
        if key.kind != KeyEventKind::Press {
            return false;
        }

        if key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('c')) {
            return true;
        }

        // Modal key handling takes highest precedence (live telemetry keeps ticking in run_tui!)
        if self.disclaimer_modal.is_some() {
            self.handle_disclaimer_modal_key(key.code, transport, hw);
            return false;
        }
        if self.confirm_modal.is_some() {
            self.handle_modal_key(key.code, transport, hw);
            return false;
        }

        if let Some(should_quit) = self.handle_global_key(key.code, transport, hw) {
            return should_quit;
        }

        if self.show_help {
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    self.help_scroll = self.help_scroll.saturating_sub(1);
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.help_scroll = self.help_scroll.saturating_add(1);
                }
                KeyCode::PageUp => {
                    self.help_scroll = self.help_scroll.saturating_sub(8);
                }
                KeyCode::PageDown => {
                    self.help_scroll = self.help_scroll.saturating_add(8);
                }
                KeyCode::Home => self.help_scroll = 0,
                KeyCode::End => self.help_scroll = u16::MAX,
                _ => {}
            }
            return false;
        }

        match self.active_tab {
            ViewTab::Cpu => self.handle_tune_key(key, transport, hw),
            ViewTab::Memory => {
                let shifted = key.modifiers.contains(KeyModifiers::SHIFT);
                match key.code {
                    KeyCode::Up | KeyCode::Char('k') => self.move_mem_selection(-1),
                    KeyCode::Down | KeyCode::Char('j') => self.move_mem_selection(1),
                    KeyCode::PageUp => self.move_mem_selection(-10),
                    KeyCode::PageDown => self.move_mem_selection(10),
                    KeyCode::Home => self.move_mem_edge(false),
                    KeyCode::End => self.move_mem_edge(true),
                    KeyCode::Char('[') => self.jump_mem_section(false),
                    KeyCode::Char(']') => self.jump_mem_section(true),
                    KeyCode::Left | KeyCode::Char('h') => {
                        if !self.mem_cursor_active {
                            self.handle_non_tune_key(key.code, transport, hw);
                        } else {
                            let sec = match self.build_mem_rows().get(self.mem_selected) {
                                Some(super::app::MemEditRow::Section { section_id, .. }) => {
                                    Some(section_id.clone())
                                }
                                _ => None,
                            };
                            if let Some(sec_id) = sec {
                                self.set_section_collapsed(&sec_id, true);
                            } else {
                                self.adjust_mem_param(if shifted && key.code == KeyCode::Left {
                                    -5
                                } else {
                                    -1
                                });
                            }
                        }
                    }
                    KeyCode::Right | KeyCode::Char('l') => {
                        if !self.mem_cursor_active {
                            self.handle_non_tune_key(key.code, transport, hw);
                        } else {
                            let sec = match self.build_mem_rows().get(self.mem_selected) {
                                Some(super::app::MemEditRow::Section { section_id, .. }) => {
                                    Some(section_id.clone())
                                }
                                _ => None,
                            };
                            if let Some(sec_id) = sec {
                                self.set_section_collapsed(&sec_id, false);
                            } else {
                                self.adjust_mem_param(if shifted && key.code == KeyCode::Right {
                                    5
                                } else {
                                    1
                                });
                            }
                        }
                    }
                    KeyCode::Char('H') => self.adjust_mem_param(-5),
                    KeyCode::Char('L') => self.adjust_mem_param(5),
                    KeyCode::Backspace | KeyCode::Char('0') => self.reset_selected_mem_param(),
                    KeyCode::Char('u') => {
                        let n = self.mem_staged.len() + self.mem_smn_staged.len();
                        self.mem_staged.clear();
                        self.mem_smn_staged.clear();
                        self.set_flash(if n > 0 {
                            format!("Discarded {n} staged memory change(s)")
                        } else {
                            "No staged memory changes to discard".into()
                        });
                    }
                    KeyCode::Char('v') => {
                        self.mem_view_extra = !self.mem_view_extra;
                    }
                    KeyCode::Char('c') => {
                        let ch_count = self
                            .memory
                            .as_ref()
                            .map(|m| m.umc_channels.len())
                            .unwrap_or(0);
                        if ch_count > 1 {
                            self.mem_channel_idx = match self.mem_channel_idx {
                                Some(i) if i + 1 < ch_count => Some(i + 1),
                                Some(_) => None,
                                None => Some(0),
                            };
                            let label = match self.mem_channel_idx {
                                Some(i) => {
                                    format!("Memory view: Channel Ch{i} (ZenTimings layout)")
                                }
                                None => {
                                    format!("Memory view: All {ch_count} channels side-by-side")
                                }
                            };
                            self.set_flash(label);
                        }
                    }
                    KeyCode::Char('b') => self.toggle_mem_section("mem:aod"),
                    KeyCode::Char('a') => self.open_mem_dry_run_modal(transport),
                    KeyCode::Enter => {
                        let toggle_id = match self.build_mem_rows().get(self.mem_selected) {
                            Some(super::app::MemEditRow::Section { section_id, .. }) => {
                                Some(section_id.clone())
                            }
                            _ => None,
                        };
                        if let Some(sec_id) = toggle_id {
                            self.toggle_mem_section(&sec_id);
                        } else {
                            self.open_mem_dry_run_modal(transport);
                        }
                    }
                    _ => self.handle_non_tune_key(key.code, transport, hw),
                }
            }
            ViewTab::Test => {
                if matches!(key.code, KeyCode::Char('[') | KeyCode::Char(']'))
                    && !self.bench.running
                {
                    self.bench.mode = if key.code == KeyCode::Char('[') {
                        self.bench.mode.prev()
                    } else {
                        self.bench.mode.next()
                    };
                    self.set_flash(format!("Test mode: {}", self.bench.mode.label()));
                } else {
                    self.handle_bench_key(key.code, transport, hw);
                }
            }
            ViewTab::System => match key.code {
                KeyCode::Char('R') => self.open_snapshot_restore_modal(transport, hw, false),
                KeyCode::Char('B') => self.open_snapshot_restore_modal(transport, hw, true),
                KeyCode::Char('Z') => self.open_reset_co_zero_modal(transport, hw),
                KeyCode::Char('D') => self.open_reset_stock_modal(transport, hw),
                KeyCode::Char('s') => self.save_live_profile(transport, hw),
                KeyCode::Char('P') => self.open_persist_live_modal(),
                KeyCode::Char('E') => self.open_toggle_service_modal(hw),
                KeyCode::Char('F') => self.open_toggle_enforce_modal(hw),
                KeyCode::Char('U') => self.open_unlock_cpufreq_modal(),
                KeyCode::Char('M') => self.open_toggle_driver_modal(),
                KeyCode::Char('C') => self.open_clear_boot_guard_modal(),
                _ => self.handle_non_tune_key(key.code, transport, hw),
            },
            ViewTab::Monitor => match key.code {
                KeyCode::Char('[') => {
                    self.monitor_chart_left = self.monitor_chart_left.next();
                    self.set_flash(format!("Left chart: {}", self.monitor_chart_left.label()));
                }
                KeyCode::Char(']') => {
                    self.monitor_chart_right = self.monitor_chart_right.next();
                    self.set_flash(format!("Right chart: {}", self.monitor_chart_right.label()));
                }
                KeyCode::Char('x') => {
                    self.history.reset_peaks();
                    self.throttle_tracker.reset();
                    self.set_flash("Session peak (max) & throttle counters reset");
                }
                _ => self.handle_non_tune_key(key.code, transport, hw),
            },
        }

        false
    }

    /// Handle terminal mouse clicks (tab switching, row selection, modal buttons, footer shortcuts)
    /// and scroll wheel navigation across lists and overlays.
    pub(super) fn handle_mouse(
        &mut self,
        mouse: MouseEvent,
        transport: &dyn SmuTransport,
        hw: &HardwareContext,
    ) -> bool {
        let col = mouse.column;
        let row = mouse.row;
        let in_rect = |r: ratatui::layout::Rect| -> bool {
            r.width > 0
                && r.height > 0
                && col >= r.x
                && col < r.x.saturating_add(r.width)
                && row >= r.y
                && row < r.y.saturating_add(r.height)
        };
        let hb = self.hitboxes.borrow().clone();

        match mouse.kind {
            MouseEventKind::ScrollUp => {
                if let Some(m) = self.confirm_modal.as_mut() {
                    m.scroll = m.scroll.saturating_sub(3);
                } else if self.show_help {
                    self.help_scroll = self.help_scroll.saturating_sub(3);
                } else if self.active_tab == ViewTab::Cpu && in_rect(hb.cpu_list_area) {
                    self.move_tune_selection(hw, -2);
                } else if self.active_tab == ViewTab::Memory && in_rect(hb.mem_list_area) {
                    self.move_mem_selection(-2);
                }
                return false;
            }
            MouseEventKind::ScrollDown => {
                if let Some(m) = self.confirm_modal.as_mut() {
                    let max_scroll = m.item_count().saturating_sub(1);
                    m.scroll = (m.scroll + 3).min(max_scroll);
                } else if self.show_help {
                    self.help_scroll = self.help_scroll.saturating_add(3);
                } else if self.active_tab == ViewTab::Cpu && in_rect(hb.cpu_list_area) {
                    self.move_tune_selection(hw, 2);
                } else if self.active_tab == ViewTab::Memory && in_rect(hb.mem_list_area) {
                    self.move_mem_selection(2);
                }
                return false;
            }
            MouseEventKind::Down(MouseButton::Left) => {}
            _ => return false,
        }

        if self.disclaimer_modal.is_some() {
            if in_rect(hb.modal_confirm_btn) {
                if let Some(pending) = self.disclaimer_modal.take() {
                    self.record_disclaimer_ack();
                    self.confirm_modal = Some(pending);
                    self.execute_confirmed_modal(transport, hw);
                }
            } else if in_rect(hb.modal_cancel_btn) || !in_rect(hb.modal_area) {
                self.disclaimer_modal = None;
                self.set_flash("Disclaimer declined (no SMU writes sent)");
            }
            return false;
        }
        if self.confirm_modal.is_some() {
            if in_rect(hb.modal_confirm_btn) {
                self.execute_confirmed_modal(transport, hw);
            } else if in_rect(hb.modal_cancel_btn) || !in_rect(hb.modal_area) {
                self.confirm_modal = None;
                self.set_flash("Dry-run cancelled (no SMU writes sent)");
            }
            return false;
        }
        if self.show_help {
            self.show_help = false;
            self.help_scroll = 0;
            return false;
        }

        for (rect, target) in hb.tabs {
            if in_rect(rect) {
                match target {
                    Some(tab) => self.switch_tab(tab, transport, hw),
                    None => {
                        self.show_help = !self.show_help;
                        self.help_scroll = 0;
                    }
                }
                return false;
            }
        }

        for (rect, action) in hb.footer_actions {
            if in_rect(rect) {
                match action {
                    ClickAction::SwitchTab(t) => self.switch_tab(t, transport, hw),
                    ClickAction::ToggleHelp => {
                        self.show_help = !self.show_help;
                        self.help_scroll = 0;
                    }
                    ClickAction::ApplyOrPreview => match self.active_tab {
                        ViewTab::Cpu => self.open_staged_dry_run_modal(transport, hw),
                        ViewTab::Memory => self.open_mem_dry_run_modal(transport),
                        _ => {}
                    },
                    ClickAction::UndoStaged => match self.active_tab {
                        ViewTab::Cpu => {
                            self.staged.clear();
                            self.set_flash("Discarded staged CPU changes");
                        }
                        ViewTab::Memory => {
                            self.mem_staged.clear();
                            self.mem_smn_staged.clear();
                            self.set_flash("Discarded staged memory changes");
                        }
                        _ => {}
                    },
                    ClickAction::ToggleMemView => self.mem_view_extra = !self.mem_view_extra,
                    ClickAction::TogglePause => self.toggle_pause(),
                    ClickAction::ToggleRecord => self.toggle_recording(hw),
                    ClickAction::Refresh => self.refresh_all(transport, hw),
                    ClickAction::Quit => return true,
                }
                return false;
            }
        }

        match self.active_tab {
            ViewTab::Cpu => {
                for (rect, (row_idx, target)) in hb.cpu_rows {
                    if in_rect(rect) {
                        match target {
                            CpuRowTarget::Param(param_idx) => {
                                self.tune_cursor_active = true;
                                self.tune_selected_section = None;
                                self.tune_selected = param_idx;
                            }
                            CpuRowTarget::Section => {
                                if let Some(super::types::TuneRow::SectionHeader {
                                    section_id,
                                    ..
                                }) = self.build_tune_rows(hw).get(row_idx).cloned()
                                {
                                    self.toggle_cpu_section(hw, &section_id);
                                }
                            }
                        }
                        return false;
                    }
                }
            }
            ViewTab::Memory => {
                for (rect, row_idx) in hb.mem_rows {
                    if in_rect(rect) {
                        let toggle_id = match self.build_mem_rows().get(row_idx) {
                            Some(super::app::MemEditRow::Section { section_id, .. }) => {
                                Some(section_id.clone())
                            }
                            _ => None,
                        };
                        self.mem_cursor_active = true;
                        self.mem_selected = row_idx;
                        if let Some(sec_id) = toggle_id {
                            self.toggle_mem_section(&sec_id);
                        }
                        return false;
                    }
                }
            }
            ViewTab::Test if !self.bench.running => {
                if in_rect(hb.test_mode_core) {
                    self.bench.mode = super::bench::TuiTestMode::CoreCycler;
                } else if in_rect(hb.test_mode_memory) {
                    self.bench.mode = super::bench::TuiTestMode::MemoryStress;
                } else if in_rect(hb.test_mode_sweep) {
                    self.bench.mode = super::bench::TuiTestMode::UndervoltSweep;
                }
            }
            _ => {}
        }

        false
    }
}
