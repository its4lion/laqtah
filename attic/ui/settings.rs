//! The settings page: the recorder's defaults, the audio sources, the shortcut and the
//! library folder. Built from the kit's `Settings` component; nothing here is hand-drawn.
//!
//! The game name has no place here: the background recorder detects the game itself, the
//! user never types it. Every change is persisted immediately for the next session.

use super::{kind_label, App};
use crate::core::contract::{AudioSourceKind, Command, Quality};
use gpui_kit::component::{
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    kbd::Kbd,
    label::Label,
    setting::{SettingField, SettingGroup, SettingItem, SettingPage, Settings},
    tag::Tag,
    ActiveTheme, Disableable, Sizable,
};
use gpui_kit::*;
use gpui_kit::{PathPromptOptions, SharedString, WeakEntity, Window};

/// Updates the interface's state through the global handle and saves the settings file.
fn with_persisted(
    weak: &WeakEntity<App>,
    change: impl FnOnce(&mut App, &mut gpui_kit::Context<App>) + 'static,
    cx: &mut gpui_kit::App,
) {
    if let Some(app) = weak.upgrade() {
        app.update(cx, |app, cx| {
            change(app, cx);
            app.persist_settings();
            cx.notify();
        });
    }
}

/// Updates the interface's state without touching the settings file (actions like the
/// portal shortcut dialogs, whose answers come back asynchronously).
fn with_state(
    weak: &WeakEntity<App>,
    change: impl FnOnce(&mut App, &mut gpui_kit::Context<App>) + 'static,
    cx: &mut gpui_kit::App,
) {
    if let Some(app) = weak.upgrade() {
        app.update(cx, |app, cx| {
            change(app, cx);
            cx.notify();
        });
    }
}

