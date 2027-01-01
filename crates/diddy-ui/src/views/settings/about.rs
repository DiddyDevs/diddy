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
use super::cells::{Cell, Cells, End, pt};
use super::kit::{
    self, Tone, button, card, disabled_button, error_line, fs, hint, row, section, switch_row,
};
use super::layout::Setting;
use super::rows::Row;
use crate::components::{Alert, Button, InputEvent, TextInput, focus, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::settings as prefs;
use crate::theme::ActiveTheme as _;
use diddy_i18n::{t, t_mark};

use crate::views::auth::TAGLINE;
use crate::views::update_banner;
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
    /// Messages wait to be sent, which clearing the cache would delete.
    unsent_messages: bool,
    /// The account's cache is being cleared.
    clearing_cache: bool,
    /// Why the cache could not be cleared, under its row.
    cache_error: Option<SharedString>,
    /// t!("Check Now") under "Updates".
    update_check: UpdateCheck,
    update_generation: u64,
}

/// Where t!("Check Now") is.
#[derive(Clone, Debug, PartialEq, Eq)]
enum UpdateCheck {
    Idle,
    Checking,
    UpToDate,
    Failed(String),
}

/// The line under t!("Check Now"): the newer release there is, what the last
/// check found, or that a skipped version shows up again with it.
fn update_check_text(check: &UpdateCheck, known: Option<String>, skipped: &str) -> String {
    match check {
        UpdateCheck::Idle | UpdateCheck::UpToDate if known.is_some() => known.unwrap_or_default(),
        UpdateCheck::Idle if !skipped.trim().is_empty() => t!(
            "You skipped Diddy {{version}}. Checking now shows it again.",
            version = skipped.trim().trim_start_matches('v')
        ),
        UpdateCheck::Idle => t!("Look for a newer version right away.").into(),
        UpdateCheck::Checking => t!("Checking…").into(),
        UpdateCheck::UpToDate => t!("Diddy is up to date.").into(),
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
    pub(super) fn is_busy(&self) -> bool {
        self.update_check == UpdateCheck::Checking
    }

    pub fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let repository = cx.new(|cx| TextInput::new(window, cx).bare(true).text_size(13.));
        cx.subscribe_in(
            &repository,
            window,
            |_, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let typed = input.read(cx).value().to_string();
                    if let Some(stored) = repository_setting(&typed)
                        && prefs::get(cx).update_repository != stored
                    {
                        prefs::edit(cx, |s| s.update_repository = stored);
                    }
                    cx.notify();
                }
            },
        )
        .detach();
        let store = prefs::store(cx);
        cx.observe(&store, |this, store, cx| {
            if this
                .about
                .sync_source(store.read(cx).update_source.generation)
            {
                cx.notify();
            }
        })
        .detach();
        let state = Self {
            update_generation: store.read(cx).update_source.generation,
            error: None,
            notice: None,
            report: None,
            copied: None,
            repository,
            playback_cache: None,
            clearing_playback: false,
            playback_error: None,
            confirm_clear_cache: false,
            unsent_messages: false,
            clearing_cache: false,
            cache_error: None,
            update_check: UpdateCheck::Idle,
        };
        state.show_saved_repository(window, cx);
        state
    }

    fn sync_source(&mut self, generation: u64) -> bool {
        if self.update_generation == generation {
            return false;
        }
        self.update_generation = generation;
        self.update_check = UpdateCheck::Idle;
        true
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
        let saved = effective_update_repository(&prefs::get(cx).update_repository);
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

    /// Opens the confirmation, once it is known what would be lost.
    fn ask_clear_cache(&mut self, cx: &mut Context<Self>) {
        let request = self.state.read(cx).core().has_unsent_messages();
        cx.spawn(async move |this, cx| {
            let unsent = request.await;
            this.update(cx, |this, cx| {
                // Not known: better one warning too many.
                this.about.unsent_messages = unsent.unwrap_or(true);
                this.about.confirm_clear_cache = true;
                cx.notify();
            })
            .ok();
        })
        .detach();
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
                .from_below()
                .text(t!(
                    "Diddy deletes this account's cached rooms and messages and syncs again, which can take a while. You stay signed in and keep your encryption keys."
                ))
                .children(self.about.unsent_messages.then(|| {
                    error_line(
                        cx,
                        t!("Messages that have not been sent yet will be deleted too."),
                    )
                }))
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
        let store = prefs::store(cx);
        let source = &store.read(cx).update_source;
        let generation = source.generation;
        self.about.sync_source(generation);
        if self.about.update_check == UpdateCheck::Checking {
            return;
        }
        self.about.update_check = UpdateCheck::Checking;
        let request = self
            .state
            .read(cx)
            .core()
            .check_for_update_now(source.repository.clone(), source.channel);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                let source = &store.read(cx).update_source;
                let accepted = source.accept(generation, result);
                if this.about.sync_source(source.generation) {
                    cx.notify();
                }
                let Some(result) = accepted else {
                    return;
                };
                this.about.update_check = match result {
                    Ok(found) => {
                        this.state.update(cx, |state, cx| {
                            match found {
                                Some(diddy_core::CoreEvent::UpdateAvailable {
                                    version,
                                    notes_url,
                                    asset,
                                }) => state.updates.announce(version, notes_url, asset, "", true),
                                _ => state.updates.up_to_date(),
                            }
                            cx.notify();
                        });
                        // A release is said by the row itself.
                        UpdateCheck::UpToDate
                    }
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut sections = vec![self.about_header(cx)];
        // An app on a phone cannot replace itself.
        if crate::native::native(cx).is_none() {
            sections.push(self.updates_section(cx));
        }
        sections.extend([
            self.diddy_section(window, cx),
            self.storage_section(window, cx),
            self.diagnostics_section(window, cx),
            self.credits_section(window, cx),
        ]);
        if let Some(notice) = self.about.notice.clone() {
            sections.push(hint(cx, notice));
        }
        if let Some(error) = self.about.error.clone() {
            sections.push(error_line(cx, error));
        }
        sections
    }

    /// The app's icon, name and version, with the links to its source and
    /// releases.
    fn about_header(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let source = Button::new("source-code", t!("Source Code"))
            .secondary()
            .before(icon(Icon::Code, px(16.)))
            .on_click(|_, _, cx| cx.open_url(REPO_URL));
        let releases = Button::new("releases", t!("What's New"))
            .secondary()
            .before(icon(Icon::Heart, px(16.)))
            .on_click(|_, _, cx| cx.open_url(&releases_url()));
        h_flex()
            .w_full()
            .flex_wrap()
            .gap(px(16.))
            .child(crate::theme::img(crate::assets::APP_ICON).size(px(64.)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w(fs(220.))
                    .gap(px(2.))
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
                    .child(div().text_size(fs(13.)).child(diddy_i18n::text(TAGLINE))),
            )
            .child(h_flex().gap(px(8.)).child(source).child(releases))
            .into_any_element()
    }

    fn updates_section(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let s = prefs::current(cx);
        let typed = self.about.repository.read(cx).value().to_string();
        let repository_valid = is_valid_update_repository(&typed);
        let is_default =
            repository_valid && typed.trim().eq_ignore_ascii_case(DEFAULT_UPDATE_REPOSITORY);
        let default = if is_default {
            disabled_button("update-repository-default", t!("Default"), Tone::Quiet)
        } else {
            button(
                "update-repository-default",
                t!("Default"),
                Tone::Quiet,
                cx.listener(|this, _, window, cx| {
                    prefs::edit(cx, |s| s.update_repository = String::new());
                    this.about.show_saved_repository(window, cx)
                }),
            )
        };
        let repository_field = h_flex()
            .gap(px(8.))
            .child(
                div()
                    .w(fs(200.))
                    .child(kit::field(cx, self.about.repository.clone())),
            )
            .child(default)
            .into_any_element();
        let check = if self.about.update_check == UpdateCheck::Checking {
            disabled_button("update-check-now", t!("Check Now"), Tone::Secondary)
        } else {
            button(
                "update-check-now",
                t!("Check Now"),
                Tone::Secondary,
                cx.listener(|this, _, _, cx| this.check_for_update_now(cx)),
            )
        };
        let notice = self.state.read(cx).updates.offered(s.update_channel);
        let known = notice.map(|notice| update_banner::status_line(&notice.phase, &notice.version));
        let action = notice.and_then(|notice| {
            update_banner::action_button("update-settings-action", &self.state, notice)
        });
        let latest_controls = h_flex()
            .gap(px(8.))
            .child(check)
            .children(action)
            .into_any_element();
        section(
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
                            t!("Latest version"),
                            Some(
                                update_check_text(
                                    &self.about.update_check,
                                    known,
                                    &s.skipped_update_version,
                                )
                                .into(),
                            ),
                            Some(latest_controls),
                        ),
                        row(
                            cx,
                            t!("Update channel"),
                            Some(
                                channel_description(s.update_channel, env!("CARGO_PKG_VERSION"))
                                    .into(),
                            ),
                            Some(kit::segmented(
                                "update-channel",
                                t!("Update channel"),
                                &CHANNELS.map(channel_label),
                                CHANNELS
                                    .iter()
                                    .position(|channel| *channel == s.update_channel)
                                    .unwrap_or(0),
                                |index, _, cx| {
                                    prefs::edit(cx, |s| s.choose_update_channel(CHANNELS[index]))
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
        )
    }

    pub(super) fn about_row(&self, setting: Setting, cx: &mut Context<Self>) -> Option<Row> {
        let row = Row::new(setting.title());
        Some(match setting {
            Setting::SyncSettings => row
                .note(t!(
                    "Theme, message layout, editor, timeline and date settings follow your account to every Diddy device. Zoom and notifications stay per device."
                ))
                .switch("sync-settings", prefs::get(cx).sync_settings, |v, _, cx| {
                    prefs::edit(cx, |s| s.sync_settings = v)
                }),
            Setting::WelcomeGuide => row
                .note(diddy_i18n::text(crate::views::intro::TITLE))
                .button(
                    "welcome-guide",
                    t!("Show again"),
                    Tone::Secondary,
                    |_, window, cx| {
                        window.dispatch_action(Box::new(crate::views::intro::OpenIntro), cx)
                    },
                )
                .leads(),
            Setting::ClearCache => row
                .note(diddy_i18n::text(CLEAR_CACHE_TEXT))
                .button(
                    "clear-cache",
                    clear_cache_label(self.about.clearing_cache),
                    Tone::CriticalSoft,
                    cx.listener(|this, _, _, cx| this.ask_clear_cache(cx)),
                )
                .busy(self.about.clearing_cache)
                .error(self.about.cache_error.clone()),
            Setting::ClearPlayback => row
                .note(playback_cache_text(self.about.playback_cache))
                .button(
                    "clear-playback-cache",
                    t!("Clear"),
                    Tone::Secondary,
                    cx.listener(|this, _, _, cx| this.clear_playback_cache(cx)),
                )
                .busy(self.about.clearing_playback)
                .error(self.about.playback_error.clone()),
            Setting::Licenses => row
                .note(t!(
                    "Diddy comes with no warranty. It includes third-party software."
                ))
                .button("open-licenses", t!("Open"), Tone::Secondary, |_, _, cx| {
                    crate::licenses::open(cx)
                })
                .leads(),
            Setting::Report => row
                .note(t!(
                    "A copy of the current and previous log file without user and room IDs, server names, web addresses and similar details. You see it before it is saved."
                ))
                .button(
                    "save-report",
                    t!("Save diagnostic report…"),
                    Tone::Secondary,
                    cx.listener(|this, _, _, cx| this.open_report(cx)),
                )
                .action(t!("Save diagnostic report…"))
                .error(self.about.error.clone()),
            _ => return None,
        })
    }

    /// The app at the top of the page about it, on a phone.
    pub(super) fn about_cells(&self, cx: &mut Context<Self>) -> (AnyElement, Cells) {
        let theme = cx.theme();
        let head = v_flex()
            .w_full()
            .items_center()
            .gap(px(4.))
            .pt(px(8.))
            .child(crate::theme::img(crate::assets::APP_ICON).size(px(88.)))
            .child(
                div()
                    .pt(px(8.))
                    .text_size(pt(22.))
                    .line_height(pt(28.))
                    .font_weight(FontWeight::BOLD)
                    .child(t!("Diddy")),
            )
            .child(
                div()
                    .text_size(pt(15.))
                    .line_height(pt(20.))
                    .text_color(theme.muted_foreground)
                    .child(t!(
                        "Version {{version}}",
                        version = env!("CARGO_PKG_VERSION")
                    )),
            )
            .child(
                div()
                    .text_center()
                    .text_size(pt(15.))
                    .line_height(pt(20.))
                    .text_color(theme.muted_foreground)
                    .child(diddy_i18n::text(TAGLINE)),
            )
            .into_any_element();
        let links = Cells::new()
            .cell(
                Cell::new("releases", t!("What's New"))
                    .end(End::Chevron)
                    .on_press(|_, _, cx| cx.open_url(&releases_url())),
            )
            .cell(
                Cell::new("source-code", t!("Source Code"))
                    .end(End::Chevron)
                    .on_press(|_, _, cx| cx.open_url(REPO_URL)),
            );
        (head, links)
    }

    /// Whose work Diddy is built on, on a phone.
    pub(super) fn credits_cells(&self) -> Cells {
        let links = CREDITS
            .iter()
            .flat_map(|credit| credit.parts)
            .enumerate()
            .filter_map(|(index, (text, link))| {
                let link = (*link)?;
                Some(
                    Cell::new(("credit", index), diddy_i18n::text(text))
                        .end(End::Chevron)
                        .on_press(move |_, _, cx| cx.open_url(link)),
                )
            });
        let sentence = |credit: &Credit| {
            credit
                .parts
                .iter()
                .map(|(text, _)| diddy_i18n::text(text))
                .collect::<String>()
        };
        CREDITS.iter().fold(
            Cells::titled(t!("Credits")).cells(links).note(t!(
                "Diddy comes with no warranty. It includes third-party software."
            )),
            |cells, credit| cells.note(sentence(credit)),
        )
    }

    fn diddy_section(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.desktop_rows(&[Setting::SyncSettings, Setting::WelcomeGuide], window, cx);
        section(t!("Diddy"), vec![card(cx, rows)])
    }

    /// Clearing what is cached.
    fn storage_section(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.desktop_rows(&[Setting::ClearCache, Setting::ClearPlayback], window, cx);
        section(t!("Options"), vec![card(cx, rows)])
    }

    fn credits_section(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let credits = v_flex()
            .w_full()
            .px(px(16.))
            .py(px(12.))
            .gap(px(6.))
            .children(CREDITS.iter().enumerate().map(|(i, credit)| {
                h_flex().flex_wrap().text_size(fs(13.)).children(
                    credit
                        .parts
                        .iter()
                        .enumerate()
                        .map(|(j, (text, link))| match link {
                            Some(url) => {
                                let word = div()
                                    .id(("credit", i * 10 + j))
                                    .rounded(crate::theme::radius::SMALL)
                                    .text_color(theme.link)
                                    .cursor_pointer()
                                    .hover(|el| el.underline());
                                focus::control(word, &theme)
                                    .child(diddy_i18n::text(text))
                                    .on_click(move |_, _, cx| cx.open_url(url))
                                    .into_any_element()
                            }
                            None => div().child(diddy_i18n::text(text)).into_any_element(),
                        }),
                )
            }))
            .into_any_element();
        let mut rows = self.desktop_rows(&[Setting::Licenses], window, cx);
        rows.push(credits);
        section(t!("Credits"), vec![card(cx, rows)])
    }
}

impl SettingsView {
    /// "Diagnostics": where the log file is, to attach it to a bug report.
    fn diagnostics_section(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let path = diddy_core::log_file::log_file();
        let shown: SharedString = path.as_ref().map_or_else(
            || t!("Not available").into(),
            |path| path.display().to_string().into(),
        );
        let open = button(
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
        );
        let copy_label = if self.about.copied.is_some() {
            t!("Copied")
        } else {
            t!("Copy Path")
        };
        let copy = match path {
            Some(path) => button(
                "log-copy-path",
                copy_label,
                Tone::Secondary,
                cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(path.display().to_string()));
                    this.about.copied = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(COPIED_FOR).await;
                        this.update(cx, |this, cx| {
                            this.about.copied = None;
                            cx.notify();
                        })
                        .ok();
                    }));
                    cx.notify();
                }),
            ),
            None => disabled_button("log-copy-path", copy_label, Tone::Secondary),
        };
        let log = row(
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
        );
        let mut rows = vec![log];
        if let Some(report) = self.row(Setting::Report, cx) {
            // Its error is at the end of the page here.
            rows.extend(report.error(None).on_desktop(window, cx));
        }
        section(
            t!("Diagnostics"),
            vec![
                card(cx, rows),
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
    fn check_now_says_what_it_found() {
        assert_eq!(
            update_check_text(&UpdateCheck::Idle, None, ""),
            "Look for a newer version right away."
        );
        assert_eq!(
            update_check_text(&UpdateCheck::Idle, None, "v1.6.0"),
            "You skipped Diddy 1.6.0. Checking now shows it again."
        );
        assert_eq!(
            update_check_text(&UpdateCheck::UpToDate, None, "1.6.0"),
            "Diddy is up to date."
        );
        assert_eq!(
            update_check_text(
                &UpdateCheck::UpToDate,
                Some("Diddy 1.6.1 is available.".into()),
                ""
            ),
            "Diddy 1.6.1 is available."
        );
        assert!(
            update_check_text(&UpdateCheck::Failed("offline".into()), None, "")
                .ends_with("offline")
        );
    }

    #[test]
    fn clearing_the_cache_shows_on_its_button() {
        assert_eq!(clear_cache_label(false), "Clear Cache");
        assert_eq!(clear_cache_label(true), "Clearing…");
    }
}
