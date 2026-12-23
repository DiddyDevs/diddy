use std::sync::Arc;

use crate::theme::img;
use diddy_core::{CallSessionView, CallStatus, KeyProblem, UserRef, VideoSource};
use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt as _, AnyElement, BoxShadow, ClickEvent, CursorStyle, DispatchPhase,
    FontWeight, ImageSource, MouseButton, MouseDownEvent, MouseMoveEvent, ObjectFit, Pixels,
    RenderImage, Window, canvas, div, point, px, relative, rgb, rgba,
};

use super::stream_view::over_the_window;
use super::widgets::shadow;
use super::{CallView, CallViewEvent, run_command};
use crate::audio_model::seek_fraction;
use crate::call_state;
use crate::call_volume_model::{MemberVolume, Sound};
use crate::components::ContextMenu;
use crate::components::{Avatar, Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs};
use crate::views::user_menu::user_menu;

/// One tile of the stage: a person or a screen share.
struct Tile {
    key: String,
    share: bool,
    user_id: String,
    name: String,
    avatar_url: Option<String>,
    speaking: bool,
    muted: bool,
    /// The person raised their hand (#87).
    hand_raised: bool,
    /// The emoji they just reacted with.
    reaction: Option<String>,
    image: Option<Arc<RenderImage>>,
    /// Label under a person's name, e.g. while ringing.
    waiting: bool,
    dictating: bool,
    /// Why we cannot hear or see the person (#737).
    key_problem: Option<KeyProblem>,
    /// The text of a screen share we do not watch yet.
    offer: Option<String>,
}

/// Columns for `count` equal tiles: 1, 2, 3 or 4 wide.
fn grid_columns(count: usize) -> u16 {
    match count {
        0 | 1 => 1,
        2..=4 => 2,
        5..=9 => 3,
        _ => 4,
    }
}

