//! Settings → About: version, links, updates and credits.

use gpui::prelude::*;
use std::time::Duration;

use diddy_core::{
    DEFAULT_UPDATE_REPOSITORY, UpdateChannel, effective_update_repository, is_nightly_version,
    is_valid_update_repository,
};
use gpui::{
    AnyElement, ClipboardItem, Context, Entity, FontWeight, SharedString, Task, Window, div, px,
};

use super::SettingsView;
use super::kit::{self, Tone, card, error_line, fs, hint, pill, row, section, switch_row};
use crate::components::{InputEvent, TextInput, h_flex, v_flex};
use crate::icons::Icon;
use crate::settings as prefs;
use crate::theme::ActiveTheme as _;

use crate::views::auth::TAGLINE;
use crate::views::welcome::{REPO_URL, releases_url};

pub struct AboutState {
    pub(super) error: Option<SharedString>,
    /// What was done, shown under the page (where a report was saved).
    pub(super) notice: Option<SharedString>,
    /// The "Save diagnostic report" dialog, while it is open.
    pub(super) report: Option<super::diagnostics::ReportDialog>,
    /// "Copy Path" reads "Copied" until this task ends.
    copied: Option<Task<()>>,
    /// The update repository as typed; a valid one is saved at once.
    repository: Entity<TextInput>,
    /// Bytes in the playback cache, once counted.
    playback_cache: Option<u64>,
    /// The playback cache is being deleted.
    clearing_playback: bool,
}

