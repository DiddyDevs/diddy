//! The account-wide notification rules in Settings → Notifications: defaults
//! for direct chats and group rooms, `@room` and keywords. Unlike the other
//! settings these live on the homeserver and apply to every device.

use diddy_core::{CoreFuture, NotificationDefaults, NotificationLevel, RoomKind};
use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, SharedString, Window, div};

use super::settings::row;
use crate::components::{Button, InputEvent, SegmentedControl, TextInput, Toggle, h_flex, v_flex};
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme};

/// The choices for a default, in display order.
const DEFAULT_LEVELS: [NotificationLevel; 2] = [
    NotificationLevel::AllMessages,
    NotificationLevel::MentionsOnly,
];

pub struct NotificationPrefs {
    state: Entity<AppState>,
    keyword: Entity<TextInput>,
    /// A change is on its way to the server.
    busy: bool,
    error: Option<SharedString>,
}

impl NotificationPrefs {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        let keyword = cx.new(|cx| TextInput::new(window, cx).placeholder("New keyword"));
        cx.subscribe_in(
            &keyword,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.add_keyword(window, cx);
                }
            },
        )
        .detach();
        Self {
            state,
            keyword,
            busy: false,
            error: None,
        }
    }

    /// Runs one change at a time and keeps its error on screen.
    fn run(
        &mut self,
        request: impl FnOnce(&diddy_core::Core) -> CoreFuture<()>,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        let request = request(self.state.read(cx).core());
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                this.error = result.err().map(|err| format!("{err:#}").into());
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn add_keyword(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.keyword.read(cx).value().to_owned();
        if self.busy || typed.trim().is_empty() {
            return;
        }
        self.busy = true;
        self.error = None;
        let request = self.state.read(cx).core().add_notification_keyword(typed);
        cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    // Kept on failure, so it can be corrected.
                    Ok(()) => this
                        .keyword
                        .update(cx, |input, cx| input.set_value("", window, cx)),
                    Err(err) => this.error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
        })
        .detach();
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn default_row(
        &self,
        theme: &Theme,
        id: &'static str,
        label: &str,
        description: &str,
        kind: RoomKind,
        current: Option<NotificationLevel>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Mixed settings from another client leave both unselected.
        let selected = DEFAULT_LEVELS
            .iter()
            .position(|level| Some(*level) == current)
            .unwrap_or(DEFAULT_LEVELS.len());
        let labels = DEFAULT_LEVELS.map(|level| level.label().into()).to_vec();
        let view = cx.weak_entity();
        let control = SegmentedControl::new(id, labels, selected)
            .disabled(self.busy)
            .on_select(move |index, _, cx| {
                let level = DEFAULT_LEVELS[index];
                view.update(cx, |this, cx| {
                    this.run(|core| core.set_default_notification_level(kind, level), cx)
                })
                .ok();
            });
        row(theme, label, Some(description), control)
    }

    fn keywords(
        &self,
        theme: &Theme,
        defaults: &NotificationDefaults,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let chips = defaults
            .keywords
            .iter()
            .enumerate()
            .map(|(index, keyword)| {
                let removed = keyword.clone();
                h_flex()
                    .gap_1()
                    .pl_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .text_sm()
                    .child(keyword.clone())
                    .child(
                        Button::new(("remove-keyword", index), "×")
                            .ghost()
                            .disabled(self.busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let keyword = removed.clone();
                                this.run(|core| core.remove_notification_keyword(keyword), cx);
                            })),
                    )
            });
        v_flex()
            .gap_2()
            .child(div().text_sm().child("Keywords"))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Messages containing one of these words notify you."),
            )
            .child(h_flex().flex_wrap().gap_2().children(chips))
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(self.keyword.clone()))
                    .child(
                        Button::new("add-keyword", "Add")
                            .disabled(self.busy)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.add_keyword(window, cx)),
                            ),
                    ),
            )
    }
}

impl Render for NotificationPrefs {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let Some(defaults) = self.state.read(cx).notification_defaults.clone() else {
            return div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("Sign in to choose what notifies you.")
                .into_any_element();
        };

        let direct = self.default_row(
            &theme,
            "default-direct",
            "Direct chats",
            "Rooms with two people, unless set otherwise.",
            RoomKind::Direct,
            defaults.direct,
            cx,
        );
        let group = self.default_row(
            &theme,
            "default-group",
            "Group rooms",
            "Larger rooms, unless set otherwise.",
            RoomKind::Group,
            defaults.group,
            cx,
        );
        let view = cx.weak_entity();
        let room_mentions = match defaults.room_mentions {
            Some(enabled) => row(
                &theme,
                "@room mentions",
                Some("Notify when someone mentions the whole room."),
                Toggle::new("room-mentions", enabled).on_change(move |value, _, cx| {
                    view.update(cx, |this, cx| {
                        this.run(|core| core.set_room_mentions_enabled(value), cx)
                    })
                    .ok();
                }),
            ),
            None => row(
                &theme,
                "@room mentions",
                Some("Your homeserver does not offer this setting."),
                div(),
            ),
        };

        v_flex()
            .gap_4()
            .child(direct)
            .child(group)
            .child(room_mentions)
            .child(self.keywords(&theme, &defaults, cx))
            .children(
                self.error
                    .clone()
                    .map(|error| div().text_sm().text_color(theme.danger).child(error)),
            )
            .into_any_element()
    }
}
