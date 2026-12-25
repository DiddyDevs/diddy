//! How loud somebody plays for us: the slider in a person's menu (#88).

use diddy_core::UserRef;
use gpui::prelude::*;
use gpui::{
    AnyElement, DispatchPhase, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, canvas,
    div, px, relative,
};

use super::{CallView, CallViewEvent, run_command};
use crate::audio_model::seek_fraction;
use crate::call_volume_model::{MemberVolume, Sound};
use crate::components::finger::follow_finger;
use crate::components::{ContextMenu, Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::phone_model::TOUCH_TARGET;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};
use crate::views::user_menu::user_menu;

impl CallView {
    pub(super) fn participant_menu(&self, cx: &mut Context<Self>) -> Option<ContextMenu> {
        let (position, user, member_id, sound) = self.user_menu.clone()?;
        let is_me = self.state.read(cx).own_user_id() == Some(user.id.as_str());
        let volume = (!is_me).then(|| match sound {
            Sound::Voice => self.volume_row(&member_id, Sound::Voice, cx),
            Sound::Stream => v_flex()
                .gap(px(4.))
                .child(self.volume_row(&member_id, Sound::Stream, cx))
                .child(self.volume_row(&member_id, Sound::Voice, cx))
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
        (user, member_id, sound): (UserRef, String, Sound),
        cx: &mut Context<Self>,
    ) {
        self.user_menu = Some((position, user, member_id, sound));
        cx.notify();
    }

    /// Changes how loud `member_id`'s voice or stream plays for us and tells
    /// the call.
    fn change_volume(
        &mut self,
        member_id: &str,
        sound: Sound,
        change: impl FnOnce(MemberVolume) -> MemberVolume,
        cx: &mut Context<Self>,
    ) {
        let key = (member_id.to_owned(), sound);
        let before = self.volumes.get(&key).copied().unwrap_or_default();
        let after = change(before);
        if after == before {
            return;
        }
        self.volumes.insert(key, after);
        if after.effective() != before.effective() {
            let member_id = member_id.to_owned();
            let state = self.state.clone();
            run_command(&state, cx, move |core| {
                core.set_call_participant_volume(member_id, sound.is_stream(), after.effective())
            });
        }
        cx.notify();
    }

    fn volume_row(&self, member_id: &str, sound: Sound, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let volume = self
            .volumes
            .get(&(member_id.to_owned(), sound))
            .copied()
            .unwrap_or_default();
        let silent = volume.is_silent();
        let (mute_member, slide_member) = (member_id.to_owned(), member_id.to_owned());
        let view = cx.weak_entity();
        let (hover, muted_bg) = (theme.list_hover, theme.danger.opacity(0.12));
        let mute = div()
            .id(if sound.is_stream() {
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
            .tooltip(move |_, cx| Tooltip::text(volume.mute_button_label(sound), cx))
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
                this.change_volume(&mute_member, sound, MemberVolume::toggled, cx);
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
            .id(if sound.is_stream() {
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
                        let (down_view, down_member) = (view.clone(), slide_member.clone());
                        window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble
                                && event.button == MouseButton::Left
                                && bounds.contains(&event.position)
                            {
                                let level = at(event.position.x);
                                down_view
                                    .update(cx, |this, cx| {
                                        this.change_volume(
                                            &down_member,
                                            sound,
                                            |v| v.with_level(level),
                                            cx,
                                        )
                                    })
                                    .ok();
                            }
                        });
                        let (touch_view, touch_member) = (view.clone(), slide_member.clone());
                        let key = format!("volume {sound:?} {slide_member}");
                        follow_finger(key, bounds, window, move |_, position, _, cx| {
                            let level = at(position.x);
                            touch_view
                                .update(cx, |this, cx| {
                                    let level = |v: MemberVolume| v.with_level(level);
                                    this.change_volume(&touch_member, sound, level, cx)
                                })
                                .ok();
                        });
                        let (drag_view, drag_member) = (view.clone(), slide_member.clone());
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble
                                && event.pressed_button == Some(MouseButton::Left)
                                && bounds.contains(&event.position)
                            {
                                let level = at(event.position.x);
                                drag_view
                                    .update(cx, |this, cx| {
                                        this.change_volume(
                                            &drag_member,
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
                    .child(div().text_size(fs(font_size::BODY)).child(sound.title()))
                    .child(
                        div()
                            .text_size(fs(font_size::CAPTION))
                            .text_color(theme.muted_foreground)
                            .child(volume.label()),
                    ),
            )
            .child(h_flex().gap(px(8.)).child(mute).child(slider))
            .into_any_element()
    }
}
