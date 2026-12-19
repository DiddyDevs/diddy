//! Parts of the room header: the tile, the count after the name, the quiet
//! toolbar buttons and the full topic, as in the previous client
//! (`features/room/RoomViewHeader.tsx`).

use std::cell::Cell;
use std::rc::Rc;

use crate::theme::img;
use diddy_core::{Presence, RoomSummary};
use gpui::prelude::*;
use gpui::{Bounds, Pixels, SharedString, canvas, div, px};

use super::Workspace;
use crate::components::{Avatar, Button, Modal, Tooltip, icon, status_icon, v_flex};
use crate::icons::Icon;
use crate::profile_model::presence_label;
use crate::theme::{ActiveTheme as _, Theme, font_size, radius};
use crate::views::room_menu;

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

/// `count` the way the previous client shortens it (`millify`, precision 1):
/// 999, 1K, 1.2K, 3.4M.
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
        return (people > 0).then(|| {
            let noun = if people == 1 {
                "participant"
            } else {
                "participants"
            };
            format!("{people} {noun}")
        });
    }
    if is_direct {
        return dm_presence.map(|presence| presence_label(presence).to_owned());
    }
    // An unknown count (0 before the room is loaded) shows nothing.
    (members > 0).then(|| {
        let noun = if members == 1 { "member" } else { "members" };
        format!("{} {noun}", millify(members))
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

/// Widest window of the previous client's "Tablet" layout (`TABLET_BREAKPOINT`):
/// only a wider window has the members button and drawer.
pub const TABLET_MAX_WIDTH: f32 = 1124.;

/// Whether a window `width` px wide shows the members button and the
/// members drawer, as the previous client's desktop layout does.
pub fn members_fit(width: f32) -> bool {
    width > TABLET_MAX_WIDTH
}

pub(super) const CALL_CHAT_WIDTH: f32 = 456.;

/// A drawer that would squeeze the room below its minimum width floats
/// above it instead. Reserve space for the outermost drawer first.
#[derive(Clone, Copy)]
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

pub(super) fn room_layout(width: f32, members: bool, thread: bool, chat: bool) -> RoomLayout {
    let mut spare = width - crate::window_bounds::MIN_SIZE.0 as f32;
    if members && members_fit(width) {
        spare -= f32::from(crate::views::member_panel::PANEL_WIDTH);
    }
    let thread_width = f32::from(crate::views::thread_list::PANEL_WIDTH);
    let overlay_thread = thread && spare < thread_width;
    if thread && !overlay_thread {
        spare -= thread_width;
    }
    let overlay_chat = chat && spare < CALL_CHAT_WIDTH;
    if chat && !overlay_chat {
        spare -= CALL_CHAT_WIDTH;
    }
    RoomLayout {
        overlay_thread,
        overlay_chat,
        // The narrowest search field needs 100 px more than the button.
        compact_search: spare < 100.,
    }
}

/// The tooltip of the members button.
pub fn members_tooltip(open: bool) -> &'static str {
    if open { "Hide Members" } else { "Show Members" }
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
        room_picture_tile(room, picture, SIZE, &theme, cx).into_any_element()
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
    cx: &mut gpui::App,
) -> impl IntoElement + use<> {
    let image = picture.and_then(|uri| crate::images::thumbnail(uri, size as u32, None, cx));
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

/// A quiet 28 px toolbar button of the header: no fill until hovered, the
/// selection fill and a filled icon while what it opens is open.
pub(super) fn header_button(
    id: impl Into<SharedString>,
    glyph: Icon,
    tip: &'static str,
    active: bool,
    theme: &Theme,
) -> gpui::Stateful<gpui::Div> {
    let (hover, pressed) = (theme.list_hover, theme.list_active);
    div()
        .id(id.into())
        .relative()
        .size(px(28.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(radius::CONTROL)
        .cursor_pointer()
        .when(active, |el| el.bg(pressed))
        .when(!active, |el| el.hover(move |el| el.bg(hover)))
        .active(move |el| el.bg(pressed))
        .tooltip(move |_, cx| Tooltip::text(tip, cx))
        .child(icon(glyph, px(20.)).filled(active))
}

/// An invisible layer that records where its parent was drawn.
pub(super) fn record_bounds(cell: Rc<Cell<Option<Bounds<Pixels>>>>) -> impl IntoElement {
    canvas(move |area, _, _| cell.set(Some(area)), |_, _, _, _| {})
        .absolute()
        .size_full()
}

impl Workspace {
    /// The "⋮" button: "More Options", pressed while its menu is open, which
    /// hangs below it, aligned to its end. A second press closes the menu.
    pub(super) fn render_room_menu_button(
        &self,
        open: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let bounds = self.header.menu_button.clone();
        header_button("room-menu", Icon::VerticalDots, "More Options", open, theme)
            .child(record_bounds(bounds.clone()))
            // A press outside closes the open menu before the button hears
            // of it.
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, _, _, _| this.header.menu_was_open = open),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if std::mem::take(&mut this.header.menu_was_open) {
                    this.membership_close_menu(cx);
                    return;
                }
                if let Some(button) = bounds.get() {
                    this.open_room_menu(room_menu::corner_below(button), cx);
                }
            }))
    }

    pub(super) fn open_topic(&mut self, room_id: String, cx: &mut Context<Self>) {
        self.header.topic_open = Some(room_id);
        cx.notify();
    }

    /// The previous client's topic viewer: the room name over the whole
    /// topic, which scrolls when long.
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
                        .text_size(px(font_size::BODY))
                        .text_color(theme.foreground)
                        .child(topic),
                )
                .footer(
                    Button::new("room-topic-close", "Close")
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
        assert!(room_layout(700., false, false, false).compact_search);
        assert!(room_layout(800., true, false, false).compact_search);
        assert!(!room_layout(900., true, false, false).compact_search);
        assert!(room_layout(1125., true, false, false).compact_search);
        assert!(!room_layout(1200., true, false, false).compact_search);

        assert!(room_layout(1199., false, true, false).overlay_thread);
        let thread = room_layout(1200., false, true, false);
        assert!(!thread.overlay_thread);
        assert!(thread.compact_search);
        assert!(room_layout(1200., false, true, true).overlay_chat);
        assert!(!room_layout(1256., false, false, true).overlay_chat);
        assert!(!room_layout(1656., false, true, true).overlay_chat);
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
