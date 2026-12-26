use std::cell::Cell;
use std::rc::Rc;

use crate::theme::img;
use diddy_core::{Presence, RoomSummary};
use gpui::prelude::*;
use gpui::{App, Bounds, Div, FontWeight, Pixels, Point, Window, canvas, div, px};

use super::Workspace;
use crate::components::press::rounded_press_mark;
use crate::components::{
    Avatar, Button, IconButton, Modal, focus, h_flex, icon, kbd, status_icon, v_flex,
};
use crate::icons::Icon;
use crate::phone_model::TOUCH_TARGET;
use crate::profile_model::presence_label;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};
use crate::views::phone::glass::Button as GlassButton;
use crate::views::{phone, room_menu, sync_banner};

/// What the header remembers between frames.
#[derive(Default)]
pub(super) struct HeaderUi {
    /// The room whose full topic is shown.
    pub(super) topic_open: Option<String>,
    /// Where the "⋮" button was drawn last, for its menu to hang below it.
    pub(super) menu_button: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The menu was open when the "⋮" button was pressed: the press outside
    /// the menu closed it, and the click must not open it again.
    pub(super) menu_was_open: bool,
    /// The menu's notification mode switcher is open.
    pub(super) switcher_open: bool,
}

pub fn millify(count: u64) -> String {
    const UNITS: [&str; 7] = ["", "K", "M", "B", "T", "P", "E"];
    let mut value = count as f64;
    let mut unit = 0;
    while value >= 1000. && unit + 1 < UNITS.len() {
        value /= 1000.;
        unit += 1;
    }
    // One decimal, halves up like JavaScript's `toFixed`; 999.95K rounds up
    // to the next unit, as millify does.
    let mut rounded = (value * 10.).round() / 10.;
    if rounded >= 1000. && unit + 1 < UNITS.len() {
        rounded /= 1000.;
        unit += 1;
    }
    let number = if rounded.fract() == 0. {
        format!("{rounded:.0}")
    } else {
        format!("{rounded:.1}")
    };
    format!("{number}{}", UNITS[unit])
}

/// What follows the room name after a "·": the people in the call while it
/// is shown, the member count of a group, or the presence of the other
/// person in a direct chat. `None` shows nothing.
pub fn count_label(
    is_direct: bool,
    members: u64,
    call_participants: Option<usize>,
    dm_presence: Option<Presence>,
) -> Option<String> {
    if let Some(people) = call_participants {
        return (people > 0)
            .then(|| diddy_i18n::tn!("{{count}} participant", "{{count}} participants", people));
    }
    if is_direct {
        return dm_presence.map(|presence| presence_label(presence).to_owned());
    }
    // An unknown count (0 before the room is loaded) shows nothing.
    // The number shown is rounded; the plural form goes by the exact one.
    (members > 0).then(|| {
        diddy_i18n::tn!(
            "{{number}} member",
            "{{number}} members",
            members,
            number = millify(members)
        )
    })
}

/// The filled glyph of a room without a picture: headphones for a call room,
/// a hash with a globe when anyone can join, a plain hash otherwise. Unlike
/// the room list there is no lock for encrypted rooms.
pub fn header_glyph(room: &RoomSummary) -> Icon {
    if room.is_call_room {
        Icon::Headphone
    } else if room.is_public {
        Icon::HashGlobe
    } else {
        Icon::Hash
    }
}

pub const TABLET_MAX_WIDTH: f32 = 1124.;

pub fn members_fit(width: f32) -> bool {
    width > TABLET_MAX_WIDTH
}

pub(super) const CALL_CHAT_WIDTH: f32 = 360.;
/// From this much spare width on, the chat stands beside the call: its bar
/// still has room for the most important buttons then.
const CALL_CHAT_SPARE: f32 = 280.;

/// A drawer that would squeeze the room below its minimum width floats
/// above it instead. Reserve space for the outermost drawer first.
#[derive(Clone, Copy, Default)]
pub(super) struct RoomLayout {
    pub overlay_thread: bool,
    pub overlay_chat: bool,
    pub compact_search: bool,
}

/// The child of the workspace card that touches its right edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RightEdge {
    Members,
    Thread,
    Content,
}

/// Which child is last in the card's row. GPUI clips the card to a rectangle,
/// so that child rounds its own right corners. The members drawer is always
/// last when shown; a floating thread panel sits on the card's edge over it.
pub(super) fn right_edge(members: bool, thread: bool, overlay_thread: bool) -> RightEdge {
    if overlay_thread {
        RightEdge::Thread
    } else if members {
        RightEdge::Members
    } else if thread {
        RightEdge::Thread
    } else {
        RightEdge::Content
    }
}

