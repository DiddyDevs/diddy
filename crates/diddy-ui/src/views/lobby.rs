//! The lobby of a space: everything the space lists, joined or not, with
//! sub-spaces to unfold and a button to join or open each entry. The tree
//! itself is [`SpaceTree`]; this view only pages it in and draws it.

use std::collections::HashSet;

use diddy_core::SpaceChild;
use gpui::prelude::*;
use gpui::{
    AnyElement, ElementId, Entity, FontWeight, SharedString, UniformListScrollHandle, Window, div,
    px, uniform_list,
};

use super::listing::{Listing, listing_row, note_row};
use super::sidebar::HEADER_HEIGHT;
use crate::components::{Avatar, Button, Spinner, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::space_model::{LevelRequest, SpaceRow, SpaceTree, child_detail};
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, radius};

/// Rows of the same level are this much further in than their space.
const INDENT: f32 = 24.;

pub struct LobbyView {
    state: Entity<AppState>,
    space_id: String,
    tree: SpaceTree,
    scroll: UniformListScrollHandle,
    /// IDs of the rooms being joined.
    joining: HashSet<String>,
    join_error: Option<SharedString>,
}

impl LobbyView {
    pub fn new(space_id: String, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        // Join buttons turn into "Open" when the room list changes.
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        let (tree, first) = SpaceTree::new(space_id.clone());
        let mut this = Self {
            state,
            space_id,
            tree,
            scroll: UniformListScrollHandle::new(),
            joining: HashSet::new(),
            join_error: None,
        };
        this.send(first, cx);
        this
    }

    /// The space the lobby belongs to.
    pub fn space_id(&self) -> &str {
        &self.space_id
    }

