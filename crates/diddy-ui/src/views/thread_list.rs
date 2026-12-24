//! The right-hand list of a room's threads, behind the "Threads" button in the
//! room header. Unread threads come first; clicking one opens it.

use std::rc::Rc;

use diddy_core::{Core, RoomThreads, ThreadListEntry, ThreadListState};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Entity, EventEmitter, FontWeight, Pixels, Rems, StyleRefinement,
    WeakEntity, Window, div, px, uniform_list,
};

use super::message_actions::thread_unread_badge;
use crate::components::{
    Avatar, Button, EmptyState, IconButton, Spinner, focus, h_flex, skeleton, skeleton_circle,
    v_flex,
};
use crate::icons::Icon;
use crate::load_more_model::{Paging, should_load_more};
use crate::message_model::thread_reply_count_label;
use crate::phone_model::{TOUCH_TARGET, drawer_width};
use crate::state::{AppState, StateChange, redraw_on};
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};
use crate::timeline_model::local_header_time_label;

pub(super) const PANEL_WIDTH: Pixels = px(400.);
/// Every row has the same three lines, so the list can be virtualised. Grows
/// with the text size.
const ROW_HEIGHT: Rems = fs(80.);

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
        // Profiles bring the avatars.
        redraw_on(&state, cx, |_, change, _| {
            matches!(change, StateChange::Profile(_))
        });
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
        crate::spawn_request(cx, async move {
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
        let state = self.state.clone();
        uniform_list(
            "thread-list",
            threads.list.len(),
            move |range, window, cx| {
                let below = threads.list.len().saturating_sub(range.end);
                let row_height = f32::from(ROW_HEIGHT.to_pixels(window.rem_size()));
                load_near_end(&panel, below as f32 * row_height, paging, cx);
                let theme = cx.theme().clone();
                range
                    .map(|ix| {
                        let thread = &threads.list[ix];
                        let root_event_id = thread.root_event_id.clone();
                        let panel = panel.clone();
                        let hover = theme.list_hover;
                        let row = div()
                            .id(("thread", ix))
                            .h(ROW_HEIGHT)
                            .w_full()
                            .rounded(radius::ROW)
                            .child(render_row(thread, &state, &theme, cx));
                        div().px(px(8.)).child(
                            focus::control(row, &theme)
                                .cursor_pointer()
                                .hover(move |el| el.bg(hover))
                                .on_click(move |_, _, cx| {
                                    let root_event_id = root_event_id.clone();
                                    panel
                                        .update(cx, |_, cx| {
                                            cx.emit(ThreadListEvent::Open { root_event_id })
                                        })
                                        .ok();
                                }),
                        )
                    })
                    .collect::<Vec<_>>()
            },
        )
        .flex_1()
        .pt(px(4.))
        .into_any_element()
    }
}

