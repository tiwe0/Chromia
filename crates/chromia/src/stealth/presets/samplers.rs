//! Apple Silicon macOS Chrome profile samplers (Chrome 160 primary + Chrome 148 legacy).

use crate::stealth::presets::chrome::{chrome_148_macos, chrome_160_macos};
use crate::stealth::profile::StealthProfile;

/// Apple Silicon Chrome 160 profile sampler.
///
/// Returns one variant of `chrome_160_macos` with screen geometry, core
/// count, RAM, and fingerprint seeds sampled from realistic Apple Silicon
/// distributions. Use this in benchmarking / sweep / production loops where
/// issuing the SAME profile from the SAME datacenter IP across many requests
/// trips IP-based fingerprint clustering. Real-browser tooling ships dozens of
/// macOS variants; sampling avoids presenting a single static device
/// fingerprint.
///
/// Sampled axes (all common on shipping Apple Silicon Macs):
/// - **Screen** — `(width, height, avail_height)` from a 4-config pool
///   covering 13.6" MBA / 14" MBP base / 14" Pro / 16" Pro logical
///   resolutions. `devicePixelRatio` stays 2.0 (Retina is universal on
///   modern Macs).
/// - **CPU cores** — `{8, 11, 12, 14, 16}` covering M3 base (8) through
///   Pro (11/12) and Max (14/16).
/// - **RAM (GB)** — `{8, 16, 18, 24, 36, 48}` covering shipping Apple
///   Silicon configurations. Note: `Sec-CH-Device-Memory` quantizes to ≤8
///   via FIX-F, so the value is largely cosmetic for the HTTP header but
///   matters for `navigator.deviceMemory` JS reads.
/// - **canvas_seed / audio_seed** — fully random per call so canvas
///   and AudioContext fingerprints differ across instances.
///
/// `inner_width / outer_width` track `screen_width`. `outer_height` tracks
/// `screen_avail_height` (`< screen_height` for macOS menu bar/dock), and
/// `inner_height` is `outer_height - 111` (Chrome macOS toolbar+tab-bar+
/// bookmarks-bar height), preserving `inner_height < outer_height <=
/// screen_avail_height < screen_height`.
///
/// Profile validation is asserted before return; a panic here means a
/// new sampled value violated a `validate()` invariant introduced
/// elsewhere — fail loud.
pub fn chrome_160_macos_sampled() -> StealthProfile {
    chrome_160_macos_sampled_with_rng(&mut rand::rng())
}

/// As [`chrome_160_macos_sampled`] but takes a caller-supplied RNG so
/// tests can pin determinism.
///
/// **Cross-API consistency.** Sampled values MUST stay self-consistent
/// because fingerprinters cross-check related surfaces:
/// `navigator.hardwareConcurrency` is expected to match the chip
/// claimed by `WEBGL_UNMASKED_RENDERER`. So the sampler picks ONE chip
/// per call (M3 base / M3 Pro / M3 Max) and constrains `cpu_cores`,
/// `device_memory`, screen geometry, and the `GpuProfile` to match that
/// chip's shipping configurations.
///
/// Verified empirically: an earlier sampler version that varied cores
/// independently of GPU regressed a multi-site sweep because the cross-API
/// surfaces no longer agreed. The narrower M3-only fix passed cross-API
/// checks. The pool is widened again by adding `apple_m3_pro_macos()` /
/// `apple_m3_max_macos()` `GpuProfile` variants that match the chip
/// variant being sampled.
///
/// Per-chip pool (5 screen × 6 core × 5 RAM × 64-bit seeds):
///
/// | Chip       | cpu_cores | RAM (GB) | Screens                                  |
/// |------------|-----------|----------|------------------------------------------|
/// | M3         | 8         | 8/16/24  | 13.6" MBA, 14" MBP base                  |
/// | M3 Pro     | 11/12     | 18/36    | 14" MBP Pro, 16" MBP Pro                 |
/// | M3 Max     | 14/16     | 36/48    | 14" MBP Max, 16" MBP Max                 |
pub fn chrome_160_macos_sampled_with_rng(rng: &mut impl rand::RngExt) -> StealthProfile {
    sample_apple_silicon_macos(chrome_160_macos(), rng, "chrome_160_macos_sampled")
}

