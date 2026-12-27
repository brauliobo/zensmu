use crate::types::Codename;

/// Zen 2 (`Matisse`) / Zen 3 (`Vermeer`) C0-residency EDC scaling metadata.
///
/// On these SMU firmwares, raw `EDC_VALUE` (`0x024`) is an unscaled value that
/// saturates near `EDC_LIMIT` even at light load. Both `ryzen_smu`
/// (`userspace/monitor_cpu.c`) and `hattedsquirrel/ryzen_monitor` rescale it by
/// average core C0 residency (`max(edc_raw * avg_c0_fraction, tdc_value)`).
#[derive(Debug, Clone, Copy)]
pub(super) struct EdcC0Scaling {
    /// Byte offset of `CORE_C0[0]` (`core_slots` contiguous floats in `0..=100`).
    pub(super) core_c0_offset: usize,
    /// Number of core slots in this PM table layout (`8` for 1-CCD, `16` for 2-CCD, `64` for 8-CCD Chagall).
    pub(super) core_slots: usize,
    /// Byte offset of `AVG_CORE_COUNT` (`sum(CORE_C0[i] / 100)`), used as fallback.
    pub(super) avg_core_count_offset: usize,
}

/// Verified byte offsets for a specific `(Codename, pm_table_version)` pair
/// (cross-referenced against `ZenStates-Core/Hardware/PowerTable.cs`).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct PmTableLayout {
    pub(super) min_size: usize,
    pub(super) ppt_limit_w: Option<usize>,
    pub(super) ppt_value_w: Option<usize>,
    /// Zen 2 / Zen 3 fallback power offsets (`PPT_ACTUAL` / `SOCKET_POWER`) used when
    /// BIOS/SMU leaves the primary `PPT_LIMIT`/`PPT_VALUE` slots (`0x000`/`0x004`) at `0.0`.
    pub(super) ppt_actual_w: Option<usize>,
    pub(super) socket_power_w: Option<usize>,
    pub(super) tdc_limit_a: Option<usize>,
    pub(super) tdc_value_a: Option<usize>,
    pub(super) tctl_limit_c: Option<usize>,
    pub(super) tctl_value_c: Option<usize>,
    /// Zen 2 / Zen 3 fallback thermal offset (`THM_ACTUAL`) used when
    /// BIOS/SMU leaves `THM_LIMIT`/`THM_VALUE` (`0x010`/`0x014`) at `0.0`.
    pub(super) thm_actual_c: Option<usize>,
    pub(super) edc_limit_a: Option<usize>,
    pub(super) edc_value_a: Option<usize>,
    pub(super) edc_c0_scaling: Option<EdcC0Scaling>,
    pub(super) stapm_limit_w: Option<usize>,
    pub(super) stapm_value_w: Option<usize>,
    pub(super) slow_limit_w: Option<usize>,
    pub(super) slow_value_w: Option<usize>,
    pub(super) apu_slow_limit_w: Option<usize>,
    pub(super) apu_slow_value_w: Option<usize>,
    pub(super) tdc_soc_limit_a: Option<usize>,
    pub(super) tdc_soc_value_a: Option<usize>,
    pub(super) edc_soc_limit_a: Option<usize>,
    pub(super) edc_soc_value_a: Option<usize>,
    pub(super) apu_skin_temp_limit_c: Option<usize>,
    pub(super) apu_skin_temp_value_c: Option<usize>,
    pub(super) dgpu_skin_temp_limit_c: Option<usize>,
    pub(super) dgpu_skin_temp_value_c: Option<usize>,
    pub(super) vddcr_soc_v: Option<usize>,
    pub(super) vddcr_misc_v: Option<usize>,
    pub(super) fclk_mhz: Option<usize>,
    pub(super) uclk_mhz: Option<usize>,
    pub(super) mclk_mhz: Option<usize>,
    pub(super) cldo_vddp_v: Option<usize>,
    pub(super) cldo_vddg_iod_v: Option<usize>,
    pub(super) cldo_vddg_ccd_v: Option<usize>,
}

