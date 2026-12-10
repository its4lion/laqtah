//! Native transport and editor state; widgets remain GPUI Kit components.
use super::{App, EditorState};
use crate::core::{
    contract::{Command, EditModel, TrackEdit},
    edits,
    playback::Player,
};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::{AppContext, Context, RenderImage, Window};
use std::sync::Arc;
impl EditorState {
    pub(super) fn model(&self) -> EditModel {
        EditModel {
            clip_id: self.clip.clip_id.clone(),
            trim_start: self.trim_start,
            trim_end: self.trim_end,
            tracks: self
                .prepared
                .tracks
                .iter()
                .map(|t| TrackEdit {
                    stream_index: t.stream_index,
                    gain_db: f64::from(*self.gains.get(&t.stream_index).unwrap_or(&0.0)),
                    muted: *self.mutes.get(&t.stream_index).unwrap_or(&false),
                })
                .collect(),
            duck_under_mic: self.duck && self.mic_stream.is_some(),
            duck_stream_index: self.mic_stream.unwrap_or(0),
            version: 1,
        }
    }
    pub(super) fn remember(&mut self) {
        let old = self.model();
        self.history.record(&old);
        self.dirty = true;
    }
    pub(super) fn sync_mix(&mut self) {
        let tracks = self.playback_tracks();
        if let Some(player) = &mut self.player {
            player.mix(&tracks);
        }
    }
    pub(super) fn playback_tracks(&self) -> Vec<TrackEdit> {
        let mut tracks = self.model().tracks;
        let level = f64::from(self.volume.max(0.001)).log10() * 20.0;
        for track in &mut tracks {
            track.muted |= self.muted || self.volume <= 0.0;
            track.gain_db += level;
        }
        tracks
    }
    fn apply(&mut self, model: &EditModel) {
        self.trim_start = model.trim_start;
        self.trim_end = model.trim_end;
        for track in &model.tracks {
            self.gains.insert(track.stream_index, track.gain_db as f32);
            self.mutes.insert(track.stream_index, track.muted);
        }
        self.duck = model.duck_under_mic;
        // The mic track is known from the recorded source kinds; the model is the
        // fallback for older edit files.
        if self.mic_stream.is_none() && model.duck_stream_index != 0 {
            self.mic_stream = Some(model.duck_stream_index);
        }
        self.sync_mix();
        self.dirty = true;
    }
}
impl App {
    pub(super) fn close_editor(&mut self) {
        // A late preparation reply must not reopen a clip after navigation/dismissal.
        self.clip_revision = self.clip_revision.wrapping_add(1);
        self.opened_clip_id = None;
        self.finish_edit_save();
        if let Some(editor) = self.editor.take() {
            // Last write follows any autosave, so an older snapshot cannot replace it later.
            if editor.dirty {
                if let Err(e) = edits::save(&editor.model()) {
                    self.error = Some(format!("Could not save edits: {e:#}"));
                }
            }
        }
    }

