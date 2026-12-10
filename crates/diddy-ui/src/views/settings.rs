//! Settings, shown as a modal over the main window (see `DiddyRoot`). An
//! overlay instead of a second window keeps one window to theme and to close.

use diddy_core::settings::{
    Accent, FONT_SCALE_MAX, FONT_SCALE_MIN, FONT_SCALE_STEP, Settings, ThemeMode, clamp_font_scale,
};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FontWeight, MouseButton, Window, actions, div,
    px,
};

use super::call_devices::DevicePicker;
use super::notification_settings::NotificationPrefs;
use super::soundboard::{SoundboardSettings, volume_stepper};
use crate::audio::AppSound;
use crate::components::{Button, SegmentedControl, Toggle, h_flex, v_flex};
use crate::settings as prefs;
use crate::theme::{self, ActiveTheme as _};

actions!(diddy, [OpenSettings]);

/// Project home, linked from the About section.
const REPO_URL: &str = "https://github.com/DiddyDevs/diddy";

pub enum SettingsEvent {
    Close,
}

pub struct SettingsView {
    devices: Entity<DevicePicker>,
    soundboard: Entity<SoundboardSettings>,
    /// The account's notification rules.
    notification_rules: Entity<NotificationPrefs>,
}

impl SettingsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&prefs::store(cx), |_, _, cx| cx.notify())
            .detach();
        Self {
            devices: cx.new(DevicePicker::new),
            soundboard: cx.new(SoundboardSettings::new),
            notification_rules: cx.new(|cx| NotificationPrefs::new(window, cx)),
        }
    }

    pub fn refresh_devices(&self, cx: &mut App) {
        self.devices.update(cx, DevicePicker::refresh);
    }
}

impl EventEmitter<SettingsEvent> for SettingsView {}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let settings = prefs::current(cx);

        let body = v_flex()
            .gap_6()
            .p_5()
            .child(appearance_section(&settings, cx))
            .child(privacy_section(&settings, cx))
            .child(notifications_section(
                &settings,
                &self.notification_rules,
                cx,
            ))
            .child(section(
                &theme,
                "Voice & video",
                vec![self.devices.clone().into_any_element()],
            ))
            .child(app_sounds_section(&settings, cx))
            .child(section(
                &theme,
                "Soundboard",
                vec![self.soundboard.clone().into_any_element()],
            ))
            .child(about_section(&theme));

        let panel = v_flex()
            .w(px(520.))
            .max_w(px(520.))
            .max_h(px(640.))
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.foreground)
            .shadow_lg()
            // Clicks inside the panel must not reach the backdrop, which closes.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                h_flex()
                    .justify_between()
                    .px_5()
                    .h(px(52.))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Settings"),
                    )
                    .child(
                        Button::new("settings-close", "Close")
                            .ghost()
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::Close))),
                    ),
            )
            .child(
                div()
                    .id("settings-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            );

        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::black().opacity(0.35))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::Close)),
            )
            .child(panel)
    }
}

fn appearance_section(settings: &Settings, cx: &App) -> AnyElement {
    let theme = cx.theme().clone();

    let mode_index = match settings.theme_mode {
        ThemeMode::System => 0,
        ThemeMode::Light => 1,
        ThemeMode::Dark => 2,
    };
    let modes = SegmentedControl::new(
        "theme-mode",
        vec!["System".into(), "Light".into(), "Dark".into()],
        mode_index,
    )
    .on_select(|index, _, cx| {
        let mode = [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark][index];
        prefs::edit(cx, |s| s.theme_mode = mode);
    });

    let swatches = h_flex().gap_2().children(Accent::ALL.map(|accent| {
        let selected = settings.accent == accent;
        div()
            .id(("accent", accent as usize))
            .size(px(22.))
            .rounded_full()
            .cursor_pointer()
            .bg(theme::accent_color(accent))
            .border_2()
            .border_color(if selected {
                theme.foreground
            } else {
                gpui::transparent_black()
            })
            .on_click(move |_, _, cx| prefs::edit(cx, |s| s.accent = accent))
    }));

    let scale = settings.font_scale;
    let font_size = h_flex()
        .gap_2()
        .child(
            Button::new("font-smaller", "−")
                .ghost()
                .disabled(scale <= FONT_SCALE_MIN)
                .on_click(move |_, _, cx| {
                    prefs::edit(cx, |s| {
                        s.font_scale =
                            clamp_font_scale(i32::from(s.font_scale) - i32::from(FONT_SCALE_STEP));
                    })
                }),
        )
        .child(
            div()
                .w(px(56.))
                .text_center()
                .text_sm()
                .child(format!("{scale} %")),
        )
        .child(
            Button::new("font-larger", "+")
                .ghost()
                .disabled(scale >= FONT_SCALE_MAX)
                .on_click(move |_, _, cx| {
                    prefs::edit(cx, |s| {
                        s.font_scale =
                            clamp_font_scale(i32::from(s.font_scale) + i32::from(FONT_SCALE_STEP));
                    })
                }),
        );

    let compact = settings.compact_layout;
    section(
        &theme,
        "Appearance",
        vec![
            row(
                &theme,
                "Theme",
                Some("System follows the operating system."),
                modes,
            ),
            row(&theme, "Accent colour", None, swatches),
            row(
                &theme,
                "Text size",
                Some(&format!("{FONT_SCALE_MIN}–{FONT_SCALE_MAX} %")),
                font_size,
            ),
            row(
                &theme,
                "Compact messages",
                Some("Denser message rows in the timeline."),
                Toggle::new("compact-layout", compact)
                    .on_change(|value, _, cx| prefs::edit(cx, |s| s.compact_layout = value)),
            ),
        ],
    )
    .into_any_element()
}

