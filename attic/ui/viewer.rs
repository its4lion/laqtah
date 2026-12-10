//! Readonly viewing uses the existing clip transport; Kit owns all control behavior.
use super::{clips, App, View};
use crate::core::contract::Command;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    alert::Alert, button::{Button, ButtonVariants}, label::Label, slider::Slider,
    spinner::Spinner, ActiveTheme, Disableable, Sizable,
};
use gpui_kit::*;

actions!(clip_viewer, [TogglePlayback, SeekBackward, SeekForward, ToggleMute, CloseViewer]);

pub(super) fn init(cx: &mut gpui_kit::App) {
    cx.bind_keys([
        KeyBinding::new("space", TogglePlayback, Some("ClipViewer")),
        KeyBinding::new("left", SeekBackward, Some("ClipViewer")),
        KeyBinding::new("right", SeekForward, Some("ClipViewer")),
        KeyBinding::new("m", ToggleMute, Some("ClipViewer")),
        KeyBinding::new("escape", CloseViewer, Some("ClipViewer")),
    ]);
}

impl App {
    pub(super) fn open_clip(&mut self, clip_id: String, destination: View, cx: &mut Context<Self>) {
        if self.pending.contains("prepare") || self.desktop.quitting {
            return;
        }
        self.close_editor();
        self.opened_clip_id = Some(clip_id.clone());
        self.clip_destination = destination;
        self.preview_error = None;
        self.hovered = None;
        self.push_history(destination);
        self.view = destination;
        self.request(Command::OpenClip { clip_id }, cx);
        cx.notify();
    }

    pub(super) fn view_clip(&mut self, clip_id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending.contains("prepare") {
            return;
        }
        self.gallery_focus = window.focused(cx);
        self.open_clip(clip_id, View::Viewer, cx);
        if let Some(focus) = &self.focus {
            focus.focus(window, cx);
        }
    }

    fn close_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show(View::Clips, cx);
        if let Some(focus) = self.gallery_focus.take().or_else(|| self.focus.clone()) {
            focus.focus(window, cx);
        }
    }

    fn edit_viewed_clip(&mut self, cx: &mut Context<Self>) {
        if self.editor.is_none() {
            return;
        }
        if let Some(editor) = &mut self.editor {
            if let Some(player) = &mut editor.player {
                player.pause();
            }
            editor.playing = false;
        }
        self.view = View::Editor;
        self.clip_destination = View::Editor;
        self.push_history(View::Editor);
        // Reuse the prepared tracks, but only load editable sidecar state on entering Edit.
        self.init_preview(cx);
        cx.notify();
    }

    fn skip_playback(&mut self, seconds: f64, cx: &mut Context<Self>) {
        if let Some(editor) = &self.editor {
            let at = (editor.playhead + seconds).clamp(editor.trim_start, editor.trim_end);
            self.seek(at, cx);
        }
    }

    fn toggle_listening_mute(&mut self, cx: &mut Context<Self>) {
        if let Some(editor) = &mut self.editor {
            editor.muted = !editor.muted;
            editor.sync_mix();
            cx.notify();
        }
    }
}

pub(super) fn playback_actions(root: Stateful<Div>, view: View, cx: &mut Context<App>) -> Stateful<Div> {
    if view != View::Viewer {
        return root;
    }
    root.key_context("ClipViewer")
        .on_action(cx.listener(|app, _: &TogglePlayback, _, cx| app.toggle_play(cx)))
        .on_action(cx.listener(|app, _: &SeekBackward, _, cx| app.skip_playback(-5.0, cx)))
        .on_action(cx.listener(|app, _: &SeekForward, _, cx| app.skip_playback(5.0, cx)))
        .on_action(cx.listener(|app, _: &ToggleMute, _, cx| app.toggle_listening_mute(cx)))
        .on_action(cx.listener(|app, _: &CloseViewer, window, cx| app.close_viewer(window, cx)))
}