    fn finish_edit_save(&mut self) {
        if let Some(worker) = self.edits_worker.take() {
            match worker.join() {
                Ok(Ok(())) => {}
                Ok(Err(error)) => self.error = Some(format!("Could not save edits: {error:#}")),
                Err(_) => self.error = Some("The edit save stopped unexpectedly".into()),
            }
        }
    }
    pub(super) fn init_preview(&mut self, cx: &mut Context<Self>) {
        self.preview_error = None;
        let Some(editor) = &mut self.editor else {
            return;
        };
        if self.view == super::View::Editor {
            let model = edits::load(&editor.prepared);
            editor.apply(&model);
        }
        editor.dirty = false;
        editor.playing = false;
        editor.playhead = 0.0;
        editor.image = None;
        editor.image_time = -1.0;
        editor.listeners.clear();
        editor.controls.clear();
        match Player::open(editor.prepared.clone()) {
            Ok(player) => editor.player = Some(player),
            Err(e) => self.preview_error = Some(format!("Preview failed: {e:#}")),
        }
        for track in &editor.prepared.tracks {
            let index = track.stream_index;
            let gain = *editor.gains.get(&index).unwrap_or(&0.0);
            let control =
                cx.new(|_| SliderState::new().min(-60.0).max(12.0).step(1.0).default_value(gain));
            editor.listeners.push(cx.subscribe(&control, move |app, _, event, cx| {
                let SliderEvent::Change(value) = event else {
                    return;
                };
                if let Some(editor) = &mut app.editor {
                    let gain = value.start();
                    if editor.gains.get(&index).copied() != Some(gain) {
                        editor.remember();
                        editor.gains.insert(index, gain);
                        editor.sync_mix();
                        cx.notify();
                    }
                }
            }));
            editor.controls.insert(index, control);
        }
        let seek = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(editor.prepared.duration_seconds as f32)
                .step(1.0 / 30.0)
                .default_value(0.0)
        });
        editor.listeners.push(cx.subscribe(&seek, |app, _, event, cx| {
            let SliderEvent::Change(value) = event else {
                return;
            };
            app.seek(value.start() as f64, cx);
        }));
        editor.seek_control = Some(seek);
        let volume = cx.new(|_| {
            SliderState::new().min(0.0).max(1.0).step(0.01).default_value(editor.volume)
        });
        editor.listeners.push(cx.subscribe(&volume, |app, _, event, cx| {
            if let SliderEvent::Change(value) = event {
                if let Some(editor) = &mut app.editor {
                    editor.volume = value.start();
                    editor.sync_mix();
                    cx.notify();
                }
            }
        }));
        editor.volume_control = Some(volume);
        let trim = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(editor.prepared.duration_seconds as f32)
                .step(1.0 / 30.0)
                .default_value(editor.trim_start as f32..editor.trim_end as f32)
        });
        editor.listeners.push(cx.subscribe(&trim, |app, _, event, cx| {
            let SliderEvent::Change(value) = event else {
                return;
            };
            if let Some(editor) = &mut app.editor {
                if value.end() - value.start() >= 1.0 / 30.0 {
                    editor.remember();
                    editor.trim_start = value.start() as f64;
                    editor.trim_end = value.end() as f64;
                    cx.notify();
                }
            }
        }));
        editor.trim_control = Some(trim);
    }
    pub(super) fn toggle_play(&mut self, cx: &mut Context<Self>) {
        if let Some(editor) = &mut self.editor {
            let tracks = editor.playback_tracks();
            if let Some(player) = &mut editor.player {
                if player.playing() {
                    player.pause();
                } else {
                    if player.position() < editor.trim_start || player.position() >= editor.trim_end
                    {
                        let _ = player.seek(editor.trim_start);
                    }
                    if let Err(e) = player.play(&tracks) {
                        self.preview_error = Some(format!("{e:#}"));
                    }
                }
                editor.playing = player.playing();
            }
        }
        cx.notify();
    }
    pub(super) fn seek(&mut self, at: f64, cx: &mut Context<Self>) {
        if let Some(editor) = &mut self.editor {
            editor.playhead = at;
            if let Some(player) = &mut editor.player {
                if let Err(e) = player.seek(at) {
                    self.preview_error = Some(format!("Seek failed: {e:#}"));
                }
            }
        }
        cx.notify();
    }
    pub(super) fn undo(&mut self, redo: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = &mut self.editor {
            let current = editor.model();
            let model =
                if redo { editor.history.redo(&current) } else { editor.history.undo(&current) };
            if let Some(model) = model {
                editor.apply(&model);
                for (index, control) in &editor.controls {
                    let gain = *editor.gains.get(index).unwrap_or(&0.0);
                    control.update(cx, |s, cx| s.set_value(gain, window, cx));
                }
                if let Some(control) = &editor.trim_control {
                    control.update(cx, |s, cx| {
                        s.set_value(editor.trim_start as f32..editor.trim_end as f32, window, cx)
                    });
                }
            }
        }
        cx.notify();
    }
    pub(super) fn tick(&mut self, cx: &mut Context<Self>) {
        self.ticks += 1;
        if self.ticks.is_multiple_of(30) {
            self.sync_settings(cx);
            self.load_state(cx);
            self.request(Command::DesktopStatus, cx);
            if self.job.running {
                self.request(Command::JobStatus, cx);
            }
        }
        if self.desktop.quitting {
            self.close_editor();
            cx.quit();
            return;
        }
        if self.edits_worker.as_ref().is_some_and(|worker| worker.is_finished()) {
            self.finish_edit_save();
        }
        if self.view == super::View::Clips
            && !self.pending.contains("prepare")
            && !self.pending.contains("thumbnail")
            && !self.job.running
        {
            if let Some(clip) =
                self.clips.iter().find(|c| !self.thumbnail_done.contains(&c.clip_id))
            {
                let id = clip.clip_id.clone();
                self.thumbnail_done.insert(id.clone());
                self.request(Command::Thumbnail { clip_id: id }, cx);
            }
        }
        let mut redraw = self.view == super::View::Clips
            && self.hovered.is_some()
            && self.ticks.is_multiple_of(18);
        if let Some(editor) = &mut self.editor {
            if let Some(player) = &mut editor.player {
                player.tick();
                editor.playhead = player.position();
                editor.playing = player.playing();
                if editor.playing && editor.playhead >= editor.trim_end {
                    player.pause();
                    editor.playing = false;
                }
                if let Some(picture) = &player.picture {
                    if picture.seconds != editor.image_time {
                        if let Some(buffer) = image::RgbaImage::from_raw(
                            picture.width,
                            picture.height,
                            picture.bgra.clone(),
                        ) {
                            editor.image =
                                Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])));
                            editor.image_time = picture.seconds;
                            redraw = true;
                        }
                    }
                }
                if let Some(error) = player.error.take() {
                    self.preview_error = Some(error);
                    redraw = true;
                }
                redraw |= editor.playing;
            }
            if editor.dirty && self.ticks.is_multiple_of(10) && self.edits_worker.is_none() {
                let model = editor.model();
                match std::thread::Builder::new()
                    .name("save-edits".into())
                    .spawn(move || edits::save(&model))
                {
                    Ok(worker) => {
                        self.edits_worker = Some(worker);
                        editor.dirty = false;
                    }
                    Err(error) => self.error = Some(format!("Could not save edits: {error}")),
                }
            }
        }
        if redraw {
            cx.notify();
        }
        // Compiled into release too, like the smoke module it drives: the packaged
        // install must run the same verification flow. Without the `--smoke` flag the
        // driver checks for it and returns immediately, so this is inert in normal use.
        self.smoke_tick(cx);
    }
}
impl Drop for App {
    fn drop(&mut self) {
        self.close_editor();
    }
}
