//! Web Audio ops and shared Rust DSP helpers (consumed by both `deno_core` ops
//! and native `webidl::audio` bindings).
//!
//! - `offline_audio_render_samples` / `op_offline_audio_render` runs Blink's
//!   DynamicsCompressorKernel (Rust port in `crate::canvas::audio`) for the
//!   standard audio fingerprint probe. Per-`audio_seed` jitter perturbs
//!   threshold and release so different profiles produce distinct hashes
//!   within Blink's observed variance band while `seed=0` preserves the exact
//!   Chrome baseline (`124.04347527516074`).
//! - `analyser_freq_data_f32` / `op_audio_analyser_freq_data` computes
//!   Blackman window → FFT (`rustfft`) → magnitude → smoothing → dB clamp.
//! - `biquad_frequency_response` / `op_audio_biquad_response` computes the
//!   closed-form bilinear-transform magnitude + phase response of a BiquadFilter.

use crate::canvas::{AudioFingerprint, AudioParams, WaveType};
use deno_core::op2;
use rustfft::{num_complex::Complex32, FftPlanner};
use std::f64::consts::PI;
use std::sync::OnceLock;

/// Parameters for the offline audio fingerprint render pipeline.
#[derive(Debug, Clone, Copy)]
pub(crate) struct OfflineRenderParams {
    pub seed: i32,
    pub sample_rate: u32,
    pub length: u32,
    pub frequency: f64,
    pub wave_type_id: i32,
    pub threshold_db: f64,
    pub knee_db: f64,
    pub ratio: f64,
    pub attack_seconds: f64,
    pub release_seconds: f64,
}

/// Run the calibrated offline audio render pipeline and return raw `f32`
/// mono samples. Preserves the bit-identical `seed=0` baseline
/// (`sum(|data[4500..5000]|) == 124.04347527516074`) and per-seed jitter.
pub(crate) fn offline_audio_render_samples(p: OfflineRenderParams) -> Vec<f32> {
    let wave_type = match p.wave_type_id {
        0 => WaveType::Sine,
        2 => WaveType::Square,
        3 => WaveType::Sawtooth,
        _ => WaveType::Triangle,
    };

    // Per-seed compressor jitter (P2.2c). Real Blink's compressor parameters
    // sit at fixed spec values per node, but real hardware adds small
    // floating-point variance through the DSP pipeline. We perturb threshold
    // by ±5 mdB and release by ±0.1 ms based on `audio_seed` so different
    // profiles produce distinct FPjs hashes while staying well within
    // Blink's observed cross-machine variance band.
    //
    // Both formulas use `sin()` so that seed=0 produces zero jitter — this
    // preserves the calibrated Chrome 131 reference baseline (sum(abs(data
    // [4500..5000])) = 124.04347527516074 in audio.rs:165) for the default
    // profile while letting non-zero seeds spread out detectably.
    let seed_u64: u64 = p.seed as u32 as u64;
    let seed_f = seed_u64 as f64;
    let threshold_jitter = (seed_f * 0.31).sin() * 0.005; // ±5 mdB; sin(0)=0
    let release_jitter = (seed_f * 0.71).sin() * 0.0001; // ±0.1 ms; sin(0)=0

    let params = AudioParams {
        sample_rate: p.sample_rate,
        length: p.length,
        frequency: p.frequency,
        wave_type,
        threshold: p.threshold_db + threshold_jitter,
        knee: p.knee_db,
        ratio: p.ratio,
        attack: p.attack_seconds,
        release: (p.release_seconds + release_jitter).max(0.0),
    };

    AudioFingerprint::from_params(seed_u64, params).data
}

