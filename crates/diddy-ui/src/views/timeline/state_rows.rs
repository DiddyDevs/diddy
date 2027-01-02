//! State rows ("Ava invited Leo"), the folded summary of a run of them, the
//! room intro at the top and the skeleton rows while history loads. The rules
//! are in `state_rows_model`; this is the drawing.

use std::rc::Rc;

use diddy_core::EventItem;
use diddy_core::state_text::StateContent;
use gpui::prelude::*;
use gpui::{
    AnyElement, ElementId, FontWeight, HighlightStyle, MouseButton, MouseDownEvent, SharedString,
    StyledText, canvas, div, px,
};

use super::layers::{self, BarSide, HoverRow};
use super::{MessageIntent, TimelineView, dividers, full_time_tooltip};
use crate::components::{Avatar, Button, h_flex, icon, skeleton, v_flex};
use crate::failed_action::FailedAction;
use crate::message_hover_model::{Part, Spot};
use crate::message_model::Available;
use crate::messenger_model;
use crate::state_rows_model::{self as rows, UpdateRun};
use crate::theme::{ActiveTheme as _, font_size, fs, radius};
use crate::timeline_model as model;
use diddy_i18n::t;

impl TimelineView {
    /// Finds the runs of updates again after the items changed, and tells the
    /// list which rows there are now.
    pub(super) fn refresh_runs(&mut self) {
        let runs = rows::find_update_runs(&self.items, &self.filter, self.line_row());
        if runs != *self.runs {
            self.runs = Rc::new(runs);
        }
        self.sync_rows();
    }

    /// Renders row `row` of the list: an item, or the summary of a folded run.
    /// The first row also carries the skeleton while history loads, and the
    /// last one the room above the composer.
    pub(super) fn render_row(&mut self, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(ix) = self.rows.item_at(row) else {
            return gpui::Empty.into_any_element();
        };
        let (is_first, bottom) = (row == 0, rows::row_bottom_padding(row, self.rows.len()));
        // Held apart from `self`, which drawing the row changes.
        let runs = Rc::clone(&self.runs);
        let row = match rows::run_row(&runs, &self.open_runs, ix) {
            Some((run, open)) => {
                let summary = (ix == run.range.start).then(|| {
                    let ts = match self.items.get(ix).map(|item| &item.kind) {
                        Some(diddy_core::ItemKind::Event(event)) => event.timestamp_ms,
                        _ => 0,
                    };
                    self.render_run_summary(ix, run, open, ts, cx)
                });
                match (open, summary) {
                    (false, Some(summary)) => summary,
                    // Has no row.
                    (false, None) => gpui::Empty.into_any_element(),
                    (true, Some(summary)) => v_flex()
                        .w_full()
                        .child(summary)
                        .child(self.render_item(ix, cx))
                        .into_any_element(),
                    (true, None) => self.render_item(ix, cx),
                }
            }
            None => self.render_item(ix, cx),
        };
        let row = if self.line_row() == Some(ix) {
            v_flex()
                .w_full()
                .child(self.render_unread_line(cx))
                .child(row)
                .into_any_element()
        } else {
            row
        };
        let row = if is_first && self.load.loads_older() && self.rows_up_to(1) > 0 {
            v_flex()
                .w_full()
                .child(self.render_skeleton(cx))
                .child(row)
                .into_any_element()
        } else {
            row
        };
        let row = if is_first && self.under.0 > px(0.) {
            div()
                .w_full()
                .pt(self.under.0)
                .child(row)
                .into_any_element()
        } else {
            row
        };
        // Room between the newest message and the composer. A new last row
        // remeasures the one above it (`DrawnRows::update`), which drops this again.
        if bottom > 0. {
            div().w_full().pb(px(bottom)).child(row).into_any_element()
        } else {
            row
        }
    }

