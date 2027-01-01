//! The settings on a phone: a full screen that slides over what one was doing, with a page for
//! each subject that slides over the one before. [`super::layout`] says what is where.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, BackGestureEvent, BackGesturePhase, Context, EntityId, FontWeight, ScrollHandle,
    SharedString, Window, div, point, px,
};
use web_time::Instant;

use super::SettingsView;
use super::cells::{self, Cell, Cells, End, MARGIN, pt};
use super::layout::{self, Group, Item, Own, Part, Screen, Setting};
use super::rows::Control;
use super::stack::Stack;
use crate::avatar_motion_model::AvatarPlace;
use crate::components::bounce::bounce;
use crate::components::{
    Avatar, ContextMenu, EmptyState, IconButton, IconButtonSize, h_flex, v_flex,
};
use crate::icons::Icon;
use crate::native::{Haptic, haptic};
use crate::phone_model::nav::Frame;
use crate::phone_model::slide;
use crate::settings as prefs;
use crate::theme::ActiveTheme as _;
use crate::views::phone;
use crate::views::sidebar::own_display_name;

type Run = Rc<dyn Fn(&mut SettingsView, &mut Window, &mut Context<SettingsView>)>;

/// A question before something that cannot be taken back: a sheet with what it is about, the
/// action and the way out.
#[derive(Clone)]
pub(super) struct Ask {
    title: SharedString,
    text: Option<SharedString>,
    label: SharedString,
    destroys: bool,
    run: Run,
}

impl Ask {
    pub fn new(
        label: impl Into<SharedString>,
        run: impl Fn(&mut SettingsView, &mut Window, &mut Context<SettingsView>) + 'static,
    ) -> Self {
        Self {
            title: SharedString::default(),
            text: None,
            label: label.into(),
            destroys: true,
            run: Rc::new(run),
        }
    }

    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = title.into();
        self
    }

    pub fn text(mut self, text: impl Into<SharedString>) -> Self {
        self.text = Some(text.into());
        self
    }

    /// The action is not red.
    pub fn harmless(mut self) -> Self {
        self.destroys = false;
        self
    }
}

pub(super) struct PhoneState {
    stack: Stack<Screen, ScrollHandle>,
    /// How the topmost page lies, for the frame that is being drawn.
    frame: Frame,
    ask: Option<Ask>,
    /// The field that was brought above the keyboard.
    kept: Option<EntityId>,
}

impl Default for PhoneState {
    fn default() -> Self {
        Self {
            stack: Stack::default(),
            frame: Frame {
                openness: 1.,
                moving: false,
                left: None,
            },
            ask: None,
            kept: None,
        }
    }
}

/// How far a page scrolls until its large title is behind the bar.
const LARGE_TITLE: f32 = 40.;

impl SettingsView {
    /// The page on screen.
    pub(super) fn screen(&self) -> Option<&Screen> {
        self.phone.stack.top()
    }

    pub(super) fn page_scroll(&self) -> Option<ScrollHandle> {
        self.phone.stack.page(0).map(|(_, scroll)| scroll.clone())
    }

    /// Opens the settings on `screen`.
    pub(super) fn start_on(&mut self, screen: Screen, window: &mut Window, cx: &mut Context<Self>) {
        self.phone.ask = None;
        self.phone.stack.start(screen.clone());
        self.entered(&screen, window, cx);
    }

    pub(super) fn push(&mut self, screen: Screen, window: &mut Window, cx: &mut Context<Self>) {
        // Nobody types into what is covered now.
        self.focus.focus(window, cx);
        if screen.is_profile() {
            self.profile.notice = None;
        }
        self.phone.stack.push(screen.clone());
        phone::layers_changed();
        self.entered(&screen, window, cx);
        cx.notify();
    }

    fn entered(&mut self, screen: &Screen, window: &mut Window, cx: &mut Context<Self>) {
        match screen {
            Screen::Profile => self.refresh_profile(window, cx),
            Screen::ProfileEdit(tab) => self.show_profile_tab(*tab, cx),
            Screen::Devices => self.devices_page.reload(&self.state, cx),
            Screen::Device(_) => self.leave_device(),
            Screen::Clip(_) => {
                self.soundboard.cancel_edit();
            }
            Screen::OwnPack => self.enter_own_pack(cx),
            Screen::FindPacks => self.enter_pack_search(window, cx),
            Screen::RoomPacks(id) => self.browse_pack_room(id.clone(), cx),
            _ => {}
        }
    }

