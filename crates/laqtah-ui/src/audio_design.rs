//! Three structurally different Audio settings pages, built around the two Medal.tv patterns:
//! a recording-audio card with a mode selector and source faders, and a separate-audio-tracks
//! row with a switch.
//!
//! The controller contract has no recording-mode or separate-tracks flag. The mode is UI state
//! (`State::audio_mode`) that rewrites the explicit source selection when the user switches:
//! "All PC audio" keeps only the default output plus microphones, "Devices" keeps device/monitor
//! plus microphones, and "Apps" keeps application plus microphone sources. The loaded selection
//! derives the initial mode. The separate-tracks switch is the inverse of the contract's
//! combined-track flag: on means no combined track, off adds one.
//!
//! `LAQTAH_AUDIO_VARIANT` picks a layout at render time (default: 1).

use crate::state::{AudioMode, State, duration_label};
use laqtah_contract::AudioSourceKind::{self, *};
use laqtah_contract::{Capabilities, CaptureSettings, RecordingChange};
use rune::tok;
use rune::{El, TextStyle, col, el, icon, row, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Checkbox, DescriptionList, IconButton,
    IconButtonVariant, Kit, Progress, SegmentedControl, Select, SelectAppearance, Slider, Switch,
};
use rune_theme_opencode::icons;

const CARD_TITLE: TextStyle = TextStyle::new(17.0, 650.0);
const TITLE: TextStyle = TextStyle::new(15.0, 600.0);

const MODE_LABELS: [&str; 3] = ["All PC audio", "Devices", "Apps"];

#[derive(Clone, Copy)]
struct Group {
    title: &'static str,
    icon: &'static rune::Icon,
    kinds: &'static [AudioSourceKind],
}

const GROUPS: [Group; 4] = [
    Group { title: "System audio", icon: &icons::WAVEFORM, kinds: &[DefaultOutput, OutputMonitor] },
    Group { title: "Microphones", icon: &icons::OUTLINE_WAVE_AUDIO, kinds: &[DefaultInput, Input] },
    Group { title: "Applications", icon: &icons::WORKSPACE, kinds: &[Application] },
    Group { title: "Other sources", icon: &icons::OUTLINE_DOTS, kinds: &[Output, Unknown] },
];

#[derive(Clone)]
struct Source {
    id: String,
    label: String,
    kind: AudioSourceKind,
    group: usize,
    percent: u8,
    selected: bool,
}

fn group_of(kind: AudioSourceKind) -> usize {
    GROUPS.iter().position(|group| group.kinds.contains(&kind)).unwrap_or(3)
}

fn is_microphone(kind: AudioSourceKind) -> bool {
    matches!(kind, DefaultInput | Input)
}

fn source_icon(kind: AudioSourceKind) -> &'static rune::Icon {
    match kind {
        DefaultOutput | OutputMonitor | Output => &icons::WAVEFORM,
        DefaultInput | Input => &icons::OUTLINE_WAVE_AUDIO,
        Application => &icons::WORKSPACE,
        Unknown => &icons::OUTLINE_DOTS,
    }
}

fn collect_sources(caps: &Capabilities, capture: &CaptureSettings) -> Vec<Source> {
    let mut sources = Vec::new();
    for id in &capture.audio_source_ids {
        let (label, kind) = caps.audio_sources.iter().find(|source| source.id == *id).map_or_else(
            || (format!("{id} (unavailable)"), Unknown),
            |source| (source.label.clone(), source.kind),
        );
        sources.push(Source {
            id: id.clone(),
            label,
            kind,
            group: group_of(kind),
            percent: capture.audio_volume(id).min(laqtah_contract::AudioVolume::MAX_PERCENT),
            selected: true,
        });
    }
    for source in &caps.audio_sources {
        if capture.audio_source_ids.contains(&source.id) {
            continue;
        }
        sources.push(Source {
            id: source.id.clone(),
            label: source.label.clone(),
            kind: source.kind,
            group: group_of(source.kind),
            percent: capture
                .audio_volume(&source.id)
                .min(laqtah_contract::AudioVolume::MAX_PERCENT),
            selected: false,
        });
    }
    sources
}

fn selected_sources(sources: &[Source]) -> Vec<&Source> {
    sources.iter().filter(|source| source.selected).collect()
}

fn available_sources(sources: &[Source]) -> Vec<&Source> {
    sources.iter().filter(|source| !source.selected).collect()
}

fn source_checkbox(
    kit: &Kit,
    source: &Source,
    show_label: bool,
    disabled: bool,
    locked: bool,
) -> El {
    let id = source.id.clone();
    let enabled = source.selected;
    let kind = source.kind;
    let label = source.label.clone();
    let mut checkbox = Checkbox::new(source.selected)
        .label(label)
        .disabled(disabled || locked)
        .on_toggle(move |s: &mut State| {
            s.toggle_audio_source(id.clone(), !enabled, kind);
        });
    if !show_label {
        checkbox = checkbox.hide_label();
    }
    checkbox.build(kit).key(format!("settings-audio-{}", source.id))
}

fn volume_slider(kit: &Kit, source: &Source, disabled: bool, width: Option<f32>) -> El {
    let id = source.id.clone();
    let percent = source.percent;
    let label = source.label.clone();
    let mut slider = Slider::new(format!("settings-audio-volume-{id}"), f32::from(percent))
        .range(0.0..=f32::from(laqtah_contract::AudioVolume::MAX_PERCENT))
        .step(1.0)
        .keyboard_step(5.0)
        .label(format!("{label} volume"))
        .hide_label()
        .value_text(format!("{percent}%"))
        .disabled(!source.selected || disabled)
        .on_change(move |s: &mut State, value, done| {
            if done {
                s.change_audio_volume(
                    id.clone(),
                    value.round().clamp(0.0, f32::from(laqtah_contract::AudioVolume::MAX_PERCENT))
                        as u8,
                );
            }
        });
    slider = match width {
        Some(width) => slider.width(width),
        None => slider.fill(),
    };
    slider.build(kit)
}