impl App {
    /// (id, label) pairs of the capture targets.
    fn target_pairs(&self) -> Vec<(String, String)> {
        self.capabilities
            .as_ref()
            .map(|capabilities| {
                capabilities
                    .capture_targets
                    .iter()
                    .map(|target| (target.id.clone(), target.label.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The quality labels the recorder can start with.
    fn quality_labels(&self) -> Vec<String> {
        self.capabilities
            .as_ref()
            .map(|capabilities| {
                capabilities.qualities.iter().map(|quality| quality.label()).collect()
            })
            .unwrap_or_default()
    }

    /// (id, label, kind) of every audio source.
    fn audio_sources(&self) -> Vec<(String, String, AudioSourceKind)> {
        self.capabilities
            .as_ref()
            .map(|capabilities| {
                capabilities
                    .audio_sources
                    .iter()
                    .map(|source| (source.id.clone(), source.label.clone(), source.kind))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn max_audio_tracks(&self) -> Option<usize> {
        self.capabilities.as_ref().and_then(|capabilities| capabilities.max_audio_tracks)
    }

    /// The constant video bitrate choices, labeled Mbps; the values are kbps.
    fn bitrate_labels() -> Vec<String> {
        ["4 Mbps", "6 Mbps", "8 Mbps", "12 Mbps", "20 Mbps"]
            .iter()
            .map(|label| label.to_string())
            .collect()
    }

    fn bitrate_label(kbps: u32) -> String {
        if kbps.is_multiple_of(1000) {
            format!("{} Mbps", kbps / 1000)
        } else {
            format!("{} Mbps", kbps as f64 / 1000.0)
        }
    }

    fn parse_bitrate(label: &str) -> Option<u32> {
        let value: f64 = label.trim().strip_suffix("Mbps")?.trim().parse().ok()?;
        Some((value * 1000.0) as u32)
    }

    /// Memory advisory for the chosen replay length and tracks.
    fn payload_hint(&self) -> String {
        let megabytes = self.settings().estimated_payload_megabytes();
        format!(
            "Encoded replay history uses ~{megabytes:.0} MB of RAM while recording. Not an engine byte cap."
        )
    }
}

/// A quality proven exactly by its label (`WxH@fps`); the label round-trips.
fn parse_quality(label: &str) -> Option<Quality> {
    let (width_height, fps) = label.split_once('@')?;
    let (width, height) = width_height.split_once('x')?;
    Some(Quality {
        width: width.trim().parse().ok()?,
        height: height.trim().parse().ok()?,
        fps: fps.trim().parse().ok()?,
    })
}

/// The numeric part of a dropdown label like `12m` or `30s`. `m` values cap at the
/// offered range, so a stale label can not compose a wild duration.
fn parse_duration_part(label: &str, suffix: char) -> Option<u32> {
    let value: u32 = label.trim().strip_suffix(suffix)?.trim().parse().ok()?;
    Some(match suffix {
        'm' => value.clamp(1, 60),
        _ => value.min(45),
    })
}

/// The settings view.
pub(super) fn settings_view(state: &mut App, _window: &mut Window, cx: &mut Context<App>) -> Div {
    let weak = cx.entity().downgrade();

    let targets = state.target_pairs();
    let qualities = state.quality_labels();
    let sources = state.audio_sources();
    let max_tracks = state.max_audio_tracks();
    let bitrates = App::bitrate_labels();

    let mut page = Settings::new("app-settings").sidebar_width(px(200.0));

    // ── Recording ─────────────────────────────────────────────────────────────────────
    let mut recording = SettingPage::new("Recording")
        .description("These defaults apply when the next recording starts.");

    if targets.is_empty() || qualities.is_empty() {
        recording = recording.group(
            SettingGroup::new()
                .title("The recorder is not answering yet")
                .description("Its capabilities appear here once the answer arrives."),
        );
    } else {
        let target_ids: Vec<String> = targets.iter().map(|(id, _)| id.clone()).collect();
        let capture = SettingGroup::new()
            .title("Capture")
            .item(SettingItem::new(
                "Capture target",
                SettingField::dropdown(
                    targets
                        .iter()
                        .map(|(id, label)| {
                            (SharedString::from(id.clone()), SharedString::from(label.clone()))
                        })
                        .collect(),
                    {
                        let weak = weak.clone();
                        move |cx: &gpui_kit::App| {
                            weak.upgrade()
                                .map(|app| app.read(cx).target_id.clone())
                                .unwrap_or_default()
                                .into()
                        }
                    },
                    {
                        let weak = weak.clone();
                        let target_ids = target_ids.clone();
                        move |value: SharedString, cx: &mut gpui_kit::App| {
                            let chosen = value.to_string();
                            let target_ids = target_ids.clone();
                            with_persisted(
                                &weak,
                                move |app, _| {
                                    if target_ids.contains(&chosen) {
                                        app.target_id = chosen.clone();
                                    }
                                },
                                cx,
                            );
                        }
                    },
                ),
            ))
            .item(SettingItem::new(
                "Quality",
                SettingField::dropdown(
                    qualities
                        .iter()
                        .map(|label| {
                            (SharedString::from(label.clone()), SharedString::from(label.clone()))
                        })
                        .collect(),
                    {
                        let weak = weak.clone();
                        let labels = qualities.clone();
                        move |cx: &gpui_kit::App| {
                            let stored = weak.upgrade().and_then(|app| app.read(cx).stored_quality);
                            let label = match stored {
                                Some(quality) => labels
                                    .iter()
                                    .find(|label| parse_quality(label).as_ref() == Some(&quality))
                                    .cloned()
                                    .unwrap_or_else(|| quality.label()),
                                None => "1280x720@30".to_string(),
                            };
                            SharedString::from(label)
                        }
                    },
                    {
                        let weak = weak.clone();
                        let labels = qualities.clone();
                        move |value: SharedString, cx: &mut gpui_kit::App| {
                            let chosen = value.to_string();
                            let labels = labels.clone();
                            with_persisted(
                                &weak,
                                move |app, _| {
                                    if labels.contains(&chosen) {
                                        if let Some(quality) = parse_quality(&chosen) {
                                            app.stored_quality = Some(quality);
                                        }
                                    }
                                },
                                cx,
                            );
                        }
                    },
                ),
            ))
            .item(SettingItem::new(
                "Video bitrate",
                SettingField::dropdown(
                    bitrates
                        .iter()
                        .map(|label| {
                            (SharedString::from(label.clone()), SharedString::from(label.clone()))
                        })
                        .collect(),
                    {
                        let weak = weak.clone();
                        move |cx: &gpui_kit::App| {
                            let kbps =
                                weak.upgrade().map(|app| app.read(cx).bitrate_kbps).unwrap_or(8000);
                            App::bitrate_label(kbps).into()
                        }
                    },
                    {
                        let weak = weak.clone();
                        let labels = bitrates.clone();
                        move |value: SharedString, cx: &mut gpui_kit::App| {
                            let chosen = value.to_string();
                            let labels = labels.clone();
                            with_persisted(
                                &weak,
                                move |app, _| {
                                    if labels.contains(&chosen) {
                                        if let Some(kbps) = App::parse_bitrate(&chosen) {
                                            app.bitrate_kbps = kbps;
                                        }
                                    }
                                },
                                cx,
                            );
                        }
                    },
                ),
            ));

        // Replay length, Medal-style: minutes and seconds compose one duration. The
        // dropdowns round-trip by label ("5m", "30s"); the getters split the stored
        // seconds, the setters put them back together. The page rebuilds every frame,
        // so the live labels track the stored value like the other menus do.
        let running = state.running();
        let minutes_options: Vec<(SharedString, SharedString)> = (1u32..=60)
            .map(|minutes| {
                let label = format!("{minutes}m");
                (SharedString::from(label.clone()), SharedString::from(label))
            })
            .collect();
        let seconds_options: Vec<(SharedString, SharedString)> = [0u32, 15, 30, 45]
            .iter()
            .map(|seconds| {
                let value = format!("{seconds}s");
                let label = format!("{seconds:02}s");
                (SharedString::from(value), SharedString::from(label))
            })
            .collect();
        let length = SettingGroup::new()
            .title("Replay length")
            .description(state.payload_hint())
            .item(
                SettingItem::new(
                    "Replay minutes",
                    SettingField::dropdown(
                        minutes_options,
                        {
                            let weak = weak.clone();
                            move |cx: &gpui_kit::App| {
                                let minutes = weak
                                    .upgrade()
                                    .map(|app| app.read(cx).replay_seconds / 60)
                                    .unwrap_or(5);
                                format!("{}m", minutes.clamp(1, 60)).into()
                            }
                        },
                        {
                            let weak = weak.clone();
                            move |value: SharedString, cx: &mut gpui_kit::App| {
                                let chosen = parse_duration_part(&value, 'm');
                                with_persisted(
                                    &weak,
                                    move |app, _| {
                                        if let Some(minutes) = chosen {
                                            app.replay_seconds =
                                                minutes * 60 + app.replay_seconds % 60;
                                        }
                                    },
                                    cx,
                                );
                            }
                        },
                    ),
                )
                .disabled(running),
            )
            .item(
                SettingItem::new(
                    "Replay seconds",
                    SettingField::dropdown(
                        seconds_options,
                        {
                            let weak = weak.clone();
                            move |cx: &gpui_kit::App| {
                                let seconds = weak
                                    .upgrade()
                                    .map(|app| app.read(cx).replay_seconds % 60)
                                    .unwrap_or(0);
                                format!("{seconds:02}s").into()
                            }
                        },
                        {
                            let weak = weak.clone();
                            move |value: SharedString, cx: &mut gpui_kit::App| {
                                let chosen = parse_duration_part(&value, 's');
                                with_persisted(
                                    &weak,
                                    move |app, _| {
                                        if let Some(seconds) = chosen {
                                            let minutes = (app.replay_seconds / 60).clamp(1, 60);
                                            app.replay_seconds = minutes * 60 + seconds;
                                        }
                                    },
                                    cx,
                                );
                            }
                        },
                    ),
                )
                .disabled(running),
            );

        recording = recording.group(capture).group(length);
    }

    // ── Audio ─────────────────────────────────────────────────────────────────────────
    let mut audio = SettingPage::new("Audio")
        .description("Every selected source becomes one track of its own.");
    audio = audio.group(SettingGroup::new().title("Discovery").item(SettingItem::render({
        let weak = weak.clone();
        move |_, _, cx| {
            let pending =
                weak.read_with(cx, |app, _| app.pending.contains("capabilities")).unwrap_or(false);
            Button::new("refresh-audio-sources")
                .label("Refresh sources")
                .small()
                .disabled(pending)
                .on_click({
                    let weak = weak.clone();
                    move |_, _, cx| {
                        with_state(&weak, |app, cx| app.request(Command::Capabilities, cx), cx)
                    }
                })
                .into_any_element()
        }
    })));
    if sources.is_empty() && state.audio_source_ids.is_empty() {
        audio =
            audio.group(SettingGroup::new().title("Sources").description(
                "No sources discovered yet. Check the audio server, start sound in an application, then refresh sources.",
            ));
    } else {
        audio = audio.group(audio_sources_group(weak.clone(), sources, max_tracks));
    }
    let capacity = state.capabilities.as_ref().map(|caps| match caps.max_audio_tracks {
        Some(max) => format!("Backend capacity: {max} tracks, including the compatibility mix. Validated with {} sources.", caps.tested_audio_tracks),
        None => format!("No fixed source-count cap. Validated with {} sources; replay memory checks still apply.", caps.tested_audio_tracks),
    }).unwrap_or_else(|| "Waiting for audio capabilities.".into());
    audio = audio.group(SettingGroup::new().title("Playback compatibility").description(capacity)
        .item(SettingItem::render({
            let weak = weak.clone();
            move |_, _, cx| {
                let (checked, running) = weak.read_with(cx, |app, _| (app.audio_mix_first, app.running())).unwrap_or_default();
                Checkbox::new("audio-mix-first")
                    .label("Add a combined first audio track")
                    .checked(checked)
                    .disabled(running)
                    .on_change({
                        let weak = weak.clone();
                        move |checked, _, cx| {
                            let checked = *checked;
                            with_persisted(&weak, move |app, _| app.audio_mix_first = checked, cx);
                        }
                    })
                    .into_any_element()
            }
        }))
        .item(SettingItem::render(|_, _, _| Label::new("Players hear the mix; the editor uses only the separate tracks. Added only for two or more sources. For a mix, use app sources plus inputs, or device sources only—not both apps and output monitors.").text_sm().into_any_element())));
    if let Some(warning) =
        state.capabilities.as_ref().and_then(|caps| caps.audio_source_warning.clone())
    {
        audio = audio
            .group(SettingGroup::new().title("Application audio unavailable").description(warning));
    }

    // ── Desktop ───────────────────────────────────────────────────────────────────────
    // Medal names its key section "Hotkeys"; ours is honest about the portal: the
    // binding is chosen in the system dialog, the interface shows the result.
    let desktop = SettingPage::new("Desktop")
        .description("The save key is registered with the desktop's own shortcut portal.")
        .group(SettingGroup::new().title("Hotkeys").item(SettingItem::render({
            let weak = weak.clone();
            move |_, _, cx| shortcut_row(weak.clone(), cx)
        })))
        .group(SettingGroup::new().title("Diagnostics").description("Check dependencies, audio discovery and shortcut availability without recording or opening permission dialogs. Reports omit media, source names, personal paths, logs and tokens.")
            .item(SettingItem::render({
                let weak = weak.clone();
                move |_, _, cx| {
                    let pending = weak.read_with(cx, |app, _| app.pending.contains("diagnostics")).unwrap_or(false);
                    Button::new("save-diagnostics")
                        .label("Save diagnostics…")
                        .small()
                        .disabled(pending)
                        .on_click({
                            let weak = weak.clone();
                            move |_, _, cx| with_state(&weak, |app, cx| app.save_diagnostics(cx), cx)
                        })
                        .into_any_element()
                }
            })));

    // ── Automation ────────────────────────────────────────────────────────────────────
    let automation = SettingPage::new("Automation")
        .description("The recorder can watch what the compositor reports and step in on its own.")
        .group(
            SettingGroup::new()
                .title("Games")
                .item(SettingItem::render({
                    let weak = weak.clone();
                    move |_, _, cx| auto_record_row(weak.clone(), cx)
                }))
                .item(SettingItem::render({
                    let weak = weak.clone();
                    move |_, _, cx| cleanup_row(weak.clone(), cx)
                })),
        );

    // ── Library ───────────────────────────────────────────────────────────────────────
    let library = SettingPage::new("Library")
        .group(SettingGroup::new().title("Folder").item(SettingItem::render({
            let weak = weak.clone();
            move |_, _, cx| library_row(weak.clone(), cx)
        })))
        .group(
            SettingGroup::new()
                .title("Storage")
                .item(SettingItem::render(move |_, _, cx| storage_meter(weak.clone(), cx))),
        );

    page = page.page(recording).page(audio).page(automation).page(desktop).page(library);

    div().flex_1().min_w_0().h_full().child(page.into_any_element())
}

/// The audio sources as checkboxes, mirroring the stored source ids.
fn audio_sources_group(
    weak: WeakEntity<App>,
    sources: Vec<(String, String, AudioSourceKind)>,
    max_tracks: Option<usize>,
) -> SettingGroup {
    SettingGroup::new()
        .title("Sources")
        .item(SettingItem::render({
            move |_, _, cx| {
                let (selected, mix_first, running, sources_live) = weak
                    .read_with(cx, |state, _| {
                        (
                            state.audio_source_ids.clone(),
                            state.audio_mix_first,
                            state.running(),
                            state.audio_sources(),
                        )
                    })
                    .unwrap_or((Vec::new(), false, false, Vec::new()));

                let mut sources = if sources_live.is_empty() { sources.clone() } else { sources_live };
                for id in &selected {
                    if !sources.iter().any(|(known, _, _)| known == id) {
                        sources.push((id.clone(), format!("Unavailable — {id}"), AudioSourceKind::Unknown));
                    }
                }
                let mut boxes = div().flex().flex_col().gap_1();
                for (id, label, kind) in sources {
                    let checked = selected.contains(&id);
                    let next_count = selected.len() + 1;
                    let next_tracks = next_count + usize::from(mix_first && next_count > 1);
                    boxes = boxes.child(
                        Checkbox::new(SharedString::from(id.clone()))
                            .label(format!("{label} ({})", kind_label(kind)))
                            .checked(checked)
                            .disabled(running || (!checked && max_tracks.is_some_and(|max| next_tracks > max)))
                            .on_change({
                                let weak = weak.clone();
                                move |_: &bool, _: &mut Window, cx: &mut gpui_kit::App| {
                                    let id = id.clone();
                                    with_persisted(
                                        &weak,
                                        move |app, _| {
                                            if app.audio_source_ids.contains(&id) {
                                                app.audio_source_ids.retain(|value| value != &id);
                                            } else {
                                                let mut next = app.settings();
                                                next.audio_source_ids.push(id.clone());
                                                if max_tracks.is_none_or(|max| next.audio_track_count() <= max) {
                                                    app.audio_source_ids.push(id.clone());
                                                }
                                            }
                                        },
                                        cx,
                                    );
                                }
                            }),
                    );
                }
                boxes.into_any_element()
            }
        }))
        .description("Applications appear while they have an audio stream; refresh after starting sound in an app. Select only what you want recorded. Output monitors can already contain application audio; check for overlapping sources. Stop recording before changing the layout.")
}

/// The save shortcut Medal-style: the bound key or keys as keycaps, then the actions.
/// The binding itself is chosen in the desktop portal's dialog, not by pressing keys
/// into the window.
fn shortcut_row(weak: WeakEntity<App>, cx: &mut gpui_kit::App) -> Div {
    let (shortcut, error, tray, bind_pending) = weak
        .read_with(cx, |state, _| {
            (
                state.desktop.shortcut.clone(),
                state.desktop.shortcut_error.clone(),
                state.desktop.tray,
                state.pending.contains("shortcut") || state.desktop.shortcut_pending,
            )
        })
        .unwrap_or((None, None, false, false));

    let mut row = div().flex().flex_col().gap_2();
    if bind_pending {
        row = row.child(Label::new("Waiting for the desktop shortcut dialog… The current key remains active until a replacement is accepted.").text_sm());
    }
    let mut keys = div().flex().flex_row().flex_wrap().items_center().gap_1().child(
        gpui_kit::component::Icon::from(gpui_kit::assets::IconName::Keyboard)
            .size_4()
            .text_color(cx.theme().muted_foreground),
    );
    match &shortcut {
        Some(trigger) => match super::keys::save_keystroke(trigger) {
            Some(stroke) => {
                // The kit's keycap: modifiers and the key display themselves,
                // platform form included.
                keys = keys.child(Kbd::new(stroke));
            }
            None => {
                // The portal answered in a shape we do not read; show the raw
                // trigger as a tag instead of inventing a key.
                keys = keys.child(Tag::secondary().child(Label::new(trigger.clone()).text_xs()));
            }
        },
        None => keys = keys.child(Tag::secondary().child(Label::new("not set").text_xs())),
    }
    row = row.child(keys.child(
        Button::new("configure-shortcut").label("Change…").small().disabled(bind_pending).on_click(
            {
                let weak = weak.clone();
                move |_: &_, _: &mut Window, cx: &mut gpui_kit::App| {
                    with_state(&weak, |app, cx| app.request(Command::ConfigureShortcut, cx), cx);
                }
            },
        ),
    ));
    if shortcut.is_some() {
        row = row.child(
            Button::new("disable-shortcut")
                .label("Remove key")
                .small()
                .ghost()
                .disabled(bind_pending)
                .on_click({
                    let weak = weak.clone();
                    move |_: &_, _: &mut Window, cx: &mut gpui_kit::App| {
                        with_state(&weak, |app, cx| app.request(Command::DisableShortcut, cx), cx);
                    }
                }),
        );
    }
    if let Some(error) = error {
        row = row.child(Label::new(error).text_xs());
    }
    row = row.child(
        Label::new(if tray {
            "Tray active. Closing this window keeps the recorder running."
        } else {
            "No tray host detected. Reopen Clip from the launcher to reach the recorder."
        })
        .text_xs(),
    );
    let notification_error =
        weak.read_with(cx, |state, _| state.desktop.notification_error.clone()).ok().flatten();
    if let Some(error) = notification_error {
        row = row.child(Label::new(error).text_xs());
    } else if weak.read_with(cx, |state, _| state.desktop.notifications).unwrap_or(false) {
        row = row.child(Label::new("Desktop notifications are quiet by default. Quit Clip stops recording and closes the window; closing only the window keeps Clip running.").text_xs());
    }
    row
}

impl App {
    fn save_diagnostics(&mut self, cx: &mut Context<Self>) {
        if !self.pending.insert("diagnostics") {
            return;
        }
        let directory = std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let picker = cx.prompt_for_new_path(&directory, Some("clip-diagnostics.json"));
        let work = cx.background_spawn(async move {
            let path = picker.await??;
            if let Some(path) = path {
                crate::core::diagnostics::collect().save(&path)?;
                Ok::<_, anyhow::Error>(Some(path))
            } else {
                Ok(None)
            }
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |app, cx| {
                app.pending.remove("diagnostics");
                match result {
                    Ok(Some(path)) => {
                        app.message = Some(format!("Diagnostics saved to {}", path.display()));
                        app.error = None;
                    }
                    Ok(None) => {}
                    Err(error) => {
                        app.message = None;
                        app.error = Some(format!("Could not save diagnostics: {error:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

/// The library folder with the folder picker of the platform.
fn library_row(weak: WeakEntity<App>, cx: &mut gpui_kit::App) -> Div {
    let (root, locked) = weak
        .read_with(cx, |state, _| {
            (state.library_root.clone(), state.running() || state.job.running)
        })
        .unwrap_or_default();

    let mut row = div().flex().flex_col().gap_2();
    row = row.child(Label::new(if root.is_empty() { "…".into() } else { root }));
    row = row.child(
        Button::new("choose-library").label("Choose folder…").small().disabled(locked).on_click({
            let weak = weak.clone();
            move |_: &_, _: &mut Window, cx: &mut gpui_kit::App| {
                let picker = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some("Choose recordings folder".into()),
                });
                let weak = weak.clone();
                cx.spawn(async move |ax: &mut gpui_kit::AsyncApp| {
                    if let Ok(Ok(Some(paths))) = picker.await {
                        if let Some(path) = paths.first() {
                            let root: String = path.to_string_lossy().into();
                            let _ = weak.update(ax, |app, cx| {
                                app.request(Command::SetLibrary { root }, cx);
                            });
                        }
                    }
                })
                .detach();
            }
        }),
    );
    row = row.child(Label::new(
        "Clips are filed under the detected game inside this folder; desktop replays go under Desktop.",
    )
    .text_xs());
    row
}

/// The automatic recording switch: the watcher starts a session on a detected game.
fn auto_record_row(weak: WeakEntity<App>, cx: &mut gpui_kit::App) -> Div {
    let (auto, running) = weak
        .read_with(cx, |state, _| (state.auto_record, state.running()))
        .unwrap_or((false, false));
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            Checkbox::new("auto-record")
                .label("Record when a game is detected")
                .checked(auto)
                .disabled(running)
                .on_change({
                    let weak = weak.clone();
                    move |_: &_, _: &mut Window, cx: &mut gpui_kit::App| {
                        with_persisted(
                            &weak,
                            move |app, _| {
                                app.auto_record = !auto;
                            },
                            cx,
                        );
                    }
                }),
        )
        .child(Label::new(
            "The session starts a few seconds after the game shows up, and is saved and stopped \
             again once the game is gone for about ten seconds. Manual recordings are never \
             touched.",
        )
        .text_xs())
}

/// The cleanup budget as fixed choices; zero keeps everything.
fn cleanup_row(weak: WeakEntity<App>, cx: &mut gpui_kit::App) -> Div {
    let keep = weak.read_with(cx, |state, _| state.keep_gb).unwrap_or(0);
    let choices = [(0u32, "Keep everything"), (1, "1 GB"), (2, "2 GB"), (5, "5 GB"), (10, "10 GB")];
    let mut pills = div().flex().flex_row().flex_wrap().items_center().gap_1();
    for (gigabytes, label) in choices {
        let mut button = Button::new(SharedString::from(format!("keep-{gigabytes}")))
            .label(label.to_string())
            .small();
        if keep == gigabytes {
            button = button.primary();
        }
        button = button.on_click({
            let weak = weak.clone();
            move |_: &_, _: &mut Window, cx: &mut gpui_kit::App| {
                with_persisted(
                    &weak,
                    move |app, _| {
                        app.keep_gb = gigabytes;
                    },
                    cx,
                );
            }
        });
        pills = pills.child(button);
    }
    div().flex().flex_col().gap_2().child(pills).child(
        Label::new(
            "After every save the oldest, unstarred clips give way once the library is over the \
             budget. Favorites are never removed.",
        )
        .text_xs(),
    )
}

/// The storage meter of the library: what is used and what is left on the disk.
fn storage_meter(weak: WeakEntity<App>, cx: &mut gpui_kit::App) -> Div {
    let (used, free, refreshing) = weak
        .read_with(cx, |state, _| {
            (state.library_used, state.library_free, state.pending.contains("other"))
        })
        .unwrap_or((None, None, false));
    let write = |used: Option<u64>| match used {
        Some(bytes) if bytes >= 1 << 30 => format!("{:.1} GB", bytes as f64 / (1 << 30) as f64),
        Some(bytes) => format!("{} MB", (bytes as f64 / (1 << 20) as f64).round() as u64),
        None => "…".into(),
    };
    let mut row = div().flex().flex_row().flex_wrap().items_center().gap_2();
    row = row.child(Label::new(format!("Library: {}", write(used))).text_sm()).child(
        Label::new(match free {
            Some(bytes) => format!("Free: {}", write(Some(bytes))),
            None => "Free space unknown".into(),
        })
        .text_sm(),
    );
    row = row.child(
        Button::new("refresh-storage").label("Refresh").small().disabled(refreshing).on_click({
            let weak = weak.clone();
            move |_: &_, _: &mut Window, cx: &mut gpui_kit::App| {
                let _ = weak.update(cx, |app, cx| {
                    app.request(crate::core::contract::Command::LibraryRoot, cx);
                });
            }
        }),
    );
    div().flex().flex_col().gap_2().child(row).child(
        Label::new(
            "Numbers are measured when the page loads and after the library folder changes.",
        )
        .text_xs(),
    )
}
