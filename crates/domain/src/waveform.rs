use crate::error::DomainError;

/// Default in-RAM waveform peak pyramid budget (`64 MiB`).
pub const DEFAULT_WAVEFORM_CAP_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct PeakSample {
    pub min: i16,
    pub max: i16,
    pub rms: u16,
}

impl PeakSample {
    /// Summarizes a contiguous slice of mono signed 16-bit PCM samples into `(min, max, rms)`,
    /// where `rms` is the quadratic mean `sqrt(sum(s^2) / count)` in `[0, 32768]`.
    #[must_use]
    pub fn from_pcm_bin(samples: &[i16]) -> Self {
        if samples.is_empty() {
            return Self::default();
        }
        let mut min_v = i16::MAX;
        let mut max_v = i16::MIN;
        let mut sum_sq = 0u64;
        for &s in samples {
            if s < min_v {
                min_v = s;
            }
            if s > max_v {
                max_v = s;
            }
            let wide = i64::from(s);
            sum_sq = sum_sq.saturating_add((wide * wide) as u64);
        }
        let rms = ((sum_sq as f64) / (samples.len() as f64))
            .sqrt()
            .round()
            .clamp(0.0, 32768.0) as u16;
        Self {
            min: min_v,
            max: max_v,
            rms,
        }
    }

    /// Combines two equal-weight adjacent pyramid bins via exact extrema and quadratic RMS mean
    /// `sqrt(0.5 * (a^2 + b^2))`.
    #[must_use]
    pub fn merge(self, other: Self) -> Self {
        let a = f64::from(self.rms);
        let b = f64::from(other.rms);
        let rms = (0.5 * (a * a + b * b)).sqrt().round().clamp(0.0, 32768.0) as u16;
        Self {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
            rms,
        }
    }
}

/// Multi-resolution min/max/RMS waveform pyramid for constant-time viewport rendering at 120 Hz.
#[derive(Clone, Debug)]
pub struct PeakPyramid {
    /// `levels[0]` holds base bins; `levels[k]` holds 2^k base bins per sample.
    levels: Vec<Vec<PeakSample>>,
    max_bytes: usize,
    used_bytes: usize,
}

impl PeakPyramid {
    pub fn with_cap_bytes(max_bytes: usize) -> Result<Self, DomainError> {
        if max_bytes < std::mem::size_of::<PeakSample>() {
            return Err(DomainError::InvalidWaveCap);
        }
        Ok(Self {
            levels: vec![Vec::new()],
            max_bytes,
            used_bytes: 0,
        })
    }

    #[must_use]
    pub fn base_len(&self) -> usize {
        self.levels[0].len()
    }

    #[must_use]
    pub fn level_count(&self) -> usize {
        self.levels.len()
    }

    #[must_use]
    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    #[must_use]
    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    /// Appends base-level peak bins and incrementally updates higher mip levels.
    /// Returns the number of base bins accepted before hitting `max_bytes`.
    pub fn push_base_peaks(&mut self, peaks: &[PeakSample]) -> usize {
        let sample_size = std::mem::size_of::<PeakSample>();
        let mut accepted = 0usize;

        for &sample in peaks {
            // Worst-case extra cost for one base bin is 1 + 1/2 + 1/4... <= 2 samples,
            // bounded strictly by checking exact bytes before every push.
            if self.used_bytes + sample_size > self.max_bytes {
                break;
            }
            self.levels[0].push(sample);
            self.used_bytes += sample_size;
            accepted += 1;

            let mut lvl = 0usize;
            while self.levels[lvl].len().is_multiple_of(2) {
                let len = self.levels[lvl].len();
                let merged = self.levels[lvl][len - 2].merge(self.levels[lvl][len - 1]);
                if self.used_bytes + sample_size > self.max_bytes {
                    break;
                }
                if lvl + 1 == self.levels.len() {
                    self.levels.push(Vec::new());
                }
                self.levels[lvl + 1].push(merged);
                self.used_bytes += sample_size;
                lvl += 1;
            }
        }

        accepted
    }

    /// Queries `[start_bin, end_bin)` in base coordinates downsampled to at most `target_pixels` bins.
    #[must_use]
    pub fn query_range(
        &self,
        start_bin: usize,
        end_bin: usize,
        target_pixels: usize,
    ) -> Vec<PeakSample> {
        let base_len = self.base_len();
        if base_len == 0 || target_pixels == 0 || start_bin >= end_bin || start_bin >= base_len {
            return Vec::new();
        }
        let span = end_bin.min(base_len) - start_bin;
        let pixels = span.min(target_pixels);
        (0..pixels)
            .map(|px| {
                self.extrema_in_bins(
                    start_bin + px * span / pixels,
                    start_bin + (px + 1) * span / pixels,
                )
            })
            .collect()
    }

