//! Settings, shown as a modal over the main window (see `DiddyRoot`), laid
//! out like the previous client's settings window: a navigation column with
//! a search field, grouped page links and "Logout", and the page on the right
//! under a breadcrumb header. An overlay instead of a second window keeps one
//! window to theme and to close.

mod about;
mod account;
mod appearance;
mod calls;
mod chat;
mod developer;
mod devices;
mod emojis;
pub(crate) mod kit;
mod local_backup;
mod notifications;
mod plugins;
mod profile;
mod search;
mod search_index;
mod soundboard;

use diddy_core::SessionState;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    KeyDownEvent, MouseButton, Window, actions, div, px,
};

use self::kit::{Tone, button, fs};
use super::SecurityCenter;
use super::call_devices::DevicePicker;
use crate::components::{InputEvent, Modal, TextInput, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::settings as prefs;
use crate::state::AppState;
use crate::theme::ActiveTheme as _;

actions!(
    diddy,
    [
        OpenSettings,
        /// Opens the settings on the profile editor.
        OpenProfileSettings,
        /// Opens the settings on the device list.
        OpenDevicesSettings
    ]
);

pub enum SettingsEvent {
    Close,
}

/// The pages of the navigation, in the order of the previous client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Appearance,
    Chat,
    Notifications,
    Calls,
    Profile,
    Account,
    Devices,
    Emojis,
    Plugins,
    Developer,
    About,
}

