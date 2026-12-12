//! Settings → Appearance: language, theme, accent, background and display
//! options.

use diddy_core::settings::{
    ANIMATED_AVATAR_PLACES, Accent, FONT_SCALE_MAX, FONT_SCALE_MIN, LANGUAGE_SYSTEM, ThemeMode,
    clamp_font_scale,
};
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, FontWeight, PathPromptOptions, SharedString, Window, div, px,
};

use super::SettingsView;
use super::kit::{self, Tone, button, card, fs, row, row_with, section, switch_row};
use crate::background_model::file_hint;
use crate::components::{InputEvent, TextInput, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::settings as prefs;
use crate::theme::{self, ActiveTheme as _};
use crate::theme_data::{THEMES, ThemeDef};

pub struct AppearanceState {
    zoom: Entity<TextInput>,
    /// The last error of a button that could not do its job.
    pub(super) error: Option<SharedString>,
}

impl AppearanceState {
    pub fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let zoom = cx.new(|cx| TextInput::new(window, cx).bare(true).text_size(13.));
        cx.subscribe_in(
            &zoom,
            window,
            |_, input, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    let typed = input.read(cx).value().trim().to_owned();
                    if let Ok(percent) = typed.parse::<i32>() {
                        let zoom = clamp_font_scale(percent);
                        prefs::edit(cx, |s| s.font_scale = zoom);
                        input.update(cx, |input, cx| {
                            input.set_value(zoom.to_string(), window, cx)
                        });
                    }
                }
                InputEvent::PressEscape => {
                    let current = prefs::current(cx).font_scale;
                    input.update(cx, |input, cx| {
                        input.set_value(current.to_string(), window, cx)
                    });
                }
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        )
        .detach();
        zoom.update(cx, |input, cx| {
            input.set_value(prefs::current(cx).font_scale.to_string(), window, cx)
        });
        Self { zoom, error: None }
    }
}

/// The five places animated pictures can play, with their chips' labels.
const PLACES: [(&str, &str); 5] = [
    ("profile-card", "Profile card"),
    ("chat", "Chat"),
    ("member-list", "Member list"),
    ("account", "Your account"),
    ("calls", "Calls"),
];

impl SettingsView {
    pub(super) fn appearance_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let settings = prefs::current(cx);
        let mut sections = vec![self.language_section(window, cx), self.theme_section(cx)];

        // Background.
        let file = settings.background_file.clone();
        let file_name = file
            .as_deref()
            .and_then(|path| std::path::Path::new(path).file_name())
            .map(|name| name.to_string_lossy().into_owned());
        let view = cx.weak_entity();
        let choose = button(cx, "background-choose", "Choose File…", Tone::Secondary, {
            let view = view.clone();
            move |_, _, cx| {
                view.update(cx, |this, cx| this.choose_background(cx)).ok();
            }
        });
        sections.push(section(
            "Background",
            vec![card(
                cx,
                vec![
                    switch_row(
                        cx,
                        "gradient-background",
                        "Gradient Background",
                        None,
                        settings.gradient_background,
                        |value, _, cx| prefs::edit(cx, |s| s.gradient_background = value),
                    ),
                    row(
                        cx,
                        "Image, GIF or Video",
                        Some(file_name.unwrap_or_else(|| "No file chosen.".into()).into()),
                        Some(if file.is_some() {
                            h_flex()
                                .gap(px(8.))
                                .child(button(
                                    cx,
                                    "background-clear",
                                    "Remove",
                                    Tone::Quiet,
                                    |_, _, cx| prefs::edit(cx, |s| s.background_file = None),
                                ))
                                .child(choose)
                                .into_any_element()
                        } else {
                            choose.into_any_element()
                        }),
                    ),
                ],
            )]
            .into_iter()
            .chain(file_hint(file.as_deref()).map(|hint| kit::hint(cx, hint)))
            .collect(),
        ));

