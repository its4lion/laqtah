//! Short save feedback tones.
//!
//! The success chime and the failure tone are synthesized here and played on a short-lived
//! worker thread. Saving never waits for audio: a missing device or an unavailable audio server
//! is reported once in the log and otherwise ignored.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig};
use std::{
    f64::consts::TAU,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

/// The fixed peak level of the tones. It is deliberately quiet: feedback, not an alarm.
pub(crate) const PEAK: f32 = 0.16;

/// The attack and release of every note, in seconds, so the tone never clicks.
const FADE_SECONDS: f64 = 0.006;

/// The success chime length, in seconds: two notes with a short breath between them.
const SUCCESS_SECONDS: f64 = 0.21;
/// The failure tone length, in seconds: one lower, descending note.
const FAILURE_SECONDS: f64 = 0.19;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tone {
    Success,
    Failure,
}

/// Renders one tone at the requested sample rate. Pure: no audio device is opened.
pub(crate) fn samples(tone: Tone, sample_rate: u32) -> Vec<f32> {
    let rate = f64::from(sample_rate.max(8_000));
    match tone {
        Tone::Success => {
            let mut buffer = vec![0.0; (rate * SUCCESS_SECONDS) as usize];
            // E5 then B5: a small rising interval that reads as success without being shrill.
            note(&mut buffer, rate, 0.0, 659.25, 0.085, PEAK);
            note(&mut buffer, rate, 0.105, 987.77, 0.105, PEAK);
            buffer
        }
        Tone::Failure => {
            let mut buffer = vec![0.0; (rate * FAILURE_SECONDS) as usize];
            // A lower falling interval, clearly distinct from the success pair.
            glide(&mut buffer, rate, 0.0, FAILURE_SECONDS, 311.13, 233.08, PEAK);
            buffer
        }
    }
}

/// Plays one tone in the background. Tests and `LAQTAH_TEST_MODE` are always silent.
pub(crate) fn play(tone: Tone) {
    if cfg!(test) || std::env::var_os("LAQTAH_TEST_MODE").is_some() {
        return;
    }
    let _ = std::thread::Builder::new().name("save-sound".into()).spawn(move || {
        if let Err(error) = play_blocking(tone) {
            report_once(&error);
        }
    });
}

fn play_blocking(tone: Tone) -> anyhow::Result<()> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| anyhow::anyhow!("no default audio output device"))?;
    let supported = device.default_output_config().map_err(|error| anyhow::anyhow!("{error}"))?;
    let sample_rate = supported.sample_rate();
    let channels = supported.channels().max(1) as usize;
    let data = Arc::new(samples(tone, sample_rate));
    let seconds = data.len() as f64 / f64::from(sample_rate);
    let stream = match supported.sample_format() {
        SampleFormat::F32 => output::<f32>(&device, supported.config(), channels, data.clone())?,
        SampleFormat::I16 => output::<i16>(&device, supported.config(), channels, data.clone())?,
        SampleFormat::U16 => output::<u16>(&device, supported.config(), channels, data.clone())?,
        SampleFormat::I32 => output::<i32>(&device, supported.config(), channels, data.clone())?,
        SampleFormat::F64 => output::<f64>(&device, supported.config(), channels, data.clone())?,
        other => anyhow::bail!("unsupported audio sample format {other:?}"),
    };
    stream.play().map_err(|error| anyhow::anyhow!("{error}"))?;
    // The callback fills its own device buffer; keeping the stream alive slightly past the
    // rendered length lets the final, faded samples reach the device.
    std::thread::sleep(Duration::from_secs_f64(seconds + 0.08));
    drop(stream);
    Ok(())
}

fn output<T>(
    device: &cpal::Device,
    config: StreamConfig,
    channels: usize,
    data: Arc<Vec<f32>>,
) -> anyhow::Result<cpal::Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let cursor = Arc::new(AtomicUsize::new(0));
    let stream = device
        .build_output_stream(
            config,
            move |output: &mut [T], _| {
                let mut at = cursor.load(Ordering::Relaxed);
                for frame in output.chunks_mut(channels) {
                    let value = data.get(at).copied().unwrap_or(0.0);
                    at = (at + 1).min(data.len());
                    let sample = T::from_sample(value);
                    for channel in frame {
                        *channel = sample;
                    }
                }
                cursor.store(at, Ordering::Relaxed);
            },
            |error| report_once(&anyhow::anyhow!("{error}")),
            None,
        )
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    Ok(stream)
}