    /// The "New Messages" line. Once it is painted on screen it has been seen.
    fn render_unread_line(&self, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.weak_entity();
        let seen = canvas(
            move |bounds, window, cx| {
                // Rows just outside of the view are prepared as well.
                if bounds.intersects(&window.content_mask().bounds) {
                    cx.defer(move |cx| {
                        view.update(cx, |this, cx| {
                            if this.unread_line.shown() {
                                cx.notify();
                            }
                        })
                        .ok();
                    });
                }
            },
            |_, (), _, _| {},
        );
        div()
            .relative()
            .w_full()
            .child(dividers::new_messages_divider(cx.theme()))
            .child(seen.absolute().top_0().left_0().size_full())
            .into_any_element()
    }

    /// Whether the messages go back to the start of the room, where its intro stands.
    pub(super) fn shows_start(&self) -> bool {
        let first = self.items.first().map(|item| &item.kind);
        matches!(first, Some(ItemKind::TimelineStart))
    }

    /// Asks for the room intro once it shows, and once for each time the room is opened: what was
    /// kept of it may be out of date.
    pub(super) fn want_intro(&mut self, cx: &mut Context<Self>) {
        let Some(room_id) = self.room_id.clone() else {
            return;
        };
        if self.shows_start() && !std::mem::replace(&mut self.intro_asked, true) {
            self.load_intro(room_id, cx);
        }
    }

    /// Loads what the room intro shows besides the room summary.
    fn load_intro(&self, room_id: String, cx: &mut Context<Self>) {
        let request = self.state.read(cx).core().room_intro(room_id.clone());
        cx.spawn(async move |this, cx| match request.await {
            Ok(info) => {
                this.update(cx, |this, cx| {
                    if this.is_current(&room_id) && this.intro.as_ref() != Some(&info) {
                        this.intro = Some(info);
                        this.remeasure_first();
                        cx.notify();
                    }
                })
                .ok();
            }
            Err(err) => tracing::warn!("loading the room intro failed: {err:#}"),
        })
        .detach();
    }