fn percent_text(t: &tok::Theme, percent: u8, dim: bool) -> El {
    text(format!("{percent}%"))
        .font(TextStyle::new(12.0, 550.0))
        .color(if dim { t.text_secondary.alpha(0.6) } else { t.text_secondary })
        .w(42.0)
        .justify_end()
}

fn icon_tile(kit: &Kit, glyph: &'static rune::Icon, size: f32, tint: rune::Color) -> El {
    el().size(size, size)
        .radius(kit.radius.md)
        .fill(kit.c.layer_03)
        .center()
        .child(icon(glyph, size * 0.55).color(tint).a11y_hidden())
        .a11y_hidden()
}

fn mode_from_label(label: &str) -> AudioMode {
    if label.eq_ignore_ascii_case("all pc audio")
        || label.eq_ignore_ascii_case("all desktop")
        || label.eq_ignore_ascii_case("desktop")
    {
        AudioMode::AllPcAudio
    } else if label.eq_ignore_ascii_case("devices") {
        AudioMode::Devices
    } else {
        AudioMode::Apps
    }
}

fn mode_index(labels: &[&str], mode: AudioMode) -> usize {
    labels.iter().position(|label| mode_from_label(label) == mode).unwrap_or(0)
}

/// The dropdown shape used by V1's "Recording mode" control.
fn mode_select(
    kit: &Kit,
    mode: AudioMode,
    open: bool,
    disabled: bool,
    locked: bool,
    overlays: &mut Vec<El>,
) -> El {
    const KEY: &str = "settings-audio-mode";
    let select = Select::new(KEY, &MODE_LABELS)
        .appearance(SelectAppearance::Field)
        .width(176.0)
        .label("Recording mode")
        .current(Some(mode.label()))
        .disabled(disabled || locked)
        .open(open)
        .on_toggle(|s: &mut State| {
            s.settings_menu = (s.settings_menu.as_deref() != Some(KEY)).then(|| KEY.to_string());
        })
        .on_close(|s: &mut State| s.settings_menu = None)
        .on_choose(|s: &mut State, choice, _| {
            s.settings_menu = None;
            s.set_audio_mode(mode_from_label(choice));
        })
        .build(kit, overlays);
    el().key(KEY).child(select)
}

/// The segmented shape used by V2's summary and V3's first step.
fn mode_segmented(
    kit: &Kit,
    labels: &[&'static str],
    mode: AudioMode,
    disabled: bool,
    locked: bool,
) -> El {
    let mut control = SegmentedControl::new(labels, Some(mode_index(labels, mode)))
        .label("Recording mode")
        .fit()
        .on_pick({
            let labels = labels.to_vec();
            move |s: &mut State, index, _| {
                s.set_audio_mode(mode_from_label(labels[index]));
            }
        });
    if disabled || locked {
        for index in 0..labels.len() {
            control = control.segment_state(index, rune_kit::State::Disabled);
        }
    }
    control.build(kit).key("settings-audio-mode")
}

/// "Separate audio tracks" is the inverse of the contract's combined-track flag
/// (`CaptureSettings::audio_mix_first`), which is the only output-shape option the controller
/// stores. The switch's current value is the *new* combined value: turning separate tracks off
/// (`separate == false`) adds the combined track, turning it on removes it.
fn separate_tracks_switch(
    kit: &Kit,
    capture: &CaptureSettings,
    disabled: bool,
    locked: bool,
) -> El {
    let separate = !capture.audio_mix_first;
    Switch::new(separate)
        .standard()
        .label("Separate audio tracks")
        .hide_label()
        .disabled(disabled || locked)
        .on_toggle(move |s: &mut State| {
            s.change_recording(RecordingChange::CompatibilityMix(separate));
        })
        .build(kit)
        .key("settings-compatibility-mix")
}

fn mode_description(mode: AudioMode) -> &'static str {
    match mode {
        AudioMode::AllPcAudio => {
            "Captures everything playing on your PC — your game, Discord, Spotify and browsers."
        }
        AudioMode::Devices => {
            "Only system and device sources are shown. Each selected device becomes its own track."
        }
        AudioMode::Apps => {
            "Only application sources are shown. Each selected app becomes its own track."
        }
    }
}

fn track_audio_megabytes(capture: &CaptureSettings) -> f64 {
    f64::from(capture.audio_bitrate_kbps)
        * capture.audio_track_count() as f64
        * f64::from(capture.replay_seconds)
        / 8000.0
}