/// Render the standard audio-fingerprint probe pipeline:
/// `OfflineAudioContext(1, length, sample_rate)` → triangle osc at
/// `frequency` Hz → DynamicsCompressor with the parameters the sensor set →
/// destination. Returns the rendered samples as a Float32 buffer (f32 little-
/// endian bytes) which the JS side reinterprets as a `Float32Array`.
#[allow(
    clippy::too_many_arguments,
    reason = "audio op takes many args; struct-wrapping adds churn without clarity"
)]
#[op2]
#[buffer]
pub fn op_offline_audio_render(
    #[smi] seed: i32,
    #[smi] sample_rate: i32,
    #[smi] length: i32,
    frequency: f64,
    wave_type_id: i32, // 0=sine 1=triangle 2=square 3=sawtooth
    threshold_db: f64,
    knee_db: f64,
    ratio: f64,
    attack_seconds: f64,
    release_seconds: f64,
) -> Vec<u8> {
    let data = offline_audio_render_samples(OfflineRenderParams {
        seed,
        sample_rate: sample_rate.max(0) as u32,
        length: length.max(0) as u32,
        frequency,
        wave_type_id,
        threshold_db,
        knee_db,
        ratio,
        attack_seconds,
        release_seconds,
    });
    // Pack Float32 samples as little-endian bytes. JS side reconstructs via
    // `new Float32Array(new Uint8Array(bytes).buffer)`.
    let mut bytes = Vec::with_capacity(data.len() * 4);
    for s in &data {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    bytes
}

// ================================================================
// AnalyserNode.getFloatFrequencyData (P2.2a)
// ----------------------------------------------------------------
// Per Web Audio §1.36.2: applyBlackmanWindow → FFT → magnitude
// → smooth → 20·log10 → dB clamp. Fingerprint scripts hash this output.
// ================================================================

fn fft_planner() -> &'static std::sync::Mutex<FftPlanner<f32>> {
    static PLANNER: OnceLock<std::sync::Mutex<FftPlanner<f32>>> = OnceLock::new();
    PLANNER.get_or_init(|| std::sync::Mutex::new(FftPlanner::<f32>::new()))
}

/// Apply a Blackman window in place. Per Web Audio spec:
///   a₀ = 0.42, a₁ = 0.5, a₂ = 0.08
///   w[n] = a₀ - a₁·cos(2πn/N) + a₂·cos(4πn/N)
fn blackman_window(samples: &mut [f32]) {
    let n = samples.len();
    if n == 0 {
        return;
    }
    let n_f = n as f64;
    for (i, s) in samples.iter_mut().enumerate() {
        let i_f = i as f64;
        let w = 0.42 - 0.5 * (2.0 * PI * i_f / n_f).cos() + 0.08 * (4.0 * PI * i_f / n_f).cos();
        *s *= w as f32;
    }
}

/// Compute `AnalyserNode` frequency bins (`fft_size / 2` entries) in dB,
/// clamped to `[min_db, max_db]`, returning `(smoothed_magnitudes, db_bins)`.
pub(crate) fn analyser_freq_data_f32(
    time_domain: &[f32],
    fft_size: usize,
    smoothing: f32,
    prev_mags: Option<&[f32]>,
    min_db: f32,
    max_db: f32,
) -> (Vec<f32>, Vec<f32>) {
    let n = fft_size.clamp(32, 32768);
    if !n.is_power_of_two() || time_domain.len() < n {
        return (Vec::new(), Vec::new());
    }

    // Blackman window in place.
    let mut samples = time_domain[..n].to_vec();
    blackman_window(&mut samples);

    // FFT (real input as Complex32 with imag=0).
    let mut buf: Vec<Complex32> = samples.iter().map(|&s| Complex32::new(s, 0.0)).collect();
    {
        let mut planner = fft_planner().lock().unwrap_or_else(|e| e.into_inner());
        let fft = planner.plan_fft_forward(n);
        fft.process(&mut buf);
    }

    // Magnitudes — first half only (Nyquist symmetry).
    let half = n / 2;
    let n_f = n as f32;
    let mut mags: Vec<f32> = buf[..half]
        .iter()
        .map(|c| (c.re * c.re + c.im * c.im).sqrt() / n_f)
        .collect();

    // Smoothing: smoothed = prev * τ + current * (1 - τ).
    let tau = smoothing.clamp(0.0, 1.0);
    if let Some(prev) = prev_mags {
        if prev.len() >= half && tau > 0.0 {
            for (i, m) in mags.iter_mut().enumerate() {
                *m = prev[i] * tau + *m * (1.0 - tau);
            }
        }
    }

    // dB scale and clamp to [minDB, maxDB] (spec defaults: [-100, -30]).

    let lo = min_db.min(max_db);
    let hi = max_db.max(min_db);
    let dbs: Vec<f32> = mags
        .iter()
        .map(|&m| {
            let db = if m > 0.0 {
                20.0 * m.log10()
            } else {
                -f32::INFINITY
            };
            db.clamp(lo, hi)
        })
        .collect();
    (mags, dbs)
}

