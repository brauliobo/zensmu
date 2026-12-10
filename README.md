# zensmu

[![CI](https://img.shields.io/github/actions/workflow/status/brauliobo/zensmu/ci.yml?branch=main&label=CI)](https://github.com/brauliobo/zensmu/actions/workflows/ci.yml)
[![Latest Release](https://img.shields.io/github/v/release/brauliobo/zensmu?label=release)](https://github.com/brauliobo/zensmu/releases)
[![AUR zensmu-bin](https://img.shields.io/aur/version/zensmu-bin?label=AUR%20zensmu-bin)](https://aur.archlinux.org/packages/zensmu-bin)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

**Rust CLI, live TUI (`zensmu top`), and unprivileged desktop GUI (`zensmu-gui`) for AMD Ryzen SMU control, memory inspection/testing, and telemetry on Linux — built with verification, rollback, and crash-guard protections.**

Uses the maintained [`brauliobo/ryzen_smu`](https://github.com/brauliobo/ryzen_smu) DKMS kernel module (`/sys/kernel/ryzen_smu_drv`, v0.2.0+ hard fork of `ryzen_smu` with Zen 5 / Krackan / Gorgon / Fire Range / Shimada Peak / Dragon Range / Cyan Skillfish support, atomic `/dev/ryzen_smu` ioctls, unprivileged UMC SMN & ACPI AOD WMI support in `v0.4.2`, mailbox safety & Clang kernel fixes) — no custom kernel required.

> [!WARNING]
> **Disclaimer:** Modifying CPU voltage, power, thermal, or memory limits via SMU/AOD carries inherent risk of system instability, crashes, data loss, voided warranty, or hardware damage. Built-in guardrails reduce risk but cannot eliminate it — use at your own risk.

### Live TUI (`zensmu top`)

<p align="center">
  <img src="docs/assets/zensmu-top.gif" alt="zensmu top live TUI monitoring and interactive tuning" width="100%" />
</p>

### Desktop GUI (`zensmu-gui`)

<p align="center">
  <img src="docs/assets/zensmu-gui.gif" alt="zensmu-gui WCAG-validated desktop cockpit" width="100%" />
</p>

---

## Highlights

- **Unified 5-tab TUI, desktop GUI, and scriptable CLI:** `zensmu` (with `--json`), mouse-interactive `zensmu top`, and unprivileged `zensmu-gui` (elevates narrowly via `pkexec` only on write) sharing 5 flat top-level tabs (`Monitor`, `CPU`, `Memory`, `Test`, `System`) with collapsible sections and live stock-vs-tuned tracking.
- **Defensive SMU transport & write guardrails:** uses atomic `/dev/ryzen_smu` transactions (`v0.3.0+`) with `flock`-serialized sysfs fallback, defeats `ryzen_smu 0.1.7`'s `smu.c:213` false-OK bug via read-only SMN RSP + read-after-write verification, cross-checks `CPUID`, discovers harvested cores automatically, and protects writes with `--dry-run`, `--confirm-within`, snapshots/rollback, `--allow-extreme` soft bounds, and a boot-loop crash guard.
- **Full Desktop, HEDT & Mobile APU tuning:** Curve Optimizer (all-core, per-core ranges, iGPU), Zen 5 15-point Curve Shaper (`5` freq tiers × `3` temp bands), PBO (`PPT`, `TDC`, `EDC`, `Tctl`/`TjMax`, `Scalar`, `Fmax`, fused factory defaults), Mobile APU DPTC (`STAPM`, time constants, `Fast`/`Slow`/`APU Slow`, SoC `TDC`/`EDC`, `APU`/`dGPU` skin temps, `max-performance`/`power-saving` modes), and CPPC core ranking.
- **Memory timings, SPD/SMBIOS, ACPI AOD & ABL lock detection (`zensmu memory`):** decodes active AMD UMC timings (`tCL`, `tRCDRD`/`WR`, `tRP`, `tRAS`, `tRC`, `tRRDS`/`L`, `tFAW`, `tWTRS`/`L`, `tWR`, `tRTP`, `tCWL`, `tREFI`, `tRFC1`/`2`/`sb`, turnarounds, `GDM`/`Cmd2T`/`PD`/`BGS`, PHY/PDA/Nitro/per-CS refresh/P-states), `FCLK`/`UCLK`/`MCLK` ratio & voltages, SMBIOS Type 17 slots, SMBus SPD EEPROMs (`spd5118`/`ee1004`), and motherboard ACPI AOD WMI (`AM01`–`AM09` via `ryzen_smu >= 0.4.2`) with staged AOD / `--direct-smn` edits and post-POST ABL lock reporting.
- **Built-in CPU & DRAM stability testing:** unprivileged per-core Core-Cycler (`zensmu test`: `mixed`, `integer`, `fp`, `cache`, `memory` workloads with compute + MCE/EDAC/dmesg checks and optional `--rollback-on-fail`), unprivileged multi-threaded L3-bypassing DRAM / UMC / FCLK stress testing (`zensmu memory test`), and automated fail-fast Undervolt Sweeps (`zensmu sweep` with built-in workloads or custom commands + `--markdown` export).
- **Live telemetry, recording, Prometheus & boot persistence:** per-CCD `Tccd` temperatures, raw PM table dump, `CSV`/`JSONL`/Phoronix Test Suite (`PTS`) recording with size rotation and `zensmu-record.service` daemon, OpenMetrics/Prometheus HTTP exporter (`zensmu export` + per-core metrics + `zensmu-exporter.service`), declarative TOML profiles, `systemd` boot/resume persistence, privacy-safe GitHub diagnostic reports (`zensmu report`), and low-level hardware bring-up utilities (`zensmu debug`).

---

## Install

Every package bundles the `ryzen_smu` DKMS module and automatically builds/loads it on install (skipping safely if `ryzen_smu` is already installed) and removes it on uninstall.

### Arch Linux / CachyOS (AUR)

```bash
paru -S zensmu-bin     # prebuilt binary
paru -S zensmu-git     # build from main
```

### Debian / Ubuntu (APT Repo)

```bash
echo "deb [trusted=yes] https://brauliobo.github.io/zensmu/apt ./" | sudo tee /etc/apt/sources.list.d/zensmu.list
sudo apt update && sudo apt install linux-headers-$(uname -r) zensmu
```

### Fedora / RHEL / openSUSE (RPM Repo)

```bash
# Fedora / RHEL
curl -fsSL https://brauliobo.github.io/zensmu/rpm/zensmu.repo | sudo tee /etc/yum.repos.d/zensmu.repo
sudo dnf install kernel-devel-$(uname -r) zensmu

# openSUSE
sudo zypper addrepo --no-gpgcheck https://brauliobo.github.io/zensmu/rpm zensmu
sudo zypper refresh && sudo zypper install --allow-unsigned-rpm kernel-default-devel dkms zensmu
```

### Homebrew (Linux / Atomic Distros)

```bash
brew tap brauliobo/zensmu https://github.com/brauliobo/zensmu.git
brew install brauliobo/zensmu/zensmu
# Automatic updates via:
brew upgrade zensmu
```

> Homebrew installs the prebuilt `zensmu` CLI/TUI, `zensmu-gui`, man page, shell completions, and bundled packaging files (systemd/polkit/desktop/DKMS sources under `$(brew --prefix zensmu)/share/zensmu/packaging`). On immutable/atomic distros (Bazzite, Bluefin, Aurora, Silverblue), ensure the `ryzen_smu` kernel module is present in your image or layered via `rpm-ostree`.

### Direct Packages, COPR & Source

Direct `.deb`, `.rpm`, `.pkg.tar.zst`, `.tar.gz`, and standalone `ryzen-smu-dkms` packages are on [GitHub Releases](https://github.com/brauliobo/zensmu/releases); a Fedora COPR spec is in [`packaging/copr/zensmu.spec`](packaging/copr/zensmu.spec).

```bash
git clone https://github.com/brauliobo/zensmu.git && cd zensmu
cargo build --release --workspace
sudo ./target/release/zensmu driver install   # installs headers/dkms if needed, builds & loads ryzen_smu
```

> **Driver & Secure Boot:** Manage the DKMS module anytime with `zensmu driver status`, `sudo zensmu driver install`, `sudo zensmu driver load`, or `sudo zensmu driver uninstall`. Under UEFI Secure Boot, enroll the DKMS MOK (`sudo mokutil --import /var/lib/dkms/mok.pub` and reboot) or disable Secure Boot.

---

## Live TUI & Desktop GUI

```bash
zensmu top                # Unprivileged live telemetry, Memory UMC/AOD, Core-Cycler & Memory Stress
zensmu top --interval 250ms
sudo zensmu top           # Full interactive tuning + persistence actions
zensmu-gui                # Unprivileged desktop GUI (pkexec only on privileged writes)
```

### `zensmu top` Controls (5 Flat Tabs + Mouse)

- **Navigation & View:** `1`–`5`, `Tab`/`Shift+Tab`, `t` (`[2:CPU]`), `M` (`[3:Memory]`), or **mouse clicks** switch tabs (`[1:Monitor]`, `[2:CPU]`, `[3:Memory]`, `[4:Test]`, `[5:System]`); `?` opens scrollable help; mouse wheel scrolls lists and modals; `p`/`Space` pauses polling; `+`/`-` adjusts poll interval (`100ms`–`10000ms`); `r` forces refresh; `q` quits.
- **`[2:CPU]` & `[3:Memory]` Tuning:** `↑`/`↓`/`PgUp`/`PgDn`/`Home`/`End` or click selects rows; `[` / `]` jumps sections; `←`/`→` (`h`/`l`) collapses/expands the selected section header (or steps values; `Shift+←/→` or `H`/`L` for coarse steps); `0`/`Backspace` stages stock default or reverts to live; `u` discards staged edits; `x` toggles `Allow Extreme`; `v` toggles extra PHY/PDA/P-states view & `b` toggles BIOS AOD in Memory; `a`/`Enter` opens the `--dry-run` confirmation modal.
- **`[4:Test]` Testing:** `m` / `[` / `]` or clicking mode badges switches between `Core-Cycler (unpriv)`, `Memory Stress (unpriv)`, and `Undervolt Sweep (fail-fast)`; `c`/`d`/`n`/`v`/`k` cycle workload/threads, duration, passes/cooldown, preset/stop-on-error, and keep-best; `g`/`Enter` runs; `s`/`Esc` stops cleanly; `e` exports sweep Markdown (`/tmp/zensmu-sweep.md`).
- **Recording & System (`[5:System]`):** `w`/`W` starts/stops telemetry recording and cycles `CSV`/`JSONL`/`PTS`; `s` saves `/etc/zensmu/active.toml`; `P`/`E`/`C` persist + enable/toggle `zensmu-apply.service` or clear boot guard; `R`/`B`/`Z`/`D` open rollback, boot-baseline reset, `CO=0`, or factory stock reset modals.

### `zensmu-gui` Shortcuts

- `Ctrl+1`–`5` switch tabs (`Monitor`, `CPU`, `Memory`, `Test`, `System`), `Ctrl+P` pauses telemetry, `Ctrl++`/`-`/`0` adjusts UI zoom (`0.85x`–`1.60x`, persisted alongside window preferences in `~/.config/zensmu/gui.toml`).

---

## CLI Examples

Global flags supported across commands: `--json`, `--dry-run`, `--yes` (`-y`), `--allow-extreme`, `--confirm-within <DURATION>`, `--sysfs-path <PATH>`, `--state-dir <PATH>`, `--no-cpuid-check`, `-v`/`-vv`, `-q`.

### Diagnostics, Telemetry & Driver

```bash
zensmu driver status                           # inspect ryzen_smu, DKMS, headers, Secure Boot
sudo zensmu driver install                     # build/install bundled ryzen_smu via DKMS (--method auto|dkms|source|package)
sudo zensmu doctor                             # safety check: sysfs, CPUID, PM table, boot guard, mailboxes
zensmu info                                    # CPU identity, topology, harvested cores, capabilities
sudo zensmu status                             # unified CO / Curve Shaper / PBO / telemetry snapshot
zensmu telemetry                               # one-shot PM table read (also --json)
zensmu telemetry watch --interval 500ms        # live CLI stream
zensmu telemetry dump /tmp/pm_table.bin        # raw pm_table binary capture
zensmu report --raw-pm-table --open            # privacy-safe bug / CPU-support report in browser
zensmu completions zsh > _zensmu               # bash | zsh | fish completions
zensmu manpage > zensmu.1                      # generate troff man page
```

### Curve Optimizer, Curve Shaper, PBO & Mobile APU DPTC

```bash
# Curve Optimizer (desktop & mobile; core lists and ranges supported)
sudo zensmu co get
sudo zensmu co set --all -20 --dry-run
sudo zensmu co set --all -20 --confirm-within 30s
sudo zensmu co set --core 0=-15,1=-15,2..7=-25 --igpu -10
sudo zensmu co reset

# Zen 5 Curve Shaper (5 freq tiers: min, low, med, high, max; 3 bands: low, med, high)
sudo zensmu shaper get
sudo zensmu shaper set --freq high --temp low=-10,med=-15,high=-5
sudo zensmu shaper set --all -10
sudo zensmu shaper reset

# Desktop & HEDT Precision Boost Overdrive (supports W/mW, A/mA, C, MHz/GHz)
sudo zensmu pbo get                            # includes fused factory defaults & CPPC core ranking
sudo zensmu pbo set --ppt 105W --tdc 80A --edc 150A --tctl 85C --scalar 2 --fmax 5.55GHz
sudo zensmu pbo reset

# Mobile APU DPTC limits & power modes
sudo zensmu apu set --stapm 28W --stapm-time 120s --fast 45W --slow 35W --slow-time 10s \
    --apu-slow 30W --tdc-soc 25A --edc-soc 45A --apu-skin 48C --mode max-performance
```

> Conservative soft safety bounds (e.g. CO `-35` on Zen 4/5 or `-25` on Zen 3; PBO `230 W`) require `--allow-extreme`; hardware ceilings (such as Tctl/TjMax) cannot be bypassed.

### Memory Timings, SPD/SMBIOS, ACPI AOD & Stress Test

```bash
zensmu memory                                  # active UMC timings, clocks/voltages (unpriv on ryzen_smu >= 0.4.2)
zensmu memory --all-channels --aod-params      # all populated channels + motherboard ACPI AOD parameter table
sudo zensmu memory spd                         # SMBIOS Type 17 DIMMs + SMBus SPD EEPROM profiles (JEDEC/XMP/EXPO)

# Unprivileged L3-bypassing DRAM / UMC / FCLK verification (bit-exact patterns + MCE/EDAC checks)
zensmu memory test --duration 60s --threads 8

# Experimental: stage ACPI AOD BIOS parameter writes or attempt direct UMC SMN register writes
sudo zensmu memory set --vddio 1250 --tcl 30 --dry-run
sudo zensmu memory set --param trefi=65535 --direct-smn --channel 0 --pstate 0 --dry-run
```

### Stability Testing & Automated Undervolt Sweeps

```bash
# Unprivileged per-core Core-Cycler (workloads: mixed, integer, fp, cache, memory)
zensmu test --cores 0..7 --duration 30s --passes 2 --workload mixed
sudo zensmu test --duration 30s --workload cache --rollback-on-fail

# Fail-fast Undervolt Sweep (tests CO steps, records avg/peak MHz/°C/W + MCE, restores snapshot)
sudo zensmu sweep --steps 0,-10,-15,-20,-25,-30 --duration 30s --markdown -o sweep.md
sudo zensmu sweep --start 0 --end -30 --step 5 --workload memory --keep-last-passed --markdown
sudo zensmu sweep --steps 0,-15,-20,-25 --cooldown 5s -- stress-ng --cpu 0 --timeout 60s --verify
```

### Telemetry Recording & Prometheus / OpenMetrics Exporter

```bash
# Record live telemetry to CSV, JSONL, or Phoronix Test Suite XML
zensmu record --interval 500ms --duration 10m --tag co-20 -o run.jsonl
zensmu record --pts-name ryzen-co20 --duration 5m
zensmu record --append --max-size 50 --rotate 5   # auto-rotates at 50 MiB keeping 5 backups
zensmu record export-pts run.csv --pts-name ryzen-baseline --title "9700X CO -20"
zensmu record service enable                      # unprivileged systemd user daemon (zensmu-record.service)

# Unprivileged Prometheus / OpenMetrics endpoint (http://127.0.0.1:9452/metrics)
zensmu export --listen 127.0.0.1:9452
zensmu export service enable                      # unprivileged systemd user daemon (zensmu-exporter.service)
```

### Profiles, Rollback, Reset & Boot/Resume Persistence

```bash
sudo zensmu profile save /etc/zensmu/daily.toml
zensmu profile validate /etc/zensmu/daily.toml
sudo zensmu profile diff /etc/zensmu/daily.toml
sudo zensmu profile apply /etc/zensmu/daily.toml --dry-run
sudo zensmu profile list

sudo zensmu rollback                           # restore pre-change state from last-state.json
sudo zensmu reset                              # restore initial boot baseline snapshot
sudo zensmu reset --stock                      # reset CO/Shaper=0, Scalar=1x, fused factory PBO/APU limits

sudo zensmu persist status                     # unprivileged status check
sudo zensmu persist save --enable              # write /etc/zensmu/active.toml + enable boot & resume hooks
sudo zensmu persist save --enable --enforce    # also enable continuous limit-enforce watchdog (zensmu-enforce.service)
sudo zensmu persist enforce --interval 1s      # foreground watchdog restoring drifted limits from /etc/zensmu/active.toml
sudo zensmu persist disable --remove-profile
sudo zensmu profile clear-guard                # clear tripped boot-loop sentinel after recovery
```

### Laptop ACPI / Thermal Conflict Detection & Mitigations

Laptop firmware Embedded Controllers (`DSDT`/`SSDT` `ALIB(0x0C)`), `amd_pmf`, OEM WMI drivers, power daemons, and ACPI `_PPC` frequency caps can overwrite runtime PBO/APU limits or cap max clocks under load:

```bash
sudo zensmu doctor                             # flags active ACPI EC/ALIB, driver, and _PPC clock conflicts
sudo zensmu conflicts                          # inspect DSDT/SSDT handlers, SMUF targets, OEM tables, drivers, GPEs
sudo zensmu conflicts enforce enable           # enable zensmu-enforce.service watchdog to re-apply drifted limits
sudo zensmu conflicts unlock-clocks            # set ignore_ppc=1 and restore scaling_max_freq when _PPC caps clocks
sudo zensmu conflicts unbind amd-pmf           # temporarily unbind a competing thermal/WMI driver (--dry-run first)
```

### Hardware Bring-up & Low-Level Debug

```bash
zensmu debug probe --raw-gpu-metrics           # unprivileged CPUID, PCI root complex, modules, SMU ping
zensmu debug gpu-metrics --raw                 # decode Linux amdgpu gpu_metrics v2.x (APUs / BC-250)
sudo zensmu debug smn 0x03B10A80               # strictly read-only 32-bit SMN register read
sudo zensmu debug smn-dump 0x00050200 -c 16    # read 1..=64 contiguous SMN dwords
sudo zensmu debug smu -m rsmu -o 0x02 --arg 0  # single serialized SMU mailbox call (--dry-run supported)
```

---

## Supported CPUs

Unverified codenames are refused rather than guessed. See [`docs/HARDWARE_MATRIX.md`](docs/HARDWARE_MATRIX.md) for full CPUID mappings, PM tables, and validation status.

| Generation | Codenames | CO | iGPU CO | Shaper | PBO | Scalar | Fmax | Fused | APU DPTC |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **Zen 5 Desktop / Chiplet** | Granite Ridge (9000 / X3D), Fire Range | R/W (`±50`) | R/W | R/W* | W | R/W | R/W | R | — |
| **Zen 5 HEDT** | Shimada Peak (TR PRO 9000WX) | R/W (`±50`) | — | — | W | R/W | W | — | — |
| **Zen 4 Desktop / Chiplet / HEDT** | Raphael (7000), Dragon Range (7045HX/8040HX), Storm Peak | R/W (`±50`) | R/W | — | W | R/W | R/W | R | Dragon Range |
| **Zen 3 Desktop / HEDT** | Vermeer (5000), Chagall (TR 5000) | R/W (`±30`) | — | — | W | R/W | R | — | — |
| **Zen 2 Desktop / HEDT** | Matisse (3000), Castle Peak (TR 3000) | — | — | — | W | R/W | R | — | — |
| **Zen / Zen+ Desktop / HEDT** | Summit / Pinnacle Ridge, Colfax, TR | — | — | — | W | R/W | — | — | — |
| **Zen 5 Mobile / Halo APUs** | Strix Point, Krackan / Gorgon Point, Strix Halo | W (`±50`) | R/W | — | W | R/W | R/W | R | W |
| **Zen 4 Mobile / Desktop APUs** | Phoenix, Hawk Point (7040/8040/8000G) | R/W (`±50`) | R/W | — | W | R/W | R/W | R | W |
| **Zen 3+ Mobile APUs** | Rembrandt | R/W (`±30`) | R/W | — | W | R/W | R/W | R | W |
| **Zen 3 Mobile / Desktop APUs** | Cezanne (5000G/U/H) | R/W (`±30`) | R/W | — | W | R/W | R | R | W |
| **Zen 2 Mobile / Handheld APUs** | Renoir, Lucienne, Van Gogh (Steam Deck) | W (Van Gogh) | — | — | W | R/W | R | R | W |
| **Zen 2 Semi-Custom APU** | Cyan Skillfish (AMD BC-250)** | W (`-50..=0`) | — | — | TDC/Tctl | — | — | — | `gpu_metrics` |
| **Zen / Zen+ Mobile APUs** | Raven Ridge, Raven Ridge 2, Dali, Picasso | — | — | — | W | R/W | R | R (Picasso) | W |

*\*Curve Shaper requires AGESA/SMU firmware exposing `0x84`/`0xA6`; when locked (`0xFE`), `zensmu` skips it cleanly.*  
*\*\*Cyan Skillfish uses Queue 3 RSMU (`0x50` CO undervolt-only, `0x77` TDC, `0x8B`/`0x40` Tctl) and `amdgpu` `gpu_metrics v2.2` + `hwmon` telemetry (requiring `ryzen_smu >= 0.3.5`).*

---

## Persistence & Safety

- **Boot & Resume Crash Guard:** `sudo zensmu persist save --enable` saves writable live settings to `/etc/zensmu/active.toml`, ensures `ryzen_smu` autoloads via `/etc/modules-load.d/ryzen_smu.conf`, and enables `zensmu-apply.service` + the `systemd-sleep` resume hook with a settle guard. If an unstable tune crashes during the settle window, auto-apply is blocked on the next boot until cleared with `sudo zensmu profile clear-guard`.
- **Non-goals:** No static Vcore/VID overrides, no arbitrary unvalidated raw SMN writes, no blind PM table parsing, and no root GUI. Always preview with `--dry-run` and stress-test before persisting.

MIT License — see [`LICENSE`](LICENSE).
