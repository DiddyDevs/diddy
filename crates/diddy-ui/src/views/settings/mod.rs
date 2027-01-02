mod about;
mod account;
mod appearance;
#[cfg(target_family = "wasm")]
mod browser_alerts;
pub(super) use appearance::welcome_themes;
mod calls;
pub(crate) mod cells;
mod chat;
pub(crate) mod controls;
mod developer;
mod devices;
mod diagnostics;
mod emojis;
pub(crate) mod kit;
mod layout;
mod local_backup;
mod notifications;
mod phone;
mod plugins;
mod privacy;
mod profile;
mod rows;
mod search;
mod search_index;
mod shortcuts;
mod soundboard;
mod stack;

use diddy_core::{CoreEvent, SessionState};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    HighlightStyle, KeyDownEvent, MouseButton, Point, Role, ScrollHandle, StyledText, Window,
    actions, div, point, px,
};

use self::kit::fs;
use self::layout::Screen;
use super::SecurityCenter;
use super::call_devices::DevicePicker;
use super::titlebar;
use crate::components::{
    Button, EmptyState, IconButton, IconButtonSize, InputEvent, TextInput, focus, h_flex, icon,
    kbd, motion, v_flex,
};
use crate::icons::Icon;
use crate::native::FieldKind;
use crate::settings as prefs;
use crate::state::{AppState, StateChange, redraw_on};
use crate::theme::{ActiveTheme as _, font_size, radius};
use diddy_i18n::{t, t_mark};

actions!(
    diddy,
    [
        OpenSettings,
        /// Opens the settings on the profile editor.
        OpenProfileSettings,
        /// Opens the settings on the device list.
        OpenDevicesSettings,
        /// Opens the settings on the keyboard shortcuts.
        OpenShortcuts
    ]
);

pub enum SettingsEvent {
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Appearance,
    Chat,
    Notifications,
    Calls,
    Privacy,
    Profile,
    Account,
    Devices,
    Emojis,
    Plugins,
    Shortcuts,
    Developer,
    About,
}

impl Page {
    pub fn name(self) -> &'static str {
        match self {
            Self::Appearance => t!("Appearance"),
            Self::Chat => t!("Chat"),
            Self::Notifications => t!("Notifications"),
            Self::Calls => t!("Calls & Audio"),
            Self::Privacy => t!("Privacy"),
            Self::Profile => t!("Profile"),
            Self::Account => t!("Account"),
            Self::Devices => t!("Devices"),
            Self::Emojis => t!("Emojis & Stickers"),
            Self::Plugins => t!("Plugins"),
            Self::Shortcuts => t!("Keyboard Shortcuts"),
            Self::Developer => t!("Developer Tools"),
            Self::About => t!("About"),
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Appearance => Icon::Sun,
            Self::Chat => Icon::Message,
            Self::Notifications => Icon::Bell,
            Self::Calls => Icon::Headphone,
            Self::Privacy => Icon::ShieldLock,
            Self::Profile => Icon::User,
            Self::Account => Icon::ShieldUser,
            Self::Devices => Icon::Monitor,
            Self::Emojis => Icon::Smile,
            Self::Plugins => Icon::Category,
            Self::Shortcuts => Icon::Alphabet,
            Self::Developer => Icon::Terminal,
            Self::About => Icon::Info,
        }
    }
}

/// A group of the navigation under an optional small heading.
struct Group {
    label: Option<&'static str>,
    pages: &'static [Page],
}

/// Width of the page list on the left.
pub(super) const SIDEBAR_WIDTH: f32 = 232.;
/// Space between the window's edge and the settings sheet.
pub(super) const SHEET_INSET: f32 = 16.;

const GROUPS: [Group; 4] = [
    Group {
        label: None,
        pages: &[
            Page::Appearance,
            Page::Chat,
            Page::Notifications,
            Page::Calls,
            Page::Privacy,
        ],
    },
    Group {
        label: Some(t_mark!("Account")),
        pages: &[Page::Profile, Page::Account, Page::Devices],
    },
    Group {
        label: Some(t_mark!("Extras")),
        pages: &[Page::Emojis, Page::Plugins],
    },
    Group {
        label: None,
        pages: &[Page::Shortcuts, Page::Developer, Page::About],
    },
];

/// The page the command line calls `name`, as `notifications`.
#[cfg(not(target_family = "wasm"))]
pub(super) fn page_named(name: &str) -> Option<Page> {
    let mut pages = GROUPS.iter().flat_map(|group| group.pages.iter().copied());
    pages.find(|page| format!("{page:?}").eq_ignore_ascii_case(name))
}

