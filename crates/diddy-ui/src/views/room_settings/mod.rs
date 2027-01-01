//! The room settings, shown as a sheet over the workspace like the app's
//! settings: a navigation column under the room's picture and name, and the
//! page on the right under a breadcrumb header. Each page lives in its own
//! module; [`pages`] decides which ones the navigation offers.

mod addresses;
mod developer;
mod general;
mod media;
mod members;
mod packs;
mod pages;
mod permissions;
mod upgrade;

use std::collections::VecDeque;

use web_time::Instant;

use diddy_core::{CoreEvent, RoomChange, RoomSetting, RoomSettings, RoomSettingsWatch};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, BackGestureEvent, BackGesturePhase, Context, Entity, EventEmitter,
    FocusHandle, FontWeight, KeyDownEvent, MouseButton, Point, Role, ScrollHandle, SharedString,
    Window, div, px,
};

use self::pages::{Page, RoomKind, partner_name, sheet_label, shown_page, visible_pages};
use super::settings::kit::{self, fs};
use super::settings::{SHEET_INSET, SIDEBAR_WIDTH};
use super::{phone, titlebar};
use crate::components::{Alert, Avatar, Button, Spinner, focus, h_flex, motion, v_flex};
use crate::phone_model::nav::Nav;
use crate::phone_model::slide;
use crate::state::{AppState, StateChange, redraw_on};
use crate::theme::{ActiveTheme as _, font_size, radius};

/// What to do once the server took a change.
type ChangeDone = Box<dyn FnOnce(&mut RoomSettingsDialog) + 'static>;

/// The other person of a direct chat, shown where a room has its profile.
pub(super) struct Partner {
    pub(super) user_id: String,
    pub(super) name: String,
    /// The room's picture if it has one, else theirs.
    pub(super) avatar_url: Option<String>,
}

pub enum RoomSettingsEvent {
    Close,
}

pub struct RoomSettingsDialog {
    state: Entity<AppState>,
    room_id: String,
    /// `None` until the core has loaded them.
    settings: Option<RoomSettings>,
    page: Page,
    /// On a phone, where the page list and the page do not fit side by side: the list shows.
    list_shown: bool,
    nav: Nav,
    focus: FocusHandle,
    /// Where the page on screen is scrolled to; "Media & Files" has its own.
    scroll: ScrollHandle,
    /// The rows of the page, which it scrolls to as the keyboard reaches them.
    rows: kit::Rows,
    /// The change being sent; one at a time.
    busy: Option<RoomSetting>,
    /// Changes made while another was being sent, sent after it in order
    /// (rather than dropped).
    queued: VecDeque<(RoomChange, ChangeDone)>,
    /// Closing waits for "Discard Changes?" while permission edits are not
    /// applied.
    confirm_discard: bool,
    /// Why the last change failed.
    error: Option<SharedString>,
    developer: developer::Developer,
    packs: packs::PacksState,
    general: general::GeneralState,
    permissions: permissions::PermissionsState,
    media: media::MediaState,
    members: members::MembersState,
    upgrade: upgrade::UpgradeState,
    /// Stops the updates when the sheet goes.
    _watch: RoomSettingsWatch,
}

impl EventEmitter<RoomSettingsEvent> for RoomSettingsDialog {}

