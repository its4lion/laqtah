//! The Audio settings page.
//!
//! Two layouts share one page: "All PC audio" records every detected playback output (each as
//! its own track), while "Separate sources" presents one unified list of system outputs, device
//! monitors and applications. Each selected source becomes its own track. The microphone stays
//! in its own card with its device picker, input level, test meter and mono downmix. Track 1 can
//! also be a combined stereo mix for players that only read the first track.

use crate::state::{AudioMode, State};
use laqtah_contract::AudioSourceKind::{self, *};
use laqtah_contract::{Capabilities, CaptureSettings, RecordingChange};
use rune::tok::{self, type_};
use rune::{El, TextStyle, col, el, icon, row, text};
use rune_kit::{
    Button, ButtonVariant, Checkbox, ControlSize, Kit, Progress, SegmentedControl, Select,
    SelectAppearance, Slider, Switch,
};
use rune_theme_opencode::icons;

const PAGE_TITLE: TextStyle = TextStyle::new(19.0, 650.0);
const CARD_TITLE: TextStyle = TextStyle::new(17.0, 650.0);
const TITLE: TextStyle = TextStyle::new(15.0, 600.0);
const HINT: TextStyle = TextStyle::new(12.0, 450.0);
const AUDIO_BITRATES: [u32; 7] = [64, 96, 128, 160, 192, 256, 320];

#[derive(Clone)]
struct Source {
    id: String,
    label: String,
    kind: AudioSourceKind,
    percent: u8,
    selected: bool,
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

fn source_kind_label(kind: AudioSourceKind) -> &'static str {
    match kind {
        DefaultOutput => "Default system output",
        OutputMonitor => "Device monitor",
        Output => "Output device",
        Application => "Application",
        DefaultInput | Input => "Microphone",
        Unknown => "Audio source",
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
            percent: capture
                .audio_volume(&source.id)
                .min(laqtah_contract::AudioVolume::MAX_PERCENT),
            selected: false,
        });
    }
    sources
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

fn section_label(t: &tok::Theme, title: &str) -> El {
    text(title).font(type_::SECTION).color(t.text_secondary).px(12.0)
}

fn settings_section(t: &tok::Theme, title: &str, card: El) -> El {
    col().w_full().gap(6.0).child(section_label(t, title)).child(card)
}

fn layout_picker(kit: &Kit, mode: AudioMode, disabled: bool, locked: bool) -> El {
    let mut control = SegmentedControl::new(&AudioMode::LABELS, Some(mode.index()))
        .label("Audio layout")
        .fit()
        .on_pick(|s: &mut State, index, _| {
            s.set_audio_mode(if index == 0 { AudioMode::AllPcAudio } else { AudioMode::Separate });
        });
    if disabled || locked {
        for index in 0..AudioMode::ALL.len() {
            control = control.segment_aria_disabled(index, true);
        }
    }
    control.build(kit).key("settings-audio-layout")
}

