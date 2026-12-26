//! The shared badge library. These actions write immediately. Which
//! owned badges appear first remains part of the unsaved profile form.

use diddy_core::Badge;
use diddy_core::profile::badges::BadgeEdit;
use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, SharedString, Window, div, px};

use super::{SettingsView, Tone, button, disabled_button, fs, heading, kit, panel};
use crate::components::{InputEvent, TextInput, h_flex};
use crate::icons::Icon;
use crate::theme::ActiveTheme as _;

pub(super) struct BadgeEditor {
    search: Entity<TextInput>,
    name: Entity<TextInput>,
    emoji: Entity<TextInput>,
    color: Entity<TextInput>,
    recipient: Entity<TextInput>,
    library: Vec<Badge>,
    selected: Option<String>,
    working: bool,
    notice: Option<SharedString>,
    error: Option<SharedString>,
}

impl BadgeEditor {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let phone = crate::state::on_phone(cx);
        let mut input = |placeholder: &'static str| {
            let input = cx.new(|cx| {
                TextInput::new(window, cx)
                    .bare(true)
                    .text_size(kit::field_size(cx))
                    .placeholder(placeholder)
            });
            cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.profile.badges.error = None;
                    this.profile.badges.notice = None;
                    cx.notify();
                }
            })
            .detach();
            input
        };
        Self {
            search: input(if phone {
                diddy_i18n::t!("Search")
            } else {
                diddy_i18n::t!("Search by badge name or emoji")
            }),
            name: input(diddy_i18n::t!("New badge name")),
            emoji: input(diddy_i18n::t!("Emoji (optional)")),
            color: input(diddy_i18n::t!("Colour, e.g. #7aa2f7")),
            recipient: input("@user:example.org"),
            library: Vec::new(),
            selected: None,
            working: false,
            notice: None,
            error: None,
        }
    }
}

fn label(badge: &Badge) -> String {
    match &badge.emoji {
        Some(emoji) => format!("{emoji} {}", badge.label()),
        None => badge.label().to_owned(),
    }
}

fn matches_search(badge: &Badge, query: &str) -> bool {
    label(badge)
        .to_lowercase()
        .contains(&query.trim().to_lowercase())
}

fn receipt_message(removed: bool, recipient: &str, own: &str, failed: usize) -> String {
    match (removed, recipient == own, failed) {
        (true, _, 0) => diddy_i18n::t!("Badge removed.").to_owned(),
        (true, _, failed) => diddy_i18n::t!(
            "Badge removed. Some rooms could not be updated ({{failed}}).",
            failed = failed
        ).to_owned(),
        (false, true, 0) => {
            diddy_i18n::t!("Badge added. Select it under Badges to show it first.").to_owned()
        }
        (false, true, failed) => diddy_i18n::t!(
            "Badge added. Select it under Badges to show it first. Some rooms could not be updated ({{failed}}).",
            failed = failed
        ).to_owned(),
        (false, false, 0) => {
            diddy_i18n::t!("Badge given to {{recipient}}.", recipient = recipient).to_owned()
        }
        (false, false, failed) => diddy_i18n::t!(
            "Badge given to {{recipient}}. Some rooms could not be updated ({{failed}}).",
            recipient = recipient,
            failed = failed
        ).to_owned(),
    }
}

