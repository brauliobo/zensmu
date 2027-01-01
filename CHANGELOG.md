# Changelog

All notable changes to **zensmu** are documented in this file.

## [v0.14.0] - 2027-01-01
- **Unprivileged Hardware Throttling, `PROCHOT_L`, P-State Cap & Clock Telemetry (`ryzen_smu v0.5.0`):**
  - Added `ThrottleSnapshot` and `ThrottleTracker` to `zensmu-core`, combining unprivileged `cpufreq` core clocks (avg/min/max vs OS `scaling_min_freq`), PM table effective `Fmax` (`0x08C` on Vermeer `0x0038_*`), `VDDCR_VDD` (Vcore), `SoC Power`, and `ryzen_smu v0.5.0` unprivileged read-only `PROCHOT_L` (`SMN 0x59810`), `HTC` (`SMN 0x59804`), `PstateCurLim`/`PstateCtl`/`PstateStat` (`MSR 0xC0010061`–`0xC0010063`), and `HWCR.CpbDis` (`MSR 0xC0010015`).
  - Added motherboard / VRM / rail / fan `hwmon` discovery (`asus_wmi_sensors`, `asus-ec-sensors`, `nct67*`, `it87*`, and Gigabyte AM4 `gigabyte_wmi` VRM/Board/Chipset channels), filtering disconnected `0 °C` / `>150 °C` sensors.
  - Surfaced all metrics across CLI (`zensmu telemetry`, `zensmu telemetry watch`, `--json`), TUI (`zensmu top` compact clamp alert strip, Core Clock sparkline, Clocks & Voltages rows), GUI (`zensmu-gui` Hardware Clock Clamp banner, Core Clock rolling plot, Throttling & Board Sensors card), Prometheus exporter, and CSV recorder.
  - Bundled `ryzen_smu v0.5.0` DKMS source.

## [v0.13.8] - 2026-12-16
- **Fix 100% CPU Busy-Spin When `zensmu top` Is Paused (`#46`):**
  - Fixed `run_event_loop` in `zensmu top` so pausing telemetry (`p` / `Space`) sleeps cleanly (`250ms` poll timeout, redrawing only on input) instead of falling through to `Duration::ZERO` and pegging a CPU core at 100%.
- **Continuous All-Core Burst Soak (`--soak`) with `+1` Per-Core Auto-Backoff & Live Stability Timer (`#46`):**
  - Added `zensmu sweep --soak` (plus `Soak[o]: Burst` in `zensmu top` and `Burst Soak` checkbox in `zensmu-gui`): runs repeated all-core stress bursts with `0.5s` idle gaps between bursts to trigger repeated peak load-step transients, backs off only the failing core(s) by `+1` toward `0` while keeping all cores running, and displays the live per-core curve and error-free stability duration (`stable Xm YYs`) until stopped by the user.
- **Initial vs. Final Performance Delta & Clock-Stretching Warning (`#46`):**
  - Automatically measures baseline (`CO 0`) vs. final stabilized throughput (`iter/s` and `%` delta) across sweep modes and surfaces a clock-stretching warning whenever throughput drops > 2% in CLI, Markdown, TUI, and GUI reports.

## [v0.13.7] - 2026-12-15
- **Coarse-to-Fine Step-1 CO Refinement (`--refine`, `#46`):**
  - Added `--refine` to `zensmu sweep` (and matching `Refine[f]: Step-1` toggle in `zensmu top` + `Step-1 Refine` checkbox in `zensmu-gui`): whenever a coarse step fails with a gap > 1 from the last passing CO (e.g. `-25` pass → `-30` fail), automatically refines in 1-unit increments (`-26, -27, -28, -29`) per failing core (or all-core) until the exact deepest stable offset is locked.
- **Fine 1-Step Presets & Per-Core Curve Parity (`#46`):**
  - Added a `Fine 1-step` preset in both `zensmu top` (`Steps [v]`) and `zensmu-gui` (`Fine 1-step` button), and surfaced the `Recommended Per-Core CO` summary directly in both TUI and GUI sweep result views.

## [v0.13.6] - 2026-12-14
- **Bursty AVX2/FMA Transient + FFT Core-Cycler Workload (`#46`):**
  - Added `BenchWorkload::Transient` (`--workload transient` / `fft` / `avx2` across CLI, TUI, and GUI): executes a runtime-detected 256-bit `AVX2`/`FMA` FP64 radix-2 FFT butterfly + dense YMM FMA burst with dual-pass bit-exact verification interleaved with micro-idle transitions to trigger Ryzen peak-boost-to-AVX2 Vdroop transients.
- **Automated Per-Core Curve Optimizer Sweep (`--per-core`, `#46`):**
  - Added `zensmu sweep --per-core` (plus `Scope[P]: Per-Core` in `zensmu top` and `Per-Core Auto-Tune` in `zensmu-gui`): steps through CO offsets per active core, immediately backs off any failing core to its last passing offset, continues pushing deeper on remaining healthy cores, and reports/applies (`--keep-last-passed`) the resulting per-core curve (`C0:-25, C1:-28, ...`).

## [v0.13.5] - 2026-12-14
- **Fix `--auto-driver` unload on `sudo` expiry and in-TUI elevation (`#46`):**
  - Hand off `ryzen_smu` unload ownership across `S` (`sudo`) elevation so the elevated root child cleanly unloads `ryzen_smu` on exit (and keep parent ownership if elevation is cancelled).
  - When running unprivileged `--auto-driver` past `sudo`'s credential cache timeout, try `sudo -n modprobe -r ryzen_smu` silently first and prompt clearly on `stderr` if re-authentication is required (instead of silently failing).
- **Core-Cycler "None" (Uncheck All) Toggle (`#46`):**
  - Added `N` / `u` in `zensmu top` (`a:all N:none`) and a `None` button alongside `All` in `zensmu-gui` so testing 1–2 specific cores is instant, with clear validation if 0 cores are selected.
- **Full `zensmu-gui` Parity with `v0.13.4` TUI (`#46`):**
  - Added Monitor session peak (`max`) readouts + `Reset Max`, selectable left/right rolling charts (`PPT`/`TDC`/`EDC`/`Tctl`), Core-Cycler per-core checkboxes, decoded AMD MCE summaries in Core-Cycler & Memory Stress, and Memory channel selector (`Ch A`/`Ch B`/`All`) with `ProcODT`/`Rtt`/`CAD_BUS` resistance pills.
- **Automated APT & RPM Repository Publishing:**
  - Trigger `Publish APT & RPM Repositories` automatically on `Release` workflow completion so Debian/Ubuntu and Fedora/RHEL repos update on every release.

## [v0.13.4] - 2026-12-13
- **Monitor Session Peaks & Selectable Charts (`#46`):**
  - Added persistent session peak (`max`) readouts for `PPT`, `TDC`, `EDC`, and `Tctl` in the Monitor `Power & Thermal Limits` card (press `x` to reset peaks).
  - Made both Monitor sparkline charts selectable across `PPT`, `TDC`, `EDC`, and `Tctl` via `[` (left chart) and `]` (right chart).
