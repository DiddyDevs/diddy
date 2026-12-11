//! The reaction viewer of the previous client (`features/room/reaction-viewer`):
//! a dialog with the reactions of a message in a column on the left and the
//! people who chose the selected one on the right.

use std::rc::Rc;

use diddy_core::{ReactionGroup, UserRef};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ElementId, FontWeight, Window, anchored, deferred, div, hsla, point, px,
};

use super::message_actions::reaction_key_element;
use crate::components::{Avatar, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::message_model::{reaction_viewer_title, viewer_selection};
use crate::theme::{ActiveTheme as _, radius};

/// Which message's reactions are open and which one is selected.
#[derive(Clone, Debug)]
pub struct ReactionViewer {
    groups: Vec<ReactionGroup>,
    selected: usize,
}

impl ReactionViewer {
    /// `None` if there is nothing to show.
    pub fn open(groups: Vec<ReactionGroup>, initial: Option<&str>) -> Option<Self> {
        if groups.is_empty() {
            return None;
        }
        let selected = viewer_selection(&groups, initial);
        Some(Self { groups, selected })
    }

    pub fn select(&mut self, ix: usize) {
        if ix < self.groups.len() {
            self.selected = ix;
        }
    }
}

type SelectHandler = Rc<dyn Fn(usize, &mut Window, &mut App)>;
type ProfileHandler = Rc<dyn Fn(UserRef, &mut Window, &mut App)>;
type CloseHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// What the owner does when the viewer asks for something.
#[derive(Clone)]
pub struct ViewerHandlers {
    pub select: SelectHandler,
    pub profile: ProfileHandler,
    pub close: CloseHandler,
}

/// The dialog over a dimmed backdrop, covering the whole window.
pub fn render(
    viewer: &ReactionViewer,
    handlers: &ViewerHandlers,
    window: &Window,
    cx: &mut App,
) -> AnyElement {
    let theme = cx.theme().clone();
    let Some(selected) = viewer.groups.get(viewer.selected) else {
        return div().into_any_element();
    };
    let viewport = window.viewport_size();

    let sidebar = v_flex()
        .flex_none()
        .gap(px(8.))
        .p(px(8.))
        .pr(px(0.))
        .bg(theme.background)
        .overflow_y_hidden()
        .children(viewer.groups.iter().enumerate().map(|(ix, group)| {
            let select = handlers.select.clone();
            let active = ix == viewer.selected;
            let (fill, border) = if active {
                (theme.primary_container, theme.primary.opacity(0.45))
            } else {
                (
                    theme.foreground.opacity(0.06),
                    theme.foreground.opacity(0.10),
                )
            };
            h_flex()
                .id(ElementId::NamedInteger("viewer-reaction".into(), ix as u64))
                .gap(px(8.))
                .min_h(px(26.))
                .pl(px(8.))
                .pr(px(10.))
                .py(px(2.))
                .rounded_full()
                .border_1()
                .border_color(border)
                .bg(fill)
                .cursor_pointer()
                .text_size(px(14.))
                .child(reaction_key_element(&group.key, cx))
                .child(div().text_size(px(13.)).child(group.count.to_string()))
                .on_click(move |_, window, cx| select(ix, window, cx))
        }));

    let people = selected
        .sender_ids
        .iter()
        .zip(&selected.senders)
        .enumerate()
        .map(|(ix, (id, name))| {
            let profile = handlers.profile.clone();
            let user = UserRef {
                id: id.clone(),
                name: name.clone(),
                avatar_url: None,
            };
            let hover = theme.list_hover;
            h_flex()
                .id(ElementId::NamedInteger("viewer-person".into(), ix as u64))
                .h(px(32.))
                .flex_none()
                .gap(px(8.))
                .px(px(8.))
                .rounded(px(8.))
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .on_click(move |_, window, cx| profile(user.clone(), window, cx))
                .child(
                    Avatar::new(name.clone())
                        .seed(id.clone())
                        .person()
                        .size(px(24.)),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(14.))
                        .child(name.clone()),
                )
        });

    let close = handlers.close.clone();
    let close_button = handlers.close.clone();
    let hover = theme.list_hover;
    let panel = v_flex()
        .id("reaction-viewer")
        .occlude()
        .w(px(480.))
        .h(px(340.))
        .max_w_full()
        .max_h_full()
        .overflow_hidden()
        .rounded(radius::CARD)
        .border_1()
        .border_color(theme.rim)
        .bg(theme.popover)
        .text_color(theme.foreground)
        .shadow(theme.shadow_2())
        .child(
            h_flex()
                .flex_1()
                .min_h_0()
                .child(sidebar)
                .child(div().w(px(1.)).h_full().flex_none().bg(theme.border))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            h_flex()
                                .h(px(54.))
                                .flex_none()
                                .pl(px(16.))
                                .pr(px(12.))
                                .gap(px(8.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(16.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(reaction_viewer_title(&selected.key)),
                                )
                                .child(
                                    div()
                                        .id("reaction-viewer-close")
                                        .size(px(32.))
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(8.))
                                        .cursor_pointer()
                                        .hover(move |style| style.bg(hover))
                                        .on_click(move |_, window, cx| close_button(window, cx))
                                        .child(icon(Icon::Cross, px(20.))),
                                ),
                        )
                        .child(
                            v_flex()
                                .id("reaction-viewer-people")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .px(px(8.))
                                .pb(px(16.))
                                .children(people),
                        ),
                ),
        );

    deferred(
        anchored().position(point(px(0.), px(0.))).child(
            div()
                .id("reaction-viewer-backdrop")
                .w(viewport.width)
                .h(viewport.height)
                .flex()
                .items_center()
                .justify_center()
                .bg(hsla(0., 0., 0., if theme.dark { 0.6 } else { 0.4 }))
                .occlude()
                .on_click(move |_, window, cx| close(window, cx))
                .child(panel),
        ),
    )
    .with_priority(3)
    .into_any_element()
}
