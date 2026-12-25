mod about;
mod account;
mod appearance;
mod calls;
mod chat;
mod controls;
mod developer;
mod devices;
mod diagnostics;
mod emojis;
pub(crate) mod kit;
mod local_backup;
mod notifications;
mod plugins;
mod privacy;
mod profile;
mod search;
mod search_index;
mod soundboard;

use std::rc::Rc;

use web_time::Instant;

use diddy_core::SessionState;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, BackGestureEvent, BackGesturePhase, Context, ElementId, Entity, EventEmitter,
    FocusHandle, Focusable, FontWeight, HighlightStyle, KeyDownEvent, MouseButton, Point,
    ScrollHandle, StyledText, Window, actions, div, point, px,
};

use self::kit::fs;
use super::SecurityCenter;
use super::call_devices::DevicePicker;
use super::{phone, titlebar};
use crate::components::press::press_mark;
use crate::components::sheet::{self, Pulled, SheetHandle, SheetParts};
use crate::components::{
    Avatar, Button, EmptyState, IconButton, IconButtonSize, InputEvent, TextInput, focus, h_flex,
    icon, kbd, motion, v_flex,
};
use crate::icons::Icon;
use crate::native::FieldKind;
use crate::phone_model::nav::Nav;
use crate::phone_model::{TOUCH_TARGET, slide};
use crate::phone_theme::faint;
use crate::settings as prefs;
use crate::state::{AppState, StateChange, redraw_on};
use crate::theme::{ActiveTheme as _, Theme, font_size, radius};
use diddy_i18n::{t, t_mark};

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
            Self::Developer => Icon::Terminal,
            Self::About => Icon::Info,
        }
    }
}

impl Page {
    /// The colour of its sign in the list of a phone, as the system's settings have them.
    fn sign_color(self) -> u32 {
        match self {
            Self::Appearance => 0xff2d55,
            Self::Chat => 0x007aff,
            Self::Notifications => 0xff3b30,
            Self::Calls => 0x34c759,
            Self::Privacy => 0x0a84ff,
            Self::Profile => 0x5856d6,
            Self::Account => 0x8e8e93,
            Self::Devices => 0x8e8e93,
            Self::Emojis => 0xff9500,
            Self::Plugins => 0xaf52de,
            Self::Developer => 0x636366,
            Self::About => 0x8e8e93,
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
        pages: &[Page::Developer, Page::About],
    },
];

pub struct SettingsView {
    pub(super) state: Entity<AppState>,
    pub(super) security: Entity<SecurityCenter>,
    focus: FocusHandle,
    page: Page,
    /// On a phone, where the page list and the page do not fit side by side: the list shows, or
    /// is under the page that slides over it.
    list_shown: bool,
    nav: Nav,
    /// Settings opened from the sign-in screen have no account to query.
    appearance_only: bool,
    search: Entity<TextInput>,
    /// Where the page on screen is scrolled to.
    scroll: ScrollHandle,
    /// Where the page list of a phone is.
    list_scroll: ScrollHandle,
    /// The accounts of this device, for the list of a phone; `None` until they are read.
    accounts: Option<Vec<diddy_core::ConnectionProfile>>,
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
        plugins::observe(cx);
        cx.observe(&security, |this, _, cx| {
            if this.page == Page::Devices {
                cx.notify();
            }
        })
        .detach();
        // Sounds imported or synced while the page is open.
        cx.observe_global::<crate::audio::Audio>(|_, cx| soundboard::load(cx))
            .detach();
        let state = AppState::global(cx);
        redraw_on(&state, cx, |_, change, _| {
            matches!(change, StateChange::Profile(_))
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
        let search = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Search)
                .placeholder(t!("Search"))
                .bare(true)
                .text_size(14.)
        });
        cx.subscribe_in(
            &search,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => cx.notify(),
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
        Self {
            appearance_only: !matches!(state.read(cx).session, SessionState::LoggedIn { .. }),
            state,
            security,
            focus: cx.focus_handle(),
            page: Page::Appearance,
            list_shown: true,
            nav: Nav::default(),
            search,
            scroll: ScrollHandle::new(),
            list_scroll: ScrollHandle::new(),
            accounts: None,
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
            soundboard: soundboard::SoundboardState::default(),
            sound_errors: Default::default(),
        }
    }

