//! Whisper-compatible log-mel front end.
//!
//! A small in-tree replacement for the `mel_spec` crate, which pins the whole
//! `image` 0.24 / `ndarray` 0.16 stack (two duplicate dependency trees) for what
//! is a few dozen lines of DSP. The output matches `mel_spec`'s
//! `BatchLogMelSpectrogram` configured as Whisper expects:
//! zero padding (`center = true`), a symmetric Hann window of `n_fft` samples,
//! Slaney-scale/Slaney-normalised triangular filters from 0 Hz to Nyquist, and
//! `ln(energy + 1e-10)` per mel bin.

use std::f64::consts::PI;
use std::sync::Arc;

use realfft::num_complex::Complex32;
use realfft::{RealFftPlanner, RealToComplex};

/// Added to the mel energy before the logarithm.
const LOG_ZERO_GUARD: f32 = 1e-10;

/// One mel band: a run of non-zero filter weights starting at FFT bin `start`.
struct Band {
    start: usize,
    weights: Vec<f32>,
}

/// Natural-log mel spectrogram front end (Whisper settings).
pub(crate) struct LogMelFrontend {
    n_fft: usize,
    hop: usize,
    n_mels: usize,
    window: Vec<f32>,
    bands: Vec<Band>,
    fft: Arc<dyn RealToComplex<f32>>,
}

impl std::fmt::Debug for LogMelFrontend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LogMelFrontend")
            .field("n_fft", &self.n_fft)
            .field("hop", &self.hop)
            .field("n_mels", &self.n_mels)
            .finish()
    }
}

/// Row-major `[n_mels, n_frames]` natural-log mel energies.
pub(crate) struct LogMel {
    pub(crate) data: Vec<f32>,
    pub(crate) rows: usize,
    pub(crate) cols: usize,
}

fn hz_to_mel(hz: f64) -> f64 {
    const F_SP: f64 = 200.0 / 3.0;
    const MIN_LOG_HZ: f64 = 1000.0;
    let min_log_mel = MIN_LOG_HZ / F_SP;
    let logstep = 6.4_f64.ln() / 27.0;
    if hz >= MIN_LOG_HZ {
        min_log_mel + (hz / MIN_LOG_HZ).ln() / logstep
    } else {
        hz / F_SP
    }
}

fn mel_to_hz(mel: f64) -> f64 {
    const F_SP: f64 = 200.0 / 3.0;
    const MIN_LOG_HZ: f64 = 1000.0;
    let min_log_mel = MIN_LOG_HZ / F_SP;
    let logstep = 6.4_f64.ln() / 27.0;
    if mel >= min_log_mel {
        MIN_LOG_HZ * (logstep * (mel - min_log_mel)).exp()
    } else {
        F_SP * mel
    }
}

/// Slaney-normalised triangular mel filters over `0..=sample_rate / 2`.
fn mel_bands(sample_rate: usize, n_fft: usize, n_mels: usize) -> Vec<Band> {
    let fft_bins = n_fft / 2 + 1;
    let step = sample_rate as f64 / n_fft as f64;
    let (min_mel, max_mel) = (hz_to_mel(0.0), hz_to_mel(sample_rate as f64 / 2.0));
    let points = n_mels + 2;
    let mel_f: Vec<f64> = (0..points)
        .map(|i| mel_to_hz(min_mel + (max_mel - min_mel) * i as f64 / (points - 1) as f64))
        .collect();

    (0..n_mels)
        .map(|m| {
            let enorm = 2.0 / (mel_f[m + 2] - mel_f[m]);
            let weights: Vec<f64> = (0..fft_bins)
                .map(|bin| {
                    let freq = step * bin as f64;
                    let lower = (freq - mel_f[m]) / (mel_f[m + 1] - mel_f[m]);
                    let upper = (mel_f[m + 2] - freq) / (mel_f[m + 2] - mel_f[m + 1]);
                    lower.min(upper).clamp(0.0, 1.0) * enorm
                })
                .collect();
            let first = weights.iter().position(|w| *w != 0.0);
            let last = weights.iter().rposition(|w| *w != 0.0);
            match (first, last) {
                (Some(first), Some(last)) => Band {
                    start: first,
                    weights: weights[first..=last].iter().map(|w| *w as f32).collect(),
                },
                _ => Band {
                    start: 0,
                    weights: Vec::new(),
                },
            }
        })
        .collect()
}

