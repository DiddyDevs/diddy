//! State rows ("Ava invited Leo"), the folded summary of a run of them, the
//! room intro at the top and the skeleton rows while history loads. The rules
//! are in `state_rows_model`; this is the drawing.

use std::rc::Rc;

use diddy_core::EventItem;
use diddy_core::state_text::StateContent;
use gpui::prelude::*;
use gpui::{
    AnyElement, ElementId, FontWeight, HighlightStyle, MouseButton, MouseDownEvent, SharedString,
    StyledText, div, px,
};

use super::{GUTTER, MessageIntent, TimelineView, actions};
use crate::components::{Avatar, Button, h_flex, icon, v_flex};
use crate::message_model::Available;
use crate::state_rows_model::{self as rows, UpdateRun};
use crate::theme::{ActiveTheme as _, font_size, radius};
use crate::timeline_model as model;

impl TimelineView {
    /// Finds the runs of updates again after the items changed and tells the
    /// list which rows now look different.
    pub(super) fn refresh_runs(&mut self) {
        let runs = rows::find_update_runs(&self.items, &self.filter);
        if runs == self.runs {
            return;
        }
        for run in self.runs.iter().chain(runs.iter()) {
            let end = run.range.end.min(self.items.len());
            if run.range.start < end {
                self.list.remeasure_items(run.range.start..end);
            }
        }
        self.runs = runs;
    }