- **Ryzen 9000 Extended Curve Optimizer (`#46`):**
  - Widened Zen 5 (`GraniteRidge`) hard Curve Optimizer floor to `-60` (keeping `soft_min = -35`, requiring explicit `Allow Extreme` / `--allow-extreme` below `-35`).
- **Core-Cycler Core Picker & Human-Readable AMD MCE Decoder (`#46`):**
  - Added per-core selection in `zensmu top` Core-Cycler (`↑`/`↓` cursor, `o` toggle core, `a` select all; all cores enabled by default).
  - Added pure-Rust AMD MCA / EDAC error decoder (`decode_mce_lines`) surfaced in Memory Stress / Core-Cycler TUI & CLI reports, explaining bank subsystems (`LS`/`IF`/`L2`/`DE`/`EX`/`FP`/`L3`/`UMC`/`DF`) and noting when non-core UMC/DF errors are logged on `CPU 0` as the Linux polling CPU.
- **In-TUI `sudo` Elevation & `--auto-driver` Lifecycle (`#46`):**
  - Pressing `S` in unprivileged `zensmu top` cleanly suspends the terminal and re-launches elevated via `sudo` on the current tab and interval.
  - Added `zensmu top --auto-driver` (and `--tab <TAB>`) to auto-load `ryzen_smu` via `modprobe` on launch (if unloaded) and unload it on exit only if loaded by `zensmu`.
- **ZenTimings-Style Single-Channel Memory View & Resistances (`#46`):**
  - Reorganized the `[3:Memory]` UMC timings panel into a ZenTimings-style single-channel layout with `ProcODT`, `RttNom`/`RttNomWr`/`RttNomRd`, `RttWr`, `RttPark`, `RttParkDqs`, `DataDrv`, and `CAD_BUS` (`Clk`/`AddrCmd`/`CsOdt`/`Cke`) resistances; press `c` to cycle channels (`Ch0 → Ch1 → All`).

## [v0.13.3] - 2026-12-13
- **Make TUI `refresh_acpi_report()` hermetic in unit tests (`#47`):**
  - Guarded `App::refresh_acpi_report()` with `#[cfg(not(test))]` (matching `App::with_runtime()` and `App::poll_telemetry()`) so `cargo test` never reads host `/sys/devices/system/cpu/cpufreq/boost` and fails on machines with `boost=0`.
- **GUI per-tab scroll isolation:**
  - Isolated per-tab vertical scroll offsets in `zensmu-gui` so switching tabs preserves each tab's independent scroll position.

## [v0.13.2] - 2026-12-12
- **Clarify unverified SMU writes & unexposed PM-table limit slots (`#46`):**
  - Marked CLI mutation output (`print_mutation` / `format_mutation`) as `[APPLIED (UNVERIFIED)]` with a clear warning whenever an SMU command succeeds without a readable PM-table or getter slot to confirm live enforcement (e.g. Vermeer `0x00380905` firmwares where `PPT_LIMIT` `0x000` remains `0.0` while `TDC`/`EDC` are active).
  - Updated `zensmu persist enforce` (`run_enforce_loop`) to log a startup warning whenever a configured profile limit has no exposed PM-table limit slot (`unmonitorable_profile_limits`), making it clear when enforcement cannot be read back or drift-monitored.

## [v0.13.1] - 2026-12-10
- **Fix false-positive `ALIB(0x0C)` thermal conflict warnings on desktop / `APAD` ACPI tables:**
  - Updated the AML scanner (`scan_acpi_aml_table`) to filter out benign AMD `CPMCMN` `_SB.APAD` (`ACPI000C` Processor Aggregator Device) stubs and one-time boot `_INI` methods that invoke `ALIB(0x0C)` without writing `SMUF` power/thermal tags, referencing `TT*` thermal packages, or being driven by EC `_Qxx` / `_Lxx` / `_Exx` / WMI / thermal triggers.
  - Prevented reverse-reachability call-graph traversal from matching device-local ACPI lifecycle names (`_INI`, `_STA`, `_REG`, `_CRS`, `_DSM`, etc.) or identically named methods across separate devices.
- **TUI Tab Navigation & Layout Refinements (`zensmu top` & `zensmu-gui`):**
  - Stopped preselecting the first parameter row (`CO All-Core`) or Memory editor row when switching into `[2:CPU]` or `[3:Memory]` (and fixed `←`/`→` arrow fallthrough on `[4:Test]`) so `←`/`→` navigate across all 5 tabs until `↓` / `PageDown` / `[` / `]` / mouse click enters list editing (`Esc` or `↑` from the top row returns to tab navigation).
  - Clarified `CPU Max Clock` BIOS help and bounds (`{hi}=uncapped · sysfs scaling_max_freq`, explaining that PBO `Fmax` continues boosting above the static CPPC ceiling).
  - Moved motherboard `Board:` details out of `Safety & Quick Actions`, `Driver Safety`, and PBO/CPU panels into `Monitor` only (`[1:Monitor]` in `zensmu top` and `Monitor` in `zensmu-gui`).

## [v0.13.0] - 2026-12-10
- **ACPI EC / Thermal / Driver / Clock Conflict Detection & Safe Remediation:**
  - Added pure-Rust ACPI AML scanner inspecting `/sys/firmware/acpi/tables/{DSDT,SSDT*}` for `ALIB(0x0C)` thermal writers (e.g. `MTHA`/`MTHB` -> `SMUF` tags), EC `_Qxx` query chains, OEM `TT*` thermal tables, Lenovo `DYTC`, ASUS `DEVS`/`WMNB`, AMD `AMDI0100`/`APMF`, and EC `_GPE`, alongside runtime checks for competing drivers (`amd_pmf`, `acer_wmi`, `ideapad_laptop`, `thinkpad_acpi`, `asus_wmi`, `asus_armoury`, `hp_wmi`, `msi_ec`), userspace power daemons (`power-profiles-daemon`, `tuned`, `tlp`, `thermald`), `platform_profile`, active GPEs, and Linux `cpufreq`/`amd-pstate-epp`/SMT state.
  - Added `zensmu conflicts` CLI (`scan`, `enforce`, `unlock-clocks`, `boost`, `max-freq`, `governor`, `epp`, `power-profile`, `platform-profile`, `smt`, `unbind`, `bind`, `stop-daemon`, `start-daemon`, `disable-gpe`, `enable-gpe`), `zensmu doctor` checks, `zensmu report` diagnostics, and full conflict/drift indicators across TUI (`[1:Monitor]`, `[2:CPU]`, `[5:System]`) and GUI (`Monitor`, `CPU`, `System`).
  - Added Linux sysfs CPU clock ceiling (`scaling_max_freq`), per-policy & global `boost`, `scaling_governor`, `energy_performance_preference` (`EPP`), `power-profiles-daemon` profile, ACPI `platform_profile`, and live `SMT` (`/sys/devices/system/cpu/smt/control`) controls across CLI, TUI (with wrap-around `←`/`→` rotation), and GUI (with dynamic auto-sizing `ComboBox` widths and live ~2s runtime refresh).
  - Worked around the Linux `amd-pstate-epp` (`active` mode) stale `freq_qos` (`1801 MHz`) clamp when leaving `power-saver` / unlocking clocks by cycling `amd_pstate/status` (`guided -> active`) and restoring policy max/governor/EPP, plus clear error reporting when `scaling_governor=performance` locks `EPP`.