pub struct SettingsView {
    pub(super) state: Entity<AppState>,
    pub(super) security: Entity<SecurityCenter>,
    focus: FocusHandle,
    page: Page,
    /// The pages of a phone, which has others than [`Page`].
    phone: phone::PhoneState,
    /// Settings opened from the sign-in screen have no account to query.
    appearance_only: bool,
    search: Entity<TextInput>,
    /// Where the page on screen is scrolled to.
    scroll: ScrollHandle,
    /// The rows of the page, which it scrolls to as the keyboard reaches them.
    rows: kit::Rows,
    /// A search result was opened: scroll to its first marked row.
    jump: bool,
    /// The hotkey the next key press sets.
    pub(super) recording: Option<calls::HotkeyTarget>,
    /// Microphone, speakers and camera of calls.
    pub(super) devices: Entity<DevicePicker>,
    pub(super) notifications: notifications::NotificationsState,
    pub(super) account: account::AccountState,
    pub(super) devices_page: devices::DevicesState,
    pub(super) local_backup: local_backup::LocalBackupState,
    pub(super) developer: developer::DeveloperState,
    pub(super) appearance: appearance::AppearanceState,
    pub(super) chat: chat::ChatState,
    pub(super) about: about::AboutState,
    pub(super) emojis: emojis::EmojisState,
    pub(super) plugins: plugins::PluginsState,
    pub(super) profile: profile::ProfileState,
    pub(super) audience: privacy::AudienceState,
    pub(super) soundboard: soundboard::SoundboardState,
    /// Why the last own file for an app sound could not be used, or the one it
    /// has does not play any more.
    pub(super) sound_errors: std::collections::HashMap<diddy_audio::AppSound, gpui::SharedString>,
}

