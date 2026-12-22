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
use crate::components::{Alert, Button, InputEvent, TextInput, h_flex, v_flex};
use crate::icons::Icon;
use crate::settings as prefs;
use crate::theme::ActiveTheme as _;
use diddy_i18n::{t, t_mark};

use crate::views::auth::TAGLINE;
use crate::views::welcome::{REPO_URL, releases_url};

pub struct AboutState {
    pub(super) error: Option<SharedString>,
    /// What was done, shown under the page (where a report was saved).
    pub(super) notice: Option<SharedString>,
    /// The "Save diagnostic report" dialog, while it is open.
    pub(super) report: Option<super::diagnostics::ReportDialog>,
    /// t!("Copy Path") reads t!("Copied") until this task ends.
    copied: Option<Task<()>>,
    /// The update repository as typed; a valid one is saved at once.
    repository: Entity<TextInput>,
    /// Bytes in the playback cache, once counted.
    playback_cache: Option<u64>,
    /// The playback cache is being deleted.
    clearing_playback: bool,
    /// Why the playback cache could not be cleared, under its row.
    playback_error: Option<SharedString>,
    /// "Clear Cache & Reload" asks before it deletes anything.
    pub(super) confirm_clear_cache: bool,
    /// The account's cache is being cleared.
    clearing_cache: bool,
    /// Why the cache could not be cleared, under its row.
    cache_error: Option<SharedString>,
    /// t!("Check Now") under "Updates".
    update_check: UpdateCheck,
}

/// Where t!("Check Now") is.
#[derive(Clone, Debug, PartialEq, Eq)]
enum UpdateCheck {
    Idle,
    Checking,
    UpToDate,
    Found(String),
    Failed(String),
}

/// The line under t!("Check Now"): what the last check found, or that a skipped
/// version shows up again with it.
fn update_check_text(check: &UpdateCheck, skipped: &str) -> String {
    match check {
        UpdateCheck::Idle if !skipped.trim().is_empty() => t!(
            "You skipped Diddy {{version}}. Checking now shows it again.",
            version = skipped.trim().trim_start_matches('v')
        ),
        UpdateCheck::Idle => t!("Look for a newer version right away.").into(),
        UpdateCheck::Checking => t!("Checking…").into(),
        UpdateCheck::UpToDate => t!("Diddy is up to date.").into(),
        UpdateCheck::Found(version) => t!("Diddy {{version}} is available.", version = version),
        UpdateCheck::Failed(error) => t!("Could not check for updates. {{error}}", error = error),
    }
}

/// The label of the "Clear Cache & Reload" button.
fn clear_cache_label(clearing: bool) -> &'static str {
    if clearing {
        t!("Clearing…")
    } else {
        t!("Clear Cache")
    }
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
            playback_error: None,
            confirm_clear_cache: false,
            clearing_cache: false,
            cache_error: None,
            update_check: UpdateCheck::Idle,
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
        self.playback_error = None;
        self.confirm_clear_cache = false;
        self.cache_error = None;
        if self.update_check != UpdateCheck::Checking {
            self.update_check = UpdateCheck::Idle;
        }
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