impl RoomSettingsDialog {
    pub fn new(room_id: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        crate::components::cover_tooltips(window);
        let state = AppState::global(cx);
        cx.subscribe_in(&state, window, |this, _, event: &CoreEvent, window, cx| {
            if let CoreEvent::RoomSettings(settings) = event
                && settings.room_id == this.room_id
            {
                this.apply(settings.clone(), window, cx);
            }
        })
        .detach();
        // The notification mode comes with the room list.
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        redraw_on(&state, cx, |_, change, _| {
            matches!(change, StateChange::Profile(_))
        });

        let developer = developer::Developer::new(window, cx);
        let packs = packs::PacksState::new(window, cx);
        let general = general::GeneralState::new(window, cx);
        let permissions = permissions::PermissionsState::new(window, cx);
        let members = members::MembersState::new(window, cx);
        // The sheet takes the keyboard, so Escape closes it.
        let focus = cx.focus_handle();
        focus.focus(window, cx);

        // A direct chat shows the other person, so their profile is needed.
        let partner_id = state
            .read(cx)
            .rooms
            .iter()
            .find(|room| room.id == room_id && room.is_direct)
            .and_then(|room| room.dm_user_id.clone());
        if let Some(user_id) = partner_id {
            state.update(cx, |state, cx| state.ensure_profile(&user_id, cx));
        }

        let watch = state.read(cx).core().watch_room_settings(room_id.clone());
        let mut this = Self {
            state,
            room_id,
            settings: None,
            page: Page::General,
            list_shown: true,
            nav: Nav::default(),
            scroll: ScrollHandle::new(),
            rows: kit::Rows::new(focus.clone()),
            focus,
            busy: None,
            queued: VecDeque::new(),
            confirm_discard: false,
            error: None,
            developer,
            packs,
            general,
            permissions,
            media: media::MediaState::default(),
            members,
            upgrade: upgrade::UpgradeState::default(),
            _watch: watch,
        };
        this.load_directory_listing(cx);
        this
    }

    pub fn room_id(&self) -> &str {
        &self.room_id
    }

    /// Turns to "Media & Files", for the room header's menu.
    pub fn show_media(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_page(Page::MediaFiles, window, cx);
    }

    /// Takes new values from the server.
    fn apply(&mut self, new: RoomSettings, window: &mut Window, cx: &mut Context<Self>) {
        let old = self.settings.take();
        self.general.apply(old.as_ref(), &new, window, cx);
        self.permissions.pending.drop_applied(&new.roles);
        self.settings = Some(new);
        cx.notify();
    }

    fn change(&mut self, change: RoomChange, cx: &mut Context<Self>) {
        self.change_then(change, |_| {}, cx);
    }