fn selected_summary(selected: &[Source]) -> String {
    if selected.is_empty() {
        return "No sources selected".to_string();
    }
    let apps = selected.iter().filter(|source| source.kind == Application).count();
    let devices = selected.len().saturating_sub(apps);
    let mut parts = Vec::new();
    if devices > 0 {
        parts.push(format!("{devices} device{}", if devices == 1 { "" } else { "s" }));
    }
    if apps > 0 {
        parts.push(format!("{apps} app{}", if apps == 1 { "" } else { "s" }));
    }
    if parts.is_empty() {
        format!("{} selected", selected.len())
    } else {
        format!("{} selected · {}", selected.len(), parts.join(", "))
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn audio_settings(
    t: &tok::Theme,
    kit: &Kit,
    caps: &Capabilities,
    capture: &CaptureSettings,
    remembered_apps: &[String],
    mode: AudioMode,
    sources_expanded: bool,
    bitrate_menu_open: bool,
    mic_menu_open: bool,
    mic_level: u8,
    mic_level_reason: Option<&str>,
    disabled: bool,
    locked: bool,
    overlays: &mut Vec<El>,
) -> El {
    let sources = collect_sources(caps, capture);
    let header = row()
        .w_full()
        .items_start()
        .gap(16.0)
        .key("settings-audio-header")
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(text("Audio").font(PAGE_TITLE).color(t.text))
                .child(
                    text("Choose what gets recorded and how each source is saved.")
                        .font(HINT)
                        .color(t.text_secondary)
                        .wrap(),
                ),
        )
        .child(layout_picker(kit, mode, disabled, locked));

    let output = match mode {
        AudioMode::AllPcAudio => all_pc_section(t, kit, &sources, disabled, locked),
        AudioMode::Separate => separate_sources_section(
            t,
            kit,
            &sources,
            remembered_apps,
            sources_expanded,
            disabled,
            locked,
        ),
    };
    let tracking = tracking_section(t, kit, capture, disabled, locked, bitrate_menu_open, overlays);
    let microphone = microphone_card(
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
    );
    col()
        .key("settings-audio-page")
        .w_full()
        .gap(14.0)
        .child(header)
        .child(output)
        .child(tracking)
        .child(microphone)
}

// ------------------------------------------------------------------ All PC audio

/// The playback devices "All PC audio" includes. Explicit endpoints/monitors cover every
/// detected output (including the current default device), so the dynamic default alias is only
/// used as a fallback when a backend reports no explicit playback devices.
fn all_pc_outputs(sources: &[Source]) -> Vec<&Source> {
    let explicit: Vec<&Source> =
        sources.iter().filter(|source| matches!(source.kind, OutputMonitor | Output)).collect();
    if !explicit.is_empty() {
        return explicit;
    }
    sources.iter().filter(|source| source.kind == DefaultOutput).collect()
}

fn all_pc_source_row(
    t: &tok::Theme,
    kit: &Kit,
    source: &Source,
    disabled: bool,
    locked: bool,
) -> El {
    // All PC audio always includes every playback output, so its per-device volume stays
    // usable even before the settings round-trip confirms the selection.
    let included = Source { selected: true, ..source.clone() };
    row()
        .w_full()
        .min_h(56.0)
        .px(12.0)
        .py(8.0)
        .gap(12.0)
        .center_y()
        .key(format!("settings-audio-all-{}", source.id))
        .child(
            icon_tile(
                kit,
                if source.kind == DefaultOutput { &icons::MONITOR } else { &icons::WAVEFORM },
                30.0,
                t.text_secondary,
            )
            .key(format!("settings-audio-all-icon-{}", source.id)),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text(&source.label).font(kit.ty.ui).color(t.text).wrap())
                .child(
                    text(source_kind_label(source.kind))
                        .font(kit.ty.small)
                        .color(t.text_secondary.alpha(0.8)),
                ),
        )
        .child(volume_slider(kit, &included, disabled || locked, Some(150.0)))
        .child(percent_text(t, source.percent, false))
}

fn all_pc_section(
    t: &tok::Theme,
    kit: &Kit,
    sources: &[Source],
    disabled: bool,
    locked: bool,
) -> El {
    let outputs: Vec<&Source> = all_pc_outputs(sources);
    let mut rows = col().w_full().gap(0.0);
    if outputs.is_empty() {
        rows = rows.child(
            text("No playback output detected. Connect an output device and refresh.")
                .font(kit.ty.small)
                .color(t.text_secondary)
                .wrap()
                .padding(12.0)
                .key("settings-audio-all-empty"),
        );
    } else {
        for (index, source) in outputs.iter().enumerate() {
            if index > 0 {
                rows = rows.child(el().h(1.0).w_full().fill(t.separator).a11y_hidden());
            }
            rows = rows.child(all_pc_source_row(t, kit, source, disabled, locked));
        }
    }
    let summary = match outputs.len() {
        0 => "System audio is unavailable until a playback device is connected.".to_string(),
        1 => "This playback output is recorded as its own track; the microphone follows its own card."
            .to_string(),
        count => format!(
            "All {count} playback outputs are recorded as separate tracks; the microphone follows its own card."
        ),
    };
    let card = col()
        .w_full()
        .fill(t.card)
        .radius(kit.radius.lg)
        .border(1.0, t.card_border)
        .child(rows)
        .child(el().h(1.0).w_full().fill(t.separator).a11y_hidden())
        .child(
            text(summary)
                .font(kit.ty.small)
                .color(t.text_secondary)
                .wrap()
                .padding(12.0)
                .key("settings-audio-all-summary"),
        );
    settings_section(t, "Outputs", card).key("settings-audio-all")
}

// ------------------------------------------------------------------ Separate sources

