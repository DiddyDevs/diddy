//! Settings → Profile: the editor of the own profile card and name style, with
//! a preview drawn by the same code as the card others see. It saves only
//! after the stored profile was read completely, so parts it cannot edit
//! survive.

use std::sync::Arc;

use crate::theme::img;
use diddy_core::profile::{MAX_BIO_CHARS, MAX_LINKS, OPTIONS_ROOM_NAME, TOPIC_TAG};
use diddy_core::profile_layout::{
    BigBanner, CardLayout, CardLayoutSettings, CardModule, CardTheme, move_module, ordered_modules,
    set_module_shown,
};
use diddy_core::{ImageUpload, UserProfile};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, ElementId, Entity, FontWeight, Image, ImageSource, ObjectFit,
    PathPromptOptions, SharedString, Window, div, px,
};

use super::SettingsView;
use super::kit::{self, Tone, button, disabled_button, fs};
use crate::components::{Avatar, InputEvent, Spinner, TextInput, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::images;
use crate::name_style_model::resolve_name_style;
use crate::onboarding_profile_model::NAME_FONTS;
use crate::profile_model::{
    COLOR_PRESETS, MAX_PROFILE_FILE_BYTES, NAME_EFFECTS, PROFILE_FILE_NAME, PictureEdit,
    ProfileForm, StyleForm, export_profile, import_profile, name_color, parse_color,
    preview_profile, profile_update, toggle_badge,
};
use crate::theme::{ActiveTheme as _, Theme};
use crate::views::profile_card::{CardData, CardParts, card_body};
use crate::views::styled_name::styled_name;

/// The tabs of the editor.
const TABS: [&str; 5] = ["Identity", "Card", "Avatar", "About", "Layout"];

/// A picture the user chose, not uploaded yet.
struct Picked {
    upload: ImageUpload,
    preview: Arc<Image>,
}

#[derive(Default)]
enum Picture {
    #[default]
    Keep,
    Remove,
    Replace(Picked),
}

impl Picture {
    fn edit(&self) -> PictureEdit {
        match self {
            Self::Keep => PictureEdit::Keep,
            Self::Remove => PictureEdit::Remove,
            Self::Replace(picked) => PictureEdit::Replace(picked.upload.clone()),
        }
    }

    fn preview(&self) -> Option<Arc<Image>> {
        match self {
            Self::Replace(picked) => Some(picked.preview.clone()),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
enum Slot {
    Avatar,
    Banner,
}

pub struct ProfileState {
    tab: usize,
    /// `None` while loading.
    stored: Option<Result<Box<UserProfile>, SharedString>>,
    name: Entity<TextInput>,
    color: Entity<TextInput>,
    bio: Entity<TextInput>,
    pronouns: Entity<TextInput>,
    /// One per link, and an empty one to add another.
    links: Vec<Entity<TextInput>>,
    shown_badges: Vec<String>,
    layout: CardLayoutSettings,
    /// Font, effect, weight, slant and the kind of fill; the gradient's
    /// colours and angle are the inputs below.
    style: StyleForm,
    gradient_from: Entity<TextInput>,
    gradient_to: Entity<TextInput>,
    gradient_angle: Entity<TextInput>,
    avatar: Picture,
    banner: Picture,
    room_name: Entity<TextInput>,
    /// The room that carries the card to others; `None` while unknown.
    data_room: Option<Option<SharedString>>,
    creating: bool,
    saving: bool,
    pub(super) error: Option<SharedString>,
    /// Saved, but with something the user should know.
    notice: Option<SharedString>,
}

fn input(
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) -> Entity<TextInput> {
    let input = cx.new(|cx| {
        TextInput::new(window, cx)
            .placeholder(placeholder)
            .bare(true)
            .text_size(13.)
    });
    cx.subscribe_in(
        &input,
        window,
        |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { .. } => this.save_profile(window, cx),
            // The preview and the buttons follow the typing.
            InputEvent::Change => {
                this.profile.error = None;
                this.profile.notice = None;
                this.add_link_row(window, cx);
                cx.notify();
            }
            _ => {}
        },
    )
    .detach();
    input
}

impl ProfileState {
    pub fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let room_name = input(OPTIONS_ROOM_NAME, window, cx);
        room_name.update(cx, |input, cx| {
            input.set_value(OPTIONS_ROOM_NAME, window, cx)
        });
        Self {
            tab: 0,
            stored: None,
            name: input("Display name", window, cx),
            color: input("Automatic, or #rrggbb", window, cx),
            bio: input("A few words about you", window, cx),
            pronouns: input("Pronouns", window, cx),
            links: Vec::new(),
            shown_badges: Vec::new(),
            layout: CardLayoutSettings::default(),
            style: StyleForm::default(),
            gradient_from: input("#7aa2f7", window, cx),
            gradient_to: input("#c084fc", window, cx),
            gradient_angle: input("90", window, cx),
            avatar: Picture::Keep,
            banner: Picture::Keep,
            room_name,
            data_room: None,
            creating: false,
            saving: false,
            error: None,
            notice: None,
        }
    }

    /// Forgets everything loaded, when the settings open.
    pub fn reset(&mut self) {
        self.stored = None;
        self.data_room = None;
        self.error = None;
        self.notice = None;
        self.avatar = Picture::Keep;
        self.banner = Picture::Keep;
    }

    fn form(&self, cx: &App) -> ProfileForm {
        let value = |input: &Entity<TextInput>| input.read(cx).value().to_owned();
        ProfileForm {
            name: value(&self.name),
            color: value(&self.color),
            bio: value(&self.bio),
            pronouns: value(&self.pronouns),
            links: self.links.iter().map(value).collect(),
            shown_badges: self.shown_badges.clone(),
            layout: self.layout.clone(),
            style: StyleForm {
                from: value(&self.gradient_from),
                to: value(&self.gradient_to),
                angle: value(&self.gradient_angle),
                ..self.style.clone()
            },
            avatar: self.avatar.edit(),
            banner: self.banner.edit(),
        }
    }

    /// Whether there is something to save (or to correct first).
    fn is_dirty(&self, cx: &App) -> bool {
        let Some(Ok(stored)) = &self.stored else {
            return false;
        };
        !matches!(
            profile_update(stored, &self.form(cx), diddy_core::Presence::Online),
            Ok(None)
        )
    }
}

fn panel(cx: &App) -> gpui::Div {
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

fn heading(cx: &App, glyph: Icon, title: &str, description: &str) -> AnyElement {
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
            // `min_w_0` lets the title and description wrap inside the
            // panel instead of running past its right edge.
            v_flex()
                .flex_1()
                .min_w_0()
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

fn labelled(cx: &App, label: &'static str, child: AnyElement) -> AnyElement {
    v_flex()
        .gap(px(4.))
        .child(
            div()
                .text_size(fs(12.))
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(child)
        .into_any_element()
}

impl SettingsView {
    /// Loads the profile for the editor. Unsaved changes stay.
    pub(super) fn refresh_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.load_profile(false, window, cx);
    }

    /// Loads the stored profile, and puts it into the fields if `discard` is
    /// set or there is nothing unsaved in them.
    fn load_profile(&mut self, discard: bool, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let own = state.own_user_id().map(str::to_owned);
        let core = state.core().clone();
        if let Some(own) = own {
            // The badges, which the editor's own load does not read.
            self.state
                .update(cx, |state, cx| state.request_profile(own, true, cx));
        }
        let profile = core.load_own_profile();
        let data_room = core.profile_data_room();
        cx.spawn_in(window, async move |this, cx| {
            let profile = profile.await;
            let data_room = data_room.await;
            this.update_in(cx, |this, window, cx| {
                // `None`: unknown, e.g. signed out meanwhile.
                if let Ok(room) = data_room {
                    this.profile.data_room = Some(room.map(SharedString::from));
                }
                match profile {
                    Ok(profile) => {
                        if !discard && this.profile.is_dirty(cx) {
                            this.profile.stored = Some(Ok(Box::new(profile)));
                        } else {
                            this.fill_profile(Box::new(profile), window, cx);
                        }
                    }
                    Err(err) => {
                        let message: SharedString = format!("{err:#}").into();
                        if matches!(this.profile.stored, Some(Ok(_))) {
                            this.profile.error = Some(message);
                        } else {
                            this.profile.stored = Some(Err(message));
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn fill_profile(
        &mut self,
        profile: Box<UserProfile>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let form = ProfileForm::from_profile(&profile);
        self.fill_fields(form, window, cx);
        self.profile.avatar = Picture::Keep;
        self.profile.banner = Picture::Keep;
        self.profile.stored = Some(Ok(profile));
        self.add_link_row(window, cx);
    }

    /// Puts the text fields, links, shown badges, name style and card layout
    /// of `form` into the editor.
    fn fill_fields(&mut self, form: ProfileForm, window: &mut Window, cx: &mut Context<Self>) {
        for (input, value) in [
            (&self.profile.name, form.name),
            (&self.profile.color, form.color),
            (&self.profile.bio, form.bio),
            (&self.profile.pronouns, form.pronouns),
        ] {
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        self.profile.links = form
            .links
            .into_iter()
            .map(|url| {
                let row = input("https://", window, cx);
                row.update(cx, |input, cx| input.set_value(url, window, cx));
                row
            })
            .collect();
        self.profile.shown_badges = form.shown_badges;
        for (input, value) in [
            (&self.profile.gradient_from, form.style.from.clone()),
            (&self.profile.gradient_to, form.style.to.clone()),
            (&self.profile.gradient_angle, form.style.angle.clone()),
        ] {
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        self.profile.style = form.style;
        self.profile.layout = form.layout;
    }

    /// Keeps one empty row under the links, as long as another one fits.
    fn add_link_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let full = self.profile.links.len() >= MAX_LINKS;
        let open = self
            .profile
            .links
            .last()
            .is_some_and(|row| row.read(cx).value().is_empty());
        if !full && !open {
            let row = input("https://", window, cx);
            self.profile.links.push(row);
        }
    }

    fn save_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Ok(stored)) = &self.profile.stored else {
            return;
        };
        if self.profile.saving {
            return;
        }
        let state = self.state.read(cx);
        let presence = state.own_presence.presence;
        let update = match profile_update(stored, &self.profile.form(cx), presence) {
            Ok(Some(update)) => update,
            Ok(None) => return,
            Err(message) => {
                self.profile.error = Some(message.into());
                cx.notify();
                return;
            }
        };
        // Name and picture are visible to everyone; the rest needs a room.
        let has_extras = update.diddy.is_some();
        let request = state.core().update_own_profile(update);
        self.profile.saving = true;
        self.profile.error = None;
        self.profile.notice = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            this.update_in(cx, |this, window, cx| {
                this.profile.saving = false;
                match result {
                    Ok(outcome) => {
                        if has_extras && outcome.shared_rooms == 0 {
                            this.profile.notice = Some(
                                "Saved to your account. Others see your colour, banner and bio \
                                 once you share a room for profile cards with them."
                                    .into(),
                            );
                        }
                        this.load_profile(true, window, cx);
                        // The Account page shows name and picture too.
                        this.account.refresh(&this.state, window, cx);
                    }
                    Err(err) => {
                        this.profile.error = Some(format!("{err:#}").into());
                        // Part of the change may have gone through.
                        this.load_profile(false, window, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn discard_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Ok(stored)) = &self.profile.stored {
            let stored = stored.clone();
            self.profile.error = None;
            self.fill_profile(stored, window, cx);
            cx.notify();
        }
    }

    /// "Export": writes `diddy-profile.json` where the user chooses.
    fn export_profile_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Ok(stored)) = &self.profile.stored else {
            return;
        };
        let text = export_profile(stored, &self.profile.form(cx));
        let directory = diddy_core::default_download_dir();
        let prompt = cx.prompt_for_new_path(&directory, Some(PROFILE_FILE_NAME));
        cx.spawn_in(window, async move |this, cx| {
            let path = match prompt.await {
                Ok(Ok(Some(path))) => path,
                Ok(Err(err)) => {
                    this.update(cx, |this, cx| {
                        this.profile.error =
                            Some(format!("Could not open the file dialog: {err:#}").into());
                        cx.notify();
                    })
                    .ok();
                    return;
                }
                // Cancelled.
                _ => return,
            };
            let shown = path.clone();
            let written = cx
                .background_spawn(async move { std::fs::write(&path, text) })
                .await;
            this.update(cx, |this, cx| {
                this.profile.notice = None;
                this.profile.error = None;
                match written {
                    Ok(()) => {
                        this.profile.notice = Some(format!("Saved to {}.", shown.display()).into());
                    }
                    Err(err) => {
                        this.profile.error =
                            Some(format!("The file could not be saved: {err}").into());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// "Import": loads a `diddy-profile.json` into the editor. Nothing is
    /// saved until the user presses Save.
    fn import_profile_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import profile".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let path = match picked.await {
                Ok(Ok(paths)) => paths.and_then(|paths| paths.into_iter().next()),
                Ok(Err(err)) => {
                    this.update(cx, |this, cx| {
                        this.profile.error =
                            Some(format!("Could not open the file dialog: {err:#}").into());
                        cx.notify();
                    })
                    .ok();
                    return;
                }
                Err(_) => None,
            };
            let Some(path) = path else {
                return;
            };
            let read = cx
                .background_spawn(async move { read_profile_file(&path) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.profile.notice = None;
                this.profile.error = None;
                match read {
                    Ok(imported) => {
                        let mut form = this.profile.form(cx);
                        form.apply_import(&imported);
                        this.fill_fields(form, window, cx);
                        this.add_link_row(window, cx);
                        this.profile.notice =
                            Some("Imported. Check the preview, then press Save to keep it.".into());
                    }
                    Err(message) => this.profile.error = Some(message.into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// "Reset to default": empties colour, bio, pronouns, links and shown
    /// badges in the editor; nothing is saved until the user presses Save.
    fn reset_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut form = self.profile.form(cx);
        form.reset_customisation();
        self.fill_fields(form, window, cx);
        self.add_link_row(window, cx);
        self.profile.error = None;
        self.profile.notice = None;
        cx.notify();
    }

    /// Opens the system file dialog for the avatar or the banner.
    fn pick_picture(&mut self, slot: Slot, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose picture".into()),
        });
        cx.spawn(async move |this, cx| {
            let path = match picked.await {
                Ok(Ok(paths)) => paths.and_then(|paths| paths.into_iter().next()),
                Ok(Err(err)) => {
                    this.update(cx, |this, cx| {
                        this.profile.error =
                            Some(format!("Could not open the file dialog: {err:#}").into());
                        cx.notify();
                    })
                    .ok();
                    return;
                }
                Err(_) => None,
            };
            let Some(path) = path else {
                return;
            };
            let read = cx
                .background_spawn(async move { ImageUpload::read(&path) })
                .await;
            this.update(cx, |this, cx| {
                match read.and_then(picked_picture) {
                    Ok(picked) => {
                        this.profile.error = None;
                        this.profile.notice = None;
                        match slot {
                            Slot::Avatar => this.profile.avatar = Picture::Replace(picked),
                            Slot::Banner => this.profile.banner = Picture::Replace(picked),
                        }
                    }
                    Err(message) => this.profile.error = Some(message.into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn create_data_room(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.profile.creating {
            return;
        }
        let name = self.profile.room_name.read(cx).value().trim().to_owned();
        let name = if name.is_empty() {
            OPTIONS_ROOM_NAME.to_owned()
        } else {
            name
        };
        self.profile.creating = true;
        self.profile.error = None;
        let request = self
            .state
            .read(cx)
            .core()
            .create_profile_data_room(name.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.profile.creating = false;
                match result {
                    Ok(_) => {
                        // The sync has not delivered the room yet.
                        this.profile.data_room = Some(Some(name.into()));
                        this.profile.notice = None;
                    }
                    Err(err) => this.profile.error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The buttons of the page header.
    pub(super) fn profile_header(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut buttons = Vec::new();
        if matches!(self.profile.stored, Some(Ok(_))) {
            let busy = self.profile.saving;
            let transfer =
                |cx: &mut Context<Self>,
                 id: &'static str,
                 label: &'static str,
                 enabled: bool,
                 on_click: fn(&mut Self, &mut Window, &mut Context<Self>)| {
                    if enabled {
                        button(
                            cx,
                            id,
                            label,
                            Tone::Quiet,
                            cx.listener(move |this, _, window, cx| on_click(this, window, cx)),
                        )
                        .into_any_element()
                    } else {
                        disabled_button(cx, id, label, Tone::Quiet).into_any_element()
                    }
                };
            let can_reset = !busy && !self.profile.form(cx).is_default();
            buttons.push(transfer(
                cx,
                "profile-export",
                "Export",
                !busy,
                Self::export_profile_file,
            ));
            buttons.push(transfer(
                cx,
                "profile-import",
                "Import",
                !busy,
                Self::import_profile_file,
            ));
            buttons.push(transfer(
                cx,
                "profile-reset",
                "Reset to Default",
                can_reset,
                Self::reset_profile,
            ));
        }
        if !self.profile.is_dirty(cx) && !self.profile.saving {
            buttons.push(
                disabled_button(cx, "profile-save", "Save", Tone::Primary).into_any_element(),
            );
            return buttons;
        }
        buttons.push(
            button(
                cx,
                "profile-discard",
                "Discard",
                Tone::Quiet,
                cx.listener(|this, _, window, cx| this.discard_profile(window, cx)),
            )
            .into_any_element(),
        );
        buttons.push(if self.profile.saving {
            disabled_button(cx, "profile-save", "Saving…", Tone::Primary).into_any_element()
        } else {
            button(
                cx,
                "profile-save",
                "Save",
                Tone::Primary,
                cx.listener(|this, _, window, cx| this.save_profile(window, cx)),
            )
            .into_any_element()
        });
        buttons
    }

    fn share_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let share = panel(cx).child(heading(
            cx,
            Icon::Server,
            "Share your profile with others",
            "Your profile is saved on your account and shows on all your devices. To show it to other people, Diddy needs a hidden room on your server that they are in.",
        ));
        match &self.profile.data_room {
            None => share.child(Spinner::new().size(px(16.))).into_any_element(),
            Some(Some(room)) => share
                .child(div().text_size(fs(13.)).child(format!(
                    "People in “{room}” see your profile card, name colour and badges."
                )))
                .child(kit::hint(
                    cx,
                    "Diddy keeps this room out of the room list; Developer Tools show it, for example to invite people.",
                ))
                .into_any_element(),
            Some(None) => {
                let create = if self.profile.creating {
                    disabled_button(cx, "profile-create-room", "Creating…", Tone::Primary)
                        .into_any_element()
                } else {
                    button(
                        cx,
                        "profile-create-room",
                        "Create Diddy Options room",
                        Tone::Primary,
                        cx.listener(|this, _, window, cx| this.create_data_room(window, cx)),
                    )
                    .into_any_element()
                };
                share
                    .child(
                        h_flex()
                            .w_full()
                            .gap(px(16.))
                            .child(
                                div()
                                    .w(px(150.))
                                    .flex_none()
                                    .text_size(fs(13.))
                                    .child("Room name"),
                            )
                            // Up to 380 px, narrower when the panel is.
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .max_w(px(380.))
                                    .child(kit::field(cx, self.profile.room_name.clone())),
                            ),
                    )
                    .child(div().child(create))
                    .child(kit::hint(
                        cx,
                        format!(
                            "Then invite the others (turn on Developer Tools to see the room). Already have one? Diddy uses every room named {OPTIONS_ROOM_NAME} or with {TOPIC_TAG} in its topic."
                        ),
                    ))
                    .into_any_element()
            }
        }
    }

    fn tab_body(
        &self,
        stored: &UserProfile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match self.profile.tab {
            0 => self.identity_tab(stored, window, cx),
            1 => self.card_tab(stored, cx),
            2 => self.avatar_tab(stored, cx),
            3 => self.about_tab(stored, cx),
            _ => self.layout_tab(cx),
        }
    }

    /// Changes the card layout settings of the editor.
    fn edit_layout(
        &mut self,
        change: impl FnOnce(&CardLayoutSettings) -> CardLayoutSettings,
        cx: &mut Context<Self>,
    ) {
        self.profile.layout = change(&self.profile.layout);
        self.profile.error = None;
        self.profile.notice = None;
        cx.notify();
    }

    /// The Layout tab, as the previous client's `LayoutEditor`: the four
    /// layouts, the card's look, the big profile and the modules.
    fn layout_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let settings = self.profile.layout.clone();
        let view = cx.weak_entity();
        // Calls `change` on the editor's settings when something is picked.
        let pick =
            |view: &gpui::WeakEntity<SettingsView>,
             change: fn(&CardLayoutSettings, usize) -> CardLayoutSettings| {
                let view = view.clone();
                move |index: usize, _: &mut Window, cx: &mut App| {
                    view.update(cx, |this, cx| {
                        this.edit_layout(|settings| change(settings, index), cx)
                    })
                    .ok();
                }
            };

        let tiles =
            h_flex()
                .flex_wrap()
                .gap(px(8.))
                .children(CardLayout::ALL.iter().enumerate().map(|(index, layout)| {
                    let (label, text) = layout_info(*layout);
                    let selected = settings.layout == *layout;
                    div()
                        .id(ElementId::named_usize("card-layout", index))
                        .w(px(160.))
                        .p(px(12.))
                        .gap(px(4.))
                        .flex()
                        .flex_col()
                        .rounded(px(12.))
                        .border_1()
                        .border_color(if selected {
                            theme.primary
                        } else {
                            theme.border
                        })
                        .when(selected, |el| el.bg(theme.primary_container))
                        .cursor_pointer()
                        .hover(|el| el.bg(theme.ghost_hover))
                        .child(
                            div()
                                .text_size(fs(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(label),
                        )
                        .child(
                            div()
                                .text_size(fs(12.))
                                .text_color(theme.muted_foreground)
                                .child(text),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.edit_layout(
                                |settings| CardLayoutSettings {
                                    layout: CardLayout::ALL[index],
                                    ..settings.clone()
                                },
                                cx,
                            )
                        }))
                }));

        let theme_ix = match settings.theme {
            CardTheme::Auto => 0,
            CardTheme::Light => 1,
            CardTheme::Dark => 2,
        };
        let card_theme = kit::segmented(
            cx,
            "card-theme",
            &["Match app", "Light", "Dark"],
            theme_ix,
            pick(&view, |settings, index| CardLayoutSettings {
                theme: [CardTheme::Auto, CardTheme::Light, CardTheme::Dark][index],
                ..settings.clone()
            }),
        );
        let glass = kit::switch_row(
            cx,
            "card-glass",
            "Glass effect",
            Some("Translucent card with blur, in clients that can blur"),
            settings.glass,
            {
                let view = view.clone();
                move |on, _, cx| {
                    view.update(cx, |this, cx| {
                        this.edit_layout(
                            |settings| CardLayoutSettings {
                                glass: on,
                                ..settings.clone()
                            },
                            cx,
                        )
                    })
                    .ok();
                }
            },
        );
        let calm = kit::switch_row(
            cx,
            "card-calm",
            "Calm card",
            Some("No hover animations"),
            settings.calm,
            {
                let view = view.clone();
                move |on, _, cx| {
                    view.update(cx, |this, cx| {
                        this.edit_layout(
                            |settings| CardLayoutSettings {
                                calm: on,
                                ..settings.clone()
                            },
                            cx,
                        )
                    })
                    .ok();
                }
            },
        );

        let big_layout = kit::segmented(
            cx,
            "big-layout",
            &["Expanded", "Tabs"],
            usize::from(settings.big.layout == CardLayout::Tabs),
            pick(&view, |settings, index| {
                let mut next = settings.clone();
                next.big.layout = [CardLayout::Expanded, CardLayout::Tabs][index];
                next
            }),
        );
        let banner_ix = match settings.big.banner {
            BigBanner::Normal => 0,
            BigBanner::Tall => 1,
            BigBanner::Hero => 2,
        };
        let big_banner = kit::segmented(
            cx,
            "big-banner",
            &["Normal", "Tall", "Extra tall"],
            banner_ix,
            pick(&view, |settings, index| {
                let mut next = settings.clone();
                next.big.banner = [BigBanner::Normal, BigBanner::Tall, BigBanner::Hero][index];
                next
            }),
        );
        let big_avatar = kit::segmented(
            cx,
            "big-avatar",
            &["Normal", "Large"],
            usize::from(settings.big.large_avatar),
            pick(&view, |settings, index| {
                let mut next = settings.clone();
                next.big.large_avatar = index == 1;
                next
            }),
        );

        let modules = ordered_modules(&settings, settings.layout);
        let count = modules.len();
        let rows: Vec<AnyElement> = modules
            .into_iter()
            .enumerate()
            .map(|(index, module)| {
                let shown = !settings.hidden.contains(&module);
                let arrow = |id: &'static str, glyph: Icon, by: isize, enabled: bool| {
                    let button = kit::icon_square(cx, ElementId::named_usize(id, index), glyph);
                    if enabled {
                        button
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.edit_layout(|settings| move_module(settings, index, by), cx)
                            }))
                            .into_any_element()
                    } else {
                        button.opacity(0.4).cursor_default().into_any_element()
                    }
                };
                let toggle = {
                    let view = view.clone();
                    kit::switch(
                        cx,
                        ElementId::named_usize("module-shown", index),
                        shown,
                        move |on, _, cx| {
                            view.update(cx, |this, cx| {
                                this.edit_layout(
                                    |settings| set_module_shown(settings, module, on),
                                    cx,
                                )
                            })
                            .ok();
                        },
                    )
                };
                h_flex()
                    .w_full()
                    .gap(px(8.))
                    .py(px(4.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(fs(13.))
                            .when(!shown, |el| el.opacity(0.55))
                            .child(module_label(module)),
                    )
                    .child(arrow("module-up", Icon::ArrowTop, -1, index > 0))
                    .child(arrow(
                        "module-down",
                        Icon::ArrowBottom,
                        1,
                        index + 1 < count,
                    ))
                    .child(toggle)
                    .into_any_element()
            })
            .collect();
        let module_hint = match settings.layout {
            CardLayout::Compact => {
                Some("The compact layout only shows the bio. Pick another layout for more modules.")
            }
            CardLayout::Tabs => Some(
                "In the tab layout the modules are grouped into tabs; the order applies inside a tab.",
            ),
            _ => None,
        };

        v_flex()
            .gap(px(16.))
            .child(tiles)
            .child(labelled(cx, "Card theme", card_theme))
            .child(glass)
            .child(calm)
            .child(labelled(cx, "Big profile layout", big_layout))
            .child(labelled(cx, "Big profile banner", big_banner))
            .child(labelled(cx, "Big profile picture", big_avatar))
            .child(labelled(
                cx,
                "Modules",
                v_flex().children(rows).into_any_element(),
            ))
            .children(module_hint.map(|hint| kit::hint(cx, hint)))
            .into_any_element()
    }

    fn identity_tab(
        &self,
        stored: &UserProfile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let chosen = self.profile.color.read(cx).value().trim().to_owned();
        let preview = preview_profile(stored, &self.profile.form(cx));
        let swatches: Vec<_> = COLOR_PRESETS
            .iter()
            .enumerate()
            .map(|(ix, preset)| {
                let selected = chosen.eq_ignore_ascii_case(preset);
                div()
                    .id(ElementId::named_usize("color-preset", ix))
                    .size(px(22.))
                    .rounded_full()
                    .cursor_pointer()
                    .border_2()
                    .border_color(if selected {
                        theme.foreground
                    } else {
                        gpui::transparent_black()
                    })
                    .bg(parse_color(preset).unwrap_or(theme.primary))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_name_color(preset, window, cx);
                    }))
            })
            .collect();
        let automatic = button(
            cx,
            "color-auto",
            "Automatic",
            Tone::Quiet,
            cx.listener(|this, _, window, cx| this.set_name_color("", window, cx)),
        );
        // The name as others see it, in both modes.
        let sample = |theme: Theme, label: &'static str| {
            let style = resolve_name_style(
                preview.diddy.as_ref().and_then(|d| d.name_style.as_ref()),
                &theme,
            );
            v_flex()
                .flex_1()
                .h(px(96.))
                .items_center()
                .justify_center()
                .gap(px(4.))
                .bg(theme.background)
                .text_color(theme.foreground)
                .child(
                    div()
                        .max_w_full()
                        .text_size(fs(22.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(styled_name(
                            preview.name().to_owned(),
                            &style,
                            Some(name_color(&stored.user_id, Some(&preview), &theme)),
                        )),
                )
                .child(div().text_size(fs(12.)).opacity(0.7).child(label))
        };
        let samples = h_flex()
            .w_full()
            .overflow_hidden()
            .rounded(px(12.))
            .border_1()
            .border_color(theme.border)
            .child(sample(Theme::light(None), "Light"))
            .child(sample(Theme::dark(None), "Dark"));

        // Name style: font, effect, bold, italic.
        let style = self.profile.style.clone();
        let fonts: Vec<SharedString> = NAME_FONTS
            .iter()
            .map(|(_, label)| (*label).into())
            .collect();
        let font_ix = NAME_FONTS
            .iter()
            .position(|(id, _)| *id == style.font)
            .unwrap_or(0);
        let view = cx.weak_entity();
        let font = kit::select(
            cx,
            window,
            "name-font",
            &fonts,
            font_ix,
            move |index, _, cx| {
                view.update(cx, |this, cx| {
                    this.profile.style.font = NAME_FONTS[index].0.to_owned();
                    cx.notify();
                })
                .ok();
            },
        );
        let effect_labels: Vec<&str> = NAME_EFFECTS.iter().map(|(_, label)| *label).collect();
        let effect_ix = NAME_EFFECTS
            .iter()
            .position(|(id, _)| *id == style.effect)
            .unwrap_or(0);
        let effects = kit::segmented(cx, "name-effect", &effect_labels, effect_ix, {
            let view = cx.weak_entity();
            move |index, _, cx| {
                view.update(cx, |this, cx| {
                    this.profile.style.effect = NAME_EFFECTS[index].0.to_owned();
                    cx.notify();
                })
                .ok();
            }
        });
        let toggle = |cx: &mut Context<Self>, id: &'static str, on: bool, bold: bool| {
            let view = cx.weak_entity();
            kit::switch(cx, id, on, move |value, _, cx| {
                view.update(cx, |this, cx| {
                    if bold {
                        this.profile.style.bold = value;
                    } else {
                        this.profile.style.italic = value;
                    }
                    cx.notify();
                })
                .ok();
            })
        };
        let bold = toggle(cx, "name-bold", style.bold, true);
        let italic = toggle(cx, "name-italic", style.italic, false);
        let style_card = v_flex()
            .gap(px(12.))
            .child(labelled(cx, "Font", font))
            .child(labelled(cx, "Effect", effects))
            .child(labelled(cx, "Bold", bold))
            .child(labelled(cx, "Italic", italic))
            .into_any_element();

        // Name colour: a solid colour or a gradient.
        let fill = kit::segmented(
            cx,
            "name-fill",
            &["Solid", "Gradient"],
            usize::from(style.gradient),
            {
                let view = cx.weak_entity();
                move |index, window, cx| {
                    view.update(cx, |this, cx| {
                        this.set_gradient(index == 1, window, cx);
                    })
                    .ok();
                }
            },
        );
        let fill_controls = if style.gradient {
            let swatch = |value: String| {
                div()
                    .flex_none()
                    .size(px(24.))
                    .rounded_full()
                    .border_1()
                    .border_color(theme.border)
                    .bg(parse_color(&value).unwrap_or(theme.secondary))
            };
            let from = self.profile.gradient_from.read(cx).value().to_owned();
            let to = self.profile.gradient_to.read(cx).value().to_owned();
            v_flex()
                .gap(px(12.))
                .child(labelled(
                    cx,
                    "Gradient start",
                    h_flex()
                        .gap(px(8.))
                        .child(swatch(from))
                        .child(kit::field(cx, self.profile.gradient_from.clone()))
                        .into_any_element(),
                ))
                .child(labelled(
                    cx,
                    "Gradient end",
                    h_flex()
                        .gap(px(8.))
                        .child(swatch(to))
                        .child(kit::field(cx, self.profile.gradient_to.clone()))
                        .into_any_element(),
                ))
                .child(labelled(
                    cx,
                    "Angle (degrees)",
                    kit::field(cx, self.profile.gradient_angle.clone()),
                ))
                .into_any_element()
        } else {
            v_flex()
                .gap(px(8.))
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap(px(6.))
                        .children(swatches)
                        .child(automatic),
                )
                .child(kit::field(cx, self.profile.color.clone()))
                .into_any_element()
        };

        v_flex()
            .gap(px(12.))
            .child(labelled(
                cx,
                "Display name",
                kit::field(cx, self.profile.name.clone()),
            ))
            .child(labelled(
                cx,
                "Pronouns",
                kit::field(cx, self.profile.pronouns.clone()),
            ))
            .child(samples)
            .child(labelled(cx, "Name style", style_card))
            .child(labelled(cx, "Fill", fill))
            .child(labelled(cx, "Name colour", fill_controls))
            .into_any_element()
    }

    /// Switches the name between a solid colour and a gradient. A gradient
    /// starts at the colour that was chosen; back to solid, the colour is
    /// "Automatic" until one is picked.
    fn set_gradient(&mut self, gradient: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.profile.style.gradient == gradient {
            return;
        }
        self.profile.style.gradient = gradient;
        if gradient {
            let chosen = self.profile.color.read(cx).value().trim().to_owned();
            if diddy_core::profile::safe_color(&chosen).is_some() {
                self.profile
                    .gradient_from
                    .update(cx, |input, cx| input.set_value(chosen, window, cx));
            }
        } else {
            self.profile
                .color
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.profile.error = None;
        cx.notify();
    }

    fn set_name_color(&mut self, color: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.profile
            .color
            .update(cx, |input, cx| input.set_value(color, window, cx));
        self.profile.error = None;
        cx.notify();
    }

    fn card_tab(&self, stored: &UserProfile, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let current = stored.diddy.as_ref().and_then(|d| d.banner_mxc());
        let picture = match &self.profile.banner {
            Picture::Keep => current.and_then(|uri| images::banner(uri, cx)),
            Picture::Remove => None,
            Picture::Replace(picked) => Some(picked.preview.clone()),
        };
        let has_banner = match &self.profile.banner {
            Picture::Keep => current.is_some(),
            Picture::Remove => false,
            Picture::Replace(_) => true,
        };
        let banner = match picture {
            Some(picture) => img(ImageSource::from(picture))
                .w_full()
                .h(px(120.))
                .rounded(px(12.))
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            None => h_flex()
                .w_full()
                .h(px(120.))
                .justify_center()
                .rounded(px(12.))
                .border_1()
                .border_color(theme.border)
                .text_color(theme.muted_foreground)
                .child(if has_banner {
                    "Loading banner…"
                } else {
                    "No banner"
                })
                .into_any_element(),
        };
        let choose = button(
            cx,
            "pick-banner",
            "Choose picture…",
            Tone::Secondary,
            cx.listener(|this, _, _, cx| this.pick_picture(Slot::Banner, cx)),
        );
        let remove = has_banner.then(|| {
            button(
                cx,
                "remove-banner",
                "Remove",
                Tone::Quiet,
                cx.listener(|this, _, _, cx| {
                    this.profile.banner = Picture::Remove;
                    cx.notify();
                }),
            )
        });
        v_flex()
            .gap(px(12.))
            .child(banner)
            .child(h_flex().gap(px(8.)).child(choose).children(remove))
            .into_any_element()
    }

    fn avatar_tab(&self, stored: &UserProfile, cx: &mut Context<Self>) -> AnyElement {
        let avatar = match &self.profile.avatar {
            Picture::Replace(picked) => img(ImageSource::from(picked.preview.clone()))
                .size(px(96.))
                .rounded_full()
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            edit => Avatar::new(stored.name().to_owned())
                .seed(stored.user_id.clone())
                .image(
                    stored
                        .avatar_url
                        .clone()
                        .filter(|_| matches!(edit, Picture::Keep)),
                )
                .size(px(96.))
                .into_any_element(),
        };
        let has_avatar = match &self.profile.avatar {
            Picture::Keep => stored.avatar_url.is_some(),
            Picture::Remove => false,
            Picture::Replace(_) => true,
        };
        let choose = button(
            cx,
            "pick-avatar",
            "Choose picture…",
            Tone::Secondary,
            cx.listener(|this, _, _, cx| this.pick_picture(Slot::Avatar, cx)),
        );
        let remove = has_avatar.then(|| {
            button(
                cx,
                "remove-avatar",
                "Remove",
                Tone::Quiet,
                cx.listener(|this, _, _, cx| {
                    this.profile.avatar = Picture::Remove;
                    cx.notify();
                }),
            )
        });
        h_flex()
            .gap(px(16.))
            .child(avatar)
            .child(choose)
            .children(remove)
            .into_any_element()
    }

    fn about_tab(&self, stored: &UserProfile, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let bio_chars = self.profile.bio.read(cx).value().trim().chars().count();
        let bio = labelled(
            cx,
            "Bio",
            v_flex()
                .gap(px(4.))
                .child(kit::field(cx, self.profile.bio.clone()))
                .child(
                    div()
                        .text_size(fs(12.))
                        .text_color(if bio_chars > MAX_BIO_CHARS {
                            theme.danger
                        } else {
                            theme.muted_foreground
                        })
                        .child(format!("{bio_chars}/{MAX_BIO_CHARS}")),
                )
                .into_any_element(),
        );
        let rows: Vec<AnyElement> = self
            .profile
            .links
            .iter()
            .map(|row| kit::field(cx, row.clone()))
            .collect();
        let links = labelled(
            cx,
            "Links",
            v_flex().gap(px(6.)).children(rows).into_any_element(),
        );
        let badges = self
            .state
            .read(cx)
            .profile(&stored.user_id)
            .map(|profile| profile.badges.clone())
            .unwrap_or_default();
        let chips: Vec<AnyElement> = badges
            .into_iter()
            .enumerate()
            .map(|(ix, badge)| {
                let shown = self.profile.shown_badges.contains(&badge.id);
                let label = match &badge.emoji {
                    Some(emoji) => format!("{emoji} {}", badge.name),
                    None => badge.name.clone(),
                };
                let id = badge.id;
                div()
                    .id(ElementId::named_usize("badge-toggle", ix))
                    .px(px(10.))
                    .py(px(4.))
                    .rounded_full()
                    .border_1()
                    .border_color(if shown { theme.primary } else { theme.border })
                    .when(shown, |el| el.bg(theme.primary_container))
                    .text_size(fs(12.))
                    .cursor_pointer()
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !toggle_badge(&mut this.profile.shown_badges, &id) {
                            this.profile.error = Some("At most four badges can be shown.".into());
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect();
        let badges = (!chips.is_empty()).then(|| {
            labelled(
                cx,
                "Badges shown first",
                h_flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(chips)
                    .into_any_element(),
            )
        });
        v_flex()
            .gap(px(12.))
            .child(bio)
            .child(links)
            .children(badges)
            .into_any_element()
    }

    fn preview_panel(&self, stored: &UserProfile, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let mut base = stored.clone();
        base.badges = state
            .profile(&stored.user_id)
            .map(|profile| profile.badges.clone())
            .unwrap_or_default();
        let presence = state.own_presence.presence;
        let status = state.own_presence.status_message.clone();
        let preview = preview_profile(&base, &self.profile.form(cx));
        let name = preview.name().to_owned();
        let card = card_body(
            CardData {
                user_id: &stored.user_id,
                profile: Some(&preview),
                fallback_name: &name,
                fallback_avatar: None,
                presence: Some(presence),
                status_message: status.as_deref(),
                avatar_preview: self.profile.avatar.preview(),
                banner_preview: self.profile.banner.preview(),
            },
            CardParts::default(),
            cx,
        );
        panel(cx)
            .child(heading(
                cx,
                Icon::Eye,
                "Preview",
                "Your unsaved changes, drawn as others see your card.",
            ))
            .child(
                div()
                    .w_full()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .child(card),
            )
            .into_any_element()
    }

    pub(super) fn profile_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let stored = match &self.profile.stored {
            None => {
                return vec![
                    h_flex()
                        .justify_center()
                        .child(Spinner::new())
                        .into_any_element(),
                ];
            }
            Some(Err(error)) => {
                let error = error.clone();
                let retry = button(
                    cx,
                    "profile-retry",
                    "Try again",
                    Tone::Secondary,
                    cx.listener(|this, _, window, cx| {
                        this.profile.stored = None;
                        this.refresh_profile(window, cx);
                        cx.notify();
                    }),
                );
                return vec![
                    kit::error_line(cx, error),
                    h_flex().child(retry).into_any_element(),
                ];
            }
            Some(Ok(stored)) => stored.clone(),
        };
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
        let (title, description) = match self.profile.tab {
            0 => ("Display name", "How your name looks to others."),
            1 => ("Card", "The banner of your profile card."),
            2 => ("Avatar", "The picture others see."),
            3 => ("About", "What you want to say about yourself."),
            _ => (
                "Layout variants",
                "How your profile card is shown to others. The preview shows it right away.",
            ),
        };
        let body = self.tab_body(&stored, window, cx);
        let editor = panel(cx)
            .child(heading(cx, Icon::Eye, title, description))
            .child(body);

        let preview = self.preview_panel(&stored, cx);
        let mut sections = vec![self.share_panel(cx)];
        if let Some(notice) = self.profile.notice.clone() {
            sections.push(kit::hint(cx, notice));
        }
        if let Some(error) = self.profile.error.clone() {
            sections.push(kit::error_line(cx, error));
        }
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
                        .child(editor),
                )
                .child(div().w(px(372.)).flex_none().child(preview))
                .into_any_element(),
        );
        sections
    }
}

fn picked_picture(upload: ImageUpload) -> Result<Picked, String> {
    let format = images::sniff_format(&upload.data)
        .ok_or_else(|| "This picture cannot be shown.".to_owned())?;
    let preview = Arc::new(Image::from_bytes(format, upload.data.clone()));
    Ok(Picked { upload, preview })
}

/// Reads an imported file, without reading more than a profile can be.
fn read_profile_file(path: &std::path::Path) -> Result<diddy_core::DiddyProfile, String> {
    use std::io::Read as _;
    let file =
        std::fs::File::open(path).map_err(|err| format!("The file could not be read: {err}"))?;
    let mut bytes = Vec::new();
    // One byte more than allowed tells "too big" without reading all of it.
    file.take(MAX_PROFILE_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| format!("The file could not be read: {err}"))?;
    if bytes.len() > MAX_PROFILE_FILE_BYTES {
        return Err("This file is too big to be a Diddy profile.".into());
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| "This is not a Diddy profile file (not valid JSON).".to_owned())?;
    import_profile(&text)
}

/// The name and the line under it of a layout tile, in the previous client's words.
fn layout_info(layout: CardLayout) -> (&'static str, &'static str) {
    match layout {
        CardLayout::Compact => ("Compact", "Minimal, space-saving."),
        CardLayout::Standard => ("Standard", "Balanced and familiar."),
        CardLayout::Expanded => ("Expanded", "More space for details."),
        CardLayout::Tabs => ("Tabs", "Organized in tabs."),
    }
}

fn module_label(module: CardModule) -> &'static str {
    match module {
        CardModule::About => "Facts",
        CardModule::Bio => "Bio",
        CardModule::Activity => "Activity",
        CardModule::Interests => "Interests",
        CardModule::Links => "Links",
        CardModule::SharedRooms => "Shared rooms",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str, contents: &[u8]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("diddy-profile-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn a_file_is_read_and_checked() {
        let ok = temp_file("ok.json", br#"{"v":1,"bio":"Hi"}"#);
        assert_eq!(read_profile_file(&ok).unwrap().bio.as_deref(), Some("Hi"));

        let big = temp_file("big.json", &vec![b'a'; MAX_PROFILE_FILE_BYTES + 10]);
        assert!(read_profile_file(&big).unwrap_err().contains("too big"));

        let binary = temp_file("binary.json", &[0xff, 0xfe, 0x00]);
        assert!(
            read_profile_file(&binary)
                .unwrap_err()
                .contains("not valid")
        );

        let missing = ok.with_file_name("missing.json");
        assert!(
            read_profile_file(&missing)
                .unwrap_err()
                .contains("could not be read")
        );
    }
}
