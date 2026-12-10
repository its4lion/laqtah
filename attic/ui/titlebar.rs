//! The interface's own titlebar.
//!
//! The window runs with client side decorations, so this bar replaces the system one: it
//! identifies what the recorder and the view are doing, carries the recorder actions and
//! the window controls. Everything shown is real recorder state; nothing is displayed for
//! a feature that does not exist.

use super::{App, View};
use crate::core::contract::{Command, SaveRequest};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::{
    button::{Button, ButtonVariants},
    kbd::Kbd,
    label::Label,
    menu::{DropdownMenu, PopupMenuItem},
    tag::Tag,
    toolbar::Toolbar,
    ActiveTheme, Disableable, Sizable, Size,
};
use gpui_kit::*;

/// Reaches the interface from inside a menu item's click, and saves the change.
fn menu_app(cx: &mut gpui_kit::App, change: impl FnOnce(&mut App, &mut Context<App>) + 'static) {
    if let Some(entity) = cx.global::<super::AppRef>().0.upgrade() {
        entity.update(cx, |app, cx| {
            if app.running() || app.pending.contains("recorder") || app.desktop.quitting {
                app.error = Some(
                    "Stop recording before changing recording options; the replay buffer was kept"
                        .into(),
                );
                cx.notify();
                return;
            }
            change(app, cx);
            app.persist_settings();
            cx.notify();
        });
    }
}

