//! Single-clip native editor. All controls come from GPUI Kit.
use super::{waveform, App, View};
use crate::core::contract::Command;
use gpui_kit::component::{
    alert::Alert, button::Button, checkbox::Checkbox, group_box::GroupBox, kbd::Kbd, label::Label,
    progress::Progress, slider::Slider, spinner::Spinner, toolbar::Toolbar, ActiveTheme,
    Disableable, Sizable,
};
use gpui_kit::*;
pub(super) fn editor_view(app: &App, window: &mut Window, cx: &mut Context<App>) -> Div {
    let Some(editor) = &app.editor else {
        // The prepared answer is still in flight; the kit's spinner marks the wait
        // instead of a bare line of text.
        return div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .py_16()
            .child(Spinner::new().small())
            .child(Label::new("Preparing clip…").text_color(cx.theme().muted_foreground));
    };
    let mut column = div().flex().flex_col().gap_3();
    if let Some(error) = &app.preview_error {
        column = column.child(Alert::error("preview-error", error.clone()));
    }
    column = column.child(
        Toolbar::new("editor-header")
            .child(Button::new("back").label("Back").on_click(cx.listener(|app, _, _, cx| {
                // Explicit navigation away: unlike the titlebar arrows this ends the
                // editing session and saves the pending edits.
                app.show(View::Clips, cx);
            })))
            .content(
                Label::new(editor.clip.game.clone().unwrap_or_else(|| "Recording".into()))
                    .text_lg(),
            )
            .child(
                Button::new("undo")
                    .label("Undo")
                    .disabled(!editor.history.can_undo())
                    // The binding hints match the window's real key handling.
                    .child(Kbd::new(super::keys::binding("z", true)))
                    .on_click(cx.listener(|app, _, window, cx| app.undo(false, window, cx))),
            )
            .child(
                Button::new("redo")
                    .label("Redo")
                    .disabled(!editor.history.can_redo())
                    .child(Kbd::new(super::keys::binding("y", true)))
                    .on_click(cx.listener(|app, _, window, cx| app.undo(true, window, cx))),
            )
            .child(Button::new("export").label("Export MP4").disabled(app.job.running).on_click(
                cx.listener(|app, _, _, cx| {
                    if let Some(editor) = &app.editor {
                        app.request(Command::ExportClip { edits: editor.model() }, cx);
                    }
                }),
            ))
            .child(
                Button::new("cover-here")
                    .label("Cover at playhead")
                    .tooltip("Make this frame the tile's picture")
                    .disabled(app.job.running || app.pending.contains("cover"))
                    .on_click(cx.listener(|app, _, _, cx| {
                        let Some(editor) = app.editor.as_ref() else { return };
                        let seconds = editor.playhead;
                        let clip_id = editor.clip.clip_id.clone();
                        app.request(Command::SetCover { clip_id, seconds }, cx);
                    })),
            ),
    );
    if let Some(image) = &editor.image {
        // The stage matches real video frames; `Contain` letterboxes instead of cropping.
        column =
            column.child(img(image.clone()).object_fit(ObjectFit::Contain).w_full().h(px(360.0)));
    } else {
        column = column.child(Alert::info("loading", "Decoding video preview…"));
    }
    if let Some(seek) = &editor.seek_control {
        if editor.playing && (seek.read(cx).value().start() - editor.playhead as f32).abs() > 0.03 {
            seek.update(cx, |s, cx| s.set_value(editor.playhead as f32, window, cx));
        }
        column = column.child(Slider::new(seek).accessibility_label("Playback position"));
    }
    column = column.child(
        Toolbar::new("transport")
            .child(
                Button::new("play")
                    .label(if editor.playing { "Pause" } else { "Play" })
                    .disabled(editor.player.is_none())
                    .child(Kbd::new(super::keys::binding("space", false)))
                    .on_click(cx.listener(|app, _, _, cx| app.toggle_play(cx))),
            )
            .content(Label::new(format!(
                "{:.2} / {:.2} s",
                editor.playhead, editor.prepared.duration_seconds
            )))
            .content(Label::new(format!(
                "Keep {:.2}–{:.2} s ({:.2} s)",
                editor.trim_start,
                editor.trim_end,
                editor.trim_end - editor.trim_start
            ))),
    );
    if let Some(trim) = &editor.trim_control {
        column = column.child(
            GroupBox::new()
                .title(Label::new("Trim — drag either end"))
                .child(Slider::new(trim).accessibility_label("Trim range")),
        );
    }
    for track in &editor.prepared.tracks {
        let index = track.stream_index;
        let mut header = div()
            .flex()
            .items_center()
            .gap_3()
            .child(div().w_56().child(Label::new(track.label.clone())))
            .child(
                Checkbox::new(SharedString::from(format!("mute-{index}")))
                    .label("Mute")
                    .checked(*editor.mutes.get(&index).unwrap_or(&false))
                    .on_change(cx.listener(move |app, muted, _, cx| {
                        if let Some(editor) = &mut app.editor {
                            editor.remember();
                            editor.mutes.insert(index, *muted);
                            editor.sync_mix();
                        }
                        cx.notify();
                    })),
            );
        if let Some(control) = editor.controls.get(&index) {
            header = header.child(
                Slider::new(control).accessibility_label(format!("{} gain", track.label)).w_56(),
            );
        }
        header = header.child(Label::new(format!(
            "{:+.0} dB",
            editor.gains.get(&index).copied().unwrap_or(0.0)
        )));
        column = column.child(GroupBox::new().child(header).child(
            // The lane height is for the waveform's own canvas; it draws the peaks raster.
            div().h_12().w_full().overflow_hidden().child(waveform::view(track.peaks.clone())),
        ));
    }
    // The ducking preset appears only where a microphone track exists next to others.
    if editor.mic_stream.is_some() && editor.prepared.tracks.len() > 1 {
        column = column.child(
            GroupBox::new().title(Label::new("Mix preset")).child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(Label::new("Press the game audio down while the mic is loud"))
                    .child(
                        Checkbox::new("duck-under-mic")
                            .label("Duck under mic")
                            .checked(editor.duck)
                            .disabled(app.job.running)
                            .on_change(cx.listener(move |app, pressed, _, cx| {
                                if let Some(editor) = &mut app.editor {
                                    editor.remember();
                                    editor.duck = *pressed;
                                    editor.sync_mix();
                                }
                                cx.notify();
                            })),
                    ),
            ),
        );
    }
    if app.job.running {
        column = column
            .child(Progress::new("export-progress").value((app.job.progress * 100.0) as f32))
            .child(
                Button::new("cancel-export")
                    .label("Cancel export")
                    .on_click(cx.listener(|app, _, _, cx| app.request(Command::CancelJob, cx))),
            );
    }
    column.child(Label::new(
        "Original recording stays unchanged. Exports go into the Exports folder.",
    ))
}