impl SettingsView {
    pub fn new(
        security: Entity<SecurityCenter>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&prefs::store(cx), |_, _, cx| cx.notify())
            .detach();
        plugins::observe(cx);
        cx.observe(&security, |this, _, cx| {
            if this.page == Page::Devices || this.screen() == Some(&Screen::Encryption) {
                cx.notify();
            }
        })
        .detach();
        // Sounds imported or synced while the page is open.
        cx.observe_global::<crate::audio::Audio>(|_, cx| soundboard::load(cx))
            .detach();
        let state = AppState::global(cx);
        redraw_on(&state, cx, |_, change, _| {
            // The account page lists what is unread in the other accounts.
            matches!(change, StateChange::Profile(_) | StateChange::AccountUnread)
        });
        cx.observe(&state, |this, state, cx| {
            // A session transition invalidates the settings on screen.
            let signed_in = matches!(state.read(cx).session, SessionState::LoggedIn { .. });
            if this.appearance_only == signed_in {
                this.appearance_only = !signed_in;
                this.close(cx);
            }
            cx.notify();
        })
        .detach();
        // The names of the favourite packs may come after the page has opened.
        cx.subscribe(&state, |this, state, event: &CoreEvent, cx| {
            if matches!(event, CoreEvent::StickerPacksChanged) && !this.appearance_only {
                this.emojis.load_favorites(&state, cx);
            }
            if matches!(event, CoreEvent::OwnDevicesChanged) && !this.appearance_only {
                this.devices_page.reload(&state, cx);
            }
        })
        .detach();
        let search = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Search)
                .placeholder(t!("Search"))
                .bare(true)
                .text_size(if crate::state::on_phone(cx) {
                    kit::field_size(cx)
                } else {
                    14.
                })
        });
        cx.subscribe_in(
            &search,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => cx.notify(),
                // A phone has no list with a first row to open.
                InputEvent::PressEnter { .. } if this.state.read(cx).phone => {
                    this.focus.focus(window, cx)
                }
                InputEvent::PressEnter { .. } => {
                    let query = this.search.read(cx).value();
                    if let Some(page) = search::best_result(&this.visible_pages(cx), query) {
                        this.open_result(page, window, cx);
                    }
                }
                _ => {}
            },
        )
        .detach();
        let notifications = notifications::NotificationsState::new(window, cx);
        let account = account::AccountState::new(window, cx);
        let developer = developer::DeveloperState::new(window, cx);
        cx.on_release(|this, cx| {
            this.appearance.drop_images(cx);
            this.profile.drop_images(cx);
        })
        .detach();
        let focus = cx.focus_handle();
        Self {
            appearance_only: !matches!(state.read(cx).session, SessionState::LoggedIn { .. }),
            state,
            security,
            rows: kit::Rows::new(focus.clone()),
            focus,
            page: Page::Appearance,
            phone: phone::PhoneState::default(),
            search,
            scroll: ScrollHandle::new(),
            jump: false,
            recording: None,
            devices: cx.new(DevicePicker::for_settings),
            notifications,
            account,
            devices_page: devices::DevicesState::default(),
            local_backup: local_backup::LocalBackupState::new(window, cx),
            developer,
            appearance: appearance::AppearanceState::new(window, cx),
            chat: chat::ChatState::new(window, cx),
            about: about::AboutState::new(window, cx),
            emojis: emojis::EmojisState::default(),
            plugins: plugins::PluginsState::default(),
            profile: profile::ProfileState::new(window, cx),
            audience: Default::default(),
            soundboard: soundboard::SoundboardState::default(),
            sound_errors: Default::default(),
        }
    }

    /// Called when the settings open, on their first page or on `page`: the
    /// search cleared and the data of the pages up to date.
    pub fn opened(&mut self, page: Option<Page>, window: &mut Window, cx: &mut Context<Self>) {
        self.page = Page::Appearance;
        self.scroll.set_offset(Point::default());
        self.jump = false;
        self.set_recording(None, cx);
        self.about.reset(window, cx);
        self.appearance.reset();
        self.plugins.reset();
        self.profile.reset();
        self.search
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.focus.focus(window, cx);
        self.appearance_only =
            !matches!(self.state.read(cx).session, SessionState::LoggedIn { .. });
        if self.appearance_only {
            self.start_on(Screen::Appearance, window, cx);
            cx.notify();
            return;
        }
        self.devices.update(cx, DevicePicker::refresh);
        self.account.refresh(&self.state, window, cx);
        self.devices_page.refresh(&self.state, cx);
        self.local_backup.reset(window, cx);
        self.notifications.refresh(&self.state, cx);
        self.about.refresh_playback_cache(&self.state, cx);
        self.emojis.refresh(&self.state, cx);
        self.soundboard.refresh(cx);
        #[cfg(not(target_family = "wasm"))]
        self.refresh_terminal(cx);
        if self.state.read(cx).phone {
            // Back from there leads to where one was.
            self.start_on(page.map_or(Screen::Root, layout::screen_of), window, cx);
        } else {
            // In case the window gets narrow.
            self.start_on(Screen::Root, window, cx);
            if let Some(page) = page {
                self.show_page(page, window, cx);
            }
        }
        cx.notify();
    }

    /// Whether something on the pages still runs or is not saved, so that the
    /// closed settings have to stay.
    pub fn is_unfinished(&self, cx: &App) -> bool {
        self.account.is_busy()
            || self.devices_page.is_busy()
            || self.local_backup.is_busy()
            || self.emojis.is_busy()
            || self.notifications.is_busy()
            || self.plugins.is_busy()
            || self.soundboard.is_busy()
            || self.about.is_busy()
            || self.profile.is_unfinished(cx)
    }

    /// Switches to `page` and gives the sheet the keyboard, since the button
    /// that asked for it may be gone with the old page.
    pub fn show_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.read(cx).phone {
            return self.push(layout::screen_of(page), window, cx);
        }
        self.focus.focus(window, cx);
        self.switch_page(page, window, cx);
    }

    /// Switches to `page`, loading what it needs.
    fn switch_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if self.page == Page::Devices && page != self.page {
            self.security
                .update(cx, |security, cx| security.leave_inline_recovery(cx));
        }
        self.page = page;
        self.scroll.set_offset(Point::default());
        self.jump = false;
        if page == Page::Profile {
            self.refresh_profile(window, cx);
        }
        if page == Page::Calls {
            self.check_own_sounds(cx);
        }
        if page == Page::Devices {
            self.devices_page.reload(&self.state, cx);
        }
        cx.notify();
    }

    /// A handler for `kit::segmented` that runs `change` on this view.
    pub(super) fn index_handler(
        cx: &mut Context<Self>,
        change: impl Fn(&mut Self, usize, &mut Context<Self>) + 'static,
    ) -> impl Fn(usize, &mut Window, &mut App) + 'static {
        let view = cx.weak_entity();
        move |index, _, cx| {
            view.update(cx, |this, cx| change(this, index, cx)).ok();
        }
    }

    fn visible_pages(&self, cx: &App) -> Vec<Page> {
        let query = self.search.read(cx).value();
        GROUPS
            .iter()
            .flat_map(|group| group.pages.iter().copied())
            .filter(|page| search::page_matches(*page, query))
            .collect()
    }

    /// The back button of a phone.
    pub fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.read(cx).phone {
            self.leave_page(window, cx);
        } else {
            self.close(cx);
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.security
            .update(cx, |security, cx| security.leave_inline_recovery(cx));
        cx.emit(SettingsEvent::Close);
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if self.record_hotkey(key, &event.keystroke.modifiers, cx) {
            cx.stop_propagation();
            return;
        }
        let modified = event.keystroke.modifiers.control
            || event.keystroke.modifiers.platform
            || event.keystroke.modifiers.alt;
        match key {
            // The dialogs close before the settings do.
            "escape" if self.about.report.is_some() => self.close_report(cx),
            "escape" if self.about.confirm_clear_cache => self.close_clear_cache(cx),
            "escape"
                if self
                    .security
                    .update(cx, |security, cx| security.cancel_logout(cx)) => {}
            // Another dialog of the security centre has the key itself; one
            // that reaches the sheet must not close it under the dialog.
            "escape" if self.security.read(cx).has_dialog() => {}
            "escape" if self.page == Page::Calls && self.soundboard.cancel_edit() => cx.notify(),
            // In the search field the first Escape clears it.
            "escape"
                if self.search.focus_handle(cx).is_focused(window)
                    && !self.search.read(cx).value().is_empty() =>
            {
                self.clear_search(window, cx)
            }
            // The next one leaves a field, and the one after closes.
            "escape" if !self.focus.is_focused(window) => self.focus.focus(window, cx),
            "escape" => self.go_back(window, cx),
            // "/" jumps to the search field, unless something else is being typed in.
            "/" if !self.appearance_only && !modified && self.focus.is_focused(window) => {
                self.search.focus_handle(cx).focus(window, cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    /// Opens a page picked from the search results, at what was found.
    fn open_result(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value().to_owned();
        let searching = !query.trim().is_empty();
        // A row of the page list picked with the keyboard keeps it, so that
        // Tab goes on from there.
        if window.last_input_was_keyboard() && !self.search.focus_handle(cx).is_focused(window) {
            self.switch_page(page, window, cx);
        } else {
            self.show_page(page, window, cx);
        }
        if page == Page::Profile && searching {
            self.show_profile_tab_with(&query, cx);
        }
        self.jump = searching;
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let query = self.search.read(cx).value().to_owned();

        let end = if query.is_empty() {
            kbd("/", &theme).into_any_element()
        } else {
            IconButton::new("settings-search-clear", Icon::Cross, t!("Clear"))
                .size(IconButtonSize::Small)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.clear_search(window, cx);
                    this.search.focus_handle(cx).focus(window, cx);
                }))
                .into_any_element()
        };
        let content = h_flex()
            .w_full()
            .gap(px(8.))
            .child(icon(Icon::Search, px(16.)).color(theme.muted_foreground))
            .child(div().flex_1().min_w_0().child(self.search.clone()))
            .child(end);
        let search_field = kit::field_with(cx, self.search.clone(), content);

        let mut list = v_flex().gap(px(16.)).px(px(8.)).pt(px(4.)).pb(px(16.));
        let mut any = false;
        for group in &GROUPS {
            let pages: Vec<Page> = group
                .pages
                .iter()
                .copied()
                .filter(|page| search::page_matches(*page, &query))
                .collect();
            if pages.is_empty() {
                continue;
            }
            any = true;
            list = list.child(
                v_flex()
                    .gap(px(2.))
                    .children(group.label.map(|label| {
                        div()
                            .px(px(10.))
                            .pb(px(2.))
                            .text_size(fs(11.))
                            .line_height(fs(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .child(diddy_i18n::text(label))
                    }))
                    .child({
                        let rows = pages
                            .into_iter()
                            .map(|page| self.nav_row(page, &query, cx))
                            .collect();
                        kit::nav_group(cx, rows)
                    }),
            );
        }
        if !any {
            list = list.child(
                EmptyState::new(Icon::Search, t!("No Results"))
                    .compact()
                    .text(t!("Nothing matches “{{query}}”.", query = query.trim()))
                    .action(
                        Button::new("settings-search-reset", t!("Clear"))
                            .secondary()
                            .on_click({
                                let view = cx.weak_entity();
                                move |_, window, cx| {
                                    view.update(cx, |this, cx| this.clear_search(window, cx))
                                        .ok();
                                }
                            }),
                    ),
            );
        }

        let log_out = focus::control(
            h_flex()
                .id("settings-logout")
                .min_h(fs(32.))
                .px(px(10.))
                .gap(px(10.))
                .rounded(radius::ROW)
                .cursor_pointer()
                .text_color(theme.danger)
                .text_size(fs(font_size::BODY))
                .font_weight(FontWeight::MEDIUM),
            &theme,
        )
        .hover(|el| el.bg(theme.danger.opacity(0.12)))
        .active(|el| el.bg(theme.danger.opacity(0.18)))
        .child(icon(Icon::Power, px(16.)))
        .child(t!("Log Out"))
        .on_click(cx.listener(|this, _, _, cx| {
            this.security
                .update(cx, |security, cx| security.request_logout(cx));
        }));

        v_flex()
            .w(px(SIDEBAR_WIDTH))
            .h_full()
            .flex_none()
            .bg(theme.window)
            // Leftmost child of the sheet: its fill must follow the sheet's corners.
            .rounded_l(radius::SHEET_INNER)
            .border_r_1()
            .border_color(theme.border)
            .child(div().flex_none().px(px(8.)).py(px(12.)).child(search_field))
            .child(
                div()
                    .id("settings-nav")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(list),
            )
            .child(
                div()
                    .flex_none()
                    .p(px(8.))
                    .border_t_1()
                    .border_color(theme.border)
                    .child(log_out),
            )
            .into_any_element()
    }

    fn nav_row(&self, page: Page, query: &str, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let selected = self.page == page;
        let found = search::matching_titles(page, query);
        let mark = HighlightStyle {
            color: Some(theme.primary),
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        };
        let marked = |text: &'static str| {
            let ranges = search::match_ranges(text, query);
            StyledText::new(text).with_highlights(ranges.into_iter().map(|range| (range, mark)))
        };
        kit::nav_row(
            ("settings-nav-row", page as usize),
            page.name(),
            page.icon(),
            selected,
            cx,
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(1.))
                .child(
                    div()
                        .text_size(fs(font_size::BODY))
                        .line_height(fs(18.))
                        .child(marked(page.name())),
                )
                .children(found.into_iter().map(|title| {
                    div()
                        .text_size(fs(font_size::CAPTION))
                        .line_height(fs(16.))
                        .text_color(theme.muted_foreground)
                        .child(marked(title))
                })),
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_result(page, window, cx);
        }))
        .into_any_element()
    }

    /// Scrolls the first row or heading the search marked near the top, once it is drawn.
    fn jump_to_match(&self, window: &mut Window, cx: &mut Context<Self>) {
        cx.on_next_frame(window, |this, _, cx| {
            if !std::mem::take(&mut this.jump) {
                return;
            }
            if let Some(top) = kit::match_top() {
                let offset = this.scroll.offset();
                let y = jump_offset(
                    offset.y.into(),
                    top,
                    this.scroll.bounds().top().into(),
                    this.scroll.max_offset().y.into(),
                );
                this.scroll.set_offset(point(offset.x, px(y)));
                cx.notify();
            }
        });
    }

    /// Brings the row with the focused control on screen after the keyboard moved the focus
    /// to it.
    fn follow_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        // A jump to a search result wins.
        if !self.rows.keyboard_moved(window, cx) || self.jump {
            return;
        }
        // The rows are where they are once this frame is drawn.
        cx.on_next_frame(window, |this, window, cx| {
            if this.rows.reveal(&this.scroll, window, cx) {
                cx.notify();
            }
        });
    }

    fn page_body(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Vec<AnyElement>, Vec<AnyElement>) {
        match self.page {
            Page::Appearance => (self.appearance_page(window, cx), vec![]),
            Page::Chat => (self.chat_page(window, cx), vec![]),
            Page::Notifications => (self.notifications_page(window, cx), vec![]),
            Page::Calls => (self.calls_page(window, cx), vec![]),
            Page::Privacy => (self.privacy_page(window, cx), vec![]),
            Page::Profile => (self.profile_page(None, window, cx), self.profile_header(cx)),
            Page::Account => (self.account_page(window, cx), vec![]),
            Page::Devices => (self.devices_page(window, cx), vec![]),
            Page::Emojis => (self.emojis_page(cx), vec![]),
            Page::Plugins => (self.plugins_page(window, cx), vec![]),
            Page::Shortcuts => (self.shortcuts_page(cx), vec![]),
            Page::Developer => (self.developer_page(window, cx), vec![]),
            Page::About => (self.about_page(window, cx), vec![]),
        }
    }
}