/// The space rail, the room list and the card's margin beside the room.
const SIDE_COLUMNS: f32 =
    crate::views::sidebar::RAIL_WIDTH + diddy_core::settings::ROOM_LIST_WIDTH_DEFAULT as f32;
/// The narrowest room column whose header has room for the search field
/// without cutting the name short, at 100 % text.
const SEARCH_FIELD_FROM: f32 = 720.;

/// `scale` is the text size, 1.0 at 100 %.
pub(super) fn room_layout(
    width: f32,
    scale: f32,
    members: bool,
    thread: bool,
    chat: bool,
) -> RoomLayout {
    let members = if members && members_fit(width) {
        f32::from(crate::views::member_panel::PANEL_WIDTH)
    } else {
        0.
    };
    let mut spare = width - crate::window_bounds::COLUMNS_WIDTH - members;
    let mut column = width - SIDE_COLUMNS - members;
    let thread_width = f32::from(crate::views::thread_list::PANEL_WIDTH);
    let overlay_thread = thread && spare < thread_width;
    if thread && !overlay_thread {
        spare -= thread_width;
        column -= thread_width;
    }
    let overlay_chat = chat && spare < CALL_CHAT_SPARE;
    if chat && !overlay_chat {
        column -= CALL_CHAT_WIDTH;
    }
    RoomLayout {
        overlay_thread,
        overlay_chat,
        // The name gets the space before the search field does.
        compact_search: column < SEARCH_FIELD_FROM * scale.max(1.),
    }
}

/// The tooltip of the members button.
pub fn members_tooltip(open: bool) -> &'static str {
    if open {
        diddy_i18n::t!("Hide Members")
    } else {
        diddy_i18n::t!("Show Members")
    }
}

/// The ID a direct chat's avatar takes its colour from: the other person's,
/// like the room list, else the room's. `None` for any other room, which
/// shows its picture or glyph instead of a person.
pub fn dm_avatar_seed(room: &RoomSummary) -> Option<&str> {
    room.is_direct
        .then(|| room.dm_user_id.as_deref().unwrap_or(&room.id))
}

/// The 32 px tile before the room name. A direct chat shows the other
/// person's avatar, their initials until or unless a picture loads, as the
/// room list does; any other room its picture filling the tile, else the
/// filled glyph on a neutral tint. A direct chat carries the other
/// person's presence at its corner.
pub(super) fn room_tile(
    room: &RoomSummary,
    picture: Option<&str>,
    presence: Option<Presence>,
    view: gpui::EntityId,
    cx: &mut gpui::App,
) -> impl IntoElement + use<> {
    const SIZE: f32 = 32.;
    let theme = cx.theme().clone();
    let tile = if let Some(seed) = dm_avatar_seed(room) {
        Avatar::new(room.title().to_owned())
            .seed(seed.to_owned())
            .image(picture.map(str::to_owned))
            .tinted()
            .size(px(SIZE))
            .into_any_element()
    } else {
        room_picture_tile(room, picture, SIZE, &theme, view, cx).into_any_element()
    };
    // The avatar's presence badge on a 32 px avatar: an 11 px shape in a
    // 2 px ring of the header's colour, 3 px past the corner.
    div()
        .relative()
        .flex_none()
        .child(tile)
        .children(presence.map(|presence| {
            div()
                .absolute()
                .bottom(px(-3.))
                .right(px(-3.))
                .flex()
                .p(px(2.))
                .rounded_full()
                .bg(theme.background)
                .child(status_icon(presence, px(11.)))
        }))
}

/// A room's picture filling the tile, else its filled glyph on a neutral tint.
fn room_picture_tile(
    room: &RoomSummary,
    picture: Option<&str>,
    size: f32,
    theme: &Theme,
    view: gpui::EntityId,
    cx: &mut gpui::App,
) -> impl IntoElement + use<> {
    let image = picture.and_then(|uri| crate::images::thumbnail(uri, size as u32, Some(view), cx));
    div()
        .size(px(size))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(radius::CONTROL)
        .overflow_hidden()
        .bg(theme.foreground.opacity(0.07))
        .text_color(theme.foreground.opacity(0.8))
        .map(|el| match image {
            Some(image) => el.child(img(image).size(px(size)).rounded(radius::CONTROL)),
            None => el.child(icon(header_glyph(room), px(20.)).filled(true)),
        })
}