impl Page {
    pub fn name(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Chat => "Chat",
            Self::Notifications => "Notifications",
            Self::Calls => "Calls & Audio",
            Self::Profile => "Profile",
            Self::Account => "Account",
            Self::Devices => "Devices",
            Self::Emojis => "Emojis & Stickers",
            Self::Plugins => "Plugins",
            Self::Developer => "Developer Tools",
            Self::About => "About",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Appearance => Icon::Sun,
            Self::Chat => Icon::Message,
            Self::Notifications => Icon::Bell,
            Self::Calls => Icon::Headphone,
            Self::Profile => Icon::User,
            Self::Account => Icon::ShieldUser,
            Self::Devices => Icon::Monitor,
            Self::Emojis => Icon::Smile,
            Self::Plugins => Icon::Category,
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

const GROUPS: [Group; 4] = [
    Group {
        label: None,
        pages: &[
            Page::Appearance,
            Page::Chat,
            Page::Notifications,
            Page::Calls,
        ],
    },
    Group {
        label: Some("Account"),
        pages: &[Page::Profile, Page::Account, Page::Devices],
    },
    Group {
        label: Some("Extras"),
        pages: &[Page::Emojis, Page::Plugins],
    },
    Group {
        label: None,
        pages: &[Page::Developer, Page::About],
    },
];

pub struct SettingsView {
    pub(super) state: Entity<AppState>,
    pub(super) security: Entity<SecurityCenter>,
    focus: FocusHandle,
    page: Page,
    search: Entity<TextInput>,
    confirm_logout: bool,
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
    pub(super) soundboard: soundboard::SoundboardState,
    /// Why the last own file for an app sound could not be used.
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
        let state = AppState::global(cx);
        cx.observe(&state, |this, state, cx| {
            // Signed out or expired: nothing of this window applies any more.
            if !matches!(state.read(cx).session, SessionState::LoggedIn { .. }) {
                this.close(cx);
            }
            cx.notify();
        })
        .detach();
        let search = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("Search")
                .bare(true)
                .text_size(14.)
        });
        cx.subscribe_in(
            &search,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => {
                    if let Some(page) = this.visible_pages(cx).first() {
                        this.show_page(*page, window, cx);
                    }
                }
                InputEvent::PressEscape => {
                    // The first Escape clears the search, the next leaves the field.
                    if this.search.read(cx).value().is_empty() {
                        this.focus.focus(window, cx);
                    } else {
                        this.search
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        cx.notify();
                    }
                }
                _ => {}
            },
        )
        .detach();
        let notifications = notifications::NotificationsState::new(window, cx);
        let account = account::AccountState::new(window, cx);
        let developer = developer::DeveloperState::new(window, cx);
        Self {
            state,
            security,
            focus: cx.focus_handle(),
            page: Page::Appearance,
            search,
            confirm_logout: false,
            recording: None,
            devices: cx.new(DevicePicker::for_settings),
            notifications,
            account,
            devices_page: devices::DevicesState::default(),
            local_backup: local_backup::LocalBackupState::new(window, cx),
            developer,
            appearance: appearance::AppearanceState::new(window, cx),
            chat: chat::ChatState::new(window, cx),
            about: about::AboutState::default(),
            emojis: emojis::EmojisState::default(),
            plugins: plugins::PluginsState::new(window, cx),
            profile: profile::ProfileState::new(window, cx),
            soundboard: soundboard::SoundboardState::default(),
            sound_errors: Default::default(),
        }
    }

    /// Called when the window opens: the first page, the search cleared and
    /// the data of the pages up to date.
    pub fn opened(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.page = Page::Appearance;
        self.confirm_logout = false;
        self.recording = None;
        self.about = about::AboutState::default();
        self.appearance.error = None;
        self.plugins.error = None;
        self.profile.reset();
        self.search
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.focus.focus(window, cx);
        self.devices.update(cx, DevicePicker::refresh);
        self.account.refresh(&self.state, window, cx);
        self.devices_page.refresh(&self.state, cx);
        self.local_backup.reset(window, cx);
        self.notifications.refresh(&self.state, cx);
        self.emojis.refresh(&self.state, cx);
        self.soundboard.refresh(cx);
        cx.notify();
    }

    /// Switches to `page`, loading what it needs.
    pub fn show_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.page = page;
        if page == Page::Profile {
            self.refresh_profile(window, cx);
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

    fn close(&mut self, cx: &mut Context<Self>) {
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
            "escape" if self.confirm_logout => {
                self.confirm_logout = false;
                cx.notify();
            }
            "escape" if self.page == Page::Calls && self.soundboard.cancel_edit() => cx.notify(),
            "escape" => self.close(cx),
            // "/" jumps to the search field, unless something else is being typed in.
            "/" if !modified && self.focus.is_focused(window) => {
                self.search.focus_handle(cx).focus(window, cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let query = self.search.read(cx).value().to_owned();
        let has_query = !query.trim().is_empty();

        let search_field = h_flex()
            .h(px(34.))
            .pl(px(10.))
            .pr(px(6.))
            .gap(px(8.))
            .rounded(px(8.))
            .bg(theme.list_hover)
            .border_1()
            .border_color(theme.border)
            .cursor_text()
            .child(icon(Icon::Search, px(16.)).color(theme.foreground.opacity(0.75)))
            .child(div().flex_1().min_w_0().child(self.search.clone()))
            .child(if has_query {
                div()
                    .id("settings-search-clear")
                    .size(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|el| el.bg(theme.ghost_hover))
                    .child(icon(Icon::Cross, px(12.)))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.search
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        cx.notify();
                    }))
                    .into_any_element()
            } else {
                div()
                    .flex_none()
                    .min_w(px(20.))
                    .h(px(20.))
                    .px(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    .bg(theme.list_hover)
                    .text_size(fs(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .opacity(0.75)
                    .child("/")
                    .into_any_element()
            });

        let mut list = v_flex().gap(px(12.)).px(px(12.)).pt(px(4.)).pb(px(16.));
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
                            .pt(px(8.))
                            .pb(px(4.))
                            .text_size(fs(12.))
                            .line_height(fs(16.))
                            .font_weight(FontWeight::MEDIUM)
                            .opacity(0.6)
                            .child(label)
                    }))
                    .children(pages.into_iter().map(|page| self.nav_row(page, &query, cx))),
            );
        }
        if !any {
            list = list.child(
                div()
                    .px(px(8.))
                    .py(px(16.))
                    .text_center()
                    .text_size(fs(14.))
                    .text_color(theme.muted_foreground)
                    .child(format!("No results for “{}”", query.trim())),
            );
        }

        v_flex()
            .w(px(270.))
            .h_full()
            .flex_none()
            .bg(theme.window)
            .border_r_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .flex_none()
                    .px(px(12.))
                    .pt(px(16.))
                    .pb(px(8.))
                    .child(search_field),
            )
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
                    .p(px(12.))
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .id("settings-logout")
                            .h(px(34.))
                            .px(px(10.))
                            .gap(px(10.))
                            .rounded(px(8.))
                            .cursor_pointer()
                            .text_color(theme.danger)
                            .hover(|el| el.bg(theme.list_hover))
                            .child(icon(Icon::Power, px(16.)))
                            .child(div().text_size(fs(13.)).child("Logout"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_logout = true;
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    fn nav_row(&self, page: Page, query: &str, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let selected = self.page == page;
        let hints = search::matching_titles(page, query);
        h_flex()
            .id(("settings-nav-row", page as usize))
            .h(px(34.))
            .px(px(10.))
            .py(px(6.))
            .gap(px(10.))
            .rounded(px(8.))
            .cursor_pointer()
            .when(selected, |el| el.bg(theme.list_active))
            .when(!selected, |el| {
                el.hover(|el| el.bg(theme.list_hover))
                    .active(|el| el.bg(theme.ghost_active))
            })
            .child(
                icon(page.icon(), px(18.)).color(theme.foreground.opacity(if selected {
                    1.
                } else {
                    0.75
                })),
            )
            .child(
                v_flex()
                    .min_w_0()
                    .gap(px(1.))
                    .child(div().text_size(fs(13.)).child(page.name()))
                    .children(hints.into_iter().map(|title| {
                        div()
                            .text_size(fs(12.))
                            .text_color(theme.muted_foreground)
                            .child(title)
                    })),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.show_page(page, window, cx);
            }))
            .into_any_element()
    }

    fn header(&self, actions: Vec<AnyElement>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        h_flex()
            .flex_none()
            .h(px(52.))
            .pl(px(20.))
            .pr(px(12.))
            .gap(px(8.))
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(8.))
                    .text_size(fs(13.))
                    .line_height(fs(18.))
                    .child(div().text_color(theme.muted_foreground).child("Settings"))
                    .child(div().text_color(theme.muted_foreground).child("/"))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(self.page.name()),
                    ),
            )
            .children(actions)
            .child(
                div()
                    .id("settings-close")
                    .flex_none()
                    .size(px(36.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(theme.surface_variant)
                    .cursor_pointer()
                    .hover(|el| el.bg(theme.secondary))
                    .child(icon(Icon::Cross, px(20.)))
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
            .into_any_element()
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
            Page::Profile => (self.profile_page(window, cx), self.profile_header(cx)),
            Page::Account => (self.account_page(window, cx), vec![]),
            Page::Devices => (self.devices_page(window, cx), vec![]),
            Page::Emojis => (self.emojis_page(window, cx), vec![]),
            Page::Plugins => (self.plugins_page(window, cx), vec![]),
            Page::Developer => (self.developer_page(window, cx), vec![]),
            Page::About => (self.about_page(window, cx), vec![]),
        }
    }

    fn logout_dialog(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        Modal::new("settings-logout-dialog", "Logout")
            .width(px(400.))
            .child(
                div()
                    .text_color(theme.muted_foreground)
                    .child("You’re about to log out. Are you sure?"),
            )
            .footer(button(
                cx,
                "settings-logout-cancel",
                "Cancel",
                Tone::Quiet,
                cx.listener(|this, _, _, cx| {
                    this.confirm_logout = false;
                    cx.notify();
                }),
            ))
            .footer(button(
                cx,
                "settings-logout-confirm",
                "Logout",
                Tone::Critical,
                cx.listener(|this, _, _, cx| {
                    this.confirm_logout = false;
                    this.close(cx);
                    this.security
                        .update(cx, |security, cx| security.request_logout(cx));
                }),
            ))
            .into_any_element()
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
        let theme = cx.theme().clone();
        let (sections, actions) = self.page_body(window, cx);

        // The page: a centred column with a gutter on the right where the
        // previous client has its scrollbar.
        let wide = self.page == Page::Profile;
        let column = v_flex()
            .when(!wide, |el| el.w(px(kit::COLUMN_WIDTH)))
            .when(wide, |el| el.w_full())
            .max_w_full()
            .gap(px(30.))
            .pt(px(36.))
            .pb(px(96.))
            .children(sections);
        let page = div()
            .id(("settings-page", self.page as usize))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .justify_center()
                    .pr(px(32.))
                    .child(column.mx(px(24.))),
            );

        let panel = h_flex()
            .absolute()
            .top(px(16.))
            .left(px(16.))
            .right(px(16.))
            .bottom(px(16.))
            .items_start()
            .overflow_hidden()
            .rounded(px(16.))
            .border_1()
            .border_color(theme.card_line)
            .bg(theme.background)
            .text_color(theme.foreground)
            .shadow_lg()
            .occlude()
            .id("settings-panel")
            .track_focus(&self.focus)
            .key_context("Settings")
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(self.sidebar(cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(self.header(actions, cx))
                    .child(page),
            );

        div()
            .id("settings")
            .absolute()
            .inset_0()
            .bg(gpui::black().opacity(if theme.dark { 0.6 } else { 0.4 }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close(cx)),
            )
            .child(panel)
            .when(self.confirm_logout, |el| el.child(self.logout_dialog(cx)))
            // Dialogs of the security centre (verification, recovery) opened from the pages.
            .child(self.security.clone())
    }
}