    /// Like [`Self::change`], with something to do once the server took it,
    /// for values that do not come back with sync.
    fn change_then(
        &mut self,
        change: RoomChange,
        done: impl FnOnce(&mut Self) + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            self.queued.push_back((change, Box::new(done)));
            return;
        }
        self.error = None;
        self.send_change(change, Box::new(done), cx);
    }

    /// Sends one change, then the next queued one. A failure stays shown
    /// while the queued changes go on.
    fn send_change(&mut self, change: RoomChange, done: ChangeDone, cx: &mut Context<Self>) {
        let setting = change.setting();
        self.busy = Some(setting);
        let request = self
            .state
            .read(cx)
            .core()
            .change_room(self.room_id.clone(), change);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.busy = None;
                match result {
                    Ok(()) => done(this),
                    Err(err) => {
                        this.general.change_failed(setting);
                        this.error = Some(format!("{err:#}").into());
                    }
                }
                if let Some((change, done)) = this.queued.pop_front() {
                    this.send_change(change, done, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Whether the sheet is a space's. The room says so once its settings
    /// are loaded; the space list answers before.
    fn is_space(&self, cx: &App) -> bool {
        match &self.settings {
            Some(settings) => settings.is_space,
            None => self
                .state
                .read(cx)
                .spaces
                .iter()
                .any(|space| space.id == self.room_id),
        }
    }

    /// Back from a page to the page list, or from that to the room, on a phone.
    fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        if self.list_shown && !self.permissions.pending.is_empty() {
            self.close(cx);
        } else {
            self.nav.leave(Instant::now());
            cx.notify();
        }
    }

    /// Closes the sheet, or asks first while permission edits are not
    /// applied: a stray Escape or click beside the sheet must not lose them.
    fn close(&mut self, cx: &mut Context<Self>) {
        if self.permissions.pending.is_empty() {
            cx.emit(RoomSettingsEvent::Close);
        } else {
            self.confirm_discard = true;
            cx.notify();
        }
    }

    fn keep_editing(&mut self, cx: &mut Context<Self>) {
        self.confirm_discard = false;
        cx.notify();
    }

    fn discard_and_close(&mut self, cx: &mut Context<Self>) {
        self.confirm_discard = false;
        self.permissions.pending.clear();
        cx.emit(RoomSettingsEvent::Close);
    }

    /// "Discard Changes?" over the sheet.
    fn discard_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.confirm_discard {
            return None;
        }
        Some(
            Alert::new("room-settings-discard", diddy_i18n::t!("Discard Changes?"))
                .text(diddy_i18n::t!(
                    "Your permission changes are not applied yet."
                ))
                .button(
                    Button::new("room-settings-discard-confirm", diddy_i18n::t!("Discard"))
                        .danger()
                        .on_click(cx.listener(|this, _, _, cx| this.discard_and_close(cx))),
                )
                .button(
                    Button::new("room-settings-keep", diddy_i18n::t!("Keep Editing"))
                        .secondary()
                        .on_click(cx.listener(|this, _, _, cx| this.keep_editing(cx))),
                )
                .into_any_element(),
        )
    }

    fn show_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.switch_page(page, cx);
    }

    fn switch_page(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.scroll.set_offset(Point::default());
        self.list_shown = false;
        match page {
            Page::MediaFiles => self.open_media_page(cx),
            Page::Members => self.open_members_page(cx),
            Page::Packs => self.open_packs_page(cx),
            _ => {}
        }
        cx.notify();
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let in_field = !self.focus.is_focused(window);
        if event.keystroke.key == "escape" {
            if self.confirm_discard {
                self.keep_editing(cx);
            } else if self.upgrade.is_open() {
                // The version picker closes before anything else.
                self.upgrade.close_dialog();
                cx.notify();
            } else if self.general.confirm_encryption {
                self.general.confirm_encryption = false;
                cx.notify();
            } else if self.general.confirm_retention.is_some() {
                self.general.confirm_retention = None;
                cx.notify();
            } else if in_field {
                // The first Escape leaves the field, the next closes.
                self.focus.focus(window, cx);
            } else {
                self.close(cx);
            }
            cx.stop_propagation();
        } else if !in_field {
            // Typing must not reach the composer behind the sheet. Keys in a
            // field are let through, or the field would not get its text.
            cx.stop_propagation();
        }
    }

    /// Whether the settings are a room's, a space's or a direct chat's.
    fn kind(&self, cx: &App) -> RoomKind {
        let is_space = self.is_space(cx);
        let state = self.state.read(cx);
        // The room list's own check, the one that puts it under "Direct
        // Messages".
        let is_direct = state
            .rooms
            .iter()
            .any(|room| room.id == self.room_id && room.is_direct);
        RoomKind::of(is_space, is_direct)
    }

    /// The other person, for a direct chat whose partner is known.
    fn partner(&self, cx: &App) -> Option<Partner> {
        let state = self.state.read(cx);
        let room = state
            .rooms
            .iter()
            .find(|room| room.id == self.room_id && room.is_direct)?;
        let user_id = room.dm_user_id.clone()?;
        let profile = state.profile(&user_id);
        let display_name = self
            .settings
            .as_ref()
            .map_or(room.name.as_str(), |settings| {
                settings.display_name.as_str()
            });
        let name = partner_name(
            room.dm_display_name.as_deref(),
            profile.and_then(|profile| profile.display_name.as_deref()),
            display_name,
            &user_id,
        );
        let avatar_url = self
            .settings
            .as_ref()
            .and_then(|settings| settings.avatar_url.clone())
            .or_else(|| room.avatar_url.clone())
            .or_else(|| profile.and_then(|profile| profile.avatar_url.clone()));
        Some(Partner {
            user_id,
            name,
            avatar_url,
        })
    }

    /// What the page on screen scrolls with.
    fn page_scroll(&self, page: Page) -> &ScrollHandle {
        // The media grid loads what is on screen.
        if page == Page::MediaFiles {
            &self.media.scroll
        } else {
            &self.scroll
        }
    }

    /// Brings the row with the focused control on screen after the keyboard moved the focus
    /// to it.
    fn follow_focus(&self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if !self.rows.keyboard_moved(window, cx) {
            return;
        }
        // The rows are where they are once this frame is drawn.
        cx.on_next_frame(window, move |this, window, cx| {
            if this.rows.reveal(this.page_scroll(page), window, cx) {
                cx.notify();
            }
        });
    }

    /// The sections of the page on screen.
    fn page_body(
        &mut self,
        settings: &RoomSettings,
        kind: RoomKind,
        partner: Option<&Partner>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let is_space = kind == RoomKind::Space;
        match shown_page(self.page, kind, crate::settings::get(cx).developer_tools) {
            Page::General => self.general_page(settings, kind, partner, window, cx),
            Page::MediaFiles => self.media_page(cx),
            Page::Permissions => self.permissions_page(settings, is_space, window, cx),
            Page::Members => self.members_page(settings, window, cx),
            Page::Developer => self.developer_page(cx),
            Page::Packs => self.packs_page(settings, cx),
        }
    }

    fn sidebar(
        &self,
        kind: RoomKind,
        partner: Option<&Partner>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let name: SharedString = match (partner, &self.settings) {
            (Some(partner), _) => partner.name.clone().into(),
            (None, Some(settings)) => settings.display_name.clone().into(),
            (None, None) => sheet_label(kind).into(),
        };
        let avatar_url = match partner {
            Some(partner) => partner.avatar_url.clone(),
            None => self
                .settings
                .as_ref()
                .and_then(|settings| settings.avatar_url.clone()),
        };
        // A person's picture falls back to their colour, as in the room list.
        let seed = partner.map_or_else(|| self.room_id.clone(), |partner| partner.user_id.clone());
        let phone = self.state.read(cx).phone;
        let picture = Avatar::new(name.clone())
            .seed(seed)
            .image(avatar_url)
            .tinted();
        // On a phone the room introduces itself, as a contact does.
        let top = if phone {
            v_flex()
                .items_center()
                .gap(px(4.))
                .pt(px(8.))
                .child(picture.radius(px(26.)).size(px(96.)))
                .child(
                    div()
                        .pt(px(8.))
                        .max_w_full()
                        .text_center()
                        .line_clamp(2)
                        .text_size(px(26.))
                        .line_height(px(32.))
                        .font_weight(FontWeight::BOLD)
                        .child(name.clone()),
                )
                .child(
                    div()
                        .text_size(px(15.))
                        .line_height(px(20.))
                        .text_color(theme.muted_foreground)
                        .child(sheet_label(kind)),
                )
        } else {
            h_flex()
                .flex_none()
                .px(px(16.))
                .py(px(12.))
                .gap(px(10.))
                .child(picture.radius(radius::SMALL).size(px(32.)))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .text_size(fs(14.))
                                .line_height(fs(18.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(name),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(fs(11.))
                                .line_height(fs(16.))
                                .text_color(theme.muted_foreground)
                                .child(sheet_label(kind)),
                        ),
                )
        };
        let shown = shown_page(self.page, kind, crate::settings::get(cx).developer_tools);
        let rows: Vec<AnyElement> = visible_pages(kind, crate::settings::get(cx).developer_tools)
            .into_iter()
            // A phone lists the members of a room one tap before this, with the same filters.
            .filter(|page| !(phone && kind == RoomKind::Room && *page == Page::Members))
            .map(|page| self.nav_row(page, page == shown, cx))
            .collect();

        if self.state.read(cx).phone {
            return div()
                .id("room-settings-nav")
                .size_full()
                .overflow_y_scroll()
                .child(
                    v_flex()
                        .px(px(16.))
                        .pb(px(24.) + phone::insets().bottom)
                        .gap(px(24.))
                        .child(top)
                        .child(kit::nav_group(cx, rows)),
                )
                .into_any_element();
        }
        v_flex()
            .w(px(SIDEBAR_WIDTH))
            .h_full()
            .flex_none()
            .bg(theme.window)
            // Leftmost child of the sheet: its fill must follow the sheet's corners.
            .rounded_l(radius::SHEET_INNER)
            .border_r_1()
            .border_color(theme.border)
            .child(top)
            .child(
                div()
                    .id("room-settings-nav")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        v_flex()
                            .px(px(8.))
                            .pb(px(16.))
                            .child(kit::nav_group(cx, rows)),
                    ),
            )
            .into_any_element()
    }

    fn nav_row(&self, page: Page, selected: bool, cx: &mut Context<Self>) -> AnyElement {
        kit::nav_row(
            ("room-settings-nav-row", page as usize),
            page.name(),
            page.icon(),
            selected,
            cx,
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(fs(font_size::BODY))
                .line_height(fs(18.))
                .child(page.name()),
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            // A row picked with the keyboard keeps it, so that Tab goes on
            // from there.
            if window.last_input_was_keyboard() {
                this.switch_page(page, cx);
            } else {
                this.show_page(page, window, cx);
            }
        }))
        .into_any_element()
    }
}