fn privacy_section(settings: &Settings, cx: &App) -> AnyElement {
    let theme = cx.theme().clone();
    section(
        &theme,
        "Privacy",
        vec![
            row(
                &theme,
                "Send typing notifications",
                Some("Let others see when you are typing."),
                Toggle::new("typing", settings.send_typing_notifications).on_change(
                    |value, _, cx| prefs::edit(cx, |s| s.send_typing_notifications = value),
                ),
            ),
            row(
                &theme,
                "Send read receipts",
                Some("Let others see which messages you have read."),
                Toggle::new("receipts", settings.send_read_receipts)
                    .on_change(|value, _, cx| prefs::edit(cx, |s| s.send_read_receipts = value)),
            ),
        ],
    )
    .into_any_element()
}

fn notifications_section(
    settings: &Settings,
    rules: &Entity<NotificationPrefs>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme().clone();
    section(
        &theme,
        "Notifications",
        vec![
            row(
                &theme,
                "Show notifications",
                Some("Desktop notifications and sounds on this device."),
                Toggle::new("notifications", settings.show_notifications)
                    .on_change(|value, _, cx| prefs::edit(cx, |s| s.show_notifications = value)),
            ),
            rules.clone().into_any_element(),
        ],
    )
    .into_any_element()
}

fn app_sounds_section(settings: &Settings, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let mut rows = vec![row(
        theme,
        "Master volume",
        Some("App sounds and local soundboard playback."),
        volume_stepper(settings.audio.volume, false, |volume, cx| {
            prefs::edit(cx, |settings| settings.audio.volume = volume);
        }),
    )];
    rows.extend(AppSound::ALL.map(|sound| {
        let label = match sound {
            AppSound::Message => "Message",
            AppSound::Mention => "Mention",
            AppSound::Notification => "Notification",
            AppSound::CallRinging => "Incoming call",
            AppSound::CallJoin => "Call join",
            AppSound::CallLeave => "Call leave",
            AppSound::Mute => "Mute",
            AppSound::Unmute => "Unmute",
            AppSound::Deafen => "Deafen",
            AppSound::Undeafen => "Undeafen",
        };
        row(
            theme,
            label,
            None,
            Toggle::new(label, settings.audio.is_enabled(sound)).on_change(
                move |enabled, _, cx| {
                    prefs::edit(cx, |settings| settings.audio.set_enabled(sound, enabled));
                },
            ),
        )
    }));
    section(theme, "App sounds", rows)
}

fn about_section(theme: &theme::Theme) -> AnyElement {
    section(
        theme,
        "About",
        vec![
            row(
                theme,
                "Version",
                None,
                div().text_sm().child(env!("CARGO_PKG_VERSION")),
            ),
            row(
                theme,
                "License",
                None,
                div().text_sm().child(env!("CARGO_PKG_LICENSE")),
            ),
            row(
                theme,
                "Source code",
                None,
                Button::new("open-repo", "GitHub")
                    .ghost()
                    .on_click(|_, _, cx| cx.open_url(REPO_URL)),
            ),
        ],
    )
    .into_any_element()
}

fn section(theme: &theme::Theme, title: &str, rows: Vec<AnyElement>) -> impl IntoElement {
    v_flex()
        .gap_3()
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground)
                .child(title.to_uppercase()),
        )
        .child(v_flex().gap_4().children(rows))
}

/// A label and optional description on the left, its control on the right.
pub(super) fn row(
    theme: &theme::Theme,
    label: &str,
    description: Option<&str>,
    control: impl IntoElement,
) -> AnyElement {
    h_flex()
        .justify_between()
        .gap_4()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(div().text_sm().child(label.to_string()))
                .when_some(description, |el, description| {
                    el.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(description.to_string()),
                    )
                }),
        )
        .child(control)
        .into_any_element()
}
