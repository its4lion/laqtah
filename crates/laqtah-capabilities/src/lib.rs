//! Discovery of what the capture engine can do on this machine.
//!
//! Sources are discovered generically: whatever the engine lists is offered, and the audio
//! kind is derived from the audio server so a microphone is never presented as a playback
//! device and the other way round.
//!
//! Linux discovers GSR/PipeWire; Windows discovers WGC targets and WASAPI endpoints. The
//! platform modules expose the same contract functions so callers do not branch.

use laqtah_contract::Quality;

/// The qualities the interface offers.
pub const QUALITIES: [Quality; 16] = [
    Quality { width: 640, height: 360, fps: 30 },
    Quality { width: 640, height: 360, fps: 60 },
    Quality { width: 854, height: 480, fps: 30 },
    Quality { width: 854, height: 480, fps: 60 },
    Quality { width: 1280, height: 720, fps: 30 },
    Quality { width: 1280, height: 720, fps: 60 },
    Quality { width: 1920, height: 1080, fps: 24 },
    Quality { width: 1920, height: 1080, fps: 30 },
    Quality { width: 1920, height: 1080, fps: 60 },
    Quality { width: 1920, height: 1080, fps: 120 },
    Quality { width: 1920, height: 1080, fps: 144 },
    Quality { width: 2560, height: 1440, fps: 30 },
    Quality { width: 2560, height: 1440, fps: 60 },
    Quality { width: 2560, height: 1440, fps: 120 },
    Quality { width: 3840, height: 2160, fps: 30 },
    Quality { width: 3840, height: 2160, fps: 60 },
];

/// Video bitrate presets the interface offers, in kbps.
pub const VIDEO_BITRATE_PRESETS_KBPS: [u32; 10] =
    [3_000, 5_000, 7_000, 10_000, 15_000, 20_000, 25_000, 30_000, 50_000, 100_000];

/// Replay durations the interface offers, in seconds.
pub const REPLAY_OPTIONS: [u32; 5] = [60, 120, 180, 300, 600];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_offered_qualities_cover_medal_style_resolutions_and_rates() {
        let pairs: Vec<_> =
            QUALITIES.iter().map(|quality| (quality.label(), quality.fps)).collect();
        assert_eq!(pairs.len(), 16);
        assert_eq!(
            pairs,
            [
                ("640x360@30".to_string(), 30),
                ("640x360@60".to_string(), 60),
                ("854x480@30".to_string(), 30),
                ("854x480@60".to_string(), 60),
                ("1280x720@30".to_string(), 30),
                ("1280x720@60".to_string(), 60),
                ("1920x1080@24".to_string(), 24),
                ("1920x1080@30".to_string(), 30),
                ("1920x1080@60".to_string(), 60),
                ("1920x1080@120".to_string(), 120),
                ("1920x1080@144".to_string(), 144),
                ("2560x1440@30".to_string(), 30),
                ("2560x1440@60".to_string(), 60),
                ("2560x1440@120".to_string(), 120),
                ("3840x2160@30".to_string(), 30),
                ("3840x2160@60".to_string(), 60),
            ]
        );
    }

    #[test]
    fn bitrate_presets_run_from_three_to_one_hundred_megabits() {
        assert_eq!(
            VIDEO_BITRATE_PRESETS_KBPS,
            [3_000, 5_000, 7_000, 10_000, 15_000, 20_000, 25_000, 30_000, 50_000, 100_000]
        );
        assert!(VIDEO_BITRATE_PRESETS_KBPS.windows(2).all(|pair| pair[0] < pair[1]));
    }
}

#[cfg(unix)]
mod linux;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use linux::*;
#[cfg(windows)]
pub use windows::*;