    pub(super) fn open_old_room(
        &mut self,
        old_id: String,
        last_event: Option<String>,
        joined: bool,
        cx: &mut Context<Self>,
    ) {
        if joined {
            self.state.update(cx, |state, cx| match last_event {
                Some(event_id) => state.open_event(old_id, event_id, cx),
                None => state.select_room(old_id, cx),
            });
            return;
        }
        if self.joining_old_room {
            return;
        }
        self.joining_old_room = true;
        self.remeasure_first();
        cx.notify();
        let request = self.state.read(cx).core().join_room(old_id.clone());
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.joining_old_room = false;
                this.remeasure_first();
                match result {
                    Ok(_) => {
                        if let Some(intro) = this
                            .intro
                            .as_mut()
                            .filter(|intro| intro.predecessor_room_id.as_ref() == Some(&old_id))
                        {
                            intro.predecessor_joined = true;
                        }
                    }
                    Err(err) => FailedAction::JoinOldRoom.tell(&err, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Unfolds the run item `ix` is in, so a message jumped to is not hidden
    /// in a folded run.
    pub(super) fn open_run_at(&mut self, ix: usize) {
        self.refresh_runs();
        if let Some(run) = rows::run_at(&self.runs, ix) {
            self.open_runs.insert(run.key.clone());
            self.sync_rows();
        }
    }

    fn toggle_run(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.open_runs.remove(key) {
            self.open_runs.insert(key.to_owned());
        }
        self.sync_rows();
        cx.notify();
    }

    /// The summary of a run: User icon, the counts and Show/Hide.
    pub(super) fn render_run_summary(
        &mut self,
        ix: usize,
        run: &UpdateRun,
        open: bool,
        timestamp_ms: u64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let key = run.key.clone();
        let label = if open { t!("Hide") } else { t!("Show") };
        let content = h_flex()
            .min_w_0()
            .gap(px(4.))
            .child(
                div()
                    .min_w_0()
                    .text_color(theme.muted_foreground)
                    .text_size(fs(font_size::BODY))
                    .truncate()
                    .child(SharedString::from(rows::summarize_updates(&run.kinds))),
            )
            .child(
                run_toggle(ix, label, &theme)
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_run(&key, cx))),
            );
        let row = state_row_shell(
            ElementId::named_usize("run-row", ix),
            crate::icons::Icon::User,
            content.into_any_element(),
            state_time(
                ix,
                self.time_labels.clock_label(timestamp_ms),
                timestamp_ms,
                &theme,
            ),
            self.columns,
            messenger_model::is_on(self.layout),
            &theme,
        );
        div()
            .w_full()
            .px(px(8.))
            .pt(px(model::group_gap(12., self.spacing)))
            .child(row)
            .into_any_element()
    }

    pub(super) fn render_state_event(
        &mut self,
        ix: usize,
        event: Rc<EventItem>,
        content: &StateContent,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let (text, bold) = rows::bold_ranges(content);
        let highlights = bold.into_iter().map(|range| {
            (
                range,
                HighlightStyle {
                    font_weight: Some(FontWeight::BOLD),
                    ..Default::default()
                },
            )
        });
        let line = div()
            .min_w_0()
            .text_color(theme.muted_foreground)
            .text_size(fs(font_size::BODY))
            .child(StyledText::new(text).with_highlights(highlights))
            .into_any_element();

        let available = Available::for_event(&event, self.permissions, false);
        let clock = self.time_labels.clock_label(event.timestamp_ms);
        // What shows while the pointer is on the row is drawn over it, see `layers`.
        self.hover_rows.built(
            ix,
            HoverRow {
                event: event.clone(),
                available,
                ground: layers::ground(&theme, false, false, 1.),
                opacity: 1.,
                time: Some(clock.clone()),
                bar: BarSide::Right,
                reactions: true,
            },
        );
        let bar = available.any().then(|| self.bar_corner(ix, false));
        let time = state_time(ix, clock, event.timestamp_ms, &theme)
            .relative()
            .invisible()
            .child(self.hover_rows.place(ix, Spot::Time));
        let row = state_row_shell(
            ElementId::named_usize("state-row", ix),
            rows::state_icon(content.kind),
            line,
            time,
            self.columns,
            messenger_model::is_on(self.layout),
            &theme,
        )
        .relative()
        .on_hover(self.hover_listener(ix, Part::Row, cx))
        .when(available.any(), |row| {
            let context_event = event.clone();
            row.on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, down: &MouseDownEvent, _, cx| {
                    this.open_menu(down.position, context_event.clone(), cx)
                }),
            )
        })
        .children(bar)
        .child(self.hover_rows.place(ix, Spot::Row));
        div().w_full().px(px(8.)).child(row).into_any_element()
    }

    /// Grey placeholder messages above the first row while older history
    /// loads. They stand still: a breathing one would draw all messages again.
    pub(super) fn render_skeleton(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let fill = theme.foreground.opacity(0.07);
        v_flex()
            .w_full()
            .pt(px(24.))
            .children((0..rows::SKELETON_ROWS).map(|n| {
                self.skeleton_message(n, self.columns, &theme, |width, height| {
                    div()
                        .flex_none()
                        .w(width)
                        .h(height)
                        .rounded(height.min(px(16.)) / 2.)
                        .bg(fill)
                        .into_any_element()
                })
            }))
            .into_any_element()
    }

    /// The room while its first messages load.
    pub(super) fn render_opening(
        &self,
        columns: model::Columns,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        v_flex()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .overflow_hidden()
            .justify_end()
            .pb(px(rows::TIMELINE_END_PADDING))
            .children((0..rows::OPENING_ROWS).map(|n| {
                self.skeleton_message(n, columns, &theme, |width, height| {
                    skeleton(width, height, &theme)
                })
            }))
            .into_any_element()
    }

    /// One placeholder message, made of what `bar` draws, in the place of a
    /// real one.
    fn skeleton_message(
        &self,
        n: usize,
        columns: model::Columns,
        theme: &crate::theme::Theme,
        bar: impl Fn(gpui::Pixels, gpui::Pixels) -> AnyElement,
    ) -> AnyElement {
        let widths = rows::skeleton_row(n);
        if messenger_model::is_on(self.layout) {
            let own = rows::skeleton_is_own(n);
            let height = if widths.message[1] > 0. { 56. } else { 34. };
            let phone = theme.cell.is_some();
            let most = if self.width > 0. {
                let shape = messenger_model::shape(own, true, true);
                messenger_model::widest_bubble(self.width, shape, columns, phone)
            } else {
                // Not drawn before.
                f32::MAX
            };
            // The text and what is around it.
            let width = px((widths.message[0] + 2. * model::BUBBLE_SIDE).min(most));
            return h_flex()
                .id(ElementId::named_usize("skeleton-message", n))
                .flex_none()
                .w_full()
                .max_w(px(messenger_model::COLUMN_WIDTH))
                .mx_auto()
                .px(px(messenger_model::sides(phone)))
                .pt(px(model::group_gap(12., self.spacing)))
                .when(own, |row| row.justify_end())
                .child(bar(width, px(height)))
                .into_any_element();
        }
        h_flex()
            .id(ElementId::named_usize("skeleton-message", n))
            .flex_none()
            .w_full()
            .items_start()
            .px(px(20.))
            .pt(px(model::group_gap(12., self.spacing) + 6.))
            .pb(px(2.))
            .gap(px(columns.gutter - columns.avatar))
            .child(
                div()
                    .flex_none()
                    .size(px(columns.avatar))
                    .rounded_full()
                    .bg(theme.foreground.opacity(0.07)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .gap(px(8.))
                    .pt(px(4.))
                    .child(bar(px(widths.name), px(12.)))
                    .children(
                        widths
                            .message
                            .into_iter()
                            .filter(|width| *width > 0.)
                            .map(|width| bar(px(width), px(12.))),
                    ),
            )
            .into_any_element()
    }

    /// The start of the room: avatar, name, topic, who made it and the buttons.
    pub(super) fn render_intro(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let room = self.state.read(cx).selected_room().cloned();
        let name = room
            .as_ref()
            .map_or_else(String::new, |room| room.title().to_owned());
        let topic = room
            .as_ref()
            .and_then(|room| room.topic.clone())
            .filter(|topic| !topic.trim().is_empty());
        let is_direct = room.as_ref().is_some_and(|room| room.is_direct);
        let seed = room.as_ref().map(|room| room.id.clone());
        let image = room.as_ref().and_then(|room| room.avatar_url.clone());
        let info = self.intro.clone().unwrap_or_default();

        let avatar = Avatar::new(name.clone())
            .seed(seed.unwrap_or_default())
            .image(image)
            .tinted()
            .size(px(rows::intro::AVATAR));
        let avatar = match rows::intro_avatar_radius(is_direct) {
            Some(radius) => avatar.radius(px(radius)),
            None => avatar,
        };

        let created = info
            .creator_name
            .as_deref()
            .zip(info.created_ms)
            .filter(|_| !is_direct)
            .and_then(|(creator, ts)| created_by(creator, ts));

        let room_id = self.room_id.clone().unwrap_or_default();
        let invite = info.can_invite.then(|| {
            Button::new("intro-invite", t!("Invite Member"))
                .secondary()
                .before(icon(crate::icons::Icon::UserPlus, px(16.)))
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(MessageIntent::InviteToRoom(room_id.clone()))
                }))
        });
        let old_room = info.predecessor_room_id.clone().map(|old_id| {
            let joined = info.predecessor_joined;
            let last_event = info.predecessor_event_id.clone();
            let button = Button::new("intro-old-room", rows::old_room_label(joined));
            let button = if joined {
                button.success_soft()
            } else {
                button.secondary().loading(self.joining_old_room)
            };
            button.on_click(cx.listener(move |this, _, _, cx| {
                this.open_old_room(old_id.clone(), last_event.clone(), joined, cx)
            }))
        });
        let has_buttons = invite.is_some() || old_room.is_some();

        v_flex()
            .w_full()
            .items_start()
            .gap(px(4.))
            .pl(px(rows::intro::LEFT))
            .pr(px(rows::intro::RIGHT))
            .pt(px(rows::intro::TOP))
            .pb(px(rows::intro::BOTTOM))
            .child(div().pb(px(12.)).child(avatar))
            .child(
                div()
                    .text_size(fs(24.))
                    .line_height(fs(32.))
                    .font_weight(FontWeight::BOLD)
                    .child(SharedString::from(rows::intro_title(&name, is_direct))),
            )
            .child(
                div()
                    .text_size(fs(font_size::CALLOUT))
                    .line_height(fs(22.))
                    .text_color(theme.foreground.opacity(0.8))
                    .child(SharedString::from(rows::intro_line(&name, is_direct))),
            )
            .children(topic.map(|topic| {
                div()
                    .max_w(fs(model::TEXT_MEASURE))
                    .text_size(fs(font_size::CALLOUT))
                    .line_height(fs(22.))
                    .text_color(theme.foreground.opacity(0.8))
                    .child(SharedString::from(topic))
            }))
            .children(created.map(|line| {
                div()
                    .text_size(fs(font_size::CAPTION))
                    .line_height(fs(18.))
                    .text_color(theme.muted_foreground)
                    .child(line)
            }))
            .when(has_buttons, |el| {
                el.child(
                    h_flex()
                        .pt(px(12.))
                        .gap(px(8.))
                        .flex_wrap()
                        .children(invite)
                        .children(old_room),
                )
            })
            .into_any_element()
    }
}