impl EventEmitter<SettingsEvent> for SettingsView {}

impl Focusable for SettingsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::media_budget::begin(cx);
        let theme = cx.theme().clone();
        if self.state.read(cx).phone {
            return self.on_phone(window, cx);
        }
        let query = self.search.read(cx).value().to_owned();
        kit::set_search(&query);
        // The profile page scrolls by itself.
        let (sections, actions) = if self.page == Page::Profile {
            self.page_body(window, cx)
        } else {
            let rows = self.rows.clone();
            kit::follow(&rows, || self.page_body(window, cx))
        };
        kit::set_search("");
        self.follow_focus(window, cx);
        if self.jump {
            self.jump_to_match(window, cx);
        }

        let page = self.page_column(sections);
        let list = !self.appearance_only;
        let header = kit::sheet_header(
            cx,
            self.page.name(),
            actions,
            cx.listener(|this, _, _, cx| this.close(cx)),
        );
        let panel = h_flex()
            .size_full()
            .items_start()
            .overflow_hidden()
            .rounded(radius::SHEET)
            .border_1()
            .border_color(theme.card_line)
            .bg(theme.background)
            .text_color(theme.foreground)
            .shadow(theme.shadow_3())
            .occlude()
            .id("settings-panel")
            .role(Role::Dialog)
            .aria_label(t!("Settings"))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(list, |el| el.child(self.sidebar(cx)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(header)
                    .child(page),
            );
        // While a key is recorded, Tab is a key like any other.
        let panel = if self.recording.is_none() {
            focus::trap(panel, &self.focus)
        } else {
            panel
        };
        let inset = SHEET_INSET;
        let sheet = div()
            .absolute()
            .top(px(titlebar::top_below_row(inset)))
            .left(px(inset))
            .right(px(inset))
            .bottom(px(inset))
            .child(motion::appear(
                panel,
                "settings-appears",
                motion::CALM,
                motion::From::Below,
            ));

        div()
            .id("settings")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close(cx)),
            )
            .child(super::phone::dim(gpui::black().opacity(if theme.dark {
                0.6
            } else {
                0.4
            })))
            // The top strip drags the window on macOS. Occluding it keeps a press
            // there from reaching the backdrop, which closes the sheet.
            .children(titlebar::row(None, cx).map(|row| row.absolute().top_0().left_0().occlude()))
            .child(sheet)
            // Dialogs of the security centre (verification, recovery) opened from the pages.
            .when(!self.appearance_only, |el| el.child(self.security.clone()))
            .children(self.report_dialog(cx))
            .children(self.clear_cache_dialog(cx))
            .into_any_element()
    }
}