        // Display.
        let zoom_differs =
            self.appearance.zoom.read(cx).value().trim().parse::<u16>() != Ok(settings.font_scale);
        let theme = cx.theme().clone();
        let zoom_field = h_flex()
            .w(px(100.))
            .h(px(32.))
            .px(px(8.))
            .gap(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(if zoom_differs {
                theme.success
            } else {
                theme.secondary_line
            })
            .bg(theme.secondary)
            .text_size(fs(13.))
            .child(div().flex_1().min_w_0().child(self.appearance.zoom.clone()))
            .child("%")
            .into_any_element();
        let display = card(
            cx,
            vec![
                switch_row(
                    cx,
                    "monochrome",
                    "Monochrome Mode",
                    None,
                    settings.monochrome_mode,
                    |value, _, cx| prefs::edit(cx, |s| s.monochrome_mode = value),
                ),
                switch_row(
                    cx,
                    "dynamic-title",
                    "Dynamic Page Title",
                    Some("Display your current room and space in the window title."),
                    settings.dynamic_page_title,
                    |value, _, cx| prefs::edit(cx, |s| s.dynamic_page_title = value),
                ),
                switch_row(
                    cx,
                    "dms-in-spaces",
                    "Direct Messages in Spaces",
                    Some("List your direct messages at the bottom of every space's room list."),
                    settings.direct_messages_in_spaces,
                    |value, _, cx| prefs::edit(cx, |s| s.direct_messages_in_spaces = value),
                ),
                switch_row(
                    cx,
                    "startup-stats",
                    "Startup Time & Memory",
                    Some(
                        "Show how fast Diddy started and how much memory it uses in the bottom-right corner.",
                    ),
                    settings.show_startup_stats,
                    |value, _, cx| prefs::edit(cx, |s| s.show_startup_stats = value),
                ),
                row(
                    cx,
                    "Page Zoom",
                    Some(
                        format!(
                            "Between {FONT_SCALE_MIN}% and {FONT_SCALE_MAX}%. Press Enter to apply."
                        )
                        .into(),
                    ),
                    Some(zoom_field),
                ),
            ],
        );
        sections.push(section("Display", vec![display]));

        // Animated profile pictures.
        let chips = h_flex()
            .flex_wrap()
            .gap(px(8.))
            .children(PLACES.map(|(id, label)| {
                let on = settings.animated_avatars.iter().any(|place| place == id);
                place_chip(cx, id, label, on)
            }));
        let pictures = card(
            cx,
            vec![
                row_with(
                    cx,
                    "Pictures move in",
                    Some(
                        "Where animated profile pictures play. Elsewhere they stand still.".into(),
                    ),
                    None,
                    chips.into_any_element(),
                ),
                switch_row(
                    cx,
                    "avatars-speaking",
                    "Only while speaking",
                    Some(
                        "Pictures stand still and move only while the person speaks in your call.",
                    ),
                    settings.avatars_only_while_speaking,
                    |value, _, cx| prefs::edit(cx, |s| s.avatars_only_while_speaking = value),
                ),
                switch_row(
                    cx,
                    "nameplates",
                    "Nameplates",
                    Some("Moving backgrounds behind names in the member and DM lists."),
                    settings.show_nameplates,
                    |value, _, cx| prefs::edit(cx, |s| s.show_nameplates = value),
                ),
                switch_row(
                    cx,
                    "profile-effects",
                    "Profile effects",
                    Some("Animated overlays other people put on their profile card."),
                    settings.show_profile_effects,
                    |value, _, cx| prefs::edit(cx, |s| s.show_profile_effects = value),
                ),
                switch_row(
                    cx,
                    "profile-frames",
                    "Profile frames",
                    Some("Decorative frames other people put around their profile card."),
                    settings.show_profile_frames,
                    |value, _, cx| prefs::edit(cx, |s| s.show_profile_frames = value),
                ),
            ],
        );
        sections.push(section("Animated profile pictures", vec![pictures]));
        sections
    }

    fn language_section(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let settings = prefs::current(cx);
        // Only English exists so far; the other languages arrive with #82.
        let options: Vec<SharedString> = vec!["System (English)".into(), "English".into()];
        let selected = usize::from(settings.language != LANGUAGE_SYSTEM);
        let select = kit::select(
            cx,
            window,
            "language-select",
            &options,
            selected,
            |index, _, cx| {
                prefs::edit(cx, |s| {
                    s.language = if index == 0 { LANGUAGE_SYSTEM } else { "en" }.into();
                });
            },
        );
        let template = button(
            cx,
            "translation-export",
            "Export template",
            Tone::Secondary,
            cx.listener(|this, _, _, cx| {
                let request = this
                    .state
                    .read(cx)
                    .core()
                    .export_translation_template(std::path::PathBuf::new());
                this.translation_request(request, cx);
            }),
        );
        let load = button(
            cx,
            "translation-load",
            "Load language file…",
            Tone::Secondary,
            cx.listener(|this, _, _, cx| {
                let load = this
                    .state
                    .read(cx)
                    .core()
                    .load_language_file(std::path::PathBuf::new());
                this.translation_request(Box::pin(async move { load.await.map(|_| ()) }), cx);
            }),
        );
        let error = self.appearance.error.clone();
        let mut rows = vec![
            row(
                cx,
                "Language",
                Some(
                    "Language of the Diddy interface. Messages and names stay as they are.".into(),
                ),
                Some(select),
            ),
            row(
                cx,
                "Translate Diddy",
                Some("Export a file with every text, translate it and load it here.".into()),
                Some(
                    h_flex()
                        .gap(px(8.))
                        .child(template)
                        .child(load)
                        .into_any_element(),
                ),
            ),
        ];
        if let Some(error) = error {
            rows.push(
                div()
                    .px(px(16.))
                    .py(px(10.))
                    .child(kit::error_line(cx, error))
                    .into_any_element(),
            );
        }
        section("Language", vec![card(cx, rows)])
    }