    /// How many steps back the pages of a phone are, for the browser's history.
    #[cfg(target_family = "wasm")]
    pub(crate) fn back_depth(&self) -> usize {
        self.phone.stack.staying()
    }

    /// For a second press of back while a page still slides out.
    #[cfg(target_family = "wasm")]
    pub(crate) fn finish_leaving(&mut self, cx: &mut Context<Self>) {
        if let Some(page) = self.phone.stack.finish() {
            self.page_left(&page, cx);
        }
    }

    pub(super) fn ask(&mut self, ask: Ask, cx: &mut Context<Self>) {
        self.phone.ask = Some(ask);
        cx.notify();
    }

    /// Leaves the topmost page, which stays until it has slid out.
    pub(super) fn leave_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        if self.screen() == Some(&Screen::Profile) && self.confirm_leaving_profile(cx) {
            self.phone.stack.stay(Instant::now());
        } else {
            if self.screen().is_some_and(Screen::is_profile) {
                self.profile.notice = None;
            }
            self.phone.stack.back(Instant::now());
        }
        cx.notify();
    }

    fn page_left(&mut self, page: &Screen, cx: &mut Context<Self>) {
        match page {
            Screen::Encryption => self
                .security
                .update(cx, |security, cx| security.leave_inline_recovery(cx)),
            Screen::Device(_) => self.leave_device(),
            Screen::Clip(_) => {
                self.soundboard.cancel_edit();
            }
            Screen::PackImage => self.leave_pack_image(),
            _ => {}
        }
        phone::layers_changed();
        if self.phone.stack.depth() == 0 {
            self.close(cx);
        }
        cx.notify();
    }

    /// Moves on to the next frame. Returns how much of the window under the settings they cover,
    /// from 0 to 1. The root asks before it draws that.
    pub fn next_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) -> f32 {
        let still = cx.reduce_motion();
        let frame = self.phone.stack.frame(Instant::now(), still);
        self.phone.frame = frame;
        if frame.moving {
            window.request_animation_frame();
        }
        if let Some(left) = frame.left {
            let this = cx.weak_entity();
            // Not while everything is being drawn.
            cx.defer(move |cx| {
                this.update(cx, |this, cx| {
                    if let Some(page) = this.phone.stack.slid_out(left) {
                        this.page_left(&page, cx);
                    }
                })
                .ok();
            });
        }
        if self.phone.stack.depth() > 1 {
            1.
        } else {
            frame.openness
        }
    }

    pub(super) fn on_phone(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        self.keep_above_keyboard(window, cx);
        let theme = cx.theme().clone();
        let frame = self.phone.frame;
        let covered = frame.openness >= 1.;
        let (top_left, under_left) = slide(frame.openness);
        let mut layers = Vec::new();
        if !covered && let Some((screen, scroll)) = self.phone.stack.page(1).cloned() {
            let page = self.phone_page(1, &screen, &scroll, window, cx);
            layers.push(phone::layer(under_left).bg(theme.window).child(page));
        }
        if !covered {
            let shade = gpui::black().opacity(phone::SHADE * frame.openness);
            layers.push(div().absolute().inset_0().bg(shade));
        }
        if let Some((screen, scroll)) = self.phone.stack.page(0).cloned() {
            let page = self.phone_page(0, &screen, &scroll, window, cx);
            layers.push(
                phone::layer(top_left)
                    .occlude()
                    .bg(theme.window)
                    .when(!covered, phone::edge)
                    .child(page),
            );
        }
        div()
            .id("settings")
            .absolute()
            .inset_0()
            .overflow_hidden()
            .occlude()
            .text_color(theme.foreground)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .children(layers)
            .child(phone::hear_back_gesture(cx.listener(Self::on_back_gesture)))
            .when(!self.appearance_only, |el| el.child(self.security.clone()))
            .children(self.report_dialog(cx))
            .children(self.clear_cache_dialog(cx))
            .children(self.question(cx))
            .into_any_element()
    }

    /// Scrolls the field one types into above the keyboard, once for each field: after that the
    /// page goes where the finger moves it.
    fn keep_above_keyboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cells::forget_field();
        if !phone::insets().keyboard {
            self.phone.kept = None;
            return;
        }
        cx.on_next_frame(window, |this, _, cx| {
            let Some((field, bottom)) = cells::typed_into() else {
                return;
            };
            if this.phone.kept.replace(field) == Some(field) {
                return;
            }
            let Some((_, scroll)) = this.phone.stack.page(0) else {
                return;
            };
            let offset = scroll.offset();
            let end = f32::from(scroll.bounds().bottom());
            let most = f32::from(scroll.max_offset().y);
            let to = cells::above_keyboard(offset.y.into(), bottom, end, most);
            scroll.set_offset(point(offset.x, px(to)));
            cx.notify();
        });
    }

    fn on_back_gesture(
        &mut self,
        event: &BackGestureEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Nothing under the settings hears of a swipe over them.
        cx.stop_propagation();
        // A sheet or menu is answered first.
        if phone::is_covered() {
            return;
        }
        window.prevent_default();
        match event.phase {
            BackGesturePhase::Started | BackGesturePhase::Progressed => {
                self.phone.stack.swipe(event.progress, Instant::now());
            }
            BackGesturePhase::Cancelled => self.phone.stack.stay(Instant::now()),
            BackGesturePhase::Committed => self.leave_page(window, cx),
        }
        cx.notify();
    }

    fn question(&self, cx: &mut Context<Self>) -> Option<ContextMenu> {
        let ask = self.phone.ask.clone()?;
        let theme = cx.theme().clone();
        let this = cx.weak_entity();
        let heading = v_flex()
            .w_full()
            .items_center()
            .gap(px(4.))
            .px(px(MARGIN))
            .pt(px(6.))
            .pb(px(10.))
            .text_center()
            .child(
                div()
                    .text_size(pt(17.))
                    .line_height(pt(22.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(ask.title),
            )
            .children(ask.text.map(|text| {
                div()
                    .text_size(pt(15.))
                    .line_height(pt(20.))
                    .text_color(theme.muted_foreground)
                    .child(text)
            }));
        let run = ask.run;
        let menu = ContextMenu::new(Default::default(), move |_, cx| {
            this.update(cx, |this, cx| {
                this.phone.ask = None;
                cx.notify();
            })
            .ok();
        })
        .header(heading)
        .item(
            ask.label,
            None,
            false,
            cx.listener(move |this, _, window, cx| run(this, window, cx)),
        );
        let menu = if ask.destroys {
            menu.danger()
        } else {
            menu.accent()
        };
        Some(
            menu.separator()
                .item(diddy_i18n::t!("Cancel"), None, false, |_, _, _| {}),
        )
    }

    fn page_title(&self, screen: &Screen, cx: &Context<Self>) -> SharedString {
        let named = match screen {
            Screen::Plugin(id) => self.plugin_name(id, cx),
            Screen::Clip(id) => self.clip_name(*id),
            Screen::PackImage => self.edited_image_name(),
            Screen::Fact(id) => self.fact_title(id, cx).map(str::to_owned),
            _ => None,
        };
        named.map_or_else(|| screen.title().into(), Into::into)
    }

    fn phone_page(
        &mut self,
        below: usize,
        screen: &Screen,
        scroll: &ScrollHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let root = *screen == Screen::Root;
        let title = self.page_title(screen, cx);
        let scrolled = f32::from(-scroll.offset().y) > LARGE_TITLE;
        let back = IconButton::new(
            ("settings-back", below),
            Icon::ChevronLeft,
            diddy_i18n::t!("Back"),
        )
        .size(IconButtonSize::Large)
        .on_click(cx.listener(|this, _, window, cx| this.go_back(window, cx)));
        let this = cx.weak_entity();
        let id = if below == 0 {
            "settings-back"
        } else {
            "settings-back-under"
        };
        let back = phone::glass::Button::new(id, Icon::Back, diddy_i18n::t!("Back"))
            .render(window, cx, move |window, cx| {
                this.update(cx, |this, cx| this.go_back(window, cx)).ok();
            })
            .unwrap_or_else(|| back.into_any_element());
        let action = if screen.is_profile() && below == 0 {
            self.profile_action(screen, window, cx)
        } else {
            None
        };
        let bar = cells::bar(
            back,
            (!root || scrolled).then(|| title.clone()),
            action,
            &theme,
        );
        // What is typed stays above the keyboard.
        let insets = phone::insets();
        let page = v_flex()
            .size_full()
            .when(insets.keyboard, |el| el.pb(insets.bottom))
            .child(bar);
        let content = if screen.is_profile() {
            self.profile_page(Some(screen), window, cx)
        } else if root {
            self.root_parts(title, window, cx)
        } else {
            self.parts(screen, window, cx)
        };
        let column = v_flex()
            .w_full()
            .px(px(MARGIN))
            .pt(px(if root { 0. } else { 12. }))
            .pb(px(36.) + phone::home_indicator())
            .gap(px(if screen.is_profile() { 14. } else { 20. }))
            .children(content);
        page.child(bounce(
            ("settings-page-ends", self.phone.stack.depth() - below),
            scroll.clone(),
            div()
                .id(("settings-page", self.phone.stack.depth() - below))
                .size_full()
                .overflow_y_scroll()
                .track_scroll(scroll)
                .child(column),
        ))
        .into_any_element()
    }

    /// The first page: its large title, the search, and what it finds or the list of pages.
    fn root_parts(
        &mut self,
        title: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let query = self.search.read(cx).value().to_owned();
        let clear = (!query.is_empty()).then(|| {
            IconButton::new(
                "settings-search-clear",
                Icon::Cross,
                diddy_i18n::t!("Clear"),
            )
            .on_click(cx.listener(|this, _, window, cx| this.clear_search(window, cx)))
        });
        let search = phone::search_field(&theme)
            .child(div().flex_1().min_w_0().child(self.search.clone()))
            .children(clear);
        let head = v_flex()
            .gap(px(10.))
            .child(
                div()
                    .text_size(pt(34.))
                    .line_height(pt(41.))
                    .font_weight(FontWeight::BOLD)
                    .child(title),
            )
            .child(search)
            .into_any_element();
        let mut parts = vec![head];
        if query.trim().is_empty() {
            parts.extend(self.parts(&Screen::Root, window, cx));
            return parts;
        }
        let found = layout::find(&query, prefs::get(cx));
        if found.is_empty() {
            parts.push(
                EmptyState::new(Icon::Search, diddy_i18n::t!("No Results"))
                    .compact()
                    .text(diddy_i18n::t!(
                        "Nothing matches “{{query}}”.",
                        query = query.trim()
                    ))
                    .into_any_element(),
            );
            return parts;
        }
        let rows = found.into_iter().enumerate().filter_map(|(index, found)| {
            let screen = found.path.last()?.clone();
            Some(
                Cell::new(("settings-found", index), found.title)
                    .sign(found.path.first().and_then(Screen::sign))
                    .detail(Some(found.place().into()))
                    .end(End::Chevron)
                    .on_press(cx.listener(move |this, _, window, cx| {
                        this.push(screen.clone(), window, cx)
                    })),
            )
        });
        let rows: Vec<_> = rows.collect();
        parts.extend(Cells::new().cells(rows).draw(window, cx));
        parts
    }

    /// What is on a page.
    fn parts(
        &mut self,
        screen: &Screen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut drawn = Vec::new();
        for part in screen.parts() {
            match part {
                Part::Group(group) => {
                    let cells = self.group(group, window, cx);
                    drawn.extend(cells.draw(window, cx));
                }
                Part::Own(own) => drawn.extend(self.own(*own, screen, window, cx)),
            }
        }
        drawn
    }

    fn group(
        &mut self,
        group: &'static Group,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Cells {
        let settings = prefs::current(cx);
        let mut cells = Cells::new().title(group.title);
        let mut notes = Vec::new();
        for item in group.items {
            match item {
                Item::Go(screen) if screen.applies(&settings) => {
                    cells = cells.cell(self.link(screen, cx));
                }
                Item::Set(setting) if setting.on_a_phone(&settings) => {
                    let Some(row) = self.row(*setting, cx) else {
                        continue;
                    };
                    if group.notes.contains(setting) {
                        notes.extend(row.note.clone());
                    }
                    if *setting == Setting::SoundVolume {
                        cells = cells.cell(self.volume_cell(window, cx));
                        continue;
                    }
                    let (cell, error) = self.cell(*setting, row, cx);
                    cells = cells.cell(cell).error(error);
                }
                _ => {}
            }
        }
        let hint = group.hint.map(|hint| diddy_i18n::text(hint).into());
        notes.into_iter().chain(hint).fold(cells, Cells::note)
    }

    /// The row that leads to `screen`, with what is set there.
    fn link(&self, screen: &'static Screen, cx: &mut Context<Self>) -> Cell {
        Cell::new(
            SharedString::from(format!("settings-go-{screen:?}")),
            screen.title(),
        )
        .sign(screen.sign())
        .value(self.value_of(screen, cx))
        .end(End::Chevron)
        .on_press(cx.listener(move |this, _, window, cx| this.push(screen.clone(), window, cx)))
    }

    /// What is set on a page, as far as it is one thing.
    fn value_of(&self, screen: &Screen, cx: &Context<Self>) -> Option<SharedString> {
        let settings = prefs::get(cx);
        let count = |count: Option<usize>| {
            let count = count.filter(|count| *count > 0)?;
            Some(count.to_string().into())
        };
        match screen {
            Screen::Accounts => count(self.account_count().filter(|count| *count > 1)),
            Screen::Notifications => {
                (!settings.show_notifications).then(|| diddy_i18n::t!("Off").into())
            }
            Screen::Language => {
                let active = diddy_i18n::active_language();
                let languages = diddy_i18n::languages();
                let language = languages.into_iter().find(|l| l.code == active)?;
                Some(language.name.into())
            }
            Screen::Encryption => self.verification_value(cx),
            Screen::Trust => {
                let on = settings.message_verified_devices_only;
                Some(match (on, settings.call_verified_devices_only) {
                    (true, _) => diddy_i18n::t!("On").into(),
                    (false, true) => diddy_i18n::t!("Calls").into(),
                    (false, false) => diddy_i18n::t!("Off").into(),
                })
            }
            Screen::ProfileAudience => {
                let sharing = self.state.read(cx).core().profile_sharing();
                Some(crate::profile_sharing_model::value(sharing).into())
            }
            Screen::Blocked => count(self.blocked_count()),
            Screen::Keywords => count(self.keyword_count(cx)),
            Screen::Sound(sound) => Some(self.sound_value(*sound, cx)),
            Screen::Soundboard => count(self.clip_count()),
            Screen::Themes(slot) => Some(self.theme_name(*slot, cx).into()),
            Screen::TextSize => {
                Some(diddy_i18n::t!("{{percent}} %", percent = settings.font_scale).into())
            }
            Screen::AppIcon => {
                let icon = crate::app_icon::find(self.shown_icon(cx));
                Some(diddy_i18n::text(icon.label).into())
            }
            _ => None,
        }
    }

    fn own(
        &mut self,
        own: Own,
        screen: &Screen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let groups = match (own, screen) {
            (Own::Header, _) => vec![self.header_cells(cx)],
            (Own::LogOut, _) => vec![
                Cells::new().cell(
                    Cell::new("settings-logout", diddy_i18n::t!("Log Out"))
                        .color(cx.theme().danger)
                        .on_press(cx.listener(|this, _, _, cx| {
                            this.security
                                .update(cx, |security, cx| security.request_logout(cx));
                        })),
                ),
            ],
            (Own::Accounts, _) => vec![self.accounts_cells(cx)],
            (Own::Address, _) => vec![self.address_cells(cx)],
            (Own::Devices, _) => self.devices_cells(cx),
            (Own::Device, Screen::Device(id)) => self.device_cells(id, cx),
            (Own::Security, _) => self.security_cells(cx),
            (Own::KeyFiles, _) => self.key_file_cells(cx),
            (Own::Blocked, _) => self.blocked_cells(cx),
            (Own::Overview, _) => self.overview_cells(cx),
            (Own::Fact, Screen::Fact(id)) => self.fact_cells(id, cx),
            (Own::Fact, _) => self.fact_cells("privacy-profile", cx),
            (Own::NotificationsTop, _) => self.notifications_top(cx),
            (Own::Email, _) => vec![self.email_cells(cx)],
            (Own::RoomOverrides, _) => vec![self.override_cells(cx)],
            (Own::NotifyError, _) => vec![self.notify_error_cells()],
            (Own::Keywords, _) => self.keywords_cells(cx),
            (Own::Keyword, Screen::Keyword(keyword)) => self.keyword_cells(keyword, cx),
            (Own::Sound, Screen::Sound(sound)) => self.sound_cells(*sound, cx),
            (Own::Soundboard, _) => self.soundboard_cells(cx),
            (Own::Clip, Screen::Clip(id)) => self.clip_cells(*id, window, cx),
            (Own::Themes, Screen::Themes(slot)) => self.themes_cells(*slot, cx),
            (Own::Accent, _) => vec![self.accent_cells(window, cx)],
            (Own::CustomTheme, _) => self.custom_theme_cells(window, cx),
            (Own::TextSize, _) => self.text_size_cells(window, cx),
            (Own::AppIcons, _) => vec![self.icon_cells(cx)],
            (Own::PicturePlaces, _) => vec![self.places_cells(cx)],
            (Own::Packs, _) => self.packs_cells(cx),
            (Own::MyPack, _) => self.own_pack_cells(cx),
            (Own::PackImage, _) => self.pack_image_cells(cx),
            (Own::FindPacks, _) => self.pack_search_cells(cx),
            (Own::RoomPacks, Screen::RoomPacks(id)) => vec![self.room_packs_cells(id, cx)],
            (Own::Languages, _) => {
                let mut cells = vec![self.language_cells(cx)];
                cells.extend(self.broken_language_cells(cx));
                cells
            }
            (Own::Translate, _) => vec![self.translate_cells(cx)],
            (Own::Plugins, _) => {
                let candidate = self.candidate_cells(cx);
                candidate
                    .into_iter()
                    .chain(self.plugins_cells(cx))
                    .collect()
            }
            (Own::Plugin, Screen::Plugin(id)) => self.plugin_cells(id, window, cx),
            (Own::About, _) => {
                let (head, links) = self.about_cells(cx);
                return std::iter::once(head)
                    .chain(links.draw(window, cx))
                    .collect();
            }
            (Own::Credits, _) => vec![self.credits_cells()],
            (Own::AccountData, _) => return self.account_data_sections(cx),
            (Own::Choices, Screen::Choice(setting)) => self.choices(*setting, cx),
            _ => Vec::new(),
        };
        groups
            .into_iter()
            .filter_map(|cells| cells.draw(window, cx))
            .collect()
    }

    /// Who one is; a tap opens the own profile.
    fn header_cells(&self, cx: &mut Context<Self>) -> Cells {
        const PICTURE: f32 = 60.;
        /// Where the row ends, at the largest text as well.
        const HEADER_END: f32 = 300.;
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let user_id = state.own_user_id().unwrap_or_default().to_owned();
        let name = own_display_name(state, &user_id);
        let line = |text: String, size: f32, line: f32| {
            div()
                .truncate()
                .text_size(pt(size))
                .line_height(pt(line))
                .child(text)
        };
        let row = h_flex()
            .w_full()
            .gap(px(14.))
            .child(
                Avatar::new(name.clone())
                    .seed(user_id.clone())
                    .map(|picture| match self.page_scroll() {
                        // Scrolled away.
                        Some(scroll) if scroll.offset().y < px(-HEADER_END) => picture,
                        _ => picture.place_on_phone(AvatarPlace::Account),
                    })
                    .image(state.own_avatar_url.clone())
                    .size(px(PICTURE)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(line(name, 20., 25.).font_weight(FontWeight::SEMIBOLD))
                    .child(line(user_id, 15., 20.).text_color(theme.muted_foreground)),
            )
            .child(cells::chevron(&theme));
        Cells::new().cell(
            Cell::own("settings-profile", row).on_press(
                cx.listener(|this, _, window, cx| this.push(Screen::Profile, window, cx)),
            ),
        )
    }

    /// The options of a setting, the chosen one with a check mark.
    fn choices(&mut self, setting: Setting, cx: &mut Context<Self>) -> Vec<Cells> {
        let Some(row) = self.row(setting, cx) else {
            return Vec::new();
        };
        let Control::Choice(choice) = row.control else {
            return Vec::new();
        };
        let rows = choice
            .options
            .into_iter()
            .enumerate()
            .map(|(index, option)| {
                let change = choice.change.clone();
                let on = choice.selected == Some(index);
                Cell::new((choice.id, index), option)
                    .end(End::Check(on))
                    .on_press(move |_, window, cx| {
                        if !on {
                            haptic(Haptic::Selection, cx);
                            change(index, window, cx)
                        }
                    })
            });
        let mut cells = Cells::new().cells(rows).error(row.error);
        if let Some(note) = row.note {
            cells = cells.note(note);
        }
        let mut groups = vec![cells];
        match setting {
            Setting::DateFormat => groups.extend(self.custom_date_cells(cx)),
            Setting::Notify(_) => groups.push(self.notify_error_cells()),
            _ => {}
        }
        groups
    }
}