pub(super) fn timecode(seconds: f64) -> String {
    let seconds = seconds.max(0.0) as u64;
    if seconds >= 3600 {
        format!("{}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60)
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

pub(super) fn viewer_view(app: &App, window: &mut Window, cx: &mut Context<App>) -> Div {
    let clip = app.editor.as_ref().map(|editor| &editor.clip).or_else(|| {
        app.clips.iter().find(|clip| Some(&clip.clip_id) == app.opened_clip_id.as_ref())
    });
    let title = clip.map(clips::clip_title).unwrap_or_else(|| "Recording".into());
    let header = div().flex().items_center().gap_3().flex_shrink_0()
        .child(Button::new("viewer-close").ghost().icon(IconName::ArrowLeft).label("Back to clips")
            .tooltip("Back to clips (Esc)")
            .on_click(cx.listener(|app, _, window, cx| app.close_viewer(window, cx))))
        .child(div().flex_1().min_w_0().child(Label::new(title).text_lg().truncate()))
        .child(Button::new("viewer-edit").label("Edit").disabled(app.editor.is_none())
            .on_click(cx.listener(|app, _, _, cx| app.edit_viewed_clip(cx))));
    let mut stage = div().id("viewer-stage").test_support().relative()
        .flex().items_center().justify_center().flex_1().min_h_0().w_full()
        .rounded_lg().overflow_hidden().bg(cx.theme().muted);
    if let Some(error) = &app.preview_error {
        stage = stage.child(div().flex().flex_col().gap_3().p_4()
            .child(Alert::error("viewer-error", error.clone()))
            .child(Button::new("viewer-retry").label("Retry").disabled(app.pending.contains("prepare"))
                .on_click(cx.listener(|app, _, _, cx| {
                    if let Some(id) = app.opened_clip_id.clone() {
                        app.open_clip(id, View::Viewer, cx);
                    }
                }))));
    } else if let Some(image) = app.editor.as_ref().and_then(|editor| editor.image.clone()) {
        stage = stage.child(img(image).absolute().inset_0().size_full().object_fit(ObjectFit::Contain));
    } else {
        stage = stage.child(div().flex().flex_col().items_center().gap_2()
            .child(Spinner::new().small())
            .child(Label::new(if app.pending.contains("prepare") { "Opening recording…" } else { "Loading video…" })
                .text_color(cx.theme().muted_foreground)));
    }
    let mut column = div().flex().flex_col().size_full().min_h_0().gap_3().child(header).child(stage);
    let Some(editor) = &app.editor else { return column; };
    if let Some(seek) = &editor.seek_control {
        if (seek.read(cx).value().start() - editor.playhead as f32).abs() > 0.03 {
            seek.update(cx, |state, cx| state.set_value(editor.playhead as f32, window, cx));
        }
        column = column.child(div().id("viewer-seek").test_support().flex_shrink_0().child(
            Slider::new(seek).accessibility_label("Playback position")
        ));
    }
    let available = editor.player.is_some();
    let mut transport = div().flex().items_center().gap_2().flex_shrink_0()
        .child(Button::new("viewer-play").label(if editor.playing { "Pause" } else { "Play" })
            .icon(if editor.playing { IconName::Pause } else { IconName::Play })
            .disabled(!available).tooltip("Play / pause (Space)")
            .on_click(cx.listener(|app, _, _, cx| app.toggle_play(cx))))
        .child(Button::new("viewer-backward").ghost().icon(IconName::ArrowLeft).label("5 s")
            .accessibility_label("Back 5 seconds").disabled(!available)
            .on_click(cx.listener(|app, _, _, cx| app.skip_playback(-5.0, cx))))
        .child(Button::new("viewer-forward").ghost().label("5 s").icon(IconName::ArrowRight)
            .accessibility_label("Forward 5 seconds").disabled(!available)
            .on_click(cx.listener(|app, _, _, cx| app.skip_playback(5.0, cx))))
        .child(Label::new(format!("{} / {}", timecode(editor.playhead), timecode(editor.prepared.duration_seconds)))
            .text_sm())
        .child(div().flex_1())
        .child(Button::new("viewer-mute").ghost().label(if editor.muted { "Unmute" } else { "Mute" })
            .icon(if editor.muted { IconName::VolumeX } else { IconName::Volume2 })
            .tooltip("Mute / unmute (M)")
            .on_click(cx.listener(|app, _, _, cx| app.toggle_listening_mute(cx))));
    if let Some(volume) = &editor.volume_control {
        transport = transport.child(div().id("viewer-volume").test_support().w_24()
            .child(Slider::new(volume).accessibility_label("Playback volume")));
    }
    column.child(transport)
}
