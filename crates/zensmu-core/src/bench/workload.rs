use super::BenchWorkload;
use std::hint::black_box;

/// 64-byte cache line = 8 x `u64`. 4096 cache lines = 256 KiB (exceeds Zen L1D
/// while heavily exercising L1D eviction/refill and L2 cache lines).
const CACHE_LINES: usize = 4096;
const WORDS_PER_LINE: usize = 8;
pub(super) const CACHE_BUFFER_WORDS: usize = CACHE_LINES * WORDS_PER_LINE;
/// 128 MiB per-worker buffer (`16M * 8 = 128 MiB`, exceeds even 96 MiB X3D L3 slices).
const MEMORY_SINGLE_BUFFER_WORDS: usize = 16 * 1024 * 1024;
/// 32 MiB per-worker buffer for multi-threaded all-core sweeps (`>= 512 MiB` aggregate working set).
const MEMORY_MULTI_BUFFER_WORDS: usize = 4 * 1024 * 1024;

/// Maximum permitted percentage of available system RAM for memory stress tests
/// (hard cap to prevent exhausting system RAM / triggering the Linux OOM killer).
pub const MAX_MEMORY_PERCENT: u8 = 75;
/// Shared presets for interactive TUI/GUI memory stress footprint selectors.
pub const MEMORY_PERCENT_PRESETS: &[Option<u8>] = &[None, Some(10), Some(20), Some(30), Some(50)];
/// 1 MiB in `u64` words (`131_072 * 8 = 1 MiB`).
const WORDS_PER_MIB: usize = 1024 * 1024 / std::mem::size_of::<u64>();
/// Minimum per-worker buffer when using `--mem-percent` (`4 MiB`).
const MIN_MEMORY_WORKER_WORDS: usize = 4 * WORDS_PER_MIB;

/// Human-readable label for an optional `memory_percent` preset (`"Auto"` or `"20%"`).
pub fn format_memory_percent_label(memory_percent: Option<u8>) -> String {
    match memory_percent {
        Some(pct) => format!("{pct}%"),
        None => "Auto".into(),
    }
}

/// Human-readable total DRAM footprint for a `Memory` workload (e.g. `"512 MiB"` or `"20% RAM / 4800 MiB"`).
pub fn format_memory_footprint_label(threads: usize, memory_percent: Option<u8>) -> String {
    let workers = threads.max(1);
    let total_mib =
        (memory_buffer_words(workers, memory_percent) * workers * std::mem::size_of::<u64>())
            / (1024 * 1024);
    match memory_percent {
        Some(pct) => format!("{pct}% RAM / {total_mib} MiB"),
        None => format!("{total_mib} MiB"),
    }
}

/// Read available system RAM in bytes from `/proc/meminfo` (`MemAvailable`, falling back to
/// half of `MemTotal`). Returns `None` on non-Linux or unreadable `/proc/meminfo`.
pub fn read_available_memory_bytes() -> Option<u64> {
    let raw = std::fs::read_to_string("/proc/meminfo").ok()?;
    parse_available_memory_bytes(&raw)
}

pub(crate) fn parse_available_memory_bytes(meminfo: &str) -> Option<u64> {
    let mut mem_available_kb: Option<u64> = None;
    let mut mem_total_kb: Option<u64> = None;
    for line in meminfo.lines() {
        if let Some(rest) = line.strip_prefix("MemAvailable:") {
            mem_available_kb = rest.split_whitespace().next().and_then(|s| s.parse().ok());
        } else if let Some(rest) = line.strip_prefix("MemTotal:") {
            mem_total_kb = rest.split_whitespace().next().and_then(|s| s.parse().ok());
        }
    }
    mem_available_kb
        .or_else(|| mem_total_kb.map(|kb| kb / 2))
        .map(|kb| kb.saturating_mul(1024))
}