    /// Queries exact `[start_bin, end_bin)` base-bin extrema and stride-weighted quadratic RMS
    /// using the mip pyramid in O(log N) worst-case time.
    #[must_use]
    pub fn extrema_in_bins(&self, start_bin: usize, end_bin: usize) -> PeakSample {
        let base_len = self.base_len();
        if base_len == 0 || start_bin >= end_bin || start_bin >= base_len {
            return PeakSample::default();
        }
        let end = end_bin.min(base_len);
        let mut cur = start_bin;
        let mut min_v = i16::MAX;
        let mut max_v = i16::MIN;
        let mut weighted_sq = 0.0_f64;
        let mut total_weight = 0usize;

        while cur < end {
            let rem = end - cur;
            // Pick highest mip level aligned to `cur` whose stride fits inside `rem`.
            let max_aligned = if cur == 0 {
                (usize::BITS - 1) as usize
            } else {
                cur.trailing_zeros() as usize
            };
            let max_rem = (usize::BITS - 1 - rem.leading_zeros()) as usize;
            let lvl = max_aligned.min(max_rem).min(self.levels.len() - 1);
            let stride = 1usize << lvl;
            let idx = cur / stride;
            let (sample, step) = if idx < self.levels[lvl].len() {
                (self.levels[lvl][idx], stride)
            } else {
                (self.levels[0][cur], 1)
            };
            min_v = min_v.min(sample.min);
            max_v = max_v.max(sample.max);
            let r = f64::from(sample.rms);
            weighted_sq += (r * r) * (step as f64);
            total_weight += step;
            cur += step;
        }
        let rms = if total_weight > 0 {
            (weighted_sq / (total_weight as f64))
                .sqrt()
                .round()
                .clamp(0.0, 32768.0) as u16
        } else {
            0
        };
        PeakSample {
            min: min_v,
            max: max_v,
            rms,
        }
    }

