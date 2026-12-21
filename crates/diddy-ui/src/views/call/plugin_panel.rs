//! A plugin's part of the call view (permission `page`), drawn from what it describes with
//! `set-call-view`: the button of the bar, the panel above the stage with its page, its buttons,
//! its controls and the hint line, and the toast. Drawn like the previous client's
//! `WatchTogether.tsx`, which the watch together plugin that ships with Diddy describes. The
//! rules are in `plugin_page_model`, the page, the plugin's view and the webview in
//! `plugin_page`.
//!
//! The page is a web page Diddy serves. Where the platform can host a webview it is a child
//! webview that follows the page area (see `plugin_page::place`); elsewhere the panel has a card
//! with a button that opens the page in the browser.

use diddy_plugins::call_view::{
    ButtonPress, CallPanel, CallToast, ChoiceControl, PanelAction, PanelControl, VolumeControl,
};
use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, ClickEvent, DispatchPhase, MouseButton, MouseDownEvent, MouseMoveEvent,
    Pixels, canvas, div, px, relative,
};

use super::plugin_dialog::{PluginDialog, PluginDialogClosed};
use super::widgets::{Tone, control_button, menu_row, popover};
use super::{BarMenu, CallView};
use crate::components::{Button, Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::plugin_page::{self, current_presentation};
use crate::plugin_page_model::{
    Presentation, choice_value, chosen_label, player_height, plugin_icon, range_value,
    slider_fraction, slider_value, toggle_value,
};
use crate::theme::{ActiveTheme as _, font_size, radius};

impl CallView {
    /// The plugin's button in the call bar, if it shows one.
    pub(super) fn plugin_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let button = plugin_page::view(cx)?.button?;
        let press = button.press.clone();
        Some(
            control_button(
                "bar-plugin",
                plugin_icon(&button.icon),
                button.lit,
                if button.lit {
                    Tone::Primary
                } else {
                    Tone::Neutral
                },
                button.label,
                cx,
            )
            .on_click(cx.listener(move |this, _, window, cx| match &press {
                ButtonPress::Action(id) => {
                    plugin_page::press(id.clone(), None, cx).detach();
                }
                ButtonPress::Dialog(spec) => {
                    this.close_menu(cx);
                    let spec = spec.clone();
                    let dialog = cx.new(|cx| PluginDialog::new(spec, window, cx));
                    cx.subscribe(&dialog, |this, _, _: &PluginDialogClosed, cx| {
                        this.plugin_dialog = None;
                        cx.notify();
                    })
                    .detach();
                    this.plugin_dialog = Some(dialog);
                    cx.notify();
                }
            }))
            .into_any_element(),
        )
    }

    /// The plugin's panel above the stage, or only its toast.
    pub(super) fn plugin_panel(
        &mut self,
        window: &gpui::Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let Some(view) = plugin_page::view(cx) else {
            plugin_page::hide_player(cx);
            return None;
        };
        let toast = view.toast.as_ref().map(|toast| plugin_toast(toast, cx));
        let Some(panel) = view.panel else {
            plugin_page::hide_player(cx);
            return toast.map(|toast| {
                h_flex()
                    .flex_none()
                    .justify_center()
                    .pt(px(8.))
                    .child(toast)
                    .into_any_element()
            });
        };
        let theme = cx.theme().clone();
        let presentation = current_presentation(cx);
        if presentation == Presentation::Browser || panel.page.is_none() {
            plugin_page::hide_player(cx);
        }
        let page = panel.page.as_ref().map(|_| match presentation {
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
                        |bounds, _, window, cx| plugin_page::place(bounds, window, cx),
                    )
                    .absolute()
                    .size_full(),
                )
                .into_any_element(),
            Presentation::Browser => browser_card(&panel, cx),
        });
        let error = panel.error.as_ref().map(|error| {
            let link = error.link.clone();
            h_flex()
                .gap(px(8.))
                .text_size(px(font_size::CAPTION))
                .text_color(theme.danger)
                .child(div().min_w_0().child(error.text.clone()))
                .children(link.map(|link| {
                    Button::new("plugin-error-link", link.label.clone())
                        .ghost()
                        .on_click(move |_, _, cx| plugin_page::open_link(&link.url, cx))
                }))
        });
        let controls = (!panel.controls.is_empty()).then(|| self.plugin_controls(&panel, cx));
        let hint = (!panel.hint.is_empty()).then(|| {
            div()
                .text_size(px(font_size::CAPTION))
                .text_color(theme.muted_foreground)
                .child(panel.hint.clone())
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
                        .child(plugin_header(&panel, cx))
                        .children(page)
                        .children(error)
                        .children(controls)
                        .children(hint),
                )
                .into_any_element(),
        )
    }

    /// The row under the page: volume sliders, then the choices and texts.
    fn plugin_controls(
        &self,
        panel: &CallPanel,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let mut volumes = Vec::new();
        let mut rest = Vec::new();
        for (index, control) in panel.controls.iter().enumerate() {
            match control {
                PanelControl::Volume(volume) => {
                    volumes.push(self.plugin_volume(index, volume, cx).into_any_element());
                }
                PanelControl::Choice(choice) => rest.extend(self.plugin_choice(index, choice, cx)),
                PanelControl::Text(text) => rest.push(div().child(text.clone()).into_any_element()),
            }
        }
        h_flex()
            .gap(px(12.))
            .flex_wrap()
            .children(volumes)
            .when(!rest.is_empty(), |el| {
                el.child(
                    h_flex()
                        .gap(px(8.))
                        .text_size(px(font_size::CAPTION))
                        .text_color(theme.muted_foreground)
                        .children(rest),
                )
            })
    }

    /// A mute button and a slider bound to the plugin's settings.
    fn plugin_volume(
        &self,
        index: usize,
        control: &VolumeControl,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let settings = plugin_page::settings(cx);
        let (value, min, max, step) =
            range_value(&settings, &control.setting).unwrap_or((0, 0, 100, 1));
        let muted = control
            .mute_setting
            .as_deref()
            .and_then(|mute| toggle_value(&settings, mute))
            .unwrap_or(false);
        let silent = muted || value <= min;
        let (hover, muted_bg) = (theme.list_hover, theme.danger.opacity(0.12));
        let mute = control.mute_setting.clone().map(|mute| {
            let (mute_tip, unmute_tip) =
                (control.mute_tooltip.clone(), control.unmute_tooltip.clone());
            div()
                .id(("plugin-mute", index))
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
                    Tooltip::text(
                        if muted {
                            unmute_tip.clone()
                        } else {
                            mute_tip.clone()
                        },
                        cx,
                    )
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
                .on_click(move |_, _, cx| plugin_page::toggle(&mute, cx))
        });
        let shown = if muted {
            0.
        } else {
            slider_fraction(value, min, max)
        };
        let tooltip = control.tooltip.clone();
        let (setting, mute_setting) = (control.setting.clone(), control.mute_setting.clone());
        let slider = div()
            .id(("plugin-volume", index))
            .relative()
            .flex_1()
            .min_w(px(100.))
            .max_w(px(260.))
            .h(px(16.))
            .flex()
            .items_center()
            .cursor_pointer()
            .tooltip(move |_, cx| Tooltip::text(tooltip.clone(), cx))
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
                            .w(relative(shown))
                            .rounded(px(2.))
                            .bg(theme.primary),
                    ),
            )
            .child(
                canvas(
                    |bounds, _, _| bounds,
                    move |bounds, _, window, _| {
                        let at = move |x: Pixels| {
                            slider_value(
                                x.into(),
                                bounds.left().into(),
                                bounds.size.width.into(),
                                min,
                                max,
                                step,
                            )
                        };
                        let (down_setting, down_mute) = (setting.clone(), mute_setting.clone());
                        window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble
                                && event.button == MouseButton::Left
                                && bounds.contains(&event.position)
                            {
                                plugin_page::set_volume(
                                    &down_setting,
                                    down_mute.as_deref(),
                                    at(event.position.x),
                                    cx,
                                );
                            }
                        });
                        let (move_setting, move_mute) = (setting.clone(), mute_setting.clone());
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble
                                && event.pressed_button == Some(MouseButton::Left)
                                && bounds.contains(&event.position)
                            {
                                plugin_page::set_volume(
                                    &move_setting,
                                    move_mute.as_deref(),
                                    at(event.position.x),
                                    cx,
                                );
                            }
                        });
                    },
                )
                .absolute()
                .size_full(),
            );
        h_flex()
            .flex_1()
            .min_w(px(160.))
            .gap(px(8.))
            .children(mute)
            .child(slider)
    }

    /// The caption and the button of a choice; the button opens its menu.
    fn plugin_choice(
        &self,
        index: usize,
        control: &ChoiceControl,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let Some((chosen, options)) = choice_value(&plugin_page::settings(cx), &control.setting)
        else {
            return Vec::new();
        };
        let open = self
            .menu
            .is_some_and(|(menu, _)| menu == BarMenu::PluginChoice(index));
        let hover = theme.list_hover;
        let tooltip = control.tooltip.clone();
        let button = h_flex()
            .id(("plugin-choice", index))
            .h(px(28.))
            .px(px(10.))
            .gap(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme.border)
            .cursor_pointer()
            .text_size(px(font_size::CAPTION))
            .text_color(theme.foreground)
            .when(open, |el| el.bg(hover))
            .hover(move |el| el.bg(hover))
            .tooltip(move |_, cx| Tooltip::text(tooltip.clone(), cx))
            .child(chosen_label(&chosen, &options))
            .child(icon(Icon::ChevronBottom, px(14.)))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if this
                    .menu
                    .is_some_and(|(menu, _)| menu == BarMenu::PluginChoice(index))
                {
                    this.close_menu(cx);
                    return;
                }
                let mut position = event.position();
                position.y += px(18.);
                this.close_menu(cx);
                this.menu = Some((BarMenu::PluginChoice(index), position));
                cx.notify();
            }));
        let mut parts = Vec::new();
        if !control.caption.is_empty() {
            parts.push(div().child(control.caption.clone()).into_any_element());
        }
        parts.push(button.into_any_element());
        parts
    }

    /// The options of the choice control at `index` of the panel.
    pub(super) fn plugin_choice_menu(
        &mut self,
        index: usize,
        position: gpui::Point<Pixels>,
        dismiss: impl Fn(&mut gpui::Window, &mut gpui::App) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let setting =
            plugin_page::view(cx)
                .and_then(|view| view.panel)
                .and_then(|panel| match panel.controls.get(index) {
                    Some(PanelControl::Choice(choice)) => Some(choice.setting.clone()),
                    _ => None,
                });
        let options = setting
            .as_ref()
            .and_then(|setting| choice_value(&plugin_page::settings(cx), setting));
        let rows: Vec<AnyElement> = match (setting, options) {
            (Some(setting), Some((chosen, options))) => options
                .into_iter()
                .enumerate()
                .map(|(row, (value, label))| {
                    let setting = setting.clone();
                    let checked = value == chosen;
                    menu_row(
                        ("plugin-choice-option", row),
                        None,
                        label,
                        checked,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.close_menu(cx);
                        plugin_page::set_setting(
                            &setting,
                            diddy_plugins::SettingValue::Choice(value.clone()),
                            cx,
                        );
                    }))
                    .into_any_element()
                })
                .collect(),
            _ => Vec::new(),
        };
        popover(
            "plugin-choice-menu",
            position,
            Anchor::TopLeft,
            px(160.),
            cx,
            dismiss,
            v_flex().children(rows),
        )
    }
}