fn source_count_badge(kit: &Kit, count: usize, singular: &str, plural: &str) -> El {
    Badge::new(format!("{count} {}", if count == 1 { singular } else { plural }))
        .variant(BadgeVariant::Subtle)
        .mono()
        .build(kit)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn audio_settings_variant(
    index: u8,
    t: &tok::Theme,
    kit: &Kit,
    caps: &Capabilities,
    capture: &CaptureSettings,
    mode: AudioMode,
    mode_menu_open: bool,
    mic_menu_open: bool,
    sources_expanded: bool,
    mic_level: u8,
    mic_level_reason: Option<&str>,
    disabled: bool,
    locked: bool,
    overlays: &mut Vec<El>,
) -> El {
    let sources = collect_sources(caps, capture);
    match index {
        2 => two_pane_mixer(t, kit, capture, &sources, mode, sources_expanded, disabled, locked),
        3 => step_cards(t, kit, capture, &sources, mode, disabled, locked),
        _ => medal_card(
            t,
            kit,
            caps,
            capture,
            &sources,
            mode,
            mode_menu_open,
            mic_menu_open,
            mic_level,
            mic_level_reason,
            disabled,
            locked,
            overlays,
        ),
    }
}

// ------------------------------------------------------------------ 1: Medal-like card

fn is_device_source(kind: AudioSourceKind) -> bool {
    matches!(kind, DefaultOutput | OutputMonitor | Output)
}

fn is_app_source(kind: AudioSourceKind) -> bool {
    kind == Application
}

/// V2/V3 show every source in All PC audio, and only the matching kind in the other modes.
/// V1 uses its own body builder because All PC audio intentionally has no source list there.
fn source_in_mode(kind: AudioSourceKind, mode: AudioMode) -> bool {
    match mode {
        AudioMode::AllPcAudio => true,
        AudioMode::Devices => is_device_source(kind),
        AudioMode::Apps => is_app_source(kind),
    }
}

#[allow(clippy::too_many_arguments)]
fn medal_card(
    t: &tok::Theme,
    kit: &Kit,
    caps: &Capabilities,
    capture: &CaptureSettings,
    sources: &[Source],
    mode: AudioMode,
    mode_menu_open: bool,
    mic_menu_open: bool,
    mic_level: u8,
    mic_level_reason: Option<&str>,
    disabled: bool,
    locked: bool,
    overlays: &mut Vec<El>,
) -> El {
    let mut scoped: Vec<Source> = sources
        .iter()
        .filter(|source| match mode {
            AudioMode::AllPcAudio => false,
            AudioMode::Devices => is_device_source(source.kind),
            AudioMode::Apps => is_app_source(source.kind),
        })
        .cloned()
        .collect();
    scoped.sort_by_key(|source| !source.selected);
    let selected = scoped.iter().filter(|source| source.selected).count();
    let total = scoped.len();
    let summary = match mode {
        AudioMode::AllPcAudio => {
            "System audio and the microphone are controlled separately.".to_owned()
        }
        AudioMode::Devices => format!("{selected} of {total} device sources selected."),
        AudioMode::Apps => format!("{selected} of {total} apps selected."),
    };

    let header = row()
        .w_full()
        .gap(16.0)
        .items_start()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(text("Recording audio").font(CARD_TITLE).color(t.text))
                .child(text(summary).font(kit.ty.small).color(t.text_secondary).wrap()),
        )
        .child(
            row().gap(8.0).items_end().child(
                col()
                    .gap(4.0)
                    .items_end()
                    .child(text("Recording mode").font(kit.ty.small).color(t.text_secondary))
                    .child(mode_select(kit, mode, mode_menu_open, disabled, locked, overlays)),
            ),
        );

    let body = match mode {
        AudioMode::AllPcAudio => all_pc_audio_body(t, kit, sources, disabled, locked),
        AudioMode::Devices => {
            if scoped.is_empty() {
                empty_mode_body(
                    t,
                    kit,
                    "No device audio sources detected.",
                    "settings-audio-devices-empty",
                )
            } else {
                let mut rows = col().w_full().gap(0.0);
                for (index, source) in scoped.iter().enumerate() {
                    if index > 0 {
                        rows = rows.child(el().h(1.0).w_full().fill(t.separator).a11y_hidden());
                    }
                    rows = rows.child(medal_row(t, kit, source, disabled, locked));
                }
                rows
            }
        }
        AudioMode::Apps => {
            if scoped.is_empty() {
                apps_empty_state(t, kit, disabled, locked)
            } else {
                let mut rows = col().w_full().gap(0.0);
                for (index, source) in scoped.iter().enumerate() {
                    if index > 0 {
                        rows = rows.child(el().h(1.0).w_full().fill(t.separator).a11y_hidden());
                    }
                    rows = rows.child(app_row(t, kit, source, disabled, locked));
                }
                rows
            }
        }
    };

    let mut card = col()
        .w_full()
        .padding(18.0)
        .gap(12.0)
        .fill(t.card)
        .radius(kit.radius.lg)
        .border(1.0, t.card_border)
        .child(header)
        .child(el().h(1.0).w_full().fill(t.separator).a11y_hidden())
        .child(body);
    if mode != AudioMode::AllPcAudio {
        card = card.child(
            row()
                .w_full()
                .gap(7.0)
                .center_y()
                .child(icon(&icons::INFO, 14.0).color(t.text_secondary).a11y_hidden())
                .child(
                    text("Additional apps will appear here when they start playing audio.")
                        .font(kit.ty.small)
                        .color(t.text_secondary)
                        .wrap(),
                )
                .key("settings-audio-hint"),
        );
    }

    card = card
        .child(el().h(1.0).w_full().fill(t.separator).a11y_hidden())
        .child(separate_tracks_card(t, kit, capture, disabled, locked));

    col().w_full().gap(12.0).child(card).child(microphone_card(
        t,
        kit,
        caps,
        capture,
        mic_menu_open,
        mic_level,
        mic_level_reason,
        disabled,
        locked,
        overlays,
    ))
}