impl Render for RoomSettingsDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::media_budget::begin(cx);
        let viewing = self.media.viewer.is_some();
        if std::mem::replace(&mut self.media.viewing, viewing) != viewing {
            super::phone::layers_changed();
            crate::components::cover_tooltips(window);
        }
        let theme = cx.theme().clone();
        let kind = self.kind(cx);
        let partner = self.partner(cx);
        let page_shown = shown_page(self.page, kind, crate::settings::get(cx).developer_tools);
        let phone = self.state.read(cx).phone;
        let sections = match self.settings.clone() {
            Some(settings) => {
                let rows = self.rows.clone();
                let mut build = || self.page_body(&settings, kind, partner.as_ref(), window, cx);
                // A phone has no keyboard to follow.
                if phone {
                    build()
                } else {
                    kit::follow(&rows, build)
                }
            }
            None => vec![
                h_flex()
                    .justify_center()
                    .child(Spinner::new())
                    .into_any_element(),
            ],
        };

        self.follow_focus(page_shown, window, cx);

        let column = v_flex()
            .gap(px(24.))
            .pt(px(if phone { 12. } else { 24. }))
            .pb(px(64.) + phone::insets().bottom)
            .children(sections);
        let page = div()
            .id(("room-settings-page", page_shown as usize))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(self.page_scroll(page_shown))
            // As wide as the list of the pages on a phone.
            .child(if phone {
                div().px(px(16.)).child(column.w_full())
            } else {
                kit::centered(column)
            });
        // Under the header, so it shows wherever the page is scrolled to.
        let error = self.error.clone().map(|error| {
            div()
                .flex_none()
                .py(px(8.))
                .border_b_1()
                .border_color(theme.border)
                .child(kit::centered(v_flex().child(kit::error_line(cx, error))))
        });

        // On every page, so edits that are not applied yet are not forgotten.
        let apply_bar = self.apply_bar(cx);

        // Over the sheet, keeping clicks and keys from closing it.
        let viewer = self.media.viewer.clone().map(|viewer| {
            div()
                .absolute()
                .inset_0()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_key_down(|_, _, cx| cx.stop_propagation())
                .child(viewer)
        });
        if phone {
            let page = v_flex()
                .size_full()
                .children(error)
                .child(page)
                .children(apply_bar.map(|bar| div().pb(phone::insets().bottom).child(bar)));
            let bar = self.phone_bar(page_shown.name(), cx);
            let page = phone::screen(bar, page).into_any_element();
            return self
                .on_phone(page, kind, partner.as_ref(), window, cx)
                .children(self.encryption_dialog(cx))
                .children(self.retention_dialog(cx))
                .children(self.upgrade_dialog(cx))
                .children(self.discard_dialog(cx))
                .children(viewer)
                .into_any_element();
        }
        let header = kit::sheet_header(
            cx,
            page_shown.name(),
            Vec::new(),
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
            .id("room-settings-panel")
            .role(Role::Dialog)
            .aria_label(sheet_label(kind))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(self.sidebar(kind, partner.as_ref(), cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(header)
                    .children(error)
                    .child(page)
                    .children(apply_bar),
            );
        let panel = focus::trap(panel, &self.focus);
        let inset = SHEET_INSET;
        let sheet = div()
            .absolute()
            .top(px(titlebar::top_below_row(inset)))
            .left(px(inset))
            .right(px(inset))
            .bottom(px(inset))
            .child(motion::appear(
                panel,
                "room-settings-appears",
                motion::CALM,
                motion::From::Below,
            ));

        div()
            .id("room-settings")
            .absolute()
            .inset_0()
            .occlude()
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
            .children(self.encryption_dialog(cx))
            .children(self.retention_dialog(cx))
            .children(self.upgrade_dialog(cx))
            .children(self.discard_dialog(cx))
            .children(viewer)
            .into_any_element()
    }
}

