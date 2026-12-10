//! Settings → About: version, links, updates and credits.

use gpui::prelude::*;
use std::time::Duration;

use gpui::{AnyElement, ClipboardItem, Context, FontWeight, SharedString, Task, Window, div, px};

use super::SettingsView;
use super::kit::{self, Tone, card, error_line, fs, hint, pill, row, section, switch_row};
use crate::components::{h_flex, v_flex};
use crate::icons::Icon;
use crate::settings as prefs;
use crate::theme::ActiveTheme as _;

use crate::views::welcome::{CINNY_URL, REPO_URL};

#[derive(Default)]
pub struct AboutState {
    error: Option<SharedString>,
    /// "Copy Path" reads "Copied" until this task ends.
    copied: Option<Task<()>>,
}

/// How long "Copy Path" reads "Copied", as in the previous client.
const COPIED_FOR: Duration = Duration::from_millis(1500);

/// A credit line with its links: text before, then `(label, url)` pairs.
struct Credit {
    parts: &'static [(&'static str, Option<&'static str>)],
}

const CREDITS: [Credit; 1] = [Credit {
    parts: &[
        ("The ", None),
        (
            "matrix-rust-sdk",
            Some("https://github.com/matrix-org/matrix-rust-sdk"),
        ),
        (" is © ", None),
        (
            "The Matrix.org Foundation C.I.C",
            Some("https://matrix.org"),
        ),
        (" used under the terms of ", None),
        (
            "Apache 2.0",
            Some("https://www.apache.org/licenses/LICENSE-2.0"),
        ),
        (".", None),
    ],
}];