impl AboutState {
    pub fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let repository = cx.new(|cx| TextInput::new(window, cx).bare(true).text_size(13.));
        cx.subscribe_in(
            &repository,
            window,
            |_, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let typed = input.read(cx).value().to_string();
                    if let Some(stored) = repository_setting(&typed)
                        && prefs::current(cx).update_repository != stored
                    {
                        prefs::edit(cx, |s| s.update_repository = stored);
                    }
                    cx.notify();
                }
            },
        )
        .detach();
        let state = Self {
            error: None,
            notice: None,
            report: None,
            copied: None,
            repository,
            playback_cache: None,
            clearing_playback: false,
        };
        state.show_saved_repository(window, cx);
        state
    }

    /// Clears the page's transient state when the settings open again.
    pub fn reset(&mut self, window: &mut Window, cx: &mut Context<SettingsView>) {
        self.error = None;
        self.notice = None;
        self.report = None;
        self.copied = None;
        self.show_saved_repository(window, cx);
    }

    /// Counts the playback cache again.
    pub fn refresh_playback_cache(
        &mut self,
        state: &Entity<crate::state::AppState>,
        cx: &mut Context<SettingsView>,
    ) {
        let request = state.read(cx).core().playback_cache_size();
        cx.spawn(async move |this, cx| {
            let size = request.await.ok();
            this.update(cx, |this, cx| {
                this.about.playback_cache = size;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn show_saved_repository(&self, window: &mut Window, cx: &mut Context<SettingsView>) {
        let saved = effective_update_repository(&prefs::current(cx).update_repository);
        self.repository
            .update(cx, |input, cx| input.set_value(saved, window, cx));
    }
}

/// What to store for a typed update repository: `None` while it is not a valid
/// `owner/name`, an empty string for Diddy's own (the default).
fn repository_setting(typed: &str) -> Option<String> {
    if !is_valid_update_repository(typed) {
        return None;
    }
    let repository = typed.trim();
    Some(
        if repository.eq_ignore_ascii_case(DEFAULT_UPDATE_REPOSITORY) {
            String::new()
        } else {
            repository.to_owned()
        },
    )
}

/// The text under "Clear Cache & Reload".
const CLEAR_CACHE_TEXT: &str = "Clear this account's cached data and sync again. You'll stay signed in and keep your encryption keys.";

/// The text under "Clear playback cache": what it holds, how big it is, and
/// that it is not the account's.
fn playback_cache_text(size: Option<u64>) -> String {
    let size = match size {
        Some(size) => format!(" It holds {} now.", diddy_core::format_size(size)),
        None => String::new(),
    };
    format!(
        "Audio and video you played are kept on this device so they start at once next time.{size} This cache is shared by all accounts on this device, so clearing it affects every account. It is filled again as you play media."
    )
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
    fn clear_playback_cache(&mut self, cx: &mut Context<Self>) {
        if self.about.clearing_playback {
            return;
        }
        self.about.clearing_playback = true;
        self.about.error = None;
        let request = self.state.read(cx).core().clear_playback_cache();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.about.clearing_playback = false;
                this.about.error = result.err().map(|e| {
                    format!("The playback cache could not be cleared completely: {e:#}").into()
                });
                this.about.refresh_playback_cache(&this.state, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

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
        let releases = kit::pill_icon(cx, "releases", Icon::Heart, "What's New", |_, _, cx| {
            cx.open_url(&releases_url())
        });
        let header = v_flex()
            .items_center()
            .gap(px(8.))
            .pt(px(8.))
            .pb(px(8.))
            .child(crate::theme::img(crate::assets::APP_ICON).size(px(96.)))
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
            .child(div().text_size(fs(14.)).child(TAGLINE))
            .child(h_flex().gap(px(8.)).child(source).child(releases))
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
                            "Theme, message layout, editor, timeline and date settings follow your account to every Diddy device. Zoom and notifications stay per device.",
                        ),
                        s.sync_settings,
                        |v, _, cx| prefs::edit(cx, |s| s.sync_settings = v),
                    ),
                    row(
                        cx,
                        "Welcome guide",
                        Some(crate::views::intro::TITLE.into()),
                        Some(
                            kit::button(
                                cx,
                                "welcome-guide",
                                "Show again",
                                Tone::Secondary,
                                |_, window, cx| {
                                    window.dispatch_action(
                                        Box::new(crate::views::intro::OpenIntro),
                                        cx,
                                    )
                                },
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
                        Some(CLEAR_CACHE_TEXT.into()),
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
                        "Clear playback cache",
                        Some(playback_cache_text(self.about.playback_cache).into()),
                        Some({
                            let clear = pill(
                                cx,
                                "clear-playback-cache",
                                "Clear playback cache",
                                Tone::Secondary,
                                {
                                    let view = view.clone();
                                    move |_, _, cx| {
                                        view.update(cx, |this, cx| this.clear_playback_cache(cx))
                                            .ok();
                                    }
                                },
                            )
                            .h(px(32.))
                            .px(px(16.));
                            if self.about.clearing_playback {
                                clear.opacity(0.5).cursor_default().into_any_element()
                            } else {
                                clear.into_any_element()
                            }
                        }),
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
        let typed = self.about.repository.read(cx).value().to_string();
        let repository_valid = is_valid_update_repository(&typed);
        let is_default =
            repository_valid && typed.trim().eq_ignore_ascii_case(DEFAULT_UPDATE_REPOSITORY);
        let repository_field = h_flex()
            .gap(px(8.))
            .items_center()
            .child(
                h_flex()
                    .w(px(200.))
                    .h(px(32.))
                    .px(px(8.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if repository_valid {
                        theme.secondary_line
                    } else {
                        theme.danger
                    })
                    .bg(theme.secondary)
                    .text_size(fs(13.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.about.repository.clone()),
                    ),
            )
            .child(
                kit::pill(
                    cx,
                    "update-repository-default",
                    "Default",
                    Tone::Secondary,
                    {
                        let view = view.clone();
                        move |_, window, cx| {
                            prefs::edit(cx, |s| s.update_repository = String::new());
                            view.update(cx, |this, cx| {
                                this.about.show_saved_repository(window, cx)
                            })
                            .ok();
                        }
                    },
                )
                .h(px(32.))
                .px(px(16.))
                .when(is_default, |pill| pill.opacity(0.5).cursor_default()),
            )
            .into_any_element();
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
                            "Update channel",
                            Some(
                                channel_description(s.update_channel, env!("CARGO_PKG_VERSION"))
                                    .into(),
                            ),
                            Some(kit::segmented(
                                cx,
                                "update-channel",
                                &CHANNELS.map(channel_label),
                                CHANNELS
                                    .iter()
                                    .position(|channel| *channel == s.update_channel)
                                    .unwrap_or(0),
                                |index, _, cx| {
                                    prefs::edit(cx, |s| s.update_channel = CHANNELS[index])
                                },
                            )),
                        ),
                        row(
                            cx,
                            "Update repository",
                            Some(
                                if repository_valid {
                                    "GitHub owner/name that publishes the releases."
                                } else {
                                    "Use the form owner/name."
                                }
                                .into(),
                            ),
                            Some(repository_field),
                        ),
                    ],
                ),
                hint(
                    cx,
                    "Diddy shows a notice when a newer release exists. Releases of another repository open their page in the browser.",
                ),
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
        if let Some(notice) = self.about.notice.clone() {
            sections.push(hint(cx, notice));
        }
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
        let report_view = view.clone();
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
                    vec![
                        row(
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
                        ),
                        row(
                            cx,
                            "Diagnostic report",
                            Some(
                                "A copy of the current and previous log file without user and room IDs, server names, web addresses and similar details. You see it before it is saved."
                                    .into(),
                            ),
                            Some(
                                pill(
                                    cx,
                                    "save-report",
                                    "Save diagnostic report…",
                                    Tone::Secondary,
                                    {
                                        let view = report_view.clone();
                                        move |_, _, cx| {
                                            view.update(cx, |this, cx| this.open_report(cx)).ok();
                                        }
                                    },
                                )
                                .h(px(32.))
                                .px(px(16.))
                                .into_any_element(),
                            ),
                        ),
                    ],
                ),
                hint(cx, super::diagnostics::HELP),
            ],
        )
    }
}

/// The channels in the order of the selector.
const CHANNELS: [UpdateChannel; 2] = [UpdateChannel::Stable, UpdateChannel::Nightly];

fn channel_label(channel: UpdateChannel) -> &'static str {
    match channel {
        UpdateChannel::Stable => "Stable",
        UpdateChannel::Nightly => "Nightly",
    }
}

