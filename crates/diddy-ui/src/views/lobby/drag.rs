//! Reordering by drag and drop: rooms within and between sections,
//! sub-spaces among their neighbours. What a drop does is in
//! [`crate::lobby_model::drop_move`].

use gpui::prelude::*;
use gpui::{
    AnyElement, Div, DragMoveEvent, FontWeight, Pixels, SharedString, Stateful, StyleRefinement,
    Window, div, px,
};

use super::LobbyView;
use crate::components::{Spinner, h_flex};
use crate::lobby_model::{Dragged, DropTarget, drop_move};
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};
use diddy_i18n::t;

/// This close to the top or bottom edge, dragging scrolls the list.
const SCROLL_EDGE: f32 = 48.;
const SCROLL_STEP: f32 = 12.;

/// How far to scroll for a pointer at `y` in a list from `top` to `bottom`.
fn edge_scroll(y: f32, top: f32, bottom: f32) -> f32 {
    if y < top || y > bottom {
        0.
    } else if y < top + SCROLL_EDGE {
        -SCROLL_STEP
    } else if y > bottom - SCROLL_EDGE {
        SCROLL_STEP
    } else {
        0.
    }
}

/// What follows the pointer while dragging.
struct DragLabel {
    name: SharedString,
}

impl Render for DragLabel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .max_w(px(240.))
            .truncate()
            .px(px(12.))
            .py(px(6.))
            .rounded(radius::CONTROL)
            .border_1()
            .border_color(theme.border)
            .bg(theme.menu)
            .text_color(theme.foreground)
            .text_size(fs(font_size::BODY))
            .font_weight(FontWeight::MEDIUM)
            .shadow(theme.shadow_2())
            .child(self.name.clone())
    }
}

/// Shown while a drop is being written.
pub(super) fn reordering_pill(theme: &Theme) -> AnyElement {
    div()
        .absolute()
        .bottom(px(16.))
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .child(
            h_flex()
                .gap(px(8.))
                .px(px(12.))
                .py(px(6.))
                .rounded_full()
                .border_1()
                .border_color(theme.border)
                .bg(theme.menu)
                .text_size(fs(font_size::CAPTION))
                .font_weight(FontWeight::MEDIUM)
                .shadow(theme.shadow_2())
                .child(Spinner::new())
                .child(t!("Reordering")),
        )
        .into_any_element()
}

impl LobbyView {
    /// Lets `element` be dragged, if the user may change the space that
    /// lists it.
    pub(super) fn draggable(
        &self,
        element: Stateful<Div>,
        dragged: Option<Dragged>,
        _cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        match dragged {
            Some(dragged) if !self.reordering && self.may_edit(&dragged.parent) => {
                element.on_drag(dragged, |dragged, _, _, cx| {
                    let name = dragged.name.clone().into();
                    cx.new(|_| DragLabel { name })
                })
            }
            _ => element,
        }
    }

    /// Takes drops on `element`, which `highlight` marks while what is
    /// dragged could go there.
    pub(super) fn drop_target(
        &self,
        element: Stateful<Div>,
        target: DropTarget,
        highlight: impl Fn(StyleRefinement) -> StyleRefinement + 'static,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        // Something can only be dragged out of a space the user may edit, so
        // the space dropped into is the one left to check.
        let space = match &target {
            DropTarget::Room { space, .. } | DropTarget::Header { space, .. } => space.clone(),
        };
        let may = self.may_edit(&space);
        let over = target.clone();
        element
            .drag_over::<Dragged>(move |style, dragged, _, _| {
                let allowed = |id: &str| id != space || may;
                if drop_move(dragged, &over, allowed).is_some() {
                    highlight(style)
                } else {
                    style
                }
            })
            .on_drop(
                cx.listener(move |this, dragged: &Dragged, _, cx| {
                    this.drop_on(dragged, &target, cx)
                }),
            )
    }

    fn drop_on(&mut self, dragged: &Dragged, target: &DropTarget, cx: &mut Context<Self>) {
        if self.reordering {
            return;
        }
        let Some(change) = drop_move(dragged, target, |id| self.may_edit(id)) else {
            return;
        };
        self.reordering = true;
        self.error = None;
        cx.notify();
        let request = self.state.read(cx).core().move_space_child(change.clone());
        let name = dragged.name.clone();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.reordering = false;
                match result {
                    Ok(()) => this.tree.move_child(
                        &change.from,
                        &change.to,
                        &change.child_id,
                        change.after.as_deref(),
                    ),
                    Err(err) => {
                        this.error = Some(
                            t!(
                                "{{name}}: {{error}}",
                                name = name,
                                error = format!("{err:#}")
                            )
                            .into(),
                        );
                        // Some of it may have been written.
                        for space_id in [&change.from, &change.to] {
                            if let Some(request) = this.tree.refresh(space_id) {
                                this.send(request, cx);
                            }
                        }
                    }
                }
                this.load_changed(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Scrolls the list while something is dragged near its top or bottom.
    pub(super) fn scroll_while_dragging(
        &mut self,
        event: &DragMoveEvent<Dragged>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pointer = event.event.position;
        if !event.bounds.contains(&pointer) {
            return;
        }
        let pixels = |value: Pixels| f32::from(value);
        let step = edge_scroll(
            pixels(pointer.y),
            pixels(event.bounds.top()),
            pixels(event.bounds.bottom()),
        );
        if step != 0. {
            self.list.scroll_by(px(step));
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_near_an_edge_scrolls_towards_it() {
        assert_eq!(edge_scroll(110., 100., 600.), -SCROLL_STEP);
        assert_eq!(edge_scroll(590., 100., 600.), SCROLL_STEP);
        assert_eq!(edge_scroll(300., 100., 600.), 0.);
        assert_eq!(edge_scroll(50., 100., 600.), 0.);
        assert_eq!(edge_scroll(700., 100., 600.), 0.);
    }
}