/// Compute AnalyserNode frequency data. Inputs:
///   - `time_domain_bytes`: f32 LE bytes of length `fft_size` samples
///   - `fft_size`: power of two, 32..=32768
///   - `smoothing_x100`: smoothingTimeConstant × 100 (0..=100), spec default 80
///   - `prev_freq_bytes`: previous magnitude bins (f32 LE, fft_size/2 entries)
///                        for smoothing; pass empty bytes on first call.
/// Output: f32 LE bytes of fft_size/2 entries, dB-scaled magnitude clamped
/// to [-100, -30] dB.
#[op2]
#[buffer]
pub fn op_audio_analyser_freq_data(
    #[buffer] time_domain_bytes: &[u8],
    #[smi] fft_size: i32,
    #[smi] smoothing_x100: i32,
    #[buffer] prev_freq_bytes: &[u8],
) -> Vec<u8> {
    let n = fft_size.clamp(32, 32768) as usize;
    if !n.is_power_of_two() || time_domain_bytes.len() < n * 4 {
        return Vec::new();
    }
    let samples: Vec<f32> = (0..n)
        .map(|i| {
            let off = i * 4;
            f32::from_le_bytes([
                time_domain_bytes[off],
                time_domain_bytes[off + 1],
                time_domain_bytes[off + 2],
                time_domain_bytes[off + 3],
            ])
        })
        .collect();
    let half = n / 2;
    let prev_vec: Option<Vec<f32>> = if prev_freq_bytes.len() >= half * 4 {
        Some(
            (0..half)
                .map(|i| {
                    let off = i * 4;
                    f32::from_le_bytes([
                        prev_freq_bytes[off],
                        prev_freq_bytes[off + 1],
                        prev_freq_bytes[off + 2],
                        prev_freq_bytes[off + 3],
                    ])
                })
                .collect(),
        )
    } else {
        None
    };
    let smoothing = (smoothing_x100.clamp(0, 100) as f32) / 100.0;
    let (_, dbs) =
        analyser_freq_data_f32(&samples, n, smoothing, prev_vec.as_deref(), -100.0, -30.0);
    dbs.iter().flat_map(|d| d.to_le_bytes()).collect()
}

// ================================================================
// BiquadFilterNode.getFrequencyResponse (P2.2b)
// ----------------------------------------------------------------
// Per Web Audio §1.7: bilinear-transform coefficients per filter type;
// |H(z)| at z = exp(jω) where ω = 2π·f/fs.
// ================================================================

#[derive(Clone, Copy)]
enum BiquadType {
    Lowpass = 0,
    Highpass = 1,
    Bandpass = 2,
    Lowshelf = 3,
    Highshelf = 4,
    Peaking = 5,
    Notch = 6,
    Allpass = 7,
}

impl BiquadType {
    fn from_id(id: u32) -> Self {
        match id {
            0 => Self::Lowpass,
            1 => Self::Highpass,
            2 => Self::Bandpass,
            3 => Self::Lowshelf,
            4 => Self::Highshelf,
            5 => Self::Peaking,
            6 => Self::Notch,
            7 => Self::Allpass,
            _ => Self::Lowpass,
        }
    }
}

