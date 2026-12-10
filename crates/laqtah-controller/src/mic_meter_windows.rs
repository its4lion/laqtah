//! Windows microphone metering is not implemented for this batch.
//!
//! WASAPI is only scaffolded for capture, so opening it for a settings meter would claim support
//! the build does not have. The option stays persisted and the save pipeline simply skips the
//! mono downmix until the Windows capture path can apply it.

/// The interface-facing answer for every meter poll on Windows.
pub struct MicMeter;

impl MicMeter {
    pub fn new() -> Self {
        Self
    }

    /// Returns a zero level with the reason, without opening WASAPI.
    pub fn poll(&self, _id: &str) -> (u8, Option<String>) {
        (0, Some("Microphone level testing is not available on Windows yet.".into()))
    }

    /// Nothing to stop: no audio device was opened.
    pub fn pause(&self) {}

    /// Nothing to stop: no audio device was opened.
    pub fn shutdown(&self) {}
}

impl Default for MicMeter {
    fn default() -> Self {
        Self::new()
    }
}