    /// Called when the window opens: the first page, the search cleared and
    /// the data of the pages up to date.
    pub fn opened(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.page = Page::Appearance;
        self.list_shown = true;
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
            cx.notify();
            return;
        }
        if self.state.read(cx).phone {
            self.load_accounts(cx);
        }
        self.devices.update(cx, DevicePicker::refresh);
        self.account.refresh(&self.state, window, cx);
        self.devices_page.refresh(&self.state, cx);
        self.local_backup.reset(window, cx);
        self.notifications.refresh(&self.state, cx);
        self.about.refresh_playback_cache(&self.state, cx);
        self.emojis.refresh(&self.state, cx);
        self.soundboard.refresh(cx);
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
        self.list_shown = false;
        self.scroll.set_offset(Point::default());
        self.jump = false;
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

    /// Back from a page to the page list, on a phone. The page stays until it has slid out.
    pub fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        if self.appearance_only {
            self.close(cx);
        } else {
            self.nav.leave(Instant::now());
            cx.notify();
        }
    }

    fn show_list(&mut self, cx: &mut Context<Self>) {
        self.security
            .update(cx, |security, cx| security.leave_inline_recovery(cx));
        self.set_recording(None, cx);
        self.list_shown = true;
        cx.notify();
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
            "escape" => self.close(cx),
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
        let searching = !self.search.read(cx).value().trim().is_empty();
        // A row of the page list picked with the keyboard keeps it, so that
        // Tab goes on from there.
        if window.last_input_was_keyboard() && !self.search.focus_handle(cx).is_focused(window) {
            self.switch_page(page, window, cx);
        } else {
            self.show_page(page, window, cx);
        }
        self.jump = searching;
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let query = self.search.read(cx).value().to_owned();

        let end = if query.is_empty() {
            div()
                .when(!self.state.read(cx).phone, |el| el.child(kbd("/", &theme)))
                .into_any_element()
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

    /// Scrolls the first row the search marked near the top, once it is drawn.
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
            Page::Profile => (self.profile_page(window, cx), self.profile_header(cx)),
            Page::Account => (self.account_page(window, cx), vec![]),
            Page::Devices => (self.devices_page(window, cx), vec![]),
            Page::Emojis => (self.emojis_page(window, cx), vec![]),
            Page::Plugins => (self.plugins_page(window, cx), vec![]),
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
        let query = self.search.read(cx).value().to_owned();
        kit::set_search(&query);
        if self.state.read(cx).phone {
            return self.on_phone(window, cx);
        }
        let (sections, actions) = self.page_body(window, cx);
        kit::set_search("");
        if self.jump {
            self.jump_to_match(window, cx);
        }

        let page = self.page_column(sections, false);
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
            .child(phone::dim(gpui::black().opacity(if theme.dark {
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
    fn page_column(&self, sections: Vec<AnyElement>, phone: bool) -> gpui::Stateful<gpui::Div> {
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
            .pb(px(64.) + phone::home_indicator())
            .children(sections);
        // As far from the edges as the list of the pages, with nothing beside it.
        let column = if phone {
            div().px(px(16.)).child(column.w_full().pt(px(12.)))
        } else {
            kit::centered(column)
        };
        div()
            .id(id)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(column)
    }

    /// The settings of a phone are a sheet: the list of pages, over which a page slides.
    fn on_phone(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let page_open = self.appearance_only || !self.list_shown;
        self.nav.sync(if page_open {
            vec![self.page.name().to_owned()]
        } else {
            Vec::new()
        });
        let still = cx.reduce_motion() || self.appearance_only;
        let frame = self.nav.frame(Instant::now(), still);
        if frame.moving {
            window.request_animation_frame();
        }
        if let Some(left) = frame.left {
            let this = cx.weak_entity();
            cx.defer(move |cx| {
                this.update(cx, |this, cx| {
                    if this.nav.is_over(left) {
                        this.show_list(cx);
                    }
                })
                .ok();
            });
        }
        let id = ElementId::from("settings-sheet");
        let sheet = SheetHandle::new(&id, window, cx);
        let close: sheet::Close = {
            let this = cx.weak_entity();
            Rc::new(move |_, cx| {
                this.update(cx, |this, cx| this.close(cx)).ok();
            })
        };
        let done = || {
            let (sheet, close) = (sheet.clone(), close.clone());
            kit::text_button("settings-done", t!("Done"), &theme)
                .on_click(move |_, _, cx| sheet.close(close.clone(), cx))
                .into_any_element()
        };
        let (page_left, list_left) = slide(frame.openness);
        let list = (!self.appearance_only && (!page_open || frame.openness < 1.)).then(|| {
            let bar = kit::sheet_bar(None, t!("Settings"), vec![done()], &theme);
            phone::layer(if page_open { list_left } else { 0. })
                .child(phone::screen(bar, self.phone_list(cx)))
        });
        let page = page_open.then(|| {
            let (sections, actions) = self.page_body(window, cx);
            let actions = (!actions.is_empty()).then(|| {
                h_flex()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(8.))
                    .px(px(16.))
                    .pb(px(8.))
                    .children(actions)
            });
            let back = (!self.appearance_only).then(|| {
                phone::back_chevron(cx.listener(|this, _, window, cx| this.go_back(window, cx)))
            });
            let bar = kit::sheet_bar(back, self.page.name(), vec![done()], &theme);
            let column = self.page_column(sections, true);
            phone::layer(page_left)
                .occlude()
                .bg(theme.window)
                .when(frame.openness < 1., phone::edge)
                .child(
                    v_flex()
                        .size_full()
                        .child(bar)
                        .children(actions)
                        .child(column),
                )
        });
        kit::set_search("");
        if self.jump {
            self.jump_to_match(window, cx);
        }
        let shade = (page_open && frame.openness < 1.).then(|| {
            let shade = gpui::black().opacity(phone::SHADE * frame.openness);
            div().absolute().inset_0().bg(shade)
        });
        let stack = div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .children(list)
            .children(shade)
            .children(page);
        let pulled = if !page_open {
            Pulled::AtStart(self.list_scroll.clone())
        } else if self.page == Page::Profile {
            // It scrolls by itself.
            Pulled::AtTheTop
        } else {
            Pulled::AtStart(self.scroll.clone())
        };
        let sheet = sheet::sheet(
            div().id(id),
            SheetParts {
                handle: sheet,
                pulled,
                close: Some(close),
                outside: true,
                full: true,
                above: None,
                background: theme.window,
                grabber_on_top: false,
                floating: false,
                children: vec![stack.into_any_element()],
            },
            window,
            cx,
        );
        div()
            .id("settings")
            .absolute()
            .inset_0()
            .text_color(theme.foreground)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .child(sheet)
            .child(phone::hear_back_gesture(cx.listener(
                |this, event: &BackGestureEvent, window, cx| {
                    this.on_back_gesture(event, window, cx)
                },
            )))
            .when(!self.appearance_only, |el| el.child(self.security.clone()))
            .children(self.report_dialog(cx))
            .children(self.clear_cache_dialog(cx))
            .into_any_element()
    }

    /// Who one is, one's accounts, and the pages in groups, each with its coloured sign.
    fn phone_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let query = self.search.read(cx).value().to_owned();
        let field = h_flex()
            .h(px(36.))
            .px(px(10.))
            .gap(px(6.))
            .rounded(px(11.))
            .bg(theme.foreground.opacity(0.07))
            .child(icon(Icon::Search, px(16.)).color(theme.muted_foreground))
            .child(div().flex_1().min_w_0().child(self.search.clone()));
        let heading = |text: &str| {
            div()
                .px(px(16.))
                .pb(px(6.))
                .text_size(px(15.))
                .line_height(px(20.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground)
                .child(text.to_owned())
        };
        let groups = GROUPS.iter().filter_map(|group| {
            let rows: Vec<_> = group
                .pages
                .iter()
                .copied()
                .filter(|page| search::page_matches(*page, &query))
                .map(|page| self.phone_row(page, &query, &theme, cx))
                .collect();
            (!rows.is_empty()).then(|| {
                v_flex()
                    .children(group.label.map(|label| heading(diddy_i18n::text(label))))
                    .child(kit::sign_card(&theme, rows))
            })
        });
        let groups: Vec<_> = groups.collect();
        let nothing = groups.is_empty().then(|| {
            EmptyState::new(Icon::Search, t!("No Results"))
                .compact()
                .text(t!("Nothing matches “{{query}}”.", query = query.trim()))
        });
        let accounts = query
            .is_empty()
            .then(|| self.phone_accounts(&theme, cx))
            .flatten()
            .map(|card| v_flex().child(heading(t!("Accounts"))).child(card));
        let log_out = query.is_empty().then(|| {
            kit::sign_card(
                &theme,
                vec![
                    h_flex()
                        .id("settings-logout")
                        .relative()
                        .min_h(px(TOUCH_TARGET))
                        .px(px(16.))
                        .text_size(px(17.))
                        .text_color(theme.danger)
                        .child(press_mark(&theme))
                        .child(t!("Log Out"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.security
                                .update(cx, |security, cx| security.request_logout(cx));
                        }))
                        .into_any_element(),
                ],
            )
        });
        div()
            .id("settings-nav")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.list_scroll)
            .child(
                v_flex()
                    .px(px(16.))
                    .pt(px(4.))
                    .pb(px(32.) + phone::home_indicator())
                    .gap(px(24.))
                    .child(field)
                    .children(accounts)
                    .children(groups)
                    .children(nothing)
                    .children(log_out),
            )
            .into_any_element()
    }

    /// The accounts of this device, the one in use with a check mark, and the way to another.
    fn phone_accounts(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let accounts = self.accounts.as_ref()?;
        let state = self.state.read(cx);
        let mut rows: Vec<AnyElement> = accounts
            .iter()
            .map(|account| {
                let (id, current) = (account.id.clone(), account.current);
                let user_id = current
                    .then(|| state.own_user_id())
                    .flatten()
                    .unwrap_or_default()
                    .to_owned();
                let picture = Avatar::new(account.name.clone())
                    .seed(if current {
                        user_id
                    } else {
                        account.name.clone()
                    })
                    .image(current.then(|| state.own_avatar_url.clone()).flatten())
                    .size(px(38.));
                h_flex()
                    .id(ElementId::Name(format!("account-{id}").into()))
                    .relative()
                    .min_h(px(58.))
                    .px(px(16.))
                    .gap(px(12.))
                    .child(press_mark(theme))
                    .child(picture)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(17.))
                                    .line_height(px(22.))
                                    .child(account.name.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .text_color(faint(theme))
                                    .child(crate::views::connection_hint(account)),
                            ),
                    )
                    .children(current.then(|| icon(Icon::Check, px(20.)).color(theme.primary)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !current {
                            this.switch_account(id.clone(), cx);
                        }
                    }))
                    .into_any_element()
            })
            .collect();
        rows.push(
            h_flex()
                .id("account-add")
                .relative()
                .min_h(px(TOUCH_TARGET))
                .px(px(16.))
                .gap(px(12.))
                .text_size(px(17.))
                .text_color(theme.primary)
                .child(press_mark(theme))
                .child(
                    h_flex()
                        .w(px(38.))
                        .justify_center()
                        .child(icon(Icon::PlusCircle, px(22.)).filled(true)),
                )
                .child(t!("Add an account or server …"))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close(cx);
                    window.dispatch_action(Box::new(crate::views::OpenConnections), cx);
                }))
                .into_any_element(),
        );
        Some(kit::sign_card(theme, rows))
    }

    fn switch_account(&mut self, id: String, cx: &mut Context<Self>) {
        self.close(cx);
        let switch = self
            .state
            .update(cx, |state, cx| state.open_account(id, cx));
        crate::spawn_request(cx, async move {
            if let Err(err) = switch.await {
                tracing::warn!("switching the account failed: {err:#}");
            }
        })
        .detach();
    }

    fn load_accounts(&mut self, cx: &mut Context<Self>) {
        let list = self.state.read(cx).core().connection_profiles();
        cx.spawn(async move |this, cx| {
            let accounts = match list.await {
                Ok(accounts) => accounts,
                Err(err) => return tracing::warn!("listing the accounts failed: {err:#}"),
            };
            this.update(cx, |this, cx| {
                this.accounts = Some(accounts);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn phone_row(
        &self,
        page: Page,
        query: &str,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // What was found on the page, while searching.
        let found = search::matching_titles(page, query);
        h_flex()
            .id(("settings-nav-row", page as usize))
            .relative()
            .min_h(px(TOUCH_TARGET))
            .px(px(16.))
            .py(px(7.))
            .gap(px(12.))
            .child(press_mark(theme))
            .child(kit::sign(page.icon(), page.sign_color()))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(17.))
                            .line_height(px(22.))
                            .child(page.name()),
                    )
                    .children(found.into_iter().map(|title| {
                        div()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(theme.muted_foreground)
                            .child(title)
                    })),
            )
            .child(icon(Icon::ChevronRight, px(16.)).color(faint(theme)))
            .on_click(cx.listener(move |this, _, window, cx| this.open_result(page, window, cx)))
            .into_any_element()
    }

    fn on_back_gesture(
        &mut self,
        event: &BackGestureEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Nothing under the settings hears of a swipe over them.
        cx.stop_propagation();
        // Only the settings' own sheet is open, or something waits for an answer over it.
        if phone::sheets_open() > 1 || self.list_shown || self.appearance_only {
            return;
        }
        window.prevent_default();
        match event.phase {
            BackGesturePhase::Started | BackGesturePhase::Progressed => {
                self.nav.swipe(event.progress, Instant::now());
            }
            BackGesturePhase::Cancelled => self.nav.stay(Instant::now()),
            BackGesturePhase::Committed => self.go_back(window, cx),
        }
        cx.notify();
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