impl SettingsView {
    /// The page on screen, scrolling unless it does so itself.
    fn page_column(&self, sections: Vec<AnyElement>) -> gpui::Stateful<gpui::Div> {
        let id = ("settings-page", self.page as usize);
        if self.page == Page::Profile {
            return div()
                .id(id)
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .children(sections);
        }
        let column = v_flex()
            .gap(px(24.))
            .pt(px(24.))
            .pb(px(64.) + super::phone::home_indicator())
            .children(sections);
        div()
            .id(id)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(kit::centered(column))
    }
}

/// Where to scroll (an offset of zero or less) so that the row now at
/// `row_top` comes to lie just below `page_top`.
fn jump_offset(offset: f32, row_top: f32, page_top: f32, max: f32) -> f32 {
    const ABOVE: f32 = 48.;
    (offset - (row_top - page_top - ABOVE)).clamp(-max.max(0.), 0.)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_found_row_scrolls_near_the_top_but_not_past_the_ends() {
        // 500 px below the top of the page, 400 px of it above the fold.
        assert_eq!(jump_offset(0., 600., 100., 1000.), -452.);
        // Already scrolled: the row moves from where it is.
        assert_eq!(jump_offset(-300., 200., 100., 1000.), -352.);
        // A row near the start needs no scrolling.
        assert_eq!(jump_offset(0., 120., 100., 1000.), 0.);
        // The page ends before the row could reach the top.
        assert_eq!(jump_offset(0., 600., 100., 200.), -200.);
        assert_eq!(jump_offset(0., 600., 100., 0.), 0.);
    }
}
