use std::rc::Rc;

use diddy_core::ReactionGroup;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ElementId, FontWeight, Window, anchored, deferred, div, hsla, point, px,
};

use super::message_actions::{MessageIntent, reaction_key_element};
use crate::avatar_motion_model::AvatarPlace;
use crate::components::sheet::PopoverSheet;
use crate::components::{Avatar, IconButton, close_on_escape, h_flex, v_flex};
use crate::icons::Icon;
use crate::message_model::{reaction_viewer_title, viewer_people, viewer_selection};
use crate::theme::{ActiveTheme as _, fs, radius};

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

/// The dialog over a dimmed backdrop, covering the whole window.
pub fn render<T: gpui::EventEmitter<MessageIntent> + 'static>(
    viewer: &ReactionViewer,
    current: fn(&mut T) -> &mut Option<ReactionViewer>,
    window: &mut Window,
    cx: &mut gpui::Context<T>,
) -> AnyElement {
            let (select, profile, close) = (cx.weak_entity(), cx.weak_entity(), cx.weak_entity());
            
                let select = Rc::new(move |ix, _: &mut Window, cx: &mut App| {
                    select
                        .update(cx, |this, cx| {
                            if let Some(viewer) = current(this) {
                                viewer.select(ix);
                            }
                            cx.notify();
                        })
                        .ok();
                });
                let profile = Rc::new(move |user, _: &mut Window, cx: &mut App| {
                    profile
                        .update(cx, |this, cx| {
                            *current(this) = None;
                            cx.emit(MessageIntent::OpenProfile(user));
                            cx.notify();
                        })
                        .ok();
                });
                let close = Rc::new(move |_: &mut Window, cx: &mut App| {
                    close
                        .update(cx, |this, cx| {
                            *current(this) = None;
                            cx.notify();
                        })
                        .ok();
                });

    let theme = cx.theme().clone();
    let Some(selected) = viewer.groups.get(viewer.selected) else {
        return div().into_any_element();
    };
    let viewport = window.viewport_size();

    let phone = theme.cell.is_some();
    let sidebar = v_flex()
        .flex_none()
        .gap(px(8.))
        .p(px(8.))
        .pr(px(0.))
        // Leftmost child of the card: its fill must follow the card's corners.
        .rounded_l(radius::CARD_INNER)
        .bg(theme.background)
        .overflow_y_hidden()
        .children(viewer.groups.iter().enumerate().map(|(ix, group)| {
            let select = select.clone();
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
                .min_h(fs(28.))
                .pl(px(8.))
                .pr(px(10.))
                .py(px(2.))
                .rounded_full()
                .when(!phone, |el| el.border_1().border_color(border))
                .when(phone, |el| el.min_h(px(44.)).flex_none())
                .bg(fill)
                .cursor_pointer()
                .text_size(fs(14.))
                .child(reaction_key_element(
                    &group.key,
                    Some(window.current_view()),
                    cx,
                ))
                .child(div().text_size(fs(13.)).child(group.count.to_string()))
                .on_click(move |_, window, cx| select(ix, window, cx))
        }));

    let people = viewer_people(selected)
        .into_iter()
        .enumerate()
        .map(|(ix, user)| {
            let profile = profile.clone();
            let avatar = Avatar::new(user.name.clone())
                .seed(user.id.clone())
                .place(AvatarPlace::MemberList)
                .image(user.avatar_url.clone())
                .size(px(if phone { 36. } else { 24. }));
            let name = user.name.clone();
            let hover = theme.list_hover;
            h_flex()
                .id(ElementId::NamedInteger("viewer-person".into(), ix as u64))
                .h(fs(36.))
                .when(phone, |el| el.h(fs(48.)).min_h(px(44.)))
                .flex_none()
                .gap(px(8.))
                .px(px(8.))
                .rounded(radius::SMALL)
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .on_click(move |_, window, cx| profile(user.clone(), window, cx))
                .child(avatar)
                .child(div().min_w_0().truncate().text_size(fs(14.)).child(name))
        });

    if theme.cell.is_some() {
        let close = close.clone();
        let content = v_flex()
            .child(
                sidebar
                    .id("viewer-reactions")
                    .flex_row()
                    .overflow_x_scroll()
                    .bg(gpui::transparent_black())
                    .px(px(16.)),
            )
            .child(
                v_flex()
                    .id("reaction-viewer-people")
                    .max_h(px(360.).min(viewport.height * 0.55))
                    .overflow_y_scroll()
                    .px(px(12.))
                    .pb(px(10.))
                    .children(people),
            );
        return PopoverSheet::new("reaction-viewer-sheet", content, move |window, cx| {
            close(window, cx)
        })
        .into_any_element();
    }

    let close_button = close.clone();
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
                                        .text_size(fs(16.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(reaction_viewer_title(&selected.key)),
                                )
                                .child(
                                    IconButton::new(
                                        "reaction-viewer-close",
                                        Icon::Cross,
                                        diddy_i18n::t!("Close"),
                                    )
                                    .on_click(move |_, window, cx| close_button(window, cx)),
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

    let escape = close.clone();
    let backdrop = close_on_escape(
        div().id("reaction-viewer-backdrop"),
        &ElementId::Name("reaction-viewer-backdrop".into()),
        move |window, cx| escape(window, cx),
        window,
        cx,
    );
    deferred(
        anchored().position(point(px(0.), px(0.))).child(
            backdrop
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