    fn send(&mut self, request: LevelRequest, cx: &mut Context<Self>) {
        let response = self
            .state
            .read(cx)
            .core()
            .load_space_children(request.space_id.clone(), request.restart);
        cx.spawn(async move |this, cx| {
            let result = response.await.map_err(|err| format!("{err:#}"));
            this.update(cx, |this, cx| {
                if this.tree.apply(&request, result) {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn toggle(&mut self, space_id: &str, cx: &mut Context<Self>) {
        match self.tree.toggle(space_id) {
            Some(request) => self.send(request, cx),
            None => cx.notify(),
        }
    }

    fn load_more(&mut self, space_id: &str, cx: &mut Context<Self>) {
        if let Some(request) = self.tree.load_more(space_id) {
            self.send(request, cx);
        }
    }

    fn join(&mut self, child: SpaceChild, cx: &mut Context<Self>) {
        if !self.joining.insert(child.room_id.clone()) {
            return;
        }
        self.join_error = None;
        cx.notify();
        let request = self
            .state
            .read(cx)
            .core()
            .join_room_at(child.address.clone());
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.joining.remove(&child.room_id);
                if let Err(err) = result {
                    this.join_error = Some(format!("{}: {err:#}", child.name).into());
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_child(
        &self,
        child: &SpaceChild,
        depth: usize,
        expanded: Option<bool>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let id = ElementId::Name(format!("lobby-{}", child.room_id).into());
        let button = if state.is_joined(&child.room_id) {
            let room_id = child.room_id.clone();
            let is_space = child.is_space;
            Button::new(id, "Open").on_click(cx.listener(move |this, _, _, cx| {
                let room_id = room_id.clone();
                this.state.update(cx, |state, cx| {
                    let top_level = state
                        .spaces
                        .iter()
                        .any(|space| space.id == room_id && space.parent_ids.is_empty());
                    if is_space && top_level {
                        state.select_rail(crate::rail::RailSelection::Space(room_id), cx);
                    } else if is_space {
                        // Sub-spaces have no tile of their own: show their lobby.
                        state.open_page(crate::state::Page::Lobby(room_id), cx);
                    } else {
                        state.reveal_room(room_id, cx);
                    }
                });
            }))
        } else if child.invite_only {
            Button::new(id, "Invite only").disabled(true)
        } else {
            let target = child.clone();
            Button::new(id, "Join")
                .primary()
                .loading(self.joining.contains(&child.room_id))
                .on_click(cx.listener(move |this, _, _, cx| this.join(target.clone(), cx)))
        };
        let mut badges = Vec::new();
        if child.is_space {
            badges.push("Space");
        }
        if child.suggested {
            badges.push("Suggested");
        }
        // Unfolding sits in front of the avatar, so rows of one level line up
        // whether or not they can be unfolded.
        let chevron = match expanded {
            Some(open) => {
                let space_id = child.room_id.clone();
                div()
                    .id(ElementId::Name(
                        format!("lobby-fold-{}", child.room_id).into(),
                    ))
                    .size(px(24.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .rounded(radius::CONTROL)
                    .cursor_pointer()
                    .hover(|el| el.bg(theme.list_hover))
                    .child(icon(
                        if open {
                            Icon::ChevronBottom
                        } else {
                            Icon::ChevronRight
                        },
                        px(16.),
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(&space_id, cx)))
                    .into_any_element()
            }
            None => div().size(px(24.)).flex_none().into_any_element(),
        };
        h_flex()
            .w_full()
            .pl(px(depth as f32 * INDENT))
            .child(chevron)
            .child(
                listing_row(
                    Listing {
                        id: child.room_id.clone().into(),
                        title: child.name.clone().into(),
                        avatar_url: child.avatar_url.clone(),
                        badges,
                        detail: child_detail(child).into(),
                        topic: child.topic.clone().into(),
                    },
                    0,
                    cx,
                )
                .flex_1()
                .min_w_0()
                .pl(px(4.))
                .child(button),
            )
            .into_any_element()
    }

    fn render_row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let rows = self.tree.rows();
        let Some(row) = rows.get(index) else {
            return div().into_any_element();
        };
        let indent = |depth: usize| px(16. + depth as f32 * INDENT);
        match row {
            SpaceRow::Child {
                child,
                depth,
                expanded,
                ..
            } => {
                let (child, depth, expanded) = ((*child).clone(), *depth, *expanded);
                self.render_child(&child, depth, expanded, cx)
            }
            SpaceRow::Loading { depth } => note_row()
                .pl(indent(*depth))
                .child(Spinner::new())
                .into_any_element(),
            SpaceRow::More { space_id, depth } => {
                let space_id = (*space_id).to_owned();
                note_row()
                    .pl(indent(*depth))
                    .child(
                        Button::new(
                            ElementId::Name(format!("lobby-more-{space_id}").into()),
                            "Load more",
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.load_more(&space_id, cx))),
                    )
                    .into_any_element()
            }
            SpaceRow::Failed {
                space_id,
                error,
                depth,
            } => {
                let space_id = (*space_id).to_owned();
                note_row()
                    .pl(indent(*depth))
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(font_size::BODY))
                            .text_color(theme.danger)
                            .child((*error).to_owned()),
                    )
                    .child(
                        Button::new(
                            ElementId::Name(format!("lobby-retry-{space_id}").into()),
                            "Retry",
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.load_more(&space_id, cx))),
                    )
                    .into_any_element()
            }
            SpaceRow::Empty { depth } => note_row()
                .pl(indent(*depth))
                .text_size(px(font_size::BODY))
                .text_color(theme.muted_foreground)
                .child("Nothing in this space that you can see.")
                .into_any_element(),
        }
    }
}

impl Render for LobbyView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let space = self
            .state
            .read(cx)
            .spaces
            .iter()
            .find(|space| space.id == self.space_id)
            .cloned();
        let name = space
            .as_ref()
            .map_or_else(|| "Space".to_owned(), |space| space.name.clone());
        let avatar_url = space.and_then(|space| space.avatar_url);
        let count = self.tree.rows().len();
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                h_flex()
                    .h(px(HEADER_HEIGHT))
                    .flex_none()
                    .pl(px(16.))
                    .pr(px(8.))
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        Avatar::new(name.clone())
                            .seed(self.space_id.clone())
                            .image(avatar_url)
                            .tinted()
                            .radius(radius::CONTROL)
                            .size(px(28.)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(font_size::CALLOUT))
                            .line_height(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("lobby-close")
                            .size(px(36.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(radius::CONTROL)
                            .cursor_pointer()
                            .hover(|el| el.bg(theme.list_hover))
                            .child(icon(Icon::Cross, px(20.)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.state.update(cx, |state, cx| state.close_page(cx))
                            })),
                    ),
            )
            .children(self.join_error.clone().map(|error| {
                div()
                    .flex_none()
                    .px_4()
                    .py_2()
                    .text_size(px(font_size::BODY))
                    .text_color(theme.danger)
                    .child(error)
            }))
            .child(
                uniform_list(
                    "lobby-rows",
                    count,
                    cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                        range
                            .map(|index| this.render_row(index, cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.scroll)
                .py_2()
                .flex_1(),
            )
    }
}
