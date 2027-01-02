//! Settings → Appearance: language, theme, accent, background and display
//! options.

use diddy_core::languages::{self, BrokenFile};
use diddy_core::settings::{
    ANIMATED_AVATAR_PLACES, Accent, CUSTOM_ACCENT_DEFAULT, CUSTOM_BACKGROUND_DEFAULT,
    CUSTOM_TEXT_DEFAULT, FONT_SCALE_DEFAULT, FONT_SCALE_MAX, FONT_SCALE_MIN, FONT_SCALE_STEP,
    GRADIENT_ANGLE_MAX, GRADIENT_ANGLE_STEP, GRADIENT_FROM_DEFAULT, GRADIENT_TO_DEFAULT,
    PANEL_OPACITY_MAX, PANEL_OPACITY_MIN, Settings, ThemeMode, clamp_font_scale,
    clamp_gradient_angle, clamp_panel_opacity, format_hex_color, parse_hex_color, stored_color,
};
use diddy_i18n::t;
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, FontWeight, ObjectFit, PathPromptOptions, RenderImage,
    SharedString, Window, div, px,
};
use std::ffi::OsString;
use std::sync::Arc;

use super::SettingsView;
use super::cells::{self, Cell, Cells, End};
use super::controls::{self, color_well, gradient_segments, hue_segments, picker_row};
use super::kit::{
    self, Tone, button, card, disabled_button, fs, row, row_with, section, switch_row,
};
use super::layout::Setting;
use super::rows::Row;
use crate::app_icon;
use crate::background_model::{file_hint, is_video};
#[cfg(not(target_family = "wasm"))]
use crate::background_model::{forget, keep};
use crate::components::{IconButton, InputEvent, TextInput, focus, h_flex, icon, v_flex};
use crate::custom_theme_model::{all_themes, from_hsl, theme_def, to_hsl};
use crate::emoji_font_model;
use crate::icons::Icon;
use crate::language_model;
use crate::native::{self, Haptic};
use crate::settings as prefs;
use crate::theme::{self, ActiveTheme as _, radius};
use crate::theme_choice_model::{
    self as choice, Slot, TileState, choose_fixed, choose_for_slot, follow_system,
    stop_following_system,
};
use crate::theme_data::ThemeDef;
use crate::window_blur;

/// A colour the page lets the user pick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ColorTarget {
    OwnAccent,
    CustomAccent,
    Background,
    Text,
    GradientStart,
    GradientEnd,
}

impl ColorTarget {
    /// The colour in the settings; the default if the stored text is none.
    fn get(self, settings: &Settings) -> u32 {
        match self {
            Self::OwnAccent => stored_color(
                &settings.own_accent,
                diddy_core::settings::OWN_ACCENT_DEFAULT,
            ),
            Self::CustomAccent => stored_color(&settings.custom_accent, CUSTOM_ACCENT_DEFAULT),
            Self::Background => {
                stored_color(&settings.custom_background, CUSTOM_BACKGROUND_DEFAULT)
            }
            Self::Text => stored_color(&settings.custom_text, CUSTOM_TEXT_DEFAULT),
            Self::GradientStart => stored_color(&settings.gradient_from, GRADIENT_FROM_DEFAULT),
            Self::GradientEnd => stored_color(&settings.gradient_to, GRADIENT_TO_DEFAULT),
        }
    }

    fn set(self, settings: &mut Settings, color: u32) {
        let hex = format_hex_color(color);
        match self {
            Self::OwnAccent => settings.own_accent = hex,
            Self::CustomAccent => settings.custom_accent = hex,
            Self::Background => settings.custom_background = hex,
            Self::Text => settings.custom_text = hex,
            Self::GradientStart => settings.gradient_from = hex,
            Self::GradientEnd => settings.gradient_to = hex,
        }
    }
}

fn custom_colors() -> [(ColorTarget, &'static str, &'static str); 3] {
    [
        (
            ColorTarget::CustomAccent,
            "custom-accent",
            diddy_i18n::t!("Accent"),
        ),
        (
            ColorTarget::Background,
            "custom-background",
            diddy_i18n::t!("Background"),
        ),
        (ColorTarget::Text, "custom-text", diddy_i18n::t!("Text")),
    ]
}

/// The colour picker below a colour well: the colour as hue (degrees),
/// saturation and lightness, kept apart from the stored colour so that
/// a grey does not lose the hue the sliders were on.
#[derive(Clone, Copy)]
struct Picker {
    target: ColorTarget,
    hsl: (f32, f32, f32),
}

pub struct AppearanceState {
    /// The hex field of the open colour picker.
    hex: Entity<TextInput>,
    picker: Option<Picker>,
    /// The colour emoji font drawn with, asked from the text system once.
    emoji_font: Option<&'static str>,
    /// The pictures of the app icon picker.
    icon_previews: Vec<Arc<RenderImage>>,
    /// The icon a phone was asked for and has not changed to yet.
    icon: app_icon::IconChoice,
    /// Why the system of a phone did not take an icon.
    icon_error: Option<String>,
    /// The last error of a language file button.
    error: Option<SharedString>,
    /// The broken language file whose removal waits for a second click.
    removing: Option<OsString>,
    /// Why the background file dialog could not open.
    background_error: Option<SharedString>,
    /// What the last language file button did.
    language_notice: Option<SharedString>,
}

impl AppearanceState {
    pub fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let hex = cx.new(|cx| {
            TextInput::new(window, cx)
                .bare(true)
                .text_size(kit::field_size(cx))
                .placeholder("#RRGGBB")
        });
        cx.subscribe_in(
            &hex,
            window,
            |this, input, event: &InputEvent, _, cx| match event {
                InputEvent::Change | InputEvent::PressEnter { .. } => {
                    let typed = input.read(cx).value().to_owned();
                    if let (Some(color), Some(picker)) =
                        (parse_hex_color(&typed), this.appearance.picker.as_mut())
                    {
                        // The sliders wrote this text themselves.
                        if from_hsl(picker.hsl.0, picker.hsl.1, picker.hsl.2) != color {
                            picker.hsl = to_hsl(color);
                            let target = picker.target;
                            prefs::edit(cx, |s| target.set(s, color));
                        }
                    }
                    cx.notify();
                }
                _ => {}
            },
        )
        .detach();
        Self {
            hex,
            picker: None,
            emoji_font: emoji_font_model::font_in_use(&cx.text_system().all_font_names()),
            icon_previews: app_icon::previews(),
            icon: app_icon::IconChoice::default(),
            icon_error: None,
            error: None,
            removing: None,
            background_error: None,
            language_notice: None,
        }
    }

    pub(super) fn drop_images(&mut self, cx: &mut gpui::App) {
        for image in self.icon_previews.drain(..) {
            cx.drop_image(image, None);
        }
    }

    /// Clears what was left over from the last visit.
    pub(super) fn reset(&mut self) {
        self.error = None;
        self.removing = None;
    }
}

/// The five places animated pictures can play, with their chips' labels.
const PLACES: [(&str, &str); 5] = [
    ("profile-card", diddy_i18n::t_mark!("Profile card")),
    ("chat", diddy_i18n::t_mark!("Chat")),
    ("member-list", diddy_i18n::t_mark!("Member list")),
    ("account", diddy_i18n::t_mark!("Your account")),
    ("calls", diddy_i18n::t_mark!("Calls")),
];

const PLACES_TEXT: &str =
    diddy_i18n::t_mark!("Where animated profile pictures play. Elsewhere they stand still.");

const PLACES_TEXT_PHONE: &str = diddy_i18n::t_mark!(
    "Where animated profile pictures play. Elsewhere, in Low Power Mode and with Reduce Motion they stand still."
);