/// The header of a drawer: its name on the left, the way out on the right.
pub fn drawer_header(
    title: &'static str,
    on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    theme: &Theme,
    at_edge: bool,
) -> impl IntoElement {
    // The drawer is a screen of its own on a phone, with the way back at its start.
    if theme.cell.is_some() {
        return h_flex()
            .h(px(52.))
            .flex_none()
            .px(px(4.))
            .child(
                IconButton::new("drawer-close", Icon::ChevronLeft, diddy_i18n::t!("Back"))
                    .on_click(on_close),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_center()
                    .text_size(px(17.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            // As wide as the button, so that the title is in the middle.
            .child(div().flex_none().w(px(TOUCH_TARGET)));
    }
    h_flex()
        .h(px(54.))
        .flex_none()
        .pl(px(16.))
        .pr(px(12.))
        .gap(px(8.))
        .when(at_edge, |el| el.rounded_tr(radius::CARD_INNER))
        .bg(theme.background.opacity(0.78))
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(fs(font_size::CALLOUT))
                .line_height(fs(20.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(
            IconButton::new("drawer-close", Icon::Cross, diddy_i18n::t!("Close"))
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

/// Who took part, as far as the list knows: whoever started the thread and
/// whoever wrote last.
fn participants<'a>(root: &'a str, latest: Option<&'a str>) -> Vec<&'a str> {
    let mut people = vec![root];
    people.extend(latest.filter(|latest| *latest != root));
    people.retain(|id| !id.is_empty());
    people
}

/// The avatar of `user_id`, by their profile.
fn face(user_id: &str, name: &str, size: f32, state: &Entity<AppState>, cx: &mut App) -> Avatar {
    let image = state.update(cx, |state, cx| {
        state.ensure_profile(user_id, cx);
        state.profile(user_id).and_then(|p| p.avatar_url.clone())
    });
    Avatar::new(name.to_owned())
        .seed(user_id.to_owned())
        .image(image)
        .size(px(size))
}

fn render_row(
    thread: &ThreadListEntry,
    state: &Entity<AppState>,
    theme: &Theme,
    cx: &mut App,
) -> impl IntoElement + use<> {
    let line = |text: String| div().min_w_0().truncate().child(text);
    let unread = thread.unread.is_some();
    let latest = match &thread.latest {
        Some(latest) => format!("{}: {}", latest.sender, latest.snippet),
        None => diddy_i18n::t!("No replies").to_owned(),
    };
    let faces: Vec<_> = participants(&thread.root_sender_id, thread.latest_sender_id.as_deref())
        .into_iter()
        .map(|id| {
            let name = match &thread.latest {
                Some(latest) if id != thread.root_sender_id => &latest.sender,
                _ => &thread.root_sender,
            };
            face(id, name, 16., state, cx)
        })
        .collect();
    let avatar = face(&thread.root_sender_id, &thread.root_sender, 32., state, cx);
    h_flex()
        .h_full()
        .px(px(8.))
        .py(px(8.))
        .gap(px(10.))
        .items_start()
        .child(avatar)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    h_flex()
                        .gap(px(8.))
                        .child(
                            line(thread.root_sender.clone())
                                .flex_1()
                                .text_size(fs(font_size::BODY))
                                .line_height(fs(18.))
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(fs(font_size::CAPTION2))
                                .text_color(theme.muted_foreground)
                                .child(local_header_time_label(thread.last_activity_ms)),
                        ),
                )
                .child(
                    line(thread.root_snippet.clone())
                        .text_size(fs(font_size::BODY))
                        .line_height(fs(18.)),
                )
                .child(
                    h_flex()
                        .gap(px(6.))
                        .text_size(fs(font_size::CAPTION))
                        .line_height(fs(18.))
                        .child(h_flex().flex_none().gap(px(2.)).children(faces))
                        .child(
                            div()
                                .flex_none()
                                .font_weight(FontWeight::MEDIUM)
                                .when(unread, |el| el.text_color(theme.primary))
                                .child(thread_reply_count_label(thread.reply_count)),
                        )
                        .child(
                            line(latest)
                                .flex_1()
                                .when(!unread, |el| el.text_color(theme.muted_foreground)),
                        )
                        .children(
                            thread
                                .unread
                                .map(|unread| thread_unread_badge(unread, theme)),
                        ),
                ),
        )
}

/// Rows in the shape of threads while the first page loads.
fn loading_rows(theme: &Theme) -> AnyElement {
    v_flex()
        .flex_1()
        .px(px(16.))
        .pt(px(4.))
        .children(
            [(120., 260.), (90., 200.), (140., 230.)].map(|(name, text)| {
                h_flex()
                    .h(ROW_HEIGHT)
                    .py(px(8.))
                    .gap(px(10.))
                    .items_start()
                    .child(skeleton_circle(px(32.), theme))
                    .child(
                        v_flex()
                            .gap(px(8.))
                            .child(skeleton(px(name), px(10.), theme))
                            .child(skeleton(px(text), px(10.), theme))
                            .child(skeleton(px(name), px(10.), theme)),
                    )
            }),
        )
        .into_any_element()
}

/// The list as a cached view: typing in the composer redraws the workspace
/// but reuses the list until it notifies, which it does on every app state
/// change (#559).
pub fn cached(list: &Entity<ThreadList>, width: Pixels) -> impl IntoElement {
    list.clone()
        .cached(StyleRefinement::default().w(width).h_full().flex_none())
}

impl Render for ThreadList {
    fn render(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let close = cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(ThreadListEvent::Close));
        let threads = self.state.read(cx).threads_of(&self.room_id);
        let list_state = threads
            .as_ref()
            .map_or(ThreadListState::Loading, |threads| {
                threads.list_state.clone()
            });
        let paging = paging(&list_state);
        let listed = threads
            .as_ref()
            .is_some_and(|threads| !threads.list.is_empty());
        let body = match threads.filter(|threads| !threads.list.is_empty()) {
            Some(threads) => self.render_list(threads, paging, cx),
            None if list_state == (ThreadListState::Ready { has_more: false }) => div()
                .flex_1()
                .child(
                    EmptyState::new(Icon::Thread, diddy_i18n::t!("No threads yet"))
                        .text(diddy_i18n::t!(
                            "Use \"Reply in Thread\" on a message to start one."
                        ))
                        .compact(),
                )
                .into_any_element(),
            None => {
                // Nothing to scroll: the end is on screen.
                load_near_end(&cx.weak_entity(), 0., paging, cx);
                match list_state {
                    ThreadListState::Failed(_) => div().flex_1().into_any_element(),
                    _ => loading_rows(&theme),
                }
            }
        };
        let footer = match list_state {
            // Older threads load as the end of the list comes near.
            ThreadListState::Loading | ThreadListState::Ready { has_more: true } => {
                listed.then(|| {
                    h_flex()
                        .p_3()
                        .justify_center()
                        .child(Spinner::new())
                        .into_any_element()
                })
            }
            ThreadListState::Ready { has_more: false } => None,
            ThreadListState::Failed(error) => Some(
                v_flex()
                    .p_3()
                    .gap_2()
                    .items_start()
                    .text_sm()
                    .child(div().text_color(theme.danger).child(diddy_i18n::t!(
                        "Could not load the threads: {{error}}",
                        error = error
                    )))
                    .child(
                        Button::new("threads-retry", diddy_i18n::t!("Retry"))
                            .secondary()
                            .on_click(cx.listener(|this, _, _, cx| this.load_more(cx))),
                    )
                    .into_any_element(),
            ),
        };

        v_flex()
            .w(drawer_width(
                window.viewport_size().width.into(),
                PANEL_WIDTH,
            ))
            .h_full()
            .flex_none()
            .when(theme.cell.is_none(), |el| {
                el.border_l_1().border_color(theme.border)
            })
            .when(theme.cell.is_some(), |el| el.bg(theme.background))
            .child(drawer_header(
                diddy_i18n::t!("Threads"),
                close,
                &theme,
                self.at_edge,
            ))
            .child(body)
            .children(footer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn participants_are_the_starter_and_the_last_to_reply() {
        assert_eq!(participants("@a:x", Some("@b:x")), ["@a:x", "@b:x"]);
        assert_eq!(participants("@a:x", Some("@a:x")), ["@a:x"]);
        assert_eq!(participants("@a:x", None), ["@a:x"]);
        assert!(participants("", None).is_empty());
    }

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