/// The panel's title line: its icon and title, then its buttons and links.
fn plugin_header(panel: &CallPanel, cx: &gpui::App) -> impl IntoElement + use<> {
    let theme = cx.theme().clone();
    h_flex()
        .gap(px(8.))
        .child(
            icon(plugin_icon(&panel.icon), px(18.))
                .filled(true)
                .color(theme.primary),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(font_size::BODY))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(panel.title.clone()),
        )
        .children(panel.actions.iter().enumerate().map(|(index, action)| {
            match action.clone() {
                PanelAction::Link(link) => Button::new(("plugin-link", index), link.label.clone())
                    .soft()
                    .before(icon(Icon::External, px(14.)))
                    .on_click(move |_, _, cx| plugin_page::open_link(&link.url, cx)),
                PanelAction::Button { id, label, danger } => {
                    let button = Button::new(("plugin-action", index), label);
                    let button = if danger {
                        button.danger_soft()
                    } else {
                        button.soft()
                    };
                    button.on_click(move |_, _, cx| {
                        plugin_page::press(id.clone(), None, cx).detach();
                    })
                }
            }
        }))
}

fn plugin_toast(toast: &CallToast, cx: &gpui::App) -> AnyElement {
    let theme = cx.theme();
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
        .child(div().min_w_0().truncate().child(toast.text.clone()))
        .into_any_element()
}

/// Where the page is not embedded: a card that opens it in the browser.
fn browser_card(panel: &CallPanel, cx: &gpui::App) -> AnyElement {
    let theme = cx.theme();
    v_flex()
        .w_full()
        .py(px(20.))
        .gap(px(10.))
        .items_center()
        .rounded(radius::CONTROL)
        .bg(theme.surface_variant)
        .child(icon(plugin_icon(&panel.icon), px(28.)).color(theme.muted_foreground))
        .child(
            div()
                .text_size(px(font_size::BODY))
                .font_weight(gpui::FontWeight::MEDIUM)
                .child(panel.browser_text.clone()),
        )
        .child(
            Button::new("plugin-open-page", panel.browser_button.clone())
                .primary()
                .before(icon(Icon::External, px(14.)))
                .on_click(|_, _, cx| plugin_page::open_page(cx)),
        )
        .into_any_element()
}