impl SettingsView {
    pub(super) fn load_badges(&mut self, cx: &mut Context<Self>) {
        if self.profile.badges.working {
            return;
        }
        self.profile.badges.working = true;
        let library = self.state.read(cx).core().badge_library();
        cx.spawn(async move |this, cx| {
            let result = library.await;
            this.update(cx, |this, cx| {
                let editor = &mut this.profile.badges;
                editor.working = false;
                match result {
                    Ok(library) => editor.library = library,
                    Err(err) => editor.error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn edit_badge(&mut self, edit: BadgeEdit, window: &mut Window, cx: &mut Context<Self>) {
        let editor = &mut self.profile.badges;
        if editor.working {
            return;
        }
        editor.working = true;
        editor.error = None;
        editor.notice = None;
        let created = matches!(edit, BadgeEdit::Create { .. });
        let removed = matches!(edit, BadgeEdit::Remove { .. });
        let update = self.state.read(cx).core().update_badge(edit);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = update.await;
            this.update_in(cx, |this, window, cx| {
                let editor = &mut this.profile.badges;
                editor.working = false;
                match result {
                    Err(err) => editor.error = Some(format!("{err:#}").into()),
                    Ok(receipt) => {
                        if created {
                            for input in
                                [&editor.name, &editor.emoji, &editor.color, &editor.search]
                            {
                                input.update(cx, |input, cx| input.set_value("", window, cx));
                            }
                        }
                        if removed {
                            this.profile.shown_badges.retain(|id| id != &receipt.id);
                        }
                        editor.selected = Some(receipt.id);
                        let own = this.state.read(cx).own_user_id().unwrap_or_default();
                        editor.notice = Some(
                            receipt_message(removed, &receipt.recipient, own, receipt.failed_rooms)
                                .into(),
                        );
                        this.state.update(cx, |state, cx| {
                            state.request_profile(receipt.recipient, true, cx)
                        });
                        this.load_badges(cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn badge_editor(
        &self,
        own: &str,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let editor = &self.profile.badges;
        let query = editor.search.read(cx).value();
        let chips: Vec<_> = editor
            .library
            .iter()
            .enumerate()
            .filter(|(_, badge)| matches_search(badge, query))
            .map(|(i, badge)| {
                let selected = editor.selected.as_ref() == Some(&badge.id);
                let id = badge.id.clone();
                div()
                    .id(("badge-library", i))
                    .px(px(10.))
                    .py(px(5.))
                    .rounded_full()
                    .border_1()
                    .border_color(if selected {
                        theme.primary
                    } else {
                        theme.border
                    })
                    .when(selected, |el| el.bg(theme.primary_container))
                    .text_size(fs(12.))
                    .when(crate::state::on_phone(cx), |el| {
                        el.flex()
                            .items_center()
                            .min_h(px(crate::phone_model::TOUCH_TARGET))
                            .max_w_full()
                            .text_size(super::pt(15.))
                            .border_0()
                            .bg(if selected {
                                theme.primary_container
                            } else {
                                theme.foreground.opacity(0.06)
                            })
                    })
                    .cursor_pointer()
                    .hover(|el| el.bg(theme.ghost_hover))
                    .child(label(badge))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.profile.badges.selected = Some(id.clone());
                        this.profile.badges.notice = None;
                        this.profile.badges.error = None;
                        cx.notify();
                    }))
            })
            .collect();
        let mut card = panel(cx,compact)
            .child(heading(cx,Icon::Star,diddy_i18n::t!("Badge library"),diddy_i18n::t!("Choose a badge for yourself or another member. Awards are shared immediately in your common Diddy Options rooms.")))
            .child(kit::field(cx,editor.search.clone()))
            .when(chips.is_empty() && !editor.working,|el| el.child(kit::hint(cx,diddy_i18n::t!("No matching badges."))))
            .child(h_flex().flex_wrap().gap(px(6.)).children(chips));
        if let Some(badge) = editor
            .library
            .iter()
            .find(|b| editor.selected.as_ref() == Some(&b.id))
        {
            let owned = self
                .state
                .read(cx)
                .profile(own)
                .is_some_and(|p| p.badges.iter().any(|b| b.id == badge.id));
            let id = badge.id.clone();
            let mine = if owned {
                BadgeEdit::Remove { id: id.clone() }
            } else {
                BadgeEdit::Give {
                    id: id.clone(),
                    recipient: own.to_owned(),
                }
            };
            let own_button = button(
                cx,
                "badge-own",
                if owned {
                    diddy_i18n::t!("Remove from mine")
                } else {
                    diddy_i18n::t!("Add to mine")
                },
                Tone::Secondary,
                cx.listener(move |this, _, window, cx| this.edit_badge(mine.clone(), window, cx)),
            );
            let award = if editor.working || editor.recipient.read(cx).value().trim().is_empty() {
                disabled_button(cx, "badge-award", diddy_i18n::t!("Award"), Tone::Primary)
            } else {
                button(
                    cx,
                    "badge-award",
                    diddy_i18n::t!("Award"),
                    Tone::Primary,
                    cx.listener(move |this, _, window, cx| {
                        let recipient = this.profile.badges.recipient.read(cx).value().to_owned();
                        this.edit_badge(
                            BadgeEdit::Give {
                                id: id.clone(),
                                recipient,
                            },
                            window,
                            cx,
                        )
                    }),
                )
            };
            card = card
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(label(badge))
                        .when(!editor.working, |el| el.child(own_button)),
                )
                .child(
                    h_flex()
                        .gap(px(8.))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .child(kit::field(cx, editor.recipient.clone())),
                        )
                        .child(award),
                );
        }
        let create = if editor.working || editor.name.read(cx).value().trim().is_empty() {
            disabled_button(
                cx,
                "badge-create",
                diddy_i18n::t!("Create badge"),
                Tone::Primary,
            )
        } else {
            button(
                cx,
                "badge-create",
                diddy_i18n::t!("Create badge"),
                Tone::Primary,
                cx.listener(|this, _, window, cx| {
                    let editor = &this.profile.badges;
                    let edit = BadgeEdit::Create {
                        name: editor.name.read(cx).value().to_owned(),
                        emoji: editor.emoji.read(cx).value().to_owned(),
                        color: editor.color.read(cx).value().to_owned(),
                    };
                    this.edit_badge(edit, window, cx);
                }),
            )
        };
        card.child(heading(
            cx,
            Icon::Star,
            diddy_i18n::t!("New badge"),
            diddy_i18n::t!("Create a badge for the shared library. You receive it immediately."),
        ))
        .child(kit::field(cx, editor.name.clone()))
        .child(
            h_flex()
                .gap(px(8.))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(kit::field(cx, editor.emoji.clone())),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(kit::field(cx, editor.color.clone())),
                ),
        )
        .child(h_flex().child(create))
        .when(editor.working, |el| {
            el.child(kit::hint(cx, diddy_i18n::t!("Updating badges…")))
        })
        .children(
            editor
                .error
                .clone()
                .map(|message| kit::error_line(cx, message)),
        )
        .children(editor.notice.clone().map(|message| kit::hint(cx, message)))
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn search_ignores_case_and_matches_emoji() {
        let star = diddy_core::profile::global_badge("g.star").unwrap();
        assert!(matches_search(&star, "  STaR "));
        assert!(matches_search(&star, "⭐"));
        assert!(!matches_search(&star, "moon"));
    }

    #[test]
    fn the_result_distinguishes_own_and_shared_badges_and_partial_failure() {
        assert!(receipt_message(false, "@a:x", "@a:x", 0).contains("Badge added"));
        assert!(receipt_message(false, "@b:x", "@a:x", 1).contains("@b:x"));
        assert!(receipt_message(false, "@b:x", "@a:x", 1).contains("(1)"));
        assert_eq!(receipt_message(true, "@a:x", "@a:x", 0), "Badge removed.");
    }
}
