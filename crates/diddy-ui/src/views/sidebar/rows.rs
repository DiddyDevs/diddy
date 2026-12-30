//! The rows of the room list. Rooms take one line; direct chats take two, with
//! the last message and its time.

use std::cell::Cell;
use std::rc::Rc;

use diddy_core::{NotificationLevel, RoomSummary};
use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, BoxShadow, ClickEvent, Context, Div, ElementId, FontWeight, Hsla,
    MouseButton, MouseDownEvent, Pixels, ScrollEvent, SharedString, Stateful, Window, canvas, div,
    point, px,
};

use super::membership::Menu;
use super::{Sidebar, live};
use crate::components::{
    self, Avatar, Button, EmptyState, IconButton, IconButtonSize, Tooltip, focus, h_flex, icon,
    v_flex,
};
use crate::icons::Icon;
use crate::rail::{self, RailSelection, Unread};
use crate::room_list_rows::{self, Add, Header, Row};
use crate::room_preview::preview_line;
use crate::state::Page;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};
use crate::views::trust_mark;

/// How long the pointer has to rest on a room before it is prepared: longer
/// than it takes to pass a row, shorter than it takes to click it.
const PREPARE_AFTER_HOVER: std::time::Duration = std::time::Duration::from_millis(60);
/// Space between two rows, for a selected one next to a hovered one.
const ROW_GAP: Pixels = px(2.);
const OPTIONS_SIZE: Pixels = px(24.);
const DIRECT_AVATAR: f32 = 36.;

/// How strongly a room's name stands out: what is new first, then what is
/// quiet, then what the user does not want to hear of.
fn name_strength(unread: Unread, active: bool, muted: bool) -> f32 {
    if !unread.is_empty() || active {
        1.
    } else if muted {
        0.45
    } else {
        0.7
    }
}

/// The ring of the row the keyboard is on, inside of it because the list
/// cuts off what is outside.
fn inner_ring(theme: &Theme) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: theme.primary,
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(2.),
        inset: true,
    }]
}