/// Compute per-worker `u64` buffer length for the `Memory` workload given `threads` and an
/// optional `memory_percent` (`1..=75` of available RAM).
pub fn memory_buffer_words(threads: usize, memory_percent: Option<u8>) -> usize {
    memory_buffer_words_with_avail(threads, memory_percent, read_available_memory_bytes())
}

pub(crate) fn memory_buffer_words_with_avail(
    threads: usize,
    memory_percent: Option<u8>,
    avail_bytes: Option<u64>,
) -> usize {
    let workers = threads.max(1);
    let default_words = if workers <= 2 {
        MEMORY_SINGLE_BUFFER_WORDS
    } else {
        MEMORY_MULTI_BUFFER_WORDS
    };
    let Some(pct) = memory_percent else {
        return default_words;
    };
    let Some(avail) = avail_bytes else {
        return default_words;
    };
    let clamped_pct = u64::from(pct.clamp(1, MAX_MEMORY_PERCENT));
    let total_bytes = avail.saturating_mul(clamped_pct) / 100;
    let per_worker_bytes = total_bytes / (workers as u64);
    let per_worker_mib = (per_worker_bytes / (1024 * 1024)).max(4) as usize;
    per_worker_mib
        .saturating_mul(WORDS_PER_MIB)
        .max(MIN_MEMORY_WORKER_WORDS)
}

pub(super) fn buffer_words_for(workload: BenchWorkload, threads: usize) -> usize {
    buffer_words_for_with_mem(workload, threads, None)
}

pub(super) fn buffer_words_for_with_mem(
    workload: BenchWorkload,
    threads: usize,
    memory_percent: Option<u8>,
) -> usize {
    match workload {
        BenchWorkload::Cache | BenchWorkload::Mixed => CACHE_BUFFER_WORDS,
        BenchWorkload::Memory => memory_buffer_words(threads, memory_percent),
        BenchWorkload::Integer | BenchWorkload::FloatingPoint | BenchWorkload::Transient => 0,
    }
}