/// Compute biquad coefficients (b0, b1, b2, a1, a2 with a0 normalized to 1)
/// per Web Audio §1.7.7 bilinear-transform formulas.
#[allow(
    clippy::eq_op,
    reason = "(1/1 - 1) is the spec's (1/S - 1) with shelf-slope S=1, written verbatim to mirror the W3C formula"
)]
fn biquad_coeffs(
    kind: BiquadType,
    frequency: f64,
    q: f64,
    gain: f64,
    sample_rate: f64,
) -> (f64, f64, f64, f64, f64) {
    let w0 = 2.0 * PI * frequency / sample_rate;
    let cos_w0 = w0.cos();
    let sin_w0 = w0.sin();
    let alpha_q = sin_w0 / (2.0 * q);
    let a_factor = 10f64.powf(gain / 40.0);

    let (b0, b1, b2, a0, a1, a2) = match kind {
        BiquadType::Lowpass => {
            let b1 = 1.0 - cos_w0;
            let b0 = b1 / 2.0;
            (b0, b1, b0, 1.0 + alpha_q, -2.0 * cos_w0, 1.0 - alpha_q)
        }
        BiquadType::Highpass => {
            let b1 = -(1.0 + cos_w0);
            let b0 = (1.0 + cos_w0) / 2.0;
            (b0, b1, b0, 1.0 + alpha_q, -2.0 * cos_w0, 1.0 - alpha_q)
        }
        BiquadType::Bandpass => (
            alpha_q,
            0.0,
            -alpha_q,
            1.0 + alpha_q,
            -2.0 * cos_w0,
            1.0 - alpha_q,
        ),
        BiquadType::Notch => (
            1.0,
            -2.0 * cos_w0,
            1.0,
            1.0 + alpha_q,
            -2.0 * cos_w0,
            1.0 - alpha_q,
        ),
        BiquadType::Allpass => (
            1.0 - alpha_q,
            -2.0 * cos_w0,
            1.0 + alpha_q,
            1.0 + alpha_q,
            -2.0 * cos_w0,
            1.0 - alpha_q,
        ),
        BiquadType::Peaking => (
            1.0 + alpha_q * a_factor,
            -2.0 * cos_w0,
            1.0 - alpha_q * a_factor,
            1.0 + alpha_q / a_factor,
            -2.0 * cos_w0,
            1.0 - alpha_q / a_factor,
        ),
        BiquadType::Lowshelf => {
            let two_sqrt = 2.0 * a_factor.sqrt() * alpha_q;
            let b0 = a_factor * ((a_factor + 1.0) - (a_factor - 1.0) * cos_w0 + two_sqrt);
            let b1 = 2.0 * a_factor * ((a_factor - 1.0) - (a_factor + 1.0) * cos_w0);
            let b2 = a_factor * ((a_factor + 1.0) - (a_factor - 1.0) * cos_w0 - two_sqrt);
            let a0 = (a_factor + 1.0) + (a_factor - 1.0) * cos_w0 + two_sqrt;
            let a1 = -2.0 * ((a_factor - 1.0) + (a_factor + 1.0) * cos_w0);
            let a2 = (a_factor + 1.0) + (a_factor - 1.0) * cos_w0 - two_sqrt;
            (b0, b1, b2, a0, a1, a2)
        }
        BiquadType::Highshelf => {
            let two_sqrt = 2.0 * a_factor.sqrt() * alpha_q;
            let b0 = a_factor * ((a_factor + 1.0) + (a_factor - 1.0) * cos_w0 + two_sqrt);
            let b1 = -2.0 * a_factor * ((a_factor - 1.0) + (a_factor + 1.0) * cos_w0);
            let b2 = a_factor * ((a_factor + 1.0) + (a_factor - 1.0) * cos_w0 - two_sqrt);
            let a0 = (a_factor + 1.0) - (a_factor - 1.0) * cos_w0 + two_sqrt;
            let a1 = 2.0 * ((a_factor - 1.0) - (a_factor + 1.0) * cos_w0);
            let a2 = (a_factor + 1.0) - (a_factor - 1.0) * cos_w0 - two_sqrt;
            (b0, b1, b2, a0, a1, a2)
        }
    };

    // Normalize so a0 = 1.
    (b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0)
}

/// Compute `(magnitudes, phases)` for a biquad filter across `freqs` (Hz).
pub(crate) fn biquad_frequency_response(
    freqs: &[f32],
    filter_type_id: u32,
    frequency: f64,
    q: f64,
    gain: f64,
    sample_rate: f64,
) -> (Vec<f32>, Vec<f32>) {
    let n = freqs.len();
    if n == 0 || !sample_rate.is_finite() || sample_rate <= 0.0 {
        return (Vec::new(), Vec::new());
    }
    let kind = BiquadType::from_id(filter_type_id);
    let (b0, b1, b2, a1, a2) = biquad_coeffs(kind, frequency, q, gain, sample_rate);

    let mut mags = Vec::with_capacity(n);
    let mut phases = Vec::with_capacity(n);
    for &f_raw in freqs {
        let f = f64::from(f_raw);
        let w = 2.0 * PI * f / sample_rate;
        let (cw, sw) = (w.cos(), w.sin());
        let num_re = b0 + b1 * cw + b2 * (2.0 * w).cos();
        let num_im = -b1 * sw - b2 * (2.0 * w).sin();
        let den_re = 1.0 + a1 * cw + a2 * (2.0 * w).cos();
        let den_im = -a1 * sw - a2 * (2.0 * w).sin();
        let den_mag2 = den_re * den_re + den_im * den_im;
        let h_re = (num_re * den_re + num_im * den_im) / den_mag2;
        let h_im = (num_im * den_re - num_re * den_im) / den_mag2;
        mags.push((h_re * h_re + h_im * h_im).sqrt() as f32);
        phases.push(h_im.atan2(h_re) as f32);
    }
    (mags, phases)
}