- **Limit Enforcement Watchdog (`zensmu-enforce.service`):**
  - Added `zensmu persist enforce [--interval 1s] [--once]` and `systemd` unit `zensmu-enforce.service` (`zensmu persist save --enable --enforce`, TUI `[F]`, GUI `System` toggle) to monitor live `pm_table` limits against `/etc/zensmu/active.toml` and selectively restore limits drifted by laptop EC/ALIB firmware with automatic per-field hardware-clamp backoff and boot-loop guard integration.
- **Unified Single-Line BIOS Parameter Help & TUI/GUI Layout Polish:**
  - Centralized concise single-line BIOS-style help descriptions in `zensmu_core::help`, shared across CLI `--help`, TUI inspector/compact/memory views, and GUI tooltips + bottom status bar.
  - Replaced hardcoded TUI column/card sizes with dynamic content-width sizing across CPU Controls, Selected Parameter (removing redundant `Section:` row), Memory UMC/AOD/SMBIOS tables, and dry-run modals, and fixed GUI bottom-bar multi-line text wrapping & flicker-free help synchronization.

## [v0.12.1] - 2026-12-10
- **Vermeer / Matisse PM table `PPT` & `Tctl` zero-slot fallbacks (`#46`):**
  - On Vermeer (`0x002D_*`, `0x0038_*`) and Matisse (`0x0024_*`) SMU firmwares where `PPT_LIMIT` (`0x000`), `PPT_VALUE` (`0x004`), `THM_LIMIT` (`0x010`), or `THM_VALUE` (`0x014`) read `0.0` (e.g. Ryzen 7 5800X `0x00380905` on SMU `56.78.0`), `zensmu` now falls back automatically to live PM-table **`PPT_ACTUAL` (`0x034`) / `SOCKET_POWER` (`0x074`)** for package power and **`THM_ACTUAL` (`0x044`)** (and Linux `hwmon` `k10temp`/`zenpower*` `Tctl` if still absent/zero) for `Tctl` temperature, while reporting unpopulated `0.0` limit slots as unavailable (`None`) instead of `0.0 W` / `0.0 °C`.
- Expanded [README.md](README.md) with full `v0.12.0` features, TUI/GUI controls, and CLI examples.

## [v0.12.0] - 2026-12-09
- **Memory Timings, SPD/SMBIOS, ACPI AOD & ABL Lock Detection (`#45`):**
  - Added full memory inspection via `zensmu memory` (`--all-channels`, `--aod-params`), `zensmu memory spd`, `[3:Memory]` in `zensmu top`, and the `Memory` tab in `zensmu-gui`:
    - Decodes active AMD UMC DRAM timing registers across channels (primary `tCL`/`tRCD`/`tRP`/`tRAS`/`tRC`, refresh `tREFI`/`tRFC1`/`tRFC2`/`tRFCsb`, secondary/tertiary/turnarounds, `GDM`/`Cmd2T`/`PD`/`BGS`, PHY/PDA/per-CS refresh/Nitro/P-state summaries) plus `FCLK`/`UCLK`/`MCLK` ratio and SoC/VDDIO/VDDQ/VPP voltages.
    - Reads SMBIOS Type 17 DIMM slot topology/XMP/EXPO metadata and Linux SMBus SPD EEPROMs (`spd5118`/`ee1004`).
    - Reads all AMD ACPI AOD WMI (`AM01`..`AM09`) parameters (merging `AM03` `OBID` + `AM08` `OBIE`), separating read-only `Get ...` queries from writable BIOS parameters, keeping BIOS settings collapsed by default, and surfacing clear feedback when post-POST UMC SMN registers are write-locked by ABL firmware.
- **L3-Bypassing DRAM / UMC / FCLK Memory Stress Testing:**
  - Added `zensmu memory test [-d 30s] [-t N] [-i 500ms]` and `BenchWorkload::Memory` (`-w memory` across `zensmu test` and `zensmu sweep`) allocating L3-bypassing memory buffers (`128 MiB` for 1–2 threads, `32 MiB/worker` multi-thread) with coprime-strided 64-bit alternating patterns, invert+rotate RMW, bit-exact verification, throughput reporting (`GB/s`), and live MCE/EDAC error checks.
  - Added dedicated `Memory Stress` UI controls, progress bars, and reports directly inside the `Test` tab in both `zensmu top` (`[4:Test]`) and `zensmu-gui` (`Memory Stress Test` card).