fn all_pc_audio_body(
    t: &tok::Theme,
    kit: &Kit,
    sources: &[Source],
    disabled: bool,
    locked: bool,
) -> El {
    let default = sources.iter().find(|source| source.kind == DefaultOutput);
    let selected = default.is_some_and(|source| source.selected);
    let mut confirmation = row()
        .w_full()
        .padding(12.0)
        .gap(12.0)
        .center_y()
        .fill(kit.c.layer_02)
        .radius(kit.radius.md)
        .border(1.0, t.card_border)
        .key("settings-audio-use-default-output")
        .child(
            icon(&icons::MONITOR, 18.0)
                .color(if selected { t.text } else { t.text_secondary })
                .a11y_hidden(),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text("Use default output").font(kit.ty.ui_medium).color(t.text))
                .child(
                    text(if selected {
                        "Laqtah records the system output as its own track."
                    } else {
                        "The default output is not selected yet."
                    })
                    .font(kit.ty.small)
                    .color(t.text_secondary)
                    .wrap(),
                ),
        );
    confirmation = match default {
        Some(_) if selected => {
            confirmation.child(Badge::new("Selected").variant(BadgeVariant::Subtle).build(kit))
        }
        Some(source) => {
            let id = source.id.clone();
            confirmation.child(
                Button::new("Use default output")
                    .variant(ButtonVariant::Outline)
                    .disabled(disabled || locked)
                    .on_press(move |s: &mut State| {
                        s.toggle_audio_source(id.clone(), true, DefaultOutput);
                    })
                    .build(kit)
                    .key("settings-audio-use-default-output-button"),
            )
        }
        None => {
            confirmation.child(Badge::new("Not detected").variant(BadgeVariant::Warning).build(kit))
        }
    };
    col()
        .w_full()
        .gap(12.0)
        .child(
            text("System output is captured; the microphone follows its own card.")
                .font(kit.ty.ui)
                .color(t.text)
                .wrap()
                .key("settings-audio-all-summary"),
        )
        .child(confirmation)
}

fn empty_mode_body(t: &tok::Theme, kit: &Kit, message: &str, key: &'static str) -> El {
    row()
        .w_full()
        .padding(8.0)
        .gap(8.0)
        .center_y()
        .key(key)
        .child(icon(&icons::INFO, 15.0).color(t.text_secondary).a11y_hidden())
        .child(text(message).font(kit.ty.small).color(t.text_secondary).wrap())
}

fn apps_empty_state(t: &tok::Theme, kit: &Kit, disabled: bool, locked: bool) -> El {
    col()
        .w_full()
        .padding(8.0)
        .gap(10.0)
        .key("settings-audio-apps-empty")
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(icon(&icons::INFO, 15.0).color(t.text_secondary).a11y_hidden())
                .child(
                    text("No application audio detected. Switch to Devices or All PC audio.")
                        .font(kit.ty.ui)
                        .color(t.text)
                        .wrap(),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    Button::new("Devices")
                        .variant(ButtonVariant::Outline)
                        .disabled(disabled || locked)
                        .on_press(|s: &mut State| s.set_audio_mode(AudioMode::Devices))
                        .build(kit)
                        .key("settings-audio-empty-devices"),
                )
                .child(
                    Button::new("All PC audio")
                        .variant(ButtonVariant::Outline)
                        .disabled(disabled || locked)
                        .on_press(|s: &mut State| s.set_audio_mode(AudioMode::AllPcAudio))
                        .build(kit)
                        .key("settings-audio-empty-all-pc"),
                ),
        )
}

// Deferred on purpose: real desktop-entry icons need a validated icon id or path in the capture
// contract. Today an application source is an audio-server label (`app:Firefox`), not a
// desktop-entry basename, and `AudioSource` exposes only id/label/kind. Guessing an icon from the
// label would show the wrong artwork for some applications, so every app keeps this generic
// window glyph until discovery can provide a validated icon identity.
fn app_icon(kit: &Kit, source: &Source) -> El {
    el().key(format!("settings-audio-app-icon-{}", source.id))
        .size(30.0, 30.0)
        .radius(kit.radius.md)
        .fill(kit.c.layer_03)
        .center()
        .opacity(if source.selected { 1.0 } else { 0.62 })
        .child(
            icon(&icons::WORKSPACE, 17.0)
                .color(if source.selected { kit.c.text_base } else { kit.c.text_muted })
                .a11y_hidden(),
        )
        .a11y_hidden()
}

fn app_row(t: &tok::Theme, kit: &Kit, source: &Source, disabled: bool, locked: bool) -> El {
    let dim = !source.selected;
    row()
        .w_full()
        .min_h(58.0)
        .px(2.0)
        .py(8.0)
        .gap(12.0)
        .center_y()
        .child(source_checkbox(kit, source, false, disabled, locked))
        .child(app_icon(kit, source))
        .child(
            text(&source.label)
                .font(kit.ty.ui)
                .color(if dim { t.text_secondary.alpha(0.72) } else { t.text })
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
        )
        .child(volume_slider(kit, source, disabled, Some(176.0)).opacity(if dim {
            0.5
        } else {
            1.0
        }))
        .child(percent_text(t, source.percent, dim))
}

