//! Settings → Profile: the profile card editor. Its backend (the hidden
//! "Diddy Options" room that carries profile cards, badges and name styles)
//! is #108 (draft PR #11 has the core half); this page is the editor's frame,
//! wired to stubs that say so.

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, SharedString, Window, div, px};

use super::SettingsView;
use super::kit::{self, Tone, button, fs, segmented};
use crate::components::{Avatar, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::theme::ActiveTheme as _;

/// The tabs of the editor.
const TABS: [&str; 5] = ["Identity", "Card", "Avatar", "Status", "Layout"];
/// What the preview shows, and in which layout.
const PREVIEWS: [&str; 6] = ["Card", "Window", "Members", "DMs", "Panel", "Call"];
const LAYOUTS: [&str; 4] = ["Compact", "Standard", "Expanded", "Tabs"];

#[derive(Default)]
pub struct ProfileState {
    tab: usize,
    preview: usize,
    layout: usize,
    /// "Create a new hidden room" or "Use an existing room".
    existing_room: bool,
    pub(super) error: Option<SharedString>,
}

fn panel(cx: &gpui::App) -> gpui::Div {
    let theme = cx.theme();
    v_flex()
        .w_full()
        .p(px(24.))
        .gap(px(16.))
        .rounded(px(18.))
        .border_1()
        .border_color(theme.border)
        .bg(kit::card_fill(theme))
}

fn heading(cx: &gpui::App, glyph: Icon, title: &str, description: &str) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .gap(px(12.))
        .items_start()
        .child(
            div()
                .flex_none()
                .size(px(36.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .bg(theme.secondary)
                .child(icon(glyph, px(18.))),
        )
        .child(
            v_flex()
                .flex_1()
                .child(
                    div()
                        .text_size(fs(15.))
                        .line_height(fs(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title.to_owned()),
                )
                .child(
                    div()
                        .text_size(fs(12.))
                        .line_height(fs(16.))
                        .text_color(theme.muted_foreground)
                        .child(description.to_owned()),
                ),
        )
        .into_any_element()
}

impl SettingsView {
    /// The extra buttons of the header.
    pub(super) fn profile_header(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let quiet = |cx: &mut Context<Self>,
                     id: &'static str,
                     glyph: Icon,
                     label: &'static str,
                     enabled: bool| {
            h_flex()
                .id(id)
                .h(px(32.))
                .px(px(12.))
                .gap(px(6.))
                .rounded(px(8.))
                .text_size(fs(13.))
                .when(!enabled, |el| el.text_color(theme.muted_foreground))
                .when(enabled, |el| {
                    el.cursor_pointer()
                        .hover(|el| el.bg(theme.ghost_hover))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.profile.error = Some(
                                diddy_core::not_implemented(
                                    "The profile card",
                                    diddy_core::planned::issue::PROFILE_CARD,
                                )
                                .to_string()
                                .into(),
                            );
                            cx.notify();
                        }))
                })
                .child(icon(glyph, px(16.)))
                .child(label)
                .into_any_element()
        };
        vec![
            quiet(cx, "profile-export", Icon::Download, "Export", true),
            quiet(cx, "profile-import", Icon::ArrowTop, "Import", true),
            quiet(cx, "profile-reset", Icon::Reload, "Reset to default", false),
        ]
    }

    pub(super) fn profile_page(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let user_id = match &self.state.read(cx).session {
            diddy_core::SessionState::LoggedIn { user_id, .. } => user_id.clone(),
            _ => String::new(),
        };
        let name = user_id
            .trim_start_matches('@')
            .split(':')
            .next()
            .unwrap_or_default()
            .to_owned();

        // Share your profile with others.
        let mode_handler = Self::index_handler(cx, |this, index, cx| {
            this.profile.existing_room = index == 1;
            cx.notify();
        });
        let mode = segmented(
            cx,
            "profile-room-mode",
            &["Create a new hidden room", "Use an existing room"],
            usize::from(self.profile.existing_room),
            mode_handler,
        );
        let create = button(
            cx,
            "profile-create-room",
            "Create Diddy Options room",
            Tone::Primary,
            cx.listener(|this, _, _, cx| {
                let request = this
                    .state
                    .read(cx)
                    .core()
                    .create_profile_data_room("Diddy Options".into());
                cx.spawn(async move |this, cx| {
                    let result = request.await;
                    this.update(cx, |this, cx| {
                        this.profile.error = result.err().map(|e| format!("{e:#}").into());
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            }),
        );
        let share = panel(cx)
            .child(heading(
                cx,
                Icon::Server,
                "Share your profile with others",
                "Your profile is saved on your account and shows on all your devices. To show it to other people, Diddy needs a hidden room on your server.",
            ))
            .child(
                div()
                    .text_size(fs(12.))
                    .line_height(fs(16.))
                    .text_color(theme.muted_foreground)
                    .child("On a private server where everyone uses Diddy, an admin creates a hidden room that Diddy uses to share profiles, badges and name styles between everyone."),
            )
            .child(
                h_flex()
                    .gap(px(16.))
                    .child(div().w(px(150.)).text_size(fs(13.)).child("Mode"))
                    .child(mode),
            )
            .child(
                h_flex()
                    .gap(px(16.))
                    .child(div().w(px(150.)).text_size(fs(13.)).child("Room name"))
                    .child(
                        div()
                            .w(px(380.))
                            .h(px(36.))
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.background)
                            .text_size(fs(14.))
                            .child("Diddy Options"),
                    ),
            )
            .child(div().child(create))
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(theme.border)
                    .text_size(fs(12.))
                    .text_color(theme.muted_foreground)
                    .child("Not an admin? Ask the admin of your server to set it up; Diddy joins it automatically."),
            )
            .into_any_element();

        // The tabs and the first one's content.
        let tabs = h_flex()
            .w_full()
            .p(px(4.))
            .gap(px(4.))
            .rounded(px(12.))
            .border_1()
            .border_color(theme.surface_variant_line)
            .bg(theme.window)
            .children(TABS.iter().enumerate().map(|(index, label)| {
                let selected = index == self.profile.tab;
                div()
                    .id(("profile-tab", index))
                    .flex_1()
                    .h(px(32.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(9.))
                    .text_size(fs(13.))
                    .cursor_pointer()
                    .when(selected, |el| el.bg(theme.foreground.opacity(0.16)))
                    .when(!selected, |el| el.hover(|el| el.bg(theme.ghost_hover)))
                    .child(*label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.profile.tab = index;
                        cx.notify();
                    }))
            }));
        let sample = |dark: bool| {
            v_flex()
                .flex_1()
                .h(px(96.))
                .items_center()
                .justify_center()
                .gap(px(4.))
                .bg(if dark {
                    gpui::rgb(0x262626)
                } else {
                    gpui::rgb(0xffffff)
                })
                .text_color(if dark {
                    gpui::rgb(0xf2f2f2)
                } else {
                    gpui::rgb(0x000000)
                })
                .child(
                    div()
                        .text_size(fs(22.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(name.clone()),
                )
                .child(div().text_size(fs(12.)).opacity(0.7).child(if dark {
                    "Dark"
                } else {
                    "Light"
                }))
        };
        let tab_body = panel(cx)
            .child(heading(
                cx,
                Icon::Eye,
                match self.profile.tab {
                    0 => "Display name",
                    1 => "Card",
                    2 => "Avatar",
                    3 => "Status",
                    _ => "Layout",
                },
                match self.profile.tab {
                    0 => "How your name looks to others, in light and in dark mode.",
                    1 => "Banner, accent and the modules of your profile card.",
                    2 => "Picture, frame and the part of the picture others see.",
                    3 => "What you do and what you want to say.",
                    _ => "How your profile card is laid out.",
                },
            ))
            .child(
                h_flex()
                    .w_full()
                    .overflow_hidden()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme.border)
                    .child(sample(false))
                    .child(sample(true)),
            )
            .into_any_element();

        // The preview.
        let preview_handler = Self::index_handler(cx, |this, index, cx| {
            this.profile.preview = index;
            cx.notify();
        });
        let layout_handler = Self::index_handler(cx, |this, index, cx| {
            this.profile.layout = index;
            cx.notify();
        });
        let preview_switch = segmented(
            cx,
            "profile-preview",
            &PREVIEWS,
            self.profile.preview,
            preview_handler,
        );
        let layout_switch = segmented(
            cx,
            "profile-layout",
            &LAYOUTS,
            self.profile.layout,
            layout_handler,
        );
        let preview = panel(cx)
            .child(heading(
                cx,
                Icon::Eye,
                "Preview",
                "Your unsaved changes, drawn by the same parts of Diddy others see them in.",
            ))
            .child(preview_switch)
            .child(layout_switch)
            .child(
                v_flex()
                    .w_full()
                    .p(px(16.))
                    .gap(px(12.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .child(
                        div()
                            .text_size(fs(12.))
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "Profile {}, layout “{}”",
                                PREVIEWS[self.profile.preview].to_lowercase(),
                                LAYOUTS[self.profile.layout]
                            )),
                    )
                    .child(
                        v_flex()
                            .h(px(220.))
                            .items_center()
                            .justify_end()
                            .p(px(16.))
                            .gap(px(8.))
                            .rounded(px(12.))
                            .bg(theme.primary_container)
                            .child(
                                Avatar::new(name.clone())
                                    .seed(user_id.clone())
                                    .person()
                                    .size(px(64.)),
                            )
                            .child(
                                div()
                                    .text_size(fs(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.primary_on_container)
                                    .child(name.clone()),
                            ),
                    ),
            )
            .into_any_element();

        let notice = kit::hint(
            cx,
            format!(
                "The profile card is not implemented yet (#{}).",
                diddy_core::planned::issue::PROFILE_CARD
            ),
        );
        let mut sections: Vec<AnyElement> = vec![notice, share];
        sections.push(
            h_flex()
                .w_full()
                .items_start()
                .gap(px(24.))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(16.))
                        .child(tabs)
                        .child(tab_body),
                )
                .child(div().w(px(372.)).flex_none().child(preview))
                .into_any_element(),
        );
        if let Some(error) = self.profile.error.clone() {
            sections.push(kit::error_line(cx, error));
        }
        sections
    }
}