impl Sidebar {
    /// The row at `index`, built only while it is in view.
    pub(super) fn render_list_row(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(row) = self.list_rows.get(index) else {
            return div().into_any_element();
        };
        let theme = cx.theme().clone();
        let focused = self.keyboard_row(window) == Some(index);
        let is_room = matches!(row, Row::Room { .. });
        let listed_above = room_list_rows::listed_above(&self.list_rows, index);
        let content = match row {
            Row::Inbox => self.render_inbox_nav(&theme, cx),
            Row::Invites(count) => self.render_invites_row(*count, focused, &theme, cx),
            Row::Empty => self.render_empty_space(cx),
            Row::Header(header) => self.render_category(header, focused, &theme, cx),
            Row::Room { room, active } => self.render_room_item(room, *active, focused, &theme, cx),
            Row::LeftRooms => v_flex()
                .flex_none()
                .children(self.render_left_rooms(cx))
                .into_any_element(),
        };
        // A line of text per step of the wheel; the list's own 20 px are
        // slow. Rows hear the wheel before the list does.
        let line_height = window.line_height();
        v_flex()
            // Two rows of one room need two ids: of two with the same, only
            // the first hears a click.
            .id(("room-list-row", listed_above))
            .w_full()
            .child(content)
            // The shortcuts go on from the row that was clicked, also when the
            // room is in the list twice.
            .when(is_room, |el| {
                el.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, _| this.cursor = Some(index)),
                )
            })
            .on_scroll(cx.listener(move |this, event: &ScrollEvent, _, cx| {
                this.list.scroll_by(-event.delta.pixel_delta(line_height).y);
                cx.stop_propagation();
                cx.notify();
            }))
            .into_any_element()
    }

    /// The shape of the rows that open a page: an icon and a label.
    fn page_row(
        &self,
        id: impl Into<ElementId>,
        glyph: Icon,
        label: &'static str,
        selected: bool,
        badge: Unread,
        theme: &Theme,
    ) -> Stateful<Div> {
        let hover = theme.list_hover;
        h_flex()
            .id(id)
            .h(fs(34.))
            .w_full()
            .flex_none()
            .px(px(8.))
            .gap(px(8.))
            .rounded(radius::CONTROL)
            .cursor_pointer()
            .text_size(fs(font_size::BODY))
            .font_weight(if badge.is_empty() {
                FontWeight::MEDIUM
            } else {
                FontWeight::SEMIBOLD
            })
            .when(selected, |el| el.bg(theme.list_active))
            .when(!selected, |el| el.hover(move |el| el.bg(hover)))
            .child(
                div()
                    .size(px(24.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .child(icon(glyph, px(18.)).filled(selected)),
            )
            .child(div().flex_1().min_w_0().truncate().child(label))
            .children((!badge.is_empty()).then(|| room_badge(badge, theme)))
    }

    pub(super) fn render_invites_row(
        &self,
        count: usize,
        focused: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.state.read(cx).phone {
            return self.render_phone_invites_row(count, cx);
        }
        let row = self
            .page_row(
                "home-invites",
                Icon::Mail,
                diddy_i18n::t!("Invites"),
                false,
                rail::invite_badge(count),
                theme,
            )
            .when(focused, |el| el.shadow(inner_ring(theme)))
            .on_click(cx.listener(|this, _, _, cx| this.open_invites(cx)));
        div().pb(px(12.)).child(row).into_any_element()
    }

    pub(super) fn open_invites(&mut self, cx: &mut Context<Self>) {
        self.state
            .update(cx, |state, cx| state.open_inbox(Page::Invites, cx));
    }

    fn render_inbox_nav(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let state = self.state.read(cx);
        let open = state.page.clone();
        let invites = state.invites.len();
        let rows = rail::INBOX_PAGES.iter().map(|page| {
            let (id, glyph) = match page {
                Page::Invites => ("inbox-invites", Icon::Mail),
                Page::Saved => ("inbox-saved", Icon::Bookmark),
                _ => ("inbox-notifications", Icon::MessageUnread),
            };
            let invites = if *page == Page::Invites { invites } else { 0 };
            let target = page.clone();
            let row = self
                .page_row(
                    id,
                    glyph,
                    rail::inbox_page_title(page).unwrap_or_default(),
                    open.as_ref() == Some(page),
                    rail::invite_badge(invites),
                    theme,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let page = target.clone();
                    this.state.update(cx, |state, cx| state.open_page(page, cx));
                }));
            focus::control(row, theme).into_any_element()
        });
        v_flex()
            .flex_none()
            .gap(ROW_GAP)
            .children(rows.collect::<Vec<_>>())
            .into_any_element()
    }

    /// A space without a joined room: its lobby lists what there is to join.
    fn render_empty_space(&self, cx: &mut Context<Self>) -> AnyElement {
        let RailSelection::Space(space) = self.state.read(cx).rail.clone() else {
            return div()
                .p(px(8.))
                .text_size(fs(font_size::BODY))
                .text_color(cx.theme().muted_foreground)
                .child(diddy_i18n::t!("No rooms here."))
                .into_any_element();
        };
        EmptyState::new(Icon::Hash, diddy_i18n::t!("No Rooms"))
            .compact()
            .text(diddy_i18n::t!("Open the lobby to find rooms you can join."))
            .action(
                Button::new("empty-lobby", diddy_i18n::t!("Open Lobby"))
                    .soft()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let page = Page::Lobby(space.clone());
                        this.state.update(cx, |state, cx| state.open_page(page, cx));
                    })),
            )
            .into_any_element()
    }

    fn render_category(
        &self,
        header: &Header,
        focused: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let category = header.category.clone();
        let add = header.add.map(|add| {
            let label = match add {
                Add::Room => diddy_i18n::t!("Create Room"),
                Add::Chat => diddy_i18n::t!("New Message"),
            };
            IconButton::new(
                ElementId::Name(format!("add-{}", header.id).into()),
                Icon::Plus,
                label,
            )
            .size(IconButtonSize::Small)
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                match add {
                    Add::Room => this
                        .membership
                        .dialogs()
                        .update(cx, |dialogs, cx| dialogs.open_create(window, cx)),
                    Add::Chat => this.open_create_chat(cx),
                };
            }))
        });
        if self.state.read(cx).phone {
            return phone_category(
                header,
                theme,
                cx.listener(move |this, _, _, cx| this.toggle_category(&category, cx)),
            );
        }
        div()
            .when(header.gap, |el| el.pt(px(12.)))
            .child(category_header(
                &header.id,
                header.label.clone().into(),
                header.folded,
                header.unread,
                add,
                focused,
                theme,
                cx.listener(move |this, _, _, cx| this.toggle_category(&category, cx)),
            ))
            .into_any_element()
    }

    /// "New Message": the page where a direct chat starts.
    pub(super) fn open_create_chat(&mut self, cx: &mut Context<Self>) {
        self.state
            .update(cx, |state, cx| state.open_page(Page::CreateChat, cx));
    }

    /// A room's row and, while it has a call, the people in it below.
    fn render_room_item(
        &self,
        room: &RoomSummary,
        active: bool,
        focused: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let people = self.call_people_in(&room.id, cx);
        if self.state.read(cx).phone {
            return self
                .render_phone_row(room, people.len(), cx)
                .into_any_element();
        }
        let row = self.render_room_row(room, active, focused, people.len(), theme, cx);
        v_flex()
            .flex_none()
            .pb(ROW_GAP)
            .child(row)
            .when(!people.is_empty(), |el| {
                el.child(self.render_call_people(&room.id, &people, theme, cx))
            })
            .into_any_element()
    }

    /// Prepares the room the pointer rests on, so that a click shows its
    /// messages at once. Not the rooms it only passes.
    fn prepare_hovered_room(&self, cx: &mut Context<Self>) {
        let Some(room_id) = self.hovered_room.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PREPARE_AFTER_HOVER).await;
            let request = this
                .update(cx, |this, cx| {
                    let rests = this.hovered_room.as_ref() == Some(&room_id);
                    rests.then(|| this.state.read(cx).core().prepare_room(room_id))
                })
                .ok()
                .flatten();
            if let Some(request) = request
                && let Err(err) = request.await
            {
                tracing::debug!("preparing a room failed: {err:#}");
            }
        })
        .detach();
    }

    /// `in_call`: how many people are in the room's call, for its badge.
    fn render_room_row(
        &self,
        room: &RoomSummary,
        active: bool,
        focused: bool,
        in_call: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let unread = Unread::of(room);
        let muted = room.is_muted();
        let menu = Menu::Room {
            room_id: room.id.clone(),
            name: room.title().to_owned(),
        };
        let menu_open = self.room_menu_open() == Some(room.id.as_str());
        let options = menu_open || self.hovered_room.as_deref() == Some(room.id.as_str());
        let options =
            options.then(|| room_options_button(&room.id, menu_open, menu.clone(), theme, cx));
        let color = theme
            .foreground
            .opacity(name_strength(unread, active, muted));
        let (hovered_id, room_id) = (room.id.clone(), room.id.clone());
        let hover = theme.list_hover;
        let row = h_flex()
            .id(ElementId::Name(room.id.clone().into()))
            .relative()
            .flex_none()
            .w_full()
            .px(px(8.))
            .rounded(radius::CONTROL)
            .cursor_pointer()
            .text_size(fs(font_size::BODY))
            .font_weight(if unread.is_empty() {
                FontWeight::MEDIUM
            } else {
                FontWeight::SEMIBOLD
            })
            .text_color(color)
            .when(active, |el| el.bg(theme.list_active))
            .when(!active, |el| el.hover(move |el| el.bg(hover)))
            .when(focused, |el| el.shadow(inner_ring(theme)))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                let on_this = this.hovered_room.as_ref() == Some(&hovered_id);
                if *hovered == on_this {
                    return;
                }
                this.hovered_room = hovered.then(|| hovered_id.clone());
                if *hovered {
                    this.prepare_hovered_room(cx);
                }
                cx.notify();
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                let room_id = room_id.clone();
                this.state
                    .update(cx, |state, cx| state.select_room(room_id, cx));
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    this.open_menu(event.position, menu.clone(), cx)
                }),
            );
        if room.is_direct {
            self.direct_row(row, room, active, in_call, options, theme, cx)
        } else {
            self.group_row(row, room, active, in_call, options, theme, cx)
        }
    }

    /// A room on one line: its icon, its name and what is new.
    #[allow(clippy::too_many_arguments)]
    fn group_row(
        &self,
        row: Stateful<Div>,
        room: &RoomSummary,
        active: bool,
        in_call: usize,
        options: Option<AnyElement>,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let unread = Unread::of(room);
        let typing = self.state.read(cx).typing_rooms.contains(&room.id);
        row.h(fs(34.))
            .gap(px(8.))
            .child(
                div()
                    .size(px(24.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .child(icon(rail::room_icon(room), px(18.)).filled(active)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(room.title().to_owned()),
            )
            .when(in_call > 0, |el| el.child(live::live_badge(in_call, theme)))
            .child(group_actions(
                h_flex()
                    .gap(px(8.))
                    .when(rail::shows_typing(typing, active, unread), |el| {
                        el.child(typing_badge(theme))
                    })
                    .children(level_bell(room.notification_level, theme))
                    .children((!unread.is_empty()).then(|| room_badge(unread, theme))),
                options,
            ))
    }

    /// A direct chat on two lines: who and when, then the last message.
    #[allow(clippy::too_many_arguments)]
    fn direct_row(
        &self,
        row: Stateful<Div>,
        room: &RoomSummary,
        active: bool,
        in_call: usize,
        options: Option<AnyElement>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let title = room.title().to_owned();
        let partner = room.dm_user_id.as_ref();
        if let Some(user_id) = partner {
            self.state
                .update(cx, |state, cx| state.ensure_profile(user_id, cx));
        }
        let state = self.state.read(cx);
        let profile = partner.and_then(|user_id| state.profile(user_id));
        let picture = rail::dm_row_picture(room, room.partner_avatar(profile)).map(str::to_owned);
        let presence = partner
            .and_then(|user_id| state.presences.get(user_id))
            .map(|presence| presence.state);
        let typing = !active && state.typing_rooms.contains(&room.id);
        let plate = profile
            .and_then(|profile| crate::views::profile_decor::nameplate_of(Some(profile), cx));
        let plate = plate.map(|plate| {
            crate::views::profile_decor::nameplate_backdrop(
                &plate,
                theme.sidebar,
                radius::CONTROL,
                cx.entity_id(),
                cx,
            )
        });
        let avatar = Avatar::new(title.clone())
            .seed(partner.cloned().unwrap_or_else(|| room.id.clone()))
            .image(picture)
            .tinted()
            .size(px(DIRECT_AVATAR));
        let avatar = match presence {
            Some(presence) => avatar.presence(presence),
            None => avatar,
        };
        let unread = Unread::of(room);
        // A live count takes a place beside the row, so the call's menu needs
        // a slot of its own rather than lying over the badge.
        let covered = in_call == 0 && options.is_some();
        let (content_options, trailing_options) = if in_call > 0 {
            (None, options)
        } else {
            (options, None)
        };
        // The "⋮" button lies over the time and the badges, which keep their
        // place under it, so that nothing moves.
        let place = |el: AnyElement| {
            div()
                .flex_none()
                .when(covered, |el| el.opacity(0.))
                .child(el)
        };
        let quiet = if unread.is_empty() { 0.55 } else { 0.85 };
        let time = room.latest.as_ref().map(|latest| {
            place(
                div()
                    .text_size(fs(font_size::CAPTION2))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground.opacity(quiet))
                    .child(self.clock.label(latest.at_ms))
                    .into_any_element(),
            )
        });
        let badges: Vec<AnyElement> = level_bell(room.notification_level, theme)
            .into_iter()
            .chain((!unread.is_empty()).then(|| room_badge(unread, theme).into_any_element()))
            .collect();
        let line = if typing {
            Some((diddy_i18n::t!("typing…").to_owned(), theme.primary))
        } else {
            room.latest.as_ref().map(|latest| {
                let color = if latest.failed {
                    theme.danger
                } else {
                    theme.foreground.opacity(quiet)
                };
                (preview_line(latest), color)
            })
        };
        let warning = room
            .latest
            .as_ref()
            .and_then(|latest| latest.trust.filter(|_| !typing));
        let has_time = time.is_some();
        let first_line = h_flex()
            .gap(px(6.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .line_height(fs(18.))
                    .child(title),
            )
            .children(time);
        // Without a message the name stands alone in the middle of the row,
        // with the badges beside it.
        let (first_line, second_line) = match line {
            Some((line, color)) => (
                first_line,
                Some(
                    h_flex()
                        .h(fs(18.))
                        .gap(px(6.))
                        .children(trust_mark::sign("latest-trust".into(), warning, theme))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(fs(font_size::CAPTION))
                                .line_height(fs(16.))
                                .font_weight(FontWeight::NORMAL)
                                .text_color(color)
                                .child(line),
                        )
                        .children(badges.into_iter().map(place)),
                ),
            ),
            None => (first_line.children(badges.into_iter().map(place)), None),
        };
        row.h(fs(50.))
            .gap(px(10.))
            .when(plate.is_some(), |el| el.overflow_hidden())
            .children(plate)
            .child(avatar)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .relative()
                    .h_full()
                    .justify_center()
                    .when(covered && !has_time, |el| el.pr(OPTIONS_SIZE))
                    .child(first_line)
                    .children(second_line)
                    .children(content_options.map(options_overlay)),
            )
            .when(in_call > 0, |el| el.child(live::live_badge(in_call, theme)))
            .when(in_call > 0, move |el| {
                el.child(group_actions(h_flex(), trailing_options))
            })
    }
}