/// The name of a place on a phone, where the list of chats and the bar over one belong to them.
fn place_on_phone(id: &str, label: &'static str) -> &'static str {
    match id {
        "chat" => diddy_i18n::t_mark!("Chats and messages"),
        _ => label,
    }
}

/// Lets animated pictures play in `place`, or no more.
fn toggle_place(settings: &mut Settings, place: &str) {
    let places = &mut settings.animated_avatars;
    if let Some(index) = places.iter().position(|known| known == place) {
        places.remove(index);
    } else {
        places.push(place.to_owned());
        // Keep the order of the chips.
        places.sort_by_key(|place| ANIMATED_AVATAR_PLACES.iter().position(|p| p == place));
    }
}

impl SettingsView {
    pub(super) fn appearance_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let settings = prefs::current(cx);
        let mut sections = vec![self.theme_section(window, cx)];
        if choice::uses_custom(&settings) {
            sections.push(self.custom_theme_section(window, cx));
        }
        sections.push(self.display_section(&settings, window, cx));
        sections.push(self.background_section(&settings, window, cx));
        sections.push(self.pictures_section(&settings, window, cx));
        sections.push(self.app_icon_section(cx));
        sections.push(self.emoji_section(window, cx));
        sections.push(self.language_section(window, cx));
        sections
    }

    pub(super) fn appearance_row(&self, setting: Setting, cx: &mut Context<Self>) -> Option<Row> {
        let s = prefs::current(cx);
        let row = Row::new(setting.title());
        Some(match setting {
            Setting::MatchSystem => row
                .note(diddy_i18n::t!(
                    "Switch between a light and a dark theme together with your system."
                ))
                .switch(
                    "match-system",
                    s.theme_mode == ThemeMode::System,
                    match_system,
                ),
            Setting::ReduceMotion => row
                .note(diddy_i18n::t!(
                    "Menus and dialogs appear without moving, and GIFs stand still."
                ))
                .switch("reduce-motion", s.reduce_motion, |value, _, cx| {
                    prefs::edit(cx, |s| s.reduce_motion = value)
                }),
            Setting::Monochrome => row
                .note(diddy_i18n::t!("Draws the whole app in shades of grey."))
                .switch("monochrome", s.monochrome_mode, |value, _, cx| {
                    prefs::edit(cx, |s| s.monochrome_mode = value)
                }),
            Setting::DmsInSpaces => row
                .note(diddy_i18n::t!(
                    "List your direct messages at the bottom of every space's room list."
                ))
                .switch(
                    "dms-in-spaces",
                    s.direct_messages_in_spaces,
                    |value, _, cx| prefs::edit(cx, |s| s.direct_messages_in_spaces = value),
                ),
            Setting::DynamicTitle => row
                .note(diddy_i18n::t!(
                    "Display your current room and space in the window title."
                ))
                .switch("dynamic-title", s.dynamic_page_title, |value, _, cx| {
                    prefs::edit(cx, |s| s.dynamic_page_title = value)
                }),
            Setting::OnlySpeaking => row
                .note(diddy_i18n::t!(
                    "In a call, pictures move only while the person speaks."
                ))
                .switch(
                    "avatars-speaking",
                    s.avatars_only_while_speaking,
                    |value, _, cx| prefs::edit(cx, |s| s.avatars_only_while_speaking = value),
                ),
            Setting::Nameplates => row
                .note(diddy_i18n::t!(
                    "Moving backgrounds behind names in the member and DM lists."
                ))
                .switch("nameplates", s.show_nameplates, |value, _, cx| {
                    prefs::edit(cx, |s| s.show_nameplates = value)
                }),
            Setting::ProfileEffects => row
                .note(diddy_i18n::t!(
                    "Animated overlays other people put on their profile card."
                ))
                .switch("profile-effects", s.show_profile_effects, |value, _, cx| {
                    prefs::edit(cx, |s| s.show_profile_effects = value)
                }),
            Setting::ProfileFrames => row
                .note(diddy_i18n::t!(
                    "Decorative frames other people put around their profile card."
                ))
                .switch("profile-frames", s.show_profile_frames, |value, _, cx| {
                    prefs::edit(cx, |s| s.show_profile_frames = value)
                }),
            Setting::EmojiFont => {
                let (title, line) = emoji_font_model::row(
                    self.appearance.emoji_font,
                    emoji_font_model::System::current(),
                );
                Row::new(title).note(line)
            }
            _ => return None,
        })
    }

    /// Text size, motion and what the window and the room list show.
    fn display_section(
        &mut self,
        settings: &Settings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut display = vec![text_size_row(cx, settings.font_scale)];
        display.extend(self.desktop_rows(
            &[
                Setting::ReduceMotion,
                Setting::Monochrome,
                Setting::DmsInSpaces,
                Setting::DynamicTitle,
            ],
            window,
            cx,
        ));
        section(diddy_i18n::t!("Display"), vec![card(cx, display)])
    }

    fn pictures_section(
        &mut self,
        settings: &Settings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chips = h_flex()
            .flex_wrap()
            .gap(px(8.))
            .children(PLACES.map(|(id, label)| {
                let on = settings.animated_avatars.iter().any(|place| place == id);
                place_chip(cx, id, label, on)
            }));
        let mut pictures = vec![row_with(
            cx,
            diddy_i18n::t!("Pictures move in"),
            Some(diddy_i18n::text(PLACES_TEXT).into()),
            None,
            chips.into_any_element(),
        )];
        pictures.extend(self.desktop_rows(
            &[
                Setting::OnlySpeaking,
                Setting::Nameplates,
                Setting::ProfileEffects,
                Setting::ProfileFrames,
            ],
            window,
            cx,
        ));
        section(
            diddy_i18n::t!("Animated profile pictures"),
            vec![card(cx, pictures)],
        )
    }

    fn emoji_section(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.desktop_rows(&[Setting::EmojiFont], window, cx);
        section(diddy_i18n::t!("Emoji"), vec![card(cx, rows)])
    }

    /// The five colours and the occasion icons, with a ring on the chosen
    /// one; the choice is applied to the window, Dock, taskbar and tray by
    /// the desktop integration.
    fn app_icon_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let chosen = self.shown_icon(cx);
        let error = self.appearance.icon_error.clone().map(|error| {
            kit::error_line(
                cx,
                diddy_i18n::t!("The icon could not be changed: {{error}}", error = error),
            )
        });
        let icons = h_flex().flex_wrap().gap(px(4.)).p(px(12.)).children(
            app_icon::ALL
                .iter()
                .zip(self.appearance.icon_previews.iter())
                .map(|(icon, picture)| {
                    let id = icon.id;
                    let on = id == chosen;
                    let tile = v_flex()
                        .id(SharedString::from(format!("app-icon-{id}")))
                        .min_w(fs(66.))
                        .gap(px(2.))
                        .items_center()
                        .p(px(6.))
                        .rounded(radius::ROW)
                        .border_2()
                        .border_color(if on {
                            theme.primary
                        } else {
                            theme.background.opacity(0.)
                        })
                        .cursor_pointer();
                    focus::control(tile, &theme)
                        .when(!on, |el| el.hover(|el| el.bg(theme.list_hover)))
                        .child(
                            crate::theme::img(picture.clone())
                                .size(px(44.))
                                .object_fit(ObjectFit::Contain),
                        )
                        .child(
                            div()
                                .text_size(fs(12.))
                                .when(on, |el| el.font_weight(FontWeight::SEMIBOLD))
                                .child(diddy_i18n::text(icon.label)),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.choose_icon(icon, cx)))
                }),
        );
        section(
            diddy_i18n::t!("App Icon"),
            vec![
                card(cx, vec![icons.into_any_element()]),
                kit::hint(
                    cx,
                    app_icon::footer(cfg!(target_os = "linux"), native::native(cx).is_some()),
                ),
            ]
            .into_iter()
            .chain(error)
            .collect(),
        )
    }

    /// The icon that has the mark: the one just chosen, or what the system shows.
    pub(in crate::views) fn shown_icon(&self, cx: &gpui::App) -> &'static str {
        self.appearance.icon.shown(app_icon::current(cx).id)
    }

    pub(in crate::views) fn choose_icon(
        &mut self,
        icon: &'static app_icon::AppIcon,
        cx: &mut Context<Self>,
    ) {
        self.appearance.icon_error = None;
        // Only the system of a phone takes its time and may refuse.
        let turn = native::native(cx)
            .is_some()
            .then(|| self.appearance.icon.choose(icon.id));
        native::haptic(Haptic::Selection, cx);
        let this = cx.weak_entity();
        app_icon::choose(
            icon,
            move |result, cx| {
                this.update(cx, |this, cx| {
                    let latest = turn.is_some_and(|turn| this.appearance.icon.answered(turn));
                    // Who chose another one in the meantime does not wait for this any more.
                    if latest {
                        if result.is_err() {
                            native::haptic(Haptic::Failure, cx);
                        }
                        this.appearance.icon_error = result.err();
                    }
                    cx.notify();
                })
                .ok();
            },
            cx,
        );
        cx.notify();
    }

    fn language_section(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let settings = prefs::current(cx);
        let languages = diddy_i18n::languages();
        let active = diddy_i18n::active_language();
        let picker = language_model::picker(&languages, &active, &settings.language);
        let options: Vec<SharedString> = picker.labels.into_iter().map(Into::into).collect();
        let choices = picker.prefs;
        let select = kit::select(
            cx,
            window,
            "language-select",
            diddy_i18n::t!("Language"),
            &options,
            picker.selected,
            move |index, _, cx| {
                if let Some(pref) = choices.get(index).cloned() {
                    prefs::edit(cx, |s| s.language = pref);
                }
            },
        );
        let template = button(
            "translation-export",
            t!("Export template"),
            Tone::Secondary,
            cx.listener(|this, _, _, cx| this.export_template(cx)),
        );
        let load = button(
            "translation-load",
            t!("Load language file…"),
            Tone::Secondary,
            cx.listener(|this, _, _, cx| this.load_language_file(cx)),
        );
        let remove = language_model::removable(&languages, &active).map(|language| {
            let code = language.code.clone();
            button(
                "translation-remove",
                t!("Remove language file"),
                Tone::Secondary,
                cx.listener(move |this, _, _, cx| this.remove_language_file(code.clone(), cx)),
            )
        });
        let mut rows = vec![row(
            cx,
            t!("Language"),
            Some(
                t!("Language of the Diddy interface. Messages and names stay as they are.").into(),
            ),
            Some(select),
        )];
        rows.extend(
            languages::broken_files()
                .into_iter()
                .enumerate()
                .map(|(index, broken)| self.broken_language_row(index, broken, cx)),
        );
        rows.push(row(
            cx,
            t!("Translate Diddy"),
            Some(
                t!("Export a file with every text, translate it and load it here. How it works: docs/translating.md.")
                    .into(),
            ),
            Some(
                h_flex()
                    .gap(px(8.))
                    .flex_wrap()
                    .child(template)
                    .child(load)
                    .children(remove)
                    .into_any_element(),
            ),
        ));
        match (&self.appearance.error, &self.appearance.language_notice) {
            (Some(error), _) => rows.push(kit::padded(kit::error_line(cx, error.clone()))),
            (None, Some(notice)) => rows.push(kit::padded(kit::hint(cx, notice.clone()))),
            (None, None) => {}
        }
        section(t!("Language"), vec![card(cx, rows)])
    }

    /// A language file that could not be loaded: why, and a way to remove it.
    fn broken_language_row(
        &self,
        index: usize,
        broken: BrokenFile,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let file = broken.file;
        let removal = if self.appearance.removing.as_ref() == Some(&file) {
            h_flex()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        // Wraps on a phone instead of pushing the buttons out.
                        .min_w_0()
                        .text_size(fs(12.))
                        .child(t!("Remove Diddy's copy of this file?")),
                )
                .child(button(
                    ("broken-language-keep", index),
                    t!("Cancel"),
                    Tone::Secondary,
                    cx.listener(|this, _, _, cx| {
                        this.appearance.removing = None;
                        cx.notify();
                    }),
                ))
                .child(button(
                    ("broken-language-remove", index),
                    t!("Remove"),
                    Tone::Critical,
                    cx.listener(move |this, _, _, cx| {
                        this.appearance.removing = None;
                        this.remove_broken_language_file(file.clone(), cx);
                    }),
                ))
        } else {
            h_flex().child(button(
                ("broken-language-uninstall", index),
                t!("Remove language file"),
                Tone::CriticalSoft,
                cx.listener(move |this, _, _, cx| {
                    this.appearance.removing = Some(file.clone());
                    cx.notify();
                }),
            ))
        };
        let below = v_flex()
            .gap(px(8.))
            .child(
                div()
                    .text_size(fs(12.))
                    .text_color(cx.theme().danger)
                    .child(broken.reason),
            )
            .child(removal)
            .into_any_element();
        row_with(
            cx,
            broken.title,
            Some(
                t!("This language file cannot be used. Load a corrected one, or remove it.").into(),
            ),
            None,
            below,
        )
    }

    fn export_template(&mut self, cx: &mut Context<Self>) {
        let name = format!("{}.json", diddy_i18n::active_language());
        let prompt = crate::choose_place(cx, &name);
        let core = self.state.read(cx).core().clone();
        cx.spawn(async move |this, cx| {
            let result = match prompt.await {
                Ok(Ok(Some(path))) => core
                    .export_translation_template(path.clone())
                    .await
                    .map(|()| Some(t!("Saved the template as {{path}}.", path = path.display()))),
                Ok(Err(err)) => Err(err.context(t!("Could not open the file dialog"))),
                Ok(Ok(None)) | Err(_) => Ok(None),
            };
            this.update(cx, |this, cx| this.language_result(result, cx))
                .ok();
        })
        .detach();
    }

    fn load_language_file(&mut self, cx: &mut Context<Self>) {
        let picked = crate::choose_files(
            cx,
            PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some(t!("Load language file").into()),
            },
        );
        let core = self.state.read(cx).core().clone();
        cx.spawn(async move |this, cx| {
            let path = match picked.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Err(err)) => {
                    let err = Err(err.context(t!("Could not open the file dialog")));
                    this.update(cx, |this, cx| this.language_result(err, cx))
                        .ok();
                    return;
                }
                Ok(Ok(None)) | Err(_) => None,
            };
            let Some(path) = path else { return };
            let loaded = core.load_language_file(path).await;
            this.update(cx, |this, cx| {
                let result = loaded.map(|language| {
                    let code = language.code.clone();
                    prefs::edit(cx, |s| s.language = code);
                    // The same code again: the observer sees no change.
                    prefs::apply_language(cx);
                    Some(t!("Loaded {{name}}.", name = language.name))
                });
                this.language_result(result, cx);
            })
            .ok();
        })
        .detach();
    }

    fn remove_language_file(&mut self, code: String, cx: &mut Context<Self>) {
        let remove = self.state.read(cx).core().remove_language_file(code);
        cx.spawn(async move |this, cx| {
            let result = remove.await;
            this.update(cx, |this, cx| {
                if result.is_ok() {
                    prefs::apply_language(cx);
                }
                this.language_result(result.map(|()| None), cx);
            })
            .ok();
        })
        .detach();
    }

    fn remove_broken_language_file(&mut self, file: OsString, cx: &mut Context<Self>) {
        let remove = self.state.read(cx).core().remove_broken_language_file(file);
        cx.spawn(async move |this, cx| {
            let result = remove.await.map(|()| None);
            this.update(cx, |this, cx| this.language_result(result, cx))
                .ok();
        })
        .detach();
    }

    fn language_result(&mut self, result: anyhow::Result<Option<String>>, cx: &mut Context<Self>) {
        match result {
            Ok(notice) => {
                self.appearance.error = None;
                self.appearance.language_notice = notice.map(Into::into);
            }
            Err(err) => {
                self.appearance.error = Some(format!("{err:#}").into());
                self.appearance.language_notice = None;
            }
        }
        cx.notify();
    }

    fn theme_section(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let settings = prefs::current(cx);
        let follows_system = settings.theme_mode == ThemeMode::System;
        let system_dark = theme::is_dark(ThemeMode::System, cx.window_appearance());

        let mut rows = self.desktop_rows(&[Setting::MatchSystem], window, cx);
        if follows_system {
            rows.extend(Slot::ALL.map(|slot| slot_row(cx, &settings, slot, system_dark)));
        } else {
            let choose = |id, cx: &mut gpui::App| prefs::edit(cx, |s| choose_fixed(s, id));
            let (light, dark): (Vec<_>, Vec<_>) =
                all_themes(&settings).into_iter().partition(|def| !def.dark);
            let groups = [
                (diddy_i18n::t!("Light themes"), "light-grid", light),
                (diddy_i18n::t!("Dark themes"), "dark-grid", dark),
            ];
            let theme = cx.theme().clone();
            rows.push(
                v_flex()
                    .w_full()
                    .px(px(12.))
                    .py(px(12.))
                    .gap(px(12.))
                    .children(groups.map(|(title, id, defs)| {
                        let tiles = defs.into_iter().map(|def| {
                            let state = if def.id == settings.theme {
                                TileState::InUse
                            } else {
                                TileState::Plain
                            };
                            theme_tile(cx, id, &def, state, choose)
                        });
                        v_flex()
                            .gap(px(4.))
                            .child(
                                div()
                                    .px(px(4.))
                                    .text_size(fs(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.muted_foreground)
                                    .child(title),
                            )
                            .child(tile_grid(tiles))
                    }))
                    .into_any_element(),
            );
        }
        let title = t!("Accent color");
        let (choices, selected) = self.accent_choices(cx);
        let controls = v_flex()
            .w_full()
            .gap(px(6.))
            .px(px(16.))
            .py(px(10.))
            .child(
                h_flex()
                    .justify_between()
                    .child(div().text_size(fs(14.)).child(title))
                    .child(selected),
            )
            .child(choices);
        rows.push(kit::marked(cx, title, controls).into_any_element());
        rows.extend(self.picker_below(ColorTarget::OwnAccent, window, cx));
        section(diddy_i18n::t!("Theme"), vec![card(cx, rows)])
    }

    fn accent_choices(&self, cx: &Context<Self>) -> (AnyElement, AnyElement) {
        let settings = prefs::get(cx);
        let theme = cx.theme();
        let name = |option| match option {
            Accent::Default => t!("Theme"),
            Accent::Pink => t!("Pink"),
            Accent::Blue => t!("Blue"),
            Accent::Green => t!("Green"),
            Accent::Violet => t!("Violet"),
            Accent::Orange => t!("Orange"),
            Accent::Own => t!("Own color"),
        };
        let options = Accent::ALL.into_iter().enumerate().map(|(index, option)| {
            let selected = settings.accent == option;
            let color = theme::accent_color(option, settings);
            let fill = color.map_or(theme.secondary, |color| gpui::rgb(color).into());
            let label = name(option);
            let swatch = div()
                .size(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_1()
                .border_color(theme.foreground.opacity(0.16))
                .bg(fill)
                .when(option == Accent::Default, |el| {
                    el.child(icon(Icon::Sun, px(16.)))
                })
                .when(option == Accent::Own, |el| {
                    el.child(
                        icon(Icon::Pencil, px(15.))
                            .color(theme::accent_ink(color.unwrap_or_default())),
                    )
                });
            let button = div()
                .id(("accent-color", index))
                .size(px(44.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .cursor_pointer()
                .child(
                    div()
                        .p(px(2.))
                        .rounded_full()
                        .border_2()
                        .border_color(if selected {
                            theme.foreground
                        } else {
                            gpui::transparent_black()
                        })
                        .child(swatch),
                );
            focus::control(button, theme)
                .hover(|el| el.bg(theme.list_hover))
                .active(|el| el.bg(theme.ghost_active))
                .tooltip(move |_, cx| crate::components::Tooltip::text(label, cx))
                .on_click(cx.listener(move |this, _, window, cx| {
                    native::haptic(Haptic::Selection, cx);
                    prefs::edit(cx, |s| s.accent = option);
                    if option == Accent::Own {
                        this.toggle_picker(ColorTarget::OwnAccent, window, cx);
                    } else {
                        this.appearance.picker = None;
                        cx.notify();
                    }
                }))
        });
        let selected = div()
            .text_size(fs(13.))
            .text_color(theme.muted_foreground)
            .child(name(settings.accent));
        (
            h_flex()
                .w_full()
                .flex_wrap()
                .children(options)
                .into_any_element(),
            selected.into_any_element(),
        )
    }

    pub(super) fn accent_cells(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Cells {
        let (choices, selected) = self.accent_choices(cx);
        Cells::titled(t!("Accent color"))
            .cell(Cell::own(
                "accent-choices",
                v_flex()
                    .items_center()
                    .mx(px(-8.))
                    .child(choices)
                    .child(selected),
            ))
            .cells(self.picker_cell(ColorTarget::OwnAccent, window, cx))
    }

    /// "Custom Theme": the three colours of the Custom theme.
    fn custom_theme_section(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let settings = prefs::current(cx);
        let mut rows = Vec::new();
        for (target, id, title) in custom_colors() {
            rows.push(self.color_row(&settings, target, id, title, None, cx));
            rows.extend(self.picker_below(target, window, cx));
        }
        rows.push(row(
            cx,
            diddy_i18n::t!("Reset Colors"),
            Some(diddy_i18n::t!("Go back to the default custom colors.").into()),
            Some(
                button(
                    "custom-reset",
                    diddy_i18n::t!("Reset"),
                    Tone::Secondary,
                    cx.listener(|this, _, _, cx| this.reset_custom_colors(cx)),
                )
                .into_any_element(),
            ),
        ));
        section(
            diddy_i18n::t!("Custom Theme"),
            vec![
                card(cx, rows),
                kit::hint(cx, diddy_i18n::t!("Colors of the Custom theme.")),
            ],
        )
    }

    fn reset_custom_colors(&mut self, cx: &mut Context<Self>) {
        self.appearance.picker = None;
        prefs::edit(cx, |s| {
            s.custom_accent = CUSTOM_ACCENT_DEFAULT.into();
            s.custom_background = CUSTOM_BACKGROUND_DEFAULT.into();
            s.custom_text = CUSTOM_TEXT_DEFAULT.into();
        });
        cx.notify();
    }

    /// A row with a colour well; a click opens the picker below it.
    fn color_row(
        &mut self,
        settings: &Settings,
        target: ColorTarget,
        id: &'static str,
        title: &'static str,
        description: Option<SharedString>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.appearance.picker.is_some_and(|p| p.target == target);
        let view = cx.weak_entity();
        let well = color_well(cx, id, target.get(settings), open, move |window, cx| {
            view.update(cx, |this, cx| this.toggle_picker(target, window, cx))
                .ok();
        });
        row(cx, title, description, Some(well))
    }

    fn toggle_picker(&mut self, target: ColorTarget, window: &mut Window, cx: &mut Context<Self>) {
        if self.appearance.picker.is_some_and(|p| p.target == target) {
            self.appearance.picker = None;
        } else {
            let color = target.get(&prefs::current(cx));
            self.appearance.picker = Some(Picker {
                target,
                hsl: to_hsl(color),
            });
            self.appearance.hex.update(cx, |input, cx| {
                input.set_value(format_hex_color(color), window, cx)
            });
        }
        cx.notify();
    }

    /// Moves one of the picker's sliders (0 hue, 1 saturation, 2 lightness).
    fn picker_component(
        &mut self,
        component: usize,
        value: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picker) = self.appearance.picker.as_mut() else {
            return;
        };
        match component {
            0 => picker.hsl.0 = value,
            1 => picker.hsl.1 = value / 100.,
            _ => picker.hsl.2 = value / 100.,
        }
        let color = from_hsl(picker.hsl.0, picker.hsl.1, picker.hsl.2);
        let target = picker.target;
        prefs::edit(cx, |s| target.set(s, color));
        self.appearance.hex.update(cx, |input, cx| {
            input.set_value(format_hex_color(color), window, cx)
        });
        cx.notify();
    }

    /// The picker as a row of the card, if it is open for `target`.
    fn picker_below(
        &mut self,
        target: ColorTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let picker = self.appearance.picker.filter(|p| p.target == target)?;
        let (hue, saturation, lightness) = picker.hsl;
        let typed = self.appearance.hex.read(cx).value().trim().to_owned();
        let invalid = parse_hex_color(&typed).is_none();
        let hex_field = v_flex()
            .w(fs(120.))
            .gap(px(4.))
            .child(kit::field(cx, self.appearance.hex.clone()))
            .when(invalid, |el| {
                el.child(kit::error_line(cx, diddy_i18n::t!("Use the form #RRGGBB.")))
            });
        let view = cx.weak_entity();
        let slider = |window: &mut Window,
                      cx: &mut Context<Self>,
                      component: usize,
                      id: &'static str,
                      name: &'static str,
                      value: f32,
                      range: (f32, f32),
                      label: String,
                      segments| {
            let view = view.clone();
            controls::slider(
                cx,
                window,
                id,
                name,
                value,
                (range.0, range.1, 1.),
                label,
                Some(segments),
                move |value, window, cx| {
                    view.update(cx, |this, cx| {
                        this.picker_component(component, value, window, cx)
                    })
                    .ok();
                },
            )
        };
        let hue_slider = slider(
            window,
            cx,
            0,
            "picker-hue",
            diddy_i18n::t!("Hue"),
            hue,
            (0., 360.),
            format!("{hue:.0}°"),
            hue_segments(),
        );
        let saturation_slider = slider(
            window,
            cx,
            1,
            "picker-saturation",
            diddy_i18n::t!("Saturation"),
            saturation * 100.,
            (0., 100.),
            format!("{:.0}%", saturation * 100.),
            gradient_segments(&[from_hsl(hue, 0., lightness), from_hsl(hue, 1., lightness)]),
        );
        let lightness_slider = slider(
            window,
            cx,
            2,
            "picker-lightness",
            diddy_i18n::t!("Lightness"),
            lightness * 100.,
            (0., 100.),
            format!("{:.0}%", lightness * 100.),
            gradient_segments(&[0x000000, from_hsl(hue, saturation, 0.5), 0xffffff]),
        );
        Some(
            div()
                .w_full()
                .px(px(16.))
                .pb(px(14.))
                .child(v_flex().gap(px(10.)).children([
                    picker_row(cx, diddy_i18n::t!("Hex"), hex_field.into_any_element()),
                    picker_row(cx, diddy_i18n::t!("Hue"), hue_slider),
                    picker_row(cx, diddy_i18n::t!("Saturation"), saturation_slider),
                    picker_row(cx, diddy_i18n::t!("Lightness"), lightness_slider),
                ]))
                .into_any_element(),
        )
    }

    /// "Background": gradient, picture, GIF or video behind the app.
    fn background_section(
        &mut self,
        settings: &Settings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let file = settings.background_file.clone();
        let file_name = file
            .as_deref()
            .and_then(|path| std::path::Path::new(path).file_name())
            .map(|name| name.to_string_lossy().into_owned());
        let view = cx.weak_entity();
        let choose = button(
            "background-choose",
            diddy_i18n::t!("Choose File…"),
            Tone::Secondary,
            {
                let view = view.clone();
                move |_, _, cx| {
                    view.update(cx, |this, cx| this.choose_background(cx)).ok();
                }
            },
        );
        // Only where the system can do it; a compositor may start or stop to while this is open.
        let least_opacity = window_blur::offered().then(|| window_blur::least_opacity(cx.theme()));
        let mut rows: Vec<_> = least_opacity
            .map(|least| {
                switch_row(
                    cx,
                    "blur-behind-window",
                    diddy_i18n::t!("Blur Behind Window"),
                    Some(window_blur::note(settings, least)),
                    settings.blur_behind_window,
                    |value, _, cx| prefs::edit(cx, |s| s.blur_behind_window = value),
                )
            })
            .into_iter()
            .collect();
        rows.push(switch_row(
            cx,
            "gradient-background",
            diddy_i18n::t!("Gradient Background"),
            None,
            settings.gradient_background,
            |value, _, cx| prefs::edit(cx, |s| s.gradient_background = value),
        ));
        if settings.gradient_background {
            for (target, id, title) in [
                (
                    ColorTarget::GradientStart,
                    "gradient-start",
                    diddy_i18n::t!("Gradient Start"),
                ),
                (
                    ColorTarget::GradientEnd,
                    "gradient-end",
                    diddy_i18n::t!("Gradient End"),
                ),
            ] {
                rows.push(self.color_row(settings, target, id, title, None, cx));
                rows.extend(self.picker_below(target, window, cx));
            }
            let angle = controls::slider(
                cx,
                window,
                "gradient-angle",
                diddy_i18n::t!("Angle"),
                f32::from(settings.gradient_angle),
                (
                    0.,
                    f32::from(GRADIENT_ANGLE_MAX),
                    f32::from(GRADIENT_ANGLE_STEP),
                ),
                format!("{}°", settings.gradient_angle),
                None,
                |value, _, cx| {
                    prefs::edit(cx, |s| {
                        s.gradient_angle = clamp_gradient_angle(value as i32)
                    })
                },
            );
            rows.push(row(cx, diddy_i18n::t!("Angle"), None, Some(angle)));
        }
        rows.push(row(
            cx,
            diddy_i18n::t!("Image, GIF or Video"),
            Some(
                file_name
                    .unwrap_or_else(|| diddy_i18n::t!("No file chosen.").into())
                    .into(),
            ),
            Some(if file.is_some() {
                h_flex()
                    .gap(px(8.))
                    .child(button(
                        "background-clear",
                        diddy_i18n::t!("Remove"),
                        Tone::Quiet,
                        |_, _, cx| {
                            prefs::edit(cx, |s| s.background_file = None);
                            #[cfg(not(target_family = "wasm"))]
                            forget(&prefs::data_folder(cx));
                            #[cfg(target_family = "wasm")]
                            diddy_core::chosen_files::background::forget();
                        },
                    ))
                    .child(choose)
                    .into_any_element()
            } else {
                choose.into_any_element()
            }),
        ));
        if is_video(file.as_deref()) {
            rows.push(switch_row(
                cx,
                "background-video-sound",
                diddy_i18n::t!("Video Sound"),
                None,
                settings.background_video_sound,
                |value, _, cx| prefs::edit(cx, |s| s.background_video_sound = value),
            ));
            if settings.background_video_sound {
                let volume = controls::slider(
                    cx,
                    window,
                    "background-volume",
                    diddy_i18n::t!("Volume"),
                    f32::from(settings.background_volume),
                    (0., 100., 5.),
                    format!("{}%", settings.background_volume),
                    None,
                    |value, _, cx| prefs::edit(cx, |s| s.background_volume = value as u8),
                );
                rows.push(row(cx, diddy_i18n::t!("Volume"), None, Some(volume)));
            }
        }
        // Over the desktop it does not go below what the text needs.
        let least_opacity = least_opacity.filter(|_| window_blur::wanted(settings));
        if settings.gradient_background || file.is_some() || least_opacity.is_some() {
            let least = least_opacity.unwrap_or(PANEL_OPACITY_MIN);
            let shown = settings.panel_opacity.max(least);
            let opacity = controls::slider(
                cx,
                window,
                "panel-opacity",
                diddy_i18n::t!("Panel Opacity"),
                f32::from(shown),
                (
                    f32::from(least),
                    f32::from(PANEL_OPACITY_MAX),
                    f32::from(window_blur::STEP),
                ),
                format!("{shown}%"),
                None,
                |value, _, cx| {
                    prefs::edit(cx, |s| s.panel_opacity = clamp_panel_opacity(value as i32))
                },
            );
            rows.push(row(
                cx,
                diddy_i18n::t!("Panel Opacity"),
                Some(
                    diddy_i18n::t!("How opaque the panels in front of the background are.").into(),
                ),
                Some(opacity),
            ));
        }
        let mut children = vec![card(cx, rows)];
        if let Some(error) = self.appearance.background_error.clone() {
            children.push(kit::error_line(cx, error));
        }
        if let Some(error) = crate::views::backdrop::file_error(file.as_deref(), cx) {
            children.push(kit::error_line(cx, error.to_owned()));
        }
        children.extend(file_hint(file.as_deref()).map(|hint| kit::hint(cx, hint)));
        children.push(kit::hint(
            cx,
            diddy_i18n::t!("Shown behind the app with any theme."),
        ));

        section(diddy_i18n::t!("Background"), children)
    }

    fn choose_background(&mut self, cx: &mut Context<Self>) {
        let picked = crate::choose_files(
            cx,
            PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some(diddy_i18n::t!("Choose background").into()),
            },
        );
        // A phone hands over a copy that does not last.
        #[cfg(not(target_family = "wasm"))]
        let folder = crate::native::native(cx).map(|_| prefs::data_folder(cx));
        cx.spawn(async move |this, cx| {
            let chosen = match picked.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Err(err)) => {
                    let error = diddy_i18n::t!(
                        "Could not open the file dialog: {{error}}",
                        error = format!("{:#}", err)
                    );
                    return this.update(cx, |this, cx| this.background_failed(error, cx));
                }
                _ => None,
            };
            let Some(chosen) = chosen else { return Ok(()) };
            #[cfg(target_family = "wasm")]
            let file = {
                let stamp = web_time::SystemTime::now()
                    .duration_since(web_time::UNIX_EPOCH)
                    .map_or(0, |t| t.as_millis());
                let limit = if is_video(chosen.to_str()) { 128 } else { 64 };
                match diddy_core::chosen_files::metadata(&chosen) {
                    Ok(meta) if meta.len <= limit * 1024 * 1024 => {
                        diddy_core::chosen_files::background::keep(&chosen, stamp).await
                    }
                    Ok(_) => Err(std::io::Error::other("Background file too large")),
                    Err(err) => Err(err),
                }
            };
            #[cfg(not(target_family = "wasm"))]
            let file = match folder {
                Some(folder) => {
                    let now = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH);
                    let stamp = now.map_or(0, |now| now.as_millis());
                    cx.background_spawn(async move { keep(&chosen, &folder, stamp) })
                        .await
                }
                None => Ok(chosen.to_string_lossy().into_owned()),
            };
            this.update(cx, |this, cx| match file {
                Ok(file) => prefs::edit(cx, |s| s.background_file = Some(file)),
                Err(error) => {
                    let error = diddy_i18n::t!("Could not read the file: {{error}}", error = error);
                    this.background_failed(error, cx);
                }
            })
        })
        .detach_and_log_err(cx);
    }

    fn background_failed(&mut self, error: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.appearance.background_error = Some(error.into());
        cx.notify();
    }
}

