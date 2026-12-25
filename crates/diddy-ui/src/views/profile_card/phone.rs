//! The profile on a phone: a card that floats at the bottom of the screen, with the person in its
//! middle, tiles for what one does with them and groups of rows for what they tell about
//! themselves. A profile frame lies around the card itself.

use std::rc::Rc;
use std::sync::Arc;

use diddy_core::profile_decor::{fit_card_width, profile_effect, profile_frame};
use diddy_core::profile_layout::{
    CardLayout, CardModule, activity_label, card_layout, link_display_name, visible_modules,
};
use diddy_core::{DiddyProfile, Presence, UserProfile};
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Div, ElementId, FontWeight, Hsla, SharedString, Stateful, Window, div, px,
};

use super::chips::color_dot;
use super::modules::{activity_icon, link_icon};
use super::{
    AVATAR_RING, CardMenu, Copied, Mutual, ProfileCard, ProfileCardEvent, accent_of, badge_chip,
    banner, card_surface, card_theme,
};
use crate::components::press::{press_mark, rounded_press_mark};
use crate::components::sheet::{self, Pulled, SheetHandle, SheetParts};
use crate::components::{Avatar, Spinner, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::native::{Haptic, haptic};
use crate::phone_theme::{faint, on_phone};
use crate::profile_card_model::{mutual_rooms_label, server_of};
use crate::profile_model::{name_color, presence_label};
use crate::theme::{Theme, fs};
use crate::views::phone::insets;
use crate::views::profile_decor::{decor_prefs, effect_overlay, frame_room, framed};
use crate::views::styled_name::{name_style_of, styled_name};

/// Between the card and the edges of the screen.
const MARGIN: f32 = 8.;
/// The corners of the card. A frame is drawn for the smaller ones of the card on a computer.
const CORNER: f32 = 32.;
const FRAMED_CORNER: f32 = 18.;
const BANNER: f32 = 124.;
/// Without a picture or colours of its own.
const PLAIN_BANNER: f32 = 92.;
const PICTURE: f32 = 96.;
/// What the content keeps clear of the card's edge.
const EDGE: f32 = 16.;
const GROUP_CORNER: f32 = 16.;

/// How wide the card is on a screen of `screen`.
fn room_inside(screen: f32) -> f32 {
    (screen - 2. * MARGIN).max(0.)
}

/// How much of the screen the card may take, between the notch and the edge at the bottom.
fn height_inside(screen: f32, notch: f32, frame: f32) -> f32 {
    // What is behind it stays in view, as with every sheet.
    (screen - notch - 10. - MARGIN - frame).max(0.)
}

/// What a person tells about themselves, in the order they chose.
struct Told<'a> {
    diddy: &'a DiddyProfile,
    accent: Option<Hsla>,
}

impl ProfileCard {
    pub(super) fn render_on_phone(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = self.user.id.clone();
        let (own, presence, status) = self.standing(cx);
        let profile: Option<Arc<UserProfile>> = self.state.read(cx).profiles.get(&id).cloned();
        let profile = profile.as_deref();
        let diddy = profile.and_then(|p| p.diddy.as_ref());
        let theme = on_phone(card_theme(profile, cx));
        let accent = accent_of(profile).map(|(accent, _)| accent);
        let viewport = window.viewport_size();

        let prefs = decor_prefs(cx);
        let frame = profile_frame(diddy).filter(|_| prefs.frames);
        let most = room_inside(viewport.width.into());
        let width = match &frame {
            Some(frame) => fit_card_width(most, viewport.width.into(), frame.geometry()),
            None => most,
        };
        let room = frame_room(frame.as_ref(), width);
        let corner = px(if frame.is_some() {
            FRAMED_CORNER
        } else {
            CORNER
        });
        let most_high = height_inside(
            viewport.height.into(),
            insets().top.into(),
            room.top + room.bottom,
        );

        let color = name_color(&id, profile, &theme);
        let top = div()
            .relative()
            .flex_none()
            .child(banner(
                profile,
                None,
                color,
                (BANNER, PLAIN_BANNER),
                corner,
                cx.entity_id(),
                cx,
            ))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(sheet::grabber(&theme)),
            );
        let person = self.person(profile, presence, status, &theme, cx);
        let tiles = self.tiles(own, profile, &theme, cx);
        let told = diddy
            .map(|diddy| Told { diddy, accent }.groups(&theme))
            .unwrap_or_default();
        let facts = self.facts(own, &theme, cx);
        let version = diddy.and_then(|d| d.client_version.clone()).map(|version| {
            div()
                .w_full()
                .text_center()
                .text_size(fs(12.))
                .text_color(faint(&theme))
                .child(diddy_i18n::t!("Diddy {{version}}", version = version))
        });
        let rest = v_flex()
            .id("profile-more-about")
            .flex_shrink(1.)
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .mt(px(12.))
            .px(px(EDGE))
            .pt(px(4.))
            .pb(insets().bottom.max(px(EDGE)))
            .gap(px(12.))
            .children(self.notices(cx))
            .children(told)
            .children(facts)
            .children(version);