    /// Renders row `ix`: items in a folded run are hidden but for the summary
    /// on top; the first row also carries the skeleton while history loads,
    /// and the last one the room above the composer.
    pub(super) fn render_row(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let row = match self.run_row(ix) {
            Some((run, open)) => {
                let first = ix == run.range.start;
                let summary = first.then(|| {
                    let ts = match self.items.get(ix).map(|item| &item.kind) {
                        Some(diddy_core::ItemKind::Event(event)) => event.timestamp_ms,
                        _ => 0,
                    };
                    self.render_run_summary(ix, &run, open, ts, cx)
                });
                match (open, summary) {
                    (false, Some(summary)) => summary,
                    (false, None) => div().into_any_element(),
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
        let row = if ix == 0 && self.paginating {
            v_flex()
                .w_full()
                .child(self.render_skeleton(cx))
                .child(row)
                .into_any_element()
        } else {
            row
        };
        // Room between the newest message and the composer. A new last row
        // remeasures the one above it (`neighbours`), which drops this again.
        let padding = rows::row_bottom_padding(ix, self.items.len());
        if padding > 0. {
            div().w_full().pb(px(padding)).child(row).into_any_element()
        } else {
            row
        }
    }

    /// Loads what the room intro shows besides the room summary.
    pub(super) fn load_intro(&self, room_id: String, cx: &mut Context<Self>) {
        let request = self.state.read(cx).core().room_intro(room_id.clone());
        cx.spawn(async move |this, cx| match request.await {
            Ok(info) => {
                this.update(cx, |this, cx| {
                    if this.is_current(&room_id) {
                        this.intro = Some(info);
                        this.list.remeasure_items(0..1);
                        cx.notify();
                    }
                })
                .ok();
            }
            Err(err) => tracing::warn!("loading the room intro failed: {err:#}"),
        })
        .detach();
    }

    /// "Open Old Room" opens the room we upgraded from at its last event;
    /// "Join Old Room" joins it, after which the button opens it, as in the
    /// previous client.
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
        self.list.remeasure_items(0..1);
        cx.notify();
        let request = self.state.read(cx).core().join_room(old_id.clone());
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.joining_old_room = false;
                this.list.remeasure_items(0..1);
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
                    Err(err) => tracing::warn!("joining the old room failed: {err:#}"),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Unfolds the run row `ix` is in, so a message jumped to is not hidden
    /// in a folded run.
    pub(super) fn open_run_at(&mut self, ix: usize) {
        self.refresh_runs();
        if let Some(run) = rows::run_at(&self.runs, ix) {
            self.open_runs.insert(run.key.clone());
            self.list.remeasure_items(run.range.clone());
        }
    }

    fn toggle_run(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.open_runs.remove(key) {
            self.open_runs.insert(key.to_owned());
        }
        if let Some(run) = self.runs.iter().find(|run| run.key == key) {
            self.list.remeasure_items(run.range.clone());
        }
        cx.notify();
    }

    /// The row at `ix` if it belongs to a folded run: `Some(None)` for a row
    /// that is hidden, `Some(Some(..))` for the summary row on top.
    pub(super) fn run_row(&self, ix: usize) -> Option<(UpdateRun, bool)> {
        let run = rows::run_at(&self.runs, ix)?;
        Some((run.clone(), self.open_runs.contains(&run.key)))
    }

    /// The summary of a run: User icon, the counts and Show/Hide.
    pub(super) fn render_run_summary(
        &self,
        ix: usize,
        run: &UpdateRun,
        open: bool,
        timestamp_ms: u64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let key = run.key.clone();
        let label = if open { "Hide" } else { "Show" };
        let content = h_flex()
            .flex_1()
            .min_w_0()
            .gap(px(8.))
            .items_center()
            .child(
                div()
                    .text_color(theme.muted_foreground)
                    .text_size(px(font_size::BODY))
                    .truncate()
                    .child(SharedString::from(run.summary.clone())),
            )
            .child(
                run_toggle(ix, label, &theme)
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_run(&key, cx))),
            );
        let row = state_row_shell(
            ix,
            crate::icons::Icon::User,
            content.into_any_element(),
            timestamp_ms,
            &theme,
        );
        // The summary keeps the gap above a group of messages, which the
        // message spacing setting moves, as the previous client's row does.
        div()
            .w_full()
            .px(px(8.))
            .pt(px(model::group_gap(12., self.spacing)))
            .child(row)
            .into_any_element()
    }

    pub(super) fn render_state_event(
        &self,
        ix: usize,
        event: &EventItem,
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
            .flex_1()
            .min_w_0()
            .text_color(theme.muted_foreground)
            .text_size(px(font_size::BODY))
            .child(StyledText::new(text).with_highlights(highlights))
            .into_any_element();

        let available = Available::for_event(event, self.permissions, false);
        let context_event = Rc::new(event.clone());
        let handler = self.action_handler(context_event.clone(), cx);
        let group = SharedString::from(format!("message-{ix}"));
        let more: actions::MoreHandler = {
            let view = cx.weak_entity();
            let event = context_event.clone();
            Rc::new(move |position, _, cx| {
                view.update(cx, |this, cx| this.open_menu(position, event.clone(), cx))
                    .ok();
            })
        };
        let row = state_row_shell(
            ix,
            rows::state_icon(content.kind),
            line,
            event.timestamp_ms,
            &theme,
        )
        .group(group.clone())
        .relative()
        .on_hover(self.track_hover(ix, cx))
        .when(available.any(), |row| {
            row.on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, down: &MouseDownEvent, _, cx| {
                    this.open_menu(down.position, context_event.clone(), cx)
                }),
            )
        })
        .when(available.any() && self.hovered_row == Some(ix), |row| {
            row.child(
                div()
                    .absolute()
                    .top(px(-16.))
                    .right(px(8.))
                    .invisible()
                    .group_hover(group, |style| style.visible())
                    .child(actions::hover_bar_with_more(
                        ix,
                        available,
                        &handler,
                        Some(more),
                        &theme,
                    )),
            )
        });
        div().w_full().px(px(8.)).child(row).into_any_element()
    }

    /// Three grey placeholder messages above the first row while older
    /// history loads, below the column's own `S600` at the top.
    pub(super) fn render_skeleton(&self, cx: &mut Context<Self>) -> AnyElement {
        let fill = cx.theme().surface_variant;
        let bar = move |width: f32| {
            div()
                .h(px(16.))
                .w(px(width))
                .flex_none()
                .rounded(px(4.))
                .bg(fill)
        };
        v_flex()
            .w_full()
            .pt(px(24.))
            .children((0..rows::SKELETON_ROWS).map(|n| {
                let widths = rows::skeleton_row(n);
                h_flex()
                    .w_full()
                    .px(px(20.))
                    .pt(px(12.))
                    .pb(px(4.))
                    .gap(px(12.))
                    .items_start()
                    .child(div().size(px(36.)).flex_none().rounded_full().bg(fill))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(8.))
                            .pt(px(3.))
                            .child(
                                h_flex()
                                    .w_full()
                                    .justify_between()
                                    .gap(px(8.))
                                    .child(bar(widths.name))
                                    .child(bar(widths.time)),
                            )
                            .child(
                                h_flex()
                                    .flex_wrap()
                                    .gap(px(8.))
                                    .children(widths.message.map(bar)),
                            ),
                    )
            }))
            .into_any_element()
    }

    /// The start of the room: avatar, name, topic, who made it and the buttons.
    pub(super) fn render_intro(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let room = self.state.read(cx).selected_room().cloned();
        let name = room
            .as_ref()
            .map_or_else(String::new, |room| room.title().to_owned());
        let topic = room.as_ref().and_then(|room| room.topic.clone());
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
            .and_then(|(creator, ts)| created_by(creator, ts));

        let room_id = self.room_id.clone().unwrap_or_default();
        let invite = info.can_invite.then(|| {
            let room_id = room_id.clone();
            Button::new("intro-invite", "Invite Member")
                .secondary()
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(MessageIntent::InviteToRoom(room_id.clone()))
                }))
        });
        let old_room = info.predecessor_room_id.clone().map(|old_id| {
            let joined = info.predecessor_joined;
            let last_event = info.predecessor_event_id.clone();
            let button = Button::new("intro-old-room", rows::old_room_label(joined));
            // The previous client: a green soft button to open, a grey soft one
            // with a spinner to join.
            let button = if joined {
                button.success_soft()
            } else {
                button.secondary().loading(self.joining_old_room)
            };
            button.on_click(cx.listener(move |this, _, _, cx| {
                this.open_old_room(old_id.clone(), last_event.clone(), joined, cx)
            }))
        });

        v_flex()
            .w_full()
            .gap(px(20.))
            .pl(px(rows::intro::LEFT))
            .pr(px(rows::intro::RIGHT))
            .pt(px(rows::intro::TOP))
            .pb(px(rows::intro::BOTTOM))
            .child(avatar)
            .child(
                v_flex()
                    .gap(px(12.))
                    .child(
                        v_flex()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(rows::intro::NAME_SIZE))
                                    .line_height(px(rows::intro::NAME_LINE))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child(SharedString::from(name)),
                            )
                            .child(
                                div()
                                    .text_size(px(rows::intro::TOPIC_SIZE))
                                    .line_height(px(rows::intro::TOPIC_LINE))
                                    .text_color(theme.foreground)
                                    .child(SharedString::from(
                                        rows::intro_topic(topic.as_deref()).to_owned(),
                                    )),
                            )
                            .children(created.map(|line| {
                                div()
                                    .text_size(px(rows::intro::CREATED_SIZE))
                                    .line_height(px(rows::intro::CREATED_LINE))
                                    .text_color(theme.muted_foreground)
                                    .child(line)
                            })),
                    )
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .flex_wrap()
                            .children(invite)
                            .children(old_room),
                    ),
            )
            .into_any_element()
    }
}

