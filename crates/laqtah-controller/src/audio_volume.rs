//! Per-source capture levels through the user's audio server.
//!
//! GSR has no per-source gain, so a capture level is applied to the PipeWire/PulseAudio node
//! that feeds the source and the original level is restored when the session ends. Every call is
//! best-effort: a missing `pactl`/`wpctl`, a vanished application stream or a refused command
//! must never stop a recording.
//!
//! Output devices are captured through their monitor source and the level is applied to that
//! source, so the speakers keep their volume. Application streams have no separate capture
//! volume; lowering one also lowers what the user hears from that app for the session. The level
//! is restored on stop in every case.

use laqtah_contract::{AudioVolume, CaptureSettings};
use laqtah_media::process::bounded_output;
use std::process::Command;

/// One audio-server control that a capture level can be applied to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    Sink(String),
    Source(String),
    SinkInput(u32),
    /// A WirePlumber node id or one of its `@DEFAULT_…@` aliases.
    Wpctl(String),
}

/// The original levels of everything this session changed, so stopping restores them.
#[derive(Debug, Default)]
pub struct AppliedVolumes {
    previous: Vec<(Target, u32)>,
    /// A compatibility mix is captured from the live sources, so app levels must be applied
    /// before the engine mixes them. Without a mix they are applied to the saved file instead.
    mix: bool,
}

impl AppliedVolumes {
    /// Applies every stored level for the selected sources before the engine starts.
    ///
    /// A source at 100% is left untouched, so a default level and a full slider never change the
    /// user's audio at all.
    pub fn apply(settings: &CaptureSettings) -> Self {
        let mut applied = Self { mix: settings.has_compatibility_mix(), ..Self::default() };
        for id in &settings.audio_source_ids {
            applied.apply_one(id, settings.audio_volume(id));
        }
        applied
    }

    /// Applies one source level live, while a session is running.
    ///
    /// The first change to a target remembers its pre-session level; later slider moves are
    /// measured against that same level rather than compounding.
    pub fn apply_one(&mut self, id: &str, percent: u8) {
        if !applies_live(id, self.mix) {
            return;
        }
        let percent = percent.min(AudioVolume::MAX_PERCENT);
        for (target, _) in resolve(id) {
            let index = self.previous.iter().position(|(known, _)| *known == target);
            if percent == 100 {
                // Back to the stored level: no reason to keep the target in the restore list.
                if let Some(index) = index {
                    let (target, previous) = self.previous.remove(index);
                    set_level(&target, previous);
                }
                continue;
            }
            let previous = match index {
                Some(index) => self.previous[index].1,
                None => {
                    let Some(previous) = get_level(&target) else { continue };
                    self.previous.push((target.clone(), previous));
                    previous
                }
            };
            set_level(&target, scaled_level(previous, percent));
        }
    }

    /// Puts every changed control back to the level it had before the session.
    pub fn restore(self) {
        for (target, percent) in self.previous {
            set_level(&target, percent);
        }
    }
}

/// An application level is applied live only when a compatibility mix needs it; without a mix
/// the saved track is levelled after the save so the app's playback is untouched.
fn applies_live(id: &str, mix: bool) -> bool {
    mix || !id.starts_with("app:")
}

/// A capture level is a percentage of the level the source had before recording started.
fn scaled_level(previous: u32, percent: u8) -> u32 {
    let percent = u32::from(percent.min(AudioVolume::MAX_PERCENT));
    (previous * percent / 100).min(150)
}

/// Finds the audio-server controls behind one source id, with their current levels.
fn resolve(id: &str) -> Vec<(Target, u32)> {
    match id {
        "default_output" => default_output_targets(),
        "default_input" => read_pactl(Target::Source("@DEFAULT_SOURCE@".into()))
            .or_else(|| read_wpctl("@DEFAULT_AUDIO_SOURCE@"))
            .into_iter()
            .collect(),
        _ if id.starts_with("app:") => {
            let label = id.strip_prefix("app:").unwrap_or(id);
            matching_sink_inputs(label)
                .into_iter()
                .filter_map(|index| {
                    let target = Target::SinkInput(index);
                    get_level(&target).map(|level| (target, level))
                })
                .collect()
        }
        _ if id.ends_with(".monitor") => {
            read_pactl(Target::Source(id.to_string())).into_iter().collect()
        }
        _ => {
            // An output device is captured through its monitor; applying the level to the
            // monitor source keeps the physical output untouched. Inputs fall through to the
            // source itself, and an older server that only exposes the sink still works.
            if let Some(entry) = read_pactl(Target::Source(format!("{id}.monitor"))) {
                return vec![entry];
            }
            read_pactl(Target::Source(id.to_string()))
                .or_else(|| read_pactl(Target::Sink(id.to_string())))
                .or_else(|| id.parse::<u32>().ok().and_then(|_| read_wpctl(id)))
                .into_iter()
                .collect()
        }
    }
}

/// The default output is captured through its monitor source, so the level stays recording-only.
fn default_output_targets() -> Vec<(Target, u32)> {
    if let Some(sink) = pactl(&["get-default-sink"]).map(|name| name.trim().to_string())
        && !sink.is_empty()
        && let Some(entry) = read_pactl(Target::Source(format!("{sink}.monitor")))
    {
        return vec![entry];
    }
    read_pactl(Target::Sink("@DEFAULT_SINK@".into()))
        .or_else(|| read_wpctl("@DEFAULT_AUDIO_SINK@"))
        .into_iter()
        .collect()
}