#[allow(clippy::too_many_arguments)]
fn microphone_card(
    t: &tok::Theme,
    kit: &Kit,
    caps: &Capabilities,
    capture: &CaptureSettings,
    menu_open: bool,
    mic_level: u8,
    mic_level_reason: Option<&str>,
    disabled: bool,
    locked: bool,
    overlays: &mut Vec<El>,
) -> El {
    const MENU_KEY: &str = "settings-audio-microphone";
    let microphones: Vec<&laqtah_contract::AudioSource> =
        caps.audio_sources.iter().filter(|source| is_microphone(source.kind)).collect();
    let chosen = microphones
        .iter()
        .find(|source| capture.audio_source_ids.contains(&source.id))
        .copied()
        .or_else(|| microphones.iter().find(|source| source.kind == DefaultInput).copied())
        .or_else(|| microphones.first().copied());
    let enabled = chosen.is_some_and(|source| capture.audio_source_ids.contains(&source.id));

    let mut card = col()
        .w_full()
        .padding(18.0)
        .gap(12.0)
        .fill(t.card)
        .radius(kit.radius.lg)
        .border(1.0, t.card_border)
        .key("settings-audio-microphone-card");

    let mut header = row().w_full().gap(16.0).items_start().child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(3.0)
            .child(text("Microphone").font(CARD_TITLE).color(t.text))
            .child(
                text("One microphone, recorded on its own track.")
                    .font(kit.ty.small)
                    .color(t.text_secondary)
                    .wrap(),
            ),
    );
    if let Some(chosen) = chosen {
        let source_id = chosen.id.clone();
        header = header.child(
            col()
                .gap(4.0)
                .items_end()
                .child(text("Record microphone").font(kit.ty.small).color(t.text_secondary))
                .child(
                    Switch::new(enabled)
                        .standard()
                        .label("Record microphone")
                        .hide_label()
                        .disabled(disabled || locked)
                        .on_toggle(move |s: &mut State| s.set_microphone_enabled(!enabled))
                        .build(kit)
                        .key(format!("settings-audio-{source_id}")),
                ),
        );
    }
    card = card.child(header);

    let Some(chosen) = chosen else {
        return card.child(
            row()
                .w_full()
                .padding(8.0)
                .gap(8.0)
                .center_y()
                .child(icon(&icons::OUTLINE_WAVE_AUDIO, 16.0).color(t.text_secondary).a11y_hidden())
                .child(
                    text("No microphone detected. Connect one and refresh the environment.")
                        .font(kit.ty.small)
                        .color(t.text_secondary)
                        .wrap(),
                ),
        );
    };

    let mic_source = Source {
        id: chosen.id.clone(),
        label: chosen.label.clone(),
        kind: chosen.kind,
        group: group_of(chosen.kind),
        percent: capture.audio_volume(&chosen.id).min(laqtah_contract::AudioVolume::MAX_PERCENT),
        selected: enabled,
    };
    let labels: Vec<String> = microphones.iter().map(|source| source.label.clone()).collect();
    let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let options: Vec<(String, String)> =
        microphones.iter().map(|source| (source.label.clone(), source.id.clone())).collect();
    let current_label = chosen.label.clone();
    let select = Select::new(MENU_KEY, &label_refs)
        .appearance(SelectAppearance::Field)
        .width(260.0)
        .label("Microphone device")
        .current(Some(current_label.as_str()))
        .placeholder("No microphone")
        .disabled(disabled || locked)
        .open(menu_open)
        .on_toggle(|s: &mut State| {
            s.settings_menu =
                (s.settings_menu.as_deref() != Some(MENU_KEY)).then(|| MENU_KEY.to_string());
        })
        .on_close(|s: &mut State| s.settings_menu = None)
        .on_choose(move |s: &mut State, choice, _| {
            s.settings_menu = None;
            if let Some((_, id)) = options.iter().find(|(label, _)| label == choice) {
                s.select_microphone(id.clone());
            }
        })
        .build(kit, overlays);

    card = card
        .child(el().h(1.0).w_full().fill(t.separator).a11y_hidden())
        .child(
            row()
                .w_full()
                .min_h(44.0)
                .gap(12.0)
                .center_y()
                .child(text("Microphone device").font(kit.ty.ui).color(t.text).grow(1.0))
                .child(el().key(MENU_KEY).child(select)),
        )
        .child(el().h(1.0).w_full().fill(t.separator).a11y_hidden())
        .child(
            row()
                .w_full()
                .min_h(44.0)
                .gap(12.0)
                .center_y()
                .child(
                    icon(&icons::OUTLINE_WAVE_AUDIO, 16.0)
                        .color(if enabled {
                            t.text_secondary
                        } else {
                            t.text_secondary.alpha(0.55)
                        })
                        .a11y_hidden(),
                )
                .child(text("Input level").font(kit.ty.ui).color(t.text).grow(1.0))
                .child(volume_slider(kit, &mic_source, disabled, None))
                .child(percent_text(t, mic_source.percent, !enabled)),
        )
        .child(el().h(1.0).w_full().fill(t.separator).a11y_hidden())
        .child(mic_test_row(t, kit, mic_level, mic_level_reason, enabled, locked));

    let mono = capture.mic_mono;
    card = card
        .child(el().h(1.0).w_full().fill(t.separator).a11y_hidden())
        .child(
            row()
                .w_full()
                .min_h(44.0)
                .gap(16.0)
                .center_y()
                .key("settings-audio-mono-input")
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(3.0)
                        .child(text("Mono input").font(TITLE).color(t.text))
                        .child(
                            text("Records a single channel; the saved track and the editor/export stay consistent.")
                                .font(kit.ty.small)
                                .color(t.text_secondary)
                                .wrap(),
                        ),
                )
                .child(
                    Switch::new(mono)
                        .standard()
                        .label("Mono input")
                        .hide_label()
                        .disabled(disabled || locked)
                        .on_toggle(move |s: &mut State| {
                            s.change_recording(RecordingChange::MicMono(!mono));
                        })
                        .build(kit)
                        .key("settings-audio-mic-mono"),
                ),
        );
    if !cfg!(target_os = "linux") {
        card = card.child(
            text("Mono input is applied to Linux recordings only for now.")
                .font(kit.ty.small)
                .color(t.text_secondary)
                .wrap()
                .key("settings-audio-mic-mono-note"),
        );
    }
    card
}