/// The frame all state rows share: the icon centred in the avatar column, the
/// content, the time at the right.
fn state_row_shell(
    ix: usize,
    glyph: crate::icons::Icon,
    content: AnyElement,
    timestamp_ms: u64,
    theme: &crate::theme::Theme,
) -> gpui::Stateful<gpui::Div> {
    let hover_bg = theme.list_hover;
    h_flex()
        .id(ElementId::named_usize("state-row", ix))
        .items_center()
        .w_full()
        .flex_none()
        .pl(px(12.))
        .pr(px(8.))
        .py(px(4.))
        .gap(px(12.))
        .rounded(radius::ROW)
        .hover(|style| style.bg(hover_bg))
        .child(
            div()
                .w(GUTTER - px(12.))
                .flex_none()
                .flex()
                .justify_center()
                .opacity(0.6)
                .text_color(theme.foreground)
                .child(icon(glyph, px(16.))),
        )
        .child(content)
        .child(
            div()
                .flex_none()
                .text_size(px(font_size::CAPTION))
                .text_color(theme.muted_foreground)
                .child(model::local_message_time_label(timestamp_ms)),
        )
}

/// "Created by @ava on …" with the creator in bold, as the previous client.
fn created_by(creator: &str, timestamp_ms: u64) -> Option<StyledText> {
    let line = rows::created_by_text(creator, timestamp_ms)?;
    let bold = HighlightStyle {
        font_weight: Some(FontWeight::BOLD),
        ..Default::default()
    };
    Some(StyledText::new(line).with_highlights([(rows::created_by_name_range(creator), bold)]))
}

/// Show/Hide of a folded run: the previous client's small text button
/// (folds `Button size="300" fill="None"` with `B300` text, made 22 px high
/// with 6 px padding), at 80 % until hovered.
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
        .h(px(22.))
        .px(px(6.))
        .items_center()
        .rounded(px(6.))
        .opacity(0.8)
        .text_size(px(font_size::CAPTION))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.foreground)
        .cursor_pointer()
        .hover(move |style| style.opacity(1.).bg(hover_bg))
        .active(move |style| style.bg(active_bg))
        .child(label)
}
