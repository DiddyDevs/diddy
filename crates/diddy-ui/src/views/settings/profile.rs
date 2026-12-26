mod badges;
mod decor;
mod mobile;

use std::sync::Arc;

use crate::native::FieldKind;
use crate::theme::img;
use diddy_core::profile::{
    Activity, ImagePos, MAX_LINKS, MAX_SHOWN_BADGES, OPTIONS_ROOM_NAME, TOPIC_TAG,
};
use diddy_core::profile_decor::{Decorations, fit_card_width, profile_effect, profile_frame};
use diddy_core::profile_layout::{
    BigBanner, CardLayout, CardLayoutSettings, CardModule, CardTheme, move_module, ordered_modules,
    set_module_shown,
};
use diddy_core::{ImageUpload, Presence, PresenceSettings, UserProfile};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, ElementId, Entity, FontWeight, Hsla, ImageSource, ObjectFit,
    PathPromptOptions, RenderImage, SharedString, Window, div, px,
};

use self::decor::Crop;
use super::cells::{self, Cell, Cells, pt};
use super::kit::{self, Tone, button, disabled_button, fs};
use super::{SHEET_INSET, SIDEBAR_WIDTH, SettingsView, layout::Screen, search};
use crate::components::{
    Avatar, Button, IconButton, InputEvent, STATUS_OPTIONS, Spinner, TextInput, focus, h_flex,
    icon, v_flex,
};
use crate::icons::Icon;
use crate::images;
use crate::name_style_model::resolve_name_style;
use crate::onboarding_profile_model::NAME_FONTS;
use crate::phone_model::TOUCH_TARGET;
use crate::profile_card_model::{CARD_WIDTH, LARGE_CARD_WIDTH};
use crate::profile_editor_model::{
    COLUMN_GAP, ColourField, EditorLayout, EditorTab, PREVIEW_COLUMN, PreviewTarget, badge_summary,
    bio_count, changed_tabs, colour_fields, interest_count, link_removable, module_hint,
    module_note, modules_apply, preview_target_for_layout_change, preview_target_for_tab,
    sticky_editor_layout, unsaved_line,
};
use crate::profile_model::{
    ActivityForm, COLOR_PRESETS, FactsForm, HeaderForm, MAX_PROFILE_FILE_BYTES, NAME_EFFECTS,
    PROFILE_FILE_NAME, PictureEdit, ProfileForm, StyleForm, activity_kind_label, export_profile,
    import_profile, name_color, parse_color, preview_profile, profile_update, toggle_badge,
};
use crate::theme::{ActiveTheme as _, Theme, radius};
use crate::views::profile_card::{
    CardData, CardParts, activity_icon, card_body, card_surface, card_theme,
};
use crate::views::profile_decor::{effect_overlay, framed, nameplate_backdrop, nameplate_of};
use crate::views::styled_name::styled_name;

/// Widest the page gets; it is centred in wider windows.
const PAGE_MAX_WIDTH: f32 = 1240.;
/// Room the save bar takes at the bottom of the page.
const SAVE_BAR_ROOM: f32 = 80.;

/// A picture the user chose, not uploaded yet.
struct Picked {
    upload: ImageUpload,
    preview: Arc<RenderImage>,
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

