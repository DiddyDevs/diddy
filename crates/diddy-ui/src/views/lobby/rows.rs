//! The rows of the lobby: a header per section, the rooms of a section as one
//! grouped card, and what is still missing of it.

use diddy_core::SpaceChild;
use gpui::prelude::*;
use gpui::{AnyElement, ClickEvent, Div, ElementId, FontWeight, div, px};

use super::LobbyView;
use crate::components::{Avatar, Button, h_flex, icon, skeleton, v_flex};
use crate::icons::Icon;
use crate::load_more_model::{Paging, should_load_more};
use crate::lobby_model::{Dragged, DropTarget, add_buttons};
use crate::space_model::{ChildAction, Section, Tail, child_action, members_line};
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};
use crate::views::page_kit::list_row;
use diddy_i18n::t;

/// Between two sections.
const SECTION_GAP: f32 = 20.;

/// What a section's header shows, copied out of the tree.
#[derive(Clone)]
pub(super) struct Header {
    space_id: String,
    /// The sub-space as listed; `None` for the lobby's own space.
    child: Option<SpaceChild>,
    /// The space that lists it.
    parent: Option<String>,
    open: bool,
    first: bool,
}

impl Header {
    pub(super) fn of(section: &Section, first: bool) -> Self {
        Self {
            space_id: section.space_id.to_owned(),
            child: section.listed.map(|listed| listed.child.clone()),
            parent: section.listed.map(|listed| listed.parent.to_owned()),
            open: section.open,
            first,
        }
    }
}

/// One room of a section.
#[derive(Clone)]
pub(super) struct Item {
    child: SpaceChild,
    /// The space that lists it.
    parent: String,
    /// Where it sits in the section's card.
    top: bool,
    bottom: bool,
}

impl Item {
    pub(super) fn of(section: &Section, room: usize) -> Self {
        Self {
            child: section.rooms[room].clone(),
            parent: section.space_id.to_owned(),
            top: room == 0,
            bottom: room + 1 == section.rooms.len() && section.tail.is_none(),
        }
    }
}

/// What follows the rooms of a section.
#[derive(Clone)]
pub(super) struct Foot {
    space_id: String,
    kind: FootKind,
    /// There are no rooms above it.
    top: bool,
}

#[derive(Clone)]
enum FootKind {
    Loading,
    More,
    Failed(String),
    NoRooms,
}

impl Foot {
    pub(super) fn of(section: &Section) -> Self {
        Self {
            space_id: section.space_id.to_owned(),
            kind: match section.tail {
                Some(Tail::Loading) | None => FootKind::Loading,
                Some(Tail::More) => FootKind::More,
                Some(Tail::Failed(error)) => FootKind::Failed(error.to_owned()),
                Some(Tail::NoRooms) => FootKind::NoRooms,
            },
            top: section.rooms.is_empty(),
        }
    }
}

impl FootKind {
    /// Where the section stands, for loading its next page.
    fn paging(&self) -> Paging {
        Paging {
            has_more: matches!(self, Self::More),
            loading: matches!(self, Self::Loading),
            failed: matches!(self, Self::Failed(_)),
        }
    }
}

/// A piece of a section's card: only the outer corners are round, and the
/// rows keep a little room to its edge.
fn card(theme: &Theme, top: bool, bottom: bool) -> Div {
    div()
        .w_full()
        .px(px(4.))
        .bg(theme.surface_variant)
        .when(top, |el| el.pt(px(4.)).rounded_t(radius::ROW))
        .when(bottom, |el| el.pb(px(2.)).rounded_b(radius::ROW))
}

fn suggested_label(theme: &Theme) -> Div {
    div()
        .flex_none()
        .px(px(8.))
        .rounded_full()
        .border_1()
        .border_color(theme.success_line)
        .bg(theme.success_container)
        .text_color(theme.success_on_container)
        .text_size(fs(font_size::CAPTION2))
        .line_height(fs(16.))
        .font_weight(FontWeight::MEDIUM)
        .child(t!("Suggested"))
}