    fn translation_request(&mut self, request: diddy_core::CoreFuture<()>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.appearance.error = result.err().map(|e| format!("{e:#}").into());
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn theme_section(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let settings = prefs::current(cx);
        let follows_system = settings.theme_mode == ThemeMode::System;
        let system_dark = theme::is_dark(ThemeMode::System, cx.window_appearance());

        let mut rows = vec![switch_row(
            cx,
            "match-system",
            "Match System Appearance",
            Some("Switch between a light and a dark theme together with your system."),
            follows_system,
            |value, window, cx| {
                let appearance = window.appearance();
                prefs::edit(cx, |s| {
                    if value {
                        s.theme_mode = ThemeMode::System;
                    } else {
                        // Keep the theme on screen.
                        choose_theme(s, theme::theme_for(s, appearance).id);
                    }
                })
            },
        )];
        if follows_system {
            for (light, title) in [(true, "Light Appearance"), (false, "Dark Appearance")] {
                let in_use = system_dark != light;
                let description = if in_use {
                    "In use now."
                } else if light {
                    "Used when your system is in light mode."
                } else {
                    "Used when your system is in dark mode."
                };
                let current = if light {
                    settings.light_theme.clone()
                } else {
                    settings.dark_theme.clone()
                };
                let tiles = theme_tiles(
                    cx,
                    if light { "light-themes" } else { "dark-themes" },
                    &current,
                    Some(light),
                    move |id, cx| {
                        prefs::edit(cx, |s| {
                            if light {
                                s.light_theme = id.into();
                            } else {
                                s.dark_theme = id.into();
                            }
                        })
                    },
                );
                rows.push(row_with(cx, title, Some(description.into()), None, tiles));
            }
        } else {
            let tiles = theme_tiles(cx, "themes", &settings.theme, None, |id, cx| {
                prefs::edit(cx, |s| choose_theme(s, id))
            });
            rows.push(div().w_full().p(px(16.)).child(tiles).into_any_element());
        }
        rows.push(row(
            cx,
            "Accent",
            Some("The colour of buttons, links and selections.".into()),
            Some(accent_swatches(cx, settings.accent)),
        ));
        section("Theme", vec![card(cx, rows)])
    }

    fn choose_background(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose background".into()),
        });
        cx.spawn(async move |this, cx| {
            let result = picked.await;
            this.update(cx, |this, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.into_iter().next() {
                        let path = path.to_string_lossy().into_owned();
                        prefs::edit(cx, |s| s.background_file = Some(path));
                    }
                }
                Ok(Err(err)) => {
                    this.appearance.error =
                        Some(format!("Could not open the file dialog: {err:#}").into());
                    cx.notify();
                }
                _ => {}
            })
            .ok();
        })
        .detach();
    }
}

/// Uses the theme `id` from now on, also in the mode older versions read.
fn choose_theme(settings: &mut diddy_core::settings::Settings, id: &str) {
    settings.theme = id.into();
    settings.theme_mode = if theme::def(id).dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
}

fn accent_swatches(cx: &gpui::App, selected: Accent) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .gap(px(8.))
        .children(Accent::ALL.map(|accent| {
            div()
                .id(("accent", accent as usize))
                .size(px(22.))
                .rounded_full()
                .cursor_pointer()
                .bg(theme::swatch_color(accent, theme.dark))
                .border_2()
                .border_color(if accent == selected {
                    theme.foreground
                } else {
                    gpui::transparent_black()
                })
                .on_click(move |_, _, cx| prefs::edit(cx, |s| s.accent = accent))
        }))
        .into_any_element()
}