#[allow(clippy::too_many_arguments)]
fn separate_sources_section(
    t: &tok::Theme,
    kit: &Kit,
    sources: &[Source],
    remembered_apps: &[String],
    expanded: bool,
    disabled: bool,
    locked: bool,
) -> El {
    let selected: Vec<Source> = sources
        .iter()
        .filter(|source| source.selected && !is_microphone(source.kind))
        .cloned()
        .collect();
    let available: Vec<Source> = sources
        .iter()
        .filter(|source| !source.selected && !is_microphone(source.kind))
        .cloned()
        .collect();
    let visible: Vec<&Source> = if expanded {
        selected.iter().chain(available.iter()).collect()
    } else {
        selected.iter().collect()
    };
    let selected_apps = selected.iter().filter(|source| source.kind == Application).count();
    let selected_outputs = selected
        .iter()
        .filter(|source| matches!(source.kind, DefaultOutput | OutputMonitor | Output))
        .count();
    let active_apps = sources.iter().any(|source| source.kind == Application);
    let inactive_remembered: Vec<&str> = remembered_apps
        .iter()
        .map(String::as_str)
        .filter(|label| {
            !sources.iter().any(|source| {
                source.kind == Application && source.label.eq_ignore_ascii_case(label)
            })
        })
        .collect();

    let mut rows = col().w_full().gap(0.0);
    if visible.is_empty() {
        rows = rows.child(
            text("No audio sources selected. Add a device or application to start recording.")
                .font(kit.ty.small)
                .color(t.text_secondary)
                .wrap()
                .padding(12.0)
                .key("settings-audio-empty"),
        );
    } else {
        for (index, source) in visible.iter().enumerate() {
            if index > 0 {
                rows = rows.child(el().h(1.0).w_full().fill(t.separator).a11y_hidden());
            }
            rows = rows.child(separate_source_row(t, kit, source, disabled, locked));
        }
    }
    if selected_apps > 0 && selected_outputs > 0 {
        rows = rows.child(el().h(1.0).w_full().fill(t.separator).a11y_hidden()).child(
            text(
                "Apps and output devices are both selected. Audio from an app playing on a selected output can be recorded twice; choose the app or its output for the same sound.",
            )
            .font(kit.ty.small)
            .color(t.text)
            .wrap()
            .padding(12.0)
            .key("settings-audio-overlap-warning"),
        );
    }
    if active_apps || !inactive_remembered.is_empty() {
        let mut hint =
            "Applications appear here while they are playing audio. Start the app, then refresh."
                .to_string();
        if !inactive_remembered.is_empty() {
            hint.push_str(&format!(" Recently seen: {}.", inactive_remembered.join(", ")));
        }
        rows = rows.child(el().h(1.0).w_full().fill(t.separator).a11y_hidden()).child(
            text(hint)
                .font(kit.ty.small)
                .color(t.text_secondary)
                .wrap()
                .padding(12.0)
                .key("settings-audio-app-hint"),
        );
    }
    let has_available = !available.is_empty();
    let button_label = if expanded { "Hide available" } else { "Add source" };
    let footer = row()
        .w_full()
        .padding(10.0)
        .gap(8.0)
        .center_y()
        .child(
            text(selected_summary(&selected))
                .font(kit.ty.small)
                .color(t.text_secondary)
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
        )
        .child(
            Button::new("Refresh")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .disabled(disabled)
                .on_press(|s: &mut State| s.refresh_capabilities())
                .build(kit)
                .key("settings-audio-refresh"),
        )
        .child(
            Button::new(button_label)
                .variant(ButtonVariant::Outline)
                .disabled(disabled || locked || (!has_available && !expanded))
                .on_press(move |s: &mut State| {
                    s.audio_sources_expanded = !expanded;
                })
                .build(kit)
                .key("settings-audio-add-source"),
        );
    let card = col()
        .w_full()
        .fill(t.card)
        .radius(kit.radius.lg)
        .border(1.0, t.card_border)
        .child(rows)
        .child(el().h(1.0).w_full().fill(t.separator).a11y_hidden())
        .child(footer);
    settings_section(t, "Sources", card).key("settings-audio-separate")
}

fn separate_source_row(
    t: &tok::Theme,
    kit: &Kit,
    source: &Source,
    disabled: bool,
    locked: bool,
) -> El {
    let dim = !source.selected;
    let icon_key = if source.kind == Application {
        format!("settings-audio-app-icon-{}", source.id)
    } else {
        format!("settings-audio-icon-{}", source.id)
    };
    row()
        .w_full()
        .min_h(56.0)
        .px(12.0)
        .py(8.0)
        .gap(12.0)
        .center_y()
        .child(source_checkbox(kit, source, false, disabled, locked))
        .child(
            icon_tile(
                kit,
                source_icon(source.kind),
                30.0,
                if dim { t.text_secondary.alpha(0.55) } else { t.text_secondary },
            )
            .key(icon_key),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(&source.label)
                        .font(kit.ty.ui)
                        .color(if dim { t.text_secondary.alpha(0.72) } else { t.text })
                        .wrap(),
                )
                .child(
                    text(source_kind_label(source.kind))
                        .font(kit.ty.small)
                        .color(t.text_secondary.alpha(0.8)),
                ),
        )
        .child(volume_slider(kit, source, disabled, Some(150.0)).opacity(if dim {
            0.5
        } else {
            1.0
        }))
        .child(percent_text(t, source.percent, dim))
}