/// How many icons are beside each other: fewer once their names need more room.
fn icon_columns(font_scale: u16) -> usize {
    if font_scale > 115 { 3 } else { 4 }
}

/// The pages of a phone about the look of the app.
impl SettingsView {
    /// The name of the theme chosen for `slot`, or of the one theme.
    pub(super) fn theme_name(&self, slot: Option<Slot>, cx: &gpui::App) -> &'static str {
        let settings = prefs::get(cx);
        let id = slot.map_or(settings.theme.as_str(), |slot| slot.theme_id(settings));
        diddy_i18n::text(theme_def(settings, id).name)
    }

    /// The themes as small pictures of the app, for `slot` or all of them.
    pub(super) fn themes_cells(&self, slot: Option<Slot>, cx: &mut Context<Self>) -> Vec<Cells> {
        let settings = prefs::current(cx);
        let system_dark = theme::is_dark(ThemeMode::System, cx.window_appearance());
        let grid = |id: &'static str, title, defs: Vec<ThemeDef>, cx: &gpui::App| {
            let tiles = defs.into_iter().map(|def| {
                let state = match slot {
                    Some(slot) => choice::tile_state(&settings, slot, def.id, system_dark),
                    None if def.id == settings.theme => TileState::InUse,
                    None => TileState::Plain,
                };
                // The one saved for the other appearance is the chosen one of this page.
                let state = match state {
                    TileState::Saved => TileState::InUse,
                    state => state,
                };
                theme_tile(cx, id, &def, state, move |id, cx| {
                    native::haptic(Haptic::Selection, cx);
                    prefs::edit(cx, |s| match slot {
                        Some(slot) => choose_for_slot(s, slot, id),
                        None => choose_fixed(s, id),
                    })
                })
            });
            let grid = div().mx(px(-8.)).child(tile_grid(tiles));
            Cells::new().title(title).cell(Cell::own(id, grid))
        };
        match slot {
            Some(slot) => {
                let offered: Vec<_> = all_themes(&settings)
                    .into_iter()
                    .filter(|def| slot.offers(def))
                    .collect();
                let name = self.theme_name(Some(slot), cx);
                vec![
                    grid("themes", None, offered, cx).note(choice::slot_description(
                        slot,
                        system_dark,
                        name,
                    )),
                ]
            }
            None => {
                let (light, dark): (Vec<_>, Vec<_>) =
                    all_themes(&settings).into_iter().partition(|def| !def.dark);
                vec![
                    grid(
                        "light-themes",
                        Some(diddy_i18n::t_mark!("Light themes")),
                        light,
                        cx,
                    ),
                    grid(
                        "dark-themes",
                        Some(diddy_i18n::t_mark!("Dark themes")),
                        dark,
                        cx,
                    ),
                ]
            }
        }
    }

    /// The colours of the Custom theme; a tap opens the picker under one.
    pub(super) fn custom_theme_cells(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Cells> {
        let settings = prefs::current(cx);
        let mut colors = Cells::new();
        for (target, id, title) in custom_colors() {
            let color = target.get(&settings);
            let swatch = div()
                .size(px(30.))
                .rounded_full()
                .border_2()
                .border_color(cx.theme().foreground.opacity(0.18))
                .bg(gpui::rgb(color));
            colors = colors.cell(
                Cell::new(id, title)
                    .value(Some(format_hex_color(color).into()))
                    .end(End::Own(swatch.into_any_element()))
                    .on_press(cx.listener(move |this, _, window, cx| {
                        this.toggle_picker(target, window, cx)
                    })),
            );
            colors = colors.cells(self.picker_cell(target, window, cx));
        }
        let reset = Cell::new("custom-reset", diddy_i18n::t!("Reset Colors"))
            .color(cx.theme().primary)
            .on_press(cx.listener(|this, _, _, cx| this.reset_custom_colors(cx)));
        vec![
            colors.note(diddy_i18n::t!("Colors of the Custom theme.")),
            Cells::new().cell(reset),
        ]
    }

    fn picker_cell(
        &mut self,
        target: ColorTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Cell> {
        let picker = self.appearance.picker.filter(|p| p.target == target)?;
        let (hue, saturation, lightness) = picker.hsl;
        let parts = [
            (hue, 360., hue_segments()),
            (
                saturation * 100.,
                100.,
                gradient_segments(&[from_hsl(hue, 0., lightness), from_hsl(hue, 1., lightness)]),
            ),
            (
                lightness * 100.,
                100.,
                gradient_segments(&[0x000000, from_hsl(hue, saturation, 0.5), 0xffffff]),
            ),
        ];
        let mut column = v_flex().w_full().gap(px(24.)).py(px(4.));
        for (index, (value, most, track)) in parts.into_iter().enumerate() {
            let view = cx.weak_entity();
            column = column.child(cells::slider(
                cx,
                window,
                ("picker", index),
                value,
                (0., most, 1.),
                None,
                None,
                Some(track),
                move |value, window, cx| {
                    view.update(cx, |this, cx| {
                        this.picker_component(index, value, window, cx)
                    })
                    .ok();
                },
            ));
        }
        let typed = self.appearance.hex.read(cx).value().trim().to_owned();
        let invalid = parse_hex_color(&typed).is_none();
        let column = column.child(
            div()
                .relative()
                .child(cells::field_place(&self.appearance.hex))
                .text_color(if invalid {
                    cx.theme().danger
                } else {
                    cx.theme().foreground
                })
                .child(self.appearance.hex.clone()),
        );
        Some(Cell::own("picker", column))
    }

    /// The text size: a slider, and what messages look like with it.
    pub(super) fn text_size_cells(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Cells> {
        let scale = prefs::get(cx).font_scale;
        let letter = |size: f32| {
            // They stand for the ends, so they stay as they are.
            Some(
                div()
                    .text_size(px(size))
                    .line_height(px(26.))
                    .child("A")
                    .into_any_element(),
            )
        };
        let slider = cells::slider(
            cx,
            window,
            "text-size",
            f32::from(scale),
            (
                f32::from(FONT_SCALE_MIN),
                f32::from(FONT_SCALE_MAX),
                f32::from(FONT_SCALE_STEP),
            ),
            letter(15.),
            letter(25.),
            None,
            |value, _, cx| prefs::edit(cx, |s| s.font_scale = clamp_font_scale(value as i32)),
        );
        let theme = cx.theme();
        let bubble = |own: bool, text: &'static str| {
            h_flex().when(own, |el| el.justify_end()).child(
                div()
                    .max_w(gpui::relative(0.85))
                    .px(px(14.))
                    .py(px(8.))
                    .rounded(px(18.))
                    .map(|el| {
                        if own {
                            el.bg(theme.primary).text_color(theme.primary_foreground)
                        } else {
                            el.bg(theme.foreground.opacity(0.09))
                        }
                    })
                    // As the messages of a phone.
                    .text_size(fs(15.))
                    .line_height(fs(20.))
                    .child(text),
            )
        };
        let sample = v_flex()
            .w_full()
            .gap(px(8.))
            .child(bubble(
                false,
                diddy_i18n::t!("This is how messages look at this size."),
            ))
            .child(bubble(true, diddy_i18n::t!("Easy to read!")));
        let mut groups = vec![
            Cells::new()
                .cell(Cell::own("text-size-slider", slider))
                .note(diddy_i18n::t!("Makes all text in Diddy larger or smaller.")),
            Cells::titled(diddy_i18n::t!("Preview")).cell(Cell::own("text-size-sample", sample)),
        ];
        if scale != FONT_SCALE_DEFAULT {
            groups.push(
                Cells::new().cell(
                    Cell::new("text-size-reset", diddy_i18n::t!("Reset"))
                        .color(theme.primary)
                        .on_press(|_, _, cx| {
                            prefs::edit(cx, |s| s.font_scale = FONT_SCALE_DEFAULT)
                        }),
                ),
            );
        }
        groups
    }

    /// The icons for the home screen in columns of the same width.
    pub(super) fn icon_cells(&self, cx: &mut Context<Self>) -> Cells {
        const SIDE: f32 = 60.;
        const CORNER: f32 = 13.5;
        const GAP: f32 = 3.;
        const RING: f32 = 3.;
        let theme = cx.theme().clone();
        let chosen = self.shown_icon(cx);
        let columns = icon_columns(prefs::get(cx).font_scale);
        let caption = cells::caption_size(prefs::get(cx).font_scale);
        let icons: Vec<_> = app_icon::ALL
            .iter()
            .zip(&self.appearance.icon_previews)
            .collect();
        let tile = |icon: &'static app_icon::AppIcon, picture: &Arc<RenderImage>| {
            let on = icon.id == chosen;
            let picture = div()
                .relative()
                .p(px(GAP))
                .rounded(px(CORNER + GAP + RING))
                .border(px(RING))
                .border_color(if on {
                    theme.primary
                } else {
                    gpui::transparent_black()
                })
                .child(
                    crate::theme::img(picture.clone())
                        .size(px(SIDE))
                        .rounded(px(CORNER))
                        .object_fit(ObjectFit::Cover),
                )
                .when(on, |el| el.child(chosen_mark(&theme)));
            v_flex()
                .id(SharedString::from(format!("app-icon-{}", icon.id)))
                .relative()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(4.))
                .child(picture)
                .child(
                    div()
                        .max_w_full()
                        .truncate()
                        .text_size(px(caption))
                        .line_height(px(caption + 5.))
                        .text_color(if on {
                            theme.primary
                        } else {
                            theme.muted_foreground
                        })
                        .child(diddy_i18n::text(icon.label)),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.choose_icon(icon, cx)))
        };
        let rows = icons.chunks(columns).map(|row| {
            let empty = columns - row.len();
            h_flex()
                .w_full()
                .items_start()
                .children(row.iter().map(|(icon, picture)| tile(icon, picture)))
                .children((0..empty).map(|_| div().flex_1()))
        });
        let grid = v_flex()
            .w_full()
            .gap(px(16.))
            .py(px(5.))
            .children(rows.collect::<Vec<_>>());
        Cells::new()
            .cell(Cell::own("app-icons", grid))
            .note(app_icon::footer(false, true))
            .error(self.appearance.icon_error.clone().map(|error| {
                diddy_i18n::t!("The icon could not be changed: {{error}}", error = error).into()
            }))
    }

    /// Where animated pictures play.
    pub(super) fn places_cells(&self, cx: &mut Context<Self>) -> Cells {
        let places = &prefs::get(cx).animated_avatars;
        let rows = PLACES.map(|(id, label)| {
            Cell::new(
                SharedString::from(format!("place-{id}")),
                diddy_i18n::text(place_on_phone(id, label)),
            )
            .end(End::Check(places.iter().any(|place| place == id)))
            .on_press(move |_, _, cx| {
                native::haptic(Haptic::Selection, cx);
                prefs::edit(cx, |s| toggle_place(s, id))
            })
        });
        Cells::titled(diddy_i18n::t!("Pictures move in"))
            .cells(rows)
            .note(diddy_i18n::text(PLACES_TEXT_PHONE))
    }

    /// The languages, the one on screen with a check mark.
    pub(super) fn language_cells(&self, cx: &mut Context<Self>) -> Cells {
        let picker = language_model::picker(
            &diddy_i18n::languages(),
            &diddy_i18n::active_language(),
            &prefs::get(cx).language,
        );
        let rows = picker.labels.into_iter().zip(picker.prefs).enumerate();
        let rows = rows.map(|(index, (label, pref))| {
            Cell::new(("language", index), label)
                .end(End::Check(index == picker.selected))
                .on_press(move |_, _, cx| {
                    native::haptic(Haptic::Selection, cx);
                    let pref = pref.clone();
                    prefs::edit(cx, |s| s.language = pref)
                })
        });
        Cells::new().cells(rows).note(t!(
            "Language of the Diddy interface. Messages and names stay as they are."
        ))
    }

    /// The language files that could not be loaded, each with why and a way to remove it.
    pub(super) fn broken_language_cells(&self, cx: &mut Context<Self>) -> Vec<Cells> {
        let danger = cx.theme().danger;
        let files = languages::broken_files().into_iter().enumerate();
        files
            .map(|(index, broken)| {
                let file = broken.file;
                let asked = self.appearance.removing.as_ref() == Some(&file);
                let label = if asked {
                    t!("Remove Diddy's copy of this file?")
                } else {
                    t!("Remove language file")
                };
                let remove = Cell::new(("broken-language-remove", index), label)
                    .color(danger)
                    .on_press(cx.listener(move |this, _, _, cx| {
                        if asked {
                            this.appearance.removing = None;
                            this.remove_broken_language_file(file.clone(), cx);
                        } else {
                            this.appearance.removing = Some(file.clone());
                        }
                        cx.notify();
                    }));
                Cells::new()
                    .cell(
                        Cell::new(("broken-language", index), broken.title)
                            .detail(Some(broken.reason.into())),
                    )
                    .cell(remove)
                    .note(t!(
                        "This language file cannot be used. Load a corrected one, or remove it."
                    ))
            })
            .collect()
    }

    /// Translating Diddy oneself.
    pub(super) fn translate_cells(&self, cx: &mut Context<Self>) -> Cells {
        let theme = cx.theme().clone();
        let languages = diddy_i18n::languages();
        let remove =
            language_model::removable(&languages, &diddy_i18n::active_language()).map(|language| {
                let code = language.code.clone();
                Cell::new("translation-remove", t!("Remove language file"))
                    .color(theme.danger)
                    .on_press(cx.listener(move |this, _, _, cx| {
                        this.remove_language_file(code.clone(), cx)
                    }))
            });
        let cells = Cells::titled(t!("Translate Diddy"))
            .cell(
                Cell::new("translation-export", t!("Export template"))
                    .color(theme.primary)
                    .on_press(cx.listener(|this, _, _, cx| this.export_template(cx))),
            )
            .cell(
                Cell::new("translation-load", t!("Load language file…"))
                    .color(theme.primary)
                    .on_press(cx.listener(|this, _, _, cx| this.load_language_file(cx))),
            )
            .cells(remove)
            .error(self.appearance.error.clone())
            .note(t!(
                "Export a file with every text, translate it and load it here. How it works: docs/translating.md."
            ));
        match &self.appearance.language_notice {
            Some(notice) => cells.note(notice.clone()),
            None => cells,
        }
    }
}