    /// Samples normalized `([-1.0, 1.0], [-1.0, 1.0], [0.0, 1.0])` `(min, max, rms)` waveform
    /// columns continuously across `[start_norm, end_norm]` without integer-bin snapping.
    #[must_use]
    pub fn sample_continuous(
        &self,
        start_norm: f64,
        end_norm: f64,
        bar_count: usize,
    ) -> Vec<(f32, f32, f32)> {
        let base_len = self.base_len();
        if base_len == 0 || bar_count == 0 {
            return Vec::new();
        }
        let s_norm = start_norm.clamp(0.0, 1.0);
        let e_norm = end_norm.clamp(s_norm, 1.0);
        let span_norm = (e_norm - s_norm).max(1e-9);
        let total = base_len as f64;
        let base = &self.levels[0];

        let mut out = Vec::with_capacity(bar_count);
        for i in 0..bar_count {
            let f0 = (s_norm + (i as f64 / bar_count as f64) * span_norm) * total;
            let f1 = (s_norm + ((i + 1) as f64 / bar_count as f64) * span_norm) * total;
            if f1 - f0 >= 1.0 {
                let b0 = (f0.floor() as usize).min(base_len - 1);
                let b1 = (f1.ceil() as usize).clamp(b0 + 1, base_len);
                let p = self.extrema_in_bins(b0, b1);
                let mn = f32::from(p.min) / 32768.0;
                let mx = f32::from(p.max) / 32768.0;
                let rms = (f32::from(p.rms) / 32768.0).min(mn.abs().max(mx.abs()));
                out.push((mn, mx, rms));
            } else {
                // Zoomed past 1 base bin per screen column: smoothly interpolate adjacent bins.
                let fc = (0.5 * (f0 + f1) - 0.5).clamp(0.0, (base_len - 1) as f64);
                let idx0 = (fc.floor() as usize).min(base_len - 1);
                let idx1 = (idx0 + 1).min(base_len - 1);
                let t = (fc - idx0 as f64) as f32;
                let a = base[idx0];
                let b = base[idx1];
                let mn = (f32::from(a.min) * (1.0 - t) + f32::from(b.min) * t) / 32768.0;
                let mx = (f32::from(a.max) * (1.0 - t) + f32::from(b.max) * t) / 32768.0;
                let rms = ((f32::from(a.rms) * (1.0 - t) + f32::from(b.rms) * t) / 32768.0)
                    .min(mn.abs().max(mx.abs()));
                out.push((mn, mx, rms));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_min_max_extrema_across_zoom_levels() {
        let mut pyr = PeakPyramid::with_cap_bytes(DEFAULT_WAVEFORM_CAP_BYTES).unwrap();
        let mut base = vec![
            PeakSample {
                min: -10,
                max: 10,
                rms: 7,
            };
            1024
        ];
        base[317] = PeakSample {
            min: -30_000,
            max: 29_500,
            rms: 21_000,
        };
        let accepted = pyr.push_base_peaks(&base);
        assert_eq!(accepted, 1024);
        assert!(pyr.level_count() >= 10);

        // Zoomed out to 16 pixels: spike at bin 317 must never vanish.
        let summary = pyr.query_range(0, 1024, 16);
        assert_eq!(summary.len(), 16);
        assert!(summary.iter().any(|s| s.min == -30_000 && s.max == 29_500));

        // Zoomed in around bin 317 at 1:1.
        let detail = pyr.query_range(315, 320, 5);
        assert_eq!(detail.len(), 5);
        assert_eq!(
            detail[2],
            PeakSample {
                min: -30_000,
                max: 29_500,
                rms: 21_000,
            }
        );
    }

    #[test]
    fn query_range_keeps_unmerged_tail_bins_and_excludes_bins_before_odd_start() {
        let silence = PeakSample::from_pcm_bin(&[0]);
        let spike = PeakSample::from_pcm_bin(&[1000]);

        let mut tail = PeakPyramid::with_cap_bytes(DEFAULT_WAVEFORM_CAP_BYTES).unwrap();
        tail.push_base_peaks(&[silence, silence, spike]);
        let summary = tail.query_range(0, 3, 1);
        assert_eq!(summary.len(), 1);
        assert_eq!((summary[0].min, summary[0].max), (0, 1000));

        let mut head = PeakPyramid::with_cap_bytes(DEFAULT_WAVEFORM_CAP_BYTES).unwrap();
        head.push_base_peaks(&[spike, silence, silence]);
        let summary = head.query_range(1, 3, 1);
        assert_eq!(summary.len(), 1);
        assert_eq!((summary[0].min, summary[0].max), (0, 0));
    }

    #[test]
    fn enforces_strict_memory_cap() {
        let mut pyr = PeakPyramid::with_cap_bytes(32).unwrap();
        let batch = vec![
            PeakSample {
                min: -1,
                max: 1,
                rms: 1,
            };
            100
        ];
        let accepted = pyr.push_base_peaks(&batch);
        assert!(accepted < 100);
        assert!(pyr.used_bytes() <= 32);
    }

    #[test]
    fn pure_sine_and_impulse_yield_distinct_rms_below_peak_across_mip_levels() {
        let amp = 24_000.0_f64;
        let sine_pcm: Vec<i16> = (0..256)
            .map(|i| {
                let theta = (i as f64 / 256.0) * std::f64::consts::TAU;
                (theta.sin() * amp).round() as i16
            })
            .collect();
        let sine_bin = PeakSample::from_pcm_bin(&sine_pcm);
        let sine_peak = i32::from(sine_bin.max).max(i32::from(sine_bin.min).abs()) as f64;
        let sine_ratio = f64::from(sine_bin.rms) / sine_peak;
        assert!(
            f64::from(sine_bin.rms) < sine_peak,
            "pure sine RMS ({}) must be strictly below peak ({sine_peak})",
            sine_bin.rms
        );
        assert!(
            (sine_ratio - std::f64::consts::FRAC_1_SQRT_2).abs() < 0.02,
            "pure sine RMS/peak ratio should be ~0.707, got {sine_ratio:.4}"
        );

        let mut impulse_pcm = vec![0i16; 256];
        impulse_pcm[0] = amp as i16;
        let impulse_bin = PeakSample::from_pcm_bin(&impulse_pcm);
        let impulse_peak = f64::from(impulse_bin.max);
        let impulse_ratio = f64::from(impulse_bin.rms) / impulse_peak;
        assert!(
            f64::from(impulse_bin.rms) < impulse_peak,
            "impulse RMS ({}) must be strictly below peak ({impulse_peak})",
            impulse_bin.rms
        );
        assert!(
            impulse_ratio < 0.08,
            "single-sample impulse RMS/peak ratio should be ~0.0625, got {impulse_ratio:.4}"
        );
        assert!(
            impulse_bin.rms < sine_bin.rms / 8,
            "impulse RMS ({}) must stay far below sine RMS ({})",
            impulse_bin.rms,
            sine_bin.rms
        );

        let mut pyr = PeakPyramid::with_cap_bytes(DEFAULT_WAVEFORM_CAP_BYTES).unwrap();
        let mut bins = vec![sine_bin; 128];
        bins.extend(std::iter::repeat_n(impulse_bin, 128));
        assert_eq!(pyr.push_base_peaks(&bins), 256);

        let cols = pyr.sample_continuous(0.0, 1.0, 2);
        assert_eq!(cols.len(), 2);
        let (_, sine_mx, sine_rms) = cols[0];
        let (_, imp_mx, imp_rms) = cols[1];
        assert!(sine_rms < sine_mx);
        assert!(imp_rms < imp_mx);
        assert!(imp_rms < sine_rms * 0.2);

        let mixed = pyr.extrema_in_bins(64, 192);
        let expected_mixed_rms =
            (0.5 * (f64::from(sine_bin.rms).powi(2) + f64::from(impulse_bin.rms).powi(2))).sqrt();
        assert!(
            (f64::from(mixed.rms) - expected_mixed_rms).abs() <= 2.0,
            "weighted mixed RMS {} drifted from analytical {expected_mixed_rms:.2}",
            mixed.rms
        );
    }
}