        let card = v_flex()
            .id("profile-card")
            .track_focus(&self.focus)
            .w(px(width))
            .max_h(px(most_high))
            .rounded(corner)
            .bg(card_surface(&theme))
            .text_color(theme.foreground)
            .map(|el| match accent {
                Some(accent) => el.border_2().border_color(accent),
                None => el.border_1().border_color(theme.rim),
            })
            .child(top)
            .child(person)
            .child(tiles)
            .child(rest);
        let effect = profile_effect(diddy).map(|effect| {
            let elapsed = self.opened_at.elapsed().as_secs_f64() * 1000.;
            effect_overlay(&effect, width, elapsed, cx.entity_id(), cx)
        });
        self.schedule_effect(effect.as_ref().and_then(|e| e.next_change_in), cx);
        let card = div()
            .relative()
            .flex_none()
            .child(card)
            .children(effect.map(|effect| effect.element))
            .into_any_element();
        let card = match &frame {
            Some(frame) => framed(card, frame, width, cx.entity_id(), cx),
            None => card,
        };

        let id = ElementId::from("profile-sheet");
        let handle = SheetHandle::new(&id, window, cx);
        let this = cx.weak_entity();
        let close: sheet::Close = Rc::new(move |_, cx| {
            this.update(cx, |_, cx| cx.emit(ProfileCardEvent::Close))
                .ok();
        });
        sheet::sheet(
            div().id(id),
            SheetParts {
                handle,
                pulled: Pulled::AtStart(self.scroll.clone()),
                close: Some(close),
                outside: true,
                full: false,
                above: None,
                background: gpui::transparent_black(),
                grabber_on_top: false,
                floating: true,
                children: vec![
                    v_flex()
                        .w_full()
                        .items_center()
                        .pb(px(MARGIN))
                        .child(card)
                        .into_any_element(),
                ],
            },
            window,
            cx,
        )
        .into_any_element()
    }

    /// The picture over the banner, and under it who it is.
    fn person(
        &self,
        profile: Option<&UserProfile>,
        presence: Option<Presence>,
        status: Option<String>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = self.user.id.clone();
        let surface = card_surface(theme);
        let name = self.display_name(cx);
        let color = name_color(&id, profile, theme);
        let style = name_style_of(profile, cx);
        let picture = profile
            .and_then(|p| p.avatar_url.clone())
            .or_else(|| self.user.avatar_url.clone());
        let mut avatar = Avatar::new(name.clone())
            .seed(id.clone())
            .place(crate::avatar_motion_model::AvatarPlace::ProfileCard)
            .image(picture)
            .size(px(PICTURE));
        if let Some(presence) = presence {
            avatar = avatar.presence(presence).presence_ring(surface);
        }
        let badges: Vec<_> = profile
            .iter()
            .flat_map(|p| &p.badges)
            .enumerate()
            .map(|(ix, badge)| badge_chip(ix, badge, theme, cx.entity_id(), cx))
            .collect();
        let copied = self.copied == Some(Copied::User);
        let address = h_flex()
            .id("profile-copy-id")
            .relative()
            .max_w_full()
            .min_h(px(28.))
            .px(px(8.))
            .gap(px(6.))
            .text_size(fs(15.))
            .text_color(theme.muted_foreground)
            .child(rounded_press_mark(px(8.), theme.ghost_active))
            .child(div().min_w_0().truncate().child(id.clone()))
            .children(copied.then(|| icon(Icon::Check, px(15.)).color(theme.success)))
            .on_click(cx.listener(move |this, _, _, cx| {
                haptic(Haptic::Success, cx);
                this.copy(id.clone(), Copied::User, cx);
            }));
        v_flex()
            .flex_none()
            .mt(px(-(PICTURE / 2. + AVATAR_RING)))
            .px(px(EDGE))
            .items_center()
            .child(
                div()
                    .flex_none()
                    .p(px(AVATAR_RING))
                    .rounded_full()
                    .bg(surface)
                    .child(avatar),
            )
            .child(
                h_flex()
                    .max_w_full()
                    .pt(px(6.))
                    .justify_center()
                    .gap(px(8.))
                    .text_size(fs(24.))
                    .line_height(fs(30.))
                    .font_weight(FontWeight::BOLD)
                    .child(styled_name(name, &style, Some(color)))
                    .children(
                        profile
                            .is_none()
                            .then(|| Spinner::new().size(px(16.)).into_any_element()),
                    ),
            )
            .child(address)
            .children(status_line(presence, status).map(|line| {
                div()
                    .max_w_full()
                    .text_center()
                    .text_size(fs(15.))
                    .line_height(fs(20.))
                    .line_clamp(2)
                    .child(line)
            }))
            .when(!badges.is_empty(), |el| {
                el.child(
                    h_flex()
                        .pt(px(8.))
                        .flex_wrap()
                        .justify_center()
                        .gap(px(6.))
                        .children(badges),
                )
            })
    }

    /// What one does with the person, side by side.
    fn tiles(
        &self,
        own: bool,
        profile: Option<&UserProfile>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let main = accent_of(profile).unwrap_or((theme.primary, theme.primary_foreground));
        let first = if own {
            tile(
                "profile-edit",
                Icon::Pencil,
                diddy_i18n::t!("Edit"),
                false,
                Some(main),
                theme,
            )
            .on_click(cx.listener(|_, _, _, cx| cx.emit(ProfileCardEvent::Edit)))
        } else {
            tile(
                "profile-message",
                Icon::Message,
                diddy_i18n::t!("Message"),
                self.opening_chat,
                Some(main),
                theme,
            )
            .on_click(cx.listener(|this, _, _, cx| this.message(cx)))
        };
        let call = (!own).then(|| {
            tile(
                "profile-call",
                Icon::Phone,
                diddy_i18n::t!("Call"),
                self.calling,
                None,
                theme,
            )
            .on_click(cx.listener(|this, _, _, cx| this.call(cx)))
        });
        let more = tile(
            "profile-more",
            Icon::HorizontalDots,
            diddy_i18n::t!("More"),
            self.blocking,
            None,
            theme,
        )
        .on_click(cx.listener(|this, event, _, cx| this.toggle_menu(CardMenu::Options, event, cx)));
        h_flex()
            .flex_none()
            .pt(px(16.))
            .px(px(EDGE))
            .gap(px(8.))
            .child(first)
            .children(call)
            .child(more)
    }

    /// The role in the room, the rooms in common and a server other than one's own.
    fn facts(&self, own: bool, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.state.read(cx);
        let own_server = state.own_user_id().and_then(server_of).map(str::to_owned);
        let mut rows = Vec::new();
        if let Some(moderation) = &self.moderation {
            let tag = moderation.target_tag();
            let fixed = moderation.target_creator;
            let value = h_flex()
                .min_w_0()
                .gap(px(8.))
                .child(if self.power_busy {
                    Spinner::new().size(px(14.)).into_any_element()
                } else {
                    color_dot(tag.color.as_deref(), theme).into_any_element()
                })
                .child(div().min_w_0().truncate().child(tag.label()));
            let role = row("profile-role", diddy_i18n::t!("Role"), theme).child(value);
            rows.push(if fixed {
                role
            } else {
                opens(role, theme).on_click(
                    cx.listener(|this, event, _, cx| this.toggle_menu(CardMenu::Power, event, cx)),
                )
            });
        }
        if !own && let Mutual::Loaded(rooms) = &self.mutual {
            let label = mutual_rooms_label(Some(rooms.len()));
            let shared = row("profile-mutual", label, theme);
            rows.push(if rooms.is_empty() {
                shared
            } else {
                opens(shared, theme).on_click(
                    cx.listener(|this, event, _, cx| this.toggle_menu(CardMenu::Mutual, event, cx)),
                )
            });
        }
        if let Some(server) =
            server_of(&self.user.id).filter(|server| own_server.as_deref() != Some(*server))
        {
            let server = div().min_w_0().truncate().child(server.to_owned());
            let home = row("profile-server", diddy_i18n::t!("Homeserver"), theme).child(server);
            rows.push(opens(home, theme).on_click(
                cx.listener(|this, event, _, cx| this.toggle_menu(CardMenu::Server, event, cx)),
            ));
        }
        (!rows.is_empty()).then(|| {
            group(None, theme)
                .children(lined(rows, theme))
                .into_any_element()
        })
    }
}