/// Leave the badges in layout even under the menu. A lone bell or an empty
/// row needs at least the width of the button, even before hover.
fn group_actions(badges: Div, options: Option<AnyElement>) -> Div {
    h_flex()
        .relative()
        .flex_none()
        .min_w(OPTIONS_SIZE)
        .h_full()
        .justify_end()
        .child(badges.when(options.is_some(), |el| el.opacity(0.)))
        .children(options.map(options_overlay))
}

/// Anchor to the replaceable content only. The live count is a sibling.
fn options_overlay(options: AnyElement) -> Div {
    h_flex()
        .absolute()
        .right_0()
        .top_0()
        .h_full()
        .child(options)
}

/// A category on a phone: the title of a section, which folds with a tap.
fn phone_category(
    header: &Header,
    theme: &Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    h_flex()
        .id(ElementId::Name(header.id.clone().into()))
        .flex_none()
        .w_full()
        .h(px(crate::phone_model::TOUCH_TARGET))
        .items_end()
        .pb(px(6.))
        .px(px(16.))
        .gap(px(6.))
        .text_color(theme.muted_foreground)
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(fs(13.))
                .line_height(fs(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(header.label.clone()),
        )
        .child(h_flex().h(fs(18.)).child(icon(
            if header.folded {
                Icon::ChevronRight
            } else {
                Icon::ChevronBottom
            },
            px(12.),
        )))
        .child(div().flex_1())
        .children(
            (header.folded && !header.unread.is_empty()).then(|| room_badge(header.unread, theme)),
        )
        .on_click(on_click)
        .into_any_element()
}

/// The add button appears on category hover or when reached with Tab.
#[allow(clippy::too_many_arguments)]
pub(super) fn category_header(
    id: &str,
    label: SharedString,
    folded: bool,
    unread: Unread,
    add: Option<IconButton>,
    focused: bool,
    theme: &Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let group = SharedString::from(format!("category-{id}"));
    let (rest, over) = (theme.foreground.opacity(0.6), theme.foreground);
    h_flex()
        .id(ElementId::Name(id.to_owned().into()))
        .group(group.clone())
        .h(fs(30.))
        .w_full()
        .flex_none()
        .pl(px(6.))
        .pr(px(8.))
        .gap(px(4.))
        .rounded(radius::CONTROL)
        .cursor_pointer()
        .text_color(rest)
        .hover(move |el| el.text_color(over))
        .when(focused, |el| el.shadow(inner_ring(theme)))
        .child(icon(
            if folded {
                Icon::ChevronRight
            } else {
                Icon::ChevronBottom
            },
            px(14.),
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(fs(font_size::CAPTION))
                .line_height(fs(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(label),
        )
        .children(add.map(|add| add.show_on_hover(group)))
        .children((folded && !unread.is_empty()).then(|| room_badge(unread, theme)))
        .on_click(on_click)
}

/// The bell of a room with a notification setting of its own, quieter than
/// the name and what is new.
fn level_bell(level: NotificationLevel, theme: &Theme) -> Option<AnyElement> {
    rail::notification_bell(level).map(|bell| {
        icon(bell, px(14.))
            .color(theme.foreground.opacity(0.5))
            .into_any_element()
    })
}

fn typing_badge(theme: &Theme) -> impl IntoElement + use<> {
    let dot = |color: Hsla| div().size(px(4.)).flex_none().rounded_full().bg(color);
    h_flex()
        .h(px(14.))
        .px(px(4.))
        .gap(px(2.))
        .flex_none()
        .rounded_full()
        .bg(theme.foreground.opacity(0.1))
        .children([0.9, 0.65, 0.4].map(|strength| dot(theme.foreground.opacity(strength))))
}

/// The "⋮" button of a room row, pressed while the menu it opened is shown.
/// The menu hangs below it.
fn room_options_button(
    room_id: &str,
    menu_open: bool,
    menu: Menu,
    theme: &Theme,
    cx: &mut Context<Sidebar>,
) -> AnyElement {
    // Where the button was drawn last, for the menu to hang below it.
    let bounds: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::default();
    let recorded = bounds.clone();
    let (hover, pressed) = (theme.ghost_hover, theme.ghost_active);
    div()
        .id(SharedString::from(format!("room-options-{room_id}")))
        .relative()
        .size(OPTIONS_SIZE)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .text_color(theme.foreground)
        .when(menu_open, |el| el.bg(pressed))
        .hover(move |el| el.bg(hover))
        .active(move |el| el.bg(pressed))
        .tooltip(|_, cx| Tooltip::text(diddy_i18n::t!("More Options"), cx))
        .child(icon(Icon::VerticalDots, px(16.)))
        .child(
            canvas(move |area, _, _| recorded.set(Some(area)), |_, _, _, _| {})
                .absolute()
                .size_full(),
        )
        // A press outside closes the open menu before the button hears of
        // it, so a second press on the button closes its menu.
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, _| this.membership.menu_was_open = menu_open),
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            if std::mem::take(&mut this.membership.menu_was_open) {
                this.close_menu(cx);
                return;
            }
            if let Some(button) = bounds.get() {
                this.open_menu_below(button, menu.clone(), cx);
            }
        }))
        .into_any_element()
}