/// One of the five chips of "Pictures move in".
fn place_chip(cx: &gpui::App, id: &'static str, label: &'static str, on: bool) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .id(SharedString::from(format!("place-{id}")))
        .h(px(24.))
        .px(px(10.))
        .gap(px(6.))
        .rounded_full()
        .text_size(fs(12.))
        .cursor_pointer()
        .when(on, |el| {
            el.bg(theme.primary_container)
                .text_color(theme.primary_on_container)
        })
        .when(!on, |el| {
            el.border_1()
                .border_color(theme.surface_variant_line)
                .hover(|el| el.bg(theme.list_hover))
        })
        .when(on, |el| el.child(icon(Icon::Check, px(14.))))
        .child(label)
        .on_click(move |_, _, cx| {
            prefs::edit(cx, |s| {
                if let Some(index) = s.animated_avatars.iter().position(|place| place == id) {
                    s.animated_avatars.remove(index);
                } else {
                    s.animated_avatars.push(id.to_owned());
                    // Keep the order of the chips.
                    s.animated_avatars.sort_by_key(|place| {
                        ANIMATED_AVATAR_PLACES.iter().position(|p| p == place)
                    });
                }
            })
        })
        .into_any_element()
}

/// The grid of preview tiles; `kind` limits it to light or dark themes.
fn theme_tiles(
    cx: &gpui::App,
    id: &'static str,
    selected: &str,
    kind: Option<bool>,
    on_select: impl Fn(&'static str, &mut gpui::App) + 'static + Clone,
) -> AnyElement {
    let tiles = THEMES
        .iter()
        .filter(|def| kind.is_none_or(|light| def.dark != light))
        .map(|def| theme_tile(cx, id, def, def.id == selected, on_select.clone()));
    div()
        .w_full()
        .flex()
        .flex_wrap()
        .gap(px(16.))
        .children(tiles)
        .into_any_element()
}

/// A preview of a theme as the previous client draws it: a sidebar with
/// three dots, a surface with a text line and two bubbles, 16 : 10.
fn theme_tile(
    cx: &gpui::App,
    group: &'static str,
    def: &'static ThemeDef,
    selected: bool,
    on_select: impl Fn(&'static str, &mut gpui::App) + 'static,
) -> AnyElement {
    let theme = cx.theme();
    let tok = |index: usize| gpui::Hsla::from(gpui::rgb(def.tokens[index]));
    let ring = if selected {
        (theme.primary, 2.)
    } else {
        (theme.surface_variant_line, 1.)
    };
    let preview = h_flex()
        .w_full()
        .h(px(79.))
        .items_stretch()
        .rounded(px(7.))
        .overflow_hidden()
        .bg(tok(0))
        .child(
            v_flex()
                .w(px(36.))
                .flex_none()
                .gap(px(4.))
                .p(px(6.))
                .bg(tok(0))
                .children((0..3).map(|_| div().h(px(5.)).rounded(px(3.)).bg(tok(3)))),
        )
        .child(
            v_flex()
                .flex_1()
                .justify_end()
                .gap(px(4.))
                .m(px(4.))
                .ml_0()
                .p(px(6.))
                .rounded(px(5.))
                .bg(tok(5))
                .child(
                    div()
                        .h(px(3.))
                        .w(px(40.))
                        .rounded(px(2.))
                        .bg(tok(9).opacity(0.5)),
                )
                .child(div().h(px(8.)).w(px(62.)).rounded(px(4.)).bg(tok(10)))
                .child(
                    div()
                        .h(px(8.))
                        .w(px(48.))
                        .self_end()
                        .rounded(px(4.))
                        .bg(tok(15)),
                ),
        );
    v_flex()
        .id(SharedString::from(format!("{group}-{}", def.id)))
        .w(px(133.))
        .flex_none()
        .items_center()
        .gap(px(8.))
        .cursor_pointer()
        .child(
            div()
                .w_full()
                .p(px(3.))
                .rounded(px(10.))
                .border(px(ring.1))
                .border_color(ring.0)
                .child(preview),
        )
        .child(
            div()
                .text_size(fs(12.))
                .when(selected, |el| el.font_weight(FontWeight::SEMIBOLD))
                .child(def.name),
        )
        .on_click(move |_, _, cx| on_select(def.id, cx))
        .into_any_element()
}