/// The frame all state rows share: the icon under the avatars, the content and
/// the time after it. Between bubbles, which have no such column, they are
/// `centred`.
fn state_row_shell(
    id: ElementId,
    glyph: crate::icons::Icon,
    content: AnyElement,
    time: impl IntoElement,
    columns: model::Columns,
    centred: bool,
    theme: &crate::theme::Theme,
) -> gpui::Stateful<gpui::Div> {
    let glyph = icon(glyph, px(14.)).color(theme.foreground.opacity(0.45));
    if centred {
        return h_flex()
            .id(id)
            .w_full()
            .flex_none()
            .justify_center()
            .px(px(12.))
            .py(px(3.))
            .rounded(radius::ROW)
            .line_height(fs(20.))
            .child(div().flex_none().mr(px(6.)).child(glyph))
            .child(content)
            .child(time);
    }
    h_flex()
        .id(id)
        .w_full()
        .flex_none()
        // The rows around it have 8 px more, and a phone's messages start at its own edge.
        .pl(px(if theme.cell.is_some() {
            model::PHONE_EDGE - 8.
        } else {
            12.
        }))
        .pr(px(8.))
        .py(px(3.))
        .rounded(radius::ROW)
        .line_height(fs(20.))
        .child(
            div()
                .w(px(columns.avatar))
                .mr(px(columns.gutter - columns.avatar))
                .flex_none()
                .flex()
                .justify_center()
                .child(glyph),
        )
        .child(content)
        .child(time)
}