// ------------------------------------------------------------------ Tracking

fn combined_mix_row(
    t: &tok::Theme,
    kit: &Kit,
    capture: &CaptureSettings,
    disabled: bool,
    locked: bool,
) -> El {
    let mixed = capture.audio_mix_first;
    row()
        .w_full()
        .min_h(56.0)
        .gap(16.0)
        .padding(12.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(text("Combined stereo mix").font(TITLE).color(t.text))
                .child(
                    text("Also save track 1 with everything mixed; individual tracks stay below it. App levels also affect their playback while this is on.")
                        .font(kit.ty.small)
                        .color(t.text_secondary)
                        .wrap(),
                ),
        )
        .child(
            Switch::new(mixed)
                .standard()
                .label("Combined stereo mix")
                .hide_label()
                .disabled(disabled || locked)
                .on_toggle(move |s: &mut State| {
                    s.change_recording(RecordingChange::CompatibilityMix(!mixed));
                })
                .build(kit)
                .key("settings-audio-combined-mix"),
        )
}

fn audio_bitrate_select(
    kit: &Kit,
    current: u32,
    open: bool,
    disabled: bool,
    locked: bool,
    overlays: &mut Vec<El>,
) -> El {
    const KEY: &str = "settings-audio-bitrate";
    let mut options: Vec<u32> = AUDIO_BITRATES.to_vec();
    if !options.contains(&current) {
        options.push(current);
        options.sort_unstable();
    }
    let items: Vec<(String, u32)> =
        options.into_iter().map(|kbps| (format!("{kbps} kbps"), kbps)).collect();
    let labels: Vec<&str> = items.iter().map(|(label, _)| label.as_str()).collect();
    let selected = items.iter().position(|(_, kbps)| *kbps == current);
    let current_label = format!("{current} kbps");
    Select::new(KEY, &labels)
        .appearance(SelectAppearance::Field)
        .width(160.0)
        .label("Audio bitrate")
        .current(selected.map(|index| labels[index]))
        .placeholder(current_label)
        .disabled(disabled || locked)
        .open(open)
        .on_toggle(|s: &mut State| {
            s.settings_menu = (s.settings_menu.as_deref() != Some(KEY)).then(|| KEY.to_string());
        })
        .on_close(|s: &mut State| s.settings_menu = None)
        .on_choose(move |s: &mut State, choice, _| {
            s.settings_menu = None;
            if let Some((_, kbps)) = items.iter().find(|(label, _)| label == choice)
                && *kbps != current
            {
                s.change_recording(RecordingChange::AudioBitrate(*kbps));
            }
        })
        .build(kit, overlays)
}

fn bitrate_row(
    t: &tok::Theme,
    kit: &Kit,
    capture: &CaptureSettings,
    disabled: bool,
    locked: bool,
    open: bool,
    overlays: &mut Vec<El>,
) -> El {
    let select =
        audio_bitrate_select(kit, capture.audio_bitrate_kbps, open, disabled, locked, overlays);
    row()
        .w_full()
        .min_h(56.0)
        .gap(16.0)
        .padding(12.0)
        .center_y()
        .key("settings-audio-bitrate-row")
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(text("Audio bitrate").font(TITLE).color(t.text))
                .child(
                    text("Per track, for new recordings.")
                        .font(kit.ty.small)
                        .color(t.text_secondary)
                        .wrap(),
                ),
        )
        .child(select)
}

fn tracking_section(
    t: &tok::Theme,
    kit: &Kit,
    capture: &CaptureSettings,
    disabled: bool,
    locked: bool,
    bitrate_menu_open: bool,
    overlays: &mut Vec<El>,
) -> El {
    let card = col()
        .w_full()
        .fill(t.card)
        .radius(kit.radius.lg)
        .border(1.0, t.card_border)
        .child(combined_mix_row(t, kit, capture, disabled, locked))
        .child(el().h(1.0).w_full().fill(t.separator).a11y_hidden())
        .child(bitrate_row(t, kit, capture, disabled, locked, bitrate_menu_open, overlays));
    settings_section(t, "Tracking", card).key("settings-audio-tracking")
}

// ------------------------------------------------------------------ Microphone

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
