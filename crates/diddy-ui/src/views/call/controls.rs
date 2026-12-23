use diddy_core::companion::{CompanionPhase, CompanionView};
use diddy_core::settings::CallDeviceKind;
use diddy_core::{CallSessionView, MicProblem};
use gpui::Action as _;
use gpui::prelude::*;
use gpui::{Anchor, AnyElement, ClickEvent, Div, FontWeight, Stateful, div, px};

use super::companion_dialog::{CompanionDialog, CompanionDialogClosed};
use super::devices::DeviceMenu;
use super::soundboard::SoundboardMenu;
use super::widgets::{
    Tone, chevron, control_button, control_card, divider, menu_row, popover, shadow, split,
};
use super::{BarMenu, CallView, press_microphone, press_sound, run_command, set_camera};
use crate::call_state;
use crate::companion_model::{LineButton, bar_line, button_label};
use crate::components::{h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};

/// Windows narrower than this drop the hairlines and the word "Leave".
const COMPACT_WIDTH: f32 = 760.;

impl CallView {
    /// The chat toggle of the prescreen and the bar.
    pub(super) fn chat_button(&self, open: bool, cx: &mut Context<Self>) -> impl IntoElement {
        control_button(
            "call-chat",
            Icon::Message,
            open,
            if open { Tone::Primary } else { Tone::Neutral },
            if open {
                diddy_i18n::t!("Close Chat")
            } else {
                diddy_i18n::t!("Open Chat")
            },
            cx,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.state.update(cx, |state, cx| {
                state.calls.chat_open = !state.calls.chat_open;
                cx.notify();
            });
        }))
    }

    /// A chevron that opens `menu` above itself.
    fn chevron_for(
        &self,
        id: &'static str,
        tip: &'static str,
        menu: BarMenu,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let open = self.menu.as_ref().is_some_and(|(open, _)| *open == menu);
        chevron(id, tip, open, cx).on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
            if this.menu.as_ref().is_some_and(|(open, _)| *open == menu) {
                this.close_menu(cx);
                return;
            }
            let mut position = event.position();
            position.y -= px(18.);
            if matches!(menu, BarMenu::Devices(_)) {
                // Centred above the chevron: the menu is 280 px wide.
                position.x -= px(140.);
            }
            this.close_menu(cx);
            this.menu = Some((menu.clone(), position));
            this.device_menu = match menu {
                BarMenu::Devices(kind) => Some(cx.new(|cx| DeviceMenu::new(kind, cx))),
                _ => None,
            };
            cx.notify();
        }))
    }

    /// Opens the soundboard above itself.
    fn soundboard_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self
            .menu
            .as_ref()
            .is_some_and(|(menu, _)| *menu == BarMenu::Soundboard);
        control_button(
            "bar-soundboard",
            Icon::Play,
            open,
            if open { Tone::Primary } else { Tone::Neutral },
            diddy_i18n::t!("Soundboard"),
            cx,
        )
        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
            if open {
                this.close_menu(cx);
                return;
            }
            let mut position = event.position();
            position.y -= px(26.);
            this.close_menu(cx);
            this.menu = Some((BarMenu::Soundboard, position));
            this.soundboard_menu = Some(cx.new(SoundboardMenu::new));
        }))
    }

    /// Opens the reactions menu above itself. Lit while our hand is up, so
    /// we see that the others see it.
    fn reactions_button(&self, hand_raised: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self
            .menu
            .as_ref()
            .is_some_and(|(menu, _)| *menu == BarMenu::Reactions);
        control_button(
            "bar-reactions",
            Icon::Smile,
            open || hand_raised,
            if open || hand_raised {
                Tone::Primary
            } else {
                Tone::Neutral
            },
            if hand_raised {
                diddy_i18n::t!("Reactions (your hand is raised)")
            } else {
                diddy_i18n::t!("Reactions")
            },
            cx,
        )
        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
            if open {
                this.close_menu(cx);
                return;
            }
            let mut position = event.position();
            position.y -= px(26.);
            this.close_menu(cx);
            this.menu = Some((BarMenu::Reactions, position));
            cx.notify();
        }))
    }

    /// Element Call's reactions, five to a row. Faded while ours still shows,
    /// since another one would be ignored until it is gone.
    fn reaction_picker(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let showing = self
            .state
            .read(cx)
            .calls
            .session
            .as_ref()
            .is_some_and(call_state::own_reaction_showing);
        let hover = cx.theme().list_hover;
        div()
            .flex()
            .flex_wrap()
            .children(
                diddy_core::CALL_REACTIONS
                    .iter()
                    .enumerate()
                    .map(|(index, reaction)| {
                        let emoji = reaction.emoji;
                        div()
                            .id(("reaction-emoji", index))
                            .size(px(40.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(radius::CONTROL)
                            .text_size(fs(22.))
                            .child(emoji)
                            .when(showing, |el| el.opacity(0.4))
                            .when(!showing, |el| {
                                el.cursor_pointer().hover(move |el| el.bg(hover)).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.close_menu(cx);
                                        run_command(&this.state, cx, |core| {
                                            core.send_call_reaction(emoji.to_owned())
                                        });
                                    }),
                                )
                            })
                    }),
            )
    }

    /// Opens "Phone as camera & mic" (#90); lit while a phone is connected
    /// or asked.
    fn phone_button(
        &self,
        companion: Option<&CompanionView>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let busy = companion.is_some_and(|view| {
            matches!(
                view.phase,
                CompanionPhase::Waiting | CompanionPhase::Connected
            )
        });
        control_button(
            "bar-phone",
            Icon::Phone,
            busy,
            if busy { Tone::Primary } else { Tone::Neutral },
            button_label(companion),
            cx,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.close_menu(cx);
            let state = this.state.clone();
            let dialog = cx.new(|cx| CompanionDialog::new(state, cx));
            cx.subscribe(&dialog, |this, _, _: &CompanionDialogClosed, cx| {
                this.companion_dialog = None;
                cx.notify();
            })
            .detach();
            this.companion_dialog = Some(dialog);
            cx.notify();
        }))
    }

    pub(super) fn controls(
        &mut self,
        session: &CallSessionView,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let state = self.state.clone();
        let compact = width < COMPACT_WIDTH;
        let chat_open = state.read(cx).calls.chat_open;
        // While our phone sends them, the buttons show and work the phone's
        // microphone and camera (#90).
        let calls = &state.read(cx).calls;
        let companion = calls.companion.clone();
        let phone_camera = calls.phone_camera();
        let muted = calls.phone_microphone().map_or(session.muted, |on| !on);
        let camera = phone_camera.unwrap_or(session.camera_on);
        let (deafened, sharing) = (session.deafened, session.screen_sharing);
        let leave_label = call_state::leave_label(&session.status);

        let mic = split(
            "bar-mic-split",
            control_button(
                "bar-mic",
                if muted { Icon::MicMute } else { Icon::Mic },
                muted,
                if muted { Tone::Critical } else { Tone::Neutral },
                if muted {
                    diddy_i18n::t!("Turn on microphone")
                } else {
                    diddy_i18n::t!("Turn off microphone")
                },
                cx,
            )
            .on_click({
                let state = state.clone();
                move |_, _, cx| press_microphone(&state, cx)
            }),
            self.chevron_for(
                "bar-mic-devices",
                diddy_i18n::t!("Microphone"),
                BarMenu::Devices(CallDeviceKind::Microphone),
                cx,
            ),
            false,
            cx,
        );
        let sound = split(
            "bar-sound-split",
            control_button(
                "bar-sound",
                if deafened {
                    Icon::HeadphoneMute
                } else {
                    Icon::Headphone
                },
                deafened,
                if deafened {
                    Tone::Critical
                } else {
                    Tone::Neutral
                },
                if deafened {
                    diddy_i18n::t!("Turn On Sound")
                } else {
                    diddy_i18n::t!("Turn Off Sound")
                },
                cx,
            )
            .on_click({
                let state = state.clone();
                move |_, _, cx| press_sound(&state, cx)
            }),
            self.chevron_for(
                "bar-sound-devices",
                diddy_i18n::t!("Speakers"),
                BarMenu::Devices(CallDeviceKind::Speakers),
                cx,
            ),
            false,
            cx,
        );
        let video = split(
            "bar-camera-split",
            control_button(
                "bar-camera",
                if camera {
                    Icon::VideoCamera
                } else {
                    Icon::VideoCameraMute
                },
                camera,
                if camera { Tone::Primary } else { Tone::Neutral },
                if camera {
                    diddy_i18n::t!("Stop Camera")
                } else {
                    diddy_i18n::t!("Start Camera")
                },
                cx,
            )
            .on_click({
                let state = state.clone();
                let room_id = session.room_id.clone();
                move |_, _, cx| {
                    if diddy_core::CAMERA_CAPTURE_AVAILABLE || phone_camera.is_some() {
                        set_camera(&state, !camera, cx);
                    } else {
                        state.update(cx, |state, cx| {
                            state.calls.fail(
                                &room_id,
                                diddy_i18n::t!("Camera capture is not available in this build.")
                                    .into(),
                            );
                            cx.notify();
                        });
                    }
                }
            }),
            self.chevron_for(
                "bar-camera-devices",
                diddy_i18n::t!("Camera"),
                BarMenu::Devices(CallDeviceKind::Camera),
                cx,
            ),
            camera,
            cx,
        );
        let share_button = control_button(
            "bar-share",
            Icon::ScreenShare,
            sharing,
            if sharing {
                Tone::Primary
            } else {
                Tone::Neutral
            },
            if sharing {
                diddy_i18n::t!("Stop Screenshare")
            } else {
                diddy_i18n::t!("Start Screenshare")
            },
            cx,
        )
        .on_click({
            let state = state.clone();
            move |_, _, cx| {
                if sharing {
                    run_command(&state, cx, |core| core.stop_call_screen_share());
                } else {
                    run_command(&state, cx, |core| core.start_call_screen_share(None));
                }
            }
        });
        let share = if sharing {
            split(
                "bar-share-split",
                share_button,
                self.chevron_for(
                    "bar-share-options",
                    diddy_i18n::t!("Sharing options"),
                    BarMenu::Share,
                    cx,
                ),
                true,
                cx,
            )
            .into_any_element()
        } else {
            share_button.into_any_element()
        };

        let more = control_button(
            "bar-more",
            Icon::HorizontalDots,
            false,
            Tone::Neutral,
            diddy_i18n::t!("More"),
            cx,
        )
        .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
            if this
                .menu
                .as_ref()
                .is_some_and(|(open, _)| *open == BarMenu::More)
            {
                this.close_menu(cx);
                return;
            }
            let mut position = event.position();
            position.y -= px(26.);
            this.close_menu(cx);
            this.menu = Some((BarMenu::More, position));
        }));

        let leave = h_flex()
            .id("bar-leave")
            .h(px(44.))
            .min_w(px(44.))
            .px(if compact { px(14.) } else { px(16.) })
            .gap(px(8.))
            .flex_none()
            .justify_center()
            .rounded(radius::ROW)
            .cursor_pointer()
            .bg(theme.danger)
            .text_color(theme.danger_foreground)
            .hover(|el| el.opacity(0.9))
            .text_size(fs(font_size::BODY))
            .font_weight(FontWeight::MEDIUM)
            .child(icon(Icon::PhoneDown, px(20.)).filled(true))
            .when(!compact, |el| el.child(leave_label))
            .on_click({
                let state = state.clone();
                move |_, _, cx| run_command(&state, cx, |core| core.leave_call())
            });

        let toast = |text: gpui::SharedString, warning: bool| {
            h_flex()
                .max_w(px(640.))
                .min_w_0()
                .gap(px(8.))
                .py(px(6.))
                .px(px(12.))
                .rounded_full()
                .border_1()
                .border_color(theme.border)
                .bg(theme.material)
                .shadow(shadow(&theme, 1))
                .text_size(fs(font_size::CAPTION))
                .text_color(if warning {
                    theme.warning
                } else {
                    theme.foreground
                })
                .child(icon(
                    if warning { Icon::Warning } else { Icon::Info },
                    px(16.),
                ))
                .child(div().min_w_0().child(text))
        };
        // A problem that went away is told again if it comes back.
        if session.mic_problem.is_none() {
            self.dismissed_mic_problem = None;
        }
        let mic_hint = session
            .mic_problem
            .filter(|problem| self.dismissed_mic_problem != Some(*problem))
            .map(|problem| {
                let action = |id: &'static str, label: &'static str| {
                    div()
                        .id(id)
                        .flex_none()
                        .px(px(8.))
                        .rounded_full()
                        .cursor_pointer()
                        .text_color(theme.primary)
                        .font_weight(FontWeight::SEMIBOLD)
                        .hover(|el| el.bg(theme.list_hover))
                        .child(label)
                };
                let settings = call_state::mic_settings_url(problem, std::env::consts::OS);
                toast(
                    call_state::mic_problem_text(problem).into(),
                    problem != MicProblem::Processing,
                )
                .children(settings.map(|url| {
                    action("mic-settings", diddy_i18n::t!("Open settings"))
                        .on_click(move |_, _, cx| cx.open_url(url))
                }))
                .child(
                    action("mic-ok", "OK").on_click(cx.listener(move |this, _, _, cx| {
                        this.dismissed_mic_problem = Some(problem);
                        cx.notify();
                    })),
                )
                .into_any_element()
            });
        let unverified_hint =
            call_state::unverified_device_hint(session, self.dismissed_unverified_hint).map(
                |text| {
                    toast(text.into(), false)
                        .child(
                            div()
                                .id("unverified-ok")
                                .flex_none()
                                .px(px(8.))
                                .rounded_full()
                                .cursor_pointer()
                                .text_color(theme.primary)
                                .font_weight(FontWeight::SEMIBOLD)
                                .hover(|el| el.bg(theme.list_hover))
                                .child(diddy_i18n::t!("OK"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dismissed_unverified_hint = true;
                                    cx.notify();
                                })),
                        )
                        .into_any_element()
                },
            );
        let phone_line = companion.as_ref().map(|view| {
            let (text, warning, button) = bar_line(view);
            toast(text.into(), warning)
                .child(
                    div()
                        .id("phone-line-button")
                        .flex_none()
                        .px(px(8.))
                        .rounded_full()
                        .cursor_pointer()
                        .text_color(theme.primary)
                        .font_weight(FontWeight::SEMIBOLD)
                        .hover(|el| el.bg(theme.list_hover))
                        .child(LineButton::label(button))
                        // Cancelling, disconnecting and "OK" all let go of it.
                        .on_click({
                            let state = state.clone();
                            move |_, _, cx| state.read(cx).core().end_companion()
                        }),
                )
                .into_any_element()
        });
        let toasts = [
            mic_hint,
            phone_line,
            unverified_hint,
            call_state::system_sound_line(&session.system_sound)
                .map(|(line, warning)| toast(line.into(), warning).into_any_element()),
            state
                .read(cx)
                .calls
                .error_in(&session.room_id)
                .map(str::to_owned)
                .map(|error| {
                    toast(error.into(), true)
                        .id("call-error")
                        .cursor_pointer()
                        .on_click({
                            let state = state.clone();
                            move |_, _, cx| {
                                state.update(cx, |state, cx| {
                                    state.calls.clear_error();
                                    cx.notify();
                                })
                            }
                        })
                        .into_any_element()
                }),
            session.notice.map(|notice| {
                toast(call_state::notice_text(notice).into(), true).into_any_element()
            }),
        ];

        v_flex()
            .items_center()
            .gap(px(8.))
            .pt(px(8.))
            .px(px(16.))
            .pb(px(20.))
            .children(toasts.into_iter().flatten())
            .child(
                control_card(&theme)
                    .child(mic)
                    .child(sound)
                    .child(video)
                    .child(share)
                    .child(self.phone_button(companion.as_ref(), cx))
                    .when(!compact, |el| el.child(divider(&theme)))
                    .child(self.reactions_button(call_state::own_hand_raised(session), cx))
                    .child(self.soundboard_button(cx))
                    .children(self.plugin_buttons(cx))
                    .child(self.chat_button(chat_open, cx))
                    .child(more)
                    .when(!compact, |el| el.child(divider(&theme)))
                    .child(leave),
            )
            .into_any_element()
    }

    /// The menu that is open, anchored above the control it came from.
    pub(super) fn open_menu(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (menu, position) = self.menu.clone()?;
        let this = cx.weak_entity();
        let dismiss = move |_: &mut gpui::Window, cx: &mut gpui::App| {
            this.update(cx, |this, cx| this.close_menu(cx)).ok();
        };
        let state = self.state.clone();
        Some(match menu {
            BarMenu::Devices(_) => {
                let device_menu = self.device_menu.clone()?;
                popover(
                    "call-device-menu",
                    position,
                    Anchor::BottomLeft,
                    px(280.),
                    cx,
                    dismiss,
                    device_menu,
                )
            }
            BarMenu::Soundboard => popover(
                "call-soundboard-menu",
                position,
                Anchor::BottomCenter,
                px(340.),
                cx,
                dismiss,
                self.soundboard_menu.clone()?,
            ),
            BarMenu::Share => {
                // Hidden where the system sound cannot be captured.
                let sound = diddy_core::system_audio_supported().then(|| {
                    let on = crate::settings::get(cx).share_system_sound;
                    menu_row(
                        "share-sound",
                        Some(if on {
                            Icon::VolumeHigh
                        } else {
                            Icon::VolumeMute
                        }),
                        diddy_i18n::t!("Share system sound"),
                        on,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.close_menu(cx);
                        crate::settings::edit(cx, |s| s.share_system_sound = !on);
                    }))
                });
                popover(
                    "call-share-menu",
                    position,
                    Anchor::BottomLeft,
                    px(240.),
                    cx,
                    dismiss,
                    v_flex()
                        .child(
                            menu_row(
                                "share-preview",
                                Some(Icon::ScreenShare),
                                if self.preview_hidden {
                                    diddy_i18n::t!("Show preview")
                                } else {
                                    diddy_i18n::t!("Hide preview")
                                },
                                false,
                                false,
                                cx,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.preview_hidden = !this.preview_hidden;
                                this.close_menu(cx);
                            })),
                        )
                        .children(sound)
                        .child(
                            menu_row(
                                "share-stop",
                                Some(Icon::Cross),
                                diddy_i18n::t!("Stop sharing"),
                                false,
                                true,
                                cx,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.close_menu(cx);
                                    run_command(&state, cx, |core| core.stop_call_screen_share());
                                },
                            )),
                        ),
                )
            }
            BarMenu::Reactions => {
                let raised = state
                    .read(cx)
                    .calls
                    .session
                    .as_ref()
                    .is_some_and(call_state::own_hand_raised);
                let picker = self.reaction_picker(cx);
                let separator = cx.theme().border;
                popover(
                    "call-reactions-menu",
                    position,
                    Anchor::BottomCenter,
                    px(220.),
                    cx,
                    dismiss,
                    v_flex()
                        .child(
                            menu_row(
                                "reaction-hand",
                                None,
                                format!("\u{270b} {}", call_state::hand_label(raised)),
                                raised,
                                false,
                                cx,
                            )
                            .on_click(cx.listener({
                                let state = state.clone();
                                move |this, _, _, cx| {
                                    this.close_menu(cx);
                                    run_command(&state, cx, |core| {
                                        core.set_call_hand_raised(!raised)
                                    });
                                }
                            })),
                        )
                        .child(div().h(px(1.)).my(px(6.)).bg(separator))
                        .child(picker),
                )
            }
            BarMenu::PluginChoice(plugin, index) => {
                self.plugin_choice_menu(&plugin, index, position, dismiss, cx)
            }
            BarMenu::More => popover(
                "call-more-menu",
                position,
                Anchor::BottomRight,
                px(220.),
                cx,
                dismiss,
                v_flex()
                    .child(
                        menu_row(
                            "more-spotlight",
                            Some(Icon::Category),
                            diddy_i18n::t!("Spotlight view"),
                            self.focus.is_some(),
                            false,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_spotlight(cx);
                            this.close_menu(cx);
                        })),
                    )
                    .child(
                        menu_row(
                            "more-settings",
                            Some(Icon::Setting),
                            diddy_i18n::t!("Call settings"),
                            false,
                            false,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_menu(cx);
                            window.dispatch_action(
                                super::super::settings::OpenSettings.boxed_clone(),
                                cx,
                            );
                        })),
                    ),
            ),
        })
    }
}