fn mic_test_row(
    t: &tok::Theme,
    kit: &Kit,
    level: u8,
    reason: Option<&str>,
    enabled: bool,
    locked: bool,
) -> El {
    let mut row =
        row().w_full().min_h(36.0).gap(12.0).center_y().key("settings-audio-mic-test").child(
            icon(&icons::OUTLINE_WAVE_AUDIO, 16.0)
                .color(if enabled { t.text_secondary } else { t.text_secondary.alpha(0.55) })
                .a11y_hidden(),
        );
    if !enabled {
        return row.child(text("Mic test").font(kit.ty.ui).color(t.text)).child(
            text("Enable the microphone to test it.")
                .font(kit.ty.small)
                .color(t.text_secondary)
                .wrap(),
        );
    }
    if locked {
        return row.child(text("Mic test").font(kit.ty.ui).color(t.text)).child(
            text("Mic test pauses while recording.")
                .font(kit.ty.small)
                .color(t.text_secondary)
                .wrap(),
        );
    }
    if let Some(reason) = reason {
        return row.child(text("Mic test").font(kit.ty.ui).color(t.text).w(64.0)).child(
            text("Microphone level unavailable")
                .font(kit.ty.ui)
                .color(t.text_secondary)
                .wrap()
                .help(reason)
                .key("settings-audio-mic-unavailable"),
        );
    }
    row = row
        .child(text("Mic test").font(kit.ty.ui).color(t.text).w(64.0))
        .child(
            el().grow(1.0).min_w(0.0).child(
                Progress::new(Some(f32::from(level) / 100.0))
                    .build(kit)
                    .key("settings-audio-mic-level-bar"),
            ),
        )
        .child(
            text(format!("{level}"))
                .font(TextStyle::new(12.0, 550.0))
                .color(t.text_secondary)
                .w(30.0)
                .justify_end()
                .key("settings-audio-mic-level"),
        );
    row
}

fn medal_row(t: &tok::Theme, kit: &Kit, source: &Source, disabled: bool, locked: bool) -> El {
    let dim = !source.selected;
    row()
        .w_full()
        .min_h(54.0)
        .px(2.0)
        .py(8.0)
        .gap(12.0)
        .center_y()
        .child(source_checkbox(kit, source, false, disabled, locked))
        .child(
            icon(source_icon(source.kind), 18.0)
                .color(if dim { t.text_secondary.alpha(0.55) } else { t.text_secondary })
                .a11y_hidden(),
        )
        .child(
            text(&source.label)
                .font(kit.ty.ui)
                .color(if dim { t.text_secondary.alpha(0.72) } else { t.text })
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
        )
        .child(volume_slider(kit, source, disabled, Some(176.0)).opacity(if dim {
            0.5
        } else {
            1.0
        }))
        .child(percent_text(t, source.percent, dim))
}

fn separate_tracks_card(
    t: &tok::Theme,
    kit: &Kit,
    capture: &CaptureSettings,
    disabled: bool,
    locked: bool,
) -> El {
    // With the mixed track, app levels are applied live so the mix matches the separate tracks;
    // that also changes the app's playback for the session. Separate tracks defer the level to
    // the saved file and never touch playback.
    let description = if capture.audio_mix_first {
        "A combined first track is added for players that only read one. App levels also change their playback while this is on."
    } else {
        "Save your audio tracks separately so you can mute specific tracks in the editor."
    };
    row()
        .w_full()
        .gap(16.0)
        .center_y()
        .key("settings-audio-separate-tracks")
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(text("Separate audio tracks").font(TITLE).color(t.text))
                .child(text(description).font(kit.ty.small).color(t.text_secondary).wrap()),
        )
        .child(separate_tracks_switch(kit, capture, disabled, locked))
}

// ------------------------------------------------------------------ 2: two-pane mixer

#[allow(clippy::too_many_arguments)]
fn two_pane_mixer(
    t: &tok::Theme,
    kit: &Kit,
    capture: &CaptureSettings,
    sources: &[Source],
    mode: AudioMode,
    sources_expanded: bool,
    disabled: bool,
    locked: bool,
) -> El {
    let visible: Vec<Source> =
        sources.iter().filter(|source| source_in_mode(source.kind, mode)).cloned().collect();
    let selected = selected_sources(&visible);
    let available = available_sources(&visible);
    let track_count = capture.audio_track_count();
    let audio_mb = track_audio_megabytes(capture);

    let mut left = col()
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .fill(t.card)
        .radius(kit.radius.lg)
        .border(1.0, t.card_border)
        .child(
            row()
                .w_full()
                .gap(10.0)
                .items_start()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(3.0)
                        .child(text("Selected sources").font(CARD_TITLE).color(t.text))
                        .child(
                            text("Each channel becomes its own editable track.")
                                .font(kit.ty.small)
                                .color(t.text_secondary)
                                .wrap(),
                        ),
                )
                .child(
                    Button::new(if sources_expanded { "Hide sources" } else { "Add sources" })
                        .variant(ButtonVariant::Outline)
                        .disabled(disabled || locked || (available.is_empty() && !sources_expanded))
                        .on_press(move |s: &mut State| {
                            s.audio_sources_expanded = !sources_expanded;
                        })
                        .build(kit)
                        .key("settings-audio-add-toggle"),
                ),
        );

    if selected.is_empty() {
        left = left.child(
            text("No sources selected yet. Add one to start recording audio.")
                .font(kit.ty.small)
                .color(t.text_secondary)
                .wrap()
                .padding(8.0),
        );
    } else {
        let mut channels = col().w_full().gap(8.0);
        for source in selected {
            channels = channels.child(mixer_channel(t, kit, source, disabled, locked));
        }
        left = left.child(channels);
    }

    if sources_expanded {
        left = left.child(mixer_add_drawer(t, kit, &visible, &available, disabled, locked));
    }

    let mut right = col()
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .fill(t.card)
        .radius(kit.radius.lg)
        .border(1.0, t.card_border)
        .key("settings-audio-summary")
        .child(text("What will be recorded").font(CARD_TITLE).color(t.text))
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(text("Recording mode").font(kit.ty.small_medium).color(t.text_secondary))
                .child(mode_segmented(kit, &MODE_LABELS, mode, disabled, locked))
                .child(
                    text(mode_description(mode))
                        .font(kit.ty.small)
                        .color(t.text_secondary)
                        .wrap(),
                ),
        )
        .child(el().h(1.0).w_full().fill(t.separator).a11y_hidden())
        .child(
            row()
                .w_full()
                .gap(12.0)
                .items_start()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(3.0)
                        .child(text("Separate audio tracks").font(TITLE).color(t.text))
                        .child(
                            text("Turn this off to also add a combined playback track for editors that expect one stream.")
                                .font(kit.ty.small)
                                .color(t.text_secondary)
                                .wrap(),
                        ),
                )
                .child(separate_tracks_switch(kit, capture, disabled, locked)),
        )
        .child(el().h(1.0).w_full().fill(t.separator).a11y_hidden())
        .child(
            DescriptionList::new()
                .label("Recording estimate")
                .items([
                    ("Tracks", track_count.to_string()),
                    ("Per track", format!("{} kbps", capture.audio_bitrate_kbps)),
                    ("Audio in replay", format!("~{audio_mb:.0} MB")),
                ])
                .dividers(true)
                .build(kit)
                .key("settings-audio-estimate"),
        )
        .child(
            text("Estimated from the replay length and audio bitrate.")
                .font(kit.ty.small)
                .color(t.text_secondary)
                .wrap(),
        );

    if locked {
        right = right.child(Badge::new("Recording").variant(BadgeVariant::Warning).build(kit));
    }

    el().w_full().auto_fit_columns(320.0).gap(12.0).child(left).child(right)
}