impl LobbyView {
    pub(super) fn render_section_header(
        &self,
        header: Header,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let joined = self.state.read(cx).is_joined(&header.space_id);
        let Header {
            space_id,
            child,
            parent,
            open,
            first,
        } = header;
        let target = DropTarget::Header {
            space: space_id.clone(),
            parent: parent.clone(),
        };
        // A sub-space is dragged by its header.
        let dragged = child
            .as_ref()
            .zip(parent.as_ref())
            .map(|(child, parent)| Dragged {
                id: child.room_id.clone(),
                parent: parent.clone(),
                is_space: true,
                name: child.name.clone(),
            });
        let (add_room, add_space) = add_buttons(joined, self.may_edit(&space_id), child.is_none());
        let add_room = add_room.then(|| self.add_button(&space_id, false, child.is_none(), cx));
        let add_space = add_space.then(|| self.add_button(&space_id, true, false, cx));
        let dots = child
            .as_ref()
            .zip(parent.as_deref())
            .and_then(|(child, parent)| self.item_button(child, parent, cx));
        let name = child
            .as_ref()
            .map_or_else(|| t!("Rooms").to_owned(), |child| child.name.clone());
        let suggested = child.as_ref().is_some_and(|child| child.suggested);
        let avatar = child.as_ref().map(|child| {
            Avatar::new(child.name.clone())
                .seed(child.room_id.clone())
                .image(child.avatar_url.clone())
                .tinted()
                .letters(2)
                .radius(px(8.))
                .size(px(24.))
        });
        let toggle_id = space_id.clone();
        let chip = h_flex()
            .id(ElementId::Name(format!("lobby-section-{space_id}").into()))
            .min_w_0()
            .h(px(32.))
            .px(px(8.))
            .gap(px(8.))
            .rounded(radius::CONTROL)
            .cursor_pointer()
            .hover(|el| el.bg(theme.list_hover))
            .children(avatar)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(fs(font_size::CALLOUT))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(name),
            )
            .when(suggested, |el| el.child(suggested_label(&theme)))
            .child(icon(
                if open {
                    Icon::ChevronBottom
                } else {
                    Icon::ChevronRight
                },
                px(16.),
            ))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_section(&toggle_id, cx)));
        let chip = self.draggable(chip, dragged, cx);
        // A sub-space one is not in yet can be joined from its header.
        let join = child
            .filter(|_| !joined)
            .map(|child| self.child_button(child, cx));
        let bar = h_flex()
            .id(ElementId::Name(format!("lobby-header-{space_id}").into()))
            .w_full()
            // A phone has short buttons, which stay beside the name unless it is long.
            .when(theme.cell.is_some(), |el| el.flex_wrap())
            .gap(px(8.))
            .pb(px(4.))
            .rounded(radius::CONTROL)
            .child(chip)
            .child(div().flex_1())
            .children(join)
            .children(add_room)
            .children(add_space)
            .children(dots);
        let highlight = theme.success_container;
        let bar = self.drop_target(bar, target, move |style| style.bg(highlight), cx);
        h_flex()
            .w_full()
            .when(!first, |el| el.pt(px(SECTION_GAP)))
            .child(bar)
            .into_any_element()
    }

    /// "Add Room" or "Add Space", which open a menu of ways to. Only the
    /// space's own "Add Room" stands out.
    fn add_button(
        &self,
        space_id: &str,
        spaces: bool,
        prominent: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let phone = cx.theme().cell.is_some();
        let (id, label) = if spaces {
            (
                format!("lobby-add-space-{space_id}"),
                if phone { t!("Space") } else { t!("Add Space") },
            )
        } else {
            (
                format!("lobby-add-room-{space_id}"),
                if phone { t!("Room") } else { t!("Add Room") },
            )
        };
        let space_id = space_id.to_owned();
        let button = Button::new(ElementId::Name(id.into()), label)
            .before(icon(Icon::Plus, px(16.)))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                this.open_add_menu(event.position(), space_id.clone(), spaces, cx)
            }));
        if prominent {
            button.soft()
        } else {
            button.ghost()
        }
        .into_any_element()
    }

    pub(super) fn render_room(&self, item: Item, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let Item {
            child,
            parent,
            top,
            bottom,
        } = item;
        let dots = self.item_button(&child, &parent, cx);
        let room_id = child.room_id.clone();
        let dragged = Dragged {
            id: room_id.clone(),
            parent: parent.clone(),
            is_space: false,
            name: child.name.clone(),
        };
        let joined = self.state.read(cx).is_joined(&room_id);
        let members = members_line(child.member_count);
        let topic = Some(child.topic.clone()).filter(|topic| !topic.is_empty());
        let both = members.is_some() && topic.is_some();
        let text = v_flex()
            .flex_1()
            .min_w_0()
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(fs(font_size::CALLOUT))
                            .line_height(fs(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(child.name.clone()),
                    )
                    .when(child.suggested, |el| el.child(suggested_label(&theme))),
            )
            .child(
                h_flex()
                    .gap(px(6.))
                    .h(fs(18.))
                    .text_size(fs(font_size::CAPTION))
                    .text_color(theme.muted_foreground)
                    .children(members.map(|members| div().flex_none().child(members)))
                    .when(both, |el| el.child(div().flex_none().child("·")))
                    .children(topic.map(|topic| div().min_w_0().truncate().child(topic))),
            );
        let phone = theme.cell.is_some();
        let avatar = Avatar::new(child.name.clone())
            .seed(child.room_id.clone())
            .image(child.avatar_url.clone())
            .map(|avatar| {
                if phone {
                    avatar.size(px(44.))
                } else {
                    avatar.tinted().radius(radius::SMALL).size(px(32.))
                }
            });
        let id = ElementId::Name(format!("lobby-open-{parent}-{room_id}").into());
        let row = if joined {
            let (open_id, is_space) = (room_id.clone(), child.is_space);
            let arrow = div()
                .flex_none()
                .invisible()
                .group_hover("lobby-row", |el| el.visible())
                .child(icon(Icon::ArrowRight, px(16.)));
            // On a phone a row one is in leads on, which the chevron says.
            let chevron = (phone && dots.is_none())
                .then(|| icon(Icon::ChevronRight, px(16.)).color(theme.muted_foreground));
            list_row(id, &theme)
                .group("lobby-row")
                .child(avatar)
                .child(text)
                .when(!phone, |el| {
                    el.child(
                        h_flex()
                            .flex_none()
                            .gap(px(4.))
                            .text_size(fs(font_size::CAPTION))
                            .text_color(theme.muted_foreground)
                            .child(icon(Icon::Check, px(14.)))
                            .child(t!("Joined")),
                    )
                    .child(arrow)
                })
                .children(chevron)
                .children(dots)
                .on_click(
                    cx.listener(move |this, _, _, cx| this.open(open_id.clone(), is_space, cx)),
                )
                .into_any_element()
        } else {
            h_flex()
                .w_full()
                .p(px(8.))
                .gap(px(12.))
                .child(avatar)
                .child(text)
                .child(self.child_button(child, cx))
                .children(dots)
                .into_any_element()
        };
        // The space below each row turns into the line that shows where a
        // dragged room would land.
        let wrapper = card(&theme, top, bottom)
            .id(ElementId::Name(
                format!("lobby-row-{parent}-{room_id}").into(),
            ))
            .border_b_2()
            .border_color(gpui::transparent_black())
            .child(row);
        let target = DropTarget::Room {
            id: room_id,
            space: parent,
        };
        let line = theme.success;
        let wrapper = self.drop_target(wrapper, target, move |style| style.border_color(line), cx);
        self.draggable(wrapper, Some(dragged), cx)
            .into_any_element()
    }

    /// Open, Join or "Invite only", at the end of a room or a sub-space.
    fn child_button(&self, child: SpaceChild, cx: &mut Context<Self>) -> AnyElement {
        let id = ElementId::Name(format!("lobby-{}", child.room_id).into());
        let joined = self.state.read(cx).is_joined(&child.room_id);
        match child_action(joined, child.entry) {
            ChildAction::Open => {
                let room_id = child.room_id.clone();
                let is_space = child.is_space;
                Button::new(id, t!("Open"))
                    .ghost()
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.open(room_id.clone(), is_space, cx)),
                    )
                    .into_any_element()
            }
            ChildAction::Join => {
                let loading = self.joining.contains(&child.room_id);
                Button::new(id, t!("Join"))
                    .soft()
                    .before(icon(Icon::Plus, px(16.)))
                    .loading(loading)
                    .on_click(cx.listener(move |this, _, _, cx| this.join(child.clone(), cx)))
                    .into_any_element()
            }
            // The join says whether the user has asked already.
            ChildAction::Ask => Button::new(id, t!("Ask to Join"))
                .soft()
                .loading(self.joining.contains(&child.room_id))
                .on_click(cx.listener(move |this, _, _, cx| this.join(child.clone(), cx)))
                .into_any_element(),
            ChildAction::InviteOnly => Button::new(id, t!("Invite only"))
                .soft()
                .disabled(true)
                .into_any_element(),
        }
    }

    pub(super) fn render_tail(&self, foot: Foot, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let Foot {
            space_id,
            kind,
            top,
        } = foot;
        // The list lays a row out once it comes near the screen, so the end
        // of this section is near.
        if should_load_more(0., kind.paging()) {
            // The list is laid out right now; loading waits until it is done.
            let view = cx.weak_entity();
            let space_id = space_id.clone();
            cx.defer(move |cx| {
                view.update(cx, |this, cx| this.load_more(&space_id, cx))
                    .ok();
            });
        }
        let content = h_flex().w_full().p(px(8.)).gap(px(12.)).justify_center();
        let content = match kind {
            FootKind::Loading | FootKind::More => content
                .justify_start()
                .child(skeleton(px(32.), px(32.), &theme))
                .child(
                    v_flex()
                        .gap(px(8.))
                        .child(skeleton(px(140.), px(10.), &theme))
                        .child(skeleton(px(220.), px(8.), &theme)),
                ),
            FootKind::Failed(error) => content
                .child(
                    div()
                        .min_w_0()
                        .text_size(fs(font_size::BODY))
                        .text_color(theme.danger)
                        .child(error),
                )
                .child(
                    Button::new(
                        ElementId::Name(format!("lobby-retry-{space_id}").into()),
                        t!("Retry"),
                    )
                    .soft()
                    .on_click(cx.listener(move |this, _, _, cx| this.load_more(&space_id, cx))),
                ),
            FootKind::NoRooms => content.py(px(32.)).child(
                v_flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(fs(font_size::CALLOUT))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(t!("No Rooms")),
                    )
                    .child(
                        div()
                            .text_size(fs(font_size::BODY))
                            .text_color(theme.muted_foreground)
                            .child(t!("This space does not contain any rooms yet.")),
                    ),
            ),
        };
        // The room above already brings the gap.
        div()
            .w_full()
            .child(card(&theme, top, true).child(content))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_section_with_more_rooms_loads_on() {
        assert!(should_load_more(0., FootKind::More.paging()));
        for kind in [
            FootKind::Loading,
            FootKind::Failed("offline".into()),
            FootKind::NoRooms,
        ] {
            assert!(!should_load_more(0., kind.paging()));
        }
    }
}
