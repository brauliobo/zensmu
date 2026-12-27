# Supported AMD Ryzen Hardware Matrix

`zensmu` uses strict, per-generation static SMU capability tables and version-gated PM table decoders. Unknown codenames, mismatched CPUID family/model pairs, or unverified PM table versions are explicitly refused rather than guessed.

> **Kernel driver note:** `zensmu` bundles and builds [`brauliobo/ryzen_smu`](https://github.com/brauliobo/ryzen_smu) (`v0.2.0+`, maintained hard fork of `amkillam/ryzen_smu`) with Zen 5 (`Granite Ridge`, `9000X3D`, `Fire Range`, `Strix Point`, `Krackan/Gorgon Point`, `Strix Halo`, `Shimada Peak`), chunked `bin_attribute` PM tables (`>4096 B`), mailbox false-OK & retry-wrap fixes, and Clang/LLVM kernel support (automated by `sudo zensmu driver install` or package post-install).
>
> **Secure Boot / Kernel Lockdown:** Out-of-tree DKMS modules like `ryzen_smu` cannot load unsigned when UEFI Secure Boot is enabled or `/sys/kernel/security/lockdown` is set to `integrity`/`confidentiality`. Enroll your DKMS Machine Owner Key (`sudo mokutil --import /var/lib/dkms/mok.pub` and reboot) or disable Secure Boot in UEFI firmware. Check your current status with `zensmu driver status`.

---

## Validation Status Legend

| Status | Meaning |
| :--- | :--- |
| **Hardware-verified** | Tested directly on live silicon with verified SMU mailbox responses, SMN RSP verification, and decoded PM table telemetry. |
| **Spec-implemented — community report welcome** | Implemented from `ryzen_smu` / `ZenStates-Core` register specs and unit-tested against synthetic fixtures; live hardware reports are welcome to promote to Hardware-verified. |

---

## Desktop & HEDT Processors

| Generation | Codename (Driver ID) | Example SKUs | CPUID (Fam / Model) | Curve Optimizer | iGPU CO | Curve Shaper | PBO Limits / Scalar / Fmax | APU DPTC | PM Table Versions | Validation Status |
| :--- | :--- | :--- | :---: | :---: | :---: | :---: | :---: | :---: | :--- | :--- |
| **Zen 5 Desktop** | **Granite Ridge** (`23`) | Ryzen 5 9600X, Ryzen 7 9700X, Ryzen 9 9900X / 9950X | `0x1A` / `0x44` | R/W (`-50..+50`, soft `-35`) | R/W | R/W* | PPT, TDC, EDC, Tctl, Scalar R/W, Fmax R/W, Fused R | — (Slow PPT W) | 1-CCD (`0x724` B): `0x0062_0105`, `0x0062_1101`, `0x0062_1102`<br>2-CCD (`0x994` B): `0x0062_0205`, `0x0062_1201`, `0x0062_1202` | **Hardware-verified** (Ryzen 7 9700X `0x0062_0105`, Ryzen 9 9950X3D `0x0062_0205`) |
| **Zen 5 Desktop X3D** | **Granite Ridge** (`23`) | Ryzen 7 9800X3D, Ryzen 9 9900X3D / 9950X3D | `0x1A` / `0x44` | R/W (`-50..+50`, soft `-35`) | R/W | R/W* | PPT, TDC, EDC, Tctl, Scalar R/W, Fmax R/W, Fused R | — (Slow PPT W) | Same as Granite Ridge (`0x0062_0105`/`1101`/`1102` 1-CCD; `0x0062_0205`/`1201`/`1202` 2-CCD) | **Hardware-verified** (Ryzen 9 9950X3D, `0x0062_0205` telemetry, 16-core CO R/W & Curve Shaper readback) |
| **Zen 5 Mobile Chiplet** | **Fire Range** (mapped to `GraniteRidge` `23`) | Ryzen 9 9850HX, 9955HX, 9955HX3D | `0x1A` / `0x44`, `0x47` | R/W (`-50..+50`, soft `-35`) | R/W | R/W* | PPT, TDC, EDC, Tctl, Scalar R/W, Fmax R/W, Fused R | — (Slow PPT W) | Granite Ridge layouts (`0x0062_*`) | **Spec-implemented — community report welcome** |
| **Zen 5 HEDT** | **Shimada Peak** (`27`) | Threadripper 9000 / PRO 9000WX | `0x1A` / `0x08` | R/W (`-50..+50`, soft `-35`, RSMU `0xA3`/`0x06`/`0x07`) | — | — | PPT, TDC, EDC, Tctl, Scalar R/W, Fmax W (RSMU-only) | — | 12-CCD (`0x23A4` B): `0x0073_0C04` (header + 96-core clock/eff-clock/temp/C0 exporter metrics; requires `brauliobo/ryzen_smu >= 0.2.0`) | **Partially hardware-verified** (Threadripper PRO 9995WX 96-core CO R/W & live `0x0073_0C04` captures #23; PBO opcodes spec-implemented from `Zen5Settings_ShimadaPeak.cs`) |
| **Zen 4 Desktop** | **Raphael** (`20`) | Ryzen 7000, 7000X3D | `0x19` / `0x61` | R/W (`-50..+50`, soft `-35`) | R/W | — | PPT, TDC, EDC, Tctl, Scalar R/W, Fmax R/W, Fused R | — (Slow PPT W) | `0x0054_0000..0005`, `0x0054_0100..0105`, `0x0054_0108`, `0x0054_0208` | **Hardware-verified** (Ryzen 9 7950X3D, `0x0054_0004` telemetry & SMU probes)<br>1-CCD: **Spec-implemented — community report welcome** |
| **Zen 4 Mobile Chiplet** | **Dragon Range** (mapped to `Raphael` `20`, `pkg_type == 1` / `0x0054_0108`, `0x0054_0208`) | Ryzen 7045HX, 8040HX (e.g. 7945HX, 8940HX) | `0x19` / `0x61` | R/W (`-50..+50`, soft `-35`) | R/W | — | Fast PPT (`MP1 0x3E`), TDC, EDC, Tctl, Scalar R/W, Fmax R/W, Fused R | STAPM (`MP1 0x4F`/`0x4E`), Fast PPT (`MP1 0x3E`), Slow PPT (`MP1 0x5F`/`0x60`) | `0x0054_0108`, `0x0054_0208` (includes STAPM, Slow PPT, APU Slow) | **Hardware-verified** (Ryzen 9 8940HX `#44`, `0x0054_0208` telemetry, CO R/W, TDC/EDC/Tctl & `MP1` PPT/STAPM/Slow) |
| **Zen 4 HEDT** | **Storm Peak** (`25`) | Threadripper 7000 / PRO 7000WX | `0x19` / `0x18` | R/W (`-50..+50`, soft `-35`) | R/W* | — | PPT, TDC, EDC, Tctl, Scalar R/W, Fmax R/W, Fused R | — | `0x005C_0302`, `0x005C_0303`, `0x005C_0402`, `0x005C_0403` (clocks & voltages) | **Spec-implemented — community report welcome** |
| **Zen 3 Desktop** | **Vermeer** (`12`) | Ryzen 5000, 5900XT, 5800X3D / 5700X3D | `0x19` / `0x21` | R/W (`-30..+30`, soft `-25`)** | — | — | PPT, TDC, EDC, Tctl, Scalar R/W, Fmax R | — | `0x002D_0803`, `0x002D_0903`, `0x0038_0505..0905` | **Hardware-verified** (Ryzen 9 5900XT, `0x0038_0805`)<br>5800X3D/5700X3D: **Spec-implemented — community report welcome** |
| **Zen 3 HEDT** | **Chagall** (`19`) | Threadripper PRO 5000WX | `0x19` / `0x08` | R/W (`-30..+30`, soft `-25`) | — | — | PPT, TDC, EDC, Tctl, Scalar R/W, Fmax R | — | Same as Vermeer (`0x002D_*`, `0x0038_*`); 8-CCD (`0x1BB0` B): `0x0038_0005` (header, voltages, configured FCLK/UCLK/MCLK from the fabric P-state tables, 64-core C0 EDC scaling; requires `brauliobo/ryzen_smu >= 0.2.0`) | **Partially hardware-verified** (Threadripper PRO 5995WX 64-core, `0x0038_0005` telemetry, #51)<br>Other tables: **Spec-implemented — community report welcome** |
| **Zen 2 Desktop** | **Matisse** (`4`) | Ryzen 3000 Desktop | `0x17` / `0x71` | — | — | — | PPT, TDC, EDC, Tctl, Scalar R/W, Fmax R | — | `0x0024_0802`, `0x0024_0902`, `0x0024_0503..0903` | **Spec-implemented — community report welcome** |
| **Zen 2 HEDT** | **Castle Peak** (`6`) | Threadripper 3000 | `0x17` / `0x31` | — | — | — | PPT, TDC, EDC, Tctl, Scalar R/W, Fmax R | — | Same as Matisse (`0x0024_*`) | **Spec-implemented — community report welcome** |
| **Zen+ Desktop** | **Pinnacle Ridge** (`10`) | Ryzen 2000 Desktop | `0x17` / `0x08` | — | — | — | PPT, TDC, EDC, Tctl, Scalar R/W | — | Not exposed | **Spec-implemented — community report welcome** |
| **Zen+ HEDT** | **Colfax** (`1`) | Threadripper 2000 | `0x17` / `0x08` | — | — | — | TDC, EDC, Tctl, Scalar R/W | — | Not exposed | **Spec-implemented — community report welcome** |
| **Zen 1 Desktop** | **Summit Ridge** (`9`) | Ryzen 1000 Desktop | `0x17` / `0x01` | — | — | — | PPT, EDC, TDP/TjMax R | — | Not exposed | **Spec-implemented — community report welcome** |
| **Zen 1 HEDT** | **Threadripper** (`5`) | Threadripper 1000 (Whitehaven) | `0x17` / `0x01` | — | — | — | PPT, EDC, TDP/TjMax R | — | Not exposed | **Spec-implemented — community report welcome** |

*\*Curve Shaper (`0x84`/`0xA6`) requires AGESA/SMU firmware that unlocks the opcode; if the SMU returns `0xFE` (`UnknownCmd`), `zensmu` detects and skips it cleanly. On Storm Peak / HEDT without integrated graphics, iGPU CO opcodes are ignored or rejected by SMU.*  
*\*\*On Ryzen 5800X3D/5700X3D, Curve Optimizer support depends on motherboard AGESA/BIOS exposing CO via SMU.*

---

## Mobile, Handheld & Desktop APUs

| Generation | Codename (Driver ID) | Example SKUs | CPUID (Fam / Model) | Curve Optimizer | iGPU CO | Curve Shaper | PBO Limits / Scalar / Fmax | APU DPTC | PM Table Versions | Validation Status |
| :--- | :--- | :--- | :---: | :---: | :---: | :---: | :---: | :---: | :--- | :--- |
| **Zen 5 Mobile APU** | **Strix Point** (`22`) | Ryzen AI 9 HX 370 / 365 | `0x1A` / `0x24` | W (`-50..+50`, soft `-35`, MP1/RSMU) | R/W | — | PPT, TDC, EDC, Tctl, Scalar R/W, Fmax R/W, Fused R | Full (`STAPM`, `Slow`, `APU Slow`, `SoC TDC/EDC`, `Skin Temp`, `MaxPerf`/`PowerSaving`) | `0x005D_0008..000B` (`0xD54` B: APU header + FCLK/UCLK/MCLK) | **Spec-implemented — community report welcome** |
| **Zen 5 Mobile / Desktop APU** | **Krackan / Gorgon Point** (mapped to `StrixPoint` `22`) | Ryzen AI 7 350, AI 5 340, AI 7 450GE | `0x1A` / `0x60` | W (`-50..+50`, soft `-35`, MP1/RSMU) | R/W | — | PPT, TDC, EDC, Tctl, Scalar R/W, Fmax R/W, Fused R | Full | `0x0065_0005`, `0x0065_0007`, `0x0065_0008` (`0xD54` B via `brauliobo/ryzen_smu >= 0.2.0`) | **Partially hardware-verified** (Ryzen AI 7 450GE SMU probes #10; PM table `0x0065_0008` enabled in `v0.7.0`) |
| **Zen 5 Halo APU** | **Strix Halo** (`26`) | Ryzen AI Max / Max+ 395 / 390 / 385 | `0x1A` / `0x70` | W (`-50..+50`, soft `-35`, MP1/RSMU) | R/W | — | PPT, TDC, EDC, Tctl, Scalar R/W, Fmax R/W, Fused R | Full | 1-CCD (`0xDC0`/`0xE50` B): `0x0064_0107..010C`<br>2-CCD (`0xE50` B): `0x0064_0207..020C` (STAPM, Fast/Slow/APU Slow PPT, VDD TDC, Tctl) | **Hardware-verified** (Ryzen AI Max+ 395, `0x0064_020C` telemetry & SMU probes)<br>1-CCD (`0x0064_010C`): **Spec-implemented — community report welcome** |
| **Zen 4 Mobile / Desktop APU** | **Phoenix** (`21`) / **Hawk Point** (`24`) | Ryzen 7040U/HS, 8040U/HS, 8000G | `0x19` / `0x74`, `0x75`, `0x78`, `0x7C` | R/W (`-50..+50`, soft `-35`) | R/W | — | PPT, TDC, EDC, Tctl, Scalar R/W, Fmax R/W, Fused R | Full | `0x004C_0001..0009` (`0x76C` / `0x778` B) | **Spec-implemented — community report welcome** |
| **Zen 3+ Mobile APU** | **Rembrandt** (`11`) | Ryzen 6000U/H/HX, 7035U/H | `0x19` / `0x40`, `0x44` | R/W (`-30..+30`, soft `-25`) | R/W | — | PPT, TDC, EDC, Tctl, Scalar R/W, Fmax R/W, Fused R | Full | `0x0045_0004`, `0x0045_0005` (`0xAA4` / `0xAB0` B) | **Hardware-verified** (Ryzen 7 6800U & Ryzen 9 6900HX #24, `0x0045_0005` telemetry, CO & Tctl/power limits)<br>`0x0045_0004`: **Spec-implemented — community report welcome** |
| **Zen 3 Mobile / Desktop APU** | **Cezanne** (`14`) | Ryzen 5000G/U/H, Barcelo 5x25U | `0x19` / `0x50` | R/W (`-30..+30`, soft `-25`) | R/W | — | PPT, TDC, EDC, Tctl, Scalar R/W, Fmax R, Fused R | Full | `0x0040_0001..0005` (`0x8D0`–`0x94C` B) | **Hardware-verified** (Ryzen 7 5800H, `0x0040_0005` telemetry, SMU probes & MP1 power limits)<br>`0x0040_0001..0004`: **Spec-implemented — community report welcome** |
| **Zen 2 Mobile APU** | **Lucienne** (`17`) | Ryzen 5300U, 5500U, 5700U | `0x17` / `0x68` | — | — | — | PPT, TDC, EDC, Tctl, Scalar R/W, Fmax R, Fused R | Full | `0x0037_0000..0005` (`0x794`–`0x8C8` B) | **Hardware-verified** (Ryzen 7 5700U, `0x0037_0005`) |
| **Zen 2 Mobile / Desktop APU** | **Renoir** (`2`) | Ryzen 4000U/H/G | `0x17` / `0x60` | — | — | — | PPT, TDC, EDC, Tctl, Scalar R/W, Fmax R, Fused R | Full | `0x0037_0000..0005` (`0x794`–`0x8C8` B) | **Spec-implemented — community report welcome** |
| **Zen 2 Handheld APU** | **Van Gogh** (`13`) | Steam Deck (Aerith / Sephiroth) | `0x17` / `0x90`, `0x91` | W (`-30..+30`, MP1) | — | — | PPT, TDC, EDC, Tctl, Scalar R/W, Fmax R, Fused R | Full | `0x003F_0000` (`0x7AC` B) | **Spec-implemented — community report welcome** |
| **Zen 2 Semi-Custom APU** | **Cyan Skillfish** (`28`) | AMD BC-250 (Oberon / Ariel) | `0x17` / `0x47` | W all-core (`-50..=0` undervolt-only, soft `-35`, RSMU `0x50`) | — | — | TDC (`0x77`), Tctl (`0x8B` `40..=100°C` + live `0x40` readback); RSMU-only, MP1 disabled, high-risk boost/VID ops excluded | — | Live `amdgpu` `gpu_metrics v2.2` + `hwmon` (`PPT`, `Tctl` + live `0x40` limit, `Tccd1/2`, `FCLK`/`UCLK`/`MCLK`, `VDDCR_SOC`, per-core clock/temp/power) | **Partially hardware-verified** (AMD BC-250 BIOS `P3.00`, SMU `88.6.0` telemetry & RSMU verified live #36; safe Queue 3 writes ready for testing; requires `brauliobo/ryzen_smu >= 0.3.5`) |
| **Zen+ Mobile / Desktop APU** | **Picasso** (`3`), **Raven Ridge 2** (`8`, AM4) | Ryzen 3000U/H/G, Ryzen 5 PRO 3400G | `0x17` / `0x18` | — | — | — | PPT, TDC, EDC, Tctl, Scalar R/W, Fmax R, Fused R | Full | `0x001E_0001..0005`, `0x001E_000A`, `0x001E_0101`, unversioned `0x6AC` | **Hardware-verified** (Ryzen 5 PRO 3400G `0x6AC` telemetry #9) |
| **Zen 1 Mobile / Desktop APU** | **Raven Ridge** (`7`), **Raven Ridge 2** (`8`), **Dali** (`16`) | Ryzen 2000U/G, Athlon 3000G / 3050U | `0x17` / `0x11`, `0x20` | — | — | — | PPT, TDC, EDC, Tctl, Scalar R | Full (except APU Slow) | `0x001E_0001..0005`, `0x001E_000A`, `0x001E_0101` | **Spec-implemented — community report welcome** |

---

## Explicitly Unsupported Platforms (Safely Refused)

- **EPYC Server CPUs (`Naples` ID `18`, `Milan` ID `15`, Genoa / Turin)**: Server SMU mailbox tables and multi-socket addressing differ significantly from consumer Ryzen. `zensmu` refuses mutating operations rather than risking wrong opcodes.
- **Unrecognized PM table versions or sizes > 4096 B**: `zensmu telemetry` refuses blind float parsing and recommends submitting a diagnostic report instead.

---

## Contributing a Hardware Verification Report

If your CPU is listed as **Spec-implemented — community report welcome**, or if you hit an unrecognized PM table version (for example on a new AGESA release, Ryzen 9000X3D, Strix Point, Krackan Point, Strix Halo, or Fire Range laptop), you can submit a privacy-safe diagnostic report in one command:

```bash
# Unprivileged report: collects CPUID, topology, Secure Boot/lockdown status,
# driver/PM table version, hwmon reference sensors, and raw non-zero PM table floats,
# then opens a prefilled GitHub issue in your browser:
zensmu report --raw-pm-table --open

# Optional (privileged, still strictly read-only): also includes RSMU/MP1 ping,
# factory fused limits, current CO, and Curve Shaper readouts:
sudo zensmu report --raw-pm-table --open
```

To inspect the report locally first or file via GitHub CLI (`gh`):

```bash
zensmu report --raw-pm-table              # print Markdown to stdout
zensmu report --raw-pm-table --create     # open issue directly via `gh`
```

**Privacy guarantee:** `zensmu report` is strictly read-only and never sends mutating SMU commands. It never collects hostnames, usernames, IP/MAC addresses, or hardware serial numbers.