/// What stands under the name: whether the person is there, and what they say about it.
fn status_line(presence: Option<Presence>, status: Option<String>) -> Option<SharedString> {
    let status = status
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let presence = presence.map(presence_label);
    match (presence, status) {
        (Some(presence), Some(status)) => Some(format!("{presence} · {status}").into()),
        (Some(presence), None) => Some(presence.to_owned().into()),
        (None, status) => status.map(Into::into),
    }
}

impl Told<'_> {
    fn groups(&self, theme: &Theme) -> Vec<AnyElement> {
        let settings = card_layout(Some(self.diddy));
        // There is room for everything on a phone, as in the large window of a computer.
        visible_modules(&settings, CardLayout::Expanded)
            .into_iter()
            .filter_map(|module| self.group(module, theme))
            .collect()
    }

    fn group(&self, module: CardModule, theme: &Theme) -> Option<AnyElement> {
        let diddy = self.diddy;
        let tint = self.accent.unwrap_or(theme.muted_foreground);
        Some(match module {
            CardModule::Bio => {
                let bio = diddy.bio.clone()?;
                group(Some(diddy_i18n::t!("About me")), theme)
                    .child(
                        div()
                            .px(px(EDGE))
                            .pb(px(12.))
                            .text_size(fs(16.))
                            .line_height(fs(22.))
                            .child(bio),
                    )
                    .into_any_element()
            }
            CardModule::Activity => {
                let activity = diddy.activity.as_ref()?;
                let art = div()
                    .flex_none()
                    .size(px(44.))
                    .rounded(px(10.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(self.accent.unwrap_or(theme.primary))
                    .text_color(gpui::white())
                    .child(icon(activity_icon(&activity.kind), px(22.)).filled(true));
                let detail = activity.detail.clone().map(|detail| {
                    div()
                        .text_size(fs(13.))
                        .line_height(fs(18.))
                        .text_color(theme.muted_foreground)
                        .line_clamp(2)
                        .child(detail)
                });
                group(Some(activity_label(&activity.kind)), theme)
                    .child(
                        h_flex()
                            .px(px(EDGE))
                            .pb(px(12.))
                            .gap(px(12.))
                            .child(art)
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(fs(16.))
                                            .line_height(fs(21.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .line_clamp(2)
                                            .child(activity.text.clone()),
                                    )
                                    .children(detail),
                            ),
                    )
                    .into_any_element()
            }
            CardModule::About => {
                let facts = diddy.about.as_ref()?.facts();
                if facts.is_empty() {
                    return None;
                }
                let rows = facts.into_iter().map(|(label, value)| {
                    row(label, diddy_i18n::text(label), theme)
                        .child(div().min_w_0().truncate().child(value.to_owned()))
                });
                group(None, theme)
                    .children(lined(rows, theme))
                    .into_any_element()
            }
            CardModule::Interests => {
                if diddy.interests.is_empty() {
                    return None;
                }
                let (fill, text) = match self.accent {
                    Some(accent) => (accent.opacity(0.18), theme.foreground),
                    None => (theme.foreground.opacity(0.08), theme.foreground),
                };
                group(Some(diddy_i18n::t!("Interests")), theme)
                    .child(
                        h_flex()
                            .flex_wrap()
                            .px(px(EDGE))
                            .pb(px(14.))
                            .gap(px(6.))
                            .children(diddy.interests.iter().map(|tag| {
                                h_flex()
                                    .max_w_full()
                                    .h(fs(30.))
                                    .px(px(12.))
                                    .rounded_full()
                                    .bg(fill)
                                    .text_color(text)
                                    .text_size(fs(14.))
                                    .child(div().truncate().child(tag.clone()))
                            })),
                    )
                    .into_any_element()
            }
            CardModule::Links => {
                if diddy.links.is_empty() {
                    return None;
                }
                let rows = diddy.links.iter().enumerate().map(|(ix, link)| {
                    let url = link.url.clone();
                    let name = link_display_name(&link.kind, &link.url);
                    row(ElementId::named_usize("profile-link", ix), name, theme)
                        .child(icon(link_icon(&link.kind), px(18.)).color(tint))
                        .child(press_mark(theme))
                        .on_click(move |_, _, cx| cx.open_url(&url))
                });
                group(None, theme)
                    .children(lined(rows, theme))
                    .into_any_element()
            }
            // Among the facts.
            CardModule::SharedRooms => return None,
        })
    }
}

/// A group of rows, or of something under a small heading.
fn group(heading: Option<&'static str>, theme: &Theme) -> Div {
    v_flex()
        .w_full()
        .flex_none()
        .rounded(px(GROUP_CORNER))
        .overflow_hidden()
        .bg(theme.foreground.opacity(0.06))
        .children(heading.map(|heading| {
            div()
                .px(px(EDGE))
                .pt(px(10.))
                .pb(px(4.))
                .text_size(fs(13.))
                .line_height(fs(18.))
                .text_color(theme.muted_foreground)
                .child(heading)
        }))
}

/// `rows` with hairlines between them.
fn lined(
    rows: impl IntoIterator<Item = Stateful<Div>>,
    theme: &Theme,
) -> impl Iterator<Item = Div> {
    let line = theme.foreground.opacity(0.08);
    rows.into_iter().enumerate().map(move |(ix, row)| {
        v_flex()
            .w_full()
            .when(ix > 0, |el| el.child(div().h(px(1.)).ml(px(EDGE)).bg(line)))
            .child(row)
    })
}

/// A row with its label at the start and the rest in grey at the end.
fn row(id: impl Into<ElementId>, label: impl Into<SharedString>, theme: &Theme) -> Stateful<Div> {
    h_flex()
        .id(id)
        .relative()
        .w_full()
        .min_h(px(48.))
        .px(px(EDGE))
        .gap(px(8.))
        .text_size(fs(16.))
        .line_height(fs(21.))
        .text_color(theme.muted_foreground)
        .child(
            div()
                .flex_1()
                .min_w(px(80.))
                .truncate()
                .text_color(theme.foreground)
                .child(label.into()),
        )
}

/// A row that leads to something.
fn opens(row: Stateful<Div>, theme: &Theme) -> Stateful<Div> {
    row.child(icon(Icon::ChevronRight, px(16.)).color(faint(theme)))
        .child(press_mark(theme))
}

/// An icon over its label. `solid` fills the one that is the main thing to do.
fn tile(
    id: &'static str,
    glyph: Icon,
    label: &'static str,
    busy: bool,
    solid: Option<(Hsla, Hsla)>,
    theme: &Theme,
) -> Stateful<Div> {
    let (fill, text) = solid.unwrap_or((theme.foreground.opacity(0.08), theme.foreground));
    v_flex()
        .id(id)
        .relative()
        .flex_1()
        .min_w_0()
        .min_h(px(60.))
        .items_center()
        .justify_center()
        .gap(px(4.))
        .px(px(4.))
        .rounded(px(GROUP_CORNER))
        .bg(fill)
        .text_color(text)
        .child(rounded_press_mark(
            px(GROUP_CORNER),
            theme.foreground.opacity(0.14),
        ))
        .child(div().h(px(24.)).flex().items_center().child(if busy {
            Spinner::new().size(px(18.)).into_any_element()
        } else {
            icon(glyph, px(22.))
                .filled(solid.is_some())
                .into_any_element()
        }))
        .child(
            div()
                .max_w_full()
                .truncate()
                .text_size(fs(12.))
                .line_height(fs(16.))
                .font_weight(FontWeight::MEDIUM)
                .child(label),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_keeps_clear_of_the_edges_and_the_notch() {
        assert_eq!(room_inside(393.), 377.);
        assert_eq!(room_inside(10.), 0.);
        assert_eq!(height_inside(852., 59., 0.), 775.);
        // A frame is as much of the screen as the card.
        assert_eq!(height_inside(852., 59., 80.), 695.);
        assert_eq!(height_inside(50., 59., 0.), 0.);
    }

    #[test]
    fn the_line_under_the_name_says_only_what_is_known() {
        let line = |presence, status: Option<&str>| {
            status_line(presence, status.map(str::to_owned)).map(|line| line.to_string())
        };
        let online = presence_label(Presence::Online);
        assert_eq!(line(None, None), None);
        assert_eq!(line(None, Some("  ")), None);
        assert_eq!(line(Some(Presence::Online), None).as_deref(), Some(online));
        assert_eq!(line(None, Some("lunch")).as_deref(), Some("lunch"));
        assert_eq!(
            line(Some(Presence::Online), Some(" lunch ")),
            Some(format!("{online} · lunch"))
        );
    }
}
