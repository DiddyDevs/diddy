//! Watch together (#89) in the call view: the button of the bar, the panel above the stage with
//! the player, the volume and quality of this device and the toast, drawn like the previous
//! client's `WatchTogether.tsx`. The rules are in `watch_together_model`, the page, the plugin's
//! view and the webview in `watch_together`.
//!
//! The player is a web page Diddy serves. Where the platform can host a webview it is a child
//! webview that follows the player area (see `watch_together::place`); elsewhere the panel has
//! a card with a button that opens the page in the browser.

use diddy_core::watch_together::QualityChoice;
use diddy_plugins::WatchView;
use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, ClickEvent, DispatchPhase, MouseButton, MouseDownEvent, MouseMoveEvent,
    Pixels, canvas, div, px, relative,
};

use super::watch_dialog::{WatchLinkClosed, WatchLinkDialog};
use super::widgets::{Tone, control_button, menu_row, popover};
use super::{BarMenu, CallView};
use crate::components::{Button, Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::settings;
use crate::theme::{ActiveTheme as _, font_size, radius};
use crate::watch_together::{self, current_presentation};
use crate::watch_together_model::{
    Presentation, button, hint_line, now_playing, player_height, volume_at,
};

impl CallView {
    /// The button of the call bar: asks for a link, or shows the video again after "Close for
    /// me". Lit while a video is on. Absent while watching together does not work.
    pub(super) fn watch_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let view = watch_together::view(cx);
        let button = button(view.as_ref())?;
        Some(
            control_button(
                "bar-watch",
                Icon::Play,
                button.lit,
                if button.lit {
                    Tone::Primary
                } else {
                    Tone::Neutral
                },
                button.label,
                cx,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                if button.reopens {
                    watch_together::reopen(cx);
                    return;
                }
                this.close_menu(cx);
                let dialog = cx.new(|cx| WatchLinkDialog::new(window, cx));
                cx.subscribe(&dialog, |this, _, _: &WatchLinkClosed, cx| {
                    this.watch_dialog = None;
                    cx.notify();
                })
                .detach();
                this.watch_dialog = Some(dialog);
                cx.notify();
            }))
            .into_any_element(),
        )
    }

    /// The panel above the stage while a video is on, or only its toast.
    pub(super) fn watch_panel(
        &mut self,
        window: &gpui::Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let Some(snapshot) = watch_together::view(cx) else {
            watch_together::hide_player(cx);
            return None;
        };
        let toast = self.watch_toast(&snapshot, cx);
        if !snapshot.visible() {
            watch_together::hide_player(cx);
            return toast.map(|toast| {
                h_flex()
                    .flex_none()
                    .justify_center()
                    .pt(px(8.))
                    .child(toast)
                    .into_any_element()
            });
        }
        let theme = cx.theme().clone();
        let presentation = current_presentation(cx);
        if presentation == Presentation::Browser {
            watch_together::hide_player(cx);
        }
        let player = match presentation {
            Presentation::Embedded => div()
                .relative()
                .w_full()
                .h(px(player_height(window.viewport_size().height.into())))
                .rounded(radius::CONTROL)
                .overflow_hidden()
                .bg(gpui::black())
                .child(
                    canvas(
                        |bounds, _, _| bounds,
                        |bounds, _, window, cx| watch_together::place(bounds, window, cx),
                    )
                    .absolute()
                    .size_full(),
                )
                .into_any_element(),
            Presentation::Browser => browser_card(cx),
        };
        let prefs = settings::current(cx);
        let reported = snapshot.quality.clone();
        let hint = hint_line(
            prefs.watch_together_quality,
            reported.as_deref(),
            prefs.watch_together_sponsorblock,
        );
        let error = snapshot.error.as_ref().map(|error| {
            h_flex()
                .gap(px(8.))
                .text_size(px(font_size::CAPTION))
                .text_color(theme.danger)
                .child(div().min_w_0().child(error.clone()))
                .child(
                    Button::new("watch-error-youtube", "Open on YouTube")
                        .ghost()
                        .on_click(|_, _, cx| watch_together::open_on_youtube(cx)),
                )
        });
        Some(
            v_flex()
                .flex_none()
                .px(px(16.))
                .pt(px(12.))
                .gap(px(8.))
                .children(toast.map(|toast| h_flex().justify_center().child(toast)))
                .child(
                    v_flex()
                        .gap(px(8.))
                        .p(px(10.))
                        .rounded(radius::CARD)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.card)
                        .child(self.watch_header(cx))
                        .child(player)
                        .children(error)
                        .child(self.watch_bar(reported.as_deref(), cx))
                        .child(
                            div()
                                .text_size(px(font_size::CAPTION))
                                .text_color(theme.muted_foreground)
                                .child(hint),
                        ),
                )
                .into_any_element(),
        )
    }

    fn watch_toast(&self, snapshot: &WatchView, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        let text = snapshot.toast.as_ref()?.text.clone();
        Some(
            h_flex()
                .max_w(px(640.))
                .min_w_0()
                .gap(px(8.))
                .py(px(6.))
                .px(px(12.))
                .rounded_full()
                .border_1()
                .border_color(theme.border)
                .bg(theme.material)
                .text_size(px(font_size::CAPTION))
                .child(icon(Icon::Info, px(16.)))
                .child(div().min_w_0().truncate().child(text))
                .into_any_element(),
        )
    }

    /// "Watch together" with the buttons to YouTube, to close the video for us and to stop it
    /// for everybody.
    fn watch_header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        h_flex()
            .gap(px(8.))
            .child(icon(Icon::Play, px(18.)).filled(true).color(theme.primary))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(font_size::BODY))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Watch together"),
            )
            .child(
                Button::new("watch-youtube", "YouTube")
                    .soft()
                    .before(icon(Icon::External, px(14.)))
                    .on_click(|_, _, cx| watch_together::open_on_youtube(cx)),
            )
            .child(
                Button::new("watch-close", "Close for me")
                    .soft()
                    .on_click(|_, _, cx| watch_together::close_for_me(cx)),
            )
            .child(
                Button::new("watch-stop", "Stop for everyone")
                    .danger_soft()
                    .on_click(|_, _, cx| watch_together::stop_for_everyone(cx)),
            )
    }

    /// Mute, volume and quality: this device's own, never shared.
    fn watch_bar(
        &self,
        reported: Option<&str>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let prefs = settings::current(cx);
        let muted = prefs.watch_together_muted;
        let volume = prefs.watch_together_volume.min(100);
        let silent = muted || volume == 0;
        let (hover, muted_bg) = (theme.list_hover, theme.danger.opacity(0.12));
        let mute = div()
            .id("watch-mute")
            .flex_none()
            .size(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .cursor_pointer()
            .when(silent, |el| el.bg(muted_bg))
            .hover(move |el| el.bg(hover))
            .tooltip(move |_, cx| {
                Tooltip::text(if muted { "Unmute video" } else { "Mute video" }, cx)
            })
            .child(
                icon(
                    if silent {
                        Icon::VolumeMute
                    } else {
                        Icon::VolumeHigh
                    },
                    px(16.),
                )
                .color(if silent {
                    theme.danger
                } else {
                    theme.foreground
                }),
            )
            .on_click(|_, _, cx| watch_together::toggle_mute(cx));
        let shown_volume = if muted { 0 } else { volume };
        let slider = div()
            .id("watch-volume")
            .relative()
            .flex_1()
            .min_w(px(100.))
            .max_w(px(260.))
            .h(px(16.))
            .flex()
            .items_center()
            .cursor_pointer()
            .tooltip(|_, cx| Tooltip::text("Your video volume", cx))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(4.))
                    .rounded(px(2.))
                    .bg(theme.border)
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .h_full()
                            .w(relative(f32::from(shown_volume) / 100.))
                            .rounded(px(2.))
                            .bg(theme.primary),
                    ),
            )
            .child(
                canvas(
                    |bounds, _, _| bounds,
                    move |bounds, _, window, _| {
                        let at = move |x: Pixels| {
                            volume_at(x.into(), bounds.left().into(), bounds.size.width.into())
                        };
                        window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble
                                && event.button == MouseButton::Left
                                && bounds.contains(&event.position)
                            {
                                watch_together::set_volume(at(event.position.x), cx);
                            }
                        });
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble
                                && event.pressed_button == Some(MouseButton::Left)
                                && bounds.contains(&event.position)
                            {
                                watch_together::set_volume(at(event.position.x), cx);
                            }
                        });
                    },
                )
                .absolute()
                .size_full(),
            );
        let open = self
            .menu
            .is_some_and(|(menu, _)| menu == BarMenu::WatchQuality);
        let hover = theme.list_hover;
        let quality = h_flex()
            .id("watch-quality")
            .h(px(28.))
            .px(px(10.))
            .gap(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme.border)
            .cursor_pointer()
            .text_size(px(font_size::CAPTION))
            .when(open, |el| el.bg(hover))
            .hover(move |el| el.bg(hover))
            .tooltip(|_, cx| Tooltip::text("Your video quality", cx))
            .child(prefs.watch_together_quality.label())
            .child(icon(Icon::ChevronBottom, px(14.)))
            .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                if this
                    .menu
                    .is_some_and(|(menu, _)| menu == BarMenu::WatchQuality)
                {
                    this.close_menu(cx);
                    return;
                }
                let mut position = event.position();
                position.y += px(18.);
                this.close_menu(cx);
                this.menu = Some((BarMenu::WatchQuality, position));
                cx.notify();
            }));
        h_flex()
            .gap(px(12.))
            .flex_wrap()
            .child(
                h_flex()
                    .flex_1()
                    .min_w(px(160.))
                    .gap(px(8.))
                    .child(mute)
                    .child(slider),
            )
            .child(
                h_flex()
                    .gap(px(8.))
                    .text_size(px(font_size::CAPTION))
                    .text_color(theme.muted_foreground)
                    .child("Quality")
                    .child(quality)
                    .children(now_playing(reported).map(|now| div().child(now))),
            )
    }

    /// The list of qualities under the quality button.
    pub(super) fn watch_quality_menu(
        &mut self,
        position: gpui::Point<Pixels>,
        dismiss: impl Fn(&mut gpui::Window, &mut gpui::App) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = settings::current(cx).watch_together_quality;
        popover(
            "watch-quality-menu",
            position,
            Anchor::TopLeft,
            px(160.),
            cx,
            dismiss,
            v_flex().children(QualityChoice::ALL.map(|choice| {
                menu_row(
                    ("watch-quality-choice", choice as usize),
                    None,
                    choice.label(),
                    choice == current,
                    false,
                    cx,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.close_menu(cx);
                    watch_together::set_quality(choice, cx);
                }))
            })),
        )
    }
}

/// Where the page is not embedded: a card that opens it in the browser.
fn browser_card(cx: &gpui::App) -> AnyElement {
    let theme = cx.theme();
    v_flex()
        .w_full()
        .py(px(20.))
        .gap(px(10.))
        .items_center()
        .rounded(radius::CONTROL)
        .bg(theme.surface_variant)
        .child(icon(Icon::Play, px(28.)).color(theme.muted_foreground))
        .child(
            div()
                .text_size(px(font_size::BODY))
                .font_weight(gpui::FontWeight::MEDIUM)
                .child("The video plays in your browser"),
        )
        .child(
            Button::new("watch-open-player", "Open player")
                .primary()
                .before(icon(Icon::External, px(14.)))
                .on_click(|_, _, cx| watch_together::open_player(cx)),
        )
        .into_any_element()
}