impl SettingsView {
    pub(super) fn about_page(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let s = prefs::current(cx);

        let source = kit::pill_icon(cx, "source-code", Icon::Code, "Source Code", |_, _, cx| {
            cx.open_url(REPO_URL)
        });
        let cinny = kit::pill_icon(cx, "cinny", Icon::Heart, "Cinny", |_, _, cx| {
            cx.open_url(CINNY_URL)
        });
        let header = v_flex()
            .items_center()
            .gap(px(8.))
            .pt(px(8.))
            .pb(px(8.))
            .child(gpui::img(crate::assets::APP_ICON).size(px(96.)))
            .child(
                div()
                    .text_size(fs(20.))
                    .line_height(fs(28.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Diddy"),
            )
            .child(
                div()
                    .text_size(fs(12.))
                    .text_color(theme.muted_foreground)
                    .child(format!("Version {}", env!("CARGO_PKG_VERSION"))),
            )
            .child(
                div()
                    .text_size(fs(14.))
                    .child("A Matrix chat client based on Cinny."),
            )
            .child(h_flex().gap(px(8.)).child(source).child(cinny))
            .into_any_element();

        let view = cx.weak_entity();
        let diddy = section(
            "Diddy",
            vec![card(
                cx,
                vec![
                    switch_row(
                        cx,
                        "sync-settings",
                        "Sync settings between devices",
                        Some(
                            "Theme, message layout, editor, timeline and date settings follow your account to every Diddy device. Zoom and notifications stay per device. Not implemented yet (#85).",
                        ),
                        s.sync_settings,
                        {
                            let view = view.clone();
                            move |v, _, cx| {
                                prefs::edit(cx, |s| s.sync_settings = v);
                                if v {
                                    view.update(cx, |this, cx| {
                                        let request = this
                                            .state
                                            .read(cx)
                                            .core()
                                            .push_synced_settings(String::new());
                                        cx.spawn(async move |this, cx| {
                                            let result = request.await;
                                            this.update(cx, |this, cx| {
                                                this.about.error =
                                                    result.err().map(|e| format!("{e:#}").into());
                                                cx.notify();
                                            })
                                            .ok();
                                        })
                                        .detach();
                                    })
                                    .ok();
                                }
                            }
                        },
                    ),
                    row(
                        cx,
                        "Welcome guide",
                        Some("The setup walkthrough is not available yet (#45).".into()),
                        Some(
                            kit::disabled_button(
                                cx,
                                "welcome-guide",
                                "Show again",
                                Tone::Secondary,
                            )
                            .into_any_element(),
                        ),
                    ),
                ],
            )],
        );
        let options = section(
            "Options",
            vec![card(
                cx,
                vec![
                    row(
                        cx,
                        "Clear Cache & Reload",
                        Some("Clear all your locally stored data and reload from server.".into()),
                        Some(
                            pill(cx, "clear-cache", "Clear Cache", Tone::Secondary, {
                                let view = view.clone();
                                move |_, _, cx| {
                                    view.update(cx, |this, cx| {
                                        let request = this.state.read(cx).core().clear_cache();
                                        cx.spawn(async move |this, cx| {
                                            let result = request.await;
                                            this.update(cx, |this, cx| {
                                                this.about.error =
                                                    result.err().map(|e| format!("{e:#}").into());
                                                cx.notify();
                                            })
                                            .ok();
                                        })
                                        .detach();
                                    })
                                    .ok();
                                }
                            })
                            .h(px(32.))
                            .px(px(16.))
                            .into_any_element(),
                        ),
                    ),
                    row(
                        cx,
                        "Open-source licenses",
                        Some(
                            "Diddy comes with no warranty. It includes third-party software."
                                .into(),
                        ),
                        Some(
                            pill(cx, "open-licenses", "Open", Tone::Secondary, |_, _, cx| {
                                crate::licenses::open(cx)
                            })
                            .h(px(32.))
                            .px(px(16.))
                            .into_any_element(),
                        ),
                    ),
                ],
            )],
        );
        let updates = section(
            "Updates",
            vec![
                card(
                    cx,
                    vec![
                        switch_row(
                            cx,
                            "check-updates",
                            "Check for updates",
                            Some("Look for a newer version while Diddy runs."),
                            s.check_updates_at_start,
                            |v, _, cx| prefs::edit(cx, |s| s.check_updates_at_start = v),
                        ),
                        row(
                            cx,
                            "Update repository",
                            Some("GitHub owner/name that publishes the releases.".into()),
                            Some(
                                div()
                                    .text_size(fs(13.))
                                    .text_color(theme.muted_foreground)
                                    .child("DiddyDevs/diddy")
                                    .into_any_element(),
                            ),
                        ),
                    ],
                ),
                hint(cx, "Diddy shows a notice when a newer release exists."),
            ],
        );
        let diagnostics = self.diagnostics_section(cx);
        let credits = section(
            "Credits",
            vec![card(
                cx,
                vec![
                    v_flex()
                        .w_full()
                        .px(px(16.))
                        .py(px(14.))
                        .gap(px(6.))
                        .children(CREDITS.iter().enumerate().map(|(i, credit)| {
                            h_flex()
                                .items_start()
                                .gap(px(8.))
                                .text_size(fs(13.))
                                .child("•")
                                .child(h_flex().flex_wrap().children(
                                    credit.parts.iter().enumerate().map(|(j, (text, link))| {
                                        match link {
                                            Some(url) => div()
                                                .id(("credit", i * 10 + j))
                                                .text_color(theme.link)
                                                .cursor_pointer()
                                                .child(*text)
                                                .on_click(move |_, _, cx| cx.open_url(url))
                                                .into_any_element(),
                                            None => div().child(*text).into_any_element(),
                                        }
                                    }),
                                ))
                        }))
                        .into_any_element(),
                ],
            )],
        );
        let mut sections = vec![header, diddy, options, updates, diagnostics, credits];
        if let Some(error) = self.about.error.clone() {
            sections.push(error_line(cx, error));
        }
        sections
    }
}

impl SettingsView {
    /// "Diagnostics": where the log file is, to attach it to a bug report.
    fn diagnostics_section(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let path = diddy_core::log_file::log_file();
        let shown: SharedString = path.as_ref().map_or_else(
            || "Not available".into(),
            |path| path.display().to_string().into(),
        );
        let view = cx.weak_entity();
        let open = pill(
            cx,
            "log-open-folder",
            "Open Folder",
            Tone::Secondary,
            |_, _, cx| {
                if let Some(dir) = diddy_core::log_file::log_dir() {
                    // The folder only exists once something was logged.
                    let _ = std::fs::create_dir_all(&dir);
                    cx.open_with_system(&dir);
                }
            },
        )
        .h(px(32.))
        .px(px(16.));
        let copy_label = if self.about.copied.is_some() {
            "Copied"
        } else {
            "Copy Path"
        };
        let copy = match path {
            Some(path) => pill(
                cx,
                "log-copy-path",
                copy_label,
                Tone::Secondary,
                move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(path.display().to_string()));
                    view.update(cx, |this, cx| {
                        this.about.copied = Some(cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(COPIED_FOR).await;
                            this.update(cx, |this, cx| {
                                this.about.copied = None;
                                cx.notify();
                            })
                            .ok();
                        }));
                        cx.notify();
                    })
                    .ok();
                },
            )
            .h(px(32.))
            .px(px(16.))
            .into_any_element(),
            None => kit::disabled_button(cx, "log-copy-path", copy_label, Tone::Secondary)
                .into_any_element(),
        };
        section(
            "Diagnostics",
            vec![
                card(
                    cx,
                    vec![row(
                        cx,
                        "Log file",
                        Some(shown),
                        Some(
                            h_flex()
                                .gap(px(8.))
                                .child(open)
                                .child(copy)
                                .into_any_element(),
                        ),
                    )],
                ),
                hint(
                    cx,
                    "The log file holds technical events and errors, no message texts. Attach it to a bug report.",
                ),
            ],
        )
    }
}