/// The interface's titlebar.
pub(super) fn titlebar_view(
    app: &mut App,
    _window: &mut Window,
    cx: &mut Context<App>,
) -> Stateful<Div> {
    let running = app.running();
    let options_locked = running || app.pending.contains("recorder") || app.desktop.quitting;
    // While the recorder runs it is the identity of the window; while it waits the view
    // names what is on screen.
    let heading = if running {
        app.state
            .as_ref()
            .and_then(|state| state.settings.as_ref())
            .and_then(|settings| settings.game_name.clone())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| "Desktop".into())
    } else {
        // While it waits the bar shows what the recorder would capture next: the game the
        // compositor reported, or what this view is.
        app.state
            .as_ref()
            .and_then(|state| state.detected_game.clone())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| match app.view {
                View::Clips => "Clips".into(),
                View::Settings => "Settings".into(),
                View::Editor => "Editor".into(),
                View::Viewer => "Viewer".into(),
            })
    };

    // The whole window follows a drag of the empty chrome.
    let drag = cx.listener(|_, _: &gpui_kit::MouseDownEvent, window, _| {
        window.start_window_move();
    });

    // The quick target and quality menus replace the passive chips: every label is a
    // live choice for the next session, like on Medal.
    let mut quick = div().flex().flex_row().items_center().gap_1();
    if let Some(current) = app.capabilities.as_ref().and_then(|capabilities| {
        capabilities
            .capture_targets
            .iter()
            .find(|target| target.id == app.target_id)
            .map(|target| target.label.clone())
    }) {
        quick = quick.child(
            Button::new("quick-target")
                .disabled(options_locked)
                .label(current)
                .ghost()
                .small()
                .tooltip("What the next recording captures")
                .dropdown_menu(|menu, _, cx| {
                    if let Some(entity) = cx.global::<super::AppRef>().0.upgrade() {
                        entity.read_with(cx, |app, _| {
                            let mut built = menu;
                            let Some(capabilities) = app.capabilities.as_ref() else {
                                return built;
                            };
                            let kind_icon =
                                |kind: crate::core::contract::CaptureTargetKind| match kind {
                                    crate::core::contract::CaptureTargetKind::Monitor => {
                                        IconName::Monitor
                                    }
                                    crate::core::contract::CaptureTargetKind::Portal => {
                                        IconName::MonitorDot
                                    }
                                    crate::core::contract::CaptureTargetKind::Window => {
                                        IconName::AppWindow
                                    }
                                };
                            for target in &capabilities.capture_targets {
                                let chosen = target.id.clone();
                                let kind = kind_icon(target.kind);
                                let label = target.label.clone();
                                built = built.item(
                                    PopupMenuItem::new(label)
                                        .icon(kind)
                                        .checked(app.target_id == target.id)
                                        .on_click(move |_, _, cx| {
                                            let chosen = chosen.clone();
                                            menu_app(cx, move |app, _| {
                                                app.target_id = chosen;
                                            });
                                        }),
                                );
                            }
                            built
                        })
                    } else {
                        menu
                    }
                }),
        );
    }
    if !app
        .capabilities
        .as_ref()
        .map(|capabilities| capabilities.qualities.is_empty())
        .unwrap_or(true)
    {
        let current = app
            .stored_quality
            .or_else(|| {
                app.capabilities
                    .as_ref()
                    .and_then(|capabilities| capabilities.qualities.get(app.quality_index).copied())
            })
            .map(|quality| quality.label())
            .unwrap_or_default();
        quick = quick.child(
            Button::new("quick-quality")
                .disabled(options_locked)
                .label(current)
                .ghost()
                .small()
                .tooltip("Quality of the next recording")
                .dropdown_menu(|menu, _, cx| {
                    if let Some(entity) = cx.global::<super::AppRef>().0.upgrade() {
                        entity.read_with(cx, |app, _| {
                            let mut built = menu;
                            let Some(capabilities) = app.capabilities.as_ref() else {
                                return built;
                            };
                            let current = app
                                .stored_quality
                                .or_else(|| capabilities.qualities.get(app.quality_index).copied())
                                .map(|quality| quality.label())
                                .unwrap_or_default();
                            for quality in &capabilities.qualities {
                                let label = quality.label();
                                let chosen = *quality;
                                built = built.item(
                                    PopupMenuItem::new(label.clone())
                                        .checked(current == label)
                                        .on_click(move |_, _, cx| {
                                            menu_app(cx, move |app, _| {
                                                app.stored_quality = Some(chosen);
                                            });
                                        }),
                                );
                            }
                            built
                        })
                    } else {
                        menu
                    }
                }),
        );
    }
    // The arrows move along the visited views like Medal's toolbar does. The editor
    // stays behind them (paused, not closed), so Forward comes back to it.
    let history_nav = Toolbar::new("history-nav")
        .child(
            Button::new("nav-back")
                .icon(IconName::ArrowLeft)
                .ghost()
                .small()
                .tooltip("Back")
                .disabled(!app.can_back())
                .on_click(cx.listener(|app, _, _, cx| app.nav_back(cx))),
        )
        .child(
            Button::new("nav-forward")
                .icon(IconName::ArrowRight)
                .ghost()
                .small()
                .tooltip("Forward")
                .disabled(!app.can_forward())
                .on_click(cx.listener(|app, _, _, cx| app.nav_forward(cx))),
        )
        .into_any_element();

    let replay_label = {
        let seconds = app.replay_seconds;
        if seconds.is_multiple_of(60) {
            format!("{} min", seconds / 60)
        } else {
            format!("{seconds}s")
        }
    };
    quick = quick.child(
        Button::new("quick-replay")
            .disabled(options_locked)
            .label(format!("Replay {replay_label}"))
            .ghost()
            .small()
            .tooltip("How much history the next recording keeps")
            .dropdown_menu(|menu, _, cx| {
                if let Some(entity) = cx.global::<super::AppRef>().0.upgrade() {
                    entity.read_with(cx, |app, _| {
                        let mut built = menu;
                        let Some(capabilities) = app.capabilities.as_ref() else {
                            return built;
                        };
                        let options = capabilities.replay_seconds_options.clone();
                        for seconds in options {
                            let chosen = seconds;
                            built = built.item(
                                PopupMenuItem::new(format!("{seconds}s"))
                                    .checked(app.replay_seconds == seconds)
                                    .on_click(move |_, _, cx| {
                                        menu_app(cx, move |app, _| {
                                            app.replay_seconds = chosen;
                                        });
                                    }),
                            );
                        }
                        built
                    })
                } else {
                    menu
                }
            }),
    );
    // The seconds of buffer still in RAM are the status bar's read; the toolbar
    // keeps Medal's active three: target, quality, replay length.
    // While the recorder runs, the save keeps its own menu: the whole buffer or only the
    // tail of it.
    let transport = if running {
        Toolbar::new("recording-actions")
            .child(
                gpui_kit::component::button::DropdownButton::new("save-dropdown")
                    .button(
                        Button::new("save")
                            .label("Save replay")
                            .disabled(app.pending.contains("recorder"))
                            .on_click(cx.listener(|app, _, _, cx| {
                                let request = SaveRequest {
                                    request_id: format!(
                                        "ui-{}",
                                        crate::core::library::unix_millis()
                                    ),
                                    seconds: None,
                                };
                                app.request(Command::SaveClip { request }, cx);
                            })),
                    )
                    .dropdown_menu(|menu, _, _| {
                        let mut built = menu;
                        let tail = [("Save last 30 s", 30u64), ("Save last 60 s", 60)];
                        for (label, seconds) in tail {
                            built = built.item(PopupMenuItem::new(label.to_string()).on_click(
                                move |_, _, cx| {
                                    let seconds = seconds;
                                    if let Some(entity) = cx.global::<super::AppRef>().0.upgrade() {
                                        entity.update(cx, |app, cx| {
                                            let request = SaveRequest {
                                                request_id: format!(
                                                    "ui-{}",
                                                    crate::core::library::unix_millis()
                                                ),
                                                seconds: Some(seconds),
                                            };
                                            app.request(Command::SaveClip { request }, cx);
                                        });
                                    }
                                },
                            ));
                        }
                        built
                    })
                    .ghost()
                    .small()
                    .menu_accessibility_label("Choose how much of the replay to save"),
            )
            .child(
                Button::new("stop")
                    .label("Stop")
                    .disabled(app.pending.contains("recorder"))
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.request(Command::StopCapture, cx);
                    })),
            )
            .into_any_element()
    } else {
        Toolbar::new("recording-actions")
            .child(
                Button::new("start")
                    .label("Start recording")
                    .primary()
                    .disabled(app.pending.contains("recorder") || app.target_id.is_empty())
                    .on_click(cx.listener(|app, _, _, cx| {
                        if app.persist_settings() {
                            app.request(Command::StartConfiguredCapture, cx);
                        }
                    })),
            )
            .into_any_element()
    };

    // Window controls replace the system ones while the decorations are client-drawn.
    let controls = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .child(
            Button::new("minimize")
                .icon(IconName::Minus)
                .with_size(Size::Small)
                .tooltip("Minimize")
                .on_click(cx.listener(|_, _, window, _| {
                    window.minimize_window();
                })),
        )
        .child(
            Button::new("maximize")
                .icon(IconName::Square)
                .with_size(Size::Small)
                .tooltip("Maximize")
                .on_click(cx.listener(|_, _, window, _| {
                    window.zoom_window();
                })),
        )
        .child(
            Button::new("close")
                .icon(IconName::X)
                .with_size(Size::Small)
                .tooltip("Close window — Clip keeps running in the background")
                .on_click(cx.listener(|_, _, window, _| {
                    window.remove_window();
                })),
        );

    // The drag starts only from the identity or the empty stretch, never from the buttons.
    let identity = div()
        .id("titlebar-identity")
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .on_mouse_down(MouseButton::Left, drag)
        .child(Icon::from(IconName::Clapperboard).size_4().text_color(cx.theme().foreground))
        // The dot tells running from waiting; red and green stay for their meanings and
        // the color always backs the shape's own state.
        .child(div().size_2().rounded_full().bg(if running {
            cx.theme().success
        } else {
            cx.theme().muted_foreground
        }))
        .child(Label::new(heading).text_base());

    // Reading order like Medal's toolbar: logo, then history, then the primary
    // action, then the active chips; the stretch and the window controls close the bar.
    // The save key as a keycap, Medal-style. The portal may also answer in a shape
    // we do not read; then the raw trigger shows as a tag instead of an invented key.
    let save_keys = match &app.desktop.shortcut {
        Some(trigger) => match super::keys::save_keystroke(trigger) {
            Some(stroke) => div()
                .id("titlebar-keys")
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .child(Kbd::new(stroke))
                .into_any_element(),
            None => {
                Tag::secondary().child(Label::new(trigger.clone()).text_xs()).into_any_element()
            }
        },
        None => Tag::secondary()
            .child(Label::new("Save key not registered").text_xs())
            .into_any_element(),
    };

    let mut bar = div()
        .id("titlebar")
        .flex()
        .flex_row()
        .items_center()
        .gap_3()
        .w_full()
        .h_10()
        .flex_shrink_0()
        .px_3()
        .bg(cx.theme().title_bar)
        .child(identity)
        .child(history_nav)
        .child(transport);
    bar = bar.child(quick);
    bar = bar.child(save_keys);
    bar = bar
        .child(div().id("titlebar-drag").flex_1().h_full().on_mouse_down(
            MouseButton::Left,
            cx.listener(|_, _: &gpui_kit::MouseDownEvent, window, _| {
                window.start_window_move();
            }),
        ))
        .child(controls);

    bar
}