/// Standard mobile APU PM table header offsets (`0x000..=0x054`), shared by
/// Renoir/Lucienne, Cezanne, Rembrandt, and Phoenix/HawkPoint (`0x004C_0006+`).
fn apu_std_header(min_size: usize) -> PmTableLayout {
    PmTableLayout {
        min_size,
        stapm_limit_w: Some(0x000),
        stapm_value_w: Some(0x004),
        ppt_limit_w: Some(0x008),
        ppt_value_w: Some(0x00C),
        slow_limit_w: Some(0x010),
        slow_value_w: Some(0x014),
        apu_slow_limit_w: Some(0x018),
        apu_slow_value_w: Some(0x01C),
        tdc_limit_a: Some(0x020),
        tdc_value_a: Some(0x024),
        tdc_soc_limit_a: Some(0x028),
        tdc_soc_value_a: Some(0x02C),
        edc_limit_a: Some(0x030),
        edc_value_a: Some(0x034),
        edc_soc_limit_a: Some(0x038),
        edc_soc_value_a: Some(0x03C),
        tctl_limit_c: Some(0x040),
        tctl_value_c: Some(0x044),
        apu_skin_temp_limit_c: Some(0x048),
        apu_skin_temp_value_c: Some(0x04C),
        dgpu_skin_temp_limit_c: Some(0x050),
        dgpu_skin_temp_value_c: Some(0x054),
        ..PmTableLayout::default()
    }
}