/// An invisible layer that records where its parent was drawn.
pub(super) fn record_bounds(cell: Rc<Cell<Option<Bounds<Pixels>>>>) -> impl IntoElement {
    canvas(move |area, _, _| cell.set(Some(area)), |_, _, _, _| {})
        .absolute()
        .size_full()
}

impl Workspace {
    /// The room header: icon tile, name with member count and topic, then the
    /// buttons and the search. The name wins the space: the member count goes
    /// first, then the topic is cut, and the search field is only a button
    /// unless the column is wide.
    pub(super) fn render_header(
        &self,
        room: &RoomSummary,
        wide: bool,
        compact_search: bool,
        at_edge: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let (picture, presence) = self.room_picture(room, cx);
        // A phone says it under the header.
        let in_call = !state.phone && state.calls.shows_call_view(&room.id);
        let participants = in_call.then(|| {
            let calls = &state.calls;
            let mut ids: Vec<&str> = calls
                .participants_in(&room.id)
                .iter()
                .map(String::as_str)
                .collect();
            if let Some(session) = calls.session.as_ref().filter(|s| s.room_id == room.id) {
                ids.extend(session.participants.iter().map(|p| p.user_id.as_str()));
            }
            ids.sort_unstable();
            ids.dedup();
            ids.len()
        });
        let count = count_label(room.is_direct, room.member_count, participants, presence);
        let members_open = state.show_members;
        let narrow = state.phone;
        if narrow {
            return self
                .render_phone_header(room, picture, presence, count, cx)
                .into_any_element();
        }
        let tile =
            room_tile(room, picture.as_deref(), presence, cx.entity_id(), cx).into_any_element();
        let topic_room = room.id.clone();
        let muted = theme.muted_foreground;
        let foreground = theme.foreground;
        let name = h_flex()
            .h(fs(20.))
            .flex_wrap()
            .overflow_hidden()
            .gap_x(px(8.))
            .child(
                div()
                    .min_w_0()
                    .max_w_full()
                    .truncate()
                    .text_size(fs(font_size::CALLOUT))
                    .line_height(fs(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(room.title().to_owned()),
            )
            // Without room beside the name it wraps out of sight.
            .children(count.map(|count| {
                div()
                    .flex_none()
                    .whitespace_nowrap()
                    .text_size(fs(font_size::CAPTION))
                    .line_height(fs(20.))
                    .text_color(muted)
                    .child(count)
            }));
        // A click shows the whole topic.
        let topic = room.topic.clone().map(|topic| {
            let line = div()
                .id("room-topic")
                .truncate()
                .rounded(px(4.))
                .text_size(fs(font_size::CAPTION))
                .line_height(fs(16.))
                .text_color(muted)
                .hover(move |el| el.text_color(foreground))
                .child(topic.lines().next().unwrap_or_default().to_owned());
            focus::control(line, &theme).cursor_pointer().on_click(
                cx.listener(move |this, _, _, cx| this.open_topic(topic_room.clone(), cx)),
            )
        });
        let members = wide.then(|| {
            IconButton::new("room-members", Icon::User, members_tooltip(members_open))
                .active(members_open)
                .on_click({
                    let this = cx.weak_entity();
                    move |_, _, cx| {
                        this.update(cx, |this, cx| this.toggle_members(cx)).ok();
                    }
                })
        });
        let search = if compact_search {
            IconButton::new("room-search", Icon::Search, diddy_i18n::t!("Search"))
                .on_click({
                    let this = cx.weak_entity();
                    move |_, window, cx| {
                        this.update(cx, |this, cx| this.toggle_quick_search(window, cx))
                            .ok();
                    }
                })
                .into_any_element()
        } else {
            self.search_field(&theme, cx).into_any_element()
        };
        h_flex()
            .min_h(px(54.))
            .flex_none()
            .pl(px(16.))
            .pr(px(10.))
            .gap(px(12.))
            // The card's top right corner, when the room is its right edge.
            .when(at_edge, |el| el.rounded_tr(radius::CARD_INNER))
            .bg(theme.material)
            .border_b_1()
            .border_color(theme.border)
            .child(tile)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .gap(px(1.))
                    .child(name)
                    .children(topic),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap(px(2.))
                    .child(self.call_button.clone())
                    .children(self.render_pin_button(&room.id, cx))
                    .child(self.render_threads_button(cx))
                    .children(members)
                    .child(self.render_room_menu_button(self.room_menu_open(), cx)),
            )
            .child(search)
            .into_any_element()
    }

    /// The bar over a room on a phone: back, who or what it is, and what one does with it. A tap
    /// on the room shows what there is about it.
    fn phone_room_name(
        &self,
        room: &RoomSummary,
        picture: Option<String>,
        presence: Option<Presence>,
        detail: Option<String>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        const PICTURE: f32 = 34.;
        let theme = cx.theme().clone();
        // Without a connection that is what matters, and there is no bar above that would say it.
        let state = self.state.read(cx);
        let detail = sync_banner::banner(&state.sync, state.session_expired)
            .map(|banner| banner.text.to_owned())
            .or(detail);
        let tile = if !room.is_call_room || picture.is_some() {
            let seed = dm_avatar_seed(room).unwrap_or(&room.id).to_owned();
            let mut avatar = Avatar::new(room.title().to_owned())
                .seed(seed)
                .place_on_phone(crate::avatar_motion_model::AvatarPlace::Chat)
                .image(picture)
                .presence_ring(theme.background)
                .size(px(PICTURE));
            if let Some(presence) = presence {
                avatar = avatar.presence(presence);
            }
            avatar.into_any_element()
        } else {
            h_flex()
                .size(px(PICTURE))
                .flex_none()
                .justify_center()
                .rounded_full()
                .bg(theme.surface_variant)
                .child(icon(header_glyph(room), px(18.)).color(theme.muted_foreground))
                .into_any_element()
        };
        h_flex()
            .id("phone-room")
            .relative()
            .flex_1()
            .min_w_0()
            .h(px(TOUCH_TARGET))
            .gap(px(10.))
            .child(tile)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(17.))
                            .line_height(px(21.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(room.title().to_owned()),
                    )
                    .children(detail.map(|detail| {
                        div()
                            .truncate()
                            .text_size(px(13.))
                            .line_height(px(16.))
                            .text_color(theme.muted_foreground)
                            .child(detail)
                    })),
            )
            .child(rounded_press_mark(px(10.), theme.ghost_active))
            .on_click(cx.listener(|this, _, _, cx| this.open_room_menu(Point::default(), cx)))
    }

