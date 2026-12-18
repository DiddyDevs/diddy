//! The right-hand list of a room's threads, behind the "Threads" button in the
//! room header. Unread threads come first; clicking one opens it.

use std::rc::Rc;

use diddy_core::{Core, RoomThreads, ThreadListEntry, ThreadListState};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Entity, EventEmitter, FontWeight, Pixels, SharedString,
    StyleRefinement, WeakEntity, Window, div, px, uniform_list,
};

use super::message_actions::thread_unread_badge;
use crate::components::{Button, Spinner, Tooltip, h_flex, icon_20, v_flex};
use crate::icons::Icon;
use crate::load_more_model::{Paging, should_load_more};
use crate::message_model::thread_reply_count_label;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, font_size, radius};
use crate::timeline_model::local_day_label;

/// The previous client's thread drawer is 400 px wide; the thread panel next to
/// this list is too, so opening a thread does not move the room.
pub(super) const PANEL_WIDTH: Pixels = px(400.);
/// Every row has the same three lines, so the list can be virtualised.
const ROW_HEIGHT: Pixels = px(72.);

pub enum ThreadListEvent {
    Close,
    Open { root_event_id: String },
}

pub struct ThreadList {
    core: Core,
    state: Entity<AppState>,
    room_id: String,
    at_edge: bool,
}

impl EventEmitter<ThreadListEvent> for ThreadList {}

impl ThreadList {
    pub fn new(room_id: String, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        let core = state.read(cx).core().clone();
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self {
            core,
            state,
            room_id,
            at_edge: false,
        }
    }

    /// Whether the panel is the card's right edge, so its header rounds the
    /// card's top right corner. Set by the workspace on each render. A change
    /// notifies, so the cached view redraws with it.
    pub fn set_at_edge(&mut self, at_edge: bool, cx: &mut Context<Self>) {
        if self.at_edge != at_edge {
            self.at_edge = at_edge;
            cx.notify();
        }
    }

    fn load_more(&self, cx: &mut Context<Self>) {
        let request = self.core.load_more_threads(self.room_id.clone());
        cx.background_spawn(async move {
            if let Err(err) = request.await {
                tracing::warn!("loading more threads failed: {err:#}");
            }
        })
        .detach();
    }

    fn render_list(
        &self,
        threads: Rc<RoomThreads>,
        paging: Paging,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let panel = cx.weak_entity();
        uniform_list("thread-list", threads.list.len(), move |range, _, cx| {
            let below = threads.list.len().saturating_sub(range.end);
            load_near_end(&panel, below as f32 * f32::from(ROW_HEIGHT), paging, cx);
            let theme = cx.theme().clone();
            range
                .map(|ix| {
                    let thread = &threads.list[ix];
                    let root_event_id = thread.root_event_id.clone();
                    let panel = panel.clone();
                    let hover = theme.list_hover;
                    div()
                        .id(("thread", ix))
                        .h(ROW_HEIGHT)
                        .w_full()
                        .cursor_pointer()
                        .hover(move |el| el.bg(hover))
                        .on_click(move |_, _, cx| {
                            let root_event_id = root_event_id.clone();
                            panel
                                .update(cx, |_, cx| {
                                    cx.emit(ThreadListEvent::Open { root_event_id })
                                })
                                .ok();
                        })
                        .child(render_row(thread, &theme))
                })
                .collect::<Vec<_>>()
        })
        .flex_1()
        .into_any_element()
    }
}