/// Compute |H(e^jω)| and arg(H(e^jω)) for a biquad at each input frequency.
///
/// Inputs:
///   - `freq_in_bytes`: f32 LE input frequencies (Hz)
///   - `filter_type_id`: 0=lowpass 1=highpass 2=bandpass 3=lowshelf
///                       4=highshelf 5=peaking 6=notch 7=allpass
///   - `frequency`, `q`, `gain`, `sample_rate`: filter parameters
/// Output: 2× freq_in.len() f32 LE — first half magnitudes, second half phases (rad).
#[allow(
    clippy::too_many_arguments,
    reason = "audio op takes many args; struct-wrapping adds churn without clarity"
)]
#[op2]
#[buffer]
pub fn op_audio_biquad_response(
    #[buffer] freq_in_bytes: &[u8],
    #[smi] filter_type_id: i32,
    frequency: f64,
    q: f64,
    gain: f64,
    sample_rate: f64,
) -> Vec<u8> {
    let n = freq_in_bytes.len() / 4;
    if n == 0 {
        return Vec::new();
    }
    let freqs: Vec<f32> = (0..n)
        .map(|i| {
            let off = i * 4;
            f32::from_le_bytes([
                freq_in_bytes[off],
                freq_in_bytes[off + 1],
                freq_in_bytes[off + 2],
                freq_in_bytes[off + 3],
            ])
        })
        .collect();
    let (mags, phases) = biquad_frequency_response(
        &freqs,
        filter_type_id.max(0) as u32,
        frequency,
        q,
        gain,
        sample_rate,
    );
    let mut out = Vec::with_capacity(n * 8);
    for m in mags {
        out.extend_from_slice(&m.to_le_bytes());
    }
    for p in phases {
        out.extend_from_slice(&p.to_le_bytes());
    }
    out
}

deno_core::extension!(
    audio_extension,
    ops = [
        op_offline_audio_render,
        op_audio_analyser_freq_data,
        op_audio_biquad_response,
    ],
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analyser_returns_db_clamped_to_minus_100_to_minus_30() {
        let samples = vec![0.0_f32; 256];
        let (_, mags) = analyser_freq_data_f32(&samples, 256, 0.0, None, -100.0, -30.0);
        assert_eq!(mags.len(), 128);
        for m in mags {
            assert_eq!(m, -100.0);
        }
    }

    #[test]
    fn analyser_pure_sine_peaks_at_expected_bin() {
        let n = 1024;
        let mut samples = vec![0.0_f32; n];
        for (i, s) in samples.iter_mut().enumerate() {
            *s = (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 44100.0).sin();
        }
        let (_, mags) = analyser_freq_data_f32(&samples, n, 0.0, None, -100.0, -30.0);
        let max_idx = mags
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .unwrap()
            .0;
        assert!(
            (21..=25).contains(&max_idx),
            "expected peak near bin 23, got {max_idx}"
        );
    }

    #[test]
    fn analyser_smoothing_with_prev_data() {
        let samples = vec![0.0_f32; 256];
        let prev = vec![0.5_f32; 128];
        let (_, dbs) = analyser_freq_data_f32(&samples, 256, 1.0, Some(&prev), -100.0, -30.0);
        assert!(dbs.iter().all(|&d| d == -30.0), "got {:?}", &dbs[..5]);
    }

    #[test]
    #[allow(
        clippy::approx_constant,
        reason = "0.7071 = Butterworth Q (1/sqrt(2)) filter arg"
    )]
    fn biquad_lowpass_dc_passes_unity() {
        let (mags, phases) = biquad_frequency_response(&[0.0], 0, 1000.0, 0.7071, 0.0, 44100.0);
        assert!((mags[0] - 1.0).abs() < 1e-3, "DC mag {}", mags[0]);
        assert!(phases[0].abs() < 1e-3, "DC phase {}", phases[0]);
    }

    #[test]
    #[allow(
        clippy::approx_constant,
        reason = "0.7071 = Butterworth Q (1/sqrt(2)) filter arg"
    )]
    fn biquad_highpass_dc_blocks() {
        let (mags, _) = biquad_frequency_response(&[0.0], 1, 1000.0, 0.7071, 0.0, 44100.0);
        assert!(
            mags[0] < 1e-3,
            "highpass DC mag should be ~0, got {}",
            mags[0]
        );
    }

    #[test]
    fn biquad_returns_2n_floats_for_n_input() {
        let freqs = [100.0_f32, 200.0, 1000.0, 5000.0, 20000.0];
        let (mags, phases) = biquad_frequency_response(&freqs, 2, 1000.0, 1.0, 0.0, 44100.0);
        assert_eq!(mags.len(), freqs.len());
        assert_eq!(phases.len(), freqs.len());
        for &m in &mags {
            assert!(m >= 0.0 && m.is_finite());
        }
        for &p in &phases {
            assert!(p.is_finite() && p.abs() <= std::f32::consts::PI + 1e-3);
        }
    }
}
