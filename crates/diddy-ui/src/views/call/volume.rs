//! How loud somebody plays for us: the slider in a person's menu (#88).

use diddy_core::UserRef;
use gpui::prelude::*;
use gpui::{
    AnyElement, DispatchPhase, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, canvas,
    div, px, relative,
};

use super::{CallView, CallViewEvent};
use crate::audio_model::seek_fraction;
use crate::call_volume_model::{self, MemberVolume, Sound};
use crate::components::finger::follow_finger;
use crate::components::{ContextMenu, Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::phone_model::TOUCH_TARGET;
use crate::settings;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};
use crate::views::user_menu::user_menu;

impl CallView {
    pub(super) fn participant_menu(&self, cx: &mut Context<Self>) -> Option<ContextMenu> {
        let (position, user, sound) = self.user_menu.clone()?;
        let is_me = self.state.read(cx).own_user_id() == Some(user.id.as_str());
        let volume = (!is_me).then(|| match sound {
            Sound::Voice => self.volume_row(&user.id, Sound::Voice, cx),
            Sound::Stream => v_flex()
                .gap(px(4.))
                .child(self.volume_row(&user.id, Sound::Stream, cx))
                .child(self.volume_row(&user.id, Sound::Voice, cx))
                .into_any_element(),
        });
        let (profile_view, dismiss_view) = (cx.weak_entity(), cx.weak_entity());
        let profile_user = user.clone();
        Some(user_menu(
            position,
            user,
            volume,
            cx,
            move |_, cx| {
                let user = profile_user.clone();
                profile_view
                    .update(cx, |this, cx| {
                        this.user_menu = None;
                        cx.emit(CallViewEvent::OpenProfile(user));
                        cx.notify();
                    })
                    .ok();
            },
            move |_, cx| {
                dismiss_view
                    .update(cx, |this, cx| {
                        this.user_menu = None;
                        cx.notify();
                    })
                    .ok();
            },
        ))
    }

    /// Opens the menu of a person at `position`.
    pub(super) fn show_person_menu(
        &mut self,
        position: Point<Pixels>,
        (user, sound): (UserRef, Sound),
        cx: &mut Context<Self>,
    ) {
        self.user_menu = Some((position, user, sound));
        cx.notify();
    }

    /// Changes how loud the voice or stream of `user_id` plays for us, in this
    /// call and in later ones.
    fn change_volume(
        &mut self,
        user_id: &str,
        sound: Sound,
        change: impl FnOnce(MemberVolume) -> MemberVolume,
        cx: &mut Context<Self>,
    ) {
        let before = settings::get(cx).call_volumes.of(user_id, sound);
        let after = change(before);
        if after != before {
            settings::edit(cx, |s| s.call_volumes.set(user_id, sound, after));
            cx.notify();
        }
    }

    fn volume_row(&self, user_id: &str, sound: Sound, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let volume = settings::get(cx).call_volumes.of(user_id, sound);
        let silent = volume.is_silent();
        let (mute_user, slide_user) = (user_id.to_owned(), user_id.to_owned());
        let view = cx.weak_entity();
        let (hover, muted_bg) = (theme.list_hover, theme.danger.opacity(0.12));
        let mute = div()
            .id(if sound == Sound::Stream {
                "call-stream-volume-mute"
            } else {
                "call-volume-mute"
            })
            .flex_none()
            .size(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius::SMALL)
            .cursor_pointer()
            .when(silent, |el| el.bg(muted_bg))
            .hover(move |el| el.bg(hover))
            .tooltip(move |_, cx| {
                Tooltip::text(call_volume_model::mute_button_label(volume, sound), cx)
            })
            .child(
                icon(
                    if silent {
                        Icon::VolumeMute
                    } else {
                        Icon::VolumeHigh
                    },
                    px(16.),
                )
                .color(if silent {
                    theme.danger
                } else {
                    theme.foreground
                }),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.change_volume(&mute_user, sound, MemberVolume::toggled, cx);
            }));
        let fill = volume.effective();
        let track = div()
            .relative()
            .w_full()
            .h(px(4.))
            .rounded(px(2.))
            .bg(theme.border)
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .h_full()
                    .w(relative(fill))
                    .rounded(px(2.))
                    .bg(theme.primary),
            );
        let slider = div()
            .id(if sound == Sound::Stream {
                "call-stream-volume-slider"
            } else {
                "call-volume-slider"
            })
            .relative()
            .flex_1()
            .min_w(px(120.))
            // Room for a finger.
            .h(px(if theme.cell.is_some() {
                TOUCH_TARGET
            } else {
                16.
            }))
            .flex()
            .items_center()
            .cursor_pointer()
            .child(track)
            .child(
                canvas(
                    |bounds, _, _| bounds,
                    move |bounds, _, window, _| {
                        let at = move |x: Pixels| {
                            seek_fraction(x.into(), bounds.left().into(), bounds.size.width.into())
                        };
                        let (down_view, down_user) = (view.clone(), slide_user.clone());
                        window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble
                                && event.button == MouseButton::Left
                                && bounds.contains(&event.position)
                            {
                                let level = at(event.position.x);
                                down_view
                                    .update(cx, |this, cx| {
                                        this.change_volume(
                                            &down_user,
                                            sound,
                                            |v| v.with_level(level),
                                            cx,
                                        )
                                    })
                                    .ok();
                            }
                        });
                        let (touch_view, touch_user) = (view.clone(), slide_user.clone());
                        let key = format!("volume {sound:?} {slide_user}");
                        follow_finger(key, bounds, window, move |_, position, _, cx| {
                            let level = at(position.x);
                            touch_view
                                .update(cx, |this, cx| {
                                    let level = |v: MemberVolume| v.with_level(level);
                                    this.change_volume(&touch_user, sound, level, cx)
                                })
                                .ok();
                        });
                        let (drag_view, drag_user) = (view.clone(), slide_user.clone());
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble
                                && event.pressed_button == Some(MouseButton::Left)
                                && bounds.contains(&event.position)
                            {
                                let level = at(event.position.x);
                                drag_view
                                    .update(cx, |this, cx| {
                                        this.change_volume(
                                            &drag_user,
                                            sound,
                                            |v| v.with_level(level),
                                            cx,
                                        )
                                    })
                                    .ok();
                            }
                        });
                    },
                )
                .absolute()
                .size_full(),
            );
        v_flex()
            .gap(px(4.))
            .px(px(8.))
            .pb(px(4.))
            .child(
                h_flex()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(fs(font_size::BODY))
                            .child(call_volume_model::title(sound)),
                    )
                    .child(
                        div()
                            .text_size(fs(font_size::CAPTION))
                            .text_color(theme.muted_foreground)
                            .child(call_volume_model::label(volume)),
                    ),
            )
            .child(h_flex().gap(px(8.)).child(mute).child(slider))
            .into_any_element()
    }
}