/// Apple Silicon Chrome 148 profile sampler (backwards-compatible legacy preset).
///
/// Identical Apple Silicon M3-family sampling distribution to
/// [`chrome_160_macos_sampled`], anchored on [`chrome_148_macos`].
pub fn chrome_148_macos_sampled() -> StealthProfile {
    chrome_148_macos_sampled_with_rng(&mut rand::rng())
}

/// As [`chrome_148_macos_sampled`] but takes a caller-supplied RNG so
/// tests can pin determinism.
pub fn chrome_148_macos_sampled_with_rng(rng: &mut impl rand::RngExt) -> StealthProfile {
    sample_apple_silicon_macos(chrome_148_macos(), rng, "chrome_148_macos_sampled")
}

fn sample_apple_silicon_macos(
    mut p: StealthProfile,
    rng: &mut impl rand::RngExt,
    sampler_name: &str,
) -> StealthProfile {
    // Pick a chip variant first; everything else is constrained by it.
    type ChipConfig = (
        &'static [u8],                   // cores_pool
        &'static [u8],                   // ram_pool (GB)
        &'static [(u32, u32, u32)],      // screens (width, height, avail_height)
        crate::stealth::gpu::GpuProfile, // matching GpuProfile
    );
    let chip_idx = rng.random_range(0..3);
    let (cores_pool, ram_pool, screens, gpu): ChipConfig = match chip_idx {
        // M3 base — 8c, 8/16/24 GB, 13.6"-14" MBP base hardware.
        0 => (
            &[8],
            &[8, 16, 24],
            &[
                (1512, 982, 949),   // 13.6" MBA / 13.6" MBP base
                (1728, 1117, 1010), // 14" MBP M3 base
            ],
            crate::stealth::gpu::apple_m3_macos(),
        ),
        // M3 Pro — 11c (4P+6E binned) or 12c (6P+6E), 18/36 GB.
        // 14" and 16" MBP Pro both ship M3 Pro.
        1 => (
            &[11, 12],
            &[18, 36],
            &[
                (1800, 1169, 1100), // 14" MBP M3 Pro
                (2056, 1329, 1253), // 16" MBP M3 Pro
            ],
            crate::stealth::gpu::apple_m3_pro_macos(),
        ),
        // M3 Max — 14c (10P+4E) or 16c (12P+4E), 36/48 GB (lower
        // shipping configs; BTO goes up to 128 GB but rare).
        _ => (
            &[14, 16],
            &[36, 48],
            &[
                (1800, 1169, 1100), // 14" MBP M3 Max
                (2056, 1329, 1253), // 16" MBP M3 Max
            ],
            crate::stealth::gpu::apple_m3_max_macos(),
        ),
    };

    p.cpu_cores = cores_pool[rng.random_range(0..cores_pool.len())];
    p.device_memory = ram_pool[rng.random_range(0..ram_pool.len())];

    let (w, h, ah) = screens[rng.random_range(0..screens.len())];
    p.screen_width = w;
    p.screen_height = h;
    p.screen_avail_width = w;
    p.screen_avail_height = ah;
    p.inner_width = w;
    // 111 px = Chrome macOS toolbar + tab bar + bookmarks bar below availHeight.
    p.outer_width = w;
    p.outer_height = ah;
    p.inner_height = ah.saturating_sub(111);

    // Per-chip GPU profile so navigator.hardwareConcurrency,
    // WEBGL_UNMASKED_RENDERER, and RAM all describe one real device.
    p.gpu_profile = gpu;
    // Mirror the renderer onto the legacy single-field `webgl_renderer`
    // so JS-side reads via op_get_profile_value("webgl_renderer") agree.
    p.webgl_renderer = p.gpu_profile.unmasked_renderer.clone();

    // Fully randomize the canvas + audio fingerprint seeds so two
    // instances of this sampler produce distinct canvas / DynamicsCompressor
    // hashes, avoiding per-fingerprint clustering across instances.
    p.canvas_seed = rng.random();
    p.audio_seed = rng.random();

    debug_assert!(
        p.validate().is_ok(),
        "{sampler_name} produced an invalid profile: {:?}",
        p.validate()
    );

    p
}