fn mixer_channel(t: &tok::Theme, kit: &Kit, source: &Source, disabled: bool, locked: bool) -> El {
    let id = source.id.clone();
    let label = source.label.clone();
    let kind = source.kind;
    col()
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .fill(kit.c.layer_02)
        .radius(kit.radius.md)
        .border(1.0, t.card_border)
        .child(
            row()
                .w_full()
                .gap(9.0)
                .center_y()
                .child(icon_tile(kit, source_icon(source.kind), 28.0, kit.c.text_muted))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(
                            text(GROUPS[source.group].title)
                                .font(kit.ty.small)
                                .color(t.text_secondary),
                        )
                        .child(text(&source.label).font(kit.ty.ui_medium).color(t.text).wrap()),
                )
                .child(
                    IconButton::new(&icons::CIRCLE_BAN_SIGN)
                        .variant(IconButtonVariant::Ghost)
                        .label(format!("Mute {label}"))
                        .help(format!("Mute {label}; it stops being recorded as its own track"))
                        .disabled(disabled || locked)
                        .on_press(move |s: &mut State| {
                            s.toggle_audio_source(id.clone(), false, kind);
                        })
                        .build(kit)
                        .key(format!("settings-audio-{}", source.id)),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(volume_slider(kit, source, disabled, None))
                .child(percent_text(t, source.percent, false)),
        )
}

fn mixer_add_drawer(
    t: &tok::Theme,
    kit: &Kit,
    sources: &[Source],
    available: &[&Source],
    disabled: bool,
    locked: bool,
) -> El {
    let mut drawer = col()
        .w_full()
        .padding(12.0)
        .gap(10.0)
        .fill(kit.c.layer_02)
        .radius(kit.radius.md)
        .border(1.0, t.card_border)
        .key("settings-audio-add")
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(text("Add sources").font(kit.ty.small_medium).color(t.text))
                .child(source_count_badge(kit, available.len(), "available", "available")),
        );

    if available.is_empty() {
        drawer = drawer.child(
            text(if sources.is_empty() {
                "No audio devices detected."
            } else {
                "Every detected source is already in the mix."
            })
            .font(kit.ty.small)
            .color(t.text_secondary)
            .wrap(),
        );
        return drawer;
    }

    for (index, group) in GROUPS.iter().enumerate() {
        let group_sources = available.iter().filter(|source| source.group == index);
        let mut section = col().w_full().gap(2.0).child(
            row()
                .gap(6.0)
                .center_y()
                .child(icon(group.icon, 13.0).color(t.text_secondary.alpha(0.8)).a11y_hidden())
                .child(
                    text(group.title).font(kit.ty.small_medium).color(t.text_secondary.alpha(0.8)),
                )
                .pb(2.0),
        );
        let mut any = false;
        for source in group_sources {
            any = true;
            section = section.child(mixer_available_row(t, kit, source, disabled, locked));
        }
        if any {
            drawer = drawer.child(section);
        }
    }
    drawer.child(
        text("Additional apps will appear here when they start playing audio.")
            .font(kit.ty.small)
            .color(t.text_secondary)
            .wrap()
            .key("settings-audio-hint"),
    )
}

fn mixer_available_row(
    t: &tok::Theme,
    kit: &Kit,
    source: &Source,
    disabled: bool,
    locked: bool,
) -> El {
    row()
        .w_full()
        .min_h(30.0)
        .gap(7.0)
        .center_y()
        .child(
            icon(source_icon(source.kind), 14.0).color(t.text_secondary.alpha(0.6)).a11y_hidden(),
        )
        .child(source_checkbox(kit, source, true, disabled, locked).grow(1.0).min_w(0.0))
}

// ------------------------------------------------------------------ 3: step cards