/// The time of day after a state line, the date in its tooltip.
fn state_time(
    ix: usize,
    clock: SharedString,
    timestamp_ms: u64,
    theme: &crate::theme::Theme,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(ElementId::named_usize("state-time", ix))
        .flex_none()
        .ml(px(8.))
        .text_size(fs(font_size::CAPTION2))
        .text_color(theme.muted_foreground)
        .tooltip(move |_, cx| full_time_tooltip(timestamp_ms, cx))
        .child(clock)
}

fn created_by(creator: &str, timestamp_ms: u64) -> Option<StyledText> {
    let line = rows::created_by_text(creator, timestamp_ms)?;
    let bold = HighlightStyle {
        font_weight: Some(FontWeight::BOLD),
        ..Default::default()
    };
    let range = rows::created_by_name_range(&line, creator);
    Some(StyledText::new(line).with_highlights([(range, bold)]))
}

fn run_toggle(
    ix: usize,
    label: &'static str,
    theme: &crate::theme::Theme,
) -> gpui::Stateful<gpui::Div> {
    let hover_bg = theme.ghost_hover;
    let active_bg = theme.ghost_active;
    h_flex()
        .id(ElementId::named_usize("run-toggle", ix))
        .flex_none()
        .h(fs(22.))
        .px(px(6.))
        .rounded(radius::SMALL)
        .text_size(fs(font_size::CAPTION))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.foreground.opacity(0.8))
        .cursor_pointer()
        .hover(move |style| style.bg(hover_bg))
        .active(move |style| style.bg(active_bg))
        .child(label)
}