/// The tile of a share we do not watch yet: who shares, and "Watch". The
/// whole tile is the button.
fn share_card(text: String, small: bool, theme: &Theme) -> impl IntoElement + use<> {
    v_flex()
        .items_center()
        .gap(px(if small { 6. } else { 10. }))
        .px(px(12.))
        .max_w_full()
        .text_color(gpui::white())
        .when(!small, |el| el.child(icon(Icon::ScreenShare, px(32.))))
        .child(
            div()
                .max_w_full()
                .truncate()
                .text_size(fs(if small {
                    font_size::CAPTION
                } else {
                    font_size::BODY
                }))
                .font_weight(FontWeight::MEDIUM)
                .child(text),
        )
        .child(
            div()
                .h(px(if small { 22. } else { 30. }))
                .px(px(if small { 12. } else { 18. }))
                .flex()
                .items_center()
                .rounded_full()
                .bg(theme.primary)
                .text_color(theme.primary_foreground)
                .text_size(fs(font_size::CALLOUT - 1.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(diddy_i18n::t!("Watch")),
        )
}

/// How long one pulse of the ring around the person we call takes.
const CALLING_PULSE: std::time::Duration = std::time::Duration::from_millis(2200);
const CALLING_AVATAR: f32 = 144.;
const CALLING_HALO: f32 = 240.;

/// The outgoing-call screen: the person we ring, large and centred, with a
/// pulsing ring around their picture and "Calling…" above their name.
fn calling_screen(tile: &Tile, theme: &Theme) -> AnyElement {
    let (primary, foreground) = (theme.primary, theme.foreground);
    let pulse = |index: usize| {
        div()
            .absolute()
            .rounded_full()
            .border_2()
            .border_color(primary)
            .with_animation(
                ("calling-pulse", index),
                Animation::new(CALLING_PULSE).repeat().with_max_fps(30.),
                move |ring, phase| {
                    // The second ring runs half a cycle behind the first.
                    let phase = (phase + index as f32 * 0.5).fract();
                    let size = CALLING_AVATAR + (CALLING_HALO - CALLING_AVATAR) * phase;
                    let inset = (CALLING_HALO - size) / 2.;
                    ring.size(px(size))
                        .left(px(inset))
                        .top(px(inset))
                        .opacity(0.55 * (1. - phase))
                },
            )
    };
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap(px(20.))
        .child(
            div()
                .relative()
                .size(px(CALLING_HALO))
                .flex()
                .items_center()
                .justify_center()
                .child(pulse(0))
                .child(pulse(1))
                .child(
                    Avatar::new(tile.name.clone())
                        .seed(tile.user_id.clone())
                        .place(crate::avatar_motion_model::AvatarPlace::Calls)
                        .image(tile.avatar_url.clone())
                        .size(px(CALLING_AVATAR)),
                ),
        )
        .child(
            v_flex()
                .items_center()
                .gap(px(6.))
                .max_w(px(480.))
                .px(px(16.))
                .child(
                    h_flex()
                        .gap(px(8.))
                        .text_color(foreground.opacity(0.7))
                        .text_size(fs(font_size::BODY))
                        .font_weight(FontWeight::MEDIUM)
                        .child(icon(Icon::Phone, px(16.)).filled(true))
                        .child(diddy_i18n::t!("Calling\u{2026}")),
                )
                .child(
                    div()
                        .max_w_full()
                        .truncate()
                        .text_size(fs(font_size::TITLE1))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(tile.name.clone()),
                ),
        )
        .into_any_element()
}

impl CallView {
    pub(super) fn toggle_spotlight(&mut self, cx: &mut Context<Self>) {
        if self.focus.is_some() {
            self.focus = None;
        } else if let Some(session) = self.state.read(cx).calls.session.clone() {
            self.focus = session
                .participants
                .iter()
                .find(|p| !p.is_local)
                .or(session.participants.first())
                .map(|p| format!("p:{}", p.member_id));
        }
        cx.notify();
    }

    fn tiles(
        &mut self,
        room_id: &str,
        session: &CallSessionView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Tile> {
        let mut tiles = Vec::new();
        for participant in &session.participants {
            let person = self.person(&participant.user_id);
            let camera = session.video.iter().find(|stream| {
                stream.member_id == participant.member_id && stream.source == VideoSource::Camera
            });
            let image = camera.and_then(|v| self.frame(&v.member_id, v.source, &v.slot, window));
            tiles.push(Tile {
                key: format!("p:{}", participant.member_id),
                share: false,
                user_id: participant.user_id.clone(),
                name: person.name,
                dictating: crate::agent_voice::shown(room_id, participant, cx),
                avatar_url: person.avatar_url,
                speaking: participant.speaking,
                muted: participant.mic_muted,
                hand_raised: participant.hand_raised,
                reaction: participant.reaction.clone(),
                image,
                waiting: false,
                key_problem: participant.key_problem,
                offer: None,
            });
        }
        if let Some(stream) = call_state::local_preview(session, self.preview_hidden) {
            // A separate key keeps remote watch, volume and zoom controls off our preview.
            tiles.push(Tile {
                key: "local-preview".into(),
                share: true,
                user_id: stream.user_id.clone(),
                name: diddy_i18n::t!("Your screen").into(),
                dictating: false,
                key_problem: None,
                avatar_url: None,
                speaking: false,
                muted: false,
                hand_raised: false,
                reaction: None,
                image: self.frame(&stream.member_id, stream.source, &stream.slot, window),
                waiting: false,
                offer: None,
            });
        }
        for share in call_state::stage_shares(session) {
            let person = self.person(&share.user_id);
            let video = session.video.iter().find(|stream| {
                share.watched
                    && stream.member_id == share.member_id
                    && stream.source == VideoSource::ScreenShare
            });
            let image = video.and_then(|v| self.frame(&v.member_id, v.source, &v.slot, window));
            tiles.push(Tile {
                key: format!("s:{}", share.member_id),
                share: true,
                dictating: false,
                key_problem: None,
                user_id: share.user_id,
                name: call_state::share_label(&person.name),
                avatar_url: None,
                speaking: false,
                // Turned down to nothing for us: shown on the name tag.
                muted: self
                    .volumes
                    .get(&(share.member_id, Sound::Stream))
                    .is_some_and(|volume| volume.is_silent()),
                hand_raised: false,
                reaction: None,
                image,
                waiting: false,
                offer: (!share.watched).then(|| call_state::share_offer(&person.name)),
            });
        }
        // A ring that nobody has picked up yet: the person we are calling.
        if session.status == CallStatus::Ringing
            && let Some(room) = self
                .state
                .read(cx)
                .rooms
                .iter()
                .find(|room| room.id == room_id)
        {
            tiles.push(Tile {
                key: "calling".to_owned(),
                share: false,
                user_id: room.dm_user_id.clone().unwrap_or_else(|| room.id.clone()),
                name: room.title().to_owned(),
                avatar_url: room.avatar_url.clone(),
                speaking: false,
                muted: false,
                hand_raised: false,
                reaction: None,
                image: None,
                waiting: true,
                dictating: false,
                key_problem: None,
                offer: None,
            });
        }
        tiles
    }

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
            .rounded(px(6.))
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
            .h(px(16.))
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

    /// `large` is the watched stream in front or on the whole screen, which
    /// can be zoomed.
    fn tile(&self, tile: Tile, small: bool, large: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let key = tile.key.clone();
        // People have a menu, and so do their streams, for the stream's
        // volume; the person still being called has none.
        let menu_user = (!tile.waiting)
            .then(|| match (key.strip_prefix("p:"), key.strip_prefix("s:")) {
                (Some(member_id), _) if !tile.share => Some((member_id, Sound::Voice)),
                (_, Some(member_id)) if tile.share => Some((member_id, Sound::Stream)),
                _ => None,
            })
            .flatten()
            .map(|(member_id, sound)| {
                let person = self.person(&tile.user_id);
                let user = UserRef {
                    id: tile.user_id.clone(),
                    name: if tile.share {
                        person.name
                    } else {
                        tile.name.clone()
                    },
                    avatar_url: if tile.share {
                        person.avatar_url
                    } else {
                        tile.avatar_url.clone()
                    },
                };
                (user, member_id.to_owned(), sound)
            });
        let bg = if tile.share {
            theme.window.blend(gpui::black().opacity(0.55))
        } else {
            theme.surface_variant
        };
        let ring = |theme: &Theme| -> Vec<BoxShadow> {
            vec![
                BoxShadow {
                    color: theme.primary,
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(2.),
                    inset: false,
                },
                BoxShadow {
                    color: theme.primary.opacity(0.22),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(6.),
                    inset: false,
                },
            ]
        };
        let tag_text = gpui::Hsla::from(rgb(0xf2f2f2));
        let tag_bg = gpui::Hsla::from(rgba(0x121212a8));
        // The member whose share this tile is.
        let share_of = key.strip_prefix("s:").filter(|_| tile.share);
        let unwatched = tile.offer.is_some();
        let offer = tile
            .offer
            .clone()
            .map(|text| share_card(text, small, &theme));
        // The large stream has this button in its toolbar.
        let stop_watching = share_of
            .filter(|_| !unwatched && !large)
            .map(|member_id| self.stop_watching_button(member_id.to_owned(), small, cx));
        let watch_on_click = share_of.filter(|_| unwatched).map(str::to_owned);
        let full_screen = large && self.stream.full_screen_key() == Some(key.as_str());
        let controls_hidden = large && self.stream.controls_hidden();
        let toolbar = share_of
            .filter(|_| large && !controls_hidden)
            .map(|member_id| self.stream_toolbar(&key, member_id, cx));
        let pointer = large.then(|| self.stream_pointer(cx));
        let zoom = if large {
            self.stream.zoom
        } else {
            Default::default()
        };
        let remote_share = share_of.is_some();
        div()
            .id(gpui::SharedString::from(key.clone()))
            .relative()
            .min_w_0()
            .min_h_0()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .rounded(px(if small { 12. } else { 14. }))
            .border_1()
            .border_color(theme.border)
            .bg(bg)
            .text_color(theme.foreground)
            .cursor_pointer()
            .when(small, |el| el.w(px(200.)).h_full().flex_none())
            .when(!small, |el| el.size_full())
            .when(tile.speaking, |el| el.shadow(ring(&theme)))
            .when(full_screen, |el| {
                el.rounded(px(0.)).border_0().bg(gpui::black())
            })
            .when(large, |el| {
                el.track_focus(&self.stream.focus)
                    .on_key_down(cx.listener(Self::stream_key_down))
            })
            .when(zoom.is_zoomed(), |el| {
                el.cursor(if self.stream.is_dragging() {
                    CursorStyle::ClosedHand
                } else {
                    CursorStyle::OpenHand
                })
            })
            .when_some(tile.image.clone(), |el, image| {
                // Zoomed, the picture is larger than the tile, which cuts it
                // off.
                el.child(
                    img(ImageSource::Render(image))
                        .absolute()
                        .left(relative(zoom.x))
                        .top(relative(zoom.y))
                        .w(relative(zoom.scale))
                        .h(relative(zoom.scale))
                        .object_fit(if tile.share {
                            ObjectFit::Contain
                        } else {
                            ObjectFit::Cover
                        }),
                )
            })
            .children(pointer)
            .when(tile.image.is_none() && !tile.share, |el| {
                el.child(
                    Avatar::new(tile.name.clone())
                        .seed(tile.user_id.clone())
                        .place(crate::avatar_motion_model::AvatarPlace::Calls)
                        .image(tile.avatar_url.clone())
                        .size(px(if small { 52. } else { 104. })),
                )
            })
            .when(tile.image.is_none() && tile.share && !unwatched, |el| {
                el.child(
                    div()
                        .text_size(fs(font_size::CALLOUT - 1.))
                        .text_color(theme.muted_foreground)
                        .child(diddy_i18n::t!("Waiting for the stream\u{2026}")),
                )
            })
            .when(tile.share && !controls_hidden, |el| {
                el.child(
                    div()
                        .absolute()
                        .left(px(10.))
                        .top(px(10.))
                        .h(px(20.))
                        .px(px(7.))
                        .flex()
                        .items_center()
                        .rounded(px(5.))
                        .bg(rgb(0xe5484d))
                        .text_color(gpui::white())
                        .text_size(fs(font_size::CAPTION2))
                        .font_weight(FontWeight::BOLD)
                        .child(if key == "local-preview" {
                            "PREVIEW"
                        } else {
                            "LIVE"
                        }),
                )
            })
            .when_some(tile.reaction.clone(), |el, emoji| {
                el.child(
                    div()
                        .absolute()
                        .right(px(if small { 8. } else { 10. }))
                        .top(px(if small { 8. } else { 10. }))
                        .size(px(if small { 32. } else { 48. }))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(tag_bg)
                        .text_color(tag_text)
                        .text_size(fs(if small { 18. } else { 28. }))
                        .child(emoji),
                )
            })
            .when(!controls_hidden, |el| {
                el.child(
                    h_flex()
                        .id(gpui::SharedString::from(format!("tag-{key}")))
                        .when_some(tile.key_problem, |el, problem| {
                            el.tooltip(move |_, cx| {
                                Tooltip::explained(
                                    call_state::key_problem_label(problem),
                                    call_state::key_problem_explanation(problem),
                                    cx,
                                )
                            })
                        })
                        .absolute()
                        .left(px(if small { 8. } else { 10. }))
                        .bottom(px(if small { 8. } else { 10. }))
                        .max_w_full()
                        .h(px(if small { 24. } else { 28. }))
                        .pl(px(8.))
                        .pr(px(10.))
                        .gap(px(6.))
                        .rounded_full()
                        .bg(tag_bg)
                        .text_color(tag_text)
                        .text_size(fs(if small {
                            font_size::CAPTION
                        } else {
                            font_size::BODY
                        }))
                        .font_weight(FontWeight::MEDIUM)
                        .child(
                            icon(
                                if tile.share && tile.muted {
                                    Icon::VolumeMute
                                } else if tile.share {
                                    Icon::ScreenShare
                                } else if tile.muted {
                                    Icon::MicMute
                                } else {
                                    Icon::Mic
                                },
                                px(15.),
                            )
                            .color(if tile.muted {
                                rgb(0xff8a8f).into()
                            } else {
                                tag_text
                            }),
                        )
                        .when(tile.hand_raised, |el| {
                            el.child(div().flex_none().child("\u{270b}"))
                        })
                        .child(div().min_w_0().truncate().child(if tile.waiting {
                            format!("{} \u{b7} Calling\u{2026}", tile.name)
                        } else if let Some(problem) = tile.key_problem {
                            format!(
                                "{} \u{b7} {}",
                                tile.name,
                                call_state::key_problem_label(problem)
                            )
                        } else if tile.dictating {
                            diddy_i18n::t!("{{name}} · Talking to an agent", name = tile.name)
                        } else {
                            tile.name.clone()
                        })),
                )
            })
            .children(offer)
            .children(stop_watching)
            .children(toolbar)
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if let Some(member_id) = watch_on_click.clone() {
                    this.watch_share(member_id, true, cx);
                    return;
                }
                if large {
                    this.stream_clicked(event, window, cx);
                    return;
                }
                this.focus = if this.focus.as_deref() == Some(key.as_str()) {
                    None
                } else {
                    Some(key.clone())
                };
                // A stream put in front takes the zoom keys right away.
                if remote_share && this.focus.is_some() {
                    window.focus(&this.stream.focus, cx);
                }
                cx.notify();
            }))
            .when_some(menu_user, |el, (user, member_id, sound)| {
                el.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        this.user_menu =
                            Some((event.position, user.clone(), member_id.clone(), sound));
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
            })
            .into_any_element()
    }

    pub(super) fn watch_share(&mut self, member_id: String, watch: bool, cx: &mut Context<Self>) {
        // A share we stop watching has nothing to show large.
        if !watch && self.focus.as_deref() == Some(format!("s:{member_id}").as_str()) {
            self.focus = None;
        }
        let state = self.state.clone();
        run_command(&state, cx, move |core| {
            core.watch_call_screen_share(member_id, watch)
        });
        cx.notify();
    }

    /// "Stop watching" in the corner of a share's tile.
    fn stop_watching_button(
        &self,
        member_id: String,
        small: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(gpui::SharedString::from(format!(
                "stop-watching-{member_id}"
            )))
            .absolute()
            .top(px(if small { 6. } else { 10. }))
            .right(px(if small { 6. } else { 10. }))
            .h(px(if small { 22. } else { 28. }))
            .px(px(if small { 8. } else { 10. }))
            .flex()
            .items_center()
            .rounded_full()
            .cursor_pointer()
            .bg(rgba(0x121212a8))
            .hover(|el| el.bg(rgba(0x121212e0)))
            .text_color(rgb(0xf2f2f2))
            .text_size(fs(font_size::CAPTION))
            .font_weight(FontWeight::MEDIUM)
            .child(diddy_i18n::t!("Stop watching"))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.watch_share(member_id.clone(), false, cx);
            }))
            .into_any_element()
    }

    fn roster(
        &self,
        session: &CallSessionView,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let mut seen = std::collections::HashSet::new();
        let people = session
            .participants
            .iter()
            .filter(|p| seen.insert(p.user_id.clone()))
            .map(|p| {
                let person = self.person(&p.user_id);
                let user = UserRef {
                    id: p.user_id.clone(),
                    name: person.name.clone(),
                    avatar_url: person.avatar_url.clone(),
                };
                let open = cx.listener(move |_, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    cx.emit(CallViewEvent::OpenProfile(user.clone()));
                });
                (p.user_id.clone(), person, open)
            })
            .collect::<Vec<_>>();
        let (material, border, label) =
            (theme.material, theme.border, theme.foreground.opacity(0.6));
        let hover = material.blend(theme.list_hover);
        let shadow1 = shadow(theme, 1);
        h_flex()
            .flex_wrap()
            .gap_y(px(8.))
            .gap_x(px(8.))
            .pt(px(12.))
            .px(px(16.))
            .pb(px(4.))
            .child(
                div()
                    .mr(px(4.))
                    .text_size(fs(font_size::CAPTION))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(label)
                    .child(diddy_i18n::t!("In the call")),
            )
            .children(people.into_iter().map(move |(user_id, person, open)| {
                h_flex()
                    .id(gpui::SharedString::from(format!("roster-{user_id}")))
                    .h(px(34.))
                    .max_w(px(240.))
                    .min_w_0()
                    .pl(px(3.))
                    .pr(px(12.))
                    .gap(px(8.))
                    .rounded_full()
                    .border_1()
                    .border_color(border)
                    .bg(material)
                    .shadow(shadow1.clone())
                    .cursor_pointer()
                    .hover(move |el| el.bg(hover))
                    .on_click(open)
                    .child(
                        Avatar::new(person.name.clone())
                            .seed(user_id)
                            .place(crate::avatar_motion_model::AvatarPlace::Calls)
                            .image(person.avatar_url)
                            .size(px(28.)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(fs(font_size::CALLOUT - 1.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(person.name),
                    )
            }))
    }

    pub(super) fn stage(
        &mut self,
        room_id: &str,
        session: CallSessionView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let width = f32::from(window.viewport_size().width);
        let mut tiles = self.tiles(room_id, &session, window, cx);
        if self
            .focus
            .as_deref()
            .is_some_and(|key| !tiles.iter().any(|tile| tile.key == key))
        {
            self.focus = None;
        }
        let watched_stream = |key: &str| {
            tiles
                .iter()
                .any(|tile| tile.key == key && key.starts_with("s:") && tile.offer.is_none())
        };
        self.sync_stream_full_screen(watched_stream, window);
        let large = self
            .stream
            .full_screen_key()
            .map(str::to_owned)
            .or_else(|| self.focus.clone().filter(|key| watched_stream(key)));
        self.stream.show(large.as_deref());
        // The stream on the whole screen is drawn over the window instead.
        let full_screen = self
            .stream
            .full_screen_key()
            .and_then(|key| tiles.iter().position(|tile| tile.key == key))
            .map(|index| tiles.remove(index))
            .map(|tile| over_the_window(self.tile(tile, false, true, cx), window));
        let ringing_alone = call_state::rings_out_alone(&session);
        let calling = ringing_alone
            .then(|| {
                tiles
                    .iter()
                    .position(|tile| tile.waiting)
                    .map(|index| tiles.remove(index))
            })
            .flatten();
        let count = tiles.len();
        let stage = if let Some(calling) = calling {
            // Our own camera, if it is on, stays small below the person we call.
            let own = tiles
                .into_iter()
                .filter(|tile| tile.image.is_some())
                .map(|tile| self.tile(tile, true, false, cx))
                .collect::<Vec<_>>();
            v_flex()
                .size_full()
                .gap(px(12.))
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .child(calling_screen(&calling, &theme)),
                )
                .when(!own.is_empty(), |el| {
                    el.child(
                        h_flex()
                            .flex_none()
                            .h(px(118.))
                            .justify_center()
                            .gap(px(10.))
                            .children(own),
                    )
                })
                .into_any_element()
        } else if let Some(focus) = self.focus.clone() {
            let (focused, others): (Vec<_>, Vec<_>) =
                tiles.into_iter().partition(|tile| tile.key == focus);
            v_flex()
                .size_full()
                .gap(px(12.))
                .children(focused.into_iter().map(|tile| {
                    let large = large.as_deref() == Some(tile.key.as_str());
                    div()
                        .flex_1()
                        .min_h_0()
                        .child(self.tile(tile, false, large, cx))
                }))
                .when(!others.is_empty(), |el| {
                    el.child(
                        h_flex()
                            .id("call-strip")
                            .flex_none()
                            .h(px(118.))
                            .justify_center()
                            .gap(px(10.))
                            .overflow_x_scroll()
                            .children(
                                others
                                    .into_iter()
                                    .map(|tile| self.tile(tile, true, false, cx)),
                            ),
                    )
                })
                .into_any_element()
        } else {
            let columns = grid_columns(count);
            let rows = count.div_ceil(usize::from(columns)).max(1) as u16;
            div()
                .size_full()
                .grid()
                .grid_cols(columns)
                .grid_rows(rows)
                .gap(px(10.))
                .when(columns == 1, |el| el.max_w(px(1100.)).mx_auto())
                .children(
                    tiles
                        .into_iter()
                        .map(|tile| self.tile(tile, false, false, cx)),
                )
                .into_any_element()
        };
        let plugin = self.plugin_panel(window, cx);
        v_flex()
            .flex_1()
            .min_h_0()
            .when(!ringing_alone, |el| {
                el.child(self.roster(&session, &theme, cx))
            })
            .children(plugin)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .px(px(16.))
                    .pt(px(12.))
                    .pb(px(8.))
                    .child(stage),
            )
            .child(self.controls(&session, width, cx))
            .children(full_screen)
            .into_any_element()
    }
}