    /// The parts of [`Self::render_phone_header`] on glass of the system, over the messages.
    pub(super) fn render_glass_header(
        &self,
        room: &RoomSummary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let back = GlassButton::new("room-back", Icon::Back, diddy_i18n::t!("Back")).render(
            window,
            cx,
            phone::go_back,
        )?;
        let pane = phone::glass::pane("room-name", None, window, cx)?;
        let this = cx.weak_entity();
        let info = GlassButton::new("room-menu", Icon::Info, diddy_i18n::t!("More Options"))
            .render(window, cx, move |_, cx| {
                this.update(cx, |this, cx| this.open_room_menu(Point::default(), cx))
                    .ok();
            })?;
        let (picture, presence) = self.room_picture(room, cx);
        let count = count_label(room.is_direct, room.member_count, None, presence);
        let who = self.phone_room_name(room, picture, presence, count, cx);
        let who = h_flex()
            .relative()
            .flex_1()
            .min_w_0()
            .occlude()
            .pl(px(5.))
            .pr(px(16.))
            .child(div().absolute().inset_0().child(pane))
            .child(who);
        let top = phone::insets().top;
        Some(
            h_flex()
                .w_full()
                .pt(top)
                .h(top + px(phone::BAR))
                .px(px(12.))
                .gap(px(8.))
                .child(back)
                .child(who)
                .child(self.call_button.clone())
                .child(info),
        )
    }

    /// The picture of the room, or of who it is with, and whether they are there.
    pub(super) fn room_picture(
        &self,
        room: &RoomSummary,
        cx: &App,
    ) -> (Option<String>, Option<Presence>) {
        let state = self.state.read(cx);
        let partner = room
            .is_direct
            .then_some(room.dm_user_id.as_deref())
            .flatten();
        let presence = partner
            .and_then(|user_id| state.presences.get(user_id))
            .map(|presence| presence.state);
        let picture = room.avatar_url.clone().or_else(|| {
            room.partner_avatar(partner.and_then(|user_id| state.profile(user_id)))
                .map(str::to_owned)
        });
        (picture, presence)
    }

