//! The room list with its search, the notices above it and one's own account
//! below it.

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Div, ElementId, FontWeight, Hsla, SharedString, Window, div, px,
    uniform_list,
};

use super::Diddy;
use super::login::input_row;
use crate::browser;
use crate::components::{Button, IconButton, Spinner, h_flex, icon, unread_badge, v_flex};
use crate::icons::Icon;
use crate::matrix::Status;
use crate::rules::flow::Event;
use crate::rules::rooms::{self, Room};
use crate::rules::text::{initials, local_part};
use crate::rules::time::row_label;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};

const WIDTH: f32 = 300.;
/// Every row of the list is as tall, headings included.
const ROW: f32 = 48.;

/// A line of the list.
enum Entry {
    Heading(&'static str),
    Room(Box<Room>),
}

/// A round picture of the initials, in the colour of `seed`.
pub(super) fn avatar(name: &str, diameter: f32, ground: Hsla, color: Hsla) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(diameter))
        .rounded_full()
        .bg(color)
        .text_color(ground)
        .text_size(px(diameter * if diameter >= 32. { 0.38 } else { 0.42 }))
        .font_weight(FontWeight::SEMIBOLD)
        .child(initials(name, diameter >= 32.))
}

pub(super) fn room_glyph(room: &Room) -> Icon {
    if room.public {
        Icon::HashGlobe
    } else {
        Icon::Hash
    }
}

impl Diddy {
    pub(super) fn sidebar(
        &mut self,
        narrow: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let search = self.inputs.search.read(cx).value().to_owned();
        let (group, direct) = rooms::sections(&self.rooms, &search);
        let mut entries = Vec::new();
        for (title, rooms) in [
            (diddy_i18n::t!("Rooms"), group),
            (diddy_i18n::t!("Direct Messages"), direct),
        ] {
            if !rooms.is_empty() {
                entries.push(Entry::Heading(title));
                entries.extend(rooms.into_iter().cloned().map(Box::new).map(Entry::Room));
            }
        }

        let list: AnyElement = if entries.is_empty() {
            let note = if !self.rooms_loaded {
                h_flex()
                    .gap(px(8.))
                    .child(Spinner::new().size(px(16.)))
                    .child(diddy_i18n::t!("Loading rooms …"))
            } else if search.trim().is_empty() {
                div().child(diddy_i18n::t!("No rooms yet"))
            } else {
                div().child(diddy_i18n::t!("No room matches your search"))
            };
            v_flex()
                .flex_1()
                .items_center()
                .pt(px(24.))
                .text_size(fs(font_size::BODY))
                .text_color(theme.muted_foreground)
                .child(note)
                .into_any_element()
        } else {
            uniform_list(
                "rooms",
                entries.len(),
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    range
                        .filter_map(|ix| entries.get(ix))
                        .map(|entry| this.entry(entry, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.room_list)
            .flex_1()
            .into_any_element()
        };

        let header = h_flex()
            .flex_none()
            .h(px(52.))
            .px(px(16.))
            .gap(px(10.))
            .border_b_1()
            .border_color(theme.sidebar_border)
            .child(super::login::logo(26.))
            .child(
                div()
                    .text_size(fs(font_size::CALLOUT))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(diddy_i18n::t!("Diddy")),
            );

        let status = match self.status {
            Status::Online => None,
            Status::Connecting => Some(diddy_i18n::t!("Connecting...")),
            Status::Offline => Some(diddy_i18n::t!("Connection lost – trying again …")),
            Status::Failing => Some(diddy_i18n::t!("Homeserver unreachable")),
        }
        .map(|text| {
            h_flex()
                .flex_none()
                .gap(px(8.))
                .px(px(16.))
                .py(px(6.))
                .bg(theme.warning_container)
                .text_color(theme.warning_on_container)
                .text_size(fs(font_size::CAPTION))
                .child(
                    Spinner::new()
                        .size(px(12.))
                        .color(theme.warning_on_container),
                )
                .child(div().flex_1().min_w_0().child(text))
        });

        let recovery = self
            .flow
            .session()
            .is_some_and(|session| session.needs_recovery)
            .then(|| {
                v_flex()
                    .flex_none()
                    .m(px(8.))
                    .p(px(12.))
                    .gap(px(8.))
                    .rounded(radius::ROW)
                    .bg(theme.primary_container)
                    .text_color(theme.primary_on_container)
                    .text_size(fs(font_size::BODY))
                    .line_height(fs(18.))
                    .child(diddy_i18n::t!(
                        "Enter your recovery key to read older encrypted messages"
                    ))
                    .child(
                        Button::new("enter-recovery", diddy_i18n::t!("Enter Key"))
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.event(Event::RecoveryOpened, window, cx);
                            })),
                    )
            });