pub(super) fn layout_for(codename: Codename, version: u32) -> Option<PmTableLayout> {
    match codename {
        Codename::GraniteRidge => {
            // 1-CCD (9600X/9700X/9800X3D, 0x724 B): 0x0062_0105 hardware-verified on Ryzen 7 9700X;
            // 2-CCD (9900X/9950X/9900X3D/9950X3D, 0x994 B): 0x0062_0205 hardware-verified on Ryzen 9 9950X3D (#6);
            // 0x0062_1101/1102/1201/1202 and Fire Range are spec-implemented (reports welcome).
            let min_size = match version {
                0x0062_0105 | 0x0062_1101 | 0x0062_1102 => 0x724,
                0x0062_0205 | 0x0062_1201 | 0x0062_1202 => 0x994,
                _ => return None,
            };
            Some(PmTableLayout {
                min_size,
                // Verified live on Ryzen 7 9700X (0x0062_0105, 0x724 B) and Ryzen 9 9950X3D (0x0062_0205, 0x994 B):
                // 0x000..0x004 STAPM (0 on desktop), 0x008/0x00C PPT, 0x020/0x024 TDC VDD,
                // 0x028/0x02C THM/Tctl, 0x0FC/0x100 EDC VDD.
                ppt_limit_w: Some(0x008),
                ppt_value_w: Some(0x00C),
                tdc_limit_a: Some(0x020),
                tdc_value_a: Some(0x024),
                tctl_limit_c: Some(0x028),
                tctl_value_c: Some(0x02C),
                edc_limit_a: Some(0x0FC),
                edc_value_a: Some(0x100),
                vddcr_soc_v: Some(0x0D8),
                vddcr_misc_v: Some(0x0EC),
                fclk_mhz: Some(0x11C),
                uclk_mhz: Some(0x12C),
                mclk_mhz: Some(0x13C),
                cldo_vddg_iod_v: Some(0x40C),
                cldo_vddg_ccd_v: Some(0x414),
                cldo_vddp_v: Some(0x434),
                ..PmTableLayout::default()
            })
        }
        Codename::ShimadaPeak => match version {
            // Verified live on Threadripper PRO 9995WX (12 CCDs / 96 cores, SMU 115.46.0,
            // PM table 0x00730C04, 0x23A4 = 9124 bytes, GitHub issue #23; cross-checked against
            // RAPL, BMC sensors, BIOS settings, and ZenStates-Core PowerTable.cs):
            // - 0x000/0x004 PPT, 0x008/0x00C core rail 0 TDC (rail 1 at 0x010/0x014), 0x018 Tctl limit
            // - 0x05C die temperature tracks BMC CPU temp within ~1°C (0x01C stays flat ~50°C)
            // - 0x1A4 VDDCR_SOC, 0x1B8 VDDCR_MISC, 0x20C/0x21C/0x22C FCLK/UCLK/MCLK, 0x5CC CLDO_VDDP
            // - EDC (0x1C8/0x1CC candidates) stays None until verified with current limiters active.
            // - VDDG stays None: ZenStates-Core's 0x714/0x71C fall inside the 96-core power array
            //   (0x0634..0x07B4) where 0.3W idle would falsely pass voltage sanity checks.
            0x0073_0C04 => Some(PmTableLayout {
                min_size: 0x23A4,
                ppt_limit_w: Some(0x000),
                ppt_value_w: Some(0x004),
                tdc_limit_a: Some(0x008),
                tdc_value_a: Some(0x00C),
                tctl_limit_c: Some(0x018),
                tctl_value_c: Some(0x05C),
                vddcr_soc_v: Some(0x1A4),
                vddcr_misc_v: Some(0x1B8),
                fclk_mhz: Some(0x20C),
                uclk_mhz: Some(0x21C),
                mclk_mhz: Some(0x22C),
                cldo_vddp_v: Some(0x5CC),
                ..PmTableLayout::default()
            }),
            _ => None,
        },
        Codename::Raphael => {
            // Verified live on Ryzen 9 7950X3D (Raphael, PM table 0x00540004, 0x8BC = 2236 B,
            // GitHub issue #3) and cross-referenced against SMUDebugTool PowerLimitMap,
            // ZenStates-Core PowerTable.cs, RyzenAdj, and amkillam/ryzen_smu:
            // - SVI3 block is 3 rails x 0x14 B (VDD, SoC, MISC); EDC sits immediately after SVI3:
            //   - 0x0054_0004/0005 & 0x0054_0104/0105: SVI3 @ 0xB8..0xF0 -> EDC @ 0x0F4/0x0F8
            //   - 0x0054_0108 & 0x0054_0208: EDC @ 0x0F8/0x0FC (0x0054_0208 SVI3 @ 0xBC..0xF4, +4 B)
            //   - 0x0054_0002/0003 & 0x0054_0102/0103: EDC @ 0x0DC/0x0E0
            //   - 0x0054_0000/0001 & 0x0054_0100/0101: early header (PPT 0x000/0x004, TDC 0x008/0x00C,
            //     EDC 0x0A8/0x0AC, Tctl unverified -> None)
            // - Note: Granite Ridge (0x620105) shifts SVI3 to 0xC0..0xF8 and EDC to 0x0FC/0x100.
            let min_size = match version {
                0x0054_0000 => 0x828,
                0x0054_0001 => 0x82C,
                0x0054_0002 => 0x87C,
                0x0054_0003 => 0x89C,
                0x0054_0004 => 0x8BC,
                0x0054_0005 => 0x8C8,
                0x0054_0100 => 0x618,
                0x0054_0101 => 0x61C,
                0x0054_0102 => 0x66C,
                0x0054_0103 => 0x68C,
                0x0054_0104 => 0x6A8,
                0x0054_0105 => 0x6B4,
                0x0054_0108 => 0x6BC,
                0x0054_0208 => 0x8D0,
                _ => return None,
            };
            let (ppt_lim, ppt_val, tdc_lim, tdc_val, tctl, edc_lim, edc_val) = match version {
                0x0054_0000 | 0x0054_0001 | 0x0054_0100 | 0x0054_0101 => {
                    (0x000, 0x004, 0x008, 0x00C, None, 0x0A8, 0x0AC)
                }
                0x0054_0002 | 0x0054_0003 | 0x0054_0102 | 0x0054_0103 => (
                    0x008,
                    0x00C,
                    0x020,
                    0x024,
                    Some((0x028, 0x02C)),
                    0x0DC,
                    0x0E0,
                ),
                0x0054_0004 | 0x0054_0005 | 0x0054_0104 | 0x0054_0105 => (
                    0x008,
                    0x00C,
                    0x020,
                    0x024,
                    Some((0x028, 0x02C)),
                    0x0F4,
                    0x0F8,
                ),
                0x0054_0108 | 0x0054_0208 => (
                    0x008,
                    0x00C,
                    0x020,
                    0x024,
                    Some((0x028, 0x02C)),
                    0x0F8,
                    0x0FC,
                ),
                _ => return None,
            };
            let (vsoc, misc, fclk, uclk, mclk, vddp) = match version {
                0x0054_0208 => (0x0D4, 0x0E8, 0x11C, 0x12C, 0x13C, 0x434),
                _ => (0x0D0, 0x0E4, 0x118, 0x128, 0x138, 0x430),
            };
            // Mobile Dragon Range (`0x0054_0108` / `0x0054_0208`, verified on 8940HX #44)
            // exposes active STAPM (`0x000`/`0x004`), Slow PPT (`0x010`/`0x014`), and
            // APU Slow (`0x018`/`0x01C`); desktop zero values are filtered to `None`.
            let (stapm_lim, stapm_val, slow_lim, slow_val, apu_slow_lim, apu_slow_val) =
                match version {
                    0x0054_0108 | 0x0054_0208 => (
                        Some(0x000),
                        Some(0x004),
                        Some(0x010),
                        Some(0x014),
                        Some(0x018),
                        Some(0x01C),
                    ),
                    _ => (None, None, None, None, None, None),
                };
            Some(PmTableLayout {
                min_size,
                stapm_limit_w: stapm_lim,
                stapm_value_w: stapm_val,
                ppt_limit_w: Some(ppt_lim),
                ppt_value_w: Some(ppt_val),
                slow_limit_w: slow_lim,
                slow_value_w: slow_val,
                apu_slow_limit_w: apu_slow_lim,
                apu_slow_value_w: apu_slow_val,
                tdc_limit_a: Some(tdc_lim),
                tdc_value_a: Some(tdc_val),
                tctl_limit_c: tctl.map(|(l, _)| l),
                tctl_value_c: tctl.map(|(_, v)| v),
                edc_limit_a: Some(edc_lim),
                edc_value_a: Some(edc_val),
                vddcr_soc_v: Some(vsoc),
                vddcr_misc_v: Some(misc),
                fclk_mhz: Some(fclk),
                uclk_mhz: Some(uclk),
                mclk_mhz: Some(mclk),
                cldo_vddp_v: Some(vddp),
                ..PmTableLayout::default()
            })
        }
        Codename::StormPeak => {
            let (min_size, fclk, uclk, mclk, vsoc, misc) = match version {
                0x005C_0302 => (0xD9C, 0x194, 0x1A8, 0x1BC, 0x120, 0x134),
                0x005C_0303 | 0x005C_0402 | 0x005C_0403 => {
                    (0x974, 0x19C, 0x1B0, 0x1C4, 0x128, 0x13C)
                }
                _ => return None,
            };
            Some(PmTableLayout {
                min_size,
                fclk_mhz: Some(fclk),
                uclk_mhz: Some(uclk),
                mclk_mhz: Some(mclk),
                vddcr_soc_v: Some(vsoc),
                vddcr_misc_v: Some(misc),
                ..PmTableLayout::default()
            })
        }
        Codename::Vermeer | Codename::Chagall => match version {
            0x002D_0803 | 0x002D_0903 => Some(PmTableLayout {
                min_size: 0x228,
                ppt_limit_w: Some(0x000),
                ppt_value_w: Some(0x004),
                ppt_actual_w: Some(0x034),
                socket_power_w: Some(0x074),
                tdc_limit_a: Some(0x008),
                tdc_value_a: Some(0x00C),
                tctl_limit_c: Some(0x010),
                tctl_value_c: Some(0x014),
                thm_actual_c: Some(0x044),
                edc_limit_a: Some(0x020),
                edc_value_a: Some(0x024),
                vddcr_soc_v: Some(0x0B0),
                fclk_mhz: Some(0x0BC),
                uclk_mhz: Some(0x0C4),
                mclk_mhz: Some(0x0C8),
                cldo_vddp_v: Some(0x220),
                cldo_vddg_iod_v: Some(0x224),
                ..PmTableLayout::default()
            }),
            0x0038_0505 | 0x0038_0605 | 0x0038_0705 | 0x0038_0804 | 0x0038_0805 | 0x0038_0904
            | 0x0038_0905 => {
                // Verified C0-residency & AVG_CORE_COUNT offsets from ryzen_monitor
                // pm_tables.c and live 5950X (0x0038_0805, issue #11) / 5800X (0x0038_0905, issue #46) dumps.
                let edc_c0_scaling = match version {
                    0x0038_0804 => Some(EdcC0Scaling {
                        core_c0_offset: 0x464,
                        core_slots: 16,
                        avg_core_count_offset: 0x23C,
                    }),
                    0x0038_0805 => Some(EdcC0Scaling {
                        core_c0_offset: 0x470,
                        core_slots: 16,
                        avg_core_count_offset: 0x248,
                    }),
                    0x0038_0904 => Some(EdcC0Scaling {
                        core_c0_offset: 0x384,
                        core_slots: 8,
                        avg_core_count_offset: 0x23C,
                    }),
                    0x0038_0905 => Some(EdcC0Scaling {
                        core_c0_offset: 0x390,
                        core_slots: 8,
                        avg_core_count_offset: 0x248,
                    }),
                    _ => None,
                };
                Some(PmTableLayout {
                    min_size: 0x230,
                    ppt_limit_w: Some(0x000),
                    ppt_value_w: Some(0x004),
                    ppt_actual_w: Some(0x034),
                    socket_power_w: Some(0x074),
                    tdc_limit_a: Some(0x008),
                    tdc_value_a: Some(0x00C),
                    tctl_limit_c: Some(0x010),
                    tctl_value_c: Some(0x014),
                    thm_actual_c: Some(0x044),
                    edc_limit_a: Some(0x020),
                    edc_value_a: Some(0x024),
                    edc_c0_scaling,
                    vddcr_soc_v: Some(0x0B4),
                    fclk_mhz: Some(0x0C0),
                    uclk_mhz: Some(0x0C8),
                    mclk_mhz: Some(0x0CC),
                    cldo_vddp_v: Some(0x224),
                    cldo_vddg_iod_v: Some(0x228),
                    cldo_vddg_ccd_v: Some(0x22C),
                    ..PmTableLayout::default()
                })
            }
            // Threadripper PRO 5000WX, 8 CCDs / 64 core slots (0x1BB0 B; requires `brauliobo/ryzen_smu >= 0.2.0`).
            // Hardware-verified on a Threadripper PRO 5995WX (SMU 4.56.35.0, issue #51) from idle,
            // all-core and memory-load dumps: the header is the Vermeer `0x0038_0805` one
            // (`0x060..=0x070` sum to `SOCKET_POWER` at `0x074`; `PPT_VALUE` reaches `PPT_LIMIT` under load).
            //
            // This platform runs fabric P-states, so `0x0C0`/`0x0C8`/`0x0CC` are residency-weighted
            // averages that sag at idle (FCLK 1066 MHz on DDR4-2933). The configured clocks are entry 0 of
            // the per-P-state tables: residency % at `0x118..=0x124`, FCLK at `0x128`, UCLK at `0x138`,
            // MEMCLK at `0x148` (`sum(residency[i] * FCLK[i]) == 0x0C0` on every dump). Vermeer has the
            // same tables with 100% residency in entry 0, so there the two readings agree.
            0x0038_0005 if codename == Codename::Chagall => Some(PmTableLayout {
                min_size: 0x1BB0,
                ppt_limit_w: Some(0x000),
                ppt_value_w: Some(0x004),
                ppt_actual_w: Some(0x034),
                socket_power_w: Some(0x074),
                tdc_limit_a: Some(0x008),
                tdc_value_a: Some(0x00C),
                tctl_limit_c: Some(0x010),
                tctl_value_c: Some(0x014),
                thm_actual_c: Some(0x044),
                edc_limit_a: Some(0x020),
                edc_value_a: Some(0x024),
                // `CORE_C0[64]` at `0x9B0` (`C0 + CC1 + CC6 == 100` per core, CC1 at `0xAB0`, CC6 at `0xBB0`);
                // `AVG_CORE_COUNT` at `0x248` equals `sum(CORE_C0) / 100` on every dump.
                edc_c0_scaling: Some(EdcC0Scaling {
                    core_c0_offset: 0x9B0,
                    core_slots: 64,
                    avg_core_count_offset: 0x248,
                }),
                vddcr_soc_v: Some(0x0B4),
                fclk_mhz: Some(0x128),
                uclk_mhz: Some(0x138),
                mclk_mhz: Some(0x148),
                cldo_vddp_v: Some(0x224),
                cldo_vddg_iod_v: Some(0x228),
                cldo_vddg_ccd_v: Some(0x22C),
                ..PmTableLayout::default()
            }),
            _ => None,
        },
        Codename::Matisse | Codename::CastlePeak => {
            let (min_size, vsoc, fclk, uclk, mclk, vddp, vddg_iod) = match version {
                0x0024_0802 | 0x0024_0902 => (0x1F8, 0x0B0, 0x0BC, 0x0C4, 0x0C8, 0x1F0, 0x1F4),
                0x0024_0503 | 0x0024_0603 | 0x0024_0703 | 0x0024_0803 | 0x0024_0903 => {
                    (0x1FC, 0x0B4, 0x0C0, 0x0C8, 0x0CC, 0x1F4, 0x1F8)
                }
                _ => return None,
            };
            let edc_c0_scaling = match version {
                0x0024_0803 => Some(EdcC0Scaling {
                    core_c0_offset: 0x40C,
                    core_slots: 16,
                    avg_core_count_offset: 0x204,
                }),
                0x0024_0903 => Some(EdcC0Scaling {
                    core_c0_offset: 0x32C,
                    core_slots: 8,
                    avg_core_count_offset: 0x204,
                }),
                _ => None,
            };
            Some(PmTableLayout {
                min_size,
                ppt_limit_w: Some(0x000),
                ppt_value_w: Some(0x004),
                ppt_actual_w: Some(0x034),
                socket_power_w: Some(0x074),
                tdc_limit_a: Some(0x008),
                tdc_value_a: Some(0x00C),
                tctl_limit_c: Some(0x010),
                tctl_value_c: Some(0x014),
                thm_actual_c: Some(0x044),
                edc_limit_a: Some(0x020),
                edc_value_a: Some(0x024),
                edc_c0_scaling,
                vddcr_soc_v: Some(vsoc),
                fclk_mhz: Some(fclk),
                uclk_mhz: Some(uclk),
                mclk_mhz: Some(mclk),
                cldo_vddp_v: Some(vddp),
                cldo_vddg_iod_v: Some(vddg_iod),
                ..PmTableLayout::default()
            })
        }
        Codename::Renoir | Codename::Lucienne => {
            // Verified live on Ryzen 7 5700U (Lucienne, PM table 0x00370005, 0x8C8 bytes)
            // and cross-checked with RyzenAdj + ZenStates-Core PowerTable.cs.
            let (min_size, fclk, uclk, mclk, vsoc) = match version {
                0x0037_0000 => (0x794, 0x4B4, 0x4B8, 0x4BC, 0x190),
                0x0037_0001 => (0x884, 0x5A4, 0x5A8, 0x5AC, 0x190),
                0x0037_0002 => (0x88C, 0x5AC, 0x5B0, 0x5B4, 0x198),
                0x0037_0003 | 0x0037_0004 => (0x8AC, 0x5CC, 0x5D0, 0x5D4, 0x198),
                0x0037_0005 => (0x8C8, 0x5E8, 0x5EC, 0x5F0, 0x198),
                _ => return None,
            };
            Some(PmTableLayout {
                fclk_mhz: Some(fclk),
                uclk_mhz: Some(uclk),
                mclk_mhz: Some(mclk),
                vddcr_soc_v: Some(vsoc),
                ..apu_std_header(min_size)
            })
        }
        Codename::Cezanne => {
            // 0x0040_0005 (0x944 bytes) hardware-verified on Ryzen 7 5800H (Lenovo Legion 5,
            // GitHub issue #4: STAPM/Fast/Slow/APU Slow, VDD/SoC TDC/EDC, Tctl/Skin, clocks, VSoC).
            let (min_size, fclk, uclk, mclk) = match version {
                0x0040_0001 => (0x8D0, 0x624, 0x628, 0x62C),
                0x0040_0002 => (0x928, 0x63C, 0x640, 0x644),
                0x0040_0003 => (0x94C, 0x660, 0x664, 0x668),
                0x0040_0004 | 0x0040_0005 => (0x944, 0x664, 0x668, 0x66C),
                _ => return None,
            };
            Some(PmTableLayout {
                fclk_mhz: Some(fclk),
                uclk_mhz: Some(uclk),
                mclk_mhz: Some(mclk),
                vddcr_soc_v: Some(0x19C),
                ..apu_std_header(min_size)
            })
        }
        Codename::Rembrandt => {
            let (min_size, fclk, uclk, mclk, vsoc) = match version {
                0x0045_0004 => (0xAA4, 0x664, 0x668, 0x66C, 0x19C),
                0x0045_0005 => (0xAB0, 0x6B0, 0x6B4, 0x6B8, 0x1C8),
                _ => return None,
            };
            Some(PmTableLayout {
                fclk_mhz: Some(fclk),
                uclk_mhz: Some(uclk),
                mclk_mhz: Some(mclk),
                vddcr_soc_v: Some(vsoc),
                ..apu_std_header(min_size)
            })
        }
        Codename::Phoenix | Codename::HawkPoint => {
            let (min_size, fclk, uclk, mclk, vsoc, vddp) = match version {
                0x004C_0001..=0x004C_0007 => (0x76C, 0x174, 0x184, 0x194, 0x1C8, 0x768),
                0x004C_0008 => (0x76C, 0x164, 0x174, 0x184, 0x1B8, 0x768),
                0x004C_0009 => (0x778, 0x164, 0x174, 0x184, 0x1BC, 0x774),
                _ => return None,
            };
            let base = if matches!(version, 0x004C_0006..=0x004C_0009) {
                apu_std_header(min_size)
            } else {
                PmTableLayout {
                    min_size,
                    ..PmTableLayout::default()
                }
            };
            Some(PmTableLayout {
                fclk_mhz: Some(fclk),
                uclk_mhz: Some(uclk),
                mclk_mhz: Some(mclk),
                vddcr_soc_v: Some(vsoc),
                cldo_vddp_v: Some(vddp),
                ..base
            })
        }
        Codename::StrixPoint => match version {
            // Strix Point (0x005D_0008..=0x005D_000B, 0xD54 B) — cross-referenced against
            // RyzenAdj/lib/api.c (`0x000..=0x01C` power limits, `0x030/0x034` VDD TDC,
            // `0x038/0x03C` SoC TDC, `0x040/0x044` Tctl, `0x058/0x05C` APU skin,
            // `0x068/0x06C` dGPU skin, `0x4E0`/`0x4E4`/`0x4EC` clocks).
            0x005D_0008..=0x005D_000B => Some(PmTableLayout {
                min_size: 0xD54,
                stapm_limit_w: Some(0x000),
                stapm_value_w: Some(0x004),
                ppt_limit_w: Some(0x008),
                ppt_value_w: Some(0x00C),
                slow_limit_w: Some(0x010),
                slow_value_w: Some(0x014),
                apu_slow_limit_w: Some(0x018),
                apu_slow_value_w: Some(0x01C),
                tdc_limit_a: Some(0x030),
                tdc_value_a: Some(0x034),
                tdc_soc_limit_a: Some(0x038),
                tdc_soc_value_a: Some(0x03C),
                tctl_limit_c: Some(0x040),
                tctl_value_c: Some(0x044),
                apu_skin_temp_limit_c: Some(0x058),
                apu_skin_temp_value_c: Some(0x05C),
                dgpu_skin_temp_limit_c: Some(0x068),
                dgpu_skin_temp_value_c: Some(0x06C),
                fclk_mhz: Some(0x4E0),
                uclk_mhz: Some(0x4E4),
                mclk_mhz: Some(0x4EC),
                ..PmTableLayout::default()
            }),
            // Krackan Point (0x0065_0005 / 0x0065_0007, e.g. Ryzen AI 7 350).
            // Header offsets (`0x000..=0x044`) match RyzenAdj `0x00650005` (#368);
            // unverified skin/clock offsets stay `None` until confirmed by a live dump.
            0x0065_0005 | 0x0065_0007 => Some(PmTableLayout {
                min_size: if version == 0x0065_0005 { 0xB78 } else { 0xB80 },
                stapm_limit_w: Some(0x000),
                stapm_value_w: Some(0x004),
                ppt_limit_w: Some(0x008),
                ppt_value_w: Some(0x00C),
                slow_limit_w: Some(0x010),
                slow_value_w: Some(0x014),
                apu_slow_limit_w: Some(0x018),
                apu_slow_value_w: Some(0x01C),
                tdc_limit_a: Some(0x030),
                tdc_value_a: Some(0x034),
                tdc_soc_limit_a: Some(0x038),
                tdc_soc_value_a: Some(0x03C),
                tctl_limit_c: Some(0x040),
                tctl_value_c: Some(0x044),
                ..PmTableLayout::default()
            }),
            // Krackan / Gorgon Point 0x0065_0008 (0xD54 B, SMU 101.72.0; verified live on
            // AMD Ryzen AI 7 450GE, GitHub issues #10 & #16):
            // - 0x030/0x034 are zeroed; TDC/SoC TDC/Tctl/APU Skin shift +0x08 vs 0x0065_0005:
            //   0x038/0x03C VDD TDC (cross-checked with SVI3 block 0x2BC*0x2C4=0x2C8),
            //   0x040/0x044 SoC TDC (cross-checked with SVI3 block 0x2D0*0x2D8=0x2DC),
            //   0x048/0x04C Tctl (matches MP1 0x5F TjMax=95°C & k10temp Tctl=46.6°C),
            //   0x050/0x054 APU skin / secondary thermal.
            // - Voltages: 0x2D0 VDDCR_SOC (0.945 V), 0x2E4 VDDCR_MISC (1.100 V, 0x2E4*0x2EC=0x2F0=0x0A8).
            // - Clocks (shifted +0x18 from 0x0065_0005, matching DPM table shift at 0x244..0x2A0):
            //   0x4E0 FCLK, 0x4E4 UCLK, 0x4E8 MCLK (verified 1:2 DDR5-5600 ratio).
            0x0065_0008 => Some(PmTableLayout {
                min_size: 0xD54,
                stapm_limit_w: Some(0x000),
                stapm_value_w: Some(0x004),
                ppt_limit_w: Some(0x008),
                ppt_value_w: Some(0x00C),
                slow_limit_w: Some(0x010),
                slow_value_w: Some(0x014),
                apu_slow_limit_w: Some(0x018),
                apu_slow_value_w: Some(0x01C),
                tdc_limit_a: Some(0x038),
                tdc_value_a: Some(0x03C),
                tdc_soc_limit_a: Some(0x040),
                tdc_soc_value_a: Some(0x044),
                tctl_limit_c: Some(0x048),
                tctl_value_c: Some(0x04C),
                apu_skin_temp_limit_c: Some(0x050),
                apu_skin_temp_value_c: Some(0x054),
                fclk_mhz: Some(0x4E0),
                uclk_mhz: Some(0x4E4),
                mclk_mhz: Some(0x4E8),
                vddcr_soc_v: Some(0x2D0),
                vddcr_misc_v: Some(0x2E4),
                ..PmTableLayout::default()
            }),
            _ => None,
        },
        Codename::StrixHalo => {
            // Verified live on Ryzen AI Max+ 395 (Strix Halo, PM table 0x0064020C, 0xE50 = 3664 B,
            // GitHub issues #1 & #2) and cross-referenced against RyzenAdj, amkillam/ryzen_smu PR #50,
            // and SMUDebugTool PowerLimitMap:
            // - 0x000/0x004 STAPM, 0x008/0x00C Fast PPT, 0x010/0x014 Slow PPT, 0x018/0x01C APU Slow
            // - 0x020..0x02C are zeroed on Strix Halo; VDD TDC sits at 0x030/0x034
            // - 0x058/0x05C Tctl thermal limit/value (matches k10temp Tctl & MP1 0x5F TjMax)
            // - 1-CCD (0x0064_0107..=0x0064_010C, min 0xDC0 B) and 2-CCD (0x0064_0207..=0x0064_020C,
            //   0xE50 B) share this header layout.
            // - Ambiguous/unverified fields (SoC TDC, EDC, skin temps, clocks, voltages) stay None.
            let min_size = match version {
                0x0064_0107..=0x0064_010C => 0xDC0,
                0x0064_0207..=0x0064_020C => 0xE50,
                _ => return None,
            };
            Some(PmTableLayout {
                min_size,
                stapm_limit_w: Some(0x000),
                stapm_value_w: Some(0x004),
                ppt_limit_w: Some(0x008),
                ppt_value_w: Some(0x00C),
                slow_limit_w: Some(0x010),
                slow_value_w: Some(0x014),
                apu_slow_limit_w: Some(0x018),
                apu_slow_value_w: Some(0x01C),
                tdc_limit_a: Some(0x030),
                tdc_value_a: Some(0x034),
                tctl_limit_c: Some(0x058),
                tctl_value_c: Some(0x05C),
                ..PmTableLayout::default()
            })
        }
        Codename::VanGogh => match version {
            0x003F_0000 => Some(PmTableLayout {
                fclk_mhz: Some(0x3BC),
                uclk_mhz: Some(0x3C0),
                mclk_mhz: Some(0x3C4),
                vddcr_soc_v: Some(0x1A0),
                ..apu_std_header(0x7AC)
            }),
            _ => None,
        },
        Codename::RavenRidge | Codename::RavenRidge2 | Codename::Picasso | Codename::Dali => {
            // Verified live on AMD Ryzen 5 PRO 3400G (AM4 Picasso / `CODENAME_RAVENRIDGE2`,
            // GitHub issue #9, `0x6AC` = 1708 bytes = `0x608` primary + `0xA4` secondary) and
            // cross-referenced against `RyzenAdj/lib/api.c` (`0x001E_0001..=0x001E_0101`):
            // - `0x000/0x004` STAPM, `0x008/0x00C` Fast PPT, `0x010/0x014` Slow PPT
            // - `0x018/0x01C` VDD TDC, `0x020/0x024` SoC TDC
            // - `0x028/0x02C` VDD EDC, `0x034/0x038` SoC EDC
            // - `0x058` Tctl limit (95°C); `0x05C` temp value, clocks, and voltages are
            //   left `None` because live #9 dumps show uncalibrated/non-matching values
            //   (`0x05C = 4.08` vs `k10temp = 25.2°C`, `0x104 = 0.127V`).
            let min_size = match version {
                super::RAVEN_PICASSO_UNVERSIONED
                    if matches!(
                        codename,
                        Codename::RavenRidge | Codename::RavenRidge2 | Codename::Picasso
                    ) =>
                {
                    super::RAVEN_PICASSO_FIXED_TABLE_SIZE
                }
                0x001E_0001 => 0x568,
                0x001E_0002 => 0x580,
                0x001E_0003 => 0x578,
                0x001E_0004 | 0x001E_0005 | 0x001E_000A | 0x001E_0101 => 0x608,
                _ => return None,
            };
            Some(PmTableLayout {
                min_size,
                stapm_limit_w: Some(0x000),
                stapm_value_w: Some(0x004),
                ppt_limit_w: Some(0x008),
                ppt_value_w: Some(0x00C),
                slow_limit_w: Some(0x010),
                slow_value_w: Some(0x014),
                tdc_limit_a: Some(0x018),
                tdc_value_a: Some(0x01C),
                tdc_soc_limit_a: Some(0x020),
                tdc_soc_value_a: Some(0x024),
                edc_limit_a: Some(0x028),
                edc_value_a: Some(0x02C),
                edc_soc_limit_a: Some(0x034),
                edc_soc_value_a: Some(0x038),
                tctl_limit_c: Some(0x058),
                ..PmTableLayout::default()
            })
        }
        _ => None,
    }
}