/// An error under the row that caused it, or nothing.
fn inline_error(cx: &gpui::App, error: Option<SharedString>) -> Option<AnyElement> {
    error.map(|error| {
        div()
            .px(px(16.))
            .py(px(10.))
            .child(error_line(cx, error))
            .into_any_element()
    })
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
const CLEAR_CACHE_TEXT: &str = t_mark!(
    "Clear this account's cached data and sync again. You'll stay signed in and keep your encryption keys."
);

/// The text under "Clear playback cache": what it holds, how big it is, and
/// that it is not the account's.
fn playback_cache_text(size: Option<u64>) -> String {
    match size {
        Some(size) => {
            let size = diddy_core::format_size(size);
            t!(
                "Audio and video you played are kept on this device so they start at once next time. It holds {{size}} now. This cache is shared by all accounts on this device, so clearing it affects every account. It is filled again as you play media.",
                size = size
            )
        }
        None => t!(
            "Audio and video you played are kept on this device so they start at once next time. This cache is shared by all accounts on this device, so clearing it affects every account. It is filled again as you play media."
        )
        .to_owned(),
    }
}

const COPIED_FOR: Duration = Duration::from_millis(1500);

/// A credit line with its links: text before, then `(label, url)` pairs.
struct Credit {
    parts: &'static [(&'static str, Option<&'static str>)],
}

const CREDITS: [Credit; 1] = [Credit {
    parts: &[
        (t_mark!("The "), None),
        (
            "matrix-rust-sdk",
            Some("https://github.com/matrix-org/matrix-rust-sdk"),
        ),
        (t_mark!(" is © "), None),
        (
            diddy_i18n::t_mark!("The Matrix.org Foundation C.I.C"),
            Some("https://matrix.org"),
        ),
        (t_mark!(" used under the terms of "), None),
        (
            diddy_i18n::t_mark!("Apache 2.0"),
            Some("https://www.apache.org/licenses/LICENSE-2.0"),
        ),
        (t_mark!("."), None),
    ],
}];

impl SettingsView {
    fn clear_playback_cache(&mut self, cx: &mut Context<Self>) {
        if self.about.clearing_playback {
            return;
        }
        self.about.clearing_playback = true;
        self.about.playback_error = None;
        let request = self.state.read(cx).core().clear_playback_cache();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.about.clearing_playback = false;
                this.about.playback_error = result.err().map(|e| {
                    t!(
                        "The playback cache could not be cleared completely: {{error}}",
                        error = format!("{e:#}")
                    )
                    .into()
                });
                this.about.refresh_playback_cache(&this.state, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Clears the account's cache once "Clear Cache & Reload" is confirmed.
    fn clear_cache(&mut self, cx: &mut Context<Self>) {
        self.about.confirm_clear_cache = false;
        if self.about.clearing_cache {
            return;
        }
        self.about.clearing_cache = true;
        self.about.cache_error = None;
        let request = self.state.read(cx).core().clear_cache();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.about.clearing_cache = false;
                this.about.cache_error = result.err().map(|e| {
                    t!(
                        "The cache could not be cleared: {{error}}",
                        error = format!("{e:#}")
                    )
                    .into()
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn close_clear_cache(&mut self, cx: &mut Context<Self>) {
        self.about.confirm_clear_cache = false;
        cx.notify();
    }

    /// The confirmation of t!("Clear Cache & Reload"), over the settings.
    pub(super) fn clear_cache_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.about.confirm_clear_cache {
            return None;
        }
        Some(
            Alert::new("clear-cache-confirm", t!("Clear Cache & Reload?"))
                .text(t!(
                    "Diddy deletes this account's cached rooms and messages and syncs again, which can take a while. You stay signed in and keep your encryption keys."
                ))
                .button(
                    Button::new("clear-cache-confirm-button", t!("Clear Cache"))
                        .danger()
                        .on_click(cx.listener(|this, _, _, cx| this.clear_cache(cx))),
                )
                .button(
                    Button::new("clear-cache-cancel", t!("Cancel"))
                        .secondary()
                        .on_click(cx.listener(|this, _, _, cx| this.close_clear_cache(cx))),
                )
                .into_any_element(),
        )
    }

    /// Looks for a newer release now, also a skipped one.
    fn check_for_update_now(&mut self, cx: &mut Context<Self>) {
        if self.about.update_check == UpdateCheck::Checking {
            return;
        }
        self.about.update_check = UpdateCheck::Checking;
        let request = self.state.read(cx).core().check_for_update_now();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.about.update_check = match result {
                    Ok(Some(diddy_core::CoreEvent::UpdateAvailable {
                        version,
                        notes_url,
                        asset,
                    })) => {
                        let found = UpdateCheck::Found(version.clone());
                        this.state.update(cx, |state, cx| {
                            state.updates.announce(version, notes_url, asset, "", true);
                            cx.notify();
                        });
                        found
                    }
                    Ok(_) => UpdateCheck::UpToDate,
                    Err(error) => UpdateCheck::Failed(format!("{error:#}")),
                };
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

        let source = kit::pill_icon(
            cx,
            "source-code",
            Icon::Code,
            t!("Source Code"),
            |_, _, cx| cx.open_url(REPO_URL),
        );
        let releases = kit::pill_icon(cx, "releases", Icon::Heart, t!("What's New"), |_, _, cx| {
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
                    .child(t!("Diddy")),
            )
            .child(
                div()
                    .text_size(fs(12.))
                    .text_color(theme.muted_foreground)
                    .child(t!(
                        "Version {{version}}",
                        version = env!("CARGO_PKG_VERSION")
                    )),
            )
            .child(div().text_size(fs(14.)).child(diddy_i18n::text(TAGLINE)))
            .child(h_flex().gap(px(8.)).child(source).child(releases))
            .into_any_element();

        let view = cx.weak_entity();
        let diddy = section(
            t!("Diddy"),
            vec![card(
                cx,
                vec![
                    switch_row(
                        cx,
                        "sync-settings",
                        t!("Sync settings between devices"),
                        Some(t!(
                            "Theme, message layout, editor, timeline and date settings follow your account to every Diddy device. Zoom and notifications stay per device."
                        )),
                        s.sync_settings,
                        |v, _, cx| prefs::edit(cx, |s| s.sync_settings = v),
                    ),
                    row(
                        cx,
                        t!("Welcome guide"),
                        Some(diddy_i18n::text(crate::views::intro::TITLE).into()),
                        Some(
                            kit::button(
                                cx,
                                "welcome-guide",
                                t!("Show again"),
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
        let options =
            section(
                t!("Options"),
                vec![card(
                cx,
                [
                    Some(row(
                        cx,
                        t!("Clear Cache & Reload"),
                        Some(diddy_i18n::text(CLEAR_CACHE_TEXT).into()),
                        Some({
                            let clearing = self.about.clearing_cache;
                            let clear = pill(
                                cx,
                                "clear-cache",
                                clear_cache_label(clearing),
                                Tone::Secondary,
                                {
                                    let view = view.clone();
                                    move |_, _, cx| {
                                        view.update(cx, |this, cx| {
                                            if !this.about.clearing_cache {
                                                this.about.confirm_clear_cache = true;
                                                cx.notify();
                                            }
                                        })
                                        .ok();
                                    }
                                },
                            )
                            .h(px(32.))
                            .px(px(16.));
                            if clearing {
                                clear.opacity(0.5).cursor_default().into_any_element()
                            } else {
                                clear.into_any_element()
                            }
                        }),
                    )),
                    inline_error(cx, self.about.cache_error.clone()),
                    Some(row(
                        cx,
                        t!("Clear playback cache"),
                        Some(playback_cache_text(self.about.playback_cache).into()),
                        Some({
                            let clear = pill(
                                cx,
                                "clear-playback-cache",
                                t!("Clear playback cache"),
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
                    )),
                    inline_error(cx, self.about.playback_error.clone()),
                    Some(row(
                        cx,
                        t!("Open-source licenses"),
                        Some(
                            t!("Diddy comes with no warranty. It includes third-party software.")
                                .into(),
                        ),
                        Some(
                            pill(cx, "open-licenses", t!("Open"), Tone::Secondary, |_, _, cx| {
                                crate::licenses::open(cx)
                            })
                            .h(px(32.))
                            .px(px(16.))
                            .into_any_element(),
                        ),
                    )),
                ]
                .into_iter()
                .flatten()
                .collect(),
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
                    t!("Default"),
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
            t!("Updates"),
            vec![
                card(
                    cx,
                    vec![
                        switch_row(
                            cx,
                            "check-updates",
                            t!("Check for updates"),
                            Some(t!("Look for a newer version while Diddy runs.")),
                            s.check_updates_at_start,
                            |v, _, cx| prefs::edit(cx, |s| s.check_updates_at_start = v),
                        ),
                        row(
                            cx,
                            t!("Check Now"),
                            Some(
                                update_check_text(
                                    &self.about.update_check,
                                    &s.skipped_update_version,
                                )
                                .into(),
                            ),
                            Some({
                                let checking = self.about.update_check == UpdateCheck::Checking;
                                let check = pill(
                                    cx,
                                    "update-check-now",
                                    t!("Check Now"),
                                    Tone::Secondary,
                                    {
                                        let view = view.clone();
                                        move |_, _, cx| {
                                            view.update(cx, |this, cx| {
                                                this.check_for_update_now(cx)
                                            })
                                            .ok();
                                        }
                                    },
                                )
                                .h(px(32.))
                                .px(px(16.));
                                if checking {
                                    check.opacity(0.5).cursor_default().into_any_element()
                                } else {
                                    check.into_any_element()
                                }
                            }),
                        ),
                        row(
                            cx,
                            t!("Update channel"),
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
                            t!("Update repository"),
                            Some(
                                if repository_valid {
                                    t!("GitHub owner/name that publishes the releases.")
                                } else {
                                    t!("Use the form owner/name.")
                                }
                                .into(),
                            ),
                            Some(repository_field),
                        ),
                    ],
                ),
                hint(
                    cx,
                    t!(
                        "Diddy shows a notice when a newer release exists. Releases of another repository open their page in the browser."
                    ),
                ),
            ],
        );
        let diagnostics = self.diagnostics_section(cx);
        let credits = section(
            t!("Credits"),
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
                                                .child(diddy_i18n::text(text))
                                                .on_click(move |_, _, cx| cx.open_url(url))
                                                .into_any_element(),
                                            None => div()
                                                .child(diddy_i18n::text(text))
                                                .into_any_element(),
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
            || t!("Not available").into(),
            |path| path.display().to_string().into(),
        );
        let view = cx.weak_entity();
        let report_view = view.clone();
        let open = pill(
            cx,
            "log-open-folder",
            t!("Open Folder"),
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
            t!("Copied")
        } else {
            t!("Copy Path")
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
            t!("Diagnostics"),
            vec![
                card(
                    cx,
                    vec![
                        row(
                            cx,
                            t!("Log file"),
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
                            t!("Diagnostic report"),
                            Some(
                                t!(
                                "A copy of the current and previous log file without user and room IDs, server names, web addresses and similar details. You see it before it is saved.")
                                    .into(),
                            ),
                            Some(
                                pill(
                                    cx,
                                    "save-report",
                                    t!("Save diagnostic report…"),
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
                hint(cx, diddy_i18n::text(super::diagnostics::HELP)),
            ],
        )
    }
}

/// The channels in the order of the selector.
const CHANNELS: [UpdateChannel; 2] = [UpdateChannel::Stable, UpdateChannel::Nightly];

fn channel_label(channel: UpdateChannel) -> &'static str {
    match channel {
        UpdateChannel::Stable => t!("Stable"),
        UpdateChannel::Nightly => t!("Nightly"),
    }
}

/// What the update channel row says: what the channel offers and, on a stable channel while a
/// nightly build is installed, that the nightly stays until a newer stable release.
fn channel_description(channel: UpdateChannel, installed: &str) -> &'static str {
    match channel {
        UpdateChannel::Stable if is_nightly_version(installed) => {
            t!(
                "Only released versions. This nightly build stays installed until a newer stable release comes out."
            )
        }
        UpdateChannel::Stable => t!("Only released versions."),
        UpdateChannel::Nightly => {
            t!(
                "Experimental builds with the newest changes, and released versions. They may have bugs."
            )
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

    #[test]
    fn check_now_says_what_it_found() {
        assert_eq!(
            update_check_text(&UpdateCheck::Idle, ""),
            "Look for a newer version right away."
        );
        assert_eq!(
            update_check_text(&UpdateCheck::Idle, "v1.6.0"),
            "You skipped Diddy 1.6.0. Checking now shows it again."
        );
        assert_eq!(
            update_check_text(&UpdateCheck::UpToDate, "1.6.0"),
            "Diddy is up to date."
        );
        assert_eq!(
            update_check_text(&UpdateCheck::Found("1.6.1".into()), ""),
            "Diddy 1.6.1 is available."
        );
        assert!(update_check_text(&UpdateCheck::Failed("offline".into()), "").ends_with("offline"));
    }

    #[test]
    fn clearing_the_cache_shows_on_its_button() {
        assert_eq!(clear_cache_label(false), "Clear Cache");
        assert_eq!(clear_cache_label(true), "Clearing…");
    }
}