/// The check mark at the corner of the chosen picture.
fn chosen_mark(theme: &crate::theme::Theme) -> gpui::Div {
    div()
        .absolute()
        .right(px(-5.))
        .bottom(px(-5.))
        .size(px(24.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_2()
        .border_color(kit::card_fill(theme))
        .bg(theme.primary)
        .child(icon(Icon::Check, px(14.)).color(theme.primary_foreground))
}

/// One of the five chips of "Pictures move in".
fn place_chip(cx: &gpui::App, id: &'static str, label: &'static str, on: bool) -> AnyElement {
    let theme = cx.theme();
    let chip = h_flex()
        .id(SharedString::from(format!("place-{id}")))
        .h(fs(28.))
        .px(px(12.))
        .gap(px(6.))
        .rounded_full()
        .border_1()
        .text_size(fs(12.))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer();
    focus::control(chip, theme)
        .when(on, |el| {
            el.bg(theme.primary_container)
                .border_color(theme.primary_container)
                .text_color(theme.primary_on_container)
        })
        .when(!on, |el| {
            el.border_color(theme.surface_variant_line)
                .hover(|el| el.bg(theme.list_hover))
        })
        .when(on, |el| el.child(icon(Icon::Check, px(14.))))
        .child(diddy_i18n::text(label))
        .on_click(move |_, _, cx| prefs::edit(cx, |s| toggle_place(s, id)))
        .into_any_element()
}

/// "Text Size": smaller, the current value, larger, reset, and a line of
/// text drawn at the chosen size.
fn text_size_row(cx: &gpui::App, scale: u16) -> AnyElement {
    let theme = cx.theme();
    let set = move |scale: u16| {
        move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut gpui::App| {
            prefs::edit(cx, |s| s.font_scale = scale)
        }
    };
    let reset = if scale == FONT_SCALE_DEFAULT {
        disabled_button("text-size-reset", diddy_i18n::t!("Reset"), Tone::Quiet)
    } else {
        button(
            "text-size-reset",
            diddy_i18n::t!("Reset"),
            Tone::Quiet,
            set(FONT_SCALE_DEFAULT),
        )
    };
    let stepper = h_flex()
        .gap(px(4.))
        .child(
            IconButton::new("text-smaller", Icon::Minus, diddy_i18n::t!("Smaller text"))
                .disabled(scale <= FONT_SCALE_MIN)
                .on_click(set(prefs::step_font_scale(scale, false))),
        )
        .child(
            div()
                .min_w(fs(44.))
                .text_center()
                .text_size(fs(13.))
                .font_weight(FontWeight::MEDIUM)
                .child(format!("{scale}%")),
        )
        .child(
            IconButton::new("text-larger", Icon::Plus, diddy_i18n::t!("Larger text"))
                .disabled(scale >= FONT_SCALE_MAX)
                .on_click(set(prefs::step_font_scale(scale, true))),
        )
        .child(reset);
    let preview = div()
        .w_full()
        .px(px(12.))
        .py(px(8.))
        .rounded(radius::CONTROL)
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .text_size(fs(14.))
        .line_height(fs(20.))
        .child(diddy_i18n::t!("This is how messages look at this size."));
    row_with(
        cx,
        diddy_i18n::t!("Text Size"),
        Some(diddy_i18n::t!("Makes all text in Diddy larger or smaller.").into()),
        Some(stepper.into_any_element()),
        preview.into_any_element(),
    )
}

/// One of the two sections of "Match System Appearance": the choice for light or dark mode,
/// with the same cards as the single grid. The section of the system's current appearance says
/// so; a choice in the other one is saved and confirmed in the line under the title.
fn slot_row(cx: &gpui::App, settings: &Settings, slot: Slot, system_dark: bool) -> AnyElement {
    let chosen = theme_def(settings, slot.theme_id(settings));
    let id = match slot {
        Slot::Light => "light-themes",
        Slot::Dark => "dark-themes",
    };
    let tiles = all_themes(settings)
        .into_iter()
        .filter(|def| slot.offers(def))
        .map(|def| {
            let state = choice::tile_state(settings, slot, def.id, system_dark);
            theme_tile(cx, id, &def, state, move |id, cx| {
                prefs::edit(cx, |s| choose_for_slot(s, slot, id))
            })
        });
    let badge = choice::in_use(slot, system_dark).then(|| in_use_badge(cx));
    row_with(
        cx,
        slot.title(),
        Some(choice::slot_description(slot, system_dark, diddy_i18n::text(chosen.name)).into()),
        badge,
        tile_grid(tiles),
    )
}

/// "In use now", at the right of the title of the section that is on screen.
fn in_use_badge(cx: &gpui::App) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .h(fs(24.))
        .px(px(10.))
        .gap(px(6.))
        .rounded_full()
        .text_size(fs(12.))
        .bg(theme.primary_container)
        .text_color(theme.primary_on_container)
        .child(icon(Icon::Check, px(14.)))
        .child(diddy_i18n::t!("In use now"))
        .into_any_element()
}

fn match_system(value: bool, window: &mut Window, cx: &mut gpui::App) {
    let system_dark = theme::is_dark(ThemeMode::System, window.appearance());
    prefs::edit(cx, |s| {
        if value {
            follow_system(s);
        } else {
            stop_following_system(s, system_dark);
        }
    })
}

/// Use the same switch, previews and saved choices as Settings → Appearance.
pub(in crate::views) fn welcome_themes(window: &Window, cx: &gpui::App) -> AnyElement {
    let settings = prefs::get(cx);
    let dark = theme::is_dark(ThemeMode::System, window.appearance());
    let (slot, choices) = choice::welcome_choices(settings, dark);
    let active = choice::active_theme_id(settings, dark);
    let tiles = choices.iter().map(|def| {
        let state = if def.id == active {
            TileState::InUse
        } else {
            TileState::Plain
        };
        theme_tile(cx, "welcome-theme", def, state, move |id, cx| {
            native::haptic(Haptic::Selection, cx);
            prefs::edit(cx, |s| match slot {
                Some(slot) => choose_for_slot(s, slot, id),
                None => choose_fixed(s, id),
            })
        })
    });
    v_flex()
        .items_center()
        .gap(px(8.))
        .child(div().w_full().max_w(px(360.)).child(switch_row(
            cx,
            "welcome-match-system",
            Setting::MatchSystem.title(),
            slot.map(Slot::title),
            slot.is_some(),
            match_system,
        )))
        .child(
            h_flex()
                .w_full()
                .max_w(px(360.))
                .justify_center()
                .flex_wrap()
                .gap(px(4.))
                .children(tiles),
        )
        .into_any_element()
}

fn tile_grid(tiles: impl Iterator<Item = AnyElement>) -> AnyElement {
    div()
        .w_full()
        .flex()
        .flex_wrap()
        .gap(px(4.))
        .children(tiles)
        .into_any_element()
}

/// Width of a theme card.
const TILE_WIDTH: f32 = 112.;

/// A small picture of the app in the theme's colours over its name. The
/// chosen one has a ring and a check mark.
fn theme_tile(
    cx: &gpui::App,
    group: &'static str,
    def: &ThemeDef,
    state: TileState,
    on_select: impl Fn(&'static str, &mut gpui::App) + 'static,
) -> AnyElement {
    let theme = cx.theme();
    let (id, name, tokens) = (def.id, diddy_i18n::text(def.name), def.tokens);
    let tok = |index: usize| gpui::Hsla::from(gpui::rgb(tokens[index]));
    let ring = match state {
        TileState::InUse => theme.primary,
        TileState::Saved => theme.muted_foreground,
        TileState::Plain => gpui::transparent_black(),
    };
    let chosen = state != TileState::Plain;
    let preview = h_flex()
        .w_full()
        .h(px(52.))
        .items_stretch()
        .rounded(px(6.))
        .border_1()
        .border_color(theme.foreground.opacity(0.18))
        .overflow_hidden()
        .bg(tok(0))
        .child(
            v_flex()
                .w(px(26.))
                .flex_none()
                .gap(px(3.))
                .p(px(5.))
                .children((0..3).map(|_| div().h(px(4.)).rounded(px(2.)).bg(tok(3)))),
        )
        .child(
            v_flex()
                .flex_1()
                .justify_end()
                .gap(px(3.))
                .m(px(3.))
                .ml_0()
                .p(px(5.))
                .rounded(px(4.))
                .bg(tok(5))
                .child(
                    div()
                        .h(px(3.))
                        .w(px(28.))
                        .rounded(px(2.))
                        .bg(tok(9).opacity(0.5)),
                )
                .child(div().h(px(6.)).w(px(42.)).rounded(px(3.)).bg(tok(10)))
                .child(
                    div()
                        .h(px(6.))
                        .w(px(30.))
                        .self_end()
                        .rounded(px(3.))
                        .bg(theme::accent_color(prefs::get(cx).accent, prefs::get(cx))
                            .map_or_else(|| tok(15), |color| gpui::rgb(color).into())),
                ),
        );
    let tile = v_flex()
        .id(SharedString::from(format!("{group}-{id}")))
        // Three beside each other fill the width of a phone.
        .w(if theme.cell.is_some() {
            gpui::Length::from(gpui::relative(0.32))
        } else {
            px(TILE_WIDTH).into()
        })
        .flex_none()
        .items_center()
        .p(px(4.))
        .gap(px(4.))
        .rounded(radius::CONTROL)
        .cursor_pointer();
    focus::control(tile, theme)
        .hover(|el| el.bg(theme.list_hover))
        .child(
            div()
                .relative()
                .w_full()
                .p(px(2.))
                .rounded(radius::SMALL)
                .border_2()
                .border_color(ring)
                .child(preview)
                .when(state == TileState::InUse, |el| {
                    el.child(
                        div()
                            .absolute()
                            .top(px(-6.))
                            .right(px(-6.))
                            .size(px(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(theme.primary)
                            .child(icon(Icon::Check, px(12.)).color(theme.primary_foreground)),
                    )
                }),
        )
        .child(
            div()
                .max_w_full()
                .text_center()
                .map(|el| {
                    if theme.cell.is_some() {
                        let caption = cells::caption_size(prefs::get(cx).font_scale);
                        el.text_size(px(caption)).line_height(px(caption + 3.))
                    } else {
                        el.text_size(fs(12.)).line_height(fs(15.))
                    }
                })
                .when(chosen, |el| el.font_weight(FontWeight::SEMIBOLD))
                .child(name),
        )
        .on_click(move |_, _, cx| on_select(id, cx))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_text_leaves_room_for_the_names_of_the_icons() {
        assert_eq!(icon_columns(FONT_SCALE_DEFAULT), 4);
        assert_eq!(icon_columns(FONT_SCALE_MAX), 3);
        // Three rows either way, so nothing is far down.
        for scale in [FONT_SCALE_MIN, FONT_SCALE_MAX] {
            assert!(app_icon::ALL.len().div_ceil(icon_columns(scale)) <= 4);
        }
    }

    #[test]
    fn places_keep_their_order() {
        let mut settings = Settings {
            animated_avatars: vec!["profile-card".into(), "calls".into()],
            ..Settings::default()
        };
        toggle_place(&mut settings, "chat");
        assert_eq!(settings.animated_avatars, ["profile-card", "chat", "calls"]);
        toggle_place(&mut settings, "profile-card");
        assert_eq!(settings.animated_avatars, ["chat", "calls"]);
    }
}