impl RoomSettingsDialog {
    fn phone_bar(&self, title: impl Into<SharedString>, cx: &mut Context<Self>) -> gpui::Div {
        phone::nav_bar_back_to(
            title,
            Vec::new(),
            cx.theme().window,
            cx.theme(),
            cx.listener(|this, _, window, cx| this.go_back(window, cx)),
        )
    }

    /// The settings slide over the room, and a page of them over their list.
    fn on_phone(
        &mut self,
        page: AnyElement,
        kind: RoomKind,
        partner: Option<&Partner>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let theme = cx.theme().clone();
        let page_open = !self.list_shown;
        let mut open = vec!["list".to_owned()];
        open.extend(page_open.then(|| format!("{:?}", self.page as usize)));
        self.nav.sync(open);
        let frame = self.nav.frame(Instant::now(), cx.reduce_motion());
        if frame.moving {
            window.request_animation_frame();
        }
        if let Some(left) = frame.left {
            let this = cx.weak_entity();
            cx.defer(move |cx| {
                this.update(cx, |this, cx| {
                    if !this.nav.is_over(left) {
                    } else if this.list_shown {
                        this.close(cx);
                    } else {
                        this.list_shown = true;
                        cx.notify();
                    }
                })
                .ok();
            });
        }
        let covered = frame.openness >= 1.;
        let (top, under) = slide(frame.openness);
        let list = (!page_open || !covered).then(|| {
            let bar = self.phone_bar("", cx);
            phone::layer(if page_open { under } else { top })
                .bg(theme.window)
                .occlude()
                .when(!page_open && !covered, phone::edge)
                .child(phone::screen(bar, self.sidebar(kind, partner, cx)))
        });
        let shade = (!covered).then(|| {
            let shade = gpui::black().opacity(phone::SHADE * frame.openness);
            div().absolute().inset_0().bg(shade)
        });
        let page = page_open.then(|| {
            phone::layer(top)
                .bg(theme.window)
                .occlude()
                .when(!covered, phone::edge)
                .child(page)
        });
        let (below, above) = if page_open {
            (list, page)
        } else {
            (None, list)
        };
        div()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .text_color(theme.foreground)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .children(below)
            .children(shade)
            .children(above)
            .child(phone::hear_back_gesture(cx.listener(
                |this, event: &BackGestureEvent, window, cx| {
                    // Nothing under the settings hears of a swipe over them.
                    cx.stop_propagation();
                    if phone::is_covered() {
                        return;
                    }
                    window.prevent_default();
                    match event.phase {
                        BackGesturePhase::Started | BackGesturePhase::Progressed => {
                            this.nav.swipe(event.progress, Instant::now());
                        }
                        BackGesturePhase::Cancelled => this.nav.stay(Instant::now()),
                        BackGesturePhase::Committed => this.go_back(window, cx),
                    }
                    cx.notify();
                },
            )))
    }
}