    fn render_phone_header(
        &self,
        room: &RoomSummary,
        picture: Option<String>,
        presence: Option<Presence>,
        detail: Option<String>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let who = self.phone_room_name(room, picture, presence, detail, cx);
        // One surface with the messages, no line between them.
        phone::bar(theme.background, &theme)
            .border_b_0()
            .children(phone::back_button(cx))
            .child(who)
            .child(self.call_button.clone())
            .child(self.render_room_menu_button(self.room_menu_open(), cx))
    }

    /// The field that opens the quick search, with its shortcut.
    fn search_field(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let hover = theme.foreground.opacity(0.11);
        let field = h_flex()
            .id("room-search")
            .flex_none()
            .w(px(220.))
            .h(fs(32.))
            .pl(px(10.))
            .pr(px(6.))
            .gap(px(8.))
            .rounded(radius::CONTROL)
            .bg(theme.foreground.opacity(0.07))
            .hover(move |el| el.bg(hover))
            .child(icon(Icon::Search, px(16.)).color(theme.muted_foreground))
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .text_size(fs(font_size::BODY))
                    .text_color(theme.muted_foreground)
                    .child(diddy_i18n::t!("Search")),
            )
            .child(kbd(
                crate::search_model::shortcut_label(cfg!(target_os = "macos")),
                theme,
            ));
        focus::control(field, theme)
            .cursor_pointer()
            .on_click(cx.listener(|this, _, window, cx| this.toggle_quick_search(window, cx)))
    }

    /// The "⋮" button: "More Options", pressed while its menu is open, which
    /// hangs below it, aligned to its end. A second press closes the menu.
    pub(super) fn render_room_menu_button(
        &self,
        open: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let bounds = self.header.menu_button.clone();
        let button = IconButton::new(
            "room-menu",
            if self.state.read(cx).phone {
                Icon::Info
            } else {
                Icon::VerticalDots
            },
            diddy_i18n::t!("More Options"),
        )
        .active(open)
        .on_click({
            let this = cx.weak_entity();
            let bounds = bounds.clone();
            move |_, _, cx| {
                this.update(cx, |this, cx| {
                    if std::mem::take(&mut this.header.menu_was_open) {
                        this.membership_close_menu(cx);
                        return;
                    }
                    if let Some(button) = bounds.get() {
                        this.open_room_menu(room_menu::corner_below(button), cx);
                    }
                })
                .ok();
            }
        });
        div()
            .relative()
            .flex_none()
            .child(record_bounds(bounds))
            .child(button)
            // A press outside closes the open menu before the button hears
            // of it.
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, _, _, _| this.header.menu_was_open = open),
            )
    }

    pub(super) fn open_topic(&mut self, room_id: String, cx: &mut Context<Self>) {
        self.header.topic_open = Some(room_id);
        cx.notify();
    }

    pub(super) fn render_topic_viewer(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let room_id = self.header.topic_open.as_deref()?;
        let state = self.state.read(cx);
        let room = state.rooms.iter().find(|room| room.id == room_id)?;
        let topic = room.topic.clone()?;
        let theme = cx.theme().clone();
        Some(
            Modal::new("room-topic", room.title().to_owned())
                .on_close(cx.listener(|this, _, _, cx| {
                    this.header.topic_open = None;
                    cx.notify();
                }))
                .child(
                    v_flex()
                        .id("room-topic-text")
                        .max_h(px(360.))
                        .overflow_y_scroll()
                        .text_size(fs(font_size::BODY))
                        .text_color(theme.foreground)
                        .child(topic),
                )
                .footer(
                    Button::new("room-topic-close", diddy_i18n::t!("Close"))
                        .secondary()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.header.topic_open = None;
                            cx.notify();
                        })),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_direct_chat_shows_the_other_person_never_the_room_glyph() {
        let dm = RoomSummary {
            id: "!dm:example.org".to_owned(),
            is_direct: true,
            dm_user_id: Some("@bob:example.org".to_owned()),
            ..Default::default()
        };
        assert_eq!(dm_avatar_seed(&dm), Some("@bob:example.org"));
        // Without a known partner the colour comes from the room.
        let no_partner = RoomSummary {
            dm_user_id: None,
            ..dm.clone()
        };
        assert_eq!(dm_avatar_seed(&no_partner), Some("!dm:example.org"));
        // A group keeps its picture or glyph.
        let group = RoomSummary {
            is_direct: false,
            ..dm
        };
        assert_eq!(dm_avatar_seed(&group), None);
    }

    #[test]
    fn members_need_the_desktop_width() {
        assert!(!members_fit(955.));
        assert!(!members_fit(1124.));
        assert!(members_fit(1125.));
        assert!(members_fit(1920.));
    }

    #[test]
    fn search_and_drawers_adapt_to_space_left_for_the_room() {
        let layout = |width, members, thread, chat| room_layout(width, 1., members, thread, chat);
        // The field needs a wide column: with the members open it gives way.
        assert!(layout(900., false, false, false).compact_search);
        assert!(!layout(1200., false, false, false).compact_search);
        assert!(layout(1200., true, false, false).compact_search);
        assert!(!layout(1400., true, false, false).compact_search);
        // Larger text needs the space sooner.
        assert!(room_layout(1200., 1.4, false, false, false).compact_search);
        assert!(!room_layout(1400., 1.4, false, false, false).compact_search);

        assert!(layout(1199., false, true, false).overlay_thread);
        let inline = layout(1200., false, true, false);
        assert!(!inline.overlay_thread);
        assert!(inline.compact_search);
        assert!(layout(1200., false, true, true).overlay_chat);
        assert!(layout(1079., false, false, true).overlay_chat);
        assert!(!layout(1080., false, false, true).overlay_chat);
        assert!(!layout(1656., false, true, true).overlay_chat);
    }

    #[test]
    fn millify_shortens_like_the_previous_client() {
        let cases = [
            (0, "0"),
            (999, "999"),
            (1000, "1K"),
            (1234, "1.2K"),
            (1250, "1.3K"),
            (15_000, "15K"),
            (999_949, "999.9K"),
            (999_999, "1M"),
            (3_400_000, "3.4M"),
            (2_000_000_000, "2B"),
        ];
        for (count, text) in cases {
            assert_eq!(millify(count), text, "{count}");
        }
        assert_eq!(millify(u64::MAX), "18.4E");
    }

    #[test]
    fn the_count_slot_shows_participants_members_or_presence() {
        assert_eq!(
            count_label(false, 1234, None, None).as_deref(),
            Some("1.2K members")
        );
        assert_eq!(
            count_label(false, 1, None, None).as_deref(),
            Some("1 member")
        );
        assert_eq!(count_label(false, 0, None, None), None);
        // A direct chat shows its partner's presence, never a count.
        assert_eq!(
            count_label(true, 2, None, Some(Presence::Idle)).as_deref(),
            Some("Idle")
        );
        assert_eq!(
            count_label(true, 2, None, Some(Presence::Invisible)).as_deref(),
            Some("Offline")
        );
        assert_eq!(count_label(true, 2, None, None), None);
        // The call view counts the people in the call, or shows nothing.
        assert_eq!(
            count_label(false, 50, Some(1), None).as_deref(),
            Some("1 participant")
        );
        assert_eq!(
            count_label(true, 2, Some(2), Some(Presence::Online)).as_deref(),
            Some("2 participants")
        );
        assert_eq!(count_label(false, 50, Some(0), None), None);
    }

    #[test]
    fn the_tile_glyph_never_shows_a_lock() {
        let room = |is_public, is_encrypted, is_call_room| RoomSummary {
            is_public,
            is_encrypted,
            is_call_room,
            ..RoomSummary::default()
        };
        assert_eq!(header_glyph(&room(false, true, false)), Icon::Hash);
        assert_eq!(header_glyph(&room(false, false, false)), Icon::Hash);
        assert_eq!(header_glyph(&room(true, true, false)), Icon::HashGlobe);
        assert_eq!(header_glyph(&room(true, false, true)), Icon::Headphone);
    }

    #[test]
    fn members_button_says_what_a_click_does() {
        assert_eq!(members_tooltip(false), "Show Members");
        assert_eq!(members_tooltip(true), "Hide Members");
    }

    #[test]
    fn the_last_drawer_in_the_card_touches_its_right_edge() {
        assert_eq!(right_edge(false, false, false), RightEdge::Content);
        assert_eq!(right_edge(false, true, false), RightEdge::Thread);
        assert_eq!(right_edge(true, false, false), RightEdge::Members);
        // The members drawer comes after an inline thread panel.
        assert_eq!(right_edge(true, true, false), RightEdge::Members);
        // A floating thread panel sits on the edge whatever is behind it.
        assert_eq!(right_edge(true, true, true), RightEdge::Thread);
    }
}