fn report_once(error: &anyhow::Error) {
    static REPORTED: AtomicBool = AtomicBool::new(false);
    if !REPORTED.swap(true, Ordering::SeqCst) {
        eprintln!("Save sounds are unavailable; saves continue silently: {error:#}");
    }
}

fn note(
    buffer: &mut [f32],
    sample_rate: f64,
    start_seconds: f64,
    frequency: f64,
    duration: f64,
    amplitude: f32,
) {
    let first = (start_seconds * sample_rate) as usize;
    let count = (duration * sample_rate) as usize;
    for index in 0..count {
        let at = index as f64 / sample_rate;
        let envelope = fade(at, duration);
        let value = (TAU * frequency * at).sin() as f32 * amplitude * envelope;
        if let Some(sample) = buffer.get_mut(first + index) {
            *sample += value;
        }
    }
}

fn glide(
    buffer: &mut [f32],
    sample_rate: f64,
    start_seconds: f64,
    duration: f64,
    start_frequency: f64,
    end_frequency: f64,
    amplitude: f32,
) {
    let first = (start_seconds * sample_rate) as usize;
    let count = (duration * sample_rate) as usize;
    let mut phase = 0.0_f64;
    for index in 0..count {
        let at = index as f64 / sample_rate;
        let frequency =
            start_frequency + (end_frequency - start_frequency) * (at / duration).clamp(0.0, 1.0);
        phase += TAU * frequency / sample_rate;
        let value = phase.sin() as f32 * amplitude * fade(at, duration);
        if let Some(sample) = buffer.get_mut(first + index) {
            *sample += value;
        }
    }
}

/// A smooth attack and release; both ends of a tone reach exactly zero.
fn fade(at: f64, duration: f64) -> f32 {
    let attack = smoothstep((at / FADE_SECONDS).clamp(0.0, 1.0));
    let release = smoothstep(((duration - at) / FADE_SECONDS).clamp(0.0, 1.0));
    attack * release
}

fn smoothstep(value: f64) -> f32 {
    let value = value.clamp(0.0, 1.0);
    (value * value * (3.0 - 2.0 * value)) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_tones_are_short_quiet_and_click_free() {
        for (tone, duration) in [(Tone::Success, SUCCESS_SECONDS), (Tone::Failure, FAILURE_SECONDS)]
        {
            let samples = samples(tone, 48_000);
            let seconds = samples.len() as f64 / 48_000.0;
            assert!((0.15..=0.25).contains(&seconds), "{tone:?} is {seconds} s");
            assert!((seconds - duration).abs() < 0.002, "{tone:?} keeps its planned length");
            assert!(samples.iter().all(|sample| sample.is_finite()));
            let peak = samples.iter().fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
            assert!(peak > 0.01, "{tone:?} is audible");
            assert!(peak <= PEAK + 1e-4, "{tone:?} stays at the fixed moderate volume");
            assert!(samples[0].abs() < 1e-6, "{tone:?} starts at silence");
            assert!(
                samples.last().is_some_and(|sample| sample.abs() < 1e-4),
                "{tone:?} ends at silence"
            );
        }
    }

    #[test]
    fn the_failure_tone_is_lower_than_the_success_chime() {
        // A zero-crossing count is a cheap, sample-rate independent pitch proxy.
        let crossings = |samples: &[f32]| {
            samples.windows(2).filter(|pair| pair[0] <= 0.0 && pair[1] > 0.0).count()
        };
        let success = crossings(&samples(Tone::Success, 48_000));
        let failure = crossings(&samples(Tone::Failure, 48_000));
        assert!(failure * 2 < success, "failure {failure} stays clearly below success {success}");
    }

    #[test]
    fn the_chime_has_two_separated_notes() {
        let samples = samples(Tone::Success, 48_000);
        let head = 0..(48_000.0 * 0.095) as usize;
        let tail = (48_000.0 * 0.115) as usize..samples.len();
        let energy = |range: std::ops::Range<usize>| {
            samples[range].iter().map(|sample| sample * sample).sum::<f32>()
        };
        assert!(energy(head) > 0.05);
        assert!(energy(tail) > 0.05);
        assert!(
            samples[(48_000.0 * 0.098) as usize..(48_000.0 * 0.102) as usize]
                .iter()
                .all(|sample| sample.abs() < 1e-6)
        );
    }
}
