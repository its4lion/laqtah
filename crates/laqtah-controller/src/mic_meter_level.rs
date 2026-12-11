//! Shared microphone-meter DSP.
//!
//! Both platform meters read their own PCM source and feed the same peak/RMS level and
//! attack/release smoothing, so a Linux `parec` stream and a Windows WASAPI stream produce
//! comparable numbers. This module has no platform or process dependency.

/// Silence below this amplitude reads as 0.
pub(crate) const LEVEL_FLOOR_DB: f32 = -60.0;

/// Parses little-endian signed 16-bit PCM, ignoring an incomplete trailing byte.
#[cfg(unix)]
pub(crate) fn samples_from_le<'samples>(
    raw: &[u8],
    samples: &'samples mut [i16],
) -> &'samples [i16] {
    let count = (raw.len() / 2).min(samples.len());
    for (sample, pair) in samples.iter_mut().zip(raw.as_chunks::<2>().0).take(count) {
        *sample = i16::from_le_bytes(*pair);
    }
    &samples[..count]
}

/// A combined peak and RMS amplitude in `0..=1`.
pub(crate) fn amplitude(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut peak = 0.0f32;
    let mut sum_squares = 0.0f64;
    for &sample in samples {
        let value = f32::from(sample) / 32768.0;
        peak = peak.max(value.abs());
        sum_squares += f64::from(value) * f64::from(value);
    }
    let rms = (sum_squares / samples.len() as f64).sqrt() as f32;
    (peak * 0.65 + rms * 0.35).clamp(0.0, 1.0)
}

/// Maps an amplitude to a meter value. -60 dBFS is 0 and full scale is 100.
pub(crate) fn level_for(amplitude: f32) -> f32 {
    if amplitude <= 0.0 {
        return 0.0;
    }
    let decibels = 20.0 * amplitude.min(1.0).log10();
    ((decibels - LEVEL_FLOOR_DB) / -LEVEL_FLOOR_DB * 100.0).clamp(0.0, 100.0)
}

/// Attack/release smoothing: peaks rise quickly and fall gently, like a physical meter.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct SmoothLevel {
    current: f32,
}

impl SmoothLevel {
    pub(crate) fn update(&mut self, samples: &[i16]) -> u8 {
        let target = level_for(amplitude(samples));
        let factor = if target > self.current { 0.65 } else { 0.12 };
        self.current += (target - self.current) * factor;
        self.current = self.current.clamp(0.0, 100.0);
        self.current.round() as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn little_endian_pcm_is_parsed_and_an_odd_tail_is_ignored() {
        let mut samples = [0i16; 8];
        let parsed = samples_from_le(&[0x00, 0x40, 0x00, 0xC0, 0xFF], &mut samples);
        assert_eq!(parsed, [16_384, -16_384]);
        assert!(samples_from_le(&[], &mut samples).is_empty());
    }

    #[test]
    fn the_level_combines_peak_and_rms_and_is_smoothed() {
        // A constant half-scale signal is -6 dBFS after peak/RMS, just below the top.
        let half = [16_384i16; 400];
        let mut meter = SmoothLevel::default();
        let first = meter.update(&half);
        assert!((45..=60).contains(&first), "first attack step: {first}");
        let mut value = first;
        for _ in 0..8 {
            value = meter.update(&half);
        }
        assert!(value > 85, "attack should approach the target: {value}");
        assert!(value <= 100);

        let after_silence = meter.update(&[0i16; 400]);
        assert!(after_silence < value, "release must fall");
        assert!(after_silence > 0, "release is gradual, not an instant jump");

        let full = [i16::MAX, i16::MIN].repeat(200);
        let mut hot = SmoothLevel::default();
        let mut top = 0;
        for _ in 0..30 {
            top = hot.update(&full);
        }
        assert_eq!(top, 100, "full scale is the top of the meter");
        assert_eq!(SmoothLevel::default().update(&[0i16; 400]), 0);
    }

    #[test]
    fn silence_and_tiny_signals_stay_at_the_bottom() {
        assert_eq!(level_for(0.0), 0.0);
        assert_eq!(level_for(0.0005), 0.0);
        assert!(level_for(1.0) >= 99.9);
    }
}
