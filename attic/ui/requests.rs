//! The interface's controller bridge. Blocking socket work stays off the UI thread.

use gpui_kit::{AppContext, Context};

use super::{App, EditorState, View};
use crate::core::client::send_to_controller;
use crate::core::contract::{
    AudioSourceKind, CaptureStatus, CaptureTargetKind, ClipSummary, Command, Reply,
};
use crate::ui::notifications::NoticeKind;

impl App {
    pub(super) fn request(&mut self, command: Command, cx: &mut Context<Self>) {
        if self.desktop.quitting {
            return;
        }
        let key = match &command {
            Command::Status => "status",
            Command::Capabilities => "capabilities",
            Command::ListClips => "clips",
            Command::SetFavorite { .. } => "favorite",
            Command::ClipShots { .. } => "shots",
            Command::SetCover { .. } => "cover",
            Command::StartCapture { .. }
            | Command::StartConfiguredCapture
            | Command::StopCapture
            | Command::SaveClip { .. } => "recorder",
            Command::OpenClip { .. } => "prepare",
            Command::ExportClip { .. } | Command::ExportMontage { .. } => "export",
            Command::JobStatus => "job",
            Command::Thumbnail { .. } => "thumbnail",
            Command::Shutdown => "shutdown",
            Command::ConfigureShortcut | Command::DisableShortcut => "shortcut",
            _ => "other",
        };
        if !self.pending.insert(key) {
            return;
        }
        if key == "export" {
            self.job = crate::core::contract::JobStatus { running: true, ..Default::default() };
        }
        let clip_revision = self.clip_revision;
        let thumbnail_id = match &command {
            Command::Thumbnail { clip_id } => Some(clip_id.clone()),
            _ => None,
        };
        let work = cx.background_spawn(async move { send_to_controller(&command).await });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            // Closing the window may drop the view before the request finishes.
            let _ = this.update(cx, |app, cx| {
                app.pending.remove(key);
                if app.desktop.quitting { return; }
                if key == "prepare" && app.clip_revision != clip_revision {
                    return;
                }
                if let Some(id) = &thumbnail_id {
                    let error = match &result {
                        Ok(Reply::Error { message }) => Some(message.clone()),
                        Err(error) => Some(format!("{error:#}")),
                        _ => None,
                    };
                    if let Some(error) = error {
                        app.thumbnail_errors.insert(id.clone(), error);
                        cx.notify();
                        return;
                    }
                }
                let refresh_library = matches!(&result, Ok(Reply::Status { state })
                    if app.state.is_some() && state.last_saved.as_ref().map(|clip| &clip.clip_id)
                        != app.state.as_ref().and_then(|state| state.last_saved.as_ref()).map(|clip| &clip.clip_id));
                // The notice comes first, it reports what the reply means.
                match &result {
                    Ok(Reply::Exported { path, duration_seconds }) => {
                        app.notify(
                            NoticeKind::Success,
                            format!("Export ready · {duration_seconds:.1}s"),
                            Some(path.clone()),
                        );
                    }
                    Ok(Reply::Deleted { .. }) => {
                        app.notify(NoticeKind::Info, "Recording deleted", None);
                    }
                    Ok(Reply::Error { message }) => {
                        let title = match key {
                            "export" => "Export failed",
                            "prepare" => "Couldn't open recording",
                            _ => "Recorder error",
                        };
                        app.notify_failed(title, message);
                    }
                    _ => {}
                }
                match result {
                    Ok(Reply::Error { message }) if key == "prepare" => app.preview_error = Some(message),
                    Ok(reply) => app.apply_reply(reply),
                    Err(error) => {
                        if key == "prepare" {
                            app.preview_error = Some(format!("{error:#}"));
                        } else {
                            app.message = None;
                            app.error = Some(format!("{error:#}"));
                        }
                    }
                }
                // `--open <clip id>` resolved against the listing: dispatch with the
                // context the reply handling does not have.
                if let Some(clip_id) = app.queued_open.take() {
                    app.open_clip(clip_id, View::Editor, cx);
                }
                if key == "prepare" && app.preview_error.is_none() {
                    app.init_preview(cx);
                }
                if key == "recorder" || refresh_library {
                    // A saved clip has to show up in the gallery.
                    app.load_clips(cx);
                }
                if key == "export" {
                    app.job.running = false;
                }
                if key == "shutdown" && app.error.is_none() {
                    cx.quit();
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn apply_reply(&mut self, reply: Reply) {
        match reply {
            Reply::Capabilities { capabilities } => {
                // The stored target may not survive a reboot: when the id is unknown pick
                // a monitor again.
                let known =
                    capabilities.capture_targets.iter().any(|target| target.id == self.target_id);
                if !known {
                    if let Some(target) = capabilities
                        .capture_targets
                        .iter()
                        .find(|target| target.kind == CaptureTargetKind::Monitor)
                        .or_else(|| capabilities.capture_targets.first())
                    {
                        self.target_id = target.id.clone();
                    }
                }
                // A stored quality must still be an offered one, else the index wins.
                if let Some(quality) = self.stored_quality {
                    if !capabilities.qualities.contains(&quality) {
                        self.stored_quality = None;
                    }
                }
                if self.stored_quality.is_none() {
                    self.stored_quality = capabilities.qualities.get(self.quality_index).copied();
                }
                self.capabilities = Some(capabilities);
                self.persist_settings();
            }
            Reply::Status { state } => {
                if state.status == CaptureStatus::Failed {
                    self.error = state.error.clone();
                }
                // The status poll is the one place every save is seen, from the tray and
                // from the interface alike. The first poll sets the baseline silently.
                if let Some(saved) = &state.last_saved {
                    let seen = self.save_toast.as_deref() == Some(saved.clip_id.as_str());
                    if self.state.is_some() && !seen {
                        self.notify_saved(saved.duration_seconds, &saved.path);
                    }
                    if !seen {
                        self.save_toast = Some(saved.clip_id.clone());
                    }
                }
                // A recorder that fails on its own has to be announced.
                if state.status == CaptureStatus::Failed
                    && self
                        .state
                        .as_ref()
                        .is_some_and(|before| before.status != CaptureStatus::Failed)
                {
                    self.notify(
                        NoticeKind::Warning,
                        "Recording stopped unexpectedly",
                        state.error.clone(),
                    );
                }
                if !self.settings_loaded {
                    if let Some(settings) = &state.settings {
                        self.target_id = settings.target_id.clone();
                        self.audio_source_ids = settings.audio_source_ids.clone();
                        self.audio_mix_first = settings.audio_mix_first;
                        self.replay_seconds = settings.replay_seconds;
                        self.bitrate_kbps = settings.video_bitrate_kbps;
                        if let Some(caps) = &self.capabilities {
                            self.quality_index = caps
                                .qualities
                                .iter()
                                .position(|q| {
                                    q.width == settings.quality.width
                                        && q.height == settings.quality.height
                                        && q.fps == settings.quality.fps
                                })
                                .unwrap_or(2);
                        }
                    }
                    self.settings_loaded = true;
                }
                self.state = Some(state);
            }
            Reply::Started { state } => {
                self.state = Some(state);
                self.message = Some("Recording started.".into());
                self.error = None;
                self.notify(NoticeKind::Info, "Recording started", None);
            }
            Reply::Stopped => {
                if let Some(state) = &mut self.state {
                    state.status = CaptureStatus::Stopped;
                    state.started_at_unix = None;
                    state.available_seconds_estimate = 0;
                }
                self.message = Some("Recording stopped.".into());
                self.error = None;
            }
            Reply::Saved { result } => {
                self.message = Some(format!("Saved {:.1}s.", result.duration_seconds));
                self.error = None;
            }
            Reply::Clips { clips } => {
                self.clips = clips;
                // `--open <clip id>`: the first listing that holds the clip opens it.
                if let Some(wanted) = self.pending_open.take() {
                    let found = self.clips.iter().find(|clip| {
                        clip.clip_id == wanted
                            || std::path::Path::new(&clip.path)
                                .file_name()
                                .and_then(|name| name.to_str())
                                .is_some_and(|name| name == wanted)
                            || clip.path.ends_with(&wanted)
                    });
                    match found {
                        Some(clip) => self.queued_open = Some(clip.clip_id.clone()),
                        None => {
                            self.error =
                                Some(format!("The recording '{}' is not in the library", wanted));
                        }
                    }
                }
            }
            Reply::ClipPrepared { clip } => {
                let summary = self
                    .clips
                    .iter()
                    .find(|candidate| candidate.clip_id == clip.clip_id)
                    .cloned()
                    .unwrap_or_else(|| ClipSummary {
                        clip_id: clip.clip_id.clone(),
                        path: clip.path.clone(),
                        created_at_unix: 0,
                        duration_seconds: clip.duration_seconds,
                        width: clip.width,
                        height: clip.height,
                        fps: 30,
                        audio_labels: clip.tracks.iter().map(|track| track.label.clone()).collect(),
                        game: None,
                        favorite: false,
                    });
                let gains = clip.tracks.iter().map(|track| (track.stream_index, 0.0)).collect();
                let mutes = clip.tracks.iter().map(|track| (track.stream_index, false)).collect();
                // The ducking preset knows which track is the microphone only from what
                // the engine's source kinds said; with unknown kinds it stays off.
                let duck = clip
                    .tracks
                    .iter()
                    .position(|track| track.source_kind == Some(AudioSourceKind::Input))
                    .map(|position| clip.tracks[position].stream_index);
                self.editor = Some(EditorState {
                    trim_end: clip.duration_seconds,
                    clip: summary,
                    prepared: clip,
                    playhead: 0.0,
                    playing: false,
                    trim_start: 0.0,
                    gains,
                    mutes,
                    duck: false,
                    mic_stream: duck,
                    player: None,
                    image: None,
                    image_time: -1.0,
                    controls: Default::default(),
                    seek_control: None,
                    trim_control: None,
                    listeners: Vec::new(),
                    history: Default::default(),
                    dirty: false,
                    volume: 1.0,
                    muted: false,
                    volume_control: None,
                });
                // The editor counts as a visited view, so the titlebar's arrows can
                // come back to the gallery afterwards.
                self.push_history(self.clip_destination);
                self.view = self.clip_destination;
                self.preview_error = None;
            }
            Reply::Exported { path, .. } => {
                self.message = Some(format!("Exported to {path}"));
                self.error = None;
            }
            Reply::Error { message } => {
                self.message = None;
                self.error = Some(message);
            }
            Reply::Job { status } => self.job = status,
            Reply::Desktop { status } => self.desktop = status,
            Reply::Library { root, used_bytes, free_bytes } => {
                self.library_root = root;
                self.library_used = used_bytes;
                self.library_free = free_bytes;
            }
            Reply::Deleted { clip_id } => {
                self.clips.retain(|clip| clip.clip_id != clip_id);
                self.thumbnails.remove(&clip_id);
                self.thumbnail_done.remove(&clip_id);
                self.thumbnail_errors.remove(&clip_id);
                self.shots.remove(&clip_id);
                self.selected.remove(&clip_id);
                if self.editor.as_ref().is_some_and(|editor| editor.clip.clip_id == clip_id) {
                    self.editor = None;
                    // A deleted open clip forces the move; it goes on the trail so the
                    // arrows stay coherent with where the interface is.
                    self.push_history(View::Clips);
                    self.view = View::Clips;
                }
                self.notify(NoticeKind::Info, "Recording deleted", None);
            }
            Reply::Thumbnail { clip_id, path } => {
                self.thumbnail_errors.remove(&clip_id);
                self.thumbnails.insert(clip_id, path);
            }
            Reply::Shots { clip_id, paths } => {
                self.shots.insert(clip_id, paths);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::App;
    use crate::core::contract::{
        CaptureSettings, CaptureState, CaptureStatus, PreparedClip, PreparedTrack, Reply,
    };
    use crate::ui::View;

    #[test]
    fn stopping_updates_the_displayed_recorder_state() {
        let mut app = App::new();
        app.state = Some(CaptureState {
            status: CaptureStatus::Filling,
            settings: Some(CaptureSettings::default()),
            buffer_seconds: 300,
            available_seconds_estimate: 12,
            started_at_unix: Some(1),
            last_saved: None,
            error: None,
            detected_game: None,
        });

        app.apply_reply(Reply::Stopped);

        assert!(!app.running());
        assert_eq!(app.state.as_ref().unwrap().available_seconds_estimate, 0);
    }

    #[test]
    fn a_prepared_clip_opens_the_editor_with_independent_track_defaults() {
        let mut app = App::new();
        app.apply_reply(Reply::ClipPrepared {
            clip: PreparedClip {
                clip_id: "clip-test".into(),
                path: "/recordings/clip-test.mp4".into(),
                duration_seconds: 12.5,
                width: 1280,
                height: 720,
                tracks: vec![PreparedTrack {
                    stream_index: 2,
                    label: "Microphone".into(),
                    audio_path: "/cache/track-2.wav".into(),
                    peaks: vec![],
                    peaks_per_second: 100.0,
                    duration_seconds: 12.5,
                    source_kind: None,
                }],
            },
        });

        assert_eq!(app.view, View::Editor);
        let editor = app.editor.as_ref().unwrap();
        assert_eq!(editor.trim_end, 12.5);
        assert_eq!(editor.gains.get(&2), Some(&0.0));
        assert_eq!(editor.mutes.get(&2), Some(&false));
    }

    #[test]
    fn a_failed_request_does_not_report_a_success() {
        let mut app = App::new();
        app.message = Some("An earlier save succeeded".into());
        app.apply_reply(Reply::Error { message: "Recorder unavailable".into() });

        assert_eq!(app.error.as_deref(), Some("Recorder unavailable"));
        assert!(app.message.is_none());
    }

    #[test]
    fn refreshing_clips_does_not_navigate_away_from_the_current_view() {
        let mut app = App::new();
        app.view = View::Editor;
        app.apply_reply(Reply::Clips { clips: vec![] });

        assert_eq!(app.view, View::Editor);
    }

    #[test]
    fn listening_volume_and_mute_do_not_change_the_edit_or_export_model() {
        let mut app = App::new();
        app.clip_destination = View::Viewer;
        app.apply_reply(Reply::ClipPrepared { clip: PreparedClip {
            clip_id: "volume-test".into(), path: "/recordings/volume-test.mp4".into(),
            duration_seconds: 12.0, width: 1280, height: 720,
            tracks: vec![PreparedTrack { stream_index: 2, label: "Microphone".into(),
                audio_path: "/cache/mic.wav".into(), peaks: vec![], peaks_per_second: 100.0,
                duration_seconds: 12.0, source_kind: None }],
        }});
        assert_eq!(app.view, View::Viewer);
        let editor = app.editor.as_mut().unwrap();
        editor.volume = 0.5;
        let tracks = editor.playback_tracks();
        assert!((tracks[0].gain_db + 6.0206).abs() < 0.001);
        editor.muted = true;
        assert!(editor.playback_tracks()[0].muted);
        assert!(!editor.model().tracks[0].muted);
        assert_eq!(editor.model().tracks[0].gain_db, 0.0);
        assert!(!editor.dirty);
    }
}