        let user_id = self
            .session
            .as_ref()
            .map(|session| session.user_id())
            .unwrap_or_default();
        let name = local_part(&user_id).to_owned();
        let account = h_flex()
            .flex_none()
            .gap(px(10.))
            .h(px(56.))
            .px(px(12.))
            .border_t_1()
            .border_color(theme.sidebar_border)
            .child(avatar(
                &name,
                32.,
                theme.background,
                theme.user_color(&user_id),
            ))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(fs(font_size::BODY))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(fs(font_size::CAPTION2))
                            .text_color(theme.muted_foreground)
                            .child(user_id.clone()),
                    ),
            )
            .child(
                IconButton::new("sign-out", Icon::Power, diddy_i18n::t!("Sign Out")).on_click(
                    cx.listener(|this, _, window, cx| {
                        this.event(Event::SignOutClicked, window, cx);
                    }),
                ),
            );

        v_flex()
            .h_full()
            .when(narrow, |el| el.w_full())
            .when(!narrow, |el| {
                el.flex_none()
                    .w(px(WIDTH))
                    .border_r_1()
                    .border_color(theme.sidebar_border)
            })
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .child(header)
            .children(status)
            .children(recovery)
            .child(div().flex_none().p(px(8.)).child(input_row(
                cx,
                &self.inputs.search,
                None,
                false,
            )))
            .child(list)
            .child(account)
            .into_any_element()
    }

    fn entry(&self, entry: &Entry, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let room = match entry {
            Entry::Heading(title) => {
                return h_flex()
                    .h(px(ROW))
                    .w_full()
                    .items_end()
                    .px(px(16.))
                    .pb(px(6.))
                    .text_size(fs(font_size::CAPTION))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child(*title)
                    .into_any_element();
            }
            Entry::Room(room) => room,
        };
        let selected = self.flow.open().is_some_and(|open| open.room == room.id);
        let unread = !room.unread.is_empty();
        let badge = (room.unread.notifications > 0)
            .then(|| SharedString::from(rooms::badge_label(room.unread.notifications)));
        let mention = room.unread.highlights > 0 || room.direct;
        let badge = unread.then(|| unread_badge(badge, mention, &theme));
        let line = room.preview.as_ref().map(|preview| preview.line());
        let time = room
            .preview
            .as_ref()
            .filter(|_| room.direct)
            .map(|preview| row_label(browser::local_time(preview.at_ms), browser::now()));
        let picture = if room.direct {
            avatar(
                &room.name,
                34.,
                theme.background,
                theme.user_color(&room.id),
            )
        } else {
            h_flex()
                .flex_none()
                .justify_center()
                .size(px(34.))
                .child(icon(room_glyph(room), px(18.)).color(theme.muted_foreground))
        };
        let id = room.id.clone();
        div()
            .h(px(ROW))
            .w_full()
            .px(px(8.))
            .py(px(1.))
            .child(
                h_flex()
                    .id(ElementId::Name(room.id.clone().into()))
                    .size_full()
                    .gap(px(10.))
                    .px(px(8.))
                    .rounded(radius::ROW)
                    .cursor_pointer()
                    .when(selected, |el| el.bg(theme.list_active))
                    .when(!selected, |el| el.hover(|el| el.bg(theme.list_hover)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open(id.clone(), window, cx);
                    }))
                    .child(picture)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                h_flex()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(fs(14.))
                                            .line_height(fs(19.))
                                            .when(unread, |el| el.font_weight(FontWeight::SEMIBOLD))
                                            .child(room.name.clone()),
                                    )
                                    .children(time.map(|time| {
                                        div()
                                            .flex_none()
                                            .text_size(fs(font_size::CAPTION2))
                                            .text_color(theme.muted_foreground)
                                            .child(time)
                                    })),
                            )
                            .children(line.map(|line| {
                                div()
                                    .truncate()
                                    .text_size(fs(font_size::CAPTION))
                                    .line_height(fs(16.))
                                    .text_color(theme.muted_foreground)
                                    .child(line)
                            })),
                    )
                    .children(badge),
            )
            .into_any_element()
    }
}
