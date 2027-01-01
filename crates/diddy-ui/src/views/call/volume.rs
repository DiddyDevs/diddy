//! How loud somebody plays for us: the slider in a person's menu (#88).

use diddy_core::UserRef;
use gpui::prelude::*;
use gpui::{AnyElement, App, Pixels, Point, Window, div, px};

use super::{CallView, CallViewEvent};
use crate::call_volume_model::{self, MemberVolume, Sound};
use crate::components::{ContextMenu, Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::settings;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};
use crate::views::settings::{cells, controls};
use crate::views::user_menu::user_menu;

impl CallView {
    pub(super) fn participant_menu(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<ContextMenu> {
        let (position, user, sound) = self.user_menu.clone()?;
        let is_me = self.state.read(cx).own_user_id() == Some(user.id.as_str());
        let volume = (!is_me).then(|| match sound {
            Sound::Voice => self.volume_row(&user.id, Sound::Voice, window, cx),
            Sound::Stream => v_flex()
                .gap(px(4.))
                .child(self.volume_row(&user.id, Sound::Stream, window, cx))
                .child(self.volume_row(&user.id, Sound::Voice, window, cx))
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

    fn volume_row(
        &self,
        user_id: &str,
        sound: Sound,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let volume = settings::get(cx).call_volumes.of(user_id, sound);
        let silent = volume.is_silent();
        let mute_user = user_id.to_owned();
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
        let percent = (volume.effective() * 100.).round();
        let view = cx.weak_entity();
        let slide_user = user_id.to_owned();
        let on_change = move |value: f32, _: &mut Window, cx: &mut App| {
            view.update(cx, |this, cx| {
                let level = |v: MemberVolume| v.with_level(value / 100.);
                this.change_volume(&slide_user, sound, level, cx)
            })
            .ok();
        };
        let id = if sound == Sound::Stream {
            "call-stream-volume-slider"
        } else {
            "call-volume-slider"
        };
        let range = (0., 100., 1.);
        // The sliders of the settings: a knob to hold on to, and a drag that goes
        // on when the pointer leaves the track.
        let slider = if theme.cell.is_some() {
            cells::slider(cx, window, id, percent, range, None, None, None, on_change)
        } else {
            let name = call_volume_model::title(sound);
            controls::surface(cx, window, id, name, percent, range, None, on_change)
                .w_full()
                .into_any_element()
        };
        let slider = div().flex_1().min_w(px(120.)).child(slider);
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