/// The header of a side panel next to the room, the previous client's drawer
/// header: as tall as the room's own, a title and a close button.
pub fn drawer_header(
    title: &'static str,
    on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    theme: &Theme,
    at_edge: bool,
) -> impl IntoElement {
    let hover = theme.list_hover;
    h_flex()
        .h(px(54.))
        .flex_none()
        .pl(px(16.))
        .pr(px(8.))
        .gap(px(8.))
        .when(at_edge, |el| el.rounded_tr(radius::CARD_INNER))
        .bg(theme.background.opacity(0.78))
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .flex_1()
                .text_size(px(font_size::CALLOUT))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(
            div()
                .id("drawer-close")
                .size(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(radius::CONTROL)
                .cursor_pointer()
                .hover(move |el| el.bg(hover))
                .tooltip(|_, cx| Tooltip::text("Close", cx))
                .child(icon_20(Icon::Cross))
                .on_click(on_close),
        )
}

/// Asks for older threads once the end of the list, `remaining` pixels below
/// the screen, comes near.
fn load_near_end(panel: &WeakEntity<ThreadList>, remaining: f32, paging: Paging, cx: &mut App) {
    if should_load_more(remaining, paging) {
        // The list is laid out right now; loading waits until it is done.
        let panel = panel.clone();
        cx.defer(move |cx| {
            panel.update(cx, |this, cx| this.load_more(cx)).ok();
        });
    }
}

/// Where the thread list stands, for loading its next page.
fn paging(state: &ThreadListState) -> Paging {
    Paging {
        has_more: matches!(state, ThreadListState::Ready { has_more: true }),
        loading: matches!(state, ThreadListState::Loading),
        failed: matches!(state, ThreadListState::Failed(_)),
    }
}

fn render_row(thread: &ThreadListEntry, theme: &Theme) -> impl IntoElement + use<> {
    let line = |text: String| div().min_w_0().truncate().child(text);
    let latest = match &thread.latest {
        Some(latest) => format!("↳ {}: {}", latest.sender, latest.snippet),
        None => "No replies".to_owned(),
    };
    v_flex()
        .h_full()
        .px(px(16.))
        .justify_center()
        .border_b_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .gap_2()
                .text_size(px(font_size::CAPTION))
                .child(
                    line(thread.root_sender.clone())
                        .flex_1()
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(theme.muted_foreground)
                        .child(format!(
                            "{} · {}",
                            thread_reply_count_label(thread.reply_count),
                            local_day_label(thread.last_activity_ms)
                        )),
                )
                .children(
                    thread
                        .unread
                        .map(|unread| thread_unread_badge(unread, theme)),
                ),
        )
        .child(line(thread.root_snippet.clone()).text_size(px(font_size::BODY)))
        .child(
            line(latest)
                .text_size(px(font_size::CAPTION))
                .when(thread.unread.is_none(), |el| {
                    el.text_color(theme.muted_foreground)
                }),
        )
}

/// The list as a cached view: typing in the composer redraws the workspace
/// but reuses the list until it notifies, which it does on every app state
/// change (#559).
pub fn cached(list: &Entity<ThreadList>) -> impl IntoElement {
    list.clone().cached(
        StyleRefinement::default()
            .w(PANEL_WIDTH)
            .h_full()
            .flex_none(),
    )
}

impl Render for ThreadList {
    fn render(&mut self, _window: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let close = cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(ThreadListEvent::Close));
        let threads = self.state.read(cx).threads_of(&self.room_id);
        let list_state = threads
            .as_ref()
            .map_or(ThreadListState::Loading, |threads| {
                threads.list_state.clone()
            });
        let note = |text: SharedString| {
            div()
                .px(px(16.))
                .py_2()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let paging = paging(&list_state);
        let body = match threads.filter(|threads| !threads.list.is_empty()) {
            Some(threads) => self.render_list(threads, paging, cx),
            None if list_state == (ThreadListState::Ready { has_more: false }) => {
                note("No threads in this room yet.".into()).into_any_element()
            }
            None => {
                // Nothing to scroll: the end is on screen.
                load_near_end(&cx.weak_entity(), 0., paging, cx);
                div().flex_1().into_any_element()
            }
        };
        let footer = match list_state {
            // Older threads load as the end of the list comes near.
            ThreadListState::Loading | ThreadListState::Ready { has_more: true } => Some(
                h_flex()
                    .p_3()
                    .justify_center()
                    .child(Spinner::new())
                    .into_any_element(),
            ),
            ThreadListState::Ready { has_more: false } => None,
            ThreadListState::Failed(error) => Some(
                v_flex()
                    .p_3()
                    .gap_2()
                    .text_sm()
                    .child(
                        div()
                            .text_color(theme.danger)
                            .child(format!("Could not load the threads: {error}")),
                    )
                    .child(
                        Button::new("threads-retry", "Retry")
                            .on_click(cx.listener(|this, _, _, cx| this.load_more(cx))),
                    )
                    .into_any_element(),
            ),
        };

        v_flex()
            .w(PANEL_WIDTH)
            .h_full()
            .flex_none()
            .border_l_1()
            .border_color(theme.border)
            .child(drawer_header("Threads", close, &theme, self.at_edge))
            .child(body)
            .children(footer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_list_with_older_threads_loads_on() {
        let more = paging(&ThreadListState::Ready { has_more: true });
        assert!(should_load_more(0., more));
        for state in [
            ThreadListState::Loading,
            ThreadListState::Ready { has_more: false },
            ThreadListState::Failed("offline".into()),
        ] {
            assert!(!should_load_more(0., paging(&state)), "{state:?}");
        }
    }
}