    fn preview(&self) -> Option<Arc<RenderImage>> {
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
    tab: EditorTab,
    /// What the preview column draws.
    preview: PreviewTarget,
    /// The page layout last shown; `None` before the first frame.
    page_layout: Option<EditorLayout>,
    /// `None` while loading.
    stored: Option<Result<Box<UserProfile>, SharedString>>,
    name: Entity<TextInput>,
    color: Entity<TextInput>,
    header_from: Entity<TextInput>,
    header_to: Entity<TextInput>,
    header_angle: Entity<TextInput>,
    accent: Entity<TextInput>,
    initial_status: PresenceSettings,
    presence: Presence,
    status: Entity<TextInput>,
    share_version: bool,
    data_rooms: Vec<diddy_core::profile::ProfileDataRoom>,
    bio: Entity<TextInput>,
    pronouns: Entity<TextInput>,
    location: Entity<TextInput>,
    age: Entity<TextInput>,
    education: Entity<TextInput>,
    work: Entity<TextInput>,
    interests: Entity<TextInput>,
    activity_kind: &'static str,
    activity: Entity<TextInput>,
    activity_detail: Entity<TextInput>,
    /// One per link, and an empty one to add another.
    links: Vec<Entity<TextInput>>,
    shown_badges: Vec<String>,
    badges: badges::BadgeEditor,
    layout: CardLayoutSettings,
    /// Font, effect, weight, slant and the kind of fill; the gradient's
    /// colours and angle are the inputs below.
    style: StyleForm,
    gradient_from: Entity<TextInput>,
    gradient_to: Entity<TextInput>,
    gradient_angle: Entity<TextInput>,
    avatar: Picture,
    banner: Picture,
    banner_pos: Option<ImagePos>,
    /// The nameplate, effect and frame as edited.
    decor: Decorations,
    /// The decoration whose import is being uploaded.
    importing: Option<diddy_core::profile_decor::Slot>,
    /// The nameplate's colour wash, as hex (#599).
    plate_color: Entity<TextInput>,
    /// A drag on a "Visible part" editor: where it started, and the position
    /// then.
    crop_drag: Option<decor::CropDrag>,
    /// When the preview opened, for the timing of an uploaded effect, and the
    /// redraw its next change needs.
    preview_opened: web_time::Instant,
    effect_tick: Option<gpui::Task<()>>,
    room_name: Entity<TextInput>,
    /// The room that carries the card to others; `None` while unknown.
    data_room: Option<Option<SharedString>>,
    creating: bool,
    saving: bool,
    pub(super) error: Option<SharedString>,
    /// Saved, but with something the user should know.
    pub(super) notice: Option<SharedString>,
    picture_menu: bool,
}

fn input(
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) -> Entity<TextInput> {
    let input = cx.new(|cx| {
        TextInput::new(window, cx)
            .kind(FieldKind::Prose)
            .placeholder(placeholder)
            .bare(true)
            .text_size(kit::field_size(cx))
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
    pub(super) fn is_unfinished(&self, cx: &App) -> bool {
        self.saving || self.creating || self.importing.is_some() || self.is_dirty(cx)
    }

    pub fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let room_name = input(OPTIONS_ROOM_NAME, window, cx);
        room_name.update(cx, |input, cx| {
            input.set_value(OPTIONS_ROOM_NAME, window, cx)
        });
        Self {
            tab: EditorTab::Identity,
            preview: PreviewTarget::Card,
            page_layout: None,
            stored: None,
            name: input(diddy_i18n::t!("Display name"), window, cx),
            color: input(diddy_i18n::t!("Automatic, or #rrggbb"), window, cx),
            header_from: input("#3a3f5c", window, cx),
            header_to: input("#3a3f5c", window, cx),
            header_angle: input("135", window, cx),
            accent: input("#7aa2f7", window, cx),
            initial_status: PresenceSettings::default(),
            presence: Presence::Online,
            status: input(diddy_i18n::t!("Set a status message"), window, cx),
            share_version: false,
            data_rooms: Vec::new(),
            bio: input(diddy_i18n::t!("A few words about you"), window, cx),
            pronouns: input(diddy_i18n::t!("Pronouns"), window, cx),
            location: input(diddy_i18n::t!("Where you live"), window, cx),
            age: input("27", window, cx),
            education: input(diddy_i18n::t!("Your school or studies"), window, cx),
            work: input(diddy_i18n::t!("Your job"), window, cx),
            interests: input(diddy_i18n::t!("Gardening, music, films"), window, cx),
            activity_kind: "custom",
            activity: input(diddy_i18n::t!("A song, a game, a project"), window, cx),
            activity_detail: input(
                diddy_i18n::t!("The artist, the level, the plan"),
                window,
                cx,
            ),
            links: Vec::new(),
            shown_badges: Vec::new(),
            badges: badges::BadgeEditor::new(window, cx),
            layout: CardLayoutSettings::default(),
            style: StyleForm::default(),
            gradient_from: input("#7aa2f7", window, cx),
            gradient_to: input("#c084fc", window, cx),
            gradient_angle: input("90", window, cx),
            avatar: Picture::Keep,
            banner: Picture::Keep,
            banner_pos: None,
            decor: Decorations::default(),
            importing: None,
            plate_color: decor::plate_color_input(window, cx),
            crop_drag: None,
            preview_opened: web_time::Instant::now(),
            effect_tick: None,
            room_name,
            data_room: None,
            creating: false,
            saving: false,
            error: None,
            notice: None,
            picture_menu: false,
        }
    }

    /// Forgets everything loaded, when the settings open.
    pub fn reset(&mut self) {
        self.stored = None;
        self.data_room = None;
        self.data_rooms.clear();
        self.error = None;
        self.notice = None;
        self.picture_menu = false;
        self.avatar = Picture::Keep;
        self.banner = Picture::Keep;
        self.decor = Decorations::default();
        self.importing = None;
        self.preview_opened = web_time::Instant::now();
    }

    pub(super) fn drop_images(&mut self, cx: &mut App) {
        for picture in [&mut self.avatar, &mut self.banner] {
            if let Picture::Replace(picked) = std::mem::take(picture) {
                cx.drop_image(picked.preview, None);
            }
        }
    }

    fn form(&self, cx: &App) -> ProfileForm {
        let value = |input: &Entity<TextInput>| input.read(cx).value().to_owned();
        ProfileForm {
            name: value(&self.name),
            color: value(&self.color),
            header: HeaderForm {
                from: value(&self.header_from),
                to: value(&self.header_to),
                angle: value(&self.header_angle),
                accent: value(&self.accent),
            },
            share_version: self.share_version,
            bio: value(&self.bio),
            pronouns: value(&self.pronouns),
            facts: FactsForm {
                location: value(&self.location),
                age: value(&self.age),
                education: value(&self.education),
                work: value(&self.work),
            },
            interests: value(&self.interests),
            activity: ActivityForm {
                kind: self.activity_kind,
                text: value(&self.activity),
                detail: value(&self.activity_detail),
            },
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
            banner_pos: self.banner_pos,
            decor: self.decor.clone(),
        }
    }

    fn edited_status(&self, cx: &App) -> Option<PresenceSettings> {
        crate::profile_editor_model::edited_status(
            &self.initial_status,
            self.presence,
            self.status.read(cx).value(),
        )
    }

    /// Whether there is something to save (or to correct first).
    fn is_dirty(&self, cx: &App) -> bool {
        let Some(Ok(stored)) = &self.stored else {
            return false;
        };
        self.edited_status(cx).is_some()
            || !matches!(
                profile_update(stored, &self.form(cx), diddy_core::Presence::Online),
                Ok(None)
            )
    }
}

/// Insets for a profile section on phones, compact windows and wide windows.
fn panel(cx: &App, compact: bool) -> gpui::Div {
    let theme = cx.theme();
    let card = v_flex()
        .w_full()
        .min_w_0()
        .p(px(if compact { 16. } else { 24. }))
        .gap(px(16.))
        .bg(kit::card_fill(theme));
    if crate::state::on_phone(cx) {
        return card.p(px(14.)).gap(px(12.)).rounded(px(cells::RADIUS));
    }
    card.rounded(radius::CARD)
        .border_1()
        .border_color(theme.border)
}

fn heading(cx: &App, glyph: Icon, title: &str, description: &str) -> AnyElement {
    heading_with(cx, glyph, title, description, None)
}

/// A section card's header: icon tile, title and description, and a control
/// on the right.
fn heading_with(
    cx: &App,
    glyph: Icon,
    title: &str,
    description: &str,
    action: Option<AnyElement>,
) -> AnyElement {
    let theme = cx.theme();
    if crate::state::on_phone(cx) {
        // No room for the action beside the text, and no need for a sign.
        return v_flex()
            .w_full()
            .gap(px(2.))
            .child(
                div()
                    .text_size(pt(15.))
                    .line_height(pt(20.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(title.to_owned()),
            )
            .child(
                div()
                    .text_size(pt(13.))
                    .line_height(pt(18.))
                    .text_color(theme.muted_foreground)
                    .child(description.to_owned()),
            )
            .children(action.map(|action| h_flex().pt(px(10.)).child(action)))
            .into_any_element();
    }
    let heading = h_flex()
        .w_full()
        .rounded(px(4.))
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
            // card instead of running past its right edge.
            v_flex()
                .flex_1()
                .min_w_0()
                .min_h(px(36.))
                .justify_center()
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
        .children(action.map(|action| {
            h_flex()
                .flex_none()
                .min_h(px(36.))
                .items_center()
                .child(action)
        }));
    kit::marked(cx, title, heading).into_any_element()
}

/// One field of a card (`Field`): the label, and a hint under it, on the
/// left of the control; above it on a compact page.
fn field_row(
    cx: &App,
    label: &'static str,
    hint: Option<&'static str>,
    control: AnyElement,
    compact: bool,
) -> AnyElement {
    let theme = cx.theme();
    let phone = crate::state::on_phone(cx);
    let title = label;
    let label = v_flex()
        .min_w_0()
        .gap(px(2.))
        .child(
            div()
                .map(|el| {
                    if phone {
                        el.text_size(pt(15.)).line_height(pt(20.))
                    } else {
                        el.text_size(fs(13.))
                            .line_height(fs(18.))
                            .font_weight(FontWeight::MEDIUM)
                    }
                })
                .child(label),
        )
        .children(hint.map(|hint| {
            div()
                .text_size(if phone { pt(13.) } else { fs(12.) })
                .line_height(if phone { pt(18.) } else { fs(16.) })
                .text_color(theme.muted_foreground)
                .child(hint)
        }));
    let row = if compact {
        v_flex().w_full().gap(px(8.)).child(label).child(control)
    } else {
        h_flex()
            .w_full()
            .min_h(px(36.))
            .gap(px(16.))
            .child(label.w(px(136.)).flex_none())
            .child(div().flex_1().min_w_0().child(control))
    };
    kit::marked(cx, title, row.rounded(px(4.))).into_any_element()
}

/// The "used/most" line under a field.
fn counter((count, over): (String, bool), theme: &Theme) -> AnyElement {
    let color = if over {
        theme.danger
    } else {
        theme.muted_foreground
    };
    h_flex()
        .justify_end()
        .child(div().text_size(fs(12.)).text_color(color).child(count))
        .into_any_element()
}

/// A field that is a switch, which stays at the end of its line on a phone.
fn switch_field(
    cx: &App,
    label: &'static str,
    hint: Option<&'static str>,
    switch: AnyElement,
    compact: bool,
) -> AnyElement {
    if !crate::state::on_phone(cx) {
        return field_row(cx, label, hint, switch, compact);
    }
    h_flex()
        .w_full()
        .gap(px(12.))
        .min_h(px(TOUCH_TARGET))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .text_size(pt(17.))
                .line_height(pt(22.))
                .child(label)
                .children(hint.map(|text| {
                    div()
                        .text_size(pt(13.))
                        .line_height(pt(18.))
                        .text_color(cx.theme().muted_foreground)
                        .child(text)
                })),
        )
        .child(switch)
        .into_any_element()
}

/// A hex colour field with a dot of the colour typed, or of `fallback`
/// while it is empty or not a colour.
fn colour_input(cx: &App, input: Entity<TextInput>, fallback: Option<Hsla>) -> AnyElement {
    let theme = cx.theme();
    let typed = parse_color(input.read(cx).value());
    h_flex()
        .w_full()
        .gap(px(8.))
        .child(
            div()
                .flex_none()
                .size(px(24.))
                .rounded_full()
                .border_1()
                .border_color(theme.border)
                .bg(typed.or(fallback).unwrap_or(theme.secondary)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .max_w(px(240.))
                .child(kit::field(cx, input)),
        )
        .into_any_element()
}

impl SettingsView {
    /// Loads the profile for the editor. Unsaved changes stay.
    pub(super) fn refresh_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.profile.tab == EditorTab::About {
            self.load_badges(cx);
        }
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
        let data_room = core.profile_data_rooms();
        cx.spawn_in(window, async move |this, cx| {
            let profile = profile.await;
            let data_room = data_room.await;
            this.update_in(cx, |this, window, cx| {
                // `None`: unknown, e.g. signed out meanwhile.
                if let Ok(rooms) = data_room {
                    this.profile.data_room = Some(rooms.first().map(|r| r.name.clone().into()));
                    this.profile.data_rooms = rooms;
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
        let status = self.state.read(cx).own_presence.clone();
        self.profile.presence = status.presence;
        self.profile.status.update(cx, |input, cx| {
            input.set_value(
                status.status_message.clone().unwrap_or_default(),
                window,
                cx,
            )
        });
        self.profile.initial_status = status;
        self.profile.avatar = Picture::Keep;
        self.profile.banner = Picture::Keep;
        self.profile.banner_pos = profile.diddy.as_ref().and_then(|d| d.banner_pos());
        self.profile.stored = Some(Ok(profile));
        self.add_link_row(window, cx);
    }

    /// Puts the text fields, links, shown badges, name style and card layout
    /// of `form` into the editor.
    fn fill_fields(&mut self, form: ProfileForm, window: &mut Window, cx: &mut Context<Self>) {
        for (input, value) in [
            (&self.profile.name, form.name),
            (&self.profile.color, form.color),
            (&self.profile.header_from, form.header.from),
            (&self.profile.header_to, form.header.to),
            (&self.profile.header_angle, form.header.angle),
            (&self.profile.accent, form.header.accent),
            (&self.profile.bio, form.bio),
            (&self.profile.pronouns, form.pronouns),
            (&self.profile.location, form.facts.location),
            (&self.profile.age, form.facts.age),
            (&self.profile.education, form.facts.education),
            (&self.profile.work, form.facts.work),
            (&self.profile.interests, form.interests),
            (&self.profile.activity, form.activity.text),
            (&self.profile.activity_detail, form.activity.detail),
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
        self.profile.activity_kind = form.activity.kind;
        self.profile.share_version = form.share_version;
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
        self.profile.decor = form.decor;
        self.profile.crop_drag = None;
        let plate_color = self
            .profile
            .decor
            .nameplate()
            .and_then(|plate| plate.color)
            .unwrap_or_default();
        self.profile
            .plate_color
            .update(cx, |input, cx| input.set_value(plate_color, window, cx));
    }

    /// Drops a link row; an empty one follows if another link fits.
    fn remove_link_row(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index < self.profile.links.len() {
            self.profile.links.remove(index);
        }
        self.profile.error = None;
        self.profile.notice = None;
        self.add_link_row(window, cx);
        cx.notify();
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
        let status = self.profile.edited_status(cx);
        let presence = status.as_ref().unwrap_or(&state.own_presence).presence;
        let update = match profile_update(stored, &self.profile.form(cx), presence) {
            Ok(None) if status.is_none() => return,
            Ok(update) => update,
            Err(message) => {
                self.profile.error = Some(message.into());
                if let Some(scroll) = self.page_scroll() {
                    scroll.set_offset(Default::default());
                }
                cx.notify();
                return;
            }
        };
        // Name and picture are visible to everyone; the rest needs a room.
        let has_extras = update.as_ref().is_some_and(|update| update.diddy.is_some());
        let core = state.core().clone();
        let request = async move {
            let outcome = match update {
                Some(update) => core.update_own_profile(update).await?,
                None => diddy_core::SaveOutcome { shared_rooms: 0 },
            };
            if let Some(status) = status {
                core.set_presence(status.presence, status.status_message)
                    .await?;
            }
            Ok::<_, anyhow::Error>(outcome)
        };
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
                                diddy_i18n::t!(
                                    "Saved to your account. Others see your colour, banner and bio once you share a room for profile cards with them."
                                )
                                .into(),
                            );
                        }
                        this.load_profile(true, window, cx);
                        // The Account page shows name and picture too.
                        this.account.refresh(&this.state, window, cx);
                    }
                    Err(err) => {
                        this.profile.error = Some(format!("{err:#}").into());
                        if let Some(scroll) = this.page_scroll() {
                            scroll.set_offset(Default::default());
                        }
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
        let prompt = crate::choose_place(cx, PROFILE_FILE_NAME);
        cx.spawn_in(window, async move |this, cx| {
            let path = match prompt.await {
                Ok(Ok(Some(path))) => path,
                Ok(Err(err)) => {
                    this.update(cx, |this, cx| {
                        this.profile.error = Some(
                            diddy_i18n::t!(
                                "Could not open the file dialog: {{error}}",
                                error = format!("{:#}", err)
                            )
                            .into(),
                        );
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
                .background_spawn(async move { diddy_core::chosen_files::write(&path, text) })
                .await;
            this.update(cx, |this, cx| {
                this.profile.notice = None;
                this.profile.error = None;
                match written {
                    Ok(()) => {
                        this.profile.notice = Some(
                            diddy_i18n::t!("Saved to {{path}}.", path = shown.display()).into(),
                        );
                    }
                    Err(err) => {
                        this.profile.error = Some(
                            diddy_i18n::t!("The file could not be saved: {{error}}", error = err)
                                .into(),
                        );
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
        let picked = crate::choose_files(
            cx,
            PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some(diddy_i18n::t!("Import profile").into()),
            },
        );
        cx.spawn_in(window, async move |this, cx| {
            let path = match picked.await {
                Ok(Ok(paths)) => paths.and_then(|paths| paths.into_iter().next()),
                Ok(Err(err)) => {
                    this.update(cx, |this, cx| {
                        this.profile.error = Some(
                            diddy_i18n::t!(
                                "Could not open the file dialog: {{error}}",
                                error = format!("{:#}", err)
                            )
                            .into(),
                        );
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
                        this.profile.notice = Some(
                            diddy_i18n::t!(
                                "Imported. Check the preview, then press Save changes to keep it."
                            )
                            .into(),
                        );
                    }
                    Err(message) => this.profile.error = Some(message.into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// "Reset to default": empties colour, bio, facts, links, shown badges and
    /// the rest of the customisation in the editor; nothing is saved until the user presses Save.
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
        let picked = crate::choose_picture(cx);
        cx.spawn(async move |this, cx| {
            let path = match picked.await {
                Ok(Ok(paths)) => paths.and_then(|paths| paths.into_iter().next()),
                Ok(Err(err)) => {
                    this.update(cx, |this, cx| {
                        this.profile.error = Some(
                            diddy_i18n::t!(
                                "Could not open the file dialog: {{error}}",
                                error = format!("{:#}", err)
                            )
                            .into(),
                        );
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
                .background_spawn(async move { ImageUpload::read(&path).and_then(picked_picture) })
                .await;
            this.update(cx, |this, cx| {
                match read {
                    Ok(picked) => {
                        this.profile.error = None;
                        this.profile.notice = None;
                        match slot {
                            Slot::Avatar => this.profile.avatar = Picture::Replace(picked),
                            Slot::Banner => {
                                this.profile.banner = Picture::Replace(picked);
                                this.profile.banner_pos = None;
                            }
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

    /// The buttons of the page header; Save and Discard are on the save bar.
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
                diddy_i18n::t!("Export"),
                !busy,
                Self::export_profile_file,
            ));
            buttons.push(transfer(
                cx,
                "profile-import",
                diddy_i18n::t!("Import"),
                !busy,
                Self::import_profile_file,
            ));
            buttons.push(transfer(
                cx,
                "profile-reset",
                diddy_i18n::t!("Reset to Default"),
                can_reset,
                Self::reset_profile,
            ));
        }
        buttons
    }

    /// The card that sets up sharing, while there is no room for profile
    /// cards yet.
    fn share_setup(&self, compact: bool, cx: &mut Context<Self>) -> AnyElement {
        let create = if self.profile.creating {
            disabled_button(
                cx,
                "profile-create-room",
                diddy_i18n::t!("Creating…"),
                Tone::Primary,
            )
            .into_any_element()
        } else {
            button(
                cx,
                "profile-create-room",
                diddy_i18n::t!("Create Diddy Options room"),
                Tone::Primary,
                cx.listener(|this, _, window, cx| this.create_data_room(window, cx)),
            )
            .into_any_element()
        };
        panel(cx, compact)
            .child(heading(
                cx,
                Icon::Server,
                diddy_i18n::t!("Share your profile with others"),
                diddy_i18n::t!("Your profile is saved on your account and shows on all your devices. To show it to other people, Diddy needs a hidden room on your server that they are in."),
            ))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(16.))
                    .when(compact, |el| el.flex_col().items_start().gap(px(8.)))
                    .child(
                        div()
                            .w(px(150.))
                            .flex_none()
                            .text_size(fs(13.))
                            .child(diddy_i18n::t!("Room name")),
                    )
                    // Up to 380 px, narrower when the card is.
                    .child(
                        div()
                            .w_full()
                            .flex_1()
                            .min_w_0()
                            .max_w(px(380.))
                            .child(kit::field(cx, self.profile.room_name.clone())),
                    ),
            )
            .child(div().child(create))
            .child(kit::hint(
                cx,
                diddy_i18n::t!(
                    "Then invite the others (turn on Developer Tools to see the room). Already have one? Diddy uses every room named {{room}} or with {{topic}} in its topic.",
                    room = OPTIONS_ROOM_NAME,
                    topic = TOPIC_TAG
                ),
            ))
            .into_any_element()
    }

    /// Who sees the card, under the preview once the room exists.
    fn share_line(&self, room: SharedString, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        h_flex()
            .w_full()
            .items_start()
            .gap(px(10.))
            .px(px(4.))
            .child(
                div()
                    .flex_none()
                    .pt(px(1.))
                    .child(icon(Icon::Server, px(16.)).color(theme.muted_foreground)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(div().text_size(fs(12.)).line_height(fs(16.)).child(diddy_i18n::t!(
                        "People in “{{room}}” see your profile card, name colour and badges.",
                        room = room
                    )))
                    .child(
                        div()
                            .text_size(fs(12.))
                            .line_height(fs(16.))
                            .text_color(theme.muted_foreground)
                            .child(
                                diddy_i18n::t!("Diddy keeps this room out of the room list; Developer Tools show it, for example to invite people."),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// The cards of the open tab.
    fn tab_cards(
        &self,
        tab: EditorTab,
        stored: &UserProfile,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        match tab {
            EditorTab::Identity => self.identity_cards(stored, compact, window, cx),
            EditorTab::Card => self.card_cards(stored, compact, cx),
            EditorTab::Avatar => self.avatar_cards(stored, compact, cx),
            EditorTab::About => self.about_cards(stored, compact, window, cx),
            EditorTab::Status => self.status_cards(compact, cx),
            EditorTab::Privacy => self.privacy_cards(stored, compact, cx),
            EditorTab::Layout => self.layout_cards(compact, cx),
        }
    }

    /// Changes the card layout settings of the editor.
    fn edit_layout(
        &mut self,
        change: impl FnOnce(&CardLayoutSettings) -> CardLayoutSettings,
        cx: &mut Context<Self>,
    ) {
        let next = change(&self.profile.layout);
        if let Some(target) = preview_target_for_layout_change(&self.profile.layout, &next) {
            self.profile.preview = target;
        }
        self.profile.layout = next;
        self.profile.error = None;
        self.profile.notice = None;
        cx.notify();
    }

    fn layout_cards(&self, compact: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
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
        // Calls `change` on the editor's settings when a switch flips.
        let flip =
            |view: &gpui::WeakEntity<SettingsView>,
             change: fn(&CardLayoutSettings, bool) -> CardLayoutSettings| {
                let view = view.clone();
                move |on: bool, _: &mut Window, cx: &mut App| {
                    view.update(cx, |this, cx| {
                        this.edit_layout(|settings| change(settings, on), cx)
                    })
                    .ok();
                }
            };

        let tiles = h_flex().w_full().flex_wrap().gap(px(8.)).children(
            CardLayout::ALL.iter().enumerate().map(|(index, layout)| {
                let (label, text) = layout_info(*layout);
                let selected = settings.layout == *layout;
                div()
                    .id(ElementId::named_usize("card-layout", index))
                    .flex_1()
                    .min_w(px(140.))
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
                        h_flex()
                            .gap(px(6.))
                            .text_size(fs(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(label)
                            .when(selected, |el| el.child(icon(Icon::Check, px(14.)))),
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
            }),
        );
        let layout_card = panel(cx, compact)
            .child(heading(
                cx,
                Icon::Category,
                diddy_i18n::t!("Card layout"),
                diddy_i18n::t!("How your card shows when someone clicks your name."),
            ))
            .child(tiles)
            .into_any_element();

        let theme_ix = match settings.theme {
            CardTheme::Auto => 0,
            CardTheme::Light => 1,
            CardTheme::Dark => 2,
        };
        let card_theme = kit::segmented(
            cx,
            "card-theme",
            &[
                diddy_i18n::t!("Match app"),
                diddy_i18n::t!("Light"),
                diddy_i18n::t!("Dark"),
            ],
            theme_ix,
            pick(&view, |settings, index| CardLayoutSettings {
                theme: [CardTheme::Auto, CardTheme::Light, CardTheme::Dark][index],
                ..settings.clone()
            }),
        );
        let glass = kit::switch(
            cx,
            "card-glass",
            settings.glass,
            flip(&view, |settings, on| CardLayoutSettings {
                glass: on,
                ..settings.clone()
            }),
        );
        let calm = kit::switch(
            cx,
            "card-calm",
            settings.calm,
            flip(&view, |settings, on| CardLayoutSettings {
                calm: on,
                ..settings.clone()
            }),
        );
        let look_card = panel(cx, compact)
            .child(heading(
                cx,
                Icon::Sun,
                diddy_i18n::t!("Look"),
                diddy_i18n::t!("Colours and motion of your card, for everyone who opens it."),
            ))
            .child(field_row(
                cx,
                diddy_i18n::t!("Card theme"),
                Some(diddy_i18n::t!(
                    "Keep your card light or dark in every app theme."
                )),
                card_theme,
                compact,
            ))
            .child(switch_field(
                cx,
                diddy_i18n::t!("Glass effect"),
                Some(diddy_i18n::t!(
                    "Translucent card with blur, in clients that can blur."
                )),
                glass,
                compact,
            ))
            .child(switch_field(
                cx,
                diddy_i18n::t!("Calm card"),
                Some(diddy_i18n::t!("No hover animations.")),
                calm,
                compact,
            ))
            .into_any_element();

        let big_layout = kit::segmented(
            cx,
            "big-layout",
            &[diddy_i18n::t!("Expanded"), diddy_i18n::t!("Tabs")],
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
            &[
                diddy_i18n::t!("Normal"),
                diddy_i18n::t!("Tall"),
                diddy_i18n::t!("Extra tall"),
            ],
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
            &[diddy_i18n::t!("Normal"), diddy_i18n::t!("Large")],
            usize::from(settings.big.large_avatar),
            pick(&view, |settings, index| {
                let mut next = settings.clone();
                next.big.large_avatar = index == 1;
                next
            }),
        );
        let big_card = panel(cx, compact)
            .child(heading(
                cx,
                Icon::Fullscreen,
                diddy_i18n::t!("Big profile"),
                diddy_i18n::t!("The large window that opens from the picture on your card."),
            ))
            .child(field_row(
                cx,
                diddy_i18n::t!("Layout"),
                None,
                big_layout,
                compact,
            ))
            .child(field_row(
                cx,
                diddy_i18n::t!("Banner"),
                None,
                big_banner,
                compact,
            ))
            .child(field_row(
                cx,
                diddy_i18n::t!("Picture"),
                None,
                big_avatar,
                compact,
            ))
            .into_any_element();

        let apply = modules_apply(settings.layout);
        let modules = ordered_modules(&settings, settings.layout);
        let count = modules.len();
        let rows: Vec<AnyElement> = modules
            .into_iter()
            .enumerate()
            .map(|(index, module)| {
                let shown = !settings.hidden.contains(&module);
                let arrow = |id: &'static str,
                             glyph: Icon,
                             label: &'static str,
                             by: isize,
                             enabled: bool| {
                    IconButton::new(ElementId::named_usize(id, index), glyph, label)
                        .disabled(!enabled)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.edit_layout(|settings| move_module(settings, index, by), cx)
                        }))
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
                    .px(px(12.))
                    .py(px(6.))
                    .when(index > 0, |el| el.border_t_1().border_color(theme.border))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(fs(13.))
                            .when(!shown, |el| el.opacity(0.55))
                            .child(module_label(module)),
                    )
                    .child(arrow(
                        "module-up",
                        Icon::ArrowTop,
                        diddy_i18n::t!("Move up"),
                        -1,
                        index > 0,
                    ))
                    .child(arrow(
                        "module-down",
                        Icon::ArrowBottom,
                        diddy_i18n::t!("Move down"),
                        1,
                        index + 1 < count,
                    ))
                    .child(toggle)
                    .into_any_element()
            })
            .collect();
        let modules_card = panel(cx, compact)
            .child(heading(
                cx,
                Icon::OrderList,
                diddy_i18n::t!("Modules"),
                diddy_i18n::t!("What your card shows below the bio, and in which order."),
            ))
            .child(
                v_flex()
                    .w_full()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .when(!apply, |el| el.opacity(0.55))
                    .children(rows),
            )
            .children(module_hint(settings.layout).map(|hint| kit::hint(cx, hint)))
            .into_any_element();

        vec![layout_card, look_card, big_card, modules_card]
    }

    /// The Identity tab: the name as others see it, its style and its
    /// colour, each in its own card.
    fn identity_cards(
        &self,
        stored: &UserProfile,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let preview = preview_profile(stored, &self.profile.form(cx));

        // The name as others see it, in both modes.
        let sample = |theme: Theme, label: &'static str| {
            let style = resolve_name_style(
                preview.diddy.as_ref().and_then(|d| d.name_style.as_ref()),
                &theme,
            );
            v_flex()
                .flex_1()
                .min_w_0()
                .h(px(if crate::state::on_phone(cx) { 64. } else { 96. }))
                .px(px(12.))
                .items_center()
                .justify_center()
                .gap(px(4.))
                .bg(theme.background)
                .text_color(theme.foreground)
                .child(
                    div()
                        .max_w_full()
                        .truncate()
                        .text_size(fs(if crate::state::on_phone(cx) { 17. } else { 22. }))
                        .font_weight(FontWeight::MEDIUM)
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
            .child(sample(Theme::light(None), diddy_i18n::t!("Light")))
            .child(sample(Theme::dark(None), diddy_i18n::t!("Dark")))
            .into_any_element();
        let phone = crate::state::on_phone(cx);
        let name_card = if phone {
            samples
        } else {
            panel(cx, compact)
                .child(heading(
                    cx,
                    Icon::Eye,
                    diddy_i18n::t!("Display name"),
                    diddy_i18n::t!("How your name looks to others, in light and dark."),
                ))
                .child(samples)
                .child(field_row(
                    cx,
                    diddy_i18n::t!("Display name"),
                    None,
                    kit::field(cx, self.profile.name.clone()),
                    compact,
                ))
                .child(field_row(
                    cx,
                    diddy_i18n::t!("Pronouns"),
                    Some(diddy_i18n::t!("Shown next to your name on the card.")),
                    kit::field(cx, self.profile.pronouns.clone()),
                    compact,
                ))
                .into_any_element()
        };

        // Name style: font, effect, bold, italic.
        let style = self.profile.style.clone();
        let fonts: Vec<SharedString> = NAME_FONTS
            .iter()
            .map(|(_, label)| diddy_i18n::text(label).into())
            .collect();
        let font_ix = NAME_FONTS
            .iter()
            .position(|(id, _)| *id == style.font)
            .unwrap_or(0);
        let pick_font = Self::index_handler(cx, |this, index, cx| {
            this.profile.style.font = NAME_FONTS[index].0.to_owned();
            this.profile.error = None;
            cx.notify();
        });
        let font = kit::select(cx, window, "name-font", &fonts, font_ix, pick_font);
        let effect_labels: Vec<&str> = NAME_EFFECTS
            .iter()
            .map(|(_, label)| diddy_i18n::text(label))
            .collect();
        let effect_ix = NAME_EFFECTS
            .iter()
            .position(|(id, _)| *id == style.effect)
            .unwrap_or(0);
        let pick_effect = Self::index_handler(cx, |this, index, cx| {
            this.profile.style.effect = NAME_EFFECTS[index].0.to_owned();
            this.profile.error = None;
            cx.notify();
        });
        let effects = kit::segmented(cx, "name-effect", &effect_labels, effect_ix, pick_effect);
        let toggle = |cx: &mut Context<Self>, id: &'static str, on: bool, bold: bool| {
            let view = cx.weak_entity();
            kit::switch(cx, id, on, move |value, _, cx| {
                view.update(cx, |this, cx| {
                    if bold {
                        this.profile.style.bold = value;
                    } else {
                        this.profile.style.italic = value;
                    }
                    this.profile.error = None;
                    cx.notify();
                })
                .ok();
            })
        };
        let bold = toggle(cx, "name-bold", style.bold, true);
        let italic = toggle(cx, "name-italic", style.italic, false);
        let style_card = panel(cx, compact)
            .when(!phone, |el| {
                el.child(heading(
                    cx,
                    Icon::Alphabet,
                    diddy_i18n::t!("Name style"),
                    diddy_i18n::t!("Font, effect and weight of your name."),
                ))
            })
            .child(field_row(cx, diddy_i18n::t!("Font"), None, font, compact))
            .child(field_row(
                cx,
                diddy_i18n::t!("Effect"),
                None,
                div().max_w_full().child(effects).into_any_element(),
                compact,
            ))
            .child(switch_field(
                cx,
                diddy_i18n::t!("Bold"),
                None,
                bold,
                compact,
            ))
            .child(switch_field(
                cx,
                diddy_i18n::t!("Italic"),
                None,
                italic,
                compact,
            ))
            .into_any_element();

        // Name colour: a solid colour or a gradient.
        let pick_fill = {
            let view = cx.weak_entity();
            move |index: usize, window: &mut Window, cx: &mut App| {
                view.update(cx, |this, cx| this.set_gradient(index == 1, window, cx))
                    .ok();
            }
        };
        let fill = kit::segmented(
            cx,
            "name-fill",
            &[diddy_i18n::t!("Solid"), diddy_i18n::t!("Gradient")],
            usize::from(style.gradient),
            pick_fill,
        );
        let mut colour_card = panel(cx, compact)
            .child(heading(
                cx,
                Icon::Bulb,
                diddy_i18n::t!("Name colour"),
                diddy_i18n::t!(
                    "A solid colour or a gradient. Colours are adjusted to stay readable."
                ),
            ))
            .child(field_row(cx, diddy_i18n::t!("Fill"), None, fill, compact));
        for field in colour_fields(style.gradient) {
            colour_card = colour_card.child(match field {
                ColourField::Presets => field_row(
                    cx,
                    diddy_i18n::t!("Colour"),
                    None,
                    self.colour_presets(cx),
                    compact,
                ),
                ColourField::Custom => field_row(
                    cx,
                    diddy_i18n::t!("Custom"),
                    Some(diddy_i18n::t!("Hex, like #e5517c. Empty for automatic.")),
                    colour_input(
                        cx,
                        self.profile.color.clone(),
                        Some(name_color(&stored.user_id, None, &theme)),
                    ),
                    compact,
                ),
                ColourField::GradientStart => field_row(
                    cx,
                    diddy_i18n::t!("Gradient start"),
                    None,
                    colour_input(cx, self.profile.gradient_from.clone(), None),
                    compact,
                ),
                ColourField::GradientEnd => field_row(
                    cx,
                    diddy_i18n::t!("Gradient end"),
                    None,
                    colour_input(cx, self.profile.gradient_to.clone(), None),
                    compact,
                ),
                ColourField::Angle => field_row(
                    cx,
                    diddy_i18n::t!("Angle"),
                    Some(diddy_i18n::t!("Degrees: 0 runs upwards, 90 to the right.")),
                    div()
                        .w(px(120.))
                        .child(kit::field(cx, self.profile.gradient_angle.clone()))
                        .into_any_element(),
                    compact,
                ),
            });
        }

        vec![name_card, style_card, colour_card.into_any_element()]
    }

    /// The preset swatches and "Automatic"; the chosen one has a ring.
    fn colour_presets(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let chosen = self.profile.color.read(cx).value().trim().to_owned();
        let swatches: Vec<_> = COLOR_PRESETS
            .iter()
            .enumerate()
            .map(|(ix, preset)| {
                let selected = chosen.eq_ignore_ascii_case(preset);
                div()
                    .id(ElementId::named_usize("color-preset", ix))
                    .size(px(if crate::state::on_phone(cx) { 34. } else { 24. }))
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
            diddy_i18n::t!("Automatic"),
            if chosen.is_empty() {
                Tone::Secondary
            } else {
                Tone::Quiet
            },
            cx.listener(|this, _, window, cx| this.set_name_color("", window, cx)),
        );
        h_flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .children(swatches)
            .child(automatic)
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

    fn status_cards(&self, compact: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let options =
            h_flex()
                .flex_wrap()
                .gap(px(6.))
                .children(STATUS_OPTIONS.iter().enumerate().map(|(index, option)| {
                    let presence = option.presence;
                    let button =
                        Button::new(("profile-status", index), diddy_i18n::text(option.label))
                            .disabled(self.profile.saving);
                    let button = if presence == self.profile.presence {
                        button.primary()
                    } else {
                        button.soft()
                    };
                    button.on_click(cx.listener(move |this, _, _, cx| {
                        this.profile.presence = presence;
                        this.profile.error = None;
                        cx.notify();
                    }))
                }));
        vec![panel(cx, compact)
            .child(heading(cx, Icon::Smile, diddy_i18n::t!("Status"), diddy_i18n::t!("Your availability and message appear beside your name where the server supports presence.")))
            .child(options)
            .child(field_row(cx, diddy_i18n::t!("Status message"), Some(diddy_i18n::t!("Leave blank to clear.")), kit::field(cx, self.profile.status.clone()).into_any_element(), compact))
            .into_any_element()]
    }

    fn privacy_cards(
        &self,
        stored: &UserProfile,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let view = cx.weak_entity();
        let rooms = &self.profile.data_rooms;
        let data = panel(cx, compact)
            .child(heading(
                cx,
                Icon::Server,
                diddy_i18n::t!("Data room"),
                diddy_i18n::t!(
                    "Diddy writes your profile to account data and each of these shared rooms."
                ),
            ))
            .when(rooms.is_empty(), |el| {
                el.child(kit::hint(
                    cx,
                    if self.profile.data_room.is_none() {
                        diddy_i18n::t!("Room information unavailable.")
                    } else {
                        diddy_i18n::t!("No shared profile room.")
                    },
                ))
            })
            .children(rooms.iter().map(|room| {
                v_flex()
                    .gap(px(4.))
                    .child(div().truncate().child(room.name.clone()))
                    .child(kit::hint(cx, room.id.clone()))
                    .child(kit::hint(
                        cx,
                        crate::profile_editor_model::room_details(room.members, room.encrypted),
                    ))
            }));
        let visibility = panel(cx, compact)
            .child(heading(cx, Icon::ShieldLock, diddy_i18n::t!("What others see"), diddy_i18n::t!("Your Matrix display name and avatar are public. Members of a shared data room can read the card, badges and styles shown in the preview.")))
            .child(kit::switch_row(cx, "profile-share-version", diddy_i18n::t!("Show my Diddy version"), Some(diddy_i18n::t!("Include your client version on your profile card.")), self.profile.share_version, move |checked, _, cx| {
                view.update(cx, |this, cx| {
                    this.profile.share_version = checked;
                    cx.notify();
                }).ok();
            }));
        let diagnostics = panel(cx, compact)
            .child(heading(
                cx,
                Icon::Terminal,
                diddy_i18n::t!("Diagnostics"),
                diddy_i18n::t!("Details of your saved profile and its shared rooms."),
            ))
            .child(kit::hint(cx, stored.user_id.clone()))
            .child(kit::hint(
                cx,
                format!(
                    "{} · {} bytes",
                    diddy_core::profile::PROFILE_EVENT,
                    stored
                        .diddy
                        .as_ref()
                        .map_or(0, |d| d.to_json().to_string().len())
                ),
            ))
            .child(h_flex().child(button(
                cx,
                "profile-reload-rooms",
                diddy_i18n::t!("Refresh"),
                Tone::Secondary,
                cx.listener(|this, _, window, cx| this.refresh_profile(window, cx)),
            )));
        vec![
            data.into_any_element(),
            visibility.into_any_element(),
            diagnostics.into_any_element(),
        ]
    }

    /// The Card tab: the header, accent and banner.
    fn card_cards(
        &self,
        stored: &UserProfile,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let current = stored.diddy.as_ref().and_then(|d| d.banner_mxc());
        let picture = match &self.profile.banner {
            Picture::Keep => current.and_then(|uri| images::banner(uri, Some(cx.entity_id()), cx)),
            Picture::Remove => None,
            Picture::Replace(picked) => Some(picked.preview.clone()),
        };
        let has_banner = match &self.profile.banner {
            Picture::Keep => current.is_some(),
            Picture::Remove => false,
            Picture::Replace(_) => true,
        };
        let banner = match picture {
            Some(picture) => {
                self.position_editor(Crop::Banner, picture, self.profile.banner_pos, compact, cx)
            }
            None => h_flex()
                .w_full()
                .h(px(120.))
                .justify_center()
                .rounded(px(12.))
                .border_1()
                .border_color(theme.border)
                .text_size(fs(13.))
                .text_color(theme.muted_foreground)
                .child(if has_banner {
                    diddy_i18n::t!("Loading banner…")
                } else {
                    diddy_i18n::t!("No banner")
                })
                .into_any_element(),
        };
        let choose = button(
            cx,
            "pick-banner",
            if has_banner {
                diddy_i18n::t!("Change picture…")
            } else {
                diddy_i18n::t!("Choose picture…")
            },
            Tone::Secondary,
            cx.listener(|this, _, _, cx| this.pick_picture(Slot::Banner, cx)),
        );
        let remove = has_banner.then(|| {
            button(
                cx,
                "remove-banner",
                diddy_i18n::t!("Remove"),
                Tone::Quiet,
                cx.listener(|this, _, _, cx| {
                    this.profile.banner = Picture::Remove;
                    this.profile.banner_pos = None;
                    this.profile.error = None;
                    cx.notify();
                }),
            )
        });
        let header = panel(cx, compact)
            .child(heading(
                cx,
                Icon::Flag,
                diddy_i18n::t!("Header & accent"),
                diddy_i18n::t!("Header colours appear when there is no banner. Leave a field blank to reset it."),
            ))
            .child(field_row(
                cx,
                diddy_i18n::t!("Header start"),
                None,
                colour_input(cx, self.profile.header_from.clone(), None),
                compact,
            ))
            .child(field_row(
                cx,
                diddy_i18n::t!("Header end"),
                None,
                colour_input(cx, self.profile.header_to.clone(), None),
                compact,
            ))
            .child(field_row(
                cx,
                diddy_i18n::t!("Direction"),
                Some(diddy_i18n::t!("0 to 360 degrees")),
                kit::field(cx, self.profile.header_angle.clone()).into_any_element(),
                compact,
            ))
            .child(field_row(
                cx,
                diddy_i18n::t!("Accent colour"),
                None,
                colour_input(cx, self.profile.accent.clone(), Some(theme.primary)),
                compact,
            ));
        vec![
            header.into_any_element(),
            panel(cx, compact)
                .child(heading(
                    cx,
                    Icon::Photo,
                    diddy_i18n::t!("Banner"),
                    diddy_i18n::t!("The picture across the top of your profile card."),
                ))
                .child(banner)
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(choose)
                        .children(remove),
                )
                .child(kit::hint(
                    cx,
                    diddy_i18n::t!("A wide picture works best; it is cropped to fit. Up to 8 MB."),
                ))
                .into_any_element(),
        ]
    }

    fn avatar_picture(&self, stored: &UserProfile, size: f32) -> (AnyElement, bool) {
        let avatar = match &self.profile.avatar {
            Picture::Replace(picked) => img(ImageSource::from(picked.preview.clone()))
                .size(px(size))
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
                .size(px(size))
                .into_any_element(),
        };
        let has_avatar = match &self.profile.avatar {
            Picture::Keep => stored.avatar_url.is_some(),
            Picture::Remove => false,
            Picture::Replace(_) => true,
        };
        (avatar, has_avatar)
    }

    fn avatar_cards(
        &self,
        stored: &UserProfile,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let (avatar, has_avatar) = self.avatar_picture(stored, 96.);
        let choose = button(
            cx,
            "pick-avatar",
            if has_avatar {
                diddy_i18n::t!("Change picture…")
            } else {
                diddy_i18n::t!("Choose picture…")
            },
            Tone::Secondary,
            cx.listener(|this, _, _, cx| this.pick_picture(Slot::Avatar, cx)),
        );
        let remove = has_avatar.then(|| {
            button(
                cx,
                "remove-avatar",
                diddy_i18n::t!("Remove"),
                Tone::Quiet,
                cx.listener(|this, _, _, cx| {
                    this.profile.avatar = Picture::Remove;
                    this.profile.error = None;
                    cx.notify();
                }),
            )
        });
        let mut cards = vec![
            panel(cx, compact)
                .child(heading(
                    cx,
                    Icon::User,
                    diddy_i18n::t!("Profile picture"),
                    diddy_i18n::t!("Shown next to your name everywhere, also in other Matrix apps."),
                ))
                .child(
                    h_flex()
                        .gap(px(16.))
                        .child(avatar)
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(8.))
                                .child(h_flex().gap(px(8.)).child(choose).children(remove))
                                .child(kit::hint(
                                    cx,
                                    diddy_i18n::t!("A square picture works best. Up to 8 MB; animated GIFs keep moving."),
                                )),
                        ),
                )
                .into_any_element(),
        ];
        cards.extend(self.decor_cards(compact, cx));
        cards
    }

    fn module_note(&self, module: CardModule, cx: &App) -> Option<AnyElement> {
        module_note(&self.profile.layout, module).map(|note| kit::hint(cx, note))
    }

    /// The About tab: bio, facts, interests, activity, links and the badges
    /// shown first.
    fn about_cards(
        &self,
        stored: &UserProfile,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let mut cards = Vec::new();
        if !crate::state::on_phone(cx) {
            cards.push(
                panel(cx, compact)
                    .child(heading(
                        cx,
                        Icon::Message,
                        diddy_i18n::t!("Bio"),
                        diddy_i18n::t!("A few words on your card, under your name."),
                    ))
                    .child(kit::field(cx, self.profile.bio.clone()))
                    .child(counter(
                        bio_count(self.profile.bio.read(cx).value()),
                        &theme,
                    ))
                    .into_any_element(),
            );
        }
        let facts = panel(cx, compact)
            .child(heading(
                cx,
                Icon::Info,
                diddy_i18n::t!("About you"),
                diddy_i18n::t!("Short facts on your card. An empty one is not shown."),
            ))
            .children(
                [
                    (diddy_i18n::t!("Location"), &self.profile.location),
                    (diddy_i18n::t!("Age"), &self.profile.age),
                    (diddy_i18n::t!("Education"), &self.profile.education),
                    (diddy_i18n::t!("Work"), &self.profile.work),
                ]
                .map(|(label, input)| {
                    field_row(cx, label, None, kit::field(cx, input.clone()), compact)
                }),
            )
            .children(self.module_note(CardModule::About, cx))
            .into_any_element();
        let interests = panel(cx, compact)
            .child(heading(
                cx,
                Icon::Heart,
                diddy_i18n::t!("Interests"),
                diddy_i18n::t!("Tags on your card. Put a comma between them."),
            ))
            .child(kit::field(cx, self.profile.interests.clone()))
            .child(counter(
                interest_count(self.profile.interests.read(cx).value()),
                &theme,
            ))
            .children(self.module_note(CardModule::Interests, cx))
            .into_any_element();

        let kinds = Activity::KINDS.map(|kind| SharedString::from(activity_kind_label(kind)));
        let kind_ix = Activity::KINDS
            .iter()
            .position(|kind| *kind == self.profile.activity_kind)
            .unwrap_or_default();
        let pick_kind = Self::index_handler(cx, |this, index, cx| {
            this.profile.activity_kind = Activity::KINDS[index];
            this.profile.error = None;
            cx.notify();
        });
        let kind = kit::select(cx, window, "activity-kind", &kinds, kind_ix, pick_kind);
        let activity = panel(cx, compact)
            .child(heading(
                cx,
                activity_icon(self.profile.activity_kind),
                diddy_i18n::t!("Activity"),
                diddy_i18n::t!("What you are up to. It stays on your card until you change it."),
            ))
            .child(field_row(cx, diddy_i18n::t!("Kind"), None, kind, compact))
            .child(field_row(
                cx,
                diddy_i18n::t!("What"),
                Some(diddy_i18n::t!("Leave blank to show none.")),
                kit::field(cx, self.profile.activity.clone()),
                compact,
            ))
            .child(field_row(
                cx,
                diddy_i18n::t!("Details"),
                None,
                kit::field(cx, self.profile.activity_detail.clone()),
                compact,
            ))
            .children(self.module_note(CardModule::Activity, cx))
            .into_any_element();

        let rows: Vec<AnyElement> = self
            .profile
            .links
            .iter()
            .enumerate()
            .map(|(ix, row)| {
                let removable = link_removable(row.read(cx).value());
                h_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(kit::field(cx, row.clone())))
                    .child(if removable {
                        IconButton::new(
                            ElementId::named_usize("remove-link", ix),
                            Icon::Cross,
                            diddy_i18n::t!("Remove"),
                        )
                        .danger()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.remove_link_row(ix, window, cx);
                        }))
                        .into_any_element()
                    } else {
                        // Keeps the fields aligned.
                        div()
                            .flex_none()
                            .size(px(if crate::state::on_phone(cx) {
                                TOUCH_TARGET
                            } else {
                                32.
                            }))
                            .into_any_element()
                    })
                    .into_any_element()
            })
            .collect();
        let links = panel(cx, compact)
            .child(heading(
                cx,
                Icon::Link,
                diddy_i18n::t!("Links"),
                diddy_i18n::t!(
                    "Websites and accounts on your card. GitHub, YouTube and others get their icon."
                ),
            ))
            .child(v_flex().gap(px(8.)).children(rows))
            .child(kit::hint(
                cx,
                diddy_i18n::t!(
                    "Up to {{max}} https addresses. Type in the empty row to add one.",
                    max = MAX_LINKS
                ),
            ))
            .into_any_element();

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
                    Some(emoji) => format!("{emoji} {}", badge.label()),
                    None => badge.label().to_owned(),
                };
                let id = badge.id;
                div()
                    .id(ElementId::named_usize("badge-toggle", ix))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .px(px(10.))
                    .py(px(4.))
                    .rounded_full()
                    .border_1()
                    .border_color(if shown { theme.primary } else { theme.border })
                    .when(shown, |el| el.bg(theme.primary_container))
                    .text_size(fs(12.))
                    .when(crate::state::on_phone(cx), |el| {
                        el.min_h(px(TOUCH_TARGET))
                            .max_w_full()
                            .text_size(pt(15.))
                            .border_0()
                            .bg(if shown {
                                theme.primary_container
                            } else {
                                theme.foreground.opacity(0.06)
                            })
                    })
                    .cursor_pointer()
                    .hover(|el| el.bg(theme.ghost_hover))
                    .when(shown, |el| el.child(icon(Icon::Check, px(12.))))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if toggle_badge(&mut this.profile.shown_badges, &id) {
                            this.profile.error = None;
                        } else {
                            this.profile.error = Some(
                                diddy_i18n::t!(
                                    "At most {{max}} badges can be shown first.",
                                    max = MAX_SHOWN_BADGES
                                )
                                .into(),
                            );
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect();
        cards.extend([facts, interests, activity, links]);
        if !chips.is_empty() {
            cards.push(
                panel(cx, compact)
                    .child(heading(
                        cx,
                        Icon::Star,
                        diddy_i18n::t!("Badges"),
                        &badge_summary(self.profile.shown_badges.len()),
                    ))
                    .child(h_flex().flex_wrap().gap(px(6.)).children(chips))
                    .into_any_element(),
            );
        }
        cards.push(self.badge_editor(&stored.user_id, compact, cx));
        cards
    }

    /// The preview card: the profile with the unsaved changes, as the popover
    /// or the big profile window, on the app's background.
    fn preview_panel(
        &self,
        stored: &UserProfile,
        compact: bool,
        phone_width: Option<f32>,
        cx: &mut Context<Self>,
    ) -> (AnyElement, Option<f64>) {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let mut base = stored.clone();
        base.badges = state
            .profile(&stored.user_id)
            .map(|profile| profile.badges.clone())
            .unwrap_or_default();
        let draft = self
            .profile
            .edited_status(cx)
            .unwrap_or_else(|| state.own_presence.clone());
        let presence = draft.presence;
        let status = draft.status_message;
        let preview = preview_profile(&base, &self.profile.form(cx));
        let name = preview.name().to_owned();
        let target = self.profile.preview;
        let large = target == PreviewTarget::Window;
        let look = card_theme(Some(&preview), cx);
        let surface = card_surface(&look);
        let labels: Vec<&str> = PreviewTarget::ALL.iter().map(|t| t.label()).collect();
        let selected = PreviewTarget::ALL
            .iter()
            .position(|t| *t == target)
            .unwrap_or(0);
        let pick = Self::index_handler(cx, |this, index, cx| {
            this.profile.preview = PreviewTarget::ALL[index];
            cx.notify();
        });
        let switch = kit::segmented(cx, "profile-preview-target", &labels, selected, pick);
        let diddy = preview.diddy.as_ref();
        let frame = profile_frame(diddy);
        let effect = profile_effect(diddy);
        let preferred = if large { LARGE_CARD_WIDTH } else { CARD_WIDTH };
        let mut width = phone_width.unwrap_or(preferred).min(preferred);
        if let Some(frame) = &frame {
            // The column minus the panel's and the stage's padding and borders.
            let available = if phone_width.is_none()
                && self
                    .profile
                    .page_layout
                    .is_some_and(|mode| mode.two_columns)
            {
                PREVIEW_COLUMN - 2. * 25. - 2. * 13.
            } else {
                width
            };
            width = fit_card_width(width, available, frame.geometry());
        }
        let elapsed = self.profile.preview_opened.elapsed().as_secs_f64() * 1000.;
        let overlay = effect
            .as_ref()
            .map(|effect| effect_overlay(effect, width, elapsed, cx.entity_id(), cx));
        let next_change = overlay.as_ref().and_then(|overlay| overlay.next_change_in);
        let mut overlay = overlay.map(|overlay| overlay.element);
        let card = card_body(
            CardData {
                user_id: &stored.user_id,
                profile: Some(&preview),
                fallback_name: &name,
                fallback_avatar: None,
                presence: Some(presence),
                status_message: status.as_deref(),
                avatar_preview: self.profile.avatar.preview(),
                banner_preview: self
                    .profile
                    .banner
                    .preview()
                    .map(|picture| (picture, self.profile.banner_pos)),
            },
            CardParts {
                large,
                banner_effect: if phone_width.is_some() {
                    overlay.take()
                } else {
                    None
                },
                ..CardParts::default()
            },
            cx.entity_id(),
            cx,
        );
        let card_box = div()
            .w_full()
            .overflow_hidden()
            .rounded_lg()
            .map(|el| {
                match preview
                    .diddy
                    .as_ref()
                    .and_then(|d| d.card.as_ref())
                    .and_then(|c| c.accent.as_deref())
                    .and_then(parse_color)
                {
                    Some(accent) => el.border_2().border_color(accent),
                    None => el.border_1().border_color(look.border),
                }
            })
            .bg(surface)
            .text_color(look.foreground)
            .child(card);
        let mut shown = div()
            .relative()
            .flex_none()
            .w(px(width))
            .max_w_full()
            .child(card_box)
            .children(overlay)
            .into_any_element();
        if let Some(frame) = &frame {
            shown = framed(shown, frame, width, cx.entity_id(), cx);
        }
        let stage = h_flex().w_full().justify_center().child(shown);
        // How a row in the member list looks with the nameplate.
        let plate = nameplate_of(Some(&preview), cx).map(|layers| {
            let background = theme.background;
            let row = h_flex()
                .relative()
                .w_full()
                .h(px(44.))
                .px(px(12.))
                .gap(px(8.))
                .items_center()
                .rounded(px(8.))
                .overflow_hidden()
                .bg(background)
                .child(nameplate_backdrop(
                    &layers,
                    background,
                    px(8.),
                    cx.entity_id(),
                    cx,
                ))
                .child(self.avatar_picture(&preview, 28.).0)
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(fs(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(SharedString::from(name.clone())),
                );
            v_flex()
                .w_full()
                .gap(px(4.))
                .child(kit::hint(
                    cx,
                    diddy_i18n::t!("In the member list and direct messages"),
                ))
                .child(row)
        });
        if phone_width.is_some() {
            return (
                v_flex()
                    .gap(px(18.))
                    .child(switch)
                    .child(stage)
                    .children(plate)
                    .into_any_element(),
                next_change,
            );
        }
        let stage = stage
            .p(px(if compact { 8. } else { 12. }))
            .rounded(px(12.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background);
        let panel = panel(cx, compact)
            .child(heading_with(
                cx,
                Icon::Eye,
                diddy_i18n::t!("Preview"),
                diddy_i18n::t!("Your unsaved changes, drawn as others see them."),
                Some(switch),
            ))
            .child(stage)
            .children(plate)
            .into_any_element();
        (panel, next_change)
    }

    /// Redraws the preview in `ms`, when a layer of an uploaded effect comes
    /// or goes.
    fn schedule_preview_effect(&mut self, ms: Option<f64>, cx: &mut Context<Self>) {
        self.profile.effect_tick = ms.map(|ms| {
            let wait = std::time::Duration::from_secs_f64((ms + 1.).max(16.) / 1000.);
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            })
        });
    }

    /// The tabs, with a dot on those that hold unsaved changes. They wrap
    /// onto further lines where there is no room for all.
    fn tab_strip(&self, changed: &[EditorTab], cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        h_flex()
            .id("profile-tabs")
            .w_full()
            .flex_wrap()
            .gap(px(4.))
            .children(EditorTab::ALL.into_iter().enumerate().map(|(index, tab)| {
                let selected = tab == self.profile.tab;
                let tile = div()
                    .id(("profile-tab", index))
                    .h(fs(32.))
                    .px(px(12.))
                    .rounded(radius::CONTROL)
                    .text_size(fs(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer();
                focus::control(tile, &theme)
                    .when(selected, |el| el.bg(theme.list_active))
                    .when(!selected, |el| el.hover(|el| el.bg(theme.list_hover)))
                    .child(tab.label())
                    .when(changed.contains(&tab), |el| {
                        el.child(div().size(px(6.)).rounded_full().bg(theme.primary))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.show_profile_tab(tab, cx)))
            }))
            .into_any_element()
    }

    pub(super) fn show_profile_tab(&mut self, tab: EditorTab, cx: &mut Context<Self>) {
        self.profile.tab = tab;
        if tab == EditorTab::About {
            self.load_badges(cx);
        }
        if let Some(target) = preview_target_for_tab(tab) {
            self.profile.preview = target;
        }
        cx.notify();
    }

    /// Opens the tab that has what the search of the settings looks for.
    pub(super) fn show_profile_tab_with(&mut self, query: &str, cx: &mut Context<Self>) {
        if let Some(tab) = search::profile_tab(query) {
            self.show_profile_tab(tab, cx);
        }
    }

    /// The bar at the bottom while something is unsaved or went wrong: what is
    /// wrong, or that there are changes, with Discard and Save.
    fn save_bar(&self, changed: &[EditorTab], compact: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let saving = self.profile.saving;
        let (text, color): (SharedString, _) = match &self.profile.error {
            Some(error) => (error.clone(), theme.danger),
            None => (unsaved_line(changed).into(), theme.foreground),
        };
        let discard = if saving {
            disabled_button(
                cx,
                "profile-discard",
                diddy_i18n::t!("Discard"),
                Tone::Secondary,
            )
            .into_any_element()
        } else {
            button(
                cx,
                "profile-discard",
                diddy_i18n::t!("Discard"),
                Tone::Secondary,
                cx.listener(|this, _, window, cx| this.discard_profile(window, cx)),
            )
            .into_any_element()
        };
        let save = if saving {
            disabled_button(cx, "profile-save", diddy_i18n::t!("Saving…"), Tone::Primary)
                .into_any_element()
        } else {
            button(
                cx,
                "profile-save",
                diddy_i18n::t!("Save changes"),
                Tone::Primary,
                cx.listener(|this, _, window, cx| this.save_profile(window, cx)),
            )
            .into_any_element()
        };
        let buttons = if changed.is_empty() && !saving {
            let dismiss = cx.listener(|this, _, _, cx| {
                this.profile.error = None;
                cx.notify();
            });
            let label = diddy_i18n::t!("Dismiss");
            vec![button(cx, "profile-dismiss", label, Tone::Secondary, dismiss).into_any_element()]
        } else {
            vec![discard, save]
        };
        h_flex()
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(16.) + crate::views::phone::home_indicator())
            .justify_center()
            .px(px(if compact { 16. } else { 24. }))
            .child(
                h_flex()
                    .id("profile-save-bar")
                    .occlude()
                    .w(px(620.))
                    .max_w_full()
                    .py(px(8.))
                    .pl(px(16.))
                    .pr(px(8.))
                    .gap(px(12.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .shadow_lg()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(fs(13.))
                            .line_height(fs(18.))
                            .text_color(color)
                            .child(text),
                    )
                    .child(h_flex().flex_none().gap(px(8.)).children(buttons)),
            )
            .into_any_element()
    }

    pub(super) fn profile_page(
        &mut self,
        screen: Option<&Screen>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let stored = match &self.profile.stored {
            None => {
                return vec![
                    h_flex()
                        .flex_1()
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
                    diddy_i18n::t!("Retry"),
                    Tone::Secondary,
                    cx.listener(|this, _, window, cx| {
                        this.profile.stored = None;
                        this.refresh_profile(window, cx);
                        cx.notify();
                    }),
                );
                return vec![
                    v_flex()
                        .w_full()
                        .p(px(24.))
                        .gap(px(12.))
                        .child(kit::error_line(cx, error))
                        .child(h_flex().child(retry))
                        .into_any_element(),
                ];
            }
            Some(Ok(stored)) => stored.clone(),
        };

        if let Some(screen) = screen {
            return self.phone_profile(screen, &stored, window, cx);
        }

        // The page's own width: the window less the sheet's inset and the
        // page list.
        let window_width = f32::from(window.viewport_size().width);
        let beside = 2. * SHEET_INSET + SIDEBAR_WIDTH;
        let page_width = (window_width - beside).min(PAGE_MAX_WIDTH);
        let mode = sticky_editor_layout(page_width, self.profile.page_layout);
        self.profile.page_layout = Some(mode);
        let compact = mode.compact;
        let pad = if compact { 16. } else { 24. };

        let changed = changed_tabs(
            &stored,
            &self.profile.form(cx),
            self.profile.edited_status(cx).is_some(),
        );
        // An error also when nothing is left to save: the account may have taken
        // what the room for profile cards refused.
        let bar = !changed.is_empty() || self.profile.saving || self.profile.error.is_some();

        let mut editor = Vec::new();
        if let Some(None) = self.profile.data_room {
            editor.push(self.share_setup(compact, cx));
        }
        editor.push(self.tab_strip(&changed, cx));
        if let Some(notice) = self.profile.notice.clone() {
            editor.push(kit::hint(cx, notice));
        }
        editor.extend(self.tab_cards(self.profile.tab, &stored, compact, window, cx));

        let (preview_card, effect_change) = self.preview_panel(&stored, compact, None, cx);
        self.schedule_preview_effect(effect_change, cx);
        let mut preview = vec![preview_card];
        if let Some(Some(room)) = self.profile.data_room.clone() {
            preview.push(self.share_line(room, cx));
        }

        let bottom = px(pad + if bar { SAVE_BAR_ROOM } else { 0. });
        let column = |id: &'static str, children: Vec<AnyElement>| {
            let column = div().id(id).h_full().overflow_y_scroll();
            column.child(
                v_flex()
                    .w_full()
                    .gap(px(16.))
                    .pt(px(pad))
                    .pb(bottom)
                    .children(children),
            )
        };
        let columns = if mode.two_columns {
            h_flex()
                .size_full()
                .max_w(px(PAGE_MAX_WIDTH))
                .items_start()
                .gap(px(COLUMN_GAP))
                .px(px(pad))
                .child(column("profile-editor", editor).flex_1().min_w_0())
                .child(
                    column("profile-preview", preview)
                        .w(px(PREVIEW_COLUMN))
                        .flex_none(),
                )
                .into_any_element()
        } else {
            // One column: the preview above the editor, scrolling with it.
            preview.extend(editor);
            h_flex()
                .size_full()
                .px(px(pad))
                .child(column("profile-editor", preview).flex_1().min_w_0())
                .into_any_element()
        };

        vec![
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .justify_center()
                .child(columns)
                .when(bar, |el| el.child(self.save_bar(&changed, compact, cx)))
                .into_any_element(),
        ]
    }
}

fn picked_picture(upload: ImageUpload) -> Result<Picked, String> {
    // As big as the server sends a banner back.
    let frame = crate::preview_shrink::decode(&upload.data, 800)
        .ok_or_else(|| diddy_i18n::t!("This picture cannot be shown.").to_owned())?;
    let preview = Arc::new(RenderImage::new(vec![frame]));
    Ok(Picked { upload, preview })
}

/// Reads an imported file, without reading more than a profile can be.
fn read_profile_file(path: &std::path::Path) -> Result<diddy_core::DiddyProfile, String> {
    use std::io::Read as _;
    let file = diddy_core::chosen_files::open(path)
        .map_err(|err| diddy_i18n::t!("The file could not be read: {{error}}", error = err))?;
    let mut bytes = Vec::new();
    // One byte more than allowed tells "too big" without reading all of it.
    file.take(MAX_PROFILE_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| diddy_i18n::t!("The file could not be read: {{error}}", error = err))?;
    if bytes.len() > MAX_PROFILE_FILE_BYTES {
        return Err(diddy_i18n::t!("This file is too big to be a Diddy profile.").into());
    }
    let text = String::from_utf8(bytes).map_err(|_| {
        diddy_i18n::t!("This is not a Diddy profile file (not valid JSON).").to_owned()
    })?;
    import_profile(&text)
}

fn layout_info(layout: CardLayout) -> (&'static str, &'static str) {
    match layout {
        CardLayout::Compact => (
            diddy_i18n::t!("Compact"),
            diddy_i18n::t!("Minimal, space-saving."),
        ),
        CardLayout::Standard => (
            diddy_i18n::t!("Standard"),
            diddy_i18n::t!("Balanced and familiar."),
        ),
        CardLayout::Expanded => (
            diddy_i18n::t!("Expanded"),
            diddy_i18n::t!("More space for details."),
        ),
        CardLayout::Tabs => (diddy_i18n::t!("Tabs"), diddy_i18n::t!("Organized in tabs.")),
    }
}

fn module_label(module: CardModule) -> &'static str {
    match module {
        CardModule::About => diddy_i18n::t!("Facts"),
        CardModule::Bio => diddy_i18n::t!("Bio"),
        CardModule::Activity => diddy_i18n::t!("Activity"),
        CardModule::Interests => diddy_i18n::t!("Interests"),
        CardModule::Links => diddy_i18n::t!("Links"),
        CardModule::SharedRooms => diddy_i18n::t!("Shared rooms"),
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