impl LogMelFrontend {
    /// Build a front end for `sample_rate` Hz audio.
    pub(crate) fn new(sample_rate: usize, n_fft: usize, hop: usize, n_mels: usize) -> Result<Self, String> {
        if n_fft < 2 || hop == 0 || n_mels == 0 || sample_rate == 0 {
            return Err("n_fft, hop, n_mels and sample_rate must be positive (n_fft >= 2)".to_string());
        }
        let window = (0..n_fft)
            .map(|i| (0.5 - 0.5 * (2.0 * PI * i as f64 / (n_fft as f64 - 1.0)).cos()) as f32)
            .collect();
        Ok(Self {
            n_fft,
            hop,
            n_mels,
            window,
            bands: mel_bands(sample_rate, n_fft, n_mels),
            fft: RealFftPlanner::<f32>::new().plan_fft_forward(n_fft),
        })
    }

    /// Compute `ln(mel_energy + 1e-10)` for every centred frame of `samples`.
    pub(crate) fn compute(&self, samples: &[f32]) -> LogMel {
        if samples.is_empty() {
            return LogMel {
                data: Vec::new(),
                rows: self.n_mels,
                cols: 0,
            };
        }
        let frames = samples.len() / self.hop + 1;
        let pad = self.n_fft / 2;
        let padded_len = (samples.len() + 2 * pad).max((frames - 1) * self.hop + self.n_fft);
        let mut padded = vec![0.0_f32; padded_len];
        padded[pad..pad + samples.len()].copy_from_slice(samples);

        let mut data = vec![0.0_f32; self.n_mels * frames];
        let mut input = vec![0.0_f32; self.n_fft];
        let mut spectrum = vec![Complex32::new(0.0, 0.0); self.n_fft / 2 + 1];
        let mut scratch = vec![Complex32::new(0.0, 0.0); self.fft.get_scratch_len()];
        let mut power = vec![0.0_f32; self.n_fft / 2 + 1];

        for frame in 0..frames {
            let start = frame * self.hop;
            for ((out, sample), weight) in input
                .iter_mut()
                .zip(&padded[start..start + self.n_fft])
                .zip(&self.window)
            {
                *out = sample * weight;
            }
            self.fft
                .process_with_scratch(&mut input, &mut spectrum, &mut scratch)
                .expect("buffers are sized for the FFT plan");
            for (p, c) in power.iter_mut().zip(&spectrum) {
                *p = c.norm_sqr();
            }
            for (mel, band) in self.bands.iter().enumerate() {
                let energy: f32 = band.weights.iter().zip(&power[band.start..]).map(|(w, p)| w * p).sum();
                data[mel * frames + frame] = (energy + LOG_ZERO_GUARD).ln();
            }
        }
        LogMel {
            data,
            rows: self.n_mels,
            cols: frames,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(len: usize) -> Vec<f32> {
        (0..len)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 16_000.0).sin())
            .collect()
    }

    #[test]
    fn shape_matches_whisper_framing() {
        let fe = LogMelFrontend::new(16_000, 400, 160, 80).unwrap();
        let out = fe.compute(&tone(480_000));
        assert_eq!((out.rows, out.cols), (80, 3001));
        assert_eq!(out.data.len(), 80 * 3001);
        assert!(out.data.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn silence_hits_log_guard_floor() {
        let fe = LogMelFrontend::new(16_000, 400, 160, 80).unwrap();
        let out = fe.compute(&vec![0.0; 16_000]);
        let floor = LOG_ZERO_GUARD.ln();
        assert!(out.data.iter().all(|v| (*v - floor).abs() < 1e-3));
    }

    #[test]
    fn tone_energy_peaks_in_expected_band() {
        let fe = LogMelFrontend::new(16_000, 400, 160, 80).unwrap();
        let out = fe.compute(&tone(16_000));
        let frame = out.cols / 2;
        let (peak, _) = (0..out.rows)
            .map(|m| (m, out.data[m * out.cols + frame]))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap();
        // 440 Hz sits around mel bin 10 on the 80-bin Slaney scale.
        assert!((8..=13).contains(&peak), "peak bin {peak}");
    }

    #[test]
    fn empty_input_yields_no_frames() {
        let fe = LogMelFrontend::new(16_000, 400, 160, 80).unwrap();
        assert_eq!(fe.compute(&[]).cols, 0);
    }

    #[test]
    fn rejects_degenerate_config() {
        assert!(LogMelFrontend::new(16_000, 400, 0, 80).is_err());
    }
}