fn step_cards(
    t: &tok::Theme,
    kit: &Kit,
    capture: &CaptureSettings,
    sources: &[Source],
    mode: AudioMode,
    disabled: bool,
    locked: bool,
) -> El {
    let visible: Vec<Source> =
        sources.iter().filter(|source| source_in_mode(source.kind, mode)).cloned().collect();
    let selected = selected_sources(&visible);
    let track_count = capture.audio_track_count();
    let audio_mb = track_audio_megabytes(capture);
    let replay = duration_label(f64::from(capture.replay_seconds));

    let mut tiles = el().w_full().auto_fit_columns(210.0).gap(8.0);
    for source in &visible {
        tiles = tiles.child(source_tile(t, kit, source, disabled, locked));
    }
    if visible.is_empty() {
        tiles = tiles.child(
            text(match mode {
                AudioMode::AllPcAudio => "No audio devices detected.",
                AudioMode::Devices => "No device audio sources detected.",
                AudioMode::Apps => "No application audio detected.",
            })
            .font(kit.ty.small)
            .color(t.text_secondary)
            .padding(8.0),
        );
    }

    let mut source_step = col().w_full().gap(12.0).child(tiles);
    if !selected.is_empty() {
        let mut levels = col().w_full().gap(10.0).child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(text("Track levels").font(kit.ty.small_medium).color(t.text_secondary))
                .child(source_count_badge(kit, selected.len(), "track", "tracks")),
        );
        for source in &selected {
            levels = levels.child(step_level_row(t, kit, source, disabled));
        }
        source_step =
            source_step.child(el().h(1.0).w_full().fill(t.separator).a11y_hidden()).child(levels);
    }
    source_step = source_step.child(
        row()
            .w_full()
            .gap(7.0)
            .center_y()
            .child(icon(&icons::INFO, 14.0).color(t.text_secondary).a11y_hidden())
            .child(
                text("Additional apps will appear here when they start playing audio.")
                    .font(kit.ty.small)
                    .color(t.text_secondary)
                    .wrap(),
            )
            .key("settings-audio-hint"),
    );

    let output_step = col()
        .w_full()
        .gap(12.0)
        .child(
            row()
                .w_full()
                .gap(12.0)
                .items_start()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(3.0)
                        .child(text("Separate audio tracks").font(TITLE).color(t.text))
                        .child(
                            text("Save your audio tracks separately so you can mute specific tracks in the editor. Turning this off also adds a combined playback track.")
                                .font(kit.ty.small)
                                .color(t.text_secondary)
                                .wrap(),
                        ),
                )
                .child(separate_tracks_switch(kit, capture, disabled, locked)),
        )
        .child(el().h(1.0).w_full().fill(t.separator).a11y_hidden())
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(source_count_badge(kit, track_count, "track", "tracks"))
                .child(
                    text(format!("~{audio_mb:.0} MB of audio in a {replay} replay"))
                        .font(kit.ty.small)
                        .color(t.text_secondary)
                        .wrap(),
                ),
        );

    col()
        .w_full()
        .gap(12.0)
        .child(step_card(
            t,
            kit,
            "1",
            "What to record",
            "Choose all PC audio, devices, or only apps.",
            [col()
                .w_full()
                .gap(8.0)
                .child(mode_segmented(kit, &MODE_LABELS, mode, disabled, locked))
                .child(
                    text(mode_description(mode)).font(kit.ty.small).color(t.text_secondary).wrap(),
                )],
        ))
        .child(step_card(
            t,
            kit,
            "2",
            "Sources",
            "Select apps and devices. Each selected source gets a level and its own track.",
            [source_step],
        ))
        .child(step_card(
            t,
            kit,
            "3",
            "Output",
            "Decide how the saved audio tracks should look in your editor.",
            [output_step],
        ))
}

fn step_card(
    t: &tok::Theme,
    kit: &Kit,
    number: &str,
    title: &str,
    description: &str,
    body: impl IntoIterator<Item = El>,
) -> El {
    col()
        .w_full()
        .padding(18.0)
        .gap(12.0)
        .fill(t.card)
        .radius(kit.radius.lg)
        .border(1.0, t.card_border)
        .child(
            row()
                .w_full()
                .gap(10.0)
                .items_start()
                .child(Badge::new(number).standard().high_contrast().build(kit))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(text(title).font(CARD_TITLE).color(t.text))
                        .child(text(description).font(kit.ty.small).color(t.text_secondary).wrap()),
                ),
        )
        .children(body)
}

fn source_tile(t: &tok::Theme, kit: &Kit, source: &Source, disabled: bool, locked: bool) -> El {
    let selected = source.selected;
    row()
        .w_full()
        .min_h(40.0)
        .padding(10.0)
        .gap(8.0)
        .center_y()
        .fill(if selected { kit.c.layer_03 } else { kit.c.layer_02 })
        .radius(kit.radius.md)
        .border(1.0, if selected { kit.c.border_strong } else { kit.c.border_base })
        .child(
            icon(source_icon(source.kind), 16.0)
                .color(if selected { t.text } else { t.text_secondary.alpha(0.6) })
                .a11y_hidden(),
        )
        .child(source_checkbox(kit, source, true, disabled, locked).grow(1.0).min_w(0.0))
}

fn step_level_row(t: &tok::Theme, kit: &Kit, source: &Source, disabled: bool) -> El {
    col()
        .w_full()
        .gap(5.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(icon(source_icon(source.kind), 15.0).color(t.text_secondary).a11y_hidden())
                .child(
                    text(&source.label).font(kit.ty.ui).color(t.text).grow(1.0).min_w(0.0).wrap(),
                )
                .child(percent_text(t, source.percent, false)),
        )
        .child(volume_slider(kit, source, disabled, None))
}