pub(super) fn room_badge(unread: Unread, theme: &Theme) -> impl IntoElement + use<> {
    let count = rail::badge_label(unread.notifications.max(unread.highlights));
    components::unread_badge(Some(count.into()), unread.highlights > 0, theme)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_actions_keep_their_width_on_hover() {
        for width in [0., 14., 24., 68.] {
            let badges = || h_flex().w(px(width));
            let mut resting = group_actions(badges(), None);
            let mut hovered = group_actions(badges(), Some(div().into_any_element()));
            for slot in [&mut resting, &mut hovered] {
                assert_eq!(slot.style().min_size.width, Some(OPTIONS_SIZE.into()));
                assert_eq!(slot.style().flex_shrink, Some(0.));
            }
        }
        let mut overlay = options_overlay(div().into_any_element());
        assert_eq!(overlay.style().position, Some(gpui::Position::Absolute));
    }

    #[test]
    fn new_rooms_stand_out_and_muted_ones_step_back() {
        let new = Unread {
            notifications: 1,
            highlights: 0,
        };
        let quiet = name_strength(Unread::default(), false, false);
        assert_eq!(name_strength(new, false, false), 1.);
        assert_eq!(name_strength(Unread::default(), true, true), 1.);
        assert!(name_strength(Unread::default(), false, true) < quiet);
        // A mention gets through in a muted room.
        assert_eq!(name_strength(new, false, true), 1.);
    }
}