const fn gcd(mut a: usize, mut b: usize) -> usize {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

/// Return a stride `< lines` that is coprime to `lines`, guaranteeing that
/// `line = (line + stride) % lines` visits every cache line in the buffer exactly once.
fn coprime_stride(preferred: usize, lines: usize) -> usize {
    if lines <= 1 {
        return 0;
    }
    let mut s = preferred % lines;
    if s == 0 {
        s = 1;
    }
    while gcd(s, lines) != 1 {
        s += 1;
        if s >= lines {
            s = 1;
        }
    }
    s
}

#[inline]
fn feistel_round(x: u64, key: u64) -> u64 {
    let mut v = x.wrapping_add(key);
    v = (v ^ (v >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    v = (v ^ (v >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    v ^ (v >> 31) ^ v.rotate_left(13)
}

/// Multi-lane 64-bit integer ALU/IMUL/bit-mix stress using a bijective Feistel
/// network: runs 1024 forward rounds across two independent 128-bit pairs and
/// unwinds 1024 inverse rounds, verifying bit-exact recovery of the initial state.
fn run_integer_batch(batch_idx: u64) -> std::result::Result<u64, String> {
    const ROUNDS: u64 = 1024;
    let seed = batch_idx.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xA5A5_5A5A_F00F_0FF0;

    let init_l0 = black_box(seed ^ 0x0123_4567_89AB_CDEF);
    let init_r0 = black_box(seed.rotate_left(29) ^ 0xFEDC_BA98_7654_3210);
    let init_l1 = black_box(seed.wrapping_add(0x517C_C1B7_2722_0A95));
    let init_r1 = black_box(seed.rotate_right(19) ^ 0x6C62_272E_07BB_0142);

    let (mut l0, mut r0) = (init_l0, init_r0);
    let (mut l1, mut r1) = (init_l1, init_r1);

    for round in 0..ROUNDS {
        let k0 = seed.wrapping_add(round.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let k1 = k0 ^ 0xD1B5_4A32_D192_ED03;

        let next_r0 = l0 ^ feistel_round(r0, k0);
        l0 = r0;
        r0 = next_r0;

        let next_r1 = l1 ^ feistel_round(r1, k1);
        l1 = r1;
        r1 = next_r1;
    }

    // Optimization barrier preventing the compiler from cancelling forward+inverse rounds.
    l0 = black_box(l0);
    r0 = black_box(r0);
    l1 = black_box(l1);
    r1 = black_box(r1);
    let digest = l0 ^ r0.rotate_left(17) ^ l1.rotate_left(31) ^ r1.rotate_left(47);

    for round in (0..ROUNDS).rev() {
        let k0 = seed.wrapping_add(round.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let k1 = k0 ^ 0xD1B5_4A32_D192_ED03;

        let prev_l0 = r0 ^ feistel_round(l0, k0);
        r0 = l0;
        l0 = prev_l0;

        let prev_l1 = r1 ^ feistel_round(l1, k1);
        r1 = l1;
        l1 = prev_l1;
    }

    if l0 != init_l0 || r0 != init_r0 || l1 != init_l1 || r1 != init_r1 {
        return Err(format!(
            "integer ALU self-check mismatch on batch {batch_idx}: \
             expected ({init_l0:#018x}, {init_r0:#018x}, {init_l1:#018x}, {init_r1:#018x}), \
             got ({l0:#018x}, {r0:#018x}, {l1:#018x}, {r1:#018x})"
        ));
    }

    Ok(black_box(digest))
}

fn fp_fma_pass(seed_idx: u64) -> [f64; 8] {
    const STEPS: usize = 512;
    let base = ((seed_idx & 0xFF) as f64 + 1.0) * 0.003_906_25;
    let mut acc: [f64; 8] = [
        black_box(1.000_000_1 + base),
        black_box(0.999_999_7 - base * 0.5),
        black_box(1.141_592_6 + base * 0.25),
        black_box(0.718_281_8 + base * 0.125),
        black_box(std::f64::consts::SQRT_2 - base * 0.0625),
        black_box(0.618_033_9 + base * 0.375),
        black_box(1.732_050_8 - base * 0.1875),
        black_box(0.866_025_4 + base * 0.3125),
    ];
    let mul: [f64; 8] = [
        0.999_877_929_687_5,
        0.999_755_859_375,
        0.999_633_789_062_5,
        0.999_511_718_75,
        0.999_389_648_437_5,
        0.999_267_578_125,
        0.999_145_507_812_5,
        0.999_023_437_5,
    ];
    let add: [f64; 8] = [
        0.000_317_382_812_5,
        0.000_421_142_578_125,
        0.000_518_798_828_125,
        0.000_610_351_562_5,
        0.000_701_904_296_875,
        0.000_793_457_031_25,
        0.000_885_009_765_625,
        0.000_976_562_5,
    ];

    for step in 0..STEPS {
        let bias = ((step & 7) as f64) * 0.000_122_070_312_5;
        for i in 0..8 {
            let next = acc[i].mul_add(mul[i], add[i] + bias);
            let neighbor = acc[(i + 1) & 7];
            acc[i] = next.mul_add(0.999_5, neighbor * 0.000_5);
        }
    }

    black_box(acc)
}

/// Multi-lane IEEE-754 FP64 FMA stress with dual-execution bit-exact verification
/// plus an exact closed-form dyadic FMA series check.
fn run_fp_batch(batch_idx: u64) -> std::result::Result<u64, String> {
    let pass_a = fp_fma_pass(black_box(batch_idx));
    let pass_b = fp_fma_pass(black_box(batch_idx));

    let mut digest = 0u64;
    for (lane, (&a, &b)) in pass_a.iter().zip(pass_b.iter()).enumerate() {
        if !a.is_finite() || !b.is_finite() || a.to_bits() != b.to_bits() {
            return Err(format!(
                "FP64/FMA self-check mismatch on batch {batch_idx} lane {lane}: \
                 pass_a={a:?} ({:#018x}) vs pass_b={b:?} ({:#018x})",
                a.to_bits(),
                b.to_bits()
            ));
        }
        digest ^= a.to_bits().rotate_left((lane as u32) * 7);
    }

    // Exact dyadic FMA series: sum_{k=0..1024} (k * slope + 0.5)
    // = slope * (1023 * 1024 / 2) + 512.0 = slope * 523_776.0 + 512.0.
    // Every intermediate term is an exact half-integer well below 2^52.
    const EXACT_N: usize = 1024;
    let slope = black_box(((batch_idx & 7) + 1) as f64);
    let mut exact_sum = black_box(0.0_f64);
    for k in 0..EXACT_N {
        exact_sum = (k as f64).mul_add(slope, exact_sum + 0.5);
    }
    let expected_exact = slope * 523_776.0 + 512.0;
    if exact_sum.to_bits() != expected_exact.to_bits() {
        return Err(format!(
            "FP64 exact dyadic FMA self-check mismatch on batch {batch_idx}: \
             expected {expected_exact} ({:#018x}), got {exact_sum} ({:#018x})",
            expected_exact.to_bits(),
            exact_sum.to_bits()
        ));
    }

    Ok(black_box(digest ^ exact_sum.to_bits()))
}

#[inline]
fn cache_word_pattern(idx: usize, seed: u64) -> u64 {
    let x = (idx as u64)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(seed);
    let y = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    y ^ (y >> 27)
}

/// Prime-strided 64-byte cache-line L1/L2 write -> read-modify-write -> verify pass.
fn run_cache_batch(buf: &mut [u64], batch_idx: u64) -> std::result::Result<u64, String> {
    if buf.len() != CACHE_BUFFER_WORDS {
        return Err(format!(
            "internal cache buffer size mismatch: expected {CACHE_BUFFER_WORDS}, got {}",
            buf.len()
        ));
    }

    const WRITE_STRIDE: usize = 131;
    const RMW_STRIDE: usize = 257;
    const VERIFY_STRIDE: usize = 521;
    const LINE_MASK: usize = CACHE_LINES - 1;

    let seed = batch_idx
        .wrapping_mul(0xD1B5_4A32_D192_ED03)
        .wrapping_add(0x6A09_E667_F3BC_C908);
    let xor_mask = seed.rotate_left(23) ^ 0xA55A_5AA5_C33C_3CC3;

    // Pass 1: prime-strided cache-line writes
    for step in 0..CACHE_LINES {
        let line = step.wrapping_mul(WRITE_STRIDE) & LINE_MASK;
        let base = line * WORDS_PER_LINE;
        for w in 0..WORDS_PER_LINE {
            let idx = base + w;
            if let Some(slot) = buf.get_mut(idx) {
                *slot = cache_word_pattern(idx, seed);
            }
        }
    }
    black_box(buf.as_mut_ptr());

    // Pass 2: prime-strided read-modify-write in a different permutation
    for step in 0..CACHE_LINES {
        let line = step.wrapping_mul(RMW_STRIDE) & LINE_MASK;
        let base = line * WORDS_PER_LINE;
        for w in 0..WORDS_PER_LINE {
            let idx = base + w;
            if let Some(slot) = buf.get_mut(idx) {
                *slot = slot.rotate_left(19) ^ xor_mask;
            }
        }
    }
    black_box(buf.as_ptr());

    // Pass 3: prime-strided full readback and bit-exact verification
    let mut digest = 0u64;
    for step in 0..CACHE_LINES {
        let line = step.wrapping_mul(VERIFY_STRIDE) & LINE_MASK;
        let base = line * WORDS_PER_LINE;
        for w in 0..WORDS_PER_LINE {
            let idx = base + w;
            let expected = cache_word_pattern(idx, seed).rotate_left(19) ^ xor_mask;
            let actual = buf.get(idx).copied().unwrap_or(0);
            if actual != expected {
                return Err(format!(
                    "L1/L2 cache self-check mismatch on batch {batch_idx} at word {idx}: \
                     expected {expected:#018x}, got {actual:#018x}"
                ));
            }
            digest ^= actual.rotate_left((idx & 63) as u32);
        }
    }

    Ok(black_box(digest))
}

/// Large-working-set DRAM / IMC / FCLK stress exceeding CPU L3 cache:
/// prime-strided walking inversions, alternating bit patterns, and LFSR mix across 64B lines.
fn run_memory_batch(buf: &mut [u64], batch_idx: u64) -> std::result::Result<u64, String> {
    if buf.len() < CACHE_BUFFER_WORDS || !buf.len().is_multiple_of(WORDS_PER_LINE) {
        return Err(format!(
            "internal memory buffer size invalid: got {} words",
            buf.len()
        ));
    }

    let lines = buf.len() / WORDS_PER_LINE;
    // Coprime strides against any line count so every DRAM cache line is visited exactly once.
    let write_stride = coprime_stride(19_937, lines);
    let rmw_stride = coprime_stride(31_991, lines);
    let verify_stride = coprime_stride(47_779, lines);

    let seed = batch_idx
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(0xBF58_476D_1CE4_E5B9);
    let bit_flip = match batch_idx & 3 {
        0 => 0xFFFF_FFFF_FFFF_FFFFu64,
        1 => 0xAAAA_AAAA_AAAA_AAAAu64,
        2 => 0x5555_5555_5555_5555u64,
        _ => 0x0F0F_F0F0_3C3C_C3C3u64,
    };
    let xor_mask = seed.rotate_left(17) ^ bit_flip;

    // Pass 1: defeat hardware prefetcher via prime-strided 64-byte line fills
    let mut line = 0usize;
    for _ in 0..lines {
        let base = line * WORDS_PER_LINE;
        for w in 0..WORDS_PER_LINE {
            let idx = base + w;
            let pat =
                cache_word_pattern(idx, seed) ^ if (w & 1) == 0 { bit_flip } else { !bit_flip };
            if let Some(slot) = buf.get_mut(idx) {
                *slot = pat;
            }
        }
        line += write_stride;
        if line >= lines {
            line -= lines;
        }
    }
    black_box(buf.as_mut_ptr());

    // Pass 2: invert + rotate every word via an independent stride
    line = 0;
    for _ in 0..lines {
        let base = line * WORDS_PER_LINE;
        for w in 0..WORDS_PER_LINE {
            let idx = base + w;
            if let Some(slot) = buf.get_mut(idx) {
                *slot = (!*slot).rotate_left(13) ^ xor_mask;
            }
        }
        line += rmw_stride;
        if line >= lines {
            line -= lines;
        }
    }
    black_box(buf.as_ptr());

    // Pass 3: full bit-exact readback verification across entire DRAM buffer
    let mut digest = 0u64;
    line = 0;
    for _ in 0..lines {
        let base = line * WORDS_PER_LINE;
        for w in 0..WORDS_PER_LINE {
            let idx = base + w;
            let orig =
                cache_word_pattern(idx, seed) ^ if (w & 1) == 0 { bit_flip } else { !bit_flip };
            let expected = (!orig).rotate_left(13) ^ xor_mask;
            let actual = buf.get(idx).copied().unwrap_or(0);
            if actual != expected {
                return Err(format!(
                    "DRAM memory self-check mismatch on batch {batch_idx} at word {idx}: \
                     expected {expected:#018x}, got {actual:#018x} (diff {:#018x})",
                    expected ^ actual
                ));
            }
            digest ^= actual.rotate_left((idx & 63) as u32);
        }
        line += verify_stride;
        if line >= lines {
            line -= lines;
        }
    }

    Ok(black_box(digest))
}

pub(super) fn run_workload_batch(
    workload: BenchWorkload,
    cache_buf: &mut [u64],
    batch_idx: u64,
) -> std::result::Result<u64, String> {
    match workload {
        BenchWorkload::Integer => run_integer_batch(batch_idx),
        BenchWorkload::FloatingPoint => run_fp_batch(batch_idx),
        BenchWorkload::Cache => run_cache_batch(cache_buf, batch_idx),
        BenchWorkload::Memory => run_memory_batch(cache_buf, batch_idx),
        BenchWorkload::Transient => run_transient_fft_batch(batch_idx),
        BenchWorkload::Mixed => {
            let d_int = run_integer_batch(batch_idx)?;
            let d_fp = run_fp_batch(batch_idx)?;
            let d_cache = run_cache_batch(cache_buf, batch_idx)?;
            Ok(black_box(
                d_int ^ d_fp.rotate_left(11) ^ d_cache.rotate_left(29),
            ))
        }
    }
}

/// 256-point radix-2 complex FFT butterfly + dense AVX2/FMA kernel with dual-pass
/// bit-exact verification and periodic micro-idle transitions to trigger Ryzen
/// Curve Optimizer boost-to-AVX2 Vdroop transients.
const FFT_N: usize = 256;

fn fft_seed_arrays(batch_idx: u64) -> ([f64; FFT_N], [f64; FFT_N]) {
    let mut re = [0.0f64; FFT_N];
    let mut im = [0.0f64; FFT_N];
    let phase = ((batch_idx & 0xFF) as f64 + 1.0) * 0.007_812_5;
    for i in 0..FFT_N {
        let t = (i as f64) * 0.024_543_692_606_170_26 + phase;
        re[i] = t.cos() + 0.5 * (3.0 * t).sin();
        im[i] = t.sin() - 0.25 * (5.0 * t).cos();
    }
    (black_box(re), black_box(im))
}

fn fft_butterfly_scalar(re: &mut [f64; FFT_N], im: &mut [f64; FFT_N]) {
    // Bit-reversal permutation
    let mut j = 0usize;
    for i in 1..FFT_N {
        let mut bit = FFT_N >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2usize;
    while len <= FFT_N {
        let half = len >> 1;
        let ang = -std::f64::consts::TAU / (len as f64);
        let wlen_re = ang.cos();
        let wlen_im = ang.sin();
        let mut start = 0usize;
        while start < FFT_N {
            let mut w_re = 1.0f64;
            let mut w_im = 0.0f64;
            for k in 0..half {
                let u_re = re[start + k];
                let u_im = im[start + k];
                let vr = re[start + k + half];
                let vi = im[start + k + half];
                let t_re = vr.mul_add(w_re, -(vi * w_im));
                let t_im = vr.mul_add(w_im, vi * w_re);
                re[start + k] = u_re + t_re;
                im[start + k] = u_im + t_im;
                re[start + k + half] = u_re - t_re;
                im[start + k + half] = u_im - t_im;
                let next_w_re = w_re.mul_add(wlen_re, -(w_im * wlen_im));
                let next_w_im = w_re.mul_add(wlen_im, w_im * wlen_re);
                w_re = next_w_re;
                w_im = next_w_im;
            }
            start += len;
        }
        len <<= 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn avx2_fma_burst_pass(re: &mut [f64; FFT_N], im: &mut [f64; FFT_N]) {
    use std::arch::x86_64::*;

    // Run 8-register unrolled 256-bit YMM FMA chains over the FFT spectrum to maximize
    // instantaneous AVX2/FMA current draw (di/dt) while remaining bounded and deterministic.
    let scale = _mm256_set1_pd(0.999_511_718_75);
    let bias_re = _mm256_setr_pd(
        0.000_244_140_625,
        -0.000_122_070_312_5,
        0.000_366_210_937_5,
        -0.000_244_140_625,
    );
    let bias_im = _mm256_setr_pd(
        -0.000_183_105_468_75,
        0.000_305_175_781_25,
        -0.000_122_070_312_5,
        0.000_244_140_625,
    );

    for _round in 0..48 {
        let mut i = 0usize;
        while i < FFT_N {
            let r = _mm256_loadu_pd(re.as_ptr().add(i));
            let m = _mm256_loadu_pd(im.as_ptr().add(i));
            let nr = _mm256_fmadd_pd(r, scale, _mm256_fmadd_pd(m, bias_re, bias_im));
            let nm = _mm256_fmsub_pd(m, scale, _mm256_fmadd_pd(r, bias_im, bias_re));
            _mm256_storeu_pd(re.as_mut_ptr().add(i), nr);
            _mm256_storeu_pd(im.as_mut_ptr().add(i), nm);
            i += 4;
        }
    }
}

fn scalar_fma_burst_pass(re: &mut [f64; FFT_N], im: &mut [f64; FFT_N]) {
    let scale = 0.999_511_718_75;
    let bias_re = [
        0.000_244_140_625,
        -0.000_122_070_312_5,
        0.000_366_210_937_5,
        -0.000_244_140_625,
    ];
    let bias_im = [
        -0.000_183_105_468_75,
        0.000_305_175_781_25,
        -0.000_122_070_312_5,
        0.000_244_140_625,
    ];
    for _round in 0..48 {
        for i in 0..FFT_N {
            let r = re[i];
            let m = im[i];
            let br = bias_re[i & 3];
            let bi = bias_im[i & 3];
            re[i] = r.mul_add(scale, m.mul_add(br, bi));
            im[i] = m.mul_add(scale, -r.mul_add(bi, br));
        }
    }
}

fn execute_transient_pass(batch_idx: u64) -> ([f64; FFT_N], [f64; FFT_N]) {
    let (mut re, mut im) = fft_seed_arrays(batch_idx);
    fft_butterfly_scalar(&mut re, &mut im);
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma")
        {
            // SAFETY: runtime-guarded by `is_x86_feature_detected!("avx2")` and `"fma"`,
            // and `FFT_N == 256` is a multiple of 4 (`__m256d`).
            unsafe { avx2_fma_burst_pass(&mut re, &mut im) };
            return (black_box(re), black_box(im));
        }
    }
    scalar_fma_burst_pass(&mut re, &mut im);
    (black_box(re), black_box(im))
}

fn run_transient_fft_batch(batch_idx: u64) -> std::result::Result<u64, String> {
    // Periodic micro-idle forces C-state / peak-boost -> AVX2/FMA Vdroop load steps
    // that expose borderline Curve Optimizer offsets far better than steady-state loops.
    if batch_idx > 0 && batch_idx.is_multiple_of(12) {
        std::thread::sleep(std::time::Duration::from_micros(250));
    }

    let (re_a, im_a) = execute_transient_pass(black_box(batch_idx));
    let (re_b, im_b) = execute_transient_pass(black_box(batch_idx));

    let mut digest = 0u64;
    for i in 0..FFT_N {
        if !re_a[i].is_finite()
            || !im_a[i].is_finite()
            || re_a[i].to_bits() != re_b[i].to_bits()
            || im_a[i].to_bits() != im_b[i].to_bits()
        {
            return Err(format!(
                "AVX2/FFT transient self-check mismatch on batch {batch_idx} bin {i}: \
                 pass_a=({:#018x}, {:#018x}) vs pass_b=({:#018x}, {:#018x})",
                re_a[i].to_bits(),
                im_a[i].to_bits(),
                re_b[i].to_bits(),
                im_b[i].to_bits()
            ));
        }
        digest ^= re_a[i].to_bits().rotate_left((i as u32) & 63)
            ^ im_a[i].to_bits().rotate_right(((i * 3) as u32) & 63);
    }

    Ok(black_box(digest))
}