fn read_pactl(target: Target) -> Option<(Target, u32)> {
    let level = get_level(&target)?;
    Some((target, level))
}

fn read_wpctl(id: &str) -> Option<(Target, u32)> {
    let target = Target::Wpctl(id.to_string());
    let level = get_level(&target)?;
    Some((target, level))
}

fn get_level(target: &Target) -> Option<u32> {
    match target {
        Target::Sink(name) => first_percent(&pactl(&["get-sink-volume", name])?),
        Target::Source(name) => first_percent(&pactl(&["get-source-volume", name])?),
        Target::SinkInput(index) => {
            let output = pactl(&["list", "sink-inputs"])?;
            sink_input_percent(&output, *index)
        }
        Target::Wpctl(id) => {
            let output = helper("wpctl", &["get-volume", id])?;
            output
                .split_whitespace()
                .find_map(|token| token.parse::<f32>().ok())
                .map(|volume| (volume * 100.0).round().clamp(0.0, 150.0) as u32)
        }
    }
}

fn set_level(target: &Target, percent: u32) {
    let percent = percent.min(150);
    match target {
        Target::Sink(name) => {
            pactl(&["set-sink-volume", name, &format!("{percent}%")]);
        }
        Target::Source(name) => {
            pactl(&["set-source-volume", name, &format!("{percent}%")]);
        }
        Target::SinkInput(index) => {
            pactl(&["set-sink-input-volume", &index.to_string(), &format!("{percent}%")]);
        }
        Target::Wpctl(id) => {
            helper("wpctl", &["set-volume", id, &format!("{:.3}", percent as f32 / 100.0)]);
        }
    }
}

/// The index of every playback stream that belongs to one application label.
fn matching_sink_inputs(label: &str) -> Vec<u32> {
    let Some(output) = pactl(&["list", "sink-inputs"]) else { return Vec::new() };
    let wanted = label.trim().to_lowercase();
    if wanted.is_empty() {
        return Vec::new();
    }
    output
        .split("Sink Input #")
        .skip(1)
        .filter_map(|block| {
            let (head, body) = block.split_once('\n')?;
            let index = head.trim().parse::<u32>().ok()?;
            let matches = ["application.name", "application.process.binary", "media.name"]
                .into_iter()
                .filter_map(|key| property(body, key))
                .any(|name| name.trim().eq_ignore_ascii_case(&wanted));
            matches.then_some(index)
        })
        .collect()
}

/// Reads a quoted `pactl list` property from one stream block.
fn property<'text>(block: &'text str, key: &str) -> Option<&'text str> {
    block.lines().find_map(|line| {
        let line = line.trim();
        let value = line.strip_prefix(key)?.strip_prefix('=')?.trim();
        value.strip_prefix('"')?.strip_suffix('"')
    })
}

fn first_percent(output: &str) -> Option<u32> {
    output.split_whitespace().find_map(|token| token.strip_suffix('%')?.parse::<u32>().ok())
}

/// The volume of one `pactl list sink-inputs` block, found by its index.
fn sink_input_percent(output: &str, index: u32) -> Option<u32> {
    output.split("Sink Input #").skip(1).find_map(|block| {
        let (head, _) = block.split_once('\n')?;
        (head.trim().parse::<u32>().ok()? == index).then(|| first_percent(block)).flatten()
    })
}

fn pactl(args: &[&str]) -> Option<String> {
    helper("pactl", args)
}

fn helper(binary: &str, args: &[&str]) -> Option<String> {
    let output = bounded_output(Command::new(binary).args(args)).ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_levels_are_deferred_unless_a_compatibility_mix_needs_them_live() {
        assert!(applies_live("default_output", false));
        assert!(applies_live("default_input", false));
        assert!(!applies_live("app:Zen", false));
        assert!(applies_live("app:Zen", true));
    }

    #[test]
    fn the_capture_level_scales_the_original_level_instead_of_compounding() {
        assert_eq!(scaled_level(80, 100), 80);
        assert_eq!(scaled_level(80, 50), 40);
        assert_eq!(scaled_level(80, 150), 120);
        assert_eq!(scaled_level(0, 150), 0);
    }

    #[test]
    fn extreme_levels_never_exceed_the_audio_server_ceiling() {
        assert_eq!(scaled_level(120, 150), 150);
        assert_eq!(scaled_level(80, 255), 120);
    }

    #[test]
    fn a_sink_input_finds_its_own_volume_in_the_server_listing() {
        let listing = "\
Sink Input #41
\tVolume: front-left: 32768 /  50% / -18.06 dB,   front-right: 32768 /  50% / -18.06 dB
Sink Input #42
\tVolume: front-left: 65536 / 100% / 0.00 dB
";
        assert_eq!(sink_input_percent(listing, 41), Some(50));
        assert_eq!(sink_input_percent(listing, 42), Some(100));
        assert_eq!(sink_input_percent(listing, 7), None);
        assert_eq!(first_percent("\tVolume: front-left: 49152 /  75% / -6.02 dB"), Some(75));
    }
}