- **Unified 5-Tab Layout, TUI Mouse Support, Collapsible Sections & DRY Refactoring:**
  - Flattened both UIs to 5 shared top-level tabs (`Monitor`, `CPU`, `Memory`, `Test`, `System`) with no sub-pages, adding Monitor memory & active CO/Shaper/PBO cards, full TUI mouse click/wheel navigation, collapsible sections across CPU & Memory in both UIs (`←`/`→` arrow collapse/expand in TUI), `Last Event` positioned at the top-right inspector / bottom layout refinements, and shared DRY helpers across `zensmu-core`, `zensmu-cli`, and `zensmu-gui`.
  - Refreshed widescreen `docs/assets/zensmu-top.gif` and `docs/assets/zensmu-gui.gif` recordings and updated bundled [`brauliobo/ryzen_smu`](https://github.com/brauliobo/ryzen_smu) DKMS pin to **`v0.4.2`** (unprivileged read-only UMC SMN allowlist + `RYZEN_SMU_AOD_EVAL` ioctl with 8-byte `AM02`/`AM05` input buffer).

## [v0.11.0] - 2026-12-08
- Hardened core-cycler reliability, signal handling, and `/dev/ryzen_smu` ioctl status verification (incorporating key fixes from #37 by `@Deneby67`):
  - Separated benchmark worker infrastructure failures (`spawn`, `pin`, thread `panic`) via `BenchWorkerFailure` and `run_core_cycler_with_partial_report()` using `worker_handle.is_finished()`, preventing worker panics from hanging or misclassifying as `FailedCompute` while still preserving/rolling back previously measured core failures.
  - Propagated `SIG_ERR` and signal-bridge thread spawn failures via `Result` across CLI signal handlers (`test`, `sweep`, `record`, `export`, confirmation).
  - Populated `hw_status` from atomic `/dev/ryzen_smu` ioctl `self.status` responses in `RyzenSmuTransaction::mailbox_response()`.
- Unified public release & packaging automation (`packaging/scripts/release.sh`, synchronized Homebrew + Arch manifest commits).

## [v0.10.7] - 2026-12-08
- Adjusted conservative APU soft power ceilings for **Dragon Range** (`Codename::Raphael`, #44) so stock HX wattages (e.g. `100 W` STAPM / `135 W` Fast PPT / `115 W` Slow PPT) work cleanly without requiring `--allow-extreme`:
  - `apu.fast_w` now shares `ppt_limits_for(codename).soft_max_w` (`230 W` on Dragon Range, `120 W` on standard mobile APUs).
  - `apu.stapm_w` / `apu.slow_w` / `apu.apu_slow_w` use `apu_power_soft_max_for(codename)` (`150 W` on Dragon Range, `100 W` on standard mobile APUs) across `apu set`, profile validation, TUI, and GUI.

## [v0.10.6] - 2026-12-08
- Fixed **Dragon Range** (`Ryzen 7045HX` / `8040HX`, e.g. `Ryzen 9 8940HX`, CPUID `0x19/0x61` FL1 `pkg_type == 1` / PM table `0x00540108`, `0x00540208`) power-limit controls and telemetry (#44):
  - Detected mobile Dragon Range separately from desktop Raphael (preserving chiplet Curve Optimizer `RSMU 0xD5`/`0x06`/`0x07` while switching package power limits from no-op `RSMU 0x56` to verified **`MP1 0x3E`** Fast PPT, **`MP1 0x4F`/`0x4E`** STAPM, and **`MP1 0x5F`/`0x60`** Slow PPT).
  - Decoded active `STAPM` (`0x000`/`0x004`), `Slow PPT` (`0x010`/`0x014`), and `APU Slow` (`0x018`/`0x01C`) fields on `0x00540108`/`0x00540208` when non-zero (keeping desktop Raphael output uncluttered), enabling `zensmu pbo set --ppt` and `zensmu apu set --stapm/--fast/--slow`, read-after-write verification, snapshots/profiles, TUI, and GUI DPTC controls.

## [v0.10.5] - 2026-12-07
- Fixed transient `I/O error on /sys/kernel/ryzen_smu_drv/pm_table` under heavy CPU saturation (#42):
  - Updated bundled [`brauliobo/ryzen_smu`](https://github.com/brauliobo/ryzen_smu) DKMS driver pin to **`v0.4.1`**, retrying transient `SMU_Return_CmdRejectedBusy` (`0xFC`) and `SMU_Return_CommandTimeout` (`0xFB`) alongside `0xFD` during PM table transfers with escalating backoff (`10, 25, 100, 250, 250` ms) and rate-limited status logging.
  - Added brief transient `EIO` retry (`15 ms`, `40 ms`) in `SysfsTransport::read_pm_table()` so single-shot commands and older driver installs also recover cleanly.
  - Made `zensmu record` and `zensmu telemetry watch` skip isolated transient `EIO`/`EAGAIN` ticks with a stderr warning (aborting only after 5 consecutive failures) and always flush recorded output on exit.

## [v0.10.4] - 2026-12-06
- Updated bundled [`brauliobo/ryzen_smu`](https://github.com/brauliobo/ryzen_smu) DKMS driver pin to **`v0.4.0`**:
  - Table-driven per-codename platform descriptors (`smu_platforms.h`), fixed uninitialized `pm_table_version` logging in `smu_read_pm_table()`, and hardened `libsmu` (`_Thread_local` + `snprintf` + `O_RDONLY` fallback).
  - Hardened legacy `/sys/kernel/ryzen_smu_drv/` compat layer (mutex-serialized `smu_args`/`*_cmd`, `-EINVAL` on invalid write lengths, and kernel `.is_visible` attribute visibility) while preserving full ABI compatibility with both older and current `zensmu` releases.

## [v0.10.3] - 2026-12-06
- Added safe, reversible **Cyan Skillfish / AMD BC-250** (`SMU 88.6.0`, Queue 3 RSMU) tuning controls and live readbacks (#36):
  - **Thermal limit (`zensmu pbo set --tctl <40..=100>`)**: wired `set_tctl` to RSMU `0x8B` (`set_cpu_max_temperature`, hard-capped at stock `100°C`, soft ceiling `95°C`) with live unprivileged readback via RSMU `0x40` (`get_cpu_temp_max`) populating `TelemetrySnapshot.tctl_limit_c`, enabling automatic read-after-write verification, `--confirm-within` rollback, and `zensmu reset --stock` restoration to `100°C`.
  - **CPU current limit (`zensmu pbo set --tdc <A>`)**: wired `set_tdc` to RSMU `0x77` (`set_cpu_max_current`, mA).
  - **Undervolt-only all-core F/VID curve scaling (`zensmu co set --all <-50..=0>`)**: wired `set_co_all_cores` to RSMU `0x50` (`scale_f_vid_curve`, signed 16-bit in low 16 bits, strictly undervolt-only `-50..=0` with soft guard `-35` and stock `0`).
  - Explicitly excluded high-risk opcodes (`0x8F` `set_max_cpu_boost_clk` and raw VID forcing `0x0F`/`0x6D`) to prevent uncapped boost-clock board damage.
- Extended `zensmu debug probe` on Cyan Skillfish to display strictly read-only RSMU Queue 3 status (`0x36` CPU mV, `0x37` GPU mV, `0x40` Tctl max °C), updated `feature_summary()` `pbo_limits` and TUI overview write-only CO messaging for partial-capability platforms, and bumped bundled [`brauliobo/ryzen_smu`](https://github.com/brauliobo/ryzen_smu) DKMS pin to `v0.3.5` (unprivileged `O_RDONLY` allowlist for verified Cyan Skillfish Queue 3 getters).

## [v0.10.2] - 2026-12-06
- Extended `zensmu debug probe` (unprivileged) to capture Linux CPU frequency/ACPI/boost controls (`scaling_driver`, `scaling_governor`, P-states, `boost`, `EPP`) and `amdgpu` DRM power/clock controls (`power_dpm_force_performance_level`, `hwmon` `power1_cap*`, `pp_dpm_*`, `pp_od_clk_voltage`) to surface all available thermal/power tuning knobs on semi-custom APUs like the AMD BC-250 (#36).
- Added `zensmu debug smn-dump <ADDR> [-c N]` (root, strictly read-only, 1..=64 aligned 32-bit dwords) for safe contiguous SMN register inspection via `ryzen_smu`.
- Fixed `zensmu doctor` on Cyan Skillfish (`amdgpu` `gpu_metrics` telemetry now reports `[PASS]` instead of a missing `pm_table` warning; unprivileged `TestMessage` passes directly on `ryzen_smu >= 0.3.2` and disabled MP1 mailboxes no longer suggest `sudo`), labeled Cyan Skillfish telemetry headers as `amdgpu gpu_metrics v2.2`, and removed the duplicate `(0xFE)` suffix in `zensmu debug smu` status output (#36).

## [v0.10.1] - 2026-12-06
- Wired live unprivileged telemetry for **Cyan Skillfish / AMD BC-250** (`codename_id = 28`, #36) from Linux `amdgpu` `gpu_metrics v2.2` + `hwmon` (`k10temp` `Tctl` + `amdgpu` `PPT`/`vddnb`), enabling `zensmu telemetry`, `zensmu top`, `zensmu-gui`, `zensmu record`, `zensmu export --per-core`, `zensmu status`, `zensmu doctor`, and `zensmu report` out of the box (preferring `amdgpu` hwmon `PPT` in µW so unlocked 8-core loads above 65.5 W never hit `gpu_metrics_v2_2`'s `u16` mW wrap).
- Added a real 128-byte AMD BC-250 `gpu_metrics v2.2` hardware regression test fixture covering header telemetry, per-CCD L3 temperatures, and all active per-core clocks, temperatures, and power readings (#36).

## [v0.10.0] - 2026-12-06
- Added **`zensmu debug`** hardware bring-up & SMU diagnostics CLI toolset (with `--json` support):
  - `zensmu debug probe [--raw-gpu-metrics]` (unprivileged) — inspects CPUID (`family`/`model`/`stepping`/`pkg_type`), PCI Root Complex (`0000:00:00.0`), loaded AMD/SMU/DRM modules, `ryzen_smu` state, strictly read-only `TestMessage` (`0x01`) + `GetSmuVersion` (`0x02`) checks, and `/sys/class/drm/card*/device/gpu_metrics`.
  - `zensmu debug gpu-metrics [--raw]` (unprivileged) — decodes Linux `amdgpu` `gpu_metrics` `v2.x` APU metrics (GFX/SoC/L3/per-core temperatures, power, clocks, and throttle flags) plus optional hex dump.
  - `zensmu debug smn <ADDR>` (root, read-only) — safe 32-bit SMN register read via `ryzen_smu`.
  - `zensmu debug smu -m <rsmu|mp1> -o <OPCODE> [--arg ...]` (supports `--dry-run`, interactive/`--yes` confirmation guardrail outside universal read-only opcodes `0x01`/`0x02`) — mutex-serialized single SMU mailbox transaction via `ryzen_smu`.
- Added experimental read-only support for **Cyan Skillfish / Oberon** (AMD BC-250, family `0x17` model `0x47`, PCI `1022:13e0`, `codename_id = 28`, RSMU-only with MP1 disabled so it never collides with `amdgpu`, #36) and updated bundled [`brauliobo/ryzen_smu`](https://github.com/brauliobo/ryzen_smu) DKMS pin to `v0.3.4`.
- Enriched `zensmu report` to automatically include the privacy-safe Root Complex PCI vendor:device ID and `amdgpu` `gpu_metrics` summary when present.

## [v0.9.2] - 2026-12-06
- Removed the deprecated `CLEAN="make clean"` directive from `render_dkms_conf()` so DKMS 3.4+ (e.g. Fedora 45) no longer emits deprecation warnings during driver builds (#39).
- Declared workspace `rust-version = "1.93"` across all crates and kept `unsafe` + `#[allow(unused_unsafe)]` around `__cpuid` in `read_host_cpuid()` so distro toolchains such as Ubuntu 26.04's Rust 1.93 build cleanly while older compilers fail with a clear MSRV error (#40).
- Set explicit `0700`/`0755` permissions on temporary test fixtures so `cargo test --workspace` passes under `umask 0002` (Ubuntu's default user umask) as well as `0022` (#41).
- Updated bundled [`brauliobo/ryzen_smu`](https://github.com/brauliobo/ryzen_smu) DKMS pin to `v0.3.3` (clean RPM DKMS upgrade unregistration and `/usr/src/ryzen_smu-<ver>` directory ownership, deprecated `CLEAN` removal, and `dh_dkms`-matching non-zero `postinst` exit on DKMS build failure; `ryzen_smu#9`, `ryzen_smu#10`, `ryzen_smu#11`).

## [v0.9.1] - 2026-12-05
- Fixed `zensmu top` responsive layout across narrow, tiled, and wide terminals: header menu tabs now dynamically pick the richest label tier that fits without clipping `[5:Test]` or `[?:Help]`, CPU brand titles shorten cleanly without mid-word cuts, `[5:Test & Sweep]` calculates wrapped control-panel height dynamically so hint/config rows never clip, confirmation modal headers wrap dynamically, and the `?` Help overlay computes exact whitespace-preserving wrapped height with `↑/↓`/`PgUp`/`PgDn`/`Home`/`End` scrolling.
- Brought full factory-stock parity to `zensmu-gui`: added non-elevating unprivileged startup status probing (auto-loading live CO, Curve Shaper, PBO, and fused factory stock defaults on `ryzen_smu >= 0.3.2` without prompting `pkexec`), a clickable `Stock` / `Tuned: N≠stock` status pill in the top bar, a `Stock` column (`0` / `≠0`) in Per-Core Curve Optimizer, live Stock/Tuned pills in Curve Shaper, `Stock Default / Guard` delta highlights (`+15W`, `-20°C`, `Stock: 1x`) + `Revert All to Stock` in PBO Limits.
- Refreshed `docs/assets/zensmu-top.gif` (`1024×576`) and `docs/assets/zensmu-gui.gif` (`1024×592`) as full-frame widescreen `v0.9.x` recordings sized cleanly to GitHub README width (`width="100%"`).

## [v0.9.0] - 2026-12-05
- Added factory stock default visibility and one-step **Revert to Factory Stock** across CLI (`zensmu reset --stock`), live TUI (`[4:Tune]` `Stock` column, inspector `Live · Stock (delta)` readout, `[TUNED:N≠stock]` / `[STOCK]` status badge, `0` to stage stock default for any parameter, and `D` to preview & revert all controls to factory stock), and GUI (`Load Stock Defaults` in PBO Controls, live Stock/Tuned status pills in Curve Optimizer, fused TjMax readout, and `Revert to Factory Stock` in Profiles & Safety). Also extended `zensmu pbo reset` to fall back to fused factory `EDC` and `TjMax` limits.
- Overhauled unprivileged write UX and modal sizing in `zensmu top`: confirmation, disclaimer, and help modals now size dynamically to their content without empty vertical void, ops tables avoid mid-word description truncation, `[4:Tune]` panel titles adapt cleanly to terminal width, and unprivileged dry-run previews display an explicit red `READ-ONLY · NO ROOT` banner + `[n / Esc] Close Preview` instead of a misleading `Confirm & Apply` button while surfacing write refusals prominently in the `Last Event` card.
- Suppressed redundant single-CCD chrome when `n(CCD) <= 1` across `zensmu telemetry` / `zensmu report` / TUI / GUI (`Tccd1` omitted on 1-CCD CPUs), `zensmu co get` / TUI `[3:CO/Shp]` / TUI `[4:Tune]` / GUI Curve Optimizer (omit redundant `CCD`/`InCCD`/`(CCD0·L0)`/`(by CCD)` labels), and `zensmu info` / TUI `[2:Clocks]` / GUI CPU badge.
- Polished GUI dry-run modals (compact non-zero arg formatting and safety-guardrail summary pills) and removed stale `(pkexec)` suffixes from unprivileged read-only refresh buttons.

## [v0.8.5] - 2026-12-05
- Added unprivileged read-only SMU getter support via [`brauliobo/ryzen_smu`](https://github.com/brauliobo/ryzen_smu) `v0.3.2`'s kernel-allowlisted `O_RDONLY` `/dev/ryzen_smu` (`0644`): `zensmu top`, `zensmu co get`, `zensmu shaper get`, `zensmu pbo get`, `zensmu status`, and `zensmu-gui` now read Curve Optimizer, Curve Shaper, PBO Scalar, Fmax, and factory limits without `sudo` or `pkexec` (while mutating opcodes, SMN, and HSMP remain strictly root/`CAP_SYS_ADMIN`-gated and legacy drivers still fall back seamlessly).
- Updated bundled [`brauliobo/ryzen_smu`](https://github.com/brauliobo/ryzen_smu) DKMS pin to `v0.3.2`.

## [v0.8.4] - 2026-12-05
- Added unprivileged per-CCD temperature readouts (`Tccd1`, `Tccd2`, ...) from Linux `hwmon` (`k10temp` / `zenpower*`) across `zensmu telemetry` (text + JSON), live TUI (`zensmu top`), GUI dashboard temperature plot pills, Prometheus exporter (`zensmu_temperature_celsius{sensor="tccd<N>"}`), and `zensmu report` (#38).
- Updated bundled [`brauliobo/ryzen_smu`](https://github.com/brauliobo/ryzen_smu) DKMS pin to `v0.3.1` (clean Debian DKMS upgrade removal matching `dh_dkms` and dry-run-safe `make -n dkms-install`, `ryzen_smu#7`, `ryzen_smu#8`).

## [v0.8.3] - 2026-12-03
- Added verified 96-core per-core Prometheus exporter metrics (`clock_mhz`, `effective_clock_mhz`, `temperature_c`, `c0_percent`) for 12-CCD Threadripper PRO 9995WX (`Shimada Peak`, PM table `0x0073_0C04`, leaving unverified per-core voltage/power slots `None`, #23).
- Added real MIT-licensed idle and 192-thread load 9,124-byte `0x0073_0C04` PM table hardware captures as regression test fixtures verifying both header telemetry and all 96 per-core readings (#23).

## [v0.8.2] - 2026-12-03
- Added hardware-verified PM table telemetry decoding for 12-CCD Zen 5 Threadripper PRO 9995WX (`Shimada Peak`, `0x0073_0C04`, `0x23A4` = 9,124 bytes: PPT, core rail 0 TDC, Tctl limit & die temperature at `0x05C`, `FCLK`/`UCLK`/`MCLK`, `VDDCR_SOC`, `VDDCR_MISC`, and `CLDO_VDDP`, leaving untested EDC and non-VDDG slots `None`, #23).
- Exported verified per-core Prometheus metrics (clock, temperature, voltage, power) in `zensmu export` for 16-core 2-CCD Granite Ridge (`0x0062_0205`, #35).
- Unified mobile APU `pbo.ppt_w` and `apu.fast_w` validation/bounds (`5..=500 W`, soft `120 W`) and conflict checks across core, TUI, and GUI, and applied the `6200 MHz` offline soft ceiling + `readback_unavailable` flag for getterless `set_fmax` platforms such as Shimada Peak (#31).
- Hardened confirmation, rollback, and boot-guard safety: honored `--boot-guard --settle-secs` after `--confirm-within` confirmation (#28), rolled back immediately when confirmation stdin closes (`POLLHUP`/`EIO`, #29), preserved the original TUI `last-state.json` rollback target across retries (#26), wrote `modules-load.d` before saving `active.toml` (#27), and replaced `write_atomic_create_new` with `tempfile::Builder::persist_noclobber` (#25).
- Hardened telemetry recording & raw PM dumps: separated unterminated CSV/JSONL lines cleanly on `--append` with accurate rotation accounting (#32) and validated raw PM table sizes before overwriting dump files (#33).

## [v0.8.1] - 2026-12-02
- Added verified RSMU-only Curve Optimizer (`0xA3`/`0x06`/`0x07`) and PBO/status opcodes for Zen 5 Threadripper / Threadripper PRO 9000WX (`Shimada Peak`, 12-CCD / 96-core addressing verified, without inheriting `zen5_desktop()` so `RSMU 0xA6` stays `GetLN2Mode`, #23).
- Raised hard APU power ceiling (`APU_POWER_MAX_W`) from `150 W` to `500 W` so OEM EC-governed mobile profiles (e.g. Ryzen 9 6900HX factory `STAPM=204 W`, `Slow=170 W`) validate cleanly in live snapshots, rollbacks, and `zensmu persist save`, while preserving conservative `100 W`/`120 W` interactive soft limits (#24).
- Fixed SMU status & ioctl integrity: dropped the trailing non-atomic `read_smn(rsp_addr)` readback after atomic `/dev/ryzen_smu` ioctl calls and prevented a stale `hw_status == Ok` from masking explicit driver failure statuses (#21).
- Hardened profile validation & Curve Shaper preservation: added `#[serde(deny_unknown_fields)]` on profile schemas, rejected conflicting `pbo.ppt_w != apu.fast_w`, resolved partial Curve Shaper baselines before mutating any section, verified CPU codename and core count on snapshot apply, and added Vermeer B0 (`0x20`) + idle Zen 2/3 EDC floor fixes (#21).
- Hardened sweep rollback, TUI shutdown & external workload handling: unified `finish_sweep()`, wired TUI workers to honor `--sysfs-path`/`--state-dir`, joined worker threads on exit/Drop while preserving unresolved rollback failures across terminal I/O errors and retries, ran external `--cmd` workloads in their own process group with `TOSTOP` validation and leftover-descendant cleanup, and fixed PTS recorder `--append`/cap handling, `modules-load.d` comment preservation, GUI boot badge alignment, and release tag checkout (#21).
- Switched driver staging directories to private `0700` `tempfile::TempDir` with trusted-parent validation and stdin-based `sha256sum` verification (#22).

## [v0.8.0] - 2026-12-01
- Added native atomic `/dev/ryzen_smu` ioctl (`RYZEN_SMU_TRANSACTION`) support in `SysfsTransport` for [`brauliobo/ryzen_smu`](https://github.com/brauliobo/ryzen_smu) `v0.3.0+`, with automatic fallback to `flock`-serialized sysfs on legacy `0.1.7`–`0.2.x` drivers.
- Consolidated all DKMS lifecycle logic (build-before-replace, rollback, post-success pruning, DKMS 2.8/3.x parsing, UEFI Secure Boot preservation, and atomic staging of all `*.c`/`*.h` sources) into a single tested Rust engine exposed via `zensmu driver sync --hook` / `zensmu driver uninstall --hook`, replacing ~550 lines of duplicated shell scripts across Arch, DEB, RPM, and COPR package hooks.
- Pinned bundled `ryzen_smu` DKMS sources to [`brauliobo/ryzen_smu`](https://github.com/brauliobo/ryzen_smu) `v0.3.0` via a single SHA-256-verified lockfile (`packaging/ryzen_smu.lock`), using `ryzen_smu`'s canonical Clang/LLVM-aware `Makefile` (`MAKE[0]="make TARGET=${kernelver}"`) and delegating standalone `ryzen-smu-dkms` `.deb`/`.rpm` packaging to `brauliobo/ryzen_smu` releases (#20, `ryzen_smu#2`).
- Fixed fractional `pbo.scalar` comparison in `Profile::diff_against` to use `0.05` tolerance instead of integer rounding.

## [v0.7.8] - 2026-12-01
- Hardened `--confirm-within` timed rollback: validate restorable baselines upfront before writing, refuse incomplete topology or non-readback targets cleanly, restore only affected settings with per-core `continue_on_error`, support low-TDP (5–9 W) APU Fast PPT recovery, and verify restored state via settled snapshots (#19).
- Hardened `ryzen_smu` DKMS upgrades across `zensmu driver install` and Arch/DEB/RPM package hooks: build new candidates before replacing the active module, roll back to the previous DKMS version for the running kernel on activation failure, prune stale unused `zensmu`-managed versions only after activation succeeds (keeping versions installed on other kernels), parse both DKMS 2.8 and 3.x status formats, and retain freshly installed modules + autoload config under UEFI Secure Boot when `modprobe` awaits MOK enrollment (#19).
- Required `ryzen-smu-dkms.SHA256SUMS.txt` checksum verification for standalone `.deb`/`.rpm` driver package installs and restricted driver staging directories to `0700` (#19).

## [v0.7.7] - 2026-12-01
- Captured CPU and iGPU Curve Optimizer margins independently so snapshots, rollbacks, and profile exports preserve iGPU CO on Strix Point / Strix Halo even when per-core CPU CO readback is unavailable, while keeping CPU CO intact if optional iGPU readback fails (#18).
- Retried multi-page PM-table sysfs reads from offset 0 on `EAGAIN` (`WouldBlock`) to match [`brauliobo/ryzen_smu`](https://github.com/brauliobo/ryzen_smu) `v0.2.2` per-open snapshot generation tracking (#18, `ryzen_smu#1`).
- Bundled `brauliobo/ryzen_smu` `v0.2.2` (per-open PM-table snapshot generation with `-EAGAIN` on stale continuations, plus `libsmu` `0.2.x` ABI & safe fd/init fixes).
- Added Homebrew support directly from this repository (`Formula/zensmu.rb`, #17).

## [v0.7.6] - 2026-12-01
- Added verified `FCLK` (`0x4E0`), `UCLK` (`0x4E4`), `MCLK` (`0x4E8`), and `VDDCR_MISC` (`0x2E4`) telemetry decoding for Krackan / Gorgon Point PM table `0x00650008` (e.g. Ryzen AI 7 450GE, #16).

## [v0.7.5] - 2026-12-01
- Fixed Krackan / Gorgon Point PM table `0x00650008` header offsets (`+0x08` shift vs `0x00650005`, e.g. Ryzen AI 7 450GE #16): decoded VDD TDC at `0x038/0x03C`, SoC TDC at `0x040/0x044`, Tctl at `0x048/0x04C`, APU Skin at `0x050/0x054`, and `VDDCR_SOC` at `0x2D0`, and adjusted `0x00650005`/`0x00650007` minimum sizes to `0xB78`/`0xB80`.
- Raised `zensmu report --raw-pm-table` non-zero float extraction cap from `160` to `1024` so full `0xD54+`-byte PM tables capture live clock and voltage sections (#16).

## [v0.7.4] - 2026-12-01
- Added a one-time hardware-tuning risk disclaimer modal in `zensmu top` and `zensmu-gui` before the first live SMU write or boot-persistence action (persisted to `~/.config/zensmu/disclaimer.ack`), keeping read-only telemetry, dry-run previews, and rollback/reset recovery unblocked.
- Appended the hardware-tuning risk disclaimer to `zensmu --help` and the generated man page.
- Clarified project and package descriptions across `README.md`, manifests, and packaging to emphasize defensive guardrails rather than implying risk-free operation.

## [v0.7.3] - 2026-12-01
- Scaled Zen 2 (`Matisse`) and Zen 3 (`Vermeer`) PM-table EDC current by average core C0 residency (floored at TDC), fixing artificially high idle EDC readings while preserving full-load accuracy (#11).
- Automatically rolled back partially applied PBO/APU limits when a TUI apply fails partway through, keeping staged edits intact for retry and preserving learned board caps (#14).
- Surfaced per-operation unavailable PM-table readback status (`readback_unavailable`) across CLI text/JSON output, timed confirmation prompts, TUI flash banners, and GUI toasts when a limit write is accepted by the SMU without PM-table readback (#15).

## [v0.7.2] - 2026-12-01
- Retried transient PM-table read and short-read errors during post-write limit verification, surfacing `verification_unavailable` when no sample can be read while keeping unsupported or oversized layouts optional (#12).
- Automatically rolled back changed PBO/APU limits when a CLI `pbo set`, `pbo reset`, `apu set`, or `profile apply` fails partway through, continuing across individual restore failures and reporting rollback status alongside the original error (#13).

## [v0.7.1] - 2026-11-30
- Bundled [`brauliobo/ryzen_smu`](https://github.com/brauliobo/ryzen_smu) `v0.2.1`, fixing a Zen 5 (`Granite Ridge`) PM table probe race (`0xFD` `CmdRejectedPrereq`) that could disable `pm_table` during live DKMS module reload on upgrade until a manual `rmmod`/`modprobe`.
- Generalized `0xFD` PM table transfer backoff retries to all supported CPUs and lowered optional SMU probe rejections from `pr_warn` to `pr_debug` to keep `dmesg` clean.

## [v0.7.0] - 2026-11-30
- Switched bundled DKMS driver, `zensmu driver install`, and packaging to our maintained [`brauliobo/ryzen_smu`](https://github.com/brauliobo/ryzen_smu) `v0.2.0` fork (fixes mailbox retry-wrap, `smu.c:213` false-OK, Clang/LLVM kernel builds, Lucienne/Renoir SMU version handling, and adds chunked `bin_attribute` PM tables up to `0x2D74` bytes).
- Added Krackan / Gorgon Point PM table support (`0x00650005`, `0x00650007`, `0x00650008` — e.g. Ryzen AI 7 450GE, #10) and aligned Strix Point (`0x005D0008`–`0x005D000B`) offsets.
- Added Shimada Peak (Threadripper 9000 / PRO 9000WX) codename recognition, Fire Range / Cezanne PM table driver coverage, and `CODENAME_RAVENRIDGE2` `pm_table_version` support (#9).
- Enabled driver-aware `>4096 B` PM table reads for `ryzen_smu >= 0.2.0` while keeping the `4096 B` safety guard for legacy `0.1.x` drivers.
- Live-reload `ryzen_smu` automatically on `zensmu`-managed DKMS package upgrades without requiring a reboot.

## [v0.6.2] - 2026-11-30
- Fixed AM4 Ryzen 3000G (`Raven Ridge 2` / Picasso, e.g. Ryzen 5 PRO 3400G) CPU identity check and added 1708-byte (`0x6AC`) PM table decoding for STAPM, PPT, TDC, EDC, and Tctl limit (#9).
- Disabled bogus `RSMU 0xAF` per-core Curve Optimizer readback on Zen 5 APUs (`StrixPoint` / Krackan Point, #10) and aligned CO writes with the verified `MP1`-first path.

## [v0.6.1] - 2026-11-30
- Full GUI (`760×520` minimum window) and TUI (`60×18` to wide terminals) responsiveness overhaul across all tabs, grids, plots, and scrollable modals with zero clipping or text overlap.

## [v0.6.0] - 2026-11-30
- Redesigned `zensmu-gui` sidebar as a resizable, scrollable panel (fixes SYSTEM card ordering and overlap on high-core CPUs like 9950X3D, #7) and replaced missing font glyphs with vector indicators.
- Added GUI Undervolt Sweep view with Markdown export, `Ctrl+1..5` / `Ctrl+P` shortcuts, and saved GUI preferences (`~/.config/zensmu/gui.toml`).
- Added `[5:Test & Sweep]` tab in `zensmu top` for full Core-Cycler & Undervolt Sweep TUI parity.

## [v0.5.0] - 2026-11-29
- Added `zensmu sweep` automated fail-fast Curve Optimizer undervolt sweep with builtin/custom workloads, automatic rollback on error, and Markdown comparison table output.

## [v0.4.1] - 2026-11-29
- Added brief worker-pin warmup before initial frequency sampling in `zensmu test` / `bench`.
- Marked Ryzen 9 9950X3D (2-CCD Granite Ridge `0x00620205`, #6) and Rembrandt (`0x00450005`, #5) as hardware-verified.

## [v0.4.0] - 2026-11-28
- Made bundled DKMS package upgrades idempotent (skip redundant rebuilds when the same driver version is already installed).
- Consolidated shared core, CLI, and GUI helpers and diagnostic messages.

## [v0.3.5] - 2026-11-28
- Improved diagnostics when CPU or BIOS locks Curve Optimizer overclocking, surfacing a clear hint instead of a generic SMU rejection error (#4).

## [v0.3.4] - 2026-11-28
- Added PM-table settle retries for stale readbacks and fixed Cezanne/APU thermal & mailbox fallbacks (#4).
- Verified Cezanne `0x00400005` PM table telemetry on Ryzen 7 5800H (#4).

## [v0.3.3] - 2026-11-28
- Fixed Raphael PM table EDC offsets and verified `0x00540004` on Ryzen 9 7950X3D (#3).
- Fixed CPPC preferred-core ranking decoding (`GetPerfData` as `(ccd, local_core)`).

## [v0.3.2] - 2026-11-27
- Added AMD Ryzen AI Max+ 395 (Strix Halo) PM table `0x0064020C` support and verified Zen 5 APU Curve Optimizer write opcodes (#1, #2).

## [v0.3.1] - 2026-11-27
- Added first-class bundled `ryzen_smu` DKMS build/install/uninstall hooks across `.deb`, `.rpm`, tarball, and Arch packages (auto-skipping externally installed drivers).

## [v0.3.0] - 2026-11-26
- Added per-core Curve Optimizer stability tester (`zensmu test`), unprivileged Prometheus exporter (`zensmu export`), desktop launcher/icon, man page, and Secure Boot / lockdown diagnostics.
- Published APT & RPM repositories, Fedora COPR spec, and full hardware support matrix.

## [v0.2.1] - 2026-11-26
- Added built-in `zensmu driver` tooling (`status`, `load`, `install`, `uninstall`), interactive first-run driver setup prompts, and standalone `ryzen-smu-dkms` `.deb`/`.rpm` release packages.

## [v0.2.0] - 2026-11-26
- Added telemetry recording (`CSV`, `JSONL`, Phoronix Test Suite + `systemd` user service), board-cap clamp detection UX, factory TDP/TjMax reporting, and privacy-safe `zensmu report` GitHub issue generator.
- Added automated CI multi-distro release packaging (`.tar.gz`, `.deb`, `.rpm`, `.pkg.tar.zst`).

## [v0.1.1] - 2026-11-26
- Initial public release: safety-first Rust CLI (`zensmu`), live TUI (`zensmu top`), and unprivileged desktop GUI (`zensmu-gui` with `pkexec` elevation).
- Supports Curve Optimizer (per-core, all-core, iGPU), Zen 5 15-point Curve Shaper, PBO & APU DPTC limits, harvested-core discovery, SMN RSP false-OK defense, snapshots/rollback, boot/resume `systemd` persistence, and WCAG 2.1 AA validated dark UI.

[v0.7.1]: https://github.com/brauliobo/zensmu/compare/v0.7.0...v0.7.1
[v0.7.0]: https://github.com/brauliobo/zensmu/compare/v0.6.2...v0.7.0
[v0.6.2]: https://github.com/brauliobo/zensmu/compare/v0.6.1...v0.6.2
[v0.6.1]: https://github.com/brauliobo/zensmu/compare/v0.6.0...v0.6.1
[v0.6.0]: https://github.com/brauliobo/zensmu/compare/v0.5.0...v0.6.0
[v0.5.0]: https://github.com/brauliobo/zensmu/compare/v0.4.1...v0.5.0
[v0.4.1]: https://github.com/brauliobo/zensmu/compare/v0.4.0...v0.4.1
[v0.4.0]: https://github.com/brauliobo/zensmu/compare/v0.3.5...v0.4.0
[v0.3.5]: https://github.com/brauliobo/zensmu/compare/v0.3.4...v0.3.5
[v0.3.4]: https://github.com/brauliobo/zensmu/compare/v0.3.3...v0.3.4
[v0.3.3]: https://github.com/brauliobo/zensmu/compare/v0.3.2...v0.3.3
[v0.3.2]: https://github.com/brauliobo/zensmu/compare/v0.3.1...v0.3.2
[v0.3.1]: https://github.com/brauliobo/zensmu/compare/v0.3.0...v0.3.1
[v0.3.0]: https://github.com/brauliobo/zensmu/compare/v0.2.1...v0.3.0
[v0.2.1]: https://github.com/brauliobo/zensmu/compare/v0.2.0...v0.2.1
[v0.2.0]: https://github.com/brauliobo/zensmu/compare/v0.1.1...v0.2.0
[v0.1.1]: https://github.com/brauliobo/zensmu/releases/tag/v0.1.1
