//! The mel filterbank the models' front ends share: librosa's, on Slaney's
//! scale and area-normalised, which is what CLAP and NeMo were trained on.

/// `mels` triangular filters over an `n_fft`-point spectrum of `rate` Hz
/// audio, from `low` to `high` Hz: `[mels][n_fft / 2 + 1]`, row-major.
pub(crate) fn filterbank(rate: u32, n_fft: usize, mels: usize, low: f64, high: f64) -> Vec<f32> {
    let bins = n_fft / 2 + 1;
    let fft_freqs: Vec<f64> = (0..bins)
        .map(|k| k as f64 * f64::from(rate) / n_fft as f64)
        .collect();
    let (lo, hi) = (hz_to_mel(low), hz_to_mel(high));
    let freqs: Vec<f64> = (0..mels + 2)
        .map(|i| mel_to_hz(lo + (hi - lo) * i as f64 / (mels + 1) as f64))
        .collect();

    let mut weights = vec![0.0f32; mels * bins];
    for (i, row) in weights.chunks_exact_mut(bins).enumerate() {
        let enorm = 2.0 / (freqs[i + 2] - freqs[i]);
        for (w, &f) in row.iter_mut().zip(&fft_freqs) {
            let lower = (f - freqs[i]) / (freqs[i + 1] - freqs[i]);
            let upper = (freqs[i + 2] - f) / (freqs[i + 2] - freqs[i + 1]);
            *w = (lower.min(upper).max(0.0) * enorm) as f32;
        }
    }
    weights
}

/// Slaney's mel scale (librosa's `htk=False`).
fn hz_to_mel(f: f64) -> f64 {
    const F_SP: f64 = 200.0 / 3.0;
    const MIN_LOG_HZ: f64 = 1000.0;
    let min_log_mel = MIN_LOG_HZ / F_SP;
    let logstep = 6.4f64.ln() / 27.0;
    if f < MIN_LOG_HZ {
        f / F_SP
    } else {
        min_log_mel + (f / MIN_LOG_HZ).ln() / logstep
    }
}

fn mel_to_hz(m: f64) -> f64 {
    const F_SP: f64 = 200.0 / 3.0;
    let min_log_mel = 1000.0 / F_SP;
    let logstep = 6.4f64.ln() / 27.0;
    if m < min_log_mel {
        m * F_SP
    } else {
        1000.0 * (logstep * (m - min_log_mel)).exp()
    }
}