/// What the update channel row says: what the channel offers and, on a stable channel while a
/// nightly build is installed, that the nightly stays until a newer stable release.
fn channel_description(channel: UpdateChannel, installed: &str) -> &'static str {
    match channel {
        UpdateChannel::Stable if is_nightly_version(installed) => {
            "Only released versions. This nightly build stays installed until a newer stable release comes out."
        }
        UpdateChannel::Stable => "Only released versions.",
        UpdateChannel::Nightly => {
            "Experimental builds with the newest changes, and released versions. They may have bugs."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_channel_selector_lists_both_channels_with_their_own_wording() {
        assert_eq!(CHANNELS.map(channel_label), ["Stable", "Nightly"]);
        let on_nightly = "0.1.0-nightly9";
        assert!(channel_description(UpdateChannel::Stable, on_nightly).contains("stays installed"));
        assert!(!channel_description(UpdateChannel::Stable, "0.1.0").contains("nightly"));
        assert!(channel_description(UpdateChannel::Nightly, on_nightly).contains("Experimental"));
    }

    #[test]
    fn only_a_valid_repository_is_stored_and_the_default_as_empty() {
        assert_eq!(
            repository_setting("owner/fork").as_deref(),
            Some("owner/fork")
        );
        assert_eq!(
            repository_setting(" owner/fork ").as_deref(),
            Some("owner/fork")
        );
        assert_eq!(repository_setting("DiddyDevs/diddy").as_deref(), Some(""));
        assert_eq!(repository_setting("diddydevs/DIDDY").as_deref(), Some(""));
        assert_eq!(repository_setting("owner"), None);
        assert_eq!(repository_setting("owner/"), None);
        assert_eq!(repository_setting(""), None);
    }

    #[test]
    fn the_playback_cache_text_names_its_size_and_scope() {
        let text = playback_cache_text(Some(1_500_000));
        assert!(text.contains("1.5 MB"), "{text}");
        assert!(text.contains("shared by all accounts on this device"));
        let unknown = playback_cache_text(None);
        assert!(!unknown.contains("holds"), "{unknown}");
        assert!(unknown.contains("shared by all accounts on this device"));
    }

    #[test]
    fn the_clear_cache_text_says_what_stays() {
        assert!(CLEAR_CACHE_TEXT.contains("this account's cached data"));
        assert!(CLEAR_CACHE_TEXT.contains("stay signed in"));
        assert!(CLEAR_CACHE_TEXT.contains("encryption keys"));
    }
}
