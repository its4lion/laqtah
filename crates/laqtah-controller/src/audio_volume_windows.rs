//! Windows per-source capture levels.
//!
//! The Linux backend changes PipeWire/PulseAudio node levels. Windows per-source gain is a
//! recording-side stage in `laqtah-engine`; this compatibility surface is deliberately a no-op
//! so the controller does not alter the user's system audio.

use laqtah_contract::{AudioVolume, CaptureSettings};

/// The original levels of everything this session changed. Windows changes none.
#[derive(Debug, Default)]
pub struct AppliedVolumes;

impl AppliedVolumes {
    pub fn apply(_settings: &CaptureSettings) -> Self {
        Self
    }

    pub fn apply_one(&mut self, _id: &str, percent: u8) {
        let _ = percent.min(AudioVolume::MAX_PERCENT);
    }

    pub fn restore(self) {}
}
